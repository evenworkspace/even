//! Hang recorder: an always-on watchdog for UI stalls.
//!
//! HANG LOG LOCATION: ~/.even/logs/hangs/
//!   hangs.jsonl      one JSON object per stall (rotated to hangs.1.jsonl past ~1 MB)
//!   hang-<ms>.txt    a `/usr/bin/sample` stack dump of the whole process (macOS)
//!
//! A background thread posts a no-op to the main thread every 250 ms and times
//! how long it takes to run. Sync Tauri commands, tao event handling and every
//! AppKit callback share that thread, so a slow one shows up here. A stall over
//! 1 s is logged; over 2.5 s the recorder also spawns `sample <pid> 2` while the
//! stall is still happening (at most once per 5 minutes), so the dump shows what
//! the main thread was stuck in. The webview reports its own long tasks / frame
//! gaps through `hang_report`, logged with `"source": "webview"`.
//!
//! Reading a line:
//!   {"ts":1760000000000,"iso":"2026-10-08T12:00:00Z","source":"main",
//!    "state":"recovered","ms":3120,"sample":"/Users/.../hang-1760000000000.txt"}
//!   source  "main" (main-thread watchdog), "webview" (JS long task / frame gap),
//!           "sampler" (the sample tool failed; see "error")
//!   state   "ongoing" is written when a sample starts (so a hang you force-quit
//!           still leaves a trace); "recovered" when the main thread came back
//!   ms      how long the main thread / JS was blocked
//! In a sample file, read "Thread 0" or "com.apple.main-thread" top-down: the
//! deepest frames with the highest counts are where it was stuck.
//!
//! The watchdog never blocks the main thread and never waits on it: the posted
//! closure only stores two atomics, and while a ping is outstanding no new one
//! is posted, so a long stall cannot queue a pile of work behind itself.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tauri::AppHandle;

const TICK: Duration = Duration::from_millis(250);
const STALL_MS: u64 = 1_000;
const SAMPLE_AFTER_MS: u64 = 2_500;
#[cfg(target_os = "macos")]
const SAMPLE_COOLDOWN: Duration = Duration::from_secs(5 * 60);
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
const KEEP_SAMPLES: usize = 20;
const MAX_LOG_BYTES: u64 = 1024 * 1024;
const LOG_NAME: &str = "hangs.jsonl";
const ROTATED_NAME: &str = "hangs.1.jsonl";
/// Webview reports closer together than this are dropped (the frontend rate
/// limits too; this is the backstop against a runaway caller).
const WEBVIEW_MIN_GAP: Duration = Duration::from_secs(2);

/// ~/.even/logs/hangs
pub fn hang_dir() -> PathBuf {
    crate::home_os()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".even")
        .join("logs")
        .join("hangs")
}

/// Serialize appends from the watchdog, the sampler reaper and the command.
static WRITE_LOCK: Mutex<()> = Mutex::new(());

fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// Unix ms -> "YYYY-MM-DDTHH:MM:SSZ" (UTC), without a date crate.
fn iso_utc(ms: u64) -> String {
    let secs = ms / 1000;
    let (days, rem) = ((secs / 86_400) as i64, secs % 86_400);
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

/// Append one entry to `dir/hangs.jsonl`, rotating it first when it has grown
/// past `max_bytes`. Best effort: a logging failure never surfaces.
fn append_entry(dir: &Path, mut entry: serde_json::Value, max_bytes: u64) {
    let _g = WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if fs::create_dir_all(dir).is_err() {
        return;
    }
    let ts = now_ms();
    if let Some(o) = entry.as_object_mut() {
        o.insert("ts".into(), ts.into());
        o.insert("iso".into(), iso_utc(ts).into());
    }
    let log = dir.join(LOG_NAME);
    if fs::metadata(&log).map(|m| m.len() > max_bytes).unwrap_or(false) {
        let _ = fs::rename(&log, dir.join(ROTATED_NAME));
    }
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(&log) {
        let _ = writeln!(f, "{entry}");
    }
}

/// Delete all but the newest `keep` sample files (`hang-<unix ms>.txt`).
/// Names carry the timestamp, so the newest are the lexically largest once the
/// numbers have equal width (true for any date after 2001).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn prune_samples(dir: &Path, keep: usize) {
    let Ok(rd) = fs::read_dir(dir) else { return };
    let mut samples: Vec<PathBuf> = rd
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("hang-") && n.ends_with(".txt"))
        })
        .collect();
    if samples.len() <= keep {
        return;
    }
    samples.sort();
    let excess = samples.len() - keep;
    for p in samples.into_iter().take(excess) {
        let _ = fs::remove_file(p);
    }
}

/// Spawn `/usr/bin/sample` against this process without waiting on it; a
/// detached thread reaps it, logs a failure, and prunes old samples.
#[cfg(target_os = "macos")]
fn spawn_sample(dir: &Path) -> Option<PathBuf> {
    use std::process::{Command, Stdio};
    fs::create_dir_all(dir).ok()?;
    let path = dir.join(format!("hang-{}.txt", now_ms()));
    let mut child = Command::new("/usr/bin/sample")
        .arg(std::process::id().to_string())
        .arg("2")
        .arg("-file")
        .arg(&path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let (dir2, path2) = (dir.to_path_buf(), path.clone());
    std::thread::Builder::new()
        .name("even-hang-sampler".into())
        .spawn(move || {
            match child.wait() {
                Ok(s) if s.success() => {}
                other => append_entry(
                    &dir2,
                    serde_json::json!({
                        "source": "sampler",
                        "error": format!("sample failed: {other:?}"),
                        "sample": path2.to_string_lossy(),
                    }),
                    MAX_LOG_BYTES,
                ),
            }
            prune_samples(&dir2, KEEP_SAMPLES);
        })
        .ok()?;
    Some(path)
}

/// Start the main-thread watchdog. Call once from setup.
pub fn start(app: AppHandle) {
    let _ = std::thread::Builder::new()
        .name("even-hang-watchdog".into())
        .spawn(move || watchdog(app));
}

fn watchdog(app: AppHandle) {
    let dir = hang_dir();
    let base = Instant::now();
    // Seq of the last ping the main thread ran, and when (ns since `base`).
    let ack_seq = std::sync::Arc::new(AtomicU64::new(0));
    let ack_ns = std::sync::Arc::new(AtomicU64::new(0));
    let mut seq: u64 = 0;
    // The outstanding ping: (seq, posted at ns since base).
    let mut pending: Option<(u64, u64)> = None;
    let mut sample_path: Option<PathBuf> = None;
    #[cfg(target_os = "macos")]
    let mut last_sample: Option<Instant> = None;
    loop {
        let before = Instant::now();
        std::thread::sleep(TICK);
        // If this thread itself was frozen (system sleep, debugger), any
        // outstanding measurement is meaningless: drop it and start over.
        if before.elapsed() > TICK + Duration::from_secs(1) {
            pending = None;
            sample_path = None;
        }
        if let Some((s, posted)) = pending {
            if ack_seq.load(Ordering::Acquire) >= s {
                let ms = ack_ns.load(Ordering::Acquire).saturating_sub(posted) / 1_000_000;
                if ms >= STALL_MS {
                    let mut e = serde_json::json!({"source": "main", "state": "recovered", "ms": ms});
                    if let Some(p) = sample_path.take() {
                        e["sample"] = p.to_string_lossy().into();
                    }
                    append_entry(&dir, e, MAX_LOG_BYTES);
                }
                sample_path = None; // falls through to post the next ping
            } else {
                let waited = (base.elapsed().as_nanos() as u64).saturating_sub(posted) / 1_000_000;
                #[cfg(target_os = "macos")]
                if waited >= SAMPLE_AFTER_MS
                    && sample_path.is_none()
                    && last_sample.is_none_or(|t| t.elapsed() >= SAMPLE_COOLDOWN)
                {
                    last_sample = Some(Instant::now());
                    if let Some(p) = spawn_sample(&dir) {
                        append_entry(
                            &dir,
                            serde_json::json!({"source": "main", "state": "ongoing", "ms": waited, "sample": p.to_string_lossy()}),
                            MAX_LOG_BYTES,
                        );
                        sample_path = Some(p);
                    }
                }
                #[cfg(not(target_os = "macos"))]
                let _ = (waited, SAMPLE_AFTER_MS);
                continue; // still stalled: never stack a second ping behind it
            }
        }
        seq += 1;
        let (a_seq, a_ns, s) = (ack_seq.clone(), ack_ns.clone(), seq);
        let posted = base.elapsed().as_nanos() as u64;
        let sent = app.run_on_main_thread(move || {
            a_ns.store(base.elapsed().as_nanos() as u64, Ordering::Release);
            a_seq.store(s, Ordering::Release);
        });
        if sent.is_err() {
            return; // event loop gone: the app is exiting
        }
        pending = Some((s, posted));
    }
}

/// The main webview reports a long task or a frame gap (ms it was blocked).
/// Async so it never runs on the main thread it is reporting about.
#[tauri::command]
pub async fn hang_report(kind: String, ms: u64, detail: Option<String>) {
    static LAST: OnceLock<Mutex<Option<Instant>>> = OnceLock::new();
    {
        let mut last = LAST.get_or_init(|| Mutex::new(None)).lock().unwrap_or_else(|e| e.into_inner());
        if last.is_some_and(|t| t.elapsed() < WEBVIEW_MIN_GAP) {
            return;
        }
        *last = Some(Instant::now());
    }
    let mut kind = kind;
    kind.truncate(32);
    let mut e = serde_json::json!({"source": "webview", "state": "recovered", "kind": kind, "ms": ms});
    if let Some(mut d) = detail {
        d.truncate(200);
        e["detail"] = d.into();
    }
    append_entry(&hang_dir(), e, MAX_LOG_BYTES);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("even-hangs-{name}-{}-{}", std::process::id(), now_ms()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn appends_json_lines_with_timestamps() {
        let d = tmp("append");
        append_entry(&d, serde_json::json!({"source": "main", "ms": 1500}), MAX_LOG_BYTES);
        append_entry(&d, serde_json::json!({"source": "webview", "ms": 700}), MAX_LOG_BYTES);
        let text = fs::read_to_string(d.join(LOG_NAME)).unwrap();
        let lines: Vec<serde_json::Value> = text.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["ms"], 1500);
        assert_eq!(lines[1]["source"], "webview");
        assert!(lines[0]["ts"].as_u64().unwrap() > 0);
        assert!(lines[0]["iso"].as_str().unwrap().ends_with('Z'));
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn rotates_the_log_past_the_cap() {
        let d = tmp("rotate");
        for _ in 0..20 {
            append_entry(&d, serde_json::json!({"source": "main", "ms": 1234}), 200);
        }
        let cur = fs::metadata(d.join(LOG_NAME)).unwrap().len();
        let old = fs::read_to_string(d.join(ROTATED_NAME)).unwrap();
        // The live file restarts after each rotation, so it stays near the cap.
        assert!(cur <= 200 + 120, "live log {cur} bytes");
        assert!(old.lines().count() >= 2);
        // Only one rotated generation is kept.
        let files = fs::read_dir(&d).unwrap().count();
        assert_eq!(files, 2);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn prunes_to_the_newest_samples() {
        let d = tmp("prune");
        for i in 0..25u64 {
            fs::write(d.join(format!("hang-{}.txt", 1_760_000_000_000 + i)), "x").unwrap();
        }
        fs::write(d.join(LOG_NAME), "{}\n").unwrap();
        prune_samples(&d, 20);
        let mut left: Vec<String> = fs::read_dir(&d)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with("hang-"))
            .collect();
        left.sort();
        assert_eq!(left.len(), 20);
        assert_eq!(left[0], "hang-1760000000005.txt", "the oldest five are gone");
        assert!(d.join(LOG_NAME).exists(), "the log is never pruned");
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn formats_utc_timestamps() {
        assert_eq!(iso_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(iso_utc(951_782_400_000), "2000-02-29T00:00:00Z");
        assert_eq!(iso_utc(1_791_461_045_000), "2026-10-08T12:04:05Z");
    }
}
