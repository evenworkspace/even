//! Managed policy: machine-wide settings an IT admin can deploy to lock down
//! Even in a managed fleet. Read once at startup from a JSON file at an
//! admin-writable, machine-wide location (deployable via MDM/GPO file push):
//!
//!   - Windows: `%PROGRAMDATA%\Even\policy.json`   (C:\ProgramData\Even)
//!   - macOS:   `/Library/Application Support/Even/policy.json`
//!   - Linux:   `/etc/even/policy.json`
//!
//! Every field defaults to "unmanaged" (false / none), so no file = no policy.
//! A malformed file is ignored (logged) rather than bricking the app. Native
//! policy stores (Windows registry HKLM\Software\Policies\Even, macOS managed
//! Configuration Profiles) are a planned addition; the JSON file is the
//! cross-platform baseline IT can push today.

use std::path::PathBuf;
use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Policy {
    /// Block the in-app auto-updater entirely (IT manages updates out-of-band).
    #[serde(default)]
    pub disable_update: bool,
    /// Disable anonymous usage telemetry fleet-wide (overrides user consent).
    #[serde(default)]
    pub disable_telemetry: bool,
    /// Disable the third-party skills marketplace (browse + install).
    #[serde(default)]
    pub disable_marketplace: bool,
    /// Disable E2E-encrypted settings sync (the engine stops and the UI hides
    /// the feature). For fleets that forbid user data leaving the machine even
    /// as ciphertext.
    #[serde(default)]
    pub sync_disabled: bool,
    /// Disable the Agent Pager (mobile approvals): no pairing, no pushes, the
    /// UI hides the feature. For fleets that forbid approval traffic leaving
    /// the machine even as ciphertext.
    #[serde(default)]
    pub pager_disabled: bool,
    /// Disable Even Memory entirely: the background ingester, retention sweeps,
    /// graph pipeline, and the capture-source projection do not start (existing
    /// memory data is left untouched but stop accruing). For fleets that forbid
    /// personal-fact distillation on managed machines.
    #[serde(default)]
    pub memory_disabled: bool,
    /// Forbid bypass mode (agents run every action without asking). The
    /// toggle is hidden and stays off; gates keep asking. For fleets that
    /// require a human on every risky agent action.
    #[serde(default)]
    pub bypass_disabled: bool,
    /// Override the update feed URL (e.g. an internal mirror). None = default.
    /// Set this via the release endpoints for now; a runtime override is a
    /// follow-up (needs the Rust updater_builder check path).
    #[serde(default)]
    pub update_endpoint: Option<String>,
    /// Pin to a specific version: the updater only ever offers this exact
    /// version and never moves off it. Enforced via the updater's version
    /// comparator (see lib.rs). None = normal "update to newest".
    #[serde(default)]
    pub pinned_version: Option<String>,
    /// True when a policy file was actually found + parsed (so the UI can show
    /// a "managed by your organization" badge). Set by the loader, not the file.
    #[serde(skip_deserializing, default)]
    pub managed: bool,
}

fn policy_path() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("PROGRAMDATA").map(|p| PathBuf::from(p).join("Even").join("policy.json"))
    }
    #[cfg(target_os = "macos")]
    {
        Some(PathBuf::from("/Library/Application Support/Even/policy.json"))
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        Some(PathBuf::from("/etc/even/policy.json"))
    }
    #[cfg(not(any(target_os = "windows", unix)))]
    {
        None
    }
}

fn load() -> Policy {
    // The cross-platform JSON file is the baseline; a native OS policy store
    // (Windows GPO registry / macOS managed Configuration Profile) then
    // OVERRIDES it, matching how mature apps resolve managed settings — the
    // MDM/GPO-pushed value wins over a local file (Docker/Chrome precedence).
    let mut p = load_json_file();
    apply_native_overrides(&mut p);
    p
}

fn load_json_file() -> Policy {
    let Some(path) = policy_path() else {
        return Policy::default();
    };
    let Ok(text) = std::fs::read_to_string(&path) else {
        return Policy::default(); // no managed policy file deployed
    };
    match parse(&text) {
        Ok(mut p) => {
            p.managed = true;
            p
        }
        Err(e) => {
            eprintln!("[policy] ignoring malformed {}: {e}", path.display());
            Policy::default()
        }
    }
}

/// Windows: overlay the GPO-deployed `HKLM\Software\Policies\Even` registry key.
/// Value names are PascalCase per Windows policy convention (DWORD 0/1 for the
/// booleans, REG_SZ for the strings).
#[cfg(target_os = "windows")]
fn apply_native_overrides(p: &mut Policy) {
    let Ok(key) = windows_registry::LOCAL_MACHINE.open(r"SOFTWARE\Policies\Even") else {
        return;
    };
    let mut found = false;
    if let Ok(v) = key.get_u32("DisableUpdate") {
        p.disable_update = v != 0;
        found = true;
    }
    if let Ok(v) = key.get_u32("DisableTelemetry") {
        p.disable_telemetry = v != 0;
        found = true;
    }
    if let Ok(v) = key.get_u32("DisableMarketplace") {
        p.disable_marketplace = v != 0;
        found = true;
    }
    if let Ok(v) = key.get_u32("SyncDisabled") {
        p.sync_disabled = v != 0;
        found = true;
    }
    if let Ok(v) = key.get_u32("PagerDisabled") {
        p.pager_disabled = v != 0;
        found = true;
    }
    if let Ok(v) = key.get_u32("MemoryDisabled") {
        p.memory_disabled = v != 0;
        found = true;
    }
    if let Ok(s) = key.get_string("UpdateEndpoint") {
        if !s.is_empty() {
            p.update_endpoint = Some(s);
            found = true;
        }
    }
    if let Ok(s) = key.get_string("PinnedVersion") {
        if !s.is_empty() {
            p.pinned_version = Some(s);
            found = true;
        }
    }
    if found {
        p.managed = true;
    }
}

/// macOS: overlay the MDM-pushed managed-preferences plist
/// (`/Library/Managed Preferences/<bundle-id>.plist`, written by a Configuration
/// Profile). Keys match the JSON schema (snake_case) for one documented schema.
#[cfg(target_os = "macos")]
fn apply_native_overrides(p: &mut Policy) {
    let path = "/Library/Managed Preferences/io.tryeven.app.plist";
    let Ok(val) = plist::Value::from_file(path) else {
        return;
    };
    let Some(dict) = val.as_dictionary() else {
        return;
    };
    let mut found = false;
    let mut b = |key: &str, slot: &mut bool| {
        if let Some(v) = dict.get(key).and_then(|v| v.as_boolean()) {
            *slot = v;
            found = true;
        }
    };
    b("disable_update", &mut p.disable_update);
    b("disable_telemetry", &mut p.disable_telemetry);
    b("disable_marketplace", &mut p.disable_marketplace);
    b("sync_disabled", &mut p.sync_disabled);
    b("pager_disabled", &mut p.pager_disabled);
    b("memory_disabled", &mut p.memory_disabled);
    if let Some(s) = dict.get("update_endpoint").and_then(|v| v.as_string()) {
        if !s.is_empty() {
            p.update_endpoint = Some(s.to_string());
            found = true;
        }
    }
    if let Some(s) = dict.get("pinned_version").and_then(|v| v.as_string()) {
        if !s.is_empty() {
            p.pinned_version = Some(s.to_string());
            found = true;
        }
    }
    if found {
        p.managed = true;
    }
}

/// Linux (and anything else): the JSON file at `/etc/even/policy.json` IS the
/// native managed-config location (Chrome's pattern), so there's no extra store.
#[cfg(not(any(target_os = "windows", target_os = "macos")))]
fn apply_native_overrides(_p: &mut Policy) {}

/// Parse a policy JSON document. Split out so it can be unit-tested without a
/// real file. Unknown keys are ignored (forward compatibility).
fn parse(text: &str) -> Result<Policy, String> {
    serde_json::from_str::<Policy>(text).map_err(|e| e.to_string())
}

/// The effective managed policy for this process (read once, cached). Managed
/// policy is machine-wide and only changes on redeploy, so a restart to pick up
/// a change is the expected, standard behavior.
pub fn get() -> &'static Policy {
    static POLICY: OnceLock<Policy> = OnceLock::new();
    POLICY.get_or_init(load)
}

/// Expose the effective policy to the UI (to disable managed controls and show
/// a "managed by your organization" badge).
#[tauri::command]
pub fn policy_get() -> Policy {
    get().clone()
}

#[cfg(test)]
mod tests {
    use super::parse;

    #[test]
    fn empty_and_missing_fields_default_to_unmanaged() {
        let p = parse("{}").unwrap();
        assert!(!p.disable_update && !p.disable_telemetry && !p.disable_marketplace);
        assert!(p.update_endpoint.is_none() && p.pinned_version.is_none());
    }

    #[test]
    fn partial_policy_parses_and_ignores_unknown_keys() {
        let p = parse(r#"{ "disable_telemetry": true, "pinned_version": "0.0.19-beta", "future_key": 1 }"#)
            .unwrap();
        assert!(p.disable_telemetry);
        assert!(!p.disable_update);
        assert_eq!(p.pinned_version.as_deref(), Some("0.0.19-beta"));
    }

    #[test]
    fn sync_disabled_parses_and_defaults_off() {
        assert!(!parse("{}").unwrap().sync_disabled);
        assert!(parse(r#"{ "sync_disabled": true }"#).unwrap().sync_disabled);
    }

    #[test]
    fn pager_disabled_parses_and_defaults_off() {
        assert!(!parse("{}").unwrap().pager_disabled);
        assert!(parse(r#"{ "pager_disabled": true }"#).unwrap().pager_disabled);
    }

    #[test]
    fn memory_disabled_parses_and_defaults_off() {
        assert!(!parse("{}").unwrap().memory_disabled);
        assert!(parse(r#"{ "memory_disabled": true }"#).unwrap().memory_disabled);
    }

    #[test]
    fn malformed_json_is_an_error_not_a_panic() {
        assert!(parse("{ not json").is_err());
    }
}
