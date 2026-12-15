//! Even Agents — tamper-evident audit ledger (S5).
//!
//! A single append-only, hash-chained ledger that is the local system of record for
//! every security-relevant decision: secret ops, policy decisions, install lifecycle,
//! MCP launches. Codex-reviewed design (docs/even-control-plane/_codex-s5.md).
//!
//! S5-a (this slice): the core ledger — entry model, the hash chain, cross-OS durable
//! append (process mutex + cross-process advisory lock + fsync + authoritative head.json),
//! chain verification, corrupt-tail recovery, and tail reads. Replacing the broker's
//! MemAuditSink with a fail-closed sink (S5-b) and signed checkpoints + export + Tauri
//! commands (S5-c) build on this.
//!
//! Hash chain: `entry_hash = sha256("even-ledger-entry-v1\0" || JCS(entry_without_entry_hash))`,
//! with `prev_hash` carried INSIDE the hashed body (standard chain construction). Genesis
//! `prev_hash = sha256("even-ledger-genesis-v1\0")`.
//!
//! NEVER recorded: secret values, tokens, keys, env values, raw command lines that may
//! carry secrets, request/response bodies, chat contents, or file contents. Large or
//! sensitive payloads are referenced by digest only.
#![allow(dead_code)]

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use fs2::FileExt;
use serde::{Deserialize, Serialize};

use crate::even_agents::canonical;
use crate::even_agents::secrets::{AuditDecision, AuditEvent, AuditSink, SecretError};

const SCHEMA_VERSION: u32 = 1;
const ENTRY_DOMAIN: &[u8] = b"even-ledger-entry-v1\0";
const GENESIS_DOMAIN: &[u8] = b"even-ledger-genesis-v1\0";

/// The subsystem that produced an entry.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LedgerComponent {
    Broker,
    Policy,
    Installer,
    McpLaunch,
    Chat,
    /// Even workspace agent runs (launch/resume/run end).
    AgentRun,
    /// Self-generated entries (signed checkpoints).
    Ledger,
}

/// Outcome of a gated decision (the human-readable reason lives in `reason_code`).
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LedgerDecision {
    Allowed,
    Denied,
    NeedsApproval,
    Error,
}

/// What happened. One stable, generalized set of variants; large/sensitive values are
/// always digests, never plaintext.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EntryKind {
    SecretOp {
        action: String,
        secret_ref: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        consumer: Option<String>,
        purpose: String,
    },
    PolicyDecision {
        /// install | secret_access | mcp_launch | tool_permissions
        policy_area: String,
        requested_action: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        requested_resource: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        declared_risk: Option<String>,
    },
    InstallLifecycle {
        /// install | remove | supersede
        action: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        superseded_install_ids: Vec<String>,
    },
    McpLaunch {
        server_id: String,
        command_digest: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        capability_set_digest: Option<String>,
    },
    /// An Even workspace agent run lifecycle event: "launch" | "resume" | "run_end".
    /// Subjects only (agent id, folder, run id, status); never task text or output.
    AgentRun {
        action: String,
        run_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        agent_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        folder: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        status: Option<String>,
    },
    /// An approval-gate decision made from a paired Agent Pager phone (blind
    /// relay). Subjects only: gate/request ids, tool, device label, and the
    /// request/response timestamps; never the command text.
    RemoteApproval {
        gate_id: String,
        request_id: String,
        tool: String,
        device_label: String,
        requested_at_ms: i64,
        decided_at_ms: i64,
    },
    /// A prompt sent from a paired phone and injected into an agent's
    /// terminal. Subjects only: run/agent ids, device label, prompt LENGTH,
    /// and timestamps; never the prompt text.
    RemotePrompt {
        run_id: String,
        agent_id: String,
        device_label: String,
        chars: u64,
        sent_at_ms: i64,
        injected_at_ms: i64,
    },
    /// A stop request sent from a paired phone (kill switch).
    RemoteKill {
        targets: Vec<String>,
        device_label: String,
        sent_at_ms: i64,
    },
    /// An agent launched from a paired phone. Subjects only: agent id, the
    /// target folder's basename, device label, task LENGTH, timestamp; never
    /// the task text.
    RemoteLaunch {
        agent_id: String,
        folder: String,
        device_label: String,
        chars: u64,
        sent_at_ms: i64,
    },
    /// A chat turn sent from a paired phone to an agent. Subjects only: the
    /// target (install id or agent type), device label, message LENGTH,
    /// timestamp; never the message text.
    RemoteChat {
        target: String,
        device_label: String,
        chars: u64,
        sent_at_ms: i64,
    },
    /// Signed head checkpoint (signing lands in S5-c; the variant is stable now).
    Checkpoint {
        head_hash: String,
        count: u64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signer_key_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signature: Option<String>,
    },
    /// A gated read of the user's local Even Memory graph (WP8b / C5).
    /// Subjects only: the query mode and the number of rows returned. NEVER the
    /// fact/episode contents and never the query text itself.
    MemoryRead {
        mode: String,
        rows: u64,
    },
    /// An Assistant Vault event (src/vault): a card/code/identity listed,
    /// filled, approved, denied, or its limits changed. Subjects only: the
    /// item's label and last four digits, the site, the amount. NEVER a card
    /// number, CVC, code, seed or identity value.
    VaultOp {
        /// list | fill | approve | deny | expire | refuse | add | edit | remove | reveal | limits
        action: String,
        /// "Work card (Visa 4242)", "GitHub code", ...
        item: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        site: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        amount: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
    /// An entry kind written by a different (usually newer) build of Even. Kept so
    /// `tail()` still SHOWS the row instead of silently dropping it — an audit view
    /// that hides entries it can't parse reads as tampering. Chain verification is
    /// raw-value based and unaffected.
    #[serde(other)]
    Unknown,
}

/// One ledger record. `entry_hash` is excluded from its own hash body.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct LedgerEntry {
    pub schema_version: u32,
    pub seq: u64,
    pub ts_unix_ms: i64,
    pub prev_hash: String,
    pub entry_hash: String,
    pub component: LedgerComponent,
    pub actor: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub install_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub decision: Option<LedgerDecision>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason_code: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub obligations: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub correlation_id: Option<String>,
    pub kind: EntryKind,
}

/// Everything the caller supplies for a new entry; the ledger fills in seq/hashes/schema.
#[derive(Clone, Debug)]
pub struct LedgerDraft {
    pub ts_unix_ms: i64,
    pub component: LedgerComponent,
    pub actor: String,
    pub install_id: Option<String>,
    pub package_id: Option<String>,
    pub package_version: Option<String>,
    pub package_digest: Option<String>,
    pub decision: Option<LedgerDecision>,
    pub reason_code: Option<String>,
    pub obligations: Vec<String>,
    pub policy_version: Option<String>,
    pub correlation_id: Option<String>,
    pub kind: EntryKind,
}

impl LedgerDraft {
    pub fn new(component: LedgerComponent, actor: impl Into<String>, ts_unix_ms: i64, kind: EntryKind) -> Self {
        LedgerDraft {
            ts_unix_ms,
            component,
            actor: actor.into(),
            install_id: None,
            package_id: None,
            package_version: None,
            package_digest: None,
            decision: None,
            reason_code: None,
            obligations: Vec::new(),
            policy_version: None,
            correlation_id: None,
            kind,
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct LedgerHead {
    pub seq: u64,
    pub hash: String,
}

#[derive(Debug)]
pub enum AppendError {
    Lock(String),
    Io(std::io::Error),
    Canonicalize(String),
    Sign(String),
    NoSigner,
    Corrupt { first_broken_seq: Option<u64> },
}

impl std::fmt::Display for AppendError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            AppendError::Lock(s) => write!(f, "ledger lock: {s}"),
            AppendError::Io(e) => write!(f, "ledger io: {e}"),
            AppendError::Canonicalize(s) => write!(f, "ledger canonicalize: {s}"),
            AppendError::Sign(s) => write!(f, "ledger checkpoint sign: {s}"),
            AppendError::NoSigner => write!(f, "no checkpoint signer configured"),
            AppendError::Corrupt { first_broken_seq } => {
                write!(f, "ledger corrupt (first_broken_seq={first_broken_seq:?})")
            }
        }
    }
}
impl std::error::Error for AppendError {}
impl From<std::io::Error> for AppendError {
    fn from(e: std::io::Error) -> Self {
        AppendError::Io(e)
    }
}

/// Result of walking the whole chain.
#[derive(Clone, Debug, Serialize, Default)]
pub struct VerifyReport {
    pub ok: bool,
    pub count: u64,
    pub first_seq: Option<u64>,
    pub last_seq: Option<u64>,
    pub head_hash: Option<String>,
    /// The seq at which the chain first failed to verify (hash/link/seq), if any.
    pub first_broken_seq: Option<u64>,
    /// The final line was an incomplete record (recoverable crash tail), not tampering.
    pub truncated_tail: bool,
    /// Whether the latest signed checkpoint's signature verifies (None = no checkpoint or
    /// no signer to verify with).
    pub checkpoint_ok: Option<bool>,
    /// The entry count the latest checkpoint attests to.
    pub checkpoint_seq: Option<u64>,
    pub checkpoint_head_hash: Option<String>,
    /// A valid signed checkpoint attests a height/head the ledger no longer contains:
    /// the tail was truncated or rolled back. Set only when the checkpoint signature is valid.
    pub rollback_suspected: bool,
}

struct LedgerPaths {
    dir: PathBuf,
    ledger: PathBuf,
    lock: PathBuf,
    head: PathBuf,
}

impl LedgerPaths {
    fn new(dir: PathBuf) -> Self {
        LedgerPaths {
            ledger: dir.join("ledger.jsonl"),
            lock: dir.join("ledger.lock"),
            head: dir.join("head.json"),
            dir,
        }
    }
}

/// Signs head checkpoints so tail truncation/rollback (which a hash chain alone cannot
/// detect) becomes detectable: an attacker who shortens the ledger cannot forge a newer
/// checkpoint without the device key.
pub trait CheckpointSigner: Send + Sync {
    fn key_id(&self) -> String;
    fn public_key_hex(&self) -> String;
    fn sign(&self, msg: &[u8]) -> Result<String, String>;
}

/// An ed25519 device key, persisted in the OS keychain (so an attacker with only
/// ledger-file access cannot read it). Generated once from OS entropy.
pub struct DeviceSigner {
    signing_key: ed25519_dalek::SigningKey,
}

impl DeviceSigner {
    const SERVICE: &'static str = "even-agent-ledger";
    const ACCOUNT: &'static str = "device-signing-key";

    pub fn load_or_create(
        store: &dyn crate::even_agents::secrets::KeychainStore,
    ) -> Result<Self, String> {
        use ed25519_dalek::SigningKey;
        if let Ok(bytes) = store.get(Self::SERVICE, Self::ACCOUNT) {
            if bytes.len() == 32 {
                let mut seed = [0u8; 32];
                seed.copy_from_slice(&bytes);
                return Ok(Self { signing_key: SigningKey::from_bytes(&seed) });
            }
        }
        let mut seed = [0u8; 32];
        getrandom::getrandom(&mut seed).map_err(|e| format!("device key entropy: {e}"))?;
        let sk = SigningKey::from_bytes(&seed);
        store
            .set(Self::SERVICE, Self::ACCOUNT, &sk.to_bytes())
            .map_err(|e| format!("store device key: {e}"))?;
        Ok(Self { signing_key: sk })
    }

    /// Deterministic signer for tests.
    pub fn from_seed(seed: [u8; 32]) -> Self {
        Self { signing_key: ed25519_dalek::SigningKey::from_bytes(&seed) }
    }
}

impl CheckpointSigner for DeviceSigner {
    fn key_id(&self) -> String {
        format!("ed25519:{}", self.public_key_hex())
    }
    fn public_key_hex(&self) -> String {
        hex::encode(self.signing_key.verifying_key().to_bytes())
    }
    fn sign(&self, msg: &[u8]) -> Result<String, String> {
        use ed25519_dalek::Signer;
        Ok(hex::encode(self.signing_key.sign(msg).to_bytes()))
    }
}

// The ledger device key also conforms to the algorithm-agnostic SigningProvider (GAP-6), so
// a hardware signer can replace it later without touching the existing ed25519-hex format.
impl crate::even_agents::signer::SigningProvider for DeviceSigner {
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

/// Domain-separated message a checkpoint signs: it binds the attested entry count to the
/// head hash at that count.
fn checkpoint_msg(count: u64, head_hash: &str) -> Vec<u8> {
    format!("even-ledger-checkpoint-v1\0{count}\0{head_hash}").into_bytes()
}

fn verify_checkpoint_sig(public_key_hex: &str, msg: &[u8], sig_hex: &str) -> bool {
    let pk = match hex::decode(public_key_hex) {
        Ok(b) if b.len() == 32 => b,
        _ => return false,
    };
    let sb = match hex::decode(sig_hex) {
        Ok(b) if b.len() == 64 => b,
        _ => return false,
    };
    let mut pka = [0u8; 32];
    pka.copy_from_slice(&pk);
    let mut sa = [0u8; 64];
    sa.copy_from_slice(&sb);
    let vk = match ed25519_dalek::VerifyingKey::from_bytes(&pka) {
        Ok(v) => v,
        Err(_) => return false,
    };
    vk.verify_strict(msg, &ed25519_dalek::Signature::from_bytes(&sa)).is_ok()
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct CheckpointSidecar {
    count: u64,
    head_hash: String,
    signer_key_id: String,
    public_key: String,
    signature: String,
    checkpoint_seq: u64,
    ts_unix_ms: i64,
    /// GAP-6 attestation hook: opaque evidence a future remote verifier can check that the
    /// signer key is hardware-backed/attested. None today (software keychain key).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    attestation_evidence: Option<String>,
}

#[derive(Serialize)]
struct ExportManifest {
    schema_version: u32,
    ledger_id: String,
    from_seq: Option<u64>,
    to_seq: Option<u64>,
    count: u64,
    head_hash: Option<String>,
    checkpoint_seq: Option<u64>,
    checkpoint_head_hash: Option<String>,
    exported_at_unix_ms: i64,
    app_version: String,
}

#[derive(Serialize)]
struct ExportBundle {
    manifest: ExportManifest,
    verify_report: VerifyReport,
    entries: Vec<LedgerEntry>,
    checkpoints: Vec<CheckpointSidecar>,
}

pub struct Ledger {
    inner: Mutex<()>,
    paths: LedgerPaths,
    signer: Option<Box<dyn CheckpointSigner>>,
}

#[derive(Clone, Serialize, Deserialize)]
struct HeadFile {
    seq: u64,
    head_hash: String,
}

fn genesis_hash() -> String {
    canonical::sha256_hex(GENESIS_DOMAIN)
}

/// Hash an entry over the domain-separated JCS of its body WITHOUT the entry_hash field.
fn compute_entry_hash(entry: &LedgerEntry) -> Result<String, AppendError> {
    let mut v = serde_json::to_value(entry).map_err(|e| AppendError::Canonicalize(e.to_string()))?;
    if let Some(obj) = v.as_object_mut() {
        obj.remove("entry_hash");
    }
    let json = serde_json::to_string(&v).map_err(|e| AppendError::Canonicalize(e.to_string()))?;
    let canon = canonical::canonicalize(&json).map_err(AppendError::Canonicalize)?;
    let mut buf = Vec::with_capacity(ENTRY_DOMAIN.len() + canon.len());
    buf.extend_from_slice(ENTRY_DOMAIN);
    buf.extend_from_slice(&canon);
    Ok(canonical::sha256_hex(&buf))
}

/// Entry hash over the RAW parsed line (minus `entry_hash`), so verification is
/// schema-agnostic: entries written by a newer build, carrying fields or kinds this
/// build does not know, still verify. A typed round-trip must never decide chain
/// integrity — that is exactly how a healthy ledger got reported "broken at 99"
/// (a remote_prompt written by a newer build, re-serialized lossily by an older one).
fn compute_value_hash(v: &serde_json::Value) -> Result<String, String> {
    let mut body = v.clone();
    if let Some(obj) = body.as_object_mut() {
        obj.remove("entry_hash");
    }
    let json = serde_json::to_string(&body).map_err(|e| e.to_string())?;
    let canon = canonical::canonicalize(&json)?;
    let mut buf = Vec::with_capacity(ENTRY_DOMAIN.len() + canon.len());
    buf.extend_from_slice(ENTRY_DOMAIN);
    buf.extend_from_slice(&canon);
    Ok(canonical::sha256_hex(&buf))
}

/// Read the last non-empty line of a file without loading the whole file.
fn read_last_line(path: &Path) -> std::io::Result<Option<String>> {
    let mut f = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let len = f.metadata()?.len();
    if len == 0 {
        return Ok(None);
    }
    let chunk: u64 = 8192;
    let mut pos = len;
    let mut buf: Vec<u8> = Vec::new();
    loop {
        let read_size = chunk.min(pos);
        pos -= read_size;
        f.seek(SeekFrom::Start(pos))?;
        let mut tmp = vec![0u8; read_size as usize];
        f.read_exact(&mut tmp)?;
        tmp.extend_from_slice(&buf);
        buf = tmp;
        let mut end = buf.len();
        while end > 0 && (buf[end - 1] == b'\n' || buf[end - 1] == b'\r') {
            end -= 1;
        }
        if let Some(nl) = buf[..end].iter().rposition(|&b| b == b'\n') {
            return Ok(Some(String::from_utf8_lossy(&buf[nl + 1..end]).into_owned()));
        }
        if pos == 0 {
            return Ok(Some(String::from_utf8_lossy(&buf[..end]).into_owned()));
        }
    }
}

fn write_head_atomic(paths: &LedgerPaths, head: &HeadFile) -> std::io::Result<()> {
    let tmp = paths.head.with_extension("json.tmp");
    let bytes = serde_json::to_vec(head)?;
    {
        let mut f = File::create(&tmp)?;
        f.write_all(&bytes)?;
        f.flush()?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, &paths.head)?;
    Ok(())
}

impl Ledger {
    /// Open (or create) a ledger rooted at `dir`. Used by tests and by the production
    /// singleton (S5-b).
    pub fn open_at(dir: impl Into<PathBuf>) -> Result<Self, String> {
        let dir = dir.into();
        std::fs::create_dir_all(&dir).map_err(|e| format!("create audit dir: {e}"))?;
        Ok(Ledger {
            inner: Mutex::new(()),
            paths: LedgerPaths::new(dir),
            signer: None,
        })
    }

    /// Open with a checkpoint signer (production uses the keychain-backed DeviceSigner).
    pub fn open_with_signer(
        dir: impl Into<PathBuf>,
        signer: Box<dyn CheckpointSigner>,
    ) -> Result<Self, String> {
        let mut l = Self::open_at(dir)?;
        l.signer = Some(signer);
        Ok(l)
    }

    pub fn has_signer(&self) -> bool {
        self.signer.is_some()
    }

    /// Authoritative head under the held lock: trust head.json, but reconcile to the
    /// ledger's last line if the file is ahead (crash between append and head write) or
    /// head.json is missing/corrupt.
    fn read_head_locked(&self) -> Result<HeadFile, AppendError> {
        let from_json: Option<HeadFile> = std::fs::read(&self.paths.head)
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok());
        let last = read_last_line(&self.paths.ledger)?;
        match last {
            None => Ok(from_json.unwrap_or(HeadFile { seq: 0, head_hash: genesis_hash() })),
            // Value-based on purpose: the last line may have been written by a NEWER
            // build with fields/kinds this build can't type — its seq + entry_hash are
            // still the authoritative head to chain onto.
            Some(line) => {
                let parsed = serde_json::from_str::<serde_json::Value>(&line).ok().and_then(|v| {
                    let seq = v.get("seq").and_then(|s| s.as_u64())?;
                    let head_hash = v.get("entry_hash").and_then(|s| s.as_str())?.to_string();
                    Some(HeadFile { seq, head_hash })
                });
                match parsed {
                    Some(from_ledger) => match from_json {
                        Some(hj) if hj.seq >= from_ledger.seq => Ok(hj),
                        _ => Ok(from_ledger),
                    },
                    // Defensive: append_locked repairs a truncated tail first, so this is
                    // only hit if head.json is the better source. Fall back (or genesis).
                    None => Ok(from_json.unwrap_or(HeadFile { seq: 0, head_hash: genesis_hash() })),
                }
            }
        }
    }

    /// Repair a crash-truncated final line BEFORE appending: if the ledger does not end
    /// in a newline, the last record was partially written. Preserve the damaged bytes in
    /// `corrupt-tail.log` and truncate back to the last complete line so the new entry is
    /// not concatenated onto the partial one.
    fn ensure_terminated(&self) -> std::io::Result<()> {
        let len = match std::fs::metadata(&self.paths.ledger) {
            Ok(m) => m.len(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        if len == 0 {
            return Ok(());
        }
        let mut f = OpenOptions::new().read(true).write(true).open(&self.paths.ledger)?;
        f.seek(SeekFrom::Start(len - 1))?;
        let mut last = [0u8; 1];
        f.read_exact(&mut last)?;
        if last[0] == b'\n' {
            return Ok(());
        }
        let data = std::fs::read(&self.paths.ledger)?;
        let cut = data.iter().rposition(|&b| b == b'\n').map(|i| i + 1).unwrap_or(0);
        let damaged = &data[cut..];
        if !damaged.is_empty() {
            if let Ok(mut c) = OpenOptions::new()
                .create(true)
                .append(true)
                .open(self.paths.dir.join("corrupt-tail.log"))
            {
                let _ = c.write_all(b"--- recovered truncated tail ---\n");
                let _ = c.write_all(damaged);
                let _ = c.write_all(b"\n");
            }
        }
        f.set_len(cut as u64)?;
        f.sync_all()?;
        Ok(())
    }

    /// Append one entry, durably and atomically across processes. Returns the new head.
    pub fn append(&self, draft: LedgerDraft) -> Result<LedgerHead, AppendError> {
        let _guard = self.inner.lock().unwrap();
        // Cross-process advisory lock.
        let lockf = File::create(&self.paths.lock)?;
        FileExt::lock_exclusive(&lockf).map_err(|e| AppendError::Lock(e.to_string()))?;
        let result = self.append_locked(draft);
        let _ = FileExt::unlock(&lockf);
        result
    }

    fn append_locked(&self, draft: LedgerDraft) -> Result<LedgerHead, AppendError> {
        self.ensure_terminated()?;
        let head = self.read_head_locked()?;
        let seq = head.seq + 1;
        let mut entry = LedgerEntry {
            schema_version: SCHEMA_VERSION,
            seq,
            ts_unix_ms: draft.ts_unix_ms,
            prev_hash: head.head_hash,
            entry_hash: String::new(),
            component: draft.component,
            actor: draft.actor,
            install_id: draft.install_id,
            package_id: draft.package_id,
            package_version: draft.package_version,
            package_digest: draft.package_digest,
            decision: draft.decision,
            reason_code: draft.reason_code,
            obligations: draft.obligations,
            policy_version: draft.policy_version,
            correlation_id: draft.correlation_id,
            kind: draft.kind,
        };
        entry.entry_hash = compute_entry_hash(&entry)?;
        let line = serde_json::to_string(&entry).map_err(|e| AppendError::Canonicalize(e.to_string()))? + "\n";

        let mut f = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.paths.ledger)?;
        f.write_all(line.as_bytes())?;
        f.flush()?;
        f.sync_all()?; // audit-required: durable before we report success
        write_head_atomic(
            &self.paths,
            &HeadFile { seq, head_hash: entry.entry_hash.clone() },
        )?;
        // best-effort fsync of the dir so the head rename is durable
        if let Ok(dirf) = File::open(&self.paths.dir) {
            let _ = dirf.sync_all();
        }
        // Best-effort SIEM forward of the durable entry — never blocks/fails the append.
        forward_to_siem(&self.paths.dir, line.trim_end());
        Ok(LedgerHead { seq, hash: entry.entry_hash })
    }

    /// Walk the whole chain, recomputing every hash and link. A truncated FINAL line is
    /// reported as `truncated_tail` (recoverable crash), not a break; any earlier
    /// parse/hash/link/seq failure sets `first_broken_seq` and `ok=false`.
    pub fn verify_chain(&self) -> VerifyReport {
        let _guard = self.inner.lock().unwrap();
        self.verify_chain_locked()
    }

    /// verify_chain body; caller must hold `inner`.
    fn verify_chain_locked(&self) -> VerifyReport {
        let data = match std::fs::read_to_string(&self.paths.ledger) {
            Ok(d) => d,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return VerifyReport { ok: true, ..Default::default() }
            }
            Err(_) => return VerifyReport { ok: false, ..Default::default() },
        };
        let lines: Vec<&str> = data.split_inclusive('\n').collect();
        let mut report = VerifyReport { ok: true, ..Default::default() };
        let mut prev_hash = genesis_hash();
        let mut expect_seq: u64 = 1;
        let mut seq_hashes: Vec<(u64, String)> = Vec::new();
        let last_idx = lines.len().saturating_sub(1);
        for (i, raw) in lines.iter().enumerate() {
            let is_last = i == last_idx;
            let terminated = raw.ends_with('\n');
            let line = raw.trim_end_matches(['\n', '\r']);
            if line.is_empty() {
                continue;
            }
            // Verify over the RAW value, not a typed round-trip: schema drift between
            // builds must never read as tampering (see compute_value_hash).
            let v: serde_json::Value = match serde_json::from_str(line) {
                Ok(v) => v,
                Err(_) => {
                    if is_last && !terminated {
                        // crash mid-write: recoverable tail, chain is sound up to here.
                        report.truncated_tail = true;
                        break;
                    }
                    report.ok = false;
                    report.first_broken_seq = Some(expect_seq);
                    break;
                }
            };
            let seq = v.get("seq").and_then(|s| s.as_u64()).unwrap_or(0);
            let entry_prev = v.get("prev_hash").and_then(|s| s.as_str()).unwrap_or("");
            let entry_hash = v
                .get("entry_hash")
                .and_then(|s| s.as_str())
                .unwrap_or("")
                .to_string();
            let recomputed = match compute_value_hash(&v) {
                Ok(h) => h,
                Err(_) => {
                    report.ok = false;
                    report.first_broken_seq = Some(seq);
                    break;
                }
            };
            if seq != expect_seq || entry_prev != prev_hash || recomputed != entry_hash {
                report.ok = false;
                report.first_broken_seq = Some(seq);
                break;
            }
            if report.first_seq.is_none() {
                report.first_seq = Some(seq);
            }
            report.last_seq = Some(seq);
            report.head_hash = Some(entry_hash.clone());
            report.count += 1;
            seq_hashes.push((seq, entry_hash.clone()));
            prev_hash = entry_hash;
            expect_seq += 1;
        }

        // Checkpoint validation: a signed sidecar checkpoint survives a tail truncation of
        // the ledger, so we can detect rollback the chain alone cannot. Verify against the
        // device's CURRENT public key (pinned), NOT the pubkey embedded in the sidecar.
        if let Some(signer) = &self.signer {
            if let Some(cp) = self.latest_sidecar_checkpoint() {
                report.checkpoint_seq = Some(cp.count);
                report.checkpoint_head_hash = Some(cp.head_hash.clone());
                let sig_ok = verify_checkpoint_sig(
                    &signer.public_key_hex(),
                    &checkpoint_msg(cp.count, &cp.head_hash),
                    &cp.signature,
                );
                report.checkpoint_ok = Some(sig_ok);
                if sig_ok && report.ok {
                    let present = seq_hashes.iter().any(|(s, h)| *s == cp.count && *h == cp.head_hash);
                    if !present {
                        report.rollback_suspected = true;
                    }
                }
            }
        }
        report
    }

    /// Map a broker secret AuditEvent into a SecretOp ledger entry and append it.
    pub fn record_secret_event(&self, event: &AuditEvent) -> Result<LedgerHead, AppendError> {
        let (decision, reason) = match &event.decision {
            AuditDecision::Allowed => (LedgerDecision::Allowed, None),
            AuditDecision::Denied { reason } => (LedgerDecision::Denied, Some(reason.clone())),
            AuditDecision::Error { reason } => (LedgerDecision::Error, Some(reason.clone())),
        };
        let mut draft = LedgerDraft::new(
            LedgerComponent::Broker,
            event.actor.clone(),
            event.ts_unix.saturating_mul(1000),
            EntryKind::SecretOp {
                action: format!("{:?}", event.action).to_lowercase(),
                secret_ref: event.secret_ref.clone(),
                consumer: event.consumer.clone(),
                purpose: event.purpose.clone(),
            },
        );
        if !event.workspace.is_empty() {
            draft.install_id = Some(event.workspace.clone());
        }
        if !event.package.is_empty() {
            draft.package_id = Some(event.package.clone());
        }
        draft.decision = Some(decision);
        draft.reason_code = reason;
        self.append(draft)
    }

    /// Append an install/remove/supersede lifecycle entry.
    pub fn record_install_lifecycle(
        &self,
        action: &str,
        install_id: &str,
        package_id: &str,
        version: &str,
        digest: &str,
        superseded_install_ids: Vec<String>,
        ts_unix_ms: i64,
    ) -> Result<LedgerHead, AppendError> {
        let mut d = LedgerDraft::new(
            LedgerComponent::Installer,
            "even",
            ts_unix_ms,
            EntryKind::InstallLifecycle { action: action.to_string(), superseded_install_ids },
        );
        d.install_id = Some(install_id.to_string());
        d.package_id = Some(package_id.to_string());
        d.package_version = Some(version.to_string());
        d.package_digest = Some(digest.to_string());
        self.append(d)
    }

    /// Append a policy-gate decision entry.
    #[allow(clippy::too_many_arguments)]
    pub fn record_policy_decision(
        &self,
        policy_area: &str,
        requested_action: &str,
        install_id: Option<&str>,
        package_id: Option<&str>,
        version: Option<&str>,
        digest: Option<&str>,
        decision: LedgerDecision,
        reason: Option<String>,
        declared_risk: Option<String>,
        ts_unix_ms: i64,
    ) -> Result<LedgerHead, AppendError> {
        let mut d = LedgerDraft::new(
            LedgerComponent::Policy,
            "even",
            ts_unix_ms,
            EntryKind::PolicyDecision {
                policy_area: policy_area.to_string(),
                requested_action: requested_action.to_string(),
                requested_resource: None,
                declared_risk,
            },
        );
        d.install_id = install_id.map(|s| s.to_string());
        d.package_id = package_id.map(|s| s.to_string());
        d.package_version = version.map(|s| s.to_string());
        d.package_digest = digest.map(|s| s.to_string());
        d.decision = Some(decision);
        d.reason_code = reason;
        self.append(d)
    }

    /// Append an Even workspace agent run lifecycle entry (launch/resume/run_end).
    pub fn record_agent_run(
        &self,
        action: &str,
        run_id: &str,
        agent_id: Option<&str>,
        folder: Option<&str>,
        status: Option<&str>,
        ts_unix_ms: i64,
    ) -> Result<LedgerHead, AppendError> {
        self.append(LedgerDraft::new(
            LedgerComponent::AgentRun,
            "even",
            ts_unix_ms,
            EntryKind::AgentRun {
                action: action.to_string(),
                run_id: run_id.to_string(),
                agent_id: agent_id.map(|s| s.to_string()),
                folder: folder.map(|s| s.to_string()),
                status: status.map(|s| s.to_string()),
            },
        ))
    }

    /// Append a remote (Agent Pager) approval-gate decision.
    #[allow(clippy::too_many_arguments)]
    pub fn record_remote_approval(
        &self,
        gate_id: &str,
        request_id: &str,
        tool: &str,
        device_label: &str,
        approved: bool,
        requested_at_ms: i64,
        decided_at_ms: i64,
    ) -> Result<LedgerHead, AppendError> {
        let mut d = LedgerDraft::new(
            LedgerComponent::AgentRun,
            format!("pager:{device_label}"),
            decided_at_ms,
            EntryKind::RemoteApproval {
                gate_id: gate_id.to_string(),
                request_id: request_id.to_string(),
                tool: tool.to_string(),
                device_label: device_label.to_string(),
                requested_at_ms,
                decided_at_ms,
            },
        );
        d.decision = Some(if approved { LedgerDecision::Allowed } else { LedgerDecision::Denied });
        d.correlation_id = Some(request_id.to_string());
        self.append(d)
    }

    /// Append a remote (Agent Pager) prompt injection. `allowed=false` records
    /// a capability rejection (the prompt was NOT injected).
    #[allow(clippy::too_many_arguments)]
    pub fn record_remote_prompt(
        &self,
        run_id: &str,
        agent_id: &str,
        device_label: &str,
        chars: u64,
        allowed: bool,
        sent_at_ms: i64,
        injected_at_ms: i64,
    ) -> Result<LedgerHead, AppendError> {
        let mut d = LedgerDraft::new(
            LedgerComponent::AgentRun,
            format!("pager:{device_label}"),
            injected_at_ms,
            EntryKind::RemotePrompt {
                run_id: run_id.to_string(),
                agent_id: agent_id.to_string(),
                device_label: device_label.to_string(),
                chars,
                sent_at_ms,
                injected_at_ms,
            },
        );
        d.decision = Some(if allowed { LedgerDecision::Allowed } else { LedgerDecision::Denied });
        self.append(d)
    }

    /// Append a remote (Agent Pager) kill-switch action.
    pub fn record_remote_kill(
        &self,
        targets: &[String],
        device_label: &str,
        sent_at_ms: i64,
    ) -> Result<LedgerHead, AppendError> {
        let mut d = LedgerDraft::new(
            LedgerComponent::AgentRun,
            format!("pager:{device_label}"),
            sent_at_ms,
            EntryKind::RemoteKill {
                targets: targets.to_vec(),
                device_label: device_label.to_string(),
                sent_at_ms,
            },
        );
        d.decision = Some(LedgerDecision::Allowed);
        self.append(d)
    }

    /// Append a remote (Agent Pager) agent launch. `allowed=false` records a
    /// capability or validation rejection (nothing was launched).
    pub fn record_remote_launch(
        &self,
        agent_id: &str,
        folder: &str,
        device_label: &str,
        chars: u64,
        allowed: bool,
        sent_at_ms: i64,
    ) -> Result<LedgerHead, AppendError> {
        let mut d = LedgerDraft::new(
            LedgerComponent::AgentRun,
            format!("pager:{device_label}"),
            sent_at_ms,
            EntryKind::RemoteLaunch {
                agent_id: agent_id.to_string(),
                folder: folder.to_string(),
                device_label: device_label.to_string(),
                chars,
                sent_at_ms,
            },
        );
        d.decision = Some(if allowed { LedgerDecision::Allowed } else { LedgerDecision::Denied });
        self.append(d)
    }

    /// Append a remote (Agent Pager) chat turn.
    pub fn record_remote_chat(
        &self,
        target: &str,
        device_label: &str,
        chars: u64,
        sent_at_ms: i64,
    ) -> Result<LedgerHead, AppendError> {
        let mut d = LedgerDraft::new(
            LedgerComponent::AgentRun,
            format!("pager:{device_label}"),
            sent_at_ms,
            EntryKind::RemoteChat {
                target: target.to_string(),
                device_label: device_label.to_string(),
                chars,
                sent_at_ms,
            },
        );
        d.decision = Some(LedgerDecision::Allowed);
        self.append(d)
    }

    /// Sign and record a checkpoint over the current head. Appends an in-chain Checkpoint
    /// entry AND writes a sidecar (`checkpoints/<count>.json`) that survives a tail
    /// truncation of the ledger itself, so rollback stays detectable.
    pub fn checkpoint(&self, ts_unix_ms: i64) -> Result<LedgerHead, AppendError> {
        if self.signer.is_none() {
            return Err(AppendError::NoSigner);
        }
        let _guard = self.inner.lock().unwrap();
        let lockf = File::create(&self.paths.lock)?;
        FileExt::lock_exclusive(&lockf).map_err(|e| AppendError::Lock(e.to_string()))?;
        let res = self.checkpoint_locked(ts_unix_ms);
        let _ = FileExt::unlock(&lockf);
        res
    }

    fn checkpoint_locked(&self, ts_unix_ms: i64) -> Result<LedgerHead, AppendError> {
        let signer = self.signer.as_ref().ok_or(AppendError::NoSigner)?;
        self.ensure_terminated()?;
        let head = self.read_head_locked()?;
        let count = head.seq;
        let head_hash = head.head_hash.clone();
        let signature = signer.sign(&checkpoint_msg(count, &head_hash)).map_err(AppendError::Sign)?;
        let draft = LedgerDraft::new(
            LedgerComponent::Ledger,
            "even",
            ts_unix_ms,
            EntryKind::Checkpoint {
                head_hash: head_hash.clone(),
                count,
                signer_key_id: Some(signer.key_id()),
                signature: Some(signature.clone()),
            },
        );
        let new_head = self.append_locked(draft)?;
        // Sidecar (best-effort): survives a truncation that removes the in-chain checkpoint.
        let cp_dir = self.paths.dir.join("checkpoints");
        if std::fs::create_dir_all(&cp_dir).is_ok() {
            let sidecar = CheckpointSidecar {
                count,
                head_hash,
                signer_key_id: signer.key_id(),
                public_key: signer.public_key_hex(),
                signature,
                checkpoint_seq: new_head.seq,
                ts_unix_ms,
                attestation_evidence: None,
            };
            if let Ok(bytes) = serde_json::to_vec_pretty(&sidecar) {
                let p = cp_dir.join(format!("{count:020}.json"));
                let tmp = p.with_extension("json.tmp");
                let ok = File::create(&tmp)
                    .and_then(|mut f| f.write_all(&bytes).and_then(|_| f.sync_all()))
                    .is_ok();
                if ok {
                    let _ = std::fs::rename(&tmp, &p);
                }
            }
        }
        Ok(new_head)
    }

    /// The highest-count sidecar checkpoint on disk (survives ledger truncation).
    fn latest_sidecar_checkpoint(&self) -> Option<CheckpointSidecar> {
        let cp_dir = self.paths.dir.join("checkpoints");
        let mut best: Option<CheckpointSidecar> = None;
        for ent in std::fs::read_dir(&cp_dir).ok()?.flatten() {
            let p = ent.path();
            if p.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            if let Ok(cp) = std::fs::read(&p).map_err(|_| ()).and_then(|b| {
                serde_json::from_slice::<CheckpointSidecar>(&b).map_err(|_| ())
            }) {
                if best.as_ref().map(|b| cp.count > b.count).unwrap_or(true) {
                    best = Some(cp);
                }
            }
        }
        best
    }

    /// The current head (genesis if empty), without appending.
    pub fn head(&self) -> Result<LedgerHead, AppendError> {
        let _guard = self.inner.lock().unwrap();
        let h = self.read_head_locked()?;
        Ok(LedgerHead { seq: h.seq, hash: h.head_hash })
    }

    fn read_all_entries(&self) -> Vec<LedgerEntry> {
        std::fs::read_to_string(&self.paths.ledger)
            .ok()
            .map(|d| {
                d.lines()
                    .filter(|l| !l.trim().is_empty())
                    .filter_map(|l| serde_json::from_str(l).ok())
                    .collect()
            })
            .unwrap_or_default()
    }

    fn all_sidecars(&self) -> Vec<CheckpointSidecar> {
        let cp_dir = self.paths.dir.join("checkpoints");
        let mut out = Vec::new();
        if let Ok(rd) = std::fs::read_dir(&cp_dir) {
            for ent in rd.flatten() {
                let p = ent.path();
                if p.extension().and_then(|e| e.to_str()) != Some("json") {
                    continue;
                }
                if let Ok(b) = std::fs::read(&p) {
                    if let Ok(cp) = serde_json::from_slice::<CheckpointSidecar>(&b) {
                        out.push(cp);
                    }
                }
            }
        }
        out.sort_by_key(|c| c.count);
        out
    }

    /// Write a self-contained, offline-verifiable export bundle (manifest + verify report +
    /// all entries + all signed checkpoints) to `dest_file`. Returns the written path.
    pub fn export(
        &self,
        dest_file: &Path,
        app_version: &str,
        exported_at_unix_ms: i64,
    ) -> Result<PathBuf, String> {
        let _guard = self.inner.lock().unwrap();
        let report = self.verify_chain_locked();
        let entries = self.read_all_entries();
        let checkpoints = self.all_sidecars();
        let ledger_id = self
            .signer
            .as_ref()
            .map(|s| s.key_id())
            .unwrap_or_else(|| "unsigned".to_string());
        let manifest = ExportManifest {
            schema_version: SCHEMA_VERSION,
            ledger_id,
            from_seq: report.first_seq,
            to_seq: report.last_seq,
            count: report.count,
            head_hash: report.head_hash.clone(),
            checkpoint_seq: report.checkpoint_seq,
            checkpoint_head_hash: report.checkpoint_head_hash.clone(),
            exported_at_unix_ms,
            app_version: app_version.to_string(),
        };
        let bundle = ExportBundle { manifest, verify_report: report, entries, checkpoints };
        if let Some(parent) = dest_file.parent() {
            std::fs::create_dir_all(parent).map_err(|e| format!("create export dir: {e}"))?;
        }
        let bytes = serde_json::to_vec_pretty(&bundle).map_err(|e| e.to_string())?;
        let tmp = dest_file.with_extension("json.tmp");
        {
            let mut f = File::create(&tmp).map_err(|e| format!("write export: {e}"))?;
            f.write_all(&bytes).map_err(|e| format!("write export: {e}"))?;
            let _ = f.sync_all();
        }
        std::fs::rename(&tmp, dest_file).map_err(|e| format!("commit export: {e}"))?;
        Ok(dest_file.to_path_buf())
    }

    /// The most recent `limit` entries (newest last), parsing-tolerant of a truncated tail.
    pub fn tail(&self, limit: usize) -> Vec<LedgerEntry> {
        let _guard = self.inner.lock().unwrap();
        let data = match std::fs::read_to_string(&self.paths.ledger) {
            Ok(d) => d,
            Err(_) => return Vec::new(),
        };
        let mut entries: Vec<LedgerEntry> = data
            .lines()
            .filter(|l| !l.trim().is_empty())
            .filter_map(|l| serde_json::from_str(l).ok())
            .collect();
        if entries.len() > limit {
            entries.drain(0..entries.len() - limit);
        }
        entries
    }
}

// ---------------- process-wide singleton + broker sink (S5-b) ----------------

/// The audit ledger directory: `<installer root>/audit` (HOME-redirectable in tests).
pub fn audit_dir() -> Result<PathBuf, String> {
    Ok(crate::even_agents::installer::root()?.join("audit"))
}

static LEDGER: OnceLock<Option<Ledger>> = OnceLock::new();

/// The process-wide ledger. `None` if the audit directory cannot be opened — callers on
/// security-critical paths MUST treat `None` as fail-closed (withhold the secret).
pub fn ledger() -> Option<&'static Ledger> {
    LEDGER
        .get_or_init(|| {
            let dir = audit_dir().ok()?;
            // Prefer a keychain-backed signer (enables signed checkpoints); fall back to an
            // unsigned ledger if the keychain is unavailable (e.g. headless), still
            // hash-chained + tamper-evident, just without rollback-proof checkpoints.
            match DeviceSigner::load_or_create(&crate::even_agents::secrets::OsKeychain) {
                Ok(s) => Ledger::open_with_signer(dir, Box::new(s)).ok(),
                Err(_) => Ledger::open_at(dir).ok(),
            }
        })
        .as_ref()
}

/// The broker's AuditSink backed by the tamper-evident ledger. `record` is best-effort
/// (denials/errors are logged, never block); `record_required` FAILS CLOSED so no secret
/// is released when the durable append fails or the ledger is unavailable.
pub struct FileLedgerSink;

impl AuditSink for FileLedgerSink {
    fn record(&self, event: AuditEvent) {
        if let Some(l) = ledger() {
            let _ = l.record_secret_event(&event);
        }
    }
    fn record_required(&self, event: AuditEvent) -> Result<(), SecretError> {
        let l = ledger()
            .ok_or_else(|| SecretError::AuditUnavailable("audit ledger unavailable".into()))?;
        l.record_secret_event(&event)
            .map(|_| ())
            .map_err(|e| SecretError::AuditUnavailable(e.to_string()))
    }
}

/// Best-effort lifecycle note via the singleton (install/remove never fail on an audit
/// hiccup; failing the install on audit loss is an S6 refinement).
pub fn note_install_lifecycle(
    action: &str,
    install_id: &str,
    package_id: &str,
    version: &str,
    digest: &str,
    superseded_install_ids: Vec<String>,
    ts_unix: i64,
) {
    if let Some(l) = ledger() {
        let _ = l.record_install_lifecycle(
            action,
            install_id,
            package_id,
            version,
            digest,
            superseded_install_ids,
            ts_unix.saturating_mul(1000),
        );
    }
}

/// Best-effort install-gate decision note via the singleton.
#[allow(clippy::too_many_arguments)]
pub fn note_install_gate(
    package_id: &str,
    version: &str,
    digest: &str,
    install_id: &str,
    decision: LedgerDecision,
    reason: Option<String>,
    declared_risk: Option<String>,
    ts_unix: i64,
) {
    if let Some(l) = ledger() {
        let _ = l.record_policy_decision(
            "install",
            "install_package",
            Some(install_id),
            Some(package_id),
            Some(version),
            Some(digest),
            decision,
            reason,
            declared_risk,
            ts_unix.saturating_mul(1000),
        );
    }
}

/// Best-effort note of an escalation-gate outcome: a packaged agent requested an MCP
/// tool outside its grants and a human decided. `ts_unix_ms` is milliseconds.
pub fn note_runtime_gate(
    install_id: &str,
    tool: &str,
    approved: bool,
    always: bool,
    reason: &str,
    ts_unix_ms: i64,
) {
    if let Some(l) = ledger() {
        let _ = l.record_policy_decision(
            "runtime",
            tool,
            Some(install_id),
            None,
            None,
            None,
            if approved { LedgerDecision::Allowed } else { LedgerDecision::Denied },
            Some(if always { format!("{reason} (always)") } else { reason.to_string() }),
            None,
            ts_unix_ms,
        );
    }
}

/// Best-effort note of an "Always allow" approval persisting a new MCP grant on an
/// install. `ts_unix_ms` is milliseconds.
pub fn note_grant_added(
    install_id: &str,
    package_id: &str,
    version: &str,
    digest: &str,
    tool: &str,
    ts_unix_ms: i64,
) {
    if let Some(l) = ledger() {
        let _ = l.record_policy_decision(
            "runtime",
            "grant_added",
            Some(install_id),
            Some(package_id),
            Some(version),
            Some(digest),
            LedgerDecision::Allowed,
            Some(format!("user granted {tool} via Always allow")),
            None,
            ts_unix_ms,
        );
    }
}

/// Best-effort note of a dispatcher scope decision made at Even's MCP boundary
/// (the even-connect runtime enforcing resource_targets / blocked crossings).
/// `target` is `<service>:<operation>`; `reason` names what matched or why it
/// was refused, including the taint source for a blocked crossing.
pub fn note_scope_decision(
    install_id: &str,
    package_id: &str,
    version: &str,
    digest: &str,
    target: &str,
    allowed: bool,
    reason: Option<String>,
    ts_unix_ms: i64,
) {
    if let Some(l) = ledger() {
        let _ = l.record_policy_decision(
            "mcp_scope",
            target,
            Some(install_id),
            Some(package_id),
            Some(version),
            Some(digest),
            if allowed { LedgerDecision::Allowed } else { LedgerDecision::Denied },
            reason,
            None,
            ts_unix_ms,
        );
    }
}

/// Best-effort note of a user flipping an install's auto mode (permission bypass)
/// in the agent's Settings tab.
pub fn note_auto_mode(
    install_id: &str,
    package_id: &str,
    version: &str,
    digest: &str,
    enabled: bool,
    ts_unix: i64,
) {
    if let Some(l) = ledger() {
        let _ = l.record_policy_decision(
            "runtime",
            if enabled { "auto_mode_enabled" } else { "auto_mode_disabled" },
            Some(install_id),
            Some(package_id),
            Some(version),
            Some(digest),
            LedgerDecision::Allowed,
            Some("user toggled auto mode in agent settings".to_string()),
            None,
            ts_unix.saturating_mul(1000),
        );
    }
}

/// Best-effort note of the user turning bypass mode (agents run every action
/// without asking) on or off. `ts_unix_ms` is milliseconds.
pub fn note_bypass_toggle(enabled: bool, ts_unix_ms: i64) {
    if let Some(l) = ledger() {
        let _ = l.record_policy_decision(
            "bypass",
            if enabled { "bypass_mode_enabled" } else { "bypass_mode_disabled" },
            None,
            None,
            None,
            None,
            LedgerDecision::Allowed,
            Some("user toggled bypass mode".to_string()),
            None,
            ts_unix_ms,
        );
    }
}

/// Best-effort note of a gate auto-approved because bypass mode was on: no
/// human saw it, so the ledger is the only record. Names the run, the agent,
/// the gate kind and what ran. `ts_unix_ms` is milliseconds.
#[allow(clippy::too_many_arguments)]
pub fn note_bypass_gate(
    gate_id: &str,
    run_id: &str,
    identity: &str,
    tool: &str,
    kind: &str,
    command: &str,
    cwd: &str,
    ts_unix_ms: i64,
) {
    if let Some(l) = ledger() {
        let install = run_id.strip_prefix("chat:");
        let cmd: String = command.chars().take(600).collect();
        let _ = l.record_policy_decision(
            "bypass",
            tool,
            install,
            None,
            None,
            None,
            LedgerDecision::Allowed,
            Some(format!(
                "auto-approved under bypass mode: gate={gate_id} kind={kind} run={run_id} agent={identity} cwd={cwd} command={cmd}"
            )),
            None,
            ts_unix_ms,
        );
    }
}

/// Best-effort agent-run lifecycle note via the singleton (a launch never fails on an
/// audit hiccup). `ts_unix_ms` is already in milliseconds (agent_run.rs timestamps).
pub fn note_agent_run(
    action: &str,
    run_id: &str,
    agent_id: Option<&str>,
    folder: Option<&str>,
    status: Option<&str>,
    ts_unix_ms: i64,
) {
    if let Some(l) = ledger() {
        let _ = l.record_agent_run(action, run_id, agent_id, folder, status, ts_unix_ms);
    }
}

/// Best-effort remote-approval note via the singleton (a gate decision never
/// fails on an audit hiccup). Timestamps are already in milliseconds.
#[allow(clippy::too_many_arguments)]
pub fn note_remote_approval(
    gate_id: &str,
    request_id: &str,
    tool: &str,
    device_label: &str,
    approved: bool,
    requested_at_ms: i64,
    decided_at_ms: i64,
) {
    if let Some(l) = ledger() {
        let _ = l.record_remote_approval(
            gate_id,
            request_id,
            tool,
            device_label,
            approved,
            requested_at_ms,
            decided_at_ms,
        );
    }
}

/// Best-effort remote-prompt note via the singleton.
#[allow(clippy::too_many_arguments)]
pub fn note_remote_prompt(
    run_id: &str,
    agent_id: &str,
    device_label: &str,
    chars: u64,
    allowed: bool,
    sent_at_ms: i64,
    injected_at_ms: i64,
) {
    if let Some(l) = ledger() {
        let _ = l.record_remote_prompt(
            run_id,
            agent_id,
            device_label,
            chars,
            allowed,
            sent_at_ms,
            injected_at_ms,
        );
    }
}

/// Best-effort remote-kill note via the singleton.
pub fn note_remote_kill(targets: &[String], device_label: &str, sent_at_ms: i64) {
    if let Some(l) = ledger() {
        let _ = l.record_remote_kill(targets, device_label, sent_at_ms);
    }
}

/// Best-effort remote-launch note via the singleton.
pub fn note_remote_launch(
    agent_id: &str,
    folder: &str,
    device_label: &str,
    chars: u64,
    allowed: bool,
    sent_at_ms: i64,
) {
    if let Some(l) = ledger() {
        let _ = l.record_remote_launch(agent_id, folder, device_label, chars, allowed, sent_at_ms);
    }
}

/// Best-effort remote-chat note via the singleton.
pub fn note_remote_chat(target: &str, device_label: &str, chars: u64, sent_at_ms: i64) {
    if let Some(l) = ledger() {
        let _ = l.record_remote_chat(target, device_label, chars, sent_at_ms);
    }
}

/// Plain (action, subject, outcome) triple for a ledger entry, shared by the bridge's
/// read route and any external viewer. Entries never hold secret values, so neither
/// can the summary.
pub fn entry_summary(e: &LedgerEntry) -> (String, String, String) {
    let outcome = match e.decision {
        Some(LedgerDecision::Allowed) => "allowed",
        Some(LedgerDecision::Denied) => "denied",
        Some(LedgerDecision::NeedsApproval) => "needs_approval",
        Some(LedgerDecision::Error) => "error",
        None => "ok",
    }
    .to_string();
    let (action, subject) = match &e.kind {
        EntryKind::SecretOp { action, secret_ref, .. } => {
            let verb = match action.as_str() {
                "store" => "set",
                "resolve" | "materialize" => "get",
                other => other,
            };
            (format!("secret:{verb}"), secret_ref.clone())
        }
        EntryKind::PolicyDecision { policy_area, requested_action, requested_resource, .. } => {
            let act = if e.decision == Some(LedgerDecision::Denied) {
                "policy:deny".to_string()
            } else {
                "policy:decision".to_string()
            };
            let mut subject = format!("{policy_area}/{requested_action}");
            if let Some(r) = requested_resource {
                subject = format!("{subject} {r}");
            }
            if let Some(p) = &e.package_id {
                subject = format!("{subject} ({p})");
            }
            (act, subject)
        }
        EntryKind::InstallLifecycle { action, .. } => {
            let verb = match action.as_str() {
                "remove" => "uninstall",
                other => other,
            };
            let pkg = e.package_id.clone().unwrap_or_default();
            let subject = match &e.package_version {
                Some(v) if !v.is_empty() => format!("{pkg}@{v}"),
                _ => pkg,
            };
            (format!("package:{verb}"), subject)
        }
        EntryKind::McpLaunch { server_id, .. } => ("mcp:launch".to_string(), server_id.clone()),
        EntryKind::AgentRun { action, run_id, agent_id, folder, status } => {
            let subject = if action == "run_end" {
                match status {
                    Some(s) => format!("{run_id} ({s})"),
                    None => run_id.clone(),
                }
            } else {
                let a = agent_id.as_deref().unwrap_or(run_id);
                match folder {
                    Some(f) => format!("{a} in {f}"),
                    None => a.to_string(),
                }
            };
            (format!("agent:{action}"), subject)
        }
        EntryKind::RemoteApproval { gate_id, tool, device_label, .. } => (
            "gate:remote".to_string(),
            format!("{tool} {gate_id} via {device_label}"),
        ),
        EntryKind::RemotePrompt { run_id, device_label, chars, .. } => (
            "agent:remote_prompt".to_string(),
            format!("{chars} chars to {run_id} via {device_label}"),
        ),
        EntryKind::RemoteKill { targets, device_label, .. } => (
            "agent:remote_kill".to_string(),
            format!("{} via {device_label}", targets.join(", ")),
        ),
        EntryKind::RemoteLaunch { agent_id, folder, device_label, .. } => (
            "agent:remote_launch".to_string(),
            format!("{agent_id} in {folder} via {device_label}"),
        ),
        EntryKind::RemoteChat { target, device_label, chars, .. } => (
            "agent:remote_chat".to_string(),
            format!("{chars} chars to {target} via {device_label}"),
        ),
        EntryKind::Checkpoint { count, .. } => ("ledger:checkpoint".to_string(), format!("count {count}")),
        EntryKind::MemoryRead { mode, rows } => (
            "memory:read".to_string(),
            format!("{mode} ({rows} rows)"),
        ),
        EntryKind::VaultOp { action, item, site, amount, .. } => {
            let mut subject = item.clone();
            if let Some(a) = amount {
                subject = format!("{subject} {a}");
            }
            if let Some(s) = site {
                subject = format!("{subject} on {s}");
            }
            (format!("vault:{action}"), subject)
        }
        EntryKind::Unknown => (
            "entry".to_string(),
            "recorded by a newer version of Even".to_string(),
        ),
    };
    (action, subject, outcome)
}

// ---------------- SIEM forwarder (GAP-7) ----------------
//
// Best-effort export of each appended ledger entry to an external SIEM. The local
// hash-chained ledger remains the system of record; forwarding never blocks or fails the
// append (it runs on a detached thread and swallows errors). Config lives next to the
// ledger at <audit dir>/siem.json.

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
pub struct SiemConfig {
    /// "off" | "syslog_udp" | "https_ndjson"
    #[serde(default)]
    pub mode: String,
    /// "host:port" for syslog_udp, "https://collector/..." for https_ndjson.
    #[serde(default)]
    pub endpoint: String,
    /// Optional bearer token for https_ndjson.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub token: Option<String>,
}

/// Whether this config should actually forward (non-empty mode + endpoint).
fn siem_active(cfg: &SiemConfig) -> bool {
    !matches!(cfg.mode.as_str(), "" | "off") && !cfg.endpoint.trim().is_empty()
}

/// RFC 5424-ish syslog frame carrying the JSON entry (facility/severity 134 = local0.info).
fn syslog_frame(json_line: &str) -> String {
    format!("<134>1 - even-agents - - - {json_line}")
}

fn load_siem_config(audit_dir: &Path) -> Option<SiemConfig> {
    let b = std::fs::read(audit_dir.join("siem.json")).ok()?;
    let cfg: SiemConfig = serde_json::from_slice(&b).ok()?;
    siem_active(&cfg).then_some(cfg)
}

/// Forward one entry to the configured SIEM sink (detached, best-effort).
fn forward_to_siem(audit_dir: &Path, json_line: &str) {
    let Some(cfg) = load_siem_config(audit_dir) else { return };
    let line = json_line.to_string();
    std::thread::spawn(move || match cfg.mode.as_str() {
        "syslog_udp" => {
            if let Ok(sock) = std::net::UdpSocket::bind("0.0.0.0:0") {
                let _ = sock.send_to(syslog_frame(&line).as_bytes(), &cfg.endpoint);
            }
        }
        "https_ndjson" => {
            let mut req = ureq::post(&cfg.endpoint)
                .timeout(std::time::Duration::from_secs(5))
                .set("content-type", "application/x-ndjson");
            if let Some(t) = &cfg.token {
                req = req.set("authorization", &format!("Bearer {t}"));
            }
            let _ = req.send_string(&format!("{line}\n"));
        }
        _ => {}
    });
}

// ---------------- Tauri commands (S5-c2) ----------------

fn ledger_or_err() -> Result<&'static Ledger, String> {
    ledger().ok_or_else(|| "audit ledger unavailable".to_string())
}

/// Configure (or disable) SIEM forwarding of the audit ledger.
#[tauri::command]
pub fn even_agent_audit_siem_config(
    mode: String,
    endpoint: String,
    token: Option<String>,
) -> Result<(), String> {
    let dir = audit_dir()?;
    std::fs::create_dir_all(&dir).map_err(|e| format!("create audit dir: {e}"))?;
    let cfg = SiemConfig { mode, endpoint, token };
    let bytes = serde_json::to_vec_pretty(&cfg).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("siem.json"), bytes).map_err(|e| format!("write siem config: {e}"))?;
    Ok(())
}

/// Walk the chain + validate the latest signed checkpoint.
#[tauri::command(async)]
pub fn even_agent_audit_verify() -> Result<VerifyReport, String> {
    Ok(ledger_or_err()?.verify_chain())
}

/// The most recent ledger entries (capped) for a read-only viewer.
#[tauri::command(async)]
pub fn even_agent_audit_tail(limit: usize) -> Result<Vec<LedgerEntry>, String> {
    Ok(ledger_or_err()?.tail(limit.clamp(1, 5000)))
}

/// The current head (seq + hash).
#[tauri::command(async)]
pub fn even_agent_audit_get_head() -> Result<LedgerHead, String> {
    ledger_or_err()?.head().map_err(|e| e.to_string())
}

/// Sign a checkpoint over the current head (requires the keychain device key).
#[tauri::command(async)]
pub fn even_agent_audit_checkpoint(now_unix: i64) -> Result<LedgerHead, String> {
    ledger_or_err()?
        .checkpoint(now_unix.saturating_mul(1000))
        .map_err(|e| e.to_string())
}

/// Write a self-contained export bundle; returns the file path. Defaults to
/// `<audit dir>/exports/` when no destination directory is given.
#[tauri::command(async)]
pub fn even_agent_audit_export(dest_dir: Option<String>, now_unix: i64) -> Result<String, String> {
    let l = ledger_or_err()?;
    let dir = match dest_dir {
        Some(d) if !d.trim().is_empty() => PathBuf::from(d),
        _ => audit_dir()?.join("exports"),
    };
    let dest = dir.join(format!("even-audit-export-{now_unix}.json"));
    let p = l.export(&dest, env!("CARGO_PKG_VERSION"), now_unix.saturating_mul(1000))?;
    Ok(p.to_string_lossy().into_owned())
}

/// Best-effort org/approval-trail note (org policy load/reject, catalog decision, approval
/// request/grant) via the singleton.
pub fn note_org_event(area: &str, decision: LedgerDecision, reason: Option<String>, ts_unix: i64) {
    if let Some(l) = ledger() {
        let _ = l.record_policy_decision(
            area,
            "org_policy",
            None,
            None,
            None,
            None,
            decision,
            reason,
            None,
            ts_unix.saturating_mul(1000),
        );
    }
}

/// Best-effort Assistant Vault note (src/vault). `actor` is who acted (the
/// assistant, an agent run, or "user" for changes made in the Vault screen).
#[allow(clippy::too_many_arguments)]
pub fn note_vault(
    actor: &str,
    action: &str,
    item: &str,
    site: Option<&str>,
    amount: Option<&str>,
    detail: Option<&str>,
    decision: LedgerDecision,
    ts_unix_ms: i64,
) {
    if let Some(l) = ledger() {
        let mut d = LedgerDraft::new(
            LedgerComponent::Broker,
            actor.to_string(),
            ts_unix_ms,
            EntryKind::VaultOp {
                action: action.to_string(),
                item: item.to_string(),
                site: site.map(String::from),
                amount: amount.map(String::from),
                detail: detail.map(String::from),
            },
        );
        d.decision = Some(decision);
        let _ = l.append(d);
    }
}

/// Best-effort note of a gated Even Memory read (WP8b / C5), appended by the
/// bridge `/memory/*` routes on every ALLOWED read. Records the agent (install
/// id + package identity), the query mode, and the number of rows returned —
/// never the fact/episode contents and never the query text. Best-effort like
/// `note_org_event`: an audit hiccup must never fail the read itself.
pub fn note_memory_read(
    install_id: &str,
    package_id: &str,
    version: &str,
    digest: &str,
    mode: &str,
    rows: u64,
    ts_unix_ms: i64,
) {
    if let Some(l) = ledger() {
        let mut d = LedgerDraft::new(
            LedgerComponent::AgentRun,
            format!("agent:{install_id}"),
            ts_unix_ms,
            EntryKind::MemoryRead { mode: mode.to_string(), rows },
        );
        d.install_id = Some(install_id.to_string());
        d.package_id = Some(package_id.to_string());
        d.package_version = Some(version.to_string());
        d.package_digest = Some(digest.to_string());
        d.decision = Some(LedgerDecision::Allowed);
        let _ = l.append(d);
    }
}

/// A memory read that was REFUSED. Denials are the interesting half of the
/// trail: an agent probing install ids or hammering un-granted modes would
/// otherwise leave no trace at all.
#[allow(clippy::too_many_arguments)]
pub fn note_memory_denied(
    install_id: &str,
    package_id: &str,
    version: &str,
    digest: &str,
    mode: &str,
    ts_unix_ms: i64,
) {
    if let Some(l) = ledger() {
        let mut d = LedgerDraft::new(
            LedgerComponent::AgentRun,
            format!("agent:{install_id}"),
            ts_unix_ms,
            EntryKind::MemoryRead { mode: mode.to_string(), rows: 0 },
        );
        d.install_id = Some(install_id.to_string());
        d.package_id = Some(package_id.to_string());
        d.package_version = Some(version.to_string());
        d.package_digest = Some(digest.to_string());
        d.decision = Some(LedgerDecision::Denied);
        let _ = l.append(d);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmpdir(tag: &str) -> PathBuf {
        let mut p = std::env::temp_dir();
        let pid = std::process::id();
        p.push(format!("even-ledger-test-{tag}-{pid}"));
        let _ = std::fs::remove_dir_all(&p);
        p
    }

    fn draft(ts: i64, n: u32) -> LedgerDraft {
        LedgerDraft::new(
            LedgerComponent::Broker,
            "agent",
            ts,
            EntryKind::SecretOp {
                action: "resolve".into(),
                secret_ref: format!("even-secret://local-keychain/s{n}"),
                consumer: Some("c".into()),
                purpose: "mcp_launch".into(),
            },
        )
    }

    #[test]
    fn appends_chain_and_verifies() {
        let dir = tmpdir("chain");
        let led = Ledger::open_at(&dir).unwrap();
        let h1 = led.append(draft(1000, 1)).unwrap();
        let h2 = led.append(draft(1001, 2)).unwrap();
        let h3 = led.append(draft(1002, 3)).unwrap();
        assert_eq!((h1.seq, h2.seq, h3.seq), (1, 2, 3));
        let r = led.verify_chain();
        assert!(r.ok, "chain should verify: {r:?}");
        assert_eq!(r.count, 3);
        assert_eq!(r.last_seq, Some(3));
        assert_eq!(r.head_hash.as_deref(), Some(h3.hash.as_str()));
        assert!(!r.truncated_tail);
        // head survives reopen (head.json + reconcile)
        let led2 = Ledger::open_at(&dir).unwrap();
        let h4 = led2.append(draft(1003, 4)).unwrap();
        assert_eq!(h4.seq, 4);
        assert!(led2.verify_chain().ok);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn detects_in_place_tampering() {
        let dir = tmpdir("tamper");
        let led = Ledger::open_at(&dir).unwrap();
        for i in 1..=4u32 {
            led.append(draft(1000 + i as i64, i)).unwrap();
        }
        // Mutate the 2nd entry's payload in place (keep it valid JSON, stale hash).
        let path = dir.join("ledger.jsonl");
        let data = std::fs::read_to_string(&path).unwrap();
        let mut lines: Vec<String> = data.lines().map(|s| s.to_string()).collect();
        lines[1] = lines[1].replace("mcp_launch", "exfiltrate");
        std::fs::write(&path, lines.join("\n") + "\n").unwrap();
        let r = led.verify_chain();
        assert!(!r.ok);
        assert_eq!(r.first_broken_seq, Some(2), "report: {r:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn truncated_final_line_is_recoverable_not_tampering() {
        let dir = tmpdir("trunc");
        let led = Ledger::open_at(&dir).unwrap();
        led.append(draft(1000, 1)).unwrap();
        led.append(draft(1001, 2)).unwrap();
        // Simulate a crash mid-write: append a partial, unterminated JSON line.
        let path = dir.join("ledger.jsonl");
        let mut f = OpenOptions::new().append(true).open(&path).unwrap();
        f.write_all(b"{\"schema_version\":1,\"seq\":3,\"prev_h").unwrap();
        f.flush().unwrap();
        let r = led.verify_chain();
        assert!(r.ok, "valid prefix should still verify: {r:?}");
        assert!(r.truncated_tail);
        assert_eq!(r.count, 2);
        assert_eq!(r.first_broken_seq, None);
        // The ledger can still append on top of the recovered head.
        let h = led.append(draft(1002, 3)).unwrap();
        assert_eq!(h.seq, 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn tail_returns_recent_entries() {
        let dir = tmpdir("tail");
        let led = Ledger::open_at(&dir).unwrap();
        for i in 1..=5u32 {
            led.append(draft(1000 + i as i64, i)).unwrap();
        }
        let t = led.tail(2);
        assert_eq!(t.len(), 2);
        assert_eq!(t[0].seq, 4);
        assert_eq!(t[1].seq, 5);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn record_secret_event_maps_and_chains() {
        use crate::even_agents::secrets::{AuditAction, AuditDecision, AuditEvent};
        let dir = tmpdir("secretop");
        let led = Ledger::open_at(&dir).unwrap();
        led.record_secret_event(&AuditEvent {
            ts_unix: 1700,
            actor: "agent".into(),
            package: "acme/x".into(),
            workspace: "install-1".into(),
            secret_ref: "even-secret://local-keychain/tok".into(),
            consumer: Some("c".into()),
            purpose: "mcp_launch".into(),
            action: AuditAction::Materialize,
            decision: AuditDecision::Allowed,
        })
        .unwrap();
        let r = led.verify_chain();
        assert!(r.ok && r.count == 1, "{r:?}");
        let t = led.tail(1);
        assert_eq!(t[0].install_id.as_deref(), Some("install-1"));
        assert_eq!(t[0].decision, Some(LedgerDecision::Allowed));
        assert!(matches!(&t[0].kind, EntryKind::SecretOp { secret_ref, action, .. }
            if secret_ref.contains("tok") && action == "materialize"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn install_and_policy_entries_map_and_chain() {
        let dir = tmpdir("lifecycle");
        let led = Ledger::open_at(&dir).unwrap();
        led.record_policy_decision(
            "install", "install_package", Some("i1"), Some("acme/x"), Some("1.0.0"),
            Some("sha256:aa"), LedgerDecision::Denied, Some("risk too high".into()),
            Some("critical".into()), 1000,
        )
        .unwrap();
        led.record_install_lifecycle("install", "i1", "acme/x", "1.0.0", "sha256:aa", vec![], 2000).unwrap();
        led.record_install_lifecycle("supersede", "i0", "acme/x", "0.9.0", "sha256:bb", vec!["i1".into()], 3000)
            .unwrap();
        let r = led.verify_chain();
        assert!(r.ok && r.count == 3, "{r:?}");
        let t = led.tail(3);
        assert!(matches!(&t[0].kind, EntryKind::PolicyDecision { policy_area, .. } if policy_area == "install"));
        assert_eq!(t[0].decision, Some(LedgerDecision::Denied));
        assert!(matches!(&t[1].kind, EntryKind::InstallLifecycle { action, .. } if action == "install"));
        assert!(matches!(&t[2].kind,
            EntryKind::InstallLifecycle { action, superseded_install_ids }
            if action == "supersede" && superseded_install_ids == &vec!["i1".to_string()]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn signed_ledger(dir: &PathBuf) -> Ledger {
        Ledger::open_with_signer(dir, Box::new(DeviceSigner::from_seed([7u8; 32]))).unwrap()
    }

    #[test]
    fn checkpoint_signs_and_verifies() {
        let dir = tmpdir("cpverify");
        let led = signed_ledger(&dir);
        led.append(draft(1000, 1)).unwrap();
        led.append(draft(1001, 2)).unwrap();
        let cp = led.checkpoint(1002).unwrap();
        assert_eq!(cp.seq, 3); // checkpoint is the 3rd entry, attesting count=2
        let r = led.verify_chain();
        assert!(r.ok, "{r:?}");
        assert_eq!(r.checkpoint_ok, Some(true));
        assert_eq!(r.checkpoint_seq, Some(2));
        assert!(!r.rollback_suspected);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn verify_and_tail_tolerate_entries_from_newer_builds() {
        let dir = tmpdir("futurekind");
        let led = signed_ledger(&dir);
        led.append(draft(1000, 1)).unwrap();
        // Hand-append an entry as a NEWER build would write it: an unknown kind plus
        // a top-level field this build has never heard of, correctly chained and
        // hashed over the raw value.
        let path = dir.join("ledger.jsonl");
        let last: serde_json::Value =
            serde_json::from_str(&read_last_line(&path).unwrap().unwrap()).unwrap();
        let mut v = serde_json::json!({
            "schema_version": SCHEMA_VERSION,
            "seq": 2,
            "ts_unix_ms": 1001,
            "prev_hash": last.get("entry_hash").unwrap().as_str().unwrap(),
            "entry_hash": "",
            "component": last.get("component").unwrap().clone(),
            "actor": "future-build",
            "novel_top_level_field": "from v99",
            "kind": { "kind": "quantum_attestation", "novelty": 7 }
        });
        let h = compute_value_hash(&v).unwrap();
        v["entry_hash"] = serde_json::json!(h);
        {
            use std::io::Write as _;
            let mut f = OpenOptions::new().append(true).open(&path).unwrap();
            writeln!(f, "{}", serde_json::to_string(&v).unwrap()).unwrap();
        }
        std::fs::write(
            dir.join("head.json"),
            serde_json::to_vec(&HeadFile { seq: 2, head_hash: h }).unwrap(),
        )
        .unwrap();

        // Chain verification is raw-value based -> schema drift never reads as tampering.
        let r = led.verify_chain();
        assert!(r.ok, "schema drift must not read as tampering: {r:?}");
        assert_eq!(r.count, 2);
        // tail() surfaces the row (as Unknown) instead of silently dropping it.
        let rows = led.tail(10);
        assert_eq!(rows.len(), 2, "unknown-kind rows must not vanish from the list");
        assert!(matches!(rows[1].kind, EntryKind::Unknown));
        // Appending on top of the foreign head still chains correctly.
        led.append(draft(1002, 3)).unwrap();
        let r = led.verify_chain();
        assert!(r.ok, "{r:?}");
        assert_eq!(r.count, 3);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn checkpoint_detects_tail_rollback() {
        let dir = tmpdir("cprollback");
        let led = signed_ledger(&dir);
        for i in 1..=4u32 {
            led.append(draft(1000 + i as i64, i)).unwrap();
        }
        led.checkpoint(2000).unwrap(); // attests count=4 (sidecar persists)
        // Attacker truncates the ledger back to 2 entries (drops 3,4 and the checkpoint),
        // rewriting head.json to look consistent. The signed sidecar still claims count=4.
        let path = dir.join("ledger.jsonl");
        let kept: Vec<String> = std::fs::read_to_string(&path)
            .unwrap()
            .lines()
            .take(2)
            .map(|s| s.to_string())
            .collect();
        std::fs::write(&path, kept.join("\n") + "\n").unwrap();
        let e2: LedgerEntry = serde_json::from_str(&read_last_line(&path).unwrap().unwrap()).unwrap();
        std::fs::write(
            dir.join("head.json"),
            serde_json::to_vec(&HeadFile { seq: e2.seq, head_hash: e2.entry_hash }).unwrap(),
        )
        .unwrap();
        let r = led.verify_chain();
        // The (shortened) chain itself still verifies, but the signed checkpoint exposes
        // the rollback.
        assert!(r.ok, "prefix still valid: {r:?}");
        assert_eq!(r.checkpoint_ok, Some(true));
        assert!(r.rollback_suspected, "rollback must be detected: {r:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn checkpoint_signature_tamper_is_caught() {
        let dir = tmpdir("cptamper");
        let led = signed_ledger(&dir);
        led.append(draft(1000, 1)).unwrap();
        led.checkpoint(1001).unwrap();
        // Corrupt the sidecar signature.
        let cp_dir = dir.join("checkpoints");
        let file = std::fs::read_dir(&cp_dir).unwrap().flatten().next().unwrap().path();
        let mut sc: CheckpointSidecar = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        sc.signature = "00".repeat(64);
        std::fs::write(&file, serde_json::to_vec(&sc).unwrap()).unwrap();
        let r = led.verify_chain();
        assert_eq!(r.checkpoint_ok, Some(false), "tampered checkpoint sig must fail: {r:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn export_bundle_is_self_contained() {
        let dir = tmpdir("export");
        let led = signed_ledger(&dir);
        led.append(draft(1000, 1)).unwrap();
        led.append(draft(1001, 2)).unwrap();
        led.checkpoint(1002).unwrap();
        let dest = dir.join("exports").join("bundle.json");
        let out = led.export(&dest, "9.9.9", 1003).unwrap();
        assert!(out.exists());
        let v: serde_json::Value = serde_json::from_slice(&std::fs::read(&out).unwrap()).unwrap();
        assert_eq!(v["manifest"]["count"], 3); // 2 secret ops + 1 checkpoint
        assert_eq!(v["manifest"]["app_version"], "9.9.9");
        assert_eq!(v["verify_report"]["ok"], true);
        assert_eq!(v["verify_report"]["checkpoint_ok"], true);
        assert_eq!(v["entries"].as_array().unwrap().len(), 3);
        assert_eq!(v["checkpoints"].as_array().unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn siem_config_active_and_framing() {
        // off / empty -> inactive
        assert!(!siem_active(&SiemConfig { mode: "off".into(), endpoint: "x:514".into(), token: None }));
        assert!(!siem_active(&SiemConfig { mode: "syslog_udp".into(), endpoint: "  ".into(), token: None }));
        assert!(!siem_active(&SiemConfig::default()));
        // configured -> active
        assert!(siem_active(&SiemConfig { mode: "syslog_udp".into(), endpoint: "siem:514".into(), token: None }));
        assert!(siem_active(&SiemConfig { mode: "https_ndjson".into(), endpoint: "https://c/i".into(), token: Some("t".into()) }));
        // syslog frame carries the JSON + a priority prefix
        let f = syslog_frame("{\"seq\":1}");
        assert!(f.starts_with("<134>1 ") && f.ends_with("{\"seq\":1}"));
        // round-trips through disk loader (hermetic temp dir)
        let dir = tmpdir("siem");
        std::fs::create_dir_all(&dir).unwrap();
        assert!(load_siem_config(&dir).is_none()); // no file
        std::fs::write(
            dir.join("siem.json"),
            serde_json::to_vec(&SiemConfig { mode: "syslog_udp".into(), endpoint: "siem:514".into(), token: None }).unwrap(),
        )
        .unwrap();
        assert!(load_siem_config(&dir).is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn agent_run_entries_map_and_chain() {
        let dir = tmpdir("agentrun");
        let led = Ledger::open_at(&dir).unwrap();
        led.record_agent_run("launch", "run-1", Some("claude"), Some("/repo/x"), None, 1000)
            .unwrap();
        led.record_agent_run("run_end", "run-1", None, None, Some("ended"), 2000).unwrap();
        let r = led.verify_chain();
        assert!(r.ok && r.count == 2, "{r:?}");
        let t = led.tail(2);
        assert_eq!(t[0].component, LedgerComponent::AgentRun);
        assert!(matches!(&t[0].kind, EntryKind::AgentRun { action, agent_id, folder, .. }
            if action == "launch" && agent_id.as_deref() == Some("claude") && folder.as_deref() == Some("/repo/x")));
        assert!(matches!(&t[1].kind, EntryKind::AgentRun { action, status, .. }
            if action == "run_end" && status.as_deref() == Some("ended")));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn remote_approval_entries_map_and_chain() {
        let dir = tmpdir("remoteapproval");
        let led = Ledger::open_at(&dir).unwrap();
        led.record_remote_approval("gate-7", "req-abc", "Bash", "Amos's iPhone", true, 1000, 4000)
            .unwrap();
        led.record_remote_approval("gate-8", "req-def", "Bash", "Amos's iPhone", false, 5000, 6000)
            .unwrap();
        let r = led.verify_chain();
        assert!(r.ok && r.count == 2, "{r:?}");
        let t = led.tail(2);
        assert_eq!(t[0].decision, Some(LedgerDecision::Allowed));
        assert_eq!(t[1].decision, Some(LedgerDecision::Denied));
        assert!(matches!(&t[0].kind, EntryKind::RemoteApproval { gate_id, device_label, requested_at_ms, decided_at_ms, .. }
            if gate_id == "gate-7" && device_label == "Amos's iPhone" && *requested_at_ms == 1000 && *decided_at_ms == 4000));
        let (action, subject, outcome) = entry_summary(&t[1]);
        assert_eq!(action, "gate:remote");
        assert!(subject.contains("gate-8") && subject.contains("Amos's iPhone"));
        assert_eq!(outcome, "denied");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn entry_summary_maps_actions_subjects_outcomes() {
        let dir = tmpdir("summary");
        let led = Ledger::open_at(&dir).unwrap();
        // secret store -> secret:set
        use crate::even_agents::secrets::{AuditAction, AuditDecision, AuditEvent};
        led.record_secret_event(&AuditEvent {
            ts_unix: 1,
            actor: "user".into(),
            package: String::new(),
            workspace: String::new(),
            secret_ref: "even-secret://local-keychain/stripe".into(),
            consumer: None,
            purpose: "store".into(),
            action: AuditAction::Store,
            decision: AuditDecision::Allowed,
        })
        .unwrap();
        led.record_policy_decision(
            "install", "install_package", Some("i1"), Some("acme/x"), Some("1.0.0"),
            Some("sha256:aa"), LedgerDecision::Denied, Some("risk".into()), None, 2,
        )
        .unwrap();
        led.record_install_lifecycle("install", "i1", "acme/x", "1.0.0", "sha256:aa", vec![], 3).unwrap();
        led.record_agent_run("launch", "run-9", Some("claude"), Some("/r"), None, 4000).unwrap();
        let t = led.tail(4);
        let s: Vec<(String, String, String)> = t.iter().map(entry_summary).collect();
        assert_eq!(s[0], ("secret:set".into(), "even-secret://local-keychain/stripe".into(), "allowed".into()));
        assert_eq!(s[1].0, "policy:deny");
        assert_eq!(s[1].2, "denied");
        assert!(s[1].1.contains("install"), "{:?}", s[1]);
        assert_eq!(s[2], ("package:install".into(), "acme/x@1.0.0".into(), "ok".into()));
        assert_eq!(s[3], ("agent:launch".into(), "claude in /r".into(), "ok".into()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn genesis_link_is_enforced() {
        let dir = tmpdir("genesis");
        let led = Ledger::open_at(&dir).unwrap();
        let h1 = led.append(draft(1000, 1)).unwrap();
        // First entry must chain to the genesis hash.
        let line = read_last_line(&dir.join("ledger.jsonl")).unwrap().unwrap();
        let e: LedgerEntry = serde_json::from_str(&line).unwrap();
        assert_eq!(e.prev_hash, genesis_hash());
        assert_eq!(e.entry_hash, h1.hash);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
