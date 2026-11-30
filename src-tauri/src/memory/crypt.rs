//! Encryption at rest for Even Memory (WP10, rebuilt in WP17).
//!
//! The memory graph (`~/.even/memory/graph.db`) holds distilled personal facts.
//! This module owns the KEY. The database FILE is what that key encrypts:
//! `db::open` hands the key to SQLCipher, which encrypts every page — tables,
//! indexes, and the `episodes_fts` FTS5 index with them. See [`db`] for the
//! open path and the plaintext-to-encrypted conversion.
//!
//! [`db`]: crate::memory::db
//!
//! ## Why the whole file, and not the columns
//!
//! WP10 encrypted three text columns (`episodes.text`, `facts.statement`,
//! `quarantine.excerpt`) with AES-256-GCM. A review found that near-worthless,
//! and it was right:
//!
//!   - `episodes_fts.body` held a PLAINTEXT mirror of every episode. Anyone
//!     with the file had the full text regardless, so encrypting
//!     `episodes.text` beside it was closing a window next to an open door.
//!   - `entities.name`, `entities.aliases`, `facts.subject`, `facts.object`,
//!     `facts.predicate` and `episodes.origin` had to stay plaintext because
//!     they are matched BY VALUE and AES-GCM is non-deterministic. Encrypting
//!     them would have broken entity resolution, fact dedupe and ingest
//!     idempotence outright.
//!
//! The obvious repair was a deterministic BLIND INDEX
//! (`HMAC-SHA256(key, normalized_value)`) so the by-value predicates could
//! match ciphertext. That was rejected: an HMAC answers only exact-term
//! equality, so grep would have collapsed from real FTS5 — stemming, prefix,
//! phrase and boolean queries — down to exact-token lookup. A weakened feature
//! is not an acceptable price for coverage.
//!
//! Whole-file encryption gives BOTH. Coverage is total because there is nothing
//! outside the file to leave uncovered, and search is untouched because FTS5
//! runs inside the decrypted database exactly as it does today. Every column is
//! ordinary plaintext to SQL and ciphertext on disk.
//!
//! ## Key management
//!
//! A single 32-byte data key is generated once with `getrandom` on first use and
//! stored ONLY in the OS keychain via the existing [`KeychainStore`] seam
//! (`OsKeychain`; the same pattern as the settings-sync key in `cloud.rs`).
//! The raw key is never written to disk and is held in `Zeroizing` buffers.
//! Service/account naming follows cloud.rs: service `even-memory`,
//! account `encrypt-at-rest`.
//!
//! The key is cached process-wide once loaded (a process never has more than
//! one memory data key); [`destroy_key`] clears the cache and deletes the
//! keychain entry. [`memory::memory_wipe`] calls it so wiped data can never be
//! recovered from file slack — and, because the key is now what opens the file
//! at all, the wipe also rebuilds an empty database around the surviving
//! settings rather than leaving one nothing can read.
//!
//! [`memory::memory_wipe`]: crate::memory::memory_wipe
//!
//! Losing the key now means losing the database, not just three columns. That
//! is the honest shape of full-coverage encryption, and it is why every open
//! fails CLOSED and says exactly where the key lives (see `db::open`), rather
//! than opening something empty and letting a user conclude their memory
//! vanished.
//!
//! ## The legacy column format (read-only)
//!
//! Rows written by the previous build carry AES-256-GCM cells:
//!
//! ```text
//! enc:v1:<base64( nonce(12) || ciphertext )>
//! ```
//!
//! - `nonce` is a fresh random 96-bit nonce per row (AES-GCM's native size).
//! - `ciphertext` is the AES-256-GCM output = plaintext `||` 16-byte tag.
//! - The row id is the AAD, so a ciphertext can never be moved to another row.
//! - Whether a cell IS encrypted is recorded out of band, in the per-row `enc`
//!   column (v4 migration), never sniffed off the payload — see
//!   [`is_encrypted`]. Episode text is captured terminal output, so a value
//!   that merely begins `enc:v1:` is trivially producible by the user's own
//!   work and must not be mistaken for ciphertext.
//!
//! NEW writes no longer produce these ([`column_write_key`] always returns
//! `None`): encrypting a column inside an encrypted file protects nothing extra
//! and costs a decrypt on every read. The READ path stays — [`DecryptTally`],
//! [`decrypt_field`] — because a user upgrading into this build has a database
//! full of such rows and they must keep opening. Mixed old and new rows both
//! read correctly, each carrying its own answer in its `enc` flag.

use std::sync::{Mutex, OnceLock};

use base64::Engine;
use zeroize::Zeroizing;

use crate::even_agents::secrets::SecretError;
// The OS keychain is production-only: tests inject keys into the process cache
// so the suite stays hermetic (a dev machine may hold a REAL memory key).
#[cfg(not(test))]
use crate::even_agents::secrets::{KeychainStore, OsKeychain};

const KEYCHAIN_SERVICE: &str = "even-memory";
const KEYCHAIN_ACCOUNT: &str = "encrypt-at-rest";

/// Format marker on an encrypted cell. It identifies the wire format; it does
/// NOT decide whether a cell is encrypted — see [`is_encrypted`].
const ENC_PREFIX: &str = "enc:v1:";

/// Whether a data key currently exists in the OS keychain.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[cfg_attr(not(test), allow(dead_code))] // surfaced to the UI in a later WP
pub(crate) enum KeyStatus {
    Absent,
    Present,
}

impl KeyStatus {
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn present(&self) -> bool {
        matches!(self, KeyStatus::Present)
    }
}

// ---------------------------------------------------------------------------
// key management (OS keychain, cached process-wide)
// ---------------------------------------------------------------------------

fn key_cache() -> &'static Mutex<Option<Zeroizing<Vec<u8>>>> {
    static CACHE: OnceLock<Mutex<Option<Zeroizing<Vec<u8>>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(None))
}

/// The keychain entry as bytes, `SecretError::NotFound` when never created.
/// Under `cfg(test)` the real OS keychain is never touched (see module docs).
fn keychain_get() -> Result<Zeroizing<Vec<u8>>, SecretError> {
    #[cfg(not(test))]
    {
        let key = OsKeychain.get(KEYCHAIN_SERVICE, KEYCHAIN_ACCOUNT)?;
        if key.len() != 32 {
            return Err(SecretError::Backend("memory encryption key has the wrong length".into()));
        }
        Ok(key)
    }
    #[cfg(test)]
    {
        let _ = (KEYCHAIN_SERVICE, KEYCHAIN_ACCOUNT);
        Err(SecretError::NotFound("test mode: no real keychain".into()))
    }
}

/// The process-wide data key when one exists. `None` when encryption has never
/// been enabled. The value lives in a `Zeroizing` buffer and is cached so a
/// hot read path (grep, facts, digest) does not hit the keychain per row.
pub(crate) fn active_key() -> Result<Option<Zeroizing<Vec<u8>>>, String> {
    let mut guard = key_cache().lock().unwrap_or_else(|e| e.into_inner());
    if guard.is_none() {
        match keychain_get() {
            Ok(k) => *guard = Some(k),
            // Never enabled (or destroyed): not an error, just no key.
            Err(SecretError::NotFound(_)) => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(guard.clone())
}

/// Whether a memory data key exists. `Absent` when encryption has never been
/// enabled (or the key was destroyed).
#[cfg_attr(not(test), allow(dead_code))] // surfaced to the UI in a later WP
pub(crate) fn key_status() -> KeyStatus {
    match active_key() {
        Ok(Some(_)) => KeyStatus::Present,
        _ => KeyStatus::Absent,
    }
}

/// Get the data key, generating + storing a fresh one on first use. Never
/// writes the raw key to disk; the keychain is the only persistence.
pub(crate) fn ensure_key() -> Result<Zeroizing<Vec<u8>>, String> {
    if let Some(k) = active_key()? {
        return Ok(k);
    }
    let mut bytes = vec![0u8; 32];
    getrandom::getrandom(&mut bytes).map_err(|e| format!("getrandom: {e}"))?;
    let key = Zeroizing::new(bytes);
    #[cfg(not(test))]
    OsKeychain
        .set(KEYCHAIN_SERVICE, KEYCHAIN_ACCOUNT, &key)
        .map_err(|e| e.to_string())?;
    *key_cache().lock().unwrap_or_else(|e| e.into_inner()) = Some(key.clone());
    Ok(key)
}

/// The data key as lowercase hex, for SQLCipher's raw-key pragma
/// (`PRAGMA key = "x'<64 hex>'"`). Raw-key form means SQLCipher uses these
/// bytes as the cipher key directly, with no KDF pass over a passphrase, which
/// is what we want: the key already IS 32 bytes of `getrandom` entropy held in
/// the OS keychain.
///
/// The output is `Zeroizing` because a hex key is a key: it goes straight into
/// a SQL string and must not outlive the statement in some stray `String`.
/// Every byte renders as two chars from `[0-9a-f]`, so the result is always
/// safe to interpolate into the pragma (no quoting or injection surface).
pub(crate) fn key_hex(key: &[u8]) -> Zeroizing<String> {
    let mut s = String::with_capacity(key.len() * 2);
    for b in key {
        use std::fmt::Write;
        let _ = write!(s, "{b:02x}");
    }
    Zeroizing::new(s)
}

/// Destroy the data key (idempotent): drop the process cache and delete the
/// keychain entry. Ciphertext encrypted under the old key becomes unrecoverable
/// — callers must clear the data they want gone BEFORE destroying the key.
pub(crate) fn destroy_key() -> Result<(), String> {
    *key_cache().lock().unwrap_or_else(|e| e.into_inner()) = None;
    #[cfg(not(test))]
    OsKeychain
        .delete(KEYCHAIN_SERVICE, KEYCHAIN_ACCOUNT)
        .map_err(|e| e.to_string())?;
    Ok(())
}

// ---------------------------------------------------------------------------
// field-level AES-256-GCM (format: `enc:v1:<base64(nonce||ciphertext)>`)
// ---------------------------------------------------------------------------

fn b64(data: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(data)
}

fn b64_decode(s: &str) -> Result<Vec<u8>, String> {
    base64::engine::general_purpose::STANDARD.decode(s).map_err(|e| e.to_string())
}

/// LEGACY marker check: does `stored` carry the `enc:v1:` wire-format prefix?
///
/// This must NEVER be used to decide whether a cell is encrypted. Episode text
/// is captured terminal output and page text, so a value beginning `enc:v1:` is
/// trivially producible by the user's own work (dumping the DB in a captured
/// pane, pasting a ciphertext into a page) — classifying on the payload would
/// then treat that plaintext as ciphertext and fail to decrypt it.
///
/// Classification comes from the out-of-band `enc` column added by the v4
/// migration (`episodes`, `facts`, `quarantine`). This function survives for
/// exactly two jobs:
///   1. backfilling that flag for rows written BEFORE the v4 migration — done
///      once, in SQL, inside the migration itself;
///   2. validating the payload of a row the flag already declares encrypted
///      (see [`decrypt_field`]), where a missing marker means corruption.
pub(crate) fn is_encrypted(stored: &str) -> bool {
    stored.starts_with(ENC_PREFIX)
}

/// Encrypt `plaintext` for the row `row_id` (the row id is the AAD, so the
/// ciphertext can never be swapped between rows). Returns the `enc:v1:` cell.
/// The key must be 32 bytes.
///
/// FAILS CLOSED when the OS entropy source fails. There used to be a fallback
/// nonce built from a process counter plus the pid; it was worse than no
/// ciphertext at all. The counter starts at 0 in every process and pids are
/// recycled, so the FIRST fallback encryption in a fresh process could reuse a
/// nonce a previous process had already used under the same long-lived key —
/// and nonce reuse in AES-GCM leaks the XOR of the two plaintexts and destroys
/// the authentication key. A failed write the caller can retry is strictly
/// better than a silently broken one, and `getrandom` failing at all
/// (/dev/urandom, getentropy, BCryptGenRandom) means the machine has bigger
/// problems than one unsaved memory row.
pub(crate) fn encrypt_field(key: &[u8], row_id: &str, plaintext: &str) -> Result<String, String> {
    use aes_gcm::aead::{Aead, Payload};
    use aes_gcm::{Aes256Gcm, KeyInit, Nonce};

    let mut nonce_bytes = [0u8; 12];
    getrandom::getrandom(&mut nonce_bytes)
        .map_err(|e| format!("memory encryption needs a random nonce and getrandom failed: {e}"))?;
    let cipher = Aes256Gcm::new_from_slice(key)
        .map_err(|e| format!("memory encryption key is unusable: {e}"))?;
    let ct = cipher
        .encrypt(
            Nonce::from_slice(&nonce_bytes),
            Payload { msg: plaintext.as_bytes(), aad: row_id.as_bytes() },
        )
        .map_err(|e| format!("memory encryption failed for row '{row_id}': {e}"))?;
    let mut out = Vec::with_capacity(nonce_bytes.len() + ct.len());
    out.extend_from_slice(&nonce_bytes);
    out.extend_from_slice(&ct);
    Ok(format!("{ENC_PREFIX}{}", b64(&out)))
}

/// Decrypt a stored cell for `row_id`. The caller must already know the cell is
/// encrypted (the row's `enc` flag) — this never guesses. A payload missing the
/// wire-format marker means the flag and the data disagree, i.e. corruption, and
/// is an error rather than a silent pass-through. Tampered ciphertext, a
/// mismatched row id, or the wrong key all fail loudly (AAD + GCM tag).
pub(crate) fn decrypt_field(key: &[u8], row_id: &str, stored: &str) -> Result<String, String> {
    use aes_gcm::aead::{Aead, Payload};
    use aes_gcm::{Aes256Gcm, KeyInit, Nonce};

    if !is_encrypted(stored) {
        return Err(format!(
            "row '{row_id}' is flagged encrypted but its value carries no '{ENC_PREFIX}' marker"
        ));
    }
    let data = b64_decode(stored.trim_start_matches(ENC_PREFIX))?;
    if data.len() < 12 + 16 {
        return Err("stored ciphertext is too short".into());
    }
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|e| e.to_string())?;
    let pt = cipher
        .decrypt(
            Nonce::from_slice(&data[..12]),
            Payload { msg: &data[12..], aad: row_id.as_bytes() },
        )
        .map_err(|_| format!("memory decryption failed for row '{row_id}' (wrong key or tampered data)"))?;
    String::from_utf8(pt).map_err(|_| "decrypted memory cell is not UTF-8".into())
}

// ---------------------------------------------------------------------------
// wiring helpers (keep read/write call sites tiny)
// ---------------------------------------------------------------------------

/// Substituted for a cell that cannot be decrypted (wrong key, destroyed key,
/// corrupted ciphertext). Reads NEVER propagate that failure out of the row:
/// one poisoned cell must not take down a whole `facts` / `grep` / pipeline
/// call, and it must never surface raw ciphertext to the UI or an MCP caller.
pub(crate) const UNREADABLE_PLACEHOLDER: &str =
    "[unreadable: encrypted with a key this machine no longer has]";

/// Per-call tally of unreadable cells. Row-level decrypt failures are isolated
/// (placeholder + continue) and reported ONCE per call rather than once per
/// row, so a database encrypted under a lost key produces one log line instead
/// of thousands.
#[derive(Default)]
pub(crate) struct DecryptTally {
    /// How many cells in this call were substituted with the placeholder.
    pub unreadable: u64,
    /// The first offending row id, for a log line that can be acted on.
    first_row: Option<String>,
}

impl DecryptTally {
    /// Open one stored cell, given the row's own `enc` flag (never a guess from
    /// the payload). Infallible by construction: any failure yields
    /// [`UNREADABLE_PLACEHOLDER`] and bumps the tally, so the caller's loop
    /// keeps going and the rest of the result set stays usable.
    pub(crate) fn open(&mut self, row_id: &str, stored: &str, enc: bool) -> String {
        match open_cell(row_id, stored, enc) {
            Ok(text) => text,
            Err(_) => {
                self.unreadable += 1;
                if self.first_row.is_none() {
                    self.first_row = Some(row_id.to_string());
                }
                UNREADABLE_PLACEHOLDER.to_string()
            }
        }
    }

    /// Emit at most one line for the whole call. `context` names the read path
    /// ("facts", "grep", "pipeline batch", ...). Never logs the cell itself —
    /// that is the ciphertext this path exists to keep out of sight.
    pub(crate) fn report(&self, context: &str) {
        if self.unreadable == 0 {
            return;
        }
        let first = self.first_row.as_deref().unwrap_or("?");
        eprintln!(
            "[memory] {context}: {} cell(s) could not be decrypted (first: {first}); \
             substituted a placeholder and continued",
            self.unreadable
        );
    }
}

/// Read one stored cell given the row's explicit `enc` flag. Mixed
/// plaintext/ciphertext rows (encryption toggled mid-life) both read correctly
/// because each row carries its own answer. Callers go through
/// [`DecryptTally::open`] so an error never escapes a single row.
fn open_cell(row_id: &str, stored: &str, enc: bool) -> Result<String, String> {
    if !enc {
        // The row says plaintext, so it IS plaintext — returned verbatim even
        // when it happens to begin with `enc:v1:` (captured output can contain
        // anything). This is the whole point of the out-of-band flag.
        return Ok(stored.to_string());
    }
    match active_key()? {
        Some(k) => decrypt_field(&k, row_id, stored),
        // The row IS ciphertext and there is no key to open it (destroyed by a
        // wipe, a keychain that no longer has the entry, a copied database).
        // Fail CLOSED: returning `stored` here would push raw
        // `enc:v1:AAAA...` strings into the Memory pane and into every MCP
        // caller's context. The caller substitutes the placeholder.
        None => Err(format!("no memory data key available to open row '{row_id}'")),
    }
}

/// Encrypt `plaintext` when a key is present, else pass it through unchanged.
/// Callers gate on the `encrypt_at_rest` setting and must pass `Some(key)`
/// whenever encryption is on (see `memory::encrypt_at_rest_enabled`).
///
/// Returns `(stored_cell, enc)`. The caller MUST write `enc` into the row's
/// `enc` column in the same statement — that flag, not the payload, is what
/// reads use to decide whether to decrypt.
pub(crate) fn encrypt_or_plain(
    key: Option<&Zeroizing<Vec<u8>>>,
    row_id: &str,
    plaintext: &str,
) -> Result<(String, bool), String> {
    match key {
        // Fails closed: a write that cannot be encrypted is refused, never
        // downgraded to plaintext (see [`encrypt_field`]).
        Some(k) => Ok((encrypt_field(k, row_id, plaintext)?, true)),
        None => Ok((plaintext.to_string(), false)),
    }
}

/// The key for COLUMN-level encryption on new writes. Always `None` since
/// WP17: the database file itself is now SQLCipher, so a column encrypted
/// inside it is ciphertext wrapped in ciphertext — it protects nothing extra
/// and costs a decrypt on every read of every row.
///
/// The function survives, rather than the call sites losing their key
/// parameter, because it is still the place that enforces the invariant worth
/// enforcing: when `encrypt_at_rest` is on, a data key MUST exist. That key is
/// now what opens the database at all, so its absence is no longer "writes
/// would silently be plaintext" but "this connection should not have opened".
/// Checking it here keeps the write paths fail-closed against a key destroyed
/// mid-session.
pub(crate) fn column_write_key(enabled: bool) -> Result<Option<Zeroizing<Vec<u8>>>, String> {
    if enabled && active_key()?.is_none() {
        return Err(
            "encrypt_at_rest is enabled but no data key is available; the memory database cannot be \
             written to without the key that encrypts it"
                .into(),
        );
    }
    Ok(None)
}

#[cfg(test)]
pub(crate) fn install_test_key() -> Zeroizing<Vec<u8>> {
    let mut bytes = vec![0u8; 32];
    getrandom::getrandom(&mut bytes).unwrap();
    let key = Zeroizing::new(bytes);
    *key_cache().lock().unwrap_or_else(|e| e.into_inner()) = Some(key.clone());
    key
}

/// Re-install a SPECIFIC key. [`install_test_key`] mints a fresh random one, so
/// a test that clears the key and wants to get back INTO an encrypted database
/// needs this instead.
#[cfg(test)]
pub(crate) fn install_test_key_bytes(bytes: &[u8]) {
    *key_cache().lock().unwrap_or_else(|e| e.into_inner()) = Some(Zeroizing::new(bytes.to_vec()));
}

#[cfg(test)]
pub(crate) fn clear_test_key() {
    *key_cache().lock().unwrap_or_else(|e| e.into_inner()) = None;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_env_lock;

    /// Every test here mutates the PROCESS-WIDE key cache, so they must
    /// serialize against each other and against the other memory tests that
    /// install or clear a test key.
    fn key_lock() -> std::sync::MutexGuard<'static, ()> {
        test_env_lock()
    }

    #[test]
    fn round_trip_encrypt_decrypt() {
        let _lock = key_lock();
        let key = install_test_key();
        let ct = encrypt_field(&key, "ep_1", "amos fixed the oauth redirect").unwrap();
        assert!(is_encrypted(&ct));
        assert!(!ct.contains("oauth"), "ciphertext must not contain the plaintext");
        assert_eq!(
            decrypt_field(&key, "ep_1", &ct).unwrap(),
            "amos fixed the oauth redirect"
        );
        clear_test_key();
    }

    #[test]
    fn wrong_row_id_fails_to_decrypt() {
        let _lock = key_lock();
        let key = install_test_key();
        let ct = encrypt_field(&key, "ep_1", "binding by row id").unwrap();
        let err = decrypt_field(&key, "ep_2", &ct).unwrap_err();
        assert!(err.contains("decryption failed"), "unexpected error: {err}");
        // AAD is per (table, row): a fact statement encrypted for its own id
        // decrypts, but not under another fact's id.
        let ct2 = encrypt_field(&key, "f_9", "statement for f_9").unwrap();
        assert!(decrypt_field(&key, "f_9", &ct2).is_ok());
        assert!(decrypt_field(&key, "f_10", &ct2).is_err());
        clear_test_key();
    }

    #[test]
    fn tampered_ciphertext_fails() {
        let _lock = key_lock();
        let key = install_test_key();
        let ct = encrypt_field(&key, "ep_1", "tamper me").unwrap();
        // Flip a byte in the base64 body (mid-string, so it stays valid base64).
        let mut chars: Vec<char> = ct.chars().collect();
        let mid = chars.len() / 2;
        chars[mid] = if chars[mid] == 'A' { 'B' } else { 'A' };
        let tampered: String = chars.into_iter().collect();
        assert!(decrypt_field(&key, "ep_1", &tampered).is_err());
        clear_test_key();
    }

    #[test]
    fn is_encrypted_sniffs_plaintext_and_ciphertext() {
        let _lock = key_lock();
        assert!(!is_encrypted("plain text lives here"));
        assert!(!is_encrypted(""));
        let key = install_test_key();
        assert!(is_encrypted(&encrypt_field(&key, "q_1", "excerpt").unwrap()));
        // A plaintext value that merely mentions the prefix is NOT encrypted.
        assert!(!is_encrypted("the enc:v1: marker is not present"));
        clear_test_key();
    }

    /// A row the caller says is encrypted but whose value carries no marker is
    /// corruption, not plaintext. `decrypt_field` never guesses — classification
    /// belongs to the row's `enc` column.
    #[test]
    fn decrypt_field_rejects_a_value_with_no_marker() {
        let _lock = key_lock();
        let key = install_test_key();
        let err = decrypt_field(&key, "ep_1", "old plaintext row").unwrap_err();
        assert!(err.contains("no 'enc:v1:' marker"), "unexpected error: {err}");
        clear_test_key();
    }

    /// The defect the `enc` column exists to kill: episode text is captured
    /// terminal output and page text, so a value beginning `enc:v1:` is
    /// trivially producible (dump the DB in a captured pane). With the flag it
    /// is plain text and round-trips verbatim.
    #[test]
    fn plaintext_that_looks_like_ciphertext_round_trips() {
        let _lock = key_lock();
        let _key = install_test_key();
        for spoof in [
            "enc:v1:not actually encrypted",
            "enc:v1:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA",
            "ENC:V1:uppercase spoof",
        ] {
            let mut tally = DecryptTally::default();
            assert_eq!(tally.open("ep_1", spoof, false), spoof, "enc = 0 means plaintext, verbatim");
            assert_eq!(tally.unreadable, 0, "a plaintext row must never count as unreadable");
        }
        clear_test_key();
    }

    #[test]
    fn encrypt_is_nondeterministic() {
        let _lock = key_lock();
        let key = install_test_key();
        let a = encrypt_field(&key, "ep_1", "same text").unwrap();
        let b = encrypt_field(&key, "ep_1", "same text").unwrap();
        assert_ne!(a, b, "per-row random nonce must give different ciphertext");
        assert_eq!(decrypt_field(&key, "ep_1", &a).unwrap(), "same text");
        assert_eq!(decrypt_field(&key, "ep_1", &b).unwrap(), "same text");
        clear_test_key();
    }

    #[test]
    fn ensure_key_generates_once_and_status_tracks_it() {
        let _lock = key_lock();
        let _key = install_test_key();
        assert_eq!(key_status(), KeyStatus::Present);
        // ensure_key returns the cached key rather than minting a new one.
        assert_eq!(ensure_key().unwrap().len(), 32);
        assert_eq!(key_status(), KeyStatus::Present);
        clear_test_key();
        assert_eq!(key_status(), KeyStatus::Absent);
        assert!(active_key().unwrap().is_none());
    }

    /// An encrypted row with NO key available must yield the placeholder, never
    /// the stored ciphertext. Failing open here leaked `enc:v1:AAAA...` strings
    /// straight into the Memory pane and into MCP callers' context.
    #[test]
    fn no_key_plus_encrypted_row_yields_the_placeholder_never_ciphertext() {
        let _lock = key_lock();
        let key = install_test_key();
        let cell = encrypt_field(&key, "ep_1", "something private").unwrap();
        clear_test_key();

        let mut tally = DecryptTally::default();
        let got = tally.open("ep_1", &cell, true);
        assert_eq!(got, UNREADABLE_PLACEHOLDER);
        assert_eq!(tally.unreadable, 1);
        assert!(!got.contains("enc:v1:"), "must never surface the ciphertext");
        assert!(!got.contains(&cell[7..17]), "must not leak any of the stored payload");

        // A plaintext row with no key is unaffected: it was never a secret.
        let mut tally = DecryptTally::default();
        assert_eq!(tally.open("ep_2", "plain row", false), "plain row");
        assert_eq!(tally.unreadable, 0);
    }

    /// `encrypt_field` must fail rather than fall back to a derived nonce. The
    /// deleted fallback built one from a process counter (starting at 0 in every
    /// process) plus the pid (recycled by the OS), so the first fallback
    /// encryption in a fresh process could reuse a nonce under the same
    /// long-lived key — catastrophic for AES-GCM.
    #[test]
    fn encrypt_fails_closed_instead_of_reusing_a_nonce() {
        let _lock = key_lock();
        let key = install_test_key();

        // No code path produces a cell without fresh randomness: every nonce is
        // distinct across many encryptions of identical (key, row, plaintext).
        let mut nonces = std::collections::HashSet::new();
        for _ in 0..256 {
            let cell = encrypt_field(&key, "ep_1", "same text every time").unwrap();
            let raw = b64_decode(cell.trim_start_matches(ENC_PREFIX)).unwrap();
            assert!(nonces.insert(raw[..12].to_vec()), "a nonce was reused");
        }

        // A bad key is an error, not a panic: the two `.expect(...)` calls that
        // used to abort the process here are gone.
        let short = vec![0u8; 16];
        let err = encrypt_field(&short, "ep_1", "x").unwrap_err();
        assert!(err.contains("key is unusable"), "unexpected error: {err}");
        clear_test_key();
    }

    /// Encryption on with no key is a state no write may proceed from: under
    /// whole-file encryption the key is what opens the database, so a key that
    /// vanished mid-session (a wipe on another thread, a re-locked keychain)
    /// means this connection should not still be writing through it.
    #[test]
    fn column_write_key_fails_closed_when_enabled_without_key() {
        let _lock = key_lock();
        clear_test_key();
        assert!(column_write_key(true).is_err(), "enabled but no key must fail");
        assert!(column_write_key(false).unwrap().is_none());
        // ...and with a key present it STILL hands back no column key: new
        // writes are plaintext columns inside an encrypted file.
        let _key = install_test_key();
        assert!(
            column_write_key(true).unwrap().is_none(),
            "column-level encryption is retired; the file is what is encrypted"
        );
        clear_test_key();
    }
}
