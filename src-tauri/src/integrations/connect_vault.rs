//! Even Connect secret vault: every connector credential lives in the OS
//! keychain (macOS Keychain, Windows Credential Manager, Linux Secret Service),
//! one item per secret name under the `io.tryeven.app.connect` service.
//!
//! Layout under `~/.even/connect`:
//! - `vault-index.json`: `{ "names": [...] }`, the secret NAMES held in the
//!   keychain, never a value. Keychains cannot be enumerated portably, and
//!   "is this service connected" runs for every connector in the catalog, so
//!   presence checks read this index instead of touching the keychain.
//! - `secrets.json` (0600): the pre-keychain store. On startup every value in
//!   it moves into the keychain and the file is removed. It survives only when
//!   the keychain refuses a value (no keychain on a headless Linux box, a
//!   locked keychain): those entries stay in the file and keep working, and
//!   new writes the keychain refuses land there too. No plaintext backup is
//!   kept after a clean migration; that would defeat the point of the move.
//!
//! The Node runtime never reads the keychain. It asks the bridge
//! (`/connect/secret`), which reads through `get` here.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::json;

pub const KEYCHAIN_SERVICE: &str = "io.tryeven.app.connect";

/// The backing secret store. The real one is the OS keychain; tests use an
/// in-memory store so they never touch (or prompt for) the user's keychain.
pub trait SecretStore: Send + Sync {
    fn get(&self, name: &str) -> Option<String>;
    fn set(&self, name: &str, value: &str) -> Result<(), String>;
    fn delete(&self, name: &str);
}

/// One keychain item per secret name.
pub struct KeychainStore;

impl SecretStore for KeychainStore {
    fn get(&self, name: &str) -> Option<String> {
        keyring::Entry::new(KEYCHAIN_SERVICE, name)
            .ok()?
            .get_password()
            .ok()
            .filter(|v| !v.is_empty())
    }

    /// Write, then VERIFY through a fresh Entry (same reasoning as
    /// telegram::store_token): a keychain can accept a write and still not
    /// return it, and a build without a platform backend silently uses a mock
    /// store that answers only from the same Entry object.
    fn set(&self, name: &str, value: &str) -> Result<(), String> {
        keyring::Entry::new(KEYCHAIN_SERVICE, name)
            .and_then(|e| e.set_password(value))
            .map_err(|e| e.to_string())?;
        let back = keyring::Entry::new(KEYCHAIN_SERVICE, name)
            .and_then(|e| e.get_password())
            .map_err(|e| e.to_string())?;
        if back != value {
            return Err("the keychain accepted the value but did not keep it".into());
        }
        Ok(())
    }

    fn delete(&self, name: &str) {
        if let Ok(e) = keyring::Entry::new(KEYCHAIN_SERVICE, name) {
            let _ = e.delete_credential();
        }
    }
}

/// In-memory store for tests. `fail` makes every write fail, to exercise the
/// keychain-unavailable path.
#[cfg(test)]
#[derive(Default)]
pub struct MemStore {
    pub map: Mutex<HashMap<String, String>>,
    pub fail: bool,
}

#[cfg(test)]
impl SecretStore for MemStore {
    fn get(&self, name: &str) -> Option<String> {
        self.map.lock().unwrap().get(name).cloned()
    }
    fn set(&self, name: &str, value: &str) -> Result<(), String> {
        if self.fail {
            return Err("no keychain".into());
        }
        self.map.lock().unwrap().insert(name.into(), value.into());
        Ok(())
    }
    fn delete(&self, name: &str) {
        self.map.lock().unwrap().remove(name);
    }
}

/// What a migration did: names moved into the keychain, and names the keychain
/// refused (left in secrets.json so nothing is lost).
#[derive(Debug, Default, PartialEq)]
pub struct Migration {
    pub moved: Vec<String>,
    pub kept: Vec<String>,
}

/// The vault over one store and one connect home. Pure file + store logic, so
/// tests drive it with a temp dir and a MemStore.
pub struct Vault<'a> {
    store: &'a dyn SecretStore,
    home: PathBuf,
}

impl<'a> Vault<'a> {
    pub fn new(store: &'a dyn SecretStore, home: &Path) -> Self {
        Vault { store, home: home.to_path_buf() }
    }

    fn legacy_path(&self) -> PathBuf {
        self.home.join("secrets.json")
    }
    fn index_path(&self) -> PathBuf {
        self.home.join("vault-index.json")
    }

    fn read_legacy(&self) -> BTreeMap<String, String> {
        fs::read_to_string(self.legacy_path())
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    /// Rewrite secrets.json, or remove it once nothing is left in it.
    fn write_legacy(&self, s: &BTreeMap<String, String>) -> Result<(), String> {
        let p = self.legacy_path();
        if s.is_empty() {
            if p.exists() {
                fs::remove_file(&p).map_err(|e| e.to_string())?;
            }
            return Ok(());
        }
        write_private(&p, &serde_json::to_string_pretty(s).map_err(|e| e.to_string())?)
    }

    fn read_index(&self) -> BTreeSet<String> {
        fs::read_to_string(self.index_path())
            .ok()
            .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
            .and_then(|v| {
                v["names"].as_array().map(|a| {
                    a.iter().filter_map(|n| n.as_str().map(String::from)).collect()
                })
            })
            .unwrap_or_default()
    }

    fn write_index(&self, names: &BTreeSet<String>) -> Result<(), String> {
        write_private(
            &self.index_path(),
            &serde_json::to_string_pretty(&json!({ "version": 1, "names": names }))
                .map_err(|e| e.to_string())?,
        )
    }

    /// Every stored secret name (keychain index plus any file leftovers).
    /// Names only: this never reads a value.
    pub fn names(&self) -> BTreeSet<String> {
        let mut n = self.read_index();
        n.extend(self.read_legacy().into_keys());
        n
    }

    /// Keychain first (when the index says it holds the name), then the file.
    pub fn get(&self, name: &str) -> Option<String> {
        if self.read_index().contains(name) {
            if let Some(v) = self.store.get(name) {
                return Some(v);
            }
        }
        self.read_legacy().get(name).cloned().filter(|v| !v.is_empty())
    }

    /// Store a value in the keychain. When the keychain refuses it the value
    /// goes to secrets.json (0600) instead, so connecting still works on a
    /// machine without a usable keychain; returns whether the keychain took it.
    pub fn set(&self, name: &str, value: &str) -> Result<bool, String> {
        let mut index = self.read_index();
        let mut legacy = self.read_legacy();
        match self.store.set(name, value) {
            Ok(()) => {
                index.insert(name.to_string());
                self.write_index(&index)?;
                if legacy.remove(name).is_some() {
                    self.write_legacy(&legacy)?;
                }
                Ok(true)
            }
            Err(e) => {
                eprintln!("even-connect: keychain refused {name} ({e}); keeping it in secrets.json");
                if index.remove(name) {
                    self.store.delete(name);
                    self.write_index(&index)?;
                }
                legacy.insert(name.to_string(), value.to_string());
                self.write_legacy(&legacy)?;
                Ok(false)
            }
        }
    }

    pub fn delete(&self, name: &str) -> Result<(), String> {
        let mut index = self.read_index();
        if index.remove(name) {
            self.write_index(&index)?;
        }
        self.store.delete(name);
        let mut legacy = self.read_legacy();
        if legacy.remove(name).is_some() {
            self.write_legacy(&legacy)?;
        }
        Ok(())
    }

    /// Move every value in secrets.json into the keychain. Entries the keychain
    /// refuses stay in the file; the file is removed once it is empty.
    pub fn migrate(&self) -> Result<Migration, String> {
        let legacy = self.read_legacy();
        let mut out = Migration::default();
        if legacy.is_empty() {
            // An empty or unparseable leftover file: drop it only if it is
            // truly empty, never a file we failed to parse.
            if fs::read_to_string(self.legacy_path()).ok().as_deref().map(str::trim) == Some("{}") {
                let _ = fs::remove_file(self.legacy_path());
            }
            return Ok(out);
        }
        let mut index = self.read_index();
        let mut remaining = BTreeMap::new();
        for (name, value) in legacy {
            match self.store.set(&name, &value) {
                Ok(()) => {
                    index.insert(name.clone());
                    out.moved.push(name);
                }
                Err(_) => {
                    out.kept.push(name.clone());
                    remaining.insert(name, value);
                }
            }
        }
        // Index first: a reader between these two writes then finds the name
        // in the keychain rather than nowhere.
        self.write_index(&index)?;
        self.write_legacy(&remaining)?;
        Ok(out)
    }
}

fn write_private(p: &Path, body: &str) -> Result<(), String> {
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::write(p, body).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(p, fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

// ---------- process-wide vault ----------

fn store() -> &'static dyn SecretStore {
    #[cfg(not(test))]
    {
        static S: KeychainStore = KeychainStore;
        &S
    }
    #[cfg(test)]
    {
        static S: std::sync::OnceLock<MemStore> = std::sync::OnceLock::new();
        S.get_or_init(MemStore::default)
    }
}

fn home() -> PathBuf {
    crate::agents::even_home().join("connect")
}

/// Serializes read-modify-write of the index and file across threads.
fn lock() -> std::sync::MutexGuard<'static, ()> {
    static L: std::sync::OnceLock<Mutex<()>> = std::sync::OnceLock::new();
    L.get_or_init(|| Mutex::new(())).lock().unwrap_or_else(|e| e.into_inner())
}

/// Values read from the keychain this session, so the runtime's per-call
/// lookups do not hit the keychain every time. Keyed by home + name; every
/// write and delete here keeps it in step (Even is the only writer).
fn cache() -> std::sync::MutexGuard<'static, HashMap<String, String>> {
    static C: std::sync::OnceLock<Mutex<HashMap<String, String>>> = std::sync::OnceLock::new();
    C.get_or_init(|| Mutex::new(HashMap::new())).lock().unwrap_or_else(|e| e.into_inner())
}

fn cache_key(home: &Path, name: &str) -> String {
    format!("{}\u{0}{name}", home.display())
}

pub fn get(name: &str) -> Option<String> {
    let h = home();
    let key = cache_key(&h, name);
    if let Some(v) = cache().get(&key) {
        return Some(v.clone());
    }
    let v = {
        let _g = lock();
        Vault::new(store(), &h).get(name)
    }?;
    cache().insert(key, v.clone());
    Some(v)
}

pub fn names() -> BTreeSet<String> {
    let _g = lock();
    Vault::new(store(), &home()).names()
}

pub fn set(name: &str, value: &str) -> Result<(), String> {
    let h = home();
    let _g = lock();
    Vault::new(store(), &h).set(name, value)?;
    cache().insert(cache_key(&h, name), value.to_string());
    Ok(())
}

pub fn delete(name: &str) -> Result<(), String> {
    let h = home();
    let _g = lock();
    cache().remove(&cache_key(&h, name));
    Vault::new(store(), &h).delete(name)
}

/// Startup: move secrets.json into the keychain. Run off the main thread (a
/// keychain write can block on a locked keychain).
pub fn migrate_on_startup() {
    let h = home();
    if !h.join("secrets.json").exists() {
        return;
    }
    let _g = lock();
    match Vault::new(store(), &h).migrate() {
        Ok(m) if !m.moved.is_empty() || !m.kept.is_empty() => {
            eprintln!(
                "even-connect: moved {} secret(s) into the OS keychain{}",
                m.moved.len(),
                if m.kept.is_empty() {
                    String::new()
                } else {
                    format!("; {} stay in secrets.json (keychain refused them)", m.kept.len())
                }
            );
        }
        Ok(_) => {}
        Err(e) => eprintln!("even-connect: keychain migration failed: {e}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp() -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "even-vault-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn migration_moves_everything_and_removes_the_file() {
        let home = tmp();
        fs::write(home.join("secrets.json"), r#"{"GMAIL_TOKEN":"g1","STRIPE_API_KEY":"sk"}"#).unwrap();
        let store = MemStore::default();
        let v = Vault::new(&store, &home);
        let m = v.migrate().unwrap();
        assert_eq!(m.moved, vec!["GMAIL_TOKEN".to_string(), "STRIPE_API_KEY".to_string()]);
        assert!(m.kept.is_empty());
        assert!(!home.join("secrets.json").exists(), "file must go after a clean migration");
        assert_eq!(store.get("GMAIL_TOKEN").as_deref(), Some("g1"));
        assert_eq!(v.get("STRIPE_API_KEY").as_deref(), Some("sk"));
        assert!(v.names().contains("GMAIL_TOKEN"));
        // The index holds names only.
        let idx = fs::read_to_string(home.join("vault-index.json")).unwrap();
        assert!(idx.contains("GMAIL_TOKEN") && !idx.contains("g1"));
        // Idempotent.
        assert_eq!(v.migrate().unwrap(), Migration::default());
    }

    #[test]
    fn migration_keeps_values_the_keychain_refuses() {
        let home = tmp();
        fs::write(home.join("secrets.json"), r#"{"A_KEY":"a"}"#).unwrap();
        let store = MemStore { fail: true, ..Default::default() };
        let v = Vault::new(&store, &home);
        let m = v.migrate().unwrap();
        assert_eq!(m.kept, vec!["A_KEY".to_string()]);
        assert!(home.join("secrets.json").exists());
        assert_eq!(v.get("A_KEY").as_deref(), Some("a"), "still readable from the file");
    }

    #[test]
    fn set_falls_back_to_the_file_without_a_keychain() {
        let home = tmp();
        let store = MemStore { fail: true, ..Default::default() };
        let v = Vault::new(&store, &home);
        assert!(!v.set("X_KEY", "x").unwrap());
        assert_eq!(v.get("X_KEY").as_deref(), Some("x"));
        v.delete("X_KEY").unwrap();
        assert_eq!(v.get("X_KEY"), None);
        assert!(!home.join("secrets.json").exists());
    }

    #[test]
    fn set_get_delete_round_trip_and_file_entry_is_superseded() {
        let home = tmp();
        fs::write(home.join("secrets.json"), r#"{"A_KEY":"old","B_KEY":"b"}"#).unwrap();
        let store = MemStore::default();
        let v = Vault::new(&store, &home);
        assert!(v.set("A_KEY", "new").unwrap());
        assert_eq!(v.get("A_KEY").as_deref(), Some("new"));
        // The stale file copy is gone, the other file entry untouched.
        let legacy = fs::read_to_string(home.join("secrets.json")).unwrap();
        assert!(!legacy.contains("A_KEY") && legacy.contains("B_KEY"));
        v.delete("A_KEY").unwrap();
        assert_eq!(v.get("A_KEY"), None);
        assert_eq!(store.get("A_KEY"), None);
        assert!(!v.names().contains("A_KEY"));
    }
}
