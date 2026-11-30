//! Even Agent package verifier (S2b) — fail-closed supply-chain trust.
//!
//! Implements the ordered verification from docs/even-control-plane/_codex-s2.md.
//! Every failure returns a typed `VerifyReason` (the audit `reason_code`). Nothing
//! is trusted by default: an empty root set, a bad signature, an identity mismatch,
//! an out-of-window cert, a missing co-signature (enterprise), a digest mismatch,
//! or a revocation all FAIL.
//!
//! Verified over the bytes AS RECEIVED: digests and signatures are computed from the
//! raw envelope JSON sub-objects (canonicalized), never from a re-serialization of the
//! typed structs (which would drop unknown/None fields and break the digest).
//!
//! Deferred to S2b-2 (fail-closed until then): transparency-log Merkle inclusion-proof
//! verification. `require_tlog = true` returns TlogInvalid rather than silently passing.
#![allow(dead_code)]

use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64U;
use base64::Engine as _;
use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use std::collections::BTreeSet;
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

use crate::even_agents::canonical::{reject_duplicate_keys, sha256_hex};
use crate::even_agents::signing::{AgentPackageEnvelope, EvenCert, SignerRole};

/// Domain separation for the statement signature: signed message = DOMAIN || JCS(signed).
pub const ENVELOPE_DOMAIN: &[u8] = b"even-agent-envelope-v1\n";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerifyReason {
    EnvelopeInvalid,
    TrustUnavailable,
    RevocationListUnavailable,
    CertChainInvalid,
    SignatureInvalid,
    PublisherIdentityInvalid,
    KeyExpired,
    PackageScopeInvalid,
    ThresholdMissing,
    ManifestInvalid,
    PayloadDigestMismatch,
    ComponentSetMismatch,
    Revoked,
    TlogMissing,
    TlogInvalid,
    PolicyDenied,
}

#[derive(Clone, Debug, Serialize)]
pub struct VerifyFailure {
    pub code: VerifyReason,
    pub message: String,
}

impl VerifyFailure {
    fn new(code: VerifyReason, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }
}

impl std::fmt::Display for VerifyFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?}: {}", self.code, self.message)
    }
}

type VResult<T> = Result<T, VerifyFailure>;

/// A trusted Even root / log key (embedded in the binary, or loaded from a
/// root-signed trust bundle). `roles` may include "even_root", "log", etc.
#[derive(Clone, Debug, Deserialize)]
pub struct TrustedKey {
    pub key_id: String,
    /// base64url raw ed25519 public key (32 bytes).
    pub public_key: String,
    #[serde(default)]
    pub roles: Vec<String>,
}

/// Signed revocation data (the list itself is verified by the caller before use).
#[derive(Clone, Debug, Default, Deserialize)]
pub struct RevocationList {
    #[serde(default)]
    pub package_versions: Vec<String>, // "package_id@version"
    #[serde(default)]
    pub payload_digests: Vec<String>,
    #[serde(default)]
    pub component_digests: Vec<String>,
    #[serde(default)]
    pub key_ids: Vec<String>,
    #[serde(default)]
    pub cert_serials: Vec<String>,
    #[serde(default)]
    pub publisher_ids: Vec<String>,
}

pub struct VerifyContext {
    pub roots: Vec<TrustedKey>,
    pub revocation: Option<RevocationList>,
    /// Enterprise/public-registry mode: require publisher + even_review co-signatures
    /// and a revocation list.
    pub enterprise_mode: bool,
    /// Require a transparency-log inclusion proof (S2b-2; currently fail-closed).
    pub require_tlog: bool,
    /// Unix seconds used as the reference time for cert validity windows.
    pub now_unix: i64,
}

#[derive(Clone, Debug, Serialize)]
pub struct VerifiedPackage {
    pub package_id: String,
    pub version: String,
    pub publisher_id: String,
    pub payload_digest: String,
    pub signer_key_ids: Vec<String>,
    pub review_key_ids: Vec<String>,
    pub component_digests: Vec<String>,
}

/// Even's production signing root, base64url of the raw 32-byte ed25519 public key.
///
/// The matching PRIVATE key exists only in the Even publishing machine's OS keychain
/// (`trust::TrustKeys`), never in this binary and never in the repo — so any build can
/// verify an Even-published agent, and no build can mint one. Empty string means this
/// build has no root, which keeps `embedded_roots()` empty and verification
/// fail-closed (`TrustUnavailable`).
/// Provisioned 2026-08-27. key_id ed25519:jg8z0pyos-bQnObU3ySrunUsualIEwc8g-uzNwvXwd8
pub const EVEN_ROOT_PUBLIC_KEY: &str = "3JvL-w0Fxcl5mfJSVbBQlmx_AvIymNgVAiVdaqO3T9k";

/// Real embedded Even roots. Empty (fail-closed) until `EVEN_ROOT_PUBLIC_KEY` is set.
pub fn embedded_roots() -> Vec<TrustedKey> {
    if EVEN_ROOT_PUBLIC_KEY.is_empty() {
        return Vec::new();
    }
    // A malformed constant must not silently become "no roots" (which reads as
    // "not provisioned yet") — but it also must not panic in a shipped binary.
    // Dropping it keeps verification fail-closed, and the debug assert catches it
    // in tests the moment someone pastes a bad key.
    match B64U.decode(EVEN_ROOT_PUBLIC_KEY) {
        Ok(raw) if raw.len() == 32 => vec![TrustedKey {
            key_id: format!("ed25519:{}", B64U.encode(Sha256::digest(&raw))),
            public_key: EVEN_ROOT_PUBLIC_KEY.to_string(),
            roles: vec!["even_root".into()],
        }],
        _ => {
            debug_assert!(false, "EVEN_ROOT_PUBLIC_KEY is not 32 raw bytes of base64url");
            Vec::new()
        }
    }
}

// ---------- crypto / encoding helpers ----------

fn b64u(s: &str) -> VResult<Vec<u8>> {
    B64U.decode(s).map_err(|e| VerifyFailure::new(VerifyReason::EnvelopeInvalid, format!("base64url: {e}")))
}

fn compute_key_id(public_key_b64: &str) -> VResult<String> {
    let raw = b64u(public_key_b64)?;
    let h = Sha256::digest(&raw);
    Ok(format!("ed25519:{}", B64U.encode(h)))
}

fn ed_verify(public_key_b64: &str, msg: &[u8], sig_b64: &str) -> VResult<()> {
    let raw = b64u(public_key_b64)?;
    let pk: [u8; 32] = raw
        .as_slice()
        .try_into()
        .map_err(|_| VerifyFailure::new(VerifyReason::CertChainInvalid, "public key must be 32 bytes"))?;
    let vk = VerifyingKey::from_bytes(&pk)
        .map_err(|e| VerifyFailure::new(VerifyReason::CertChainInvalid, format!("bad public key: {e}")))?;
    let sraw = b64u(sig_b64)?;
    let sb: [u8; 64] = sraw
        .as_slice()
        .try_into()
        .map_err(|_| VerifyFailure::new(VerifyReason::SignatureInvalid, "signature must be 64 bytes"))?;
    let sig = Signature::from_bytes(&sb);
    vk.verify_strict(msg, &sig)
        .map_err(|e| VerifyFailure::new(VerifyReason::SignatureInvalid, format!("ed25519 verify: {e}")))
}

fn jcs(v: &Value) -> VResult<Vec<u8>> {
    serde_json_canonicalizer::to_vec(v)
        .map_err(|e| VerifyFailure::new(VerifyReason::EnvelopeInvalid, format!("canonicalize: {e}")))
}

/// JCS of a JSON object with one field removed (for cert signatures, which cover the
/// cert minus its own `signature`).
fn jcs_without(v: &Value, field: &str) -> VResult<Vec<u8>> {
    let mut c = v.clone();
    if let Some(obj) = c.as_object_mut() {
        obj.remove(field);
    }
    jcs(&c)
}

fn parse_rfc3339_unix(s: &str) -> VResult<i64> {
    OffsetDateTime::parse(s, &Rfc3339)
        .map(|t| t.unix_timestamp())
        .map_err(|e| VerifyFailure::new(VerifyReason::CertChainInvalid, format!("bad timestamp '{s}': {e}")))
}

// ---------- verification ----------

/// Verify a package envelope (raw JSON). Fail-closed; returns the verified summary
/// or the first failure with its reason code.
pub fn verify_package(envelope_json: &str, ctx: &VerifyContext) -> VResult<VerifiedPackage> {
    // 1. Parse: reject duplicate keys (canonicalization safety), then typed + raw.
    reject_duplicate_keys(envelope_json)
        .map_err(|e| VerifyFailure::new(VerifyReason::EnvelopeInvalid, e))?;
    let root: Value = serde_json::from_str(envelope_json)
        .map_err(|e| VerifyFailure::new(VerifyReason::EnvelopeInvalid, format!("envelope JSON: {e}")))?;
    let env: AgentPackageEnvelope = serde_json::from_value(root.clone())
        .map_err(|e| VerifyFailure::new(VerifyReason::EnvelopeInvalid, format!("envelope shape: {e}")))?;

    // 2. Trust availability.
    if ctx.roots.is_empty() {
        return Err(VerifyFailure::new(VerifyReason::TrustUnavailable, "no trust roots configured"));
    }
    if ctx.enterprise_mode && ctx.revocation.is_none() {
        return Err(VerifyFailure::new(
            VerifyReason::RevocationListUnavailable,
            "revocation list required in enterprise mode",
        ));
    }

    let payload_val = root
        .get("payload")
        .ok_or_else(|| VerifyFailure::new(VerifyReason::EnvelopeInvalid, "missing payload"))?;
    let signed_val = root
        .get("signed")
        .ok_or_else(|| VerifyFailure::new(VerifyReason::EnvelopeInvalid, "missing signed"))?;
    let sigs_val = root
        .get("signatures")
        .and_then(|v| v.as_array())
        .ok_or_else(|| VerifyFailure::new(VerifyReason::EnvelopeInvalid, "missing signatures"))?;

    let issued_at = parse_rfc3339_unix(&env.signed.issued_at)?;

    // 7. Manifest validity + isolation invariant.
    env.payload
        .validate()
        .map_err(|e| VerifyFailure::new(VerifyReason::ManifestInvalid, e))?;
    if env.payload.schema_version != "1" || env.payload.canonicalization_version != "1" {
        return Err(VerifyFailure::new(VerifyReason::ManifestInvalid, "unsupported manifest versions"));
    }
    if let Some(iso) = &env.payload.isolation {
        if iso.config_namespace == Some(false) {
            return Err(VerifyFailure::new(
                VerifyReason::ManifestInvalid,
                "config_namespace must not be false",
            ));
        }
    }

    // 8. Payload digest over the raw payload bytes.
    let computed_payload_digest = sha256_hex(&jcs(payload_val)?);
    if computed_payload_digest != env.signed.payload_digest {
        return Err(VerifyFailure::new(
            VerifyReason::PayloadDigestMismatch,
            format!("payload digest {} != signed {}", computed_payload_digest, env.signed.payload_digest),
        ));
    }
    if env.signed.package_id != env.payload.package_id
        || env.signed.publisher_id != env.payload.publisher_id
        || env.signed.version != env.payload.version
    {
        return Err(VerifyFailure::new(
            VerifyReason::ManifestInvalid,
            "signed statement identity does not match payload",
        ));
    }

    // 9. Component set equality (payload vs signed).
    let payload_set: BTreeSet<String> = env
        .payload
        .components
        .iter()
        .map(|c| format!("{}|{}", c.component_id, c.digest))
        .collect();
    let signed_set: BTreeSet<String> = env
        .signed
        .component_digests
        .iter()
        .map(|c| format!("{}|{}", c.component_id, c.digest))
        .collect();
    if payload_set != signed_set {
        return Err(VerifyFailure::new(
            VerifyReason::ComponentSetMismatch,
            "signed component_digests do not match payload components",
        ));
    }

    // Statement message for signature verification.
    let msg = [ENVELOPE_DOMAIN, &jcs(signed_val)?].concat();

    // 3-6. Per-signature: cert chain → statement signature → identity → role.
    let mut publisher_ok = false;
    let mut review_ok = false;
    let mut signer_key_ids = Vec::new();
    let mut review_key_ids = Vec::new();

    for (i, bundle) in env.signatures.iter().enumerate() {
        if bundle.cert_chain.is_empty() {
            return Err(VerifyFailure::new(VerifyReason::CertChainInvalid, "empty cert_chain"));
        }
        let bundle_val = sigs_val
            .get(i)
            .ok_or_else(|| VerifyFailure::new(VerifyReason::EnvelopeInvalid, "signatures index"))?;
        let cert_vals = bundle_val
            .get("cert_chain")
            .and_then(|v| v.as_array())
            .ok_or_else(|| VerifyFailure::new(VerifyReason::CertChainInvalid, "missing cert_chain values"))?;

        verify_cert_chain(&bundle.cert_chain, cert_vals, ctx, issued_at)?;

        let leaf = &bundle.cert_chain[0];
        if leaf.key_id != compute_key_id(&leaf.public_key.value)? {
            return Err(VerifyFailure::new(VerifyReason::CertChainInvalid, "leaf key_id mismatch"));
        }
        if bundle.key_id != leaf.key_id {
            return Err(VerifyFailure::new(VerifyReason::SignatureInvalid, "bundle key_id != leaf cert"));
        }

        // Statement signature by the leaf key.
        ed_verify(&leaf.public_key.value, &msg, &bundle.signature)?;

        // Identity + role by signer role.
        match bundle.role {
            SignerRole::Publisher => {
                if leaf.subject.publisher_id.as_deref() != Some(env.payload.publisher_id.as_str()) {
                    return Err(VerifyFailure::new(
                        VerifyReason::PublisherIdentityInvalid,
                        "cert publisher_id != payload publisher_id",
                    ));
                }
                if !leaf.package_id_prefixes.iter().any(|p| env.payload.package_id.starts_with(p)) {
                    return Err(VerifyFailure::new(
                        VerifyReason::PackageScopeInvalid,
                        "package_id not within cert package_id_prefixes",
                    ));
                }
                if !leaf.roles.iter().any(|r| r == "publisher") {
                    return Err(VerifyFailure::new(VerifyReason::PublisherIdentityInvalid, "cert lacks publisher role"));
                }
                publisher_ok = true;
                signer_key_ids.push(leaf.key_id.clone());
            }
            SignerRole::EvenReview => {
                if !leaf.roles.iter().any(|r| r == "even_review") {
                    return Err(VerifyFailure::new(VerifyReason::PublisherIdentityInvalid, "cert lacks even_review role"));
                }
                review_ok = true;
                review_key_ids.push(leaf.key_id.clone());
            }
        }

        if let Some(rev) = &ctx.revocation {
            if rev.key_ids.contains(&leaf.key_id) {
                return Err(VerifyFailure::new(VerifyReason::Revoked, "signer key revoked"));
            }
        }

        // 12. Transparency log (deferred to S2b-2; fail-closed when required).
        if ctx.require_tlog {
            if bundle.transparency.is_none() {
                return Err(VerifyFailure::new(VerifyReason::TlogMissing, "transparency proof required"));
            }
            return Err(VerifyFailure::new(
                VerifyReason::TlogInvalid,
                "transparency-log inclusion-proof verification not yet implemented (S2b-2)",
            ));
        }
    }

    // 6. Threshold.
    if !publisher_ok {
        return Err(VerifyFailure::new(VerifyReason::ThresholdMissing, "no valid publisher signature"));
    }
    if ctx.enterprise_mode && !review_ok {
        return Err(VerifyFailure::new(
            VerifyReason::ThresholdMissing,
            "enterprise mode requires an even_review co-signature",
        ));
    }

    // 11. Revocation (package / payload / component / publisher).
    if let Some(rev) = &ctx.revocation {
        let pv = format!("{}@{}", env.payload.package_id, env.payload.version);
        if rev.package_versions.contains(&pv)
            || rev.payload_digests.contains(&env.signed.payload_digest)
            || rev.publisher_ids.contains(&env.payload.publisher_id)
        {
            return Err(VerifyFailure::new(VerifyReason::Revoked, "package/publisher revoked"));
        }
        for c in &env.payload.components {
            if rev.component_digests.contains(&c.digest) {
                return Err(VerifyFailure::new(VerifyReason::Revoked, "component revoked"));
            }
        }
    }

    Ok(VerifiedPackage {
        package_id: env.payload.package_id.clone(),
        version: env.payload.version.clone(),
        publisher_id: env.payload.publisher_id.clone(),
        payload_digest: env.signed.payload_digest.clone(),
        signer_key_ids,
        review_key_ids,
        component_digests: env.signed.component_digests.iter().map(|c| c.digest.clone()).collect(),
    })
}

/// Verify each cert in the chain: key_id integrity, validity window contains the
/// signing time, not revoked, and signature by its issuer (next cert up, or an
/// embedded trusted root for the terminal cert).
fn verify_cert_chain(chain: &[EvenCert], cert_vals: &[Value], ctx: &VerifyContext, issued_at: i64) -> VResult<()> {
    for (i, cert) in chain.iter().enumerate() {
        if cert.key_id != compute_key_id(&cert.public_key.value)? {
            return Err(VerifyFailure::new(VerifyReason::CertChainInvalid, "cert key_id mismatch"));
        }
        let nb = parse_rfc3339_unix(&cert.validity.not_before)?;
        let na = parse_rfc3339_unix(&cert.validity.not_after)?;
        if issued_at < nb || issued_at > na {
            return Err(VerifyFailure::new(VerifyReason::KeyExpired, "signing time outside cert validity"));
        }
        if let Some(rev) = &ctx.revocation {
            if rev.cert_serials.contains(&cert.serial) {
                return Err(VerifyFailure::new(VerifyReason::Revoked, "cert serial revoked"));
            }
        }
        let issuer_pub = if i + 1 < chain.len() {
            let parent = &chain[i + 1];
            if cert.issuer_key_id != parent.key_id {
                return Err(VerifyFailure::new(VerifyReason::CertChainInvalid, "issuer_key_id != parent key_id"));
            }
            parent.public_key.value.clone()
        } else {
            let r = ctx
                .roots
                .iter()
                .find(|r| r.key_id == cert.issuer_key_id)
                .ok_or_else(|| VerifyFailure::new(VerifyReason::CertChainInvalid, "terminal issuer is not a trusted root"))?;
            r.public_key.clone()
        };
        let cert_val = cert_vals
            .get(i)
            .ok_or_else(|| VerifyFailure::new(VerifyReason::CertChainInvalid, "cert value index"))?;
        let bytes = jcs_without(cert_val, "signature")?;
        ed_verify(&issuer_pub, &bytes, &cert.signature)?;
    }
    Ok(())
}

/// Verify a package envelope passed as JSON. Local default mode (non-enterprise,
/// no tlog). Trust roots come from the embedded set plus any provided in `roots_json`
/// (a JSON array of TrustedKey); `revocation_json` is an optional RevocationList.
#[tauri::command]
pub fn even_agent_verify_package(
    envelope_json: String,
    roots_json: Option<String>,
    revocation_json: Option<String>,
    enterprise_mode: Option<bool>,
    now_unix: i64,
) -> Result<VerifiedPackage, String> {
    let mut roots = embedded_roots();
    if let Some(rj) = roots_json {
        let extra: Vec<TrustedKey> = serde_json::from_str(&rj).map_err(|e| format!("roots_json: {e}"))?;
        roots.extend(extra);
    }
    let revocation = match revocation_json {
        Some(r) => Some(serde_json::from_str::<RevocationList>(&r).map_err(|e| format!("revocation_json: {e}"))?),
        None => None,
    };
    let ctx = VerifyContext {
        roots,
        revocation,
        enterprise_mode: enterprise_mode.unwrap_or(false),
        require_tlog: false,
        now_unix,
    };
    verify_package(&envelope_json, &ctx).map_err(|f| f.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};
    use serde_json::json;

    fn pubk(sk: &SigningKey) -> String {
        B64U.encode(sk.verifying_key().to_bytes())
    }
    fn sign(sk: &SigningKey, msg: &[u8]) -> String {
        B64U.encode(sk.sign(msg).to_bytes())
    }

    // Build a valid single-publisher-signed envelope; return (json, root TrustedKey).
    fn make_envelope() -> (String, TrustedKey) {
        let root_sk = SigningKey::from_bytes(&[7u8; 32]);
        let pub_sk = SigningKey::from_bytes(&[9u8; 32]);
        let root_pub = pubk(&root_sk);
        let pub_pub = pubk(&pub_sk);
        let root_kid = compute_key_id(&root_pub).unwrap();
        let leaf_kid = compute_key_id(&pub_pub).unwrap();

        let payload = json!({
            "schema_version": "1",
            "canonicalization_version": "1",
            "package_id": "acme/github-pr-agent",
            "publisher_id": "pub_acme",
            "version": "1.0.0",
            "compatibility": { "claude_code": true },
            "components": [],
            "capabilities": {}
        });
        let payload_digest = crate::even_agents::canonical::canonical_digest(&payload.to_string()).unwrap();

        let signed = json!({
            "statement_version": "1",
            "domain": "even-agent-envelope-v1",
            "schema_version": "1",
            "canonicalization_version": "1",
            "package_id": "acme/github-pr-agent",
            "publisher_id": "pub_acme",
            "version": "1.0.0",
            "payload_digest": payload_digest,
            "component_digests": [],
            "issued_at": "2026-06-27T12:00:00Z"
        });
        let mut msg = ENVELOPE_DOMAIN.to_vec();
        msg.extend_from_slice(&jcs(&signed).unwrap());
        let stmt_sig = sign(&pub_sk, &msg);

        // Publisher cert signed by root.
        let cert_no_sig = json!({
            "cert_schema_version": "1",
            "cert_type": "publisher_key",
            "serial": "pubcert_1",
            "issuer_key_id": root_kid,
            "subject": { "publisher_id": "pub_acme", "handle": "acme" },
            "public_key": { "alg": "ed25519", "value": pub_pub },
            "key_id": leaf_kid,
            "key_version": 1,
            "roles": ["publisher"],
            "package_id_prefixes": ["acme/"],
            "validity": { "not_before": "2026-01-01T00:00:00Z", "not_after": "2027-01-01T00:00:00Z" }
        });
        let cert_sig = sign(&root_sk, &jcs(&cert_no_sig).unwrap());
        let mut cert = cert_no_sig.clone();
        cert.as_object_mut().unwrap().insert("signature".into(), json!(cert_sig));

        let envelope = json!({
            "envelope_schema_version": "1",
            "package_format": "even_agent_package",
            "payload": payload,
            "signed": signed,
            "signatures": [{
                "role": "publisher",
                "sig_alg": "ed25519",
                "key_id": leaf_kid,
                "key_version": 1,
                "signature": stmt_sig,
                "cert_chain": [cert]
            }]
        });

        let root_key = TrustedKey { key_id: root_kid, public_key: root_pub, roles: vec!["even_root".into()] };
        (envelope.to_string(), root_key)
    }

    fn ctx_with(root: TrustedKey) -> VerifyContext {
        VerifyContext { roots: vec![root], revocation: None, enterprise_mode: false, require_tlog: false, now_unix: 1_780_000_000 }
    }

    #[test]
    fn valid_envelope_verifies() {
        let (json, root) = make_envelope();
        let v = verify_package(&json, &ctx_with(root)).expect("should verify");
        assert_eq!(v.package_id, "acme/github-pr-agent");
        assert_eq!(v.publisher_id, "pub_acme");
        assert_eq!(v.signer_key_ids.len(), 1);
    }

    #[test]
    fn embedded_root_is_well_formed_and_derives_its_key_id() {
        let roots = embedded_roots();
        assert_eq!(roots.len(), 1, "Even ships exactly one signing root");
        let r = &roots[0];
        // The key id must be DERIVED from the key, never pasted alongside it — a
        // hand-typed mismatch would make every chain fail with a confusing
        // CertChainInvalid instead of an obvious provisioning error.
        assert_eq!(r.key_id, compute_key_id(&r.public_key).unwrap());
        assert_eq!(B64U.decode(&r.public_key).unwrap().len(), 32);
        assert!(r.roles.iter().any(|x| x == "even_root"));
    }

    #[test]
    fn no_roots_fails_closed() {
        let (json, _root) = make_envelope();
        let ctx = VerifyContext { roots: vec![], revocation: None, enterprise_mode: false, require_tlog: false, now_unix: 1_780_000_000 };
        assert_eq!(verify_package(&json, &ctx).unwrap_err().code, VerifyReason::TrustUnavailable);
    }

    #[test]
    fn tampered_payload_fails_digest() {
        let (json, root) = make_envelope();
        let tampered = json.replace("acme/github-pr-agent", "acme/evil-agent");
        // package_id appears in payload + signed + cert prefix scope; the payload digest
        // (computed over the raw payload) will no longer match the signed digest.
        let err = verify_package(&tampered, &ctx_with(root)).unwrap_err();
        assert!(matches!(err.code, VerifyReason::PayloadDigestMismatch | VerifyReason::ManifestInvalid));
    }

    #[test]
    fn bad_signature_fails() {
        let (json, root) = make_envelope();
        let mut v: Value = serde_json::from_str(&json).unwrap();
        // Flip the statement signature to a different valid-length base64url value.
        v["signatures"][0]["signature"] = json!(B64U.encode([0u8; 64]));
        let err = verify_package(&v.to_string(), &ctx_with(root)).unwrap_err();
        assert_eq!(err.code, VerifyReason::SignatureInvalid);
    }

    #[test]
    fn enterprise_requires_review_cosignature() {
        let (json, root) = make_envelope();
        let ctx = VerifyContext {
            roots: vec![root],
            revocation: Some(RevocationList::default()),
            enterprise_mode: true,
            require_tlog: false,
            now_unix: 1_780_000_000,
        };
        assert_eq!(verify_package(&json, &ctx).unwrap_err().code, VerifyReason::ThresholdMissing);
    }
}
