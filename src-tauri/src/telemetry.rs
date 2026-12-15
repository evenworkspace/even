//! Even telemetry: anonymous, opt-out usage analytics.
//!
//! - A stable anonymous install id (UUID, generated on first run) in
//!   `~/.even/telemetry.json`. No account, no PII.
//! - Consent: anonymous-on-by-default, disclosed at download; opt out in
//!   Settings. When off, nothing leaves the machine.
//! - Events POST directly from the user's machine to PostHog, so PostHog's
//!   GeoIP tags an approximate region from the request IP. We never send or
//!   store the IP ourselves.
//! - Offline-resilient: a background thread batches events; on a failed send
//!   they spill to `~/.even/telemetry-queue.jsonl` and retry next launch.
//! - Privacy by allowlist: only typed event names + coarse properties leave the
//!   machine. Never terminal output, code, file paths, URLs, prompts, env
//!   values, or secrets. Callers pass only structured, content-free props.

use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

// Baked in at build time. Both are client-safe, write-only keys that ship in
// every desktop app; telemetry is a clean no-op when unset (dev builds).
const POSTHOG_KEY: Option<&str> = option_env!("EVEN_POSTHOG_KEY");
const POSTHOG_HOST: &str = match option_env!("EVEN_POSTHOG_HOST") {
    Some(h) => h,
    None => "https://us.i.posthog.com",
};
const APP_VERSION: &str = env!("CARGO_PKG_VERSION");

// ---------- paths + persisted state ----------

fn even_dir() -> PathBuf {
    crate::home_os()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".even")
}
fn state_path() -> PathBuf {
    even_dir().join("telemetry.json")
}
fn overflow_path() -> PathBuf {
    even_dir().join("telemetry-queue.jsonl")
}

#[derive(serde::Serialize, serde::Deserialize, Clone)]
struct State {
    install_id: String,
    enabled: bool,
    #[serde(default)]
    installed_reported: bool,
}

fn state() -> &'static Mutex<State> {
    static S: OnceLock<Mutex<State>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(load_state()))
}

fn load_state() -> State {
    if let Some(s) = std::fs::read_to_string(state_path())
        .ok()
        .and_then(|t| serde_json::from_str::<State>(&t).ok())
    {
        return s;
    }
    // First run: mint an anonymous id, on by default.
    let s = State { install_id: uuid_v4(), enabled: true, installed_reported: false };
    save_state(&s);
    s
}

fn save_state(s: &State) {
    if let Some(p) = state_path().parent() {
        let _ = std::fs::create_dir_all(p);
    }
    if let Ok(t) = serde_json::to_string(s) {
        let _ = std::fs::write(state_path(), t);
    }
}

// ---------- in-memory buffer ----------

fn buffer() -> &'static Mutex<Vec<Value>> {
    static B: OnceLock<Mutex<Vec<Value>>> = OnceLock::new();
    B.get_or_init(|| Mutex::new(Vec::new()))
}

fn session_id() -> &'static str {
    static SID: OnceLock<String> = OnceLock::new();
    SID.get_or_init(uuid_v4)
}

// ---------- public API ----------

/// Whether telemetry is active (consent on + a key is baked in). A managed
/// `disable_telemetry` policy overrides user consent fleet-wide.
pub fn is_enabled() -> bool {
    POSTHOG_KEY.is_some() && consent_enabled() && !crate::policy::get().disable_telemetry
}

/// The user's consent flag alone (independent of whether a PostHog key exists).
/// Crash reporting shares this consent.
pub fn consent_enabled() -> bool {
    state().lock().map(|s| s.enabled).unwrap_or(false)
}

/// The anonymous install id, so a crash can be tied to an install without PII.
pub fn install_id() -> String {
    state().lock().map(|s| s.install_id.clone()).unwrap_or_default()
}

/// Record an event. `props` must be a JSON object of coarse, content-free
/// fields (or `Value::Null`). No-op when telemetry is off.
pub fn track(event: &str, props: Value) {
    if !is_enabled() {
        return;
    }
    let distinct_id = state().lock().map(|s| s.install_id.clone()).unwrap_or_default();
    let mut properties = json!({
        "app_version": APP_VERSION,
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
        "session_id": session_id(),
        "$lib": "even-desktop",
    });
    if let (Some(p), Some(base)) = (props.as_object(), properties.as_object_mut()) {
        for (k, v) in p {
            base.insert(k.clone(), v.clone());
        }
    }
    let item = json!({
        "event": event,
        "distinct_id": distinct_id,
        "properties": properties,
        "timestamp": iso8601_now(),
    });
    if let Ok(mut b) = buffer().lock() {
        b.push(item);
    }
}

/// How often each part of Even was used since the last `app.usage` event. A
/// number per name and nothing else: no times, no order, no contents.
static USAGE: Mutex<BTreeMap<String, u64>> = Mutex::new(BTreeMap::new());
const MAX_USAGE_NAMES: usize = 600;

/// A name from Even's own code: short, lower case, no spaces. What a user types
/// or names a thing is not one, whoever calls.
fn usage_name(name: &str) -> bool {
    (1..=64).contains(&name.len()) && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"._:/-".contains(&b))
}

/// Count one use of a part of Even. A lock and an addition.
pub fn count(name: &str, times: u64) {
    if !usage_name(name) || !is_enabled() {
        return;
    }
    let mut all = USAGE.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(n) = all.get_mut(name) {
        *n = n.saturating_add(times);
    } else if all.len() < MAX_USAGE_NAMES {
        all.insert(name.to_string(), times);
    }
}

/// Turn the counts into one event.
fn report_usage() {
    let counts = std::mem::take(&mut *USAGE.lock().unwrap_or_else(|e| e.into_inner()));
    if !counts.is_empty() {
        track("app.usage", json!({ "counts": counts }));
    }
}

/// Even is quitting: what was not sent yet waits on disk for the next launch.
/// No network here, so quitting is not held up.
pub fn shutdown() {
    report_usage();
    let left = std::mem::take(&mut *buffer().lock().unwrap_or_else(|e| e.into_inner()));
    if !left.is_empty() {
        spill_to_overflow(&left);
    }
}

/// Current consent + the (non-identifying) state the settings UI shows.
pub fn status() -> Value {
    let s = state().lock().map(|s| s.clone());
    json!({
        "enabled": s.as_ref().map(|s| s.enabled).unwrap_or(false),
        "available": POSTHOG_KEY.is_some(),
    })
}

/// Toggle consent. Turning off stops all sending immediately.
pub fn set_consent(enabled: bool) {
    if let Ok(mut s) = state().lock() {
        s.enabled = enabled;
        save_state(&s);
    }
    if enabled {
        track("telemetry.opted_in", Value::Null);
    } else {
        // Nothing collected before the choice goes out after it.
        USAGE.lock().unwrap_or_else(|e| e.into_inner()).clear();
        buffer().lock().unwrap_or_else(|e| e.into_inner()).clear();
        let _ = std::fs::remove_file(overflow_path());
    }
}

/// Start the background flusher + heartbeat and record launch/install. Call once
/// from app setup.
pub fn init() {
    // Carry over any events that failed to send on a previous run.
    load_overflow_into_buffer();

    let (first_install, _enabled) = {
        let mut s = state().lock().unwrap();
        let first = !s.installed_reported;
        if first {
            s.installed_reported = true;
            save_state(&s);
        }
        (first, s.enabled)
    };
    if first_install {
        track("app.installed", json!({ "first_version": APP_VERSION }));
    }
    track("app.launched", Value::Null);

    std::thread::spawn(|| {
        let mut ticks: u64 = 0;
        loop {
            std::thread::sleep(Duration::from_secs(15));
            flush();
            ticks += 1;
            // Heartbeat every ~5 min so idle-but-open sessions still count as
            // active and PostHog's live view shows concurrent users.
            if ticks % 20 == 0 {
                track("app.heartbeat", Value::Null);
                report_usage();
            }
        }
    });
}

// ---------- tauri commands ----------

/// Consent state for the settings UI.
#[tauri::command]
pub fn telemetry_status() -> Value {
    status()
}

/// Opt in/out of anonymous telemetry.
#[tauri::command]
pub fn telemetry_set_consent(enabled: bool) {
    set_consent(enabled);
}

/// Record a UI event from the frontend (content-free props only).
#[tauri::command]
pub fn telemetry_track(event: String, props: Option<Value>) {
    track(&event, props.unwrap_or(Value::Null));
}

/// What the window counted (src/lib/usage.ts).
#[tauri::command]
pub fn telemetry_usage(counts: BTreeMap<String, u64>) {
    for (name, n) in counts {
        count(&name, n);
    }
}

/// In-app feedback / bug report. Unlike `track()` (anonymous, content-free usage
/// analytics), this is an explicit, user-initiated message, so it deliberately
/// carries the free-text body + an optional reply email. It sends regardless of
/// the analytics opt-out, since the user chose to send it.
///
/// Backend: SMTP (EVEN_SMTP_*) is the preferred channel, but those vars are not
/// configured in this workspace, so feedback is sent over the wired PostHog
/// channel as a dedicated `feedback` event (same transport as telemetry). If no
/// PostHog key is baked in (dev builds) or the send fails, it spills to
/// `~/.even/feedback-queue.jsonl` so feedback is never silently lost.
#[tauri::command]
pub async fn send_feedback(
    message: String,
    email: Option<String>,
    category: Option<String>,
) -> Result<String, String> {
    // Blocking HTTP to PostHog (up to 15s on a bad network) — off the main thread.
    crate::offmain::run(move || send_feedback_blocking(message, email, category)).await?
}

fn send_feedback_blocking(
    message: String,
    email: Option<String>,
    category: Option<String>,
) -> Result<String, String> {
    let msg = message.trim();
    if msg.is_empty() {
        return Err("Please enter a message.".into());
    }
    let props = json!({
        "message": msg,
        "email": email.as_deref().map(str::trim).unwrap_or(""),
        "category": category.as_deref().unwrap_or("other"),
        "app_version": APP_VERSION,
        "os": std::env::consts::OS,
        "arch": std::env::consts::ARCH,
    });
    match send_feedback_to_posthog(&props) {
        Ok(()) => Ok("posthog".into()),
        Err(_) => {
            spill_feedback(&props);
            Ok("local".into())
        }
    }
}

/// POST one `feedback` event immediately via the same PostHog `/batch/` shape as
/// the telemetry flusher. Errs if no key is baked or the request fails.
fn send_feedback_to_posthog(props: &Value) -> Result<(), String> {
    let key = POSTHOG_KEY.ok_or("no telemetry endpoint configured")?;
    let distinct_id = state().lock().map(|s| s.install_id.clone()).unwrap_or_default();
    let item = json!({
        "event": "feedback",
        "distinct_id": distinct_id,
        "properties": props,
        "timestamp": iso8601_now(),
    });
    let body = json!({ "api_key": key, "batch": [item] });
    let url = format!("{}/batch/", POSTHOG_HOST.trim_end_matches('/'));
    let ok = ureq::post(&url)
        .timeout(Duration::from_secs(15))
        .send_json(body)
        .map(|r| r.status() < 300)
        .unwrap_or(false);
    if ok {
        Ok(())
    } else {
        Err("send failed".into())
    }
}

/// Last-resort local capture so feedback survives a missing key / failed send.
fn spill_feedback(props: &Value) {
    let _ = std::fs::create_dir_all(even_dir());
    let path = even_dir().join("feedback-queue.jsonl");
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let line = json!({ "event": "feedback", "properties": props, "timestamp": iso8601_now() });
        if let Ok(s) = serde_json::to_string(&line) {
            let _ = writeln!(f, "{s}");
        }
    }
}

// ---------- sending ----------

fn flush() {
    let key = match POSTHOG_KEY {
        Some(k) => k,
        None => return,
    };
    let batch: Vec<Value> = {
        let mut b = match buffer().lock() {
            Ok(b) => b,
            Err(_) => return,
        };
        if b.is_empty() {
            return;
        }
        std::mem::take(&mut *b)
    };
    let body = json!({ "api_key": key, "batch": batch });
    let url = format!("{}/batch/", POSTHOG_HOST.trim_end_matches('/'));
    let ok = ureq::post(&url)
        .timeout(Duration::from_secs(15))
        .send_json(body)
        .map(|r| r.status() < 300)
        .unwrap_or(false);
    if !ok {
        spill_to_overflow(&batch);
    }
}

/// Append unsent events to the overflow file for retry on the next launch.
fn spill_to_overflow(batch: &[Value]) {
    // Cap the overflow so a long offline stretch can't grow it without bound.
    let existing = std::fs::metadata(overflow_path()).map(|m| m.len()).unwrap_or(0);
    if existing > 2_000_000 {
        return;
    }
    if let Some(p) = overflow_path().parent() {
        let _ = std::fs::create_dir_all(p);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(overflow_path()) {
        for ev in batch {
            if let Ok(line) = serde_json::to_string(ev) {
                let _ = writeln!(f, "{line}");
            }
        }
    }
}

fn load_overflow_into_buffer() {
    let path = overflow_path();
    let file = match std::fs::File::open(&path) {
        Ok(f) => f,
        Err(_) => return,
    };
    let mut events = vec![];
    for line in std::io::BufReader::new(file).lines().map_while(Result::ok) {
        if let Ok(v) = serde_json::from_str::<Value>(&line) {
            events.push(v);
        }
    }
    let _ = std::fs::remove_file(&path);
    if let Ok(mut b) = buffer().lock() {
        // Drop the oldest if a huge backlog accumulated.
        if events.len() > 5000 {
            events.drain(0..events.len() - 5000);
        }
        b.splice(0..0, events);
    }
}

// ---------- small helpers (no extra deps) ----------

fn uuid_v4() -> String {
    let mut b = [0u8; 16];
    let _ = getrandom::getrandom(&mut b);
    b[6] = (b[6] & 0x0f) | 0x40; // version 4
    b[8] = (b[8] & 0x3f) | 0x80; // variant
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

fn iso8601_now() -> String {
    let dur = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let secs = dur.as_secs() as i64;
    let millis = dur.subsec_millis();
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    let (h, m, s) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let (y, mo, d) = civil_from_days(days);
    format!("{y:04}-{mo:02}-{d:02}T{h:02}:{m:02}:{s:02}.{millis:03}Z")
}

/// Howard Hinnant's civil-from-days: days since 1970-01-01 -> (year, month, day).
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_names_from_the_code_are_counted() {
        for ok in ["ui.start-menu", "command.section:to-do", "tool./ui/click", "agent_ui.bar-panels"] {
            assert!(usage_name(ok), "{ok}");
        }
        for no in ["", "My Shop", "ui.Claude, no questions", "ui./Users/me/shop x", "ui.caf\u{e9}", &"a".repeat(65)] {
            assert!(!usage_name(no), "{no}");
        }
    }
}
