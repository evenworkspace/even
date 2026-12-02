//! Even Connect: the first-party long-tail integrations layer (see
//! docs/even-connect-design.md). This module is the app side of the loop:
//!
//! - the connector catalog (builtin manifests embedded at compile time, user /
//!   marketplace manifests under `~/.even/connect/connectors`),
//! - the per-service secret store (the OS keychain via connect_vault; the
//!   manifest only ever names a secret, the runtime reads values through the
//!   bridge),
//! - connected accounts: a service can hold several accounts
//!   (`~/.even/connect/accounts.json`); the first keeps the plain secret
//!   names, later ones store theirs as `<NAME>::<account id>`,
//! - the zero-friction connect flow: `begin` opens the service's API-key page
//!   in the Even browser and raises a native secure key field (the
//!   ConnectKeyDialog); the key goes straight from that field to the store and
//!   NEVER through an agent's context or chat transcript,
//! - key verification against the manifest's `verify` tool,
//! - the bridge surface the even-connect MCP runtime calls (begin / status /
//!   secret / refresh).
//!
//! Connect events are noted on the local hash-chained audit ledger.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};
use tauri::{AppHandle, Emitter};

use crate::even_agents::audit::{note_org_event, LedgerDecision};

/// The builtin connector catalog, embedded as one generated bundle
/// (scripts/gen-connect-bundle.mjs) so the installed app ships the full set
/// without a repo checkout. `ensure_installed` mirrors it to disk for the
/// Node runtime.
const BUILTIN_BUNDLE: &str = include_str!("../../../even-connect/connectors.bundle.json");

fn builtin_manifests() -> Vec<Value> {
    serde_json::from_str::<Vec<Value>>(BUILTIN_BUNDLE)
        .unwrap_or_default()
        .into_iter()
        .filter(|m| m.get("id").and_then(|i| i.as_str()).is_some())
        .collect()
}

fn connect_home() -> PathBuf {
    crate::agents::even_home().join("connect")
}
fn connectors_dir() -> PathBuf {
    connect_home().join("connectors")
}
fn accounts_path() -> PathBuf {
    connect_home().join("accounts.json")
}

/// Mirror the builtin manifests into `~/.even/connect/connectors` so the Node
/// runtime (whose builtin dir only exists in a repo checkout) always finds
/// them. Builtin files are managed (rewritten on change); custom connectors
/// live beside them under their own ids.
pub fn ensure_installed() -> Result<(), String> {
    let dir = connectors_dir();
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    for m in builtin_manifests() {
        let id = m["id"].as_str().unwrap_or_default();
        let body = serde_json::to_string_pretty(&m).map_err(|e| e.to_string())?;
        let p = dir.join(format!("{id}.json"));
        if fs::read_to_string(&p).ok().as_deref() != Some(body.as_str()) {
            fs::write(&p, body).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

// ---------- manifests ----------

fn parse_manifest(s: &str) -> Option<Value> {
    let v: Value = serde_json::from_str(s).ok()?;
    v.get("id")?.as_str()?;
    v.get("auth")?.get("secret")?.as_str()?;
    Some(v)
}

/// Builtin manifests + user-dir overrides/additions, keyed by id.
pub fn manifests() -> Vec<Value> {
    let mut by_id: BTreeMap<String, Value> = BTreeMap::new();
    for m in builtin_manifests() {
        by_id.insert(m["id"].as_str().unwrap_or_default().to_string(), m);
    }
    if let Ok(entries) = fs::read_dir(connectors_dir()) {
        for e in entries.flatten() {
            if e.path().extension().and_then(|x| x.to_str()) != Some("json") {
                continue;
            }
            if let Some(m) = fs::read_to_string(e.path()).ok().as_deref().and_then(parse_manifest) {
                by_id.insert(m["id"].as_str().unwrap_or_default().to_string(), m);
            }
        }
    }
    by_id.into_values().collect()
}

fn manifest(service: &str) -> Result<Value, String> {
    manifests()
        .into_iter()
        .find(|m| m["id"].as_str() == Some(service))
        .ok_or_else(|| format!("unknown service {service}"))
}

// ---------- secrets ----------

/// A vault value for the runtime (bridge `/connect/secret`). Rust-only apart
/// from that token-gated localhost surface; never surfaced to a webview.
pub fn secret_value(name: &str) -> Option<String> {
    super::connect_vault::get(name)
}

pub fn set_secret(name: &str, value: &str) -> Result<(), String> {
    super::connect_vault::set(name, value)
}

fn secret_name(m: &Value) -> String {
    m["auth"]["secret"].as_str().unwrap_or_default().to_string()
}

/// Derive the vault secret name for a connect_param: connector id (non-alnum →
/// underscore, uppercase) + param name (uppercase), so `cloudflare-workers-ai`
/// + `account_id` → `CLOUDFLARE_WORKERS_AI_ACCOUNT_ID`.
fn connect_param_secret_name(m: &Value, param_name: &str) -> String {
    let id = m["id"].as_str().unwrap_or_default();
    let id_upper: String = id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_uppercase() } else { '_' })
        .collect();
    format!("{}_{}", id_upper, param_name.to_ascii_uppercase())
}

/// The vault secret names this manifest's auth needs (one for single-secret
/// kinds, several for `multi`).
fn credential_secrets(m: &Value) -> Vec<String> {
    if m["auth"]["kind"].as_str() == Some("multi") {
        m["auth"]["credentials"]
            .as_array()
            .map(|cs| cs.iter().filter_map(|c| c["secret"].as_str().map(String::from)).collect())
            .unwrap_or_default()
    } else {
        vec![secret_name(m)]
    }
}

// ---------- accounts ----------
//
// A service can hold several connected accounts. The first account ever
// connected is `main` and keeps the plain secret names, so everything that
// was connected before accounts existed simply is the main account. Every
// later account stores each of its names suffixed: `GMAIL_TOKEN::a2`,
// `GMAIL_TOKEN_REFRESH::a2`, `JIRA_SITE::a2`, and so on. The OAuth app
// (`<SECRET>_CLIENT_ID/_CLIENT_SECRET`) is per service: a second Google
// account reuses it, only its tokens are its own.

pub const MAIN_ACCOUNT: &str = "main";

/// The vault name of `base` for one account.
pub fn account_secret(base: &str, account: &str) -> String {
    if account.is_empty() || account == MAIN_ACCOUNT {
        base.to_string()
    } else {
        format!("{base}::{account}")
    }
}

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Account {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub created_at: i64,
    /// The user typed this label: identity lookups never overwrite it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub user_label: bool,
}

#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ServiceAccounts {
    #[serde(default)]
    pub default: Option<String>,
    #[serde(default)]
    pub accounts: Vec<Account>,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct AccountsFile {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub services: BTreeMap<String, ServiceAccounts>,
}

fn accounts_lock() -> std::sync::MutexGuard<'static, ()> {
    static L: std::sync::OnceLock<Mutex<()>> = std::sync::OnceLock::new();
    L.get_or_init(|| Mutex::new(())).lock().unwrap_or_else(|e| e.into_inner())
}

fn read_accounts() -> AccountsFile {
    fs::read_to_string(accounts_path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn write_accounts(f: &AccountsFile) -> Result<(), String> {
    let p = accounts_path();
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let mut f = f.clone();
    f.version = 1;
    f.services.retain(|_, sa| !sa.accounts.is_empty());
    fs::write(&p, serde_json::to_string_pretty(&f).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())
}

/// Read-modify-write accounts.json under a lock.
fn update_accounts<T>(f: impl FnOnce(&mut AccountsFile) -> T) -> Result<T, String> {
    let _g = accounts_lock();
    let mut file = read_accounts();
    let out = f(&mut file);
    write_accounts(&file)?;
    Ok(out)
}

/// A service's accounts as stored, or, for a service connected before
/// accounts existed (no entry, but the plain names are present), the implied
/// single `main` account.
pub fn effective_accounts(file: &AccountsFile, m: &Value, names: &BTreeSet<String>) -> ServiceAccounts {
    let id = m["id"].as_str().unwrap_or_default();
    match file.services.get(id) {
        Some(sa) if !sa.accounts.is_empty() => sa.clone(),
        _ if connected_account(m, MAIN_ACCOUNT, names) => ServiceAccounts {
            default: Some(MAIN_ACCOUNT.into()),
            accounts: vec![Account {
                id: MAIN_ACCOUNT.into(),
                label: "Account 1".into(),
                created_at: 0,
                user_label: false,
            }],
        },
        _ => ServiceAccounts::default(),
    }
}

/// The default account id: the stored default when it still exists, else the
/// first account, else `main` (where a first connect lands).
pub fn default_account(sa: &ServiceAccounts) -> String {
    sa.default
        .as_ref()
        .filter(|d| sa.accounts.iter().any(|a| &a.id == *d))
        .cloned()
        .or_else(|| sa.accounts.first().map(|a| a.id.clone()))
        .unwrap_or_else(|| MAIN_ACCOUNT.into())
}

/// Resolve what an agent or the UI asked for (an account id or label) to an
/// account id. Omitted means the default.
pub fn resolve_account(service: &str, sa: &ServiceAccounts, requested: Option<&str>) -> Result<String, String> {
    let Some(want) = requested.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(default_account(sa));
    };
    if let Some(a) = sa.accounts.iter().find(|a| a.id == want) {
        return Ok(a.id.clone());
    }
    let lower = want.to_lowercase();
    if let Some(a) = sa.accounts.iter().find(|a| a.label.to_lowercase() == lower) {
        return Ok(a.id.clone());
    }
    // `main` always names the first slot, even before it is registered.
    if want == MAIN_ACCOUNT && sa.accounts.is_empty() {
        return Ok(MAIN_ACCOUNT.into());
    }
    let known: Vec<String> = sa.accounts.iter().map(|a| format!("{} ({})", a.id, a.label)).collect();
    Err(format!(
        "{service} has no account \"{want}\"; accounts: {}",
        if known.is_empty() { "none connected".into() } else { known.join(", ") }
    ))
}

/// Id for a newly added account: `main` when the service has none, else the
/// first free `a<N>` (N from 2, matching the "Account N" default label).
pub fn next_account_id(sa: &ServiceAccounts) -> String {
    if sa.accounts.is_empty() {
        return MAIN_ACCOUNT.into();
    }
    (2..)
        .map(|n| format!("a{n}"))
        .find(|id| !sa.accounts.iter().any(|a| &a.id == id))
        .unwrap_or_else(|| "a99".into())
}

/// "Account N" for an account the user has not named. N comes from the id
/// (`main` is 1, `a3` is 3), not from how many accounts exist: after a
/// disconnect the count drops while ids keep climbing, so counting handed a
/// new account the same label as a surviving one. Skips a label already taken.
fn default_account_label(sa: &ServiceAccounts, id: &str) -> String {
    let mut n: usize = if id == MAIN_ACCOUNT {
        1
    } else {
        id.strip_prefix('a').and_then(|d| d.parse().ok()).unwrap_or(sa.accounts.len() + 1)
    };
    loop {
        let label = format!("Account {n}");
        if !sa.accounts.iter().any(|a| a.id != id && a.label == label) {
            return label;
        }
        n += 1;
    }
}

/// Register an account (a typed label renames an existing one). The first
/// account becomes the default. Returns the account's label.
pub fn register_account(sa: &mut ServiceAccounts, id: &str, label: Option<&str>, now: i64) -> String {
    let typed = label.map(str::trim).filter(|l| !l.is_empty());
    if let Some(a) = sa.accounts.iter_mut().find(|a| a.id == id) {
        if let Some(l) = typed {
            a.label = l.to_string();
            a.user_label = true;
        }
        return a.label.clone();
    }
    let label = typed.map(String::from).unwrap_or_else(|| default_account_label(sa, id));
    sa.accounts.push(Account { id: id.into(), label: label.clone(), created_at: now, user_label: typed.is_some() });
    if sa.default.is_none() {
        sa.default = Some(id.into());
    }
    label
}

/// Drop an account; the default moves to the first remaining one.
pub fn remove_account(sa: &mut ServiceAccounts, id: &str) {
    sa.accounts.retain(|a| a.id != id);
    if sa.default.as_deref() == Some(id) || sa.accounts.is_empty() {
        sa.default = sa.accounts.first().map(|a| a.id.clone());
    }
}

/// Make sure a service's stored entry exists before editing it, carrying over
/// the implied `main` account of a pre-accounts connection.
fn materialize(file: &mut AccountsFile, m: &Value, names: &BTreeSet<String>) -> String {
    let id = m["id"].as_str().unwrap_or_default().to_string();
    let eff = effective_accounts(file, m, names);
    file.services.insert(id.clone(), eff);
    id
}

/// Every account-scoped vault name of one account (credentials, refresh
/// token, username, instance URL, connect params). The per-service OAuth app
/// is not in here.
fn account_secret_names(m: &Value, account: &str) -> Vec<String> {
    let base = secret_name(m);
    let mut out: Vec<String> = credential_secrets(m);
    out.push(format!("{base}_REFRESH"));
    out.push(format!("{base}_USER"));
    if let Some(b) = m["base_url_secret"].as_str() {
        out.push(b.to_string());
    }
    if let Some(cps) = m["connect_params"].as_array() {
        for cp in cps {
            out.push(connect_param_secret_name(m, cp["name"].as_str().unwrap_or_default()));
        }
    }
    out.into_iter().map(|n| account_secret(&n, account)).collect()
}

/// An OAuth app credential (`which` = `CLIENT_ID` or `CLIENT_SECRET`): the
/// account's own if one was ever set for it, else the service's.
pub fn oauth_app_value(m: &Value, account: &str, which: &str) -> Option<String> {
    let base = format!("{}_{which}", secret_name(m));
    if account != MAIN_ACCOUNT {
        if let Some(v) = secret_value(&account_secret(&base, account)) {
            return Some(v);
        }
    }
    secret_value(&base)
}

/// Connected means EVERY vault part the manifest needs is present for this
/// account: every credential secret, the basic-auth username
/// (`<SECRET>_USER`), the per-instance base URL (`base_url_secret`) where
/// declared, and every required connect_param.
fn connected_account(m: &Value, account: &str, names: &BTreeSet<String>) -> bool {
    let has = |n: &str| names.contains(&account_secret(n, account));
    let creds = credential_secrets(m);
    if creds.is_empty() || creds.iter().any(|s| s.is_empty() || !has(s)) {
        return false;
    }
    if m["auth"]["kind"].as_str() == Some("basic") && !has(&format!("{}_USER", secret_name(m))) {
        return false;
    }
    if let Some(base) = m["base_url_secret"].as_str() {
        if !has(base) {
            return false;
        }
    }
    if let Some(cps) = m["connect_params"].as_array() {
        for cp in cps {
            let name = cp["name"].as_str().unwrap_or_default();
            if cp["required"].as_bool().unwrap_or(true) && !has(&connect_param_secret_name(m, name)) {
                return false;
            }
        }
    }
    true
}

/// Any account of the service connected.
fn connected_any(m: &Value, file: &AccountsFile, names: &BTreeSet<String>) -> bool {
    connected_account(m, MAIN_ACCOUNT, names)
        || effective_accounts(file, m, names)
            .accounts
            .iter()
            .any(|a| connected_account(m, &a.id, names))
}

/// Domains covered by connectors that are currently connected (every required
/// secret present for at least one account; see `connected_account`). Browser
/// capture uses this to skip `dom_text` capture on services Even Connect
/// already reaches first-party. "Enabled" here means connected-with-secrets: a
/// connector that is installed but not yet given credentials does not count.
/// Domains come from the manifest's `domain` field (a lowercase hostname; null
/// for a few).
#[allow(dead_code)]
pub fn enabled_connector_domains() -> Vec<String> {
    let names = super::connect_vault::names();
    let file = read_accounts();
    manifests()
        .iter()
        .filter(|m| connected_any(m, &file, &names))
        .filter_map(|m| m["domain"].as_str().map(str::to_lowercase))
        .collect()
}

/// The effective base URL for calls: the vaulted instance URL when the
/// manifest declares one (its own base_url is just a placeholder then).
fn effective_base(m: &Value, account: &str) -> Result<String, String> {
    if let Some(name) = m["base_url_secret"].as_str() {
        let base = secret_value(&account_secret(name, account))
            .ok_or("instance URL not set; reconnect the service")?;
        if !base.starts_with("https://") && !base.starts_with("http://127.0.0.1") {
            return Err(format!("instance URL must be https (got {base})"));
        }
        return Ok(base.trim_end_matches('/').to_string());
    }
    Ok(m["base_url"].as_str().unwrap_or_default().trim_end_matches('/').to_string())
}

/// The accounts of one service for the UI and the runtime: id, label,
/// created_at, connected, default. Never a value.
fn accounts_json(m: &Value, file: &AccountsFile, names: &BTreeSet<String>) -> (Vec<Value>, Option<String>) {
    let sa = effective_accounts(file, m, names);
    if sa.accounts.is_empty() {
        return (Vec::new(), None);
    }
    let def = default_account(&sa);
    let list = sa
        .accounts
        .iter()
        .map(|a| {
            json!({
                "id": a.id,
                "label": a.label,
                "createdAt": a.created_at,
                "connected": connected_account(m, &a.id, names),
                "default": a.id == def,
            })
        })
        .collect();
    (list, Some(def))
}

/// Every service with accounts, for the bridge `/connect/accounts` route.
pub fn accounts_overview() -> Value {
    let names = super::connect_vault::names();
    let file = read_accounts();
    let mut out = serde_json::Map::new();
    for m in manifests() {
        let (list, def) = accounts_json(&m, &file, &names);
        if !list.is_empty() {
            out.insert(
                m["id"].as_str().unwrap_or_default().to_string(),
                json!({ "default": def, "accounts": list }),
            );
        }
    }
    json!({ "ok": true, "services": out })
}

/// Resolve an account of a service by id or label (bridge + commands).
pub fn resolve_service_account(service: &str, requested: Option<&str>) -> Result<String, String> {
    let m = manifest(service)?;
    let names = super::connect_vault::names();
    let sa = effective_accounts(&read_accounts(), &m, &names);
    resolve_account(service, &sa, requested)
}

/// Record that an account now holds credentials (the first one becomes the
/// default). A typed label is kept as the user's.
fn note_account(m: &Value, account: &str, label: Option<&str>) -> Result<(), String> {
    let names = super::connect_vault::names();
    update_accounts(|f| {
        let id = materialize(f, m, &names);
        if let Some(sa) = f.services.get_mut(&id) {
            register_account(sa, account, label, now_unix());
        }
    })
}

// ---------- pending connect flows ----------

#[derive(Clone)]
struct Pending {
    service: String,
    state: String, // pending | verifying | verified | saved | failed
    error: Option<String>,
    // The account this flow fills (`main` for a first connect), and the label
    // the user asked for, if any.
    account: String,
    label: Option<String>,
    // OAuth flows only: the CSRF/capability state, PKCE verifier, and the
    // loopback redirect the provider will call back.
    oauth_state: Option<String>,
    verifier: Option<String>,
    redirect_uri: Option<String>,
}

fn pendings() -> &'static Mutex<HashMap<String, Pending>> {
    static P: std::sync::OnceLock<Mutex<HashMap<String, Pending>>> = std::sync::OnceLock::new();
    P.get_or_init(|| Mutex::new(HashMap::new()))
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn emit_status(app: &AppHandle, handle: &str, p: &Pending) {
    let _ = app.emit(
        "even-connect-status",
        json!({ "handle": handle, "service": p.service, "account": p.account, "state": p.state, "error": p.error }),
    );
}

/// Which account a connect flow fills: a fresh one when adding, else the one
/// asked for (id or label), else the default (`main` on a first connect).
fn target_account(m: &Value, service: &str, account: Option<&str>, add: bool) -> Result<String, String> {
    let names = super::connect_vault::names();
    let sa = effective_accounts(&read_accounts(), m, &names);
    if add {
        Ok(next_account_id(&sa))
    } else {
        resolve_account(service, &sa, account)
    }
}

/// The label a flow shows for its account: the stored one, else the label
/// the account will get ("Account N").
fn flow_account_label(m: &Value, account: &str) -> String {
    let names = super::connect_vault::names();
    let sa = effective_accounts(&read_accounts(), m, &names);
    sa.accounts
        .iter()
        .find(|a| a.id == account)
        .map(|a| a.label.clone())
        .unwrap_or_else(|| default_account_label(&sa, account))
}

/// Start the interactive connect flow: register a handle, and tell the
/// frontend to open the key page in the in-app browser and raise the secure
/// key dialog. Called from the bridge (agent-initiated) and from the catalog
/// UI's Connect button. `add` connects another account of the service;
/// `account` reconnects one (id or label); neither means the default.
pub fn begin(
    app: &AppHandle,
    service: &str,
    account: Option<&str>,
    add: bool,
    label: Option<&str>,
) -> Result<String, String> {
    let m = manifest(service)?;
    let target = target_account(&m, service, account, add)?;
    let label = label.map(str::trim).filter(|l| !l.is_empty()).map(String::from);
    let account_fields = json!({
        "account": target,
        "accountLabel": label.clone().unwrap_or_else(|| flow_account_label(&m, &target)),
        "addAccount": add,
        "identity": m["identity"].is_object(),
    });
    // OAuth2 services take the browser-consent path. Bring-your-own-app: the
    // user registers their OWN OAuth app and their client_id/secret live on
    // this device, so the whole flow is device-to-provider with nothing on
    // Even's cloud. If they have not entered their app yet, ask for it first.
    // A second account reuses the service's app.
    if m["auth"]["kind"].as_str() == Some("oauth2") {
        if oauth_app_value(&m, &target, "CLIENT_ID").is_some() {
            return oauth_begin(app, service, &m, &target, label);
        }
        let handle = new_handle();
        pendings().lock().unwrap_or_else(|e| e.into_inner()).insert(
            handle.clone(),
            Pending {
                service: service.to_string(),
                state: "need_app".into(),
                error: None,
                account: target.clone(),
                label: label.clone(),
                oauth_state: None,
                verifier: None,
                redirect_uri: None,
            },
        );
        let redirect = crate::bridge::origin(app)
            .map(|o| format!("{o}/connect/callback"))
            .unwrap_or_default();
        let mut ev = json!({
            "handle": handle,
            "service": service,
            "name": m["name"].as_str().unwrap_or(service),
            "authKind": "oauth2",
            "needsApp": true,
            "provider": m["oauth"]["provider"].as_str(),
            "registerUrl": m["key_guide"]["url"].as_str().unwrap_or(""),
            "steps": m["key_guide"]["steps"].clone(),
            "redirectUri": redirect,
            "setupNote": m["oauth"]["setup_note"].as_str(),
        });
        merge(&mut ev, &account_fields);
        let _ = app.emit("even-connect-begin", ev);
        return Ok(handle);
    }
    let handle = new_handle();
    pendings().lock().unwrap_or_else(|e| e.into_inner()).insert(
        handle.clone(),
        Pending {
            service: service.to_string(),
            state: "pending".into(),
            error: None,
            account: target.clone(),
            label,
            oauth_state: None,
            verifier: None,
            redirect_uri: None,
        },
    );
    let mut ev = json!({
        "handle": handle,
        "service": service,
        "name": m["name"].as_str().unwrap_or(service),
        "url": m["key_guide"]["url"].as_str().unwrap_or(""),
        "steps": m["key_guide"]["steps"].clone(),
        "keyHint": m["key_guide"]["key_hint"].as_str().unwrap_or(""),
        "authKind": m["auth"]["kind"].as_str().unwrap_or("api_key"),
        "usernameLabel": m["auth"]["username_label"].as_str(),
        "keyLabel": m["auth"]["key_label"].as_str(),
        "needsBaseUrl": m["base_url_secret"].as_str().is_some(),
        "baseUrlHint": m["base_url_hint"].as_str(),
        // For `multi`: the fields the dialog renders, one per credential.
        "credentials": m["auth"]["credentials"].as_array().map(|cs| {
            cs.iter().map(|c| json!({
                "secret": c["secret"],
                "label": c["label"],
            })).collect::<Vec<_>>()
        }),
        // Non-secret tenant fields collected at connect time.
        "connectParams": m["connect_params"].as_array().map(|cps| {
            cps.iter().map(|cp| json!({
                "name": cp["name"],
                "label": cp["label"],
                "hint": cp["hint"].as_str(),
                "required": cp["required"].as_bool().unwrap_or(true),
            })).collect::<Vec<_>>()
        }),
    });
    merge(&mut ev, &account_fields);
    let _ = app.emit("even-connect-begin", ev);
    note_org_event(&format!("connect:{service}:begin"), LedgerDecision::Allowed, None, now_unix());
    Ok(handle)
}

fn merge(into: &mut Value, from: &Value) {
    if let (Some(a), Some(b)) = (into.as_object_mut(), from.as_object()) {
        for (k, v) in b {
            a.insert(k.clone(), v.clone());
        }
    }
}

fn new_handle() -> String {
    format!(
        "c{:x}",
        SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0)
    )
}

/// Start the OAuth authorization-code flow (docs/even-connect-design.md §5.4):
/// PKCE + state, a loopback redirect on the bridge, the authorize URL built by
/// the broker (which holds the client_id/scopes), opened in Even's browser. The
/// provider redirects back to `<bridge>/connect/callback`, captured by
/// `oauth_callback`. Tokens are exchanged through the broker and never touch an
/// agent.
fn oauth_begin(
    app: &AppHandle,
    service: &str,
    m: &Value,
    account: &str,
    label: Option<String>,
) -> Result<String, String> {
    let origin = crate::bridge::origin(app)
        .ok_or("the Even bridge is not ready yet; try again in a moment")?;
    let redirect_uri = format!("{origin}/connect/callback");
    let (verifier, challenge) = crate::integrations::connect_oauth::pkce();
    let oauth_state = crate::integrations::connect_oauth::gen_state();
    if oauth_state.is_empty() || verifier.is_empty() {
        return Err("could not generate secure OAuth parameters".into());
    }
    let authorize_url = crate::integrations::connect_oauth::authorize_url(
        service,
        account,
        &redirect_uri,
        &oauth_state,
        &challenge,
    )?;

    let handle = new_handle();
    let account_label = label.clone().unwrap_or_else(|| flow_account_label(m, account));
    pendings().lock().unwrap_or_else(|e| e.into_inner()).insert(
        handle.clone(),
        Pending {
            service: service.to_string(),
            state: "pending".into(),
            error: None,
            account: account.to_string(),
            label,
            oauth_state: Some(oauth_state),
            verifier: Some(verifier),
            redirect_uri: Some(redirect_uri),
        },
    );
    let _ = app.emit(
        "even-connect-begin",
        json!({
            "handle": handle,
            "service": service,
            "name": m["name"].as_str().unwrap_or(service),
            "url": authorize_url, // the dialog opens this and waits for the callback
            "authKind": "oauth2",
            "account": account,
            "accountLabel": account_label,
            "identity": m["identity"].is_object(),
        }),
    );
    note_org_event(&format!("connect:{service}:oauth_begin"), LedgerDecision::Allowed, None, now_unix());
    Ok(handle)
}

/// Loopback landing for the OAuth redirect. Called by the bridge (pre-auth,
/// gated by the `state` param). Matches the pending flow, exchanges the code
/// through the broker, stores the tokens, and returns an HTML page for the
/// browser tab. Never returns an error to the caller; failures render in the
/// page and mark the pending flow failed.
pub fn oauth_callback(app: &AppHandle, raw_url: &str) -> String {
    let params = parse_query(raw_url);
    let get = |k: &str| params.iter().find(|(pk, _)| pk == k).map(|(_, v)| v.clone());

    // Find the pending flow by state (which is also the capability that let
    // this unauthenticated request through).
    let state = get("state").unwrap_or_default();
    let entry = {
        let map = pendings().lock().unwrap_or_else(|e| e.into_inner());
        map.iter()
            .find(|(_, p)| p.oauth_state.as_deref() == Some(state.as_str()) && !state.is_empty())
            .map(|(h, p)| (h.clone(), p.clone()))
    };
    let Some((handle, pending)) = entry else {
        return callback_html(false, "This authorization link is unrecognized or expired. Start the connect again from Even.");
    };

    let finish = |ok: bool, err: Option<String>| {
        let mut map = pendings().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(p) = map.get_mut(&handle) {
            p.state = if ok { "verified".into() } else { "failed".into() };
            p.error = err.clone();
            emit_status(app, &handle, p);
        }
        let decision = if ok { LedgerDecision::Allowed } else { LedgerDecision::Denied };
        let area = format!("connect:{}:oauth_{}", pending.service, if ok { "verified" } else { "callback" });
        note_org_event(&area, decision, err, now_unix());
    };

    if let Some(err) = get("error") {
        let desc = get("error_description").unwrap_or(err);
        finish(false, Some(format!("the provider denied authorization: {desc}")));
        return callback_html(false, "Authorization was denied. You can close this tab.");
    }
    let Some(code) = get("code") else {
        finish(false, Some("no authorization code in the callback".into()));
        return callback_html(false, "No authorization code was returned. You can close this tab.");
    };
    let redirect_uri = pending.redirect_uri.clone().unwrap_or_default();
    let verifier = pending.verifier.clone().unwrap_or_default();
    match crate::integrations::connect_oauth::exchange(
        &pending.service,
        &pending.account,
        &code,
        &redirect_uri,
        &verifier,
    ) {
        Ok(()) => {
            if let Ok(m) = manifest(&pending.service) {
                let _ = note_account(&m, &pending.account, pending.label.as_deref());
                identify_in_background(app, m, pending.account.clone());
            }
            finish(true, None);
            callback_html(true, "You are connected. Return to Even; you can close this tab.")
        }
        Err(e) => {
            finish(false, Some(e));
            callback_html(false, "Could not complete the connection. Return to Even and try again.")
        }
    }
}

fn callback_html(ok: bool, message: &str) -> String {
    let (title, color) = if ok { ("Connected", "#47ff9c") } else { ("Connection failed", "#ff747c") };
    format!(
        "<!doctype html><html><head><meta charset=\"utf-8\"><title>Even Connect</title>\
<style>body{{background:#060f16;color:#e6f0f4;font-family:system-ui,sans-serif;display:grid;place-content:center;min-height:100vh;margin:0;text-align:center}}\
h1{{color:{color};font-size:20px;margin:0 0 8px}}p{{color:#839aa4;font-size:14px;max-width:32ch}}</style></head>\
<body><div><h1>{title}</h1><p>{message}</p></div></body></html>"
    )
}

/// Minimal query-string parser with percent-decoding (no url crate dependency).
fn parse_query(raw_url: &str) -> Vec<(String, String)> {
    let Some(qs) = raw_url.split_once('?').map(|(_, q)| q) else {
        return Vec::new();
    };
    qs.split('&')
        .filter(|p| !p.is_empty())
        .map(|pair| {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            (percent_decode(k), percent_decode(v))
        })
        .collect()
}

fn percent_decode(s: &str) -> String {
    let bytes = s.replace('+', " ");
    let bytes = bytes.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(b) = u8::from_str_radix(&format!("{}{}", bytes[i + 1] as char, bytes[i + 2] as char), 16) {
                out.push(b);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

pub fn status(handle: &str) -> Value {
    match pendings().lock().unwrap_or_else(|e| e.into_inner()).get(handle) {
        Some(p) => json!({ "ok": true, "state": p.state, "service": p.service, "account": p.account, "error": p.error }),
        None => json!({ "ok": true, "state": "unknown" }),
    }
}

/// The secure path: the ConnectKeyDialog submits the credential parts here.
/// They are stored and verified without ever entering an agent context.
/// `key` fills the single secret for api_key/oauth2/basic; `secrets` (a map of
/// credential secret name to value) fills a `multi` service. Everything lands
/// under the flow's account.
#[allow(clippy::too_many_arguments)]
pub fn submit_key(
    app: &AppHandle,
    handle: &str,
    key: Option<&str>,
    secrets: Option<&HashMap<String, String>>,
    username: Option<&str>,
    base_url: Option<&str>,
    connect_params: Option<&HashMap<String, String>>,
    label: Option<&str>,
) -> Result<(), String> {
    let (service, account, flow_label) = {
        let mut map = pendings().lock().unwrap_or_else(|e| e.into_inner());
        let p = map.get_mut(handle).ok_or("unknown or expired connect handle")?;
        p.state = "verifying".into();
        (p.service.clone(), p.account.clone(), p.label.clone())
    };
    let m = manifest(&service)?;
    let values = collect_values(&m, key, secrets, connect_params)?;
    store_parts(&m, &account, &values, username, base_url)?;
    let label = label.map(String::from).or(flow_label);
    note_account(&m, &account, label.as_deref())?;
    let app = app.clone();
    let handle = handle.to_string();
    // Verify off the main thread: it is a network round-trip.
    std::thread::spawn(move || {
        let result = verify(&m, &account);
        if result.is_ok() {
            apply_identity(&m, &account);
            let _ = app.emit("even-connect-changed", json!({}));
        }
        let mut map = pendings().lock().unwrap_or_else(|e| e.into_inner());
        if let Some(p) = map.get_mut(&handle) {
            match &result {
                Ok(true) => {
                    p.state = "verified".into();
                    p.error = None;
                    note_org_event(
                        &format!("connect:{}:verified", p.service),
                        LedgerDecision::Allowed,
                        None,
                        now_unix(),
                    );
                }
                Ok(false) => {
                    p.state = "saved".into();
                    p.error = None;
                    note_org_event(
                        &format!("connect:{}:saved", p.service),
                        LedgerDecision::Allowed,
                        None,
                        now_unix(),
                    );
                }
                Err(e) => {
                    p.state = "failed".into();
                    p.error = Some(e.clone());
                    note_org_event(
                        &format!("connect:{}:verify", p.service),
                        LedgerDecision::Denied,
                        Some(e.clone()),
                        now_unix(),
                    );
                }
            }
            emit_status(&app, &handle, p);
        }
    });
    Ok(())
}

/// Resolve the credential values to store from the submitted key/secrets,
/// validating that every required credential is present and non-empty.
/// Returns base (unsuffixed) names; store_parts maps them onto the account.
fn collect_values(
    m: &Value,
    key: Option<&str>,
    secrets: Option<&HashMap<String, String>>,
    connect_params: Option<&HashMap<String, String>>,
) -> Result<BTreeMap<String, String>, String> {
    let mut out = BTreeMap::new();
    if m["auth"]["kind"].as_str() == Some("multi") {
        let provided = secrets.ok_or("this service needs several credentials")?;
        for cred in m["auth"]["credentials"].as_array().cloned().unwrap_or_default() {
            let name = cred["secret"].as_str().unwrap_or_default().to_string();
            let label = cred["label"].as_str().unwrap_or(&name).to_string();
            let v = provided.get(&name).map(|s| s.trim()).unwrap_or("");
            if v.is_empty() {
                return Err(format!("{label} is required"));
            }
            out.insert(name, v.to_string());
        }
    } else {
        let k = key.map(str::trim).unwrap_or_default();
        if k.is_empty() {
            return Err("empty key".into());
        }
        out.insert(secret_name(m), k.to_string());
    }
    // Store connect_param values under derived secret names.
    if let Some(cps) = m["connect_params"].as_array() {
        let provided = connect_params.ok_or("connect_params not sent but manifest declares them")?;
        for cp in cps {
            let name = cp["name"].as_str().unwrap_or_default();
            let label = cp["label"].as_str().unwrap_or(name);
            let v = provided.get(name).map(|s| s.trim()).unwrap_or("");
            let required = cp["required"].as_bool().unwrap_or(true);
            if required && v.is_empty() {
                return Err(format!("{label} is required"));
            }
            if !v.is_empty() {
                out.insert(connect_param_secret_name(m, name), v.to_string());
            }
        }
    }
    Ok(out)
}

/// Store every credential part a manifest needs for one account, validating
/// the shape.
fn store_parts(
    m: &Value,
    account: &str,
    values: &BTreeMap<String, String>,
    username: Option<&str>,
    base_url: Option<&str>,
) -> Result<(), String> {
    if m["auth"]["kind"].as_str() == Some("basic") {
        let user = username.map(str::trim).unwrap_or_default();
        if user.is_empty() {
            let label = m["auth"]["username_label"].as_str().unwrap_or("username");
            return Err(format!("{label} is required for this service"));
        }
        set_secret(&account_secret(&format!("{}_USER", secret_name(m)), account), user)?;
    }
    if let Some(base_name) = m["base_url_secret"].as_str() {
        let base = base_url.map(str::trim).unwrap_or_default().trim_end_matches('/').to_string();
        if !base.starts_with("https://") {
            return Err("the instance URL is required and must start with https://".into());
        }
        set_secret(&account_secret(base_name, account), &base)?;
    }
    for (name, value) in values {
        set_secret(&account_secret(name, account), value)?;
    }
    Ok(())
}

/// Run the manifest's `verify` tool (a cheap read-only GET) with the stored
/// secret. Returns `Ok(true)` if the API check passed, `Ok(false)` if no
/// verify tool is declared (key stored but not validated), or `Err` on failure.
fn verify(m: &Value, account: &str) -> Result<bool, String> {
    let Some(vtool) = m["verify"]["tool"].as_str() else {
        return Ok(false); // no verify declared: stored but not checked
    };
    run_get(m, account, vtool, m["verify"]["arguments"].as_object()).map(|_| true)
}

/// The account's identity (an email, a display name) via the manifest's
/// optional `identity` block: `{ "tool": "<GET tool>", "path": "a.b" }`, where
/// `path` may also be a list of fallbacks tried in order.
fn identify(m: &Value, account: &str) -> Option<String> {
    let idb = &m["identity"];
    let tool = idb["tool"].as_str()?;
    let body = run_get(m, account, tool, idb["arguments"].as_object()).ok()?;
    let v: Value = serde_json::from_str(&body).ok()?;
    identity_from(&v, &idb["path"])
}

/// Pure half of `identify`: the first non-empty string at any of the paths.
fn identity_from(v: &Value, path: &Value) -> Option<String> {
    let paths: Vec<&str> = match path {
        Value::String(s) => vec![s.as_str()],
        Value::Array(a) => a.iter().filter_map(|p| p.as_str()).collect(),
        _ => return None,
    };
    paths.into_iter().find_map(|p| {
        let mut cur = v;
        for part in p.split('.') {
            cur = match part.parse::<usize>() {
                Ok(i) if cur.is_array() => cur.get(i)?,
                _ => cur.get(part)?,
            };
        }
        cur.as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(80).collect())
    })
}

/// Label the account from its identity unless the user named it.
fn apply_identity(m: &Value, account: &str) {
    let Some(label) = identify(m, account) else { return };
    let service = m["id"].as_str().unwrap_or_default().to_string();
    let _ = update_accounts(|f| {
        if let Some(a) = f
            .services
            .get_mut(&service)
            .and_then(|sa| sa.accounts.iter_mut().find(|a| a.id == account))
        {
            if !a.user_label {
                a.label = label;
            }
        }
    });
}

fn identify_in_background(app: &AppHandle, m: Value, account: String) {
    if !m["identity"].is_object() {
        return;
    }
    let app = app.clone();
    std::thread::spawn(move || {
        apply_identity(&m, &account);
        let _ = app.emit("even-connect-changed", json!({}));
    });
}

/// Run one of the manifest's GET tools with an account's stored credentials
/// and return the response body. Supports path/query args; that covers every
/// verify and identity call, and keeps this from re-growing the Node
/// runtime's request builder in Rust.
fn run_get(
    m: &Value,
    account: &str,
    tool_name: &str,
    args: Option<&serde_json::Map<String, Value>>,
) -> Result<String, String> {
    let tool = m["tools"]
        .as_array()
        .and_then(|ts| ts.iter().find(|t| t["name"].as_str() == Some(tool_name)))
        .ok_or_else(|| format!("tool {tool_name} not in manifest"))?;
    if tool["method"].as_str() != Some("GET") {
        return Err(format!("{tool_name} must be a GET"));
    }
    let secret = |name: &str| secret_value(&account_secret(name, account));

    let mut path = tool["path"].as_str().unwrap_or("/").to_string();
    let mut query: Vec<(String, String)> = Vec::new();
    if let Some(args) = args {
        for (k, v) in args {
            let sv = match v {
                Value::String(s) => s.clone(),
                other => other.to_string(),
            };
            let loc = tool["params"][k]["in"].as_str().unwrap_or("query");
            if loc == "path" {
                path = path.replace(&format!("{{{k}}}"), &sv);
            } else {
                query.push((k.clone(), sv));
            }
        }
    }

    // Normalized credentials for this manifest (single-secret sugar or multi).
    let creds: Vec<Value> = if m["auth"]["kind"].as_str() == Some("multi") {
        m["auth"]["credentials"].as_array().cloned().unwrap_or_default()
    } else {
        vec![json!({
            "secret": m["auth"]["secret"],
            "in": m["auth"]["in"].as_str().unwrap_or("header"),
            "header": m["auth"]["header"],
            "query": m["auth"]["query"],
            "path_token": m["auth"]["path_token"],
            "format": m["auth"]["format"],
        })]
    };
    // All the values we'll need to redact from any error body.
    let mut redactions: Vec<String> = Vec::new();

    // Path-token credentials (Telegram) resolve into the path first.
    for c in &creds {
        if c["in"].as_str() == Some("path") {
            if let Some(tok) = c["path_token"].as_str() {
                let value = secret(c["secret"].as_str().unwrap_or_default())
                    .ok_or("credential missing; reconnect the service")?;
                let rendered = c["format"].as_str().unwrap_or("{secret}").replace("{secret}", &value);
                path = path.replace(&format!("{{{tok}}}"), &urlenc(&rendered));
                redactions.push(value);
            }
        }
    }
    if path.contains('{') {
        return Err(format!("{tool_name} has unresolved path params in {path}"));
    }

    let base = effective_base(m, account)?;
    let mut url = format!("{base}{path}");
    if !query.is_empty() {
        let qs: Vec<String> =
            query.iter().map(|(k, v)| format!("{}={}", urlenc(k), urlenc(v))).collect();
        url = format!("{url}?{}", qs.join("&"));
    }

    let mut req = ureq::get(&url).timeout(Duration::from_secs(15));
    if m["auth"]["kind"].as_str() == Some("basic") {
        use base64::Engine as _;
        let value = secret(&secret_name(m)).ok_or("secret vanished before verify")?;
        let user = secret(&format!("{}_USER", secret_name(m)))
            .ok_or("username missing; reconnect the service")?;
        let encoded = base64::engine::general_purpose::STANDARD.encode(format!("{user}:{value}"));
        req = req.set(m["auth"]["header"].as_str().unwrap_or("Authorization"), &format!("Basic {encoded}"));
        redactions.push(value);
    } else {
        for c in &creds {
            let loc = c["in"].as_str().unwrap_or("header");
            if loc == "path" {
                continue; // already applied
            }
            let value = secret(c["secret"].as_str().unwrap_or_default())
                .ok_or("credential missing; reconnect the service")?;
            let rendered = c["format"].as_str().unwrap_or("{secret}").replace("{secret}", &value);
            if loc == "header" {
                req = req.set(c["header"].as_str().unwrap_or("Authorization"), &rendered);
            } else if loc == "query" {
                req = req.query(c["query"].as_str().unwrap_or("key"), &rendered);
            }
            redactions.push(value);
        }
    }

    match req.call() {
        Ok(resp) => Ok(resp.into_string().unwrap_or_default()),
        Err(ureq::Error::Status(code, resp)) => {
            let mut body: String = resp.into_string().unwrap_or_default().chars().take(300).collect();
            // Never leak any credential back out inside an upstream error body.
            for s in &redactions {
                body = body.replace(s, "[redacted]");
            }
            Err(format!("HTTP {code}: {body}"))
        }
        Err(e) => Err(format!("request failed: {e}")),
    }
}

fn urlenc(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

// ---------- catalog for the UI ----------

/// Custom-hook summary for one service, read from the runtime's
/// `~/.even/connect/hooks.json`: (active hook count, update needs review).
/// Active means not shadowed by a shipped tool. Display only; the full
/// merge/review semantics live in the Node runtime.
fn hook_info(hooks: &Value, m: &Value) -> (usize, bool) {
    let Some(entry) = hooks
        .get("services")
        .and_then(|s| s.get(m["id"].as_str().unwrap_or_default()))
    else {
        return (0, false);
    };
    let shipped: Vec<&str> = m["tools"]
        .as_array()
        .map(|ts| ts.iter().filter_map(|t| t["name"].as_str()).collect())
        .unwrap_or_default();
    let stored = entry["tools"].as_array().map(|ts| ts.len()).unwrap_or(0);
    if stored == 0 {
        return (0, false);
    }
    let active = entry["tools"]
        .as_array()
        .map(|ts| {
            ts.iter()
                .filter(|t| t["name"].as_str().is_some_and(|n| !shipped.contains(&n)))
                .count()
        })
        .unwrap_or(0);
    let needs_review = entry["base_version"].as_str() != m["version"].as_str();
    (active, needs_review)
}

pub fn catalog() -> Vec<Value> {
    let hooks: Value = fs::read_to_string(connect_home().join("hooks.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(Value::Null);
    // One read of the name index and the accounts file for the whole catalog.
    let names = super::connect_vault::names();
    let file = read_accounts();
    manifests()
        .iter()
        .map(|m| {
            let (custom_tools, hooks_need_review) = hook_info(&hooks, m);
            let (accounts, default_account) = accounts_json(m, &file, &names);
            json!({
                "id": m["id"],
                "name": m["name"],
                "category": m["category"].as_str().unwrap_or("other"),
                "connected": connected_any(m, &file, &names),
                "accounts": accounts,
                "defaultAccount": default_account,
                "hasIdentity": m["identity"].is_object(),
                "authKind": m["auth"]["kind"].as_str().unwrap_or("api_key"),
                "usernameLabel": m["auth"]["username_label"].as_str(),
                "needsBaseUrl": m["base_url_secret"].as_str().is_some(),
                "baseUrlHint": m["base_url_hint"].as_str(),
                "tools": m["tools"].as_array().map(|t| t.len()).unwrap_or(0),
                "toolNames": m["tools"].as_array().map(|ts| ts.iter().map(|t| t["name"].clone()).collect::<Vec<_>>()).unwrap_or_default(),
                "customTools": custom_tools,
                "hooksNeedReview": hooks_need_review,
                "domain": m["domain"].as_str(),
                "logo": m["logo"].as_str(),
                "useCase": m["use_case"].as_str(),
                "blurb": m["use_case"].as_str().map(|s| s.split(|c| c == '.' || c == ',').next().unwrap_or(s)),
                "docs": m["docs"],
                "keyGuide": m["key_guide"],
                "connectPrompt": m["connect_prompt"],
            })
        })
        .collect()
}

// ---------- tauri commands ----------

#[tauri::command]
pub fn connect_catalog() -> Vec<Value> {
    catalog()
}

/// `add_account` connects another account of the service; `account`
/// reconnects one (id or label); neither means the default account.
#[tauri::command]
pub fn connect_begin(
    app: AppHandle,
    service: String,
    account: Option<String>,
    add_account: Option<bool>,
    label: Option<String>,
) -> Result<String, String> {
    begin(&app, &service, account.as_deref(), add_account.unwrap_or(false), label.as_deref())
}

#[tauri::command]
pub fn connect_status(handle: String) -> Value {
    status(&handle)
}

/// Bring-your-own-app: store the user's own OAuth client_id (and optional
/// secret) on-device, then start the browser consent flow. From here the whole
/// OAuth exchange runs device-to-provider with nothing on Even's cloud. The
/// app belongs to the service, so later accounts reuse it. `account` is the
/// account id the connect flow targets (from its begin event).
#[tauri::command]
pub fn connect_oauth_set_app(
    app: AppHandle,
    service: String,
    client_id: String,
    client_secret: Option<String>,
    account: Option<String>,
    label: Option<String>,
) -> Result<String, String> {
    let m = manifest(&service)?;
    if m["auth"]["kind"].as_str() != Some("oauth2") {
        return Err(format!("{service} is not an OAuth service"));
    }
    let cid = client_id.trim();
    if cid.is_empty() {
        return Err("client ID is required".into());
    }
    let account = match account.as_deref().map(str::trim).filter(|a| !a.is_empty()) {
        Some(a) if valid_account_id(a) => a.to_string(),
        Some(a) => return Err(format!("bad account id {a}")),
        None => resolve_service_account(&service, None)?,
    };
    let secret = secret_name(&m);
    set_secret(&format!("{secret}_CLIENT_ID"), cid)?;
    if let Some(cs) = client_secret.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        set_secret(&format!("{secret}_CLIENT_SECRET"), cs)?;
    }
    // Now that the user's app is on-device, open the provider consent page.
    let label = label.map(|l| l.trim().to_string()).filter(|l| !l.is_empty());
    oauth_begin(&app, &service, &m, &account, label)
}

/// Account ids are short slugs (`main`, `a2`): they become part of keychain
/// item names.
pub fn valid_account_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 32
        && id.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub fn connect_submit_key(
    app: AppHandle,
    handle: String,
    key: Option<String>,
    secrets: Option<HashMap<String, String>>,
    username: Option<String>,
    base_url: Option<String>,
    connect_params: Option<HashMap<String, String>>,
    label: Option<String>,
) -> Result<(), String> {
    submit_key(
        &app,
        &handle,
        key.as_deref(),
        secrets.as_ref(),
        username.as_deref(),
        base_url.as_deref(),
        connect_params.as_ref(),
        label.as_deref(),
    )
}

/// Manual path: set a service's credentials directly from the catalog UI (no
/// agent, no pending handle), for `account` (id or label; omitted = the
/// default). Verifies when the connector has a verify tool (returns the
/// verify error if it fails); otherwise stores the key as saved but not
/// checked.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn connect_set_secret(
    service: String,
    account: Option<String>,
    key: Option<String>,
    secrets: Option<HashMap<String, String>>,
    username: Option<String>,
    base_url: Option<String>,
    connect_params: Option<HashMap<String, String>>,
) -> Result<(), String> {
    let m = manifest(&service)?;
    let account = resolve_service_account(&service, account.as_deref())?;
    let values = collect_values(&m, key.as_deref(), secrets.as_ref(), connect_params.as_ref())?;
    store_parts(&m, &account, &values, username.as_deref(), base_url.as_deref())?;
    note_account(&m, &account, None)?;
    // Async command: runs on the pool, so the blocking verify is fine here.
    match verify(&m, &account) {
        Ok(verified) => {
            apply_identity(&m, &account);
            let what = if verified { "verified" } else { "saved" };
            note_org_event(&format!("connect:{service}:{what}"), LedgerDecision::Allowed, None, now_unix());
            Ok(())
        }
        Err(e) => {
            note_org_event(&format!("connect:{service}:verify"), LedgerDecision::Denied, Some(e.clone()), now_unix());
            Err(e)
        }
    }
}

/// Remove one account's credentials (and the service's OAuth app once no
/// account is left). Returns whether the service still has accounts.
fn disconnect_account(m: &Value, account: &str) -> Result<bool, String> {
    for name in account_secret_names(m, account) {
        super::connect_vault::delete(&name)?;
    }
    let base = secret_name(m);
    if account != MAIN_ACCOUNT {
        // An account-specific OAuth app, if one was ever set.
        super::connect_vault::delete(&account_secret(&format!("{base}_CLIENT_ID"), account))?;
        super::connect_vault::delete(&account_secret(&format!("{base}_CLIENT_SECRET"), account))?;
    }
    let names = super::connect_vault::names();
    let remaining = update_accounts(|f| {
        let id = materialize(f, m, &names);
        let sa = f.services.entry(id).or_default();
        remove_account(sa, account);
        sa.accounts.len()
    })?;
    if remaining == 0 {
        super::connect_vault::delete(&format!("{base}_CLIENT_ID"))?;
        super::connect_vault::delete(&format!("{base}_CLIENT_SECRET"))?;
    }
    Ok(remaining > 0)
}

/// Disconnect one account (id or label), or with no account every account
/// of the service.
#[tauri::command]
pub fn connect_disconnect(service: String, account: Option<String>) -> Result<(), String> {
    let m = manifest(&service)?;
    let targets: Vec<String> = match account.as_deref().map(str::trim).filter(|a| !a.is_empty()) {
        Some(a) => vec![resolve_service_account(&service, Some(a))?],
        None => {
            let names = super::connect_vault::names();
            let mut ids: Vec<String> = effective_accounts(&read_accounts(), &m, &names)
                .accounts
                .into_iter()
                .map(|a| a.id)
                .collect();
            if !ids.iter().any(|i| i == MAIN_ACCOUNT) {
                ids.push(MAIN_ACCOUNT.into()); // stray plain names still go
            }
            ids
        }
    };
    for id in &targets {
        disconnect_account(&m, id)?;
    }
    let what = match account {
        Some(_) => format!("connect:{service}:account_disconnected"),
        None => format!("connect:{service}:disconnected"),
    };
    note_org_event(&what, LedgerDecision::Allowed, None, now_unix());
    Ok(())
}

/// Make an account the service's default (what agents get when they name no
/// account).
#[tauri::command]
pub fn connect_set_default(app: AppHandle, service: String, account: String) -> Result<(), String> {
    let m = manifest(&service)?;
    let id = resolve_service_account(&service, Some(&account))?;
    let names = super::connect_vault::names();
    update_accounts(|f| {
        let sid = materialize(f, &m, &names);
        if let Some(sa) = f.services.get_mut(&sid) {
            sa.default = Some(id.clone());
        }
    })?;
    note_org_event(&format!("connect:{service}:default_account"), LedgerDecision::Allowed, None, now_unix());
    let _ = app.emit("even-connect-changed", json!({}));
    Ok(())
}

/// Rename an account. A typed name sticks: identity lookups never replace it.
#[tauri::command]
pub fn connect_rename_account(app: AppHandle, service: String, account: String, label: String) -> Result<(), String> {
    let m = manifest(&service)?;
    let id = resolve_service_account(&service, Some(&account))?;
    let label = label.trim().to_string();
    if label.is_empty() {
        return Err("the account name cannot be empty".into());
    }
    let names = super::connect_vault::names();
    update_accounts(|f| {
        let sid = materialize(f, &m, &names);
        if let Some(sa) = f.services.get_mut(&sid) {
            register_account(sa, &id, Some(&label), now_unix());
        }
    })?;
    let _ = app.emit("even-connect-changed", json!({}));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_query_decodes_pairs() {
        let q = parse_query("http://127.0.0.1:9/connect/callback?code=abc%2F123&state=xy%20z&empty=");
        let get = |k: &str| q.iter().find(|(pk, _)| pk == k).map(|(_, v)| v.clone());
        assert_eq!(get("code").as_deref(), Some("abc/123"));
        assert_eq!(get("state").as_deref(), Some("xy z"));
        assert_eq!(get("empty").as_deref(), Some(""));
    }

    #[test]
    fn parse_query_handles_no_query() {
        assert!(parse_query("http://x/callback").is_empty());
    }

    #[test]
    fn percent_decode_plus_and_hex() {
        assert_eq!(percent_decode("a+b%20c"), "a b c");
        assert_eq!(percent_decode("%E2%9C%93"), "\u{2713}"); // checkmark, multi-byte utf8
        assert_eq!(percent_decode("plain"), "plain");
    }

    #[test]
    fn callback_html_reflects_outcome() {
        assert!(callback_html(true, "ok").contains("Connected"));
        assert!(callback_html(false, "no").contains("failed"));
    }

    #[test]
    fn credential_secrets_covers_single_and_multi() {
        let single = json!({"auth": {"kind": "api_key", "secret": "FOO"}});
        assert_eq!(credential_secrets(&single), vec!["FOO".to_string()]);
        let multi = json!({"auth": {"kind": "multi", "secret": "A",
            "credentials": [{"secret": "A"}, {"secret": "B"}]}});
        assert_eq!(credential_secrets(&multi), vec!["A".to_string(), "B".to_string()]);
    }

    fn gmail() -> Value {
        json!({"id": "gmail", "name": "Gmail", "auth": {"kind": "oauth2", "secret": "GMAIL_TOKEN"}})
    }

    fn names(list: &[&str]) -> BTreeSet<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn main_account_keeps_plain_names_others_are_suffixed() {
        assert_eq!(account_secret("GMAIL_TOKEN", MAIN_ACCOUNT), "GMAIL_TOKEN");
        assert_eq!(account_secret("GMAIL_TOKEN", ""), "GMAIL_TOKEN");
        assert_eq!(account_secret("GMAIL_TOKEN_REFRESH", "a2"), "GMAIL_TOKEN_REFRESH::a2");
        let m = json!({"id": "jira", "auth": {"kind": "basic", "secret": "JIRA_TOKEN"},
            "base_url_secret": "JIRA_SITE", "connect_params": [{"name": "project", "label": "P"}]});
        let a2 = account_secret_names(&m, "a2");
        for n in ["JIRA_TOKEN::a2", "JIRA_TOKEN_REFRESH::a2", "JIRA_TOKEN_USER::a2", "JIRA_SITE::a2", "JIRA_PROJECT::a2"] {
            assert!(a2.contains(&n.to_string()), "missing {n} in {a2:?}");
        }
        assert!(account_secret_names(&m, MAIN_ACCOUNT).contains(&"JIRA_SITE".to_string()));
        assert!(valid_account_id("a2") && valid_account_id("main"));
        assert!(!valid_account_id("A2") && !valid_account_id("a:b") && !valid_account_id(""));
    }

    #[test]
    fn connected_is_per_account() {
        let m = gmail();
        let n = names(&["GMAIL_TOKEN::a2"]);
        assert!(!connected_account(&m, MAIN_ACCOUNT, &n));
        assert!(connected_account(&m, "a2", &n));
        let basic = json!({"id": "x", "auth": {"kind": "basic", "secret": "X_KEY"}});
        assert!(!connected_account(&basic, "a2", &names(&["X_KEY::a2", "X_KEY_USER"])));
        assert!(connected_account(&basic, "a2", &names(&["X_KEY::a2", "X_KEY_USER::a2"])));
    }

    #[test]
    fn legacy_connection_is_the_implied_main_account() {
        let m = gmail();
        let file = AccountsFile::default();
        let sa = effective_accounts(&file, &m, &names(&["GMAIL_TOKEN"]));
        assert_eq!(sa.accounts.len(), 1);
        assert_eq!(sa.accounts[0].id, MAIN_ACCOUNT);
        assert_eq!(default_account(&sa), MAIN_ACCOUNT);
        // Nothing stored, nothing implied.
        assert!(effective_accounts(&file, &m, &names(&[])).accounts.is_empty());
        assert_eq!(next_account_id(&sa), "a2");
        assert_eq!(next_account_id(&ServiceAccounts::default()), MAIN_ACCOUNT);
    }

    #[test]
    fn default_labels_follow_the_id_not_the_count() {
        // main + a2, then main is disconnected: the next account is a3 and
        // must not reuse "Account 2".
        let mut sa = ServiceAccounts::default();
        register_account(&mut sa, MAIN_ACCOUNT, None, 1);
        register_account(&mut sa, "a2", None, 2);
        remove_account(&mut sa, MAIN_ACCOUNT);
        let id = next_account_id(&sa);
        assert_eq!(id, "a3");
        assert_eq!(register_account(&mut sa, &id, None, 3), "Account 3");
        // A user label that already says "Account 4" pushes the default past it.
        sa.accounts[0].label = "Account 4".into();
        assert_eq!(register_account(&mut sa, "a4", None, 4), "Account 5");
    }

    #[test]
    fn first_account_is_default_and_default_can_move() {
        let mut sa = ServiceAccounts::default();
        assert_eq!(register_account(&mut sa, MAIN_ACCOUNT, None, 1), "Account 1");
        assert_eq!(register_account(&mut sa, "a2", Some("work@x.com"), 2), "work@x.com");
        assert!(sa.accounts[1].user_label);
        assert_eq!(default_account(&sa), MAIN_ACCOUNT);
        sa.default = Some("a2".into());
        assert_eq!(default_account(&sa), "a2");
        // Removing the default hands it to the first remaining account.
        remove_account(&mut sa, "a2");
        assert_eq!(default_account(&sa), MAIN_ACCOUNT);
        remove_account(&mut sa, MAIN_ACCOUNT);
        assert!(sa.accounts.is_empty() && sa.default.is_none());
        // A stale default that no longer exists falls back to the first account.
        let sa = ServiceAccounts {
            default: Some("gone".into()),
            accounts: vec![Account { id: "a3".into(), label: "L".into(), ..Default::default() }],
        };
        assert_eq!(default_account(&sa), "a3");
    }

    #[test]
    fn resolve_by_id_label_or_default() {
        let mut sa = ServiceAccounts::default();
        register_account(&mut sa, MAIN_ACCOUNT, Some("me@home.com"), 1);
        register_account(&mut sa, "a2", Some("Work"), 2);
        assert_eq!(resolve_account("gmail", &sa, None).unwrap(), MAIN_ACCOUNT);
        assert_eq!(resolve_account("gmail", &sa, Some("  ")).unwrap(), MAIN_ACCOUNT);
        assert_eq!(resolve_account("gmail", &sa, Some("a2")).unwrap(), "a2");
        assert_eq!(resolve_account("gmail", &sa, Some("work")).unwrap(), "a2");
        assert_eq!(resolve_account("gmail", &sa, Some("ME@HOME.COM")).unwrap(), MAIN_ACCOUNT);
        let err = resolve_account("gmail", &sa, Some("nope")).unwrap_err();
        assert!(err.contains("a2 (Work)"), "{err}");
        assert_eq!(next_account_id(&sa), "a3");
    }

    #[test]
    fn identity_reads_first_matching_path() {
        let v = json!({"emailAddress": "me@x.com", "settings": {"dashboard": {"display_name": "Acme"}}, "email": null});
        assert_eq!(identity_from(&v, &json!("emailAddress")).as_deref(), Some("me@x.com"));
        assert_eq!(
            identity_from(&v, &json!(["email", "settings.dashboard.display_name"])).as_deref(),
            Some("Acme")
        );
        assert_eq!(identity_from(&v, &json!("missing.path")), None);
        assert_eq!(identity_from(&json!({"a": [{"b": "x"}]}), &json!("a.0.b")).as_deref(), Some("x"));
    }

    #[test]
    fn accounts_file_round_trips_and_drops_empty_services() {
        let _env = crate::test_env_lock();
        let home = std::env::temp_dir().join(format!("even-acct-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&home);
        fs::create_dir_all(&home).unwrap();
        let old = std::env::var_os("HOME");
        std::env::set_var("HOME", &home);
        let m = gmail();
        note_account(&m, MAIN_ACCOUNT, None).unwrap();
        note_account(&m, "a2", Some("work")).unwrap();
        let f = read_accounts();
        assert_eq!(f.services["gmail"].accounts.len(), 2);
        assert_eq!(f.services["gmail"].default.as_deref(), Some(MAIN_ACCOUNT));
        update_accounts(|f| remove_account(f.services.get_mut("gmail").unwrap(), "a2")).unwrap();
        update_accounts(|f| remove_account(f.services.get_mut("gmail").unwrap(), MAIN_ACCOUNT)).unwrap();
        assert!(!read_accounts().services.contains_key("gmail"));
        match old {
            Some(h) => std::env::set_var("HOME", h),
            None => std::env::remove_var("HOME"),
        }
        let _ = fs::remove_dir_all(&home);
    }
}
