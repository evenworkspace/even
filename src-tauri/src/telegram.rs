//! Telegram surface: the Agent Pager experience inside a Telegram chat.
//!
//! IMPORTANT — this surface is NOT end-to-end encrypted, and that is the one way
//! it differs from the phone pager in kind rather than degree. The pager talks
//! through a blind relay that only ever forwards AES-256-GCM ciphertext, so the
//! server cannot read a command, a decision, or anything about a run. Telegram's
//! Bot API has no equivalent: every message is plaintext to Telegram, and anyone
//! holding the bot token can both read the conversation and impersonate this
//! desktop. So the surface is off by default and every folder must be opted in
//! explicitly — a chat against a folder that is not on `folders` is refused, not
//! silently downgraded.
//!
//! Transport: the desktop long-polls `getUpdates` itself. No webhook, no public
//! URL, no new server, and it works behind NAT — the same shape as the pager's
//! `start_up_poller`. The bot token lives in the OS keychain (never in the JSON).
//!
//! Pairing: `telegram_pair_begin` mints a one-time code; the user opens
//! `https://t.me/<bot>?start=<code>` (one tap from the desktop QR/link) or sends
//! `/pair <code>`. The first chat to redeem it is bound, and from then on only
//! that chat_id is served — every update from any other chat is dropped.

use std::collections::{HashMap, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::json;
use tauri::{AppHandle, Emitter, Manager, State};

const API: &str = "https://api.telegram.org";
/// Tests never see, or write over, the real bot token.
const KEYRING_SERVICE: &str = if cfg!(test) { "even-telegram-test" } else { "even-telegram" };
const KEYRING_USER: &str = "bot-token";

/// getUpdates is SHORT-polled (`timeout=0` returns immediately) rather than
/// long-polled. A long poll parks an idle connection for its whole window, and
/// NAT/CGNAT paths (Starlink, hotel wifi) cull idle connections — which shows up
/// as endless "timed out reading response" while short requests to the very same
/// host succeed. Short polling costs one small request per tick and is far more
/// robust; the tick below is what bounds latency instead.
const POLL_SECS: u64 = 0;
const HTTP_TIMEOUT: Duration = Duration::from_secs(15);
/// Gap between polls when the last one returned nothing.
const POLL_IDLE: Duration = Duration::from_millis(600);
/// Backoff after a transport error. Starts here and doubles up to the max, then
/// resets on the first success — so a blip costs ~1s, not a flat 10s, while a
/// genuinely dead link still stops hammering the API.
const ERROR_BACKOFF_MIN: Duration = Duration::from_secs(1);
const ERROR_BACKOFF_MAX: Duration = Duration::from_secs(15);

const PAIR_TTL_MS: i64 = 10 * 60 * 1000;

/// Telegram's hard cap is 4096 characters; leave headroom for HTML expansion.
const TG_MAX: usize = 3600;
/// Source characters packed into one message before it spills into a follow-up.
const SRC_MAX: usize = 2200;
/// The pager streams ~10 snapshots/sec. Telegram rate-limits well below that, so
/// an edit lands at most this often; a trailing flush always delivers the last state.
const MIN_EDIT_MS: i64 = 1000;
const FLUSH_TICK: Duration = Duration::from_millis(250);
/// Telegram shows a "typing…" hint for ~5s per sendChatAction, so it has to be
/// refreshed while a turn is still running.
const TYPING_EVERY_MS: i64 = 4000;
/// Tool inputs/outputs are previews, not transcripts — they can be megabytes.
const TOOL_PREVIEW: usize = 500;
const REASONING_MAX: usize = 700;

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn rand_code() -> String {
    // Unambiguous alphabet: no O/0, no I/1/l. Typed by hand often enough to matter.
    const ALPHA: &[u8] = b"ABCDEFGHJKMNPQRSTUVWXYZ23456789";
    let mut b = [0u8; 8];
    if getrandom::getrandom(&mut b).is_err() {
        return "EVENPAIR".into();
    }
    b.iter().map(|x| ALPHA[*x as usize % ALPHA.len()] as char).collect()
}

// ---------- config ----------

/// Non-secret Telegram settings, persisted to ~/.even/telegram.json. The bot
/// token is NOT here; it lives in the OS keychain.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct TelegramConfig {
    /// Master switch. Off by default: this surface is not E2E encrypted.
    #[serde(default)]
    pub enabled: bool,
    /// From getMe, for display and for the t.me deep link.
    #[serde(default)]
    pub bot_username: String,
    /// The one bound chat. Updates from any other chat are dropped.
    #[serde(default)]
    pub chat_id: Option<i64>,
    #[serde(default)]
    pub chat_label: String,
    #[serde(default)]
    pub paired_at: i64,
    /// Folders explicitly opted in. A chat is refused for anything else.
    #[serde(default)]
    pub folders: Vec<String>,
    /// getUpdates cursor, persisted so a restart does not replay the backlog.
    #[serde(default)]
    pub offset: i64,
}

fn config_path() -> Option<String> {
    crate::home_var().ok().map(|h| format!("{h}/.even/telegram.json"))
}

fn load_config() -> TelegramConfig {
    config_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_config(cfg: &TelegramConfig) {
    let Some(p) = config_path() else { return };
    if let Some(dir) = std::path::Path::new(&p).parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(s) = serde_json::to_string_pretty(cfg) {
        let _ = std::fs::write(&p, s);
    }
}

// ---------- token (keychain, with the same fallback shape as the pager) ----------

fn token_fallback_path() -> Option<String> {
    if cfg!(test) {
        return Some(std::env::temp_dir().join(format!("even-telegram-test-{}.json", std::process::id())).to_string_lossy().into_owned());
    }
    crate::home_var().ok().map(|h| format!("{h}/.even/telegram-token.json"))
}

/// Store the token, preferring the OS keychain but VERIFYING the write by
/// reading it back. A keychain can accept a write and still not return it later
/// (a locked keychain, a re-signed binary losing its ACL — dev rebuilds do this
/// every time), and trusting the Ok would leave the token silently nowhere.
pub(crate) fn store_token(token: &str) {
    let stored = keyring::Entry::new(KEYRING_SERVICE, KEYRING_USER)
        .and_then(|e| e.set_password(token))
        .is_ok()
        // Read back through a FRESH Entry: this crate is currently built without
        // a platform backend, and its mock store answers from the same Entry
        // object while persisting nothing. Re-using `entry` here would pass and
        // leave the token nowhere.
        && keyring::Entry::new(KEYRING_SERVICE, KEYRING_USER)
            .and_then(|e| e.get_password())
            .ok()
            .as_deref()
            == Some(token);
    if stored {
        return;
    }
    let Some(p) = token_fallback_path() else { return };
    if let Some(dir) = std::path::Path::new(&p).parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(&p, json!({ "token": token }).to_string());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600));
    }
}

fn load_token() -> Option<String> {
    if let Ok(entry) = keyring::Entry::new(KEYRING_SERVICE, KEYRING_USER) {
        if let Ok(t) = entry.get_password() {
            if !t.is_empty() {
                return Some(t);
            }
        }
    }
    token_fallback_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .and_then(|v| v.get("token").and_then(|t| t.as_str()).map(String::from))
        .filter(|t| !t.is_empty())
}

fn delete_token() {
    if let Ok(entry) = keyring::Entry::new(KEYRING_SERVICE, KEYRING_USER) {
        let _ = entry.delete_credential();
    }
    if let Some(p) = token_fallback_path() {
        let _ = std::fs::remove_file(p);
    }
}

// ---------- state ----------

/// One even message as it exists in Telegram. `parts` grows when the rendered
/// message outgrows a single Telegram message; `shown` is what each part
/// currently displays, so an unchanged snapshot costs no API call.
#[derive(Default, Clone)]
struct TgMsg {
    parts: Vec<i64>,
    shown: Vec<String>,
    /// This message is deliberately NOT mirrored (the user typed it in Telegram,
    /// so Telegram already shows it). Tracked explicitly: an empty `parts` looks
    /// identical to "not sent yet", which made the echo reappear on the next
    /// flush once the dedup FIFO had been popped.
    suppressed: bool,
    /// Attachment ids on this reply already sent as Telegram media.
    files_sent: Vec<String>,
}

/// The Telegram mirror of the user's assistant (one conversation with the
/// desktop and the phone). The frontend pushes Nova's replies to it.
pub(crate) const EA_CHAT_ID: &str = "tg-ea";

/// A live agent conversation mirrored into the Telegram chat.
#[derive(Default)]
struct TgChat {
    msgs: HashMap<String, TgMsg>,
    /// Render order of even message ids.
    order: Vec<String>,
    /// User texts this chat forwarded FROM Telegram. Telegram already shows the
    /// user's own message, so the matching snapshot entry is skipped rather than
    /// echoed back. A FIFO of exact texts keeps duplicates in order.
    echo: VecDeque<String>,
    /// Newest snapshot awaiting a flush (the throttle's holding pen).
    latest: Option<String>,
    last_flush: i64,
    /// Flushes in a row that did not get through.
    failed: u32,
    title: String,
    /// The agent is mid-turn. Drives the "typing…" hint, which is the only
    /// feedback between sending a message and the first token arriving.
    thinking: bool,
    last_typing: i64,
}

pub struct TelegramState {
    pub(crate) cfg: Mutex<TelegramConfig>,
    /// Outstanding pair code and its expiry.
    pending_pair: Mutex<Option<(String, i64)>>,
    /// Set once the poller thread is running, so we never start two.
    polling: Mutex<bool>,
    /// Even chat id -> Telegram bookkeeping. Only chats in here are mirrored.
    chats: Mutex<HashMap<String, TgChat>>,
    /// The chat new text messages are routed to.
    active: Mutex<Option<String>>,
    /// gate id -> (message id, the card's original HTML). The text is kept so a
    /// decision ANNOTATES the card instead of replacing it — the command that
    /// was approved has to stay readable in the chat.
    gates: Mutex<HashMap<String, (i64, String)>>,
    held: Mutex<Vec<Held>>,
}

impl TelegramState {
    pub fn load() -> Self {
        Self {
            cfg: Mutex::new(load_config()),
            pending_pair: Mutex::new(None),
            polling: Mutex::new(false),
            chats: Mutex::new(HashMap::new()),
            active: Mutex::new(None),
            gates: Mutex::new(HashMap::new()),
            held: Mutex::new(load_held(held_path())),
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Read a snapshot of the config without holding the lock across I/O.
pub(crate) fn config(app: &AppHandle) -> TelegramConfig {
    lock(&app.state::<TelegramState>().cfg).clone()
}

fn update_config<F: FnOnce(&mut TelegramConfig)>(app: &AppHandle, f: F) -> TelegramConfig {
    let state = app.state::<TelegramState>();
    let mut cfg = lock(&state.cfg);
    f(&mut cfg);
    save_config(&cfg);
    cfg.clone()
}

/// Is this surface allowed to touch `folder` right now? Master switch on, a
/// bound chat, and the folder explicitly opted in. Deny-by-default, because a
/// Telegram chat is readable by Telegram.
pub(crate) fn folder_allowed(cfg: &TelegramConfig, folder: &str) -> bool {
    if !cfg.enabled || cfg.chat_id.is_none() || folder.is_empty() {
        return false;
    }
    let want = folder.trim_end_matches('/');
    cfg.folders.iter().any(|f| f.trim_end_matches('/') == want)
}

// ---------- secret redaction ----------

/// Credential prefixes worth masking on sight. The prefix itself is not secret,
/// so it is kept — you can still tell WHICH key was redacted.
const SECRET_PREFIXES: &[&str] = &[
    "sk-", "sk_live_", "sk_test_", "rk_live_", "pk_live_",
    "ghp_", "gho_", "ghu_", "ghs_", "ghr_", "github_pat_",
    "xoxb-", "xoxp-", "xoxa-", "xoxs-", "xapp-",
    "AKIA", "ASIA", "AIza", "SG.", "shpat_", "shpss_", "glpat-",
    "npm_", "dop_v1_", "doo_v1_", "hf_", "phx_", "phc_", "sbp_", "sq0atp-",
];

/// Assignment keys whose VALUE is a credential (`KEY=…`, `api_token: …`).
const SECRET_NAMES: &[&str] = &[
    "key", "apikey", "token", "secret", "password", "passwd", "pwd",
    "auth", "authorization", "credential", "credentials", "session",
    "bearer", "access", "refresh", "signature", "privatekey",
];

fn name_is_secretish(name: &str) -> bool {
    let n: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if n.is_empty() {
        return false;
    }
    SECRET_NAMES.iter().any(|k| n == *k || n.ends_with(k) || n.starts_with(k))
}

/// Does this token look like a credential on its own?
fn value_is_secretish(v: &str) -> bool {
    if v.len() < 12 {
        return false;
    }
    if SECRET_PREFIXES.iter().any(|p| v.starts_with(p)) {
        return true;
    }
    // JWT: three base64url segments.
    if v.starts_with("eyJ") && v.matches('.').count() >= 2 {
        return true;
    }
    // Telegram bot token: <digits>:<35ish chars>.
    if let Some((id, rest)) = v.split_once(':') {
        if !id.is_empty()
            && id.chars().all(|c| c.is_ascii_digit())
            && rest.len() >= 30
            && rest.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
        {
            return true;
        }
    }
    false
}

/// Credentials embedded in a URL (`postgres://user:password@host`). The `://`
/// guard that stops URLs being read as NAME=value assignments also let these
/// through, so they need handling on their own.
fn redact_url_credentials(v: &str) -> Option<String> {
    let (scheme, rest) = v.split_once("://")?;
    let at = rest.find('@')?;
    let (creds, host) = (&rest[..at], &rest[at..]);
    let (user, _pass) = creds.split_once(':')?;
    Some(format!("{scheme}://{user}:[redacted]{host}"))
}

/// A last-resort catch for tokens no prefix or assignment identifies: long, and
/// mixing case AND digits. That combination is what random secrets look like and
/// what most other things do not — a git SHA is single-case hex, a path has
/// slashes, prose has punctuation, an identifier rarely mixes all three at this
/// length. Deliberately conservative; it is a net under the named rules, not a
/// replacement for them.
fn looks_like_random_token(v: &str) -> bool {
    if v.len() < 24 || v.contains('/') || v.contains('.') {
        return false;
    }
    let (mut lower, mut upper, mut digit) = (false, false, false);
    for c in v.chars() {
        match c {
            c if c.is_ascii_lowercase() => lower = true,
            c if c.is_ascii_uppercase() => upper = true,
            c if c.is_ascii_digit() => digit = true,
            '_' | '-' | '+' | '=' => {}
            _ => return false,
        }
    }
    lower && upper && digit
}

fn mask(v: &str) -> String {
    match SECRET_PREFIXES.iter().find(|p| v.starts_with(**p)) {
        Some(p) => format!("{p}[redacted]"),
        None => "[redacted]".into(),
    }
}

/// Mask credential-shaped strings before anything leaves for Telegram.
///
/// Telegram is not end-to-end encrypted, so an API key an agent happens to echo
/// — in a command, a tool result, or its own prose — is a real disclosure to a
/// third party. This runs at the single point where text is handed to the API,
/// rather than in each renderer, so no path can forget it. It errs toward
/// masking: a false positive costs readability, a miss costs a credential.
pub(crate) fn redact_secrets(text: &str) -> String {
    // Whole PEM blocks first — line-based, so token scanning cannot help.
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(b) = rest.find("-----BEGIN") {
        out.push_str(&rest[..b]);
        let after = &rest[b..];
        match after.find("-----END").and_then(|e| after[e..].find("-----").map(|t| e + t + 5)) {
            Some(end) => {
                out.push_str("[redacted key block]");
                rest = &after[end..];
            }
            None => {
                out.push_str("[redacted key block]");
                rest = "";
            }
        }
    }
    out.push_str(rest);

    // Then token scanning over the result.
    // '@' is included so a whole connection string stays one token; without it
    // `user:pass@host` splits at the '@' and the credential half looks harmless.
    let tokench = |c: char| c.is_ascii_alphanumeric() || "_-.=:+/@".contains(c);
    let mut result = String::with_capacity(out.len());
    let mut tok = String::new();
    let flush = |tok: &mut String, result: &mut String| {
        if tok.is_empty() {
            return;
        }
        // `NAME=value` / `NAME:value` where NAME reads like a credential.
        let split = tok.find('=').map(|i| (i, 1)).or_else(|| {
            tok.find(':').and_then(|i| {
                // Skip scheme-ish prefixes so https://… is not treated as an assignment.
                if tok[i..].starts_with("://") { None } else { Some((i, 1)) }
            })
        });
        if let Some((i, w)) = split {
            let (name, value) = (&tok[..i], &tok[i + w..]);
            if name_is_secretish(name) && value.len() >= 8 {
                result.push_str(name);
                result.push_str(&tok[i..i + w]);
                result.push_str("[redacted]");
                tok.clear();
                return;
            }
        }
        if let Some(masked) = redact_url_credentials(tok) {
            result.push_str(&masked);
            tok.clear();
            return;
        }
        if value_is_secretish(tok) || looks_like_random_token(tok) {
            result.push_str(&mask(tok));
        } else {
            result.push_str(tok);
        }
        tok.clear();
    };
    for c in out.chars() {
        if tokench(c) {
            tok.push(c);
        } else {
            flush(&mut tok, &mut result);
            result.push(c);
        }
    }
    flush(&mut tok, &mut result);
    result
}

// ---------- API ----------

/// Telegram call with a bounded retry on TRANSPORT failures only.
///
/// This matters more than it looks: an update is consumed the moment the poll
/// cursor advances past it, so if the reply it triggers fails to send, the work
/// is lost permanently and the user just sees a button spin and stop. Telegram's
/// own 4xx answers are NOT retried — those are real answers, not blips.
///
/// A send whose answer got lost may have arrived, and Telegram has no way to
/// ask. Those get one more try, not two: at worst a message shows twice, which
/// beats an approval that never shows.
fn api(token: &str, method: &str, body: serde_json::Value) -> Result<serde_json::Value, String> {
    let mut last = String::new();
    let mut unsure = 0;
    for attempt in 0..3 {
        match api_once(token, method, body.clone()) {
            Ok(v) => return Ok(v),
            Err(e) => {
                if !lost(&e) {
                    return Err(e); // a real Telegram answer; retrying changes nothing
                }
                if method == "sendMessage" && !e.contains(NOT_SENT) {
                    unsure += 1;
                    if unsure == 2 {
                        return Err(e);
                    }
                }
                last = e;
                std::thread::sleep(Duration::from_millis(400 * (attempt + 1)));
            }
        }
    }
    Err(last)
}

/// In an error when no connection was made, so nothing can have arrived.
const NOT_SENT: &str = "not sent";

/// No answer came back.
fn lost(e: &str) -> bool {
    e.contains("unreachable") || e.contains("bad telegram response")
}

/// Worth trying again later: no answer, too many messages, or Telegram's own
/// trouble. Anything else is a refusal.
fn passing(e: &str) -> bool {
    lost(e) || e.starts_with("telegram 429") || e.starts_with("telegram 5")
}

fn unreachable(e: ureq::Error) -> String {
    let no_line = matches!(&e, ureq::Error::Transport(t)
        if matches!(t.kind(), ureq::ErrorKind::Dns | ureq::ErrorKind::ConnectionFailed));
    if no_line {
        format!("telegram unreachable, {NOT_SENT}: {e}")
    } else {
        format!("telegram unreachable: {e}")
    }
}

fn api_once(token: &str, method: &str, body: serde_json::Value) -> Result<serde_json::Value, String> {
    // The token is a path segment, so it appears verbatim in transport errors
    // (which get logged). Scrub it from everything this function can return —
    // a leaked token is full control of the bot.
    let scrub = |e: String| e.replace(token, "<redacted>");
    let url = format!("{API}/bot{token}/{method}");
    // No connection pooling. A NAT/CGNAT path silently drops idle sockets, and a
    // reused-but-dead one hangs until the timeout — which is why fresh requests
    // to this host succeed while the pooled ones stall. A new connection per call
    // costs a handshake and buys reliability.
    let agent = ureq::AgentBuilder::new()
        .timeout(HTTP_TIMEOUT)
        .max_idle_connections(0)
        .max_idle_connections_per_host(0)
        .build();
    let resp = agent
        .post(&url)
        .set("content-type", "application/json")
        .send_string(&body.to_string());
    let v: serde_json::Value = match resp {
        Ok(r) => r.into_json().map_err(|e| scrub(format!("bad telegram response: {e}")))?,
        Err(ureq::Error::Status(code, r)) => {
            // Telegram puts the useful part in the body even on 4xx.
            let text = r.into_string().unwrap_or_default();
            let desc = serde_json::from_str::<serde_json::Value>(&text)
                .ok()
                .and_then(|v| v.get("description").and_then(|d| d.as_str()).map(String::from))
                .unwrap_or(text);
            return Err(scrub(format!("telegram {code}: {desc}")));
        }
        Err(e) => return Err(scrub(unreachable(e))),
    };
    if v.get("ok").and_then(|o| o.as_bool()) != Some(true) {
        let desc = v
            .get("description")
            .and_then(|d| d.as_str())
            .unwrap_or("unknown error");
        return Err(format!("telegram: {desc}"));
    }
    Ok(v.get("result").cloned().unwrap_or(json!(null)))
}

/// Escape for Telegram's HTML parse mode. Only these three are special, and
/// this is far less error-prone than MarkdownV2's escaping rules.
pub(crate) fn esc(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

/// Send a message to the bound chat. Returns the new message_id.
pub(crate) fn send(app: &AppHandle, html: &str) -> Result<i64, String> {
    send_with(app, html, None)
}

/// Send with an optional inline keyboard (a `reply_markup` value).
pub(crate) fn send_with(
    app: &AppHandle,
    html: &str,
    markup: Option<serde_json::Value>,
) -> Result<i64, String> {
    let cfg = config(app);
    let chat_id = cfg.chat_id.ok_or("no Telegram chat is paired")?;
    let token = load_token().ok_or("no Telegram bot token")?;
    let mut body = json!({
        "chat_id": chat_id,
        "text": redact_secrets(html),
        "parse_mode": "HTML",
        "link_preview_options": { "is_disabled": true },
    });
    if let Some(m) = markup {
        body["reply_markup"] = m;
    }
    let r = api(&token, "sendMessage", body)?;
    r.get("message_id")
        .and_then(|m| m.as_i64())
        .ok_or_else(|| "no message_id in response".to_string())
}

// ---------- messages that wait for the connection ----------

/// A message Telegram did not take yet. Kept on disk, so it still goes out
/// after a restart.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Held {
    html: String,
    at: i64,
    tries: u32,
    next: i64,
}

const HELD_MAX: usize = 50;
const HELD_FOR_MS: i64 = 24 * 60 * 60 * 1000;

/// 15 s, then doubling up to 10 minutes.
fn wait_ms(tries: u32) -> i64 {
    (15_000 << tries.min(6)).min(600_000)
}

fn held_path() -> Option<std::path::PathBuf> {
    crate::home_var().ok().map(|h| std::path::Path::new(&h).join(".even/telegram-outbox.json"))
}

fn load_held(p: Option<std::path::PathBuf>) -> Vec<Held> {
    p.and_then(|p| std::fs::read_to_string(p).ok()).and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn save_held(list: &[Held]) {
    let Some(p) = held_path() else { return };
    if list.is_empty() {
        let _ = std::fs::remove_file(&p);
        return;
    }
    let Ok(s) = serde_json::to_string(list) else { return };
    if let Err(e) = crate::agent_threads::write_atomic(&p, &s) {
        eprintln!("[telegram] waiting messages not saved: {e}");
        return;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600));
    }
}

fn hold(list: &mut Vec<Held>, html: String, now: i64) {
    list.push(Held { html, at: now, tries: 0, next: now + wait_ms(0) });
    if list.len() > HELD_MAX {
        list.remove(0);
    }
}

/// The text of a message that went out late says from when it is.
fn late_text(h: &Held, now: i64) -> String {
    let mins = (now - h.at) / 60_000;
    match mins {
        ..=1 => h.html.clone(),
        2..=89 => format!("{}\n<i>From {mins} minutes ago</i>", h.html),
        _ => format!("{}\n<i>From {} hours ago</i>", h.html, (mins + 30) / 60),
    }
}

/// Send, or keep the message and send it once Telegram can be reached.
/// `Ok(true)`: it is there. `Ok(false)`: it waits. `Err`: it will never go.
pub(crate) fn send_or_hold(app: &AppHandle, html: &str) -> Result<bool, String> {
    match send(app, html) {
        Ok(_) => Ok(true),
        Err(e) if passing(&e) => {
            eprintln!("[telegram] will send later: {e}");
            let state = app.state::<TelegramState>();
            let mut held = lock(&state.held);
            hold(&mut held, redact_secrets(html), now_ms());
            save_held(&held);
            Ok(false)
        }
        Err(e) => Err(e),
    }
}

/// Send the oldest waiting message that is due. One per tick.
fn flush_held(app: &AppHandle) {
    let state = app.state::<TelegramState>();
    let now = now_ms();
    let due = {
        let mut held = lock(&state.held);
        let before = held.len();
        held.retain(|h| now - h.at < HELD_FOR_MS);
        if held.len() != before {
            save_held(&held);
        }
        held.iter().find(|h| h.next <= now).cloned()
    };
    let Some(h) = due else { return };
    let gone = match send(app, &late_text(&h, now)) {
        Ok(_) => true,
        Err(e) if passing(&e) => false,
        Err(e) => {
            eprintln!("[telegram] a waiting message was dropped: {e}");
            true
        }
    };
    let mut held = lock(&state.held);
    if let Some(i) = held.iter().position(|x| x.at == h.at && x.html == h.html) {
        if gone {
            held.remove(i);
        } else {
            held[i].tries += 1;
            held[i].next = now_ms() + wait_ms(held[i].tries);
        }
    }
    save_held(&held);
}

/// Put an approval in the chat, and keep trying while it is still waiting for
/// an answer.
fn send_gate_card(app: &AppHandle, gate_id: String, text: String, markup: Option<serde_json::Value>) {
    let app = app.clone();
    // Off-thread: the gate registration path is on the hook's request thread
    // and must not block on the network.
    std::thread::spawn(move || {
        let mut tries = 0;
        loop {
            match send_with(&app, &text, markup.clone()) {
                Ok(mid) => {
                    lock(&app.state::<TelegramState>().gates).insert(gate_id, (mid, text));
                    return;
                }
                Err(e) if passing(&e) => eprintln!("[telegram] approval not sent yet: {e}"),
                Err(e) => {
                    eprintln!("[telegram] approval not sent: {e}");
                    return;
                }
            }
            std::thread::sleep(Duration::from_secs((5 << tries.min(4)).min(60)));
            tries += 1;
            if crate::gates::poll(&app, &gate_id).decided {
                return;
            }
        }
    });
}

/// Edit a message in place. `Ok(false)` means Telegram rejected it as unchanged,
/// which is normal when a throttled snapshot lands twice and is not an error.
pub(crate) fn edit(
    app: &AppHandle,
    message_id: i64,
    html: &str,
    markup: Option<serde_json::Value>,
) -> Result<bool, String> {
    let cfg = config(app);
    let chat_id = cfg.chat_id.ok_or("no Telegram chat is paired")?;
    let token = load_token().ok_or("no Telegram bot token")?;
    let mut body = json!({
        "chat_id": chat_id,
        "message_id": message_id,
        "text": redact_secrets(html),
        "parse_mode": "HTML",
        "link_preview_options": { "is_disabled": true },
    });
    if let Some(m) = markup {
        body["reply_markup"] = m;
    }
    match api(&token, "editMessageText", body) {
        Ok(_) => Ok(true),
        Err(e) if e.contains("message is not modified") => Ok(false),
        Err(e) => Err(e),
    }
}

// ---------- markdown -> Telegram HTML ----------

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_string();
    }
    let cut: String = s.chars().take(max).collect();
    format!("{cut}\n… (truncated)")
}

fn find(b: &[char], from: usize, c: char) -> Option<usize> {
    (from..b.len()).find(|&k| b[k] == c)
}

fn find2(b: &[char], from: usize, a: char, c: char) -> Option<usize> {
    if b.len() < 2 {
        return None;
    }
    (from..b.len() - 1).find(|&k| b[k] == a && b[k + 1] == c)
}

/// Inline markers on ALREADY-ESCAPED text: `code`, **bold**, *italic*, [t](url).
/// Escaping first is what makes agent output unable to inject markup.
fn inline(s: &str) -> String {
    let b: Vec<char> = s.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == '`' {
            if let Some(j) = find(&b, i + 1, '`') {
                out.push_str("<code>");
                out.extend(b[i + 1..j].iter());
                out.push_str("</code>");
                i = j + 1;
                continue;
            }
        }
        if b[i] == '*' && i + 1 < b.len() && b[i + 1] == '*' {
            if let Some(j) = find2(&b, i + 2, '*', '*') {
                out.push_str("<b>");
                out.extend(b[i + 2..j].iter());
                out.push_str("</b>");
                i = j + 2;
                continue;
            }
        }
        // Italic only at word boundaries, so snake_case names and "a * b" stay
        // as written instead of turning into italics.
        let word = |k: usize| b.get(k).is_some_and(|c| c.is_alphanumeric());
        if (b[i] == '*' || b[i] == '_') && i + 1 < b.len() && !(i > 0 && word(i - 1)) && !b[i + 1].is_whitespace() {
            let m = b[i];
            if let Some(j) = (i + 1..b.len()).find(|&k| b[k] == m && !b[k - 1].is_whitespace() && !word(k + 1)) {
                if j > i + 1 {
                    out.push_str("<i>");
                    out.extend(b[i + 1..j].iter());
                    out.push_str("</i>");
                    i = j + 1;
                    continue;
                }
            }
        }
        if b[i] == '[' {
            if let Some(close) = find(&b, i + 1, ']') {
                if close + 1 < b.len() && b[close + 1] == '(' {
                    if let Some(end) = find(&b, close + 2, ')') {
                        let text: String = b[i + 1..close].iter().collect();
                        let url: String = b[close + 2..end].iter().collect();
                        if url.starts_with("http") {
                            // The href is attribute context, so quotes must go.
                            let url = url.replace('"', "%22");
                            out.push_str(&format!("<a href=\"{url}\">{text}</a>"));
                            i = end + 1;
                            continue;
                        }
                    }
                }
            }
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

/// A markdown table row ("| a | b |") as its cells, or None.
fn table_cells(line: &str) -> Option<Vec<String>> {
    let t = line.trim();
    if !(t.starts_with('|') && t.ends_with('|') && t.len() > 1) {
        return None;
    }
    Some(t[1..t.len() - 1].split('|').map(|c| c.trim().replace("**", "").replace('`', "")).collect())
}

/// The "|---|:--:|" line under a table's header.
fn is_table_rule(cells: &[String]) -> bool {
    !cells.is_empty() && cells.iter().all(|c| !c.is_empty() && c.chars().all(|ch| matches!(ch, '-' | ':' | ' ')))
}

/// A markdown table as an aligned monospace block (Telegram has no tables).
fn render_table(rows: &[Vec<String>]) -> String {
    let cols = rows.iter().map(|r| r.len()).max().unwrap_or(0);
    let width: Vec<usize> = (0..cols)
        .map(|c| rows.iter().map(|r| r.get(c).map(|x| x.chars().count()).unwrap_or(0)).max().unwrap_or(0).min(28))
        .collect();
    let line = |r: &Vec<String>| {
        (0..cols)
            .map(|c| {
                let cell: String = r.get(c).map(|x| x.chars().take(28).collect()).unwrap_or_default();
                format!("{cell:<w$}", w = width[c])
            })
            .collect::<Vec<_>>()
            .join("  ")
            .trim_end()
            .to_string()
    };
    let mut lines: Vec<String> = Vec::new();
    for (i, r) in rows.iter().enumerate() {
        lines.push(line(r));
        if i == 0 && rows.len() > 1 {
            lines.push(width.iter().map(|w| "─".repeat(*w)).collect::<Vec<_>>().join("  "));
        }
    }
    format!("<pre>{}</pre>\n", esc(&lines.join("\n")))
}

/// Markdown to Telegram's HTML subset (<b> <i> <code> <pre> <a> <blockquote>).
/// Telegram has no headings, lists or tables, so headings become bold, bullets
/// a bullet character, and tables an aligned monospace block.
fn md_to_html(src: &str) -> String {
    let mut out = String::new();
    let mut in_fence = false;
    let mut fence: Vec<&str> = Vec::new();
    let mut table: Vec<Vec<String>> = Vec::new();
    let mut quote: Vec<String> = Vec::new();
    let flush_table = |out: &mut String, table: &mut Vec<Vec<String>>| {
        if !table.is_empty() {
            out.push_str(&render_table(table));
            table.clear();
        }
    };
    let flush_quote = |out: &mut String, quote: &mut Vec<String>| {
        if !quote.is_empty() {
            out.push_str(&format!("<blockquote>{}</blockquote>\n", quote.join("\n")));
            quote.clear();
        }
    };
    let flush_fence = |out: &mut String, fence: &mut Vec<&str>| {
        if !fence.is_empty() {
            out.push_str("<pre><code>");
            out.push_str(&esc(&fence.join("\n")));
            out.push_str("</code></pre>\n");
            fence.clear();
        }
    };
    for raw in src.lines() {
        let t = raw.trim_end();
        if t.trim_start().starts_with("```") {
            if in_fence {
                flush_fence(&mut out, &mut fence);
                in_fence = false;
            } else {
                in_fence = true;
            }
            continue;
        }
        if in_fence {
            fence.push(t);
            continue;
        }
        if let Some(cells) = table_cells(t) {
            flush_quote(&mut out, &mut quote);
            if !is_table_rule(&cells) {
                table.push(cells);
            }
            continue;
        }
        flush_table(&mut out, &mut table);
        let body = t.trim_start();
        if let Some(q) = body.strip_prefix('>') {
            quote.push(inline(&esc(q.trim_start())));
            continue;
        }
        flush_quote(&mut out, &mut quote);
        if body.len() >= 3 && body.chars().all(|c| c == '-' || c == '*' || c == '_') {
            out.push_str("──────────\n");
            continue;
        }
        if body.starts_with('#') {
            let h = body.trim_start_matches('#').trim();
            if !h.is_empty() {
                out.push_str(&format!("<b>{}</b>\n", inline(&esc(h))));
                continue;
            }
        }
        if let Some(rest) = body.strip_prefix("- ").or_else(|| body.strip_prefix("* ")) {
            out.push_str(&format!("• {}\n", inline(&esc(rest))));
            continue;
        }
        out.push_str(&inline(&esc(t)));
        out.push('\n');
    }
    // An unterminated fence just means the agent is still streaming it.
    flush_fence(&mut out, &mut fence);
    flush_table(&mut out, &mut table);
    flush_quote(&mut out, &mut quote);
    out.trim_end().to_string()
}

/// Split long source text at line boundaries so each piece converts to HTML
/// independently — never mid-tag, which is what makes growth-only editing safe.
fn split_source(src: &str, max: usize) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut cur = String::new();
    for line in src.lines() {
        // A single line can blow the budget on its own (minified files, base64,
        // one-line JSON). It has to be hard-split, or the message overflows
        // Telegram's 4096-char cap and is rejected outright — meaning that reply
        // would never appear at all.
        if line.chars().count() > max {
            if !cur.is_empty() {
                out.push(std::mem::take(&mut cur));
            }
            let chars: Vec<char> = line.chars().collect();
            for piece in chars.chunks(max) {
                out.push(piece.iter().collect());
            }
            continue;
        }
        if !cur.is_empty() && cur.chars().count() + line.chars().count() + 1 > max {
            out.push(std::mem::take(&mut cur));
        }
        if !cur.is_empty() {
            cur.push('\n');
        }
        cur.push_str(line);
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// Rebuild with a shrinking budget until the result fits one Telegram message.
/// Escaping expands text by up to 5x (`&` -> `&amp;`), so no fixed source budget
/// is safe; measuring the rendered output is.
fn fit<F: Fn(usize) -> String>(start: usize, f: F) -> String {
    let mut budget = start;
    loop {
        let s = f(budget);
        if s.chars().count() <= TG_MAX || budget <= 40 {
            return s;
        }
        budget /= 2;
    }
}

/// Markdown text as HTML blocks that each fit a Telegram message.
fn text_blocks(text: &str) -> Vec<String> {
    let mut budget = SRC_MAX;
    loop {
        let rendered: Vec<String> = split_source(text, budget)
            .iter()
            .map(|p| md_to_html(p))
            .filter(|r| !r.is_empty())
            .collect();
        if budget <= 200 || rendered.iter().all(|r| r.chars().count() <= TG_MAX) {
            return rendered;
        }
        budget /= 2;
    }
}

fn value_preview(v: &serde_json::Value, max: usize) -> String {
    let s = match v {
        serde_json::Value::String(s) => s.clone(),
        other => serde_json::to_string_pretty(other).unwrap_or_default(),
    };
    truncate(&s, max)
}

fn render_tool(t: &serde_json::Value) -> String {
    fit(TOOL_PREVIEW, |budget| render_tool_at(t, budget))
}

fn render_tool_at(t: &serde_json::Value, preview: usize) -> String {
    let name = t.get("name").and_then(|n| n.as_str()).unwrap_or("tool");
    let err = t.get("errorText").and_then(|e| e.as_str()).filter(|s| !s.is_empty());
    let out = t.get("output").filter(|v| !v.is_null());
    let (icon, status) = match (&err, &out) {
        (Some(_), _) => ("❌", "error"),
        (None, Some(_)) => ("✅", "done"),
        _ => ("⏳", "running"),
    };
    let mut body = format!("{icon} <b>{}</b> · <i>{status}</i>", esc(name));
    if let Some(i) = t.get("input").filter(|v| !v.is_null()) {
        body.push_str(&format!("\n<code>{}</code>", esc(&value_preview(i, preview))));
    }
    if let Some(e) = err {
        body.push_str(&format!("\n<code>{}</code>", esc(&truncate(e, preview))));
    } else if let Some(o) = out {
        body.push_str(&format!("\n<code>{}</code>", esc(&value_preview(o, preview))));
    }
    format!("<blockquote expandable>{body}</blockquote>")
}

/// One assistant message as a list of independently-valid HTML blocks, in the
/// order the agent produced them (so a tool call renders inline where it ran).
fn render_assistant(m: &serde_json::Value) -> Vec<String> {
    let mut blocks: Vec<String> = Vec::new();
    if let Some(r) = m
        .get("reasoning")
        .and_then(|x| x.as_str())
        .filter(|s| !s.trim().is_empty())
    {
        blocks.push(fit(REASONING_MAX, |budget| {
            format!(
                "<blockquote expandable>💭 <i>{}</i></blockquote>",
                esc(&truncate(r, budget))
            )
        }));
    }
    for p in m.get("parts").and_then(|p| p.as_array()).into_iter().flatten() {
        match p.get("type").and_then(|t| t.as_str()).unwrap_or("") {
            "text" => {
                let t = p.get("text").and_then(|t| t.as_str()).unwrap_or("");
                if !t.trim().is_empty() {
                    blocks.extend(text_blocks(t));
                }
            }
            "tool" => {
                if let Some(tool) = p.get("tool") {
                    blocks.push(render_tool(tool));
                }
            }
            _ => {}
        }
    }
    if m.get("error").and_then(|e| e.as_bool()).unwrap_or(false) {
        let t = m
            .get("errorText")
            .and_then(|e| e.as_str())
            .unwrap_or("Something went wrong.");
        blocks.push(format!("⚠️ <i>{}</i>", esc(t)));
    }
    if m.get("pending").and_then(|p| p.as_bool()).unwrap_or(false) {
        blocks.push("<i>▍</i>".into());
    }
    if blocks.is_empty() {
        blocks.push("<i>…</i>".into());
    }
    blocks
}

/// Pack blocks into Telegram-sized messages. Blocks are never split, so the
/// chunk list only ever grows as text streams in — which is what lets us edit
/// message N in place and append message N+1 only when it actually overflows.
fn pack(blocks: &[String]) -> Vec<String> {
    let mut chunks: Vec<String> = Vec::new();
    let mut cur = String::new();
    for b in blocks {
        if !cur.is_empty() && cur.chars().count() + b.chars().count() + 1 > TG_MAX {
            chunks.push(std::mem::take(&mut cur));
        }
        if !cur.is_empty() {
            cur.push('\n');
        }
        cur.push_str(b);
    }
    if !cur.is_empty() {
        chunks.push(cur);
    }
    if chunks.is_empty() {
        chunks.push("<i>…</i>".into());
    }
    chunks
}

fn answer_callback(token: &str, callback_id: &str, text: &str) {
    // Single attempt on purpose: Telegram invalidates a callback query after
    // ~15s, so a retry cannot succeed and every attempt delays the card update
    // that actually matters.
    let r = api_once(
        token,
        "answerCallbackQuery",
        json!({ "callback_query_id": callback_id, "text": text }),
    );
    if let Err(e) = r {
        eprintln!("[telegram] answerCallbackQuery failed: {e}");
    }
}

// ---------- approval gates ----------

/// Is the bound chat on the approver list inside the vault? telegram.json is a
/// plain file, so a chat id in it proves nothing by itself. Nor does a tap
/// count while agents have been driving Telegram's web app in Even.
fn chat_trusted(app: &AppHandle, token: &str) -> bool {
    let Some(chat) = config(app).chat_id else { return false };
    !crate::own_ui::agent_drove_telegram() && crate::vault::approvers::trusted(&crate::vault::approvers::telegram(token, chat))
}

#[tauri::command]
pub async fn telegram_can_approve(app: AppHandle) -> Result<bool, String> {
    crate::offmain::run(move || load_token().is_some_and(|t| chat_trusted(&app, &t))).await
}

/// Let a chat paired before the approver list existed answer payments too.
#[tauri::command]
pub async fn telegram_allow_payments(app: AppHandle) -> Result<(), String> {
    let chat = config(&app).chat_id.ok_or("no Telegram chat is paired")?;
    crate::offmain::run(move || {
        let token = load_token().ok_or("no bot token")?;
        crate::vault::approvers::trust(&crate::vault::approvers::telegram(&token, chat))
    })
    .await?
}

/// A gate is in scope if it happened in an allowed folder OR below it.
/// Deliberately a shade looser than `folder_allowed` (which governs launching
/// and demands an exact match): an agent legitimately works in subdirectories of
/// the folder you exposed, and a gate carries the command about to run there.
fn gate_in_scope(cfg: &TelegramConfig, cwd: &str) -> bool {
    if !cfg.enabled || cfg.chat_id.is_none() || cwd.is_empty() {
        return false;
    }
    let cwd = cwd.trim_end_matches('/');
    cfg.folders.iter().any(|f| {
        let f = f.trim_end_matches('/');
        cwd == f || cwd.starts_with(&format!("{f}/"))
    })
}

/// Offer an approval gate to the paired chat. Called for every gate; returns
/// immediately if Telegram is off, unpaired, or the folder is not exposed —
/// a gate outside the allowlist must not leak its command here.
pub(crate) fn on_gate(
    app: &AppHandle,
    gate_id: &str,
    identity: &str,
    tool: &str,
    command: &str,
    cwd: &str,
) {
    let cfg = config(app);
    if !gate_in_scope(&cfg, cwd) {
        return;
    }
    let folder = cwd.rsplit(['/', '\\']).next().unwrap_or(cwd).to_string();
    let text = format!(
        "🔐 <b>{}</b> wants to run <code>{}</code> in <code>{}</code>\n\n<pre><code>{}</code></pre>",
        esc(identity),
        esc(tool),
        esc(&folder),
        esc(&truncate(command, 900))
    );
    let markup = keyboard(vec![vec![
        ("✅ Approve".into(), format!("g:{gate_id}:a")),
        ("⛔ Deny".into(), format!("g:{gate_id}:d")),
    ]]);
    send_gate_card(app, gate_id.to_string(), text, Some(markup));
}

/// What a Vault approval says in Telegram: who asks, then the facts exactly as
/// the card in Even shows them (`facts`: site, amount, card, where it goes,
/// the merchant as the agent's claim), then the explanation. Only the
/// explanation is ever cut.
///
/// `Err`: the facts cannot all be shown as they are (too long, or Even's own
/// filter would change them). Then the text asks the user to answer in Even,
/// and the caller sends it without buttons.
fn vault_text(identity: &str, facts: &str, note: &str) -> Result<String, String> {
    let who = esc(&truncate(identity, 60));
    let refuse = |why: &str| {
        format!("💳 <b>{who}</b> needs your approval\n\n{why} Open Even on your computer to see the request and answer it.")
    };
    // Telegram counts UTF-16 units, after it reads the markup. Counting the
    // markup too only makes this stricter.
    let units = |s: &str| s.encode_utf16().count();
    let clean = |s: &str| redact_secrets(&crate::secret_guard::redact_card_numbers(s));
    let shown = esc(facts.trim());
    let head = format!("💳 <b>{who}</b> needs your approval\n\n{shown}");
    let text = clean(&head);
    if shown.is_empty() || !text.contains(&shown) {
        return Err(clean(&refuse("This request cannot be shown here in full.")));
    }
    if units(&text) > TG_MAX {
        return Err(clean(&refuse("This request is too long to show here in full.")));
    }
    let mut keep = note.trim().chars().count();
    while keep > 0 {
        let full = clean(&format!("{head}\n\n{}", esc(&truncate(note.trim(), keep))));
        if units(&full) <= TG_MAX && full.contains(&shown) {
            return Ok(full);
        }
        keep = keep * 3 / 4;
    }
    Ok(text)
}

/// Offer an Assistant Vault approval (a card payment, a code, a saved password
/// or details) to the paired chat. Unlike command gates these are not tied to
/// a folder: `facts` name the site, the amount and the card by label and last
/// four only, so it goes out whenever Telegram is on and paired. Approve /
/// Deny only, never "always", and no buttons at all when the message cannot
/// show every fact.
pub(crate) fn on_vault_gate(app: &AppHandle, gate_id: &str, identity: &str, facts: &str, note: &str) {
    let cfg = config(app);
    if !cfg.enabled || cfg.chat_id.is_none() {
        return;
    }
    let (text, markup) = match vault_text(identity, facts, note) {
        Ok(t) => (
            t,
            Some(keyboard(vec![vec![
                ("✅ Approve".into(), format!("g:{gate_id}:a")),
                ("⛔ Deny".into(), format!("g:{gate_id}:d")),
            ]])),
        ),
        Err(t) => (t, None),
    };
    send_gate_card(app, gate_id.to_string(), text, markup);
}

/// Settle a gate from a button tap. Whoever answers first wins — the desktop
/// card, a phone, or this — so a tap that lost the race says so rather than
/// silently doing nothing.
fn decide_gate(app: &AppHandle, token: &str, cb_id: &str, gate_id: &str, approved: bool) {
    let already = crate::gates::poll(app, gate_id).decided;
    if let (false, Some(kind)) = (already, crate::gates::kind_of(app, gate_id)) {
        if crate::gates::human_only(&kind) {
            let trusted = chat_trusted(app, token);
            if let Err(why) = crate::gates::may_answer(&kind, approved, crate::gates::Via::Remote { trusted }) {
                // Left pending: the card in Even still answers it.
                answer_callback(token, cb_id, &why);
                return;
            }
        }
    }
    let verdict = if already {
        "Already decided elsewhere."
    } else if approved {
        crate::gates::gate_decide(app.clone(), gate_id.to_string(), true, "Telegram".into(), None);
        "Approved."
    } else {
        crate::gates::gate_decide(app.clone(), gate_id.to_string(), false, "Telegram".into(), None);
        "Denied."
    };
    answer_callback(token, cb_id, verdict);

    // Strip the buttons so the card cannot be tapped again, keeping the command
    // visible and appending what was decided.
    let card = lock(&app.state::<TelegramState>().gates).remove(gate_id);
    if let Some((mid, original)) = card {
        let mark = if already {
            "• decided elsewhere"
        } else if approved {
            "✅ approved from Telegram"
        } else {
            "⛔ denied from Telegram"
        };
        let body = format!("{original}\n\n<i>{mark}</i>");
        if let Err(e) = edit(app, mid, &body, Some(json!({ "inline_keyboard": [] }))) {
            eprintln!("[telegram] gate card update failed: {e}");
        }
    }
}

// ---------- snapshot mirroring ----------

/// Fan a chat snapshot out to Telegram. Called from `pager_push_chat` on every
/// change (~10/s while streaming) and must stay cheap: it only parks the newest
/// snapshot, because the caller is a synchronous Tauri command and the actual
/// API calls are rate-limited anyway. The flusher thread does the I/O.
pub(crate) fn push_chat(
    app: &AppHandle,
    chat_id: &str,
    messages_json: &str,
    title: Option<&str>,
    status: Option<&str>,
) {
    let state = app.state::<TelegramState>();
    let mut chats = lock(&state.chats);
    let Some(c) = chats.get_mut(chat_id) else {
        return; // not a Telegram-mirrored chat
    };
    c.latest = Some(messages_json.to_string());
    c.thinking = status == Some("thinking");
    if let Some(t) = title {
        c.title = t.to_string();
    }
}

/// Keep Telegram's "typing…" hint alive while a turn runs. Cheap, and it is the
/// difference between "nothing is happening" and "it is working".
fn tick_typing(app: &AppHandle) {
    let due: Vec<i64> = {
        let state = app.state::<TelegramState>();
        let mut chats = lock(&state.chats);
        let now = now_ms();
        chats
            .values_mut()
            .filter(|c| c.thinking && now - c.last_typing >= TYPING_EVERY_MS)
            .map(|c| {
                c.last_typing = now;
                1
            })
            .collect()
    };
    if due.is_empty() {
        return;
    }
    let Some(chat_id) = config(app).chat_id else { return };
    let Some(token) = load_token() else { return };
    let _ = api(
        &token,
        "sendChatAction",
        json!({ "chat_id": chat_id, "action": "typing" }),
    );
}

/// Flush one chat's parked snapshot: render each message and send or edit the
/// Telegram messages backing it. Runs on the flusher thread with no lock held
/// across HTTP.
fn flush_chat(app: &AppHandle, chat_id: &str) {
    let state = app.state::<TelegramState>();
    let (snapshot, mut msgs, mut order, mut echo) = {
        let mut chats = lock(&state.chats);
        let Some(c) = chats.get_mut(chat_id) else { return };
        let Some(snap) = c.latest.take() else { return };
        c.last_flush = now_ms();
        (snap, c.msgs.clone(), c.order.clone(), c.echo.clone())
    };

    let mut missed = false;
    let parsed: Vec<serde_json::Value> = serde_json::from_str(&snapshot).unwrap_or_default();
    for m in &parsed {
        let id = m.get("id").and_then(|i| i.as_str()).unwrap_or("").to_string();
        if id.is_empty() {
            continue;
        }
        let role = m.get("role").and_then(|r| r.as_str()).unwrap_or("");

        let chunks = if role == "user" {
            let text = m
                .get("parts")
                .and_then(|p| p.as_array())
                .and_then(|a| a.first())
                .and_then(|p| p.get("text"))
                .and_then(|t| t.as_str())
                .unwrap_or("")
                .to_string();
            // Already settled on a previous flush, either way.
            if let Some(t) = msgs.get(&id) {
                if t.suppressed || !t.parts.is_empty() {
                    continue;
                }
            }
            // Sent from Telegram? It is already on screen; do not echo it.
            if echo.front().map(|e| e == &text).unwrap_or(false) {
                echo.pop_front();
                if !order.contains(&id) {
                    order.push(id.clone());
                }
                msgs.insert(id.clone(), TgMsg { suppressed: true, ..Default::default() });
                continue;
            }
            pack(&[format!("<b>You</b>\n{}", md_to_html(&text))])
        } else {
            pack(&render_assistant(m))
        };

        let entry = msgs.entry(id.clone()).or_default();
        if !order.contains(&id) {
            order.push(id.clone());
        }
        // Files the assistant attached to this reply (ea_attach): send each
        // once, as media, off the flusher thread (uploads can be slow).
        if role != "user" {
            let fresh: Vec<String> = reply_file_ids(m)
                .into_iter()
                .filter(|f| !entry.files_sent.contains(f))
                .collect();
            if !fresh.is_empty() {
                entry.files_sent.extend(fresh.iter().cloned());
                let app = app.clone();
                std::thread::spawn(move || {
                    for fid in fresh {
                        if let Some(a) = crate::ea::attachments::get(&fid) {
                            send_file_or_notice(&app, &a, None);
                        }
                    }
                });
            }
        }
        for (i, chunk) in chunks.iter().enumerate() {
            if let Some(mid) = entry.parts.get(i).copied() {
                if entry.shown.get(i).map(|s| s == chunk).unwrap_or(false) {
                    continue; // unchanged
                }
                match edit(app, mid, chunk, None) {
                    Ok(_) => {
                        if i < entry.shown.len() {
                            entry.shown[i] = chunk.clone();
                        }
                    }
                    Err(e) => {
                        eprintln!("[telegram] edit failed: {e}");
                        missed |= passing(&e);
                    }
                }
            } else {
                match send(app, chunk) {
                    Ok(mid) => {
                        entry.parts.push(mid);
                        entry.shown.push(chunk.clone());
                    }
                    Err(e) => {
                        eprintln!("[telegram] send failed: {e}");
                        missed |= passing(&e);
                        break; // try again on the next flush
                    }
                }
            }
        }
    }

    let mut chats = lock(&state.chats);
    if let Some(c) = chats.get_mut(chat_id) {
        c.msgs = msgs;
        c.order = order;
        c.echo = echo;
        if missed {
            // The end of a reply must land even if nothing new comes to push it.
            c.latest.get_or_insert(snapshot);
            c.last_flush = now_ms() + wait_ms(c.failed) - MIN_EDIT_MS;
            c.failed += 1;
        } else {
            c.failed = 0;
        }
    }
}

/// One ticker for every mirrored chat. Keeps edits to at most one per
/// MIN_EDIT_MS per chat, and because it re-reads `latest` each tick the final
/// state of a turn always lands even if the stream ended mid-throttle.
fn start_flusher(app: &AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || loop {
        std::thread::sleep(FLUSH_TICK);
        tick_typing(&app);
        flush_held(&app);
        let due: Vec<String> = {
            let state = app.state::<TelegramState>();
            let chats = lock(&state.chats);
            let now = now_ms();
            chats
                .iter()
                .filter(|(_, c)| c.latest.is_some() && now - c.last_flush >= MIN_EDIT_MS)
                .map(|(id, _)| id.clone())
                .collect()
        };
        for id in due {
            flush_chat(&app, &id);
        }
    });
}

// ---------- poll loop ----------

/// Start the long-poll loop. Safe to call repeatedly; only the first call for a
/// given process spawns the thread, and the thread parks itself while the
/// surface is disabled or unconfigured.
/// Before this surface there was a separate Telegram relay (Mission Control): a
/// script Even kept running, with its bot token in plain text in telegram.json.
/// Stop one that is still around, and remove what it left.
fn clear_old_relay(even: &std::path::Path) {
    let script = even.join("even-relay").join("relay.mjs");
    if script.exists() {
        #[cfg(unix)]
        let _ = crate::proc::command("pkill").arg("-f").arg(&script).status();
    }
    for dir in ["even-relay", "bridges"] {
        let _ = std::fs::remove_dir_all(even.join(dir));
    }
    for file in ["relay-state.json", "relay.lock"] {
        let _ = std::fs::remove_file(even.join(file));
    }
}

pub fn start_poller(app: &AppHandle) {
    if let Ok(home) = crate::home_var() {
        clear_old_relay(&std::path::Path::new(&home).join(".even"));
    }
    if config_path().and_then(|p| std::fs::read_to_string(p).ok()).is_some_and(|s| s.contains("\"botToken\"")) {
        // Saving writes only this surface's own settings.
        save_config(&load_config());
    }
    {
        let state = app.state::<TelegramState>();
        let mut running = lock(&state.polling);
        if *running {
            return;
        }
        *running = true;
    }
    start_flusher(app);
    let app = app.clone();
    std::thread::spawn(move || {
        let mut backoff = ERROR_BACKOFF_MIN;
        loop {
        let cfg = config(&app);
        let token = load_token();
        // Parked: nothing to poll until the user turns it on and sets a token.
        let (Some(token), true) = (token, cfg.enabled) else {
            std::thread::sleep(Duration::from_secs(3));
            continue;
        };

        let body = json!({
            "offset": cfg.offset,
            "timeout": POLL_SECS,
            "allowed_updates": ["message", "callback_query"],
        });
        match api(&token, "getUpdates", body) {
            Ok(result) => {
                let updates = result.as_array().cloned().unwrap_or_default();
                let mut max_id = cfg.offset - 1;
                for u in &updates {
                    if let Some(id) = u.get("update_id").and_then(|i| i.as_i64()) {
                        max_id = max_id.max(id);
                    }
                    if let Err(e) = handle_update(&app, &token, u) {
                        eprintln!("[telegram] update failed: {e}");
                    }
                }
                if updates.is_empty() {
                    std::thread::sleep(POLL_IDLE);
                } else {
                    // Ack by advancing the cursor past the batch. No idle wait:
                    // a busy chat should drain as fast as it can.
                    update_config(&app, |c| c.offset = max_id + 1);
                }
                backoff = ERROR_BACKOFF_MIN;
            }
            Err(e) => {
                eprintln!("[telegram] poll: {e}");
                std::thread::sleep(backoff);
                backoff = (backoff * 2).min(ERROR_BACKOFF_MAX);
            }
        }
        }
    });
}

/// Route one update. Everything that is not from the bound chat is dropped
/// before it can reach any command handler — except a pair redemption, which is
/// how a chat becomes bound in the first place.
fn handle_update(
    app: &AppHandle,
    token: &str,
    u: &serde_json::Value,
) -> Result<(), String> {
    if let Some(cb) = u.get("callback_query") {
        let chat_id = cb
            .pointer("/message/chat/id")
            .and_then(|c| c.as_i64())
            .unwrap_or_default();
        let cb_id = cb.get("id").and_then(|i| i.as_str()).unwrap_or_default();
        if config(app).chat_id != Some(chat_id) {
            answer_callback(token, cb_id, "This chat is not paired with Even.");
            return Ok(());
        }
        let data = cb.get("data").and_then(|d| d.as_str()).unwrap_or_default();
        return handle_callback(app, token, cb_id, data);
    }

    let Some(m) = u.get("message") else { return Ok(()) };
    let chat_id = m
        .pointer("/chat/id")
        .and_then(|c| c.as_i64())
        .ok_or("update without chat id")?;
    let text = m.get("text").and_then(|t| t.as_str()).unwrap_or("").trim().to_string();
    if text.is_empty() {
        return Ok(());
    }

    // Pairing is the only thing an unbound chat may do.
    let (cmd, arg) = split_command(&text);
    if cmd == "/start" || cmd == "/pair" {
        return handle_pair(app, token, chat_id, m, arg);
    }
    if config(app).chat_id != Some(chat_id) {
        let _ = api(
            token,
            "sendMessage",
            json!({ "chat_id": chat_id, "text": "This chat is not paired with Even." }),
        );
        return Ok(());
    }
    handle_command(app, token, &cmd, arg, &text)
}

/// Split "/cmd@bot rest" into ("/cmd", "rest"). Plain text yields ("", text).
fn split_command(text: &str) -> (String, &str) {
    if !text.starts_with('/') {
        return (String::new(), text);
    }
    let (head, rest) = match text.find(char::is_whitespace) {
        Some(i) => (&text[..i], text[i..].trim_start()),
        None => (text, ""),
    };
    // Group chats address bots as /cmd@BotName.
    let head = head.split('@').next().unwrap_or(head);
    (head.to_ascii_lowercase(), rest)
}

fn handle_pair(
    app: &AppHandle,
    token: &str,
    chat_id: i64,
    msg: &serde_json::Value,
    arg: &str,
) -> Result<(), String> {
    let reply = |text: &str| {
        let _ = api(
            token,
            "sendMessage",
            json!({ "chat_id": chat_id, "text": text, "parse_mode": "HTML" }),
        );
    };

    if config(app).chat_id == Some(chat_id) {
        reply("Already paired with Even. Send /help to see what I can do.");
        return Ok(());
    }
    if arg.is_empty() {
        reply("Send the pair code from Even: <code>/pair CODE</code>");
        return Ok(());
    }

    let state = app.state::<TelegramState>();
    let ok = {
        let mut pending = lock(&state.pending_pair);
        match pending.as_ref() {
            Some((code, exp)) if code.eq_ignore_ascii_case(arg.trim()) && *exp > now_ms() => {
                *pending = None;
                true
            }
            _ => false,
        }
    };
    if !ok {
        reply("That pair code is wrong or has expired. Generate a new one in Even.");
        return Ok(());
    }

    let label = msg
        .pointer("/from/first_name")
        .and_then(|n| n.as_str())
        .or_else(|| msg.pointer("/from/username").and_then(|n| n.as_str()))
        .unwrap_or("Telegram")
        .to_string();
    update_config(app, |c| {
        c.chat_id = Some(chat_id);
        c.chat_label = label.clone();
        c.paired_at = now_ms();
    });
    // The pair code was shown on a screen agents cannot use.
    if let Err(e) = crate::vault::approvers::trust(&crate::vault::approvers::telegram(token, chat_id)) {
        eprintln!("[telegram] could not allow payment approvals for this chat: {e}");
    }
    crate::telemetry::track("telegram.paired", json!({}));

    let cfg = config(app);
    let folders = if cfg.folders.is_empty() {
        "\n\n⚠ No folders are enabled yet. Open Even → Settings → Telegram and enable the folders you want to reach from here.".to_string()
    } else {
        format!("\n\nEnabled folders:\n{}", folder_list_html(&cfg))
    };
    reply(&format!(
        "✅ Paired with Even.\n\n<b>This chat is not end-to-end encrypted.</b> Anything an agent prints here is readable by Telegram.{folders}\n\nSend /help for commands."
    ));
    Ok(())
}

fn folder_list_html(cfg: &TelegramConfig) -> String {
    cfg.folders
        .iter()
        .map(|f| {
            let name = f.rsplit('/').next().unwrap_or(f.as_str());
            format!("• <code>{}</code>", esc(name))
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The folders a launch may target, straight from the PERSISTED allowlist so a
/// button's index still means the same thing after a restart.
fn folder_choices(app: &AppHandle) -> Vec<(String, String)> {
    config(app)
        .folders
        .into_iter()
        .map(|p| {
            let name = p.rsplit(['/', '\\']).next().unwrap_or(&p).to_string();
            (p, name)
        })
        .collect()
}

/// Resolve a button's agent reference: ("g", agent id) or ("s", specialist index).
/// Returns (install_id, agent, label).
fn resolve_agent(app: &AppHandle, kind: &str, key: &str) -> Option<(String, String, String)> {
    match kind {
        "g" => crate::pager::launchable_agents(app)
            .into_iter()
            .find(|(id, _)| id == key)
            .map(|(id, label)| (String::new(), id, label)),
        "s" => crate::pager::installed_specialists()
            .into_iter()
            .nth(key.parse::<usize>().ok()?)
            .map(|(install_id, label)| (install_id, String::new(), label)),
        _ => None,
    }
}

fn keyboard(rows: Vec<Vec<(String, String)>>) -> serde_json::Value {
    json!({
        "inline_keyboard": rows
            .into_iter()
            .map(|row| {
                row.into_iter()
                    .map(|(text, data)| json!({ "text": text, "callback_data": data }))
                    .collect::<Vec<_>>()
            })
            .collect::<Vec<_>>()
    })
}

/// `/new` step 1: offer the agents. Every button carries everything needed to
/// act on it (`a:g:<agent>` / `a:s:<index>`), so a tap still works after a
/// restart and an old keyboard never resolves to someone else's choice.
fn offer_agents(app: &AppHandle, token: &str) -> Result<(), String> {
    if folder_choices(app).is_empty() {
        reply_html(
            app,
            token,
            "No folders are enabled for Telegram.\n\nOpen Even → Settings → Telegram and enable a folder first.",
        );
        return Ok(());
    }

    let mut rows: Vec<Vec<(String, String)>> = crate::pager::launchable_agents(app)
        .into_iter()
        .map(|(id, label)| vec![(label, format!("a:g:{id}"))])
        .collect();
    for (i, (_, label)) in crate::pager::installed_specialists().into_iter().enumerate() {
        rows.push(vec![(label, format!("a:s:{i}"))]);
    }
    if rows.is_empty() {
        reply_html(app, token, "No coding agents are installed on this machine.");
        return Ok(());
    }

    let markup = keyboard(rows);
    let _ = api(
        token,
        "sendMessage",
        json!({
            "chat_id": config(app).chat_id,
            "text": "Which agent?",
            "reply_markup": markup,
        }),
    );
    Ok(())
}

fn reply_html(app: &AppHandle, token: &str, text: &str) {
    let r = api(
        token,
        "sendMessage",
        json!({
            "chat_id": config(app).chat_id,
            "text": text,
            "parse_mode": "HTML",
            "link_preview_options": { "is_disabled": true },
        }),
    );
    if let Err(e) = r {
        eprintln!("[telegram] reply failed (message lost): {e}");
    }
}

/// Register a mirrored chat and ask the frontend to run it. The frontend owns
/// the conversation exactly as it does for the phone — same event, same
/// reducers — so nothing downstream knows or cares that this came from Telegram.
fn open_chat(
    app: &AppHandle,
    install_id: &str,
    agent: &str,
    agent_label: &str,
    folder: &str,
    label: &str,
) -> String {
    let chat_id = format!("tg-{}", rand_code().to_lowercase());
    {
        let state = app.state::<TelegramState>();
        lock(&state.chats).insert(
            chat_id.clone(),
            TgChat {
                title: format!("{agent_label} · {label}"),
                ..Default::default()
            },
        );
        *lock(&state.active) = Some(chat_id.clone());
    }
    let _ = app.emit(
        "pager-chat",
        json!({
            "action": "open",
            "chatId": chat_id,
            "installId": if install_id.is_empty() { serde_json::Value::Null } else { json!(install_id) },
            "agent": if agent.is_empty() { serde_json::Value::Null } else { json!(agent) },
            "folder": folder,
        }),
    );
    crate::telemetry::track("telegram.chat_open", json!({}));
    chat_id
}

/// Commands from the bound chat.
fn handle_command(
    app: &AppHandle,
    token: &str,
    cmd: &str,
    _arg: &str,
    text: &str,
) -> Result<(), String> {
    let reply = |text: String| reply_html(app, token, &text);

    // Not a command: route it into the active chat as a turn. `/model` rides the
    // same path on purpose — the frontend's sendTurn owns it, so the phone pager
    // and Telegram get one implementation instead of two that drift.
    if cmd.is_empty() || cmd == "/model" || cmd == "/agent" {
        let state = app.state::<TelegramState>();
        let active = lock(&state.active).clone();
        let Some(chat_id) = active else {
            // No agent chat open: the message is for the user's assistant (one
            // conversation across desktop, phone and Telegram). Before the
            // assistant is set up, say how to start one instead.
            if crate::ea::onboarded() {
                crate::even_agents::audit::note_remote_chat(
                    "telegram",
                    "Telegram",
                    text.chars().count() as u64,
                    now_ms(),
                );
                // Nova's replies stream into this chat through the same mirror
                // agent chats use (edited in place as they grow, markdown as
                // Telegram HTML). It is never the `active` agent chat.
                {
                    let state = app.state::<TelegramState>();
                    lock(&state.chats).entry(EA_CHAT_ID.to_string()).or_insert_with(|| TgChat {
                        title: crate::ea::display_name(),
                        ..Default::default()
                    });
                }
                let _ = app.emit("ea-remote", json!({ "text": text, "channel": "telegram" }));
                if let Some(cid) = config(app).chat_id {
                    let _ = api(token, "sendChatAction", json!({ "chat_id": cid, "action": "typing" }));
                }
                crate::telemetry::track("telegram.ea_send", json!({}));
            } else {
                reply("No agent chat is open. Send /new to start one, or set up your assistant in Even.".into());
            }
            return Ok(());
        };
        let known = {
            let mut chats = lock(&state.chats);
            match chats.get_mut(&chat_id) {
                Some(c) => {
                    // Telegram already renders the user's own message; remember it
                    // so the snapshot's copy is skipped rather than echoed back.
                    c.echo.push_back(text.to_string());
                    true
                }
                None => false,
            }
        };
        if !known {
            *lock(&state.active) = None;
            reply("That chat is gone. Send /new to start another.".into());
            return Ok(());
        }
        crate::even_agents::audit::note_remote_chat(
            "telegram",
            "Telegram",
            text.chars().count() as u64,
            now_ms(),
        );
        let _ = app.emit(
            "pager-chat",
            json!({ "action": "send", "chatId": chat_id, "text": text }),
        );
        crate::telemetry::track("telegram.chat_send", json!({}));
        return Ok(());
    }

    match cmd {
        "/ea" | "/assistant" => {
            *lock(&app.state::<TelegramState>().active) = None;
            reply(format!(
                "You're talking to {} again. Anything you send goes to your assistant.",
                esc(&crate::ea::display_name())
            ));
        }
        "/help" => reply(
            "<b>Even</b>\n\n\
             /ea: talk to your assistant (the default)\n\
             /new — start an agent chat\n\
             /stop — stop the running turn\n\
             /status — what is running\n\
             /model: show or change the model (your assistant's, or the open agent chat's)\n\
             /agent: show or change the coding agent the same way\n\
             /folders — folders this chat may reach\n\
             /unpair — forget this chat\n\n\
             Any other message goes to the active agent chat.\n\n\
             When an agent hits an approval gate in one of your folders, you get \
             a card here with Approve and Deny."
                .into(),
        ),
        "/folders" => {
            let cfg = config(app);
            if cfg.folders.is_empty() {
                reply("No folders are enabled. Open Even → Settings → Telegram to enable one.".into());
            } else {
                reply(format!("Folders this chat may reach:\n{}", folder_list_html(&cfg)));
            }
        }
        "/new" => return offer_agents(app, token),
        "/stop" => {
            let state = app.state::<TelegramState>();
            let active = lock(&state.active).take();
            match active {
                Some(chat_id) => {
                    lock(&state.chats).remove(&chat_id);
                    let _ = app.emit("pager-chat", json!({ "action": "close", "chatId": chat_id }));
                    reply("Chat closed. Send /new to start another.".into());
                }
                None => reply("No agent chat is open.".into()),
            }
        }
        "/status" => {
            let cfg = config(app);
            let state = app.state::<TelegramState>();
            // Clone the id first: never hold `active` while taking `chats`.
            let active_id = lock(&state.active).clone();
            let (open, active) = {
                let chats = lock(&state.chats);
                (
                    chats.len(),
                    active_id
                        .and_then(|id| chats.get(&id).map(|c| c.title.clone()))
                        .unwrap_or_else(|| "none".into()),
                )
            };
            reply(format!(
                "Paired to <b>{}</b>\n{} folder(s) enabled\nSurface: {}\nOpen chats: {open}\nActive: {}",
                esc(&cfg.chat_label),
                cfg.folders.len(),
                if cfg.enabled { "on" } else { "off" },
                esc(&active),
            ));
        }
        "/unpair" => {
            update_config(app, |c| {
                c.chat_id = None;
                c.chat_label.clear();
                c.paired_at = 0;
            });
            reply("Unpaired. Even will no longer talk to this chat.".into());
        }
        _ => reply("Not wired up yet. Send /help.".into()),
    }
    Ok(())
}

/// Inline-keyboard taps. `callback_data` is capped at 64 bytes, so a button
/// carries a compact but SELF-CONTAINED reference — an agent id or a specialist
/// index, plus an index into the persisted folder allowlist. Nothing depends on
/// in-memory state, so a tap survives a restart and an old keyboard can never
/// resolve to a different choice than the one it was drawn for.
fn handle_callback(
    app: &AppHandle,
    token: &str,
    cb_id: &str,
    data: &str,
) -> Result<(), String> {
    // Approval gate decided.
    if let Some(rest) = data.strip_prefix("g:") {
        if let Some((gate_id, verdict)) = rest.rsplit_once(':') {
            decide_gate(app, token, cb_id, gate_id, verdict == "a");
            return Ok(());
        }
    }

    // Agent picked -> offer folders.
    if let Some(rest) = data.strip_prefix("a:") {
        let mut it = rest.splitn(2, ':');
        let (kind, key) = (it.next().unwrap_or(""), it.next().unwrap_or(""));
        let Some((_, _, label)) = resolve_agent(app, kind, key) else {
            answer_callback(token, cb_id, "That agent is no longer installed.");
            return Ok(());
        };
        let folders = folder_choices(app);
        if folders.is_empty() {
            answer_callback(token, cb_id, "No folders are enabled.");
            return Ok(());
        }
        let rows: Vec<Vec<(String, String)>> = folders
            .iter()
            .enumerate()
            .map(|(i, (_, name))| vec![(name.clone(), format!("f:{kind}:{key}:{i}"))])
            .collect();
        answer_callback(token, cb_id, &label);
        let markup = keyboard(rows);
        let _ = api(
            token,
            "sendMessage",
            json!({
                "chat_id": config(app).chat_id,
                "text": format!("{label} — which folder?"),
                "reply_markup": markup,
            }),
        );
        return Ok(());
    }

    // Folder picked -> open the chat.
    if let Some(rest) = data.strip_prefix("f:") {
        let parts: Vec<&str> = rest.splitn(3, ':').collect();
        let [kind, key, idx] = parts[..] else {
            answer_callback(token, cb_id, "Start again with /new.");
            return Ok(());
        };
        let Some((install_id, agent, label)) = resolve_agent(app, kind, key) else {
            answer_callback(token, cb_id, "That agent is no longer installed.");
            return Ok(());
        };
        let Some((path, name)) = idx
            .parse::<usize>()
            .ok()
            .and_then(|i| folder_choices(app).into_iter().nth(i))
        else {
            answer_callback(token, cb_id, "That folder is no longer enabled.");
            return Ok(());
        };
        // Re-check at the point of use: the allowlist may have changed since
        // the keyboard was drawn.
        if !folder_allowed(&config(app), &path) {
            answer_callback(token, cb_id, "That folder is no longer enabled.");
            return Ok(());
        }
        open_chat(app, &install_id, &agent, &label, &path, &name);
        answer_callback(token, cb_id, &name);
        reply_html(
            app,
            token,
            &format!(
                "▶ <b>{}</b> in <code>{}</code>\n\nSend a message to start.",
                esc(&label),
                esc(&name)
            ),
        );
        return Ok(());
    }

    answer_callback(token, cb_id, "");
    Ok(())
}

// ---------- commands ----------

#[derive(Serialize)]
pub struct TelegramStatusDto {
    pub enabled: bool,
    pub has_token: bool,
    pub bot_username: String,
    pub paired: bool,
    pub chat_label: String,
    pub paired_at: i64,
    pub folders: Vec<String>,
}

#[tauri::command(async)]
pub fn telegram_status(state: State<TelegramState>) -> TelegramStatusDto {
    let cfg = lock(&state.cfg).clone();
    TelegramStatusDto {
        enabled: cfg.enabled,
        has_token: load_token().is_some(),
        bot_username: cfg.bot_username,
        paired: cfg.chat_id.is_some(),
        chat_label: cfg.chat_label,
        paired_at: cfg.paired_at,
        folders: cfg.folders,
    }
}

/// Validate the token with getMe before storing it, so a typo fails here rather
/// than silently in the poll loop.
///
/// Async + offmain because getMe is a network call: a synchronous command runs
/// on the main thread, so a slow or hung Telegram would freeze the whole UI for
/// up to HTTP_TIMEOUT.
#[tauri::command]
pub async fn telegram_set_token(app: AppHandle, token: String) -> Result<String, String> {
    let token = token.trim().to_string();
    if token.is_empty() {
        return Err("Paste the bot token from @BotFather.".into());
    }
    let probe = token.clone();
    let me = crate::offmain::run(move || api(&probe, "getMe", json!({}))).await??;
    let username = me
        .get("username")
        .and_then(|u| u.as_str())
        .unwrap_or_default()
        .to_string();
    store_token(&token);
    update_config(&app, |c| c.bot_username = username.clone());
    start_poller(&app);
    Ok(username)
}

#[tauri::command]
pub fn telegram_clear_token(app: AppHandle) {
    delete_token();
    update_config(&app, |c| {
        c.bot_username.clear();
        c.chat_id = None;
        c.chat_label.clear();
        c.enabled = false;
    });
}

#[derive(Serialize)]
pub struct TelegramPairDto {
    pub code: String,
    pub link: String,
    pub expires_at: i64,
}

#[tauri::command]
pub fn telegram_pair_begin(app: AppHandle) -> Result<TelegramPairDto, String> {
    let cfg = config(&app);
    if load_token().is_none() {
        return Err("Add a bot token first.".into());
    }
    let code = rand_code();
    let expires_at = now_ms() + PAIR_TTL_MS;
    *lock(&app.state::<TelegramState>().pending_pair) = Some((code.clone(), expires_at));
    start_poller(&app);
    let link = if cfg.bot_username.is_empty() {
        String::new()
    } else {
        format!("https://t.me/{}?start={}", cfg.bot_username, code)
    };
    Ok(TelegramPairDto { code, link, expires_at })
}

#[tauri::command]
pub fn telegram_unpair(app: AppHandle) {
    if let (Some(t), Some(chat)) = (load_token(), config(&app).chat_id) {
        std::thread::spawn(move || crate::vault::approvers::forget(&crate::vault::approvers::telegram(&t, chat)));
    }
    update_config(&app, |c| {
        c.chat_id = None;
        c.chat_label.clear();
        c.paired_at = 0;
    });
}

#[tauri::command]
pub fn telegram_set_enabled(app: AppHandle, enabled: bool) {
    update_config(&app, |c| c.enabled = enabled);
    if enabled {
        start_poller(&app);
    }
}

/// Opt a folder in or out. This is the whole privacy control: an agent chat is
/// refused for any folder not on this list.
#[tauri::command]
pub fn telegram_set_folder(app: AppHandle, folder: String, enabled: bool) -> Vec<String> {
    let folder = folder.trim_end_matches('/').to_string();
    update_config(&app, |c| {
        c.folders.retain(|f| f.trim_end_matches('/') != folder);
        if enabled && !folder.is_empty() {
            c.folders.push(folder.clone());
        }
    })
    .folders
}

/// Async for the same reason as `telegram_set_token`: sendMessage is a network call.
#[tauri::command]
pub async fn telegram_test(app: AppHandle) -> Result<(), String> {
    crate::offmain::run(move || send(&app, "🔔 Test from Even. This chat is wired up."))
        .await?
        .map(|_| ())
}

// ---------- files (photos, video, audio, documents) ----------

/// Bot API upload cap for video, audio and documents.
pub(crate) const TG_UPLOAD_MAX: u64 = 50 * 1024 * 1024;
/// Bot API cap for sendPhoto.
pub(crate) const TG_PHOTO_MAX: u64 = 10 * 1024 * 1024;

#[derive(Debug, PartialEq, Clone, Copy)]
pub(crate) enum TgMedia {
    Photo,
    Animation,
    Video,
    Audio,
    Document,
    TooLarge,
}

impl TgMedia {
    /// (Bot API method, multipart field)
    fn method(self) -> (&'static str, &'static str) {
        match self {
            TgMedia::Photo => ("sendPhoto", "photo"),
            TgMedia::Animation => ("sendAnimation", "animation"),
            TgMedia::Video => ("sendVideo", "video"),
            TgMedia::Audio => ("sendAudio", "audio"),
            TgMedia::Document | TgMedia::TooLarge => ("sendDocument", "document"),
        }
    }
}

/// The right Telegram media type for a file, within the bot upload limits.
/// Photos must be JPEG/PNG/WebP under 10 MB (bigger ones go as documents, which
/// also keeps full quality); videos MP4/MOV; audio MP3/M4A.
pub(crate) fn media_for(mime: &str, size: u64) -> TgMedia {
    if size > TG_UPLOAD_MAX {
        return TgMedia::TooLarge;
    }
    match mime {
        "image/jpeg" | "image/png" | "image/webp" if size <= TG_PHOTO_MAX => TgMedia::Photo,
        "image/gif" => TgMedia::Animation,
        "video/mp4" | "video/quicktime" => TgMedia::Video,
        "audio/mpeg" | "audio/mp4" => TgMedia::Audio,
        _ => TgMedia::Document,
    }
}

/// A multipart/form-data body with text fields and one file.
pub(crate) fn multipart_body(
    boundary: &str,
    fields: &[(&str, String)],
    file_field: &str,
    filename: &str,
    mime: &str,
    bytes: &[u8],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len() + 512);
    for (k, v) in fields {
        out.extend_from_slice(
            format!("--{boundary}\r\nContent-Disposition: form-data; name=\"{k}\"\r\n\r\n{v}\r\n").as_bytes(),
        );
    }
    let fname: String = filename
        .chars()
        .map(|c| if c == '"' || c == '\\' || c.is_control() { '_' } else { c })
        .collect();
    out.extend_from_slice(
        format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"{file_field}\"; filename=\"{fname}\"\r\nContent-Type: {mime}\r\n\r\n"
        )
        .as_bytes(),
    );
    out.extend_from_slice(bytes);
    out.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
    out
}

fn upload_once(token: &str, method: &str, boundary: &str, body: &[u8], timeout: Duration) -> Result<(), String> {
    let scrub = |e: String| e.replace(token, "<redacted>");
    let agent = ureq::AgentBuilder::new()
        .timeout(timeout)
        .max_idle_connections(0)
        .max_idle_connections_per_host(0)
        .build();
    let resp = agent
        .post(&format!("{API}/bot{token}/{method}"))
        .set("content-type", &format!("multipart/form-data; boundary={boundary}"))
        .send_bytes(body);
    match resp {
        Ok(r) => {
            let v: serde_json::Value =
                r.into_json().map_err(|e| scrub(format!("bad telegram response: {e}")))?;
            if v.get("ok").and_then(|o| o.as_bool()) == Some(true) {
                Ok(())
            } else {
                Err(format!(
                    "telegram: {}",
                    v.get("description").and_then(|d| d.as_str()).unwrap_or("upload failed")
                ))
            }
        }
        Err(ureq::Error::Status(code, r)) => {
            let text = r.into_string().unwrap_or_default();
            let desc = serde_json::from_str::<serde_json::Value>(&text)
                .ok()
                .and_then(|v| v.get("description").and_then(|d| d.as_str()).map(String::from))
                .unwrap_or(text);
            Err(scrub(format!("telegram {code}: {desc}")))
        }
        Err(e) => Err(scrub(unreachable(e))),
    }
}

/// Send one kept attachment to the bound chat as the right media type.
/// `Err("too large")` when it is over the bot limits.
pub(crate) fn send_file(
    app: &AppHandle,
    a: &crate::ea::attachments::Attachment,
    caption: Option<&str>,
) -> Result<(), String> {
    let mut media = media_for(&a.mime, a.size);
    if media == TgMedia::TooLarge {
        return Err("too large".into());
    }
    let cfg = config(app);
    let chat_id = cfg.chat_id.ok_or("no Telegram chat is paired")?;
    let token = load_token().ok_or("no Telegram bot token")?;
    let bytes = crate::ea::attachments::read_kept(a)?;
    // Slow uplinks: allow ~100 KB/s plus a minute.
    let timeout = Duration::from_secs(60 + a.size / (100 * 1024));
    let boundary = format!("even-{}", rand_code().to_lowercase());
    let mut last = String::new();
    for attempt in 0..3 {
        let (method, field) = media.method();
        let mut fields = vec![("chat_id", chat_id.to_string())];
        if let Some(c) = caption.filter(|c| !c.trim().is_empty()) {
            fields.push(("caption", redact_secrets(&truncate(c, 1000))));
            fields.push(("parse_mode", "HTML".into()));
        }
        let body = multipart_body(&boundary, &fields, field, &a.name, &a.mime, &bytes);
        match upload_once(&token, method, &boundary, &body, timeout) {
            Ok(()) => return Ok(()),
            Err(e) => {
                last = e;
                if last.contains("unreachable") || last.contains("bad telegram response") {
                    std::thread::sleep(Duration::from_millis(800 * (attempt + 1)));
                    continue;
                }
                // Telegram refused it as a photo/video/audio (odd dimensions,
                // codec): a document always goes through.
                if media != TgMedia::Document && last.starts_with("telegram") {
                    media = TgMedia::Document;
                    continue;
                }
                return Err(last);
            }
        }
    }
    Err(last)
}

/// Send a file, or a short notice saying where to find it when Telegram
/// cannot take it.
pub(crate) fn send_file_or_notice(
    app: &AppHandle,
    a: &crate::ea::attachments::Attachment,
    caption: Option<&str>,
) {
    if let Err(e) = send_file(app, a, caption) {
        let size = crate::ea::attachments::human_size(a.size);
        let html = if e == "too large" {
            format!(
                "📎 <b>{}</b> ({size}) is too big for Telegram ({} max). Open it on your desktop or in Even on your phone.",
                esc(&a.name),
                crate::ea::attachments::human_size(TG_UPLOAD_MAX)
            )
        } else {
            eprintln!("[telegram] file send failed: {e}");
            format!(
                "📎 Could not send <b>{}</b> ({size}) here. It is on your desktop and in Even on your phone.",
                esc(&a.name)
            )
        };
        let _ = send_or_hold(app, &html);
    }
}

/// Attachment ids an assistant message carries (ea_attach tool outputs).
fn reply_file_ids(m: &serde_json::Value) -> Vec<String> {
    let mut out = Vec::new();
    for p in m.get("parts").and_then(|p| p.as_array()).into_iter().flatten() {
        let Some(tool) = p.get("tool") else { continue };
        let name = tool.get("name").and_then(|n| n.as_str()).unwrap_or("");
        if !name.ends_with("ea_attach") {
            continue;
        }
        let output = match tool.get("output") {
            Some(serde_json::Value::String(s)) => s.clone(),
            Some(v) if !v.is_null() => v.to_string(),
            _ => continue,
        };
        for f in crate::ea::attachments::parse_marker(&output) {
            if let Some(id) = f.get("id").and_then(|i| i.as_str()) {
                if !out.iter().any(|x| x == id) {
                    out.push(id.to_string());
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod file_tests {
    use super::*;

    #[test]
    fn media_types_and_limits() {
        let mb = 1024 * 1024;
        assert_eq!(media_for("image/jpeg", 2 * mb), TgMedia::Photo);
        assert_eq!(media_for("image/png", 11 * mb), TgMedia::Document);
        assert_eq!(media_for("image/heic", mb), TgMedia::Document);
        assert_eq!(media_for("image/gif", mb), TgMedia::Animation);
        assert_eq!(media_for("video/mp4", 49 * mb), TgMedia::Video);
        assert_eq!(media_for("video/webm", mb), TgMedia::Document);
        assert_eq!(media_for("audio/mpeg", mb), TgMedia::Audio);
        assert_eq!(media_for("application/pdf", mb), TgMedia::Document);
        assert_eq!(media_for("video/mp4", 51 * mb), TgMedia::TooLarge);
        assert_eq!(media_for("application/pdf", TG_UPLOAD_MAX), TgMedia::Document);
        assert_eq!(TgMedia::Video.method(), ("sendVideo", "video"));
    }

    #[test]
    fn multipart_shape() {
        let body = multipart_body("b0", &[("chat_id", "42".into())], "document", "a\"b.pdf", "application/pdf", b"PDF");
        let s = String::from_utf8(body).unwrap();
        assert!(s.starts_with("--b0\r\nContent-Disposition: form-data; name=\"chat_id\"\r\n\r\n42\r\n"));
        assert!(s.contains("name=\"document\"; filename=\"a_b.pdf\"\r\nContent-Type: application/pdf\r\n\r\nPDF\r\n--b0--\r\n"));
    }

    #[test]
    fn reply_files_come_from_ea_attach_outputs() {
        let id = "0123456789abcdef0123456789abcdef";
        let m = json!({ "parts": [
            { "type": "text", "text": "Here it is." },
            { "type": "tool", "tool": { "name": "mcp__even__ea_attach", "output": format!("Attached.\neven-attachments: [{{\"id\":\"{id}\",\"name\":\"a.pdf\"}}]") } },
            { "type": "tool", "tool": { "name": "mcp__even__ea_notify", "output": format!("even-attachments: [{{\"id\":\"{}\"}}]", "f".repeat(32)) } },
            { "type": "tool", "tool": { "name": "mcp__even__ea_attach" } }
        ]});
        assert_eq!(reply_file_ids(&m), vec![id.to_string()]);
    }
}

#[cfg(test)]
mod tests {
    /// The text the user reads before tapping Approve, as it is sent.
    #[test]
    fn the_old_relay_leaves_nothing_behind() {
        let dir = std::env::temp_dir().join(format!("even-old-relay-{}", std::process::id()));
        for d in ["even-relay", "bridges", "bin"] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
        }
        for f in ["relay-state.json", "relay.lock", "telegram.json"] {
            std::fs::write(dir.join(f), "{}").unwrap();
        }
        clear_old_relay(&dir);
        let mut left: Vec<_> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().into_string().unwrap()).collect();
        left.sort();
        assert_eq!(left, ["bin", "telegram.json"]);
        // Its settings read as this surface's own, without the token in plain text.
        let old: TelegramConfig = serde_json::from_str(r#"{"botToken":"1:a","ownerChatId":5,"pairCode":"X","chat_id":7,"enabled":true}"#).unwrap();
        assert_eq!(old.chat_id, Some(7));
        assert!(!serde_json::to_string(&old).unwrap().contains("botToken"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_vault_request_shows_every_fact() {
        use crate::vault::model::{Card, Limits, Usage};
        use crate::vault::policy::{approval_text, CardPlan, Origin};
        let card = Card {
            id: "c".into(), label: "Work <card>".into(), number: "4242424242424242".into(), exp_month: 12, exp_year: 2034, cvc: "123".into(),
            name: "T".into(), billing: Default::default(), limits: Limits::default(), usage: Usage::default(), created_ms: 0, recheck: false,
        };
        let top = Origin::parse("https://shop.example.com").unwrap();
        let plan = CardPlan { card_origins: vec!["https://js.stripe.com".into()], ..Default::default() };
        let (facts, note) = approval_text("Nova", &card, 4999, "USD", "Example & Sons", &top, &plan, &[5999], "1a2b3c4d");
        let t = vault_text("Nova", &facts, &note).unwrap();
        for want in [
            "Site: https://shop.example.com\n", "Amount: ", "49.99", "USD", "4242 (Work card)\n", "Card goes into: https://js.stripe.com\n",
            "Ref: 1a2b3c4d\n", "Merchant, the agent says: Example &amp; Sons", "WARNING: the page shows",
        ] {
            assert!(t.contains(want), "{want:?} in {t}");
        }
        assert!(!t.contains("4242424242424242"));
        assert!(t.find("Site:").unwrap() < t.find("asks Even to fill").unwrap(), "facts first");

        // A long explanation is cut, the facts are not.
        let t = vault_text("Nova", &facts, &"word & ".repeat(3000)).unwrap();
        assert!(t.contains(&esc(&facts)) && t.contains("(truncated)") && t.encode_utf16().count() <= TG_MAX, "{}", t.len());
        // So is one full of characters that count twice.
        let t = vault_text("Nova", &facts, &"💳".repeat(3000)).unwrap();
        assert!(t.contains(&esc(&facts)) && t.encode_utf16().count() <= TG_MAX);

        // Facts that do not fit, that the filter would change, or that are not
        // there: no text to approve, and it says where to answer.
        let long = format!("Fill a card\nSite: https://a.example\nCard goes into: {}", "https://x.example, ".repeat(400));
        let key = "Fill a card\nSite: https://a.example\nMerchant, the agent says: token=sk_live_abcdefgh12345678";
        for bad in [long.as_str(), key, "", "Card 4242 4242 4242 4242"] {
            let t = vault_text("Nova", bad, "note").unwrap_err();
            assert!(t.contains("Open Even on your computer") && !t.contains("4242") && t.len() < 400, "{t}");
        }
        // Only a text with every fact gets buttons.
        let src = include_str!("telegram.rs");
        let f = &src[src.find("pub(crate) fn on_vault_gate(").unwrap()..];
        let f = &f[..f.find("\n}\n").unwrap()];
        assert!(f.contains("Err(t) => (t, None)") && f.matches("keyboard(").count() == 1);
    }

    #[test]
    fn md_tables_quotes_rules_and_snake_case() {
        let h = super::md_to_html("| Name | Qty |\n|---|---:|\n| apples | 3 |\n| pears | 12 |");
        assert!(h.starts_with("<pre>Name    Qty"), "{h}");
        assert!(h.contains("apples  3") && h.contains("────"), "{h}");
        assert_eq!(super::md_to_html("> a quote\n> more"), "<blockquote>a quote\nmore</blockquote>");
        assert_eq!(super::md_to_html("x\n---\ny"), "x\n──────────\ny");
        assert_eq!(super::md_to_html("open my_file_name.rs"), "open my_file_name.rs");
        assert_eq!(super::md_to_html("an _important_ word"), "an <i>important</i> word");
        assert_eq!(super::md_to_html("2 * 3 * 4"), "2 * 3 * 4");
    }

    use super::*;

    #[test]
    fn escapes_markup_from_agent_output() {
        // Agent output must never be able to inject Telegram markup.
        let html = md_to_html("<b>not bold</b> & <script>x</script>");
        assert!(!html.contains("<b>not bold"));
        assert!(html.contains("&lt;b&gt;"));
        assert!(html.contains("&amp;"));
    }

    #[test]
    fn converts_inline_markers() {
        assert_eq!(md_to_html("**bold**"), "<b>bold</b>");
        assert_eq!(md_to_html("*it*"), "<i>it</i>");
        assert_eq!(md_to_html("`co de`"), "<code>co de</code>");
        assert_eq!(md_to_html("# Title"), "<b>Title</b>");
        assert_eq!(md_to_html("- one"), "• one");
    }

    #[test]
    fn links_survive_and_quotes_cannot_escape_the_attribute() {
        let h = md_to_html("[t](https://a.test/x\"y)");
        assert!(h.contains(r#"<a href="https://a.test/x%22y">t</a>"#), "{h}");
        // A non-http target is left as plain text rather than becoming a link.
        assert!(!md_to_html("[t](javascript:alert(1))").contains("<a href"));
    }

    #[test]
    fn fenced_code_becomes_pre_even_while_still_streaming() {
        let done = md_to_html("```\nlet x = 1;\n```");
        assert_eq!(done, "<pre><code>let x = 1;</code></pre>");
        // Mid-stream the closing fence has not arrived yet; it must still render.
        let partial = md_to_html("```\nlet x =");
        assert!(partial.starts_with("<pre><code>"), "{partial}");
        assert!(partial.ends_with("</code></pre>"), "{partial}");
    }

    #[test]
    fn unterminated_markers_do_not_leave_open_tags() {
        for src in ["**bold", "*it", "`code", "[t](http://x"] {
            let h = md_to_html(src);
            let opens = h.matches('<').count();
            let closes = h.matches('>').count();
            assert_eq!(opens, closes, "unbalanced for {src:?}: {h}");
            assert!(!h.contains("<b>") || h.contains("</b>"), "{src:?} -> {h}");
        }
    }

    #[test]
    fn pack_never_exceeds_the_telegram_limit() {
        let big = "x".repeat(SRC_MAX * 3);
        let msg = json!({
            "id": "m1", "role": "assistant",
            "parts": [{ "type": "text", "text": big }],
        });
        let chunks = pack(&render_assistant(&msg));
        assert!(chunks.len() > 1, "long text should span messages");
        for c in &chunks {
            assert!(c.chars().count() <= TG_MAX, "chunk too long: {}", c.chars().count());
        }
    }

    #[test]
    fn escape_heavy_output_still_fits() {
        // Worst case: every char escapes to 5 (`&` -> `&amp;`), so a source-char
        // budget alone would overflow the message and Telegram would reject it.
        let nasty = "&".repeat(SRC_MAX * 2);
        for c in pack(&render_assistant(&json!({
            "id": "m", "role": "assistant",
            "parts": [{ "type": "text", "text": nasty }],
        }))) {
            assert!(c.chars().count() <= TG_MAX, "chunk was {}", c.chars().count());
        }
        // Same for a tool whose output is all-escaping.
        let t = json!({ "name": "Bash", "output": "<".repeat(TOOL_PREVIEW * 4) });
        assert!(render_tool(&t).chars().count() <= TG_MAX);
    }

    #[test]
    fn tool_calls_render_with_status_and_bounded_output() {
        let running = json!({ "name": "Bash", "input": { "cmd": "ls" } });
        let h = render_tool(&running);
        assert!(h.contains("⏳") && h.contains("running"), "{h}");
        assert!(h.starts_with("<blockquote expandable>"), "{h}");

        let done = json!({ "name": "Bash", "output": "y".repeat(TOOL_PREVIEW * 4) });
        let h = render_tool(&done);
        assert!(h.contains("✅"), "{h}");
        assert!(h.contains("truncated"), "huge output must be previewed, not inlined");

        let failed = json!({ "name": "Bash", "errorText": "boom" });
        assert!(render_tool(&failed).contains("❌"));
    }

    #[test]
    fn assistant_parts_keep_agent_order() {
        let msg = json!({
            "id": "m1", "role": "assistant",
            "parts": [
                { "type": "text", "text": "before" },
                { "type": "tool", "tool": { "name": "Read", "output": "ok" } },
                { "type": "text", "text": "after" },
            ],
        });
        let blocks = render_assistant(&msg);
        let joined = blocks.join("\n");
        let b = joined.find("before").unwrap();
        let t = joined.find("Read").unwrap();
        let a = joined.find("after").unwrap();
        assert!(b < t && t < a, "tool must render inline where it ran: {joined}");
    }

    #[test]
    fn pending_and_error_are_visible() {
        let pending = json!({ "id": "m", "role": "assistant", "parts": [], "pending": true });
        assert!(render_assistant(&pending).join("").contains("▍"));
        let failed = json!({ "id": "m", "role": "assistant", "parts": [], "error": true, "errorText": "nope" });
        assert!(render_assistant(&failed).join("").contains("nope"));
    }

    #[test]
    fn transport_errors_never_leak_the_bot_token() {
        // ureq puts the whole URL in its error, and the token is a path segment,
        // so an unscrubbed error writes full bot credentials into the log.
        let token = "8955784907:AAF-fake-token-for-the-test-000000000";
        let err = api(token, "getMe", json!({}))
            .err()
            .unwrap_or_default();
        assert!(!err.contains(token), "token leaked into the error: {err}");
    }

    /// The duplicate the user hit: their own message reappeared under the
    /// agent's reply. Suppression popped the dedup FIFO on the FIRST flush and
    /// left a placeholder with empty `parts`; on the SECOND flush the FIFO no
    /// longer matched and "already mirrored" (tested as non-empty `parts`) was
    /// false, so it rendered. Streaming means many flushes per turn, so this
    /// fired every time. The fix is an explicit `suppressed` flag.
    #[test]
    fn a_telegram_sent_message_is_never_echoed_back() {
        let text = "what is left on the todo list";
        let mut echo: VecDeque<String> = VecDeque::new();
        echo.push_back(text.into());
        let mut msgs: HashMap<String, TgMsg> = HashMap::new();
        let id = "m1".to_string();

        // Mirrors flush_chat's decision for one user message.
        let mut renders = 0;
        for _ in 0..5 {
            if let Some(t) = msgs.get(&id) {
                if t.suppressed || !t.parts.is_empty() {
                    continue;
                }
            }
            if echo.front().map(|e| e == text).unwrap_or(false) {
                echo.pop_front();
                msgs.insert(id.clone(), TgMsg { suppressed: true, ..Default::default() });
                continue;
            }
            renders += 1;
            msgs.insert(id.clone(), TgMsg { parts: vec![1], shown: vec!["x".into()], suppressed: false, ..Default::default() });
        }
        assert_eq!(renders, 0, "a message typed in Telegram must never be sent back");
    }

    /// The other half: a message the DESKTOP sent still has to reach Telegram,
    /// exactly once, since Telegram never showed it.
    #[test]
    fn a_desktop_sent_message_is_mirrored_once() {
        let mut echo: VecDeque<String> = VecDeque::new(); // nothing came from Telegram
        let mut msgs: HashMap<String, TgMsg> = HashMap::new();
        let id = "m2".to_string();
        let mut renders = 0;
        for _ in 0..5 {
            if let Some(t) = msgs.get(&id) {
                if t.suppressed || !t.parts.is_empty() {
                    continue;
                }
            }
            if echo.front().map(|e| e == "typed on the desktop").unwrap_or(false) {
                echo.pop_front();
                msgs.insert(id.clone(), TgMsg { suppressed: true, ..Default::default() });
                continue;
            }
            renders += 1;
            msgs.insert(id.clone(), TgMsg { parts: vec![7], shown: vec!["x".into()], suppressed: false, ..Default::default() });
        }
        assert_eq!(renders, 1, "desktop-sent messages mirror exactly once");
    }

    #[test]
    fn redacts_the_key_shapes_agents_actually_echo() {
        // The real leak: an agent ran `KEY=phx_... curl ...` and the whole
        // command, key included, was mirrored to Telegram.
        let leaked = "KEY=phx_TestFixtureNotARealKey0TestFixtureNotARealKey0Te\ncurl -H \"Authorization: Bearer $KEY\"";
        let out = redact_secrets(leaked);
        assert!(!out.contains("phx_TestFixtureNotARealKey0TestFixtureNotARealKey0Te"), "{out}");
        assert!(out.contains("KEY=[redacted]"), "{out}");
        assert!(out.contains("curl"), "the command must stay readable: {out}");

        for secret in [
            "sk-ant-api03-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "ghp_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "xoxb-1111111111-2222222222-aaaaaaaaaaaaaaaaaaaa",
            "AKIAIOSFODNN7EXAMPLE",
            "AIzaSyA-aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
            "glpat-aaaaaaaaaaaaaaaaaaaa",
            "1234567890:AAFakeTokenUsedOnlyInRedactionTests",
            "eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.aaaaaaaaaaaaaaaaaaaa",
        ] {
            let out = redact_secrets(&format!("value is {secret} ok"));
            assert!(!out.contains(secret), "not redacted: {secret} -> {out}");
        }

        // Assignment styles, quoted and unquoted.
        for line in [
            "api_key: sk_live_aaaaaaaaaaaaaaaaaaaa",
            "ANTHROPIC_API_KEY=abcdefghijklmnop",
            "password=hunter2hunter2",
            "access_token=aaaaaaaaaaaaaaaa",
        ] {
            let out = redact_secrets(line);
            assert!(out.contains("[redacted]"), "missed: {line} -> {out}");
        }

        // PEM blocks go wholesale.
        let pem = "before\n-----BEGIN RSA PRIVATE KEY-----\nMIIabc\n-----END RSA PRIVATE KEY-----\nafter";
        let out = redact_secrets(pem);
        assert!(!out.contains("MIIabc"), "{out}");
        assert!(out.contains("before") && out.contains("after"), "{out}");
    }

    #[test]
    fn redacts_unbranded_secrets_too() {
        // The gap in prefix matching: a random token with no vendor prefix and
        // no NAME=value context. An AWS secret key is exactly this shape (only
        // the AKIA *id* has a prefix).
        for secret in [
            "wJalrXUtnFEMIK7MDENGbPxRfiCYEXAMPLEKEY",
            "aB3dEf6GhJ9kLmN2pQrS5tUvW8xYz1AbCdEf",
            "Zx9Kq2Lm7Pw4Rt6Yn1Bv8Cd3Fg5Hj0Ks",
        ] {
            let out = redact_secrets(&format!("token {secret} end"));
            assert!(!out.contains(secret), "unbranded secret survived: {out}");
        }

        // Credentials inside a connection string. The guard that stops URLs
        // being parsed as assignments used to let these straight through.
        let dsn = "postgres://admin:s3cr3tp4ssw0rd@db.internal:5432/main";
        let out = redact_secrets(dsn);
        assert!(!out.contains("s3cr3tp4ssw0rd"), "{out}");
        assert!(out.contains("postgres://admin:[redacted]@db.internal"), "{out}");
    }

    #[test]
    fn generic_matching_does_not_eat_normal_identifiers() {
        // The conservative half of the heuristic. These are all long, but each
        // fails one of the three required signals, so they must survive.
        for ok in [
            "33eedefab1c2d3e4f5a6b7c8d9e0f1a2b3c4d5e6",          // git SHA: single-case hex
            "4f300280-a034-4476-8bd2-fd8dfcfea750",              // uuid: no uppercase
            "WryWebViewUIDelegate",                              // identifier: no digits
            "src-tauri/src/even_agents/chat.rs",                 // path: slashes
            "ANTHROPIC_API_KEY_ENVIRONMENT_VARIABLE",            // shouty snake: no lowercase
        ] {
            assert_eq!(redact_secrets(ok), ok, "false positive: {ok}");
        }
    }

    #[test]
    fn redaction_leaves_ordinary_text_alone() {
        // A security control nobody can read through is a control people turn off.
        for ok in [
            "I'll check the Even to-do list for this folder.",
            "run npm run build && cargo test --lib",
            "see https://even.dev/pager for details",
            "src-tauri/src/telegram.rs:260",
            "the key insight is that it caches",
            "commit 33eedef fixes the poll window",
        ] {
            assert_eq!(redact_secrets(ok), ok, "false positive on: {ok}");
        }
    }

    #[test]
    fn redaction_survives_html_escaping() {
        // It runs at the send boundary, i.e. AFTER escaping, so it must still
        // match through &amp; and friends.
        let html = "<pre><code>curl -H &quot;X-Key: ghp_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa&quot;</code></pre>";
        let out = redact_secrets(html);
        assert!(!out.contains("ghp_aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"), "{out}");
        assert!(out.contains("<pre><code>"), "markup must survive: {out}");
    }

    #[test]
    fn a_message_waits_for_the_connection() {
        assert!(passing("telegram unreachable: timed out") && passing("bad telegram response: x"));
        assert!(passing("telegram 429: Too Many Requests") && passing("telegram 502: Bad Gateway"));
        assert!(!passing("telegram 400: can't parse entities") && !passing("no Telegram chat is paired"));
        assert_eq!((wait_ms(0), wait_ms(1), wait_ms(40)), (15_000, 30_000, 600_000));
        let mut list = Vec::new();
        for i in 0..HELD_MAX + 3 {
            hold(&mut list, format!("m{i}"), i as i64);
        }
        assert_eq!((list.len(), list[0].html.as_str()), (HELD_MAX, "m3"));
        let h = &list[0];
        assert_eq!(late_text(h, h.at + 30_000), "m3");
        assert_eq!(late_text(h, h.at + 5 * 60_000), "m3\n<i>From 5 minutes ago</i>");
        assert_eq!(late_text(h, h.at + 3 * 3_600_000), "m3\n<i>From 3 hours ago</i>");
        let back: Vec<Held> = serde_json::from_str(&serde_json::to_string(&list).unwrap()).unwrap();
        assert_eq!(back, list);
    }

    #[test]
    fn no_connection_means_nothing_was_sent() {
        let e = ureq::AgentBuilder::new().build().post("http://127.0.0.1:1/x").send_string("").unwrap_err();
        assert!(unreachable(e).contains(NOT_SENT));
    }

    #[test]
    fn gate_scope_covers_subdirectories_but_never_escapes() {
        let mut cfg = TelegramConfig { enabled: true, chat_id: Some(1), ..Default::default() };
        cfg.folders.push("/work/api".into());

        assert!(gate_in_scope(&cfg, "/work/api"), "the folder itself");
        assert!(gate_in_scope(&cfg, "/work/api/src"), "an agent works in subdirs");
        assert!(gate_in_scope(&cfg, "/work/api/"), "trailing slash");

        // The prefix must be a PATH boundary, not a string prefix, or exposing
        // /work/api would quietly expose /work/api-secrets too.
        assert!(!gate_in_scope(&cfg, "/work/api-secrets"), "sibling by prefix");
        assert!(!gate_in_scope(&cfg, "/work"), "parent");
        assert!(!gate_in_scope(&cfg, "/elsewhere"), "unrelated");
        assert!(!gate_in_scope(&cfg, ""), "no cwd");

        cfg.enabled = false;
        assert!(!gate_in_scope(&cfg, "/work/api/src"), "master switch off");
        cfg.enabled = true;
        cfg.chat_id = None;
        assert!(!gate_in_scope(&cfg, "/work/api/src"), "unpaired");
    }

    #[test]
    fn gate_callback_data_round_trips() {
        // "g:<gate id>:<a|d>" — gate ids look like "gate-12", so rsplit on the
        // LAST colon keeps ids containing one from breaking the verdict.
        for (data, id, approved) in [("g:gate-12:a", "gate-12", true), ("g:gate-7:d", "gate-7", false)] {
            let rest = data.strip_prefix("g:").unwrap();
            let (gate_id, verdict) = rest.rsplit_once(':').unwrap();
            assert_eq!(gate_id, id);
            assert_eq!(verdict == "a", approved);
            assert!(data.len() <= 64);
        }
    }

    #[test]
    fn folder_allowlist_is_deny_by_default() {
        let mut cfg = TelegramConfig { enabled: true, chat_id: Some(1), ..Default::default() };
        assert!(!folder_allowed(&cfg, "/a/b"), "not opted in");
        cfg.folders.push("/a/b".into());
        assert!(folder_allowed(&cfg, "/a/b"));
        assert!(folder_allowed(&cfg, "/a/b/"), "trailing slash is the same folder");
        assert!(!folder_allowed(&cfg, "/a"), "parent is not implied");
        assert!(!folder_allowed(&cfg, "/a/b/c"), "child is not implied");

        cfg.enabled = false;
        assert!(!folder_allowed(&cfg, "/a/b"), "master switch off blocks everything");
        cfg.enabled = true;
        cfg.chat_id = None;
        assert!(!folder_allowed(&cfg, "/a/b"), "unpaired blocks everything");
    }

    #[test]
    fn token_survives_a_store_load_round_trip() {
        // Guards the failure that actually happened: the keychain accepted the
        // write, reported success, and returned nothing afterwards, so the token
        // was silently stored nowhere and the surface stayed dead.
        //
        // Takes the env lock even though it does not set HOME itself: without a
        // keychain the token store falls back to a file under HOME, so a
        // concurrent test flipping HOME between the store and the load makes
        // this fail for reasons that have nothing to do with what it checks.
        let _env = crate::test_env_lock();
        let token = "12345:round-trip-probe";
        let before = load_token();
        store_token(token);
        assert_eq!(load_token().as_deref(), Some(token), "token did not persist");
        // Restore, and make sure the probe value cannot survive in either store.
        match before {
            Some(t) => store_token(&t),
            None => delete_token(),
        }
    }

    #[test]
    fn callback_data_is_self_contained_and_fits_telegrams_cap() {
        // The bug this guards: choices used to be indexes into in-memory maps,
        // so a restart between picking the agent and picking the folder made the
        // tap resolve to nothing — the button just span and died.
        for data in ["a:g:claude", "a:s:0", "f:g:opencode:3", "f:s:12:7"] {
            assert!(data.len() <= 64, "callback_data over Telegram's cap: {data}");
        }
        // Every field survives a round trip through the wire format.
        let rest = "f:g:claude:2".strip_prefix("f:").unwrap();
        let parts: Vec<&str> = rest.splitn(3, ':').collect();
        assert_eq!(parts, vec!["g", "claude", "2"]);
        // A specialist id never rides in the data (it can be long); an index does.
        let rest = "a:s:5".strip_prefix("a:").unwrap();
        let mut it = rest.splitn(2, ':');
        assert_eq!((it.next(), it.next()), (Some("s"), Some("5")));
    }

    #[test]
    fn command_split_handles_group_style_mentions() {
        assert_eq!(split_command("/new@EvenBot foo"), ("/new".into(), "foo"));
        assert_eq!(split_command("/stop"), ("/stop".into(), ""));
        assert_eq!(split_command("hello there"), ("".into(), "hello there"));
    }
}


#[cfg(test)]
mod keychain_backend {
    /// keyring must be built with a real platform backend. Without one it
    /// silently resolves to a mock that accepts every write and returns None
    /// from a fresh Entry, so every secret in the app is lost on restart —
    /// including the pager's E2E pairing keys and the Even Agents secret broker.
    ///
    /// Ignored by default: seven other test modules set HOME to a temp dir for
    /// isolation, and tests share one process, so a real keychain lookup here
    /// races them and fails with errSecNoDefaultKeychain. Run it on its own:
    ///   cargo test --lib keychain_backend -- --ignored --nocapture
    #[test]
    #[ignore = "needs the real HOME; other tests mutate it in-process"]
    fn is_a_real_store_not_the_mock() {
        let (svc, user) = ("even-keychain-backend-probe", "probe");
        let a = keyring::Entry::new(svc, user).expect("Entry::new");
        a.set_password("hunter2").expect("set_password");
        let fresh = keyring::Entry::new(svc, user)
            .expect("Entry::new 2")
            .get_password()
            .ok();
        let _ = a.delete_credential();
        assert_eq!(
            fresh.as_deref(),
            Some("hunter2"),
            "keyring is the MOCK store: check the per-target features in Cargo.toml"
        );
    }
}

/// The assistant's answer to a message that came from Telegram, sent back to
/// the paired chat (markdown rendered to Telegram HTML, split to fit).
#[tauri::command]
pub fn ea_remote_reply(app: AppHandle, channel: String, text: String) -> Result<(), String> {
    if channel != "telegram" {
        return Ok(());
    }
    let text = redact_secrets(text.trim());
    if text.is_empty() {
        return Ok(());
    }
    for chunk in split_source(&text, 3500) {
        send(&app, &md_to_html(&chunk))?;
    }
    Ok(())
}
