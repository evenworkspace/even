//! Encrypted multi-device sync for Even Memory (WP11).
//!
//! Design decision 5: facts are append + invalidate with stable ids and
//! bi-temporal stamps, so syncing the graph is a **set union plus
//! invalidation-wins** reconciliation; episodic logs sync as **per-device
//! append-only streams**, which cannot conflict by construction.
//!
//! ## The one rule
//!
//! **A pull never deletes and never overwrites a local fact's content.** It may
//! insert a fact it has never seen (unless this device has a tombstone for it),
//! and it may move a fact's `t_invalid` EARLIER — from "still valid" to
//! retracted, or from one retraction instant to an earlier one. Nothing else.
//! Every merge below is written so that the worst a hostile or corrupted blob
//! can do is add rows or retract sooner.
//!
//! That is the whole safety argument, and it is why the merge is expressed as
//! `INSERT OR IGNORE` plus narrowly-scoped `UPDATE`s of `t_invalid` /
//! `invalidated_by` that only ever move earlier. There is no code path in this
//! module that issues a `DELETE`, and no `UPDATE` that touches `statement`,
//! `subject`, `predicate`, `object`, `confidence`, `trust_tier` or
//! `t_ingested`. Because retraction is monotone in one direction, two machines
//! trading blobs converge instead of oscillating.
//!
//! ## Crypto
//!
//! The same shape as the settings sync (`src/lib/syncCore.ts`,
//! `docs/settings-sync.md`), reusing the SAME data key so a user sets up one
//! passphrase, not two:
//!
//!   - AES-256-GCM per blob, fresh random 96-bit nonce.
//!   - The blob's logical key (`memory/<device>/<stream>/<seq>`) is the AAD,
//!     prefixed `even-sync:v1:` exactly as `syncCore.encryptEnvelope` does, so a
//!     ciphertext cannot be replayed under another device, stream, or position.
//!   - The DEK is the one the frontend already unwrapped from the passphrase
//!     (PBKDF2-SHA256, 600k iterations) and parked in the OS keychain via
//!     `cloud::cloud_sync_key_store`. It is never derived, stored or logged
//!     here; this module only reads it.
//!
//! The server (`supabase/migrations/20260803120000_memory_sync.sql`) stores
//! ciphertext, ids, sizes and timestamps. It can serve blobs it cannot read.
//!
//! ## At-rest encryption and the wire
//!
//! With WP10 encryption at rest on, `facts.statement` and `episodes.text` are
//! ciphertext under a key that is local to ONE machine and deliberately never
//! synced. So a push decrypts to plaintext and re-seals under the sync DEK, and
//! a pull re-encrypts under the receiving machine's own key per its own
//! `encrypt_at_rest` setting. A row this device cannot decrypt is SKIPPED, never
//! pushed as the "[unreadable: ...]" placeholder: shipping the placeholder would
//! overwrite the other device's good copy of that statement with an apology.
//!
//! ## Transport
//!
//! [`SyncTransport`] is a trait so the merge can be tested end to end without a
//! network. [`SupabaseTransport`] is the real one (PostgREST over `ureq`);
//! tests use an in-memory fake.

use std::collections::BTreeMap;
use std::path::PathBuf;

use base64::Engine;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use zeroize::Zeroizing;

use super::{crypt, db, now_ms, read_setting_json};

/// The graph stream: facts, their sources, entities and edges. Merged by set
/// union + invalidation-wins.
pub(crate) const STREAM_GRAPH: &str = "graph";
/// The episodic stream: one append-only log per device. Insert-only.
pub(crate) const STREAM_EPISODES: &str = "episodes";

/// Matches `syncCore.ts`'s `AAD_PREFIX`, so both engines bind additional data
/// the same way and a future TypeScript reader can open these blobs.
const AAD_PREFIX: &str = "even-sync:v1:";

/// Plaintext bytes per blob before it is sealed. Well under the server's 4 MiB
/// ciphertext ceiling, so a blob can never be rejected for size after the work
/// of gathering and encrypting it.
const BLOB_PLAINTEXT_BUDGET: usize = 512 * 1024;

/// How many blobs one pull consumes per (device, stream). A bound on the work
/// of a single call, not on what eventually syncs: the cursor advances, so the
/// next pull continues where this one stopped.
const PULL_BLOB_LIMIT: usize = 64;

// ---------------------------------------------------------------------------
// device identity
// ---------------------------------------------------------------------------

/// This machine's sync identity: stable for the life of the machine, re-minted
/// if the record turns up on a different host.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct DeviceIdentity {
    pub device_id: String,
    pub created_ms: i64,
    /// An opaque digest of this host (see [`host_fingerprint`]). Empty on
    /// records written before Even bound the id to a host; those are adopted,
    /// not re-minted, so an upgrade does not fork every user's sync.
    #[serde(default)]
    pub host: String,
}

pub(crate) fn device_path() -> PathBuf {
    db::memory_dir().join("device.json")
}

/// A digest of "which physical machine is this", used to notice that
/// `~/.even` has been copied.
///
/// The whole sync model assumes one device id per machine: [`streams`] excludes
/// this device by id, so two machines sharing an id filter each other out and
/// go permanently, silently invisible to one another. `~/.even` gets copied all
/// the time — Migration Assistant, a Time Machine restore, a VM clone, an
/// rsync of a home directory — and a copied `device.json` is exactly that
/// state.
///
/// Inputs, in order of how much they help:
///   - the OS/hardware machine id, which does NOT travel with a copied home
///     directory: `IOPlatformUUID` on macOS, `/etc/machine-id` on Linux,
///     `MachineGuid` on Windows. This is what actually catches a clone.
///   - the hostname, as a fallback when the machine id cannot be read. On its
///     own it is weaker (Migration Assistant often carries the hostname over),
///     so it is a floor, not the mechanism.
///
/// Hashed rather than stored raw: a hostname is usually a person's name, and
/// this buys a fixed-width opaque value for free. Cached, because reading the
/// machine id shells out on macOS and Windows and `device_id` is called on
/// every push, pull and status read.
///
/// SHA-256 truncated to 128 bits. This is a change detector, not a
/// authenticator: nothing trusts it, and the failure mode of a collision is
/// "did not notice a clone", which is where we already were.
fn host_fingerprint() -> String {
    use sha2::{Digest, Sha256};
    static CACHE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    CACHE
        .get_or_init(|| {
            let machine = machine_id().unwrap_or_default();
            let host = sysinfo::System::host_name().unwrap_or_default();
            let mut hasher = Sha256::new();
            hasher.update(b"even-memory-host:v1:");
            hasher.update(machine.trim().as_bytes());
            hasher.update(b"\0");
            hasher.update(host.trim().as_bytes());
            let digest = hasher.finalize();
            digest[..16].iter().map(|b| format!("{b:02x}")).collect()
        })
        .clone()
}

/// The OS's own machine identifier, or `None` where it cannot be read. Best
/// effort by design: [`host_fingerprint`] still has the hostname to fall back
/// on, and a fingerprint that is only a hostname is worse but not broken.
fn machine_id() -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        // `ioreg` is the documented way in; it takes ~20ms and the result is
        // cached for the process.
        let out = std::process::Command::new("/usr/sbin/ioreg")
            .args(["-rd1", "-c", "IOPlatformExpertDevice"])
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&out.stdout);
        let line = text.lines().find(|l| l.contains("IOPlatformUUID"))?;
        let uuid = line.split('"').nth(3)?;
        (!uuid.is_empty()).then(|| uuid.to_string())
    }
    #[cfg(target_os = "linux")]
    {
        for path in ["/etc/machine-id", "/var/lib/dbus/machine-id"] {
            if let Ok(raw) = std::fs::read_to_string(path) {
                let id = raw.trim().to_string();
                if !id.is_empty() {
                    return Some(id);
                }
            }
        }
        None
    }
    #[cfg(target_os = "windows")]
    {
        let out = std::process::Command::new("reg")
            .args([
                "query",
                r"HKLM\SOFTWARE\Microsoft\Cryptography",
                "/v",
                "MachineGuid",
                "/reg:64",
            ])
            .output()
            .ok()?;
        let text = String::from_utf8_lossy(&out.stdout);
        let value = text.lines().find(|l| l.contains("MachineGuid"))?;
        let id = value.split_whitespace().next_back()?;
        (!id.is_empty()).then(|| id.to_string())
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
    {
        None
    }
}

/// A random uuid v4, rendered canonically. The server's `device_id` CHECK
/// constraint expects exactly this shape.
fn mint_uuid() -> Result<String, String> {
    let mut b = [0u8; 16];
    getrandom::getrandom(&mut b).map_err(|e| format!("getrandom: {e}"))?;
    b[6] = (b[6] & 0x0f) | 0x40; // version 4
    b[8] = (b[8] & 0x3f) | 0x80; // variant 1
    let hex: String = b.iter().map(|byte| format!("{byte:02x}")).collect();
    Ok(format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    ))
}

fn valid_device_id(id: &str) -> bool {
    id.len() == 36
        && id.chars().enumerate().all(|(i, c)| match i {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit() && !c.is_ascii_uppercase(),
        })
}

/// This device's id: created on first call, stable for as long as the record
/// stays on the host that minted it, and re-minted if it turns up elsewhere.
///
/// Written with `create_new`, so two processes racing to create it cannot both
/// win: the loser's create fails, it reads the file, and both end up on the
/// same id. A file that exists but does not parse (a crash mid-write) is
/// replaced once rather than blocking sync forever.
///
/// **Re-minting on a host change is the point.** A copied `~/.even` gives two
/// machines one id, and since [`SyncTransport::streams`] excludes this device
/// by id, each one filters the other's blobs out. They would push into the same
/// logical stream, race for seq numbers, and never see a single row of each
/// other's memory — with no error anywhere. Noticing the host changed and
/// taking a fresh id costs one re-pull of this machine's own history (the merge
/// is idempotent, so it changes nothing) and restores two working devices.
pub(crate) fn device_id() -> Result<String, String> {
    let path = device_path();
    let host = host_fingerprint();
    if let Some(parsed) = read_device_file(&path) {
        if parsed.host == host {
            return Ok(parsed.device_id);
        }
        if parsed.host.is_empty() {
            // Written before this build bound the id to a host. Adopt it: an
            // upgrade must not fork every user's sync. A failed rewrite is not
            // fatal, it just means the check runs again next time.
            let adopted = DeviceIdentity { host, ..parsed };
            let _ = write_device_file(&path, &adopted);
            return Ok(adopted.device_id);
        }
        // A different host holding another machine's record.
        let identity = DeviceIdentity { device_id: mint_uuid()?, created_ms: now_ms(), host };
        write_device_file(&path, &identity)?;
        eprintln!(
            "[memory] sync: {} was minted on another host (a copied ~/.even?); \
             taking a fresh device id {} so both machines stay visible to each other",
            parsed.device_id, identity.device_id
        );
        return Ok(identity.device_id);
    }
    let dir = db::memory_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("create {}: {e}", dir.display()))?;
    let identity = DeviceIdentity { device_id: mint_uuid()?, created_ms: now_ms(), host };
    let body = serde_json::to_string_pretty(&identity).map_err(|e| e.to_string())?;
    match std::fs::OpenOptions::new().write(true).create_new(true).open(&path) {
        Ok(mut file) => {
            use std::io::Write;
            file.write_all(body.as_bytes())
                .map_err(|e| format!("write {}: {e}", path.display()))?;
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            // Either another process just won the race, or the existing file is
            // unparseable. Re-read; replace only if it is still unreadable.
            if let Some(parsed) = read_device_file(&path) {
                return Ok(parsed.device_id);
            }
            std::fs::write(&path, &body).map_err(|e| format!("write {}: {e}", path.display()))?;
        }
        Err(e) => return Err(format!("create {}: {e}", path.display())),
    }
    // Read back rather than trusting our own copy, so a race that clobbered the
    // file still leaves every caller agreeing on one id.
    read_device_file(&path)
        .map(|d| d.device_id)
        .ok_or_else(|| format!("could not establish a device id at {}", path.display()))
}

fn read_device_file(path: &std::path::Path) -> Option<DeviceIdentity> {
    let raw = std::fs::read_to_string(path).ok()?;
    let parsed: DeviceIdentity = serde_json::from_str(&raw).ok()?;
    valid_device_id(&parsed.device_id).then_some(parsed)
}

fn write_device_file(path: &std::path::Path, identity: &DeviceIdentity) -> Result<(), String> {
    let body = serde_json::to_string_pretty(identity).map_err(|e| e.to_string())?;
    std::fs::write(path, body).map_err(|e| format!("write {}: {e}", path.display()))
}

// ---------------------------------------------------------------------------
// gates: the user's setting and the fleet's policy
// ---------------------------------------------------------------------------

/// Managed-policy gate. False when an admin set `sync_disabled`, the same flag
/// that stops the settings-sync engine (`docs/managed-policy.md`). Extracted so
/// it is unit-testable without a policy file on disk.
pub(crate) fn sync_policy_gate(policy: &crate::policy::Policy) -> bool {
    !policy.sync_disabled
}

/// The user's own switch (`sync.enabled` in the memory settings table).
/// **Default false**: memory never leaves the machine until it is turned on.
pub(crate) fn sync_enabled(conn: &Connection) -> Result<bool, String> {
    Ok(read_setting_json(conn, "sync.enabled")?
        .and_then(|v| v.as_bool())
        .unwrap_or(false))
}

/// Both gates, in the order the user would expect to hear about them: an admin
/// ban outranks a personal preference. Split from [`gate`] so the combined
/// decision is testable — `policy::get()` is a process-wide `OnceLock` that a
/// test cannot replace.
pub(crate) fn gate_with(policy: &crate::policy::Policy, conn: &Connection) -> Result<(), String> {
    if !sync_policy_gate(policy) {
        return Err("memory sync is disabled by managed policy (sync_disabled)".into());
    }
    if !sync_enabled(conn)? {
        return Err("memory sync is off (turn on sync.enabled in memory settings)".into());
    }
    Ok(())
}

pub(crate) fn gate(conn: &Connection) -> Result<(), String> {
    gate_with(crate::policy::get(), conn)
}

// ---------------------------------------------------------------------------
// the data key
// ---------------------------------------------------------------------------

#[cfg(test)]
fn test_dek_slot() -> &'static std::sync::Mutex<Option<Vec<u8>>> {
    static SLOT: std::sync::OnceLock<std::sync::Mutex<Option<Vec<u8>>>> = std::sync::OnceLock::new();
    SLOT.get_or_init(|| std::sync::Mutex::new(None))
}

/// Install a data key for the test suite. The real OS keychain is never touched
/// under `cfg(test)` (a dev machine may hold a REAL sync key), mirroring
/// `crypt::install_test_key`.
#[cfg(test)]
pub(crate) fn install_test_dek(bytes: [u8; 32]) {
    *test_dek_slot().lock().unwrap_or_else(|e| e.into_inner()) = Some(bytes.to_vec());
}

#[cfg(test)]
pub(crate) fn clear_test_dek() {
    *test_dek_slot().lock().unwrap_or_else(|e| e.into_inner()) = None;
}

/// The unwrapped settings-sync DEK for `user_id`, from the OS keychain.
///
/// This module never derives a key and never asks for a passphrase: the
/// frontend already did that (`syncCore.unlockKeyring`) and cached the result
/// via `cloud::cloud_sync_key_store`. No key cached means sync is locked on this
/// machine, which is a clear error rather than a silent no-op.
pub(crate) fn sync_dek(user_id: &str) -> Result<Zeroizing<Vec<u8>>, String> {
    #[cfg(test)]
    {
        let _ = user_id;
        return test_dek_slot()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
            .map(Zeroizing::new)
            .ok_or_else(|| "no sync key in the test slot".to_string());
    }
    #[cfg(not(test))]
    {
        let b64 = crate::cloud::cloud_sync_key_load(user_id.to_string())?.ok_or(
            "sync is locked on this device: enter the sync passphrase in Settings first",
        )?;
        let key = Zeroizing::new(b64_decode(&b64)?);
        if key.len() != 32 {
            return Err("the cached sync key has the wrong length".into());
        }
        Ok(key)
    }
}

// ---------------------------------------------------------------------------
// envelope encryption (the syncCore shape, in Rust)
// ---------------------------------------------------------------------------

fn b64(data: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(data)
}

fn b64_decode(s: &str) -> Result<Vec<u8>, String> {
    base64::engine::general_purpose::STANDARD.decode(s).map_err(|e| e.to_string())
}

/// The logical key of one blob. It names the blob's exact position, and it is
/// the AAD, so a blob cannot be moved to another device, stream or sequence
/// number without the decryption failing.
pub(crate) fn logical_key(device_id: &str, stream: &str, seq: i64) -> String {
    format!("memory/{device_id}/{stream}/{seq}")
}

/// `{ciphertext, nonce}`, both base64 — the same two fields
/// `syncCore.encryptEnvelope` returns and the same two columns the server has.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct SyncEnvelope {
    pub ciphertext: String,
    pub nonce: String,
}

/// FAILS rather than fall back to any derived nonce: nonce reuse under a
/// long-lived key breaks AES-GCM outright (same reasoning as `crypt`).
pub(crate) fn seal(dek: &[u8], logical_key: &str, plaintext: &str) -> Result<SyncEnvelope, String> {
    use aes_gcm::aead::{Aead, Payload};
    use aes_gcm::{Aes256Gcm, KeyInit, Nonce};

    let mut nonce = [0u8; 12];
    getrandom::getrandom(&mut nonce)
        .map_err(|e| format!("memory sync needs a random nonce and getrandom failed: {e}"))?;
    let aad = format!("{AAD_PREFIX}{logical_key}");
    let cipher = Aes256Gcm::new_from_slice(dek).map_err(|e| format!("sync key unusable: {e}"))?;
    let sealed = cipher
        .encrypt(
            Nonce::from_slice(&nonce),
            Payload { msg: plaintext.as_bytes(), aad: aad.as_bytes() },
        )
        .map_err(|e| format!("sealing '{logical_key}' failed: {e}"))?;
    Ok(SyncEnvelope { ciphertext: b64(&sealed), nonce: b64(&nonce) })
}

/// Open a blob. A wrong key, a tampered payload, or a blob replayed under
/// another logical key all fail here (GCM tag + AAD), before a single row of it
/// reaches the merge.
pub(crate) fn open(dek: &[u8], logical_key: &str, env: &SyncEnvelope) -> Result<String, String> {
    use aes_gcm::aead::{Aead, Payload};
    use aes_gcm::{Aes256Gcm, KeyInit, Nonce};

    let nonce = b64_decode(&env.nonce)?;
    if nonce.len() != 12 {
        return Err("sync blob nonce is not 96 bits".into());
    }
    let sealed = b64_decode(&env.ciphertext)?;
    let aad = format!("{AAD_PREFIX}{logical_key}");
    let cipher = Aes256Gcm::new_from_slice(dek).map_err(|e| e.to_string())?;
    let plain = cipher
        .decrypt(
            Nonce::from_slice(&nonce),
            Payload { msg: &sealed, aad: aad.as_bytes() },
        )
        .map_err(|_| {
            format!("could not open sync blob '{logical_key}' (wrong key or tampered data)")
        })?;
    String::from_utf8(plain).map_err(|_| "sync blob is not UTF-8".into())
}

// ---------------------------------------------------------------------------
// transport
// ---------------------------------------------------------------------------

/// One encrypted blob, exactly as the server row holds it.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct SyncBlob {
    pub device_id: String,
    pub stream: String,
    pub seq: i64,
    pub ciphertext: String,
    pub nonce: String,
    pub row_count: i64,
}

impl SyncBlob {
    fn envelope(&self) -> SyncEnvelope {
        SyncEnvelope { ciphertext: self.ciphertext.clone(), nonce: self.nonce.clone() }
    }
}

/// The blob store, as this module needs it. Injected so push and pull can be
/// tested end to end with no network and no Supabase project.
pub(crate) trait SyncTransport {
    /// The highest seq already published for `(device_id, stream)`; 0 when the
    /// stream is empty. The SERVER is the authority on this, not local state:
    /// a device that lost its local bookkeeping must not reuse a seq and
    /// overwrite a blob other devices have not merged yet.
    fn head(&self, device_id: &str, stream: &str) -> Result<i64, String>;

    /// Publish one blob. Must fail rather than overwrite an existing
    /// `(device, stream, seq)` — the server has no update policy, so it does.
    fn put(&self, blob: &SyncBlob) -> Result<(), String>;

    /// Every `(device_id, stream)` that has blobs, excluding this device.
    fn streams(&self, exclude_device: &str) -> Result<Vec<(String, String)>, String>;

    /// Blobs for one `(device, stream)` with `seq > after`, ascending.
    fn fetch(
        &self,
        device_id: &str,
        stream: &str,
        after: i64,
        limit: usize,
    ) -> Result<Vec<SyncBlob>, String>;

    /// Delete every blob this user has, on every device, and report how many
    /// went. Backs "forget everything": clearing the local graph while a full
    /// encrypted copy sits on the server, openable by a DEK this machine still
    /// holds, is not forgetting anything.
    ///
    /// Returns an error rather than a count when the server cannot be reached,
    /// so the caller can say so instead of claiming a wipe it did not perform.
    fn wipe_all(&self) -> Result<u64, String>;
}

/// Where a real transport talks to. Supplied by the caller (the signed-in
/// frontend holds the session), never read from disk here.
#[derive(Clone, Debug, Deserialize)]
pub struct SyncEndpoint {
    /// e.g. `https://<ref>.supabase.co`
    pub url: String,
    /// The publishable/anon key.
    pub api_key: String,
    /// The signed-in user's access token. RLS keys off it, so a wrong token
    /// reads nothing rather than someone else's rows.
    pub access_token: String,
    /// The signed-in user's id, used to look up the cached DEK.
    pub user_id: String,
}

/// PostgREST over `ureq`, matching the `market.rs` call style.
pub(crate) struct SupabaseTransport {
    endpoint: SyncEndpoint,
}

/// Wall-clock ceiling on any one request.
///
/// `ureq` has no whole-request timeout by default, and the scheduler calls this
/// from a single long-lived thread: one server that accepts a connection and
/// then says nothing would otherwise park background sync forever, with the
/// status still showing whatever the last run said. Generous enough for a 4 MiB
/// blob on a bad connection, finite enough that the loop always comes back.
const HTTP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

impl SupabaseTransport {
    pub(crate) fn new(endpoint: SyncEndpoint) -> Self {
        Self { endpoint }
    }

    fn get(&self, query: &str) -> Result<String, String> {
        let url = format!("{}/rest/v1/memory_sync_blobs?{query}", self.endpoint.url);
        match ureq::get(&url)
            .set("apikey", &self.endpoint.api_key)
            .set("Authorization", &format!("Bearer {}", self.endpoint.access_token))
            .timeout(HTTP_TIMEOUT)
            .call()
        {
            Ok(resp) => resp.into_string().map_err(|e| e.to_string()),
            Err(ureq::Error::Status(code, _)) => Err(format!("memory sync read failed ({code})")),
            Err(e) => Err(format!("memory sync unreachable: {e}")),
        }
    }
}

impl SyncTransport for SupabaseTransport {
    fn head(&self, device_id: &str, stream: &str) -> Result<i64, String> {
        let body = self.get(&format!(
            "select=seq&device_id=eq.{device_id}&stream=eq.{stream}&order=seq.desc&limit=1"
        ))?;
        let rows: Vec<Value> = serde_json::from_str(&body).map_err(|e| e.to_string())?;
        Ok(rows.first().and_then(|r| r["seq"].as_i64()).unwrap_or(0))
    }

    fn put(&self, blob: &SyncBlob) -> Result<(), String> {
        let url = format!("{}/rest/v1/memory_sync_blobs", self.endpoint.url);
        let payload = json!([{
            "user_id": self.endpoint.user_id,
            "device_id": blob.device_id,
            "stream": blob.stream,
            "seq": blob.seq,
            "ciphertext": blob.ciphertext,
            "nonce": blob.nonce,
            "row_count": blob.row_count,
        }]);
        match ureq::post(&url)
            .set("apikey", &self.endpoint.api_key)
            .set("Authorization", &format!("Bearer {}", self.endpoint.access_token))
            .set("Content-Type", "application/json")
            // No `resolution=merge-duplicates`: a seq collision must be an
            // error, never a silent overwrite of someone's unread history.
            .set("Prefer", "return=minimal")
            .timeout(HTTP_TIMEOUT)
            .send_string(&payload.to_string())
        {
            Ok(_) => Ok(()),
            Err(ureq::Error::Status(409, _)) => {
                Err(format!("sync blob {}/{} already exists", blob.stream, blob.seq))
            }
            Err(ureq::Error::Status(code, _)) => Err(format!("memory sync write failed ({code})")),
            Err(e) => Err(format!("memory sync unreachable: {e}")),
        }
    }

    fn streams(&self, exclude_device: &str) -> Result<Vec<(String, String)>, String> {
        // Ids only, no ciphertext: a cheap probe for "who else is out there".
        let body = self.get(&format!(
            "select=device_id,stream&device_id=neq.{exclude_device}&order=device_id,stream"
        ))?;
        let rows: Vec<Value> = serde_json::from_str(&body).map_err(|e| e.to_string())?;
        let mut seen: Vec<(String, String)> = Vec::new();
        for row in rows {
            let pair = (
                row["device_id"].as_str().unwrap_or_default().to_string(),
                row["stream"].as_str().unwrap_or_default().to_string(),
            );
            if !pair.0.is_empty() && !pair.1.is_empty() && !seen.contains(&pair) {
                seen.push(pair);
            }
        }
        Ok(seen)
    }

    fn fetch(
        &self,
        device_id: &str,
        stream: &str,
        after: i64,
        limit: usize,
    ) -> Result<Vec<SyncBlob>, String> {
        let body = self.get(&format!(
            "select=device_id,stream,seq,ciphertext,nonce,row_count&device_id=eq.{device_id}\
             &stream=eq.{stream}&seq=gt.{after}&order=seq.asc&limit={limit}"
        ))?;
        serde_json::from_str(&body).map_err(|e| e.to_string())
    }

    fn wipe_all(&self) -> Result<u64, String> {
        // RLS already scopes this to the caller, but the filter is explicit:
        // PostgREST refuses an unfiltered DELETE, and a delete this broad
        // should say out loud whose rows it is for.
        let url = format!(
            "{}/rest/v1/memory_sync_blobs?user_id=eq.{}",
            self.endpoint.url, self.endpoint.user_id
        );
        match ureq::delete(&url)
            .set("apikey", &self.endpoint.api_key)
            .set("Authorization", &format!("Bearer {}", self.endpoint.access_token))
            .set("Prefer", "return=representation")
            .timeout(HTTP_TIMEOUT)
            .call()
        {
            Ok(resp) => {
                let body = resp.into_string().map_err(|e| e.to_string())?;
                let rows: Vec<Value> = serde_json::from_str(&body).unwrap_or_default();
                Ok(rows.len() as u64)
            }
            Err(ureq::Error::Status(code, _)) => {
                Err(format!("memory sync delete failed ({code})"))
            }
            Err(e) => Err(format!("memory sync unreachable: {e}")),
        }
    }
}

// ---------------------------------------------------------------------------
// cursors (in the memory settings table, so they survive a restart)
// ---------------------------------------------------------------------------

/// `{"<device>/<stream>": last_applied_seq}`. A cursor is a bandwidth
/// optimisation, NOT a correctness mechanism: the merge is idempotent, so a
/// lost cursor costs a re-download and changes nothing in the graph.
fn read_cursors(conn: &Connection) -> Result<BTreeMap<String, i64>, String> {
    let raw = read_setting_json(conn, "sync.cursors")?.unwrap_or(Value::Null);
    let mut out = BTreeMap::new();
    if let Value::Object(map) = raw {
        for (k, v) in map {
            if let Some(n) = v.as_i64() {
                out.insert(k, n);
            }
        }
    }
    Ok(out)
}

fn write_setting(conn: &Connection, key: &str, value: &Value) -> Result<(), String> {
    conn.execute(
        "INSERT INTO settings(key, value) VALUES (?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = excluded.value",
        params![key, value.to_string()],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

fn write_cursors(conn: &Connection, cursors: &BTreeMap<String, i64>) -> Result<(), String> {
    let map: serde_json::Map<String, Value> =
        cursors.iter().map(|(k, v)| (k.clone(), json!(v))).collect();
    write_setting(conn, "sync.cursors", &Value::Object(map))
}

/// The push watermark: the highest `t_ingested` / `t_invalid` / episode `ts`
/// this device has already published.
pub(crate) fn read_watermark(conn: &Connection) -> Result<i64, String> {
    Ok(read_setting_json(conn, "sync.watermark")?.and_then(|v| v.as_i64()).unwrap_or(0))
}

fn write_watermark(conn: &Connection, value: i64) -> Result<(), String> {
    write_setting(conn, "sync.watermark", &json!(value))
}

// ---------------------------------------------------------------------------
// what the last run did (the status the UI reads)
// ---------------------------------------------------------------------------

/// The settings keys holding the last outcome of each half of a sync.
const LAST_PUSH_KEY: &str = "sync.last_push";
const LAST_PULL_KEY: &str = "sync.last_pull";

/// A failure message is a server string, so it is bounded before it is stored:
/// the settings table is not a log, and one pathological error body should not
/// grow a row without limit.
const RUN_ERROR_CAP: usize = 300;

/// The outcome of one push or one pull, persisted so the settings pane can say
/// what actually happened — including after a restart, and including runs the
/// user never watched.
///
/// This exists because the scheduler runs unattended. A background sync that
/// fails every fifteen minutes with nobody looking is exactly the failure this
/// product should not have: the error lands here and the UI shows it.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SyncRun {
    /// When it finished (ms since epoch).
    pub at: i64,
    pub ok: bool,
    /// True when the scheduler started it, false for a "Sync now" the user
    /// pressed. Worth distinguishing: "your last manual sync worked" and
    /// "background sync has been failing for a day" are different stories.
    #[serde(default)]
    pub scheduled: bool,
    /// Blobs published (push) or merged (pull).
    #[serde(default)]
    pub blobs: u64,
    /// Facts sent (push) or newly inserted (pull).
    #[serde(default)]
    pub facts: u64,
    /// Episodes sent (push) or inserted (pull).
    #[serde(default)]
    pub episodes: u64,
    /// There is more waiting: the run hit a row or blob cap and the next one
    /// continues from where it stopped.
    #[serde(default)]
    pub more: bool,
    /// Why it failed. `None` on success.
    #[serde(default)]
    pub error: Option<String>,
}

impl SyncRun {
    fn failed(at: i64, scheduled: bool, error: &str) -> Self {
        let mut trimmed: String = error.chars().take(RUN_ERROR_CAP).collect();
        if trimmed.len() < error.len() {
            trimmed.push('…');
        }
        Self { at, ok: false, scheduled, error: Some(trimmed), ..Default::default() }
    }

    fn from_push(at: i64, scheduled: bool, r: &PushReport) -> Self {
        Self {
            at,
            ok: true,
            scheduled,
            blobs: r.blobs,
            facts: r.facts,
            episodes: r.episodes,
            more: r.more,
            error: None,
        }
    }

    fn from_pull(at: i64, scheduled: bool, r: &PullReport) -> Self {
        Self {
            at,
            ok: true,
            scheduled,
            blobs: r.blobs_applied,
            facts: r.facts_inserted,
            episodes: r.episodes_inserted,
            more: r.more,
            error: None,
        }
    }
}

fn read_run(conn: &Connection, key: &str) -> Option<SyncRun> {
    let raw = read_setting_json(conn, key).ok().flatten()?;
    serde_json::from_value(raw).ok()
}

fn write_run(conn: &Connection, key: &str, run: &SyncRun) {
    // Best effort on purpose: a status row that could not be written must never
    // turn a successful sync into a failed command.
    if let Ok(value) = serde_json::to_value(run) {
        if let Err(e) = write_setting(conn, key, &value) {
            eprintln!("[memory] sync: could not record {key}: {e}");
        }
    }
}

/// Persist the outcome of a push, whichever way it went, and hand the result
/// straight back so callers can stay one-liners.
pub(crate) fn record_push(
    conn: &Connection,
    scheduled: bool,
    result: Result<PushReport, String>,
) -> Result<PushReport, String> {
    let at = now_ms();
    let run = match &result {
        Ok(report) => SyncRun::from_push(at, scheduled, report),
        Err(e) => SyncRun::failed(at, scheduled, e),
    };
    write_run(conn, LAST_PUSH_KEY, &run);
    result
}

pub(crate) fn record_pull(
    conn: &Connection,
    scheduled: bool,
    result: Result<PullReport, String>,
) -> Result<PullReport, String> {
    let at = now_ms();
    let run = match &result {
        Ok(report) => SyncRun::from_pull(at, scheduled, report),
        Err(e) => SyncRun::failed(at, scheduled, e),
    };
    write_run(conn, LAST_PULL_KEY, &run);
    result
}

/// How many ids the oversize retry list holds. A row is only on it if a single
/// serialized row exceeded [`BLOB_PLAINTEXT_BUDGET`], which takes a statement or
/// an episode body of half a megabyte; a machine with hundreds of those has a
/// capture problem, not a sync problem. The cap is here so a pathological
/// producer cannot grow a settings row without bound.
const OVERSIZE_RETRY_CAP: usize = 500;

/// Rows skipped for size on an earlier push, as `{"facts": [...], "episodes":
/// [...]}`.
///
/// Oversize is detected during chunking, which happens AFTER the row has been
/// consumed from the watermark-ordered scan — so by the time the skip is
/// counted, the watermark has already moved past it and it would never be
/// selected again. Pinning the watermark below it instead is not an option: an
/// oversize row is permanently oversize, so that would wedge the stream on a
/// row that can never ship. The list is the honest middle: the ids stay named,
/// every push tries them again, and if the budget ever grows or the statement
/// is edited down they ship and drop off by themselves.
fn read_oversize(conn: &Connection) -> Result<(Vec<String>, Vec<String>), String> {
    let raw = read_setting_json(conn, "sync.oversize")?.unwrap_or(Value::Null);
    let list = |key: &str| -> Vec<String> {
        raw.get(key)
            .and_then(|v| v.as_array())
            .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_string)).collect())
            .unwrap_or_default()
    };
    Ok((list("facts"), list("episodes")))
}

fn write_oversize(conn: &Connection, facts: &[String], episodes: &[String]) -> Result<(), String> {
    if facts.is_empty() && episodes.is_empty() {
        conn.execute("DELETE FROM settings WHERE key = 'sync.oversize'", [])
            .map_err(|e| e.to_string())?;
        return Ok(());
    }
    write_setting(
        conn,
        "sync.oversize",
        &json!({
            "facts": &facts[..facts.len().min(OVERSIZE_RETRY_CAP)],
            "episodes": &episodes[..episodes.len().min(OVERSIZE_RETRY_CAP)],
        }),
    )
}

// ---------------------------------------------------------------------------
// the wire format
// ---------------------------------------------------------------------------
//
// Explicit structs, not `Value`: a blob is decoded and type-checked BEFORE the
// merge sees it, so a malformed or hostile payload fails at the door rather
// than half-applying. Note what a fact on the wire does NOT carry: `staged`
// (never pushed at all, see `push`) and `enc` (at-rest encryption is a local
// choice, so the receiver makes its own).

/// Bumped only if the payload shape changes incompatibly. A reader that does
/// not recognise the version skips the blob rather than guessing.
const WIRE_VERSION: u32 = 1;

#[derive(Clone, Debug, Serialize, Deserialize)]
struct WireFact {
    id: String,
    subject: String,
    predicate: String,
    object: Option<String>,
    statement: String,
    t_valid: Option<i64>,
    t_invalid: Option<i64>,
    t_ingested: i64,
    confidence: f64,
    trust_tier: String,
    actor: String,
    decay_class: String,
    invalidated_by: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct WireEntity {
    id: String,
    #[serde(rename = "type")]
    etype: String,
    name: String,
    aliases: Vec<String>,
    merged_into: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct WireEdge {
    id: String,
    src: String,
    dst: String,
    rel: String,
    fact_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct WireSource {
    fact_id: String,
    episode_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct WireEpisode {
    id: String,
    ts: i64,
    source: String,
    session: String,
    origin: String,
    kind: String,
    hash: String,
    text: String,
    attention: Value,
    meta: Value,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct WirePayload {
    v: u32,
    #[serde(default)]
    facts: Vec<WireFact>,
    #[serde(default)]
    fact_sources: Vec<WireSource>,
    #[serde(default)]
    entities: Vec<WireEntity>,
    #[serde(default)]
    edges: Vec<WireEdge>,
    #[serde(default)]
    episodes: Vec<WireEpisode>,
}

impl WirePayload {
    fn rows(&self) -> i64 {
        (self.facts.len()
            + self.fact_sources.len()
            + self.entities.len()
            + self.edges.len()
            + self.episodes.len()) as i64
    }

    fn is_empty(&self) -> bool {
        self.rows() == 0
    }
}

// ---------------------------------------------------------------------------
// push
// ---------------------------------------------------------------------------

/// At most this many rows of one kind per push call, so a first sync of a large
/// graph is a series of bounded calls rather than one that holds the whole
/// graph in memory. The watermark advances, so the next call continues.
///
/// The known bound: the watermark is one millisecond, not a `(t, rowid)` pair,
/// so a batch in which all 4000 rows share a single millisecond cannot advance
/// past itself and `more` would stay true. That needs 4000 facts (or episodes)
/// stamped in the same millisecond, which the extraction pipeline cannot
/// produce; fixing it properly means a composite cursor.
const PUSH_ROW_CAP: usize = 4000;

#[derive(Clone, Debug, Default, Serialize)]
pub struct PushReport {
    pub device_id: String,
    pub blobs: u64,
    pub facts: u64,
    pub fact_sources: u64,
    pub entities: u64,
    pub edges: u64,
    pub episodes: u64,
    pub bytes: u64,
    /// Rows whose text this machine could not decrypt (encrypted under a key it
    /// no longer has). Skipped, never sent as the placeholder.
    pub unreadable_skipped: u64,
    /// Rows too big to fit a blob on their own. Skipped and counted rather than
    /// silently truncated.
    pub oversize_skipped: u64,
    /// Which rows those were. Persisted as a retry list and re-attempted on
    /// every subsequent push, because the watermark has already moved past them
    /// by the time chunking discovers the problem.
    pub oversize_ids: Vec<String>,
    /// Hit a row cap: there is more to send, so call push again.
    pub more: bool,
    /// The watermark after this push (the value to pass as `since` next time).
    pub watermark: i64,
}

/// Publish everything this device has changed since `since`.
///
/// `since` is a millisecond watermark, not a row cursor: facts are selected by
/// `t_ingested`/`t_invalid` and episodes by `ts`. The comparison is `>=`, not
/// `>`, on purpose — two facts can share a millisecond, and re-sending a
/// boundary row costs nothing because the merge on the other side is idempotent,
/// whereas skipping one loses it forever.
///
/// The transport and the data key are injected (the trait exists so this is
/// testable without a network); everything else comes from the local graph.
pub(crate) fn push(
    conn: &Connection,
    transport: &dyn SyncTransport,
    dek: &[u8],
    since: i64,
) -> Result<PushReport, String> {
    gate(conn)?;
    let device = device_id()?;
    let mut report = PushReport { device_id: device.clone(), watermark: since, ..Default::default() };
    let (retry_facts, retry_episodes) = read_oversize(conn)?;

    // ── graph stream ────────────────────────────────────────────────────────
    // Staged facts are DELIBERATELY excluded. Staging is a proposal awaiting
    // the user's review, and rejecting one deletes the row
    // (`memory_staged_decide`). Push a staged fact and a rejection on this
    // device could be undone by a pull from another that still holds it — the
    // user's "no" would not stick. Only settled facts travel.
    let mut facts: Vec<WireFact> = Vec::new();
    // Two different numbers, and conflating them loses data.
    //
    // `fact_max_t` is the newest instant this batch touched, over BOTH stamps.
    // It is the right watermark only when the batch was complete, because then
    // every row up to it really did ship.
    //
    // `fact_cursor_t` is the `t_ingested` of the last row consumed from the
    // ordered stream, and it is the ONLY safe watermark when the batch
    // truncated: the query orders by `t_ingested`, so that value is exactly how
    // far down the ordering this push got. The old code used `fact_max_t` for
    // both, which meant one recently-invalidated old fact among the first 4000
    // pushed the watermark to ~now, and every fact after position 4000 was
    // never selected again. A first sync of a large graph lost its tail
    // silently.
    let mut fact_max_t = i64::MIN;
    let mut fact_cursor_t = i64::MIN;
    let mut graph_truncated = false;
    {
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {FACT_COLUMNS}
                   FROM facts
                  WHERE staged = 0 AND (t_ingested >= ?1 OR t_invalid >= ?1)
                  ORDER BY t_ingested, rowid
                  LIMIT ?2",
            ))
            .map_err(|e| format!("push facts: {e}"))?;
        let rows = stmt
            .query_map(params![since, (PUSH_ROW_CAP + 1) as i64], wire_fact_from_row)
            .map_err(|e| format!("push facts: {e}"))?;
        let mut tally = crypt::DecryptTally::default();
        // Count rows CONSUMED, not rows kept. Truncation has to be decided on
        // what the query returned: skipping unreadable rows used to mean 4001
        // fetched rows could yield 3990 kept ones, `graph_truncated` stayed
        // false, and the watermark jumped past everything the LIMIT cut off.
        let mut consumed = 0usize;
        for row in rows {
            let (mut fact, enc) = row.map_err(|e| format!("push facts: {e}"))?;
            consumed += 1;
            if consumed > PUSH_ROW_CAP {
                graph_truncated = true;
                break;
            }
            // Advance the cursor for every row consumed, readable or not: an
            // unreadable row will be unreadable on every future push too (the
            // at-rest key is gone), so re-scanning it forever would wedge the
            // batch without ever sending anything new.
            fact_cursor_t = fact_cursor_t.max(fact.t_ingested);
            let before = tally.unreadable;
            fact.statement = tally.open(&fact.id, &fact.statement, enc);
            if tally.unreadable > before {
                // Encrypted under a key this machine lost. Sending the
                // placeholder would be worse than sending nothing: on a device
                // that CAN read this fact, it would look like a fresh copy.
                report.unreadable_skipped += 1;
                continue;
            }
            fact_max_t = fact_max_t.max(fact.t_ingested).max(fact.t_invalid.unwrap_or(i64::MIN));
            facts.push(fact);
        }
        tally.report("memory sync push (facts)");
    }

    // Facts an earlier push skipped for size. Selected by id, because the
    // watermark moved past them the moment they were skipped, and deliberately
    // NOT allowed to touch either cursor: a retry sits outside the ordered
    // scan. A row that has since been deleted or edited down simply drops off
    // the list, because the list is rewritten from what this push skips.
    if !retry_facts.is_empty() {
        let already: std::collections::HashSet<&str> =
            facts.iter().map(|f| f.id.as_str()).collect();
        let pending: Vec<&String> =
            retry_facts.iter().filter(|id| !already.contains(id.as_str())).collect();
        let mut stmt = conn
            .prepare(&format!("SELECT {FACT_COLUMNS} FROM facts WHERE id = ?1 AND staged = 0"))
            .map_err(|e| format!("push oversize facts: {e}"))?;
        let mut tally = crypt::DecryptTally::default();
        for id in pending {
            let found = stmt
                .query_row(params![id], wire_fact_from_row)
                .optional()
                .map_err(|e| format!("push oversize facts: {e}"))?;
            let Some((mut fact, enc)) = found else { continue };
            let before = tally.unreadable;
            fact.statement = tally.open(&fact.id, &fact.statement, enc);
            if tally.unreadable > before {
                report.unreadable_skipped += 1;
                continue;
            }
            facts.push(fact);
        }
        tally.report("memory sync push (oversize retries)");
    }

    // The closure around those facts: their receipts, the entities they name,
    // and the edges they justify. Scoping to the batch keeps a push bounded;
    // an entity whose aliases changed without any fact changing simply travels
    // with the next fact that mentions it (alias union converges either way).
    let fact_ids: Vec<String> = facts.iter().map(|f| f.id.clone()).collect();
    let entity_refs: Vec<String> = facts
        .iter()
        .flat_map(|f| [Some(f.subject.clone()), f.object.clone()])
        .flatten()
        .collect();
    let fact_sources = select_fact_sources(conn, &fact_ids)?;
    let entities = select_entities(conn, &entity_refs)?;
    let edges = select_edges(conn, &fact_ids)?;

    // ── episodic stream ─────────────────────────────────────────────────────
    // Only THIS device's log. `device = ''` is a row recorded before sync
    // existed, which is by definition local (see the v6 migration).
    let mut episodes: Vec<WireEpisode> = Vec::new();
    let mut episode_max_t = i64::MIN;
    let mut episode_cursor_t = i64::MIN;
    let mut episodes_truncated = false;
    {
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {EPISODE_COLUMNS}
                   FROM episodes
                  WHERE (device = '' OR device = ?1) AND ts >= ?2
                  ORDER BY ts, rowid
                  LIMIT ?3",
            ))
            .map_err(|e| format!("push episodes: {e}"))?;
        let rows = stmt
            .query_map(params![device, since, (PUSH_ROW_CAP + 1) as i64], wire_episode_from_row)
            .map_err(|e| format!("push episodes: {e}"))?;
        let mut tally = crypt::DecryptTally::default();
        let mut consumed = 0usize;
        for row in rows {
            let (mut ep, enc) = row.map_err(|e| format!("push episodes: {e}"))?;
            consumed += 1;
            if consumed > PUSH_ROW_CAP {
                episodes_truncated = true;
                break;
            }
            // The episodic query orders by the same column it selects on, so
            // one cursor covers both cases here.
            episode_cursor_t = episode_cursor_t.max(ep.ts);
            let before = tally.unreadable;
            ep.text = tally.open(&ep.id, &ep.text, enc);
            if tally.unreadable > before {
                report.unreadable_skipped += 1;
                continue;
            }
            episode_max_t = episode_max_t.max(ep.ts);
            episodes.push(ep);
        }
        tally.report("memory sync push (episodes)");
    }

    // The same retry pass for the episodic stream. Only this device's own log,
    // for the same reason the scan above is scoped that way.
    if !retry_episodes.is_empty() {
        let already: std::collections::HashSet<&str> =
            episodes.iter().map(|e| e.id.as_str()).collect();
        let pending: Vec<&String> =
            retry_episodes.iter().filter(|id| !already.contains(id.as_str())).collect();
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {EPISODE_COLUMNS} FROM episodes
                  WHERE id = ?1 AND (device = '' OR device = ?2)"
            ))
            .map_err(|e| format!("push oversize episodes: {e}"))?;
        let mut tally = crypt::DecryptTally::default();
        for id in pending {
            let found = stmt
                .query_row(params![id, device], wire_episode_from_row)
                .optional()
                .map_err(|e| format!("push oversize episodes: {e}"))?;
            let Some((mut ep, enc)) = found else { continue };
            let before = tally.unreadable;
            ep.text = tally.open(&ep.id, &ep.text, enc);
            if tally.unreadable > before {
                report.unreadable_skipped += 1;
                continue;
            }
            episodes.push(ep);
        }
        tally.report("memory sync push (oversize retries)");
    }

    // ── seal and upload ─────────────────────────────────────────────────────
    let mut skipped_facts: Vec<String> = Vec::new();
    let mut skipped_episodes: Vec<String> = Vec::new();
    let graph_blobs =
        chunk_graph(facts, fact_sources, entities, edges, &mut report, &mut skipped_facts);
    let episode_blobs = chunk_episodes(episodes, &mut report, &mut skipped_episodes);
    upload(transport, dek, &device, STREAM_GRAPH, graph_blobs, &mut report)?;
    upload(transport, dek, &device, STREAM_EPISODES, episode_blobs, &mut report)?;

    // Rewritten, not appended: a row that shipped this time is not in
    // `skipped_*`, so it leaves the list on its own.
    write_oversize(conn, &skipped_facts, &skipped_episodes)?;
    report.oversize_ids = skipped_facts.into_iter().chain(skipped_episodes).collect();

    // ── advance the watermark ───────────────────────────────────────────────
    // Only to a point where BOTH streams are complete. A stream that hit its
    // row cap pins the watermark at its own last row, so the other stream's
    // unsent tail cannot be skipped over. Written last: if an upload failed
    // above we returned already and the watermark still names the old point,
    // so the retry re-sends (which the merge absorbs) instead of losing rows.
    //
    // A truncated stream contributes its CURSOR (how far down its own ordering
    // it got), never its max-over-both-stamps. The next call re-selects from
    // there with `>=`, so the boundary instant is re-sent and the tail follows.
    report.more = graph_truncated || episodes_truncated;
    let graph_safe = if graph_truncated { fact_cursor_t } else { i64::MAX };
    let episodes_safe = if episodes_truncated { episode_cursor_t } else { i64::MAX };
    let reached = graph_safe.min(episodes_safe);
    report.watermark = if reached == i64::MAX {
        // Nothing was truncated: everything up to the newest row seen is out.
        since.max(fact_max_t).max(episode_max_t)
    } else {
        since.max(reached)
    };
    write_watermark(conn, report.watermark)?;
    Ok(report)
}

/// `settings.value` holds JSON text; a column that somehow is not valid JSON
/// degrades to `{}` rather than failing the whole push (same tolerance as
/// `export::json_col`).
fn json_col(raw: &str) -> Value {
    serde_json::from_str(raw).unwrap_or_else(|_| json!({}))
}

fn select_fact_sources(conn: &Connection, fact_ids: &[String]) -> Result<Vec<WireSource>, String> {
    let mut out = Vec::new();
    let mut stmt = conn
        .prepare("SELECT fact_id, episode_id FROM fact_sources WHERE fact_id = ?1")
        .map_err(|e| format!("push fact_sources: {e}"))?;
    for id in fact_ids {
        let rows = stmt
            .query_map(params![id], |r| {
                Ok(WireSource { fact_id: r.get(0)?, episode_id: r.get(1)? })
            })
            .map_err(|e| format!("push fact_sources: {e}"))?;
        for row in rows {
            out.push(row.map_err(|e| format!("push fact_sources: {e}"))?);
        }
    }
    Ok(out)
}

fn select_entities(conn: &Connection, refs: &[String]) -> Result<Vec<WireEntity>, String> {
    let mut out = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut stmt = conn
        .prepare("SELECT id, type, name, aliases, merged_into FROM entities WHERE id = ?1")
        .map_err(|e| format!("push entities: {e}"))?;
    for id in refs {
        // A fact's subject/object is an entity id OR a normalized raw name
        // (`pipeline::resolve_lookup`), so a miss here is ordinary.
        if !seen.insert(id.clone()) {
            continue;
        }
        let found = stmt
            .query_row(params![id], |r| {
                Ok(WireEntity {
                    id: r.get(0)?,
                    etype: r.get(1)?,
                    name: r.get(2)?,
                    aliases: serde_json::from_str(&r.get::<_, String>(3)?).unwrap_or_default(),
                    merged_into: r.get(4)?,
                })
            })
            .optional()
            .map_err(|e| format!("push entities: {e}"))?;
        if let Some(entity) = found {
            out.push(entity);
        }
    }
    Ok(out)
}

fn select_edges(conn: &Connection, fact_ids: &[String]) -> Result<Vec<WireEdge>, String> {
    let mut out = Vec::new();
    let mut stmt = conn
        .prepare("SELECT id, src, dst, rel, fact_id FROM edges WHERE fact_id = ?1")
        .map_err(|e| format!("push edges: {e}"))?;
    for id in fact_ids {
        let rows = stmt
            .query_map(params![id], |r| {
                Ok(WireEdge {
                    id: r.get(0)?,
                    src: r.get(1)?,
                    dst: r.get(2)?,
                    rel: r.get(3)?,
                    fact_id: r.get(4)?,
                })
            })
            .map_err(|e| format!("push edges: {e}"))?;
        for row in rows {
            out.push(row.map_err(|e| format!("push edges: {e}"))?);
        }
    }
    Ok(out)
}

/// Rough serialized size of one row, for the chunking budget.
fn wire_size<T: Serialize>(row: &T) -> usize {
    serde_json::to_string(row).map(|s| s.len()).unwrap_or(0)
}

/// The 14-column fact projection, shared by the watermark scan and the oversize
/// retry lookup so the two can never drift apart. Returns the row and whether
/// its `statement` is encrypted at rest.
const FACT_COLUMNS: &str =
    "id, subject, predicate, object, statement, t_valid, t_invalid, t_ingested,
     confidence, trust_tier, actor, decay_class, invalidated_by, enc";

fn wire_fact_from_row(r: &rusqlite::Row) -> rusqlite::Result<(WireFact, bool)> {
    Ok((
        WireFact {
            id: r.get(0)?,
            subject: r.get(1)?,
            predicate: r.get(2)?,
            object: r.get(3)?,
            statement: r.get(4)?,
            t_valid: r.get(5)?,
            t_invalid: r.get(6)?,
            t_ingested: r.get(7)?,
            confidence: r.get(8)?,
            trust_tier: r.get(9)?,
            actor: r.get(10)?,
            decay_class: r.get(11)?,
            invalidated_by: r.get(12)?,
        },
        r.get::<_, i64>(13)? != 0,
    ))
}

const EPISODE_COLUMNS: &str =
    "id, ts, source, session, origin, kind, hash, text, attention, meta, enc";

fn wire_episode_from_row(r: &rusqlite::Row) -> rusqlite::Result<(WireEpisode, bool)> {
    Ok((
        WireEpisode {
            id: r.get(0)?,
            ts: r.get(1)?,
            source: r.get(2)?,
            session: r.get(3)?,
            origin: r.get(4)?,
            kind: r.get(5)?,
            hash: r.get(6)?,
            text: r.get(7)?,
            attention: json_col(&r.get::<_, String>(8)?),
            meta: json_col(&r.get::<_, String>(9)?),
        },
        r.get::<_, i64>(10)? != 0,
    ))
}

/// Split the graph batch into blobs under [`BLOB_PLAINTEXT_BUDGET`]. Facts drive
/// the chunking; their sources, entities and edges ride along in the first
/// chunk, which keeps every dependency of a fact in the same push even if not
/// the same blob (the merge tolerates any order, so this only affects how a
/// partially-applied pull reads mid-flight).
fn chunk_graph(
    facts: Vec<WireFact>,
    fact_sources: Vec<WireSource>,
    entities: Vec<WireEntity>,
    edges: Vec<WireEdge>,
    report: &mut PushReport,
    skipped: &mut Vec<String>,
) -> Vec<WirePayload> {
    let mut out: Vec<WirePayload> = Vec::new();
    let mut current = WirePayload { v: WIRE_VERSION, ..Default::default() };
    let mut budget = 0usize;
    // Entities, sources and edges are small and bounded by the fact batch, so
    // they lead; facts (which carry the statements) do the real chunking.
    current.entities = entities;
    current.fact_sources = fact_sources;
    current.edges = edges;
    budget += current.entities.iter().map(wire_size).sum::<usize>();
    budget += current.fact_sources.iter().map(wire_size).sum::<usize>();
    budget += current.edges.iter().map(wire_size).sum::<usize>();
    for fact in facts {
        let size = wire_size(&fact);
        if size > BLOB_PLAINTEXT_BUDGET {
            // One row bigger than a whole blob. Counted, not truncated: a
            // silently shortened statement is a corrupted statement. Its id
            // goes on the retry list, because the watermark has already moved
            // past it by the time we get here.
            report.oversize_skipped += 1;
            skipped.push(fact.id);
            continue;
        }
        if budget + size > BLOB_PLAINTEXT_BUDGET && !current.is_empty() {
            out.push(std::mem::replace(
                &mut current,
                WirePayload { v: WIRE_VERSION, ..Default::default() },
            ));
            budget = 0;
        }
        budget += size;
        current.facts.push(fact);
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

fn chunk_episodes(
    episodes: Vec<WireEpisode>,
    report: &mut PushReport,
    skipped: &mut Vec<String>,
) -> Vec<WirePayload> {
    let mut out: Vec<WirePayload> = Vec::new();
    let mut current = WirePayload { v: WIRE_VERSION, ..Default::default() };
    let mut budget = 0usize;
    for ep in episodes {
        let size = wire_size(&ep);
        if size > BLOB_PLAINTEXT_BUDGET {
            report.oversize_skipped += 1;
            skipped.push(ep.id);
            continue;
        }
        if budget + size > BLOB_PLAINTEXT_BUDGET && !current.is_empty() {
            out.push(std::mem::replace(
                &mut current,
                WirePayload { v: WIRE_VERSION, ..Default::default() },
            ));
            budget = 0;
        }
        budget += size;
        current.episodes.push(ep);
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

/// Seal each payload under the next free seq and upload it. The seq comes from
/// the SERVER's head, never from local state, so a device that lost its
/// bookkeeping appends rather than overwriting history.
fn upload(
    transport: &dyn SyncTransport,
    dek: &[u8],
    device: &str,
    stream: &str,
    payloads: Vec<WirePayload>,
    report: &mut PushReport,
) -> Result<(), String> {
    if payloads.is_empty() {
        return Ok(());
    }
    let mut seq = transport.head(device, stream)?;
    for payload in payloads {
        seq += 1;
        let body = serde_json::to_string(&payload).map_err(|e| e.to_string())?;
        let key = logical_key(device, stream, seq);
        let envelope = seal(dek, &key, &body)?;
        let blob = SyncBlob {
            device_id: device.to_string(),
            stream: stream.to_string(),
            seq,
            ciphertext: envelope.ciphertext,
            nonce: envelope.nonce,
            row_count: payload.rows(),
        };
        report.bytes += blob.ciphertext.len() as u64;
        transport.put(&blob)?;
        report.blobs += 1;
        report.facts += payload.facts.len() as u64;
        report.fact_sources += payload.fact_sources.len() as u64;
        report.entities += payload.entities.len() as u64;
        report.edges += payload.edges.len() as u64;
        report.episodes += payload.episodes.len() as u64;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// pull + merge
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, Serialize)]
pub struct PullReport {
    pub device_id: String,
    pub blobs_applied: u64,
    pub facts_inserted: u64,
    /// Facts that existed locally and were retracted by the remote copy.
    pub facts_invalidated: u64,
    /// Facts already known and unchanged by this pull (the idempotent case).
    pub facts_unchanged: u64,
    pub fact_sources_inserted: u64,
    pub entities_inserted: u64,
    pub aliases_merged: u64,
    pub edges_inserted: u64,
    pub episodes_inserted: u64,
    /// Remote rows whose id was already taken by a DIFFERENT local row. Ids are
    /// minted from a clock plus a per-process counter, so two devices can
    /// theoretically mint the same one. Such a row is dropped, never merged
    /// into the unrelated local row it collided with.
    pub id_collisions: u64,
    /// Rows the local schema refused (an unknown trust tier, a bad entity
    /// type). Dropped one by one so a single bad row cannot wedge a stream.
    pub rejected: u64,
    /// Facts a blob still carries that this device deleted on purpose. A
    /// tombstone outranks a remote copy that predates the deletion.
    pub facts_refused_deleted: u64,
    /// Streams that could not be advanced this run, with the reason. The cursor
    /// is left where it was, so nothing is skipped: fix the cause and pull again.
    pub stalled: Vec<String>,
    /// A stream hit [`PULL_BLOB_LIMIT`]: there is more waiting, so call pull
    /// again. Without this a caller could not tell "everything is merged" from
    /// "I stopped at 64 blobs".
    pub more: bool,
    /// Blobs the server no longer has. A device's stream is contiguous by
    /// construction, so a seq that is not the expected next one means rows were
    /// deleted between the cursor and here. Unlike a stall this is not
    /// recoverable by retrying, so it is reported separately and the pull
    /// continues — but it must never be silent, which is what accepting
    /// whatever seq came back amounted to.
    pub gaps: Vec<String>,
}

/// Merge every other device's blobs into this graph.
///
/// Idempotent by construction: every write below is an insert of a row that is
/// absent or a single invalidation that is already guarded by `t_invalid IS
/// NULL`, so applying the same blob a second time changes nothing. That is why
/// the cursor is an optimisation rather than a correctness mechanism.
pub(crate) fn pull(
    conn: &Connection,
    transport: &dyn SyncTransport,
    dek: &[u8],
) -> Result<PullReport, String> {
    gate(conn)?;
    let me = device_id()?;
    let mut report = PullReport { device_id: me.clone(), ..Default::default() };
    let mut cursors = read_cursors(conn)?;
    // At-rest encryption is a per-machine choice: whatever THIS device does to
    // its own writes, it does to merged rows too.
    let key = if super::encrypt_at_rest_enabled(conn)? {
        Some(crypt::ensure_key()?)
    } else {
        None
    };

    for (device, stream) in transport.streams(&me)? {
        if device == me {
            continue; // a transport that ignored the exclusion; our own log is not news
        }
        let cursor_key = format!("{device}/{stream}");
        let after = cursors.get(&cursor_key).copied().unwrap_or(0);
        let blobs = match transport.fetch(&device, &stream, after, PULL_BLOB_LIMIT) {
            Ok(blobs) => blobs,
            Err(e) => {
                report.stalled.push(format!("{cursor_key}: {e}"));
                continue;
            }
        };
        report.more |= blobs.len() >= PULL_BLOB_LIMIT;
        let mut expected_seq = after + 1;
        for blob in blobs {
            // The AAD binds the position, so a blob served under the wrong
            // identity fails to open. Check first anyway: a clear message beats
            // a decryption error.
            if blob.device_id != device || blob.stream != stream {
                report.stalled.push(format!("{cursor_key}: server returned a mislabelled blob"));
                break;
            }
            // A device's stream is contiguous by construction: `upload` takes
            // `head + 1` every time. So a seq that is not the one we expected
            // means a blob between here and the cursor is GONE — the migration
            // grants a DELETE policy, and rows can be lost to a restore or an
            // account operation. Whatever it held is not coming back, and
            // applying the rest is still strictly additive, so this records the
            // hole and keeps going rather than swallowing it or wedging the
            // stream on something no retry can fix.
            if blob.seq != expected_seq {
                let missing = if blob.seq == expected_seq + 1 {
                    format!("{expected_seq}")
                } else {
                    format!("{expected_seq}..{}", blob.seq - 1)
                };
                report.gaps.push(format!(
                    "{cursor_key}: blob {missing} is missing from the server; \
                     whatever it held will not arrive"
                ));
            }
            expected_seq = blob.seq + 1;
            let logical = logical_key(&blob.device_id, &blob.stream, blob.seq);
            let plaintext = match open(dek, &logical, &blob.envelope()) {
                Ok(text) => text,
                Err(e) => {
                    // Do NOT advance past it. A blob that will never open is
                    // usually the wrong key cached on this machine; skipping
                    // ahead would silently drop real memory. Stalling one
                    // stream is visible and recoverable, losing data is not.
                    report.stalled.push(format!("{cursor_key}@{}: {e}", blob.seq));
                    break;
                }
            };
            let payload: WirePayload = match serde_json::from_str(&plaintext) {
                Ok(p) => p,
                Err(e) => {
                    report.stalled.push(format!("{cursor_key}@{}: malformed payload: {e}", blob.seq));
                    break;
                }
            };
            if payload.v != WIRE_VERSION {
                // Written by a newer Even. Refuse rather than guess, exactly as
                // `db::run_migrations` refuses a newer schema.
                report.stalled.push(format!(
                    "{cursor_key}@{}: written by a newer Even (payload v{}); update this device to merge it",
                    blob.seq, payload.v
                ));
                break;
            }

            // The merge and the cursor advance commit together, so a crash can
            // never leave the cursor claiming a blob that was not applied.
            let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
            merge_payload(&tx, &device, &payload, key.as_ref(), &mut report)?;
            cursors.insert(cursor_key.clone(), blob.seq);
            write_cursors(&tx, &cursors)?;
            tx.commit().map_err(|e| e.to_string())?;
            report.blobs_applied += 1;
        }
    }
    Ok(report)
}

/// Apply one decoded blob. Every statement here is an INSERT of an absent row
/// or the single guarded invalidation UPDATE. There is no DELETE and no UPDATE
/// of any content column; that is the module's one rule, enforced by reading.
fn merge_payload(
    tx: &Connection,
    origin_device: &str,
    payload: &WirePayload,
    key: Option<&Zeroizing<Vec<u8>>>,
    report: &mut PullReport,
) -> Result<(), String> {
    for entity in &payload.entities {
        merge_entity(tx, entity, report)?;
    }
    for fact in &payload.facts {
        merge_fact(tx, fact, key, report)?;
    }
    for source in &payload.fact_sources {
        // Pure union on a two-column primary key: nothing to conflict over.
        let n = tx
            .execute(
                "INSERT OR IGNORE INTO fact_sources(fact_id, episode_id) VALUES (?1, ?2)",
                params![source.fact_id, source.episode_id],
            )
            .map_err(|e| format!("merge fact_sources: {e}"))?;
        report.fact_sources_inserted += n as u64;
    }
    for edge in &payload.edges {
        merge_edge(tx, edge, report)?;
    }
    for episode in &payload.episodes {
        merge_episode(tx, origin_device, episode, key, report)?;
    }
    Ok(())
}

/// Union by id, with an alias union on top. The name and type of a local entity
/// are never rewritten; `merged_into` is only ever filled in when it is empty.
fn merge_entity(
    tx: &Connection,
    remote: &WireEntity,
    report: &mut PullReport,
) -> Result<(), String> {
    let local: Option<(String, String, String, Option<String>)> = tx
        .query_row(
            "SELECT type, name, aliases, merged_into FROM entities WHERE id = ?1",
            params![remote.id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()
        .map_err(|e| format!("merge entities: {e}"))?;

    let Some((etype, name, aliases, merged_into)) = local else {
        let inserted = tx.execute(
            "INSERT OR IGNORE INTO entities(id, type, name, aliases, merged_into)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                remote.id,
                remote.etype,
                remote.name,
                json!(remote.aliases).to_string(),
                remote.merged_into
            ],
        );
        // We just established there is no local row, so anything other than one
        // insert means the schema refused this one — most likely the `type`
        // CHECK, i.e. a row from a build that knows an entity type this one does
        // not. `OR IGNORE` swallows a CHECK violation as `Ok(0)` rather than an
        // error, so both arms have to be treated as a rejection or the report
        // would claim a row landed when it did not.
        match inserted {
            Ok(1) => report.entities_inserted += 1,
            _ => report.rejected += 1,
        }
        return Ok(());
    };

    // Same id, different entity: ids carry a millisecond and a per-process
    // counter, so this is possible across machines. Folding the remote aliases
    // into an unrelated local entity would poison resolution, which is the one
    // thing `crypt`'s module docs warn hardest about.
    if etype != remote.etype || !name.eq_ignore_ascii_case(&remote.name) {
        report.id_collisions += 1;
        return Ok(());
    }

    let mut merged: Vec<String> = serde_json::from_str(&aliases).unwrap_or_default();
    let mut changed = false;
    for alias in &remote.aliases {
        if !merged.iter().any(|a| a.eq_ignore_ascii_case(alias)) {
            merged.push(alias.clone());
            changed = true;
        }
    }
    if changed {
        // Aliases only. `name` and `type` stay exactly as this device has them.
        tx.execute(
            "UPDATE entities SET aliases = ?1 WHERE id = ?2",
            params![json!(merged).to_string(), remote.id],
        )
        .map_err(|e| format!("merge entities: {e}"))?;
        report.aliases_merged += 1;
    }
    // Fill in a merge target this device does not have; never repoint one it does.
    if merged_into.is_none() {
        if let Some(target) = &remote.merged_into {
            tx.execute(
                "UPDATE entities SET merged_into = ?1 WHERE id = ?2 AND merged_into IS NULL",
                params![target, remote.id],
            )
            .map_err(|e| format!("merge entities: {e}"))?;
        }
    }
    Ok(())
}

/// Union by id; **invalidation wins**, and **a deletion outranks both**.
///
/// - Unknown id with a tombstone: refused. The user deleted this fact here.
/// - Unknown id: insert it (encrypting the statement per this device's own
///   at-rest setting, and never `staged` — a fact that travelled is settled).
/// - Known id, same fact: the only possible writes are to `t_invalid` /
///   `invalidated_by`, and only ever EARLIER. A retraction propagates to a
///   still-valid copy; a still-valid remote copy can never clear a local
///   retraction, so a fact retracted on any device stays retracted everywhere;
///   and when both sides retracted it at different instants, both converge on
///   the earliest (tie-broken on the smaller `invalidated_by`), so bi-temporal
///   "as of" queries give the same answer on every machine.
/// - Known id, different fact: dropped as a collision. Never merged.
///
/// Nothing in this function can change `statement`, `subject`, `predicate`,
/// `object`, `confidence`, `trust_tier`, `actor`, `decay_class` or `t_ingested`
/// of a row that already exists.
fn merge_fact(
    tx: &Connection,
    remote: &WireFact,
    key: Option<&Zeroizing<Vec<u8>>>,
    report: &mut PullReport,
) -> Result<(), String> {
    /// The identity and retraction state of a local fact — everything the merge
    /// is allowed to look at, and nothing it is allowed to overwrite.
    struct LocalFact {
        subject: String,
        predicate: String,
        object: Option<String>,
        t_ingested: i64,
        t_invalid: Option<i64>,
        invalidated_by: Option<String>,
    }

    let local: Option<LocalFact> = tx
        .query_row(
            "SELECT subject, predicate, object, t_ingested, t_invalid, invalidated_by
               FROM facts WHERE id = ?1",
            params![remote.id],
            |r| {
                Ok(LocalFact {
                    subject: r.get(0)?,
                    predicate: r.get(1)?,
                    object: r.get(2)?,
                    t_ingested: r.get(3)?,
                    t_invalid: r.get(4)?,
                    invalidated_by: r.get(5)?,
                })
            },
        )
        .optional()
        .map_err(|e| format!("merge facts: {e}"))?;

    let Some(local) = local else {
        // "Not here" is not the same as "never seen". A fact the user deleted
        // leaves a tombstone (`query::delete_fact`), and without checking it
        // this branch cheerfully re-inserts anything a blob still carries —
        // after a reinstall, after a restored DB, or the moment the origin
        // device invalidates the fact and re-pushes the row. A deletion the
        // user asked for has to outrank a copy that predates it.
        let deleted = tx
            .query_row("SELECT 1 FROM deleted_facts WHERE id = ?1", params![remote.id], |_| Ok(()))
            .optional()
            .map_err(|e| format!("merge facts: {e}"))?
            .is_some();
        if deleted {
            report.facts_refused_deleted += 1;
            return Ok(());
        }
        let (stored, enc) = crypt::encrypt_or_plain(key, &remote.id, &remote.statement)?;
        let inserted = tx.execute(
            "INSERT OR IGNORE INTO facts(id, subject, predicate, object, statement, t_valid,
                                         t_invalid, t_ingested, confidence, trust_tier, actor,
                                         decay_class, invalidated_by, staged, enc)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, 0, ?14)",
            params![
                remote.id,
                remote.subject,
                remote.predicate,
                remote.object,
                stored,
                remote.t_valid,
                remote.t_invalid,
                remote.t_ingested,
                remote.confidence,
                remote.trust_tier,
                remote.actor,
                remote.decay_class,
                remote.invalidated_by,
                enc,
            ],
        );
        // As above: no local row existed, so anything but one insert is the
        // schema refusing this row (the `trust_tier` CHECK). One row is dropped
        // and counted; the blob keeps merging.
        match inserted {
            Ok(1) => report.facts_inserted += 1,
            _ => report.rejected += 1,
        }
        return Ok(());
    };

    // Identity check before ANY write. Subject, predicate, object and the
    // ingestion instant are the fact's bi-temporal identity and are all
    // plaintext columns, so this needs no decryption and cannot be defeated by
    // a lost at-rest key. If they do not all match, the ids collided and these
    // are two different facts.
    let same_fact = local.subject == remote.subject
        && local.predicate == remote.predicate
        && local.object == remote.object
        && local.t_ingested == remote.t_ingested;
    if !same_fact {
        report.id_collisions += 1;
        return Ok(());
    }

    match (local.t_invalid, remote.t_invalid) {
        // Retracted there, still valid here: the retraction travels.
        (None, Some(remote_invalid)) => {
            let n = tx
                .execute(
                    "UPDATE facts SET t_invalid = ?1, invalidated_by = ?2
                      WHERE id = ?3 AND t_invalid IS NULL",
                    params![remote_invalid, remote.invalidated_by, remote.id],
                )
                .map_err(|e| format!("merge facts: {e}"))?;
            report.facts_invalidated += n as u64;
        }
        // Retracted on BOTH sides, at different instants. Converging on the
        // state ("this fact is retracted") is not enough: `t_invalid` is a
        // bi-temporal coordinate, so two machines holding 10:00 and 10:05 give
        // different answers to "was this true at 10:02" forever. Take the
        // EARLIEST retraction, tie-broken on the smaller `invalidated_by`.
        //
        // Deterministic in both directions — each side computes the same
        // winner from the same pair, so it does not matter who pulls first —
        // and monotone, since `t_invalid` only ever moves earlier and never
        // back to NULL. That is what makes it converge rather than oscillate.
        (Some(local_invalid), Some(remote_invalid)) => {
            // `Option<String>` orders None before Some, which is an arbitrary
            // but stable choice; both machines make it identically.
            let remote_wins = (remote_invalid, &remote.invalidated_by)
                < (local_invalid, &local.invalidated_by);
            if remote_wins {
                tx.execute(
                    "UPDATE facts SET t_invalid = ?1, invalidated_by = ?2
                      WHERE id = ?3 AND t_invalid IS NOT NULL",
                    params![remote_invalid, remote.invalidated_by, remote.id],
                )
                .map_err(|e| format!("merge facts: {e}"))?;
                report.facts_invalidated += 1;
            } else {
                report.facts_unchanged += 1;
            }
        }
        // Retracted here, still valid there: nothing a remote copy says can
        // bring it back.
        _ => report.facts_unchanged += 1,
    }
    Ok(())
}

fn merge_edge(tx: &Connection, remote: &WireEdge, report: &mut PullReport) -> Result<(), String> {
    let local: Option<(String, String, String, Option<String>)> = tx
        .query_row(
            "SELECT src, dst, rel, fact_id FROM edges WHERE id = ?1",
            params![remote.id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()
        .map_err(|e| format!("merge edges: {e}"))?;
    match local {
        Some((src, dst, rel, fact_id)) => {
            if src != remote.src || dst != remote.dst || rel != remote.rel || fact_id != remote.fact_id
            {
                report.id_collisions += 1;
            }
            // Identical edge: already here. Edges have nothing else to merge.
        }
        None => {
            let n = tx
                .execute(
                    "INSERT OR IGNORE INTO edges(id, src, dst, rel, fact_id)
                     VALUES (?1, ?2, ?3, ?4, ?5)",
                    params![remote.id, remote.src, remote.dst, remote.rel, remote.fact_id],
                )
                .map_err(|e| format!("merge edges: {e}"))?;
            report.edges_inserted += n as u64;
        }
    }
    Ok(())
}

/// Episodes are per-device append-only streams, so this only ever INSERTS.
///
/// Two things make a pulled episode different from a locally captured one:
///   - `device` records where it came from, so this device never re-uploads it;
///   - `processed = 1`, so the local pipeline never re-extracts facts from
///     another device's log. The origin device already extracted them and those
///     facts sync on the graph stream; re-extracting here would mint a second
///     set of facts with different ids for exactly the same events.
fn merge_episode(
    tx: &Connection,
    origin_device: &str,
    remote: &WireEpisode,
    key: Option<&Zeroizing<Vec<u8>>>,
    report: &mut PullReport,
) -> Result<(), String> {
    let local: Option<(String, String, String)> = tx
        .query_row(
            "SELECT source, origin, hash FROM episodes WHERE id = ?1",
            params![remote.id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .optional()
        .map_err(|e| format!("merge episodes: {e}"))?;
    if let Some((source, origin, hash)) = local {
        if source != remote.source || origin != remote.origin || hash != remote.hash {
            report.id_collisions += 1;
        }
        // Already have this episode; an episode is immutable once recorded.
        return Ok(());
    }

    let (stored, enc) = crypt::encrypt_or_plain(key, &remote.id, &remote.text)?;
    // OR IGNORE also covers the `episodes_dedupe` UNIQUE(source, origin, hash):
    // the same event captured under two ids stays one row.
    let inserted = tx
        .execute(
            "INSERT OR IGNORE INTO episodes(id, ts, source, session, origin, kind, hash, text,
                                            attention, meta, processed, enc, device)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 1, ?11, ?12)",
            params![
                remote.id,
                remote.ts,
                remote.source,
                remote.session,
                remote.origin,
                remote.kind,
                remote.hash,
                stored,
                remote.attention.to_string(),
                remote.meta.to_string(),
                enc,
                origin_device,
            ],
        )
        .map_err(|e| format!("merge episodes: {e}"))?;
    if inserted == 1 {
        // The FTS mirror is plaintext by design (see the `crypt` module docs),
        // and grep must find pulled episodes too.
        tx.execute(
            "INSERT INTO episodes_fts(id, body) VALUES (?1, ?2)",
            params![remote.id, remote.text],
        )
        .map_err(|e| format!("merge episodes_fts: {e}"))?;
        report.episodes_inserted += 1;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// forget
// ---------------------------------------------------------------------------

/// What a "forget the cloud copy" attempt did.
#[derive(Clone, Debug, Default, Serialize)]
pub struct ForgetReport {
    /// Blobs the server deleted. Zero with `cloud_cleared` true means there was
    /// nothing there.
    pub blobs_deleted: u64,
    /// Whether the server actually confirmed the delete. FALSE means the copy
    /// is still up there.
    pub cloud_cleared: bool,
    /// Why not, when it is false. Never swallowed: a wipe that quietly left a
    /// full encrypted copy online is the failure this exists to prevent.
    pub error: Option<String>,
    /// Local cursors and watermark were reset, so a later sync starts clean.
    pub local_cleared: bool,
}

/// Delete this user's blobs from the server and reset this device's sync
/// bookkeeping.
///
/// Local state is cleared even when the delete fails, because the local half is
/// this machine's to forget either way — but `cloud_cleared` then says plainly
/// that the copy is still there. Claiming a wipe that did not happen is worse
/// than reporting a partial one.
pub(crate) fn forget(
    conn: &Connection,
    transport: &dyn SyncTransport,
) -> Result<ForgetReport, String> {
    let mut report = ForgetReport::default();
    match transport.wipe_all() {
        Ok(n) => {
            report.blobs_deleted = n;
            report.cloud_cleared = true;
        }
        Err(e) => report.error = Some(e),
    }
    // The run history goes too: after the copy is deleted, "last pushed 2000
    // facts" describes a state that no longer exists anywhere.
    for key in [
        "sync.cursors",
        "sync.watermark",
        "sync.oversize",
        LAST_PUSH_KEY,
        LAST_PULL_KEY,
    ] {
        conn.execute("DELETE FROM settings WHERE key = ?1", params![key])
            .map_err(|e| format!("clear {key}: {e}"))?;
    }
    report.local_cleared = true;
    Ok(report)
}

// ---------------------------------------------------------------------------
// the scheduler
// ---------------------------------------------------------------------------
//
// What turns the engine above from a set of commands into a feature: a thread
// that publishes and merges on its own while the machine is idle. It is
// deliberately boring — one thread, one interval, every gate re-read on every
// pass — because an unattended background job that touches the network is the
// part of this feature most likely to go wrong quietly.

/// How often a device with sync on publishes and merges.
///
/// Fifteen minutes is chosen against the merge model, not plucked: facts are
/// append + invalidate, so the cost of being a quarter of an hour behind is
/// that a retraction lands late, never that anything is lost or overwritten.
/// The floor is set by what a user notices (a fact stated on the laptop showing
/// up on the desktop) and the ceiling by what a battery notices; the pipeline
/// that PRODUCES the facts runs every five minutes, so syncing faster than this
/// would mostly publish empty batches.
pub(crate) const SYNC_INTERVAL_SECS: u64 = 15 * 60;

/// How often the loop wakes to re-check the gates. Much shorter than the
/// interval on purpose: when the interval elapses on a machine that is busy,
/// the run should start as soon as the machine goes idle rather than waiting
/// out another fifteen minutes.
const SYNC_TICK_SECS: u64 = 30;

/// The signed-in session the scheduler runs with.
///
/// The backend deliberately does not read a session from disk (`SyncEndpoint`'s
/// doc comment says so, and `memory_wipe` takes the endpoint as an argument for
/// the same reason): the frontend owns the Supabase session, refreshes its
/// access token, and hands the current one over through
/// [`memory_sync_endpoint_set`]. Held in memory only — it is a bearer token, it
/// expires, and a copy on disk would be both a liability and stale.
fn endpoint_slot() -> &'static std::sync::Mutex<Option<SyncEndpoint>> {
    static SLOT: std::sync::OnceLock<std::sync::Mutex<Option<SyncEndpoint>>> =
        std::sync::OnceLock::new();
    SLOT.get_or_init(|| std::sync::Mutex::new(None))
}

pub(crate) fn endpoint_get() -> Option<SyncEndpoint> {
    endpoint_slot().lock().unwrap_or_else(|e| e.into_inner()).clone()
}

pub(crate) fn endpoint_set(endpoint: Option<SyncEndpoint>) {
    *endpoint_slot().lock().unwrap_or_else(|e| e.into_inner()) = endpoint;
}

/// Every condition a scheduled run must satisfy, as one pure decision.
///
/// Separate from the loop so all four answers are testable without a thread, a
/// clock or a network: an admin ban, the user's own switch, and the machine
/// being busy each stop a run on their own.
///
/// A settings read that FAILS counts as off. Sync is the one thing here that
/// leaves the machine, so an unreadable database must mean "do not publish",
/// never "assume yes".
pub(crate) fn scheduler_should_run(
    policy: &crate::policy::Policy,
    conn: &Connection,
    machine_idle: bool,
) -> bool {
    sync_policy_gate(policy) && sync_enabled(conn).unwrap_or(false) && machine_idle
}

/// One scheduled cycle: publish this device's changes, then merge everyone
/// else's.
///
/// Both halves run even when the first fails. They fail for different reasons —
/// a push can be refused for a seq collision or an oversize row while the
/// server is perfectly reachable — and a device that cannot publish should
/// still receive. Each half records its own outcome, so the UI can say which
/// one is broken instead of just "sync failed".
pub(crate) fn run_once(
    conn: &Connection,
    transport: &dyn SyncTransport,
    dek: &[u8],
    scheduled: bool,
) -> (Result<PushReport, String>, Result<PullReport, String>) {
    let since = match read_watermark(conn) {
        Ok(v) => v,
        Err(e) => {
            // Without a watermark a push cannot pick rows, but a pull is
            // unaffected: it reads per-device cursors, not this value.
            let pushed = record_push(conn, scheduled, Err(e));
            return (pushed, record_pull(conn, scheduled, pull(conn, transport, dek)));
        }
    };
    let pushed = record_push(conn, scheduled, push(conn, transport, dek, since));
    let pulled = record_pull(conn, scheduled, pull(conn, transport, dek));
    (pushed, pulled)
}

/// The background sync thread. Started once from `memory::start`.
///
/// Three properties this loop is built to have:
///
///   - **It cannot stack.** One thread runs one cycle at a time, so a slow or
///     hanging transport delays the next run rather than piling a second one on
///     top of it. Manual "Sync now" cannot overlap either: both paths take
///     `memory::write_lock`.
///   - **It cannot wedge.** Every failure is recorded and swallowed; the loop
///     always reaches its sleep. A server that is down for a day costs a status
///     line, not a stalled thread.
///   - **It re-reads its gates every pass.** Turning sync off, or an admin
///     pushing a policy that forbids it, takes effect on the next tick without
///     a restart.
pub(crate) fn scheduler_loop() {
    let mut last_run_ms: i64 = 0;
    loop {
        std::thread::sleep(std::time::Duration::from_secs(SYNC_TICK_SECS));
        let due = now_ms().saturating_sub(last_run_ms) >= (SYNC_INTERVAL_SECS as i64) * 1000;
        if !due {
            continue;
        }
        // The pipeline's gate, not a second one of our own: whatever makes the
        // machine "idle enough to consolidate" makes it idle enough to sync.
        //
        // NOTE for whoever wires real idle detection into that function (the
        // probes exist in `idle.rs` and are still unused): it now has two
        // callers with different costs. Consolidation runs a model and wants
        // the strict answer — minutes of no input, on AC. A sync is a few KB
        // over HTTP and should not need a laptop to be plugged in. Give this
        // caller a weaker condition rather than letting a battery mean a device
        // never publishes.
        if !super::pipeline::machine_idle_gate() {
            continue;
        }
        // Held across the whole cycle, exactly like the pipeline's pass, so a
        // sync never interleaves with ingest or a settings write.
        let _g = super::write_lock().lock().unwrap_or_else(|e| e.into_inner());
        let conn = match db::open() {
            Ok(conn) => conn,
            Err(e) => {
                eprintln!("[memory] sync scheduler: db open failed: {e}");
                continue;
            }
        };
        if !scheduler_should_run(crate::policy::get(), &conn, true) {
            continue;
        }
        // Signed out, or the frontend has not handed a session over yet.
        // Not a failure and not recorded as one: nothing was attempted. The
        // status exposes `endpoint_ready` so the UI can say exactly this.
        let Some(endpoint) = endpoint_get() else { continue };

        // From here on the attempt is real, so mark it before doing the work:
        // a cycle that takes ten minutes must not immediately be due again.
        last_run_ms = now_ms();
        let dek = match sync_dek(&endpoint.user_id) {
            Ok(dek) => dek,
            Err(e) => {
                // Sync is on but locked on this machine (no passphrase entered
                // yet). Recorded rather than logged: the user turned sync on
                // and needs to be told why nothing is happening.
                record_push(&conn, true, Err(e.clone()));
                record_pull(&conn, true, Err(e));
                continue;
            }
        };
        let transport = SupabaseTransport::new(endpoint);
        let (pushed, pulled) = run_once(&conn, &transport, &dek, true);
        match (&pushed, &pulled) {
            (Ok(p), Ok(q)) if p.blobs > 0 || q.blobs_applied > 0 => {
                eprintln!(
                    "[memory] sync: pushed {} blob(s), merged {} blob(s)",
                    p.blobs, q.blobs_applied
                );
            }
            (Ok(_), Ok(_)) => {}
            _ => {
                if let Err(e) = &pushed {
                    eprintln!("[memory] sync push failed: {e}");
                }
                if let Err(e) = &pulled {
                    eprintln!("[memory] sync pull failed: {e}");
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// commands
// ---------------------------------------------------------------------------

/// Hand the scheduler the signed-in session, or `None` on sign-out.
///
/// Called by the frontend on start, on sign-in and on every token refresh: an
/// access token expires within the hour and the scheduler's interval is fifteen
/// minutes, so a stale one would break sync silently a few runs in.
#[tauri::command]
pub fn memory_sync_endpoint_set(endpoint: Option<SyncEndpoint>) -> Result<(), String> {
    endpoint_set(endpoint);
    Ok(())
}

/// What this device knows about its own sync state. Safe to call while sync is
/// off or policy-blocked: it reports that rather than failing.
///
/// Reads the device id, never mints one. Status is called by the settings UI on
/// every visit, and creating a sync identity on a machine that has never turned
/// sync on is exactly the kind of thing this product should not do.
#[tauri::command]
pub fn memory_sync_status() -> Result<Value, String> {
    let conn = db::open()?;
    let policy_allows = sync_policy_gate(crate::policy::get());
    // Sync on and allowed: an identity is warranted, so mint if needed. Sync
    // off: read only, and report null rather than an empty string, so "this
    // machine has no sync identity" is distinguishable from "it has a blank
    // one". Asking about sync must never be what creates the identity.
    let device = match gate(&conn) {
        Ok(()) => device_id().ok(),
        Err(_) => read_device_file(&device_path()).map(|d| d.device_id),
    };
    Ok(json!({
        // Never mint from a status call on a machine that has not enabled
        // sync: asking about sync must not be what gives this machine an
        // identity. When sync IS on and allowed, `device` above mints as
        // needed so the status shows the real id.
        "device_id": device,
        "enabled": sync_enabled(&conn)?,
        "policy_allows": policy_allows,
        "watermark": read_watermark(&conn)?,
        "cursors": read_cursors(&conn)?
            .into_iter()
            .map(|(k, v)| (k, json!(v)))
            .collect::<serde_json::Map<String, Value>>(),
        // What the last two halves did, whoever started them. A background run
        // that failed is visible here and nowhere else.
        "last_push": read_run(&conn, LAST_PUSH_KEY),
        "last_pull": read_run(&conn, LAST_PULL_KEY),
        // Whether the frontend has handed over a signed-in session. False means
        // the scheduler has nothing to run with, which is a different sentence
        // from "the last run failed".
        "endpoint_ready": endpoint_get().is_some(),
        "interval_secs": SYNC_INTERVAL_SECS,
    }))
}

/// Publish this device's changes. Blocking HTTP, so it runs off the main
/// thread: a synchronous command executes inside the webview IPC handler and an
/// unreachable server would otherwise freeze the whole UI (same reasoning as
/// `market::off_main`).
#[tauri::command]
pub async fn memory_sync_push(endpoint: SyncEndpoint) -> Result<PushReport, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let _g = super::write_lock().lock().unwrap_or_else(|e| e.into_inner());
        let conn = db::open()?;
        // Recorded whichever way it goes, including a failure that happens
        // before the transport even exists ("sync is locked on this device").
        // A "Sync now" that could not start is exactly what the status line has
        // to be able to say.
        let outcome = (|| {
            let dek = sync_dek(&endpoint.user_id)?;
            let since = read_watermark(&conn)?;
            let transport = SupabaseTransport::new(endpoint);
            push(&conn, &transport, &dek, since)
        })();
        record_push(&conn, false, outcome)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Delete this user's encrypted memory from the server and reset this device's
/// sync bookkeeping.
///
/// Deliberately NOT behind [`gate`]: turning sync off, or an admin disabling
/// it, must not be what stops someone deleting a copy of their own memory.
#[tauri::command]
pub async fn memory_sync_forget(endpoint: SyncEndpoint) -> Result<ForgetReport, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let _g = super::write_lock().lock().unwrap_or_else(|e| e.into_inner());
        let conn = db::open()?;
        let transport = SupabaseTransport::new(endpoint);
        forget(&conn, &transport)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Merge every other device's blobs into this graph.
#[tauri::command]
pub async fn memory_sync_pull(endpoint: SyncEndpoint) -> Result<PullReport, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let _g = super::write_lock().lock().unwrap_or_else(|e| e.into_inner());
        let conn = db::open()?;
        let outcome = (|| {
            let dek = sync_dek(&endpoint.user_id)?;
            let transport = SupabaseTransport::new(endpoint);
            pull(&conn, &transport, &dek)
        })();
        record_pull(&conn, false, outcome)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_env_lock;
    use std::path::Path;
    use std::sync::Mutex;

    // ── a fake blob store ───────────────────────────────────────────────────
    // Deliberately as strict as the server: no update policy there means a
    // repeated (device, stream, seq) is an error here too, so a bug that
    // reused a seq fails the test instead of silently eating history.
    #[derive(Default)]
    struct FakeTransport {
        blobs: Mutex<Vec<SyncBlob>>,
    }

    impl FakeTransport {
        fn count(&self) -> usize {
            self.blobs.lock().unwrap().len()
        }
    }

    impl SyncTransport for FakeTransport {
        fn head(&self, device_id: &str, stream: &str) -> Result<i64, String> {
            Ok(self
                .blobs
                .lock()
                .unwrap()
                .iter()
                .filter(|b| b.device_id == device_id && b.stream == stream)
                .map(|b| b.seq)
                .max()
                .unwrap_or(0))
        }

        fn put(&self, blob: &SyncBlob) -> Result<(), String> {
            let mut blobs = self.blobs.lock().unwrap();
            if blobs.iter().any(|b| {
                b.device_id == blob.device_id && b.stream == blob.stream && b.seq == blob.seq
            }) {
                return Err(format!("blob {}/{} already exists", blob.stream, blob.seq));
            }
            blobs.push(blob.clone());
            Ok(())
        }

        fn streams(&self, exclude_device: &str) -> Result<Vec<(String, String)>, String> {
            let mut out: Vec<(String, String)> = Vec::new();
            for blob in self.blobs.lock().unwrap().iter() {
                if blob.device_id == exclude_device {
                    continue;
                }
                let pair = (blob.device_id.clone(), blob.stream.clone());
                if !out.contains(&pair) {
                    out.push(pair);
                }
            }
            Ok(out)
        }

        fn fetch(
            &self,
            device_id: &str,
            stream: &str,
            after: i64,
            limit: usize,
        ) -> Result<Vec<SyncBlob>, String> {
            let mut hits: Vec<SyncBlob> = self
                .blobs
                .lock()
                .unwrap()
                .iter()
                .filter(|b| b.device_id == device_id && b.stream == stream && b.seq > after)
                .cloned()
                .collect();
            hits.sort_by_key(|b| b.seq);
            hits.truncate(limit);
            Ok(hits)
        }

        fn wipe_all(&self) -> Result<u64, String> {
            let mut blobs = self.blobs.lock().unwrap();
            let n = blobs.len() as u64;
            blobs.clear();
            Ok(n)
        }
    }

    /// A store that is up but refuses the delete — the offline / expired-token
    /// case, which must be reported rather than papered over.
    struct UnreachableStore<'a>(&'a FakeTransport);

    impl SyncTransport for UnreachableStore<'_> {
        fn head(&self, device_id: &str, stream: &str) -> Result<i64, String> {
            self.0.head(device_id, stream)
        }
        fn put(&self, blob: &SyncBlob) -> Result<(), String> {
            self.0.put(blob)
        }
        fn streams(&self, exclude_device: &str) -> Result<Vec<(String, String)>, String> {
            self.0.streams(exclude_device)
        }
        fn fetch(
            &self,
            device_id: &str,
            stream: &str,
            after: i64,
            limit: usize,
        ) -> Result<Vec<SyncBlob>, String> {
            self.0.fetch(device_id, stream, after, limit)
        }
        fn wipe_all(&self) -> Result<u64, String> {
            Err("memory sync unreachable: no route to host".into())
        }
    }

    /// The same store with the episodic stream hidden: the graph blobs have
    /// landed, the episodes have not. That is not a contrived state — the two
    /// streams have separate cursors, a pull is capped at [`PULL_BLOB_LIMIT`],
    /// and push skips episodes it cannot decrypt or cannot fit while still
    /// shipping their facts.
    struct GraphOnly<'a>(&'a FakeTransport);

    impl SyncTransport for GraphOnly<'_> {
        fn head(&self, device_id: &str, stream: &str) -> Result<i64, String> {
            self.0.head(device_id, stream)
        }
        fn put(&self, blob: &SyncBlob) -> Result<(), String> {
            self.0.put(blob)
        }
        fn streams(&self, exclude_device: &str) -> Result<Vec<(String, String)>, String> {
            Ok(self
                .0
                .streams(exclude_device)?
                .into_iter()
                .filter(|(_, stream)| stream == STREAM_GRAPH)
                .collect())
        }
        fn fetch(
            &self,
            device_id: &str,
            stream: &str,
            after: i64,
            limit: usize,
        ) -> Result<Vec<SyncBlob>, String> {
            if stream == STREAM_EPISODES {
                return Ok(Vec::new());
            }
            self.0.fetch(device_id, stream, after, limit)
        }
        fn wipe_all(&self) -> Result<u64, String> {
            self.0.wipe_all()
        }
    }

    // ── fixtures ────────────────────────────────────────────────────────────

    const DEK: [u8; 32] = [7u8; 32];

    /// A distinctive statement: the "no overwrite" assertions need a needle
    /// that cannot match by chance.
    const LOCAL_STATEMENT: &str = "amos prefers the terminal over the dashboard";
    const REMOTE_STATEMENT: &str = "amos prefers the dashboard over the terminal";

    /// One machine: its own HOME, so its own `graph.db` and its own
    /// `device.json`. Switching HOME is how a test plays two devices.
    fn machine(label: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir()
            .join(format!("even-memory-sync-{label}-{}", std::process::id()));
        // Clear only THIS module's state, never the HOME root. Other tests in
        // the same binary keep files under `$HOME/.even` (telegram's token
        // fallback), and wiping the root deletes them mid-run.
        let _ = std::fs::remove_dir_all(dir.join(".even").join("memory"));
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("HOME", &dir);
        dir
    }

    fn at(home: &Path) {
        std::env::set_var("HOME", home);
    }

    /// Open a machine's graph with sync turned on.
    fn open_synced(home: &Path) -> Connection {
        at(home);
        let conn = db::open().unwrap();
        conn.execute("INSERT OR REPLACE INTO settings(key, value) VALUES ('sync.enabled', 'true')", [])
            .unwrap();
        conn
    }

    #[allow(clippy::too_many_arguments)]
    fn seed_fact(
        conn: &Connection,
        id: &str,
        subject: &str,
        predicate: &str,
        object: Option<&str>,
        statement: &str,
        t_ingested: i64,
        t_invalid: Option<i64>,
    ) {
        conn.execute(
            "INSERT INTO facts(id, subject, predicate, object, statement, t_valid, t_invalid,
                               t_ingested, confidence, trust_tier, actor, decay_class,
                               invalidated_by, staged, enc)
             VALUES (?1, ?2, ?3, ?4, ?5, NULL, ?6, ?7, 0.9, 'user_stated', 'harvester',
                     'preference', NULL, 0, 0)",
            params![id, subject, predicate, object, statement, t_invalid, t_ingested],
        )
        .unwrap();
    }

    fn seed_entity(conn: &Connection, id: &str, name: &str, aliases: &[&str]) {
        conn.execute(
            "INSERT INTO entities(id, type, name, aliases, merged_into)
             VALUES (?1, 'person', ?2, ?3, NULL)",
            params![id, name, json!(aliases).to_string()],
        )
        .unwrap();
    }

    fn seed_episode(conn: &Connection, id: &str, ts: i64, origin: &str, text: &str) {
        conn.execute(
            "INSERT INTO episodes(id, ts, source, session, origin, kind, hash, text, attention, meta)
             VALUES (?1, ?2, 'terminal', 's', ?3, 'output', ?3, ?4, '{}', '{}')",
            params![id, ts, origin, text],
        )
        .unwrap();
        conn.execute("INSERT INTO episodes_fts(id, body) VALUES (?1, ?2)", params![id, text])
            .unwrap();
    }

    fn count(conn: &Connection, table: &str) -> i64 {
        conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0)).unwrap()
    }

    fn statement_of(conn: &Connection, id: &str) -> String {
        conn.query_row("SELECT statement FROM facts WHERE id = ?1", params![id], |r| r.get(0))
            .unwrap()
    }

    fn t_invalid_of(conn: &Connection, id: &str) -> Option<i64> {
        conn.query_row("SELECT t_invalid FROM facts WHERE id = ?1", params![id], |r| r.get(0))
            .unwrap()
    }

    // ── device identity ─────────────────────────────────────────────────────

    #[test]
    fn a_device_id_is_minted_once_and_never_changes() {
        let _env = test_env_lock();
        let home = machine("identity");
        let first = device_id().unwrap();
        assert!(valid_device_id(&first), "not a canonical uuid: {first}");
        assert_eq!(device_id().unwrap(), first, "the id must be stable across calls");
        assert!(device_path().exists());

        // A crash mid-write leaves junk; sync must not be wedged forever by it.
        std::fs::write(device_path(), "{ truncated").unwrap();
        let replaced = device_id().unwrap();
        assert!(valid_device_id(&replaced));
        assert_eq!(device_id().unwrap(), replaced, "the replacement is stable too");

        // A different machine gets a different identity.
        machine("identity-2");
        assert_ne!(device_id().unwrap(), replaced);
        at(&home);
        assert_eq!(device_id().unwrap(), replaced, "each HOME keeps its own id");
    }

    /// A copied `~/.even` gives two machines one id, and `streams()` excludes
    /// this device by id — so each would filter the other out and they would be
    /// invisible to each other forever, with no error anywhere.
    #[test]
    fn a_device_record_minted_on_another_host_is_re_minted_here() {
        let _env = test_env_lock();
        let _home = machine("cloned-home");
        let original = device_id().unwrap();
        let record = read_device_file(&device_path()).unwrap();
        assert!(!record.host.is_empty(), "a fresh record is bound to its host");
        assert_eq!(record.host, host_fingerprint());

        // Exactly what Migration Assistant, a Time Machine restore or a VM
        // clone leaves behind: the same uuid, a fingerprint from another host.
        write_device_file(
            &device_path(),
            &DeviceIdentity { host: "ffffffffffffffffffffffffffffffff".into(), ..record },
        )
        .unwrap();

        let reminted = device_id().unwrap();
        assert_ne!(reminted, original, "a record from another host must not keep its id");
        assert!(valid_device_id(&reminted), "not a canonical uuid: {reminted}");
        assert_eq!(device_id().unwrap(), reminted, "and the new id is stable from here on");
        assert_eq!(
            read_device_file(&device_path()).unwrap().host,
            host_fingerprint(),
            "the record is rebound to this host"
        );
    }

    /// The upgrade path. A record written before host binding has no `host` at
    /// all; adopting it must not fork an existing user's sync.
    #[test]
    fn a_device_record_from_before_host_binding_keeps_its_id() {
        let _env = test_env_lock();
        let _home = machine("legacy-record");
        std::fs::create_dir_all(db::memory_dir()).unwrap();
        std::fs::write(
            device_path(),
            r#"{"device_id":"11111111-2222-4333-8444-555555555555","created_ms":1}"#,
        )
        .unwrap();

        let id = device_id().unwrap();
        assert_eq!(id, "11111111-2222-4333-8444-555555555555", "an upgrade must not fork sync");
        assert_eq!(
            read_device_file(&device_path()).unwrap().host,
            host_fingerprint(),
            "but it is bound to this host from now on"
        );
        assert_eq!(device_id().unwrap(), id, "and stays put on the next call");
    }

    #[test]
    fn the_host_fingerprint_is_stable_and_opaque() {
        assert_eq!(host_fingerprint(), host_fingerprint(), "it must not move under us");
        assert_eq!(host_fingerprint().len(), 32, "128 bits of hex");
        assert!(host_fingerprint().chars().all(|c| c.is_ascii_hexdigit()));
        if let Some(host) = sysinfo::System::host_name() {
            let host = host.trim();
            if !host.is_empty() {
                assert!(
                    !host_fingerprint().contains(host),
                    "the hostname is usually a person's name; it must not be stored raw"
                );
            }
        }
    }

    // ── envelope ────────────────────────────────────────────────────────────

    #[test]
    fn a_blob_cannot_be_replayed_under_another_position_or_key() {
        let key = logical_key("dev-a", STREAM_GRAPH, 3);
        let sealed = seal(&DEK, &key, "the payload").unwrap();
        assert_eq!(open(&DEK, &key, &sealed).unwrap(), "the payload");
        assert!(!sealed.ciphertext.contains("payload"), "the blob must be ciphertext");

        // The logical key is the AAD, so every one of these fails.
        for wrong in [
            logical_key("dev-b", STREAM_GRAPH, 3),   // another device
            logical_key("dev-a", STREAM_EPISODES, 3), // another stream
            logical_key("dev-a", STREAM_GRAPH, 4),   // another position
        ] {
            assert!(open(&DEK, &wrong, &sealed).is_err(), "{wrong} must not open");
        }
        // And so does the wrong key.
        assert!(open(&[9u8; 32], &key, &sealed).is_err());

        // Tampering is caught by the GCM tag, not silently decoded.
        let mut tampered = sealed.clone();
        tampered.ciphertext = b64(&{
            let mut raw = b64_decode(&sealed.ciphertext).unwrap();
            raw[0] ^= 0xff;
            raw
        });
        assert!(open(&DEK, &key, &tampered).is_err());
    }

    // ── gates ───────────────────────────────────────────────────────────────

    #[test]
    fn sync_is_off_by_default_and_a_managed_policy_blocks_it_outright() {
        let _env = test_env_lock();
        let _home = machine("gates");
        let conn = db::open().unwrap();

        // Default: OFF. Memory does not leave the machine until asked.
        assert!(!sync_enabled(&conn).unwrap(), "sync must default to off");
        let unmanaged = crate::policy::Policy::default();
        let err = gate_with(&unmanaged, &conn).unwrap_err();
        assert!(err.contains("sync is off"), "unexpected error: {err}");

        // And with it off, both directions refuse before touching anything.
        let transport = FakeTransport::default();
        assert!(push(&conn, &transport, &DEK, 0).is_err());
        assert!(pull(&conn, &transport, &DEK).is_err());
        assert_eq!(transport.count(), 0, "a refused push must not upload");

        // Turned on by the user: allowed.
        conn.execute("INSERT INTO settings(key, value) VALUES ('sync.enabled', 'true')", [])
            .unwrap();
        assert!(gate_with(&unmanaged, &conn).is_ok());

        // A managed fleet outranks the user's own switch.
        let managed = crate::policy::Policy { sync_disabled: true, ..Default::default() };
        assert!(!sync_policy_gate(&managed));
        let err = gate_with(&managed, &conn).unwrap_err();
        assert!(err.contains("managed policy"), "unexpected error: {err}");
    }

    #[test]
    fn the_sync_enabled_setting_must_be_a_boolean() {
        let _env = test_env_lock();
        let _home = machine("setting");
        assert!(super::super::memory_settings_set("sync.enabled".into(), json!("yes")).is_err());
        assert!(super::super::memory_settings_set("sync.enabled".into(), json!(1)).is_err());
        super::super::memory_settings_set("sync.enabled".into(), json!(true)).unwrap();
        assert!(sync_enabled(&db::open().unwrap()).unwrap());
    }

    // ── round trip ──────────────────────────────────────────────────────────

    #[test]
    fn push_then_pull_round_trips_the_graph_to_another_device() {
        let _env = test_env_lock();
        install_test_dek(DEK);
        let transport = FakeTransport::default();

        // Device A: a small graph.
        let home_a = machine("rt-a");
        let a = open_synced(&home_a);
        seed_entity(&a, "ent_1", "Amos", &["amos"]);
        seed_fact(&a, "f_1", "ent_1", "prefers", Some("terminal"), LOCAL_STATEMENT, 1_000, None);
        seed_episode(&a, "ep_1", 900, "pane-1", "ran the migration");
        a.execute("INSERT INTO fact_sources(fact_id, episode_id) VALUES ('f_1', 'ep_1')", [])
            .unwrap();
        a.execute(
            "INSERT INTO edges(id, src, dst, rel, fact_id) VALUES ('edg_1','ent_1','ep_1','seen_in','f_1')",
            [],
        )
        .unwrap();
        let device_a = device_id().unwrap();

        let pushed = push(&a, &transport, &DEK, 0).unwrap();
        assert_eq!(pushed.device_id, device_a);
        assert_eq!(pushed.facts, 1);
        assert_eq!(pushed.entities, 1);
        assert_eq!(pushed.edges, 1);
        assert_eq!(pushed.fact_sources, 1);
        assert_eq!(pushed.episodes, 1);
        assert_eq!(pushed.blobs, 2, "one graph blob + one episode blob");
        assert!(pushed.watermark >= 1_000);

        // Nothing on the wire is readable without the key.
        for blob in transport.blobs.lock().unwrap().iter() {
            assert!(!blob.ciphertext.contains("Amos"));
            assert!(!blob.ciphertext.contains("terminal"));
            assert!(!blob.ciphertext.contains("migration"));
        }

        // Device B: empty, then pulls.
        let home_b = machine("rt-b");
        let b = open_synced(&home_b);
        let report = pull(&b, &transport, &DEK).unwrap();
        assert!(report.stalled.is_empty(), "stalled: {:?}", report.stalled);
        assert_eq!(report.facts_inserted, 1);
        assert_eq!(report.entities_inserted, 1);
        assert_eq!(report.edges_inserted, 1);
        assert_eq!(report.fact_sources_inserted, 1);
        assert_eq!(report.episodes_inserted, 1);

        assert_eq!(statement_of(&b, "f_1"), LOCAL_STATEMENT, "the statement survived the trip");
        let (name, aliases): (String, String) = b
            .query_row("SELECT name, aliases FROM entities WHERE id='ent_1'", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!(name, "Amos");
        assert!(aliases.contains("amos"));

        // A pulled episode is tagged with its origin and is NOT queued for the
        // local pipeline: the origin already extracted its facts and synced them.
        let (device, processed): (String, i64) = b
            .query_row("SELECT device, processed FROM episodes WHERE id='ep_1'", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!(device, device_a, "a pulled episode records where it came from");
        assert_eq!(processed, 1, "another device's episodes must not be re-extracted here");
        // Grep still finds it.
        let hits: i64 = b
            .query_row("SELECT COUNT(*) FROM episodes_fts WHERE episodes_fts MATCH 'migration'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(hits, 1, "pulled episodes must be searchable");

        clear_test_dek();
    }

    #[test]
    fn pulling_the_same_blobs_twice_changes_nothing() {
        let _env = test_env_lock();
        let transport = FakeTransport::default();

        let home_a = machine("idem-a");
        let a = open_synced(&home_a);
        seed_entity(&a, "ent_1", "Amos", &["amos"]);
        seed_fact(&a, "f_1", "ent_1", "prefers", Some("terminal"), LOCAL_STATEMENT, 1_000, None);
        seed_episode(&a, "ep_1", 900, "pane-1", "ran the migration");
        a.execute("INSERT INTO fact_sources(fact_id, episode_id) VALUES ('f_1', 'ep_1')", [])
            .unwrap();
        push(&a, &transport, &DEK, 0).unwrap();

        let home_b = machine("idem-b");
        let b = open_synced(&home_b);
        let first = pull(&b, &transport, &DEK).unwrap();
        assert_eq!(first.blobs_applied, 2);
        let after_first: Vec<i64> =
            ["facts", "entities", "episodes", "fact_sources", "episodes_fts"]
                .iter()
                .map(|t| count(&b, t))
                .collect();

        // Second pull with the cursor in place: nothing to fetch at all.
        let second = pull(&b, &transport, &DEK).unwrap();
        assert_eq!(second.blobs_applied, 0, "the cursor skips blobs already merged");

        // And with the cursor thrown away, the blobs re-apply as pure no-ops —
        // the cursor is an optimisation, the merge itself is what is idempotent.
        b.execute("DELETE FROM settings WHERE key = 'sync.cursors'", []).unwrap();
        let third = pull(&b, &transport, &DEK).unwrap();
        assert_eq!(third.blobs_applied, 2, "without a cursor the blobs are fetched again");
        assert_eq!(third.facts_inserted, 0, "and insert nothing");
        assert_eq!(third.episodes_inserted, 0);
        assert_eq!(third.entities_inserted, 0);
        assert_eq!(third.aliases_merged, 0);
        assert_eq!(third.facts_unchanged, 1);

        let after_third: Vec<i64> =
            ["facts", "entities", "episodes", "fact_sources", "episodes_fts"]
                .iter()
                .map(|t| count(&b, t))
                .collect();
        assert_eq!(after_first, after_third, "a repeated pull must not change a single row");
        assert_eq!(statement_of(&b, "f_1"), LOCAL_STATEMENT);

    }

    /// The seam between sync and retention. Retention's orphan sweep runs every
    /// few seconds and used to be a global `NOT IN`, so it could not tell an
    /// episode that EXPIRED from one that has not arrived yet — and it deleted
    /// the receipt, then the fact, and reported nothing.
    #[test]
    fn retention_cannot_reap_a_fact_whose_episode_is_still_in_flight() {
        let _env = test_env_lock();
        let transport = FakeTransport::default();

        let home_a = machine("inflight-a");
        let a = open_synced(&home_a);
        seed_fact(&a, "f_1", "ent_1", "prefers", Some("terminal"), LOCAL_STATEMENT, 1_000, None);
        seed_episode(&a, "ep_1", 900, "pane-1", "ran the migration");
        a.execute("INSERT INTO fact_sources(fact_id, episode_id) VALUES ('f_1', 'ep_1')", [])
            .unwrap();
        push(&a, &transport, &DEK, 0).unwrap();

        // Device B gets the graph stream. The episodic one is still in flight.
        let home_b = machine("inflight-b");
        let b = open_synced(&home_b);
        let report = pull(&b, &GraphOnly(&transport), &DEK).unwrap();
        assert_eq!(report.facts_inserted, 1);
        assert_eq!(report.fact_sources_inserted, 1);
        assert_eq!(report.episodes_inserted, 0, "the episode has not arrived");

        // B has an expired episode of its own, so the sweep really cascades.
        const DAY: i64 = 86_400_000;
        seed_episode(&b, "ep_old", now_ms() - 100 * DAY, "pane-b", "ancient");
        let sweep = crate::memory::retention::sweep_retention(&b).unwrap();
        assert_eq!(sweep.episodes_deleted, 1, "the expired episode still goes");
        assert_eq!(sweep.facts_deleted, 0, "the pulled fact is early, not orphaned");
        assert_eq!(count(&b, "facts"), 1, "a pulled fact must survive the sweep");
        assert_eq!(statement_of(&b, "f_1"), LOCAL_STATEMENT);
        assert_eq!(count(&b, "fact_sources"), 1, "and so must its receipt");

        // The episode lands on the next pull and finds its receipt waiting.
        let full = pull(&b, &transport, &DEK).unwrap();
        assert_eq!(full.episodes_inserted, 1);
        let joined: i64 = b
            .query_row(
                "SELECT COUNT(*) FROM fact_sources s JOIN episodes e ON e.id = s.episode_id
                  WHERE s.fact_id = 'f_1'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(joined, 1, "the fact is connected to its source again");
    }

    // ── the merge rules ─────────────────────────────────────────────────────

    #[test]
    fn invalidation_wins_over_a_valid_local_duplicate() {
        let _env = test_env_lock();
        let transport = FakeTransport::default();

        // A retracted the fact at t=2000.
        let home_a = machine("inv-a");
        let a = open_synced(&home_a);
        seed_fact(&a, "f_1", "s", "p", Some("o"), LOCAL_STATEMENT, 1_000, Some(2_000));
        a.execute("UPDATE facts SET invalidated_by = 'f_2' WHERE id = 'f_1'", []).unwrap();
        push(&a, &transport, &DEK, 0).unwrap();

        // B still believes it.
        let home_b = machine("inv-b");
        let b = open_synced(&home_b);
        seed_fact(&b, "f_1", "s", "p", Some("o"), LOCAL_STATEMENT, 1_000, None);
        assert_eq!(t_invalid_of(&b, "f_1"), None);

        let report = pull(&b, &transport, &DEK).unwrap();
        assert_eq!(report.facts_invalidated, 1);
        assert_eq!(report.facts_inserted, 0, "a known fact is not duplicated");
        assert_eq!(t_invalid_of(&b, "f_1"), Some(2_000), "the retraction must travel");
        let by: Option<String> = b
            .query_row("SELECT invalidated_by FROM facts WHERE id='f_1'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(by.as_deref(), Some("f_2"), "and so must its reason");
        assert_eq!(count(&b, "facts"), 1, "invalidating must not insert a second row");
        assert_eq!(statement_of(&b, "f_1"), LOCAL_STATEMENT, "and must not touch the text");

    }

    /// Two machines that both retracted the same fact, at different instants,
    /// used to keep their own `t_invalid` forever. Both agreed the fact was
    /// retracted and disagreed about when — so "was this true at 10:02" gave
    /// different answers on each machine, permanently. `t_invalid` is a
    /// bi-temporal coordinate, not a boolean.
    #[test]
    fn two_retractions_of_the_same_fact_converge_on_the_earliest() {
        let _env = test_env_lock();

        // Both directions, from the same fixture: whoever pulls, both land on
        // t=2000 / "f_early". If the rule were not deterministic, one of these
        // two runs would end somewhere else.
        for (label, local_t, local_by, remote_t, remote_by) in [
            ("earlier-arrives", 5_000_i64, "f_late", 2_000_i64, "f_early"),
            ("later-arrives", 2_000_i64, "f_early", 5_000_i64, "f_late"),
        ] {
            let transport = FakeTransport::default();
            let home_a = machine(&format!("conv-a-{label}"));
            let a = open_synced(&home_a);
            seed_fact(&a, "f_1", "s", "p", Some("o"), LOCAL_STATEMENT, 1_000, Some(remote_t));
            a.execute("UPDATE facts SET invalidated_by = ?1 WHERE id = 'f_1'", params![remote_by])
                .unwrap();
            push(&a, &transport, &DEK, 0).unwrap();

            let home_b = machine(&format!("conv-b-{label}"));
            let b = open_synced(&home_b);
            seed_fact(&b, "f_1", "s", "p", Some("o"), LOCAL_STATEMENT, 1_000, Some(local_t));
            b.execute("UPDATE facts SET invalidated_by = ?1 WHERE id = 'f_1'", params![local_by])
                .unwrap();

            pull(&b, &transport, &DEK).unwrap();
            let (t, by): (Option<i64>, Option<String>) = b
                .query_row("SELECT t_invalid, invalidated_by FROM facts WHERE id='f_1'", [], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
                .unwrap();
            assert_eq!(t, Some(2_000), "{label}: both machines must land on the earliest");
            assert_eq!(by.as_deref(), Some("f_early"), "{label}: and on its reason");
            assert_eq!(count(&b, "facts"), 1);
            assert_eq!(statement_of(&b, "f_1"), LOCAL_STATEMENT, "{label}: content untouched");

            // Converged, so re-applying the blob is a no-op in both directions.
            b.execute("DELETE FROM settings WHERE key = 'sync.cursors'", []).unwrap();
            let again = pull(&b, &transport, &DEK).unwrap();
            assert_eq!(t_invalid_of(&b, "f_1"), Some(2_000), "{label}: it must not oscillate");
            assert_eq!(again.facts_inserted, 0);
        }
    }

    /// Same instant on both sides, different reasons. Some rule has to break
    /// the tie or the two machines never agree; it is the smaller
    /// `invalidated_by`, computed identically on each.
    #[test]
    fn a_retraction_tie_is_broken_the_same_way_on_both_machines() {
        let _env = test_env_lock();
        for (label, local_by, remote_by, expected) in [
            ("remote-smaller", "f_zzz", "f_aaa", "f_aaa"),
            ("local-smaller", "f_aaa", "f_zzz", "f_aaa"),
        ] {
            let transport = FakeTransport::default();
            let home_a = machine(&format!("tie-a-{label}"));
            let a = open_synced(&home_a);
            seed_fact(&a, "f_1", "s", "p", Some("o"), LOCAL_STATEMENT, 1_000, Some(4_000));
            a.execute("UPDATE facts SET invalidated_by = ?1 WHERE id = 'f_1'", params![remote_by])
                .unwrap();
            push(&a, &transport, &DEK, 0).unwrap();

            let home_b = machine(&format!("tie-b-{label}"));
            let b = open_synced(&home_b);
            seed_fact(&b, "f_1", "s", "p", Some("o"), LOCAL_STATEMENT, 1_000, Some(4_000));
            b.execute("UPDATE facts SET invalidated_by = ?1 WHERE id = 'f_1'", params![local_by])
                .unwrap();

            pull(&b, &transport, &DEK).unwrap();
            let by: Option<String> = b
                .query_row("SELECT invalidated_by FROM facts WHERE id='f_1'", [], |r| r.get(0))
                .unwrap();
            assert_eq!(by.as_deref(), Some(expected), "{label}: the tie-break must not depend on who pulls");
            assert_eq!(t_invalid_of(&b, "f_1"), Some(4_000));
        }
    }

    #[test]
    fn a_retracted_local_fact_is_never_resurrected() {
        let _env = test_env_lock();
        let transport = FakeTransport::default();

        // A still believes it.
        let home_a = machine("res-a");
        let a = open_synced(&home_a);
        seed_fact(&a, "f_1", "s", "p", Some("o"), LOCAL_STATEMENT, 1_000, None);
        push(&a, &transport, &DEK, 0).unwrap();

        // B retracted it. A pull must not undo that.
        let home_b = machine("res-b");
        let b = open_synced(&home_b);
        seed_fact(&b, "f_1", "s", "p", Some("o"), LOCAL_STATEMENT, 1_000, Some(3_000));

        let report = pull(&b, &transport, &DEK).unwrap();
        assert_eq!(report.facts_inserted, 0);
        assert_eq!(report.facts_invalidated, 0);
        assert_eq!(
            t_invalid_of(&b, "f_1"),
            Some(3_000),
            "a still-valid remote copy must never clear a local retraction"
        );

    }

    #[test]
    fn a_remote_fact_never_overwrites_the_local_statement() {
        let _env = test_env_lock();
        let transport = FakeTransport::default();

        // Same fact identity (subject, predicate, object, t_ingested), different
        // text — the shape an edit on one device produces.
        let home_a = machine("stmt-a");
        let a = open_synced(&home_a);
        seed_fact(&a, "f_1", "s", "p", Some("o"), REMOTE_STATEMENT, 1_000, None);
        a.execute("UPDATE facts SET confidence = 0.1, trust_tier = 'dom' WHERE id='f_1'", [])
            .unwrap();
        push(&a, &transport, &DEK, 0).unwrap();

        let home_b = machine("stmt-b");
        let b = open_synced(&home_b);
        seed_fact(&b, "f_1", "s", "p", Some("o"), LOCAL_STATEMENT, 1_000, None);

        pull(&b, &transport, &DEK).unwrap();

        assert_eq!(
            statement_of(&b, "f_1"),
            LOCAL_STATEMENT,
            "the local statement is the local device's own record and is never rewritten"
        );
        let (confidence, tier): (f64, String) = b
            .query_row("SELECT confidence, trust_tier FROM facts WHERE id='f_1'", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert!((confidence - 0.9).abs() < f64::EPSILON, "confidence must not be rewritten");
        assert_eq!(tier, "user_stated", "trust tier must not be downgraded by a pull");
        assert_eq!(count(&b, "facts"), 1);

    }

    #[test]
    fn episodes_from_another_device_insert_without_touching_local_ones() {
        let _env = test_env_lock();
        let transport = FakeTransport::default();

        let home_a = machine("ep-a");
        let a = open_synced(&home_a);
        seed_episode(&a, "ep_remote", 900, "pane-a", "remote device output");
        push(&a, &transport, &DEK, 0).unwrap();
        let device_a = device_id().unwrap();

        let home_b = machine("ep-b");
        let b = open_synced(&home_b);
        seed_episode(&b, "ep_local", 800, "pane-b", "local device output");

        let report = pull(&b, &transport, &DEK).unwrap();
        assert_eq!(report.episodes_inserted, 1);
        assert_eq!(count(&b, "episodes"), 2, "both logs coexist");

        // The local row is untouched: same text, still local, still unprocessed
        // so the local pipeline will extract from it.
        let (text, device, processed): (String, String, i64) = b
            .query_row(
                "SELECT text, device, processed FROM episodes WHERE id='ep_local'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(text, "local device output");
        assert_eq!(device, "", "the local episode stays local");
        assert_eq!(processed, 0, "and stays in the local pipeline queue");

        let device: String = b
            .query_row("SELECT device FROM episodes WHERE id='ep_remote'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(device, device_a);

        // B pushes: only its OWN episode goes up, never the one it pulled.
        at(&home_b);
        let pushed = push(&b, &transport, &DEK, 0).unwrap();
        assert_eq!(pushed.episodes, 1, "a device re-uploads nobody else's log");
        let device_b = device_id().unwrap();
        let uploaded: Vec<String> = transport
            .blobs
            .lock()
            .unwrap()
            .iter()
            .filter(|blob| blob.device_id == device_b && blob.stream == STREAM_EPISODES)
            .map(|blob| {
                open(&DEK, &logical_key(&blob.device_id, &blob.stream, blob.seq), &blob.envelope())
                    .unwrap()
            })
            .collect();
        assert_eq!(uploaded.len(), 1);
        assert!(uploaded[0].contains("ep_local"));
        assert!(!uploaded[0].contains("ep_remote"), "a pulled episode must not be re-uploaded");

    }

    #[test]
    fn a_remote_row_whose_id_collides_with_a_different_local_row_is_dropped() {
        let _env = test_env_lock();
        let transport = FakeTransport::default();

        // Ids are a millisecond plus a per-process counter, so two machines CAN
        // mint the same one for unrelated rows. Merging them would be the worst
        // possible outcome: an invalidation landing on the wrong fact.
        let home_a = machine("coll-a");
        let a = open_synced(&home_a);
        // A's fact names the entity as its subject: an entity travels with the
        // facts that reference it (see `push`'s closure), so this is what puts
        // `ent_dup` on the wire at all.
        seed_fact(&a, "f_dup", "ent_dup", "p", Some("o"), REMOTE_STATEMENT, 1_000, Some(2_000));
        seed_entity(&a, "ent_dup", "Bergen", &["bergen"]);
        seed_episode(&a, "ep_dup", 900, "origin-a", "device A output");
        push(&a, &transport, &DEK, 0).unwrap();

        let home_b = machine("coll-b");
        let b = open_synced(&home_b);
        seed_fact(&b, "f_dup", "subject-B", "p", Some("o"), LOCAL_STATEMENT, 1_000, None);
        seed_entity(&b, "ent_dup", "Amos", &["amos"]);
        seed_episode(&b, "ep_dup", 800, "origin-b", "device B output");

        let report = pull(&b, &transport, &DEK).unwrap();
        assert_eq!(report.id_collisions, 3, "one per colliding table");
        assert_eq!(report.facts_invalidated, 0, "a collision must not invalidate anything");

        // Every local row is exactly as it was.
        assert_eq!(statement_of(&b, "f_dup"), LOCAL_STATEMENT);
        assert_eq!(t_invalid_of(&b, "f_dup"), None, "the wrong fact must never be retracted");
        let (name, aliases): (String, String) = b
            .query_row("SELECT name, aliases FROM entities WHERE id='ent_dup'", [], |r| {
                Ok((r.get(0)?, r.get(1)?))
            })
            .unwrap();
        assert_eq!(name, "Amos");
        assert!(!aliases.contains("bergen"), "aliases must not bleed into an unrelated entity");
        let text: String = b
            .query_row("SELECT text FROM episodes WHERE id='ep_dup'", [], |r| r.get(0)).unwrap();
        assert_eq!(text, "device B output");

    }

    #[test]
    fn a_pull_can_only_ever_add_rows() {
        let _env = test_env_lock();
        let transport = FakeTransport::default();

        // Device A publishes a graph that overlaps B's in every table.
        let home_a = machine("noloss-a");
        let a = open_synced(&home_a);
        seed_entity(&a, "ent_1", "Amos", &["amos"]);
        seed_fact(&a, "f_1", "ent_1", "prefers", Some("o"), REMOTE_STATEMENT, 1_000, Some(9_000));
        seed_episode(&a, "ep_a", 900, "origin-a", "A output");
        a.execute("INSERT INTO fact_sources(fact_id, episode_id) VALUES ('f_1','ep_a')", []).unwrap();
        push(&a, &transport, &DEK, 0).unwrap();

        let home_b = machine("noloss-b");
        let b = open_synced(&home_b);
        seed_entity(&b, "ent_1", "Amos", &["amos", "a."]);
        seed_entity(&b, "ent_local", "Kigali", &["kigali"]);
        seed_fact(&b, "f_1", "ent_1", "prefers", Some("o"), LOCAL_STATEMENT, 1_000, None);
        seed_fact(&b, "f_local", "ent_local", "hosts", None, "a fact only B has", 500, None);
        seed_episode(&b, "ep_b", 800, "origin-b", "B output");
        b.execute("INSERT INTO fact_sources(fact_id, episode_id) VALUES ('f_local','ep_b')", []).unwrap();

        let tables = ["facts", "entities", "episodes", "fact_sources", "edges"];
        let before: Vec<i64> = tables.iter().map(|t| count(&b, t)).collect();
        pull(&b, &transport, &DEK).unwrap();
        let after: Vec<i64> = tables.iter().map(|t| count(&b, t)).collect();
        for (i, table) in tables.iter().enumerate() {
            assert!(after[i] >= before[i], "{table} lost rows in a pull: {} -> {}", before[i], after[i]);
        }
        // B's own rows are all still there, verbatim.
        assert_eq!(statement_of(&b, "f_local"), "a fact only B has");
        assert_eq!(statement_of(&b, "f_1"), LOCAL_STATEMENT);
        assert_eq!(count(&b, "entities"), 2);
        let aliases: String = b
            .query_row("SELECT aliases FROM entities WHERE id='ent_1'", [], |r| r.get(0)).unwrap();
        assert!(aliases.contains("a."), "the local alias survived the union");

    }

    /// A hard delete used to leave no record, and the merge's unknown-id branch
    /// inserts whatever it does not recognise — so "deleted" and "never seen"
    /// were the same state and any blob still carrying the fact put it back.
    #[test]
    fn a_deleted_fact_is_not_resurrected_by_a_blob_that_still_carries_it() {
        let _env = test_env_lock();
        let transport = FakeTransport::default();

        // Device A publishes two facts.
        let home_a = machine("tomb-a");
        let a = open_synced(&home_a);
        seed_fact(&a, "f_keep", "s", "p", Some("o"), LOCAL_STATEMENT, 1_000, None);
        seed_fact(&a, "f_gone", "s", "p2", Some("o"), "the one the user deletes", 1_001, None);
        push(&a, &transport, &DEK, 0).unwrap();

        // Device B pulls both, then the user deletes one of them here.
        let home_b = machine("tomb-b");
        let b = open_synced(&home_b);
        assert_eq!(pull(&b, &transport, &DEK).unwrap().facts_inserted, 2);
        assert!(super::super::query::delete_fact(&b, "f_gone").unwrap());
        assert_eq!(count(&b, "facts"), 1);

        // The blob on the server still holds it. Re-applying it (a lost cursor,
        // a restored DB, a reinstall) must not undo the deletion.
        b.execute("DELETE FROM settings WHERE key = 'sync.cursors'", []).unwrap();
        let again = pull(&b, &transport, &DEK).unwrap();
        assert_eq!(again.facts_inserted, 0, "a deleted fact must not come back");
        assert_eq!(again.facts_refused_deleted, 1, "and the refusal is reported, not silent");
        assert_eq!(count(&b, "facts"), 1);
        assert_eq!(statement_of(&b, "f_keep"), LOCAL_STATEMENT, "the other fact is untouched");

        // Nor when the origin device retracts it and pushes the row again.
        a.execute("UPDATE facts SET t_invalid = 5000 WHERE id = 'f_gone'", []).unwrap();
        push(&a, &transport, &DEK, 0).unwrap();
        let third = pull(&b, &transport, &DEK).unwrap();
        assert_eq!(third.facts_inserted, 0);
        assert_eq!(count(&b, "facts"), 1, "an invalidated re-push is still a resurrection");

        // The tombstone is the id and a time, never a copy of the statement.
        let (id, ts): (String, i64) = b
            .query_row("SELECT id, ts FROM deleted_facts", [], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap();
        assert_eq!(id, "f_gone");
        assert!(ts > 0);
        // A tombstone must not become a second copy of the deleted fact. It
        // carries a CONTENT KEY (a hash) so a rejection survives re-derivation,
        // which mints a new row id every time; a hash cannot be read back into
        // the statement, so nothing the user deleted is retained.
        let readable: i64 = b
            .query_row(
                "SELECT COUNT(*) FROM deleted_facts
                  WHERE COALESCE(content_key,'') LIKE '%redis%'
                     OR COALESCE(content_key,'') LIKE '% %'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(readable, 0, "a tombstone must not retain readable content");
        let key_len: i64 = b
            .query_row(
                "SELECT COALESCE(LENGTH(content_key), 0) FROM deleted_facts LIMIT 1",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert!(key_len == 0 || key_len == 64, "the key is a sha256 digest, got {key_len}");
    }

    /// Rejecting a staged fact deletes it, so it has to leave a tombstone too —
    /// the staged row itself is never pushed, but the settled fact it came from
    /// may already be on another device.
    #[test]
    fn rejecting_a_staged_fact_leaves_a_tombstone() {
        let _env = test_env_lock();
        let _home = machine("tomb-staged");
        let conn = db::open().unwrap();
        seed_fact(&conn, "f_staged", "s", "p", Some("o"), LOCAL_STATEMENT, 1_000, None);
        conn.execute("UPDATE facts SET staged = 1 WHERE id = 'f_staged'", []).unwrap();
        drop(conn);

        super::super::query::memory_staged_decide("f_staged".into(), false).unwrap();

        let conn = db::open().unwrap();
        assert_eq!(count(&conn, "facts"), 0);
        assert_eq!(count(&conn, "deleted_facts"), 1, "a rejection is a deletion");
    }

    // ── forget ──────────────────────────────────────────────────────────────

    /// "Forget everything" cleared the local tables and left a complete
    /// encrypted copy on the server, which this machine's DEK still opens and
    /// the next pull would bring straight back.
    #[test]
    fn forgetting_deletes_the_cloud_copy_and_the_local_bookkeeping() {
        let _env = test_env_lock();
        let transport = FakeTransport::default();
        let home_a = machine("forget-a");
        let a = open_synced(&home_a);
        seed_fact(&a, "f_1", "s", "p", Some("o"), LOCAL_STATEMENT, 1_000, None);
        seed_episode(&a, "ep_1", 900, "pane-1", "ran the migration");
        let pushed = push(&a, &transport, &DEK, 0).unwrap();
        assert_eq!(pushed.blobs, 2);
        assert!(transport.count() > 0);
        assert!(read_watermark(&a).unwrap() > 0);

        let report = forget(&a, &transport).unwrap();
        assert!(report.cloud_cleared, "the server copy must go: {:?}", report.error);
        assert_eq!(report.blobs_deleted, 2);
        assert!(report.local_cleared);
        assert_eq!(transport.count(), 0, "nothing readable may be left on the server");

        // Bookkeeping is reset, so a later re-enable starts from scratch rather
        // than from a watermark that claims everything is already published.
        assert_eq!(read_watermark(&a).unwrap(), 0);
        assert!(read_cursors(&a).unwrap().is_empty());
        let (facts, episodes) = read_oversize(&a).unwrap();
        assert!(facts.is_empty() && episodes.is_empty());
    }

    /// Offline, or an expired token. The local half is this machine's to clear
    /// either way, but the report must not pretend the copy is gone.
    #[test]
    fn a_forget_that_cannot_reach_the_server_says_so_instead_of_claiming_a_wipe() {
        let _env = test_env_lock();
        let transport = FakeTransport::default();
        let home_a = machine("forget-offline");
        let a = open_synced(&home_a);
        seed_fact(&a, "f_1", "s", "p", Some("o"), LOCAL_STATEMENT, 1_000, None);
        push(&a, &transport, &DEK, 0).unwrap();

        let report = forget(&a, &UnreachableStore(&transport)).unwrap();
        assert!(!report.cloud_cleared, "an unreachable server is not a wipe");
        assert!(report.error.is_some(), "and the reason must be reported");
        assert_eq!(report.blobs_deleted, 0);
        assert!(report.local_cleared, "the local half still goes");
        assert!(transport.count() > 0, "the copy really is still there");
        assert_eq!(read_watermark(&a).unwrap(), 0);
    }

    // ── status ──────────────────────────────────────────────────────────────

    /// Status is read by the settings UI on every visit. Minting a sync
    /// identity for a machine that has never turned sync on is not something
    /// looking at a settings pane should do.
    #[test]
    fn status_does_not_mint_a_device_id_while_sync_is_off() {
        let _env = test_env_lock();
        let _home = machine("status-off");
        let _conn = db::open().unwrap();

        let status = memory_sync_status().unwrap();
        assert_eq!(status["enabled"], json!(false));
        assert!(
            status["device_id"].is_null(),
            "no identity on a machine that never opted in (null, not an empty string)"
        );
        assert!(!device_path().exists(), "and no file was written either");

        // Once the user turns it on, an identity is warranted.
        let conn = db::open().unwrap();
        conn.execute("INSERT OR REPLACE INTO settings(key, value) VALUES ('sync.enabled', 'true')", [])
            .unwrap();
        let status = memory_sync_status().unwrap();
        assert_eq!(status["enabled"], json!(true));
        let minted = status["device_id"].as_str().unwrap().to_string();
        assert!(valid_device_id(&minted), "not a canonical uuid: {minted}");

        // And an existing id is still reported after sync is switched back off:
        // it exists, hiding it would be a different lie.
        conn.execute("INSERT OR REPLACE INTO settings(key, value) VALUES ('sync.enabled', 'false')", [])
            .unwrap();
        assert_eq!(memory_sync_status().unwrap()["device_id"], json!(minted));
    }

    // ── what push refuses to send ───────────────────────────────────────────

    #[test]
    fn staged_facts_are_never_pushed() {
        let _env = test_env_lock();
        let transport = FakeTransport::default();
        let home_a = machine("staged-a");
        let a = open_synced(&home_a);
        seed_fact(&a, "f_settled", "s", "p", Some("o"), LOCAL_STATEMENT, 1_000, None);
        seed_fact(&a, "f_staged", "s", "p2", Some("o"), "awaiting review", 1_000, None);
        a.execute("UPDATE facts SET staged = 1 WHERE id = 'f_staged'", []).unwrap();

        let pushed = push(&a, &transport, &DEK, 0).unwrap();
        assert_eq!(pushed.facts, 1, "only the settled fact travels");

        // Rejecting a staged fact DELETES it, so a staged fact on the wire could
        // be pulled back after the user said no. It must never leave.
        let home_b = machine("staged-b");
        let b = open_synced(&home_b);
        pull(&b, &transport, &DEK).unwrap();
        assert_eq!(count(&b, "facts"), 1);
        assert_eq!(statement_of(&b, "f_settled"), LOCAL_STATEMENT);

    }

    #[test]
    fn a_row_this_device_cannot_decrypt_is_skipped_not_pushed_as_a_placeholder() {
        let _env = test_env_lock();
        let transport = FakeTransport::default();
        let home_a = machine("lostkey-a");
        let a = open_synced(&home_a);
        crypt::clear_test_key(); // no key on this machine

        seed_fact(&a, "f_ok", "s", "p", Some("o"), LOCAL_STATEMENT, 1_000, None);
        // A row encrypted under a key this machine no longer has.
        seed_fact(&a, "f_lost", "s", "p2", Some("o"), "enc:v1:AAAAAAAAAAAAAAAAAAAAAAAA", 1_000, None);
        a.execute("UPDATE facts SET enc = 1 WHERE id = 'f_lost'", []).unwrap();

        let pushed = push(&a, &transport, &DEK, 0).unwrap();
        assert_eq!(pushed.unreadable_skipped, 1);
        assert_eq!(pushed.facts, 1, "only the readable fact travels");

        // The other device gets the readable fact and no apology text.
        let home_b = machine("lostkey-b");
        let b = open_synced(&home_b);
        pull(&b, &transport, &DEK).unwrap();
        assert_eq!(count(&b, "facts"), 1);
        assert_eq!(statement_of(&b, "f_ok"), LOCAL_STATEMENT);
        let placeholders: i64 = b
            .query_row(
                "SELECT COUNT(*) FROM facts WHERE statement = ?1",
                params![crypt::UNREADABLE_PLACEHOLDER],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(placeholders, 0, "the placeholder must never reach another device");

    }

    // ── streams, cursors, watermarks ────────────────────────────────────────

    #[test]
    fn a_push_resumes_from_its_watermark_and_appends_after_the_servers_head() {
        let _env = test_env_lock();
        let transport = FakeTransport::default();
        let home_a = machine("wm-a");
        let a = open_synced(&home_a);
        seed_fact(&a, "f_1", "s", "p", Some("o"), LOCAL_STATEMENT, 1_000, None);

        let first = push(&a, &transport, &DEK, 0).unwrap();
        assert_eq!(first.facts, 1);
        assert_eq!(first.watermark, 1_000);
        assert_eq!(read_watermark(&a).unwrap(), 1_000, "the watermark is persisted");

        // Nothing new: no blob at all.
        let second = push(&a, &transport, &DEK, first.watermark + 1).unwrap();
        assert_eq!(second.blobs, 0);
        assert_eq!(transport.count(), 1);

        // A newer fact appends at the next seq rather than overwriting seq 1.
        seed_fact(&a, "f_2", "s", "p2", Some("o"), "a later fact", 2_000, None);
        let third = push(&a, &transport, &DEK, first.watermark + 1).unwrap();
        assert_eq!(third.facts, 1);
        assert_eq!(third.watermark, 2_000);
        let seqs: Vec<i64> = transport
            .blobs
            .lock()
            .unwrap()
            .iter()
            .filter(|b| b.stream == STREAM_GRAPH)
            .map(|b| b.seq)
            .collect();
        assert_eq!(seqs, vec![1, 2], "blobs append; a seq is never reused");

    }

    /// Oversize is discovered during chunking, which happens after the row has
    /// been consumed from the watermark-ordered scan — so the counter used to
    /// tick AFTER the watermark had already moved past the row, and it was
    /// never selected again. The row was gone from sync with only a bare count
    /// to show for it.
    #[test]
    fn an_oversize_row_is_kept_on_a_retry_list_not_lost_behind_the_watermark() {
        let _env = test_env_lock();
        let transport = FakeTransport::default();
        let home_a = machine("oversize-a");
        let a = open_synced(&home_a);
        let device_a = device_id().unwrap();

        let huge = "x".repeat(BLOB_PLAINTEXT_BUDGET + 1);
        seed_fact(&a, "f_huge", "s", "p", Some("o"), &huge, 1_000, None);
        seed_fact(&a, "f_ok", "s", "p2", Some("o"), LOCAL_STATEMENT, 1_001, None);

        let first = push(&a, &transport, &DEK, 0).unwrap();
        assert_eq!(first.oversize_skipped, 1);
        assert_eq!(first.oversize_ids, vec!["f_huge".to_string()], "the id must be named");
        assert_eq!(first.facts, 1, "the row that fits still ships");
        assert!(first.watermark >= 1_001, "and the watermark moved past the skipped row");
        assert!(!shipped_fact_ids(&transport, &device_a).contains("f_huge"));

        // The list is persisted, so it survives a restart.
        let (pending, episodes) = read_oversize(&a).unwrap();
        assert_eq!(pending, vec!["f_huge".to_string()]);
        assert!(episodes.is_empty());

        // The statement is edited down. Push from a watermark well past this
        // row: only the retry list can bring it back now.
        a.execute("UPDATE facts SET statement = 'trimmed' WHERE id = 'f_huge'", []).unwrap();
        let second = push(&a, &transport, &DEK, first.watermark + 1).unwrap();
        assert_eq!(second.oversize_skipped, 0);
        assert_eq!(second.facts, 1, "the retried row is the only thing left to send");
        assert!(
            shipped_fact_ids(&transport, &device_a).contains("f_huge"),
            "a row skipped for size must still be able to ship later"
        );

        // And it leaves the list by itself once it has shipped.
        let (pending, _) = read_oversize(&a).unwrap();
        assert!(pending.is_empty(), "a shipped row must not be retried forever");
        let stored: i64 = a
            .query_row("SELECT COUNT(*) FROM settings WHERE key='sync.oversize'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(stored, 0, "an empty list is removed, not left as an empty object");
    }

    /// A device's stream is contiguous by construction, so a seq that is not the
    /// expected next one means a blob is GONE — the migration grants a DELETE
    /// policy and rows can be lost to a restore or an account operation. The
    /// pull used to take whatever seq came back, move the cursor past the hole,
    /// and never mention it.
    #[test]
    fn a_missing_blob_is_reported_as_a_gap_instead_of_silently_stepped_over() {
        let _env = test_env_lock();
        let transport = FakeTransport::default();

        let home_a = machine("gap-a");
        let a = open_synced(&home_a);
        for (i, id) in ["f_1", "f_2", "f_3"].iter().enumerate() {
            let t = 1_000 * (i as i64 + 1);
            seed_fact(&a, id, "s", "p", Some(id), LOCAL_STATEMENT, t, None);
            push(&a, &transport, &DEK, t).unwrap();
        }
        let seqs: Vec<i64> =
            transport.blobs.lock().unwrap().iter().map(|b| b.seq).collect();
        assert_eq!(seqs, vec![1, 2, 3], "three blobs, one per push");

        // What a DELETE on the server leaves behind.
        transport.blobs.lock().unwrap().retain(|b| b.seq != 2);

        let home_b = machine("gap-b");
        let b = open_synced(&home_b);
        let report = pull(&b, &transport, &DEK).unwrap();
        assert_eq!(report.blobs_applied, 2, "the surviving blobs still apply");
        assert_eq!(report.gaps.len(), 1, "the hole must be reported: {:?}", report.gaps);
        assert!(report.gaps[0].contains("blob 2"), "unhelpful gap: {}", report.gaps[0]);
        assert!(report.stalled.is_empty(), "a hole is not something a retry fixes");
        assert_eq!(count(&b, "facts"), 2, "f_2 went with its blob");

        // Reported once, at the moment it is observed — not on every pull
        // thereafter, which would be noise rather than information.
        let second = pull(&b, &transport, &DEK).unwrap();
        assert_eq!(second.blobs_applied, 0);
        assert!(second.gaps.is_empty());
    }

    /// Every fact id that actually reached the wire, decoded back out of the
    /// blobs. "The report said it pushed" is not the same claim.
    fn shipped_fact_ids(
        transport: &FakeTransport,
        device: &str,
    ) -> std::collections::BTreeSet<String> {
        let mut out = std::collections::BTreeSet::new();
        for blob in transport.blobs.lock().unwrap().iter() {
            if blob.device_id != device || blob.stream != STREAM_GRAPH {
                continue;
            }
            let key = logical_key(&blob.device_id, &blob.stream, blob.seq);
            let plain = open(&DEK, &key, &blob.envelope()).unwrap();
            let payload: WirePayload = serde_json::from_str(&plain).unwrap();
            for fact in payload.facts {
                out.insert(fact.id);
            }
        }
        out
    }

    /// The two-clocks bug. The fact query orders by `t_ingested`, but the
    /// watermark used to be a max over `t_ingested` AND `t_invalid`. One old
    /// fact retracted a moment ago, sitting anywhere in the first 4000 rows,
    /// dragged the watermark to ~now — and every fact past position 4000 was
    /// never selected again. First sync of a big graph, tail gone, silently.
    #[test]
    fn a_truncated_push_ships_its_tail_even_when_an_old_fact_was_just_retracted() {
        let _env = test_env_lock();
        let transport = FakeTransport::default();
        let home_a = machine("twoclocks-a");
        let a = open_synced(&home_a);
        let device_a = device_id().unwrap();

        // More facts than one push can carry, ascending in ingestion order.
        const EXTRA: i64 = 200;
        let total = PUSH_ROW_CAP as i64 + EXTRA;
        a.execute_batch("BEGIN").unwrap();
        for i in 0..total {
            seed_fact(
                &a,
                &format!("f_{i:05}"),
                "ent_1",
                "prefers",
                Some("terminal"),
                LOCAL_STATEMENT,
                1_000 + i,
                None,
            );
        }
        a.execute_batch("COMMIT").unwrap();

        // One of the OLDEST rows was retracted recently. Its `t_ingested` keeps
        // it at the front of the batch; its `t_invalid` is far in the future.
        const RETRACTED_AT: i64 = 9_000_000;
        a.execute("UPDATE facts SET t_invalid = ?1 WHERE id = 'f_00003'", params![RETRACTED_AT])
            .unwrap();

        let first = push(&a, &transport, &DEK, 0).unwrap();
        assert!(first.more, "a graph this size cannot fit one push");
        assert_eq!(first.facts, PUSH_ROW_CAP as u64);
        assert!(
            first.watermark < RETRACTED_AT,
            "a truncated push must not advance past the rows it did not send \
             (watermark {} leapt to the retraction instant)",
            first.watermark
        );

        let second = push(&a, &transport, &DEK, first.watermark).unwrap();
        assert!(!second.more, "the tail fits in the second push");

        let shipped = shipped_fact_ids(&transport, &device_a);
        assert_eq!(
            shipped.len() as i64,
            total,
            "every fact must eventually reach the wire; {} of {total} did",
            shipped.len()
        );
        assert!(shipped.contains(&format!("f_{:05}", total - 1)), "the very last fact shipped");
    }

    #[test]
    fn a_blob_that_cannot_be_opened_stalls_its_stream_instead_of_skipping_data() {
        let _env = test_env_lock();
        let transport = FakeTransport::default();
        let home_a = machine("stall-a");
        let a = open_synced(&home_a);
        seed_fact(&a, "f_1", "s", "p", Some("o"), LOCAL_STATEMENT, 1_000, None);
        push(&a, &transport, &DEK, 0).unwrap();

        let home_b = machine("stall-b");
        let b = open_synced(&home_b);
        // The wrong key cached on this machine: skipping ahead would silently
        // drop real memory, so the stream must stall with its cursor intact.
        let report = pull(&b, &transport, &[3u8; 32]).unwrap();
        assert_eq!(report.blobs_applied, 0);
        assert_eq!(count(&b, "facts"), 0);
        assert!(!report.stalled.is_empty(), "a stall must be reported, not swallowed");
        assert!(read_cursors(&b).unwrap().is_empty(), "the cursor must not advance past it");

        // With the right key, the same blobs merge normally.
        let good = pull(&b, &transport, &DEK).unwrap();
        assert!(good.stalled.is_empty());
        assert_eq!(count(&b, "facts"), 1);

    }

    #[test]
    fn status_reports_without_minting_an_identity_or_syncing_anything() {
        let _env = test_env_lock();
        let _home = machine("status");
        let status = memory_sync_status().unwrap();
        assert_eq!(status["enabled"], false);
        assert_eq!(status["watermark"], 0);
        assert!(status["device_id"].is_null(), "a status read must not mint an identity");
        assert!(!device_path().exists(), "and must not write device.json");

        // The id appears once something actually syncs.
        let _ = device_id().unwrap();
        assert!(memory_sync_status().unwrap()["device_id"].is_string());
    }

    /// Publish a payload as if it came from another device, so a test can put
    /// an arbitrary (or hostile) blob on the wire without a second machine.
    fn publish(transport: &FakeTransport, device: &str, stream: &str, seq: i64, payload: &WirePayload) {
        let key = logical_key(device, stream, seq);
        let sealed = seal(&DEK, &key, &serde_json::to_string(payload).unwrap()).unwrap();
        transport
            .put(&SyncBlob {
                device_id: device.to_string(),
                stream: stream.to_string(),
                seq,
                ciphertext: sealed.ciphertext,
                nonce: sealed.nonce,
                row_count: payload.rows(),
            })
            .unwrap();
    }

    const OTHER_DEVICE: &str = "11111111-1111-4111-8111-111111111111";

    fn wire_fact(id: &str, predicate: &str, statement: &str, tier: &str) -> WireFact {
        WireFact {
            id: id.into(),
            subject: "s".into(),
            predicate: predicate.into(),
            object: Some("o".into()),
            statement: statement.into(),
            t_valid: None,
            t_invalid: None,
            t_ingested: 1_000,
            confidence: 0.9,
            trust_tier: tier.into(),
            actor: "harvester".into(),
            decay_class: "preference".into(),
            invalidated_by: None,
        }
    }

    #[test]
    fn a_row_the_local_schema_refuses_is_dropped_and_counted_not_lost_silently() {
        let _env = test_env_lock();
        let transport = FakeTransport::default();

        // A trust tier this build's CHECK constraint does not know, as a newer
        // Even (or a corrupted blob) could send. `INSERT OR IGNORE` reports a
        // CHECK violation as Ok(0) rather than an error, so a naive reading of
        // the rowcount would report the row as merged when it was refused.
        let payload = WirePayload {
            v: WIRE_VERSION,
            facts: vec![
                wire_fact("f_bad", "p", "from a build that knows more tiers", "telepathy"),
                wire_fact("f_good", "p2", LOCAL_STATEMENT, "user_stated"),
            ],
            ..Default::default()
        };
        publish(&transport, OTHER_DEVICE, STREAM_GRAPH, 1, &payload);

        let home_b = machine("reject-b");
        let b = open_synced(&home_b);
        let report = pull(&b, &transport, &DEK).unwrap();
        assert_eq!(report.rejected, 1, "the refused row must be counted");
        assert_eq!(report.facts_inserted, 1, "and must not be reported as inserted");
        // One bad row does not wedge the blob: its neighbour still merged.
        assert_eq!(count(&b, "facts"), 1);
        assert_eq!(statement_of(&b, "f_good"), LOCAL_STATEMENT);
        assert!(report.stalled.is_empty(), "one bad row must not stall the stream");
    }

    #[test]
    fn a_payload_from_a_newer_even_stalls_rather_than_being_half_understood() {
        let _env = test_env_lock();
        let transport = FakeTransport::default();
        let payload = WirePayload {
            v: WIRE_VERSION + 1,
            facts: vec![wire_fact("f_future", "p", LOCAL_STATEMENT, "user_stated")],
            ..Default::default()
        };
        publish(&transport, OTHER_DEVICE, STREAM_GRAPH, 1, &payload);

        let home_b = machine("newer-b");
        let b = open_synced(&home_b);
        let report = pull(&b, &transport, &DEK).unwrap();
        assert_eq!(report.blobs_applied, 0);
        assert_eq!(count(&b, "facts"), 0, "a payload we do not understand is not half-applied");
        assert!(
            report.stalled.iter().any(|s| s.contains("newer Even")),
            "unexpected: {:?}",
            report.stalled
        );
        // Same stance as `db::run_migrations` on a newer schema: refuse, and
        // keep the cursor so an upgraded build can still merge it.
        assert!(read_cursors(&b).unwrap().is_empty());
    }

    #[test]
    fn a_pull_that_stops_at_its_blob_limit_says_so() {
        let _env = test_env_lock();
        let transport = FakeTransport::default();
        // One more blob than a single pull will take.
        for seq in 1..=(PULL_BLOB_LIMIT as i64 + 1) {
            let payload = WirePayload {
                v: WIRE_VERSION,
                facts: vec![wire_fact(&format!("f_{seq}"), &format!("p{seq}"), LOCAL_STATEMENT, "user_stated")],
                ..Default::default()
            };
            publish(&transport, OTHER_DEVICE, STREAM_GRAPH, seq, &payload);
        }

        let home_b = machine("limit-b");
        let b = open_synced(&home_b);
        let first = pull(&b, &transport, &DEK).unwrap();
        assert_eq!(first.blobs_applied, PULL_BLOB_LIMIT as u64);
        assert!(first.more, "a caller must be able to tell it stopped early");

        // Calling again finishes the job, and then says so.
        let second = pull(&b, &transport, &DEK).unwrap();
        assert_eq!(second.blobs_applied, 1);
        assert!(!second.more, "nothing left to fetch");
        assert_eq!(count(&b, "facts"), PULL_BLOB_LIMIT as i64 + 1);
    }

    #[test]
    fn a_device_never_pulls_its_own_blobs() {
        let _env = test_env_lock();
        let transport = FakeTransport::default();
        let home_a = machine("self-a");
        let a = open_synced(&home_a);
        seed_fact(&a, "f_1", "s", "p", Some("o"), LOCAL_STATEMENT, 1_000, None);
        push(&a, &transport, &DEK, 0).unwrap();

        let report = pull(&a, &transport, &DEK).unwrap();
        assert_eq!(report.blobs_applied, 0, "a device's own stream is not news to it");
        assert_eq!(count(&a, "facts"), 1);

    }

    // ── the scheduler ───────────────────────────────────────────────────────

    /// A store that is reachable for nothing. The scheduler must survive it on
    /// every call, and say so, without ever refusing to try again.
    struct DeadTransport;

    impl SyncTransport for DeadTransport {
        fn head(&self, _device_id: &str, _stream: &str) -> Result<i64, String> {
            Err("memory sync unreachable: connection refused".into())
        }
        fn put(&self, _blob: &SyncBlob) -> Result<(), String> {
            Err("memory sync unreachable: connection refused".into())
        }
        fn streams(&self, _exclude_device: &str) -> Result<Vec<(String, String)>, String> {
            Err("memory sync unreachable: connection refused".into())
        }
        fn fetch(
            &self,
            _device_id: &str,
            _stream: &str,
            _after: i64,
            _limit: usize,
        ) -> Result<Vec<SyncBlob>, String> {
            Err("memory sync unreachable: connection refused".into())
        }
        fn wipe_all(&self) -> Result<u64, String> {
            Err("memory sync unreachable: connection refused".into())
        }
    }

    #[test]
    fn the_scheduler_runs_only_when_enabled_allowed_and_idle() {
        let _env = test_env_lock();
        let _home = machine("sched-gate");
        let conn = db::open().unwrap();
        let allowed = crate::policy::Policy::default();
        let managed = crate::policy::Policy { sync_disabled: true, ..Default::default() };

        // Off by default: idle or not, allowed or not, nothing runs.
        assert!(!scheduler_should_run(&allowed, &conn, true), "off by default");
        assert!(!scheduler_should_run(&allowed, &conn, false));

        conn.execute("INSERT INTO settings(key, value) VALUES ('sync.enabled', 'true')", [])
            .unwrap();

        // On, allowed, and the machine is idle: the one case that runs.
        assert!(scheduler_should_run(&allowed, &conn, true));
        // Busy machine: wait for it to go quiet.
        assert!(!scheduler_should_run(&allowed, &conn, false), "a busy machine is not synced");
        // An admin ban outranks the user's own switch, idle or not.
        assert!(!scheduler_should_run(&managed, &conn, true), "policy blocks a scheduled run");
        assert!(!scheduler_should_run(&managed, &conn, false));

        // And turning it back off takes effect immediately, without a restart:
        // the gate re-reads the setting on every pass.
        conn.execute("UPDATE settings SET value = 'false' WHERE key = 'sync.enabled'", [])
            .unwrap();
        assert!(!scheduler_should_run(&allowed, &conn, true));
    }

    #[test]
    fn a_dead_transport_is_recorded_and_the_next_run_still_happens() {
        let _env = test_env_lock();
        let home = machine("sched-dead");
        let conn = open_synced(&home);
        seed_fact(&conn, "f_1", "s", "p", Some("o"), LOCAL_STATEMENT, 1_000, None);

        // Two cycles against a store that answers nothing. Neither panics,
        // neither poisons the next one, and the watermark never advances past
        // rows that were never published.
        for pass in 1..=2 {
            let (pushed, pulled) = run_once(&conn, &DeadTransport, &DEK, true);
            assert!(pushed.is_err(), "pass {pass}: a dead store cannot accept a push");
            assert!(pulled.is_err(), "pass {pass}: nor serve a pull");
            assert_eq!(read_watermark(&conn).unwrap(), 0, "pass {pass}: nothing shipped");
        }

        // The failure is in the status the settings pane reads, not only in a
        // log nobody sees.
        let failed = read_run(&conn, LAST_PUSH_KEY).expect("a failed push is still a recorded run");
        assert!(!failed.ok);
        assert!(failed.scheduled, "a background run says it was a background run");
        assert!(
            failed.error.unwrap_or_default().contains("unreachable"),
            "the reason has to survive to the UI"
        );
        assert!(!read_run(&conn, LAST_PULL_KEY).unwrap().ok);

        // The server comes back. Nothing had to be reset by hand: the same
        // loop, the next tick, and the backlog goes out.
        let live = FakeTransport::default();
        let (pushed, pulled) = run_once(&conn, &live, &DEK, true);
        let pushed = pushed.expect("a recovered store accepts the backlog");
        assert_eq!(pushed.facts, 1, "the fact the dead passes could not send");
        assert!(pulled.is_ok());
        assert!(read_watermark(&conn).unwrap() >= 1_000, "the watermark moves once rows are out");

        let ok = read_run(&conn, LAST_PUSH_KEY).unwrap();
        assert!(ok.ok, "a success replaces the failure");
        assert_eq!(ok.facts, 1);
        assert_eq!(ok.error, None, "no stale error left behind");
    }

    #[test]
    fn a_manual_run_and_a_scheduled_one_are_distinguishable() {
        let _env = test_env_lock();
        let home = machine("sched-manual");
        let conn = open_synced(&home);
        let transport = FakeTransport::default();

        run_once(&conn, &transport, &DEK, false);
        assert!(!read_run(&conn, LAST_PUSH_KEY).unwrap().scheduled, "the user pressed this one");

        run_once(&conn, &transport, &DEK, true);
        assert!(read_run(&conn, LAST_PUSH_KEY).unwrap().scheduled);
    }

    #[test]
    fn forgetting_the_cloud_copy_clears_the_run_history_too() {
        let _env = test_env_lock();
        let home = machine("sched-forget");
        let conn = open_synced(&home);
        seed_fact(&conn, "f_1", "s", "p", Some("o"), LOCAL_STATEMENT, 1_000, None);
        let transport = FakeTransport::default();
        run_once(&conn, &transport, &DEK, true);
        assert!(read_run(&conn, LAST_PUSH_KEY).is_some());

        forget(&conn, &transport).unwrap();
        assert!(
            read_run(&conn, LAST_PUSH_KEY).is_none(),
            "'pushed 1 fact' describes a copy that no longer exists"
        );
        assert!(read_run(&conn, LAST_PULL_KEY).is_none());
    }

    #[test]
    fn a_long_error_is_bounded_before_it_reaches_the_settings_table() {
        let run = SyncRun::failed(1, true, &"x".repeat(5_000));
        let stored = run.error.unwrap();
        assert!(stored.chars().count() <= RUN_ERROR_CAP + 1, "got {} chars", stored.chars().count());
        assert!(stored.ends_with('…'), "a truncated message says it was truncated");
    }
}
