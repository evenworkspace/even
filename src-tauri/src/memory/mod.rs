//! Even Memory — the Even Graph store (WP1).
//!
//! Local, on-device memory of the user's work in Even, per the design doc
//! (`docs/even-memory-design.md`) and build-plan contracts C1/C2/C3
//! (`docs/even-memory-build-plan.md`). This module is the storage spine:
//!
//!   - [`db`] — WAL SQLite store at `~/.even/memory/graph.db`, ordered
//!     incremental `user_version` migrations, every C2 table + the
//!     `episodes_fts` FTS5 index.
//!   - [`corrections`] — J4: correction pairs become `agent_behavior` entities
//!     and, at a threshold, staged skill offers (never auto-applied).
//!   - [`crypt`] — encryption at rest: the OS-keychain data key that SQLCipher
//!     uses to encrypt the whole `graph.db` file (WP10, rebuilt in WP17).
//!   - [`spool`] — drains `~/.even/memory/spool/*.jsonl` C1 events
//!     (validate, dedupe by hash per source+origin, insert, delete consumed
//!     files).
//!   - [`redact`] — the Rust twin of `src/lib/redact.ts` +
//!     `recorderCore.ts` secret patterns, applied defensively at ingest.
//!   - [`retention`] — per-source retention sweeps + the C2 deletion cascade.
//!   - [`export`] — the "yours forever" export (design principle 7): the whole
//!     graph streamed out to a folder of plain markdown + JSONL.
//!
//! `memory::start` runs the ingester + sweeper on a background thread from
//! `.setup`. The `memory_status` / `memory_settings_get` / `memory_settings_set`
//! / `memory_wipe` commands are the WP1 slice of the C3 surface trio; retrieval,
//! the `even-graph` MCP server, grants and audit wiring land in WP7/WP8.

pub(crate) mod cleanup;
pub(crate) mod corrections;
pub(crate) mod crypt;
pub(crate) mod db;
pub(crate) mod export;
pub(crate) mod extract;
#[cfg(test)]
mod journeys;
pub(crate) mod pipeline;
pub(crate) mod query;
pub(crate) mod redact;
pub(crate) mod retention;
pub(crate) mod spool;
pub(crate) mod sync;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::{json, Value};
use tauri::AppHandle;

/// Serialises the DB write paths (background ingester, pipeline scheduler,
/// settings writes, wipe) so they never interleave across connections,
/// mirroring the todos.rs pattern.
pub(crate) fn write_lock() -> &'static Mutex<()> {
    static L: OnceLock<Mutex<()>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(()))
}

/// Episode ids look like `ep_<hex-ms>-<seq>` (the design doc's `ep_…`).
pub(crate) fn mint_episode_id() -> String {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    format!("ep_{:x}-{:x}", now_ms(), n)
}

pub(crate) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

// ---------- background worker ----------

/// Managed-policy gate for the memory worker. False when a fleet admin set
/// `memory_disabled`; [`start`] then refuses to run ingest, retention, or the
/// pipeline (and skips the capture-source projection so capture stays off).
/// Existing data is left untouched. Extracted so the gate is unit-testable.
pub(crate) fn memory_policy_gate(policy: &crate::policy::Policy) -> bool {
    !policy.memory_disabled
}

/// Start the background memory worker: drains the spool, runs retention
/// sweeps, and (every 5 min) runs one graph-pipeline batch when enabled.
/// Called once from `.setup`, mirroring `bridge::start`. Best-effort: any
/// failure is logged and retried next loop.
pub fn start(_app: AppHandle) {
    if !memory_policy_gate(crate::policy::get()) {
        eprintln!("[memory] disabled by managed policy (memory_disabled); ingest/pipeline not started");
        return;
    }
    std::thread::spawn(|| {
        // Reflect the settings table into the producers' settings.json once at
        // boot, so the capture gate matches the table even if the file was
        // deleted or edited while Even was closed.
        {
            let _g = write_lock().lock().unwrap_or_else(|e| e.into_inner());
            match db::open() {
                Ok(conn) => {
                    if let Err(e) = project_capture_json(&conn) {
                        eprintln!("[memory] settings projection failed: {e}");
                    }
                }
                Err(e) => eprintln!("[memory] db open failed: {e}"),
            }
        }
        loop {
            let _g = write_lock().lock().unwrap_or_else(|e| e.into_inner());
            match db::open() {
                Ok(conn) => {
                    match spool::ingest_spool(&conn) {
                        Ok(r) => {
                            if r.inserted + r.duplicates + r.malformed + r.files_consumed > 0 {
                                eprintln!("[memory] ingest: {r:?}");
                            }
                            *last_ingest().lock().unwrap_or_else(|e| e.into_inner()) = IngestStats {
                                at_ms: now_ms(),
                                files_consumed: r.files_consumed,
                                inserted: r.inserted,
                                duplicates: r.duplicates,
                                malformed: r.malformed,
                            };
                        }
                        Err(e) => eprintln!("[memory] ingest error: {e}"),
                    }
                    match retention::sweep_retention(&conn) {
                        Ok(r) => {
                            if r.episodes_deleted + r.facts_deleted + r.fact_sources_deleted > 0 {
                                eprintln!("[memory] sweep: {r:?}");
                            }
                            *last_sweep().lock().unwrap_or_else(|e| e.into_inner()) = SweepStats {
                                at_ms: now_ms(),
                                episodes_deleted: r.episodes_deleted,
                                facts_deleted: r.facts_deleted,
                                fact_sources_deleted: r.fact_sources_deleted,
                            };
                        }
                        Err(e) => eprintln!("[memory] sweep error: {e}"),
                    }
                }
                Err(e) => eprintln!("[memory] db open failed: {e}"),
            }
            drop(_g);
            std::thread::sleep(Duration::from_secs(5));
        }
    });
    // WP5: the graph pipeline. Slower cadence (5 min) than ingest — it is a
    // consolidation pass, never per-keystroke (design §3).
    std::thread::spawn(pipeline::scheduler_loop);
    // WP19: encrypted multi-device sync. Its own thread so a slow or hanging
    // server delays only sync, never ingest or consolidation. It does nothing
    // at all until the user turns `sync.enabled` on AND signs in.
    std::thread::spawn(sync::scheduler_loop);
}

// ---------- observable state ----------

#[derive(Clone, Default, Serialize)]
pub(crate) struct IngestStats {
    pub at_ms: i64,
    pub files_consumed: u64,
    pub inserted: u64,
    pub duplicates: u64,
    pub malformed: u64,
}

#[derive(Clone, Default, Serialize)]
pub(crate) struct SweepStats {
    pub at_ms: i64,
    pub episodes_deleted: u64,
    pub facts_deleted: u64,
    pub fact_sources_deleted: u64,
}

fn last_ingest() -> &'static Mutex<IngestStats> {
    static S: OnceLock<Mutex<IngestStats>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(IngestStats::default()))
}

fn last_sweep() -> &'static Mutex<SweepStats> {
    static S: OnceLock<Mutex<SweepStats>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(SweepStats::default()))
}

// ---------- C3 commands (WP1 slice) ----------

#[derive(Serialize)]
pub struct MemoryStatus {
    pub db_path: String,
    /// Size of the database file on disk, for the "on disk" figure in the UI.
    pub db_bytes: u64,
    pub schema_version: u32,
    pub counts: Value,
    pub last_ingest: IngestStats,
    pub last_sweep: SweepStats,
    pub spool_pending_files: u64,
}

/// Mark every episode unprocessed so the pipeline distils them again.
///
/// Facts are derived data: the episodes are the record. So when extraction
/// improves, or when facts are lost while their episodes survive, the honest
/// repair is to re-derive rather than to mourn. Returns how many episodes were
/// queued; the pipeline picks them up on its next idle pass.
#[tauri::command]
pub fn memory_reprocess() -> Result<Value, String> {
    let _g = write_lock().lock().unwrap_or_else(|e| e.into_inner());
    let conn = db::open()?;
    let queued = conn
        .execute("UPDATE episodes SET processed = 0 WHERE processed = 1", [])
        .map_err(|e| format!("reprocess: {e}"))?;
    Ok(json!({ "ok": true, "episodes_queued": queued }))
}

#[tauri::command]
pub fn memory_status() -> Result<MemoryStatus, String> {
    let conn = db::open()?;
    Ok(MemoryStatus {
        db_path: db::db_path().display().to_string(),
        db_bytes: std::fs::metadata(db::db_path()).map(|m| m.len()).unwrap_or(0),
        schema_version: db::current_version(&conn).unwrap_or(0),
        counts: table_counts(&conn)?,
        last_ingest: last_ingest().lock().unwrap_or_else(|e| e.into_inner()).clone(),
        last_sweep: last_sweep().lock().unwrap_or_else(|e| e.into_inner()).clone(),
        spool_pending_files: spool::pending_files().unwrap_or(0),
    })
}

#[tauri::command]
pub fn memory_settings_get() -> Result<Value, String> {
    let conn = db::open()?;
    let mut out = serde_json::Map::new();
    let mut stmt = conn
        .prepare("SELECT key, value FROM settings")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, rusqlite::types::Value>(1)?))
        })
        .map_err(|e| e.to_string())?;
    for row in rows {
        let (k, raw) = row.map_err(|e| e.to_string())?;
        if let Some(val) = sqlite_value_to_json(raw) {
            out.insert(k, val);
        }
    }
    Ok(Value::Object(out))
}

/// Rehydrate a `settings.value` cell to JSON. The column is declared `JSON`,
/// which gives it NUMERIC affinity: bare numbers come back as INTEGER/REAL
/// while objects and quoted strings stay TEXT — handle every shape.
fn sqlite_value_to_json(raw: rusqlite::types::Value) -> Option<Value> {
    match raw {
        rusqlite::types::Value::Integer(i) => Some(json!(i)),
        rusqlite::types::Value::Real(f) => Some(json!(f)),
        rusqlite::types::Value::Text(s) => serde_json::from_str(&s).ok(),
        rusqlite::types::Value::Null => Some(Value::Null),
        rusqlite::types::Value::Blob(_) => None,
    }
}

/// Read one settings row as JSON (`None` when the key is absent).
pub(crate) fn read_setting_json(conn: &rusqlite::Connection, key: &str) -> Result<Option<Value>, String> {
    let mut stmt = conn
        .prepare("SELECT value FROM settings WHERE key = ?1")
        .map_err(|e| e.to_string())?;
    let mut rows = stmt
        .query_map(rusqlite::params![key], |r| r.get::<_, rusqlite::types::Value>(0))
        .map_err(|e| e.to_string())?;
    if let Some(row) = rows.next() {
        return Ok(sqlite_value_to_json(row.map_err(|e| e.to_string())?));
    }
    Ok(None)
}

/// Whether encryption-at-rest is currently enabled (settings table, default
/// OFF). When on, new writes to the sensitive text columns are AES-256-GCM
/// encrypted and reads transparently decrypt via the sniff (see [`crypt`]).
pub(crate) fn encrypt_at_rest_enabled(conn: &rusqlite::Connection) -> Result<bool, String> {
    Ok(read_setting_json(conn, "encrypt_at_rest")?
        .and_then(|v| v.as_bool())
        .unwrap_or(false))
}

/// Upsert one settings row. Table names come from our own schema (never user
/// input), so no SQL injection surface.
#[tauri::command]
pub fn memory_settings_set(key: String, value: Value) -> Result<(), String> {
    let key = key.trim();
    if key.is_empty() {
        return Err("settings key must be non-empty".into());
    }
    if key == "retention_days" || key.starts_with("retention_days.") {
        let n = value.as_i64().or_else(|| value.as_f64().map(|f| f as i64));
        match n {
            Some(n) if n >= 1 => {}
            _ => return Err("retention_days must be a number >= 1".into()),
        }
    }
    // WP11: sync is off until the user says otherwise, and a managed fleet can
    // forbid it outright. Validated here so the flag can never be a string or a
    // number that `sync_enabled`'s `as_bool` would quietly read as "off" (or,
    // worse, that some later reader would read as "on").
    if key == "sync.enabled" {
        let on = value.as_bool().ok_or("sync.enabled must be a boolean")?;
        if on && !sync::sync_policy_gate(crate::policy::get()) {
            return Err("memory sync is disabled by your organization's policy".into());
        }
    }
    // WP10: enabling encryption-at-rest materializes the data key FIRST (so no
    // write can ever hit a state where the flag is on but no key exists).
    // Disabling stops NEW encryption only; existing ciphertext stays encrypted
    // and keeps reading via the sniff, so the toggle is non-destructive.
    // WP17: `encrypt_at_rest` now means the WHOLE FILE, so the toggle is no
    // longer symmetric and the two directions are handled separately.
    //
    // ON materializes the data key first (no write may ever land in a state
    // where the flag is on but no key exists), then converts the file below.
    //
    // OFF is REFUSED while the file is encrypted. There is no in-place reverse
    // conversion, and accepting the write anyway would leave the setting saying
    // "off" over a database that is still ciphertext and still needs the
    // keychain to open — the UI would be reporting a security property that is
    // not true. Refusing keeps the setting honest and names the way out.
    let mut encrypt_now = false;
    if key == "encrypt_at_rest" {
        let on = value.as_bool().ok_or("encrypt_at_rest must be a boolean")?;
        if on {
            crypt::ensure_key()?;
            encrypt_now = true;
        } else if db::file_state(&db::db_path()) == db::FileState::Encrypted {
            return Err(
                "the memory database file is encrypted, and turning encrypt_at_rest off cannot \
                 decrypt it in place: the key is what opens the file at all. To go back to a \
                 plaintext graph, export it first (Export in the Memory pane), then run a wipe \
                 (which destroys the key and starts a fresh unencrypted database), then re-import \
                 the export. The setting has been left ON."
                    .into(),
            );
        }
    }
    let _g = write_lock().lock().unwrap_or_else(|e| e.into_inner());
    let conn = db::open()?;
    conn.execute(
        "INSERT INTO settings(key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        rusqlite::params![key, value.to_string()],
    )
    .map_err(|e| e.to_string())?;
    if key == "sources" || key.starts_with("sources.") || key == "browser" {
        project_capture_json(&conn)?;
    }
    // Convert here, at the explicit moment the user asked for it, rather than
    // leaving it to whichever background pass opens the DB next: this is where
    // a failure can be reported to the person who can act on it. Still holding
    // the write lock, so no other writer can commit into the plaintext file
    // between the export and the swap and have its rows dropped. `db::open`
    // retries the conversion anyway, so a crash in the middle self-heals.
    if encrypt_now {
        drop(conn);
        db::encrypt_in_place(&db::db_path())?;
    }
    Ok(())
}

/// Project the capture policy from the settings table to
/// `~/.even/memory/settings.json` `{"sources":{...},"browser":{...}}`, which
/// the capture producers poll (`memory_capture::source_enabled` and
/// `memory_capture::browser_capture_decision`). The table is the source of
/// truth and the JSON file is only ever this projection of it. Written
/// atomically (temp file + rename) so a producer never reads a torn file.
/// A `sources` object row is applied first, then `sources.<name>` rows
/// overlay it; values coerce to bool (anything non-bool fails closed).
///
/// `browser` (mode + allowlist/blocklist) MUST be projected alongside: the
/// capture-controls pane writes it as a settings row, and the producer reads
/// its allowlist only from this file. Projecting `sources` alone rewrote the
/// file without it, so every browser page failed the consent check no matter
/// what the user allowlisted, and browser capture never fired (caught by the
/// J1/J7 journeys). Non-object values are dropped so the producer's
/// fail-closed default (allowlist mode, empty allowlist) stands.
fn project_capture_json(conn: &rusqlite::Connection) -> Result<(), String> {
    let mut sources = serde_json::Map::new();
    let mut stmt = conn
        .prepare("SELECT key, value FROM settings WHERE key = 'sources' OR key LIKE 'sources.%' ORDER BY key")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map([], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, rusqlite::types::Value>(1)?))
        })
        .map_err(|e| e.to_string())?;
    for row in rows {
        let (k, raw) = row.map_err(|e| e.to_string())?;
        let Some(val) = sqlite_value_to_json(raw) else { continue };
        if k == "sources" {
            if let Value::Object(map) = val {
                for (name, v) in map {
                    sources.insert(name, json!(v.as_bool().unwrap_or(false)));
                }
            }
        } else if let Some(name) = k.strip_prefix("sources.") {
            sources.insert(name.to_string(), json!(val.as_bool().unwrap_or(false)));
        }
    }
    let mut projection = serde_json::Map::new();
    projection.insert("sources".to_string(), Value::Object(sources));
    if let Some(browser @ Value::Object(_)) = read_setting_json(conn, "browser")? {
        projection.insert("browser".to_string(), browser);
    }
    let dir = db::memory_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    let tmp = dir.join("settings.json.tmp");
    let body = Value::Object(projection).to_string();
    std::fs::write(&tmp, body).map_err(|e| format!("write {}: {e}", tmp.display()))?;
    std::fs::rename(&tmp, dir.join("settings.json"))
        .map_err(|e| format!("publish settings.json: {e}"))?;
    Ok(())
}

/// Wipe all recorded memory: episodes (and their FTS index), facts, entities,
/// edges, embeddings, quarantine, and every not-yet-ingested spool file (both
/// `.jsonl` and claimed `.jsonl.consuming`) — otherwise wiped content would
/// re-materialise on the next sweep. Capture preferences (`settings`) are kept
/// so the user isn't force-logged-out of their own choices.
///
/// WP10: the data key is destroyed too, so wiped ciphertext is unrecoverable
/// even from file slack. If the `encrypt_at_rest` setting stays on, the next
/// write lazily recreates a fresh key for future data.
///
/// WP11: pass `endpoint` when the user is signed in and the graph has been
/// synced. Clearing the local tables while a complete encrypted copy sits in
/// `memory_sync_blobs` — openable by a DEK this machine still holds, and ready
/// to be pulled back the next time sync runs — is not forgetting anything. The
/// result says exactly what happened to that copy:
///
///   - `cloud.cleared: true`  — the server confirmed the delete.
///   - `cloud.cleared: false` with an `error` — the copy is STILL THERE. The
///     local wipe went through, the remote one did not, and the caller is told
///     so rather than shown a green tick.
///   - `cloud.skipped: true`  — no endpoint was passed, so nothing was tried.
///
/// It does not wipe the OTHER devices. Another machine that still holds the
/// graph will republish it on its next push, which is the honest behaviour: a
/// wipe is about this device and the copy it put in the cloud.
#[tauri::command]
pub async fn memory_wipe(endpoint: Option<sync::SyncEndpoint>) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || memory_wipe_blocking(endpoint))
        .await
        .map_err(|e| e.to_string())?
}

fn memory_wipe_blocking(endpoint: Option<sync::SyncEndpoint>) -> Result<Value, String> {
    let _g = write_lock().lock().unwrap_or_else(|e| e.into_inner());
    let conn = db::open()?;
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
    let tables = [
        "episodes_fts", "episodes", "fact_sources", "facts", "entities", "edges",
        "embeddings", "quarantine",
    ];
    for table in tables {
        tx.execute_batch(&format!("DELETE FROM {table}"))
            .map_err(|e| format!("wipe {table}: {e}"))?;
    }
    tx.commit().map_err(|e| e.to_string())?;
    let mut spool_files_deleted = 0u64;
    if let Ok(rd) = std::fs::read_dir(db::spool_dir()) {
        for path in rd.filter_map(|e| e.ok()).map(|e| e.path()) {
            if !path.is_file() {
                continue;
            }
            match std::fs::remove_file(&path) {
                Ok(()) => spool_files_deleted += 1,
                Err(e) => eprintln!("[memory] wipe could not delete {}: {e}", path.display()),
            }
        }
    }
    // Destroying the key is the point of a wipe: it makes anything the deleted
    // rows left behind in file slack unrecoverable. Under whole-file encryption
    // that has a consequence the old column-level scheme did not have — the
    // file itself stops being openable. So carry the settings out first, drop
    // the now-unopenable file, and rebuild an empty database around them. What
    // the user asked for (their memory is gone, and gone irrecoverably) holds,
    // and Even still has a working store on the next open.
    // `value` is declared JSON, which gives it NUMERIC affinity: bare numbers
    // come back INTEGER/REAL while objects and quoted strings stay TEXT. Carry
    // the raw `Value` across rather than a String, so `retention_days` survives
    // a wipe instead of failing the type conversion.
    let settings: Vec<(String, rusqlite::types::Value)> = {
        let mut stmt = conn.prepare("SELECT key, value FROM settings").map_err(|e| e.to_string())?;
        let rows = stmt
            .query_map([], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, rusqlite::types::Value>(1)?))
            })
            .map_err(|e| e.to_string())?;
        rows.collect::<Result<_, _>>().map_err(|e| e.to_string())?
    };
    let was_encrypted = db::file_state(&db::db_path()) == db::FileState::Encrypted;
    drop(conn);

    let key_destroyed = crypt::destroy_key().is_ok();

    if was_encrypted {
        db::discard_database(&db::db_path());
        // A fresh plaintext database, then the settings back into it. If
        // `encrypt_at_rest` is among them it is still on, so this open converts
        // the new file under a NEWLY minted key — encryption survives the wipe,
        // and the key that could read the old bytes does not.
        let conn = db::open()?;
        for (k, v) in &settings {
            conn.execute(
                "INSERT INTO settings(key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                rusqlite::params![k, v],
            )
            .map_err(|e| format!("restore setting '{k}' after wipe: {e}"))?;
        }
        drop(conn);
        let re_encrypt = settings.iter().any(|(k, v)| {
            k == "encrypt_at_rest" && matches!(v, rusqlite::types::Value::Text(s) if s.trim() == "true")
        });
        if re_encrypt {
            crypt::ensure_key()?;
            db::encrypt_in_place(&db::db_path())?;
        }
    }
    // The cloud half. Reported honestly: a wipe that silently left a full
    // encrypted copy on the server would be the worst kind of green tick.
    //
    // Opens its own connection: the encrypted branch above discards and
    // recreates the database, so the handle this function started with may no
    // longer refer to the live file.
    let cloud = match endpoint {
        Some(endpoint) => {
            let conn = db::open()?;
            let transport = sync::SupabaseTransport::new(endpoint);
            let report = sync::forget(&conn, &transport)?;
            json!({
                "skipped": false,
                "cleared": report.cloud_cleared,
                "blobs_deleted": report.blobs_deleted,
                "error": report.error,
            })
        }
        None => json!({
            "skipped": true,
            "cleared": false,
            "reason": "not signed in, so the synced copy (if any) was not touched",
        }),
    };
    let ok = cloud["skipped"].as_bool() == Some(true) || cloud["cleared"].as_bool() == Some(true);

    Ok(json!({
        // False when the local wipe succeeded but the cloud copy survived, so a
        // caller that only looks at `ok` still cannot be told a comfortable lie.
        "ok": ok,
        "tables_cleared": tables.len(),
        "spool_files_deleted": spool_files_deleted,
        "settings_kept": true,
        "key_destroyed": key_destroyed,
        "cloud": cloud,
        "database_recreated": was_encrypted,
    }))
}

/// Make sure the graph database FILE is encrypted, converting it if it is not.
/// Idempotent: on an already-encrypted database it reports and does nothing.
///
/// This used to walk every row encrypting three text columns. Under whole-file
/// encryption there is nothing for a per-row pass to do — converting the file
/// carries every existing row across with it, indexes and the `episodes_fts`
/// mirror included, in one `sqlcipher_export`. So the command keeps its name
/// and its place in the C3 surface but now drives (and reports on) the file
/// conversion, which is the only "encrypt what is already there" step left.
///
/// REFUSES when `encrypt_at_rest` is off, unchanged: the setting is the gate,
/// and converting the file behind a setting that says "not encrypted" would
/// leave the UI lying in the other direction.
#[tauri::command]
pub fn memory_encrypt_existing() -> Result<Value, String> {
    let _g = write_lock().lock().unwrap_or_else(|e| e.into_inner());
    let conn = db::open()?;
    if !encrypt_at_rest_enabled(&conn)? {
        return Err(
            "encrypt_at_rest is off: turn encryption at rest on first. Converting the database file \
             while the setting says encryption is off would leave the two disagreeing about a \
             security property"
                .into(),
        );
    }
    let path = db::db_path();
    let already = db::file_state(&path) == db::FileState::Encrypted;
    drop(conn);
    db::encrypt_in_place(&path)?;
    let counts = {
        let conn = db::open()?;
        table_counts(&conn)?
    };
    Ok(json!({
        "whole_file_encrypted": true,
        "already_encrypted": already,
        "converted": !already,
        // Every row is inside the encrypted file — no per-table split to report
        // any more, because no row is left out of the coverage.
        "rows": counts,
    }))
}

fn table_counts(conn: &rusqlite::Connection) -> Result<Value, String> {
    let mut out = serde_json::Map::new();
    for table in ["episodes", "entities", "facts", "fact_sources", "edges", "embeddings", "quarantine"] {
        let n: i64 = conn
            .query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
            .unwrap_or(0);
        out.insert(table.to_string(), json!(n));
    }
    // WP5 additions: pipeline queue depth and staged (awaiting user review) facts.
    out.insert(
        "episodes_unprocessed".to_string(),
        json!(conn
            .query_row("SELECT COUNT(*) FROM episodes WHERE processed = 0", [], |r| r.get(0))
            .unwrap_or(0)),
    );
    out.insert(
        "staged_facts".to_string(),
        json!(conn
            .query_row("SELECT COUNT(*) FROM facts WHERE staged = 1", [], |r| r.get(0))
            .unwrap_or(0)),
    );
    Ok(Value::Object(out))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_env_lock;

    fn sandbox() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("even-memory-cmds-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("HOME", &dir);
        dir
    }

    /// The seeded fact statement. Long and distinctive on purpose: the
    /// encryption tests assert the plaintext is ABSENT from the stored cell,
    /// and a short needle matches base64 by chance (a 2-character needle hits
    /// roughly 1% of the time in ~40 base64 characters).
    const SEED_STATEMENT: &str = "amos shipped the oauth redirect fix on Thursday";

    fn seed(conn: &rusqlite::Connection) {
        conn.execute(
            "INSERT INTO episodes(id, ts, source, session, origin, kind, hash, text, attention, meta)
             VALUES ('e1', 1, 'terminal', 's', 'o', 'output', 'h', 't', '{}', '{}')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO facts(id, subject, predicate, statement, t_ingested, confidence, trust_tier, actor, decay_class)
             VALUES ('f1', 's', 'p', ?1, 1, 0.9, 'api', 'user', 'ephemeral')",
            rusqlite::params![SEED_STATEMENT],
        )
        .unwrap();
        conn.execute("INSERT INTO fact_sources(fact_id, episode_id) VALUES ('f1', 'e1')", [])
            .unwrap();
    }

    #[test]
    fn settings_roundtrip_and_validation() {
        let _env = test_env_lock();
        let _dir = sandbox();
        memory_settings_set("retention_days".into(), json!(45)).unwrap();
        memory_settings_set("retention_days.terminal".into(), json!(30)).unwrap();
        memory_settings_set("capture_mode".into(), json!("allowlist")).unwrap();

        let got = memory_settings_get().unwrap();
        assert_eq!(got["retention_days"], 45);
        assert_eq!(got["retention_days.terminal"], 30);
        assert_eq!(got["capture_mode"], "allowlist");

        assert!(memory_settings_set("".into(), json!(1)).is_err(), "empty key rejected");
        assert!(memory_settings_set("retention_days".into(), json!("soon")).is_err());
        assert!(memory_settings_set("retention_days".into(), json!(0)).is_err());
        // Update in place.
        memory_settings_set("retention_days".into(), json!(365)).unwrap();
        assert_eq!(memory_settings_get().unwrap()["retention_days"], 365);
    }

    #[test]
    fn status_reports_counts_and_schema() {
        let _env = test_env_lock();
        let _dir = sandbox();
        let conn = db::open().unwrap();
        seed(&conn);
        let status = memory_status().unwrap();
        assert_eq!(status.schema_version, db::SCHEMA_VERSION);
        assert_eq!(status.counts["episodes"], 1);
        assert_eq!(status.counts["facts"], 1);
        assert_eq!(status.counts["fact_sources"], 1);
        // WP5 additions: pipeline queue depth + staged count.
        assert_eq!(status.counts["episodes_unprocessed"], 1, "seeded episode is unprocessed");
        assert_eq!(status.counts["staged_facts"], 0);
        assert_eq!(status.spool_pending_files, 0);
        assert!(status.db_path.contains("graph.db"));
    }

    #[test]
    fn wipe_clears_data_but_keeps_settings() {
        let _env = test_env_lock();
        let _dir = sandbox();
        let conn = db::open().unwrap();
        seed(&conn);
        conn.execute("INSERT INTO settings(key, value) VALUES ('capture_mode', '\"allowlist\"')", [])
            .unwrap();
        assert_eq!(table_counts(&conn).unwrap()["episodes"], 1);
        // Not-yet-ingested spool files (fresh and mid-claim) go with the wipe.
        std::fs::create_dir_all(db::spool_dir()).unwrap();
        std::fs::write(db::spool_dir().join("terminal.jsonl"), "pending\n").unwrap();
        std::fs::write(db::spool_dir().join("agent.jsonl.consuming"), "claimed\n").unwrap();

        let out = memory_wipe_blocking(None).unwrap();
        assert_eq!(out["ok"], true);
        assert_eq!(out["spool_files_deleted"], 2);
        assert!(
            std::fs::read_dir(db::spool_dir()).unwrap().next().is_none(),
            "wipe empties the spool dir"
        );
        // With no session there is nothing to reach the server with, and the
        // result says that rather than implying the cloud copy is gone.
        assert_eq!(out["cloud"]["skipped"], true);
        assert_eq!(out["cloud"]["cleared"], false);
        assert!(out["cloud"]["reason"].is_string(), "a skip must explain itself");

        let counts = table_counts(&db::open().unwrap()).unwrap();
        for t in ["episodes", "facts", "fact_sources", "entities", "edges", "embeddings", "quarantine"] {
            assert_eq!(counts[t], 0, "{t} not cleared");
        }
        let settings = memory_settings_get().unwrap();
        assert_eq!(settings["capture_mode"], "allowlist", "wipe keeps capture settings");
    }

    #[test]
    fn settings_set_projects_sources_to_the_capture_json() {
        let _env = test_env_lock();
        let _dir = sandbox();
        memory_settings_set("sources".into(), json!({"terminal": true, "browser": false})).unwrap();
        let path = db::memory_dir().join("settings.json");
        let got: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(got, json!({"sources": {"terminal": true, "browser": false}}));

        // Per-source keys overlay the sources object in the projection.
        memory_settings_set("sources.todo".into(), json!(true)).unwrap();
        let got: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(got["sources"]["todo"], true);
        assert_eq!(got["sources"]["terminal"], true);
        assert_eq!(got["sources"]["browser"], false);

        // Boot-time projection reflects the table even after the file is gone.
        std::fs::remove_file(&path).unwrap();
        project_capture_json(&db::open().unwrap()).unwrap();
        let got: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(got["sources"]["terminal"], true);
        assert_eq!(got["sources"]["todo"], true);
    }

    #[test]
    fn mint_episode_ids_are_unique_and_prefixed() {
        let mut seen = std::collections::HashSet::new();
        for _ in 0..100 {
            let id = mint_episode_id();
            assert!(id.starts_with("ep_"), "id must carry the ep_ prefix for the fact shape");
            assert!(seen.insert(id), "ids must be unique");
        }
    }

    #[test]
    fn policy_gate_blocks_memory_start() {
        use crate::policy::Policy;
        // Unmanaged: memory runs.
        assert!(!Policy::default().memory_disabled);
        // Managed fleet: the start() gate refuses.
        let blocked = Policy { memory_disabled: true, ..Policy::default() };
        assert!(!memory_policy_gate(&blocked), "memory_disabled must block the worker");
    }

    /// Turning `encrypt_at_rest` on converts the EXISTING database, carrying
    /// every row across, and `memory_encrypt_existing` is the idempotent
    /// re-run of that same conversion.
    #[test]
    fn enabling_encryption_converts_the_existing_database_and_is_idempotent() {
        let _env = test_env_lock();
        let _dir = sandbox();
        let _key = crypt::install_test_key();

        // Seed a PLAINTEXT database first — the state a user upgrading into
        // this build actually has on disk.
        {
            let conn = db::open().unwrap();
            seed(&conn);
            conn.execute("INSERT INTO quarantine(id, ts, episode_id, reason, excerpt) VALUES ('q1', 1, 'e1', 'instruction_filter', 'do not follow')", [])
                .unwrap();
        }
        assert_eq!(db::file_state(&db::db_path()), db::FileState::Plaintext);
        let before = table_counts(&db::open().unwrap()).unwrap();

        memory_settings_set("encrypt_at_rest".into(), json!(true)).unwrap();

        // The file converted, and every row came with it.
        assert_eq!(db::file_state(&db::db_path()), db::FileState::Encrypted);
        let conn = db::open().unwrap();
        assert_eq!(table_counts(&conn).unwrap(), before, "the conversion must preserve every row");
        assert_eq!(
            db::current_version(&conn).unwrap(),
            db::SCHEMA_VERSION,
            "user_version must survive sqlcipher_export, or every migration re-runs"
        );

        // Contents survive verbatim, readable through the key.
        let stored: String = conn
            .query_row("SELECT statement FROM facts WHERE id='f1'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(stored, SEED_STATEMENT);
        let got = crate::memory::query::memory_query("facts".into(), json!({"limit": 10}).to_string())
            .unwrap();
        assert_eq!(got["facts"][0]["statement"], SEED_STATEMENT);

        // Re-running is a no-op that says so, and the sidecars are cleaned up.
        drop(conn);
        let r = memory_encrypt_existing().unwrap();
        assert_eq!(r["whole_file_encrypted"], true);
        assert_eq!(r["already_encrypted"], true);
        assert_eq!(r["converted"], false);
        for suffix in [".encrypting", ".pre-encryption.bak"] {
            let mut s = db::db_path().into_os_string();
            s.push(suffix);
            assert!(!std::path::PathBuf::from(s).exists(), "{suffix} must not survive");
        }
        crypt::clear_test_key();
    }

    /// Rows the PREVIOUS build wrote are column-encrypted `enc:v1:` cells. The
    /// write path stopped producing them, but the read path must keep opening
    /// them or a user upgrading would find their existing memory unreadable.
    #[test]
    fn legacy_column_encrypted_rows_still_read_after_the_switch() {
        let _env = test_env_lock();
        let _dir = sandbox();
        let key = crypt::install_test_key();

        let conn = db::open().unwrap();
        seed(&conn);
        let legacy = crypt::encrypt_field(&key, "f_legacy", "the old scheme wrote this").unwrap();
        conn.execute(
            "INSERT INTO facts(id, subject, predicate, statement, t_ingested, confidence, trust_tier, actor, decay_class, enc)
             VALUES ('f_legacy', 'ent_amos', 'said', ?1, 2, 0.9, 'api', 'user', 'ephemeral', 1)",
            rusqlite::params![legacy],
        )
        .unwrap();
        drop(conn);

        // Encrypting the file carries those cells across untouched...
        memory_settings_set("encrypt_at_rest".into(), json!(true)).unwrap();
        let conn = db::open().unwrap();
        let (stored, enc): (String, i64) = conn
            .query_row("SELECT statement, enc FROM facts WHERE id='f_legacy'", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!(enc, 1, "the legacy row keeps its flag");
        assert!(crypt::is_encrypted(&stored));

        // ...and the read path still opens them, alongside plaintext rows.
        let got = crate::memory::query::memory_query("facts".into(), json!({"limit": 10}).to_string())
            .unwrap();
        let statements: Vec<&str> = got["facts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["statement"].as_str().unwrap_or(""))
            .collect();
        assert!(statements.contains(&"the old scheme wrote this"), "legacy cell must decrypt");
        assert!(statements.contains(&SEED_STATEMENT), "plaintext rows read alongside them");
        crypt::clear_test_key();
    }

    /// Converting the file behind a setting that says "not encrypted" would
    /// leave the two disagreeing about a security property, in the direction
    /// where the UI under-reports. The setting is the gate.
    #[test]
    fn encrypt_existing_refuses_while_encryption_is_disabled() {
        let _env = test_env_lock();
        let _dir = sandbox();
        crypt::clear_test_key();
        let conn = db::open().unwrap();
        seed(&conn);

        // Default is OFF (the setting has never been written).
        let err = memory_encrypt_existing().unwrap_err();
        assert!(err.contains("encrypt_at_rest is off"), "unexpected error: {err}");
        assert_eq!(crypt::key_status(), crypt::KeyStatus::Absent, "refusing must not mint a key");
        assert_eq!(
            db::file_state(&db::db_path()),
            db::FileState::Plaintext,
            "refusing must not convert the file"
        );

        // Explicitly off is refused too.
        memory_settings_set("encrypt_at_rest".into(), json!(false)).unwrap();
        assert!(memory_encrypt_existing().is_err());

        // On: the conversion runs.
        drop(conn);
        let _key = crypt::install_test_key();
        memory_settings_set("encrypt_at_rest".into(), json!(true)).unwrap();
        let r = memory_encrypt_existing().unwrap();
        assert_eq!(r["whole_file_encrypted"], true);
        assert_eq!(db::file_state(&db::db_path()), db::FileState::Encrypted);
        crypt::clear_test_key();
    }

    /// Turning the setting OFF must not silently leave a still-encrypted file
    /// behind a setting that claims otherwise. There is no in-place reverse
    /// conversion, so the write is refused and the way out is named.
    #[test]
    fn disabling_encryption_is_refused_rather_than_silently_lying() {
        let _env = test_env_lock();
        let _dir = sandbox();
        let _key = crypt::install_test_key();
        {
            let conn = db::open().unwrap();
            seed(&conn);
        }
        memory_settings_set("encrypt_at_rest".into(), json!(true)).unwrap();
        assert_eq!(db::file_state(&db::db_path()), db::FileState::Encrypted);

        let err = memory_settings_set("encrypt_at_rest".into(), json!(false)).unwrap_err();
        assert!(err.contains("cannot decrypt it in place"), "unexpected error: {err}");
        assert!(err.contains("export"), "the error must name the way out");

        // The setting really was left ON, and the file really is still encrypted.
        let conn = db::open().unwrap();
        assert!(encrypt_at_rest_enabled(&conn).unwrap(), "the setting must not have flipped");
        assert_eq!(db::file_state(&db::db_path()), db::FileState::Encrypted);
        crypt::clear_test_key();
    }

    #[test]
    fn wipe_destroys_the_key() {
        let _env = test_env_lock();
        let _dir = sandbox();
        let _key = crypt::install_test_key();
        assert_eq!(crypt::key_status(), crypt::KeyStatus::Present);
        let out = memory_wipe_blocking(None).unwrap();
        assert_eq!(out["ok"], true);
        assert_eq!(out["key_destroyed"], true);
        assert_eq!(crypt::key_status(), crypt::KeyStatus::Absent, "wipe must destroy the key");
        crypt::clear_test_key();
    }

    /// A wipe of an ENCRYPTED database still destroys the key — that is what
    /// makes the deleted rows unrecoverable from file slack — but destroying it
    /// also makes the file itself unopenable. So the wipe rebuilds: settings
    /// carried over, encryption still on, under a NEW key.
    #[test]
    fn wipe_of_an_encrypted_db_leaves_a_working_encrypted_db_under_a_new_key() {
        let _env = test_env_lock();
        let _dir = sandbox();
        let first = crypt::install_test_key().to_vec();
        {
            let conn = db::open().unwrap();
            seed(&conn);
            conn.execute("INSERT INTO settings(key, value) VALUES ('retention_days', '45')", [])
                .unwrap();
        }
        memory_settings_set("encrypt_at_rest".into(), json!(true)).unwrap();
        assert_eq!(db::file_state(&db::db_path()), db::FileState::Encrypted);

        let out = tauri::async_runtime::block_on(memory_wipe(None)).unwrap();
        assert_eq!(out["key_destroyed"], true);
        assert_eq!(out["database_recreated"], true);

        // Still encrypted, still openable, and empty.
        assert_eq!(db::file_state(&db::db_path()), db::FileState::Encrypted);
        let conn = db::open().unwrap();
        let n: i64 = conn.query_row("SELECT COUNT(*) FROM facts", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 0, "the wipe must actually have emptied the graph");

        // Settings survived, encryption included.
        assert!(encrypt_at_rest_enabled(&conn).unwrap(), "encryption must survive a wipe");
        // `value` has NUMERIC affinity, so a bare number comes back INTEGER.
        let days: i64 = conn
            .query_row("SELECT value FROM settings WHERE key='retention_days'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(days, 45);

        // The key is a NEW one: the bytes that could read the wiped file are gone.
        let now = crypt::active_key().unwrap().expect("a fresh key must exist");
        assert_ne!(now.to_vec(), first, "the wipe must not reuse the destroyed key");
        crypt::clear_test_key();
    }
}

