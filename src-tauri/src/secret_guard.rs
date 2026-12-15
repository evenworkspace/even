//! Secrets stay behind Even.
//!
//! Helpers (agents Even starts in panes) must be able to USE the user's stored
//! credentials without ever holding them. Three things make that true:
//!
//! 1. **Nothing raw goes in.** A helper's prompt and briefing are scrubbed
//!    before they are written ([`scrub`]); its shell environment loses every
//!    secret Even inherited or stores ([`helper_env_strip`],
//!    [`helper_unset_prefix`]).
//! 2. **Even does the using.** The broker routes (`/secrets/request` makes an
//!    HTTP call with a stored key filled in by Even; `/secrets/login-fill`
//!    types a saved login into a browser tab; Even Connect tools call
//!    services) take a secret's NAME, never its value. A key is only ever sent
//!    to a host the user approved for it ([`host_verdict`]).
//! 3. **Nothing raw comes back out.** Every value Even released on an agent's
//!    behalf is "armed" ([`arm`]); armed values are cut from bridge responses
//!    (so `browser_eval` cannot read a filled password back), from flight
//!    recordings, and from terminal reads, alongside the pattern redactor
//!    shared with the Telegram and pager surfaces.
//!
//! What this does NOT claim: a helper runs as the user, so a process that sets
//! out to read the keychain or Even's own files is only stopped by the
//! permission checks on its tools (credential paths are always denied), not
//! by an OS sandbox.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;

use serde_json::Value;
use zeroize::Zeroizing;

/// Shortest value treated as a secret for exact-match scrubbing. Shorter ones
/// would shred ordinary text.
const MIN_SECRET_LEN: usize = 8;

/// What a scrubbed exact value is replaced with.
pub const MASK: &str = "[secret]";

fn armed() -> &'static Mutex<Vec<Zeroizing<String>>> {
    static A: std::sync::OnceLock<Mutex<Vec<Zeroizing<String>>>> = std::sync::OnceLock::new();
    A.get_or_init(|| Mutex::new(Vec::new()))
}

/// Remember a value Even released on an agent's behalf, so it is cut from
/// everything that flows back to agents and into logs. Memory only.
pub fn arm(value: &str) {
    let v = value.trim();
    if v.len() < MIN_SECRET_LEN {
        return;
    }
    let mut a = armed().lock().unwrap_or_else(|e| e.into_inner());
    if !a.iter().any(|x| x.as_str() == v) {
        a.push(Zeroizing::new(v.to_string()));
    }
}

/// Every secret value Even currently knows: armed values plus Connect secrets
/// read this session. Never touches the keychain (that could prompt or block).
fn known_values() -> Vec<String> {
    let mut v: Vec<String> = armed()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .map(|s| s.to_string())
        .collect();
    v.extend(crate::integrations::connect_vault::cached_values());
    v.retain(|s| s.len() >= MIN_SECRET_LEN);
    // Longest first, so a secret that contains another is cut whole.
    v.sort_by_key(|s| std::cmp::Reverse(s.len()));
    v.dedup();
    v
}

/// Replace every known secret value (raw and JSON-escaped) in `text`, and
/// any short secret (a CVC, a one-time code) Even released recently.
pub fn scrub_known(text: &str) -> String {
    scrub_texts(&scrub_short(&scrub_values(text, &known_values())))
}

// ---------------------------------------------------------------- saved details
//
// A name, email or address Even filled in is the user's own, and will turn up
// in ordinary text again, so it is cut only for a while after a fill.

fn text_armed() -> &'static Mutex<Vec<(Zeroizing<String>, std::time::Instant)>> {
    static S: std::sync::OnceLock<Mutex<Vec<(Zeroizing<String>, std::time::Instant)>>> = std::sync::OnceLock::new();
    S.get_or_init(|| Mutex::new(Vec::new()))
}

/// Cut `value` (4 characters or more, as a whole word or phrase) from
/// agent-bound text until `ttl` passes. Memory only.
pub fn arm_text(value: &str, ttl: std::time::Duration) {
    let v = value.trim();
    if v.chars().count() < 4 {
        return;
    }
    let now = std::time::Instant::now();
    let mut a = text_armed().lock().unwrap_or_else(|e| e.into_inner());
    a.retain(|(_, t)| *t > now);
    match a.iter_mut().find(|(x, _)| x.as_str() == v) {
        Some(e) => e.1 = e.1.max(now + ttl),
        None => a.push((Zeroizing::new(v.to_string()), now + ttl)),
    }
}

fn scrub_texts(text: &str) -> String {
    let mut live: Vec<String> = {
        let now = std::time::Instant::now();
        let mut a = text_armed().lock().unwrap_or_else(|e| e.into_inner());
        a.retain(|(_, t)| *t > now);
        a.iter().map(|(v, _)| v.to_string()).collect()
    };
    live.sort_by_key(|v| std::cmp::Reverse(v.len()));
    let mut out = text.to_string();
    for v in &live {
        out = cut_phrase(&out, v);
        // How the value reads inside a JSON reply.
        if let Ok(esc) = serde_json::to_string(v) {
            if esc[1..esc.len() - 1] != **v {
                out = cut_phrase(&out, &esc[1..esc.len() - 1]);
            }
        }
    }
    out
}

/// Replace `v` where it stands on its own ("Anna" but not "Annapolis").
fn cut_phrase(text: &str, v: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for (i, m) in text.match_indices(v) {
        let joined = |a: Option<char>, b: Option<char>| matches!((a, b), (Some(a), Some(b)) if a.is_alphanumeric() && b.is_alphanumeric());
        if joined(text[..i].chars().next_back(), m.chars().next()) || joined(m.chars().next_back(), text[i + m.len()..].chars().next()) {
            continue;
        }
        out.push_str(&text[last..i]);
        out.push_str(MASK);
        last = i + m.len();
    }
    out.push_str(&text[last..]);
    out
}

// ---------------------------------------------------------------- short secrets
//
// A card's CVC or a one-time code is too short for exact-match scrubbing
// everywhere (cutting every "123" would shred ordinary text forever). While
// one is live (filled into a page, shown in the Vault screen) it is cut as a
// standalone digit run from everything flowing back to agents; afterwards it
// is forgotten. The vault keeps the window short.

fn short_armed() -> &'static Mutex<Vec<(Zeroizing<String>, std::time::Instant)>> {
    static S: std::sync::OnceLock<Mutex<Vec<(Zeroizing<String>, std::time::Instant)>>> = std::sync::OnceLock::new();
    S.get_or_init(|| Mutex::new(Vec::new()))
}

/// Cut `digits` (3 to 8 digits) as a standalone number from agent-bound text
/// until `ttl` passes. Memory only.
pub fn arm_short(digits: &str, ttl: std::time::Duration) {
    let d = digits.trim();
    if !(3..=8).contains(&d.len()) || !d.bytes().all(|b| b.is_ascii_digit()) {
        return;
    }
    let until = std::time::Instant::now() + ttl;
    let mut a = short_armed().lock().unwrap_or_else(|e| e.into_inner());
    a.retain(|(_, t)| *t > std::time::Instant::now());
    match a.iter_mut().find(|(v, _)| v.as_str() == d) {
        Some(e) => e.1 = e.1.max(until),
        None => a.push((Zeroizing::new(d.to_string()), until)),
    }
}

fn scrub_short(text: &str) -> String {
    let live: Vec<String> = {
        let mut a = short_armed().lock().unwrap_or_else(|e| e.into_inner());
        let now = std::time::Instant::now();
        a.retain(|(_, t)| *t > now);
        a.iter().map(|(v, _)| v.to_string()).collect()
    };
    if live.is_empty() {
        return text.to_string();
    }
    replace_digit_runs(text, |run| live.iter().any(|v| v == run))
}

/// Replace each maximal ASCII digit run for which `hit` is true with [`MASK`].
fn replace_digit_runs(text: &str, hit: impl Fn(&str) -> bool) -> String {
    let b = text.as_bytes();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    let mut last = 0;
    while i < b.len() {
        if b[i].is_ascii_digit() {
            let start = i;
            while i < b.len() && b[i].is_ascii_digit() {
                i += 1;
            }
            if hit(&text[start..i]) {
                out.push_str(&text[last..start]);
                out.push_str(MASK);
                last = i;
            }
        } else {
            i += 1;
        }
    }
    out.push_str(&text[last..]);
    out
}

/// Cut anything shaped like a payment card number (13 to 19 digits, spaces
/// or dashes between groups allowed, passing the Luhn check) from `text`.
/// Used on what Even writes to prompts, recordings, Telegram, the pager and
/// the assistant's transcript, so a card typed into a chat is not kept.
pub fn redact_card_numbers(text: &str) -> String {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r"(?:\d[ -]?){12,18}\d").unwrap());
    re.replace_all(text, |c: &regex::Captures| {
        let m = &c[0];
        let digits: String = m.chars().filter(|ch| ch.is_ascii_digit()).collect();
        if crate::vault::model::luhn_ok(&digits) && (13..=19).contains(&digits.len()) {
            "[card number]".to_string()
        } else {
            m.to_string()
        }
    })
    .into_owned()
}

fn scrub_values(text: &str, values: &[String]) -> String {
    let mut out = text.to_string();
    for v in values {
        if out.contains(v.as_str()) {
            out = out.replace(v.as_str(), MASK);
        }
        if let Ok(esc) = serde_json::to_string(v) {
            let esc = &esc[1..esc.len() - 1];
            if esc != v && out.contains(esc) {
                out = out.replace(esc, MASK);
            }
        }
    }
    out
}

/// Known values first, then the credential-shape redactor (API key prefixes,
/// `NAME=value` assignments, connection strings, PEM blocks, JWTs).
pub fn scrub(text: &str) -> String {
    redact_card_numbers(&crate::telegram::redact_secrets(&scrub_known(text)))
}

/// [`scrub`] every string inside a JSON value.
pub fn scrub_json(v: &mut Value) {
    match v {
        Value::String(s) => *s = scrub(s),
        Value::Array(a) => a.iter_mut().for_each(scrub_json),
        Value::Object(o) => o.values_mut().for_each(scrub_json),
        _ => {}
    }
}

// ---------------------------------------------------------------- env

/// Engine credentials a helper's own CLI needs to run (it cannot start
/// without them), plus Even's own plumbing. Everything else secret-looking is
/// removed from a helper's environment.
const ENGINE_KEEP: &[&str] = &[
    "ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN", "CLAUDE_CODE_OAUTH_TOKEN",
    "OPENAI_API_KEY", "CODEX_API_KEY", "XAI_API_KEY", "GROK_API_KEY",
    "OPENROUTER_API_KEY", "OPENCODE_SERVER_PASSWORD",
    "EVEN_BROWSER_TOKEN", "EVEN_AGENT_TOKEN",
    // Not secrets, despite the words in their names.
    "SSH_AUTH_SOCK", "GPG_AGENT_INFO", "KEYTIMEOUT", "SECURITYSESSIONID",
];

/// The key one agent's CLI signs in with. Only that agent keeps it: a Claude
/// helper has no use for a Gemini key.
fn engine_keys(agent_id: &str) -> &'static [&'static str] {
    match agent_id {
        "gemini" => &["GEMINI_API_KEY", "GOOGLE_API_KEY"],
        "copilot" => &["COPILOT_GITHUB_TOKEN"],
        "kilo" => &["KILO_API_KEY"],
        "qwen" => &["DASHSCOPE_API_KEY", "BAILIAN_CODING_PLAN_API_KEY"],
        _ => &[],
    }
}

fn valid_env_name(n: &str) -> bool {
    !n.is_empty()
        && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !n.chars().next().unwrap_or('0').is_ascii_digit()
}

/// Env names that read like they hold a credential.
pub fn env_name_is_secret(name: &str) -> bool {
    let n = name.to_ascii_uppercase();
    if ENGINE_KEEP.contains(&n.as_str()) {
        return false;
    }
    // Whole words of the name (`GITHUB_TOKEN`, `GH_PAT`), word prefixes for
    // the unambiguous ones (`SECRETS`, `PASSWORDS`), and multi-word phrases.
    const WORDS: &[&str] = &["TOKEN", "PAT", "APIKEY", "PWD"];
    const PREFIXES: &[&str] = &["SECRET", "PASSWORD", "PASSWD", "CREDENTIAL"];
    const PHRASES: &[&str] = &["API_KEY", "ACCESS_KEY", "PRIVATE_KEY", "AUTH_KEY", "SESSION_KEY"];
    let parts: Vec<&str> = n.split('_').collect();
    parts.iter().any(|p| WORDS.contains(p) || PREFIXES.iter().any(|w| p.starts_with(w)))
        || PHRASES.iter().any(|w| n.contains(w))
        || n.ends_with("_KEY")
}

/// Secret names Even stores for Connect, in their env-var spelling. The
/// runtime reads `NAME` (main account) or `NAME__<ACCOUNT>`.
fn configured_env_names() -> BTreeSet<String> {
    crate::integrations::connect_vault::names()
        .into_iter()
        .map(|n| n.split("::").next().unwrap_or(&n).to_string())
        .filter(|n| valid_env_name(n))
        .collect()
}

/// Which variables of `env` a helper's shell must not inherit: anything that
/// reads like a credential, anything named like a stored Connect secret, and
/// anything whose value IS a known secret. `agent_id`'s own sign-in key stays.
pub fn helper_env_strip(agent_id: &str, env: impl Iterator<Item = (String, String)>) -> Vec<String> {
    let keep = engine_keys(agent_id);
    strip_with(env.filter(|(k, _)| !keep.contains(&k.as_str())), &configured_env_names(), &known_values())
}

fn strip_with(
    env: impl Iterator<Item = (String, String)>,
    configured: &BTreeSet<String>,
    values: &[String],
) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for (k, v) in env {
        if ENGINE_KEEP.contains(&k.as_str()) {
            continue;
        }
        let by_name = env_name_is_secret(&k)
            || configured.contains(&k)
            || configured.iter().any(|c| k.starts_with(&format!("{c}__")));
        let by_value = !v.is_empty() && values.iter().any(|s| s == &v);
        if by_name || by_value {
            out.push(k);
        }
    }
    out.sort();
    out.dedup();
    out
}

/// Most names an `unset` prefix carries; the launch line stays readable.
const MAX_UNSET: usize = 64;

/// A shell prefix (`unset A B 2>/dev/null; `) for a helper's launch line. The
/// pane's login shell re-reads the user's rc files, which can export secrets
/// again after Even stripped them from the inherited env; this removes those
/// names right before the agent starts. Names only, never values.
pub fn helper_unset_prefix(agent_id: &str) -> String {
    let mut names: BTreeSet<String> = configured_env_names();
    names.extend(helper_env_strip(agent_id, std::env::vars()));
    let names: Vec<String> = names.into_iter().filter(|n| valid_env_name(n)).take(MAX_UNSET).collect();
    if names.is_empty() {
        String::new()
    } else {
        format!("unset {} 2>/dev/null; ", names.join(" "))
    }
}

// ---------------------------------------------------------------- broker

/// `{{secret:NAME}}` placeholders in a brokered request.
pub fn placeholders(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(i) = rest.find("{{secret:") {
        let after = &rest[i + 9..];
        match after.find("}}") {
            Some(j) => {
                let name = after[..j].trim().to_string();
                if !name.is_empty() && !out.contains(&name) {
                    out.push(name);
                }
                rest = &after[j + 2..];
            }
            None => break,
        }
    }
    out
}

/// Fill placeholders with their values (Even-side only, never returned).
pub fn fill(text: &str, values: &BTreeMap<String, Zeroizing<String>>) -> String {
    let mut out = text.to_string();
    for (name, v) in values {
        out = out.replace(&format!("{{{{secret:{name}}}}}"), v.as_str());
    }
    out
}

fn hosts_file() -> Option<std::path::PathBuf> {
    crate::home_var().ok().map(|h| std::path::Path::new(&h).join(".even").join("secret-hosts.json"))
}

fn read_hosts() -> BTreeMap<String, BTreeSet<String>> {
    hosts_file()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

/// Lower-cased host of an http(s) URL. Rejects anything else (and userinfo,
/// which could disguise the real host).
pub fn url_host(url: &str) -> Option<String> {
    let rest = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"))?;
    let authority = rest.split(['/', '?', '#']).next()?;
    if authority.contains('@') || authority.is_empty() {
        return None;
    }
    let host = if authority.starts_with('[') {
        authority.split(']').next().map(|h| format!("{h}]"))?
    } else {
        authority.split(':').next()?.to_string()
    };
    Some(host.to_ascii_lowercase())
}

/// May `name` go to `host`? The allowed-hosts lists live inside the
/// encrypted Assistant Vault (vault::secret_host_verdict), so an agent with a
/// shell cannot widen a key's reach by editing a file.
pub fn host_verdict(name: &str, host: &str) -> crate::vault::policy::HostVerdict {
    crate::vault::secret_host_verdict(name, host)
}

/// Remember "always allow `name` with `host`".
pub fn approve_host(name: &str, host: &str) -> Result<(), String> {
    crate::vault::secret_host_allow(name, host)
}

/// The plain-JSON hosts file earlier builds kept, if it is still there. The
/// vault moves it inside itself once and deletes it.
pub(crate) fn legacy_hosts() -> Option<BTreeMap<String, BTreeSet<String>>> {
    let p = hosts_file()?;
    p.exists().then(read_hosts)
}

pub(crate) fn remove_legacy_hosts() {
    if let Some(p) = hosts_file() {
        let _ = std::fs::remove_file(p);
    }
}

/// Gate kind for "use this stored key with this host?". Like a scope gate it
/// is never auto-approved by bypass mode: sending a key somewhere new is a
/// widening, not a prompt.
pub const SECRET_GATE: &str = "secret";

/// Pending secret gates: gate id -> (secret name, host) to persist on "always".
fn pending() -> &'static Mutex<BTreeMap<String, (String, String)>> {
    static P: std::sync::OnceLock<Mutex<BTreeMap<String, (String, String)>>> = std::sync::OnceLock::new();
    P.get_or_init(|| Mutex::new(BTreeMap::new()))
}

/// Ask the user (blocking) whether `name` may be sent to `host`. Returns Ok on
/// approval; "always" is remembered.
pub(crate) fn ask_host(app: &tauri::AppHandle, run_id: &str, identity: &str, name: &str, host: &str) -> Result<(), String> {
    let gate_id = crate::gates::register(
        app,
        run_id,
        identity,
        "even_secret_request",
        &format!("Use {name} with {host}"),
        &format!("Wants Even to send your stored {name} to {host}. The agent never sees the key."),
        "",
        SECRET_GATE,
    );
    pending().lock().unwrap_or_else(|e| e.into_inner()).insert(gate_id.clone(), (name.into(), host.into()));
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(crate::gates::timeout_ms());
    let out = loop {
        let p = crate::gates::poll(app, &gate_id);
        if p.decided {
            break if p.approved { Ok(()) } else { Err(format!("Not allowed to use {name} with {host}: {}", p.reason)) };
        }
        if std::time::Instant::now() >= deadline {
            crate::gates::expire(app, &gate_id);
            break Err("No one answered the approval in time.".into());
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
    };
    pending().lock().unwrap_or_else(|e| e.into_inner()).remove(&gate_id);
    out
}

/// A secret gate was decided; persist "always".
pub(crate) fn on_secret_decided(gate_id: &str, approved: bool, always: bool) {
    let entry = pending().lock().unwrap_or_else(|e| e.into_inner()).get(gate_id).cloned();
    if let (Some((name, host)), true) = (entry, approved && always) {
        let _ = approve_host(&name, &host);
    }
}

/// Largest response body a brokered call returns to the agent.
const MAX_BODY: usize = 200_000;

/// Make an HTTP request on an agent's behalf with stored secrets filled in.
/// The values are armed first, so they are scrubbed from the response and
/// from anything else that flows back. `lookup` resolves a secret name.
pub(crate) fn brokered_request(
    method: &str,
    url: &str,
    headers: &BTreeMap<String, String>,
    body: Option<&str>,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<Value, String> {
    let mut names: Vec<String> = placeholders(url);
    for (k, v) in headers {
        names.extend(placeholders(k));
        names.extend(placeholders(v));
    }
    if let Some(b) = body {
        names.extend(placeholders(b));
    }
    names.sort();
    names.dedup();
    if names.is_empty() {
        return Err("no {{secret:NAME}} placeholder in the request; nothing for Even to fill".into());
    }
    let mut values: BTreeMap<String, Zeroizing<String>> = BTreeMap::new();
    for n in &names {
        let v = lookup(n).ok_or_else(|| format!("no stored secret named {n}"))?;
        arm(&v);
        values.insert(n.clone(), Zeroizing::new(v));
    }
    let real_url = Zeroizing::new(fill(url, &values));
    let method = method.trim().to_ascii_uppercase();
    let method = if method.is_empty() { "GET".to_string() } else { method };
    let agent = ureq::AgentBuilder::new().timeout(std::time::Duration::from_secs(30)).redirects(0).build();
    let mut req = agent.request(&method, &real_url);
    for (k, v) in headers {
        let k = fill(k, &values);
        let v = Zeroizing::new(fill(v, &values));
        req = req.set(&k, &v);
    }
    let resp = match body {
        Some(b) => req.send_string(&fill(b, &values)),
        None => req.call(),
    };
    let resp = match resp {
        Ok(r) => r,
        Err(ureq::Error::Status(_, r)) => r,
        Err(e) => return Err(scrub(&e.to_string())),
    };
    let status = resp.status();
    let content_type = resp.content_type().to_string();
    let mut text = String::new();
    use std::io::Read;
    let _ = resp.into_reader().take(MAX_BODY as u64).read_to_string(&mut text);
    let all: Vec<String> = values.values().map(|v| v.to_string()).collect();
    let text = scrub_values(&text, &all);
    Ok(serde_json::json!({
        "ok": true, "status": status, "contentType": content_type, "body": text,
        "truncated": text.len() >= MAX_BODY,
    }))
}

#[cfg(test)]
pub(crate) fn arm_for_test(v: &str) {
    arm(v);
}

#[cfg(test)]
mod tests {
    use super::*;

    const FAKE: &str = "zq8-fixture-Secret-Value-41x";

    #[test]
    fn short_secrets_are_cut_as_whole_numbers_while_live() {
        arm_short("7319", std::time::Duration::from_secs(60));
        let out = scrub_known("cvc=7319 total 17319 and 7319");
        assert_eq!(out, "cvc=[secret] total 17319 and [secret]");
        arm_short("12", std::time::Duration::from_secs(60)); // too short: ignored
        assert_eq!(scrub_known("12 items"), "12 items");
        arm_short("5550", std::time::Duration::from_millis(1));
        std::thread::sleep(std::time::Duration::from_millis(5));
        assert_eq!(scrub_known("code 5550"), "code 5550");
    }

    #[test]
    fn card_numbers_are_redacted_only_when_luhn_valid() {
        assert_eq!(redact_card_numbers("my card is 4242 4242 4242 4242 ok"), "my card is [card number] ok");
        assert_eq!(redact_card_numbers("4242-4242-4242-4242"), "[card number]");
        assert_eq!(redact_card_numbers("amex 378282246310005"), "amex [card number]");
        assert_eq!(redact_card_numbers("order 4242424242424241"), "order 4242424242424241");
        assert_eq!(redact_card_numbers("phone 0712 345 678"), "phone 0712 345 678");
        assert!(scrub("pay with 5555555555554444").contains("[card number]"));
    }

    #[test]
    fn known_values_are_cut_raw_and_json_escaped() {
        let vals = vec![FAKE.to_string(), "pa\"ss-word-77".to_string()];
        let s = scrub_values(&format!("key={FAKE} and \"pa\\\"ss-word-77\""), &vals);
        assert!(!s.contains(FAKE) && !s.contains("ss-word-77"), "{s}");
        assert_eq!(s.matches(MASK).count(), 2, "{s}");
    }

    #[test]
    fn armed_values_are_scrubbed_everywhere() {
        let v = "fixture-armed-Value-9931xyz";
        arm(v);
        assert_eq!(scrub(&format!("pw is {v}.")), format!("pw is {MASK}."));
        let mut j = serde_json::json!({ "a": [v, { "b": format!("x{v}y") }] });
        scrub_json(&mut j);
        assert!(!j.to_string().contains(v), "{j}");
        // Short values are never armed: they would shred ordinary text.
        arm("abc");
        assert_eq!(scrub("abc def"), "abc def");
    }

    #[test]
    fn pattern_redaction_still_applies() {
        let s = scrub("export STRIPE_KEY=sk_live_fixture0000000000000000 done");
        assert!(!s.contains("sk_live_fixture0000000000000000"), "{s}");
    }

    #[test]
    fn env_names_that_hold_credentials() {
        for n in ["GITHUB_TOKEN", "STRIPE_SECRET_KEY", "DB_PASSWORD", "OPENWEATHER_API_KEY", "AWS_ACCESS_KEY_ID", "GH_PAT"] {
            assert!(env_name_is_secret(n), "{n}");
        }
        for n in ["PATH", "HOME", "SSH_AUTH_SOCK", "ANTHROPIC_API_KEY", "EVEN_BROWSER_TOKEN", "TERM", "PATCH_LEVEL", "KEYTIMEOUT"] {
            assert!(!env_name_is_secret(n), "{n}");
        }
    }

    #[test]
    fn helper_env_drops_configured_secrets_by_name_and_value() {
        let configured: BTreeSet<String> = ["ACME_CRM_KEY".to_string(), "NOTION_TOKEN".to_string()].into();
        let env = vec![
            ("PATH".to_string(), "/usr/bin".to_string()),
            ("ACME_CRM_KEY".to_string(), "x".to_string()),
            ("NOTION_TOKEN__WORK".to_string(), "y".to_string()),
            ("INNOCENT_LOOKING".to_string(), FAKE.to_string()),
            ("ANTHROPIC_API_KEY".to_string(), "engine-needs-this".to_string()),
            ("GITHUB_TOKEN".to_string(), "z".to_string()),
        ];
        let strip = strip_with(env.into_iter(), &configured, &[FAKE.to_string()]);
        assert_eq!(strip, vec!["ACME_CRM_KEY", "GITHUB_TOKEN", "INNOCENT_LOOKING", "NOTION_TOKEN__WORK"]);
    }

    #[test]
    fn placeholders_parse_and_fill() {
        let t = "Bearer {{secret:ACME_KEY}} and {{secret: OTHER }} {{secret:ACME_KEY}}";
        assert_eq!(placeholders(t), vec!["ACME_KEY", "OTHER"]);
        let mut m = BTreeMap::new();
        m.insert("ACME_KEY".to_string(), Zeroizing::new("v1".to_string()));
        assert_eq!(fill("Bearer {{secret:ACME_KEY}}", &m), "Bearer v1");
    }

    #[test]
    fn url_host_rejects_disguises() {
        assert_eq!(url_host("https://api.example.com/v1?x=1").as_deref(), Some("api.example.com"));
        assert_eq!(url_host("http://LOCALHOST:8080/a").as_deref(), Some("localhost"));
        assert_eq!(url_host("https://api.example.com@evil.test/"), None);
        assert_eq!(url_host("ftp://x"), None);
        assert_eq!(url_host("https:///x"), None);
    }

    #[test]
    fn brokered_request_needs_a_placeholder_and_a_stored_secret() {
        let none = |_: &str| None;
        let e = brokered_request("GET", "https://api.example.com", &BTreeMap::new(), None, &none).unwrap_err();
        assert!(e.contains("placeholder"), "{e}");
        let e = brokered_request("GET", "https://api.example.com/?k={{secret:MISSING}}", &BTreeMap::new(), None, &none)
            .unwrap_err();
        assert!(e.contains("MISSING"), "{e}");
    }

    #[test]
    fn brokered_request_never_echoes_the_value() {
        // A local echo server returns the request line and headers verbatim:
        // the worst case, a service that reflects the key back.
        let server = tiny_http::Server::http("127.0.0.1:0").unwrap();
        let addr = server.server_addr().to_ip().unwrap();
        let t = std::thread::spawn(move || {
            if let Ok(req) = server.recv() {
                let mut echo = format!("{} {}\n", req.method(), req.url());
                for h in req.headers() {
                    echo.push_str(&format!("{}: {}\n", h.field, h.value));
                }
                let _ = req.respond(tiny_http::Response::from_string(echo));
            }
        });
        let secret = "fixture-Broker-Key-55aa77";
        let lookup = |n: &str| (n == "ACME_KEY").then(|| secret.to_string());
        let mut headers = BTreeMap::new();
        headers.insert("Authorization".to_string(), "Bearer {{secret:ACME_KEY}}".to_string());
        let url = format!("http://{addr}/v1/items?key={{{{secret:ACME_KEY}}}}");
        let out = brokered_request("GET", &url, &headers, None, &lookup).unwrap();
        t.join().unwrap();
        let body = out["body"].as_str().unwrap();
        assert!(body.contains("Bearer [secret]") && body.contains("key=[secret]"), "{body}");
        assert!(!out.to_string().contains(secret));
        // And it is armed: it no longer survives any scrub.
        assert!(!scrub(&format!("leak {secret}")).contains(secret));
    }

    #[test]
    fn filled_details_are_cut_as_whole_words_for_a_while() {
        let ttl = std::time::Duration::from_secs(60);
        arm_text("Zanzibarra", ttl);
        arm_text("42 Vaulted \"Lane\"", ttl);
        arm_text("KE", ttl);
        arm_text("qwxpired", std::time::Duration::ZERO);
        assert_eq!(scrub_known("Hi Zanzibarra, Zanzibarral"), "Hi [secret], Zanzibarral");
        assert_eq!(scrub_known(r#"{"a":"42 Vaulted \"Lane\""}"#), r#"{"a":"[secret]"}"#);
        assert_eq!(scrub_known("KE qwxpired"), "KE qwxpired", "too short, or over");
    }
}
