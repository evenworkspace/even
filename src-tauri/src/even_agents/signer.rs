//! Even Agents — signing-provider abstraction (GAP-6, HSM / remote-attestation seam).
//!
//! The ledger checkpoint key and the org/approval keys are ed25519 keys in the OS keychain.
//! Enterprises want hardware-backed keys (PKCS#11/HSM, TPM, secure enclave) and/or remote
//! attestation of the signer. This introduces an ALGORITHM-AGNOSTIC `SigningProvider` so a
//! hardware signer can be swapped in later WITHOUT changing the existing on-disk artifacts:
//! the default `SoftwareEd25519Signer` reproduces today's behavior exactly (raw 32-byte
//! ed25519 key, "ed25519:<hex>" key id, 64-byte signatures), and the existing
//! `audit::DeviceSigner` / `org::LocalApprover` conform to this trait.
//!
//! Honest scope: this ships the abstraction + the software default + an attestation hook
//! (`KeyDescriptor.attestation`, and the additive `attestation_evidence` fields on signed
//! artifacts). A real PKCS#11/HSM signer (the `pkcs11` feature, a `cryptoki`-backed impl)
//! and a remote-attestation verifier are deferred — they need hardware / a service.
#![allow(dead_code)]

use serde::{Deserialize, Serialize};

use crate::even_agents::secrets::KeychainStore;

/// An algorithm-agnostic signer. `public_key` + `sign` return raw bytes; the algorithm tag
/// + key id let a verifier pick the right scheme. ed25519 today; ECDSA-P256 / RSA via a
/// hardware provider later (additive — carry `algorithm()` in the descriptor).
pub trait SigningProvider: Send + Sync {
    /// Stable principal id, e.g. "ed25519:<hex pubkey>" (or "pkcs11:<slot/label>").
    fn key_id(&self) -> String;
    fn algorithm(&self) -> &'static str;
    fn public_key(&self) -> Vec<u8>;
    fn sign(&self, msg: &[u8]) -> Result<Vec<u8>, String>;
}

/// The default software signer: an ed25519 key persisted in the OS keychain. Behavior is
/// identical to the existing audit/org signers (same raw-32-byte key, same key-id format).
pub struct SoftwareEd25519Signer {
    signing_key: ed25519_dalek::SigningKey,
}

impl SoftwareEd25519Signer {
    pub fn from_seed(seed: [u8; 32]) -> Self {
        Self { signing_key: ed25519_dalek::SigningKey::from_bytes(&seed) }
    }

    /// Load (or generate + persist) the key under a keychain service/account.
    pub fn from_keychain(store: &dyn KeychainStore, service: &str, account: &str) -> Result<Self, String> {
        use ed25519_dalek::SigningKey;
        if let Ok(bytes) = store.get(service, account) {
            if bytes.len() == 32 {
                let mut seed = [0u8; 32];
                seed.copy_from_slice(&bytes);
                return Ok(Self { signing_key: SigningKey::from_bytes(&seed) });
            }
        }
        let mut seed = [0u8; 32];
        getrandom::getrandom(&mut seed).map_err(|e| format!("key entropy: {e}"))?;
        let sk = SigningKey::from_bytes(&seed);
        store
            .set(service, account, &sk.to_bytes())
            .map_err(|e| format!("store key: {e}"))?;
        Ok(Self { signing_key: sk })
    }
}

impl SigningProvider for SoftwareEd25519Signer {
    fn key_id(&self) -> String {
        format!("ed25519:{}", hex::encode(self.signing_key.verifying_key().to_bytes()))
    }
    fn algorithm(&self) -> &'static str {
        "ed25519"
    }
    fn public_key(&self) -> Vec<u8> {
        self.signing_key.verifying_key().to_bytes().to_vec()
    }
    fn sign(&self, msg: &[u8]) -> Result<Vec<u8>, String> {
        use ed25519_dalek::Signer;
        Ok(self.signing_key.sign(msg).to_bytes().to_vec())
    }
}

/// A hardware (PKCS#11/HSM) signer. Placeholder behind the `pkcs11` feature: it marks the
/// exact seam where a `cryptoki`-backed token signer plugs in. Building it for real needs a
/// PKCS#11 module + a provisioned token, so it is deferred and errors until wired.
#[cfg(feature = "pkcs11")]
pub struct Pkcs11Signer {
    pub slot_label: String,
}

#[cfg(feature = "pkcs11")]
impl SigningProvider for Pkcs11Signer {
    fn key_id(&self) -> String {
        format!("pkcs11:{}", self.slot_label)
    }
    fn algorithm(&self) -> &'static str {
        "pkcs11"
    }
    fn public_key(&self) -> Vec<u8> {
        Vec::new()
    }
    fn sign(&self, _msg: &[u8]) -> Result<Vec<u8>, String> {
        Err("pkcs11 signer not built: add the `cryptoki` dependency and wire it to a PKCS#11/HSM token".into())
    }
}

/// A versioned, algorithm-agnostic key identity that can be recorded alongside a signature,
/// with an optional attestation hook a future remote verifier can check.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct KeyDescriptor {
    pub alg: String,
    pub key_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attestation: Option<String>,
}

impl KeyDescriptor {
    pub fn of(p: &dyn SigningProvider) -> Self {
        KeyDescriptor { alg: p.algorithm().to_string(), key_id: p.key_id(), attestation: None }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Known-answer vectors pinning key and signature encodings across
    /// ed25519-dalek upgrades. RFC 8032 section 7.1 TEST 1 plus outputs
    /// captured from ed25519-dalek 2.2.0 for seeds this codebase uses in tests.
    #[test]
    fn ed25519_known_answer_vectors_are_stable() {
        use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
        let cases: [(&str, &[u8], &str, &str); 3] = [
            (
                "9d61b19deffd5a60ba844af492ec2cc44449c5697b326919703bac031cae7f60",
                b"",
                "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a",
                "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b",
            ),
            (
                "0505050505050505050505050505050505050505050505050505050505050505",
                b"even-agents signing provider",
                "6e7a1cdd29b0b78fd13af4c5598feff4ef2a97166e3ca6f2e4fbfccd80505bf1",
                "fef9468db4ff46140c77b5040676740ecefc0dfb4eec4e298748cdd877264a8b97fa349db97d23d80576896952c151373b4191af5e56b1f2788a6668666ffd06",
            ),
            (
                "0707070707070707070707070707070707070707070707070707070707070707",
                b"even-ledger-checkpoint-v1\x003\x00abc",
                "ea4a6c63e29c520abef5507b132ec5f9954776aebebe7b92421eea691446d22c",
                "3ec7649b782e8426f23862ce632d881d01122c5235d51ba768c9ca3bffe28fc9f71ef8b547d0fed0b739b3686823e1cb226170135810f2af7954094d3be3b407",
            ),
        ];
        for (seed_hex, msg, pk_hex, sig_hex) in cases {
            let seed: [u8; 32] = hex::decode(seed_hex).unwrap().try_into().unwrap();
            let sk = SigningKey::from_bytes(&seed);
            assert_eq!(hex::encode(sk.to_bytes()), seed_hex);
            assert_eq!(hex::encode(sk.verifying_key().to_bytes()), pk_hex);
            assert_eq!(hex::encode(sk.sign(msg).to_bytes()), sig_hex);

            let pk: [u8; 32] = hex::decode(pk_hex).unwrap().try_into().unwrap();
            let sb: [u8; 64] = hex::decode(sig_hex).unwrap().try_into().unwrap();
            let vk = VerifyingKey::from_bytes(&pk).unwrap();
            assert!(vk.verify_strict(msg, &Signature::from_bytes(&sb)).is_ok());
            let mut bad = sb;
            bad[0] ^= 1;
            assert!(vk.verify_strict(msg, &Signature::from_bytes(&bad)).is_err());
        }

        // Shipped trust anchors must still decode as valid Ed25519 points.
        use base64::Engine as _;
        let root = base64::engine::general_purpose::URL_SAFE_NO_PAD
            .decode(crate::even_agents::verify::EVEN_ROOT_PUBLIC_KEY)
            .unwrap();
        assert!(VerifyingKey::from_bytes(&root.try_into().unwrap()).is_ok());
        let policy_root = include_str!("../../../config/even-policy-root.txt");
        let pr: [u8; 32] = hex::decode(policy_root.trim().trim_start_matches("ed25519:"))
            .unwrap()
            .try_into()
            .unwrap();
        assert!(VerifyingKey::from_bytes(&pr).is_ok());
    }

    #[test]
    fn software_ed25519_sign_verify_and_descriptor() {
        let s = SoftwareEd25519Signer::from_seed([5u8; 32]);
        assert_eq!(s.algorithm(), "ed25519");
        assert!(s.key_id().starts_with("ed25519:"));
        assert_eq!(s.public_key().len(), 32);

        let msg = b"even-agents signing provider";
        let sig = s.sign(msg).unwrap();
        assert_eq!(sig.len(), 64);

        // verifies with the raw public key
        let mut pk = [0u8; 32];
        pk.copy_from_slice(&s.public_key());
        let vk = ed25519_dalek::VerifyingKey::from_bytes(&pk).unwrap();
        let mut sa = [0u8; 64];
        sa.copy_from_slice(&sig);
        assert!(vk.verify_strict(msg, &ed25519_dalek::Signature::from_bytes(&sa)).is_ok());

        let d = KeyDescriptor::of(&s);
        assert_eq!(d.alg, "ed25519");
        assert_eq!(d.key_id, s.key_id());
        assert!(d.attestation.is_none());
    }

    #[test]
    fn keychain_signer_is_stable() {
        use crate::even_agents::secrets::MemKeychain;
        let store = MemKeychain::default();
        let a = SoftwareEd25519Signer::from_keychain(&store, "svc", "acct").unwrap();
        let b = SoftwareEd25519Signer::from_keychain(&store, "svc", "acct").unwrap();
        assert_eq!(a.key_id(), b.key_id()); // persisted + reloaded
    }
}
