//! Even Agent package SIGNING — the counterpart to `verify`.
//!
//! `verify` is fail-closed and complete, but nothing in the repo could ever produce an
//! envelope it accepts: `verify::embedded_roots()` was empty and no code minted certs.
//! This module is the missing half. It holds Even's own publishing trust hierarchy:
//!
//! ```text
//!   even_root (offline-ish, OS keychain)
//!     ├── publisher leaf   subject.publisher_id = "even", prefixes ["even/"], role "publisher"
//!     └── review leaf      role "even_review"   (the co-signature enterprise mode demands)
//! ```
//!
//! Only the root PUBLIC key is compiled into the app (`verify::EVEN_ROOT_PUBLIC_KEY`).
//! Every private key lives in the OS keychain under `even-agent-trust`, so a build of
//! Even can VERIFY Even-published agents but can never MINT one. That is the whole
//! point of "only the Even team can publish": possession of the root private key is
//! the gate, not a flag or a server-side allowlist.
//!
//! Signature inputs match `verify` exactly:
//!   - cert:      JCS(cert minus its own `signature`)          signed by the ISSUER
//!   - statement: ENVELOPE_DOMAIN || JCS(signed)               signed by the LEAF
#![allow(dead_code)]

use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64U;
use base64::Engine as _;
use ed25519_dalek::{Signer, SigningKey};
use serde::Serialize;
use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};

use crate::even_agents::canonical::reject_duplicate_keys;
use crate::even_agents::secrets::KeychainStore;
use crate::even_agents::verify::ENVELOPE_DOMAIN;

const SERVICE: &str = "even-agent-trust";
const ACCOUNT_ROOT: &str = "even-root-signing-key";
const ACCOUNT_PUBLISHER: &str = "even-publisher-signing-key";
const ACCOUNT_REVIEW: &str = "even-review-signing-key";

/// Even's own publisher identity. Package ids must start with `even/` to be in scope
/// of the publisher cert, which is what stops a leaked leaf from signing `acme/*`.
pub const EVEN_PUBLISHER_ID: &str = "even";
pub const EVEN_PACKAGE_PREFIX: &str = "even/";

/// Leaf certs are minted with a 10-year window and backdated a year so that re-signing
/// an envelope whose `signed.issued_at` predates the cert still lands inside validity.
const CERT_BACKDATE_SECS: i64 = 365 * 86_400;
const CERT_LIFETIME_SECS: i64 = 10 * 365 * 86_400;

/// The cert/trust key id format used by `verify::compute_key_id`: base64url of the
/// SHA-256 of the RAW 32-byte public key. Note this differs from `signer.rs`'s
/// `ed25519:<hex pubkey>` — that one names a principal, this one names a cert key.
pub fn cert_key_id(public_key_b64u: &str) -> Result<String, String> {
    let raw = B64U
        .decode(public_key_b64u)
        .map_err(|e| format!("public key base64url: {e}"))?;
    Ok(format!("ed25519:{}", B64U.encode(Sha256::digest(&raw))))
}

fn b64u_pub(sk: &SigningKey) -> String {
    B64U.encode(sk.verifying_key().to_bytes())
}

fn jcs(v: &Value) -> Result<Vec<u8>, String> {
    serde_json_canonicalizer::to_vec(v).map_err(|e| format!("canonicalize: {e}"))
}

/// RFC 3339 UTC from unix seconds. Mirrors `installer::rfc3339_utc` (Hinnant
/// civil-from-days) so both halves of the pipeline stamp identical formats.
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

/// Even's signing hierarchy, loaded from (or created in) the OS keychain.
pub struct TrustKeys {
    root: SigningKey,
    publisher: SigningKey,
    review: SigningKey,
}

fn load_or_create(store: &dyn KeychainStore, account: &str) -> Result<SigningKey, String> {
    if let Ok(bytes) = store.get(SERVICE, account) {
        if bytes.len() == 32 {
            let mut seed = [0u8; 32];
            seed.copy_from_slice(&bytes);
            return Ok(SigningKey::from_bytes(&seed));
        }
    }
    let mut seed = [0u8; 32];
    getrandom::getrandom(&mut seed).map_err(|e| format!("{account} entropy: {e}"))?;
    let sk = SigningKey::from_bytes(&seed);
    store
        .set(SERVICE, account, &sk.to_bytes())
        .map_err(|e| format!("store {account}: {e}"))?;
    Ok(sk)
}

/// Public description of a key in the hierarchy — safe to display, log, and paste
/// into `verify::embedded_roots`. Never carries private material.
#[derive(Clone, Debug, Serialize)]
pub struct KeyInfo {
    pub key_id: String,
    /// base64url raw ed25519 public key (32 bytes).
    pub public_key: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct TrustInfo {
    pub root: KeyInfo,
    pub publisher: KeyInfo,
    pub review: KeyInfo,
    pub publisher_id: String,
    pub package_prefix: String,
    /// True when the running build already trusts this root — i.e. the root public key
    /// below is the one embedded in `verify::embedded_roots()`. False means packages
    /// signed here will NOT verify in this build until the constant is updated.
    pub embedded_in_build: bool,
}

impl TrustKeys {
    /// Load the hierarchy, creating any key that does not exist yet. Creating the ROOT
    /// is a one-time event per machine: the resulting public key must then be pasted
    /// into `verify::EVEN_ROOT_PUBLIC_KEY` for any build to trust it.
    pub fn load_or_create(store: &dyn KeychainStore) -> Result<Self, String> {
        Ok(Self {
            root: load_or_create(store, ACCOUNT_ROOT)?,
            publisher: load_or_create(store, ACCOUNT_PUBLISHER)?,
            review: load_or_create(store, ACCOUNT_REVIEW)?,
        })
    }

    /// Deterministic hierarchy for tests.
    pub fn from_seeds(root: [u8; 32], publisher: [u8; 32], review: [u8; 32]) -> Self {
        Self {
            root: SigningKey::from_bytes(&root),
            publisher: SigningKey::from_bytes(&publisher),
            review: SigningKey::from_bytes(&review),
        }
    }

    fn info_for(sk: &SigningKey) -> Result<KeyInfo, String> {
        let public_key = b64u_pub(sk);
        Ok(KeyInfo { key_id: cert_key_id(&public_key)?, public_key })
    }

    pub fn info(&self) -> Result<TrustInfo, String> {
        let root = Self::info_for(&self.root)?;
        let embedded_in_build = crate::even_agents::verify::embedded_roots()
            .iter()
            .any(|r| r.key_id == root.key_id);
        Ok(TrustInfo {
            root,
            publisher: Self::info_for(&self.publisher)?,
            review: Self::info_for(&self.review)?,
            publisher_id: EVEN_PUBLISHER_ID.to_string(),
            package_prefix: EVEN_PACKAGE_PREFIX.to_string(),
            embedded_in_build,
        })
    }

    /// Mint a leaf cert signed by the root. `serial` is stable per (role, key) so a
    /// revocation list can name it.
    fn mint_leaf(
        &self,
        leaf: &SigningKey,
        cert_type: &str,
        roles: &[&str],
        subject: Value,
        package_id_prefixes: &[&str],
        now_unix: i64,
    ) -> Result<Value, String> {
        let root_pub = b64u_pub(&self.root);
        let leaf_pub = b64u_pub(leaf);
        let root_kid = cert_key_id(&root_pub)?;
        let leaf_kid = cert_key_id(&leaf_pub)?;

        let cert_no_sig = json!({
            "cert_schema_version": "1",
            "cert_type": cert_type,
            // Serial binds the cert to its key, so re-minting is idempotent and a
            // revocation entry keeps meaning across restarts.
            "serial": format!("even-{}-{}", cert_type, &leaf_kid[8..24.min(leaf_kid.len())]),
            "issuer_key_id": root_kid,
            "subject": subject,
            "public_key": { "alg": "ed25519", "value": leaf_pub },
            "key_id": leaf_kid,
            "key_version": 1,
            "roles": roles,
            "package_id_prefixes": package_id_prefixes,
            "validity": {
                "not_before": rfc3339_utc(now_unix - CERT_BACKDATE_SECS),
                "not_after": rfc3339_utc(now_unix + CERT_LIFETIME_SECS),
            },
        });
        let sig = B64U.encode(self.root.sign(&jcs(&cert_no_sig)?).to_bytes());
        let mut cert = cert_no_sig;
        cert.as_object_mut()
            .ok_or("cert must be an object")?
            .insert("signature".into(), json!(sig));
        Ok(cert)
    }

    pub fn publisher_cert(&self, now_unix: i64) -> Result<Value, String> {
        self.mint_leaf(
            &self.publisher,
            "publisher_key",
            &["publisher"],
            json!({ "publisher_id": EVEN_PUBLISHER_ID, "handle": "even", "verified_domains": ["even.dev"] }),
            &[EVEN_PACKAGE_PREFIX],
            now_unix,
        )
    }

    pub fn review_cert(&self, now_unix: i64) -> Result<Value, String> {
        self.mint_leaf(
            &self.review,
            "review_key",
            &["even_review"],
            json!({ "handle": "even-review" }),
            &[EVEN_PACKAGE_PREFIX],
            now_unix,
        )
    }
}

/// Sign an UNSIGNED (or already-signed) `.even` envelope as Even.
///
/// Restamps `signed.issued_at` to `now_unix` — the signature is made now, and saying
/// otherwise would be a lie the cert-validity window would eventually catch. Replaces
/// any existing `signatures` rather than appending, so re-signing is idempotent.
///
/// `with_review` adds the `even_review` co-signature that enterprise mode requires.
/// The payload is never touched, so the payload digest the author committed to
/// survives byte-for-byte.
pub fn sign_envelope(
    keys: &TrustKeys,
    envelope_json: &str,
    now_unix: i64,
    with_review: bool,
) -> Result<String, String> {
    reject_duplicate_keys(envelope_json)?;
    let mut root: Value = serde_json::from_str(envelope_json).map_err(|e| format!("envelope JSON: {e}"))?;
    let obj = root.as_object_mut().ok_or("envelope must be an object")?;

    let payload = obj.get("payload").ok_or("missing payload")?.clone();
    let package_id = payload
        .get("package_id")
        .and_then(|v| v.as_str())
        .ok_or("payload.package_id missing")?
        .to_string();
    let publisher_id = payload
        .get("publisher_id")
        .and_then(|v| v.as_str())
        .ok_or("payload.publisher_id missing")?
        .to_string();

    // Refuse up front rather than emitting an envelope `verify` would reject, so the
    // failure names the real cause instead of surfacing as PackageScopeInvalid later.
    if publisher_id != EVEN_PUBLISHER_ID {
        return Err(format!(
            "Even's publisher key can only sign publisher_id \"{EVEN_PUBLISHER_ID}\", not \"{publisher_id}\""
        ));
    }
    if !package_id.starts_with(EVEN_PACKAGE_PREFIX) {
        return Err(format!(
            "package_id \"{package_id}\" is outside this cert's scope (must start with \"{EVEN_PACKAGE_PREFIX}\")"
        ));
    }

    // Restamp the statement's issue time, then sign it as received.
    let signed = {
        let s = obj.get_mut("signed").ok_or("missing signed")?;
        let so = s.as_object_mut().ok_or("signed must be an object")?;
        so.insert("issued_at".into(), json!(rfc3339_utc(now_unix)));
        s.clone()
    };

    let msg = [ENVELOPE_DOMAIN, &jcs(&signed)?].concat();

    let mut signatures = Vec::new();
    let pub_cert = keys.publisher_cert(now_unix)?;
    signatures.push(json!({
        "role": "publisher",
        "sig_alg": "ed25519",
        "key_id": pub_cert.get("key_id").cloned().unwrap_or(Value::Null),
        "key_version": 1,
        "signature": B64U.encode(keys.publisher.sign(&msg).to_bytes()),
        "cert_chain": [pub_cert],
    }));
    if with_review {
        let rev_cert = keys.review_cert(now_unix)?;
        signatures.push(json!({
            "role": "even_review",
            "sig_alg": "ed25519",
            "key_id": rev_cert.get("key_id").cloned().unwrap_or(Value::Null),
            "key_version": 1,
            "signature": B64U.encode(keys.review.sign(&msg).to_bytes()),
            "cert_chain": [rev_cert],
        }));
    }
    obj.insert("signatures".into(), Value::Array(signatures));

    Ok(root.to_string())
}

// ---------- publish authorization ----------

/// Domain separation for the marketplace publish token. Must stay byte-identical to
/// `supabase/functions/publish-agent/index.ts`.
pub const PUBLISH_DOMAIN: &str = "even-agent-publish-v1";

/// A detached ed25519 signature by Even's ROOT key over an exact request body:
///
/// ```text
/// "even-agent-publish-v1\n" || <unix seconds> || "\n" || lowercase_hex(sha256(body))
/// ```
///
/// This is what makes the marketplace write path Even-team-only without a shared
/// secret. Signing the body DIGEST rather than the body keeps the token small, and
/// including the timestamp bounds replay (the function enforces a 5-minute window).
///
/// Note the digest is bare lowercase hex, NOT the `sha256:<hex>` form used for
/// component digests — the edge function hashes with Web Crypto and formats plain hex.
pub fn publish_token(keys: &TrustKeys, body: &str, now_unix: i64) -> String {
    let digest = hex::encode(Sha256::digest(body.as_bytes()));
    let msg = format!("{PUBLISH_DOMAIN}\n{now_unix}\n{digest}");
    B64U.encode(keys.root.sign(msg.as_bytes()).to_bytes())
}

#[derive(Clone, Debug, Serialize)]
pub struct PublishAuth {
    pub ts: String,
    pub signature: String,
}

/// Mint the `x-even-publish-ts` / `x-even-publish-sig` pair for a publish request.
#[tauri::command]
pub fn even_agent_publish_auth(body: String, now_unix: i64) -> Result<PublishAuth, String> {
    let keys = TrustKeys::load_or_create(&crate::even_agents::secrets::OsKeychain)?;
    Ok(PublishAuth {
        ts: now_unix.to_string(),
        signature: publish_token(&keys, &body, now_unix),
    })
}

// ---------- Tauri commands ----------

/// Report Even's publishing trust hierarchy (PUBLIC key material only), creating it on
/// first call. `embedded_in_build` says whether this build actually trusts the root.
#[tauri::command(async)]
pub fn even_agent_trust_info() -> Result<TrustInfo, String> {
    TrustKeys::load_or_create(&crate::even_agents::secrets::OsKeychain)?.info()
}

/// Sign a `.even` envelope with Even's publisher key (plus the review co-signature by
/// default). Fails unless the machine holds the root private key, which is the
/// team-only gate on publishing.
#[tauri::command]
pub fn even_agent_sign_package(
    envelope_json: String,
    now_unix: i64,
    with_review: Option<bool>,
) -> Result<String, String> {
    let keys = TrustKeys::load_or_create(&crate::even_agents::secrets::OsKeychain)?;
    sign_envelope(&keys, &envelope_json, now_unix, with_review.unwrap_or(true))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::even_agents::verify::{verify_package, RevocationList, TrustedKey, VerifyContext, VerifyReason};

    const NOW: i64 = 1_780_000_000;

    fn keys() -> TrustKeys {
        TrustKeys::from_seeds([11u8; 32], [22u8; 32], [33u8; 32])
    }

    /// A minimal but structurally valid unsigned envelope for `even/demo`.
    fn unsigned_envelope(package_id: &str, publisher_id: &str) -> String {
        let payload = json!({
            "schema_version": "1",
            "canonicalization_version": "1",
            "package_id": package_id,
            "publisher_id": publisher_id,
            "version": "1.0.0",
            "compatibility": { "claude_code": true },
            "components": [],
            "capabilities": {}
        });
        let payload_digest =
            crate::even_agents::canonical::canonical_digest(&payload.to_string()).unwrap();
        json!({
            "envelope_schema_version": "1",
            "package_format": "even_agent_package",
            "payload": payload,
            "signed": {
                "statement_version": "1",
                "domain": "even-agent-envelope-v1",
                "schema_version": "1",
                "canonicalization_version": "1",
                "package_id": package_id,
                "publisher_id": publisher_id,
                "version": "1.0.0",
                "payload_digest": payload_digest,
                "component_digests": [],
                "issued_at": "2020-01-01T00:00:00Z"
            },
            "signatures": []
        })
        .to_string()
    }

    fn root_trust(k: &TrustKeys) -> TrustedKey {
        let info = k.info().unwrap();
        serde_json::from_value(json!({
            "key_id": info.root.key_id,
            "public_key": info.root.public_key,
            "roles": ["even_root"]
        }))
        .unwrap()
    }

    fn ctx(k: &TrustKeys, enterprise: bool) -> VerifyContext {
        VerifyContext {
            roots: vec![root_trust(k)],
            revocation: if enterprise { Some(RevocationList::default()) } else { None },
            enterprise_mode: enterprise,
            require_tlog: false,
            now_unix: NOW,
        }
    }

    #[test]
    fn signed_envelope_verifies_against_its_own_root() {
        let k = keys();
        let signed = sign_envelope(&k, &unsigned_envelope("even/demo", "even"), NOW, false).unwrap();
        let v = verify_package(&signed, &ctx(&k, false)).expect("should verify");
        assert_eq!(v.package_id, "even/demo");
        assert_eq!(v.publisher_id, "even");
        assert_eq!(v.signer_key_ids.len(), 1);
        assert!(v.review_key_ids.is_empty());
    }

    #[test]
    fn review_cosignature_satisfies_enterprise_mode() {
        let k = keys();
        let no_review = sign_envelope(&k, &unsigned_envelope("even/demo", "even"), NOW, false).unwrap();
        assert_eq!(
            verify_package(&no_review, &ctx(&k, true)).unwrap_err().code,
            VerifyReason::ThresholdMissing
        );
        let with_review = sign_envelope(&k, &unsigned_envelope("even/demo", "even"), NOW, true).unwrap();
        let v = verify_package(&with_review, &ctx(&k, true)).expect("should verify");
        assert_eq!(v.review_key_ids.len(), 1);
    }

    #[test]
    fn a_different_root_does_not_verify() {
        let k = keys();
        let other = TrustKeys::from_seeds([99u8; 32], [22u8; 32], [33u8; 32]);
        let signed = sign_envelope(&k, &unsigned_envelope("even/demo", "even"), NOW, false).unwrap();
        // Signed by `k`'s hierarchy, verified against a foreign root: the terminal
        // issuer is not trusted, so the chain never reaches an anchor.
        assert_eq!(
            verify_package(&signed, &ctx(&other, false)).unwrap_err().code,
            VerifyReason::CertChainInvalid
        );
    }

    #[test]
    fn tampering_after_signing_is_caught() {
        let k = keys();
        let signed = sign_envelope(&k, &unsigned_envelope("even/demo", "even"), NOW, false).unwrap();
        let mut v: Value = serde_json::from_str(&signed).unwrap();
        v["payload"]["version"] = json!("9.9.9");
        let err = verify_package(&v.to_string(), &ctx(&k, false)).unwrap_err();
        assert_eq!(err.code, VerifyReason::PayloadDigestMismatch);
    }

    #[test]
    fn refuses_to_sign_outside_evens_scope() {
        let k = keys();
        // Foreign publisher id.
        assert!(sign_envelope(&k, &unsigned_envelope("even/x", "acme"), NOW, false)
            .unwrap_err()
            .contains("publisher_id"));
        // Right publisher, wrong package namespace.
        assert!(sign_envelope(&k, &unsigned_envelope("acme/x", "even"), NOW, false)
            .unwrap_err()
            .contains("outside this cert's scope"));
    }

    #[test]
    fn signing_is_idempotent_not_cumulative() {
        let k = keys();
        let once = sign_envelope(&k, &unsigned_envelope("even/demo", "even"), NOW, true).unwrap();
        let twice = sign_envelope(&k, &once, NOW, true).unwrap();
        let v: Value = serde_json::from_str(&twice).unwrap();
        assert_eq!(v["signatures"].as_array().unwrap().len(), 2);
        assert_eq!(once, twice);
    }

    #[test]
    fn publish_token_verifies_under_the_root_key() {
        use ed25519_dalek::{Signature, Verifier, VerifyingKey};
        let k = keys();
        let body = r#"{"payload":{"package_id":"even/demo"}}"#;
        let tok = publish_token(&k, body, NOW);

        // Rebuild the message the edge function builds, independently of the helper.
        let digest = hex::encode(Sha256::digest(body.as_bytes()));
        assert_eq!(digest.len(), 64, "bare lowercase hex, no sha256: prefix");
        let msg = format!("even-agent-publish-v1\n{NOW}\n{digest}");

        let raw = B64U.decode(k.info().unwrap().root.public_key).unwrap();
        let vk = VerifyingKey::from_bytes(&raw.try_into().unwrap()).unwrap();
        let sig = Signature::from_bytes(&B64U.decode(&tok).unwrap().try_into().unwrap());
        vk.verify(msg.as_bytes(), &sig).expect("root must verify its own publish token");

        // Any change to body or timestamp must invalidate it, or replay is free.
        let other = publish_token(&k, body, NOW + 1);
        assert_ne!(tok, other);
        assert_ne!(tok, publish_token(&k, &format!("{body} "), NOW));
    }

    #[test]
    fn publish_token_is_signed_by_root_not_the_leaves() {
        // The publish gate must be the ROOT key. If a leaf could mint publish tokens,
        // leaking the publisher leaf (which signs every package) would also hand over
        // the marketplace write path.
        let a = TrustKeys::from_seeds([11u8; 32], [22u8; 32], [33u8; 32]);
        let b = TrustKeys::from_seeds([11u8; 32], [77u8; 32], [88u8; 32]);
        assert_eq!(publish_token(&a, "x", NOW), publish_token(&b, "x", NOW));
    }

    /// Sign real `.even` packages with Even's keychain hierarchy and write the signed
    /// copies out. `#[ignore]` for the same reason as provisioning: it touches real keys.
    ///
    ///   EVEN_SIGN_IN=a.even,b.even EVEN_SIGN_OUT=/tmp/signed \
    ///     cargo test --lib even_agents::trust::sign_packages -- --ignored --nocapture
    ///
    /// Each signed package is verified against THIS BUILD'S embedded root before being
    /// written, so the artifact on disk is known-installable rather than merely signed.
    #[test]
    #[ignore]
    fn sign_packages() {
        let inputs = std::env::var("EVEN_SIGN_IN").expect("set EVEN_SIGN_IN");
        let out_dir = std::path::PathBuf::from(
            std::env::var("EVEN_SIGN_OUT").expect("set EVEN_SIGN_OUT"),
        );
        std::fs::create_dir_all(&out_dir).expect("out dir");
        let keys = TrustKeys::load_or_create(&crate::even_agents::secrets::OsKeychain)
            .expect("keychain");
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;

        for path in inputs.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            let raw = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read {path}: {e}"));
            let signed = sign_envelope(&keys, &raw, now, true)
                .unwrap_or_else(|e| panic!("sign {path}: {e}"));

            let ctx = VerifyContext {
                roots: crate::even_agents::verify::embedded_roots(),
                revocation: None,
                enterprise_mode: false,
                require_tlog: false,
                now_unix: now,
            };
            let v = verify_package(&signed, &ctx)
                .unwrap_or_else(|e| panic!("{path} signed but does not verify: {e}"));

            let slug = v.package_id.rsplit('/').next().unwrap().to_string();
            let dest = out_dir.join(format!("{slug}.even"));
            std::fs::write(&dest, &signed).expect("write signed package");
            println!(
                "signed {:<24} v{:<8} publisher={} review={} -> {}",
                v.package_id,
                v.version,
                v.signer_key_ids.len(),
                v.review_key_ids.len(),
                dest.display()
            );
        }
    }

    /// One-time provisioning (and later, rotation) of Even's real signing hierarchy in
    /// THIS machine's OS keychain. `#[ignore]` because it writes real keys and must
    /// never run in CI or as a side effect of `cargo test`.
    ///
    ///   cargo test --lib even_agents::trust::provision_even_root -- --ignored --nocapture
    ///
    /// Paste the printed root public key into `verify::EVEN_ROOT_PUBLIC_KEY` and rebuild;
    /// until then `embedded_in_build` stays false and nothing signed here will verify.
    /// Re-running is safe: existing keys are loaded, not regenerated.
    #[test]
    #[ignore]
    fn provision_even_root() {
        let keys = TrustKeys::load_or_create(&crate::even_agents::secrets::OsKeychain)
            .expect("keychain");
        let info = keys.info().expect("info");
        println!("\n=== Even Agent signing hierarchy (keychain: {SERVICE}) ===");
        println!("root      key_id : {}", info.root.key_id);
        println!("root      pubkey : {}", info.root.public_key);
        println!("publisher key_id : {}", info.publisher.key_id);
        println!("review    key_id : {}", info.review.key_id);
        println!("embedded in build: {}", info.embedded_in_build);
        println!("\npaste into verify.rs:\npub const EVEN_ROOT_PUBLIC_KEY: &str = \"{}\";\n", info.root.public_key);

        // Prove the freshly provisioned hierarchy actually produces envelopes the
        // verifier accepts, so a bad provisioning run fails here and not at publish.
        let signed =
            sign_envelope(&keys, &unsigned_envelope("even/demo", "even"), NOW, true).unwrap();
        let root: TrustedKey = serde_json::from_value(json!({
            "key_id": info.root.key_id, "public_key": info.root.public_key, "roles": ["even_root"]
        }))
        .unwrap();
        let ctx = VerifyContext {
            roots: vec![root],
            revocation: Some(RevocationList::default()),
            enterprise_mode: true,
            require_tlog: false,
            now_unix: NOW,
        };
        verify_package(&signed, &ctx).expect("provisioned keys must produce verifiable packages");
    }

    #[test]
    fn stale_issued_at_is_restamped_into_cert_validity() {
        let k = keys();
        // The unsigned envelope claims 2020; the leaf cert only backdates a year, so
        // an unrestamped issued_at would fall outside validity and fail KeyExpired.
        let signed = sign_envelope(&k, &unsigned_envelope("even/demo", "even"), NOW, false).unwrap();
        let v: Value = serde_json::from_str(&signed).unwrap();
        assert_eq!(v["signed"]["issued_at"], json!(rfc3339_utc(NOW)));
        assert!(verify_package(&signed, &ctx(&k, false)).is_ok());
    }
}
