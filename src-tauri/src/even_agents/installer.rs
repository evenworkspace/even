//! Even Agent installer (S2c) — deterministic, namespaced, rollback-safe install.
//!
//! S2c-1 (this slice): the foundation — path layout under `~/.even/agent-packages`,
//! a content-addressed store (CAS) keyed by sha256 digest, the package-namespacing
//! scheme that prevents two packages from clobbering each other's MCP/skill
//! registrations, cross-platform file locking, and the on-disk install-record model
//! + list command.
//!
//! S2c-2 wires the install state machine (verify -> policy -> cache components ->
//! stage -> register into agents.rs with the namespaced names below -> workspace ->
//! active, with rollback). S2c-3 adds component artifact resolution + update/remove.
#![allow(dead_code)]

use fs2::FileExt;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use crate::agents::{
    register_packaged_mcp, register_packaged_skill, unregister_packaged_component, AgentPackageComponentKind,
    AgentPackageOwner,
};
use crate::even_agents::canonical::{canonical_digest, sha256_hex};
use crate::even_agents::manifest::{AgentManifest, ComponentKind};
use crate::even_agents::signing::AgentPackageEnvelope;
use crate::even_agents::verify::{embedded_roots, verify_package, RevocationList, TrustedKey, VerifyContext};

// ---------- paths ----------

fn home() -> Result<PathBuf, String> {
    crate::home_var().map(PathBuf::from).map_err(|e| format!("HOME: {e}"))
}
pub fn root() -> Result<PathBuf, String> {
    Ok(home()?.join(".even").join("agent-packages"))
}
pub fn blobs_dir() -> Result<PathBuf, String> {
    Ok(root()?.join("blobs"))
}
pub fn locks_dir() -> Result<PathBuf, String> {
    Ok(root()?.join("locks"))
}
pub fn installed_dir() -> Result<PathBuf, String> {
    Ok(root()?.join("installed"))
}
fn ensure_dir(p: &Path) -> Result<(), String> {
    fs::create_dir_all(p).map_err(|e| format!("mkdir {}: {e}", p.display()))
}

// ---------- package namespacing ----------
//
// Deterministic, filesystem-safe keys derived from sha256. (Hex, prefix-truncated;
// a cosmetic deviation from the design's base32lower — same determinism + safety,
// avoids an extra dependency.) These keys make every MCP/skill registration name
// unique per (package, version), so installing package B cannot overwrite an entry
// owned by package A.

fn hexdigest(s: &str) -> String {
    sha256_hex(s.as_bytes()).trim_start_matches("sha256:").to_string()
}
pub fn package_key(package_id: &str) -> String {
    hexdigest(package_id)[..12].to_string()
}
pub fn version_key(version: &str, payload_digest: &str) -> String {
    hexdigest(&format!("{version}:{payload_digest}"))[..10].to_string()
}
pub fn sanitize_component_id(id: &str) -> String {
    id.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' })
        .collect()
}
/// The unique on-agent registration name for a package component.
pub fn registration_name(package_id: &str, version: &str, payload_digest: &str, component_id: &str) -> String {
    format!(
        "evenpkg_{}_{}_{}",
        package_key(package_id),
        version_key(version, payload_digest),
        sanitize_component_id(component_id)
    )
}

// ---------- content-addressed store ----------

fn digest_path(digest: &str) -> Result<PathBuf, String> {
    let hexp = digest
        .strip_prefix("sha256:")
        .ok_or_else(|| format!("unsupported digest algorithm: {digest}"))?;
    if hexp.len() != 64 || !hexp.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!("malformed sha256 digest: {digest}"));
    }
    Ok(blobs_dir()?.join("sha256").join(hexp))
}

/// Store bytes in the CAS; returns their "sha256:<hex>" digest. Idempotent.
pub fn cas_put(bytes: &[u8]) -> Result<String, String> {
    let digest = sha256_hex(bytes);
    let path = digest_path(&digest)?;
    if !path.exists() {
        let parent = path.parent().ok_or("cas path has no parent")?;
        ensure_dir(parent)?;
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, bytes).map_err(|e| format!("cas write: {e}"))?;
        fs::rename(&tmp, &path).map_err(|e| format!("cas commit: {e}"))?;
    }
    Ok(digest)
}

/// Read bytes for a digest, verifying integrity (re-hash must equal the digest).
pub fn cas_get(digest: &str) -> Result<Vec<u8>, String> {
    let path = digest_path(digest)?;
    let bytes = fs::read(&path).map_err(|e| format!("cas read {digest}: {e}"))?;
    let actual = sha256_hex(&bytes);
    if actual != digest {
        return Err(format!("CAS integrity failure: stored {actual} != requested {digest}"));
    }
    Ok(bytes)
}

// ---------- per-package file lock ----------

/// Held for the duration of an install/update/remove. Releases on drop (the OS
/// advisory lock is dropped when the file handle closes).
pub struct PackageLock {
    _file: fs::File,
}

pub fn lock_package(package_id: &str) -> Result<PackageLock, String> {
    let dir = locks_dir()?;
    ensure_dir(&dir)?;
    let path = dir.join(format!("{}.lock", package_key(package_id)));
    let file = fs::OpenOptions::new()
        .create(true)
        .write(true)
        .read(true)
        .open(&path)
        .map_err(|e| format!("open lock: {e}"))?;
    FileExt::try_lock_exclusive(&file).map_err(|e| format!("package busy ({package_id}): {e}"))?;
    Ok(PackageLock { _file: file })
}

// ---------- install record ----------

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum InstallState {
    Requested,
    LockAcquired,
    Verified,
    PolicyChecked,
    ComponentsCached,
    Staged,
    Registered,
    WorkspaceCreated,
    Active,
    Completed,
    Failed,
    Removed,
    /// Replaced by a newer install of the same package (components unregistered).
    Superseded,
}

/// Ownership stamp written into the toolset registry so a foreign package cannot
/// overwrite this package's registered MCP/skill entries.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PackageOwner {
    pub package_id: String,
    pub version: String,
    pub payload_digest: String,
    pub component_id: String,
    pub install_id: String,
}

/// One installed component (skill/MCP/stack) of a package, recorded so remove/update can
/// deterministically reconstruct the ownership stamp and un-register exactly what was added.
/// This is also what the per-agent panel reads to show the agent's installed skills/MCPs.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InstalledComponentRecord {
    pub component_id: String,
    pub kind: AgentPackageComponentKind,
    /// The unique on-agent registration name (see `registration_name`).
    pub name: String,
    pub digest: String,
    /// The agents this component was registered into.
    #[serde(default)]
    pub agents: Vec<String>,
}

/// A secret the package declares it needs (from the manifest), persisted so the
/// per-agent panel can show what to provide + whether it's set yet.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RequiredSecretRecord {
    pub secret_ref: String,
    pub name: String,
    pub consumer_component_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_ttl_seconds: Option<u64>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InstallRecord {
    pub install_id: String,
    pub package_id: String,
    pub version: String,
    /// The package's human name + description (from the manifest), so the chat can
    /// build the agent's identity/persona without re-reading the envelope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub payload_digest: String,
    pub package_key: String,
    pub version_key: String,
    pub state: InstallState,
    #[serde(default)]
    pub registered_names: Vec<String>,
    /// Structured per-component records (supersedes registered_names; both populated).
    #[serde(default)]
    pub components: Vec<InstalledComponentRecord>,
    /// Secrets the package declares it needs (for the panel's secrets section).
    #[serde(default)]
    pub secrets_required: Vec<RequiredSecretRecord>,
    pub installed_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed_at: Option<String>,
    /// When superseded, the install_id of the newer install that replaced this one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_by: Option<String>,
    #[serde(default)]
    pub unsigned_local_dev: bool,
    #[serde(default)]
    pub signer_key_ids: Vec<String>,
    /// Normalized capability grants (S4), persisted so the chat launcher can derive the
    /// agent's native permission flags without re-reading the signed manifest. None for
    /// records written before S4 (those launch unrestricted until reinstalled).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy_grants: Option<crate::even_agents::policy::PolicyGrants>,
    /// User-enabled auto mode: this install's chats run with the coding agent's own
    /// permission prompts bypassed instead of the capability allowlist. Off by default;
    /// flipped only by an explicit toggle in the agent's Settings tab, and every flip is
    /// recorded in the audit ledger. Credential-path denies still apply.
    #[serde(default)]
    pub auto_mode: bool,
    /// Names of user-defined secrets for this agent (values live in the OS keychain
    /// under `even-secret://local-keychain/agent/<install_id>/<key>`). Set from the
    /// agent's Settings tab; injected into its chats as `EVEN_SECRET_<KEY>` env vars.
    #[serde(default)]
    pub custom_secrets: Vec<String>,
    /// True when this package is bundled with Even (preinstalled). The UI shows a
    /// neutral "built-in" badge instead of the "unsigned" warning for these.
    #[serde(default)]
    pub builtin: bool,
}

fn install_record_path(package_id: &str, version: &str, payload_digest: &str) -> Result<PathBuf, String> {
    Ok(installed_dir()?
        .join(package_key(package_id))
        .join(version_key(version, payload_digest))
        .join("install.json"))
}

pub fn write_install_record(r: &InstallRecord) -> Result<(), String> {
    let p = install_record_path(&r.package_id, &r.version, &r.payload_digest)?;
    let parent = p.parent().ok_or("record path has no parent")?;
    ensure_dir(parent)?;
    let tmp = p.with_extension("tmp");
    let bytes = serde_json::to_vec_pretty(r).map_err(|e| e.to_string())?;
    fs::write(&tmp, bytes).map_err(|e| format!("write record: {e}"))?;
    fs::rename(&tmp, &p).map_err(|e| format!("commit record: {e}"))
}

pub fn list_install_records() -> Result<Vec<InstallRecord>, String> {
    let dir = installed_dir()?;
    let mut out = Vec::new();
    if !dir.exists() {
        return Ok(out);
    }
    for pk in fs::read_dir(&dir).map_err(|e| e.to_string())? {
        let pk = pk.map_err(|e| e.to_string())?.path();
        if !pk.is_dir() {
            continue;
        }
        for vk in fs::read_dir(&pk).map_err(|e| e.to_string())? {
            let f = vk.map_err(|e| e.to_string())?.path().join("install.json");
            if f.exists() {
                if let Ok(bytes) = fs::read(&f) {
                    if let Ok(r) = serde_json::from_slice::<InstallRecord>(&bytes) {
                        out.push(r);
                    }
                }
            }
        }
    }
    Ok(out)
}

/// List installed Even Agent packages (active install records).
#[tauri::command]
pub fn even_agent_list_packages() -> Result<Vec<InstallRecord>, String> {
    list_install_records()
}

/// Persist an "Always allow" gate approval: add `tool` (an `mcp__<server>__<method>`
/// name) to the install's MCP grants so future calls pass without asking. A legacy
/// record with no grant snapshot starts from EMPTY grants — an approval for one MCP
/// tool must never silently mint filesystem access the package never declared.
pub fn add_mcp_grant(install_id: &str, tool: &str, now_ms: i64) -> Result<(), String> {
    let rest = tool.strip_prefix("mcp__").ok_or("not an MCP tool")?;
    let (server, method) = rest.split_once("__").ok_or("malformed MCP tool name")?;
    let mut rec = list_install_records()?
        .into_iter()
        .find(|r| r.install_id == install_id)
        .ok_or_else(|| format!("no install record for {install_id}"))?;
    let grants = rec
        .policy_grants
        .get_or_insert_with(crate::even_agents::policy::PolicyGrants::default);
    let already = grants
        .mcp_tools
        .iter()
        .any(|t| t.server == server && (t.method == method || t.method == "*" || t.method.is_empty()));
    // Approving an even-memory tool must also open the memory grant, or the
    // bridge keeps refusing and "Always allow" silently does nothing. The grant
    // stays conservative: read modes only, no entity/tier widening, and it is
    // still visible (and revocable) in the agent's grant list.
    if server == "even-memory" {
        let g = grants
            .memory
            .get_or_insert_with(crate::even_agents::policy::MemoryGrant::default);
        let mode = match method {
            "memory_search" => Some("grep"),
            "memory_facts" => Some("facts"),
            "memory_related" => Some("hops"),
            "memory_recall" => Some("semantic"),
            "memory_digest" => Some("digest"),
            _ => None,
        };
        if let Some(m) = mode {
            if !g.modes.iter().any(|x| x == m) {
                g.modes.push(m.to_string());
            }
        }
    }
    if !already {
        grants.mcp_tools.push(crate::even_agents::policy::McpToolGrant {
            server: server.to_string(),
            method: method.to_string(),
            ..Default::default()
        });
        let (pkg, ver, digest) = (rec.package_id.clone(), rec.version.clone(), rec.payload_digest.clone());
        write_install_record(&rec)?;
        crate::even_agents::audit::note_grant_added(install_id, &pkg, &ver, &digest, tool, now_ms);
    } else if server == "even-memory" {
        // The tool grant already existed but the memory mode may be new.
        write_install_record(&rec)?;
    }
    Ok(())
}

/// Flip an install's auto mode: the user-facing "run without asking for permission"
/// toggle in the agent's Settings tab. Persists the record and notes the flip in the
/// audit ledger; the new mode applies from the agent's next message.
#[tauri::command]
pub fn even_agent_set_auto_mode(
    install_id: String,
    enabled: bool,
    now_unix: i64,
) -> Result<InstallRecord, String> {
    let mut rec = list_install_records()?
        .into_iter()
        .find(|r| r.install_id == install_id)
        .ok_or_else(|| format!("no install record for {install_id}"))?;
    if rec.auto_mode != enabled {
        rec.auto_mode = enabled;
        write_install_record(&rec)?;
        crate::even_agents::audit::note_auto_mode(
            &rec.install_id,
            &rec.package_id,
            &rec.version,
            &rec.payload_digest,
            enabled,
            now_unix,
        );
    }
    Ok(rec)
}

/// The install card for an install: the policy sentence derived from the persisted
/// grants, plus a visible notice when auto mode bypasses the allowlist. This is the
/// API the UI reads so a user sees exactly what the enforcer will compile.
#[tauri::command]
pub fn even_agent_install_card(
    install_id: String,
) -> Result<crate::even_agents::policy::InstallCard, String> {
    let rec = list_install_records()?
        .into_iter()
        .find(|r| r.install_id == install_id)
        .ok_or_else(|| format!("no install record for {install_id}"))?;
    Ok(crate::even_agents::policy::install_card(&rec))
}

/// Even's computed compatibility answer for a candidate manifest on every host.
/// The marketplace calls this before install so a host that cannot hold the
/// declared policy is shown as downgraded — never silently rounded up.
#[tauri::command]
pub fn even_agent_compatibility_report(
    manifest_json: String,
) -> Result<Vec<crate::even_agents::policy::CompatibilityReport>, String> {
    use crate::even_agents::manifest::AgentManifest;
    use crate::even_agents::policy::{compatibility_report, Host};
    let m: AgentManifest =
        serde_json::from_str(&manifest_json).map_err(|e| format!("manifest parse error: {e}"))?;
    m.validate()?;
    Ok(Host::ALL
        .iter()
        .map(|h| compatibility_report(&m, *h))
        .collect())
}

/// Native "Browse…" picker for a .even package. Returns the chosen path, or None if
/// cancelled. Cross-OS via rfd (AppKit / Windows IFileDialog / GTK).
#[tauri::command]
pub async fn even_agent_pick_file() -> Result<Option<String>, String> {
    let file = rfd::AsyncFileDialog::new()
        .add_filter("Even Agent package", &["even", "json"])
        .set_title("Open an Even Agent (.even) package")
        .pick_file()
        .await;
    Ok(file.map(|h| h.path().to_string_lossy().into_owned()))
}

/// Load an Even Agent package (.even) from a local file path or an http(s) URL,
/// returning its text — so the UI can load files instead of pasting JSON. Cross-OS
/// (PathBuf + ureq); expands a leading `~/`.
#[tauri::command(async)]
pub fn even_agent_load_source(source: String) -> Result<String, String> {
    let s = source.trim();
    if s.is_empty() {
        return Err("empty source".into());
    }
    if s.starts_with("http://") || s.starts_with("https://") {
        let bytes = fetch_bytes(s)?;
        return String::from_utf8(bytes).map_err(|e| format!("response is not UTF-8: {e}"));
    }
    let path = match s.strip_prefix("~/") {
        Some(rest) => home()?.join(rest),
        None => PathBuf::from(s),
    };
    let meta = fs::metadata(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    if meta.len() > 5_000_000 {
        return Err("file too large (>5MB)".into());
    }
    fs::read_to_string(&path).map_err(|e| format!("read {}: {e}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registration_name_is_deterministic_and_namespaced() {
        let a = registration_name("acme/pr-agent", "1.0.0", "sha256:aa", "github-mcp");
        let b = registration_name("acme/pr-agent", "1.0.0", "sha256:aa", "github-mcp");
        assert_eq!(a, b);
        assert!(a.starts_with("evenpkg_"));
        // different package => different name
        assert_ne!(a, registration_name("acme/other", "1.0.0", "sha256:aa", "github-mcp"));
        // different version => different name
        assert_ne!(a, registration_name("acme/pr-agent", "2.0.0", "sha256:aa", "github-mcp"));
    }

    #[test]
    fn keys_have_expected_shape() {
        assert_eq!(package_key("acme/pr-agent").len(), 12);
        assert_eq!(version_key("1.0.0", "sha256:aa").len(), 10);
        assert_eq!(sanitize_component_id("GitHub.MCP-1"), "github_mcp_1");
    }

    #[test]
    fn digest_path_rejects_bad_digests() {
        assert!(digest_path("md5:abcd").is_err());
        assert!(digest_path("sha256:xyz").is_err());
        assert!(digest_path(&format!("sha256:{}", "a".repeat(64))).is_ok());
    }
}

// ---------- install state machine (S2c-2b) ----------

fn new_install_id() -> Result<String, String> {
    let mut b = [0u8; 16];
    getrandom::getrandom(&mut b).map_err(|e| format!("rng: {e}"))?;
    Ok(hex::encode(b))
}

/// Where the package came from. Unsigned-dev installs are allowed only from a local path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum InstallSource {
    LocalPath,
    Registry,
}

#[derive(Clone, Debug)]
pub struct InstallOptions {
    pub agents: Vec<String>,
    pub enterprise_mode: bool,
    pub allow_unsigned: bool,
    pub unsigned_reason: Option<String>,
    pub source: InstallSource,
    pub roots_extra: Vec<TrustedKey>,
    pub revocation: Option<RevocationList>,
    pub now_unix: i64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "trust", rename_all = "snake_case")]
pub enum TrustOutcome {
    Verified { signer_key_ids: Vec<String>, review_key_ids: Vec<String> },
    UnsignedLocalDev { reason: String },
}

/// Gate for the unsigned-local-dev escape hatch. NEVER weakens verify_package; this only
/// decides whether an UNVERIFIED package may install in non-enterprise local dev.
fn unsigned_dev_allowed(enterprise: bool, allow_unsigned: bool, source: &InstallSource) -> Result<(), String> {
    if enterprise {
        return Err("unsigned install refused in enterprise mode".into());
    }
    if !allow_unsigned {
        return Err("package failed verification and unsigned install is not allowed".into());
    }
    if *source != InstallSource::LocalPath {
        return Err("unsigned install is allowed only from a local source".into());
    }
    Ok(())
}

/// Structural validation for the unsigned path (no signatures): manifest validity, the
/// isolation invariant, payload-digest match over the RAW payload, and component-set match.
pub(crate) fn validate_structure_unsigned(envelope_json: &str) -> Result<AgentPackageEnvelope, String> {
    let root: serde_json::Value =
        serde_json::from_str(envelope_json).map_err(|e| format!("envelope JSON: {e}"))?;
    let env: AgentPackageEnvelope =
        serde_json::from_str(envelope_json).map_err(|e| format!("envelope shape: {e}"))?;
    env.payload.validate()?;
    if env.payload.schema_version != "1" || env.payload.canonicalization_version != "1" {
        return Err("unsupported manifest versions".into());
    }
    if let Some(iso) = &env.payload.isolation {
        if iso.config_namespace == Some(false) {
            return Err("config_namespace must not be false".into());
        }
    }
    let payload_val = root.get("payload").ok_or("missing payload")?;
    let computed = canonical_digest(&payload_val.to_string())?;
    if computed != env.signed.payload_digest {
        return Err(format!("payload digest mismatch: {computed} != {}", env.signed.payload_digest));
    }
    let pset: BTreeSet<String> = env
        .payload
        .components
        .iter()
        .map(|c| format!("{}|{}", c.component_id, c.digest))
        .collect();
    let sset: BTreeSet<String> = env
        .signed
        .component_digests
        .iter()
        .map(|c| format!("{}|{}", c.component_id, c.digest))
        .collect();
    if pset != sset {
        return Err("component set mismatch".into());
    }
    Ok(env)
}

/// RFC 3339 UTC from unix seconds (no chrono dep; Hinnant civil-from-days).
fn rfc3339_utc(ts: i64) -> String {
    let days = ts.div_euclid(86400);
    let secs = ts.rem_euclid(86400);
    let (h, m, s) = (secs / 3600, (secs % 3600) / 60, secs % 60);
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if month <= 2 { 1 } else { 0 };
    format!("{y:04}-{month:02}-{d:02}T{h:02}:{m:02}:{s:02}Z")
}

/// Assemble a self-contained UNSIGNED-DEV `.even` envelope from a manifest and its
/// component contents — correct by construction, so package authors (human or agent)
/// never have to reverse-engineer the envelope shape or shell out for digests:
/// per-component sha256 digests are stamped into the manifest, the JCS payload digest
/// computed, the signed statement derived, and every content inlined. The result is
/// round-tripped through `validate_structure_unsigned`, so what this returns is
/// exactly what an "allow unsigned" install accepts.
pub fn assemble_unsigned_envelope(
    manifest_json: &str,
    components: &[(String, Vec<u8>)],
    now_unix: i64,
) -> Result<String, String> {
    use base64::Engine as _;
    let mut payload: serde_json::Value =
        serde_json::from_str(manifest_json).map_err(|e| format!("manifest JSON: {e}"))?;
    let comps = payload
        .get_mut("components")
        .and_then(|c| c.as_array_mut())
        .ok_or("manifest has no components array")?;
    let mut digests: Vec<(String, String, String)> = Vec::new(); // (id, kind, digest)
    for c in comps.iter_mut() {
        let id = c
            .get("component_id")
            .and_then(|v| v.as_str())
            .ok_or("component missing component_id")?
            .to_string();
        let kind = c.get("kind").and_then(|v| v.as_str()).unwrap_or("skill").to_string();
        let content = components
            .iter()
            .find(|(cid, _)| *cid == id)
            .map(|(_, b)| b)
            .ok_or_else(|| format!("no content provided for component '{id}'"))?;
        let digest = sha256_hex(content);
        c.as_object_mut()
            .ok_or("component is not an object")?
            .insert("digest".into(), serde_json::json!(digest));
        digests.push((id, kind, digest));
    }
    if components.len() != digests.len() {
        return Err("component contents provided that are not in the manifest".into());
    }
    let manifest: AgentManifest =
        serde_json::from_value(payload.clone()).map_err(|e| format!("manifest parse error: {e}"))?;
    manifest.validate()?;
    let payload_digest = canonical_digest(&payload.to_string())?;
    let component_digests: Vec<serde_json::Value> = digests
        .iter()
        .map(|(id, kind, d)| serde_json::json!({ "component_id": id, "kind": kind, "digest": d }))
        .collect();
    let artifact_locations: Vec<serde_json::Value> = components
        .iter()
        .map(|(id, bytes)| {
            let d = digests
                .iter()
                .find(|(i, _, _)| i == id)
                .map(|(_, _, d)| d.clone())
                .unwrap_or_default();
            serde_json::json!({
                "component_id": id,
                "uri": "inline",
                "digest": d,
                "content_base64": base64::engine::general_purpose::STANDARD.encode(bytes),
            })
        })
        .collect();
    let envelope = serde_json::json!({
        "envelope_schema_version": "1",
        "package_format": "even_agent_package",
        "payload": payload,
        "signed": {
            "statement_version": "1",
            "domain": "even-agent-envelope-v1",
            "schema_version": manifest.schema_version,
            "canonicalization_version": manifest.canonicalization_version,
            "package_id": manifest.package_id,
            "publisher_id": manifest.publisher_id,
            "version": manifest.version,
            "payload_digest": payload_digest,
            "component_digests": component_digests,
            "issued_at": rfc3339_utc(now_unix),
        },
        "signatures": [],
        "artifact_locations": artifact_locations,
    })
    .to_string();
    validate_structure_unsigned(&envelope)?;
    Ok(envelope)
}

#[derive(Deserialize)]
pub struct PackageComponentInput {
    pub component_id: String,
    pub content: String,
}

/// Resolve a caller-supplied output path for a built .even package: expand a
/// leading `~/`, refuse `..` components, and confine writes to the user's home
/// directory — this route is reachable by agents, and "assemble a package" must
/// never double as "write any file anywhere".
pub fn safe_package_out_path(out_path: &str) -> Result<std::path::PathBuf, String> {
    let home = crate::home_var().map_err(|e| e.to_string())?;
    let p = if let Some(rest) = out_path.strip_prefix("~/") {
        format!("{home}/{rest}")
    } else {
        out_path.to_string()
    };
    let pb = std::path::PathBuf::from(&p);
    if pb
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err("outPath must not contain '..'".into());
    }
    if !pb.is_absolute() || !pb.starts_with(&home) {
        return Err("outPath must be an absolute path under your home directory (or start with ~/)".into());
    }
    Ok(pb)
}

/// Build a ready-to-install unsigned-dev `.even` package (see
/// `assemble_unsigned_envelope`). Optionally writes it to `out_path` (leading `~/`
/// expanded). Returns the envelope JSON.
#[tauri::command]
pub fn even_agent_package(
    manifest_json: String,
    components: Vec<PackageComponentInput>,
    out_path: Option<String>,
    now_unix: i64,
) -> Result<String, String> {
    let comps: Vec<(String, Vec<u8>)> = components
        .into_iter()
        .map(|c| (c.component_id, c.content.into_bytes()))
        .collect();
    let envelope = assemble_unsigned_envelope(&manifest_json, &comps, now_unix)?;
    if let Some(p) = out_path.filter(|p| !p.trim().is_empty()) {
        let pb = safe_package_out_path(&p)?;
        if let Some(parent) = pb.parent() {
            let _ = fs::create_dir_all(parent);
        }
        fs::write(&pb, &envelope).map_err(|e| format!("write {}: {e}", pb.display()))?;
    }
    Ok(envelope)
}

/// Verify the package, or (non-enterprise local dev only) fall back to an audited
/// unsigned-local-dev install after structural validation.
fn resolve_trust(envelope_json: &str, opts: &InstallOptions) -> Result<(AgentPackageEnvelope, TrustOutcome), String> {
    let mut roots = embedded_roots();
    roots.extend(opts.roots_extra.clone());
    let ctx = VerifyContext {
        roots,
        revocation: opts.revocation.clone(),
        enterprise_mode: opts.enterprise_mode,
        require_tlog: false,
        now_unix: opts.now_unix,
    };
    match verify_package(envelope_json, &ctx) {
        Ok(v) => {
            let env: AgentPackageEnvelope =
                serde_json::from_str(envelope_json).map_err(|e| format!("envelope shape: {e}"))?;
            Ok((env, TrustOutcome::Verified { signer_key_ids: v.signer_key_ids, review_key_ids: v.review_key_ids }))
        }
        Err(vf) => {
            unsigned_dev_allowed(opts.enterprise_mode, opts.allow_unsigned, &opts.source)
                .map_err(|e| format!("{e} (verify error: {vf})"))?;
            let reason = opts
                .unsigned_reason
                .clone()
                .filter(|r| !r.trim().is_empty())
                .ok_or("unsigned install requires a non-empty reason")?;
            let env = validate_structure_unsigned(envelope_json)?;
            Ok((env, TrustOutcome::UnsignedLocalDev { reason }))
        }
    }
}

// ---------- undo log (rollback) ----------

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum UndoAction {
    RemoveDir { path: String },
    RemoveFile { path: String },
    Unregister {
        kind: AgentPackageComponentKind,
        name: String,
        owner: AgentPackageOwner,
        agents: Vec<String>,
    },
}

/// Append-before-side-effect undo log; rollback runs in reverse, idempotently. CAS blobs
/// are intentionally kept (immutable, content-addressed; GC'd later).
pub struct UndoLog {
    path: Option<PathBuf>,
    actions: Vec<UndoAction>,
}

impl UndoLog {
    pub fn new(install_id: &str) -> Result<Self, String> {
        let dir = root()?.join("runs").join(install_id);
        ensure_dir(&dir)?;
        Ok(Self { path: Some(dir.join("undo.jsonl")), actions: Vec::new() })
    }
    pub fn in_memory() -> Self {
        Self { path: None, actions: Vec::new() }
    }
    pub fn push(&mut self, action: UndoAction) -> Result<(), String> {
        if let Some(p) = &self.path {
            use std::io::Write;
            let line = serde_json::to_string(&action).map_err(|e| e.to_string())?;
            let mut f = fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(p)
                .map_err(|e| format!("undo log: {e}"))?;
            writeln!(f, "{line}").map_err(|e| format!("undo log: {e}"))?;
        }
        self.actions.push(action);
        Ok(())
    }
    pub fn rollback(&self) {
        for a in self.actions.iter().rev() {
            match a {
                UndoAction::RemoveDir { path } => {
                    let _ = fs::remove_dir_all(path);
                }
                UndoAction::RemoveFile { path } => {
                    let _ = fs::remove_file(path);
                }
                UndoAction::Unregister { kind, name, owner, agents } => {
                    let _ = unregister_packaged_component(*kind, name, owner, agents);
                }
            }
        }
    }
}

fn content_matches_digest(bytes: &[u8], expected: &str) -> bool {
    sha256_hex(bytes) == expected
}

fn fetch_bytes(uri: &str) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let resp = ureq::get(uri).call().map_err(|e| format!("fetch {uri}: {e}"))?;
    let mut buf = Vec::new();
    resp.into_reader()
        .take(50_000_000)
        .read_to_end(&mut buf)
        .map_err(|e| format!("read {uri}: {e}"))?;
    Ok(buf)
}

/// Decode an artifact_location's inline base64 content (if any), verifying its sha256
/// equals the expected (signed) digest. Returns None when there is no inline content
/// (the caller fetches the URI instead). Lets a `.even` install fully offline.
fn decode_inline_component(
    loc: &crate::even_agents::signing::ArtifactLocation,
    expected_digest: &str,
) -> Result<Option<Vec<u8>>, String> {
    let Some(b64) = &loc.content_base64 else {
        return Ok(None);
    };
    use base64::Engine as _;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(b64.trim().as_bytes())
        .map_err(|e| format!("inline content base64 for '{}': {e}", loc.component_id))?;
    if !content_matches_digest(&bytes, expected_digest) {
        return Err(format!("inline content digest mismatch for '{}'", loc.component_id));
    }
    Ok(Some(bytes))
}

/// Fetch each not-yet-cached component by digest from artifact_locations into the CAS,
/// verifying fetched content == the manifest-declared (signed) digest. (S2c-3)
fn resolve_and_cache_components(
    components: &[crate::even_agents::manifest::Component],
    locations: &[crate::even_agents::signing::ArtifactLocation],
) -> Result<(), String> {
    for c in components {
        let cached = digest_path(&c.digest).map(|p| p.exists()).unwrap_or(false);
        if cached {
            continue;
        }
        let loc = locations
            .iter()
            .find(|l| l.component_id == c.component_id)
            .ok_or_else(|| format!("no artifact_location for component '{}'", c.component_id))?;
        if loc.digest != c.digest {
            return Err(format!(
                "artifact_location digest != manifest digest for '{}'",
                c.component_id
            ));
        }
        // Self-contained packages carry the component bytes inline (base64); otherwise
        // fetch from the URI. Either way the content is digest-verified before caching.
        let bytes = match decode_inline_component(loc, &c.digest)? {
            Some(b) => b,
            None => {
                let b = fetch_bytes(&loc.uri)?;
                if !content_matches_digest(&b, &c.digest) {
                    return Err(format!("fetched content digest mismatch for '{}'", c.component_id));
                }
                b
            }
        };
        cas_put(&bytes)?;
    }
    Ok(())
}

/// Policy gate (S4). Deny-by-default install gating by the manifest's declared risk:
/// enterprise installs hard-deny critical-risk packages; dev (non-enterprise) installs
/// let critical through as an audited NeedsApproval. The full approval workflow + the
/// tamper-evident audit ledger land in S5/S6; here we enforce the hard deny.
fn policy_check(env: &AgentPackageEnvelope, opts: &InstallOptions, install_id: &str) -> Result<(), String> {
    use crate::even_agents::audit::{self, LedgerDecision};
    use crate::even_agents::manifest::RiskLevel;
    use crate::even_agents::org;
    use crate::even_agents::policy::Decision;

    let pkg = &env.payload.package_id;
    let ver = &env.payload.version;
    let digest = &env.signed.payload_digest;
    let now = opts.now_unix;
    // Fold the signed `requested_policy.default_tier` into the gated risk, so a
    // `default_tier: deny` manifest is not silently installed as its declared-low-risk
    // self. The audit records the effective (folded) risk.
    let default_tier = crate::even_agents::policy::requested_default_tier(&env.payload);
    let effective_risk = crate::even_agents::policy::effective_install_risk(
        env.payload.declared_risk.as_ref(),
        default_tier,
    );
    let risk = effective_risk.as_ref().map(|r| format!("{r:?}").to_lowercase());

    // Load the signed org policy. FAIL CLOSED if one is present but invalid (bad signature,
    // expired, wrong/missing pinned root). Absent policy -> dev/permissive.
    let policy = match org::load_verified_policy(now) {
        Ok(p) => p,
        Err(e) => {
            audit::note_org_event("org_policy", LedgerDecision::Denied, Some(format!("rejected: {e}")), now);
            return Err(format!(
                "policy: org policy present but invalid ({e}); installs are blocked until a valid signed policy is provisioned"
            ));
        }
    };
    if policy.is_some() {
        audit::note_org_event("org_policy", LedgerDecision::Allowed, Some("loaded".into()), now);
    }
    let grants = policy.as_ref().map(|p| org::load_verified_grants(p, now)).unwrap_or_default();

    let decision = org::evaluate_install_with_org(
        pkg,
        ver,
        digest,
        env.payload.declared_risk.as_ref(),
        default_tier,
        policy.as_ref(),
        &grants,
        now,
    );
    match decision {
        Decision::Allow { .. } => {
            audit::note_install_gate(pkg, ver, digest, install_id, LedgerDecision::Allowed, None, risk, now);
            Ok(())
        }
        Decision::Deny { reason } => {
            let r = format!("{reason:?}");
            audit::note_install_gate(pkg, ver, digest, install_id, LedgerDecision::Denied, Some(r.clone()), risk, now);
            Err(format!("policy: install denied ({r})"))
        }
        Decision::NeedsApproval { reason, .. } => {
            // Approval only BLOCKS under an enterprise org policy. In dev / no-policy mode the
            // decision is advisory: audit it and let the install proceed (so medium/high-risk
            // packages install normally without an approver). This restores dev-permissive
            // behavior; the enterprise gate is unchanged.
            let enterprise = policy.as_ref().map(|p| p.policy.enterprise_mode).unwrap_or(false);
            if !enterprise {
                audit::note_install_gate(
                    pkg,
                    ver,
                    digest,
                    install_id,
                    LedgerDecision::NeedsApproval,
                    Some(format!("{reason:?} (advisory; no enterprise org policy)")),
                    risk,
                    now,
                );
                return Ok(());
            }
            // Enterprise: record a request the approver can later sign a grant against, and STOP.
            // The requested tier reflects the folded risk, so a `default_tier: deny` request
            // is filed as Critical (an Admin must approve), not Medium.
            let tier = match effective_risk {
                Some(RiskLevel::Critical) => org::ApprovalTier::Critical,
                Some(RiskLevel::High) => org::ApprovalTier::High,
                _ => org::ApprovalTier::Medium,
            };
            let req = org::save_install_request(pkg, ver, digest, &format!("{reason:?}"), tier, now)
                .unwrap_or_default();
            audit::note_install_gate(
                pkg,
                ver,
                digest,
                install_id,
                LedgerDecision::NeedsApproval,
                Some(format!("approval required ({reason:?}); request={req}")),
                risk,
                now,
            );
            Err(format!(
                "policy: approval required before install ({reason:?}); recorded request {req} — an approver must sign a grant"
            ))
        }
    }
}

/// Install a package from its envelope JSON. Deterministic + rollback-safe. S2c-2b installs
/// SKILL components (content resolved from the CAS by digest); MCP/stack components and the
/// network artifact fetch land in S2c-3 (fail-closed here).
pub fn install_package(envelope_json: &str, opts: &InstallOptions) -> Result<InstallRecord, String> {
    let (env, trust) = resolve_trust(envelope_json, opts)?;
    let package_id = env.payload.package_id.clone();
    let version = env.payload.version.clone();
    let payload_digest = env.signed.payload_digest.clone();

    let _lock = lock_package(&package_id)?;
    let install_id = new_install_id()?;
    let mut undo = UndoLog::new(&install_id)?;

    // Org-aware install gate (catalog + approval tiers + revocation in enterprise mode;
    // dev-permissive otherwise). Audits the decision + records an approval request when one
    // is needed, and fails closed on Deny / NeedsApproval / invalid org policy.
    policy_check(&env, opts, &install_id)?;

    // Skills + ArtifactBinary MCPs install now. Stack/Cli/Hook are deferred — fail
    // closed BEFORE any staging so mixed packages never partially install.
    for c in &env.payload.components {
        if !matches!(c.kind, ComponentKind::Skill | ComponentKind::Mcp) {
            return Err(format!(
                "component '{}' kind {:?} is not yet installable",
                c.component_id, c.kind
            ));
        }
    }

    // Fetch any not-yet-cached component artifacts by digest (verified) before staging.
    resolve_and_cache_components(&env.payload.components, &env.artifact_locations)
        .map_err(|e| format!("resolve components: {e}"))?;

    let stage = root()?.join("staging").join(&install_id);
    ensure_dir(&stage)?;
    undo.push(UndoAction::RemoveDir { path: stage.to_string_lossy().into_owned() })?;

    let mut registered = Vec::new();
    let mut comp_records = Vec::new();
    // MCP launch specs live under the per-install runs dir (auto-removed on remove).
    let launch_dir = root()?.join("runs").join(&install_id).join("launch");
    for c in &env.payload.components {
        let bytes = cas_get(&c.digest)?; // present: resolve_and_cache_components ran above
        let comp_dir = stage.join(sanitize_component_id(&c.component_id));
        ensure_dir(&comp_dir)?;
        let reg_name = registration_name(&package_id, &version, &payload_digest, &c.component_id);
        let owner = AgentPackageOwner {
            package_id: package_id.clone(),
            version: version.clone(),
            payload_digest: payload_digest.clone(),
            component_id: c.component_id.clone(),
            install_id: install_id.clone(),
        };

        let kind = match &c.kind {
            ComponentKind::Skill => {
                fs::write(comp_dir.join("SKILL.md"), &bytes).map_err(|e| e.to_string())?;
                if let Err(e) = register_packaged_skill(&reg_name, &comp_dir, &owner, &opts.agents) {
                    undo.rollback();
                    return Err(format!("register skill '{reg_name}': {e}"));
                }
                AgentPackageComponentKind::Skill
            }
            ComponentKind::Mcp => {
                // Materialize the pinned artifact + record a deterministic LaunchSpec
                // (fails closed on env_secret_refs / SystemBinary / npm / pypi), then
                // register the even-mcp-launch WRAPPER as the command — never the raw
                // binary, and never secret values in the agent config.
                let host_os = crate::even_agents::mcp::host_os()
                    .ok_or("unsupported host OS for MCP launch")?;
                let host_arch = crate::even_agents::mcp::host_arch()
                    .ok_or("unsupported host arch for MCP launch")?;
                let spec = match crate::even_agents::launcher::build_launch_spec(
                    &install_id, c, &comp_dir, host_os, host_arch, &bytes,
                ) {
                    Ok(s) => s,
                    Err(e) => {
                        undo.rollback();
                        return Err(format!("mcp '{}' launch spec: {e}", c.component_id));
                    }
                };
                if let Err(e) = crate::even_agents::launcher::write_launch_spec(&launch_dir, &spec) {
                    undo.rollback();
                    return Err(format!("write launch spec '{}': {e}", c.component_id));
                }
                let wrapper = crate::even_agents::launcher::wrapper_path()?
                    .to_string_lossy()
                    .into_owned();
                let args = vec![install_id.clone(), c.component_id.clone()];
                if let Err(e) =
                    register_packaged_mcp(&reg_name, &wrapper, &args, &spec.env, &owner, &opts.agents)
                {
                    undo.rollback();
                    return Err(format!("register mcp '{reg_name}': {e}"));
                }
                AgentPackageComponentKind::Mcp
            }
            // Stack/Cli/Hook were rejected before staging.
            other => {
                undo.rollback();
                return Err(format!("component '{}' kind {other:?} is not installable", c.component_id));
            }
        };

        undo.push(UndoAction::Unregister {
            kind,
            name: reg_name.clone(),
            owner,
            agents: opts.agents.clone(),
        })?;
        comp_records.push(InstalledComponentRecord {
            component_id: c.component_id.clone(),
            kind,
            name: reg_name.clone(),
            digest: c.digest.clone(),
            agents: opts.agents.clone(),
        });
        registered.push(reg_name);
    }

    let (unsigned_local_dev, signer_key_ids) = match &trust {
        TrustOutcome::Verified { signer_key_ids, .. } => (false, signer_key_ids.clone()),
        TrustOutcome::UnsignedLocalDev { .. } => (true, Vec::new()),
    };

    let record = InstallRecord {
        install_id: install_id.clone(),
        package_id,
        version: version.clone(),
        display_name: env.payload.name.clone(),
        description: env.payload.description.clone(),
        payload_digest: payload_digest.clone(),
        package_key: package_key(&env.payload.package_id),
        version_key: version_key(&version, &payload_digest),
        state: InstallState::Active,
        registered_names: registered,
        components: comp_records,
        secrets_required: env
            .payload
            .secrets_required
            .iter()
            .map(|s| RequiredSecretRecord {
                secret_ref: s.secret_ref.clone(),
                name: s.name.clone(),
                consumer_component_id: s.consumer_component_id.clone(),
                max_ttl_seconds: s.max_ttl_seconds,
            })
            .collect(),
        installed_at: opts.now_unix.to_string(),
        removed_at: None,
        superseded_by: None,
        unsigned_local_dev,
        signer_key_ids,
        policy_grants: Some(crate::even_agents::policy::grants_from_manifest(&env.payload)),
        auto_mode: false,
        custom_secrets: Vec::new(),
        builtin: false,
    };
    if let Err(e) = write_install_record(&record) {
        undo.rollback();
        return Err(e);
    }
    // Update flow: the new install is now fully active, so retire any PRIOR active
    // install of the same package (register-new-then-retire-old). Best-effort: a
    // failure here leaves the old record Active for a later retry, never breaking
    // the new install. Runs under the same per-package lock held above.
    supersede_prior_installs(&record.package_id, &record.install_id, opts.now_unix);
    crate::even_agents::audit::note_install_lifecycle(
        "install",
        &record.install_id,
        &record.package_id,
        &record.version,
        &record.payload_digest,
        Vec::new(),
        opts.now_unix,
    );
    Ok(record)
}

/// Install an Even Agent package. `local_source` defaults true; `allow_unsigned` (dev only,
/// non-enterprise, local) permits an audited unsigned install after structural validation.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub fn even_agent_install_package(
    envelope_json: String,
    agents: Vec<String>,
    enterprise_mode: Option<bool>,
    allow_unsigned: Option<bool>,
    unsigned_reason: Option<String>,
    local_source: Option<bool>,
    now_unix: i64,
    roots_json: Option<String>,
    revocation_json: Option<String>,
) -> Result<InstallRecord, String> {
    let roots_extra: Vec<TrustedKey> = match roots_json {
        Some(r) => serde_json::from_str(&r).map_err(|e| format!("roots_json: {e}"))?,
        None => Vec::new(),
    };
    let revocation = match revocation_json {
        Some(r) => Some(serde_json::from_str::<RevocationList>(&r).map_err(|e| format!("revocation_json: {e}"))?),
        None => None,
    };
    let opts = InstallOptions {
        agents,
        enterprise_mode: enterprise_mode.unwrap_or(false),
        allow_unsigned: allow_unsigned.unwrap_or(false),
        unsigned_reason,
        source: if local_source.unwrap_or(true) { InstallSource::LocalPath } else { InstallSource::Registry },
        roots_extra,
        revocation,
        now_unix,
    };
    install_package(&envelope_json, &opts)
}

// ---------- remove (S2c-3b-2) ----------

/// Select which install records a remove request targets. Pure (testable in isolation):
/// an `install_id` selects exactly that record; otherwise a `package_id` selects all of
/// that package's non-removed installs. Already-removed tombstones are never re-selected.
fn select_remove_targets(
    records: Vec<InstallRecord>,
    package_id: Option<&str>,
    install_id: Option<&str>,
) -> Vec<InstallRecord> {
    records
        .into_iter()
        .filter(|r| {
            if r.state == InstallState::Removed {
                return false;
            }
            if let Some(iid) = install_id {
                return r.install_id == iid;
            }
            if let Some(pid) = package_id {
                return r.package_id == pid;
            }
            false
        })
        .collect()
}

/// Owner-checked remove. For each targeted install: take the per-package lock, un-register
/// every recorded component (the owner stamp is reconstructed from the record so a foreign
/// package can never be un-registered), delete the staging + run dirs, and rewrite the
/// record as a `Removed` tombstone. CAS blobs are intentionally KEPT (immutable, content-
/// addressed, shared across installs; reclaimed later by GC). Idempotent + best-effort per
/// component so a partial failure still tears down the rest and lands a tombstone.
pub fn remove_package(
    package_id: Option<String>,
    install_id: Option<String>,
    now_unix: i64,
) -> Result<Vec<InstallRecord>, String> {
    let all = list_install_records()?;
    let targets = select_remove_targets(all, package_id.as_deref(), install_id.as_deref());
    if targets.is_empty() {
        return Err("no matching installed package to remove".into());
    }
    let mut out = Vec::new();
    for mut rec in targets {
        let _lock = lock_package(&rec.package_id)?;
        for comp in &rec.components {
            let owner = AgentPackageOwner {
                package_id: rec.package_id.clone(),
                version: rec.version.clone(),
                payload_digest: rec.payload_digest.clone(),
                component_id: comp.component_id.clone(),
                install_id: rec.install_id.clone(),
            };
            // Owner-checked inside agents.rs; ignore "already gone" so remove is idempotent.
            let _ = unregister_packaged_component(comp.kind, &comp.name, &owner, &comp.agents);
        }
        let _ = fs::remove_dir_all(root()?.join("staging").join(&rec.install_id));
        let _ = fs::remove_dir_all(root()?.join("runs").join(&rec.install_id));
        rec.state = InstallState::Removed;
        rec.removed_at = Some(now_unix.to_string());
        write_install_record(&rec)?;
        crate::even_agents::audit::note_install_lifecycle(
            "remove",
            &rec.install_id,
            &rec.package_id,
            &rec.version,
            &rec.payload_digest,
            Vec::new(),
            now_unix,
        );
        out.push(rec);
    }
    Ok(out)
}

/// Remove (uninstall) an Even Agent package. Pass `install_id` to remove one specific install,
/// or `package_id` to remove all of that package's active installs. Owner-checked; keeps CAS.
#[tauri::command]
pub fn even_agent_remove_package(
    package_id: Option<String>,
    install_id: Option<String>,
    now_unix: i64,
) -> Result<Vec<InstallRecord>, String> {
    remove_package(package_id, install_id, now_unix)
}

// ---------------- update flow: supersede prior installs (S2c-3b-4) ----------------

/// Prior installs of `package_id` (other than `new_install_id`) that are currently
/// Active and should be retired by the new install. Pure (testable).
fn select_supersede_targets(
    records: Vec<InstallRecord>,
    package_id: &str,
    new_install_id: &str,
) -> Vec<InstallRecord> {
    records
        .into_iter()
        .filter(|r| {
            r.package_id == package_id
                && r.install_id != new_install_id
                && matches!(r.state, InstallState::Active)
        })
        .collect()
}

/// Retire prior active installs of a package after a newer one is active
/// (register-new-then-retire-old). Best-effort per record: unregister components,
/// remove its dirs (keep CAS), mark Superseded + superseded_by. A failure leaves
/// that record Active for a later retry. Caller already holds the per-package lock.
fn supersede_prior_installs(package_id: &str, new_install_id: &str, now_unix: i64) {
    let all = match list_install_records() {
        Ok(v) => v,
        Err(_) => return,
    };
    for mut rec in select_supersede_targets(all, package_id, new_install_id) {
        for comp in &rec.components {
            let owner = AgentPackageOwner {
                package_id: rec.package_id.clone(),
                version: rec.version.clone(),
                payload_digest: rec.payload_digest.clone(),
                component_id: comp.component_id.clone(),
                install_id: rec.install_id.clone(),
            };
            let _ = unregister_packaged_component(comp.kind, &comp.name, &owner, &comp.agents);
        }
        migrate_install_dirs(&rec.install_id, new_install_id);
        rec.state = InstallState::Superseded;
        rec.superseded_by = Some(new_install_id.to_string());
        let _ = write_install_record(&rec);
        crate::even_agents::audit::note_install_lifecycle(
            "supersede",
            &rec.install_id,
            &rec.package_id,
            &rec.version,
            &rec.payload_digest,
            vec![new_install_id.to_string()],
            now_unix,
        );
    }
}

/// Carry durable per-install state forward to the superseding install: the
/// runs dir (chat history + undo journal) and the agent's workspace folder
/// move to the new install id. An update must not amnesia the agent — this
/// used to remove_dir_all the runs dir, which wiped the whole transcript on
/// every update. Rename only wins when the new install has no dir yet;
/// staging is still just deleted (rebuilt from CAS on demand), and a
/// workspace is never destroyed.
fn migrate_install_dirs(old_id: &str, new_id: &str) {
    if let Ok(r) = root() {
        let old_runs = r.join("runs").join(old_id);
        let new_runs = r.join("runs").join(new_id);
        if old_runs.is_dir() && !new_runs.exists() {
            let _ = fs::rename(&old_runs, &new_runs);
        } else if new_runs.exists() {
            let _ = fs::remove_dir_all(&old_runs);
        }
        let _ = fs::remove_dir_all(r.join("staging").join(old_id));
    }
    if let Ok(h) = crate::home_var() {
        let ws = PathBuf::from(h).join(".even").join("agent-workspaces");
        let old_ws = ws.join(old_id);
        let new_ws = ws.join(new_id);
        if old_ws.is_dir() && !new_ws.exists() {
            let _ = fs::rename(&old_ws, &new_ws);
        }
    }
}

// ---------------- CAS garbage collection (S2c-3b-4) ----------------

#[derive(Clone, Debug, Serialize)]
pub struct GcReport {
    pub kept: usize,
    pub deleted: usize,
    pub freed_bytes: u64,
}

/// Blob digests still reachable: every component blob of any install record that is
/// NOT Removed/Superseded. Retired installs' blobs are collectible UNLESS shared
/// with a live install (the union keeps shared blobs automatically). Pure (testable).
fn referenced_digests(records: &[InstallRecord]) -> BTreeSet<String> {
    let mut set = BTreeSet::new();
    for r in records {
        if matches!(r.state, InstallState::Removed | InstallState::Superseded) {
            continue;
        }
        for c in &r.components {
            set.insert(c.digest.clone());
        }
    }
    set
}

/// Sweep the CAS sha256 dir: delete blobs whose digest is not `referenced` and that
/// were not modified within `keep_recent_secs` (the latter pins in-flight install
/// fetches that have no install record yet). Returns a report.
fn gc_sweep(sha256_dir: &Path, referenced: &BTreeSet<String>, keep_recent_secs: u64) -> Result<GcReport, String> {
    let mut report = GcReport { kept: 0, deleted: 0, freed_bytes: 0 };
    if !sha256_dir.exists() {
        return Ok(report);
    }
    for entry in fs::read_dir(sha256_dir).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Some(hex) = path.file_name().and_then(|n| n.to_str()).map(|s| s.to_string()) else {
            continue;
        };
        if referenced.contains(&format!("sha256:{hex}")) {
            report.kept += 1;
            continue;
        }
        let md = match entry.metadata() {
            Ok(m) => m,
            Err(_) => continue,
        };
        // Pin recently-written blobs (an install may be mid-fetch with no record yet).
        if keep_recent_secs > 0 {
            if let Ok(modified) = md.modified() {
                if let Ok(age) = std::time::SystemTime::now().duration_since(modified) {
                    if age.as_secs() < keep_recent_secs {
                        report.kept += 1;
                        continue;
                    }
                }
            }
        }
        let size = md.len();
        if fs::remove_file(&path).is_ok() {
            report.deleted += 1;
            report.freed_bytes += size;
        }
    }
    Ok(report)
}

/// Garbage-collect orphaned CAS blobs (mark-and-sweep). Keeps blobs referenced by
/// any non-retired install + any written within the last hour (in-flight installs).
pub fn gc() -> Result<GcReport, String> {
    let records = list_install_records()?;
    let referenced = referenced_digests(&records);
    let sha256_dir = blobs_dir()?.join("sha256");
    gc_sweep(&sha256_dir, &referenced, 3600)
}

/// Garbage-collect orphaned Even Agent CAS blobs; returns what was kept/freed.
#[tauri::command]
pub fn even_agent_gc() -> Result<GcReport, String> {
    gc()
}

#[cfg(test)]
mod install_tests {
    use super::*;

    fn rec(install_id: &str, package_id: &str, state: InstallState) -> InstallRecord {
        InstallRecord {
            install_id: install_id.into(),
            package_id: package_id.into(),
            version: "1.0.0".into(),
            display_name: None,
            description: None,
            payload_digest: "sha256:aa".into(),
            package_key: package_key(package_id),
            version_key: version_key("1.0.0", "sha256:aa"),
            state,
            registered_names: vec![],
            components: vec![],
            secrets_required: vec![],
            installed_at: "0".into(),
            removed_at: None,
            superseded_by: None,
            unsigned_local_dev: true,
            signer_key_ids: vec![],
            policy_grants: None,
            auto_mode: false,
            custom_secrets: vec![],
            builtin: false,
        }
    }

    #[test]
    fn select_targets_by_install_id_picks_one() {
        let recs = vec![
            rec("aaa", "acme/x", InstallState::Active),
            rec("bbb", "acme/x", InstallState::Active),
        ];
        let got = select_remove_targets(recs, None, Some("bbb"));
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].install_id, "bbb");
    }

    #[test]
    fn select_targets_by_package_id_picks_all_active() {
        let recs = vec![
            rec("aaa", "acme/x", InstallState::Active),
            rec("bbb", "acme/x", InstallState::Active),
            rec("ccc", "acme/y", InstallState::Active),
        ];
        let got = select_remove_targets(recs, Some("acme/x"), None);
        assert_eq!(got.len(), 2);
        assert!(got.iter().all(|r| r.package_id == "acme/x"));
    }

    #[test]
    fn select_targets_skips_removed_tombstones() {
        let recs = vec![
            rec("aaa", "acme/x", InstallState::Removed),
            rec("bbb", "acme/x", InstallState::Active),
        ];
        // by install_id: a removed record is never re-selected
        assert!(select_remove_targets(recs.clone(), None, Some("aaa")).is_empty());
        // by package_id: only the active one
        let got = select_remove_targets(recs, Some("acme/x"), None);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].install_id, "bbb");
    }

    #[test]
    fn select_targets_empty_when_no_selector() {
        let recs = vec![rec("aaa", "acme/x", InstallState::Active)];
        assert!(select_remove_targets(recs, None, None).is_empty());
    }

    #[test]
    fn installed_component_record_roundtrips() {
        let c = InstalledComponentRecord {
            component_id: "github-mcp".into(),
            kind: AgentPackageComponentKind::Skill,
            name: "evenpkg_a_b_github_mcp".into(),
            digest: "sha256:aa".into(),
            agents: vec!["claude".into()],
        };
        let js = serde_json::to_string(&c).unwrap();
        let back: InstalledComponentRecord = serde_json::from_str(&js).unwrap();
        assert_eq!(back.component_id, "github-mcp");
        assert_eq!(back.agents, vec!["claude".to_string()]);
    }

    fn rec_with_digest(install_id: &str, package_id: &str, state: InstallState, digest: &str) -> InstallRecord {
        let mut r = rec(install_id, package_id, state);
        r.components = vec![InstalledComponentRecord {
            component_id: "c".into(),
            kind: AgentPackageComponentKind::Skill,
            name: "n".into(),
            digest: digest.into(),
            agents: vec![],
        }];
        r
    }

    #[test]
    fn supersede_targets_only_prior_active_same_package() {
        let recs = vec![
            rec("old", "acme/x", InstallState::Active),
            rec("new", "acme/x", InstallState::Active), // the new install itself
            rec("other", "acme/y", InstallState::Active),
            rec("gone", "acme/x", InstallState::Removed),
        ];
        let got = select_supersede_targets(recs, "acme/x", "new");
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].install_id, "old");
    }

    #[test]
    fn referenced_digests_skips_retired() {
        let recs = vec![
            rec_with_digest("a", "p", InstallState::Active, "sha256:keep"),
            rec_with_digest("b", "p", InstallState::Superseded, "sha256:super"),
            rec_with_digest("c", "p", InstallState::Removed, "sha256:rm"),
            // shared: a removed record AND an active one reference the same blob -> kept
            rec_with_digest("d", "q", InstallState::Active, "sha256:rm"),
        ];
        let set = referenced_digests(&recs);
        assert!(set.contains("sha256:keep"));
        assert!(set.contains("sha256:rm")); // kept via the active record d
        assert!(!set.contains("sha256:super"));
    }

    #[test]
    fn gc_sweep_deletes_unreferenced_blobs() {
        let dir = std::env::temp_dir().join(format!("even-gc-{}", sha256_hex(b"gc1").replace("sha256:", "")));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        // hex names (the CAS stores blobs as <hex> under sha256/)
        let keep_hex = "a".repeat(64);
        let drop_hex = "b".repeat(64);
        fs::write(dir.join(&keep_hex), b"keepme").unwrap();
        fs::write(dir.join(&drop_hex), b"deleteme-bytes").unwrap();
        let mut referenced = BTreeSet::new();
        referenced.insert(format!("sha256:{keep_hex}"));
        // keep_recent_secs = 0 so nothing is pinned by mtime
        let report = gc_sweep(&dir, &referenced, 0).unwrap();
        assert_eq!(report.kept, 1);
        assert_eq!(report.deleted, 1);
        assert!(dir.join(&keep_hex).exists());
        assert!(!dir.join(&drop_hex).exists());
        assert!(report.freed_bytes >= 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn gc_sweep_pins_recent_blobs() {
        let dir = std::env::temp_dir().join(format!("even-gc-{}", sha256_hex(b"gc2").replace("sha256:", "")));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let hex = "c".repeat(64);
        fs::write(dir.join(&hex), b"freshly-fetched").unwrap();
        // Unreferenced, but just written -> pinned by the recent window.
        let report = gc_sweep(&dir, &BTreeSet::new(), 3600).unwrap();
        assert_eq!(report.deleted, 0);
        assert_eq!(report.kept, 1);
        assert!(dir.join(&hex).exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn content_digest_match_works() {
        let b = b"hello world";
        let d = sha256_hex(b);
        assert!(content_matches_digest(b, &d));
        assert!(!content_matches_digest(b, "sha256:deadbeef"));
    }

    #[test]
    fn inline_component_decodes_and_verifies() {
        use base64::Engine as _;
        let content = b"# SKILL\nhello";
        let digest = sha256_hex(content);
        let b64 = base64::engine::general_purpose::STANDARD.encode(content);
        let loc = crate::even_agents::signing::ArtifactLocation {
            component_id: "s".into(),
            uri: "inline".into(),
            digest: digest.clone(),
            content_base64: Some(b64),
        };
        let got = decode_inline_component(&loc, &digest).unwrap().unwrap();
        assert_eq!(got, content);
        // wrong expected digest -> error
        assert!(decode_inline_component(&loc, "sha256:deadbeef").is_err());
        // no inline content -> None (caller fetches the URI)
        let none = crate::even_agents::signing::ArtifactLocation {
            component_id: "s".into(),
            uri: "http://x".into(),
            digest,
            content_base64: None,
        };
        assert!(decode_inline_component(&none, "sha256:deadbeef").unwrap().is_none());
    }

    #[test]
    fn unsigned_dev_gate_matrix() {
        // enterprise => always refused
        assert!(unsigned_dev_allowed(true, true, &InstallSource::LocalPath).is_err());
        // non-enterprise, flag off => refused
        assert!(unsigned_dev_allowed(false, false, &InstallSource::LocalPath).is_err());
        // non-enterprise, flag on, registry source => refused (local only)
        assert!(unsigned_dev_allowed(false, true, &InstallSource::Registry).is_err());
        // non-enterprise, flag on, local => allowed
        assert!(unsigned_dev_allowed(false, true, &InstallSource::LocalPath).is_ok());
    }

    #[test]
    fn undo_log_rolls_back_in_reverse() {
        let id = new_install_id().unwrap();
        let base = std::env::temp_dir().join(format!("even-undo-{id}"));
        let a = base.join("a");
        let b = base.join("b");
        fs::create_dir_all(&a).unwrap();
        fs::create_dir_all(&b).unwrap();
        let mut undo = UndoLog::in_memory();
        undo.push(UndoAction::RemoveDir { path: a.to_string_lossy().into_owned() }).unwrap();
        undo.push(UndoAction::RemoveDir { path: b.to_string_lossy().into_owned() }).unwrap();
        undo.rollback();
        assert!(!a.exists());
        assert!(!b.exists());
        // idempotent
        undo.rollback();
        let _ = fs::remove_dir_all(&base);
    }

    fn unsigned_envelope() -> String {
        let payload = serde_json::json!({
            "schema_version": "1",
            "canonicalization_version": "1",
            "package_id": "acme/x",
            "publisher_id": "pub_x",
            "version": "1.0.0",
            "compatibility": {},
            "components": [],
            "capabilities": {}
        });
        let pd = canonical_digest(&payload.to_string()).unwrap();
        serde_json::json!({
            "envelope_schema_version": "1",
            "package_format": "even_agent_package",
            "payload": payload,
            "signed": {
                "statement_version": "1",
                "domain": "even-agent-envelope-v1",
                "schema_version": "1",
                "canonicalization_version": "1",
                "package_id": "acme/x",
                "publisher_id": "pub_x",
                "version": "1.0.0",
                "payload_digest": pd,
                "component_digests": [],
                "issued_at": "2026-06-27T12:00:00Z"
            },
            "signatures": []
        })
        .to_string()
    }

    fn dev_opts() -> InstallOptions {
        InstallOptions {
            agents: vec![],
            enterprise_mode: false,
            allow_unsigned: true,
            unsigned_reason: Some("local development".into()),
            source: InstallSource::LocalPath,
            roots_extra: vec![],
            revocation: None,
            now_unix: 1_780_000_000,
        }
    }

    #[test]
    fn assemble_unsigned_envelope_round_trips() {
        // A manifest exactly as an agent author writes it: digest still a placeholder.
        let manifest = serde_json::json!({
            "schema_version": "1", "canonicalization_version": "1", "package_id": "acme/asm",
            "publisher_id": "pub_x", "version": "1.0.0", "compatibility": {},
            "components": [{ "component_id": "s", "kind": "skill", "ref": "r",
                             "digest": "sha256:REPLACED_BY_BUILD", "artifact_kind": "file" }],
            "capabilities": {}
        })
        .to_string();
        let skill = ("s".to_string(), b"# SKILL\nhello".to_vec());
        let env = assemble_unsigned_envelope(&manifest, &[skill], 1_780_000_000).expect("assemble");
        // Output passes the exact validation the unsigned install runs.
        let parsed = validate_structure_unsigned(&env).expect("validates");
        assert_eq!(parsed.payload.package_id, "acme/asm");
        assert!(env.contains("\"issued_at\":\"2026-05-28T20:26:40Z\""), "issued_at wrong in {env}");
        // Unknown component content is refused.
        assert!(assemble_unsigned_envelope(&manifest, &[("nope".into(), vec![1])], 0).is_err());
    }

    #[test]
    fn resolve_trust_allows_unsigned_local_dev() {
        let js = unsigned_envelope();
        let (_, trust) = resolve_trust(&js, &dev_opts()).expect("unsigned local dev should resolve");
        assert!(matches!(trust, TrustOutcome::UnsignedLocalDev { .. }));
    }

    #[test]
    fn resolve_trust_refuses_unsigned_in_enterprise() {
        let js = unsigned_envelope();
        let opts = InstallOptions { enterprise_mode: true, ..dev_opts() };
        assert!(resolve_trust(&js, &opts).is_err());
    }

    /// End-to-end proof that deleting an agent works: install a self-contained
    /// (inline) skill package into an isolated temp HOME, confirm it's Active, then
    /// remove it and confirm it becomes a Removed tombstone + a second remove is a
    /// no-op. Runs against a temp ~/.even (HOME redirected), so it never touches the
    /// real install store. agents=[] so no coding-agent CLI is invoked.
    #[test]
    fn migrate_install_dirs_carries_history_and_workspace() {
        let _env = crate::test_env_lock();
        let tmp = std::env::temp_dir().join(format!("even-mig-{}", new_install_id().unwrap()));
        std::fs::create_dir_all(&tmp).unwrap();
        let prev_home = std::env::var("HOME").ok();
        std::env::set_var("HOME", &tmp);

        let r = root().unwrap();
        let runs_old = r.join("runs").join("old-i");
        std::fs::create_dir_all(&runs_old).unwrap();
        std::fs::write(runs_old.join("chat.jsonl"), b"{\"role\":\"user\"}\n").unwrap();
        let ws = tmp.join(".even").join("agent-workspaces");
        std::fs::create_dir_all(ws.join("old-i")).unwrap();
        std::fs::write(ws.join("old-i").join("note.txt"), b"keep me").unwrap();

        migrate_install_dirs("old-i", "new-i");

        assert!(r.join("runs").join("new-i").join("chat.jsonl").is_file(), "history must move");
        assert!(!runs_old.exists(), "old runs dir must be gone after the move");
        assert!(ws.join("new-i").join("note.txt").is_file(), "workspace must move");
        assert!(!ws.join("old-i").exists(), "old workspace dir must be gone after the move");

        // A second migration with an existing destination never clobbers it.
        std::fs::create_dir_all(r.join("runs").join("old2")).unwrap();
        std::fs::write(r.join("runs").join("old2").join("chat.jsonl"), b"x\n").unwrap();
        migrate_install_dirs("old2", "new-i");
        assert_eq!(
            std::fs::read(r.join("runs").join("new-i").join("chat.jsonl")).unwrap(),
            b"{\"role\":\"user\"}\n".to_vec(),
            "existing destination history must be untouched"
        );

        match prev_home {
            Some(h) => std::env::set_var("HOME", h),
            None => std::env::remove_var("HOME"),
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn approving_an_even_memory_tool_opens_the_matching_read_mode() {
        let _env = crate::test_env_lock(); // serialize HOME mutation across tests
        let tmp = std::env::temp_dir().join(format!("even-memgrant-{}", new_install_id().unwrap()));
        std::fs::create_dir_all(&tmp).unwrap();
        let prev_home = std::env::var("HOME").ok();
        std::env::set_var("HOME", &tmp);

        let result = (|| -> Result<(), String> {
            let mut r = rec("mem-approve", "acme/mem", InstallState::Active);
            r.policy_grants = Some(crate::even_agents::policy::PolicyGrants::default());
            write_install_record(&r)?;

            // "Always allow" on a memory tool must open the matching read mode,
            // or the bridge keeps refusing and the approval does nothing.
            add_mcp_grant("mem-approve", "mcp__even-memory__memory_facts", 1)?;
            let after = list_install_records()?
                .into_iter()
                .find(|x| x.install_id == "mem-approve")
                .ok_or("record vanished")?;
            let mem = after
                .policy_grants
                .as_ref()
                .and_then(|g| g.memory.as_ref())
                .ok_or("approving a memory tool must open a memory grant")?;
            if mem.modes != vec!["facts".to_string()] {
                return Err(format!("expected only the approved mode, got {:?}", mem.modes));
            }
            if !mem.entity_types.is_empty() || !mem.trust_tiers.is_empty() {
                return Err("approval must not widen other axes".into());
            }

            // A second tool adds its mode without dropping the first.
            add_mcp_grant("mem-approve", "mcp__even-memory__memory_digest", 2)?;
            let after = list_install_records()?
                .into_iter()
                .find(|x| x.install_id == "mem-approve")
                .ok_or("record vanished")?;
            let mem = after.policy_grants.and_then(|g| g.memory).ok_or("grant lost")?;
            if !mem.modes.contains(&"facts".to_string()) || !mem.modes.contains(&"digest".to_string())
            {
                return Err(format!("modes should accumulate, got {:?}", mem.modes));
            }
            Ok(())
        })();

        match prev_home {
            Some(h) => std::env::set_var("HOME", h),
            None => std::env::remove_var("HOME"),
        }
        let _ = std::fs::remove_dir_all(&tmp);
        result.unwrap();
    }

    #[test]
    fn install_then_remove_roundtrip() {
        use base64::Engine as _;
        let _env = crate::test_env_lock(); // serialize HOME mutation across tests
        let tmp = std::env::temp_dir().join(format!("even-del-{}", new_install_id().unwrap()));
        std::fs::create_dir_all(&tmp).unwrap();
        let prev_home = std::env::var("HOME").ok();
        std::env::set_var("HOME", &tmp);

        let skill = b"# test skill\nhello\n";
        let skill_digest = sha256_hex(skill);
        let payload = serde_json::json!({
            "schema_version": "1", "canonicalization_version": "1", "package_id": "test/del",
            "publisher_id": "t", "version": "1.0.0", "compatibility": {},
            "components": [{ "component_id": "s", "kind": "skill", "ref": "r", "digest": skill_digest, "artifact_kind": "file" }],
            "capabilities": {}
        });
        let payload_digest = canonical_digest(&payload.to_string()).unwrap();
        let envelope = serde_json::json!({
            "envelope_schema_version": "1", "package_format": "even_agent_package", "payload": payload,
            "signed": {
                "statement_version": "1", "domain": "even-agent-envelope-v1", "schema_version": "1",
                "canonicalization_version": "1", "package_id": "test/del", "publisher_id": "t", "version": "1.0.0",
                "payload_digest": payload_digest,
                "component_digests": [{ "component_id": "s", "kind": "skill", "digest": skill_digest }],
                "issued_at": "2026-06-28T00:00:00Z"
            },
            "signatures": [],
            "artifact_locations": [{
                "component_id": "s", "uri": "inline", "digest": skill_digest,
                "content_base64": base64::engine::general_purpose::STANDARD.encode(skill)
            }]
        })
        .to_string();

        let result = (|| -> Result<(), String> {
            let rec = install_package(&envelope, &dev_opts())?;
            if !matches!(rec.state, InstallState::Active) {
                return Err("install not active".into());
            }
            let id = rec.install_id.clone();
            let active = list_install_records()?
                .into_iter()
                .any(|r| r.install_id == id && matches!(r.state, InstallState::Active));
            if !active {
                return Err("not active on disk".into());
            }
            let removed = remove_package(None, Some(id.clone()), 1_780_000_100)?;
            if removed.len() != 1 || !matches!(removed[0].state, InstallState::Removed) {
                return Err("remove did not tombstone".into());
            }
            let tombstoned = list_install_records()?
                .into_iter()
                .any(|r| r.install_id == id && matches!(r.state, InstallState::Removed));
            if !tombstoned {
                return Err("not tombstoned on disk".into());
            }
            // Idempotent: removing again finds nothing to remove.
            if remove_package(None, Some(id), 1_780_000_200).is_ok() {
                return Err("second remove should be a no-op error".into());
            }
            Ok(())
        })();

        match prev_home {
            Some(h) => std::env::set_var("HOME", h),
            None => std::env::remove_var("HOME"),
        }
        let _ = std::fs::remove_dir_all(&tmp);
        result.unwrap();
    }
}
