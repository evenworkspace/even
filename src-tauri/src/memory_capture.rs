//! WP3 capture-core: producers that write Even Memory C1 episodic events to
//! `~/.even/memory/spool/<source>.jsonl`.
//!
//! Contract C1 (docs/even-memory-build-plan.md):
//!
//! ```json
//! {
//!   "v": 1, "ts": 1785710000000,
//!   "source": "terminal|browser|agent|todo|folder|connect",
//!   "session": "<pane id | tab label | run/install id | folder path>",
//!   "origin": "<url without query/fragment | file path | agent id>",
//!   "kind": "output|screen|nav|dom_text|input|tool|chat_turn|diff|todo|file_event|api",
//!   "hash": "<sha256 of text, hex>", "text": "<redacted content, ≤128KB>",
//!   "attention": {"dwell_ms": 0, "scroll_pct": 0, "revisits": 0}, "meta": {}
//! }
//! ```
//!
//! WP1 (`src-tauri/src/memory/`) owns the ingester (spool consumer), the graph
//! DB, and the canonical Rust redaction twin. This module is deliberately a
//! SINGLE file named `memory_capture` so it cannot collide with WP1's module
//! directory; the local redaction copy here will be unified with WP1's
//! `memory::redact` at merge, and the settings JSON read will be superseded by
//! WP1's settings table.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::Write;
use std::sync::Mutex;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::json;

/// Redacted content is capped here before hashing (contract C1).
const MAX_TEXT_BYTES: usize = 128 * 1024;

/// Browser `dom_text` is pre-capped to a quarter of the C1 ceiling so a single
/// page never dominates an episode.
const MAX_DOM_TEXT_BYTES: usize = 64 * 1024;

/// In-memory dedupe capacity: one entry per (source, origin, hash).
const DEDUPE_CAP: usize = 4096;

/// Categorical never-capture domains (banking, health, government/ID, auth /
/// password managers). Embedded so the rule set ships with the binary; the
/// user-facing allowlist/blocklist in settings cannot override it.
const NEVER_CAPTURE_JSON: &str = include_str!("memory_capture_blocklist.json");

#[derive(Deserialize)]
struct NeverCapture {
    never_capture: Vec<String>,
}

fn never_capture_domains() -> &'static [String] {
    static LIST: std::sync::OnceLock<Vec<String>> = std::sync::OnceLock::new();
    LIST.get_or_init(|| {
        serde_json::from_str::<NeverCapture>(NEVER_CAPTURE_JSON)
            .map(|n| n.never_capture)
            .unwrap_or_default()
    })
}

// ---------------------------------------------------------------------------
// C1 event shape
// ---------------------------------------------------------------------------

/// Attention signals the episodic layer uses (all producers default to zero).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Attention {
    #[serde(rename = "dwell_ms")]
    pub dwell_ms: u64,
    #[serde(rename = "scroll_pct")]
    pub scroll_pct: u64,
    pub revisits: u64,
}

impl Default for Attention {
    fn default() -> Self {
        Attention { dwell_ms: 0, scroll_pct: 0, revisits: 0 }
    }
}

/// One C1 episodic event. Producers build these and hand them to `spool_append`,
/// which enforces the contract (settings gate, redaction, cap, hash, dedupe).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CaptureEvent {
    pub v: u8,
    pub ts: i64,
    pub source: String,
    pub session: String,
    pub origin: String,
    pub kind: String,
    pub hash: String,
    pub text: String,
    #[serde(default)]
    pub attention: Attention,
    #[serde(default)]
    pub meta: serde_json::Value,
}

/// Builder with the C1 defaults filled in; `hash` is computed by `spool_append`.
pub fn event(source: &str, session: &str, origin: &str, kind: &str, text: &str) -> CaptureEvent {
    CaptureEvent {
        v: 1,
        ts: now_ms(),
        source: source.to_string(),
        session: session.to_string(),
        origin: origin.to_string(),
        kind: kind.to_string(),
        hash: String::new(),
        text: text.to_string(),
        attention: Attention::default(),
        meta: json!({}),
    }
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// Settings gate (isolated here so WP1's settings table swap touches one fn)
// ---------------------------------------------------------------------------

#[derive(Deserialize, Clone, Default)]
struct MemorySettings {
    #[serde(default)]
    sources: HashMap<String, bool>,
    #[serde(default)]
    browser: Option<BrowserSettings>,
}

/// Browser capture policy from `~/.even/memory/settings.json`
/// `{"browser": {"mode": "allowlist"|"all_except", "allowlist": [..],
/// "blocklist": [..]}}`. Absent/malformed everything → mode "allowlist" with an
/// empty allowlist → capture nothing (fail-closed, same as `sources`).
#[derive(Deserialize, Clone, Default)]
struct BrowserSettings {
    #[serde(default)]
    mode: Option<String>,
    #[serde(default)]
    allowlist: Vec<String>,
    #[serde(default)]
    blocklist: Vec<String>,
}

impl BrowserSettings {
    fn mode_is_all_except(&self) -> bool {
        self.mode.as_deref() == Some("all_except")
    }
}

fn memory_dir() -> Option<PathBuf> {
    Some(PathBuf::from(crate::home_os()?).join(".even").join("memory"))
}

fn settings_path() -> Option<PathBuf> {
    Some(memory_dir()?.join("settings.json"))
}

fn spool_path(source: &str) -> Option<PathBuf> {
    Some(memory_dir()?.join("spool").join(format!("{source}.jsonl")))
}

/// Capture toggle for a source. Reads `~/.even/memory/settings.json`
/// `{"sources":{"terminal":false,...}}`; EVERYTHING defaults OFF — a missing
/// file, a malformed file, or an absent key all mean disabled. Fail-closed by
/// design: no settings file, no capture.
pub fn source_enabled(source: &str) -> bool {
    match cached_settings() {
        Some(s) => s.sources.get(source).copied().unwrap_or(false),
        None => false,
    }
}

/// The current browser policy (allowlist mode + empty allowlist when the file
/// is absent, malformed, or has no `browser` key).
fn browser_settings() -> BrowserSettings {
    cached_settings().and_then(|s| s.browser).unwrap_or_default()
}

/// mtime-keyed settings cache: one stat per call, full read+parse only when
/// the file changed (the terminal tick otherwise re-reads it n+1 times per
/// sweep). Shared by `source_enabled` and `browser_settings` so both policies
/// come from one parse of the same file.
static SETTINGS_CACHE: Mutex<Option<((std::time::SystemTime, u64), MemorySettings)>> = Mutex::new(None);

fn cached_settings() -> Option<MemorySettings> {
    let Some(path) = settings_path() else { return None };
    let meta = std::fs::metadata(&path).ok()?;
    // Key on mtime AND length: filesystems with coarse mtime granularity (many
    // Linux mounts) report the same second for two quick writes, so mtime alone
    // would serve a stale parse; a rewrite virtually always changes the length.
    let stamp = (meta.modified().ok()?, meta.len());
    {
        let mut cache = SETTINGS_CACHE.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((t, settings)) = cache.as_ref() {
            if *t == stamp {
                return Some(settings.clone());
            }
        }
        *cache = None;
    }
    let raw = match std::fs::read_to_string(&path) {
        Ok(r) => r,
        Err(_) => return None,
    };
    let parsed: MemorySettings = match serde_json::from_str(&raw) {
        Ok(s) => s,
        Err(_) => return None,
    };
    *SETTINGS_CACHE.lock().unwrap_or_else(|e| e.into_inner()) = Some((stamp, parsed.clone()));
    Some(parsed)
}

/// Drop the cached settings parse. Tests write `settings.json` directly and run
/// in one process, so the mtime+len stamp would otherwise be a stale hit on
/// same-second, same-length rewrites.
#[cfg(test)]
pub(crate) fn reset_settings_cache() {
    *SETTINGS_CACHE.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

// ---------------------------------------------------------------------------
// Dedupe: small in-memory LRU keyed by (source, origin, hash)
// ---------------------------------------------------------------------------

struct LruDedupe {
    cap: usize,
    order: VecDeque<String>,
    seen: HashSet<String>,
}

impl LruDedupe {
    fn new(cap: usize) -> Self {
        LruDedupe { cap, order: VecDeque::new(), seen: HashSet::new() }
    }

    /// Returns `true` when `key` is NEW (should be spooled); `false` when it was
    /// already seen recently. Seen keys are touched to the back of the LRU.
    fn check(&mut self, key: String) -> bool {
        if self.seen.contains(&key) {
            if let Some(pos) = self.order.iter().position(|k| *k == key) {
                self.order.remove(pos);
                self.order.push_back(key);
            }
            return false;
        }
        self.seen.insert(key.clone());
        self.order.push_back(key);
        while self.order.len() > self.cap {
            if let Some(old) = self.order.pop_front() {
                self.seen.remove(&old);
            }
        }
        true
    }

    #[cfg(test)]
    fn clear(&mut self) {
        self.order.clear();
        self.seen.clear();
    }
}

static DEDUPE: std::sync::OnceLock<std::sync::Mutex<LruDedupe>> = std::sync::OnceLock::new();

fn dedupe() -> std::sync::MutexGuard<'static, LruDedupe> {
    DEDUPE
        .get_or_init(|| std::sync::Mutex::new(LruDedupe::new(DEDUPE_CAP)))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

// ---------------------------------------------------------------------------
// Redaction — Rust twin of src/lib/redact.ts (kept in step until WP1 unifies)
// ---------------------------------------------------------------------------

/// Vendor prefixes worth masking on sight. Kept, so you can tell WHICH key.
const SECRET_PREFIXES: &[&str] = &[
    "sk-", "sk_live_", "sk_test_", "rk_live_", "pk_live_", "ghp_", "gho_", "ghu_", "ghs_", "ghr_",
    "github_pat_", "xoxb-", "xoxp-", "xoxa-", "xoxs-", "xapp-", "AKIA", "ASIA", "AIza", "SG.",
    "shpat_", "shpss_", "glpat-", "npm_", "dop_v1_", "doo_v1_", "hf_", "phx_", "phc_", "sbp_",
    "sq0atp-",
];

/// Assignment names whose VALUE is a credential.
const SECRET_NAMES: &[&str] = &[
    "key", "apikey", "token", "secret", "password", "passwd", "pwd", "auth", "authorization",
    "credential", "credentials", "session", "bearer", "access", "refresh", "signature",
    "privatekey",
];

fn is_token_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '=' | ':' | '+' | '/' | '@')
}

fn name_is_secretish(name: &str) -> bool {
    let n: String = name
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if n.is_empty() {
        return false;
    }
    SECRET_NAMES
        .iter()
        .any(|k| n == *k || n.ends_with(k) || n.starts_with(k))
}

fn value_is_secretish(v: &str) -> bool {
    if v.chars().count() < 12 {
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
    if let Some(i) = v.find(':') {
        if i > 0 {
            let id = &v[..i];
            let rest = &v[i + 1..];
            if !id.is_empty()
                && id.chars().all(|c| c.is_ascii_digit())
                && rest.chars().count() >= 30
                && rest.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            {
                return true;
            }
        }
    }
    false
}

/// A last resort for tokens no prefix or assignment identifies: long, mixing
/// case AND digits. Mirrors `looksLikeRandomToken` in redact.ts.
fn looks_like_random_token(v: &str) -> bool {
    if v.chars().count() < 24 || v.contains('/') || v.contains('.') {
        return false;
    }
    let mut lower = false;
    let mut upper = false;
    let mut digit = false;
    for c in v.chars() {
        if c.is_ascii_lowercase() {
            lower = true;
        } else if c.is_ascii_uppercase() {
            upper = true;
        } else if c.is_ascii_digit() {
            digit = true;
        } else if !matches!(c, '_' | '-' | '+' | '=') {
            return false;
        }
    }
    lower && upper && digit
}

fn mask(v: &str) -> String {
    match SECRET_PREFIXES.iter().find(|p| v.starts_with(*p)) {
        Some(p) => format!("{p}[redacted]"),
        None => "[redacted]".to_string(),
    }
}

/// Credentials inside a connection string: postgres://user:pass@host.
fn redact_url_credentials(v: &str) -> Option<String> {
    let s = v.find("://")?;
    let rest = &v[s + 3..];
    let at = rest.find('@')?;
    let creds = &rest[..at];
    let c = creds.find(':')?;
    Some(format!("{}://{}:[redacted]{}", &v[..s], &creds[..c], &rest[at..]))
}

fn redact_token(tok: &str) -> String {
    // NAME=value / NAME:value where NAME reads like a credential.
    let mut cut: Option<usize> = None;
    if let Some(eq) = tok.find('=') {
        cut = Some(eq);
    } else if let Some(colon) = tok.find(':') {
        if !tok[colon..].starts_with("://") {
            cut = Some(colon);
        }
    }
    if let Some(c) = cut {
        let name = &tok[..c];
        let value = &tok[c + 1..];
        if name_is_secretish(name) && value.chars().count() >= 8 {
            return format!("{name}{}[redacted]", &tok[c..c + 1]);
        }
    }
    if let Some(url) = redact_url_credentials(tok) {
        return url;
    }
    if value_is_secretish(tok) || looks_like_random_token(tok) {
        return mask(tok);
    }
    tok.to_string()
}

/// Mask credential-shaped strings in free text. Errs toward masking: a false
/// positive costs readability, a miss costs a credential.
pub fn redact_secrets(text: &str) -> String {
    if text.is_empty() {
        return text.to_string();
    }

    // Whole PEM blocks first — line-based, so token scanning cannot help.
    let mut out = String::new();
    let mut rest = text;
    loop {
        let Some(b) = rest.find("-----BEGIN") else { break };
        out.push_str(&rest[..b]);
        let after = &rest[b..];
        let e = after.find("-----END");
        let close = match e {
            Some(off) => after[off + 8..].find("-----").map(|x| x + off + 8),
            None => None,
        };
        out.push_str("[redacted key block]");
        rest = match close {
            Some(close) => &after[close + 5..],
            None => "",
        };
    }
    out.push_str(rest);

    // Token scan: accumulate runs of token characters, redact each, keep
    // separators as-is.
    let mut result = String::new();
    let mut tok = String::new();
    for c in out.chars() {
        if is_token_char(c) {
            tok.push(c);
        } else {
            if !tok.is_empty() {
                result.push_str(&redact_token(&tok));
                tok.clear();
            }
            result.push(c);
        }
    }
    if !tok.is_empty() {
        result.push_str(&redact_token(&tok));
    }
    result
}

/// Truncate to the C1 128KB cap on a UTF-8 char boundary.
fn cap_text(s: &str) -> String {
    truncate_to(s, MAX_TEXT_BYTES)
}

fn sha256_hex(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(data);
    let out = h.finalize();
    out.iter().map(|b| format!("{b:02x}")).collect()
}

// ---------------------------------------------------------------------------
// spool_append — the C1 enforcement point
// ---------------------------------------------------------------------------

/// Append one C1 event as a single line to `<spool>/<source>.jsonl`.
///
/// Enforces: source enabled (settings gate), redaction, 128KB cap, sha256 hash
/// of the final text, per-(source,origin) hash dedupe, atomic line append.
/// Returns `true` when the line was actually written.
pub fn spool_append(mut event: CaptureEvent) -> bool {
    if !source_enabled(&event.source) {
        return false;
    }
    // Redact + cap BEFORE hashing so the stored text and hash always agree.
    event.text = cap_text(&redact_secrets(&event.text));
    event.hash = sha256_hex(event.text.as_bytes());

    // Dedupe only content-snapshot kinds: an unchanged screen/page re-capture is
    // noise, but discrete action events (launch #2 of the same agent, a repeated
    // "yes" chat turn) are distinct real events even when their text repeats.
    if matches!(event.kind.as_str(), "screen" | "dom_text" | "output" | "input") {
        let key = format!("{}|{}|{}", event.source, event.origin, event.hash);
        if !dedupe().check(key) {
            return false;
        }
    }

    let Some(path) = spool_path(&event.source) else { return false };
    if let Some(parent) = path.parent() {
        if std::fs::create_dir_all(parent).is_err() {
            return false;
        }
    }
    let Ok(mut line) = serde_json::to_string(&event) else { return false };
    line.push('\n');
    match std::fs::OpenOptions::new().create(true).append(true).open(&path) {
        Ok(mut f) => f.write_all(line.as_bytes()).is_ok(),
        Err(_) => false,
    }
}

// ---------------------------------------------------------------------------
// Browser capture policy (WP4a: consent + decisioning core)
// ---------------------------------------------------------------------------

/// Why a browser URL was (or was not) captured. Precedence: never-capture >
/// allowlist/blocklist mode > Connect coverage (dom_text only) > capture.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CaptureDecision {
    Capture,
    SkipNeverCapture,
    SkipNotAllowed,
    SkipBlocked,
    SkipConnectCovered,
}

/// Extract a lowercase host from a URL, stripping a leading "www.". No `url`
/// crate (not a dependency): scheme and authority are split by hand. Handles
/// the port, path, query and fragment by trimming the authority at the first
/// '/', '?', '#', ':'.
pub fn domain_of(url: &str) -> Option<String> {
    let after_scheme = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    let authority = after_scheme.split(['/', '?', '#']).next().unwrap_or(after_scheme);
    let host = authority.split(':').next().unwrap_or(authority);
    let host = host.trim_start_matches('[').trim_end_matches(']');
    let host = host.to_ascii_lowercase();
    let host = host.strip_prefix("www.").map(str::to_string).unwrap_or(host);
    if host.is_empty() {
        None
    } else {
        Some(host)
    }
}

/// `true` when `host` equals `rule` or is a subdomain of it (host ends with
/// `"." + rule`). Deliberately NOT a substring match: `evil-example.com` does
/// not match `example.com`, and `example.com.attacker.net` does not either.
pub fn domain_matches(rule: &str, host: &str) -> bool {
    if rule.is_empty() {
        return false;
    }
    if rule == host {
        return true;
    }
    host.ends_with(rule) && host.as_bytes().get(host.len() - rule.len() - 1) == Some(&b'.')
}

/// Browser capture decision for one URL + kind. Never-capture wins in BOTH
/// modes and cannot be overridden; the settings allowlist/blocklist applies
/// next; Connect-covered domains suppress `dom_text` only (nav is kept).
/// Fail-closed: a URL with no extractable host or an absent/malformed settings
/// file lands in allowlist mode with an empty allowlist → nothing captured.
pub fn browser_capture_decision(url: &str, kind: &str) -> CaptureDecision {
    let Some(host) = domain_of(url) else {
        return CaptureDecision::SkipNotAllowed;
    };

    // (a) Categorical never-capture — both modes, non-overridable.
    if never_capture_domains().iter().any(|rule| domain_matches(rule, &host)) {
        return CaptureDecision::SkipNeverCapture;
    }

    // (b) Settings allowlist / all_except policy.
    let browser = browser_settings();
    if browser.mode_is_all_except() {
        if browser.blocklist.iter().any(|rule| domain_matches(rule, &host)) {
            return CaptureDecision::SkipBlocked;
        }
    } else if !browser.allowlist.iter().any(|rule| domain_matches(rule, &host)) {
        return CaptureDecision::SkipNotAllowed;
    }

    // (c) Connect coverage — dom_text only; nav/attention still capture.
    //
    // DISABLED until a Connect importer actually feeds the graph. Design
    // principle 8 suppresses page capture on domains a connector covers
    // because "the API is authoritative", but no connector writes episodes
    // yet. Live use hit exactly that hole: Gmail was connected, so every page
    // of mail was skipped, and nothing filled the gap. Suppressing a source we
    // do not replace is strictly worse than capturing it. Re-enable this per
    // domain as each importer lands, not before.
    if false
        && kind == "dom_text"
        && crate::integrations::connect::enabled_connector_domains()
            .iter()
            .any(|rule| domain_matches(rule, &host))
    {
        return CaptureDecision::SkipConnectCovered;
    }

    CaptureDecision::Capture
}

/// C1 origin for browser events: the URL with its query and fragment stripped.
fn origin_stripped(url: &str) -> String {
    let cut = url.find(['?', '#']).unwrap_or(url.len());
    url[..cut].to_string()
}

/// Truncate to `limit` bytes on a UTF-8 char boundary.
fn truncate_to(s: &str, limit: usize) -> String {
    if s.len() <= limit {
        return s.to_string();
    }
    let mut end = limit;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

/// Browser producer: spool the readable text of a settled page. Requires a
/// `Capture` decision (never-capture, allowlist/blocklist, and Connect coverage
/// all gate here), then caps at 64KB and spools a C1 `dom_text` event
/// (session = tab label, origin = URL without query/fragment).
pub fn spool_browser_text(label: &str, url: &str, title: &str, text: &str) -> bool {
    if browser_capture_decision(url, "dom_text") != CaptureDecision::Capture {
        return false;
    }
    let mut e = event("browser", label, &origin_stripped(url), "dom_text", "");
    e.text = truncate_to(text, MAX_DOM_TEXT_BYTES);
    e.meta = json!({ "title": title });
    spool_append(e)
}

/// Browser producer: spool a navigation as a C1 `nav` event (no text; the
/// visited URL is the origin). Connect-covered domains still capture nav.
pub fn spool_browser_nav(label: &str, url: &str, title: &str) -> bool {
    if browser_capture_decision(url, "nav") != CaptureDecision::Capture {
        return false;
    }
    let mut e = event("browser", label, &origin_stripped(url), "nav", "");
    e.meta = json!({ "title": title });
    spool_append(e)
}

/// Browser producer: spool an attention summary as a C1 `nav` event carrying
/// dwell/scroll/revisits. Gated like `spool_browser_nav` (connect coverage
/// does not suppress it).
pub fn spool_browser_attention(label: &str, url: &str, dwell_ms: u64, scroll_pct: u8, revisits: u32) -> bool {
    if browser_capture_decision(url, "nav") != CaptureDecision::Capture {
        return false;
    }
    let mut e = event("browser", label, &origin_stripped(url), "nav", "");
    e.attention = Attention {
        dwell_ms,
        scroll_pct: scroll_pct as u64,
        revisits: revisits as u64,
    };
    spool_append(e)
}

// ---------------------------------------------------------------------------
// Tauri commands (WP4b wires the frontend/nbrowser callers into these)
// ---------------------------------------------------------------------------

#[tauri::command]
pub fn memory_capture_browser_text(label: String, url: String, title: String, text: String) -> bool {
    spool_browser_text(&label, &url, &title, &text)
}

#[tauri::command]
pub fn memory_capture_browser_nav(label: String, url: String, title: String) -> bool {
    spool_browser_nav(&label, &url, &title)
}

#[tauri::command]
pub fn memory_capture_browser_attention(label: String, url: String, dwell_ms: u64, scroll_pct: u8, revisits: u32) -> bool {
    spool_browser_attention(&label, &url, dwell_ms, scroll_pct, revisits)
}

// ---------------------------------------------------------------------------
// Producers
// ---------------------------------------------------------------------------

/// Terminal producer: on a 5s cadence, snapshot every live pane's screen and
/// spool a kind "screen" event only when its content hash changes (the
/// in-memory dedupe above makes re-`spool` of an unchanged screen a no-op).
pub fn start(app: tauri::AppHandle) {
    std::thread::spawn(move || loop {
        if source_enabled("terminal") {
            for id in crate::pane_ids(&app) {
                if let Some(screen) = crate::pane_screen(&app, &id) {
                    if !screen.trim().is_empty() {
                        spool_terminal_screen(&id, &screen);
                    }
                }
            }
        }
        std::thread::sleep(std::time::Duration::from_secs(5));
    });
}

/// Spool one terminal "screen" snapshot (session + origin = pane id).
pub fn spool_terminal_screen(pane_id: &str, screen: &str) -> bool {
    let cleaned = strip_unrenderable(screen);
    // A rendered screen differs on every tick even when nothing happened: the
    // cursor moves, the prompt redraws, a clock ticks. Hashing the raw screen
    // therefore spooled a near-identical episode every 5 seconds. Compare on a
    // stabilized form instead, and skip when only volatile parts changed.
    let stable = stabilize_screen(&cleaned);
    if stable.trim().is_empty() {
        return false;
    }
    {
        let mut last = last_screen().lock().unwrap_or_else(|e| e.into_inner());
        if last.get(pane_id).map(|s| s.as_str()) == Some(stable.as_str()) {
            return false;
        }
        if last.len() > 64 {
            last.clear();
        }
        last.insert(pane_id.to_string(), stable);
    }
    spool_append(event("terminal", pane_id, pane_id, "screen", &cleaned))
}

/// Per-pane last stabilized screen, so an unchanged pane spools once, not once
/// per tick.
fn last_screen() -> &'static Mutex<HashMap<String, String>> {
    static LAST: std::sync::OnceLock<Mutex<HashMap<String, String>>> = std::sync::OnceLock::new();
    LAST.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Reduce a rendered screen to the part that carries meaning, for change
/// detection only (the SPOOLED text is still the full screen).
///
/// Drops blank lines and lines that are just a shell prompt awaiting input:
/// those redraw constantly and are what made an idle pane look busy.
pub fn stabilize_screen(screen: &str) -> String {
    screen
        .lines()
        .map(str::trim_end)
        .filter(|line| {
            let t = line.trim();
            if t.is_empty() {
                return false;
            }
            // A bare prompt: a short line ending in a common prompt sigil.
            let prompt_tail = t.ends_with('$')
                || t.ends_with('%')
                || t.ends_with('#')
                || t.ends_with('>')
                || t.ends_with('❯');
            !(prompt_tail && t.chars().count() <= 80)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Drop characters that carry no meaning once the text leaves the terminal.
///
/// Shell prompts are full of Nerd Font glyphs (git branch, folder, OS marks)
/// which live in the Unicode Private Use Area. They mean something only in a
/// font the rest of the app does not use, so stored verbatim they render as
/// tofu boxes in the Memory pane and add noise to extraction. Control bytes go
/// too (a vt100-rendered screen should have none, but a raw tail can).
/// Newlines and tabs are kept: they are the structure of the output.
pub fn strip_unrenderable(text: &str) -> String {
    // Whole escape sequences first: dropping the ESC byte alone would leave the
    // literal "[0m" behind as text.
    let mut stripped = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            stripped.push(c);
            continue;
        }
        match chars.peek() {
            // CSI: ESC [ params intermediates final
            Some('[') => {
                chars.next();
                for c in chars.by_ref() {
                    if ('@'..='~').contains(&c) {
                        break;
                    }
                }
            }
            // OSC: ESC ] ... BEL or ST
            Some(']') => {
                chars.next();
                while let Some(c) = chars.next() {
                    if c == '\u{7}' {
                        break;
                    }
                    if c == '\u{1b}' && chars.peek() == Some(&'\\') {
                        chars.next();
                        break;
                    }
                }
            }
            // Two-character escape.
            Some(_) => {
                chars.next();
            }
            None => {}
        }
    }
    let text = stripped;

    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        let private_use = matches!(
            c as u32,
            0xE000..=0xF8FF | 0xF0000..=0xFFFFD | 0x100000..=0x10FFFD
        );
        if private_use {
            continue;
        }
        if c == '\n' || c == '\t' {
            out.push(c);
        } else if !c.is_control() {
            out.push(c);
        }
    }
    // Collapse the runs of spaces the removed glyphs leave behind, per line.
    out.split('\n')
        .map(|line| {
            let trimmed = line.trim_end();
            let mut compact = String::with_capacity(trimmed.len());
            let mut last_space = false;
            for c in trimmed.chars() {
                let is_space = c == ' ';
                if is_space && last_space {
                    continue;
                }
                last_space = is_space;
                compact.push(c);
            }
            compact
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Spool one agent chat turn (session = install id). Hooked from
/// `even_agents/chat.rs::append_chat_turn`.
///
/// Also feeds the correction detector below: an assistant turn is remembered as
/// the agent's current draft, and a user turn that reads as a rewrite of it
/// spools an extra `diff` event (the pair J4 learns from).
pub fn spool_chat_turn(install_id: &str, role: &str, text: &str) -> bool {
    let mut e = event("agent", install_id, install_id, "chat_turn", text);
    e.meta = json!({ "role": role });
    let spooled = spool_append(e);
    note_chat_turn(install_id, role, text, now_ms());
    spooled
}

// ---------------------------------------------------------------------------
// Correction capture (J4): an agent draft the user rewrote before using it
// ---------------------------------------------------------------------------
//
// The design's J4 raw material is "the diff between agent output and what the
// user actually shipped". Two signals could carry that; only one is honest with
// what this codebase captures today.
//
//   * IMPLEMENTED — **chat rewrite**. An agent chat turn followed, in the same
//     install and within [`CORRECTION_WINDOW_MS`], by a user turn that is a
//     near-rewrite of it (word overlap ≥ [`CORRECTION_SIMILARITY`]). Both turns
//     already flow through `spool_chat_turn`, roles included, so the pair is
//     complete, attributable to one agent, and needs no new producer.
//
//   * REJECTED — **file edit**. "The agent wrote a file and the user edited the
//     same file within 30 minutes" would be the stronger signal, and it is not
//     implementable: `spool_folder_event` is still a stub, there is no file
//     watcher and no `notify` dependency, so NEITHER side of that pair is
//     captured. Building it would mean shipping folder capture (watcher, path
//     consent, debounce) and then guessing authorship — agents write files as
//     ordinary subprocesses, so nothing in the event says whether the agent or
//     the user made an edit. A correction signal that has to guess who wrote
//     something is worse than none: it would teach an agent from the user's own
//     work. That is WP4's folder producer, not this work package.
//
// The tracker is process-local, so a restart between the draft and the rewrite
// loses that one pair. The alternative (pairing adjacent chat_turn episodes in
// the pipeline) survives restarts but moves the pair off the C1 contract; the
// contract says the pair is captured, so it is captured here.

/// C1 `meta.signal` for the pair this module detects.
const CHAT_REWRITE: &str = "chat_rewrite";

/// Each side of a stored correction is capped here. A correction is a pair of
/// drafts, not a transcript: two 4KB sides stay readable in the Memory pane and
/// keep `meta` small, well inside the C1 128KB text ceiling.
const MAX_CORRECTION_SIDE: usize = 4 * 1024;

/// How long an agent draft stays correctable. A user turn that arrives later is
/// a new request, not a rewrite of what the agent just produced.
const CORRECTION_WINDOW_MS: i64 = 30 * 60 * 1000;

/// Word overlap (Dice, over the unique words of both sides) at which a user
/// turn reads as a REWRITE of the agent's draft rather than a new message about
/// it. Precision over recall, like the extractor: a user who rewrites a draft
/// keeps most of its words (0.8+), a user who answers in their own words does
/// not (0.3-0.5). Missing a correction costs one data point; inventing one
/// teaches an agent a lesson the user never gave.
const CORRECTION_SIMILARITY: f64 = 0.65;

/// Shortest turn worth pairing, in words. Keeps "yes", "no, use 30s" and other
/// short replies out: they are instructions, not rewrites.
const MIN_CORRECTION_WORDS: usize = 8;

/// The last assistant turn an install produced, waiting to be corrected.
struct LastDraft {
    text: String,
    ts: i64,
}

fn last_drafts() -> &'static Mutex<HashMap<String, LastDraft>> {
    static LAST: std::sync::OnceLock<Mutex<HashMap<String, LastDraft>>> = std::sync::OnceLock::new();
    LAST.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Lowercase word tokens (runs of alphanumerics), the unit both similarity and
/// the length floor are measured in.
fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| w.to_lowercase())
        .collect()
}

/// Dice coefficient over the UNIQUE words of both sides (0.0 - 1.0). Unique
/// rather than multiset so a repeated word in a long draft cannot dominate.
fn word_similarity(a: &[String], b: &[String]) -> f64 {
    let sa: HashSet<&String> = a.iter().collect();
    let sb: HashSet<&String> = b.iter().collect();
    if sa.is_empty() || sb.is_empty() {
        return 0.0;
    }
    let shared = sa.intersection(&sb).count() as f64;
    2.0 * shared / (sa.len() + sb.len()) as f64
}

/// `Some(signal)` when `after` reads as the user's rewrite of the agent draft
/// `before`. Content-only: the caller applies the time window.
pub fn correction_signal(before: &str, after: &str) -> Option<&'static str> {
    if before.trim().is_empty() || before.trim() == after.trim() {
        return None;
    }
    let (wb, wa) = (words(before), words(after));
    if wb.len() < MIN_CORRECTION_WORDS || wa.len() < MIN_CORRECTION_WORDS {
        return None;
    }
    if word_similarity(&wb, &wa) < CORRECTION_SIMILARITY {
        return None;
    }
    Some(CHAT_REWRITE)
}

/// Record an assistant draft / test a user turn against the one on file.
/// Returns the pair to spool, consuming the draft so one draft yields at most
/// one correction.
fn note_chat_turn(install_id: &str, role: &str, text: &str, now: i64) {
    match role {
        "assistant" => {
            let mut drafts = last_drafts().lock().unwrap_or_else(|e| e.into_inner());
            if drafts.len() > 64 {
                drafts.clear();
            }
            drafts.insert(install_id.to_string(), LastDraft { text: text.to_string(), ts: now });
        }
        "user" => {
            let pair = {
                let mut drafts = last_drafts().lock().unwrap_or_else(|e| e.into_inner());
                let hit = match drafts.get(install_id) {
                    Some(d) if now.saturating_sub(d.ts) <= CORRECTION_WINDOW_MS => {
                        correction_signal(&d.text, text).map(|sig| (d.text.clone(), sig))
                    }
                    _ => None,
                };
                if hit.is_some() {
                    drafts.remove(install_id);
                }
                hit
            };
            if let Some((before, signal)) = pair {
                spool_correction(install_id, &before, text, signal);
            }
        }
        _ => {}
    }
}

/// The human label for an agent install, used as the graph's name for it. Falls
/// back to the install id (a random hex string) so an unlabelled install still
/// groups correctly; it just reads as an id.
fn agent_label(install_id: &str) -> String {
    crate::even_agents::chat::install_label(install_id)
        .unwrap_or_else(|| install_id.to_string())
}

/// Spool one correction pair as a C1 `diff` event (source "agent", session +
/// origin = install id). `meta` carries `{agent_id, agent, before, after,
/// signal}`: `agent_id` is the install (the stable identity), `agent` its human
/// label (what an offer about it has to read as). Both sides are redacted and
/// capped before they reach `meta`, which `spool_append` does not touch.
pub fn spool_correction(install_id: &str, before: &str, after: &str, signal: &str) -> bool {
    let before = truncate_to(&redact_secrets(before), MAX_CORRECTION_SIDE);
    let after = truncate_to(&redact_secrets(after), MAX_CORRECTION_SIDE);
    let mut e = event(
        "agent",
        install_id,
        install_id,
        "diff",
        &format!("- {before}\n+ {after}"),
    );
    e.meta = json!({
        "agent_id": install_id,
        "agent": agent_label(install_id),
        "before": before,
        "after": after,
        "signal": signal,
    });
    spool_append(e)
}

/// Spool an agent lifecycle transition (launch/stop/resume) as a kind "tool"
/// event (session = run id, origin = agent id). Hooked from `agent_run.rs`.
pub fn spool_agent_event(action: &str, run_id: &str, agent_id: &str, task: &str, cwd: &str) -> bool {
    let mut e = event("agent", run_id, agent_id, "tool", action);
    // Meta carries free text (users paste tokens into tasks); redact it like text.
    e.meta = json!({ "event": action, "task": redact_secrets(task), "cwd": cwd });
    spool_append(e)
}

/// Spool a todo change as a kind "todo" event (session + origin = folder path,
/// text = the changed item as JSON). Hooked from `todos.rs::emit_changed`.
pub fn spool_todo_change(folder: &str, action: &str, item: Option<&crate::todos::Todo>) -> bool {
    let Some(item) = item else { return false };
    let item_json = serde_json::to_string(item).unwrap_or_default();
    let mut e = event("todo", folder, folder, "todo", &item_json);
    e.meta = json!({
        "action": action,
        "folder": folder,
        "id": item.id,
        "status": item.status,
    });
    spool_append(e)
}

/// Folder producer (file create/modify/delete in workspace folders). SKIPPED in
/// WP3 by design — the file watcher lands with the browser capture work
/// (WP4/WP5). The spool helper is stubbed here so the hook point is fixed and
/// the orchestrator only wires the watcher in later.
#[allow(dead_code)] // deliberately unused until WP4 wires the folder watcher
pub fn spool_folder_event(_path: &str, _action: &str) -> bool {
    // TODO(wp4): wire folder capture — `spool_append(event("folder", path, path, "file_event", ...))`.
    false
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn sandbox() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("even-memory-capture-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("HOME", &dir);
        dir
    }

    fn enable_source(source: &str) {
        let dir = memory_dir().unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            settings_path().unwrap(),
            format!(r#"{{"sources":{{"{source}":true}}}}"#),
        )
        .unwrap();
        reset_settings_cache();
    }

    fn read_spool(source: &str) -> Vec<serde_json::Value> {
        std::fs::read_to_string(spool_path(source).unwrap())
            .map(|raw| raw.lines().filter_map(|l| serde_json::from_str(l).ok()).collect())
            .unwrap_or_default()
    }

    #[test]
    fn settings_default_to_off() {
        let _env = crate::test_env_lock();
        let _dir = sandbox();
        dedupe().clear();
        // No settings file at all → every source is disabled.
        assert!(!source_enabled("terminal"));
        assert!(!source_enabled("agent"));
        assert!(!source_enabled("todo"));
        assert!(!spool_append(event("terminal", "pane-1", "pane-1", "screen", "hello")));
        assert!(!std::fs::exists(spool_path("terminal").unwrap()).unwrap_or(false));
    }

    #[test]
    fn settings_allow_individual_sources() {
        let _env = crate::test_env_lock();
        let _dir = sandbox();
        dedupe().clear();
        enable_source("terminal");
        assert!(source_enabled("terminal"));
        // Non-listed sources stay off even when the file exists.
        assert!(!source_enabled("agent"));
        // Malformed JSON fails closed.
        std::fs::write(settings_path().unwrap(), "not json").unwrap();
        reset_settings_cache();
        assert!(!source_enabled("terminal"));
    }

    #[test]
    fn spool_appends_schema_correct_line() {
        let _env = crate::test_env_lock();
        let _dir = sandbox();
        dedupe().clear();
        enable_source("agent");
        let ok = spool_chat_turn("install-1", "user", "hello world");
        assert!(ok, "source enabled + unique hash must spool");
        let lines = read_spool("agent");
        assert_eq!(lines.len(), 1);
        let ev = &lines[0];
        assert_eq!(ev["v"], 1);
        assert_eq!(ev["source"], "agent");
        assert_eq!(ev["session"], "install-1");
        assert_eq!(ev["kind"], "chat_turn");
        assert_eq!(ev["meta"]["role"], "user");
        assert_eq!(ev["text"], "hello world");
        // hash is sha256 hex of the stored text.
        assert_eq!(ev["hash"], sha256_hex(b"hello world"));
        assert!(ev["ts"].as_i64().unwrap() > 0);
        assert_eq!(ev["attention"]["dwell_ms"], 0);
    }

    #[test]
    fn redacts_secret_shaped_content() {
        let _env = crate::test_env_lock();
        let _dir = sandbox();
        // Direct unit checks against the twin's behavior.
        assert_eq!(redact_secrets("use sk-abcdefghijklmnop123 now"), "use sk-[redacted] now");
        assert_eq!(redact_secrets("GITHUB_TOKEN=ghp_super_secret_value_here"), "GITHUB_TOKEN=[redacted]");
        assert_eq!(redact_secrets("postgres://admin:hunter2@db.local/app"), "postgres://admin:[redacted]@db.local/app");
        assert_eq!(redact_secrets("apiKey=abc123456789"), "apiKey=[redacted]");
        // A clearly-random mixed-case alnum token gets masked.
        let rnd = "aZ9aZ9aZ9aZ9aZ9aZ9aZ9aZ9";
        assert_eq!(redact_secrets(&format!("token {rnd}")), "token [redacted]");
        // Ordinary prose and hex git SHAs survive.
        assert_eq!(redact_secrets("plain text, no secrets"), "plain text, no secrets");
        assert_eq!(
            redact_secrets("see 9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08"),
            "see 9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08",
        );

        // Through spool_append: stored text is the redacted form.
        sandbox();
        enable_source("agent");
        let ok = spool_chat_turn("install-2", "user", "creds: sk_test_abcdefghijklmno");
        assert!(ok);
        let lines = read_spool("agent");
        assert_eq!(lines[0]["text"], "creds: sk_test_[redacted]");
    }

    #[test]
    fn caps_text_at_128kb_on_char_boundary() {
        let _env = crate::test_env_lock();
        let _dir = sandbox();
        dedupe().clear();
        // Multi-byte chars so a byte-sliced cap would split a codepoint.
        let big = "é".repeat(70 * 1024); // 140KB of UTF-8
        let capped = cap_text(&big);
        assert!(capped.len() <= MAX_TEXT_BYTES);
        assert!(capped.is_char_boundary(capped.len()));

        enable_source("todo");
        let item = crate::todos::Todo {
            id: "t1".into(),
            title: big.clone(),
            notes: String::new(),
            status: "pending".into(),
            done: false,
            created_at: 0,
            updated_at: 0,
        };
        let ok = spool_todo_change("/work", "add", Some(&item));
        assert!(ok);
        let lines = read_spool("todo");
        assert_eq!(lines.len(), 1);
        assert!(lines[0]["text"].as_str().unwrap().len() <= MAX_TEXT_BYTES);
        assert_eq!(lines[0]["hash"], sha256_hex(lines[0]["text"].as_str().unwrap().as_bytes()));
    }

    #[test]
    fn dedupes_by_source_origin_hash() {
        let _env = crate::test_env_lock();
        let _dir = sandbox();
        dedupe().clear();
        enable_source("terminal");
        assert!(spool_terminal_screen("pane-1", "same screen"));
        assert!(!spool_terminal_screen("pane-1", "same screen"), "identical hash must dedupe");
        assert_eq!(read_spool("terminal").len(), 1);

        // Different origin (another pane) with identical text is a NEW event.
        assert!(spool_terminal_screen("pane-2", "same screen"));
        assert_eq!(read_spool("terminal").len(), 2);

        // Different text on the same pane is new too.
        assert!(spool_terminal_screen("pane-1", "changed screen"));
        assert_eq!(read_spool("terminal").len(), 3);
    }

    #[test]
    fn spool_returns_false_when_source_disabled() {
        let _env = crate::test_env_lock();
        let _dir = sandbox();
        dedupe().clear();
        assert!(!spool_append(event("browser", "tab-1", "https://x", "nav", "page")));
        assert!(!std::fs::exists(spool_path("browser").unwrap()).unwrap_or(false));
    }

    #[test]
    fn agent_run_and_todo_helpers_build_contract_events() {
        let _env = crate::test_env_lock();
        let _dir = sandbox();
        dedupe().clear();
        enable_source("agent");
        assert!(spool_agent_event("launch", "run-1", "claude", "do the thing", "/work"));
        let lines = read_spool("agent");
        let ev = &lines[0];
        assert_eq!(ev["source"], "agent");
        assert_eq!(ev["session"], "run-1");
        assert_eq!(ev["origin"], "claude");
        assert_eq!(ev["kind"], "tool");
        assert_eq!(ev["meta"]["event"], "launch");

        enable_source("todo");
        let item = crate::todos::Todo {
            id: "t2".into(),
            title: "ship".into(),
            notes: String::new(),
            status: "in_progress".into(),
            done: false,
            created_at: 1,
            updated_at: 2,
        };
        assert!(spool_todo_change("/work", "update", Some(&item)));
        assert!(spool_todo_change("/work", "remove", None::<&crate::todos::Todo>) == false);
        let lines = read_spool("todo");
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0]["session"], "/work");
        assert_eq!(lines[0]["kind"], "todo");
        assert_eq!(lines[0]["meta"]["action"], "update");
        // Folder producer is stubbed (returns false, writes nothing).
        assert!(!spool_folder_event("/work/file.rs", "modified"));
    }

    #[test]
    fn an_unchanged_terminal_pane_spools_once_not_every_tick() {
        let _env = crate::test_env_lock();
        let _dir = sandbox();
        dedupe().clear();
        last_screen().lock().unwrap().clear();
        enable_source("terminal");

        let tick1 = "$ cargo build\n   Compiling app v0.1.0\n~/proj ❯ ";
        // Same work, but the prompt redrew and the cursor line moved.
        let tick2 = "$ cargo build\n   Compiling app v0.1.0\n\n~/proj ❯";
        assert!(spool_terminal_screen("pane-dupe", tick1), "first screen spools");
        assert!(!spool_terminal_screen("pane-dupe", tick2), "no real change, no episode");
        assert_eq!(read_spool("terminal").len(), 1);

        // Real output resumes capture.
        let tick3 = "$ cargo build\n   Compiling app v0.1.0\n    Finished in 3.2s\n~/proj ❯ ";
        assert!(spool_terminal_screen("pane-dupe", tick3), "new output spools");
        assert_eq!(read_spool("terminal").len(), 2);
    }

    #[test]
    fn stabilize_screen_ignores_blank_lines_and_bare_prompts() {
        let a = stabilize_screen("$ ls\nfoo bar\n\n~/x ❯ ");
        let b = stabilize_screen("$ ls\nfoo bar\n~/x ❯");
        assert_eq!(a, b, "volatile prompt/blank lines must not change the comparison");
        assert!(a.contains("foo bar"));
        // A prompt line carrying a real command is NOT dropped.
        assert!(stabilize_screen("~/x ❯ cargo test").contains("cargo test"));
    }

    #[test]
    fn terminal_capture_drops_prompt_glyphs_and_control_bytes() {
        // A zsh powerline prompt: the glyphs are Private Use Area code points
        // that only render in a Nerd Font, so they are tofu everywhere else.
        let raw = "\u{e0b0}\u{f07b} ~/Docu/P/Even \u{e0a0} even-context *1\n\u{1b}[0m\u{f0a9} ls   admin    branding\n";
        let out = strip_unrenderable(raw);
        assert!(!out.chars().any(|c| matches!(c as u32, 0xE000..=0xF8FF | 0xF0000..=0xFFFFD)));
        assert!(out.contains("~/Docu/P/Even"), "real text survives: {out}");
        assert!(out.contains("even-context *1"));
        assert!(out.contains("ls admin branding"), "space runs collapse: {out}");
        assert!(!out.contains('\u{1b}'), "control bytes go");
        assert!(!out.contains("[0m"), "whole escape sequences go, not just ESC: {out}");
        assert_eq!(out.lines().count(), 2, "line structure is kept");
    }

    #[test]
    fn agent_event_meta_task_is_redacted() {
        let _guard = crate::test_env_lock();
        let _home = sandbox();
        enable_source("agent");
        assert!(spool_agent_event(
            "launch",
            "run-1",
            "opencode",
            "push with ghp_abcdefghijklmnop0123456789abcdef01",
            "/work",
        ));
        let lines = read_spool("agent");
        let meta = lines[0]["meta"].to_string();
        assert!(!meta.contains("ghp_abcdef"), "raw token leaked into meta: {meta}");
        assert!(meta.contains("ghp_[redacted]"));
    }

    #[test]
    fn discrete_action_kinds_are_not_deduped() {
        let _guard = crate::test_env_lock();
        let _home = sandbox();
        enable_source("agent");
        // Two launches of the same agent with identical text are distinct events.
        assert!(spool_agent_event("launch", "run-1", "opencode", "task", "/w"));
        assert!(spool_agent_event("launch", "run-2", "opencode", "task", "/w"));
        // A repeated identical chat turn is a distinct event too.
        assert!(spool_chat_turn("install-1", "user", "yes"));
        assert!(spool_chat_turn("install-1", "user", "yes"));
        assert_eq!(read_spool("agent").len(), 4);
        // Snapshot kinds still dedupe: same screen twice writes once. Keys are
        // unique to this test: the dedupe LRU is process-global across tests.
        enable_source("terminal");
        assert!(spool_terminal_screen("pane-dedupe-scope", "same screen (kind scope test)"));
        assert!(!spool_terminal_screen("pane-dedupe-scope", "same screen (kind scope test)"));
        assert_eq!(read_spool("terminal").len(), 1);
    }

    // --- WP18 correction capture (J4) ---

    /// A drafted note and the version the user actually sent: same message,
    /// greeting cut. This is the shape J4 is about.
    const DRAFT: &str =
        "Hi Sam, thanks for reaching out. The updated pricing sheet is attached and \
         the migration timeline is in the second tab. Let me know if Thursday still works.";
    const SENT: &str =
        "Sam, the updated pricing sheet is attached and the migration timeline is in \
         the second tab. Let me know if Thursday still works.";

    #[test]
    fn a_rewrite_of_an_agent_draft_is_a_correction() {
        assert_eq!(correction_signal(DRAFT, SENT), Some("chat_rewrite"));
        // Reordered/repunctuated but the same message is still a rewrite.
        assert_eq!(
            correction_signal(
                "the deck is ready and the notes are attached for review tomorrow",
                "the notes are attached for review tomorrow, and the deck is ready",
            ),
            Some("chat_rewrite"),
        );
    }

    #[test]
    fn ordinary_turns_are_not_corrections() {
        // Identical text: the user quoted the draft back, they did not change it.
        assert_eq!(correction_signal(DRAFT, DRAFT), None);
        // Short replies are instructions, not rewrites.
        assert_eq!(correction_signal(DRAFT, "yes send it"), None);
        assert_eq!(correction_signal("ok", "ok fine"), None);
        // A new message about the same topic shares few words.
        assert_eq!(
            correction_signal(DRAFT, "can you also attach the security questionnaire and the SOC2 letter?"),
            None,
        );
        // The J4 raw-material pair: the user CONTRADICTS the agent rather than
        // rewriting its draft. Different journey, different signal.
        assert_eq!(
            correction_signal(
                "I set the retry backoff to 5 seconds in src/net.rs",
                "no, we always use 30 seconds for retries in src/net.rs",
            ),
            None,
        );
        assert_eq!(correction_signal("", "anything at all goes here for length"), None);
    }

    #[test]
    fn a_user_rewrite_spools_the_pair_as_a_diff_event() {
        let _env = crate::test_env_lock();
        let _dir = sandbox();
        dedupe().clear();
        last_drafts().lock().unwrap().clear();
        enable_source("agent");

        assert!(spool_chat_turn("install-corr", "assistant", DRAFT));
        assert!(spool_chat_turn("install-corr", "user", SENT));

        let lines = read_spool("agent");
        assert_eq!(lines.len(), 3, "the pair must be spooled ALONGSIDE both turns: {lines:?}");
        let pair = &lines[2];
        assert_eq!(pair["source"], "agent");
        assert_eq!(pair["kind"], "diff");
        assert_eq!(pair["session"], "install-corr");
        assert_eq!(pair["origin"], "install-corr");
        assert_eq!(pair["meta"]["agent_id"], "install-corr");
        assert_eq!(pair["meta"]["agent"], "install-corr", "no install record: the id is the label");
        assert_eq!(pair["meta"]["signal"], "chat_rewrite");
        assert_eq!(pair["meta"]["before"], DRAFT);
        assert_eq!(pair["meta"]["after"], SENT);
        // The text is the readable diff, so grep finds corrections too.
        let text = pair["text"].as_str().unwrap();
        assert!(text.starts_with("- Hi Sam"), "{text}");
        assert!(text.contains("\n+ Sam,"), "{text}");

        // One draft yields at most one correction: a second rewrite of the same
        // (already consumed) draft pairs with nothing.
        assert!(spool_chat_turn("install-corr", "user", SENT.trim_end_matches('.')));
        assert_eq!(read_spool("agent").len(), 4, "only the turn itself, no second pair");
    }

    #[test]
    fn a_reply_that_is_not_a_rewrite_spools_no_pair() {
        let _env = crate::test_env_lock();
        let _dir = sandbox();
        dedupe().clear();
        last_drafts().lock().unwrap().clear();
        enable_source("agent");
        assert!(spool_chat_turn("install-plain", "assistant", DRAFT));
        assert!(spool_chat_turn("install-plain", "user", "thanks, now draft the renewal email for Acme instead"));
        assert_eq!(read_spool("agent").len(), 2, "two turns, no correction");
    }

    #[test]
    fn a_stale_draft_is_not_correctable() {
        let _env = crate::test_env_lock();
        let _dir = sandbox();
        dedupe().clear();
        last_drafts().lock().unwrap().clear();
        enable_source("agent");
        // The draft is remembered, the rewrite arrives an hour later: a new
        // request, not a correction of what the agent just produced.
        note_chat_turn("install-stale", "assistant", DRAFT, 1_000_000);
        note_chat_turn("install-stale", "user", SENT, 1_000_000 + CORRECTION_WINDOW_MS + 1);
        assert!(read_spool("agent").is_empty());
        // Inside the window it pairs.
        note_chat_turn("install-stale", "assistant", DRAFT, 2_000_000);
        note_chat_turn("install-stale", "user", SENT, 2_000_000 + CORRECTION_WINDOW_MS);
        assert_eq!(read_spool("agent").len(), 1);
    }

    #[test]
    fn correction_sides_are_redacted_and_capped() {
        let _env = crate::test_env_lock();
        let _dir = sandbox();
        dedupe().clear();
        enable_source("agent");
        let big = "word ".repeat(3 * MAX_CORRECTION_SIDE);
        assert!(spool_correction(
            "install-cap",
            &format!("token ghp_abcdefghijklmnop0123456789abcdef01 {big}"),
            &big,
            "chat_rewrite",
        ));
        let lines = read_spool("agent");
        let meta = &lines[0]["meta"];
        assert!(meta["before"].as_str().unwrap().len() <= MAX_CORRECTION_SIDE);
        assert!(meta["after"].as_str().unwrap().len() <= MAX_CORRECTION_SIDE);
        let raw = meta.to_string();
        assert!(!raw.contains("ghp_abcdef"), "a secret survived into the pair: {raw}");
        assert!(raw.contains("ghp_[redacted]"));
    }

    #[test]
    fn corrections_are_not_captured_when_agent_capture_is_off() {
        let _env = crate::test_env_lock();
        let _dir = sandbox();
        dedupe().clear();
        last_drafts().lock().unwrap().clear();
        // Settings file with agent capture absent → fail closed, both for the
        // turns and for the pair derived from them.
        write_settings(r#"{"sources":{"terminal":true}}"#);
        assert!(!spool_chat_turn("install-off", "assistant", DRAFT));
        assert!(!spool_chat_turn("install-off", "user", SENT));
        assert!(!std::fs::exists(spool_path("agent").unwrap()).unwrap_or(false));
    }

    // --- WP4a browser capture ---

    fn write_settings(json: &str) {
        let dir = memory_dir().unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(settings_path().unwrap(), json).unwrap();
        reset_settings_cache();
    }

    /// Set `sources.browser` on plus a browser policy in one settings write.
    fn enable_browser_capture(mode: &str, allowlist: &str, blocklist: &str) {
        write_settings(&format!(
            r#"{{"sources":{{"browser":true}},"browser":{{"mode":"{mode}","allowlist":{allowlist},"blocklist":{blocklist}}}}}"#
        ));
    }

    /// Install a connect connector (domain + secret) so `connected()` sees it.
    fn write_connector(id: &str, domain: &str, secret: &str) {
        let dir = crate::agents::even_home().join("connect").join("connectors");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join(format!("{id}.json")),
            format!(
                r#"{{"id":"{id}","name":"{id}","domain":"{domain}","auth":{{"kind":"api_key","secret":"{secret}"}},"base_url":"https://{domain}","tools":[]}}"#
            ),
        )
        .unwrap();
        let sec_dir = crate::agents::even_home().join("connect");
        std::fs::create_dir_all(&sec_dir).unwrap();
        std::fs::write(sec_dir.join("secrets.json"), format!(r#"{{"{secret}":"k"}}"#)).unwrap();
    }

    #[test]
    fn domain_matches_boundaries() {
        assert!(domain_matches("example.com", "example.com"));
        assert!(domain_matches("example.com", "www.example.com"));
        assert!(domain_matches("example.com", "sub.deep.example.com"));
        // The two substring attacks must NOT match.
        assert!(!domain_matches("example.com", "evil-example.com"));
        assert!(!domain_matches("example.com", "example.com.attacker.net"));
        assert!(!domain_matches("example.com", "examble.com"));
        assert!(!domain_matches("example.com", "ample.com"));
        assert!(!domain_matches("example.com", ""));
        assert!(!domain_matches("", "example.com"));
    }

    #[test]
    fn domain_of_extracts_host() {
        assert_eq!(domain_of("https://www.Example.COM/Path?q=1#f").as_deref(), Some("example.com"));
        assert_eq!(domain_of("http://example.com:8080/a").as_deref(), Some("example.com"));
        assert_eq!(domain_of("https://sub.example.com/a?b=c").as_deref(), Some("sub.example.com"));
        assert_eq!(domain_of("example.com/path").as_deref(), Some("example.com"));
        assert_eq!(domain_of("https://[::1]:8080/").as_deref(), None);
    }

    #[test]
    fn never_capture_wins_in_allowlist_mode() {
        let _env = crate::test_env_lock();
        let _dir = sandbox();
        // A never-capture domain stays skipped even when explicitly allowlisted.
        enable_browser_capture("allowlist", r#"["chase.com"]"#, "[]");
        assert_eq!(
            browser_capture_decision("https://chase.com/accounts", "dom_text"),
            CaptureDecision::SkipNeverCapture
        );
        assert_eq!(
            browser_capture_decision("https://accounts.chase.com/x", "nav"),
            CaptureDecision::SkipNeverCapture
        );
        // Subdomains of a never-capture domain are covered too.
        assert_eq!(
            browser_capture_decision("https://www.paypal.com/checkout", "dom_text"),
            CaptureDecision::SkipNeverCapture
        );
    }

    #[test]
    fn never_capture_wins_in_all_except_mode() {
        let _env = crate::test_env_lock();
        let _dir = sandbox();
        enable_browser_capture("all_except", "[]", r#"["irrelevant.com"]"#);
        assert_eq!(
            browser_capture_decision("https://vault.bitwarden.com/", "dom_text"),
            CaptureDecision::SkipNeverCapture
        );
        // A non-blocked, non-never-capture domain still captures in all_except.
        assert_eq!(browser_capture_decision("https://docs.rs/", "dom_text"), CaptureDecision::Capture);
    }

    #[test]
    fn allowlist_default_empty_captures_nothing() {
        let _env = crate::test_env_lock();
        let _dir = sandbox();
        // No settings file at all → allowlist mode, empty allowlist.
        assert_eq!(
            browser_capture_decision("https://example.com/a", "dom_text"),
            CaptureDecision::SkipNotAllowed
        );
        assert_eq!(browser_capture_decision("https://example.com/a", "nav"), CaptureDecision::SkipNotAllowed);
        // Explicit empty allowlist behaves the same.
        enable_browser_capture("allowlist", "[]", "[]");
        assert_eq!(
            browser_capture_decision("https://example.com/a", "dom_text"),
            CaptureDecision::SkipNotAllowed
        );
        // A malformed mode string is treated as allowlist (fail closed).
        std::thread::sleep(std::time::Duration::from_millis(5));
        write_settings(r#"{"sources":{"browser":true},"browser":{"mode":"bogus","allowlist":[]}}"#);
        assert_eq!(browser_capture_decision("https://example.com/a", "nav"), CaptureDecision::SkipNotAllowed);
    }

    #[test]
    fn allowlist_mode_requires_listed_domain() {
        let _env = crate::test_env_lock();
        let _dir = sandbox();
        enable_browser_capture("allowlist", r#"["example.com"]"#, "[]");
        assert_eq!(browser_capture_decision("https://example.com/a", "dom_text"), CaptureDecision::Capture);
        assert_eq!(browser_capture_decision("https://sub.example.com/a", "dom_text"), CaptureDecision::Capture);
        assert_eq!(browser_capture_decision("https://other.com/a", "dom_text"), CaptureDecision::SkipNotAllowed);
        assert_eq!(browser_capture_decision("https://evil-example.com/a", "dom_text"), CaptureDecision::SkipNotAllowed);
    }

    #[test]
    fn all_except_blocks_listed_domain() {
        let _env = crate::test_env_lock();
        let _dir = sandbox();
        enable_browser_capture("all_except", "[]", r#"["blocked.com"]"#);
        assert_eq!(browser_capture_decision("https://blocked.com/a", "dom_text"), CaptureDecision::SkipBlocked);
        assert_eq!(browser_capture_decision("https://sub.blocked.com/a", "nav"), CaptureDecision::SkipBlocked);
        assert_eq!(browser_capture_decision("https://notblocked.com/a", "nav"), CaptureDecision::Capture);
    }

    #[test]
    fn connect_coverage_does_not_suppress_until_an_importer_exists() {
        let _env = crate::test_env_lock();
        let _dir = sandbox();
        enable_browser_capture("allowlist", r#"["example.com"]"#, "[]");
        write_connector("test-conn", "example.com", "TEST_CONN_KEY");
        // Principle 8 suppresses page capture on a connected service because
        // the API is meant to be authoritative. No connector writes episodes
        // yet, so suppressing would just lose the data: live use hit this with
        // Gmail, where every page of mail was skipped and nothing replaced it.
        // Flip this test back to SkipConnectCovered when an importer lands.
        assert_eq!(
            browser_capture_decision("https://example.com/a", "dom_text"),
            CaptureDecision::Capture,
            "a connected service must still be captured while no importer feeds the graph"
        );
        assert_eq!(browser_capture_decision("https://example.com/a", "nav"), CaptureDecision::Capture);
        assert_eq!(
            browser_capture_decision("https://app.example.com/a", "dom_text"),
            CaptureDecision::Capture
        );
    }

    #[test]
    fn browser_events_spool_with_stripped_origin() {
        let _env = crate::test_env_lock();
        let _dir = sandbox();
        dedupe().clear();
        enable_browser_capture("allowlist", r#"["example.com"]"#, "[]");
        assert!(spool_browser_nav("tab-1", "https://example.com/a/b?q=1&r=2#frag", "Title"));
        assert!(spool_browser_text("tab-1", "https://example.com/a/b?q=1", "Title", "hello"));
        assert!(spool_browser_attention("tab-1", "https://example.com/a/b#f", 5000, 80, 3));
        let lines = read_spool("browser");
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0]["source"], "browser");
        assert_eq!(lines[0]["session"], "tab-1");
        assert_eq!(lines[0]["origin"], "https://example.com/a/b");
        assert_eq!(lines[0]["kind"], "nav");
        assert_eq!(lines[0]["meta"]["title"], "Title");
        assert_eq!(lines[1]["kind"], "dom_text");
        assert_eq!(lines[1]["origin"], "https://example.com/a/b");
        assert_eq!(lines[1]["text"], "hello");
        assert_eq!(lines[2]["kind"], "nav");
        assert_eq!(lines[2]["origin"], "https://example.com/a/b");
        assert_eq!(lines[2]["attention"]["dwell_ms"], 5000);
        assert_eq!(lines[2]["attention"]["scroll_pct"], 80);
        assert_eq!(lines[2]["attention"]["revisits"], 3);
    }

    #[test]
    fn browser_dom_text_capped_at_64kb() {
        let _env = crate::test_env_lock();
        let _dir = sandbox();
        dedupe().clear();
        enable_browser_capture("allowlist", r#"["example.com"]"#, "[]");
        let big = "a".repeat(80 * 1024);
        assert!(spool_browser_text("tab-1", "https://example.com/a", "T", &big));
        let lines = read_spool("browser");
        assert_eq!(lines.len(), 1);
        let text = lines[0]["text"].as_str().unwrap();
        assert!(text.len() <= MAX_DOM_TEXT_BYTES);
        // Multi-byte content stays on a char boundary.
        let big = "é".repeat(40 * 1024); // 80KB of UTF-8
        assert!(spool_browser_text("tab-2", "https://example.com/b", "T", &big));
        let lines = read_spool("browser");
        assert_eq!(lines.len(), 2);
        let text = lines[1]["text"].as_str().unwrap();
        assert!(text.len() <= MAX_DOM_TEXT_BYTES);
        assert!(text.is_char_boundary(text.len()));
    }

    #[test]
    fn browser_source_off_spools_nothing() {
        let _env = crate::test_env_lock();
        let _dir = sandbox();
        dedupe().clear();
        // Permissive policy but sources.browser absent → still nothing spools.
        write_settings(r#"{"sources":{"terminal":true},"browser":{"mode":"allowlist","allowlist":["example.com"]}}"#);
        assert_eq!(browser_capture_decision("https://example.com/a", "nav"), CaptureDecision::Capture);
        assert!(!spool_browser_nav("tab-1", "https://example.com/a", "T"));
        assert!(!spool_browser_text("tab-1", "https://example.com/a", "T", "hello"));
        assert!(!std::fs::exists(spool_path("browser").unwrap()).unwrap_or(false));
    }

    // --- WP4b Tauri command wrappers ---

    #[test]
    fn browser_command_wrappers_delegate_to_spool() {
        let _env = crate::test_env_lock();
        let _dir = sandbox();
        dedupe().clear();
        enable_browser_capture("allowlist", r#"["example.com"]"#, "[]");
        // Each command wrapper is a thin pass-through to its spool fn.
        assert!(memory_capture_browser_text(
            "tab-1".into(),
            "https://example.com/a?q=1".into(),
            "Title".into(),
            "hello page".into(),
        ));
        assert!(memory_capture_browser_nav("tab-1".into(), "https://example.com/b".into(), "Title".into()));
        assert!(memory_capture_browser_attention("tab-1".into(), "https://example.com/a#f".into(), 4000, 70, 2));
        let lines = read_spool("browser");
        assert_eq!(lines.len(), 3);
        assert_eq!(lines[0]["kind"], "dom_text");
        assert_eq!(lines[0]["session"], "tab-1");
        assert_eq!(lines[0]["origin"], "https://example.com/a");
        assert_eq!(lines[0]["meta"]["title"], "Title");
        assert_eq!(lines[0]["text"], "hello page");
        assert_eq!(lines[1]["kind"], "nav");
        assert_eq!(lines[1]["origin"], "https://example.com/b");
        assert_eq!(lines[2]["kind"], "nav");
        assert_eq!(lines[2]["attention"]["dwell_ms"], 4000);
        assert_eq!(lines[2]["attention"]["scroll_pct"], 70);
        assert_eq!(lines[2]["attention"]["revisits"], 2);
    }

    #[test]
    fn browser_command_wrappers_respect_consent_gating() {
        let _env = crate::test_env_lock();
        let _dir = sandbox();
        dedupe().clear();
        // Allowlist mode with an empty allowlist → every wrapper fails closed.
        write_settings(r#"{"sources":{"browser":true},"browser":{"mode":"allowlist","allowlist":[]}}"#);
        assert!(!memory_capture_browser_text("tab-1".into(), "https://example.com/a".into(), "T".into(), "hello".into()));
        assert!(!memory_capture_browser_nav("tab-1".into(), "https://example.com/a".into(), "T".into()));
        assert!(!memory_capture_browser_attention("tab-1".into(), "https://example.com/a".into(), 1000, 10, 1));
        assert!(!std::fs::exists(spool_path("browser").unwrap()).unwrap_or(false));
        // Never-capture beats even an explicit allowlist entry.
        enable_browser_capture("allowlist", r#"["chase.com"]"#, "[]");
        assert!(!memory_capture_browser_text("tab-2".into(), "https://chase.com/x".into(), "T".into(), "hi".into()));
        // Source toggle off gates the wrappers too.
        write_settings(r#"{"sources":{"terminal":true},"browser":{"mode":"allowlist","allowlist":["example.com"]}}"#);
        assert!(!memory_capture_browser_nav("tab-1".into(), "https://example.com/a".into(), "T".into()));
    }
}
