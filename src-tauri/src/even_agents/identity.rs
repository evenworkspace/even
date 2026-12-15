//! Even Agents — SSO + SCIM identity primitives (GAP-8 / GAP-9). Local-first, offline.
//!
//! Real OIDC/SAML SSO and SCIM provisioning require a live IdP (RS256/JWKS) and a SCIM push
//! endpoint — infrastructure Even (a local-first desktop app) does not host. What Even CAN do
//! locally is VERIFY + ENFORCE signed identity artifacts that an enterprise's SSO/SCIM bridge
//! produces, using the same ed25519 signed-artifact model as the org policy + approval grants:
//!
//! - `IdentityAssertion` (SSO): the bridge, after a user logs into the real IdP, signs
//!   {sub, email, groups, validity} with a pinned IdP-bridge key. Even verifies it and maps the
//!   asserted groups -> roles via the org policy's group_role_map.
//! - `SignedRoster` (SCIM): the bridge signs the current user/group roster with the org root
//!   key; Even verifies + stores it so role lookups don't depend on a per-login assertion.
//!
//! The remaining external piece (documented): standing up the IdP/JWKS + SCIM endpoint and a
//! small bridge that emits these signed artifacts. Even does the verification + RBAC mapping.
#![allow(dead_code)]

use serde::{Deserialize, Serialize};

use crate::even_agents::org::{self, Role, VerifiedOrgPolicy};

const IDENTITY_DOMAIN: &[u8] = b"even-identity-assertion-v1\0";
const ROSTER_DOMAIN: &[u8] = b"even-roster-v1\0";

/// A signed SSO assertion: the IdP-bridge attests an authenticated identity + its groups.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct IdentityAssertion {
    pub sub: String,
    pub email: String,
    #[serde(default)]
    pub groups: Vec<String>,
    pub issued_at: i64,
    pub expires_at: i64,
    /// "ed25519:<hex>" of the IdP-bridge key (must equal the pinned bridge key).
    pub issuer_key_id: String,
    pub signature: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct VerifiedIdentity {
    pub sub: String,
    pub email: String,
    pub roles: Vec<Role>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RosterUser {
    pub email: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key_id: Option<String>,
    pub roles: Vec<Role>,
}

/// A signed user/group roster (SCIM bridge output), signed by the org root key.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SignedRoster {
    pub users: Vec<RosterUser>,
    pub issued_at: i64,
    /// "ed25519:<hex>" of the org root key (must equal the pinned root).
    pub signer_key_id: String,
    pub signature: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IdentityError {
    NotPinnedIssuer,
    BadSignature,
    Expired,
    Malformed(String),
}

impl std::fmt::Display for IdentityError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            IdentityError::NotPinnedIssuer => write!(f, "assertion issuer is not the pinned IdP-bridge key"),
            IdentityError::BadSignature => write!(f, "signature verification failed"),
            IdentityError::Expired => write!(f, "assertion expired"),
            IdentityError::Malformed(s) => write!(f, "malformed: {s}"),
        }
    }
}

fn body_without_sig<T: Serialize>(v: &T) -> Result<serde_json::Value, IdentityError> {
    let mut val = serde_json::to_value(v).map_err(|e| IdentityError::Malformed(e.to_string()))?;
    if let Some(obj) = val.as_object_mut() {
        obj.remove("signature");
    }
    Ok(val)
}

/// Map a set of SSO groups to roles via the org policy's group_role_map (deduped).
pub fn resolve_roles(groups: &[String], org: &VerifiedOrgPolicy) -> Vec<Role> {
    let mut out: Vec<Role> = Vec::new();
    for g in groups {
        if let Some(m) = org.policy.group_role_map.iter().find(|m| &m.group == g) {
            for r in &m.roles {
                if !out.contains(r) {
                    out.push(*r);
                }
            }
        }
    }
    out
}

/// Verify a signed SSO assertion against the pinned IdP-bridge key + expiry, then resolve its
/// roles from the org policy. Fail-closed on issuer mismatch / bad signature / expiry.
pub fn verify_assertion(
    assertion: &IdentityAssertion,
    pinned_issuer_key_id: &str,
    org: &VerifiedOrgPolicy,
    now_unix: i64,
) -> Result<VerifiedIdentity, IdentityError> {
    if assertion.issuer_key_id != pinned_issuer_key_id {
        return Err(IdentityError::NotPinnedIssuer);
    }
    if now_unix >= assertion.expires_at {
        return Err(IdentityError::Expired);
    }
    let body = body_without_sig(assertion)?;
    if !org::verify_value(&assertion.issuer_key_id, IDENTITY_DOMAIN, &body, &assertion.signature) {
        return Err(IdentityError::BadSignature);
    }
    Ok(VerifiedIdentity {
        sub: assertion.sub.clone(),
        email: assertion.email.clone(),
        roles: resolve_roles(&assertion.groups, org),
    })
}

/// Verify a signed roster against the pinned org root key.
pub fn verify_roster(
    roster: &SignedRoster,
    pinned_root_key_id: &str,
) -> Result<(), IdentityError> {
    if roster.signer_key_id != pinned_root_key_id {
        return Err(IdentityError::NotPinnedIssuer);
    }
    let body = body_without_sig(roster)?;
    if !org::verify_value(&roster.signer_key_id, ROSTER_DOMAIN, &body, &roster.signature) {
        return Err(IdentityError::BadSignature);
    }
    Ok(())
}

// ---------------- disk + commands ----------------

fn idp_bridge_key() -> Option<String> {
    let p = org::org_dir().ok()?.join("idp-bridge-key.txt");
    std::fs::read_to_string(p).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

fn roster_path() -> Result<std::path::PathBuf, String> {
    Ok(org::org_dir()?.join("roster.json"))
}

fn store_roster_in(dir: &std::path::Path, roster: &SignedRoster) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("create org dir: {e}"))?;
    let bytes = serde_json::to_vec_pretty(roster).map_err(|e| e.to_string())?;
    let p = dir.join("roster.json");
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, bytes).map_err(|e| format!("write roster: {e}"))?;
    std::fs::rename(&tmp, &p).map_err(|e| format!("commit roster: {e}"))
}

/// Verify a signed SSO assertion (JSON) against the pinned IdP-bridge key + org policy, and
/// return the identity + its resolved roles. Audited.
#[tauri::command]
pub fn even_agent_identity_verify(assertion_json: String, now_unix: i64) -> Result<VerifiedIdentity, String> {
    let assertion: IdentityAssertion =
        serde_json::from_str(&assertion_json).map_err(|e| format!("parse assertion: {e}"))?;
    let pinned = idp_bridge_key().ok_or("no pinned IdP-bridge key provisioned (org/idp-bridge-key.txt)")?;
    let org = org::load_verified_policy(now_unix)
        .map_err(|e| format!("org policy invalid: {e}"))?
        .ok_or("no org policy loaded")?;
    let res = verify_assertion(&assertion, &pinned, &org, now_unix).map_err(|e| e.to_string());
    let decision = if res.is_ok() {
        crate::even_agents::audit::LedgerDecision::Allowed
    } else {
        crate::even_agents::audit::LedgerDecision::Denied
    };
    crate::even_agents::audit::note_org_event(
        "sso",
        decision,
        Some(format!("assertion for {}", assertion.email)),
        now_unix,
    );
    res
}

/// Import a signed roster file (verified against the pinned org root key), store it. Returns
/// the number of users. Audited.
#[tauri::command]
pub fn even_agent_roster_import(path: String, now_unix: i64) -> Result<usize, String> {
    let raw = std::fs::read(&path).map_err(|e| format!("read roster: {e}"))?;
    let roster: SignedRoster = serde_json::from_slice(&raw).map_err(|e| format!("parse roster: {e}"))?;
    let pinned = org::load_pinned_root().ok_or("no pinned org root key provisioned")?;
    verify_roster(&roster, &pinned).map_err(|e| format!("roster rejected: {e}"))?;
    let n = roster.users.len();
    store_roster_in(&org::org_dir()?, &roster)?;
    crate::even_agents::audit::note_org_event(
        "scim",
        crate::even_agents::audit::LedgerDecision::Allowed,
        Some(format!("imported roster: {n} users")),
        now_unix,
    );
    Ok(n)
}

/// The stored roster's users (emails + roles; key ids are public identifiers, no secrets).
#[tauri::command(async)]
pub fn even_agent_roster_list() -> Result<Vec<RosterUser>, String> {
    let p = roster_path()?;
    match std::fs::read(&p) {
        Ok(b) => {
            let r: SignedRoster = serde_json::from_slice(&b).map_err(|e| e.to_string())?;
            Ok(r.users)
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::even_agents::org::{
        sign_value, verify_org_policy, GroupRoleMap, OrgPolicy, RoleBinding, SignedOrgPolicy,
    };
    use ed25519_dalek::SigningKey;

    fn kid(sk: &SigningKey) -> String {
        format!("ed25519:{}", hex::encode(sk.verifying_key().to_bytes()))
    }

    fn org_with_groups(root: &SigningKey, root_kid: &str) -> VerifiedOrgPolicy {
        let policy = OrgPolicy {
            org_id: "acme".into(),
            policy_version: 1,
            issued_at: 1000,
            expires_at: Some(1_000_000),
            enterprise_mode: true,
            root_keys: vec![root_kid.to_string()],
            roles: vec![RoleBinding { key_id: root_kid.to_string(), roles: vec![Role::Admin], display_name: None }],
            group_role_map: vec![
                GroupRoleMap { group: "eng-leads".into(), roles: vec![Role::Approver] },
                GroupRoleMap { group: "platform-admins".into(), roles: vec![Role::Admin, Role::Auditor] },
            ],
            catalog: vec![],
            secret_rules: vec![],
            allow_critical_grants: true,
            install_quorum: 1,
            critical_quorum: 1,
            revoked_digests: vec![],
            revoked_packages: vec![],
        };
        let body = serde_json::to_value(&policy).unwrap();
        let sig = sign_value(root, b"even-org-policy-v1\0", &body).unwrap();
        let signed = SignedOrgPolicy { policy, signer_key_id: root_kid.to_string(), signature: sig };
        verify_org_policy(&signed, root_kid, 2000).unwrap()
    }

    fn signed_assertion(idp: &SigningKey, idp_kid: &str, groups: Vec<String>, expires_at: i64) -> IdentityAssertion {
        let mut a = IdentityAssertion {
            sub: "u-123".into(),
            email: "dev@acme.com".into(),
            groups,
            issued_at: 1000,
            expires_at,
            issuer_key_id: idp_kid.to_string(),
            signature: String::new(),
        };
        let body = body_without_sig(&a).unwrap();
        a.signature = sign_value(idp, IDENTITY_DOMAIN, &body).unwrap();
        a
    }

    #[test]
    fn sso_assertion_verify_resolve_expire_forge() {
        let root = SigningKey::from_bytes(&[1u8; 32]);
        let root_kid = kid(&root);
        let idp = SigningKey::from_bytes(&[2u8; 32]);
        let idp_kid = kid(&idp);
        let outsider = SigningKey::from_bytes(&[9u8; 32]);
        let org = org_with_groups(&root, &root_kid);

        // valid assertion -> roles resolved from groups
        let a = signed_assertion(&idp, &idp_kid, vec!["platform-admins".into(), "unknown".into()], 1_000_000);
        let vi = verify_assertion(&a, &idp_kid, &org, 2000).unwrap();
        assert_eq!(vi.email, "dev@acme.com");
        assert!(vi.roles.contains(&Role::Admin) && vi.roles.contains(&Role::Auditor));
        assert!(!vi.roles.contains(&Role::Approver)); // "unknown" group maps to nothing

        // expired
        let ae = signed_assertion(&idp, &idp_kid, vec![], 1500);
        assert!(matches!(verify_assertion(&ae, &idp_kid, &org, 2000), Err(IdentityError::Expired)));

        // wrong pinned issuer
        assert!(matches!(verify_assertion(&a, &root_kid, &org, 2000), Err(IdentityError::NotPinnedIssuer)));

        // forged: claims the idp key id but signed by an outsider
        let mut forged = signed_assertion(&outsider, &idp_kid, vec![], 1_000_000);
        forged.issuer_key_id = idp_kid.clone();
        let body = body_without_sig(&forged).unwrap();
        forged.signature = sign_value(&outsider, IDENTITY_DOMAIN, &body).unwrap();
        assert!(matches!(verify_assertion(&forged, &idp_kid, &org, 2000), Err(IdentityError::BadSignature)));
    }

    #[test]
    fn scim_roster_verify_and_store() {
        let root = SigningKey::from_bytes(&[1u8; 32]);
        let root_kid = kid(&root);
        let mut roster = SignedRoster {
            users: vec![
                RosterUser { email: "a@acme.com".into(), key_id: None, roles: vec![Role::Installer] },
                RosterUser { email: "b@acme.com".into(), key_id: None, roles: vec![Role::Approver] },
            ],
            issued_at: 1000,
            signer_key_id: root_kid.clone(),
            signature: String::new(),
        };
        let body = body_without_sig(&roster).unwrap();
        roster.signature = sign_value(&root, ROSTER_DOMAIN, &body).unwrap();
        assert!(verify_roster(&roster, &root_kid).is_ok());

        // wrong root -> rejected
        let other = kid(&SigningKey::from_bytes(&[7u8; 32]));
        assert_eq!(verify_roster(&roster, &other), Err(IdentityError::NotPinnedIssuer));

        // tampered users -> bad signature
        let mut t = roster.clone();
        t.users[0].roles = vec![Role::Admin];
        assert_eq!(verify_roster(&t, &root_kid), Err(IdentityError::BadSignature));

        // store + reload (hermetic temp dir)
        let dir = std::env::temp_dir().join(format!("even-roster-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        store_roster_in(&dir, &roster).unwrap();
        let reloaded: SignedRoster = serde_json::from_slice(&std::fs::read(dir.join("roster.json")).unwrap()).unwrap();
        assert_eq!(reloaded.users.len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
