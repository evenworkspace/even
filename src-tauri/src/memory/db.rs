//! SQLite store for Even Memory (`~/.even/memory/graph.db`), contract C2.
//!
//! - WAL journal mode.
//! - WHOLE-FILE encryption with SQLCipher when `encrypt_at_rest` is on: every
//!   page — tables, indexes, and the `episodes_fts` FTS5 index with it — is
//!   AES-256-CBC ciphertext with a per-page HMAC. See [`open`] for the open
//!   path and [`encrypt_in_place`] for the plaintext-to-encrypted conversion.
//! - Incremental schema migrations via `PRAGMA user_version` + an ordered,
//!   append-only migration list. A fresh DB runs the whole list; an installed
//!   DB runs only the migrations newer than its `user_version` — never a
//!   rebuild-on-mismatch.
//! - Every C2 table plus the `episodes_fts` FTS5 index (porter unicode61).
//!   The `vec_index` sqlite-vec virtual table is deliberately NOT created yet:
//!   WP1 ships the `embeddings` table exactly as the contract defines it and
//!   leaves the real-extension wiring to WP5 (see [`EmbeddingIndex`]).

use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::Connection;

use crate::memory::crypt;

/// The current schema version (matches the last entry in [`migrations`]).
#[cfg_attr(not(test), allow(dead_code))] // asserted against in tests
pub(crate) const SCHEMA_VERSION: u32 = 8;

/// Default retention when no `retention_days` setting is present (days).
pub(crate) const DEFAULT_RETENTION_DAYS: i64 = 90;

/// One incremental, ordered migration. Once shipped, a migration is immutable:
/// never edit its `sql` or renumber it, only append newer ones.
#[derive(Clone, Copy)]
pub(crate) struct Migration {
    pub version: u32,
    pub name: &'static str,
    pub sql: &'static str,
}

const V1_SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS episodes (
  id TEXT PRIMARY KEY,
  ts INTEGER NOT NULL,
  source TEXT NOT NULL,
  session TEXT NOT NULL,
  origin TEXT NOT NULL,
  kind TEXT NOT NULL,
  hash TEXT NOT NULL,
  text TEXT NOT NULL,
  attention JSON NOT NULL,
  meta JSON NOT NULL
);
CREATE UNIQUE INDEX IF NOT EXISTS episodes_dedupe ON episodes(source, origin, hash);
CREATE INDEX IF NOT EXISTS episodes_ts ON episodes(ts);
CREATE INDEX IF NOT EXISTS episodes_source_ts ON episodes(source, ts);

CREATE TABLE IF NOT EXISTS entities (
  id TEXT PRIMARY KEY,
  type TEXT NOT NULL CHECK(type IN ('person','service','project','preference','commitment','event','artifact','error_signature','agent_behavior')),
  name TEXT NOT NULL,
  aliases JSON NOT NULL,
  merged_into TEXT
);

CREATE TABLE IF NOT EXISTS facts (
  id TEXT PRIMARY KEY,
  subject TEXT NOT NULL,
  predicate TEXT NOT NULL,
  object TEXT,
  statement TEXT NOT NULL,
  t_valid INTEGER,
  t_invalid INTEGER,
  t_ingested INTEGER NOT NULL,
  confidence REAL NOT NULL,
  trust_tier TEXT NOT NULL CHECK(trust_tier IN ('user_stated','api','dom','inferred')),
  actor TEXT NOT NULL,
  decay_class TEXT NOT NULL,
  invalidated_by TEXT,
  staged INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS fact_sources (
  fact_id TEXT NOT NULL,
  episode_id TEXT NOT NULL,
  PRIMARY KEY (fact_id, episode_id)
);
CREATE INDEX IF NOT EXISTS fact_sources_episode ON fact_sources(episode_id);

CREATE TABLE IF NOT EXISTS edges (
  id TEXT PRIMARY KEY,
  src TEXT NOT NULL,
  dst TEXT NOT NULL,
  rel TEXT NOT NULL,
  fact_id TEXT
);

CREATE TABLE IF NOT EXISTS embeddings (
  owner_id TEXT PRIMARY KEY,
  owner_kind TEXT NOT NULL CHECK(owner_kind IN ('episode','fact')),
  model TEXT NOT NULL,
  dim INTEGER NOT NULL,
  vec BLOB NOT NULL
);

CREATE TABLE IF NOT EXISTS quarantine (
  id TEXT PRIMARY KEY,
  ts INTEGER NOT NULL,
  episode_id TEXT,
  reason TEXT NOT NULL,
  excerpt TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS settings (
  key TEXT PRIMARY KEY,
  value JSON NOT NULL
);

CREATE VIRTUAL TABLE IF NOT EXISTS episodes_fts USING fts5(
  id UNINDEXED,
  body,
  tokenize = 'porter unicode61'
);
"#;
// `episodes_fts.body` mirrors episode text so grep can stem and prefix-match.
// It is stored VERBATIM — no blind index, no truncation, full FTS5 semantics —
// and it is covered at rest all the same, because with `encrypt_at_rest` on the
// whole file is SQLCipher ciphertext and this index lives inside it. That is
// the point of whole-file encryption: search keeps every capability it has
// today AND the index stops being a plaintext hole in the coverage.
//
// (WP17 replaced a column-level scheme where this mirror WAS a plaintext copy
// of every episode, which made encrypting `episodes.text` beside it close a
// window next to an open door.)

/// Ordered, append-only migration list. Append new migrations here with
/// `version = previous + 1`; never edit or renumber an applied migration.
pub(crate) fn migrations() -> &'static [Migration] {
    &[
        Migration { version: 1, name: "v1_initial_schema", sql: V1_SCHEMA },
        // v2: WP5 pipeline-consumer cursor. The graph pipeline consumes
        // `WHERE processed = 0` episodes in ts order, marking them `processed`
        // in the same transaction as its writes. Old rows backfill to 0, i.e.
        // unprocessed — safe: the pipeline re-extracts nothing destructive and
        // `processed` only gates a work queue.
        Migration {
            version: 2,
            name: "v2_episode_processed",
            sql: "ALTER TABLE episodes ADD COLUMN processed INTEGER NOT NULL DEFAULT 0;
                  CREATE INDEX IF NOT EXISTS episodes_unprocessed_ts ON episodes(processed, ts);",
        },
        // v3: WP7 retrieval indexes. Facts lookup filters on (subject,
        // predicate), temporal validity (as_of + the not-invalidated default),
        // ingestion time (digest window) and relevance ordering; the hops
        // recursive CTE walks `edges` in both directions.
        Migration {
            version: 3,
            name: "v3_retrieval_indexes",
            sql: "CREATE INDEX IF NOT EXISTS facts_subject_pred ON facts(subject, predicate);
                  CREATE INDEX IF NOT EXISTS facts_validity ON facts(t_valid, t_invalid);
                  CREATE INDEX IF NOT EXISTS facts_ingested ON facts(t_ingested);
                  CREATE INDEX IF NOT EXISTS facts_confidence ON facts(confidence);
                  CREATE INDEX IF NOT EXISTS facts_staged_decay ON facts(staged, decay_class);
                  CREATE INDEX IF NOT EXISTS edges_src ON edges(src);
                  CREATE INDEX IF NOT EXISTS edges_dst ON edges(dst);",
        },
        // v4: WP10 hardening — an EXPLICIT per-row encryption flag.
        //
        // The original design decided "is this cell ciphertext?" by sniffing an
        // `enc:v1:` prefix off the payload itself. That is unsound: episode text
        // is captured terminal output and page text, so a line beginning
        // `enc:v1:` is trivially producible (run `sqlite3 graph.db "select text
        // from episodes"` in a captured pane) and was then mis-read as
        // ciphertext, failing to decrypt. Classification now comes from
        // out-of-band data the payload cannot forge.
        //
        // `enc = 1` means THIS row's sensitive column holds AES-256-GCM
        // ciphertext: `episodes.text`, `facts.statement`, `quarantine.excerpt`
        // (exactly one encrypted column per table — see the `crypt` module docs
        // for which columns must stay plaintext and why).
        //
        // The backfill below is the ONE place the legacy prefix sniff is still
        // legitimate: for rows written before this migration it is the only
        // signal that exists. It uses `substr(col,1,7) = 'enc:v1:'`, NOT
        // `LIKE 'enc:v1:%'` — SQLite's LIKE is ASCII case-insensitive, so LIKE
        // would also match a plaintext cell starting `ENC:V1:` and wrongly flag
        // it as ciphertext.
        Migration {
            version: 4,
            name: "v4_explicit_encryption_flag",
            sql: "ALTER TABLE episodes ADD COLUMN enc INTEGER NOT NULL DEFAULT 0;
                  ALTER TABLE facts ADD COLUMN enc INTEGER NOT NULL DEFAULT 0;
                  ALTER TABLE quarantine ADD COLUMN enc INTEGER NOT NULL DEFAULT 0;
                  UPDATE episodes SET enc = 1 WHERE substr(text, 1, 7) = 'enc:v1:';
                  UPDATE facts SET enc = 1 WHERE substr(statement, 1, 7) = 'enc:v1:';
                  UPDATE quarantine SET enc = 1 WHERE substr(excerpt, 1, 7) = 'enc:v1:';",
        },
        Migration {
            version: 5,
            name: "v5_merge_duplicate_objectless_facts",
            // Object-less facts (commitments) used to skip the re-statement
            // check, so one promise re-extracted from a re-captured page
            // duplicated once per capture. Fold the copies into the earliest
            // row, keeping every source as a receipt.
            sql: "CREATE TEMP TABLE fact_merge AS
                    SELECT id AS dup_id,
                           (SELECT k.id FROM facts k
                             WHERE k.subject = f.subject AND k.predicate = f.predicate
                               AND k.object IS NULL AND f.object IS NULL
                               AND k.statement = f.statement
                             ORDER BY k.t_ingested, k.rowid LIMIT 1) AS keep_id
                      FROM facts f WHERE f.object IS NULL;
                  UPDATE OR IGNORE fact_sources
                     SET fact_id = (SELECT keep_id FROM fact_merge WHERE dup_id = fact_id)
                   WHERE fact_id IN (SELECT dup_id FROM fact_merge WHERE dup_id <> keep_id);
                  DELETE FROM fact_sources
                   WHERE fact_id IN (SELECT dup_id FROM fact_merge WHERE dup_id <> keep_id);
                  DELETE FROM embeddings
                   WHERE owner_kind = 'fact'
                     AND owner_id IN (SELECT dup_id FROM fact_merge WHERE dup_id <> keep_id);
                  DELETE FROM edges
                   WHERE fact_id IN (SELECT dup_id FROM fact_merge WHERE dup_id <> keep_id);
                  DELETE FROM facts
                   WHERE id IN (SELECT dup_id FROM fact_merge WHERE dup_id <> keep_id);
                  DROP TABLE fact_merge;",
        },
        // v6: WP11 sync — the origin device of an episode.
        //
        // Episodic logs sync as PER-DEVICE append-only streams (design decision
        // 5), so a device has to be able to tell its own episodes from ones it
        // pulled: it must push only its own (otherwise every device re-uploads
        // every other device's log forever) and must never re-extract facts
        // from another device's episodes (that would mint duplicate facts for
        // work the origin device already extracted and synced).
        //
        // '' means "this device": every row written before sync existed is
        // local by definition, and a pulled row always carries the origin's
        // uuid, which is never empty. See `memory::sync`.
        Migration {
            version: 6,
            name: "v6_episode_origin_device",
            sql: "ALTER TABLE episodes ADD COLUMN device TEXT NOT NULL DEFAULT '';
                  CREATE INDEX IF NOT EXISTS episodes_device_ts ON episodes(device, ts);",
        },
        // v7: WP11 sync — tombstones, so a deleted fact stays deleted.
        //
        // `memory_fact_delete` and rejecting a staged fact are hard deletes
        // that left no record. The merge's unknown-id branch inserts any fact
        // it has not seen, and "has not seen" and "deleted on purpose" looked
        // identical. So a deleted fact came back from any blob still carrying
        // it: after a reinstall, after a restored DB, or as soon as the origin
        // device invalidated it and re-pushed the row.
        //
        // Ids only, plus when. No statement, no subject — a tombstone must not
        // become a second copy of the thing the user asked to be rid of. That
        // also makes it tiny enough to keep forever, which it must be: an
        // expiring tombstone is a resurrection with a delay.
        Migration {
            version: 7,
            name: "v7_deleted_facts",
            sql: "CREATE TABLE IF NOT EXISTS deleted_facts (
                    id TEXT PRIMARY KEY,
                    ts INTEGER NOT NULL
                  );",
        },
        Migration {
            version: 8,
            name: "v8_deleted_facts_content_key",
            // A tombstone keyed only by fact id cannot stop a RE-DERIVATION:
            // the pipeline mints a fresh id every time it distils an episode,
            // so a rejected fact came straight back on the next pass. Record
            // what the fact SAID, not which row it was, and the rejection
            // survives re-derivation. Existing rows get a NULL key: they can
            // still block a sync resurrection by id, which is what they were
            // written for.
            sql: "ALTER TABLE deleted_facts ADD COLUMN content_key TEXT;
                  CREATE INDEX IF NOT EXISTS deleted_facts_content
                    ON deleted_facts(content_key);",
        },
    ]
}

/// Stable identity of a fact's CONTENT, for tombstones and re-derivation
/// checks. Two facts distilled from the same sentence on different days are the
/// same claim even though their row ids differ.
pub(crate) fn fact_content_key(
    subject: &str,
    predicate: &str,
    object: Option<&str>,
    statement: &str,
) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(subject.trim().to_lowercase().as_bytes());
    h.update([0u8]);
    h.update(predicate.trim().to_lowercase().as_bytes());
    h.update([0u8]);
    h.update(object.unwrap_or("").trim().to_lowercase().as_bytes());
    h.update([0u8]);
    h.update(statement.trim().to_lowercase().as_bytes());
    format!("{:x}", h.finalize())
}

/// `~/.even/memory` — home of the graph DB and the capture spool.
pub(crate) fn memory_dir() -> PathBuf {
    crate::home_var()
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/"))
        .join(".even")
        .join("memory")
}

pub(crate) fn db_path() -> PathBuf {
    memory_dir().join("graph.db")
}

/// `~/.even/memory/spool` — where producers append C1 event JSONL.
pub(crate) fn spool_dir() -> PathBuf {
    memory_dir().join("spool")
}

// ---------------------------------------------------------------------------
// whole-file encryption (SQLCipher)
// ---------------------------------------------------------------------------

/// The 16-byte magic every stock SQLite file starts with. SQLCipher's first 16
/// bytes are instead the random per-database salt, so this one comparison tells
/// the two apart without opening either.
const SQLITE_MAGIC: &[u8; 16] = b"SQLite format 3\0";

/// Working copy while [`encrypt_in_place`] builds the encrypted database.
const ENCRYPTING_SUFFIX: &str = ".encrypting";

/// The plaintext original, kept until the encrypted replacement has been proven
/// to open. Removed on success; used to roll back on failure.
const BACKUP_SUFFIX: &str = ".pre-encryption.bak";

/// `PRAGMA cipher_memory_security` makes SQLCipher lock and zero its internal
/// buffers, so decrypted pages cannot reach swap or a core dump. SQLCipher
/// ships it OFF by default (since 4.5) because of its cost, so it was measured
/// rather than assumed. On a memory-shaped workload (20k episodes written with
/// their FTS rows, then 200 FTS queries) the overhead was +2.9% on writes and
/// +8.5% on reads — against absolute figures of ~0.34s for the whole ingest and
/// ~1ms per query. That is cheap for closing the swap-file hole, so it is ON.
///
/// Not asserted by a test on purpose: a timing assertion in the suite would
/// flake on loaded CI machines and tell us nothing we could act on. Re-measure
/// by hand if this is ever in doubt.
const MEMORY_SECURITY: bool = true;

/// What is actually on disk at `path`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FileState {
    /// No file, or one too short to carry a header: the next open creates it.
    Absent,
    /// Stock SQLite — opens with no key.
    Plaintext,
    /// SQLCipher — unreadable without the key.
    Encrypted,
}

/// Classify the file at `path` without opening it.
pub(crate) fn file_state(path: &Path) -> FileState {
    use std::io::Read;
    let Ok(mut f) = std::fs::File::open(path) else {
        return FileState::Absent;
    };
    let mut head = [0u8; 16];
    match f.read_exact(&mut head) {
        Ok(()) if &head == SQLITE_MAGIC => FileState::Plaintext,
        Ok(()) => FileState::Encrypted,
        // Shorter than a header: a zero-length file SQLite is about to
        // initialise, not a database with content to protect.
        Err(_) => FileState::Absent,
    }
}

/// The message a user sees when the database is encrypted and the key is gone.
/// Deliberately explicit about the three ways this happens, because the fix
/// differs for each and a vague "cannot open database" would send them hunting.
const NO_KEY: &str = "the memory database is encrypted but no data key is available on this machine. \
The key lives in the OS keychain (service 'even-memory'), and it is missing because the keychain is \
locked, because memory_wipe destroyed it, or because this graph.db was copied here from another \
machine. Refusing to open: without the key the graph cannot be read, and opening it unencrypted \
would silently start a second, empty memory.";

/// A path as a SQL string literal (single quotes doubled).
fn sql_str(path: &Path) -> String {
    format!("'{}'", path.to_string_lossy().replace('\'', "''"))
}

/// Add a suffix to a file name (`graph.db` -> `graph.db.encrypting`).
fn sidecar(path: &Path, suffix: &str) -> PathBuf {
    let mut s = path.as_os_str().to_os_string();
    s.push(suffix);
    PathBuf::from(s)
}

/// Delete a database and the journals that belong to it. Best effort: a file
/// that is already gone is the outcome we wanted.
fn remove_db_files(path: &Path) {
    let _ = std::fs::remove_file(path);
    remove_journals(path);
}

/// Delete only the `-wal` / `-shm` / `-journal` sidecars of `path`.
///
/// This matters for more than tidiness. A `-wal` written before encryption
/// holds committed rows in the CLEAR, and it must never be left sitting beside
/// the encrypted file that replaces its database: SQLite would try to recover
/// from it, and the plaintext would survive on disk exactly where the user was
/// told it no longer is.
fn remove_journals(path: &Path) {
    for suffix in ["-wal", "-shm", "-journal"] {
        let _ = std::fs::remove_file(sidecar(path, suffix));
    }
}

/// Move a database and its journals together, keeping them consistent.
///
/// The journals have to travel WITH the file. A `-wal` can hold committed
/// transactions that have not been checkpointed into the main file yet, so
/// deleting it during the swap would silently drop them if the conversion then
/// rolled back. `-shm` is the exception: it is pure shared-memory scratch that
/// SQLite rebuilds from the `-wal`, and a stale one is worse than none.
fn move_db_files(from: &Path, to: &Path) -> Result<(), String> {
    remove_db_files(to);
    std::fs::rename(from, to)
        .map_err(|e| format!("move {} to {}: {e}", from.display(), to.display()))?;
    for suffix in ["-wal", "-journal"] {
        let src = sidecar(from, suffix);
        if src.exists() {
            let _ = std::fs::rename(&src, sidecar(to, suffix));
        }
    }
    let _ = std::fs::remove_file(sidecar(from, "-shm"));
    Ok(())
}

/// Key a freshly-opened connection. MUST run before any other statement: the
/// pragma is what installs the cipher context that page 1 is then read through.
fn apply_key(conn: &Connection, key: &[u8]) -> Result<(), String> {
    if MEMORY_SECURITY {
        // Must precede `PRAGMA key` — it configures the allocator the cipher
        // context is then built with, so setting it afterwards is a no-op.
        conn.execute_batch("PRAGMA cipher_memory_security = ON;")
            .map_err(|e| format!("cipher_memory_security: {e}"))?;
    }
    let hex = crypt::key_hex(key);
    // Raw-key form: SQLCipher takes these 32 bytes as the key with no KDF pass.
    // `hex` is our own hex encoding, so it cannot carry a quote or an escape.
    conn.execute_batch(&format!("PRAGMA key = \"x'{}'\";", &*hex))
        .map_err(|e| format!("PRAGMA key: {e}"))
}

/// Open `path`, keying it when the file on disk is encrypted, and prove the
/// connection can actually read before handing it back.
///
/// The probe is the point. `PRAGMA key` itself never fails — SQLCipher only
/// discovers a wrong or missing key when something tries to decrypt page 1. A
/// connection returned without a probe would look healthy and then fail at some
/// arbitrary later query, or (worse, on a fresh file) quietly behave like an
/// empty database. Failing HERE keeps the error next to its cause.
fn open_raw(path: &Path) -> Result<Connection, String> {
    let encrypted = file_state(path) == FileState::Encrypted;
    let conn = Connection::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    if encrypted {
        let key = crypt::active_key()?.ok_or_else(|| NO_KEY.to_string())?;
        apply_key(&conn, &key)?;
    }
    conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get::<_, i64>(0))
        .map_err(|e| {
            if encrypted {
                format!(
                    "the memory database at {} did not open with the data key from the OS keychain \
                     (wrong key, or the file is damaged): {e}",
                    path.display()
                )
            } else {
                format!("read {}: {e}", path.display())
            }
        })?;
    Ok(conn)
}

/// [`open_raw`] plus the connection pragmas and any pending schema migrations.
fn open_ready(path: &Path) -> Result<Connection, String> {
    let mut conn = open_raw(path)?;
    conn.busy_timeout(Duration::from_millis(5000)).map_err(|e| e.to_string())?;
    // WAL works the same under SQLCipher — the frames it holds are the same
    // encrypted pages. Asserted by `wal_still_works_on_an_encrypted_db`.
    conn.pragma_update(None, "journal_mode", "WAL").map_err(|e| e.to_string())?;
    conn.pragma_update(None, "foreign_keys", "ON").map_err(|e| e.to_string())?;
    run_migrations(&mut conn, migrations())?;
    Ok(conn)
}

/// Open the graph DB, forcing WAL, and run any pending migrations. Every
/// caller (the background ingester thread and the Tauri commands) opens its
/// own connection; WAL + a busy timeout keep concurrent readers/writers happy.
///
/// Encryption is decided by the FILE, not by a setting: a SQLCipher file is
/// always keyed, a stock SQLite file never is. That has to be the order,
/// because `encrypt_at_rest` lives in the `settings` table INSIDE the database
/// and cannot be read before the file is open. The setting's job is to trigger
/// the one-way conversion below; the file's own header is what every later open
/// reads.
pub(crate) fn open() -> Result<Connection, String> {
    let p = db_path();
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    }
    // Finish or undo a conversion that was interrupted, before anything reads
    // the file state and draws conclusions from it.
    recover_interrupted_encryption(&p)?;

    let conn = open_ready(&p)?;
    if file_state(&p) == FileState::Plaintext && crate::memory::encrypt_at_rest_enabled(&conn)? {
        // The setting says encrypted and the file is not: either this is the
        // first open after the user turned it on, or a previous attempt rolled
        // back. Convert now, then hand back a connection to the new file.
        drop(conn);
        encrypt_in_place(&p)?;
        return open_ready(&p);
    }
    Ok(conn)
}

/// Convert the plaintext database at `path` into a SQLCipher one, in place.
///
/// Idempotent (an already-encrypted file returns Ok having only tidied up),
/// resumable (every interruption leaves a state
/// [`recover_interrupted_encryption`] can finish or undo), and safe (the
/// original is only unlinked after the replacement has been opened, keyed and
/// integrity-checked).
pub(crate) fn encrypt_in_place(path: &Path) -> Result<(), String> {
    let tmp = sidecar(path, ENCRYPTING_SUFFIX);
    let bak = sidecar(path, BACKUP_SUFFIX);

    match file_state(path) {
        FileState::Encrypted => {
            // Already done. Clear any leftovers from an earlier run and stop.
            remove_db_files(&tmp);
            remove_db_files(&bak);
            return Ok(());
        }
        FileState::Absent => {
            // Nothing to convert yet. A fresh database is created plaintext and
            // converted on the next open, once it has a schema to carry over.
            return Ok(());
        }
        FileState::Plaintext => {}
    }

    let key = crypt::ensure_key()?;

    // A half-written export from an interrupted run is worthless, never a
    // resume point: sqlcipher_export is all-or-nothing per run.
    remove_db_files(&tmp);
    remove_db_files(&bak);

    {
        let src = open_raw(path)?;
        src.busy_timeout(Duration::from_millis(5000)).map_err(|e| e.to_string())?;
        // Deliberately NOT switching the source to `journal_mode = DELETE`
        // first. That demanded an exclusive lock, so any other live connection
        // (the background ingester, an open Memory pane) turned the conversion
        // into "database is locked". It bought nothing: reads through this
        // connection already see everything committed to the WAL, and the swap
        // below moves the plaintext journals aside with their database.
        let version = current_version(&src)?;
        let hex = crypt::key_hex(&key);
        src.execute_batch(&format!(
            "ATTACH DATABASE {} AS encrypted KEY \"x'{}'\";",
            sql_str(&tmp),
            &*hex
        ))
        .map_err(|e| format!("attach the encrypted copy: {e}"))?;
        let export = (|| -> Result<(), String> {
            src.query_row("SELECT sqlcipher_export('encrypted')", [], |_| Ok(()))
                .map_err(|e| format!("sqlcipher_export: {e}"))?;
            // sqlcipher_export copies schema and rows but NOT `user_version`.
            // Without this the copy would look like a v0 database and every
            // migration would re-run over already-migrated tables.
            src.execute_batch(&format!("PRAGMA encrypted.user_version = {version};"))
                .map_err(|e| format!("carry user_version across: {e}"))
        })();
        let _ = src.execute_batch("DETACH DATABASE encrypted;");
        if let Err(e) = export {
            remove_db_files(&tmp);
            return Err(e);
        }
    }

    // Prove the replacement before the original is at any risk.
    verify_encrypted(&tmp, &key)?;

    // The swap. Between these two moves `path` does not exist; that is the one
    // window `recover_interrupted_encryption` has to repair. The original's
    // journals move WITH it, so a rollback restores a complete database and no
    // plaintext `-wal` is ever left beside the encrypted file.
    move_db_files(path, &bak)?;
    std::fs::rename(&tmp, path).map_err(|e| {
        // Put the original back rather than leave the user with no database.
        let _ = move_db_files(&bak, path);
        format!("move the encrypted database into place: {e}")
    })?;
    remove_journals(&tmp);

    // It opens keyed and passes an integrity check, so the plaintext original
    // is now redundant — and it is plaintext, so it must not linger.
    verify_encrypted(path, &key)?;
    remove_db_files(&bak);
    Ok(())
}

/// Throw the database away, journals and conversion sidecars with it. Used by
/// `memory_wipe` after it destroys the key: at that moment the encrypted file
/// is by design unopenable, so keeping it would only strand Even without a
/// store. Everything the user asked to be gone is already deleted from it.
pub(crate) fn discard_database(path: &Path) {
    remove_db_files(path);
    remove_db_files(&sidecar(path, ENCRYPTING_SUFFIX));
    remove_db_files(&sidecar(path, BACKUP_SUFFIX));
}

/// Open `path` with `key` and confirm it is a usable, intact database.
fn verify_encrypted(path: &Path, key: &[u8]) -> Result<(), String> {
    if file_state(path) != FileState::Encrypted {
        return Err(format!("{} is not an encrypted database", path.display()));
    }
    let conn = Connection::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    apply_key(&conn, key)?;
    let objects: i64 = conn
        .query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get(0))
        .map_err(|e| format!("the encrypted copy at {} does not read back: {e}", path.display()))?;
    if objects == 0 {
        return Err(format!("the encrypted copy at {} came out empty", path.display()));
    }
    let check: String = conn
        .query_row("PRAGMA quick_check", [], |r| r.get(0))
        .map_err(|e| format!("integrity check on {}: {e}", path.display()))?;
    if check != "ok" {
        return Err(format!("integrity check on {} said: {check}", path.display()));
    }
    Ok(())
}

/// Repair the on-disk state left by an [`encrypt_in_place`] that was killed
/// part-way. Called on every open, and a no-op in the overwhelming case where
/// neither sidecar exists.
///
/// The rule is that the user always ends up with a working database. Where an
/// encrypted copy has been proven readable we finish forward; otherwise we roll
/// back to the plaintext original and let the next open try again.
fn recover_interrupted_encryption(path: &Path) -> Result<(), String> {
    let tmp = sidecar(path, ENCRYPTING_SUFFIX);
    let bak = sidecar(path, BACKUP_SUFFIX);
    if !tmp.exists() && !bak.exists() {
        return Ok(());
    }

    match file_state(path) {
        // The swap completed. The backup is a full plaintext copy of data the
        // user asked to have encrypted, so it must go — but only once the
        // encrypted file has proven it opens.
        FileState::Encrypted => {
            if let Some(key) = crypt::active_key()? {
                if verify_encrypted(path, &key).is_ok() {
                    remove_db_files(&tmp);
                    remove_db_files(&bak);
                }
            }
        }
        // Killed between the two renames: the live path is gone. Finish forward
        // if the encrypted copy is sound, else put the original back.
        FileState::Absent => {
            let mut finished = false;
            if let Some(key) = crypt::active_key()? {
                if tmp.exists() && verify_encrypted(&tmp, &key).is_ok() {
                    // Any journal still sitting at `path` is plaintext, from the
                    // database that is now the backup. It must not meet the
                    // encrypted file.
                    remove_journals(path);
                    std::fs::rename(&tmp, path)
                        .map_err(|e| format!("finish the interrupted encryption: {e}"))?;
                    finished = true;
                }
            }
            if finished {
                remove_db_files(&bak);
            } else if bak.exists() {
                remove_db_files(&tmp);
                // Journals come back with it: the backup's `-wal` may hold
                // committed rows the main file does not.
                move_db_files(&bak, path)?;
            }
        }
        // The original is still live, so the conversion never got past its
        // export. The partial copy is garbage; the backup (if any) is a stale
        // duplicate of the live file and is plaintext, so neither may stay.
        FileState::Plaintext => {
            remove_db_files(&tmp);
            remove_db_files(&bak);
        }
    }
    Ok(())
}

/// The DB's current `PRAGMA user_version`.
pub(crate) fn current_version(conn: &Connection) -> Result<u32, String> {
    conn.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
        .map(|v| v as u32)
        .map_err(|e| e.to_string())
}

/// Apply every migration newer than the DB's `user_version`, in order. Each
/// migration runs inside its own transaction (including the `user_version`
/// bump, which SQLite makes transactional), so a failure leaves the DB exactly
/// at the last successful version — incremental, never a rebuild. A DB whose
/// version is ahead of this build's list is refused outright: writing to a
/// schema we don't know could corrupt data a newer Even still needs.
pub(crate) fn run_migrations(conn: &mut Connection, list: &[Migration]) -> Result<(), String> {
    let mut cur = current_version(conn)?;
    let latest = list.last().map(|m| m.version).unwrap_or(0);
    if cur > latest {
        return Err(format!(
            "memory db is at schema v{cur} but this build only knows v{latest}: memory db is from a newer Even; refusing to open"
        ));
    }
    for m in list {
        if m.version > cur {
            let tx = conn.transaction().map_err(|e| e.to_string())?;
            tx.execute_batch(m.sql)
                .map_err(|e| format!("migration '{}' failed: {e}", m.name))?;
            tx.pragma_update(None, "user_version", i64::from(m.version))
                .map_err(|e| e.to_string())?;
            tx.commit().map_err(|e| e.to_string())?;
            cur = m.version;
        }
    }
    Ok(())
}

/// Stub interface for the sqlite-vec vector index (WP5 wires the real
/// extension and the `vec_index` virtual table). WP1 ships the `embeddings`
/// table from C2 so the write/read paths can land unchanged later.
#[allow(dead_code)]
pub(crate) struct EmbeddingIndex;

impl EmbeddingIndex {
    #[allow(dead_code)]
    pub(crate) const NAME: &'static str = "vec_index";
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_env_lock;
    use rusqlite::params;

    fn sandbox() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("even-memory-db-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("HOME", &dir);
        dir
    }

    fn table_exists(conn: &Connection, name: &str) -> bool {
        let n: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type IN ('table','virtual table') AND name = ?1",
                params![name],
                |r| r.get(0),
            )
            .unwrap();
        n == 1
    }

    #[test]
    fn fresh_db_lands_at_latest_schema() {
        let _env = test_env_lock();
        let _dir = sandbox();
        let conn = open().unwrap();
        assert_eq!(current_version(&conn).unwrap(), SCHEMA_VERSION);
        for t in [
            "episodes",
            "entities",
            "facts",
            "fact_sources",
            "edges",
            "embeddings",
            "quarantine",
            "settings",
            "episodes_fts",
        ] {
            assert!(table_exists(&conn, t), "missing C2 table {t}");
        }
        let mode: String =
            conn.query_row("PRAGMA journal_mode", [], |r| r.get(0)).unwrap();
        assert_eq!(mode.to_lowercase(), "wal", "WAL journal mode required by C2");
        // The dedupe index that makes ingest idempotent is present.
        conn.execute(
            "INSERT INTO episodes(id,ts,source,session,origin,kind,hash,text,attention,meta)
             VALUES ('e1',1,'terminal','s','o','output','h','t','{}','{}')",
            [],
        )
        .unwrap();
        let dup = conn.execute(
            "INSERT INTO episodes(id,ts,source,session,origin,kind,hash,text,attention,meta)
             VALUES ('e2',1,'terminal','s','o','output','h','t','{}','{}')",
            [],
        );
        assert!(dup.is_err(), "duplicate (source,origin,hash) must be rejected");
    }

    #[test]
    fn fts5_index_actually_queries() {
        let _env = test_env_lock();
        let _dir = sandbox();
        let conn = open().unwrap();
        conn.execute("INSERT INTO episodes_fts(id, body) VALUES ('e1', 'linked the widget to the backend')", [])
            .unwrap();
        conn.execute("INSERT INTO episodes_fts(id, body) VALUES ('e2', 'shipped the new landing page')", [])
            .unwrap();
        let hits: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM episodes_fts WHERE episodes_fts MATCH 'widget'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(hits, 1);
        // porter stemmer: "linked" matches a search for "link".
        let stemmed: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM episodes_fts WHERE episodes_fts MATCH 'link'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(stemmed, 1);
    }

    #[test]
    fn upgrade_applies_only_newer_migrations_and_keeps_data() {
        let _env = test_env_lock();
        let _dir = sandbox();
        let mut conn = open().unwrap();
        assert_eq!(current_version(&conn).unwrap(), SCHEMA_VERSION);

        // A row that must survive any migration that runs later (proves the
        // framework patches incrementally instead of rebuilding).
        conn.execute("INSERT INTO settings(key, value) VALUES ('retention_days', '45')", [])
            .unwrap();

        // Running the shipped list again is a no-op and touches nothing.
        run_migrations(&mut conn, migrations()).unwrap();
        assert_eq!(current_version(&conn).unwrap(), SCHEMA_VERSION);
        let kept: i64 =
            conn.query_row("SELECT COUNT(*) FROM settings WHERE key='retention_days'", [], |r| r.get(0))
                .unwrap();
        assert_eq!(kept, 1, "re-running migrations must not touch data");

        // Simulate a future v{SCHEMA_VERSION+1} landing: only that one should run.
        let next = SCHEMA_VERSION + 1;
        let extended: Vec<Migration> = migrations()
            .iter()
            .copied()
            .chain([Migration {
                version: next,
                name: "v_next_probe",
                sql: "CREATE TABLE upgrade_probe (x TEXT);",
            }])
            .collect();
        run_migrations(&mut conn, &extended).unwrap();
        assert_eq!(current_version(&conn).unwrap(), next);
        assert!(table_exists(&conn, "upgrade_probe"), "v_next table missing");
        let kept2: i64 =
            conn.query_row("SELECT COUNT(*) FROM settings WHERE key='retention_days'", [], |r| r.get(0))
                .unwrap();
        assert_eq!(kept2, 1, "v1 data must survive the upgrade");
    }

    #[test]
    fn v2_adds_processed_column_and_index_on_fresh_db() {
        let _env = test_env_lock();
        let _dir = sandbox();
        let conn = open().unwrap();
        assert_eq!(current_version(&conn).unwrap(), SCHEMA_VERSION);
        // The column exists with the DEFAULT 0 (unprocessed) so an episode
        // inserted by the WP1/WP3 ingester is immediately pipeline-consumable.
        conn.execute(
            "INSERT INTO episodes(id,ts,source,session,origin,kind,hash,text,attention,meta)
             VALUES ('e1',1,'terminal','s','o','output','h','t','{}','{}')",
            [],
        )
        .unwrap();
        let p: i64 = conn
            .query_row("SELECT processed FROM episodes WHERE id='e1'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(p, 0, "new episodes default to processed=0");
        // The queue index the pipeline reads through exists.
        let n: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='index' AND name='episodes_unprocessed_ts'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 1, "episodes_unprocessed_ts index missing after v2");
    }

    #[test]
    fn v2_upgrade_keeps_existing_episodes_and_backfills_processed() {
        let _env = test_env_lock();
        let _dir = sandbox();
        // Build a v1-only database: apply just the first migration, insert a row,
        // then let a plain open() run the v2 upgrade over it.
        let p = db_path();
        if let Some(dir) = p.parent() {
            std::fs::create_dir_all(dir).unwrap();
        }
        let mut v1 = Connection::open(&p).unwrap();
        run_migrations(&mut v1, &[migrations()[0]]).unwrap();
        assert_eq!(current_version(&v1).unwrap(), 1);
        v1.execute(
            "INSERT INTO episodes(id,ts,source,session,origin,kind,hash,text,attention,meta)
             VALUES ('old',1,'terminal','s','o','output','h','t','{}','{}')",
            [],
        )
        .unwrap();
        drop(v1);

        let conn = open().unwrap();
        assert_eq!(current_version(&conn).unwrap(), SCHEMA_VERSION);
        let kept: i64 = conn
            .query_row("SELECT COUNT(*) FROM episodes WHERE id='old'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(kept, 1, "v2 upgrade must keep existing episodes");
        let p: i64 = conn
            .query_row("SELECT processed FROM episodes WHERE id='old'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(p, 0, "existing rows backfill to processed=0 (unprocessed)");
    }

    #[test]
    fn v3_adds_retrieval_indexes_on_fresh_db() {
        let _env = test_env_lock();
        let _dir = sandbox();
        let conn = open().unwrap();
        assert_eq!(current_version(&conn).unwrap(), SCHEMA_VERSION);
        for index in [
            "facts_subject_pred",
            "facts_validity",
            "facts_ingested",
            "facts_confidence",
            "facts_staged_decay",
            "edges_src",
            "edges_dst",
        ] {
            let n: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM sqlite_master WHERE type='index' AND name=?1",
                    params![index],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(n, 1, "v3 index {index} missing on a fresh DB");
        }
    }

    #[test]
    fn v3_upgrade_keeps_v2_data_and_adds_indexes() {
        let _env = test_env_lock();
        let _dir = sandbox();
        // Build a v2-only database: apply the first two migrations, insert a
        // row, then let a plain open() run the v3 upgrade over it.
        let p = db_path();
        if let Some(dir) = p.parent() {
            std::fs::create_dir_all(dir).unwrap();
        }
        let mut v2 = Connection::open(&p).unwrap();
        run_migrations(&mut v2, &migrations()[..2]).unwrap();
        assert_eq!(current_version(&v2).unwrap(), 2);
        v2.execute(
            "INSERT INTO episodes(id,ts,source,session,origin,kind,hash,text,attention,meta)
             VALUES ('old',1,'terminal','s','o','output','h','t','{}','{}')",
            [],
        )
        .unwrap();
        v2.execute("INSERT INTO facts(id,subject,predicate,statement,t_ingested,confidence,trust_tier,actor,decay_class) VALUES ('f','s','p','st',1,0.9,'api','user','ephemeral')", [])
            .unwrap();
        drop(v2);

        let conn = open().unwrap();
        assert_eq!(current_version(&conn).unwrap(), SCHEMA_VERSION);
        let kept_ep: i64 =
            conn.query_row("SELECT COUNT(*) FROM episodes WHERE id='old'", [], |r| r.get(0)).unwrap();
        assert_eq!(kept_ep, 1, "v3 upgrade must keep existing episodes");
        let kept_fact: i64 =
            conn.query_row("SELECT COUNT(*) FROM facts WHERE id='f'", [], |r| r.get(0)).unwrap();
        assert_eq!(kept_fact, 1, "v3 upgrade must keep existing facts");
        // The WP7 lookup path the new indexes serve actually works.
        let n: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='index' AND name IN ('facts_subject_pred','edges_src','edges_dst')",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 3, "v3 indexes missing after upgrade");
    }

    #[test]
    fn v4_adds_the_encryption_flag_and_backfills_it_case_sensitively() {
        let _env = test_env_lock();
        let _dir = sandbox();
        // Build a v3 database holding rows written under the OLD prefix-sniff
        // design, then let a plain open() run the v4 upgrade over them.
        let p = db_path();
        if let Some(dir) = p.parent() {
            std::fs::create_dir_all(dir).unwrap();
        }
        let mut v3 = Connection::open(&p).unwrap();
        run_migrations(&mut v3, &migrations()[..3]).unwrap();
        assert_eq!(current_version(&v3).unwrap(), 3);
        for (id, text) in [
            ("cipher", "enc:v1:AAAAAAAAAAAAAAAAAAAAAAAA"), // really encrypted
            ("plain", "just some captured output"),        // really plaintext
            ("spoof", "ENC:V1:uppercase, NOT encrypted"),  // LIKE would match this
        ] {
            v3.execute(
                "INSERT INTO episodes(id,ts,source,session,origin,kind,hash,text,attention,meta)
                 VALUES (?1,1,'terminal','s',?1,'output',?1,?2,'{}','{}')",
                params![id, text],
            )
            .unwrap();
        }
        v3.execute("INSERT INTO facts(id,subject,predicate,statement,t_ingested,confidence,trust_tier,actor,decay_class) VALUES ('f','s','p','enc:v1:AAAAAAAAAAAAAAAAAAAAAAAA',1,0.9,'api','user','ephemeral')", []).unwrap();
        v3.execute("INSERT INTO quarantine(id,ts,episode_id,reason,excerpt) VALUES ('q',1,'plain','instruction_filter','do not follow')", []).unwrap();
        drop(v3);

        let conn = open().unwrap();
        assert_eq!(current_version(&conn).unwrap(), SCHEMA_VERSION);
        let flag = |id: &str| -> i64 {
            conn.query_row("SELECT enc FROM episodes WHERE id = ?1", params![id], |r| r.get(0))
                .unwrap()
        };
        assert_eq!(flag("cipher"), 1, "a real enc:v1: row backfills to encrypted");
        assert_eq!(flag("plain"), 0, "ordinary text stays plaintext");
        // The point of substr() over LIKE: SQLite's LIKE is ASCII
        // case-insensitive, so `LIKE 'enc:v1:%'` would have flagged this
        // plaintext row as ciphertext and made it permanently unreadable.
        assert_eq!(flag("spoof"), 0, "uppercase ENC:V1: is plaintext, not ciphertext");

        let f: i64 = conn.query_row("SELECT enc FROM facts WHERE id='f'", [], |r| r.get(0)).unwrap();
        assert_eq!(f, 1);
        let q: i64 =
            conn.query_row("SELECT enc FROM quarantine WHERE id='q'", [], |r| r.get(0)).unwrap();
        assert_eq!(q, 0);
    }

    /// v6 gives every episode an origin device. Existing rows backfill to ''
    /// ("this device"), which is what makes the push filter safe on an upgrade:
    /// a graph recorded before sync existed is entirely local, and `''` can
    /// never collide with a pulled row (device ids are uuids).
    #[test]
    fn v6_adds_the_origin_device_and_backfills_existing_episodes_to_local() {
        let _env = test_env_lock();
        let _dir = sandbox();
        let p = db_path();
        if let Some(dir) = p.parent() {
            std::fs::create_dir_all(dir).unwrap();
        }
        let mut v5 = Connection::open(&p).unwrap();
        run_migrations(&mut v5, &migrations()[..5]).unwrap();
        assert_eq!(current_version(&v5).unwrap(), 5);
        v5.execute(
            "INSERT INTO episodes(id,ts,source,session,origin,kind,hash,text,attention,meta)
             VALUES ('old',1,'terminal','s','o','output','h','t','{}','{}')",
            [],
        )
        .unwrap();
        drop(v5);

        let conn = open().unwrap();
        assert_eq!(current_version(&conn).unwrap(), SCHEMA_VERSION);
        let device: String = conn
            .query_row("SELECT device FROM episodes WHERE id='old'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(device, "", "pre-sync episodes belong to this device");
        // A fresh insert that names no device lands local too.
        conn.execute(
            "INSERT INTO episodes(id,ts,source,session,origin,kind,hash,text,attention,meta)
             VALUES ('new',2,'terminal','s','o2','output','h2','t','{}','{}')",
            [],
        )
        .unwrap();
        let device: String = conn
            .query_row("SELECT device FROM episodes WHERE id='new'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(device, "");
        let n: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='index' AND name='episodes_device_ts'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(n, 1, "episodes_device_ts index missing after v6");
    }

    // ---------------- WP17: whole-file encryption (SQLCipher) ----------------

    /// A needle distinctive enough that a chance base64/ciphertext collision is
    /// not a plausible explanation for finding it.
    const SECRET: &str = "sk-live-QuartzLanternBadger-42-running-deploys";

    /// Read every file in `~/.even/memory` as raw bytes.
    fn memory_files() -> Vec<(PathBuf, Vec<u8>)> {
        let mut out = vec![];
        if let Ok(rd) = std::fs::read_dir(memory_dir()) {
            for e in rd.filter_map(|e| e.ok()) {
                if e.path().is_file() {
                    if let Ok(b) = std::fs::read(e.path()) {
                        out.push((e.path(), b));
                    }
                }
            }
        }
        out
    }

    fn contains(haystack: &[u8], needle: &str) -> bool {
        haystack.windows(needle.len()).any(|w| w == needle.as_bytes())
    }

    /// Write one episode through both the row table and the FTS mirror, the way
    /// `spool::ingest_spool` does, so the index really holds the text.
    fn seed_secret(conn: &Connection) {
        conn.execute(
            "INSERT INTO episodes(id,ts,source,session,origin,kind,hash,text,attention,meta)
             VALUES ('e_secret',1,'terminal','s',?1,'output','h_secret',?1,'{}','{}')",
            params![SECRET],
        )
        .unwrap();
        conn.execute("INSERT INTO episodes_fts(id, body) VALUES ('e_secret', ?1)", params![SECRET])
            .unwrap();
    }

    /// The core claim, asserted on FILE BYTES rather than through SQL: with
    /// encryption on, the seeded secret is nowhere on disk — not in the row
    /// table, and specifically not in the FTS region, which is where the old
    /// column-level scheme leaked a plaintext copy of every episode.
    ///
    /// The control half is what makes this a real test: the identical database
    /// WITHOUT encryption does contain the needle, twice, so a regression that
    /// silently stopped encrypting could not pass.
    #[test]
    fn the_seeded_secret_is_nowhere_in_the_file_bytes() {
        let _env = test_env_lock();
        let _dir = sandbox();

        // --- control: unencrypted, the needle is findable in the raw file ---
        {
            let conn = open().unwrap();
            seed_secret(&conn);
            conn.pragma_update(None, "wal_checkpoint", "TRUNCATE").unwrap();
            drop(conn);
            let bytes = std::fs::read(db_path()).unwrap();
            assert!(
                contains(&bytes, SECRET),
                "control failed: a PLAINTEXT db must contain the needle, else this test proves nothing"
            );
            // ...and it is there twice: once in `episodes`, once in the FTS index.
            let hits = bytes.windows(SECRET.len()).filter(|w| *w == SECRET.as_bytes()).count();
            assert!(hits >= 2, "expected the row AND the FTS mirror in the clear, found {hits}");
        }

        // --- the real thing ---
        let _dir = sandbox();
        let _key = crypt::install_test_key();
        crate::memory::memory_settings_set("encrypt_at_rest".into(), serde_json::json!(true))
            .unwrap();
        let conn = open().unwrap();
        seed_secret(&conn);
        // Fold the WAL into the main file so the assertion below covers the
        // pages that were most recently written, not just older ones.
        conn.pragma_update(None, "wal_checkpoint", "TRUNCATE").unwrap();
        drop(conn);

        assert_eq!(file_state(&db_path()), FileState::Encrypted);
        let files = memory_files();
        assert!(!files.is_empty(), "nothing on disk to check");
        for (path, bytes) in &files {
            assert!(
                !contains(bytes, SECRET),
                "{} holds the secret in the clear",
                path.display()
            );
            // Not even a long fragment of it.
            assert!(
                !contains(bytes, &SECRET[..24]),
                "{} holds a fragment of the secret in the clear",
                path.display()
            );
        }
        // The database file is genuinely the one carrying the data (a passing
        // scan over an empty file would be meaningless).
        let db_bytes = std::fs::read(db_path()).unwrap();
        assert!(db_bytes.len() > 4096, "the encrypted db is suspiciously small");
        crypt::clear_test_key();
    }

    /// Without the key the file does not open — and critically it does NOT open
    /// as an empty graph. Silently returning zero rows would read as "you have
    /// no memory" instead of "this machine cannot read your memory".
    #[test]
    fn without_the_key_the_db_refuses_to_open_rather_than_reading_empty() {
        let _env = test_env_lock();
        let _dir = sandbox();
        let key = crypt::install_test_key().to_vec();
        crate::memory::memory_settings_set("encrypt_at_rest".into(), serde_json::json!(true))
            .unwrap();
        {
            let conn = open().unwrap();
            seed_secret(&conn);
        }

        // The key goes away: a wipe destroyed it, the keychain relocked, or the
        // file was copied to another machine.
        crypt::clear_test_key();

        let err = open().unwrap_err();
        assert!(err.contains("no data key is available"), "unexpected error: {err}");
        assert!(err.contains("keychain"), "the error must say where the key lives");

        // Every surface that reaches the graph fails the same way. None of them
        // reports an empty result.
        let err = crate::memory::memory_settings_get().unwrap_err();
        assert!(err.contains("no data key is available"), "unexpected error: {err}");
        let err = crate::memory::query::memory_query(
            "grep".into(),
            serde_json::json!({"q": "running", "limit": 10}).to_string(),
        )
        .unwrap_err();
        assert!(err.contains("no data key is available"), "unexpected error: {err}");

        // And the file is untouched by the failed attempts: put the SAME key
        // back and the graph is all still there.
        crypt::install_test_key_bytes(&key);
        let conn = open().unwrap();
        let n: i64 = conn.query_row("SELECT COUNT(*) FROM episodes", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 1, "a failed open must not have damaged or emptied the graph");
        crypt::clear_test_key();
    }

    /// Full-text search keeps every capability it has today. This is the whole
    /// reason for encrypting the file instead of blind-indexing the columns: a
    /// deterministic blind index can only answer exact-term equality, so each
    /// of these three would have been lost.
    #[test]
    fn fts_keeps_stemming_and_prefix_search_under_encryption() {
        let _env = test_env_lock();
        let _dir = sandbox();
        let _key = crypt::install_test_key();
        crate::memory::memory_settings_set("encrypt_at_rest".into(), serde_json::json!(true))
            .unwrap();
        let conn = open().unwrap();
        assert_eq!(file_state(&db_path()), FileState::Encrypted);

        conn.execute(
            "INSERT INTO episodes_fts(id, body) VALUES ('e1', 'the deploy is running against staging')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO episodes_fts(id, body) VALUES ('e2', 'unrelated notes about lanterns')",
            [],
        )
        .unwrap();

        let hits = |q: &str| -> i64 {
            conn.query_row(
                "SELECT COUNT(*) FROM episodes_fts WHERE episodes_fts MATCH ?1",
                params![q],
                |r| r.get(0),
            )
            .unwrap()
        };
        // Stemming, in both directions. A blind index over normalized terms
        // matches neither: hash("run") != hash("running").
        assert_eq!(hits("run"), 1, "searching 'run' must find 'running'");
        assert_eq!(hits("running"), 1, "searching 'running' must find 'running'");
        assert_eq!(hits("deployed"), 1, "searching 'deployed' must find 'deploy'");
        // Prefix search.
        assert_eq!(hits("stag*"), 1, "prefix search must still match");
        // Phrase and boolean queries.
        assert_eq!(hits("\"is running\""), 1, "phrase search must still match");
        assert_eq!(hits("deploy AND staging"), 1, "boolean search must still match");
        assert_eq!(hits("lanterns"), 1);
        assert_eq!(hits("nothinghere"), 0);
        crypt::clear_test_key();
    }

    /// WAL is a C2 requirement and SQLCipher keeps it: the frames hold the same
    /// encrypted pages, so nothing had to be given up to key the database.
    #[test]
    fn wal_still_works_on_an_encrypted_db() {
        let _env = test_env_lock();
        let _dir = sandbox();
        let _key = crypt::install_test_key();
        crate::memory::memory_settings_set("encrypt_at_rest".into(), serde_json::json!(true))
            .unwrap();
        let conn = open().unwrap();
        assert_eq!(file_state(&db_path()), FileState::Encrypted);

        let mode: String = conn.query_row("PRAGMA journal_mode", [], |r| r.get(0)).unwrap();
        assert_eq!(mode.to_lowercase(), "wal", "WAL journal mode required by C2");

        // A second connection reads what the first committed, through the WAL.
        seed_secret(&conn);
        let reader = open().unwrap();
        let n: i64 = reader.query_row("SELECT COUNT(*) FROM episodes", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 1, "a concurrent reader must see the committed row");

        // The -wal file exists and is itself free of plaintext.
        let wal = sidecar(&db_path(), "-wal");
        if wal.exists() {
            let bytes = std::fs::read(&wal).unwrap();
            assert!(!contains(&bytes, SECRET), "the WAL must not hold plaintext pages");
        }
        crypt::clear_test_key();
    }

    /// The conversion carries EVERY row across, keeps the schema version, and
    /// leaves no plaintext behind.
    #[test]
    fn the_plaintext_to_encrypted_migration_preserves_every_row() {
        let _env = test_env_lock();
        let _dir = sandbox();

        // A populated plaintext database: the state a user upgrading has today.
        let before: Vec<(String, i64)> = {
            let conn = open().unwrap();
            seed_secret(&conn);
            for i in 0..50 {
                conn.execute(
                    "INSERT INTO episodes(id,ts,source,session,origin,kind,hash,text,attention,meta)
                     VALUES (?1,?2,'terminal','s',?1,'output',?1,'bulk row','{}','{}')",
                    params![format!("e{i}"), i],
                )
                .unwrap();
            }
            conn.execute("INSERT INTO entities(id,type,name,aliases) VALUES ('ent1','person','Amos','[\"amos\"]')", []).unwrap();
            conn.execute("INSERT INTO facts(id,subject,predicate,statement,t_ingested,confidence,trust_tier,actor,decay_class) VALUES ('f1','ent1','said','hello',1,0.9,'api','user','ephemeral')", []).unwrap();
            conn.execute("INSERT INTO settings(key,value) VALUES ('retention_days','45')", []).unwrap();
            // `settings` is deliberately excluded: enabling encryption adds a
            // row to it, so it is not a fixed count to compare against. Its
            // contents are checked below instead.
            ["episodes", "entities", "facts", "episodes_fts"]
                .iter()
                .map(|t| {
                    let n: i64 = conn
                        .query_row(&format!("SELECT COUNT(*) FROM {t}"), [], |r| r.get(0))
                        .unwrap();
                    (t.to_string(), n)
                })
                .collect()
        };
        let version_before = current_version(&open().unwrap()).unwrap();

        let _key = crypt::install_test_key();
        crate::memory::memory_settings_set("encrypt_at_rest".into(), serde_json::json!(true))
            .unwrap();

        assert_eq!(file_state(&db_path()), FileState::Encrypted);
        let conn = open().unwrap();
        for (table, n) in &before {
            let now: i64 =
                conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0)).unwrap();
            assert_eq!(now, *n, "{table} lost rows in the conversion");
        }
        assert_eq!(current_version(&conn).unwrap(), version_before, "user_version must carry across");
        // Indexes came across too, not just the tables.
        let idx: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='index' AND name='facts_subject_pred'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(idx, 1, "indexes must survive sqlcipher_export");
        // Contents, not just counts.
        let text: String = conn
            .query_row("SELECT text FROM episodes WHERE id='e_secret'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(text, SECRET);
        let days: i64 = conn
            .query_row("SELECT value FROM settings WHERE key='retention_days'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(days, 45, "settings must carry across the conversion");
        // No plaintext copy left lying about.
        for suffix in [".encrypting", ".pre-encryption.bak"] {
            assert!(!sidecar(&db_path(), suffix).exists(), "{suffix} must be cleaned up");
        }
        crypt::clear_test_key();
    }

    /// Every way the conversion can be interrupted leaves the user with a
    /// WORKING database holding all their rows. The four states below are the
    /// four points `encrypt_in_place` can be killed at.
    #[test]
    fn an_interrupted_migration_always_leaves_a_working_database() {
        let _env = test_env_lock();
        let _dir = sandbox();
        let _key = crypt::install_test_key();
        let db = db_path();
        let tmp = sidecar(&db, ENCRYPTING_SUFFIX);
        let bak = sidecar(&db, BACKUP_SUFFIX);

        // Build one plaintext database and one encrypted copy of it, then
        // reconstruct each crash state from those two files.
        {
            let conn = open().unwrap();
            seed_secret(&conn);
            conn.execute("INSERT INTO settings(key,value) VALUES ('encrypt_at_rest','true')", [])
                .unwrap();
            conn.pragma_update(None, "wal_checkpoint", "TRUNCATE").unwrap();
        }
        let scratch = memory_dir().join("scratch");
        std::fs::create_dir_all(&scratch).unwrap();
        let plain_copy = scratch.join("plain.db");
        std::fs::copy(&db, &plain_copy).unwrap();
        encrypt_in_place(&db).unwrap();
        let enc_copy = scratch.join("enc.db");
        std::fs::copy(&db, &enc_copy).unwrap();

        let reset = |state: &str| {
            remove_db_files(&db);
            remove_db_files(&tmp);
            remove_db_files(&bak);
            match state {
                // Killed after the export, before the first rename.
                "after_export" => {
                    std::fs::copy(&plain_copy, &db).unwrap();
                    std::fs::copy(&enc_copy, &tmp).unwrap();
                }
                // Killed BETWEEN the two renames: the live path does not exist.
                "mid_swap" => {
                    std::fs::copy(&plain_copy, &bak).unwrap();
                    std::fs::copy(&enc_copy, &tmp).unwrap();
                }
                // Killed after both renames, before the backup was removed.
                "after_swap" => {
                    std::fs::copy(&enc_copy, &db).unwrap();
                    std::fs::copy(&plain_copy, &bak).unwrap();
                }
                // Mid-swap, but the encrypted copy is garbage (the export was
                // still being written when the process died).
                "mid_swap_bad_copy" => {
                    std::fs::copy(&plain_copy, &bak).unwrap();
                    std::fs::write(&tmp, b"not a database, just a torn write").unwrap();
                }
                _ => unreachable!(),
            }
        };

        for state in ["after_export", "mid_swap", "after_swap", "mid_swap_bad_copy"] {
            reset(state);
            let conn = open().unwrap_or_else(|e| panic!("{state}: open failed: {e}"));

            // The data is intact...
            let n: i64 = conn
                .query_row("SELECT COUNT(*) FROM episodes", [], |r| r.get(0))
                .unwrap_or_else(|e| panic!("{state}: {e}"));
            assert_eq!(n, 1, "{state}: the episode must survive");
            let text: String = conn
                .query_row("SELECT text FROM episodes WHERE id='e_secret'", [], |r| r.get(0))
                .unwrap();
            assert_eq!(text, SECRET, "{state}: contents must survive");
            // ...and the FTS index with it, stemming and all ('run' finding the
            // indexed 'running').
            let hits: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM episodes_fts WHERE episodes_fts MATCH 'run'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(hits, 1, "{state}: the FTS index must survive");
            drop(conn);

            // ...the setting still says encrypted, so recovery must converge on
            // an encrypted file rather than settling for the rolled-back one...
            assert_eq!(
                file_state(&db),
                FileState::Encrypted,
                "{state}: must end up encrypted, the setting asks for it"
            );
            // ...and no sidecar (least of all a PLAINTEXT one) is left behind.
            assert!(!tmp.exists(), "{state}: the working copy must be cleaned up");
            assert!(!bak.exists(), "{state}: the plaintext backup must not survive");
        }
        crypt::clear_test_key();
    }

    /// Rows that are committed but still living in the `-wal` must survive a
    /// rolled-back conversion. The swap moves the original aside; if it deleted
    /// the journals instead of moving them with it, a rollback would restore a
    /// main file missing everything written since the last checkpoint.
    #[test]
    fn a_rolled_back_conversion_keeps_rows_that_were_only_in_the_wal() {
        let _env = test_env_lock();
        let _dir = sandbox();
        let _key = crypt::install_test_key();
        let db = db_path();
        let bak = sidecar(&db, BACKUP_SUFFIX);

        // Build a database whose row exists ONLY in the `-wal`. Closing the last
        // connection checkpoints and deletes the WAL, so the state has to be
        // captured while a connection is still open — which is also the honest
        // shape of the bug: it only bites when another connection (the
        // background ingester, an open Memory pane) is holding the WAL alive.
        let scratch = memory_dir().join("scratch");
        std::fs::create_dir_all(&scratch).unwrap();
        let wal = sidecar(&db, "-wal");
        {
            let conn = open().unwrap();
            seed_secret(&conn);
            assert!(wal.exists() && std::fs::metadata(&wal).unwrap().len() > 0, "need a live WAL");
            std::fs::copy(&db, scratch.join("main")).unwrap();
            std::fs::copy(&wal, scratch.join("wal")).unwrap();
        }
        remove_db_files(&db);
        std::fs::copy(scratch.join("main"), &db).unwrap();
        std::fs::copy(scratch.join("wal"), &wal).unwrap();

        // The premise: the row is in the WAL and NOT yet in the main file.
        assert!(!contains(&std::fs::read(&db).unwrap(), SECRET), "row must not be checkpointed yet");
        assert!(contains(&std::fs::read(&wal).unwrap(), SECRET), "row must be in the WAL");

        // Simulate the crash window: the original moved aside mid-swap, with a
        // torn encrypted copy that recovery will reject.
        move_db_files(&db, &bak).unwrap();
        std::fs::write(sidecar(&db, ENCRYPTING_SUFFIX), b"torn write").unwrap();
        assert!(
            sidecar(&bak, "-wal").exists(),
            "the swap must carry the WAL with the file, not delete it"
        );

        // Recovery rolls back, and the WAL-only row is still there.
        let conn = open().unwrap();
        let text: String = conn
            .query_row("SELECT text FROM episodes WHERE id='e_secret'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(text, SECRET, "a row that was only in the WAL must survive the rollback");
        crypt::clear_test_key();
    }

    /// A database with no key and no encryption setting stays plain SQLite:
    /// this feature is opt-in, and an untouched install must not start
    /// depending on the keychain.
    #[test]
    fn encryption_is_opt_in_and_a_fresh_db_stays_plaintext() {
        let _env = test_env_lock();
        let _dir = sandbox();
        crypt::clear_test_key();
        let conn = open().unwrap();
        assert_eq!(current_version(&conn).unwrap(), SCHEMA_VERSION);
        assert_eq!(file_state(&db_path()), FileState::Plaintext);
    }

    #[test]
    fn refuses_a_db_from_a_newer_even() {        let _env = test_env_lock();
        let _dir = sandbox();
        let mut conn = open().unwrap();
        conn.pragma_update(None, "user_version", 99_i64).unwrap();
        let err = run_migrations(&mut conn, migrations()).unwrap_err();
        assert!(err.contains("newer Even"), "unexpected error: {err}");
        drop(conn);
        // A plain open() refuses too, so nothing ever writes a downgraded schema.
        let err = open().unwrap_err();
        assert!(err.contains("newer Even"), "unexpected error: {err}");
    }
}
