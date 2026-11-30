//! Spool ingester, contract C1.
//!
//! Producers append newline-JSON events to `~/.even/memory/spool/<source>.jsonl`.
//! This module drains those files: each fresh file is first RENAMED to
//! `<source>.jsonl.consuming` to take it away from the producers (they open
//! with create+append, so their next write simply starts a fresh `.jsonl`),
//! then read, validated against C1, run through the defensive redaction twin,
//! deduped by `hash` per (source, origin) via a unique index, inserted into
//! `episodes` + `episodes_fts`, and deleted. Reading only ever happens on a
//! claimed `.consuming` file, so a producer appending mid-sweep can never have
//! its line silently unlinked.
//!
//! Consumption is atomic in the sense that matters for a crash:
//!   1. leftover `.consuming` files are consumed FIRST each sweep, so a crash
//!      between rename and unlink is recovered before anything new is claimed;
//!   2. the whole file's inserts run in ONE transaction, so a mid-file failure
//!      rolls everything back and the file is simply retried next sweep;
//!   3. the unlink only happens AFTER the transaction commits;
//!   4. if the unlink still fails, the next sweep re-reads the file and the
//!      hash dedupe silently skips what is already stored.
//!
//! A trailing line without a newline is treated as still in-flight (a write
//! racing the rename lands in the renamed file, since the producer's fd
//! follows the inode): lines ahead of it are consumed, the file is held back
//! untouched until the tail settles, and re-processing dedupes the prefix.

use std::path::{Path, PathBuf};

use rusqlite::{params, Connection, Transaction};
use serde::Deserialize;
use serde_json::Value;
use zeroize::Zeroizing;

use crate::memory::{crypt, db, mint_episode_id, redact};

/// C1: `text` is at most 128 KB. Larger events are malformed and dropped.
pub(crate) const MAX_EVENT_BYTES: usize = 128 * 1024;

const SOURCES: [&str; 6] = ["terminal", "browser", "agent", "todo", "folder", "connect"];
const KINDS: [&str; 11] = [
    "output", "screen", "nav", "dom_text", "input", "tool", "chat_turn", "diff",
    "todo", "file_event", "api",
];

/// One C1 spool event. Fields without `#[serde(default)]` are required; a
/// missing required field makes the line malformed.
#[derive(Deserialize)]
struct SpoolEvent {
    #[serde(default)]
    v: i64,
    ts: i64,
    source: String,
    session: String,
    origin: String,
    kind: String,
    hash: String,
    text: String,
    #[serde(default)]
    attention: Option<Value>,
    #[serde(default)]
    meta: Option<Value>,
}

impl SpoolEvent {
    fn validate(&self) -> Result<(), &'static str> {
        if self.v != 1 {
            return Err("event version is not 1");
        }
        if self.ts <= 0 {
            return Err("timestamp is not a positive epoch ms");
        }
        if !SOURCES.contains(&self.source.as_str()) {
            return Err("unknown source");
        }
        if !KINDS.contains(&self.kind.as_str()) {
            return Err("unknown kind");
        }
        if self.session.trim().is_empty() {
            return Err("empty session");
        }
        if self.origin.trim().is_empty() {
            return Err("empty origin");
        }
        if self.hash.len() != 64 || !self.hash.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("hash is not a sha256 hex digest");
        }
        if self.text.len() > MAX_EVENT_BYTES {
            return Err("text exceeds the 128KB cap");
        }
        Ok(())
    }
}

/// Aggregated outcome of one spool drain.
#[derive(Debug, Default)]
pub(crate) struct IngestReport {
    pub files_consumed: u64,
    pub inserted: u64,
    pub duplicates: u64,
    pub malformed: u64,
    /// Files held back because their tail line was still being written.
    pub held_partial: u64,
}

/// Number of spool files (`.jsonl` + held `.jsonl.consuming`) still waiting.
/// A spool dir that does not exist yet just means nothing is pending.
pub(crate) fn pending_files() -> Result<u64, String> {
    let rd = match std::fs::read_dir(db::spool_dir()) {
        Ok(rd) => rd,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e.to_string()),
    };
    Ok(rd.filter_map(|e| e.ok())
        .filter(|e| {
            e.path()
                .extension()
                .is_some_and(|x| x == "jsonl" || x == "consuming")
        })
        .count() as u64)
}

/// Drain the spool: leftover `.consuming` files from an interrupted sweep
/// first (crash recovery), then every fresh `.jsonl`, each claimed by rename
/// before it is read. Any insert failure rolls back that file's whole batch
/// and the file is retried next sweep.
pub(crate) fn ingest_spool(conn: &Connection) -> Result<IngestReport, String> {
    let rd = match std::fs::read_dir(db::spool_dir()) {
        Ok(rd) => rd,
        // No spool dir yet (fresh install, no producer has written): empty.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(IngestReport::default()),
        Err(e) => return Err(format!("read spool dir: {e}")),
    };
    let mut fresh: Vec<PathBuf> = Vec::new();
    let mut leftovers: Vec<PathBuf> = Vec::new();
    for path in rd.filter_map(|e| e.ok()).map(|e| e.path()) {
        match path.extension().and_then(|x| x.to_str()) {
            Some("jsonl") => fresh.push(path),
            Some("consuming") => leftovers.push(path),
            _ => {}
        }
    }
    fresh.sort();
    leftovers.sort();

    let mut report = IngestReport::default();
    for path in leftovers {
        consume_into(conn, &path, &mut report);
    }
    for path in fresh {
        if let Some(claimed) = claim_for_consume(&path) {
            consume_into(conn, &claimed, &mut report);
        }
    }
    Ok(report)
}

/// Claim a fresh `<source>.jsonl` by renaming it to `<source>.jsonl.consuming`
/// BEFORE reading it, so a producer appending mid-consume just recreates a
/// fresh `.jsonl` (they open with create+append) instead of losing the line to
/// the unlink. If a held-back `.consuming` file still occupies the default
/// name (partial tail from an earlier sweep), a timestamped name is used so
/// the held tail is never clobbered.
fn claim_for_consume(path: &Path) -> Option<PathBuf> {
    let mut target = path.with_extension("jsonl.consuming");
    if target.exists() {
        target = path.with_extension(format!("jsonl.{:x}.consuming", crate::memory::now_ms()));
    }
    match std::fs::rename(path, &target) {
        Ok(()) => Some(target),
        Err(e) => {
            eprintln!("[memory] could not claim {}: {e}", path.display());
            None
        }
    }
}

fn consume_into(conn: &Connection, path: &PathBuf, report: &mut IngestReport) {
    match consume_file(conn, path) {
        Ok((file, fully_consumed)) => {
            report.inserted += file.inserted;
            report.duplicates += file.duplicates;
            report.malformed += file.malformed;
            if fully_consumed {
                report.files_consumed += 1;
            } else {
                report.held_partial += 1;
            }
        }
        Err(e) => eprintln!("[memory] spool {}: {e}", path.display()),
    }
}

#[derive(Default)]
struct FileReport {
    inserted: u64,
    duplicates: u64,
    malformed: u64,
}

/// Process one claimed (`.consuming`) spool file. Returns
/// `(report, fully_consumed)`; when the file ends in an unterminated
/// (in-flight) line, `fully_consumed` is false and the file is left in place
/// UNTOUCHED for the next sweep: a write racing the claim may still be
/// completing the tail in this very file (the producer's fd follows the
/// renamed inode), so rewriting it to just the tail could truncate those
/// bytes. Re-reading the already-consumed prefix is a dedupe no-op.
fn consume_file(conn: &Connection, path: &PathBuf) -> Result<(FileReport, bool), String> {
    let content = std::fs::read_to_string(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    if content.is_empty() {
        std::fs::remove_file(path).map_err(|e| format!("delete {}: {e}", path.display()))?;
        return Ok((FileReport::default(), true));
    }

    // WP10: resolve the write-time encryption decision ONCE per file. `key` is
    // `Some` exactly when `encrypt` is true (write_key fails closed otherwise).
    let encrypt = crate::memory::encrypt_at_rest_enabled(conn)?;
    let key = crypt::column_write_key(encrypt)?;

    let mut chunks: Vec<&str> = content.split_inclusive('\n').collect();
    let mut fully_consumed = true;
    if let Some(tail) = chunks.last() {
        if !tail.ends_with('\n') {
            // Unterminated final line: still in-flight unless it is only
            // whitespace (a producer that left stray spaces = done).
            if !tail.trim().is_empty() {
                fully_consumed = false;
            }
            chunks.pop();
        }
    }

    let mut file = FileReport::default();
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
    for chunk in chunks {
        let line = chunk.strip_suffix('\n').unwrap_or(chunk);
        if line.trim().is_empty() {
            continue;
        }
        match process_line(&tx, line, key.as_ref()) {
            Ok(Processed::Inserted) => file.inserted += 1,
            Ok(Processed::Duplicate) => file.duplicates += 1,
            Ok(Processed::Malformed) => file.malformed += 1,
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
    }
    tx.commit().map_err(|e| e.to_string())?;

    if fully_consumed {
        // Commit first, then unlink. A failed unlink just means the file is
        // reprocessed next sweep — dedupe makes that safe.
        if let Err(e) = std::fs::remove_file(path) {
            eprintln!("[memory] could not delete {}: {e}", path.display());
            return Ok((file, false));
        }
    }
    Ok((file, fully_consumed))
}

enum Processed {
    Inserted,
    Duplicate,
    Malformed,
}

/// Validate + redact + insert one line. A malformed line is counted and
/// dropped; a duplicate (same source, origin, hash) is counted and ignored.
fn process_line(
    tx: &Transaction,
    line: &str,
    key: Option<&Zeroizing<Vec<u8>>>,
) -> Result<Processed, String> {
    let ev: SpoolEvent = match serde_json::from_str(line) {
        Ok(e) => e,
        Err(_) => return Ok(Processed::Malformed),
    };
    if let Err(_why) = ev.validate() {
        return Ok(Processed::Malformed);
    }

    let attention = object_json(ev.attention.as_ref());
    let meta = object_json(ev.meta.as_ref());
    // Producers already redact, but apply the twin defensively so one bad
    // producer cannot leak a secret into the graph. The producer's `hash` is
    // kept verbatim as the dedupe key (it may have been computed pre-redact).
    let text = redact::redact(&ev.text);
    let id = mint_episode_id();
    // WP10: encrypt the episodic text at rest when enabled. The `episodes_fts`
    // mirror below stays PLAINTEXT by design (grep is a required retrieval
    // mode; see `crypt` module docs for the trade-off).
    let (text_stored, text_enc) = crypt::encrypt_or_plain(key, &id, &text)?;

    let inserted = tx
        .execute(
            "INSERT OR IGNORE INTO episodes(id, ts, source, session, origin, kind, hash, text, attention, meta, enc)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
            params![id, ev.ts, ev.source, ev.session, ev.origin, ev.kind, ev.hash, text_stored, attention, meta, text_enc],
        )
        .map_err(|e| e.to_string())?;
    match inserted {
        1 => {
            tx.execute("INSERT INTO episodes_fts(id, body) VALUES (?1, ?2)", params![id, text])
                .map_err(|e| e.to_string())?;
            Ok(Processed::Inserted)
        }
        _ => Ok(Processed::Duplicate),
    }
}

/// C1 allows `attention`/`meta` objects; anything else (including absence)
/// normalises to `{}` rather than failing the event.
fn object_json(v: Option<&Value>) -> String {
    match v {
        Some(Value::Object(_)) => v.unwrap().to_string(),
        _ => "{}".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_env_lock;

    fn sandbox() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("even-memory-spool-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("HOME", &dir);
        dir
    }

    /// 64-hex digest factory for a distinct key per call.
    fn hash(n: u64) -> String {
        format!("{:064x}", n)
    }

    fn write_spool(name: &str, content: &str) -> PathBuf {
        std::fs::create_dir_all(db::spool_dir()).unwrap();
        let p = db::spool_dir().join(name);
        std::fs::write(&p, content).unwrap();
        p
    }

    fn conn() -> Connection {
        db::open().unwrap()
    }

    fn episode_count(conn: &Connection) -> i64 {
        conn.query_row("SELECT COUNT(*) FROM episodes", [], |r| r.get(0)).unwrap()
    }

    #[test]
    fn ingests_valid_events_and_deletes_the_file() {
        let _env = test_env_lock();
        let _dir = sandbox();
        let event = |n: u64, text: &str| {
            format!(
                r#"{{"v":1,"ts":1785710000000,"source":"terminal","session":"pane-1","origin":"/repo","kind":"output","hash":"{}","text":"{}","attention":{{"dwell_ms":100}},"meta":{{"pid":42}}}}"#,
                hash(n),
                text
            )
        };
        let p = write_spool(
            "terminal.jsonl",
            &format!("{}\n{}\n", event(1, "hello world"), event(2, "second line")),
        );

        let report = ingest_spool(&conn()).unwrap();
        assert_eq!(report.files_consumed, 1);
        assert_eq!(report.inserted, 2);
        assert_eq!(report.duplicates, 0);
        assert_eq!(report.malformed, 0);
        assert_eq!(episode_count(&conn()), 2);
        assert!(!p.exists(), "consumed file must be deleted");

        let conn = conn();
        // FTS mirror is populated and searchable.
        let hits: i64 = conn
            .query_row("SELECT COUNT(*) FROM episodes_fts WHERE episodes_fts MATCH 'hello'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(hits, 1);
        // attention/meta round-trip as JSON.
        let attention: String = conn
            .query_row("SELECT attention FROM episodes LIMIT 1", [], |r| r.get(0))
            .unwrap();
        assert!(attention.contains("dwell_ms"));
    }

    #[test]
    fn dedupes_by_hash_within_source_and_origin() {
        let _env = test_env_lock();
        let _dir = sandbox();
        // Same (source, origin, hash) twice in one file.
        let p = write_spool(
            "terminal.jsonl",
            &format!(
                "{}\n{}\n",
                r#"{"v":1,"ts":1785710000000,"source":"terminal","session":"s","origin":"/repo","kind":"output","hash":"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA","text":"dup"}"#,
                r#"{"v":1,"ts":1785710000001,"source":"terminal","session":"s","origin":"/repo","kind":"output","hash":"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA","text":"dup"}"#
            ),
        );
        let report = ingest_spool(&conn()).unwrap();
        assert_eq!(report.inserted, 1);
        assert_eq!(report.duplicates, 1);
        assert_eq!(episode_count(&conn()), 1);
        assert!(!p.exists());

        // Same hash under a DIFFERENT origin is a new episode.
        write_spool(
            "terminal2.jsonl",
            &format!(
                "{}\n",
                r#"{"v":1,"ts":1785710000000,"source":"terminal","session":"s","origin":"/other","kind":"output","hash":"AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA","text":"dup"}"#
            ),
        );
        let report = ingest_spool(&conn()).unwrap();
        assert_eq!(report.inserted, 1);
        assert_eq!(episode_count(&conn()), 2);
    }

    #[test]
    fn skips_malformed_lines_without_losing_valid_ones() {
        let _env = test_env_lock();
        let _dir = sandbox();
        let content = format!(
            "this is not json\n{}\n{}\n",
            r#"{"v":99,"ts":1785710000000,"source":"terminal","session":"s","origin":"/repo","kind":"output","hash":"BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB","text":"bad version"}"#,
            r#"{"v":1,"ts":1785710000000,"source":"terminal","session":"s","origin":"/repo","kind":"output","hash":"CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCC","text":"ok"}"#
        );
        let p = write_spool("terminal.jsonl", &content);
        let report = ingest_spool(&conn()).unwrap();
        assert_eq!(report.inserted, 1);
        assert_eq!(report.malformed, 2);
        assert!(!p.exists(), "file consumed even though some lines were bad");
        // A missing required field is also malformed.
        write_spool(
            "browser.jsonl",
            &format!(
                "{}\n",
                r#"{"v":1,"ts":1785710000000,"source":"browser","origin":"https://x","kind":"dom_text","hash":"DDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDDD","text":"no session"}"#
            ),
        );
        let report = ingest_spool(&conn()).unwrap();
        assert_eq!(report.malformed, 1);
        assert_eq!(episode_count(&conn()), 1);
    }

    #[test]
    fn holds_back_an_in_flight_tail_line() {
        let _env = test_env_lock();
        let _dir = sandbox();
        // Complete first line, then a partial (unterminated) second line. The
        // partial JSON is a raw string whose content ends in a quote, so it is
        // written as `…"in-` + `"` + `"#` (content keeps its trailing quote).
        let complete = r#"{"v":1,"ts":1785710000000,"source":"agent","session":"run-1","origin":"claude","kind":"chat_turn","hash":"1111111111111111111111111111111111111111111111111111111111111111","text":"complete"}"#;
        let partial = r#"{"v":1,"ts":1785710000000,"source":"agent","session":"run-1","origin":"claude","kind":"chat_turn","hash":"2222222222222222222222222222222222222222222222222222222222222222","text":"in-""#;
        let p = write_spool("agent.jsonl", &format!("{complete}\n{partial}"));
        let report = ingest_spool(&conn()).unwrap();
        assert_eq!(report.inserted, 1, "complete line ahead of the tail is consumed");
        assert_eq!(report.held_partial, 1);
        let consuming = db::spool_dir().join("agent.jsonl.consuming");
        assert!(!p.exists(), "claimed file is renamed away from producers");
        assert!(consuming.exists(), "file with an in-flight tail is held as .consuming");

        // The racing write settles in place (the producer's fd follows the
        // renamed inode): next sweep dedupes the prefix, consumes the tail
        // and deletes.
        std::fs::write(&consuming, format!("{complete}\n{}\n", "{\"v\":1,\"ts\":1785710000000,\"source\":\"agent\",\"session\":\"run-1\",\"origin\":\"claude\",\"kind\":\"chat_turn\",\"hash\":\"2222222222222222222222222222222222222222222222222222222222222222\",\"text\":\"in-flight\"}")).unwrap();
        let report = ingest_spool(&conn()).unwrap();
        assert_eq!(report.inserted, 1);
        assert_eq!(report.duplicates, 1);
        assert!(!consuming.exists());
        assert_eq!(episode_count(&conn()), 2);
    }

    #[test]
    fn lines_appended_during_consumption_are_not_lost() {
        let _env = test_env_lock();
        let _dir = sandbox();
        // Mid-consume state: the sweep has claimed terminal.jsonl (renamed to
        // .consuming) and a producer append has already recreated a fresh
        // terminal.jsonl next to it. Both must be consumed, nothing dropped.
        write_spool(
            "terminal.jsonl.consuming",
            &format!(
                "{}\n",
                r#"{"v":1,"ts":1785710000000,"source":"terminal","session":"s","origin":"/repo","kind":"output","hash":"6666666666666666666666666666666666666666666666666666666666666666","text":"claimed"}"#
            ),
        );
        write_spool(
            "terminal.jsonl",
            &format!(
                "{}\n",
                r#"{"v":1,"ts":1785710000001,"source":"terminal","session":"s","origin":"/repo","kind":"output","hash":"7777777777777777777777777777777777777777777777777777777777777777","text":"appended during consume"}"#
            ),
        );
        let report = ingest_spool(&conn()).unwrap();
        assert_eq!(report.inserted, 2, "both the claimed file and the fresh append are consumed");
        assert_eq!(report.files_consumed, 2);
        assert_eq!(episode_count(&conn()), 2);
        assert_eq!(pending_files().unwrap(), 0, "no spool files left behind");
    }

    #[test]
    fn a_held_tail_never_blocks_or_clobbers_fresh_files() {
        let _env = test_env_lock();
        let _dir = sandbox();
        // A held .consuming file (partial tail only) occupies the default
        // claim name; a fresh file must still be consumed without overwriting
        // the held tail.
        let held = write_spool(
            "terminal.jsonl.consuming",
            r#"{"v":1,"ts":1785710000000,"source":"terminal","session":"s","origin":"/repo","kind":"output","hash":"8888888888888888888888888888888888888888888"#,
        );
        write_spool(
            "terminal.jsonl",
            &format!(
                "{}\n",
                r#"{"v":1,"ts":1785710000001,"source":"terminal","session":"s","origin":"/repo","kind":"output","hash":"9999999999999999999999999999999999999999999999999999999999999999","text":"fresh"}"#
            ),
        );
        let report = ingest_spool(&conn()).unwrap();
        assert_eq!(report.held_partial, 1);
        assert_eq!(report.inserted, 1, "fresh file consumed despite the held claim name");
        assert_eq!(report.files_consumed, 1);
        assert!(held.exists(), "held tail survives untouched");
        assert!(std::fs::read_to_string(&held).unwrap().starts_with("{\"v\":1"), "held tail content intact");
    }

    #[test]
    fn a_missing_spool_dir_is_just_empty() {
        let _env = test_env_lock();
        let _dir = sandbox();
        let c = conn(); // creates ~/.even/memory but NOT the spool dir
        assert!(!db::spool_dir().exists());
        let report = ingest_spool(&c).unwrap();
        assert_eq!(report.files_consumed + report.inserted + report.held_partial, 0);
        assert_eq!(pending_files().unwrap(), 0);
    }

    #[test]
    fn applies_defensive_redaction_at_ingest() {
        let _env = test_env_lock();
        let _dir = sandbox();
        write_spool(
            "terminal.jsonl",
            &format!(
                "{}\n",
                r#"{"v":1,"ts":1785710000000,"source":"terminal","session":"s","origin":"/repo","kind":"output","hash":"3333333333333333333333333333333333333333333333333333333333333333","text":"export KEY=sk-ant-api03-abcdefghij0123456789 done"}"#
            ),
        );
        ingest_spool(&conn()).unwrap();
        let text: String = conn()
            .query_row("SELECT text FROM episodes LIMIT 1", [], |r| r.get(0))
            .unwrap();
        assert_eq!(text, "export KEY=[REDACTED:api-key] done");
        // The producer's hash is kept verbatim as the dedupe key.
        let hash: String = conn()
            .query_row("SELECT hash FROM episodes LIMIT 1", [], |r| r.get(0))
            .unwrap();
        assert_eq!(hash, "3333333333333333333333333333333333333333333333333333333333333333");
    }

    #[test]
    fn drops_events_with_oversized_text() {
        let _env = test_env_lock();
        let _dir = sandbox();
        let big = "x".repeat(MAX_EVENT_BYTES + 1);
        let content = format!(
            "{{\"v\":1,\"ts\":1785710000000,\"source\":\"terminal\",\"session\":\"s\",\"origin\":\"/repo\",\"kind\":\"output\",\"hash\":\"4444444444444444444444444444444444444444444444444444444444444444\",\"text\":\"{big}\"}}\n"
        );
        write_spool("terminal.jsonl", &content);
        let report = ingest_spool(&conn()).unwrap();
        assert_eq!(report.malformed, 1);
        assert_eq!(episode_count(&conn()), 0);
    }

    #[test]
    fn reingesting_an_unlink_failure_is_idempotent() {
        let _env = test_env_lock();
        let _dir = sandbox();
        // If the unlink ever fails, the file stays and the next sweep re-reads
        // it; the hash dedupe must make that a silent no-op rather than a dup.
        let p = write_spool(
            "terminal.jsonl",
            &format!(
                "{}\n",
                r#"{"v":1,"ts":1785710000000,"source":"terminal","session":"s","origin":"/repo","kind":"output","hash":"5555555555555555555555555555555555555555555555555555555555555555","text":"first"}"#
            ),
        );
        ingest_spool(&conn()).unwrap();
        assert!(!p.exists());
        // Bring the file back exactly as a leftover would look and re-ingest.
        write_spool("terminal.jsonl", &format!(
            "{}\n",
            r#"{"v":1,"ts":1785710000000,"source":"terminal","session":"s","origin":"/repo","kind":"output","hash":"5555555555555555555555555555555555555555555555555555555555555555","text":"first"}"#
        ));
        let report = ingest_spool(&conn()).unwrap();
        assert_eq!(report.inserted, 0);
        assert_eq!(report.duplicates, 1);
        assert_eq!(episode_count(&conn()), 1, "re-ingest must not duplicate rows");
    }

    #[test]
    fn encrypt_at_rest_encrypts_episode_text_and_keeps_grep_working() {
        let _env = test_env_lock();
        let _dir = sandbox();
        let _key = crate::memory::crypt::install_test_key();
        // Turn encryption on: the ingest below must store ciphertext.
        crate::memory::memory_settings_set("encrypt_at_rest".into(), serde_json::json!(true)).unwrap();

        write_spool(
            "terminal.jsonl",
            &format!(
                "{}\n",
                r#"{"v":1,"ts":1785710000000,"source":"terminal","session":"s","origin":"/repo","kind":"output","hash":"ABABABABABABABABABABABABABABABABABABABABABABABABABABABABABABABAB","text":"deploy the widget to prod"}"#
            ),
        );
        ingest_spool(&conn()).unwrap();

        // The FILE is encrypted...
        assert_eq!(
            crate::memory::db::file_state(&crate::memory::db::db_path()),
            crate::memory::db::FileState::Encrypted,
        );

        // ...and through the key, every column reads back verbatim. No
        // per-column ciphertext any more: encrypting a column inside an
        // encrypted file bought nothing and cost a decrypt on every read.
        let (stored, enc): (String, i64) = conn()
            .query_row("SELECT text, enc FROM episodes LIMIT 1", [], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap();
        assert_eq!(stored, "deploy the widget to prod");
        assert_eq!(enc, 0, "new writes are not column-encrypted");

        // The FTS mirror holds the text VERBATIM — and that is now safe,
        // because it lives inside the encrypted file. Under the old scheme this
        // mirror was the hole in the coverage: a plaintext copy of every
        // episode sitting beside the encrypted `episodes.text`.
        let fts_body: String = conn()
            .query_row("SELECT body FROM episodes_fts LIMIT 1", [], |r| r.get(0))
            .unwrap();
        assert_eq!(fts_body, "deploy the widget to prod");

        // Full FTS5 strength, the thing a blind index would have cost:
        // exact term, porter STEMMING, and PREFIX matching all still work.
        let hits = |q: &str| -> i64 {
            conn()
                .query_row(
                    "SELECT COUNT(*) FROM episodes_fts WHERE episodes_fts MATCH ?1",
                    rusqlite::params![q],
                    |r| r.get(0),
                )
                .unwrap()
        };
        assert_eq!(hits("widget"), 1, "grep must still work with encryption on");
        assert_eq!(hits("deploying"), 1, "stemming: 'deploying' must find 'deploy'");
        assert_eq!(hits("wid*"), 1, "prefix search must still match");
        crate::memory::crypt::clear_test_key();
    }
}
