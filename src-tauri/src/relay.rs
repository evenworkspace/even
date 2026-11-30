//! Mission Control relay supervisor.
//!
//! Materializes the embedded relay to ~/.even/even-relay/relay.mjs and, when a
//! Telegram bot token is configured, keeps `node relay.mjs` alive (restarting on
//! exit, with a longer backoff if it died fast — e.g. a bad token — so we never
//! hot-loop). A silently-dead relay would turn every approval into a timeout-deny,
//! so supervising it is the point. Exposes status + the pair code to the frontend
//! so onboarding lives in the app instead of a hand-edited JSON file.

use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};
use tauri::{AppHandle, Manager, State};

const RELAY_MJS: &str = include_str!("../../even-relay/relay.mjs");

/// Pid of the supervised relay child while it's running (None when stopped).
#[derive(Default)]
pub(crate) struct RelayState(Mutex<Option<u32>>);

fn home() -> PathBuf {
    std::env::var("HOME").map(PathBuf::from).unwrap_or_else(|_| PathBuf::from("/"))
}
fn even_dir() -> PathBuf {
    home().join(".even")
}
fn relay_mjs_path() -> PathBuf {
    even_dir().join("even-relay").join("relay.mjs")
}
fn cfg_path() -> PathBuf {
    even_dir().join("telegram.json")
}

fn write_0600(path: &PathBuf, body: &str) {
    if std::fs::write(path, body).is_ok() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        }
    }
}

/// A short, human-typeable pair code (no 0/O/1/I confusables).
fn gen_pair_code() -> String {
    const A: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";
    let mut seed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0)
        ^ (std::process::id() as u128);
    let mut s = String::new();
    for _ in 0..6 {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        s.push(A[((seed >> 33) as usize) % A.len()] as char);
    }
    s
}

fn load_cfg() -> Value {
    std::fs::read_to_string(cfg_path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| json!({}))
}
fn save_cfg(v: &Value) {
    let _ = std::fs::create_dir_all(even_dir());
    if let Ok(s) = serde_json::to_string_pretty(v) {
        write_0600(&cfg_path(), &s);
    }
}

/// Ensure telegram.json exists with a stable pairCode + empty token/owner, so the
/// app can show the code before the relay ever runs. Returns the current config.
fn ensure_cfg() -> Value {
    let mut v = load_cfg();
    if !v.is_object() {
        v = json!({});
    }
    let obj = v.as_object_mut().unwrap();
    obj.entry("botToken").or_insert_with(|| json!(""));
    obj.entry("ownerChatId").or_insert(Value::Null);
    let needs_code = obj
        .get("pairCode")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .is_empty();
    if needs_code {
        obj.insert("pairCode".into(), json!(gen_pair_code()));
    }
    save_cfg(&v);
    v
}

fn materialize_relay() {
    let dir = even_dir().join("even-relay");
    let _ = std::fs::create_dir_all(&dir);
    let path = relay_mjs_path();
    let changed = std::fs::read_to_string(&path).map(|c| c != RELAY_MJS).unwrap_or(true);
    if changed {
        let _ = std::fs::write(&path, RELAY_MJS);
    }
}

fn has_token() -> bool {
    load_cfg()
        .get("botToken")
        .and_then(|x| x.as_str())
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false)
}

fn set_pid(app: &AppHandle, pid: Option<u32>) {
    let st = app.state::<RelayState>();
    *st.0.lock().unwrap_or_else(|e| e.into_inner()) = pid;
}

/// Background supervisor. Re-reads config each loop so enabling a token (via
/// relay_set_token) starts the relay without an app restart.
pub fn start(app: AppHandle) {
    materialize_relay();
    let _ = ensure_cfg();
    std::thread::spawn(move || loop {
        if !has_token() {
            set_pid(&app, None);
            std::thread::sleep(Duration::from_secs(3));
            continue;
        }
        materialize_relay(); // keep the on-disk copy current with this build
        let Some(node) = crate::agents::resolve_bin("node") else {
            std::thread::sleep(Duration::from_secs(10)); // node missing — retry
            continue;
        };
        let mut cmd = Command::new(node);
        cmd.arg(relay_mjs_path())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        match cmd.spawn() {
            Ok(mut child) => {
                set_pid(&app, Some(child.id()));
                let started = Instant::now();
                let _ = child.wait();
                set_pid(&app, None);
                // Bad token / config makes the relay exit fast; back off so we
                // don't spin. A normal exit (it shouldn't) restarts quickly.
                let backoff = if started.elapsed() < Duration::from_secs(10) { 30 } else { 2 };
                std::thread::sleep(Duration::from_secs(backoff));
            }
            Err(_) => std::thread::sleep(Duration::from_secs(10)),
        }
    });
}

/// Status for the Mission Control settings UI.
#[tauri::command]
pub fn relay_info(state: State<RelayState>) -> Value {
    let v = ensure_cfg();
    let has_token = v
        .get("botToken")
        .and_then(|x| x.as_str())
        .map(|s| !s.trim().is_empty())
        .unwrap_or(false);
    let paired = v.get("ownerChatId").map(|x| !x.is_null()).unwrap_or(false);
    let pair_code = v
        .get("pairCode")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    let running = state.0.lock().unwrap_or_else(|e| e.into_inner()).is_some();
    json!({ "hasToken": has_token, "paired": paired, "pairCode": pair_code, "running": running })
}

/// Set (or clear) the bot token. The supervisor picks it up within ~3s.
#[tauri::command]
pub fn relay_set_token(token: String) -> Value {
    let mut v = ensure_cfg();
    let obj = v.as_object_mut().unwrap();
    obj.insert("botToken".into(), json!(token.trim()));
    // Switching bots invalidates the old pairing; clear it so the user re-pairs.
    if token.trim().is_empty() {
        obj.insert("ownerChatId".into(), Value::Null);
    }
    save_cfg(&v);
    json!({ "ok": true })
}
