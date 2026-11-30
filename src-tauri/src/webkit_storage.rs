//! WebKit localStorage housekeeping: checkpoint runaway write-ahead logs.
//!
//! WebKit keeps each site's localStorage in a `localstorage.sqlite3` database
//! in WAL mode and, in practice, almost never checkpoints it. A site that
//! rewrites a key on a timer (Paperclip's heartbeat on localhost:3100) grew one
//! WAL to 1.8 GB, and several others sat at tens of megabytes, all under
//! `~/Library/WebKit/<bundle id>/`:
//!
//!   WebsiteData/Default/<hash>/<hash>/LocalStorage/          (app + default store)
//!   WebsiteDataStore/<uuid>/Origins/<hash>/<hash>/LocalStorage/  (per-Space stores)
//!
//! SQLite's WAL is multi-process safe, so a `PRAGMA wal_checkpoint(TRUNCATE)`
//! from our own connection while WebKit's networking process holds the db open
//! merges the log into the database and truncates it, losing nothing. A short
//! busy_timeout means a store WebKit is busy writing is skipped and retried on
//! the next sweep instead of blocking. Nothing is ever deleted.
//!
//! Runs on its own background thread: one sweep shortly after startup, then
//! every 30 minutes, since a polling site regrows its log.
//!
//! macOS only. WebKitGTK (Linux) keeps localStorage in a different layout and
//! WebView2 (Windows) uses Chromium's LevelDB, neither of which has this WAL,
//! so on those platforms `start` is a no-op.

use std::path::{Path, PathBuf};
#[cfg(target_os = "macos")]
use std::time::Duration;

const WAL_NAME: &str = "localstorage.sqlite3-wal";
/// Logs under this are normal working size and not worth touching.
const THRESHOLD: u64 = 32 * 1024 * 1024;
/// Deep enough for `WebsiteDataStore/<uuid>/Origins/<h>/<h>/LocalStorage/<file>`
/// with a little slack, shallow enough that a stray symlink loop cannot run away.
const MAX_DEPTH: usize = 8;

/// Every `localstorage.sqlite3-wal` under `root` larger than `threshold`, with
/// its size. Unreadable directories are skipped, not errors.
pub fn oversized_wals(root: &Path, threshold: u64) -> Vec<(PathBuf, u64)> {
    let mut out = Vec::new();
    walk(root, 0, threshold, &mut out);
    out
}

fn walk(dir: &Path, depth: usize, threshold: u64, out: &mut Vec<(PathBuf, u64)>) {
    if depth > MAX_DEPTH {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        // file_type() does not follow symlinks, so a link never leads us out.
        let Ok(ft) = entry.file_type() else { continue };
        let path = entry.path();
        if ft.is_dir() {
            walk(&path, depth + 1, threshold, out);
        } else if ft.is_file() && entry.file_name() == WAL_NAME {
            if let Ok(meta) = entry.metadata() {
                if meta.len() > threshold {
                    out.push((path, meta.len()));
                }
            }
        }
    }
}

/// Checkpoint the database that owns `wal` and truncate the log. Returns the
/// WAL size afterwards. Errors (busy, corrupt, vanished) are reported, never
/// acted on.
pub fn checkpoint(wal: &Path) -> Result<u64, String> {
    use rusqlite::{Connection, OpenFlags};
    let name = wal.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    let db = wal.with_file_name(name.strip_suffix("-wal").ok_or("not a -wal file")?);
    // NO_CREATE: if the database is gone, there is nothing to merge into.
    let conn = Connection::open_with_flags(
        &db,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|e| format!("open {}: {e}", db.display()))?;
    conn.busy_timeout(std::time::Duration::from_millis(500))
        .map_err(|e| format!("busy_timeout: {e}"))?;
    // Returns (busy, log frames, checkpointed frames). busy = 1 means a reader
    // or writer held it and the truncate did not complete; try again next sweep.
    let (busy, _log, _done): (i64, i64, i64) = conn
        .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .map_err(|e| format!("checkpoint {}: {e}", db.display()))?;
    drop(conn);
    if busy != 0 {
        return Err(format!("checkpoint {}: database busy", db.display()));
    }
    Ok(std::fs::metadata(wal).map(|m| m.len()).unwrap_or(0))
}

/// One pass over every LocalStorage directory under `root`. Returns bytes freed.
pub fn sweep(root: &Path, threshold: u64) -> u64 {
    let mut freed = 0;
    for (wal, before) in oversized_wals(root, threshold) {
        match checkpoint(&wal) {
            Ok(after) => {
                let gained = before.saturating_sub(after);
                freed += gained;
                eprintln!(
                    "[webkit-storage] checkpointed {} ({} MB -> {} MB)",
                    wal.display(),
                    before / (1024 * 1024),
                    after / (1024 * 1024)
                );
            }
            Err(e) => eprintln!("[webkit-storage] skipped: {e}"),
        }
    }
    freed
}

/// Start the background sweeper for this app's WebKit data (`identifier` is
/// the bundle id, so Even Dev sweeps its own store, not the release app's).
#[cfg(target_os = "macos")]
pub fn start(identifier: &str) {
    let Ok(home) = crate::home_var() else { return };
    let base = PathBuf::from(home).join("Library").join("WebKit").join(identifier);
    let _ = std::thread::Builder::new().name("webkit-storage".into()).spawn(move || {
        // Let startup (webview creation, session restore) settle first.
        std::thread::sleep(Duration::from_secs(60));
        loop {
            let mut freed = 0;
            // Only the localStorage trees: ContentRuleLists and the rest are not ours.
            for sub in ["WebsiteData", "WebsiteDataStore"] {
                freed += sweep(&base.join(sub), THRESHOLD);
            }
            if freed > 0 {
                eprintln!("[webkit-storage] freed {} MB of localStorage logs", freed / (1024 * 1024));
            }
            std::thread::sleep(Duration::from_secs(30 * 60));
        }
    });
}

#[cfg(not(target_os = "macos"))]
pub fn start(_identifier: &str) {}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::Connection;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("even-webkit-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    /// A real WAL-mode localstorage db whose log has grown (autocheckpoint off),
    /// left open the way WebKit holds it.
    fn grown_db(dir: &Path) -> Connection {
        std::fs::create_dir_all(dir).unwrap();
        let conn = Connection::open(dir.join("localstorage.sqlite3")).unwrap();
        conn.query_row("PRAGMA journal_mode=WAL", [], |_| Ok(())).unwrap();
        conn.execute_batch(
            "PRAGMA wal_autocheckpoint=0;
             CREATE TABLE ItemTable (key TEXT UNIQUE ON CONFLICT REPLACE, value BLOB NOT NULL);",
        )
        .unwrap();
        for i in 0..200 {
            conn.execute("INSERT INTO ItemTable VALUES ('heartbeat', ?1)", [format!("{i:0>2000}")])
                .unwrap();
        }
        conn
    }

    #[test]
    fn finds_only_oversized_logs_in_the_webkit_layout() {
        let root = tmp("walk");
        let big = root.join("WebsiteDataStore/u1/Origins/h/h/LocalStorage");
        let small = root.join("WebsiteData/Default/h/h/LocalStorage");
        let _a = grown_db(&big);
        std::fs::create_dir_all(&small).unwrap();
        std::fs::write(small.join(WAL_NAME), b"tiny").unwrap();
        // Same size but the wrong name: not a localStorage log.
        std::fs::write(small.join("other.sqlite3-wal"), vec![0u8; 100_000]).unwrap();

        let found = oversized_wals(&root, 1024);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].0.starts_with(&big));
        assert!(found[0].1 > 1024);
        assert!(oversized_wals(&root, u64::MAX - 1).is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn checkpoint_truncates_the_log_without_losing_data() {
        let root = tmp("ckpt");
        let dir = root.join("WebsiteData/Default/h/h/LocalStorage");
        let held = grown_db(&dir); // still open, like WebKit's connection
        let wal = dir.join(WAL_NAME);
        assert!(std::fs::metadata(&wal).unwrap().len() > 100_000);

        assert!(sweep(&root, 1024) > 100_000);
        assert_eq!(std::fs::metadata(&wal).unwrap().len(), 0);
        let v: String = held
            .query_row("SELECT value FROM ItemTable WHERE key='heartbeat'", [], |r| r.get(0))
            .unwrap();
        assert!(v.ends_with("199"));
        drop(held);
        let fresh = Connection::open(dir.join("localstorage.sqlite3")).unwrap();
        let n: i64 = fresh.query_row("SELECT count(*) FROM ItemTable", [], |r| r.get(0)).unwrap();
        assert_eq!(n, 1);
        let _ = std::fs::remove_dir_all(&root);
    }
}
