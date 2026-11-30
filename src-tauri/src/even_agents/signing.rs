//! Even Agent package signed-envelope types (S2a).
//!
//! The envelope wraps the S1 manifest payload with one or more signatures
//! (publisher + Even review), each carrying a cert chain to an embedded Even
//! root, a transparency-log inclusion proof, and revocation evidence. These are
//! the data types only; the fail-closed verifier (`verify` module) lands in S2b.
//!
//! Signature input (per signature): b"even-agent-envelope-v1\n" || JCS(signed).
#![allow(dead_code)]

use serde::{Deserialize, Serialize};

use crate::even_agents::manifest::{AgentManifest, ComponentKind, Digest};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AgentPackageEnvelope {
    pub envelope_schema_version: String,
    pub package_format: String,
    /// The S1 manifest, exactly as signed.
    pub payload: AgentManifest,
    pub signed: SignedStatement,
    pub signatures: Vec<SignatureBundle>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifact_locations: Vec<ArtifactLocation>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SignedStatement {
    pub statement_version: String,
    pub domain: String,
    pub schema_version: String,
    pub canonicalization_version: String,
    pub package_id: String,
    pub publisher_id: String,
    pub version: String,
    pub payload_digest: Digest,
    pub component_digests: Vec<ComponentDigest>,
    pub issued_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ComponentDigest {
    pub component_id: String,
    pub kind: ComponentKind,
    pub digest: Digest,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SignerRole {
    Publisher,
    EvenReview,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SignatureBundle {
    pub role: SignerRole,
    pub sig_alg: String,
    pub key_id: String,
    pub key_version: u32,
    /// base64url ed25519 signature over the domain-separated canonical statement.
    pub signature: String,
    pub cert_chain: Vec<EvenCert>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub transparency: Option<TransparencyProof>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revocation_evidence: Option<RevocationEvidence>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EvenCert {
    pub cert_schema_version: String,
    pub cert_type: String,
    pub serial: String,
    pub issuer_key_id: String,
    pub subject: CertSubject,
    pub public_key: PublicKeyField,
    pub key_id: String,
    pub key_version: u32,
    #[serde(default)]
    pub roles: Vec<String>,
    #[serde(default)]
    pub package_id_prefixes: Vec<String>,
    pub validity: Validity,
    /// base64url issuer signature over the cert with `signature` omitted.
    pub signature: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct CertSubject {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publisher_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handle: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub verified_domains: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oidc_issuer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oidc_subject: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PublicKeyField {
    pub alg: String,
    /// base64url raw key bytes (32 for ed25519).
    pub value: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Validity {
    pub not_before: String,
    pub not_after: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TransparencyProof {
    pub log_id: String,
    pub entry_uuid: String,
    pub log_index: u64,
    pub integrated_time: String,
    pub inclusion_proof: InclusionProof,
    pub signed_checkpoint: SignedCheckpoint,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InclusionProof {
    pub tree_size: u64,
    pub leaf_hash: Digest,
    pub root_hash: Digest,
    #[serde(default)]
    pub hashes: Vec<Digest>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SignedCheckpoint {
    pub tree_size: u64,
    pub root_hash: Digest,
    pub signature: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RevocationEvidence {
    pub status: String,
    pub list_id: String,
    pub list_digest: Digest,
    pub checked_at: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ArtifactLocation {
    pub component_id: String,
    pub uri: String,
    pub digest: Digest,
    /// Optional inline component bytes (standard base64). When present the installer
    /// uses these directly (verifying sha256 == digest) instead of fetching `uri`,
    /// so a `.even` package can be fully self-contained and install offline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_base64: Option<String>,
}
