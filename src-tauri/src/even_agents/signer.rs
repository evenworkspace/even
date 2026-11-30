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
