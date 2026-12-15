//! Assistant Vault: payment cards, one-time-code seeds and identities that
//! the assistant (and other agents) can USE without ever SEEING.
//!
//! It extends the secret broker (secret_guard.rs) rather than standing
//! beside it: saved logins stay in browser_import::passwords and API keys in
//! the Connect vault; this module adds the item kinds those lack and the
//! Vault screen that shows all of them.
//!
//! The rules (docs/assistant-vault.md has the full threat model):
//! - Agents get NAMES and public facts only (label, brand, last four,
//!   expiry, limits). Even itself fills values into a browser tab, frame by
//!   frame, inside a script world of its own (fill.rs and one engine per OS).
//! - Every card use needs the user's approval (desktop card, paired phone,
//!   Telegram; only the desktop for a payment provider Even does not know and
//!   for a guided fill), denied by default on timeout, unless the user set tight
//!   limits and turned "always ask" off. Limits are checked before asking.
//!   Bypass mode never approves a card.
//! - After a fill, filled fields are masked on screen, the values are armed
//!   for redaction in everything flowing back to agents, and page scripts
//!   from agents are refused on a tab whose top page holds card fields.
//! - Viewing or editing in the Vault screen needs the unlock of this OS
//!   (Touch ID, Windows Hello, ...). The data is one AES-256-GCM file whose
//!   key is in the OS key store (store.rs).
//! - Every list, fill, approval, denial and change goes to the audit ledger
//!   with label, last four, site and amount, never a number, CVC or code.

pub mod approvers;
#[cfg(feature = "vault-e2e")]
pub mod e2e;
pub mod fill;
pub mod grants;
pub mod guided;
pub mod model;
pub mod platform;
pub mod policy;
mod run_sites;
pub(crate) mod scripted;
pub mod store;
pub mod totp;

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter};
use zeroize::Zeroizing;

use crate::even_agents::audit::{note_vault, LedgerDecision};
use model::{Address, Card, Identity, Limits, SecretHosts, TotpItem, VaultData};
use policy::{Origin, UseVerdict};

/// Gate kind for a card use. Never auto-approved: not by bypass mode, not by
/// a session allowance, and "always" is ignored (gates.rs).
pub const CARD_GATE: &str = "card";
/// Gate kind for the user's other saved things: details on a site they were
/// not used on before ("Always" remembers the site), a code or password the
/// first time a run uses one on a site, and saving a two-step key.
pub const VAULT_GATE: &str = "vault";
/// Gate kind answered only in Even on this computer, once: a card into a
/// payment frame Even does not know, and an agent asking for a guided fill.
pub const DESK_GATE: &str = "card-desk";

/// How long a card approval waits before it counts as a "no".
fn approval_window() -> Duration {
    let ms = crate::dev_switch::get("EVEN_VAULT_APPROVAL_MS").and_then(|s| s.to_str()?.parse().ok()).unwrap_or(300_000u64);
    Duration::from_millis(ms.min(crate::gates::timeout_ms()))
}
/// How long a Touch ID unlock of the Vault screen lasts.
const UNLOCK_FOR: Duration = Duration::from_secs(120);
/// How long a filled or revealed CVC stays armed for redaction.
const CVC_ARMED: Duration = Duration::from_secs(30 * 60);
/// How long a filled one-time code stays armed for redaction.
const OTP_ARMED: Duration = Duration::from_secs(5 * 60);
/// How long filled details and short passwords stay armed. They are ordinary
/// words (the user's own name and email), so not for ever.
const DETAILS_ARMED: Duration = Duration::from_secs(30 * 60);

fn now_ms() -> i64 {
    crate::gates::now_ms()
}

fn rand_hex(n: usize) -> String {
    let mut b = vec![0u8; n];
    let _ = getrandom::getrandom(&mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn today() -> (u16, u8, String) {
    let t = time::OffsetDateTime::now_local().unwrap_or_else(|_| time::OffsetDateTime::now_utc());
    let (y, m) = (t.year() as u16, u8::from(t.month()));
    (y, m, format!("{y:04}-{m:02}"))
}

// ---------------------------------------------------------------- state

fn data() -> &'static Mutex<Option<VaultData>> {
    static D: std::sync::OnceLock<Mutex<Option<VaultData>>> = std::sync::OnceLock::new();
    D.get_or_init(|| Mutex::new(None))
}

/// Run `f` over the decrypted vault (loading it on first use). `save` writes
/// it back encrypted when `f` succeeds.
fn with_vault<T>(save: bool, f: impl FnOnce(&mut VaultData) -> Result<T, String>) -> Result<T, String> {
    let mut g = data().lock().unwrap_or_else(|e| e.into_inner());
    let keys = platform::store();
    let st = store::Store { keys: keys.as_ref(), dir: store::vault_dir() };
    if g.is_none() {
        let mut v = st.load()?;
        // Every stored card number is armed from the moment it is in memory:
        // if it ever shows up in text flowing back to an agent, it is cut.
        for c in &v.cards {
            for n in model::number_variants(&c.number) {
                crate::secret_guard::arm(&n);
            }
        }
        if v.restored {
            note_vault("even", "restore", "vault", None, None, Some("the vault file is older than the last one Even saved; cards wait until their limits are saved again"), LedgerDecision::Denied, now_ms());
            st.save(&mut v)?;
        }
        *g = Some(v);
    }
    let v = g.as_mut().ok_or("vault unavailable")?;
    let out = f(v)?;
    if save {
        for c in &v.cards {
            for n in model::number_variants(&c.number) {
                crate::secret_guard::arm(&n);
            }
        }
        st.save(v)?;
    }
    Ok(out)
}

fn unlocked_until() -> &'static Mutex<Option<Instant>> {
    static U: std::sync::OnceLock<Mutex<Option<Instant>>> = std::sync::OnceLock::new();
    U.get_or_init(|| Mutex::new(None))
}

fn require_unlocked() -> Result<(), String> {
    match *unlocked_until().lock().unwrap_or_else(|e| e.into_inner()) {
        Some(t) if t > Instant::now() => Ok(()),
        _ => Err(format!("locked: confirm with {} first", platform::unlocker().method().label())),
    }
}

/// Tabs whose page holds values Even filled. `blocks_eval`: agent page scripts
/// and screenshots are refused until the page changes (or `until` passes).
#[derive(Clone, Debug)]
struct Hot {
    doc: String,
    blocks_eval: bool,
    until: Option<Instant>,
}

fn hot() -> &'static Mutex<HashMap<String, Vec<Hot>>> {
    static H: std::sync::OnceLock<Mutex<HashMap<String, Vec<Hot>>>> = std::sync::OnceLock::new();
    H.get_or_init(|| Mutex::new(HashMap::new()))
}

fn mark_hot(label: &str, doc: &str, blocks_eval: bool, until: Option<Instant>) {
    let mut h = hot().lock().unwrap_or_else(|e| e.into_inner());
    let list = h.entry(label.to_string()).or_default();
    list.retain(|x| x.until.is_none_or(|t| t > Instant::now()));
    match list.iter_mut().find(|x| x.doc == doc) {
        Some(x) => {
            x.blocks_eval |= blocks_eval;
            x.until = match (x.until, until) {
                (None, _) | (_, None) => None,
                (Some(a), Some(b)) => Some(a.max(b)),
            };
        }
        None => list.push(Hot { doc: doc.into(), blocks_eval, until }),
    }
}

fn hot_docs(label: &str) -> Vec<Hot> {
    let mut h = hot().lock().unwrap_or_else(|e| e.into_inner());
    let Some(list) = h.get_mut(label) else { return Vec::new() };
    list.retain(|x| x.until.is_none_or(|t| t > Instant::now()));
    list.clone()
}

/// Tabs that held something Even filled, at any time. Going back or forward in
/// one can bring a filled page back with its old values in a NEW document that
/// no lock knows. So there, a page reached that way is locked as well, until
/// it is reloaded or another page is opened. Kept until the tab closes: the
/// page may stay in the tab's history that long.
fn held() -> &'static Mutex<std::collections::HashSet<String>> {
    static H: std::sync::OnceLock<Mutex<std::collections::HashSet<String>>> = std::sync::OnceLock::new();
    H.get_or_init(Default::default)
}

fn has_held(label: &str) -> bool {
    held().lock().unwrap_or_else(|e| e.into_inner()).contains(label)
}

/// Forget a closed tab.
pub fn forget_tab(label: &str) {
    held().lock().unwrap_or_else(|e| e.into_inner()).remove(label);
    hot().lock().unwrap_or_else(|e| e.into_inner()).remove(label);
    scripted::forget(label);
}

/// A run ended: its answers to "allow for this run" end with it.
pub(crate) fn forget_run(run: &str) {
    run_sites::global().forget_run(run);
}

/// The lock every fill takes BEFORE a value goes into the page. Dropping it
/// without `keep` means nothing was put there, so the tab goes back to how it
/// was.
struct TabLock {
    label: String,
    doc: String,
    was_locked: bool,
    kept: bool,
}

impl TabLock {
    /// Lock `doc` in `label`, then refuse if an agent script could see a fill.
    /// In that order: a script asking to run now either finds the lock or is
    /// already on record.
    fn take(app: &AppHandle, label: &str, doc: &str, top: &Origin, targets: &[Origin]) -> Result<TabLock, String> {
        let was_locked = hot_docs(label).iter().any(|h| h.doc == doc && h.blocks_eval);
        mark_hot(label, doc, true, None);
        let lock = TabLock { label: label.into(), doc: doc.into(), was_locked, kept: false };
        scripted::check(app, label, top, targets)?;
        Ok(lock)
    }
    fn keep(mut self) {
        self.kept = true;
        held().lock().unwrap_or_else(|e| e.into_inner()).insert(self.label.clone());
    }
}

impl Drop for TabLock {
    fn drop(&mut self) {
        if self.kept || self.was_locked {
            return;
        }
        if let Some(list) = hot().lock().unwrap_or_else(|e| e.into_inner()).get_mut(&self.label) {
            list.retain(|h| h.doc != self.doc);
        }
    }
}

fn origins(frames: &[&policy::Frame]) -> Vec<Origin> {
    frames.iter().filter_map(|f| Origin::parse(&f.origin)).collect()
}

/// What a fill asks a frame to do, and how the frames answered.
#[derive(Default)]
struct Filled {
    kinds: Vec<String>,
    /// Card kinds a frame has that are still empty.
    empty: Vec<String>,
    /// A frame did not answer, or saw a value it did not keep: it may hold it.
    unsure: bool,
}

impl Filled {
    fn add(&mut self, r: Result<fill::FrameFill, String>) {
        match r {
            Ok(f) => {
                for k in f.filled {
                    if !self.kinds.contains(&k) {
                        self.kinds.push(k);
                    }
                }
                for k in f.empty {
                    if !self.empty.contains(&k) {
                        self.empty.push(k);
                    }
                }
                self.unsure |= f.tried;
            }
            Err(e) => {
                self.unsure |= !fill::never_ran(&e);
                eprintln!("[vault] a frame did not take the fill: {e}");
            }
        }
    }
    /// Nothing can be in the page.
    fn untouched(&self) -> bool {
        !self.unsure && self.kinds.is_empty()
    }
}

/// The plan for one frame: "never" lists kinds by document (policy.rs).
fn plan_for(plan: &Value, doc: &str) -> Value {
    let mut p = plan.clone();
    if plan["never"].is_object() {
        p["never"] = plan["never"].get(doc).cloned().unwrap_or(json!([]));
    }
    p
}

fn fill_frames(app: &AppHandle, label: &str, frames: &[&policy::Frame], plan: &Value) -> Filled {
    let mut out = Filled::default();
    for f in frames {
        out.add(fill::fill_frame(app, label, &f.doc, &f.origin, &plan_for(plan, &f.doc)));
    }
    out
}

/// Is the tab locked? A locked entry (`blocks_eval`) holds until the top page
/// changes (`now` is the page showing). A tab that ever held a fill (`held`)
/// is also locked on a page the browser went back or forward to. Fails
/// closed: when Even cannot tell which page is showing, such a tab is locked.
fn locked_for(docs: &[Hot], held: bool, now: Option<&fill::Page>) -> bool {
    match now {
        None => held || docs.iter().any(|h| h.blocks_eval),
        Some(p) => (held && p.returned) || docs.iter().any(|h| h.blocks_eval && h.doc == p.doc),
    }
}

/// After any fill the tab is locked until its page changes: no agent page
/// scripts, screenshots, uploads, drags or clever selectors (input.rs), no
/// recorded tool detail. Clicking, typing and reading the URL and title still
/// work, so the agent can press Pay or Sign in.
pub fn tab_locked(app: &AppHandle, label: &str) -> bool {
    if guided::busy(label) {
        return true;
    }
    let (docs, held) = (hot_docs(label), has_held(label));
    if !held && !docs.iter().any(|h| h.blocks_eval) {
        return false;
    }
    locked_for(&docs, held, fill::main_page(app, label).as_ref())
}

const LOCKED_MSG: &str = "This tab is locked because Even filled something from the Vault into it. Until another page opens \
                          or this one is reloaded (browser_reload, which clears the form), page scripts, screenshots, uploads and \
                          drags are blocked. browser_click, browser_type, browser_press_key and browser_info still work, \
                          with simple selectors (#id, .class, button, input[name=email]) or x/y";

/// Why input.rs refuses something on a locked tab.
pub(crate) fn locked_refusal(what: &str) -> String {
    format!("{what}. {LOCKED_MSG}")
}

/// Bridge `/eval`: refuse agent page scripts on a locked tab.
pub fn eval_block(app: &AppHandle, label: &str) -> Option<String> {
    tab_locked(app, label).then(|| LOCKED_MSG.to_string())
}

/// Bridge `/screenshot`: a locked tab is never captured for an agent. Other
/// tabs Even filled (details, older codes) get their masks re-applied first,
/// and the screenshot is withheld when that fails.
pub fn screenshot_guard(app: &AppHandle, label: &str) -> Result<(), String> {
    if hot_docs(label).is_empty() && !has_held(label) && !guided::busy(label) {
        return Ok(());
    }
    if tab_locked(app, label) {
        return Err(format!("screenshot withheld: {LOCKED_MSG}"));
    }
    fill::remask(app, label).map_err(|e| format!("screenshot withheld: Even could not mask the filled card fields ({e})"))
}

// ---------------------------------------------------------------- unlock

/// Ask the user to prove it is them (platform.rs picks Touch ID, Windows
/// Hello, polkit or the Even passphrase).
fn verify_user(app: Option<&AppHandle>, reason: &str, passphrase: Option<&str>) -> Result<bool, String> {
    platform::unlocker().verify(app, reason, passphrase)
}

#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
const VERIFIER_PLAIN: &[u8] = b"even-vault-unlock-check-value-v1";

/// Linux fallback when the key sits in the Secret Service but polkit is not
/// there to ask: an Even passphrase checked against an argon2id-wrapped value
/// inside the vault. The first call sets it.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn verify_vault_passphrase(passphrase: Option<&str>) -> Result<bool, String> {
    let pass = passphrase.filter(|p| !p.is_empty()).ok_or("enter your Even passphrase")?;
    with_vault(true, |v| match &v.unlock_verifier {
        Some(w) => match store::unwrap_key(w, pass) {
            Ok(k) => Ok(k.as_slice() == VERIFIER_PLAIN),
            Err(e) if e == "wrong passphrase" => Ok(false),
            Err(e) => Err(e),
        },
        None => {
            v.unlock_verifier = Some(store::wrap_key(VERIFIER_PLAIN, pass, store::KDF_DEFAULT)?);
            Ok(true)
        }
    })
}

// ---------------------------------------------------------------- approvals

fn wait_gate(app: &AppHandle, gate_id: &str, window: Duration) -> (bool, &'static str, String) {
    let deadline = Instant::now() + window;
    loop {
        let p = crate::gates::poll(app, gate_id);
        if p.decided {
            return if p.approved { (true, "approve", p.reason) } else { (false, if p.expired { "expire" } else { "deny" }, p.reason) };
        }
        if Instant::now() >= deadline {
            crate::gates::expire(app, gate_id);
            return (false, "expire", "No one answered in time".into());
        }
        std::thread::sleep(Duration::from_millis(250));
    }
}

fn pending_identity_gates() -> &'static Mutex<HashMap<String, (String, String)>> {
    static P: std::sync::OnceLock<Mutex<HashMap<String, (String, String)>>> = std::sync::OnceLock::new();
    P.get_or_init(|| Mutex::new(HashMap::new()))
}

/// gates.rs: an identity gate was decided; "always" remembers the site.
pub(crate) fn on_vault_gate_decided(gate_id: &str, approved: bool, always: bool) {
    let entry = pending_identity_gates().lock().unwrap_or_else(|e| e.into_inner()).get(gate_id).cloned();
    if let (Some((id, site)), true) = (entry, approved && always) {
        let _ = with_vault(true, |v| {
            let site = policy::site_to_save(&site)?;
            if let Some(i) = v.identities.iter_mut().find(|i| i.id == id) {
                if !i.sites.contains(&site) {
                    i.sites.push(site.clone());
                }
            }
            Ok(())
        });
        note_vault("user", "limits", &format!("identity {id}"), Some(&site), None, Some("always allowed on this site"), LedgerDecision::Allowed, now_ms());
    }
}

/// Card gates answered with "Allow 15 min" (scope session), by gate id.
fn session_card_gates() -> &'static Mutex<std::collections::HashSet<String>> {
    static P: std::sync::OnceLock<Mutex<std::collections::HashSet<String>>> = std::sync::OnceLock::new();
    P.get_or_init(|| Mutex::new(std::collections::HashSet::new()))
}

/// gates.rs: a card gate was decided. `session` = the user picked
/// "Allow 15 min", so card_fill issues a short multi-use grant.
pub(crate) fn on_card_gate_decided(gate_id: &str, approved: bool, session: bool) {
    if approved && session {
        session_card_gates().lock().unwrap_or_else(|e| e.into_inner()).insert(gate_id.to_string());
    }
}

fn audit_grant(action: &str, g: &grants::Grant, detail: &str) {
    let cap = model::format_amount(g.cap, &g.currency);
    note_vault(&g.actor, action, &g.item_label, Some(&g.site), Some(&cap), Some(detail), LedgerDecision::Allowed, now_ms());
}

/// Drop expired grants (auditing each) and return the rest.
fn live_grants() -> Vec<grants::Grant> {
    let mut g = grants::global().lock().unwrap_or_else(|e| e.into_inner());
    for x in g.prune(now_ms()) {
        audit_grant("expire", &x, &format!("{} uses left unused", x.uses_left));
    }
    g.active()
}

fn revoke_card_grants(item_id: &str, why: &str) {
    for x in grants::global().lock().unwrap_or_else(|e| e.into_inner()).revoke_item(item_id) {
        audit_grant("revoke", &x, why);
    }
}

#[tauri::command]
pub fn vault_grants() -> Vec<grants::Grant> {
    live_grants()
}

/// Revoke a grant. No unlock needed: taking power away is always allowed.
#[tauri::command]
pub fn vault_grant_revoke(app: AppHandle, id: String) -> bool {
    let gone = grants::global().lock().unwrap_or_else(|e| e.into_inner()).revoke(&id);
    if let Some(g) = &gone {
        audit_grant("revoke", g, "revoked in the Vault screen");
        let _ = app.emit("vault-changed", ());
    }
    gone.is_some()
}

// ---------------------------------------------------------------- API keys the keychain refused

/// connect_vault fallback: keep a key inside the encrypted vault.
pub fn api_key_put(name: &str, value: &str) -> Result<(), String> {
    with_vault(true, |v| {
        v.api_keys.retain(|k| k.name != name);
        v.api_keys.push(model::ApiKeyItem { name: name.into(), value: value.into() });
        Ok(())
    })?;
    crate::secret_guard::arm(value);
    note_vault("user", "add", &format!("API key {name}"), None, None, Some("keychain refused it; kept in the encrypted vault"), LedgerDecision::Allowed, now_ms());
    Ok(())
}

pub fn api_key_get(name: &str) -> Option<String> {
    if !store::vault_file_exists() {
        return None;
    }
    with_vault(false, |v| Ok(v.api_keys.iter().find(|k| k.name == name).map(|k| k.value.clone()))).ok().flatten()
}

pub fn api_key_delete(name: &str) -> Result<(), String> {
    if !store::vault_file_exists() {
        return Ok(());
    }
    with_vault(true, |v| {
        v.api_keys.retain(|k| k.name != name);
        Ok(())
    })
}

/// Names only, and only from a vault already open in memory, so listing
/// connectors never triggers a keychain prompt.
pub fn api_key_names() -> Vec<String> {
    data().lock().unwrap_or_else(|e| e.into_inner()).as_ref().map(|v| v.api_keys.iter().map(|k| k.name.clone()).collect()).unwrap_or_default()
}

// ---------------------------------------------------------------- API key hosts

/// The allowed-hosts lists, after moving a legacy plain file inside the vault.
fn secret_hosts_now() -> Result<std::collections::BTreeMap<String, SecretHosts>, String> {
    if let Some(legacy) = crate::secret_guard::legacy_hosts() {
        with_vault(true, |v| {
            for (name, hosts) in legacy {
                let e = v.secret_hosts.entry(name).or_default();
                for h in hosts {
                    if !e.hosts.contains(&h) {
                        e.hosts.push(h);
                    }
                }
            }
            Ok(())
        })?;
        crate::secret_guard::remove_legacy_hosts();
        note_vault("user", "hosts", "API keys", None, None, Some("moved the allowed hosts into the vault"), LedgerDecision::Allowed, now_ms());
    }
    with_vault(false, |v| Ok(v.secret_hosts.clone()))
}

/// May the stored key `name` be sent to `host`? A locked or unreadable vault
/// means "ask", never "allowed".
pub fn secret_host_verdict(name: &str, host: &str) -> policy::HostVerdict {
    match secret_hosts_now() {
        Ok(all) => policy::secret_host_verdict(all.get(name), name, host),
        Err(_) => policy::HostVerdict::Ask,
    }
}

/// "Always" on a key gate: add the host to that key's list.
pub fn secret_host_allow(name: &str, host: &str) -> Result<(), String> {
    let host = policy::clean_secret_host(host).ok_or("not a host name")?;
    with_vault(true, |v| {
        let e = v.secret_hosts.entry(name.to_string()).or_default();
        if !e.hosts.contains(&host) {
            e.hosts.push(host.clone());
        }
        Ok(())
    })?;
    note_vault("user", "hosts", name, Some(&host), None, Some("always allowed from an approval"), LedgerDecision::Allowed, now_ms());
    Ok(())
}

/// Set where one API key may go (Keys tab). Needs unlock.
#[tauri::command]
pub async fn vault_secret_hosts_set(app: AppHandle, name: String, hosts: Vec<String>, strict: bool) -> Result<SecretHosts, String> {
    crate::offmain::run(move || {
        require_unlocked()?;
        if !crate::integrations::connect_vault::names().contains(&name) {
            return Err("no stored key with that name".into());
        }
        let mut clean: Vec<String> = Vec::new();
        for h in hosts.iter().map(|h| h.trim()).filter(|h| !h.is_empty()) {
            let c = policy::clean_secret_host(h).ok_or_else(|| format!("{h} is not a host name (like api.example.com or *.example.com)"))?;
            if !clean.contains(&c) {
                clean.push(c);
            }
        }
        if clean.len() > 50 {
            return Err("up to 50 hosts per key".into());
        }
        let entry = SecretHosts { hosts: clean, strict };
        let saved = entry.clone();
        with_vault(true, |v| {
            if saved.hosts.is_empty() && !saved.strict {
                v.secret_hosts.remove(&name);
            } else {
                v.secret_hosts.insert(name.clone(), saved.clone());
            }
            Ok(())
        })?;
        let detail = format!("hosts: {}; strict: {}", if entry.hosts.is_empty() { "none".into() } else { entry.hosts.join(" ") }, entry.strict);
        note_vault("user", "hosts", &name, None, None, Some(&detail), LedgerDecision::Allowed, now_ms());
        let _ = app.emit("vault-changed", ());
        Ok(entry)
    })
    .await?
}

/// A key name the user may add by hand: SCREAMING_SNAKE, 2-64 characters.
fn valid_key_name(name: &str) -> bool {
    let b = name.as_bytes();
    (2..=64).contains(&b.len())
        && b[0].is_ascii_uppercase()
        && b.iter().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || *c == b'_')
}

/// Add (or replace) an API key by hand from the Keys tab, with where it may
/// go. Needs unlock. The value goes to the keychain (or the encrypted vault)
/// through Even Connect's store, so agents can use it only by name.
#[tauri::command]
pub async fn vault_api_key_add(
    app: AppHandle,
    name: String,
    value: String,
    hosts: Vec<String>,
    strict: bool,
) -> Result<(), String> {
    crate::offmain::run(move || {
        require_unlocked()?;
        let name = name.trim().to_string();
        if !valid_key_name(&name) {
            return Err("Use a name like MY_SERVICE_KEY: capital letters, digits and _, 2 to 64 characters.".into());
        }
        let value = value.trim().to_string();
        if value.is_empty() || value.len() > 16 * 1024 {
            return Err("The key is empty or too long.".into());
        }
        let mut clean: Vec<String> = Vec::new();
        for h in hosts.iter().map(|h| h.trim()).filter(|h| !h.is_empty()) {
            let c = policy::clean_secret_host(h).ok_or_else(|| format!("{h} is not a host name (like api.example.com or *.example.com)"))?;
            if !clean.contains(&c) {
                clean.push(c);
            }
        }
        if clean.len() > 50 {
            return Err("up to 50 hosts per key".into());
        }
        crate::integrations::connect_vault::set(&name, &value)?;
        let entry = SecretHosts { hosts: clean, strict };
        with_vault(true, |v| {
            if entry.hosts.is_empty() && !entry.strict {
                v.secret_hosts.remove(&name);
            } else {
                v.secret_hosts.insert(name.clone(), entry.clone());
            }
            Ok(())
        })?;
        let detail = format!("added by hand; hosts: {}; strict: {}", if entry.hosts.is_empty() { "none".into() } else { entry.hosts.join(" ") }, entry.strict);
        note_vault("user", "key-add", &name, None, None, Some(&detail), LedgerDecision::Allowed, now_ms());
        let _ = app.emit("vault-changed", ());
        Ok(())
    })
    .await?
}

/// Remove an API key from the Keys tab. Needs unlock.
#[tauri::command]
pub async fn vault_api_key_remove(app: AppHandle, name: String) -> Result<(), String> {
    crate::offmain::run(move || {
        require_unlocked()?;
        if !crate::integrations::connect_vault::names().contains(&name) {
            return Err("no stored key with that name".into());
        }
        crate::integrations::connect_vault::delete(&name)?;
        let _ = with_vault(true, |v| {
            v.secret_hosts.remove(&name);
            Ok(())
        });
        note_vault("user", "key-remove", &name, None, None, None, LedgerDecision::Allowed, now_ms());
        let _ = app.emit("vault-changed", ());
        Ok(())
    })
    .await?
}

// ---------------------------------------------------------------- agent: list

fn card_item(c: &Card) -> String {
    format!("{} ({} {})", c.label, model::brand_label(c.brand()), c.last4())
}

pub fn agent_card_list(actor: &str) -> Result<Value, String> {
    let cards = with_vault(false, |v| Ok(v.cards.iter().map(|c| c.view()).collect::<Vec<_>>()))?;
    note_vault(actor, "list", &format!("{} cards", cards.len()), None, None, None, LedgerDecision::Allowed, now_ms());
    Ok(json!({ "ok": true, "cards": cards }))
}

pub fn agent_item_list(actor: &str) -> Result<Value, String> {
    let (t, i) = with_vault(false, |v| {
        Ok((
            v.totp.iter().map(|t| t.view()).collect::<Vec<_>>(),
            v.identities.iter().map(|i| i.view()).collect::<Vec<_>>(),
        ))
    })?;
    note_vault(actor, "list", &format!("{} codes, {} identities", t.len(), i.len()), None, None, None, LedgerDecision::Allowed, now_ms());
    Ok(json!({ "ok": true, "totp": t, "identities": i }))
}

// ---------------------------------------------------------------- agent: card fill

/// Who is asking, as the bridge resolved it.
pub struct Asker {
    /// Ledger actor ("agent:ea", "agent:helper:<run>").
    pub actor: String,
    /// Name shown in prompts, from Even's own records, never from the request.
    pub name: String,
    pub run_id: String,
    /// Which run this is, from its token (run_tokens.rs). Never shown.
    pub run_key: String,
}

fn fill_lock() -> &'static Mutex<()> {
    static L: std::sync::OnceLock<Mutex<()>> = std::sync::OnceLock::new();
    L.get_or_init(|| Mutex::new(()))
}

fn result(filled: bool, fields: Vec<String>, reason: &str) -> Value {
    json!({ "ok": true, "filled": filled, "fields": fields, "reason": reason })
}

/// [`result`] for a card, with what is still empty on the page.
fn card_result(filled: bool, fields: Vec<String>, empty: &[String], reason: &str) -> Value {
    let mut r = result(filled, fields, reason);
    r["empty"] = json!(empty);
    r
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardFillReq {
    pub card_id: String,
    pub amount: Value,
    pub currency: String,
    pub merchant: String,
    /// The user clicks each box themselves (guided.rs).
    #[serde(default)]
    pub guided: bool,
}

/// A checked card request.
struct CardAsk {
    card: Card,
    amount: u64,
    cur: String,
    merchant: String,
}

impl CardAsk {
    fn read(req: &CardFillReq) -> Result<CardAsk, String> {
        let cur = model::norm_currency(&req.currency).ok_or("currency must be a 3-letter ISO code like USD")?;
        let amount_s = match &req.amount {
            Value::Number(n) => n.to_string(),
            Value::String(s) => s.clone(),
            _ => return Err("amount must be a number like 49.99".into()),
        };
        let amount = model::parse_amount(&amount_s, &cur).ok_or("amount must be a plain number like 49.99, or 0 when the site only checks the card")?;
        let merchant = policy::clean_merchant(&req.merchant);
        if merchant.is_empty() {
            return Err("say who is being paid (merchant)".into());
        }
        let card = with_vault(false, |v| {
            v.cards.iter().find(|c| c.id == req.card_id).cloned().ok_or_else(|| "no card with that id; even_card_list shows the cards".to_string())
        })?;
        Ok(CardAsk { card, amount, cur, merchant })
    }
    fn amount_txt(&self) -> String {
        model::format_amount(self.amount, &self.cur)
    }
}

/// Count one use before any page gets the card. Reads the limits again: they
/// may have changed while the user was deciding.
fn count_use(ask: &CardAsk, host: &str, month: &str, today: (u16, u8)) -> Result<(), String> {
    with_vault(true, |v| {
        let c = v.cards.iter_mut().find(|c| c.id == ask.card.id).ok_or("that card is gone")?;
        policy::check_use(c, ask.amount, &ask.cur, host, month, today)?;
        record_use(c, ask.amount, month);
        Ok(())
    })
}

/// Every frame answered and none took anything: not a use after all.
fn uncount_use(ask: &CardAsk, month: &str) {
    let _ = with_vault(true, |v| {
        if let Some(c) = v.cards.iter_mut().find(|c| c.id == ask.card.id) {
            c.usage = undo_use(c, &ask.card.usage, ask.amount, month);
        }
        Ok(())
    });
}

/// Arm BEFORE the card reaches a page: anything echoed back is cut.
fn arm_card(card: &Card) {
    for n in model::number_variants(&card.number) {
        crate::secret_guard::arm(&n);
    }
    crate::secret_guard::arm_short(&card.cvc, CVC_ARMED);
}

fn card_values(card: &Card) -> Value {
    json!({
        "number": card.number, "csc": card.cvc, "expMonth": format!("{:02}", card.exp_month), "expYear": format!("{:04}", card.exp_year), "name": card.name,
        "postal": card.billing.postal, "address1": card.billing.line1, "address2": card.billing.line2,
        "city": card.billing.city, "region": card.billing.region, "country": card.billing.country,
    })
}

/// Look for a card form. A checkout often builds it a moment after it opens.
fn find_card_form(app: &AppHandle, label: &str, allowed: &[String]) -> Result<(Origin, Vec<policy::Frame>, Result<policy::CardPlan, String>), String> {
    let mut left = 5;
    loop {
        let frames = fill::scan(app, label, "card")?;
        let main = frames.iter().find(|f| f.main).ok_or("Even could not read this page")?;
        let top = Origin::parse(&main.origin).ok_or("this page has no web origin")?;
        let plan = policy::plan_or_ask(&top, &frames, allowed);
        left -= 1;
        if plan.is_ok() || !top.secure() || left == 0 {
            return Ok((top, frames, plan));
        }
        std::thread::sleep(Duration::from_millis(400));
    }
}

fn record_use(c: &mut Card, amount: u64, month: &str) {
    if c.usage.month != month {
        c.usage.month = month.to_string();
        c.usage.spent = 0;
    }
    c.usage.spent = c.usage.spent.saturating_add(amount);
    if c.limits.one_time {
        c.usage.used = true;
    }
}

/// When the user last said yes to this card on this site, since Even started.
/// A card whose limits need no question is asked about again when an agent ran
/// a script there after that.
fn yes_times() -> &'static Mutex<HashMap<(String, String), i64>> {
    static Y: std::sync::OnceLock<Mutex<HashMap<(String, String), i64>>> = std::sync::OnceLock::new();
    Y.get_or_init(Default::default)
}

fn said_yes(card: &str, host: &str, now: i64) {
    yes_times().lock().unwrap_or_else(|e| e.into_inner()).insert((card.into(), host.into()), now);
}

fn last_yes(card: &str, host: &str) -> i64 {
    yes_times().lock().unwrap_or_else(|e| e.into_inner()).get(&(card.into(), host.into())).copied().unwrap_or(0)
}

/// The usage after taking back one use no page received. `before` is how the
/// card looked when the fill began.
fn undo_use(c: &Card, before: &model::Usage, amount: u64, month: &str) -> model::Usage {
    let mut u = c.usage.clone();
    if u.month == month {
        u.spent = u.spent.saturating_sub(amount);
    }
    u.used = before.used;
    u
}

pub fn card_fill(app: &AppHandle, who: &Asker, label: &str, req: CardFillReq) -> Result<Value, String> {
    let _turn = fill_lock().try_lock().map_err(|_| "another vault fill is in progress (waiting for approval?); try again after it finishes")?;
    let ask = CardAsk::read(&req)?;
    let CardAsk { card, amount, cur, merchant } = &ask;
    let amount = *amount;
    let amount_txt = ask.amount_txt();
    let item = card_item(card);
    let refuse = |why: &str, site: Option<&str>| -> Result<Value, String> {
        note_vault(&who.actor, "refuse", &item, site, Some(&amount_txt), Some(why), LedgerDecision::Denied, now_ms());
        Ok(result(false, vec![], why))
    };

    // 1. What is on the page, by origin.
    let (top, frames, plan) = find_card_form(app, label, &card.limits.allowed_sites)?;
    let main = frames.iter().find(|f| f.main).ok_or("Even could not read this page")?;
    let site = top.display();
    let plan = match plan {
        Ok(p) => p,
        Err(e) => return refuse(&format!("{e}. {TRY_GUIDED}"), Some(&site)),
    };
    // 2. The user's limits.
    let (y, m, month) = today();
    let verdict = match policy::check_use(card, amount, cur, &top.host, &month, (y, m)) {
        Ok(v) => v,
        Err(e) => return refuse(&e, Some(&site)),
    };
    let targets = |f: &[policy::Frame], p: &policy::CardPlan| -> Vec<Origin> {
        origins(&f.iter().filter(|f| p.frames.iter().any(|(d, _)| *d == f.doc)).collect::<Vec<_>>())
    };
    // An agent script on this page could read the card: say so before asking.
    if let Err(e) = scripted::check(app, label, &top, &targets(&frames, &plan)) {
        return refuse(&e, Some(&site));
    }
    // 3. Approval. A payment frame Even does not know is asked about every
    //    time, at this computer, whatever was allowed before.
    let unknown = plan.unknown.is_some();
    let page_amounts = policy::page_amounts(&main.totals, cur);
    let nonce = rand_hex(4);
    let want = grants::Want { actor: &who.actor, item_id: &card.id, site: &top.host, currency: cur, amount };
    let _ = live_grants();
    // An agent's script on any of these sites ends what was allowed before it:
    // a page or its stored data may not be what the user said yes to.
    let sites: Vec<String> = std::iter::once(&top).chain(&targets(&frames, &plan)).map(|o| o.site()).collect();
    let scripted_since = |at: i64| sites.iter().any(|s| scripted::site_scripted_since(s, at));
    let by_limits = verdict == UseVerdict::PreApproved && !unknown && !scripted_since(last_yes(&card.id, &top.host));
    let held = if by_limits || unknown { None } else { grants::global().lock().unwrap_or_else(|e| e.into_inner()).take(&want, now_ms(), scripted_since) };
    if let Some(g) = held {
        // An "Allow 15 min" grant for this agent, card, site and amount.
        audit_grant("grant-use", &g, &format!("{merchant}; {amount_txt}; {} uses left", g.uses_left));
    } else if !by_limits {
        let (command, mut description) = policy::approval_text(&who.name, card, amount, cur, merchant, &top, &plan, &page_amounts, &nonce);
        if scripted_since(0) {
            description.push_str(SCRIPTED_NOTE);
        }
        let gate = crate::gates::register(app, &who.run_id, &who.name, "even_card_fill", &command, &description, "", if unknown { DESK_GATE } else { CARD_GATE });
        let (ok, action, reason) = wait_gate(app, &gate, approval_window());
        let session = session_card_gates().lock().unwrap_or_else(|e| e.into_inner()).remove(&gate);
        let place = plan.unknown.as_ref().map(|o| format!("; unknown payment frame {}", o.host)).unwrap_or_default();
        note_vault(&who.actor, action, &item, Some(&site), Some(&amount_txt), Some(&format!("{merchant}{place}; {reason}")), if ok { LedgerDecision::Allowed } else { LedgerDecision::Denied }, now_ms());
        if !ok {
            let why = if action == "expire" { "the user did not approve in time (denied by default)" } else { "the user denied this payment" };
            return Ok(result(false, vec![], why));
        }
        said_yes(&card.id, &top.host, now_ms());
        if !unknown {
            // The approval becomes a grant bound to this agent, card, site,
            // currency and amount: one use, or 15 minutes and a few uses.
            let now = now_ms();
            let (uses, ttl, what) = if session { (grants::SESSION_USES, grants::SESSION_TTL_MS, "15 minutes") } else { (1, 60_000, "one use") };
            let g = grants::Grant {
                id: rand_hex(6),
                actor: who.actor.clone(),
                agent: who.name.clone(),
                item_id: card.id.clone(),
                item_label: item.clone(),
                site: top.host.clone(),
                currency: cur.clone(),
                cap: amount,
                uses_left: uses,
                expires_ms: now + ttl,
                created_ms: now,
            };
            let mut all = grants::global().lock().unwrap_or_else(|e| e.into_inner());
            all.issue(g.clone());
            audit_grant("grant", &g, &format!("{what}, up to {uses} uses of at most {amount_txt} each"));
            if let Some(used) = all.take(&want, now, |_| false) {
                drop(all);
                audit_grant("grant-use", &used, &format!("{merchant}; {amount_txt}; {} uses left", used.uses_left));
            }
        }
    } else {
        note_vault(&who.actor, "approve", &item, Some(&site), Some(&amount_txt), Some("inside the card's limits (always ask is off)"), LedgerDecision::Allowed, now_ms());
    }
    // 4. The approval covers exactly the page that was shown: re-read it and
    //    refuse if the top page or the card frames changed meanwhile.
    let first_doc = main.doc.as_str();
    let reread = || -> Result<(String, Vec<policy::Frame>, policy::CardPlan), String> {
        let frames = fill::scan(app, label, "card")?;
        let main = frames.iter().find(|f| f.main).ok_or("the page went away")?;
        if main.doc != first_doc || Origin::parse(&main.origin).as_ref() != Some(&top) {
            return Err("the page changed while waiting for approval; ask again".into());
        }
        let now = policy::plan_or_ask(&top, &frames, &card.limits.allowed_sites)?;
        if let Some(why) = policy::new_card_place(&plan, &now) {
            return Err(why.into());
        }
        Ok((main.doc.clone(), frames, now))
    };
    let (doc, frames2, plan2) = match reread() {
        Ok(x) => x,
        Err(e) => return refuse(&e, Some(&site)),
    };
    // 5. Lock the tab, whichever frame takes the card, then count the use,
    //    then fill. A page that stalls has the card, so it has used it.
    let lock = match TabLock::take(app, label, &doc, &top, &targets(&frames2, &plan2)) {
        Ok(l) => l,
        Err(e) => return refuse(&e, Some(&site)),
    };
    if let Err(e) = count_use(&ask, &top.host, &month, (y, m)) {
        return refuse(&e, Some(&site));
    }
    arm_card(card);
    let plan_v = |p: &policy::CardPlan, skip: &[String]| {
        json!({ "mode": "card", "values": card_values(card), "secret": ["number", "csc"], "skip": skip, "never": p.never.iter().cloned().collect::<HashMap<_, _>>() })
    };
    let into: Vec<&policy::Frame> = frames2.iter().filter(|f| plan2.frames.iter().any(|(d, _)| *d == f.doc)).collect();
    let mut done = fill_frames(app, label, &into, &plan_v(&plan2, &[]));
    let ok = done.kinds.iter().any(|k| k == "number");
    // 6. A second look, for a form whose other fields come up in new frames
    //    once the number is in. Only in places the user already approved.
    if ok {
        for _ in 0..4 {
            if policy::still_empty(&plan2, &done.kinds, &[]).is_empty() && done.kinds.iter().any(|k| k == "csc") {
                break;
            }
            std::thread::sleep(Duration::from_millis(350));
            let Ok((_, frames3, plan3)) = reread() else { break };
            let new: Vec<&policy::Frame> = frames3
                .iter()
                .filter(|f| plan3.frames.iter().any(|(d, _)| *d == f.doc) && f.kinds.iter().any(|k| policy::CARD_KINDS.contains(&k.as_str()) && !done.kinds.contains(k)))
                .filter(|f| !into.iter().any(|i| i.doc == f.doc && i.kinds == f.kinds))
                .collect();
            if new.is_empty() || scripted::check(app, label, &top, &origins(&new)).is_err() {
                continue;
            }
            let more = fill_frames(app, label, &new, &plan_v(&plan3, &done.kinds));
            done.unsure |= more.unsure;
            done.empty.extend(more.empty);
            done.kinds.extend(more.kinds);
        }
    }
    if done.untouched() {
        uncount_use(&ask, &month);
    } else {
        lock.keep();
    }
    let empty = policy::still_empty(&plan2, &done.kinds, &done.empty);
    let reason = if ok {
        fill_reason(&done.kinds, &empty)
    } else if done.unsure {
        "the page did not confirm the card number; it may have it, so this counts as a use".to_string()
    } else {
        "the card number field did not take the value".to_string()
    };
    note_vault(&who.actor, "fill", &item, Some(&site), Some(&amount_txt), Some(&done.kinds.join(",")), if ok { LedgerDecision::Allowed } else { LedgerDecision::Error }, now_ms());
    let _ = app.emit("vault-changed", ());
    Ok(card_result(ok, done.kinds, &empty, &reason))
}

/// What an agent can do when Even sees no form.
const TRY_GUIDED: &str = "If the user can see a card form, call even_card_fill with guided: true: the user clicks each box and Even fills it";

/// What went in, what is still empty, and what to do about it.
fn fill_reason(filled: &[String], empty: &[String]) -> String {
    if empty.is_empty() {
        return "filled; check the total on the page, then click Pay".into();
    }
    let mut s = format!("filled: {}. Still empty: {}.", policy::kind_names(filled), policy::kind_names(empty));
    if empty.iter().any(|k| k.starts_with("exp")) {
        s.push_str(" You can set the expiry yourself: even_card_list shows it.");
    }
    if empty.iter().any(|k| k == "csc") {
        s.push_str(" Ask the user to type the security code; you never get it.");
    }
    s.push_str(" Then check the total and click Pay");
    s
}

// ---------------------------------------------------------------- agent: TOTP fill

pub fn totp_fill(app: &AppHandle, who: &Asker, label: &str, item_id: &str) -> Result<Value, String> {
    let _turn = fill_lock().try_lock().map_err(|_| "another vault fill is in progress; try again shortly")?;
    let item = with_vault(false, |v| v.totp.iter().find(|t| t.id == item_id).cloned().ok_or_else(|| "no code with that id; even_vault_list shows them".to_string()))?;
    let name = format!("{} code", item.label);
    let frames = fill::scan(app, label, "totp")?;
    let main = frames.iter().find(|f| f.main).ok_or("Even could not read this page")?;
    let top = Origin::parse(&main.origin).ok_or("this page has no web origin")?;
    let site = top.display();
    let refuse = |why: &str| -> Result<Value, String> {
        note_vault(&who.actor, "refuse", &name, Some(&site), None, Some(why), LedgerDecision::Denied, now_ms());
        Ok(result(false, vec![], why))
    };
    if !top.secure() {
        return refuse("one-time codes are only filled on https pages");
    }
    if item.sites.is_empty() {
        return refuse("this code has no site set; ask the user to add the site in the Vault");
    }
    if !policy::host_in(&top.host, &item.sites) {
        return refuse(&format!("this code is for {}, not {}", item.sites.join(", "), top.host));
    }
    let Some(target) = code_frame(&top, &frames) else { return refuse("no one-time code field on this page") };
    if let Err(e) = scripted::check(app, label, &top, &origins(&[target])) {
        return refuse(&e);
    }
    // The first code for this run on this site needs the user.
    let command = format!("Fill a one-time code\nSite: {site}\nCode: {}", policy::clean_line(&item.label, 60));
    let description = format!(
        "{} asks Even to fill your one-time code for {}. The site sees the code; {} does not. Allowing this covers {} until this run ends.{}",
        who.name, top.site(), who.name, top.site(), scripted_note(&top)
    );
    if let Err(why) = allow_for_run(app, who, "even_totp_fill", &name, &top, "", &command, &description) {
        return Ok(result(false, vec![], why));
    }
    // Near the end of a period, wait for the next code so it does not expire
    // in flight.
    let secs = || std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let period = item.period.max(1) as u64;
    if period - secs() % period < 4 {
        std::thread::sleep(Duration::from_secs(period - secs() % period));
    }
    // Time has passed: look at the page again.
    let frames2 = fill::scan(app, label, "totp")?;
    let main2 = frames2.iter().find(|f| f.main).ok_or("the page went away")?;
    if main2.doc != main.doc || main2.origin != main.origin {
        return refuse("the page changed in the meantime; ask again");
    }
    let Some(target) = code_frame(&top, &frames2) else { return refuse("no one-time code field on this page") };
    let lock = match TabLock::take(app, label, &main2.doc, &top, &origins(&[target])) {
        Ok(l) => l,
        Err(e) => return refuse(&e),
    };
    let code = Zeroizing::new(totp::code(&item.secret, secs(), item.period, item.digits, &item.algorithm));
    crate::secret_guard::arm_short(&code, OTP_ARMED);
    let plan = json!({ "mode": "totp", "values": { "otp": code.as_str() }, "secret": ["otp"] });
    let Filled { kinds: filled, unsure, .. } = fill_frames(app, label, &[target], &plan);
    let ok = !filled.is_empty();
    if ok || unsure {
        lock.keep();
    }
    note_vault(&who.actor, "fill", &name, Some(&site), None, None, if ok { LedgerDecision::Allowed } else { LedgerDecision::Error }, now_ms());
    Ok(result(ok, filled, if ok { "filled; submit the form" } else { "the code field did not take the value" }))
}

/// The frame a code goes into: the page itself, else a frame of the same
/// site. Never a third-party frame.
fn code_frame<'a>(top: &Origin, frames: &'a [policy::Frame]) -> Option<&'a policy::Frame> {
    frames
        .iter()
        .filter(|f| f.kinds.iter().any(|k| k == "otp"))
        .filter(|f| f.main || (Origin::parse(&f.origin).is_some_and(|o| policy::same_site(top, &o)) && policy::frame_trust(top, f, &[]).is_ok()))
        .min_by_key(|f| !f.main)
}

const SCRIPTED_NOTE: &str = " NOTE: an agent ran its own scripts on this site since Even started. If you did not expect that, say no.";

/// A line for the prompt when an agent's scripts ran on this site earlier: a
/// reload clears the page, not what a script stored there (scripted.rs).
fn scripted_note(top: &Origin) -> &'static str {
    if scripted::site_scripted_since(&top.site(), 0) { SCRIPTED_NOTE } else { "" }
}

/// Codes and saved passwords: ask the user the first time a run wants one on
/// a site, then allow that site for the rest of the run (run_sites.rs).
#[allow(clippy::too_many_arguments)]
fn allow_for_run(
    app: &AppHandle,
    who: &Asker,
    tool: &str,
    item: &str,
    top: &Origin,
    account: &str,
    command: &str,
    description: &str,
) -> Result<(), &'static str> {
    let (site, shown) = (top.site(), top.display());
    if run_sites::global().allowed(&who.run_key, &site, account, |at| scripted::site_scripted_since(&site, at)) {
        note_vault(&who.actor, "approve", item, Some(&shown), None, Some("already allowed for this run"), LedgerDecision::Allowed, now_ms());
        return Ok(());
    }
    let gate = crate::gates::register(app, &who.run_id, &who.name, tool, command, description, "", VAULT_GATE);
    let (ok, action, reason) = wait_gate(app, &gate, approval_window());
    note_vault(&who.actor, action, item, Some(&shown), None, Some(&reason), if ok { LedgerDecision::Allowed } else { LedgerDecision::Denied }, now_ms());
    if !ok {
        return Err(if action == "expire" { "the user did not answer in time (denied by default)" } else { "the user said no" });
    }
    run_sites::global().allow(&who.run_key, &site, account, now_ms());
    Ok(())
}

// ---------------------------------------------------------------- saved logins

/// What a login form asks for, once its tab has been checked.
fn login_kinds(frames: &[policy::Frame]) -> Option<(&policy::Frame, bool)> {
    let main = frames.iter().find(|f| f.main)?;
    let has = |k: &str| main.kinds.iter().any(|x| x == k);
    (has("password") || has("username")).then(|| (main, has("password")))
}

/// Put a saved login into the page's own form. The password goes only into a
/// visible password field, only on https (or this computer), and only after
/// the tab is locked. Never into a frame.
fn put_login(app: &AppHandle, label: &str, top: &Origin, frame: &policy::Frame, with_password: bool, username: &str, password: &str) -> Result<Vec<String>, String> {
    if !with_password {
        // A page that asks for the name first. Nothing secret goes in.
        let plan = json!({ "mode": "login", "values": { "username": username } });
        return Ok(fill_frames(app, label, &[frame], &plan).kinds);
    }
    let lock = TabLock::take(app, label, &frame.doc, top, std::slice::from_ref(top))?;
    crate::secret_guard::arm(password);
    crate::secret_guard::arm_text(password, DETAILS_ARMED);
    let plan = json!({ "mode": "login", "values": { "username": username, "password": password }, "secret": ["password"] });
    let out = fill_frames(app, label, &[frame], &plan);
    if out.unsure || out.kinds.iter().any(|k| k == "password") {
        lock.keep();
    }
    Ok(out.kinds)
}

/// The page in `label`, if a saved login may go there.
fn login_page(app: &AppHandle, label: &str) -> Result<(Origin, Vec<policy::Frame>), String> {
    fill::ready()?;
    let frames = fill::scan(app, label, "login")?;
    let main = frames.iter().find(|f| f.main).ok_or("Even could not read this page")?;
    let top = Origin::parse(&main.origin).ok_or("open the site's login page in that tab first")?;
    if !top.secure() {
        return Err(format!("{} is not a secure (https) page; Even only fills passwords on https", top.display()));
    }
    Ok((top, frames))
}

/// Bridge `/secrets/login-fill`: an agent signs in with a saved login.
pub fn login_fill(app: &AppHandle, who: &Asker, label: &str, username: Option<&str>) -> Result<Value, String> {
    use crate::browser_import::passwords;
    let _turn = fill_lock().try_lock().map_err(|_| "another vault fill is in progress; try again shortly")?;
    let (top, frames) = login_page(app, label)?;
    let site = top.display();
    let accounts = passwords::accounts(&top.host);
    let username = pick_account(&accounts, username, &top.host)?;
    let name = format!("login {username} @ {}", top.host);
    let refuse = |why: &str| -> Result<Value, String> {
        note_vault(&who.actor, "refuse", &name, Some(&site), None, Some(why), LedgerDecision::Denied, now_ms());
        Err(why.to_string())
    };
    if login_kinds(&frames).is_none() {
        return refuse("no login form on this page");
    }
    if let Err(e) = scripted::check(app, label, &top, std::slice::from_ref(&top)) {
        return refuse(&e);
    }
    let command = format!("Sign in with a saved password\nSite: {site}\nAccount: {}", policy::clean_line(&username, 100));
    let description = format!(
        "{} asks Even to fill your saved password for {}. The site sees it; {} does not. Allowing this covers this account on {} until this run ends.{}",
        who.name, top.site(), who.name, top.site(), scripted_note(&top)
    );
    if let Err(why) = allow_for_run(app, who, "even_login_fill", &name, &top, &username, &command, &description) {
        return Err(why.to_string());
    }
    let (top2, frames2) = login_page(app, label)?;
    let doc = |f: &[policy::Frame]| f.iter().find(|f| f.main).map(|f| f.doc.clone());
    if top2 != top || doc(&frames2) != doc(&frames) {
        return refuse("the page changed while waiting for approval; ask again");
    }
    let Some((main, with_password)) = login_kinds(&frames2) else { return refuse("no login form on this page") };
    let Some(pw) = passwords::secret(&top.host, &username).map(Zeroizing::new) else { return refuse("no saved password for that account") };
    let filled = match put_login(app, label, &top, main, with_password, &username, &pw) {
        Ok(f) => f,
        Err(e) => return refuse(&e),
    };
    let ok = !filled.is_empty();
    note_vault(&who.actor, "fill", &name, Some(&site), None, Some(&filled.join(",")), if ok { LedgerDecision::Allowed } else { LedgerDecision::Error }, now_ms());
    Ok(json!({ "ok": true, "filled": ok, "fields": filled, "site": top.host, "username": username }))
}

/// The saved account an agent meant. Account names are already public to it.
fn pick_account(accounts: &[String], wanted: Option<&str>, host: &str) -> Result<String, String> {
    match wanted.filter(|u| !u.is_empty()) {
        Some(u) if accounts.iter().any(|a| a == u) => Ok(u.to_string()),
        Some(u) => Err(format!("no saved login for {u} on {host}")),
        None => match accounts {
            [one] => Ok(one.clone()),
            [] => Err(format!("no saved login for {host}")),
            many => Err(format!("{} saved logins for {host}; pass username (one of: {})", many.len(), many.join(", "))),
        },
    }
}

/// The key button in Even's own toolbar: the user's click is the approval, the
/// rest of the rules are the same.
pub fn user_login_fill(app: &AppHandle, label: &str, username: &str) -> Result<bool, String> {
    let (top, frames) = login_page(app, label)?;
    let (main, with_password) = login_kinds(&frames).ok_or("There is no login form on this page.")?;
    let pw = Zeroizing::new(crate::browser_import::passwords::secret(&top.host, username).ok_or("no saved password for that account")?);
    if scripted::check(app, label, &top, std::slice::from_ref(&top)).is_err() {
        return Err("An agent ran its own scripts on this page, and they could read your password. Reload the page, then try again.".into());
    }
    let filled = put_login(app, label, &top, main, with_password, username, &pw)?;
    note_vault("user", "fill", &format!("login {username} @ {}", top.host), Some(&top.display()), None, Some(&filled.join(",")), LedgerDecision::Allowed, now_ms());
    Ok(!filled.is_empty())
}

// ---------------------------------------------------------------- agent: save a two-step key

/// How long after the user's own message an agent may still save a
/// two-step key for the flow it started.
const USER_FLOW_WINDOW: Duration = Duration::from_secs(30 * 60);

fn user_messages() -> &'static Mutex<HashMap<String, (Instant, bool)>> {
    static U: std::sync::OnceLock<Mutex<HashMap<String, (Instant, bool)>>> = std::sync::OnceLock::new();
    U.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Did this message, typed by the user, ask for two-step / authenticator
/// setup? Only the user's own words count (chat.rs skips routines and
/// agent-to-agent turns).
pub fn user_started_two_step(text: &str) -> bool {
    let t = text.to_lowercase();
    [
        "2fa", "two-step", "two step", "2-step", "two-factor", "two factor", "authenticator", "totp", "mfa",
        "one-time code", "setup key", "verification code app",
    ]
    .iter()
    .any(|k| t.contains(k))
}

/// chat.rs: the user sent `text` to agent `install_id`. Remembers whether it
/// started a two-step setup; any later user message replaces it.
pub fn note_user_message(install_id: &str, text: &str) {
    user_messages().lock().unwrap_or_else(|e| e.into_inner()).insert(install_id.to_string(), (Instant::now(), user_started_two_step(text)));
}

fn user_flow_ok(actor: &str) -> Result<(), String> {
    let id = actor.strip_prefix("agent:").ok_or("only an agent chat the user is talking to can save a two-step key")?;
    match user_messages().lock().unwrap_or_else(|e| e.into_inner()).get(id) {
        Some((at, true)) if at.elapsed() < USER_FLOW_WINDOW => Ok(()),
        _ => Err("the user did not ask for two-step setup in their latest message; ask them to say so first (for example: \"set up 2FA on github.com\")".into()),
    }
}

/// even_totp_save: an agent saves a two-step setup key it was shown during a
/// flow the user started. The user approves on a card; the seed is armed for
/// redaction at once and never returned; only Even generates codes.
pub fn totp_save(app: &AppHandle, who: &Asker, setup: &str, label: &str, site: &str) -> Result<Value, String> {
    let setup = Zeroizing::new(setup.trim().to_string());
    let refuse = |why: &str| -> Result<Value, String> {
        note_vault(&who.actor, "refuse", &format!("{label} code"), Some(site), None, Some(why), LedgerDecision::Denied, now_ms());
        Ok(json!({ "ok": false, "saved": false, "reason": why }))
    };
    // Arm first: whatever happens, the key is cut from text going back.
    crate::secret_guard::arm(&setup);
    if let Some(i) = setup.to_ascii_lowercase().find("secret=") {
        let v: String = setup[i + 7..].split('&').next().unwrap_or("").to_string();
        crate::secret_guard::arm(&v);
    }
    if let Err(e) = user_flow_ok(&who.actor) {
        return refuse(&e);
    }
    let parsed = match totp::parse(&setup) {
        Ok(p) => p,
        Err(e) => return refuse(&e),
    };
    let site_n = match policy::site_to_save(site) {
        Ok(s) if s.is_empty() => return refuse("say which site this code is for (e.g. github.com)"),
        Ok(s) => s,
        Err(e) => return refuse(&e),
    };
    let shown = match policy::clean_line(label, 60) {
        l if l.is_empty() => site_n.clone(),
        l => l,
    };
    let gate = crate::gates::register(
        app,
        &who.run_id,
        &who.name,
        "even_totp_save",
        &format!("Save a two-step setup key\nSite: {site_n}\nName, the agent says: {shown}"),
        &format!("{} asks to save the two-step setup key for {site_n} in your Vault. It has already seen this key while setting it up. From now on Even makes the codes and does not show the key to agents.", who.name),
        "",
        VAULT_GATE,
    );
    let (ok, action, reason) = wait_gate(app, &gate, approval_window());
    note_vault(&who.actor, action, &format!("{shown} code"), Some(&site_n), None, Some(&reason), if ok { LedgerDecision::Allowed } else { LedgerDecision::Denied }, now_ms());
    if !ok {
        return Ok(json!({ "ok": false, "saved": false, "reason": "the user did not approve saving this code" }));
    }
    let view = add_totp(parsed, shown, vec![site_n])?;
    let _ = app.emit("vault-changed", ());
    Ok(json!({ "ok": true, "saved": true, "item": view }))
}

// ---------------------------------------------------------------- agent: identity fill

pub fn identity_fill(app: &AppHandle, who: &Asker, label: &str, identity_id: &str) -> Result<Value, String> {
    let _turn = fill_lock().try_lock().map_err(|_| "another vault fill is in progress; try again shortly")?;
    let ident = with_vault(false, |v| v.identities.iter().find(|i| i.id == identity_id).cloned().ok_or_else(|| "no identity with that id; even_vault_list shows them".to_string()))?;
    let name = format!("identity {}", ident.label);
    let frames = fill::scan(app, label, "identity")?;
    let main = frames.iter().find(|f| f.main).ok_or("Even could not read this page")?;
    let top = Origin::parse(&main.origin).ok_or("this page has no web origin")?;
    let site = top.display();
    if !top.secure() {
        note_vault(&who.actor, "refuse", &name, Some(&site), None, Some("not https"), LedgerDecision::Denied, now_ms());
        return Ok(result(false, vec![], "details are only filled on https pages"));
    }
    let refuse = |why: &str| -> Result<Value, String> {
        note_vault(&who.actor, "refuse", &name, Some(&site), None, Some(why), LedgerDecision::Denied, now_ms());
        Ok(result(false, vec![], why))
    };
    let targets = details_frames(&top, &frames);
    if targets.is_empty() {
        return Ok(result(false, vec![], "no name, email, phone or address fields on this page"));
    }
    if let Err(e) = scripted::check(app, label, &top, &origins(&targets)) {
        return refuse(&e);
    }
    let site_key = top.site();
    if !policy::host_in(&top.host, &ident.sites) {
        let fields: Vec<String> = ident.present_fields();
        let command = format!("Fill your saved details\nSite: {site}\nDetails: {} ({})", policy::clean_line(&ident.label, 60), fields.join(", "));
        let description = format!(
            "{} asks Even to fill these details into {}. The site sees them; {} does not. \"Always\" allows these details on {} from now on.{}",
            who.name, site, who.name, site_key, scripted_note(&top)
        );
        let gate = crate::gates::register(app, &who.run_id, &who.name, "even_identity_fill", &command, &description, "", VAULT_GATE);
        pending_identity_gates().lock().unwrap_or_else(|e| e.into_inner()).insert(gate.clone(), (ident.id.clone(), site_key.clone()));
        let (ok, action, reason) = wait_gate(app, &gate, approval_window());
        pending_identity_gates().lock().unwrap_or_else(|e| e.into_inner()).remove(&gate);
        note_vault(&who.actor, action, &name, Some(&site), None, Some(&reason), if ok { LedgerDecision::Allowed } else { LedgerDecision::Denied }, now_ms());
        if !ok {
            return Ok(result(false, vec![], if action == "expire" { "the user did not answer in time" } else { "the user said no" }));
        }
    }
    let frames2 = fill::scan(app, label, "identity")?;
    let main2 = frames2.iter().find(|f| f.main).ok_or("the page went away")?;
    if main2.doc != main.doc || main2.origin != main.origin {
        return refuse("the page changed while waiting for approval; ask again");
    }
    let targets = details_frames(&top, &frames2);
    if targets.is_empty() {
        return refuse("no name, email, phone or address fields on this page");
    }
    let lock = match TabLock::take(app, label, &main2.doc, &top, &origins(&targets)) {
        Ok(l) => l,
        Err(e) => return refuse(&e),
    };
    arm_details(&ident);
    let a = &ident.address;
    let plan = json!({
        "mode": "identity",
        "values": {
            "givenName": ident.given_name, "familyName": ident.family_name, "email": ident.email, "phone": ident.phone,
            "address1": a.line1, "address2": a.line2, "city": a.city, "region": a.region, "postal": a.postal, "country": a.country,
        },
        "secret": [],
    });
    let Filled { kinds: filled, unsure, .. } = fill_frames(app, label, &targets, &plan);
    let ok = !filled.is_empty();
    if ok || unsure {
        lock.keep();
    }
    note_vault(&who.actor, "fill", &name, Some(&site), None, Some(&filled.join(",")), if ok { LedgerDecision::Allowed } else { LedgerDecision::Error }, now_ms());
    Ok(result(ok, filled, if ok { "filled; the tab is locked until its page changes" } else { "the fields did not take the values" }))
}

const DETAIL_KINDS: &[&str] = &["givenName", "familyName", "fullName", "email", "phone", "address1", "address2", "city", "region", "postal", "country"];

fn details_frames<'a>(top: &Origin, frames: &'a [policy::Frame]) -> Vec<&'a policy::Frame> {
    frames
        .iter()
        .filter(|f| f.kinds.iter().any(|k| DETAIL_KINDS.contains(&k.as_str())))
        .filter(|f| f.main || (Origin::parse(&f.origin).is_some_and(|o| policy::same_site(top, &o)) && policy::frame_trust(top, f, &[]).is_ok()))
        .collect()
}

/// Cut filled details from what goes back to agents, for a while. The country
/// is left out: it is an ordinary word and says little.
fn arm_details(i: &Identity) {
    let a = &i.address;
    let full = format!("{} {}", i.given_name.trim(), i.family_name.trim());
    let digits = model::digits_of(&i.phone);
    for v in [&full, &i.given_name, &i.family_name, &i.email, &i.phone, &digits, &a.line1, &a.line2, &a.city, &a.region, &a.postal] {
        crate::secret_guard::arm_text(v, DETAILS_ARMED);
    }
}

// ---------------------------------------------------------------- bridge

/// Bridge routes under /vault/. `label` resolves the target tab.
pub fn route(app: &AppHandle, path: &str, body: &str, who: &Asker, label: impl FnOnce() -> Result<String, String>) -> Result<String, String> {
    let v: Value = serde_json::from_str(if body.trim().is_empty() { "{}" } else { body }).map_err(|_| "bad json body")?;
    let s = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();
    let out = match path {
        "/vault/cards" => agent_card_list(&who.actor)?,
        "/vault/items" => agent_item_list(&who.actor)?,
        "/vault/card-fill" => {
            let req: CardFillReq = serde_json::from_value(v.clone()).map_err(|_| "need cardId, amount, currency and merchant")?;
            if req.guided { guided::run(app, Some(who), &label()?, req)? } else { card_fill(app, who, &label()?, req)? }
        }
        "/vault/totp-fill" => totp_fill(app, who, &label()?, &s("itemId"))?,
        "/vault/identity-fill" => identity_fill(app, who, &label()?, &s("identityId"))?,
        "/vault/totp-save" => totp_save(app, who, &s("setup"), &s("label"), &s("site"))?,
        _ => return Err(format!("unknown vault route {path}")),
    };
    Ok(out.to_string())
}

// ---------------------------------------------------------------- the Vault screen

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CardInput {
    pub id: Option<String>,
    pub label: String,
    /// Omitted when editing = keep the stored number and CVC.
    pub number: Option<String>,
    pub cvc: Option<String>,
    pub exp_month: u8,
    pub exp_year: u16,
    pub name: String,
    #[serde(default)]
    pub billing: Address,
}

/// Validate a new or edited card. Pure, for tests.
pub fn validate_card(inp: &CardInput, existing: Option<&Card>, today: (u16, u8)) -> Result<(String, String), String> {
    let label = inp.label.trim();
    if label.is_empty() || label.chars().count() > 60 {
        return Err("give the card a short name (up to 60 characters)".into());
    }
    let number = match (&inp.number, existing) {
        (Some(n), _) if !n.trim().is_empty() => model::digits_of(n),
        (_, Some(c)) => c.number.clone(),
        _ => return Err("enter the card number".into()),
    };
    if !(13..=19).contains(&number.len()) || !model::luhn_ok(&number) {
        return Err("that card number is not valid (check the digits)".into());
    }
    let cvc = match (&inp.cvc, existing) {
        (Some(c), _) if !c.trim().is_empty() => c.trim().to_string(),
        (_, Some(c)) if inp.number.as_deref().is_none_or(|n| n.trim().is_empty()) => c.cvc.clone(),
        _ => return Err("enter the security code".into()),
    };
    let want = if model::brand_of(&number) == "amex" { 4 } else { 3 };
    if cvc.len() != want || !cvc.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!("the security code should be {want} digits"));
    }
    if !(1..=12).contains(&inp.exp_month) {
        return Err("expiry month must be 1 to 12".into());
    }
    let year = if inp.exp_year < 100 { 2000 + inp.exp_year } else { inp.exp_year };
    if (year, inp.exp_month) < today || year > today.0 + 30 {
        return Err("that expiry date is in the past or not real".into());
    }
    Ok((number, cvc))
}

/// Sites as they are stored: names only, no empty ones, and no name that
/// stands for many owners ("co.ke").
fn sites_to_save(sites: &[String]) -> Result<Vec<String>, String> {
    let all = sites.iter().map(|s| policy::site_to_save(s)).collect::<Result<Vec<_>, _>>()?;
    Ok(all.into_iter().filter(|s| !s.is_empty()).collect())
}

/// Normalize limits the user typed.
pub fn clean_limits(mut l: Limits) -> Result<Limits, String> {
    l.allowed_sites = sites_to_save(&l.allowed_sites)?;
    l.allowed_sites.sort();
    l.allowed_sites.dedup();
    if l.max_per_use.is_some() || l.monthly_cap.is_some() {
        l.currency = model::norm_currency(&l.currency).ok_or("set the currency the limits are in (e.g. USD)")?;
    } else if !l.currency.is_empty() {
        l.currency = model::norm_currency(&l.currency).unwrap_or_default();
    }
    if matches!(l.max_per_use, Some(0)) || matches!(l.monthly_cap, Some(0)) {
        return Err("limits must be above zero (leave them empty for no limit)".into());
    }
    Ok(l)
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VaultOverview {
    pub cards: Vec<model::CardView>,
    pub totp: Vec<model::TotpView>,
    pub identities: Vec<model::IdentityView>,
    pub logins: Vec<LoginRow>,
    pub api_keys: Vec<String>,
    /// Where each API key may be sent (names to hosts; no values).
    pub secret_hosts: std::collections::BTreeMap<String, SecretHosts>,
    pub unlocked: bool,
    pub error: Option<String>,
    /// touchId | windowsHello | systemPassword | passphrase
    pub unlock_method: platform::UnlockMethod,
    /// "Touch ID", "Windows Hello", "your system password", ...
    pub unlock_label: String,
    /// Where the vault key lives, for the Vault screen footer.
    pub store_backend: String,
    /// What this system does not stop (`platform::limits_note`).
    pub limits_note: String,
    /// The passphrase has not been chosen yet (ask for it twice).
    pub passphrase_unset: bool,
    /// Even can fill pages on this computer; when not, `fill_note` says why.
    pub fill_supported: bool,
    pub fill_note: Option<String>,
    /// The keychain refused: show Retry (and the passphrase option when
    /// there is no vault yet).
    pub keychain_blocked: bool,
    pub can_use_passphrase: bool,
    pub vault_exists: bool,
}

#[derive(serde::Serialize)]
pub struct LoginRow {
    pub host: String,
    pub username: String,
}

fn is_unlocked() -> bool {
    require_unlocked().is_ok()
}

#[tauri::command]
pub async fn vault_overview() -> Result<VaultOverview, String> {
    crate::offmain::run(|| {
        let loaded = with_vault(false, |v| {
            Ok((
                v.cards.iter().map(|c| c.view()).collect(),
                v.totp.iter().map(|t| t.view()).collect(),
                v.identities.iter().map(|i| i.view()).collect(),
            ))
        });
        let (cards, totp, identities, error) = match loaded {
            Ok((c, t, i)) => (c, t, i, None),
            Err(e) => (vec![], vec![], vec![], Some(e)),
        };
        let keychain_blocked = error.as_deref().is_some_and(|e| e.starts_with(store::KEYCHAIN_BLOCKED));
        let error = error.map(|e| e.strip_prefix(store::KEYCHAIN_BLOCKED).map(String::from).unwrap_or(e));
        let method = platform::unlocker().method();
        // Passphrase unlock over an OS keyring (Linux without polkit): unset
        // until the vault holds a verifier.
        let verifier_unset = method == platform::UnlockMethod::Passphrase
            && !platform::passphrase_mode()
            && with_vault(false, |v| Ok(v.unlock_verifier.is_none())).unwrap_or(false);
        Ok(VaultOverview {
            cards,
            totp,
            identities,
            logins: crate::browser_import::passwords::all().into_iter().map(|(host, username)| LoginRow { host, username }).collect(),
            api_keys: crate::integrations::connect_vault::names().into_iter().collect(),
            secret_hosts: secret_hosts_now().unwrap_or_default(),
            unlocked: is_unlocked(),
            error,
            unlock_method: method,
            unlock_label: method.label().to_string(),
            store_backend: platform::store_backend().to_string(),
            limits_note: platform::limits_note().to_string(),
            passphrase_unset: platform::passphrase_unset() || verifier_unset,
            fill_supported: fill::ready().is_ok(),
            fill_note: fill::ready().err(),
            keychain_blocked,
            can_use_passphrase: keychain_blocked && !store::vault_file_exists() && !platform::passphrase_mode(),
            vault_exists: store::vault_file_exists(),
        })
    })
    .await?
}

/// Touch ID / Windows Hello / the system password (or, in passphrase mode,
/// the Even passphrase) unlocks viewing and editing for two minutes.
#[tauri::command]
pub async fn vault_unlock(app: AppHandle, passphrase: Option<String>) -> Result<bool, String> {
    crate::offmain::run(move || {
        if is_unlocked() {
            return Ok(true);
        }
        let pass = passphrase.map(Zeroizing::new);
        let ok = verify_user(Some(&app), "view or change your Even Vault", pass.as_deref().map(|s| s.as_str()))?;
        if ok {
            *unlocked_until().lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now() + UNLOCK_FOR);
        }
        note_vault("user", "unlock", "vault", None, None, None, if ok { LedgerDecision::Allowed } else { LedgerDecision::Denied }, now_ms());
        Ok(ok)
    })
    .await?
}

/// The keychain refused (Deny, or no login keychain) and there is no vault
/// yet: use an Even passphrase instead. The wrapped key file is 0600.
#[tauri::command]
pub async fn vault_use_passphrase(passphrase: String) -> Result<bool, String> {
    crate::offmain::run(move || {
        let pass = Zeroizing::new(passphrase);
        platform::adopt_passphrase(&pass)?;
        *data().lock().unwrap_or_else(|e| e.into_inner()) = None;
        *unlocked_until().lock().unwrap_or_else(|e| e.into_inner()) = Some(Instant::now() + UNLOCK_FOR);
        note_vault("user", "store", "vault key", None, None, Some("keychain unavailable; locked with an Even passphrase (key file 0600)"), LedgerDecision::Allowed, now_ms());
        Ok(true)
    })
    .await?
}

/// The Vault screen closed: the unlock ends now, not when its two minutes run
/// out. Unlike `vault_lock`, agents can still ask to use items.
#[tauri::command]
pub fn vault_close() {
    *unlocked_until().lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// Lock now. In passphrase mode this also drops the unwrapped key and the
/// decrypted vault from memory, so agents cannot use cards until the next
/// unlock.
#[tauri::command]
pub fn vault_lock() {
    *unlocked_until().lock().unwrap_or_else(|e| e.into_inner()) = None;
    if platform::passphrase_mode() {
        platform::lock();
        *data().lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

#[tauri::command]
pub async fn vault_card_save(app: AppHandle, card: CardInput) -> Result<model::CardView, String> {
    crate::offmain::run(move || {
        require_unlocked()?;
        let (y, m, _) = today();
        let view = with_vault(true, |v| {
            let existing = card.id.as_deref().and_then(|id| v.cards.iter().find(|c| c.id == id)).cloned();
            if card.id.is_some() && existing.is_none() {
                return Err("that card is gone".into());
            }
            let (number, cvc) = validate_card(&card, existing.as_ref(), (y, m))?;
            let year = if card.exp_year < 100 { 2000 + card.exp_year } else { card.exp_year };
            let new = Card {
                id: existing.as_ref().map(|c| c.id.clone()).unwrap_or_else(|| format!("card_{}", rand_hex(6))),
                label: card.label.trim().to_string(),
                number,
                exp_month: card.exp_month,
                exp_year: year,
                cvc,
                name: card.name.trim().chars().take(100).collect(),
                billing: card.billing.clone(),
                limits: existing.as_ref().map(|c| c.limits.clone()).unwrap_or_default(),
                usage: existing.as_ref().map(|c| c.usage.clone()).unwrap_or_default(),
                created_ms: existing.as_ref().map(|c| c.created_ms).unwrap_or_else(now_ms),
                recheck: existing.as_ref().is_some_and(|c| c.recheck),
            };
            let view = new.view();
            let item = card_item(&new);
            match v.cards.iter_mut().find(|c| c.id == new.id) {
                Some(slot) => *slot = new,
                None => v.cards.push(new),
            }
            note_vault("user", if existing.is_some() { "edit" } else { "add" }, &item, None, None, None, LedgerDecision::Allowed, now_ms());
            Ok(view)
        })?;
        if let Some(id) = &card.id {
            revoke_card_grants(id, "the card was edited");
        }
        let _ = app.emit("vault-changed", ());
        Ok(view)
    })
    .await?
}

#[tauri::command]
pub async fn vault_card_limits(app: AppHandle, id: String, limits: Limits) -> Result<model::CardView, String> {
    crate::offmain::run(move || {
        require_unlocked()?;
        let limits = clean_limits(limits)?;
        let view = with_vault(true, |v| {
            let c = v.cards.iter_mut().find(|c| c.id == id).ok_or("that card is gone")?;
            c.limits = limits;
            c.recheck = false;
            let item = card_item(c);
            let l = &c.limits;
            let detail = format!(
                "sites: {}; per use: {}; monthly: {}; one-time: {}; always ask: {}",
                if l.allowed_sites.is_empty() { "any".to_string() } else { l.allowed_sites.join(" ") },
                l.max_per_use.map(|a| model::format_amount(a, &l.currency)).unwrap_or_else(|| "none".into()),
                l.monthly_cap.map(|a| model::format_amount(a, &l.currency)).unwrap_or_else(|| "none".into()),
                l.one_time,
                l.always_ask
            );
            note_vault("user", "limits", &item, None, None, Some(&detail), LedgerDecision::Allowed, now_ms());
            Ok(c.view())
        })?;
        revoke_card_grants(&id, "the card's limits changed");
        let _ = app.emit("vault-changed", ());
        Ok(view)
    })
    .await?
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CardSecret {
    pub number: String,
    pub cvc: String,
    pub name: String,
    pub billing: Address,
}

/// The non-secret parts of a card (holder name, billing address) for the
/// edit form. Values are write-only: editing never reads the number or the
/// security code back; leaving them blank keeps the stored ones.
#[derive(serde::Serialize)]
pub struct CardProfile {
    pub name: String,
    pub billing: Address,
}

#[tauri::command]
pub async fn vault_card_profile(id: String) -> Result<CardProfile, String> {
    crate::offmain::run(move || {
        require_unlocked()?;
        with_vault(false, |v| {
            let c = v.cards.iter().find(|c| c.id == id).ok_or("that card is gone")?;
            Ok(CardProfile { name: c.name.clone(), billing: c.billing.clone() })
        })
    })
    .await?
}

/// Show a card's details in the Vault screen (after unlock). The values are
/// armed first, so an agent reading Even's own window gets "[secret]".
#[tauri::command]
pub async fn vault_card_reveal(id: String) -> Result<CardSecret, String> {
    crate::offmain::run(move || {
        require_unlocked()?;
        with_vault(false, |v| {
            let c = v.cards.iter().find(|c| c.id == id).ok_or("that card is gone")?;
            crate::secret_guard::arm_short(&c.cvc, CVC_ARMED);
            note_vault("user", "reveal", &card_item(c), None, None, None, LedgerDecision::Allowed, now_ms());
            Ok(CardSecret {
                number: model::number_variants(&c.number).get(1).cloned().unwrap_or_default(),
                cvc: c.cvc.clone(),
                name: c.name.clone(),
                billing: c.billing.clone(),
            })
        })
    })
    .await?
}

#[tauri::command]
pub async fn vault_card_delete(app: AppHandle, id: String) -> Result<(), String> {
    crate::offmain::run(move || {
        require_unlocked()?;
        with_vault(true, |v| {
            let i = v.cards.iter().position(|c| c.id == id).ok_or("that card is gone")?;
            let c = v.cards.remove(i);
            note_vault("user", "remove", &card_item(&c), None, None, None, LedgerDecision::Allowed, now_ms());
            Ok(())
        })?;
        revoke_card_grants(&id, "the card was removed");
        let _ = app.emit("vault-changed", ());
        Ok(())
    })
    .await?
}

/// Reset a card's month total or one-time flag (e.g. a reissued virtual card).
#[tauri::command]
pub async fn vault_card_reset_usage(app: AppHandle, id: String) -> Result<model::CardView, String> {
    crate::offmain::run(move || {
        require_unlocked()?;
        let view = with_vault(true, |v| {
            let c = v.cards.iter_mut().find(|c| c.id == id).ok_or("that card is gone")?;
            c.usage = Default::default();
            note_vault("user", "limits", &card_item(c), None, None, Some("usage reset"), LedgerDecision::Allowed, now_ms());
            Ok(c.view())
        })?;
        let _ = app.emit("vault-changed", ());
        Ok(view)
    })
    .await?
}

fn add_totp(parsed: totp::OtpAuth, label: String, sites: Vec<String>) -> Result<model::TotpView, String> {
    let label = if label.trim().is_empty() {
        if !parsed.issuer.is_empty() { parsed.issuer.clone() } else { parsed.account.clone() }
    } else {
        label.trim().to_string()
    };
    if label.is_empty() {
        return Err("give this code a name".into());
    }
    let sites = sites_to_save(&sites)?;
    if sites.is_empty() {
        return Err("add the site this code is for (e.g. github.com)".into());
    }
    with_vault(true, |v| {
        let item = TotpItem {
            id: format!("otp_{}", rand_hex(6)),
            label: label.chars().take(60).collect(),
            issuer: parsed.issuer.clone(),
            account: parsed.account.clone(),
            secret: parsed.secret.clone(),
            digits: parsed.digits,
            period: parsed.period,
            algorithm: parsed.algorithm.clone(),
            sites,
            created_ms: now_ms(),
        };
        let view = item.view();
        v.totp.push(item);
        note_vault("user", "add", &format!("{} code", view.label), None, None, None, LedgerDecision::Allowed, now_ms());
        Ok(view)
    })
}

#[tauri::command]
pub async fn vault_totp_add(app: AppHandle, uri: String, label: String, sites: Vec<String>) -> Result<model::TotpView, String> {
    crate::offmain::run(move || {
        require_unlocked()?;
        let uri = Zeroizing::new(uri);
        let parsed = totp::parse(&uri)?;
        let v = add_totp(parsed, label, sites)?;
        let _ = app.emit("vault-changed", ());
        Ok(v)
    })
    .await?
}

/// Add a code from a QR image (base64 PNG/JPEG bytes).
#[tauri::command]
pub async fn vault_totp_add_qr(app: AppHandle, image: String, label: String, sites: Vec<String>) -> Result<model::TotpView, String> {
    crate::offmain::run(move || {
        require_unlocked()?;
        use base64::Engine as _;
        let b64 = image.split_once(',').map(|(_, b)| b).unwrap_or(&image);
        let bytes = Zeroizing::new(base64::engine::general_purpose::STANDARD.decode(b64.trim()).map_err(|_| "that is not an image")?);
        if bytes.len() > 10 * 1024 * 1024 {
            return Err("that image is too large".into());
        }
        let text = fill::decode_qr(&bytes).ok_or("no QR code found in that image")?;
        let parsed = totp::parse(&text)?;
        let v = add_totp(parsed, label, sites)?;
        let _ = app.emit("vault-changed", ());
        Ok(v)
    })
    .await?
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TotpNow {
    pub code: String,
    pub seconds_left: u32,
}

#[tauri::command]
pub async fn vault_totp_reveal(id: String) -> Result<TotpNow, String> {
    crate::offmain::run(move || {
        require_unlocked()?;
        with_vault(false, |v| {
            let t = v.totp.iter().find(|t| t.id == id).ok_or("that code is gone")?;
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
            let code = totp::code(&t.secret, now, t.period, t.digits, &t.algorithm);
            crate::secret_guard::arm_short(&code, Duration::from_secs(t.period as u64 * 2));
            Ok(TotpNow { code, seconds_left: (t.period as u64 - now % t.period.max(1) as u64) as u32 })
        })
    })
    .await?
}

#[tauri::command]
pub async fn vault_totp_delete(app: AppHandle, id: String) -> Result<(), String> {
    crate::offmain::run(move || {
        require_unlocked()?;
        with_vault(true, |v| {
            let i = v.totp.iter().position(|t| t.id == id).ok_or("that code is gone")?;
            let t = v.totp.remove(i);
            note_vault("user", "remove", &format!("{} code", t.label), None, None, None, LedgerDecision::Allowed, now_ms());
            Ok(())
        })?;
        let _ = app.emit("vault-changed", ());
        Ok(())
    })
    .await?
}

#[tauri::command]
pub async fn vault_identity_get(id: String) -> Result<Identity, String> {
    crate::offmain::run(move || {
        require_unlocked()?;
        with_vault(false, |v| v.identities.iter().find(|i| i.id == id).cloned().ok_or_else(|| "that identity is gone".to_string()))
    })
    .await?
}

#[tauri::command]
pub async fn vault_identity_save(app: AppHandle, identity: Identity) -> Result<model::IdentityView, String> {
    crate::offmain::run(move || {
        require_unlocked()?;
        let mut ident = identity;
        ident.label = ident.label.trim().chars().take(60).collect();
        if ident.label.is_empty() {
            return Err("give these details a name (e.g. Home)".into());
        }
        ident.sites = sites_to_save(&ident.sites)?;
        let view = with_vault(true, |v| {
            let is_new = ident.id.is_empty() || !v.identities.iter().any(|i| i.id == ident.id);
            if is_new {
                ident.id = format!("id_{}", rand_hex(6));
                ident.created_ms = now_ms();
            }
            let view = ident.view();
            match v.identities.iter_mut().find(|i| i.id == ident.id) {
                Some(slot) => *slot = ident.clone(),
                None => v.identities.push(ident.clone()),
            }
            note_vault("user", if is_new { "add" } else { "edit" }, &format!("identity {}", view.label), None, None, None, LedgerDecision::Allowed, now_ms());
            Ok(view)
        })?;
        let _ = app.emit("vault-changed", ());
        Ok(view)
    })
    .await?
}

#[tauri::command]
pub async fn vault_identity_delete(app: AppHandle, id: String) -> Result<(), String> {
    crate::offmain::run(move || {
        require_unlocked()?;
        with_vault(true, |v| {
            let i = v.identities.iter().position(|x| x.id == id).ok_or("that identity is gone")?;
            let x = v.identities.remove(i);
            note_vault("user", "remove", &format!("identity {}", x.label), None, None, None, LedgerDecision::Allowed, now_ms());
            Ok(())
        })?;
        let _ = app.emit("vault-changed", ());
        Ok(())
    })
    .await?
}

/// A saved login's password, for the Vault screen (after Touch ID). Armed.
#[tauri::command]
pub async fn vault_login_reveal(host: String, username: String) -> Result<String, String> {
    crate::offmain::run(move || {
        require_unlocked()?;
        let pw = crate::browser_import::passwords::secret(&host, &username).ok_or("no saved password for that login")?;
        crate::secret_guard::arm(&pw);
        note_vault("user", "reveal", &format!("login {username} @ {host}"), None, None, None, LedgerDecision::Allowed, now_ms());
        Ok(pw)
    })
    .await?
}

#[tauri::command]
pub async fn vault_login_delete(app: AppHandle, host: String, username: String) -> Result<(), String> {
    crate::offmain::run(move || {
        require_unlocked()?;
        crate::browser_import::passwords::remove(&host, &username);
        note_vault("user", "remove", &format!("login {username} @ {host}"), None, None, None, LedgerDecision::Allowed, now_ms());
        let _ = app.emit("vault-changed", ());
        Ok(())
    })
    .await?
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AuditRow {
    pub ts: i64,
    pub actor: String,
    pub action: String,
    pub item: String,
    pub site: Option<String>,
    pub amount: Option<String>,
    pub detail: Option<String>,
    pub outcome: String,
}

/// The vault's entries from the audit ledger, newest first. Not gated: it
/// holds labels, last fours, sites and amounts only.
#[tauri::command]
pub async fn vault_audit(limit: Option<usize>) -> Result<Vec<AuditRow>, String> {
    crate::offmain::run(move || {
        let l = crate::even_agents::audit::ledger().ok_or("the audit ledger is unavailable")?;
        let mut rows: Vec<AuditRow> = l
            .tail(5000)
            .into_iter()
            .filter_map(|e| match &e.kind {
                crate::even_agents::audit::EntryKind::VaultOp { action, item, site, amount, detail } => {
                    let (_, _, outcome) = crate::even_agents::audit::entry_summary(&e);
                    Some(AuditRow {
                        ts: e.ts_unix_ms,
                        actor: e.actor.clone(),
                        action: action.clone(),
                        item: item.clone(),
                        site: site.clone(),
                        amount: amount.clone(),
                        detail: detail.clone(),
                        outcome,
                    })
                }
                _ => None,
            })
            .collect();
        rows.reverse();
        rows.truncate(limit.unwrap_or(200).min(1000));
        Ok(rows)
    })
    .await?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hand_added_key_names_are_screaming_snake() {
        assert!(valid_key_name("ACMESHOP_SUPABASE_SERVICE_KEY"));
        assert!(valid_key_name("K2"));
        for bad in ["", "a", "lower_key", "1KEY", "MY-KEY", "MY KEY", "KEY{{secret:X}}"] {
            assert!(!valid_key_name(bad), "{bad}");
        }
        assert!(!valid_key_name(&"A".repeat(65)));
    }

    fn inp(number: Option<&str>, cvc: Option<&str>, m: u8, y: u16) -> CardInput {
        CardInput {
            id: None,
            label: "Test".into(),
            number: number.map(String::from),
            cvc: cvc.map(String::from),
            exp_month: m,
            exp_year: y,
            name: "T".into(),
            billing: Default::default(),
        }
    }

    #[test]
    fn card_validation() {
        let t = (2026, 12);
        assert!(validate_card(&inp(Some("4242 4242 4242 4242"), Some("123"), 12, 2030), None, t).is_ok());
        assert!(validate_card(&inp(Some("4242 4242 4242 4241"), Some("123"), 12, 2030), None, t).is_err());
        assert!(validate_card(&inp(Some("4242424242424242"), Some("12"), 12, 2030), None, t).is_err());
        assert!(validate_card(&inp(Some("378282246310005"), Some("123"), 12, 2030), None, t).is_err());
        assert!(validate_card(&inp(Some("378282246310005"), Some("1234"), 12, 2030), None, t).is_ok());
        assert!(validate_card(&inp(Some("4242424242424242"), Some("123"), 11, 2026), None, t).is_err());
        assert!(validate_card(&inp(Some("4242424242424242"), Some("123"), 13, 2030), None, t).is_err());
        assert!(validate_card(&inp(Some("4242424242424242"), Some("123"), 1, 30), None, t).is_ok());
        assert!(validate_card(&inp(None, None, 12, 2030), None, t).is_err());
        // Editing keeps the stored number + CVC when both are left empty.
        let existing = Card {
            id: "c".into(),
            label: "x".into(),
            number: "5555555555554444".into(),
            exp_month: 1,
            exp_year: 2030,
            cvc: "999".into(),
            name: String::new(),
            billing: Default::default(),
            limits: Default::default(),
            usage: Default::default(),
            created_ms: 0, recheck: false,
        };
        let (n, c) = validate_card(&inp(None, None, 2, 2031), Some(&existing), t).unwrap();
        assert_eq!((n.as_str(), c.as_str()), ("5555555555554444", "999"));
        // A new number needs its own CVC.
        assert!(validate_card(&inp(Some("4242424242424242"), None, 2, 2031), Some(&existing), t).is_err());
    }

    #[test]
    fn limits_are_cleaned() {
        let l = clean_limits(Limits {
            allowed_sites: vec!["https://www.Amazon.com/cart".into(), "amazon.com".into(), " ".into()],
            max_per_use: Some(5000),
            currency: "usd".into(),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(l.allowed_sites, vec!["amazon.com".to_string()]);
        assert_eq!(l.currency, "USD");
        assert!(clean_limits(Limits { max_per_use: Some(5000), currency: "".into(), ..Default::default() }).is_err());
        assert!(clean_limits(Limits { max_per_use: Some(0), currency: "USD".into(), ..Default::default() }).is_err());
    }

    #[test]
    fn agent_results_never_carry_values() {
        let r = result(true, vec!["number".into(), "csc".into()], "filled");
        let s = r.to_string();
        assert_eq!(s, r#"{"fields":["number","csc"],"filled":true,"ok":true,"reason":"filled"}"#);
    }

    #[test]
    fn hot_tabs_expire_and_track_docs() {
        mark_hot("t-test", "docA", true, None);
        mark_hot("t-test", "docB", false, Some(Instant::now() + Duration::from_millis(1)));
        std::thread::sleep(Duration::from_millis(5));
        let d = hot_docs("t-test");
        assert_eq!(d.len(), 1);
        assert!(d[0].blocks_eval && d[0].doc == "docA");
        forget_tab("t-test");
        assert!(hot_docs("t-test").is_empty());
    }

    #[test]
    fn a_filled_tab_stays_locked_until_its_top_page_changes() {
        let lock = Hot { doc: "checkout".into(), blocks_eval: true, until: None };
        let soft = Hot { doc: "profile".into(), blocks_eval: false, until: None };
        let page = |doc: &str, returned: bool| fill::Page { doc: doc.into(), origin: "https://shop.example".into(), returned };
        let at = |docs: &[Hot], held: bool, doc: &str| locked_for(docs, held, Some(&page(doc, false)));
        assert!(at(&[lock.clone()], true, "checkout"), "same page: locked");
        assert!(locked_for(&[lock.clone()], true, None) && locked_for(&[lock.clone()], false, None), "unknown page: fails closed");
        assert!(!at(&[lock.clone()], true, "order-confirmed"), "navigated away: unlocked");
        assert!(!at(&[soft], false, "profile"), "an entry that only masks does not lock");
        // A page the browser went back to has a new id, and may hold the card.
        assert!(locked_for(&[lock.clone()], true, Some(&page("checkout-rebuilt", true))));
        assert!(locked_for(&[], true, Some(&page("checkout-rebuilt", true))) && locked_for(&[], true, None));
        assert!(!locked_for(&[], false, Some(&page("any", true))), "a tab that never held a fill is as before");
        // The tab counts as one that held a fill from the moment a fill stays.
        assert!(!has_held("tab-h"));
        drop(TabLock { label: "tab-h".into(), doc: "d".into(), was_locked: false, kept: false });
        assert!(!has_held("tab-h"));
        TabLock { label: "tab-h".into(), doc: "d".into(), was_locked: false, kept: false }.keep();
        assert!(has_held("tab-h"));
        forget_tab("tab-h");
        assert!(!has_held("tab-h"));
    }

    /// Findings 3, 6, 12, 13 and 15: every fill checks for agent scripts
    /// before asking, locks the tab before the value exists in the page, and a
    /// card's use is on record before the card is.
    #[test]
    fn every_fill_locks_first_and_fills_last() {
        let src = include_str!("mod.rs");
        let body = |f: &str| {
            let at = src.find(&format!("\n{f}(")).unwrap_or_else(|| panic!("{f}"));
            &src[at..at + src[at..].find("\n}\n").unwrap()]
        };
        let pos = |b: &str, what: &str| b.find(what).unwrap_or_else(|| panic!("{what}"));
        for (f, ask) in [("pub fn card_fill", "gates::register("), ("pub fn totp_fill", "allow_for_run("), ("pub fn identity_fill", "gates::register(")] {
            let b = body(f);
            assert!(pos(b, "scripted::check(") < pos(b, ask), "{f}: refuse before asking");
            assert!(pos(b, ask) < pos(b, "TabLock::take("), "{f}");
            assert!(b.find("secret_guard::arm").or(b.find("arm_details(")).or(b.find("arm_card(")).expect("arms") < pos(b, "fill_frames("), "{f}: arm first");
            assert!(pos(b, "TabLock::take(") < pos(b, "fill_frames("), "{f}: lock first");
            assert!(pos(b, "fill_frames(") < pos(b, "lock.keep()"), "{f}");
        }
        let card = body("pub fn card_fill");
        assert!(pos(card, "count_use(") < pos(card, "fill_frames(") && pos(card, "arm_card(") < pos(card, "fill_frames("), "count the use first");
        assert!(pos(body("fn count_use"), "policy::check_use(") < pos(body("fn count_use"), "record_use("), "and look at the limits again");
        let put = body("fn put_login");
        assert!(pos(put, "TabLock::take(") < pos(put, "\"password\": password") && pos(put, "arm_text(password") < pos(put, "\"password\": password"));
        let login = body("pub fn login_fill");
        assert!(pos(login, "scripted::check(") < pos(login, "allow_for_run(") && pos(login, "allow_for_run(") < pos(login, "put_login("));
        assert!(pos(body("pub fn user_login_fill"), "scripted::check(") < pos(body("pub fn user_login_fill"), "put_login("));
    }

    #[test]
    fn a_lock_stays_only_when_something_may_be_in_the_page() {
        let lock = |was_locked| TabLock { label: "t-lock".into(), doc: "d1".into(), was_locked, kept: false };
        mark_hot("t-lock", "d1", true, None);
        lock(false).keep();
        assert!(hot_docs("t-lock").iter().any(|h| h.blocks_eval), "kept");
        drop(lock(false));
        assert!(hot_docs("t-lock").is_empty(), "nothing was filled: unlocked again");
        mark_hot("t-lock", "d1", true, None);
        drop(lock(true));
        assert!(!hot_docs("t-lock").is_empty(), "an earlier fill's lock is never lifted");
        forget_tab("t-lock");
        // A frame that never ran the fill has nothing; any other failure may.
        assert!(fill::never_ran("frame gone") && !fill::never_ran("frame unavailable") && !fill::never_ran("the page did not answer in time (is the tab busy or hidden?)"));
    }

    #[test]
    fn a_use_counts_before_the_fill_and_comes_back_only_if_no_page_took_it() {
        let mut c = test_card(Limits { one_time: true, monthly_cap: Some(10_000), currency: "USD".into(), ..Default::default() });
        c.usage = model::Usage { month: "2026-11".into(), spent: 7_000, used: false };
        let before = c.usage.clone();
        record_use(&mut c, 4_000, "2026-12");
        assert_eq!((c.usage.month.as_str(), c.usage.spent, c.usage.used), ("2026-12", 4_000, true));
        assert!(policy::check_use(&c, 1, "USD", "shop.example", "2026-12", (2026, 12)).is_err(), "a one-time card is used up even if the page stalls");
        c.usage = undo_use(&c, &before, 4_000, "2026-12");
        assert_eq!((c.usage.spent, c.usage.used), (0, false));
    }

    /// Finding 4: a name many owners share is never stored as a site.
    #[test]
    fn shared_suffixes_are_not_saved_as_sites() {
        for s in ["co.ke", "https://github.io/x", "com"] {
            assert!(sites_to_save(&[s.to_string()]).is_err(), "{s}");
            assert!(clean_limits(Limits { allowed_sites: vec![s.into()], ..Default::default() }).is_err(), "{s}");
        }
        assert_eq!(sites_to_save(&["www.shop.co.ke".into(), "".into()]).unwrap(), vec!["shop.co.ke".to_string()]);
    }

    #[test]
    fn filled_details_are_cut_from_agent_text() {
        let i = Identity {
            given_name: "Zebulona".into(),
            family_name: "Quillfeather".into(),
            email: "zeb@quill.example".into(),
            phone: "+254 700 000 001".into(),
            address: Address { line1: "9 Vaulttest Road".into(), country: "Kenya".into(), ..Default::default() },
            ..Default::default()
        };
        arm_details(&i);
        let out = crate::secret_guard::scrub_known("Zebulona Quillfeather, zeb@quill.example, +254 700 000 001, 254700000001, 9 Vaulttest Road, Kenya");
        assert_eq!(out, "[secret], [secret], [secret], [secret], [secret], Kenya");
    }

    #[test]
    fn a_saved_account_is_never_guessed() {
        let two = ["ann".to_string(), "bob".to_string()];
        assert_eq!(pick_account(&two[..1], None, "x.example").unwrap(), "ann");
        assert!(pick_account(&two, None, "x.example").is_err() && pick_account(&two, Some("eve"), "x.example").is_err() && pick_account(&[], None, "x.example").is_err());
    }

    // ---------------- OpenBot lessons (round 3) ----------------

    fn test_card(limits: Limits) -> Card {
        Card {
            id: "c1".into(),
            label: "Test Visa".into(),
            number: "4242424242424242".into(),
            exp_month: 12,
            exp_year: 2034,
            cvc: "123".into(),
            name: "T".into(),
            billing: Default::default(),
            limits,
            usage: model::Usage::default(),
            created_ms: 0, recheck: false,
        }
    }

    /// (b) Approving a card on a site never makes later payments there
    /// automatic: the grant is used up or expires, "always" is ignored for
    /// cards, approvals never add the site to the card, and the card's own
    /// limits are checked before any grant is looked at.
    #[test]
    fn approving_a_card_on_a_site_does_not_make_later_payments_automatic() {
        use grants::{Grant, Grants, Want};
        let mut g = Grants::default();
        let want = |amount| Want { actor: "agent:ea", item_id: "c1", site: "shop.example", currency: "USD", amount };
        let base = Grant {
            id: "g".into(),
            actor: "agent:ea".into(),
            agent: "Nova".into(),
            item_id: "c1".into(),
            item_label: "Test Visa 4242".into(),
            site: "shop.example".into(),
            currency: "USD".into(),
            cap: 4_999,
            uses_left: 1,
            expires_ms: 60_000,
            created_ms: 0,
        };
        // "Approve this payment": one use, then the next payment asks again.
        g.issue(base.clone());
        assert!(g.take(&want(4_999), 1, |_| false).is_some());
        assert!(g.take(&want(4_999), 2, |_| false).is_none(), "second payment on the same site must ask again");
        // "Allow 15 min": three uses at most, never after the deadline.
        g.issue(Grant { uses_left: grants::SESSION_USES, expires_ms: grants::SESSION_TTL_MS, ..base.clone() });
        assert!(g.take(&want(100), grants::SESSION_TTL_MS, |_| false).is_none(), "expired grants never pay");
        assert!(g.active().is_empty() || g.prune(grants::SESSION_TTL_MS).len() == 1);
        // "Always" on a card gate is never honoured.
        assert!(crate::gates::always_asks(CARD_GATE));
        let src = include_str!("mod.rs");
        let fill = &src[src.find("pub fn card_fill").unwrap()..src.find("// ---------------------------------------------------------------- agent: TOTP fill").unwrap()];
        assert!(!fill.contains("allowed_sites.push"), "an approval must never widen the card's sites");
        // Limits first, grants second: check_use runs before the grant lookup.
        assert!(fill.find("policy::check_use").unwrap() < fill.find(".take(&want").unwrap());
        // And the limits still bite with a grant in hand: over the monthly cap
        // is refused whatever was approved before.
        let mut c = test_card(Limits { monthly_cap: Some(10_000), currency: "USD".into(), always_ask: true, ..Default::default() });
        c.usage = model::Usage { month: "2026-12".into(), spent: 9_000, used: false };
        assert!(policy::check_use(&c, 4_999, "USD", "shop.example", "2026-12", (2026, 12)).is_err());
    }

    /// (c) Agents cannot delete or edit vault items: the agent routes are a
    /// closed list of list/fill/save-with-approval calls, and every Vault
    /// screen command that changes or shows an item needs the user's unlock.
    #[test]
    fn agents_cannot_delete_or_edit_vault_items_without_the_user() {
        let src = include_str!("mod.rs");
        let route = &src[src.find("pub fn route(").unwrap()..src.find("// ---------------------------------------------------------------- the Vault screen").unwrap()];
        let paths: Vec<&str> = route.match_indices("\"/vault/").map(|(i, _)| route[i + 1..].split('"').next().unwrap()).collect();
        assert_eq!(
            paths,
            vec!["/vault/cards", "/vault/items", "/vault/card-fill", "/vault/totp-fill", "/vault/identity-fill", "/vault/totp-save"]
        );
        for p in &paths {
            assert!(!p.contains("delete") && !p.contains("edit") && !p.contains("limits") && !p.contains("hosts"));
        }
        // The one agent write (totp-save) waits for the user's approval card.
        let save = &src[src.find("pub fn totp_save").unwrap()..src.find("// ---------------------------------------------------------------- agent: identity fill").unwrap()];
        assert!(save.contains("wait_gate(") && save.contains("user_flow_ok("));
        for cmd in [
            "vault_card_save", "vault_card_limits", "vault_card_delete", "vault_card_reset_usage", "vault_card_profile",
            "vault_card_reveal", "vault_totp_add", "vault_totp_add_qr", "vault_totp_delete", "vault_totp_reveal",
            "vault_identity_save", "vault_identity_delete", "vault_identity_get", "vault_login_reveal",
            "vault_login_delete", "vault_secret_hosts_set",
        ] {
            let at = src.find(&format!("pub async fn {cmd}(")).unwrap_or_else(|| panic!("{cmd} missing"));
            let body = &src[at..at + src[at..].find("\n}\n").unwrap()];
            assert!(body.contains("require_unlocked()?"), "{cmd} must need the user's unlock");
        }
    }

    /// 4. An agent may save a two-step key only right after the user asked
    /// for it in their own words; the seed never comes back out.
    #[test]
    fn two_step_keys_are_saved_only_in_a_flow_the_user_started() {
        assert!(user_started_two_step("Can you set up 2FA on github for me?"));
        assert!(user_started_two_step("turn on two-step sign in for my bank"));
        assert!(!user_started_two_step("book me a table for two"));
        note_user_message("t-agent", "please enable the authenticator app on example.com");
        assert!(user_flow_ok("agent:t-agent").is_ok());
        // A later message that is about something else ends the flow.
        note_user_message("t-agent", "thanks, now check my calendar");
        assert!(user_flow_ok("agent:t-agent").is_err());
        assert!(user_flow_ok("agent:someone-else").is_err(), "no message from the user to that agent");
        assert!(user_flow_ok("run:abc").is_err(), "terminal runs have no user chat");
        // Routines and agent-to-agent turns never count as the user's words.
        let chat = include_str!("../even_agents/chat.rs");
        assert!(chat.contains("if routine.is_none() && !matches!(channel.as_deref(), Some(\"routine\" | \"agent\"))"));
        // The saved item's view never carries the seed.
        let parsed = totp::parse("JBSWY3DPEHPK3PXPJBSWY3DPEHPK3PXP").unwrap();
        let item = TotpItem {
            id: "otp_1".into(),
            label: "Example".into(),
            issuer: String::new(),
            account: String::new(),
            secret: parsed.secret.clone(),
            digits: 6,
            period: 30,
            algorithm: "SHA1".into(),
            sites: vec!["example.com".into()],
            created_ms: 0,
        };
        let out = json!({ "ok": true, "saved": true, "item": item.view() }).to_string();
        assert!(!out.contains("JBSWY3DP") && !out.to_lowercase().contains("secret"), "{out}");
    }
}
