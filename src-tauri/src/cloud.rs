//! Even Teams/Enterprise cloud enrollment.
//!
//! The Supabase control plane never executes agents and never receives source code,
//! prompts, terminal output, or secret values. This module accepts only signed control
//! artifacts, verifies them with the existing local Even Agents verifier, then commits
//! them atomically to the offline org store.

use serde::Serialize;

use crate::even_agents::org::{self, ApprovalGrant, LocalApprover, SignedOrgPolicy};
use crate::even_agents::secrets::{KeychainStore, OsKeychain, SecretError};

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
// The SaaS build pins Even's public control-plane root. Private Enterprise builds
// may replace this public file during their release pipeline; the private key is
// never present in source or build artifacts.
const COMPILED_POLICY_ROOT: &str = include_str!("../../config/even-policy-root.txt");

#[derive(Serialize)]
pub struct CloudDeviceContext {
    install_id: String,
    name: String,
    os: String,
    arch: String,
    app_version: String,
    public_key: String,
}

#[derive(Serialize)]
pub struct CloudApplyResult {
    org_id: String,
    policy_version: u64,
    signer_key_id: String,
    grants_applied: usize,
    catalog_count: usize,
}

fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs() as i64)
        .unwrap_or(0)
}

fn device_name() -> String {
    for key in ["COMPUTERNAME", "HOSTNAME"] {
        if let Some(value) = std::env::var_os(key).and_then(|value| value.into_string().ok()) {
            if !value.trim().is_empty() {
                return value.trim().to_string();
            }
        }
    }
    "This device".to_string()
}

#[tauri::command(async)]
pub fn cloud_device_context() -> Result<CloudDeviceContext, String> {
    let approver = LocalApprover::load_or_create(&OsKeychain)?;
    Ok(CloudDeviceContext {
        install_id: crate::telemetry::install_id(),
        name: device_name(),
        os: std::env::consts::OS.to_string(),
        arch: std::env::consts::ARCH.to_string(),
        app_version: APP_VERSION.to_string(),
        public_key: approver.key_id(),
    })
}

fn write_atomic(path: &std::path::Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|error| format!("create {}: {error}", parent.display()))?;
    }
    let temp = path.with_extension("tmp");
    std::fs::write(&temp, bytes).map_err(|error| format!("write {}: {error}", temp.display()))?;
    std::fs::rename(&temp, path).map_err(|error| format!("commit {}: {error}", path.display()))
}

/// Verify and atomically apply the signed policy plus any remote approval grants.
///
/// Trust rule:
/// - production builds pin the public root in `config/even-policy-root.txt`;
/// - an already-enrolled device pins its existing root and rejects rotation;
/// - each organization policy still carries its organization id, version, and expiry,
///   and the existing local pin rejects unexpected rotation after enrollment.
#[tauri::command]
pub fn cloud_apply_control_state(
    signed_policy_json: String,
    grant_jsons: Vec<String>,
) -> Result<CloudApplyResult, String> {
    apply_control_state_in(
        &org::org_dir()?,
        COMPILED_POLICY_ROOT,
        now_unix(),
        &signed_policy_json,
        &grant_jsons,
    )
}

fn apply_control_state_in(
    directory: &std::path::Path,
    compiled_policy_root: &str,
    now: i64,
    signed_policy_json: &str,
    grant_jsons: &[String],
) -> Result<CloudApplyResult, String> {
    let signed: SignedOrgPolicy = serde_json::from_str(&signed_policy_json)
        .map_err(|error| format!("parse signed policy: {error}"))?;
    let signer = signed.signer_key_id.trim().to_string();
    if signer != compiled_policy_root.trim() {
        return Err(
            "control-plane signer does not match the root baked into this Even build".into(),
        );
    }

    let pin_path = directory.join("pinned-root.txt");
    if let Ok(existing) = std::fs::read_to_string(&pin_path) {
        if !existing.trim().is_empty() && existing.trim() != signer {
            return Err(
                "organization root rotation rejected; an administrator must re-enroll this device"
                    .into(),
            );
        }
    }

    let verified = org::verify_org_policy(&signed, &signer, now)
        .map_err(|error| format!("signed organization policy rejected: {error}"))?;

    // Verify every remote grant before mutating local state. One malformed artifact aborts
    // the batch so the endpoint never enters a half-trusted state.
    let mut grants = Vec::new();
    for raw in grant_jsons {
        let grant: ApprovalGrant =
            serde_json::from_str(&raw).map_err(|error| format!("parse approval grant: {error}"))?;
        org::verify_grant(&grant, &verified, now)
            .map_err(|error| format!("remote approval grant rejected: {error}"))?;
        grants.push(grant);
    }

    let policy_bytes = serde_json::to_vec_pretty(&signed).map_err(|error| error.to_string())?;
    write_atomic(&pin_path, format!("{signer}\n").as_bytes())?;
    write_atomic(&directory.join("policy.json"), &policy_bytes)?;
    for grant in &grants {
        let bytes = serde_json::to_vec_pretty(grant).map_err(|error| error.to_string())?;
        write_atomic(
            &directory
                .join("grants")
                .join(format!("{}.json", grant.grant_id)),
            &bytes,
        )?;
    }

    Ok(CloudApplyResult {
        org_id: verified.policy.org_id.clone(),
        policy_version: verified.policy.policy_version,
        signer_key_id: signer,
        grants_applied: grants.len(),
        catalog_count: verified.policy.catalog.len(),
    })
}

// ── settings-sync key cache ─────────────────────────────────────────────────
// The frontend derives/unwraps the settings-sync data key (DEK) entirely
// client-side; it parks the unwrapped key in the OS keychain here so the user
// types the passphrase once per machine. The key never appears in any file,
// log, or network payload, and is stored per signed-in user id.

const SYNC_KEYCHAIN_SERVICE: &str = "even-settings-sync";

fn sync_keychain_account(user_id: &str) -> Result<String, String> {
    let trimmed = user_id.trim();
    let valid = trimmed.len() == 36
        && trimmed
            .chars()
            .all(|character| character.is_ascii_hexdigit() || character == '-');
    if !valid {
        return Err("invalid sync user id".into());
    }
    Ok(format!("dek:{trimmed}"))
}

fn sync_key_store_in(
    store: &dyn KeychainStore,
    user_id: &str,
    dek_base64: &str,
) -> Result<(), String> {
    let account = sync_keychain_account(user_id)?;
    // A 32-byte key is 44 base64 characters; reject anything that is not a
    // plausible key so arbitrary data cannot be parked under this entry.
    let plausible = dek_base64.len() == 44
        && dek_base64
            .chars()
            .all(|character| character.is_ascii_alphanumeric() || "+/=".contains(character));
    if !plausible {
        return Err("invalid sync key material".into());
    }
    store
        .set(SYNC_KEYCHAIN_SERVICE, &account, dek_base64.as_bytes())
        .map_err(|error| error.to_string())
}

fn sync_key_load_in(
    store: &dyn KeychainStore,
    user_id: &str,
) -> Result<Option<String>, String> {
    let account = sync_keychain_account(user_id)?;
    match store.get(SYNC_KEYCHAIN_SERVICE, &account) {
        Ok(bytes) => Ok(Some(
            String::from_utf8(bytes.to_vec()).map_err(|error| error.to_string())?,
        )),
        Err(SecretError::NotFound(_)) => Ok(None),
        Err(error) => Err(error.to_string()),
    }
}

fn sync_key_clear_in(store: &dyn KeychainStore, user_id: &str) -> Result<(), String> {
    let account = sync_keychain_account(user_id)?;
    store
        .delete(SYNC_KEYCHAIN_SERVICE, &account)
        .map_err(|error| error.to_string())
}

#[tauri::command]
pub fn cloud_sync_key_store(user_id: String, dek_base64: String) -> Result<(), String> {
    sync_key_store_in(&OsKeychain, &user_id, &dek_base64)
}

#[tauri::command(async)]
pub fn cloud_sync_key_load(user_id: String) -> Result<Option<String>, String> {
    sync_key_load_in(&OsKeychain, &user_id)
}

#[tauri::command]
pub fn cloud_sync_key_clear(user_id: String) -> Result<(), String> {
    sync_key_clear_in(&OsKeychain, &user_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::even_agents::org::{ApprovalTier, CatalogEntry, OrgPolicy, RoleBinding};

    fn test_dir(label: &str) -> std::path::PathBuf {
        std::env::temp_dir().join(format!(
            "even-cloud-{label}-{}-{}",
            std::process::id(),
            now_unix()
        ))
    }

    #[test]
    fn sync_key_cache_round_trips_and_clears_in_the_keychain() {
        use crate::even_agents::secrets::MemKeychain;
        let store = MemKeychain::default();
        let user = "11111111-1111-4111-8111-111111111111";
        let key = "A".repeat(43) + "=";
        assert_eq!(sync_key_load_in(&store, user).expect("empty load"), None);
        sync_key_store_in(&store, user, &key).expect("store");
        assert_eq!(
            sync_key_load_in(&store, user).expect("load"),
            Some(key.clone())
        );
        sync_key_clear_in(&store, user).expect("clear");
        assert_eq!(sync_key_load_in(&store, user).expect("cleared"), None);
    }

    #[test]
    fn sync_key_cache_rejects_malformed_ids_and_key_material() {
        use crate::even_agents::secrets::MemKeychain;
        let store = MemKeychain::default();
        let user = "11111111-1111-4111-8111-111111111111";
        assert!(sync_key_store_in(&store, "../etc/passwd", &("A".repeat(44))).is_err());
        assert!(sync_key_store_in(&store, user, "short").is_err());
        assert!(sync_key_store_in(&store, user, &"!".repeat(44)).is_err());
        assert!(sync_key_load_in(&store, "not a uuid").is_err());
    }

    #[test]
    fn compiled_policy_root_is_a_pinned_ed25519_key() {
        let key = COMPILED_POLICY_ROOT.trim();
        let hex = key
            .strip_prefix("ed25519:")
            .expect("compiled control-plane root must use ed25519");
        assert_eq!(hex.len(), 64);
        assert!(hex.bytes().all(|byte| byte.is_ascii_hexdigit()));
    }

    #[test]
    fn atomic_control_state_write_replaces_the_previous_value() {
        let directory = test_dir("atomic-write");
        let path = directory.join("policy.json");
        write_atomic(&path, br#"{"version":1}"#).expect("first write");
        write_atomic(&path, br#"{"version":2}"#).expect("replacement write");
        assert_eq!(
            std::fs::read_to_string(&path).expect("read committed state"),
            r#"{"version":2}"#,
        );
        assert!(!path.with_extension("tmp").exists());
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn signed_cloud_policy_is_verified_and_committed_to_an_isolated_store() {
        use ed25519_dalek::SigningKey;
        let directory = test_dir("signed-policy");
        let signing_key = SigningKey::from_bytes(&[7u8; 32]);
        let key_id = format!(
            "ed25519:{}",
            hex::encode(signing_key.verifying_key().to_bytes())
        );
        let policy = OrgPolicy {
            org_id: "11111111-1111-4111-8111-111111111111".into(),
            policy_version: 4,
            issued_at: 1_700_000_000,
            expires_at: Some(1_700_003_600),
            enterprise_mode: false,
            root_keys: vec![key_id.clone()],
            roles: Vec::<RoleBinding>::new(),
            group_role_map: vec![],
            catalog: vec![CatalogEntry {
                package_id: "even/release-test".into(),
                allowed_digests: vec!["sha256:abc".into()],
                required_tier: ApprovalTier::Low,
            }],
            secret_rules: vec![],
            allow_critical_grants: false,
            install_quorum: 1,
            critical_quorum: 1,
            revoked_digests: vec![],
            revoked_packages: vec![],
        };
        let signature = org::sign_value(
            &signing_key,
            b"even-org-policy-v1\0",
            &serde_json::to_value(&policy).expect("policy json"),
        )
        .expect("policy signature");
        let signed = SignedOrgPolicy {
            policy,
            signer_key_id: key_id.clone(),
            signature,
        };
        let result = apply_control_state_in(
            &directory,
            &key_id,
            1_700_000_100,
            &serde_json::to_string(&signed).expect("signed json"),
            &[],
        )
        .expect("verified cloud state");
        assert_eq!(result.policy_version, 4);
        assert_eq!(result.catalog_count, 1);
        assert_eq!(
            std::fs::read_to_string(directory.join("pinned-root.txt")).expect("pinned root"),
            format!("{key_id}\n"),
        );
        assert!(directory.join("policy.json").is_file());
        let _ = std::fs::remove_dir_all(directory);
    }
}
