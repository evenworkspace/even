//! Even Agents — org catalog, approval workflows, RBAC (S6). Local-first, no server.
//!
//! Codex-reviewed design (docs/even-control-plane/_codex-s6.md). The enterprise primitives
//! are SIGNED ARTIFACTS that work offline:
//! - A signed `OrgPolicy` (root of trust = a pinned admin ed25519 key, installed
//!   out-of-band like the package-signing roots). It names role bindings (key -> roles),
//!   the package catalog (+ required approval tier), and revocations.
//! - Signed `ApprovalGrant`s: an admin/approver key signs {scope, decision, expiry}. Only a
//!   valid, scoped, unexpired, role-authorized grant converts a `NeedsApproval` into `Allow`.
//!   An in-app approval is just a local UI that produces such a grant; an unsigned UI click
//!   is NOT approval.
//!
//! S6-a (this slice): the signed-artifact types, their verification (against a pinned root
//! and the policy's role bindings), and the PURE org-aware install decision. Disk loading,
//! request creation, audit events, secret/install wiring, and Tauri commands are S6-b/c.
//!
//! Honest scope: this is enforceable only for Even-controlled operations. It cannot prove
//! employment, stop an OS admin from editing local files, or do remote revocation without a
//! refreshed signed artifact. SSO/SCIM/quorum/remote inbox are deferred (S8/S9).
#![allow(dead_code)]

use serde::{Deserialize, Serialize};

use crate::even_agents::canonical;
use crate::even_agents::manifest::RiskLevel;
use crate::even_agents::policy::{Decision, Obligation, ReasonCode};

const ORG_POLICY_DOMAIN: &[u8] = b"even-org-policy-v1\0";
const GRANT_DOMAIN: &[u8] = b"even-approval-grant-v1\0";

fn default_quorum() -> u32 {
    1
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Admin,
    Approver,
    Installer,
    Auditor,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalTier {
    Low,
    Medium,
    High,
    Critical,
}

impl ApprovalTier {
    fn from_risk(r: Option<&RiskLevel>) -> Self {
        match r {
            Some(RiskLevel::Critical) => ApprovalTier::Critical,
            Some(RiskLevel::High) => ApprovalTier::High,
            Some(RiskLevel::Medium) => ApprovalTier::Medium,
            _ => ApprovalTier::Low,
        }
    }
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalResolution {
    Approved,
    Denied,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ApprovalScope {
    PackageInstall { package_id: String, version: String, digest: String },
    SecretAccess { install_id: String, secret_ref: String },
    Capability { install_id: String, capability: String },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GroupRoleMap {
    pub group: String,
    pub roles: Vec<Role>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RoleBinding {
    /// "ed25519:<hex pubkey>" — the public key is embedded in the id (the principal).
    pub key_id: String,
    pub roles: Vec<Role>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CatalogEntry {
    pub package_id: String,
    /// Allowed payload digests; empty = any version of this package is allowed.
    #[serde(default)]
    pub allowed_digests: Vec<String>,
    pub required_tier: ApprovalTier,
}

/// An org rule that gates release of a specific secret behind an approval tier. Without a
/// matching rule a declared secret releases normally (the capability check still applies).
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SecretRule {
    /// secret_ref (bare name or full even-secret:// uri); matched after normalization.
    pub secret_ref: String,
    pub required_tier: ApprovalTier,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct OrgPolicy {
    pub org_id: String,
    pub policy_version: u64,
    pub issued_at: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<i64>,
    /// When true, enforce deny-by-default (catalog + approval tiers). When false the policy
    /// is advisory and only revocations are enforced (dev preserves current behavior).
    pub enterprise_mode: bool,
    /// Key ids permitted to sign this policy (the signer must be one of these AND the pinned root).
    pub root_keys: Vec<String>,
    pub roles: Vec<RoleBinding>,
    /// SSO group -> roles mapping (GAP-8): a verified IdentityAssertion's groups resolve to
    /// these roles. Additive (default empty).
    #[serde(default)]
    pub group_role_map: Vec<GroupRoleMap>,
    #[serde(default)]
    pub catalog: Vec<CatalogEntry>,
    /// Per-secret approval rules (S6-b2): release of these secrets is gated by an approval tier.
    #[serde(default)]
    pub secret_rules: Vec<SecretRule>,
    /// Critical-tier installs are deny-by-default unless this is true (then Admin grants allow).
    #[serde(default)]
    pub allow_critical_grants: bool,
    /// Distinct approver signatures required to approve a Medium/High install (default 1).
    #[serde(default = "default_quorum")]
    pub install_quorum: u32,
    /// Distinct Admin signatures required to approve a Critical install (default 1).
    #[serde(default = "default_quorum")]
    pub critical_quorum: u32,
    #[serde(default)]
    pub revoked_digests: Vec<String>,
    #[serde(default)]
    pub revoked_packages: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SignedOrgPolicy {
    pub policy: OrgPolicy,
    pub signer_key_id: String,
    pub signature: String,
}

/// Proof that an OrgPolicy verified against the pinned root and is unexpired.
#[derive(Clone, Debug)]
pub struct VerifiedOrgPolicy {
    pub policy: OrgPolicy,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ApprovalGrant {
    pub grant_id: String,
    pub scope: ApprovalScope,
    pub decision: ApprovalResolution,
    /// "ed25519:<hex pubkey>" of the approver.
    pub approver_key_id: String,
    pub issued_at: i64,
    pub expires_at: i64,
    pub policy_version: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// GAP-6 attestation hook: opaque evidence the approver key is hardware-backed/attested
    /// (signed as part of the grant body). None today (software keychain key).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attestation_evidence: Option<String>,
    pub signature: String,
}

/// Proof that an ApprovalGrant verified against the org policy's role bindings + is unexpired.
#[derive(Clone, Debug)]
pub struct VerifiedGrant {
    pub grant: ApprovalGrant,
    pub approver_roles: Vec<Role>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum OrgError {
    NotPinnedRoot,
    SignerNotAuthorized,
    BadSignature,
    Expired,
    Malformed(String),
    ApproverUnknown,
    ApproverNotAuthorized,
    Denied,
}

impl std::fmt::Display for OrgError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            OrgError::NotPinnedRoot => write!(f, "org policy signer is not the pinned root key"),
            OrgError::SignerNotAuthorized => write!(f, "org policy signer not in root_keys"),
            OrgError::BadSignature => write!(f, "signature verification failed"),
            OrgError::Expired => write!(f, "expired"),
            OrgError::Malformed(s) => write!(f, "malformed: {s}"),
            OrgError::ApproverUnknown => write!(f, "approver key not bound in org policy"),
            OrgError::ApproverNotAuthorized => write!(f, "approver lacks an approving role"),
            OrgError::Denied => write!(f, "grant decision is Denied"),
        }
    }
}

/// "ed25519:<hex>" -> raw 32-byte pubkey.
pub(crate) fn pubkey_from_key_id(key_id: &str) -> Option<[u8; 32]> {
    let hex_part = key_id.strip_prefix("ed25519:")?;
    let bytes = hex::decode(hex_part).ok()?;
    if bytes.len() != 32 {
        return None;
    }
    let mut k = [0u8; 32];
    k.copy_from_slice(&bytes);
    Some(k)
}

/// Key id for a public key.
pub fn key_id_for(pubkey: &[u8; 32]) -> String {
    format!("ed25519:{}", hex::encode(pubkey))
}

/// Domain-separated ed25519 verify over JCS(value) (value already excludes the signature).
pub(crate) fn verify_value(key_id: &str, domain: &[u8], value: &serde_json::Value, sig_hex: &str) -> bool {
    let Some(pk) = pubkey_from_key_id(key_id) else { return false };
    let sb = match hex::decode(sig_hex) {
        Ok(b) if b.len() == 64 => b,
        _ => return false,
    };
    let json = match serde_json::to_string(value) {
        Ok(j) => j,
        Err(_) => return false,
    };
    let canon = match canonical::canonicalize(&json) {
        Ok(c) => c,
        Err(_) => return false,
    };
    let mut msg = Vec::with_capacity(domain.len() + canon.len());
    msg.extend_from_slice(domain);
    msg.extend_from_slice(&canon);
    let vk = match ed25519_dalek::VerifyingKey::from_bytes(&pk) {
        Ok(v) => v,
        Err(_) => return false,
    };
    let mut sa = [0u8; 64];
    sa.copy_from_slice(&sb);
    vk.verify_strict(&msg, &ed25519_dalek::Signature::from_bytes(&sa)).is_ok()
}

/// Domain-separated ed25519 sign over JCS(value). For the local signing workflow + tests.
pub fn sign_value(
    signing_key: &ed25519_dalek::SigningKey,
    domain: &[u8],
    value: &serde_json::Value,
) -> Result<String, String> {
    use ed25519_dalek::Signer;
    let json = serde_json::to_string(value).map_err(|e| e.to_string())?;
    let canon = canonical::canonicalize(&json)?;
    let mut msg = Vec::with_capacity(domain.len() + canon.len());
    msg.extend_from_slice(domain);
    msg.extend_from_slice(&canon);
    Ok(hex::encode(signing_key.sign(&msg).to_bytes()))
}

/// Verify a signed org policy against the PINNED root key id (provided out-of-band) and
/// the expiry. The signer must equal the pinned root AND be listed in root_keys.
pub fn verify_org_policy(
    signed: &SignedOrgPolicy,
    pinned_root_key_id: &str,
    now_unix: i64,
) -> Result<VerifiedOrgPolicy, OrgError> {
    if signed.signer_key_id != pinned_root_key_id {
        return Err(OrgError::NotPinnedRoot);
    }
    if !signed.policy.root_keys.iter().any(|k| k == &signed.signer_key_id) {
        return Err(OrgError::SignerNotAuthorized);
    }
    if let Some(exp) = signed.policy.expires_at {
        if now_unix >= exp {
            return Err(OrgError::Expired);
        }
    }
    let body = serde_json::to_value(&signed.policy).map_err(|e| OrgError::Malformed(e.to_string()))?;
    if !verify_value(&signed.signer_key_id, ORG_POLICY_DOMAIN, &body, &signed.signature) {
        return Err(OrgError::BadSignature);
    }
    Ok(VerifiedOrgPolicy { policy: signed.policy.clone() })
}

/// Verify an approval grant against the verified org policy's role bindings + expiry.
/// The approver must be bound with Admin or Approver. Returns the approver's roles so the
/// caller can check tier-specific role requirements (e.g. Critical needs Admin).
pub fn verify_grant(
    grant: &ApprovalGrant,
    org: &VerifiedOrgPolicy,
    now_unix: i64,
) -> Result<VerifiedGrant, OrgError> {
    if grant.decision == ApprovalResolution::Denied {
        return Err(OrgError::Denied);
    }
    if now_unix >= grant.expires_at {
        return Err(OrgError::Expired);
    }
    let binding = org
        .policy
        .roles
        .iter()
        .find(|b| b.key_id == grant.approver_key_id)
        .ok_or(OrgError::ApproverUnknown)?;
    let can_approve = binding.roles.iter().any(|r| matches!(r, Role::Admin | Role::Approver));
    if !can_approve {
        return Err(OrgError::ApproverNotAuthorized);
    }
    // Signature over the grant body without its own signature field.
    let mut body = serde_json::to_value(grant).map_err(|e| OrgError::Malformed(e.to_string()))?;
    if let Some(obj) = body.as_object_mut() {
        obj.remove("signature");
    }
    if !verify_value(&grant.approver_key_id, GRANT_DOMAIN, &body, &grant.signature) {
        return Err(OrgError::BadSignature);
    }
    Ok(VerifiedGrant { grant: grant.clone(), approver_roles: binding.roles.clone() })
}

/// Does a verified grant authorize THIS install (exact scope match), and is the approver's
/// role sufficient for `tier` (Critical requires Admin)?
fn grant_authorizes_install(
    g: &VerifiedGrant,
    package_id: &str,
    version: &str,
    digest: &str,
    tier: ApprovalTier,
) -> bool {
    let scope_ok = matches!(
        &g.grant.scope,
        ApprovalScope::PackageInstall { package_id: p, version: v, digest: d }
            if p == package_id && v == version && d == digest
    );
    if !scope_ok {
        return false;
    }
    match tier {
        ApprovalTier::Critical => g.approver_roles.contains(&Role::Admin),
        _ => g.approver_roles.iter().any(|r| matches!(r, Role::Admin | Role::Approver)),
    }
}

/// The org-aware install decision. With no policy (or a non-enterprise policy) this is
/// permissive except for explicit revocations (dev preserves current behavior). In
/// enterprise mode it is deny-by-default: not-in-catalog -> Deny; tier Low -> Allow;
/// Medium/High -> Allow iff a valid scoped grant exists, else NeedsApproval; Critical ->
/// Deny unless the policy allows critical grants and an Admin grant authorizes it.
pub fn evaluate_install_with_org(
    package_id: &str,
    version: &str,
    payload_digest: &str,
    declared_risk: Option<&RiskLevel>,
    default_tier: Option<&str>,
    org: Option<&VerifiedOrgPolicy>,
    grants: &[VerifiedGrant],
    now_unix: i64,
) -> Decision {
    let _ = now_unix;
    let Some(org) = org else {
        // No org policy: dev fallback (existing risk gating, dev override on). The
        // `default_tier` fold lives in `evaluate_install` so no caller can drop it.
        return crate::even_agents::policy::evaluate_install(declared_risk, default_tier, true);
    };
    let p = &org.policy;

    // Revocation is always enforced, even in advisory mode.
    if p.revoked_packages.iter().any(|r| r == package_id)
        || p.revoked_digests.iter().any(|d| d == payload_digest)
    {
        return Decision::Deny { reason: ReasonCode::PackageRevoked };
    }

    if !p.enterprise_mode {
        // Advisory policy: behave like dev (permissive) beyond revocation.
        return crate::even_agents::policy::evaluate_install(declared_risk, default_tier, true);
    }

    // Enterprise: catalog membership required.
    let entry = p.catalog.iter().find(|c| c.package_id == package_id);
    let Some(entry) = entry else {
        return Decision::Deny { reason: ReasonCode::NotInCatalog };
    };
    if !entry.allowed_digests.is_empty() && !entry.allowed_digests.iter().any(|d| d == payload_digest) {
        return Decision::Deny { reason: ReasonCode::NotInCatalog };
    }

    // The signed `requested_policy.default_tier` tightens the approval tier exactly as
    // a higher `declared_risk` would (S4 fold), so a `deny` manifest cannot install as
    // its declared-low-risk self.
    let effective_risk = crate::even_agents::policy::effective_install_risk(declared_risk, default_tier);
    let tier = entry.required_tier.max(ApprovalTier::from_risk(effective_risk.as_ref()));
    // Count DISTINCT approver keys whose grant authorizes this exact install (multi-admin
    // quorum: two grants from the same approver count once).
    let distinct_approvers: std::collections::BTreeSet<&str> = grants
        .iter()
        .filter(|g| grant_authorizes_install(g, package_id, version, payload_digest, tier))
        .map(|g| g.grant.approver_key_id.as_str())
        .collect();
    let approvals = distinct_approvers.len() as u32;

    match tier {
        ApprovalTier::Low => Decision::Allow { obligations: vec![Obligation::AuditRequired] },
        ApprovalTier::Medium | ApprovalTier::High => {
            if approvals >= p.install_quorum.max(1) {
                Decision::Allow { obligations: vec![Obligation::AuditRequired] }
            } else {
                Decision::NeedsApproval {
                    reason: ReasonCode::RiskTooHigh,
                    obligations: vec![Obligation::AuditRequired],
                }
            }
        }
        ApprovalTier::Critical => {
            if p.allow_critical_grants && approvals >= p.critical_quorum.max(1) {
                Decision::Allow { obligations: vec![Obligation::AuditRequired] }
            } else {
                Decision::Deny { reason: ReasonCode::RiskTooHigh }
            }
        }
    }
}

// ---------------- disk layer (S6-b) ----------------
//
// Layout under <installer root>/org:
//   pinned-root.txt   the pinned admin root key id (provisioned out-of-band)
//   policy.json       the SignedOrgPolicy
//   grants/*.json     imported/signed ApprovalGrants
//   requests/*.json   ApprovalRequests created when policy returns NeedsApproval

/// A pending approval ask, persisted for the approver UI when an enterprise install is gated.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ApprovalRequest {
    pub request_id: String,
    pub scope: ApprovalScope,
    pub requested_at: i64,
    pub policy_version: u64,
    pub reason: String,
    pub tier: ApprovalTier,
}

pub fn org_dir() -> Result<std::path::PathBuf, String> {
    Ok(crate::even_agents::installer::root()?.join("org"))
}

fn read_trimmed(path: &std::path::Path) -> Option<String> {
    std::fs::read_to_string(path).ok().map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

/// The pinned admin root key id ("ed25519:<hex>"), provisioned out-of-band by an admin.
pub fn load_pinned_root() -> Option<String> {
    org_dir().ok().and_then(|d| read_trimmed(&d.join("pinned-root.txt")))
}

/// Load + verify the org policy. `Ok(None)` = no policy present (dev/permissive). `Ok(Some)`
/// = a valid, unexpired, pinned-root-signed policy. `Err` = a policy is present but invalid
/// (missing pin, bad signature, expired, wrong root) — callers FAIL CLOSED on Err.
pub fn load_verified_policy(now_unix: i64) -> Result<Option<VerifiedOrgPolicy>, OrgError> {
    let dir = org_dir().map_err(OrgError::Malformed)?;
    load_verified_policy_in(&dir, now_unix)
}

fn load_verified_policy_in(dir: &std::path::Path, now_unix: i64) -> Result<Option<VerifiedOrgPolicy>, OrgError> {
    let raw = match std::fs::read(dir.join("policy.json")) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(OrgError::Malformed(e.to_string())),
    };
    let pinned = read_trimmed(&dir.join("pinned-root.txt")).ok_or_else(|| {
        OrgError::Malformed("org policy present but no pinned root key provisioned".into())
    })?;
    let signed: SignedOrgPolicy =
        serde_json::from_slice(&raw).map_err(|e| OrgError::Malformed(e.to_string()))?;
    Ok(Some(verify_org_policy(&signed, &pinned, now_unix)?))
}

/// Load and verify every grant in `grants/`, dropping any that fail verification.
pub fn load_verified_grants(org: &VerifiedOrgPolicy, now_unix: i64) -> Vec<VerifiedGrant> {
    match org_dir() {
        Ok(d) => load_verified_grants_in(&d, org, now_unix),
        Err(_) => Vec::new(),
    }
}

fn load_verified_grants_in(dir: &std::path::Path, org: &VerifiedOrgPolicy, now_unix: i64) -> Vec<VerifiedGrant> {
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir.join("grants")) {
        for ent in rd.flatten() {
            let p = ent.path();
            if p.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            if let Ok(b) = std::fs::read(&p) {
                if let Ok(grant) = serde_json::from_slice::<ApprovalGrant>(&b) {
                    if let Ok(v) = verify_grant(&grant, org, now_unix) {
                        out.push(v);
                    }
                }
            }
        }
    }
    out
}

fn random_id() -> String {
    let mut b = [0u8; 16];
    let _ = getrandom::getrandom(&mut b);
    hex::encode(b)
}

/// Persist an install ApprovalRequest (created when an enterprise install needs approval).
/// Returns the request id. Best-effort store; an approver later signs a matching grant.
pub fn save_install_request(
    package_id: &str,
    version: &str,
    digest: &str,
    reason: &str,
    tier: ApprovalTier,
    now_unix: i64,
) -> Result<String, String> {
    save_install_request_in(&org_dir()?, package_id, version, digest, reason, tier, now_unix)
}

fn save_install_request_in(
    org_dir: &std::path::Path,
    package_id: &str,
    version: &str,
    digest: &str,
    reason: &str,
    tier: ApprovalTier,
    now_unix: i64,
) -> Result<String, String> {
    let dir = org_dir.join("requests");
    std::fs::create_dir_all(&dir).map_err(|e| format!("create requests dir: {e}"))?;
    let request_id = random_id();
    let req = ApprovalRequest {
        request_id: request_id.clone(),
        scope: ApprovalScope::PackageInstall {
            package_id: package_id.to_string(),
            version: version.to_string(),
            digest: digest.to_string(),
        },
        requested_at: now_unix,
        policy_version: 0,
        reason: reason.to_string(),
        tier,
    };
    let bytes = serde_json::to_vec_pretty(&req).map_err(|e| e.to_string())?;
    let p = dir.join(format!("{request_id}.json"));
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, bytes).map_err(|e| format!("write request: {e}"))?;
    std::fs::rename(&tmp, &p).map_err(|e| format!("commit request: {e}"))?;
    Ok(request_id)
}

/// List pending install approval requests (for the approver UI).
pub fn list_requests() -> Vec<ApprovalRequest> {
    match org_dir() {
        Ok(d) => list_requests_in(&d),
        Err(_) => Vec::new(),
    }
}

fn list_requests_in(org_dir: &std::path::Path) -> Vec<ApprovalRequest> {
    let mut out = Vec::new();
    let dir = org_dir.join("requests");
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for ent in rd.flatten() {
            let p = ent.path();
            if p.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            if let Ok(b) = std::fs::read(&p) {
                if let Ok(r) = serde_json::from_slice::<ApprovalRequest>(&b) {
                    out.push(r);
                }
            }
        }
    }
    out
}

/// The local principal's roles per the verified policy (matching a keychain-held key id),
/// or all roles a given key id holds. With no policy, returns empty (dev = no RBAC).
pub fn roles_for(org: Option<&VerifiedOrgPolicy>, key_id: &str) -> Vec<Role> {
    org.and_then(|o| o.policy.roles.iter().find(|b| b.key_id == key_id))
        .map(|b| b.roles.clone())
        .unwrap_or_default()
}

// ---------------- local approver signing + grant store (S6-c) ----------------

/// The local operator's approval signing key, persisted in the OS keychain. Its key_id is
/// the local principal; it can only actually approve if that key_id is bound (Admin/Approver)
/// in the verified org policy.
pub struct LocalApprover {
    signing_key: ed25519_dalek::SigningKey,
}

impl LocalApprover {
    const SERVICE: &'static str = "even-agent-org";
    const ACCOUNT: &'static str = "approver-signing-key";

    pub fn load_or_create(store: &dyn crate::even_agents::secrets::KeychainStore) -> Result<Self, String> {
        use ed25519_dalek::SigningKey;
        if let Ok(bytes) = store.get(Self::SERVICE, Self::ACCOUNT) {
            if bytes.len() == 32 {
                let mut seed = [0u8; 32];
                seed.copy_from_slice(&bytes);
                return Ok(Self { signing_key: SigningKey::from_bytes(&seed) });
            }
        }
        let mut seed = [0u8; 32];
        getrandom::getrandom(&mut seed).map_err(|e| format!("approver key entropy: {e}"))?;
        let sk = SigningKey::from_bytes(&seed);
        store
            .set(Self::SERVICE, Self::ACCOUNT, &sk.to_bytes())
            .map_err(|e| format!("store approver key: {e}"))?;
        Ok(Self { signing_key: sk })
    }

    pub fn from_seed(seed: [u8; 32]) -> Self {
        Self { signing_key: ed25519_dalek::SigningKey::from_bytes(&seed) }
    }

    pub fn key_id(&self) -> String {
        key_id_for(&self.signing_key.verifying_key().to_bytes())
    }

    /// Sign an Approved grant for a pending request's scope.
    pub fn sign_grant(&self, request: &ApprovalRequest, ttl_seconds: i64, now_unix: i64) -> Result<ApprovalGrant, String> {
        let mut g = ApprovalGrant {
            grant_id: random_id(),
            scope: request.scope.clone(),
            decision: ApprovalResolution::Approved,
            approver_key_id: self.key_id(),
            issued_at: now_unix,
            expires_at: now_unix + ttl_seconds.max(1),
            policy_version: request.policy_version,
            reason: Some("approved via Even".into()),
            attestation_evidence: None,
            signature: String::new(),
        };
        let mut body = serde_json::to_value(&g).map_err(|e| e.to_string())?;
        if let Some(obj) = body.as_object_mut() {
            obj.remove("signature");
        }
        g.signature = sign_value(&self.signing_key, GRANT_DOMAIN, &body)?;
        Ok(g)
    }
}

/// Store a (already-signed) grant into `grants/`. Returns its grant_id.
pub fn store_grant(grant: &ApprovalGrant) -> Result<String, String> {
    let dir = org_dir()?.join("grants");
    std::fs::create_dir_all(&dir).map_err(|e| format!("create grants dir: {e}"))?;
    let p = dir.join(format!("{}.json", grant.grant_id));
    let tmp = p.with_extension("json.tmp");
    let bytes = serde_json::to_vec_pretty(grant).map_err(|e| e.to_string())?;
    std::fs::write(&tmp, bytes).map_err(|e| format!("write grant: {e}"))?;
    std::fs::rename(&tmp, &p).map_err(|e| format!("commit grant: {e}"))?;
    Ok(grant.grant_id.clone())
}

#[derive(Clone, Debug, Serialize)]
pub struct OrgPolicySummary {
    pub org_id: String,
    pub policy_version: u64,
    pub enterprise_mode: bool,
    pub role_count: usize,
    pub catalog_count: usize,
    pub revoked_count: usize,
    pub expires_at: Option<i64>,
}

impl OrgPolicySummary {
    fn of(p: &OrgPolicy) -> Self {
        OrgPolicySummary {
            org_id: p.org_id.clone(),
            policy_version: p.policy_version,
            enterprise_mode: p.enterprise_mode,
            role_count: p.roles.len(),
            catalog_count: p.catalog.len(),
            revoked_count: p.revoked_packages.len() + p.revoked_digests.len(),
            expires_at: p.expires_at,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct WhoAmI {
    pub key_id: String,
    pub roles: Vec<Role>,
    /// True when an enterprise policy is loaded (RBAC is in force).
    pub enterprise: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct GrantSummary {
    pub grant_id: String,
    pub scope: ApprovalScope,
    pub approver_key_id: String,
    pub expires_at: i64,
    pub valid: bool,
}

// ---------------- Tauri commands (S6-c) ----------------

/// Summary of the loaded org policy (no keys leaked). Err if a policy is present but invalid.
#[tauri::command(async)]
pub fn even_agent_org_policy_summary(now_unix: i64) -> Result<Option<OrgPolicySummary>, String> {
    match load_verified_policy(now_unix) {
        Ok(Some(v)) => Ok(Some(OrgPolicySummary::of(&v.policy))),
        Ok(None) => Ok(None),
        Err(e) => Err(format!("org policy invalid: {e}")),
    }
}

/// The local operator's key id + the roles the verified policy grants it.
#[tauri::command(async)]
pub fn even_agent_org_whoami(now_unix: i64) -> Result<WhoAmI, String> {
    let approver = LocalApprover::load_or_create(&crate::even_agents::secrets::OsKeychain)?;
    let key_id = approver.key_id();
    let policy = load_verified_policy(now_unix).ok().flatten();
    let enterprise = policy.as_ref().map(|p| p.policy.enterprise_mode).unwrap_or(false);
    let roles = roles_for(policy.as_ref(), &key_id);
    Ok(WhoAmI { key_id, roles, enterprise })
}

/// Pending install approval requests recorded when an enterprise install was gated.
#[tauri::command(async)]
pub fn even_agent_approvals_pending() -> Result<Vec<ApprovalRequest>, String> {
    Ok(list_requests())
}

/// Approve a pending request: sign a scoped grant with the local keychain key and store it.
/// Requires the local key to hold an approving role (Admin for Critical-tier requests).
#[tauri::command]
pub fn even_agent_approval_grant(request_id: String, now_unix: i64) -> Result<String, String> {
    let req = list_requests()
        .into_iter()
        .find(|r| r.request_id == request_id)
        .ok_or_else(|| format!("no pending request {request_id}"))?;
    let approver = LocalApprover::load_or_create(&crate::even_agents::secrets::OsKeychain)?;
    let key_id = approver.key_id();
    let policy = load_verified_policy(now_unix).ok().flatten();
    let roles = roles_for(policy.as_ref(), &key_id);
    let needs_admin = req.tier == ApprovalTier::Critical;
    let authorized = if needs_admin {
        roles.contains(&Role::Admin)
    } else {
        roles.iter().any(|r| matches!(r, Role::Admin | Role::Approver))
    };
    if policy.is_some() && !authorized {
        crate::even_agents::audit::note_org_event(
            "approval",
            crate::even_agents::audit::LedgerDecision::Denied,
            Some(format!("local key lacks role to approve {request_id}")),
            now_unix,
        );
        return Err("your key is not authorized to approve this request (needs Admin/Approver role in the org policy)".into());
    }
    // 30-day grant by default.
    let grant = approver.sign_grant(&req, 30 * 86_400, now_unix)?;
    let gid = store_grant(&grant)?;
    crate::even_agents::audit::note_org_event(
        "approval",
        crate::even_agents::audit::LedgerDecision::Allowed,
        Some(format!("granted {request_id} -> grant {gid}")),
        now_unix,
    );
    Ok(gid)
}

/// Import an externally-signed grant file; verifies it against the org policy before storing.
#[tauri::command]
pub fn even_agent_approval_import(path: String, now_unix: i64) -> Result<String, String> {
    let raw = std::fs::read(&path).map_err(|e| format!("read grant: {e}"))?;
    let grant: ApprovalGrant = serde_json::from_slice(&raw).map_err(|e| format!("parse grant: {e}"))?;
    let policy = load_verified_policy(now_unix)
        .map_err(|e| format!("org policy invalid: {e}"))?
        .ok_or("no org policy loaded to verify the grant against")?;
    verify_grant(&grant, &policy, now_unix).map_err(|e| format!("grant rejected: {e}"))?;
    let gid = store_grant(&grant)?;
    crate::even_agents::audit::note_org_event(
        "approval",
        crate::even_agents::audit::LedgerDecision::Allowed,
        Some(format!("imported grant {gid}")),
        now_unix,
    );
    Ok(gid)
}

/// All grants on disk with a validity flag (verified against the current policy).
#[tauri::command(async)]
pub fn even_agent_grants_list(now_unix: i64) -> Result<Vec<GrantSummary>, String> {
    let policy = load_verified_policy(now_unix).ok().flatten();
    let dir = org_dir()?.join("grants");
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(&dir) {
        for ent in rd.flatten() {
            let p = ent.path();
            if p.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            if let Ok(b) = std::fs::read(&p) {
                if let Ok(g) = serde_json::from_slice::<ApprovalGrant>(&b) {
                    let valid = policy
                        .as_ref()
                        .map(|pol| verify_grant(&g, pol, now_unix).is_ok())
                        .unwrap_or(false);
                    out.push(GrantSummary {
                        grant_id: g.grant_id,
                        scope: g.scope,
                        approver_key_id: g.approver_key_id,
                        expires_at: g.expires_at,
                        valid,
                    });
                }
            }
        }
    }
    Ok(out)
}

/// Normalize a secret_ref (bare or uri) to its canonical even-secret:// form for matching.
fn norm_secret(s: &str) -> Option<String> {
    crate::even_agents::secrets::SecretRef::parse(s).ok().map(|r| r.to_uri())
}

/// Org-scoped secret-release decision (S6-b2). Allowed unless an enterprise policy has a
/// secret rule for this ref requiring approval and no valid SecretAccess grant covers
/// (install_id, secret_ref). NeedsApproval is reported as Deny by the broker (secrets
/// fail closed). With no/advisory policy or no matching rule -> Allow.
pub fn evaluate_secret_access_with_org(
    install_id: &str,
    secret_ref: &str,
    org: Option<&VerifiedOrgPolicy>,
    grants: &[VerifiedGrant],
    now_unix: i64,
) -> Decision {
    let _ = now_unix;
    let Some(org) = org else { return Decision::Allow { obligations: vec![] } };
    if !org.policy.enterprise_mode {
        return Decision::Allow { obligations: vec![] };
    }
    let want = norm_secret(secret_ref);
    let rule = org
        .policy
        .secret_rules
        .iter()
        .find(|r| norm_secret(&r.secret_ref) == want);
    let Some(rule) = rule else { return Decision::Allow { obligations: vec![] } };
    if rule.required_tier == ApprovalTier::Low {
        return Decision::Allow { obligations: vec![] };
    }
    let has_grant = grants.iter().any(|g| {
        let scope_ok = matches!(
            &g.grant.scope,
            ApprovalScope::SecretAccess { install_id: i, secret_ref: s }
                if i == install_id && norm_secret(s) == want
        );
        scope_ok
            && (rule.required_tier != ApprovalTier::Critical || g.approver_roles.contains(&Role::Admin))
    });
    if has_grant {
        Decision::Allow { obligations: vec![Obligation::AuditRequired] }
    } else {
        Decision::Deny { reason: ReasonCode::RiskTooHigh }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::SigningKey;

    fn key(seed: u8) -> (SigningKey, String) {
        let sk = SigningKey::from_bytes(&[seed; 32]);
        let kid = key_id_for(&sk.verifying_key().to_bytes());
        (sk, kid)
    }

    fn signed_policy(root: &SigningKey, root_kid: &str, policy: OrgPolicy) -> SignedOrgPolicy {
        let body = serde_json::to_value(&policy).unwrap();
        let sig = sign_value(root, ORG_POLICY_DOMAIN, &body).unwrap();
        SignedOrgPolicy { policy, signer_key_id: root_kid.to_string(), signature: sig }
    }

    fn base_policy(root_kid: &str, approver_kid: &str, enterprise: bool) -> OrgPolicy {
        OrgPolicy {
            org_id: "acme".into(),
            policy_version: 1,
            issued_at: 1000,
            expires_at: Some(1_000_000),
            enterprise_mode: enterprise,
            root_keys: vec![root_kid.to_string()],
            roles: vec![
                RoleBinding { key_id: root_kid.to_string(), roles: vec![Role::Admin], display_name: Some("root".into()) },
                RoleBinding { key_id: approver_kid.to_string(), roles: vec![Role::Approver], display_name: None },
            ],
            group_role_map: vec![],
            catalog: vec![
                CatalogEntry { package_id: "acme/low".into(), allowed_digests: vec![], required_tier: ApprovalTier::Low },
                CatalogEntry { package_id: "acme/mid".into(), allowed_digests: vec![], required_tier: ApprovalTier::Medium },
                CatalogEntry { package_id: "acme/crit".into(), allowed_digests: vec![], required_tier: ApprovalTier::Critical },
            ],
            secret_rules: vec![SecretRule {
                secret_ref: "even-secret://local-keychain/prod-db".into(),
                required_tier: ApprovalTier::High,
            }],
            allow_critical_grants: true,
            install_quorum: 1,
            critical_quorum: 1,
            revoked_digests: vec![],
            revoked_packages: vec![],
        }
    }

    fn install_grant(
        signer: &SigningKey,
        approver_kid: &str,
        package_id: &str,
        version: &str,
        digest: &str,
        expires_at: i64,
    ) -> ApprovalGrant {
        let mut g = ApprovalGrant {
            grant_id: "g1".into(),
            scope: ApprovalScope::PackageInstall {
                package_id: package_id.into(),
                version: version.into(),
                digest: digest.into(),
            },
            decision: ApprovalResolution::Approved,
            approver_key_id: approver_kid.into(),
            issued_at: 1000,
            expires_at,
            policy_version: 1,
            reason: None,
            attestation_evidence: None,
            signature: String::new(),
        };
        let mut body = serde_json::to_value(&g).unwrap();
        body.as_object_mut().unwrap().remove("signature");
        g.signature = sign_value(signer, GRANT_DOMAIN, &body).unwrap();
        g
    }

    #[test]
    fn org_policy_verifies_and_pins_root() {
        let (root, root_kid) = key(1);
        let (_appr, appr_kid) = key(2);
        let signed = signed_policy(&root, &root_kid, base_policy(&root_kid, &appr_kid, true));
        // verifies against the pinned root
        assert!(verify_org_policy(&signed, &root_kid, 2000).is_ok());
        // wrong pinned root -> rejected even though the policy is internally consistent
        assert!(matches!(verify_org_policy(&signed, &appr_kid, 2000), Err(OrgError::NotPinnedRoot)));
        // tamper the policy body -> signature fails
        let mut tampered = signed.clone();
        tampered.policy.enterprise_mode = false;
        assert!(matches!(verify_org_policy(&tampered, &root_kid, 2000), Err(OrgError::BadSignature)));
        // expired
        let mut exp = base_policy(&root_kid, &appr_kid, true);
        exp.expires_at = Some(1500);
        let signed_exp = signed_policy(&root, &root_kid, exp);
        assert!(matches!(verify_org_policy(&signed_exp, &root_kid, 2000), Err(OrgError::Expired)));
    }

    #[test]
    fn grant_verifies_scope_role_and_expiry() {
        let (root, root_kid) = key(1);
        let (approver, appr_kid) = key(2);
        let (outsider, out_kid) = key(9);
        let org = verify_org_policy(
            &signed_policy(&root, &root_kid, base_policy(&root_kid, &appr_kid, true)),
            &root_kid,
            2000,
        )
        .unwrap();
        // valid approver grant
        let g = install_grant(&approver, &appr_kid, "acme/mid", "1.0.0", "sha256:aa", 1_000_000);
        assert!(verify_grant(&g, &org, 2000).is_ok());
        // expired
        let g_exp = install_grant(&approver, &appr_kid, "acme/mid", "1.0.0", "sha256:aa", 1500);
        assert!(matches!(verify_grant(&g_exp, &org, 2000), Err(OrgError::Expired)));
        // signed by an unknown key
        let g_out = install_grant(&outsider, &out_kid, "acme/mid", "1.0.0", "sha256:aa", 1_000_000);
        assert!(matches!(verify_grant(&g_out, &org, 2000), Err(OrgError::ApproverUnknown)));
        // approver key in policy but signature actually from someone else -> bad sig
        let g_forged = install_grant(&outsider, &appr_kid, "acme/mid", "1.0.0", "sha256:aa", 1_000_000);
        assert!(matches!(verify_grant(&g_forged, &org, 2000), Err(OrgError::BadSignature)));
    }

    #[test]
    fn enterprise_install_gating() {
        let (root, root_kid) = key(1);
        let (approver, appr_kid) = key(2);
        let org = verify_org_policy(
            &signed_policy(&root, &root_kid, base_policy(&root_kid, &appr_kid, true)),
            &root_kid,
            2000,
        )
        .unwrap();
        let none: &[VerifiedGrant] = &[];

        // not in catalog -> deny
        assert_eq!(
            evaluate_install_with_org("acme/unknown", "1.0.0", "sha256:zz", None, None, Some(&org), none, 2000),
            Decision::Deny { reason: ReasonCode::NotInCatalog }
        );
        // low tier -> allow
        assert!(evaluate_install_with_org("acme/low", "1.0.0", "sha256:aa", None, None, Some(&org), none, 2000).allowed());
        // medium tier, no grant -> needs approval
        assert!(matches!(
            evaluate_install_with_org("acme/mid", "1.0.0", "sha256:aa", None, None, Some(&org), none, 2000),
            Decision::NeedsApproval { .. }
        ));
        // medium tier WITH a valid approver grant -> allow
        let g = verify_grant(
            &install_grant(&approver, &appr_kid, "acme/mid", "1.0.0", "sha256:aa", 1_000_000),
            &org,
            2000,
        )
        .unwrap();
        assert!(evaluate_install_with_org("acme/mid", "1.0.0", "sha256:aa", None, None, Some(&org), &[g], 2000).allowed());
        // critical, only an Approver grant (not Admin) -> deny
        let g_appr = verify_grant(
            &install_grant(&approver, &appr_kid, "acme/crit", "1.0.0", "sha256:aa", 1_000_000),
            &org,
            2000,
        )
        .unwrap();
        assert_eq!(
            evaluate_install_with_org("acme/crit", "1.0.0", "sha256:aa", None, None, Some(&org), &[g_appr], 2000),
            Decision::Deny { reason: ReasonCode::RiskTooHigh }
        );
        // critical WITH an Admin grant -> allow
        let g_admin = verify_grant(
            &install_grant(&root, &root_kid, "acme/crit", "1.0.0", "sha256:aa", 1_000_000),
            &org,
            2000,
        )
        .unwrap();
        assert!(evaluate_install_with_org("acme/crit", "1.0.0", "sha256:aa", None, None, Some(&org), &[g_admin], 2000).allowed());
    }

    /// A signed `requested_policy.default_tier` tightens the org gate exactly like a
    /// higher `declared_risk`: a Low-catalog package that declares `deny` no longer
    /// installs without an Admin critical grant.
    #[test]
    fn default_tier_deny_raises_the_install_tier() {
        let (root, root_kid) = key(1);
        let (approver, appr_kid) = key(2);
        let org = verify_org_policy(
            &signed_policy(&root, &root_kid, base_policy(&root_kid, &appr_kid, true)),
            &root_kid,
            2000,
        )
        .unwrap();
        let none: &[VerifiedGrant] = &[];

        // Baseline: `acme/low` with no tier allows.
        assert!(evaluate_install_with_org("acme/low", "1.0.0", "sha256:aa", None, None, Some(&org), none, 2000).allowed());
        // `default_tier: deny` folds to Critical -> denied without a critical grant.
        assert_eq!(
            evaluate_install_with_org("acme/low", "1.0.0", "sha256:aa", None, Some("deny"), Some(&org), none, 2000),
            Decision::Deny { reason: ReasonCode::RiskTooHigh }
        );
        // An Admin (critical) grant satisfies it, so the change is a real tier raise, not a blanket deny.
        let g_admin = verify_grant(
            &install_grant(&root, &root_kid, "acme/low", "1.0.0", "sha256:aa", 1_000_000),
            &org,
            2000,
        )
        .unwrap();
        assert!(evaluate_install_with_org("acme/low", "1.0.0", "sha256:aa", None, Some("deny"), Some(&org), &[g_admin], 2000).allowed());

        // No-org dev fallback: the tier still moves the decision off Allow.
        assert!(evaluate_install_with_org("anything", "1.0.0", "sha256:aa", None, None, None, none, 2000).allowed());
        assert!(matches!(
            evaluate_install_with_org("anything", "1.0.0", "sha256:aa", None, Some("deny"), None, none, 2000),
            Decision::NeedsApproval { .. }
        ));
    }

    #[test]
    fn disk_layer_load_grants_request_and_fail_closed() {
        // Hermetic: uses the *_in(dir) variants, no global HOME mutation.
        let dir = std::env::temp_dir().join(format!("even-org-disk-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let (root, root_kid) = key(1);
        let (approver, appr_kid) = key(2);
        let signed = signed_policy(&root, &root_kid, base_policy(&root_kid, &appr_kid, true));
        std::fs::write(dir.join("pinned-root.txt"), &root_kid).unwrap();
        std::fs::write(dir.join("policy.json"), serde_json::to_vec_pretty(&signed).unwrap()).unwrap();

        // loads + verifies against the pinned root
        let org = load_verified_policy_in(&dir, 2000).unwrap().expect("policy present");

        // no grants -> medium tier needs approval
        let grants = load_verified_grants_in(&dir, &org, 2000);
        assert!(grants.is_empty());
        assert!(matches!(
            evaluate_install_with_org("acme/mid", "1.0.0", "sha256:aa", None, None, Some(&org), &grants, 2000),
            Decision::NeedsApproval { .. }
        ));

        // drop a valid signed grant on disk -> install allowed
        let g = install_grant(&approver, &appr_kid, "acme/mid", "1.0.0", "sha256:aa", 1_000_000);
        std::fs::create_dir_all(dir.join("grants")).unwrap();
        std::fs::write(dir.join("grants").join("g1.json"), serde_json::to_vec_pretty(&g).unwrap()).unwrap();
        let grants2 = load_verified_grants_in(&dir, &org, 2000);
        assert_eq!(grants2.len(), 1);
        assert!(evaluate_install_with_org("acme/mid", "1.0.0", "sha256:aa", None, None, Some(&org), &grants2, 2000).allowed());

        // requests persist + list
        let rid = save_install_request_in(&dir, "acme/mid", "1.0.0", "sha256:aa", "needs", ApprovalTier::Medium, 2000).unwrap();
        assert!(!rid.is_empty());
        assert_eq!(list_requests_in(&dir).len(), 1);

        // a policy present but pinned to the WRONG root -> fail closed (Err)
        std::fs::write(dir.join("pinned-root.txt"), &appr_kid).unwrap();
        assert!(load_verified_policy_in(&dir, 2000).is_err());

        // no policy file at all -> Ok(None) (dev/permissive)
        let empty = std::env::temp_dir().join(format!("even-org-empty-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&empty);
        std::fs::create_dir_all(&empty).unwrap();
        assert!(load_verified_policy_in(&empty, 2000).unwrap().is_none());

        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::remove_dir_all(&empty);
    }

    #[test]
    fn keychain_approver_signs_grant_that_verifies() {
        use crate::even_agents::secrets::MemKeychain;
        // The local approver key lives in (a fake) keychain; its key_id must be bound in
        // the policy for the grant to verify.
        let store = MemKeychain::default();
        let approver = LocalApprover::load_or_create(&store).unwrap();
        let appr_kid = approver.key_id();
        // stable across reloads (persisted in the keychain)
        assert_eq!(LocalApprover::load_or_create(&store).unwrap().key_id(), appr_kid);

        let (root, root_kid) = key(1);
        // bind the keychain approver into the policy as Approver
        let mut pol = base_policy(&root_kid, &appr_kid, true);
        pol.roles = vec![
            RoleBinding { key_id: root_kid.clone(), roles: vec![Role::Admin], display_name: None },
            RoleBinding { key_id: appr_kid.clone(), roles: vec![Role::Approver], display_name: None },
        ];
        let org = verify_org_policy(&signed_policy(&root, &root_kid, pol), &root_kid, 2000).unwrap();

        let req = ApprovalRequest {
            request_id: "r1".into(),
            scope: ApprovalScope::PackageInstall {
                package_id: "acme/mid".into(),
                version: "1.0.0".into(),
                digest: "sha256:aa".into(),
            },
            requested_at: 1500,
            policy_version: 1,
            reason: "needs approval".into(),
            tier: ApprovalTier::Medium,
        };
        let grant = approver.sign_grant(&req, 30 * 86_400, 2000).unwrap();
        // the keychain-signed grant verifies against the policy + authorizes the install
        let v = verify_grant(&grant, &org, 2000).expect("grant verifies");
        assert!(evaluate_install_with_org("acme/mid", "1.0.0", "sha256:aa", None, None, Some(&org), &[v], 2000).allowed());
    }

    #[test]
    fn multi_admin_quorum() {
        let (root, root_kid) = key(1);
        let (appr1, appr1_kid) = key(2);
        let (appr2, appr2_kid) = key(3);
        let mut pol = base_policy(&root_kid, &appr1_kid, true);
        pol.install_quorum = 2; // medium/high need TWO distinct approvers
        pol.roles = vec![
            RoleBinding { key_id: root_kid.clone(), roles: vec![Role::Admin], display_name: None },
            RoleBinding { key_id: appr1_kid.clone(), roles: vec![Role::Approver], display_name: None },
            RoleBinding { key_id: appr2_kid.clone(), roles: vec![Role::Approver], display_name: None },
        ];
        let org = verify_org_policy(&signed_policy(&root, &root_kid, pol), &root_kid, 2000).unwrap();
        let mk = |signer: &SigningKey, kid: &str| {
            verify_grant(
                &install_grant(signer, kid, "acme/mid", "1.0.0", "sha256:aa", 1_000_000),
                &org,
                2000,
            )
            .unwrap()
        };

        // one approver -> still needs approval (quorum 2)
        let g1 = mk(&appr1, &appr1_kid);
        assert!(matches!(
            evaluate_install_with_org("acme/mid", "1.0.0", "sha256:aa", None, None, Some(&org), std::slice::from_ref(&g1), 2000),
            Decision::NeedsApproval { .. }
        ));
        // two grants from the SAME approver -> still one distinct approver -> needs approval
        let g1b = mk(&appr1, &appr1_kid);
        assert!(matches!(
            evaluate_install_with_org("acme/mid", "1.0.0", "sha256:aa", None, None, Some(&org), &[g1.clone(), g1b], 2000),
            Decision::NeedsApproval { .. }
        ));
        // two DISTINCT approvers -> quorum met -> allow
        let g2 = mk(&appr2, &appr2_kid);
        assert!(evaluate_install_with_org("acme/mid", "1.0.0", "sha256:aa", None, None, Some(&org), &[g1, g2], 2000).allowed());
    }

    #[test]
    fn enterprise_secret_gate() {
        let (root, root_kid) = key(1);
        let (approver, appr_kid) = key(2);
        let org = verify_org_policy(
            &signed_policy(&root, &root_kid, base_policy(&root_kid, &appr_kid, true)),
            &root_kid,
            2000,
        )
        .unwrap();
        let none: &[VerifiedGrant] = &[];

        // a secret WITHOUT a rule releases (capability check governs it elsewhere)
        assert!(evaluate_secret_access_with_org("i1", "even-secret://local-keychain/other", Some(&org), none, 2000).allowed());
        // the High-tier ruled secret with no grant -> deny (broker withholds)
        assert_eq!(
            evaluate_secret_access_with_org("i1", "even-secret://local-keychain/prod-db", Some(&org), none, 2000),
            Decision::Deny { reason: ReasonCode::RiskTooHigh }
        );
        // ... and with a matching SecretAccess grant from an approver -> allowed
        let mut g = ApprovalGrant {
            grant_id: "sg".into(),
            scope: ApprovalScope::SecretAccess { install_id: "i1".into(), secret_ref: "prod-db".into() },
            decision: ApprovalResolution::Approved,
            approver_key_id: appr_kid.clone(),
            issued_at: 1000,
            expires_at: 1_000_000,
            policy_version: 1,
            reason: None,
            attestation_evidence: None,
            signature: String::new(),
        };
        let mut body = serde_json::to_value(&g).unwrap();
        body.as_object_mut().unwrap().remove("signature");
        g.signature = sign_value(&approver, GRANT_DOMAIN, &body).unwrap();
        let vg = verify_grant(&g, &org, 2000).unwrap();
        assert!(evaluate_secret_access_with_org("i1", "even-secret://local-keychain/prod-db", Some(&org), &[vg], 2000).allowed());

        // no org policy -> always allowed (dev)
        assert!(evaluate_secret_access_with_org("i1", "even-secret://local-keychain/prod-db", None, none, 2000).allowed());
    }

    #[test]
    fn revocation_and_dev_fallback() {
        let (root, root_kid) = key(1);
        let (_a, appr_kid) = key(2);
        let mut pol = base_policy(&root_kid, &appr_kid, true);
        pol.revoked_packages = vec!["acme/low".into()];
        let org = verify_org_policy(&signed_policy(&root, &root_kid, pol), &root_kid, 2000).unwrap();
        let none: &[VerifiedGrant] = &[];
        // revoked beats catalog allow
        assert_eq!(
            evaluate_install_with_org("acme/low", "1.0.0", "sha256:aa", None, None, Some(&org), none, 2000),
            Decision::Deny { reason: ReasonCode::PackageRevoked }
        );
        // no org policy -> dev fallback (permissive risk gating): an unknown package installs
        assert!(evaluate_install_with_org("anything", "1.0.0", "sha256:aa", Some(&RiskLevel::Medium), None, None, none, 2000)
            .allowed()
            || matches!(
                evaluate_install_with_org("anything", "1.0.0", "sha256:aa", Some(&RiskLevel::Medium), None, None, none, 2000),
                Decision::NeedsApproval { .. }
            ));
    }
}
