//! The vault at rest: one AES-256-GCM blob (`vault.enc`, 0600) whose 32-byte
//! key lives in the OS keychain. The file alone is useless; the keychain item
//! alone holds no data. Nothing else about vault items is written anywhere in
//! plain text (no index file: listing decrypts, the key stays in memory).
//!
//! Dev builds use their own keychain service and file name, so running
//! "Even Dev" next to the installed Even never reads or overwrites the real
//! vault. `EVEN_VAULT_DIR` / `EVEN_VAULT_KEYCHAIN_SERVICE` override both (the
//! live test uses a throwaway pair).

use std::path::{Path, PathBuf};

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use zeroize::Zeroizing;

use super::model::VaultData;

const AAD: &[u8] = b"even-assistant-vault-v1";
const KEY_ACCOUNT: &str = "vault-key";
const REV_ACCOUNT: &str = "vault-revision";
const REV_AAD: &[u8] = b"even-vault-revision-v1";

pub fn keychain_service() -> String {
    if let Some(s) = crate::dev_switch::get("EVEN_VAULT_KEYCHAIN_SERVICE").and_then(|s| s.into_string().ok()) {
        return s;
    }
    if cfg!(debug_assertions) {
        "io.tryeven.app.vault.dev".into()
    } else {
        "io.tryeven.app.vault".into()
    }
}

pub fn vault_dir() -> PathBuf {
    if let Some(d) = crate::dev_switch::get("EVEN_VAULT_DIR") {
        return PathBuf::from(d);
    }
    crate::agents::even_home().join("vault")
}

fn file_name() -> &'static str {
    if cfg!(debug_assertions) && crate::dev_switch::get("EVEN_VAULT_DIR").is_none() {
        "vault-dev.enc"
    } else {
        "vault.enc"
    }
}

/// Is there an encrypted vault file yet?
pub fn vault_file_exists() -> bool {
    vault_dir().join(file_name()).exists()
}

/// Where the 32-byte vault key lives. One implementation per OS is picked in
/// platform.rs; the encrypted file format is the same everywhere.
pub trait VaultStore: Send + Sync {
    fn get(&self) -> Option<Zeroizing<Vec<u8>>>;
    /// Like `get`, but tells "no key yet" (Ok(None)) apart from "the store
    /// refused" (Err: the user clicked Deny, no login keychain). Load and save
    /// use this, so a refusal is a clear error and never mints a new key.
    fn read(&self) -> Result<Option<Zeroizing<Vec<u8>>>, String> {
        Ok(self.get())
    }
    fn set(&self, key: &[u8]) -> Result<(), String>;
    /// The sealed save counter. None: this store has no protected place for it
    /// (a key file), so an older vault file cannot be noticed. Some(None): it
    /// should be there and is not.
    fn rev(&self) -> Option<Option<String>> {
        None
    }
    fn set_rev(&self, _sealed: &str) {}
    /// Shown when `get` finds nothing for an existing vault file.
    fn missing(&self) -> String {
        "the vault key is missing from the keychain".into()
    }
}

/// The OS credential store through the keyring crate, whose backend is
/// chosen per target in Cargo.toml: macOS Keychain, Windows Credential
/// Manager, Linux Secret Service. The key is stored hex-encoded under
/// `keychain_service()`.
pub struct KeychainKey;

/// Prefix of every "the keychain refused" error, so the Vault screen can
/// show its Retry box instead of a bare message.
pub const KEYCHAIN_BLOCKED: &str = "keychain-blocked: ";

/// The user-facing text for a refused keychain.
pub fn keychain_blocked(detail: &str) -> String {
    format!(
        "{KEYCHAIN_BLOCKED}Even could not use the keychain ({detail}). If a keychain prompt appeared, click Retry and choose Allow. \
         If this computer has no login keychain, you can lock the vault with an Even passphrase instead."
    )
}

impl VaultStore for KeychainKey {
    fn get(&self) -> Option<Zeroizing<Vec<u8>>> {
        self.read().ok().flatten()
    }
    fn read(&self) -> Result<Option<Zeroizing<Vec<u8>>>, String> {
        if crate::dev_switch::get("EVEN_MEMORY_NO_KEYCHAIN").is_some() {
            return Ok(FileKey(vault_dir().join("vault.key")).get());
        }
        let entry = keyring::Entry::new(&keychain_service(), KEY_ACCOUNT).map_err(|e| keychain_blocked(&e.to_string()))?;
        match entry.get_password() {
            Ok(hex) => {
                let hex = Zeroizing::new(hex);
                let k = Zeroizing::new(hex_decode(&hex).ok_or("the vault key in the keychain is damaged")?);
                if k.len() != 32 {
                    return Err("the vault key in the keychain is damaged".into());
                }
                Ok(Some(k))
            }
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(keychain_blocked(&e.to_string())),
        }
    }
    fn set(&self, key: &[u8]) -> Result<(), String> {
        if crate::dev_switch::get("EVEN_MEMORY_NO_KEYCHAIN").is_some() {
            return FileKey(vault_dir().join("vault.key")).set(key);
        }
        let hex = Zeroizing::new(hex_encode(key));
        keyring::Entry::new(&keychain_service(), KEY_ACCOUNT)
            .and_then(|e| e.set_password(&hex))
            .map_err(|e| keychain_blocked(&e.to_string()))?;
        // Verify through a fresh entry (a keychain can accept and not keep).
        match self.get() {
            Some(k) if k.as_slice() == key => Ok(()),
            _ => Err(keychain_blocked("it did not keep the vault key")),
        }
    }
    fn rev(&self) -> Option<Option<String>> {
        if crate::dev_switch::get("EVEN_MEMORY_NO_KEYCHAIN").is_some() {
            return None;
        }
        Some(keyring::Entry::new(&keychain_service(), REV_ACCOUNT).and_then(|e| e.get_password()).ok())
    }
    fn set_rev(&self, sealed: &str) {
        if crate::dev_switch::get("EVEN_MEMORY_NO_KEYCHAIN").is_some() {
            return;
        }
        if let Err(e) = keyring::Entry::new(&keychain_service(), REV_ACCOUNT).and_then(|e| e.set_password(sealed)) {
            eprintln!("[vault] could not store the save counter: {e}");
        }
    }
}

/// Dev sandbox / tests: a 0600 key file.
pub struct FileKey(pub PathBuf);

impl VaultStore for FileKey {
    fn get(&self) -> Option<Zeroizing<Vec<u8>>> {
        let k = Zeroizing::new(std::fs::read(&self.0).ok()?);
        (k.len() == 32).then_some(k)
    }
    fn set(&self, key: &[u8]) -> Result<(), String> {
        write_private(&self.0, key)
    }
}

/// The counter, encrypted under the vault key: another program can delete or
/// replace the stored item, but cannot make one that says what it wants.
fn seal_rev(key: &[u8], rev: u64) -> Result<String, String> {
    let mut nonce = [0u8; 12];
    getrandom::getrandom(&mut nonce).map_err(|e| e.to_string())?;
    let ct = Aes256Gcm::new_from_slice(key)
        .map_err(|_| "bad vault key")?
        .encrypt(Nonce::from_slice(&nonce), Payload { msg: &rev.to_be_bytes(), aad: REV_AAD })
        .map_err(|_| "could not seal the save counter")?;
    Ok(hex_encode(&nonce) + &hex_encode(&ct))
}

fn open_rev(key: &[u8], sealed: &str) -> Option<u64> {
    let b = hex_decode(sealed.trim())?;
    let (nonce, ct) = b.split_at_checked(12)?;
    let pt = Aes256Gcm::new_from_slice(key).ok()?.decrypt(Nonce::from_slice(nonce), Payload { msg: ct, aad: REV_AAD }).ok()?;
    Some(u64::from_be_bytes(pt.try_into().ok()?))
}

/// Is a file saved as number `file` older than the newest save? `kept` is the
/// stored counter (see `VaultStore::rev`), already opened. A missing or forged
/// counter counts as older; a file from before counters existed (0) does not.
fn older(file: u64, kept: Option<Option<u64>>) -> bool {
    match kept {
        None => false,
        Some(Some(n)) => file < n,
        Some(None) => file > 0,
    }
}

fn hex_encode(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

fn hex_decode(s: &str) -> Option<Vec<u8>> {
    if s.len() % 2 != 0 {
        return None;
    }
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(s.get(i..i + 2)?, 16).ok()).collect()
}

pub(crate) fn write_private(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o700));
        }
    }
    let tmp = path.with_extension("tmp");
    {
        use std::io::Write;
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp).map_err(|e| e.to_string())?;
        f.write_all(bytes).map_err(|e| e.to_string())?;
        f.sync_all().map_err(|e| e.to_string())?;
    }
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}


// ---------------------------------------------------------------- passphrase

/// argon2id cost for wrapping the vault key under a passphrase. 64 MiB and
/// three passes (above the OWASP minimum); stored in the file so it can rise.
#[derive(Clone, Copy, Debug, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct KdfCost {
    pub m: u32,
    pub t: u32,
    pub p: u32,
}

pub const KDF_DEFAULT: KdfCost = KdfCost { m: 64 * 1024, t: 3, p: 1 };
const WRAP_AAD: &[u8] = b"even-vault-key-wrap-v1";
pub const MIN_PASSPHRASE: usize = 10;

#[derive(serde::Serialize, serde::Deserialize)]
struct Wrapped {
    v: u8,
    kdf: String,
    cost: KdfCost,
    salt: String,
    nonce: String,
    ct: String,
}

fn kek(pass: &str, salt: &[u8], cost: KdfCost) -> Result<Zeroizing<[u8; 32]>, String> {
    let params = argon2::Params::new(cost.m, cost.t, cost.p, Some(32)).map_err(|e| e.to_string())?;
    let a = argon2::Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params);
    let mut out = Zeroizing::new([0u8; 32]);
    a.hash_password_into(pass.as_bytes(), salt, out.as_mut()).map_err(|e| e.to_string())?;
    Ok(out)
}

/// Encrypt the vault key under a passphrase (argon2id -> AES-256-GCM).
/// Returns the JSON written to `vault.key.wrapped`.
pub fn wrap_key(key: &[u8], pass: &str, cost: KdfCost) -> Result<String, String> {
    if pass.chars().count() < MIN_PASSPHRASE {
        return Err(format!("use a passphrase of at least {MIN_PASSPHRASE} characters"));
    }
    let mut salt = [0u8; 16];
    let mut nonce = [0u8; 12];
    getrandom::getrandom(&mut salt).map_err(|e| e.to_string())?;
    getrandom::getrandom(&mut nonce).map_err(|e| e.to_string())?;
    let k = kek(pass, &salt, cost)?;
    let ct = Aes256Gcm::new_from_slice(k.as_ref())
        .map_err(|_| "bad key")?
        .encrypt(Nonce::from_slice(&nonce), Payload { msg: key, aad: WRAP_AAD })
        .map_err(|_| "could not wrap the vault key")?;
    serde_json::to_string(&Wrapped {
        v: 1,
        kdf: "argon2id".into(),
        cost,
        salt: hex_encode(&salt),
        nonce: hex_encode(&nonce),
        ct: hex_encode(&ct),
    })
    .map_err(|e| e.to_string())
}

/// The vault key from a wrapped file, or an error for a wrong passphrase.
pub fn unwrap_key(wrapped: &str, pass: &str) -> Result<Zeroizing<Vec<u8>>, String> {
    let w: Wrapped = serde_json::from_str(wrapped).map_err(|_| "the vault key file is damaged")?;
    if w.v != 1 || w.kdf != "argon2id" || w.cost.m < 8 * 1024 || w.cost.t < 1 {
        return Err("the vault key file is damaged".into());
    }
    let bad = || "the vault key file is damaged".to_string();
    let (salt, nonce, ct) = (hex_decode(&w.salt).ok_or_else(bad)?, hex_decode(&w.nonce).ok_or_else(bad)?, hex_decode(&w.ct).ok_or_else(bad)?);
    if nonce.len() != 12 {
        return Err(bad());
    }
    let k = kek(pass, &salt, w.cost)?;
    let key = Zeroizing::new(
        Aes256Gcm::new_from_slice(k.as_ref())
            .map_err(|_| "bad key")?
            .decrypt(Nonce::from_slice(&nonce), Payload { msg: &ct, aad: WRAP_AAD })
            .map_err(|_| "wrong passphrase")?,
    );
    if key.len() != 32 {
        return Err(bad());
    }
    Ok(key)
}

/// The unwrapped key for this run of Even (passphrase mode only). Cleared on
/// lock; zeroized when replaced.
fn session_key() -> &'static std::sync::Mutex<Option<Zeroizing<Vec<u8>>>> {
    static K: std::sync::OnceLock<std::sync::Mutex<Option<Zeroizing<Vec<u8>>>>> = std::sync::OnceLock::new();
    K.get_or_init(|| std::sync::Mutex::new(None))
}

/// The vault's key is in the OS keyring and the keyring does not answer.
const KEYRING_AWAY: &str = "your vault's key is in the system keyring, and the keyring is not answering. \
     Unlock the keyring (or sign in to your desktop again), then restart Even. Your vault is safe";

/// No OS credential store (a Linux box without Secret Service): the vault
/// key is wrapped under an Even passphrase in `vault.key.wrapped` (0600).
/// The key is only in memory after the user typed the passphrase.
pub struct PassphraseKey(pub PathBuf);

impl PassphraseKey {
    /// Unlock with the passphrase (or, the very first time, set it).
    pub fn open(&self, pass: &str) -> Result<(), String> {
        let key = match std::fs::read_to_string(&self.0) {
            Ok(w) => unwrap_key(&w, pass)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                // A vault without its wrapped key was made with a key in the
                // OS keyring. A new key here would lock the user out of it.
                if self.vault_elsewhere() {
                    return Err(KEYRING_AWAY.into());
                }
                let mut k = Zeroizing::new(vec![0u8; 32]);
                getrandom::getrandom(&mut k).map_err(|e| e.to_string())?;
                write_private(&self.0, wrap_key(&k, pass, KDF_DEFAULT)?.as_bytes())?;
                k
            }
            Err(e) => return Err(format!("could not read the vault key file: {e}")),
        };
        *session_key().lock().unwrap_or_else(|e| e.into_inner()) = Some(key);
        Ok(())
    }
    fn vault_elsewhere(&self) -> bool {
        !self.0.exists() && self.0.parent().is_some_and(|d| d.join(file_name()).exists())
    }
    pub fn close() {
        *session_key().lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

impl VaultStore for PassphraseKey {
    fn get(&self) -> Option<Zeroizing<Vec<u8>>> {
        session_key().lock().unwrap_or_else(|e| e.into_inner()).clone()
    }
    fn set(&self, _key: &[u8]) -> Result<(), String> {
        // The key is minted by `open` when the passphrase is first set.
        Err(self.missing())
    }
    fn missing(&self) -> String {
        if self.vault_elsewhere() {
            return KEYRING_AWAY.into();
        }
        "the vault is locked: open Settings > Vault and enter your Even passphrase".into()
    }
}

/// The encrypted vault over one directory and one key store.
pub struct Store<'a> {
    pub keys: &'a dyn VaultStore,
    pub dir: PathBuf,
}

impl Store<'_> {
    fn path(&self) -> PathBuf {
        self.dir.join(file_name())
    }

    /// Load the vault. No file = an empty vault (and no keychain access).
    /// A file that does not decrypt is an error, never an empty vault: an
    /// empty result would be saved over the user's cards on the next write.
    pub fn load(&self) -> Result<VaultData, String> {
        let data = match std::fs::read(self.path()) {
            Ok(d) => d,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(VaultData { version: 1, ..Default::default() }),
            Err(e) => return Err(format!("could not read the vault: {e}")),
        };
        if data.len() < 12 + 16 {
            return Err("the vault file is damaged".into());
        }
        let key = self.keys.read()?.ok_or_else(|| self.keys.missing())?;
        let cipher = Aes256Gcm::new_from_slice(&key).map_err(|_| "bad vault key")?;
        let pt = Zeroizing::new(
            cipher
                .decrypt(Nonce::from_slice(&data[..12]), Payload { msg: &data[12..], aad: AAD })
                .map_err(|_| "the vault could not be decrypted (wrong key or damaged file)")?,
        );
        let mut v: VaultData = serde_json::from_slice(&pt).map_err(|_| "the vault contents are damaged".to_string())?;
        let kept = self.keys.rev().map(|s| s.and_then(|s| open_rev(&key, &s)));
        if older(v.rev, kept) {
            v.rev = v.rev.max(kept.flatten().unwrap_or(0));
            v.mark_restored();
        }
        Ok(v)
    }

    pub fn save(&self, v: &mut VaultData) -> Result<(), String> {
        // A refused keychain is an error here, never a reason to mint a key.
        let key = match self.keys.read()? {
            Some(k) => k,
            None => {
                // First write ever: refuse to mint a new key over an existing
                // file (that would orphan the old data).
                if self.path().exists() {
                    return Err(self.keys.missing());
                }
                let mut k = Zeroizing::new(vec![0u8; 32]);
                getrandom::getrandom(&mut k).map_err(|e| e.to_string())?;
                self.keys.set(&k)?;
                k
            }
        };
        // Never below the stored counter, so a vault started afresh cannot
        // be used to wind it back.
        let kept = self.keys.rev().flatten().and_then(|s| open_rev(&key, &s));
        v.rev = v.rev.max(kept.unwrap_or(0)) + 1;
        let pt = Zeroizing::new(serde_json::to_vec(v).map_err(|e| e.to_string())?);
        let cipher = Aes256Gcm::new_from_slice(&key).map_err(|_| "bad vault key")?;
        let mut nonce = [0u8; 12];
        getrandom::getrandom(&mut nonce).map_err(|e| e.to_string())?;
        let ct = cipher
            .encrypt(Nonce::from_slice(&nonce), Payload { msg: &pt, aad: AAD })
            .map_err(|_| "could not encrypt the vault")?;
        let mut out = nonce.to_vec();
        out.extend_from_slice(&ct);
        write_private(&self.path(), &out)?;
        // After the file: a stop in between leaves a file newer than the
        // counter, which is fine.
        self.keys.set_rev(&seal_rev(&key, v.rev)?);
        Ok(())
    }
}

/// Test store that refuses like a keychain whose prompt was denied.
#[cfg(test)]
pub struct DeniedKey;

#[cfg(test)]
impl VaultStore for DeniedKey {
    fn get(&self) -> Option<Zeroizing<Vec<u8>>> {
        None
    }
    fn read(&self) -> Result<Option<Zeroizing<Vec<u8>>>, String> {
        Err(keychain_blocked("User canceled the operation"))
    }
    fn set(&self, _key: &[u8]) -> Result<(), String> {
        Err(keychain_blocked("User canceled the operation"))
    }
}

#[cfg(test)]
pub struct MemKey(pub std::sync::Mutex<Option<Vec<u8>>>);

#[cfg(test)]
impl VaultStore for MemKey {
    fn get(&self) -> Option<Zeroizing<Vec<u8>>> {
        self.0.lock().unwrap().clone().map(Zeroizing::new)
    }
    fn set(&self, key: &[u8]) -> Result<(), String> {
        *self.0.lock().unwrap() = Some(key.to_vec());
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::model::{Card, Limits, Usage};
    use super::*;

    fn tmp() -> PathBuf {
        let d = std::env::temp_dir().join(format!("even-vault-store-{}-{:?}", std::process::id(), std::thread::current().id()));
        let _ = std::fs::remove_dir_all(&d);
        d
    }

    #[test]
    fn round_trip_is_encrypted_at_rest() {
        let dir = tmp();
        let keys = MemKey(Default::default());
        let s = Store { keys: &keys, dir: dir.clone() };
        assert!(s.load().unwrap().cards.is_empty());
        let mut v = VaultData { version: 1, ..Default::default() };
        v.cards.push(Card {
            id: "c1".into(),
            label: "Test".into(),
            number: "4242424242424242".into(),
            exp_month: 12,
            exp_year: 2034,
            cvc: "321".into(),
            name: "Card Holder Name".into(),
            billing: Default::default(),
            limits: Limits::default(),
            usage: Usage::default(),
            created_ms: 1, recheck: false,
        });
        s.save(&mut v).unwrap();
        let raw = std::fs::read(dir.join(file_name())).unwrap();
        let hay = String::from_utf8_lossy(&raw);
        assert!(!hay.contains("4242424242424242"));
        assert!(!hay.contains("Card Holder Name"));
        assert!(!hay.contains("Test"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join(file_name())).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let back = s.load().unwrap();
        assert_eq!(back.cards[0].number, "4242424242424242");
        // Wrong key: an error, never an empty vault.
        let other = MemKey(std::sync::Mutex::new(Some(vec![7u8; 32])));
        assert!(Store { keys: &other, dir: dir.clone() }.load().is_err());
        // Missing key with an existing file: refuse to mint a new one.
        let none = MemKey(Default::default());
        assert!(Store { keys: &none, dir: dir.clone() }.save(&mut v).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    // Cheap argon2 cost so the tests stay fast; the format is identical.
    const TEST_COST: KdfCost = KdfCost { m: 8 * 1024, t: 1, p: 1 };

    #[test]
    fn passphrase_wrap_round_trips_and_rejects_a_wrong_passphrase() {
        let key = [9u8; 32];
        let w = wrap_key(&key, "correct horse battery", TEST_COST).unwrap();
        // No key bytes or passphrase in the wrapped file.
        assert!(!w.contains(&hex_encode(&key)) && !w.contains("correct horse"), "{w}");
        assert_eq!(unwrap_key(&w, "correct horse battery").unwrap().as_slice(), &key);
        assert_eq!(unwrap_key(&w, "wrong horse battery").unwrap_err(), "wrong passphrase");
        assert!(wrap_key(&key, "short", TEST_COST).is_err());
        // A tampered cost (cheaper KDF) is refused, not honoured.
        let weak = w.replace("\"m\":8192", "\"m\":1024");
        assert!(unwrap_key(&weak, "correct horse battery").is_err());
    }

    #[test]
    fn passphrase_store_holds_the_key_only_after_open() {
        let dir = tmp().join("pp");
        let pk = PassphraseKey(dir.join("vault.key.wrapped"));
        PassphraseKey::close();
        assert!(pk.get().is_none());
        assert!(pk.missing().contains("passphrase"));
        // First open sets the passphrase and mints the key (KDF_DEFAULT cost).
        pk.open("a long enough passphrase").unwrap();
        let k1 = pk.get().unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(&pk.0).unwrap().permissions().mode() & 0o777, 0o600);
        }
        let raw = std::fs::read_to_string(&pk.0).unwrap();
        assert!(!raw.contains(&hex_encode(&k1)));
        PassphraseKey::close();
        assert!(pk.get().is_none());
        assert_eq!(pk.open("not the passphrase!").unwrap_err(), "wrong passphrase");
        pk.open("a long enough passphrase").unwrap();
        assert_eq!(pk.get().unwrap().as_slice(), k1.as_slice());
        PassphraseKey::close();
    }

    /// A memory store with a protected counter, like the OS ones.
    struct Counting(MemKey, std::sync::Mutex<Option<String>>);
    impl VaultStore for Counting {
        fn get(&self) -> Option<Zeroizing<Vec<u8>>> {
            self.0.get()
        }
        fn set(&self, key: &[u8]) -> Result<(), String> {
            self.0.set(key)
        }
        fn rev(&self) -> Option<Option<String>> {
            Some(self.1.lock().unwrap().clone())
        }
        fn set_rev(&self, s: &str) {
            *self.1.lock().unwrap() = Some(s.into());
        }
    }

    /// Finding 15: an older copy of the file does not bring back spent limits,
    /// removed phones or wider key hosts.
    #[test]
    fn an_older_copy_of_the_vault_is_noticed() {
        use super::super::model::SecretHosts;
        let dir = tmp().with_extension("rollback");
        let keys = Counting(MemKey(Default::default()), Default::default());
        let st = Store { keys: &keys, dir: dir.clone() };
        let path = dir.join(file_name());
        let mut v = VaultData { version: 1, ..Default::default() };
        let mut c = Card::default();
        c.id = "c1".into();
        c.number = "4242424242424242".into();
        v.cards.push(c);
        v.approvers.push("old-phone".into());
        v.secret_hosts.insert("OPEN".into(), SecretHosts { hosts: vec!["a.com".into()], strict: false });
        v.secret_hosts.insert("TIGHT".into(), SecretHosts { hosts: vec!["b.com".into()], strict: true });
        st.save(&mut v).unwrap();
        let old = std::fs::read(&path).unwrap();
        let old_counter = keys.1.lock().unwrap().clone();
        v.cards[0].usage.used = true;
        st.save(&mut v).unwrap();
        let now = st.load().unwrap();
        assert!(!now.restored && !now.cards[0].recheck, "the newest file is fine");

        let check = |what: &str| {
            let mut back = st.load().unwrap();
            assert!(back.restored && back.cards[0].recheck, "{what}");
            assert!(back.approvers.is_empty());
            assert_eq!(back.secret_hosts.keys().collect::<Vec<_>>(), ["TIGHT"]);
            // It stays marked after the next save, and the number moves on.
            back.cards[0].label = "x".into();
            st.save(&mut back).unwrap();
            let again = st.load().unwrap();
            assert!(!again.restored && again.cards[0].recheck);
        };
        std::fs::write(&path, &old).unwrap();
        check("older file");
        // Deleting or forging the counter does not help.
        for c in [None, Some("00".repeat(36)), Some(seal_rev(&[9u8; 32], 1).unwrap())] {
            *keys.1.lock().unwrap() = c;
            std::fs::write(&path, &old).unwrap();
            check("missing or forged counter");
        }
        // Nor does starting a fresh vault to wind it back.
        std::fs::remove_file(&path).unwrap();
        st.save(&mut VaultData::default()).unwrap();
        std::fs::write(&path, &old).unwrap();
        check("fresh vault first");
        assert_ne!(old_counter, *keys.1.lock().unwrap());
        // A store without a counter, and a file from before counters, load.
        assert!(!older(5, None) && !older(0, Some(None)) && older(0, Some(Some(1))));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Finding 15: no second key beside a vault whose key is in the keyring.
    #[test]
    fn a_passphrase_is_not_set_over_an_existing_vault() {
        let dir = tmp().with_extension("keyring-away");
        let mem = MemKey(Default::default());
        Store { keys: &mem, dir: dir.clone() }.save(&mut VaultData::default()).unwrap();
        let pk = PassphraseKey(dir.join("vault.key.wrapped"));
        let e = pk.open("a long enough passphrase").unwrap_err();
        assert!(e.contains("keyring"), "{e}");
        assert!(!pk.0.exists());
        assert!(pk.missing().contains("keyring"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_denied_keychain_is_a_clear_error_never_a_new_key_or_plaintext() {
        let dir = tmp().with_extension("denied");
        let st = Store { keys: &DeniedKey, dir: dir.clone() };
        // No file yet: loading is fine (no keychain access needed)...
        assert!(st.load().is_ok());
        // ...but the first save cannot mint a key the keychain will not keep.
        let e = st.save(&mut VaultData { version: 1, ..Default::default() }).unwrap_err();
        assert!(e.starts_with(KEYCHAIN_BLOCKED), "{e}");
        assert!(!dir.join(file_name()).exists(), "nothing written");
        // An existing vault with the keychain refusing: a Retry-able error.
        let mem = MemKey(std::sync::Mutex::new(None));
        Store { keys: &mem, dir: dir.clone() }.save(&mut VaultData { version: 1, ..Default::default() }).unwrap();
        let e = st.load().unwrap_err();
        assert!(e.starts_with(KEYCHAIN_BLOCKED) && e.contains("Retry"), "{e}");
        // No key or plaintext file appears beside the vault.
        let names: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        assert_eq!(names, vec![file_name().to_string()]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
