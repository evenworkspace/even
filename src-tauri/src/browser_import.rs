//! Import a Chromium browser profile (Chrome, Brave, Edge, Vivaldi, Chromium)
//! into a workspace. v1 brings over **bookmarks + history**; cookies (the
//! logged-in sessions) are a follow-up — they need per-OS keychain decryption
//! and native cookie injection into the workspace's data store.

use std::path::{Path, PathBuf};

use serde::Serialize;
use tauri::Manager;

/// A Chromium browser and its user-data subdir under the platform's base dir.
/// `kc` is the macOS keychain product name ("<kc> Safe Storage" / account `kc`).
#[allow(dead_code)] // not every field is read on every platform
struct Browser {
    name: &'static str,
    kc: &'static str,
    mac: &'static str,
    win: &'static str,
    linux: &'static str,
}

const BROWSERS: &[Browser] = &[
    Browser { name: "Chrome", kc: "Chrome", mac: "Google/Chrome", win: "Google/Chrome/User Data", linux: "google-chrome" },
    Browser { name: "Brave", kc: "Brave", mac: "BraveSoftware/Brave-Browser", win: "BraveSoftware/Brave-Browser/User Data", linux: "BraveSoftware/Brave-Browser" },
    Browser { name: "Edge", kc: "Microsoft Edge", mac: "Microsoft Edge", win: "Microsoft/Edge/User Data", linux: "microsoft-edge" },
    Browser { name: "Vivaldi", kc: "Vivaldi", mac: "Vivaldi", win: "Vivaldi/User Data", linux: "vivaldi" },
    Browser { name: "Chromium", kc: "Chromium", mac: "Chromium", win: "Chromium/User Data", linux: "chromium" },
];

fn by_name(name: &str) -> Option<&'static Browser> {
    BROWSERS.iter().find(|b| b.name == name)
}

fn home() -> PathBuf {
    crate::home_os()
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

fn user_data_root(b: &Browser) -> PathBuf {
    #[cfg(target_os = "macos")]
    {
        home().join("Library/Application Support").join(b.mac)
    }
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| home().join("AppData/Local"))
            .join(b.win)
    }
    #[cfg(target_os = "linux")]
    {
        home().join(".config").join(b.linux)
    }
}

#[derive(Serialize)]
pub struct BrowserProfile {
    browser: String,
    dir: String,
    name: String,
}

#[derive(Serialize)]
pub struct ProfileScan {
    profiles: Vec<BrowserProfile>,
    /// A browser's data dir is present but its `Local State` couldn't be read.
    /// On macOS this means Even lacks Full Disk Access (the Chromium data dirs
    /// are TCC-protected); the UI shows a "grant access" prompt instead of the
    /// misleading "no profiles found".
    access_blocked: bool,
}

/// Outcome of reading one browser's profile list.
enum ProfileRead {
    Names(Vec<(String, String)>),
    /// `Local State` exists but the OS denied the read (macOS TCC / Full Disk
    /// Access on macOS; a locked or unreadable file elsewhere).
    Blocked,
}

/// List every profile of every installed Chromium browser on this machine.
/// `access_blocked` is set when a data dir is present but unreadable, so the UI
/// can guide the user to grant access rather than claim there are no profiles.
#[tauri::command]
pub async fn browser_profiles() -> ProfileScan {
    // File IO over every installed browser's data dir — off the main thread.
    crate::offmain::run(browser_profiles_blocking).await.unwrap_or(ProfileScan {
        profiles: Vec::new(),
        access_blocked: false,
    })
}

fn browser_profiles_blocking() -> ProfileScan {
    let mut out = Vec::new();
    let mut access_blocked = false;
    for b in BROWSERS {
        let root = user_data_root(b);
        if !root.is_dir() {
            continue;
        }
        match read_profile_names(&root) {
            ProfileRead::Blocked => access_blocked = true,
            ProfileRead::Names(names) => {
                for (dir, name) in names {
                    let p = root.join(&dir);
                    if !p.is_dir() {
                        continue;
                    }
                    out.push(BrowserProfile {
                        browser: b.name.to_string(),
                        dir: p.to_string_lossy().into_owned(),
                        name,
                    });
                }
            }
        }
    }
    ProfileScan { profiles: out, access_blocked }
}

/// `Local State` → `profile.info_cache`: dir → display name. Falls back to a
/// bare "Default" if there's no cache but a Default profile exists. A
/// `PermissionDenied` on the read (macOS TCC) reports `Blocked` so the caller
/// can surface the Full Disk Access prompt.
fn read_profile_names(root: &Path) -> ProfileRead {
    let mut out = Vec::new();
    match std::fs::read_to_string(root.join("Local State")) {
        Ok(text) => {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
                if let Some(cache) = v
                    .get("profile")
                    .and_then(|p| p.get("info_cache"))
                    .and_then(|c| c.as_object())
                {
                    for (dir, info) in cache {
                        let name = info
                            .get("name")
                            .and_then(|n| n.as_str())
                            .unwrap_or(dir)
                            .to_string();
                        out.push((dir.clone(), name));
                    }
                }
            }
        }
        // EPERM/EACCES — the dir exists (we checked is_dir) but the read is
        // denied. On macOS that's TCC: Even needs Full Disk Access.
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => return ProfileRead::Blocked,
        // No `Local State` (browser installed but never run): fall through to
        // the Default-dir fallback below.
        Err(_) => {}
    }
    if out.is_empty() && root.join("Default").is_dir() {
        out.push(("Default".to_string(), "Default".to_string()));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    ProfileRead::Names(out)
}

/// Open System Settings → Privacy & Security → Full Disk Access so the user can
/// grant Even access to read other apps' data (browser profiles live in
/// TCC-protected dirs on macOS). macOS has no API to prompt for Full Disk Access
/// directly, so deep-linking to the pane is the standard flow. No-op elsewhere.
#[tauri::command]
pub fn open_full_disk_access() {
    #[cfg(target_os = "macos")]
    {
        let _ = crate::proc::command("open")
            .arg("x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles")
            .spawn();
    }
}

#[derive(Serialize)]
pub struct ImportItem {
    url: String,
    title: String,
}

#[derive(Serialize)]
pub struct ImportResult {
    bookmarks: Vec<ImportItem>,
    history: Vec<ImportItem>,
    cookies: usize,
    passwords: usize,
}

/// Import a profile's bookmarks + history. `store_id` (the workspace's data
/// store) is reserved for the cookie import that follows.
#[tauri::command]
pub async fn browser_import(
    browser: String,
    profile_dir: String,
    store_id: String,
) -> Result<ImportResult, String> {
    // Keychain + SQLite + decryption over a whole profile: seconds of blocking
    // work, so run it off the main thread.
    crate::offmain::run(move || browser_import_blocking(browser, profile_dir, store_id)).await?
}

fn browser_import_blocking(
    browser: String,
    profile_dir: String,
    store_id: String,
) -> Result<ImportResult, String> {
    let dir = PathBuf::from(&profile_dir);
    let bookmarks = read_bookmarks(&dir);
    let history = read_history(&dir).unwrap_or_default();
    let cookies = import_cookies(&browser, &dir, &store_id);
    let passwords = import_passwords(&browser, &dir);
    eprintln!(
        "[even] import {browser}: {cookies} cookies, {passwords} passwords, {} bookmarks, {} history",
        bookmarks.len(),
        history.len()
    );
    Ok(ImportResult { bookmarks, history, cookies, passwords })
}

#[cfg(target_os = "macos")]
fn import_cookies(browser: &str, dir: &Path, store_id: &str) -> usize {
    match by_name(browser) {
        Some(b) => match cookies::import(b, dir, store_id) {
            Ok(n) => n,
            Err(e) => {
                eprintln!("[even] cookie import failed: {e}");
                0
            }
        },
        None => {
            eprintln!("[even] cookie import: unknown browser {browser}");
            0
        }
    }
}
#[cfg(not(target_os = "macos"))]
fn import_cookies(_browser: &str, _dir: &Path, _store_id: &str) -> usize {
    0 // cookie decryption (DPAPI / libsecret) + injection is macOS-only for now
}

// Decrypt a Chromium profile's cookies (macOS Keychain key + AES-128-CBC, with
// the recent 32-byte SHA256(host) prefix) and inject them into the workspace's
// data store via the native helper (cookies_inject.m).
#[cfg(target_os = "macos")]
mod cookies {
    use super::Browser;
    use std::path::Path;

    extern "C" {
        fn even_inject_cookies(
            store_id: *const u8,
            json: *const std::os::raw::c_char,
        ) -> std::os::raw::c_int;
    }

    fn parse16(hex: &str) -> Option<[u8; 16]> {
        if hex.len() != 32 {
            return None;
        }
        let mut out = [0u8; 16];
        for i in 0..16 {
            out[i] = u8::from_str_radix(hex.get(i * 2..i * 2 + 2)?, 16).ok()?;
        }
        Some(out)
    }

    // Chrome `expires_utc` is microseconds since 1601-01-01; 0 = session cookie.
    fn chrome_time_to_unix(us: i64) -> i64 {
        if us == 0 {
            0
        } else {
            us / 1_000_000 - 11_644_473_600
        }
    }

    // The os_crypt key: PBKDF2-HMAC-SHA1 of the Keychain "<kc> Safe Storage"
    // password. Shared by the cookie and saved-password decryption.
    pub(super) fn key_for(b: &Browser) -> Result<[u8; 16], String> {
        let pw = security_framework::passwords::get_generic_password(
            &format!("{} Safe Storage", b.kc),
            b.kc,
        )
        .map_err(|e| format!("keychain access denied or missing: {e}"))?;
        let mut key = [0u8; 16];
        pbkdf2::pbkdf2_hmac::<sha1::Sha1>(&pw, b"saltysalt", 1003, &mut key);
        Ok(key)
    }

    // v10 AES-128-CBC decrypt → raw plaintext. Cookies additionally carry a
    // 32-byte SHA256(host) prefix (stripped in `decrypt`); saved passwords don't.
    pub(super) fn decrypt_raw(key: &[u8; 16], enc: &[u8]) -> Option<Vec<u8>> {
        if enc.len() < 3 || &enc[..3] != b"v10" {
            return None;
        }
        use cbc::cipher::{block_padding::Pkcs7, BlockDecryptMut, KeyIvInit};
        let iv = [0x20u8; 16];
        cbc::Decryptor::<aes::Aes128>::new(key.into(), &iv.into())
            .decrypt_padded_vec_mut::<Pkcs7>(&enc[3..])
            .ok()
    }

    fn decrypt(key: &[u8; 16], enc: &[u8], host: &str) -> Option<String> {
        let pt = decrypt_raw(key, enc)?;
        // Recent Chromium prepends SHA256(host_key) to a cookie's plaintext.
        let value: &[u8] = if pt.len() >= 32 {
            use sha2::{Digest, Sha256};
            let h = Sha256::digest(host.as_bytes());
            if pt[..32] == h[..] {
                &pt[32..]
            } else {
                &pt
            }
        } else {
            &pt
        };
        String::from_utf8(value.to_vec()).ok()
    }

    pub fn import(b: &Browser, dir: &Path, store_id: &str) -> Result<usize, String> {
        let id16 = parse16(store_id).ok_or("bad store id")?;
        // Newer Chrome/Brave keep cookies under Network/; older ones at the root.
        let src = {
            let net = dir.join("Network").join("Cookies");
            if net.is_file() {
                net
            } else {
                dir.join("Cookies")
            }
        };
        if !src.is_file() {
            eprintln!("[even] cookie import: no Cookies DB in {}", dir.display());
            return Ok(0);
        }

        let key = key_for(b)?;

        // Read from a copy (the browser holds the DB open).
        let tmp = std::env::temp_dir().join(format!("even-ck-{}.db", std::process::id()));
        std::fs::copy(&src, &tmp).map_err(|e| e.to_string())?;
        let cookies = (|| -> rusqlite::Result<Vec<serde_json::Value>> {
            let conn = rusqlite::Connection::open_with_flags(
                &tmp,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )?;
            let mut stmt = conn.prepare(
                "SELECT host_key, name, encrypted_value, path, expires_utc, is_secure, is_httponly FROM cookies",
            )?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, Vec<u8>>(2)?,
                    r.get::<_, String>(3)?,
                    r.get::<_, i64>(4)?,
                    r.get::<_, i64>(5)?,
                    r.get::<_, i64>(6)?,
                ))
            })?;
            let mut out = Vec::new();
            for row in rows {
                let (host, name, enc, path, expires, secure, httponly) = row?;
                if let Some(value) = decrypt(&key, &enc, &host) {
                    out.push(serde_json::json!({
                        "name": name, "value": value, "domain": host, "path": path,
                        "secure": secure != 0, "httpOnly": httponly != 0,
                        "expires": chrome_time_to_unix(expires),
                    }));
                }
            }
            Ok(out)
        })();
        let _ = std::fs::remove_file(&tmp);
        let cookies = cookies.map_err(|e| e.to_string())?;
        if cookies.is_empty() {
            return Ok(0);
        }

        let json = serde_json::Value::Array(cookies).to_string();
        let cjson = std::ffi::CString::new(json).map_err(|e| e.to_string())?;
        let n = unsafe { even_inject_cookies(id16.as_ptr(), cjson.as_ptr()) };
        Ok(n.max(0) as usize)
    }
}

// host portion of a URL, normalized ("https://www.github.com/login" ->
// "github.com"), so a saved login matches the site regardless of a "www." prefix.
pub(crate) fn url_host(u: &str) -> String {
    let after = u.split("://").nth(1).unwrap_or(u);
    let hostport = after.split(['/', '?', '#']).next().unwrap_or("");
    let host = hostport.rsplit('@').next().unwrap_or(hostport); // drop userinfo
    let host = match host.rsplit_once(':') {
        Some((h, p)) if !p.is_empty() && p.chars().all(|c| c.is_ascii_digit()) => h,
        _ => host,
    };
    host.strip_prefix("www.").unwrap_or(host).to_lowercase()
}

// Registrable domain ("mail.google.com" / "accounts.google.com" -> "google.com")
// so a saved login matches the site across its subdomains, like a password
// manager. Uses a small table for common two-level public suffixes (co.uk, …).
pub(crate) fn reg_domain(host: &str) -> String {
    // An IP address is its own site (127.0.0.1 and 10.0.0.1 must not match).
    if host.parse::<std::net::IpAddr>().is_ok() || host.starts_with('[') {
        return host.to_string();
    }
    let labels: Vec<&str> = host.split('.').filter(|s| !s.is_empty()).collect();
    let n = labels.len();
    if n <= 2 {
        return host.to_string();
    }
    const TWO_LEVEL: &[&str] = &[
        "co.uk", "org.uk", "gov.uk", "ac.uk", "me.uk", "co.jp", "com.au", "net.au", "org.au",
        "co.nz", "co.in", "co.za", "com.br", "com.mx", "co.kr", "com.sg", "com.tr",
    ];
    let last2 = format!("{}.{}", labels[n - 2], labels[n - 1]);
    if TWO_LEVEL.contains(&last2.as_str()) {
        format!("{}.{}", labels[n - 3], last2)
    } else {
        last2
    }
}

/// Imported saved logins, keyed by the workspace's data-store id. Persisted
/// across restarts encrypted at rest (AES-256-GCM under a per-install key in the
/// OS keychain), so the on-disk file is useless without the app's keychain
/// access. The UI can ask which usernames exist for a site; the password itself
/// only leaves the backend to be typed into a login form (`password_fill`), so
/// it never enters the webview's JS.
pub(crate) mod passwords {
    use std::sync::{Mutex, OnceLock};

    use serde::{Deserialize, Serialize};

    #[derive(Clone, Serialize, Deserialize)]
    pub struct Credential {
        pub host: String,
        pub username: String,
        pub password: String,
    }

    // The non-secret index (host + username only) — what the account chooser
    // needs. Kept in plaintext so showing the key icon never hits the keychain.
    #[derive(Clone, Serialize, Deserialize)]
    struct Meta {
        host: String,
        username: String,
    }

    fn meta() -> &'static Mutex<Vec<Meta>> {
        static M: OnceLock<Mutex<Vec<Meta>>> = OnceLock::new();
        M.get_or_init(|| Mutex::new(load_index()))
    }

    struct Vault {
        loaded: bool,
        creds: Vec<Credential>,
    }

    fn vault() -> &'static Mutex<Vault> {
        static V: OnceLock<Mutex<Vault>> = OnceLock::new();
        V.get_or_init(|| Mutex::new(Vault { loaded: false, creds: Vec::new() }))
    }

    // Decrypt the password vault into memory on first use — the keychain prompt
    // happens HERE (on the first fill / import), never at startup.
    fn ensure_vault_loaded() {
        let mut v = vault().lock().unwrap();
        if v.loaded {
            return;
        }
        v.creds = load_vault();
        v.loaded = true;
    }

    pub fn set(creds: Vec<Credential>) {
        if creds.is_empty() {
            return;
        }
        ensure_vault_loaded(); // merge with anything already saved
        {
            let mut v = vault().lock().unwrap();
            for c in &creds {
                // De-dupe on (host, username); a re-import refreshes the password.
                v.creds.retain(|e| !(e.host == c.host && e.username == c.username));
            }
            v.creds.extend(creds.iter().cloned());
        }
        {
            let mut m = meta().lock().unwrap();
            for c in &creds {
                m.retain(|e| !(e.host == c.host && e.username == c.username));
                m.push(Meta { host: c.host.clone(), username: c.username.clone() });
            }
        }
        save_index();
        save_vault();
    }

    // Usernames for a site — read from the plaintext index, NO keychain. Matched
    // by registrable domain across all imports, so autofill works from any Space.
    pub fn accounts(host: &str) -> Vec<String> {
        let want = super::reg_domain(host);
        let m = meta().lock().unwrap();
        let mut seen = std::collections::HashSet::new();
        let mut out = Vec::new();
        for e in m.iter().filter(|e| super::reg_domain(&e.host) == want) {
            if seen.insert(e.username.clone()) {
                out.push(e.username.clone());
            }
        }
        out
    }

    // The password to fill — decrypts the vault on first use (keychain prompt).
    pub fn secret(host: &str, username: &str) -> Option<String> {
        ensure_vault_loaded();
        let want = super::reg_domain(host);
        let v = vault().lock().unwrap();
        v.creds
            .iter()
            .find(|c| super::reg_domain(&c.host) == want && c.username == username)
            .map(|c| c.password.clone())
    }

    // ---- persistence --------------------------------------------------------
    // Two files: a plaintext username index (host + username) and an encrypted
    // password vault. Only the vault touches the keychain, and only when a
    // password is actually read — so startup + the key icon stay prompt-free.

    #[cfg(target_os = "macos")]
    fn dir() -> Option<std::path::PathBuf> {
        let home = crate::home_os()?;
        let d = std::path::PathBuf::from(home).join("Library/Application Support/even");
        std::fs::create_dir_all(&d).ok()?;
        Some(d)
    }

    #[cfg(target_os = "macos")]
    fn write_0600(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
        use std::io::Write;
        use std::os::unix::fs::OpenOptionsExt;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(path)?;
        f.write_all(bytes)
    }

    #[cfg(target_os = "macos")]
    fn load_index() -> Vec<Meta> {
        (|| -> Option<Vec<Meta>> {
            let data = std::fs::read(dir()?.join("passwords.idx")).ok()?;
            serde_json::from_slice(&data).ok()
        })()
        .unwrap_or_default()
    }

    #[cfg(target_os = "macos")]
    fn save_index() {
        if let Some(d) = dir() {
            if let Ok(json) = serde_json::to_vec(&*meta().lock().unwrap()) {
                let _ = write_0600(&d.join("passwords.idx"), &json);
            }
        }
    }

    // A 32-byte key kept in the keychain (created once). Only the password vault
    // is encrypted with it, so this is touched only when a password is filled.
    #[cfg(target_os = "macos")]
    fn store_key() -> Option<[u8; 32]> {
        use security_framework::passwords as kc;
        const SVC: &str = "Even Saved Passwords";
        const ACC: &str = "Even";
        // Dev sandbox (EVEN_MEMORY_NO_KEYCHAIN, as Memory and Passkeys use): a
        // 0600 key file beside the vault instead of the login keychain.
        if std::env::var_os("EVEN_MEMORY_NO_KEYCHAIN").is_some() {
            let f = dir()?.join("passwords.key");
            if let Ok(k) = std::fs::read(&f) {
                if k.len() == 32 {
                    let mut a = [0u8; 32];
                    a.copy_from_slice(&k);
                    return Some(a);
                }
            }
            let mut k = [0u8; 32];
            getrandom::getrandom(&mut k).ok()?;
            write_0600(&f, &k).ok()?;
            return Some(k);
        }
        if let Ok(k) = kc::get_generic_password(SVC, ACC) {
            if k.len() == 32 {
                let mut a = [0u8; 32];
                a.copy_from_slice(&k);
                return Some(a);
            }
        }
        let mut k = [0u8; 32];
        getrandom::getrandom(&mut k).ok()?;
        kc::set_generic_password(SVC, ACC, &k).ok()?;
        Some(k)
    }

    #[cfg(target_os = "macos")]
    fn load_vault() -> Vec<Credential> {
        (|| -> Option<Vec<Credential>> {
            use aes_gcm::{
                aead::{Aead, KeyInit},
                Aes256Gcm, Nonce,
            };
            let data = std::fs::read(dir()?.join("passwords.vault")).ok()?; // no file → no keychain
            if data.len() < 13 {
                return None;
            }
            let key = store_key()?;
            let cipher = Aes256Gcm::new_from_slice(&key).ok()?;
            let pt = cipher.decrypt(Nonce::from_slice(&data[..12]), &data[12..]).ok()?;
            serde_json::from_slice(&pt).ok()
        })()
        .unwrap_or_default()
    }

    #[cfg(target_os = "macos")]
    fn save_vault() {
        let r = (|| -> Result<(), String> {
            use aes_gcm::{
                aead::{Aead, KeyInit},
                Aes256Gcm, Nonce,
            };
            let d = dir().ok_or("no data dir")?;
            let key = store_key().ok_or("no keychain key")?;
            let json = {
                let v = vault().lock().unwrap();
                serde_json::to_vec(&v.creds).map_err(|e| e.to_string())?
            };
            let cipher = Aes256Gcm::new_from_slice(&key).map_err(|e| e.to_string())?;
            let mut nonce = [0u8; 12];
            getrandom::getrandom(&mut nonce).map_err(|e| e.to_string())?;
            let ct = cipher
                .encrypt(Nonce::from_slice(&nonce), json.as_ref())
                .map_err(|e| e.to_string())?;
            let mut out = nonce.to_vec();
            out.extend_from_slice(&ct);
            write_0600(&d.join("passwords.vault"), &out).map_err(|e| e.to_string())
        })();
        if let Err(e) = r {
            eprintln!("[even] password persist failed: {e}");
        }
    }

    #[cfg(not(target_os = "macos"))]
    fn load_index() -> Vec<Meta> {
        Vec::new()
    }
    #[cfg(not(target_os = "macos"))]
    fn save_index() {}
    #[cfg(not(target_os = "macos"))]
    fn load_vault() -> Vec<Credential> {
        Vec::new()
    }
    #[cfg(not(target_os = "macos"))]
    fn save_vault() {}
}

#[cfg(target_os = "macos")]
fn import_passwords(browser: &str, dir: &Path) -> usize {
    let Some(b) = by_name(browser) else { return 0 };
    match passwords_decrypt(b, dir) {
        Ok(n) => n,
        Err(e) => {
            eprintln!("[even] password import failed: {e}");
            0
        }
    }
}
#[cfg(not(target_os = "macos"))]
fn import_passwords(_browser: &str, _dir: &Path) -> usize {
    0 // DPAPI / libsecret saved-password decryption is macOS-only for now
}

// Decrypt a profile's saved logins (Login Data SQLite, same v10/AES key as
// cookies but no domain-hash prefix) into the password store.
#[cfg(target_os = "macos")]
fn passwords_decrypt(b: &Browser, dir: &Path) -> Result<usize, String> {
    let src = dir.join("Login Data");
    if !src.is_file() {
        return Ok(0);
    }
    let key = cookies::key_for(b)?;
    let tmp = std::env::temp_dir().join(format!("even-ld-{}.db", std::process::id()));
    std::fs::copy(&src, &tmp).map_err(|e| e.to_string())?;
    let creds = (|| -> rusqlite::Result<Vec<passwords::Credential>> {
        let conn = rusqlite::Connection::open_with_flags(
            &tmp,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        let mut stmt = conn.prepare(
            "SELECT origin_url, username_value, password_value FROM logins WHERE blacklisted_by_user=0",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1).unwrap_or_default(),
                r.get::<_, Vec<u8>>(2)?,
            ))
        })?;
        let mut out = Vec::new();
        for row in rows {
            let (origin, username, enc) = row?;
            if username.is_empty() {
                continue;
            }
            if let Some(pt) = cookies::decrypt_raw(&key, &enc) {
                if let Ok(password) = String::from_utf8(pt) {
                    if password.is_empty() {
                        continue;
                    }
                    out.push(passwords::Credential {
                        host: url_host(&origin),
                        username,
                        password,
                    });
                }
            }
        }
        Ok(out)
    })();
    let _ = std::fs::remove_file(&tmp);
    let creds = creds.map_err(|e| e.to_string())?;
    let n = creds.len();
    passwords::set(creds);
    Ok(n)
}

/// Saved-login usernames for a site within a workspace. Passwords never leave
/// the backend — only the usernames the UI shows in the account chooser.
#[tauri::command]
pub fn password_accounts(store_id: String, url: String) -> Vec<String> {
    let _ = store_id; // lookup is global across stores; store_id kept for the API
    passwords::accounts(&url_host(&url))
}

/// Type a saved login into the given tab's focused login form. The password is
/// looked up in the backend and injected straight into the page; it is never
/// returned to the caller or stored in the frontend.
#[tauri::command]
pub async fn password_fill(
    app: tauri::AppHandle,
    label: String,
    store_id: String,
    url: String,
    username: String,
) -> Result<bool, String> {
    // First call unlocks the vault (keychain + AES decrypt) — keep that off the
    // main thread. The eval at the end dispatches, so it's thread-safe here.
    crate::offmain::run(move || password_fill_blocking(app, label, store_id, url, username))
        .await?
}

fn password_fill_blocking(
    app: tauri::AppHandle,
    label: String,
    store_id: String,
    url: String,
    username: String,
) -> Result<bool, String> {
    let _ = store_id; // lookup is global across stores; store_id kept for the API
    let host = url_host(&url);
    let secret =
        passwords::secret(&host, &username).ok_or("no saved password for that account")?;
    let u = serde_json::to_string(&username).map_err(|e| e.to_string())?;
    let p = serde_json::to_string(&secret).map_err(|e| e.to_string())?;
    // Fill the password field + the nearest preceding username field. If the page
    // has no password field yet (email-first flows like Google), fill the visible
    // username field so the next step can be reached.
    let js = format!(
        r#"(function(u,p){{
  function set(el,v){{var d=Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype,'value');if(d&&d.set){{d.set.call(el,v);}}else{{el.value=v;}}el.dispatchEvent(new Event('input',{{bubbles:true}}));el.dispatchEvent(new Event('change',{{bubbles:true}}));}}
  var pw=document.querySelector('input[type="password"]:not([disabled])');
  if(pw){{
    var ins=Array.prototype.slice.call(document.querySelectorAll('input'));
    var pi=ins.indexOf(pw),user=null;
    for(var i=pi-1;i>=0;i--){{var t=(ins[i].type||'').toLowerCase();if(t==='text'||t==='email'||t==='tel'||ins[i].autocomplete==='username'){{user=ins[i];break;}}}}
    if(user) set(user,u);
    set(pw,p);
    return true;
  }}
  var uf=document.querySelector('input[autocomplete="username"]:not([disabled]),input[type="email"]:not([disabled]),input[type="text"]:not([disabled])');
  if(uf){{ set(uf,u); return true; }}
  return false;
}})({u},{p})"#
    );
    let wv = app
        .get_webview(&label)
        .ok_or_else(|| format!("no webview {label}"))?;
    wv.eval(&js).map_err(|e| e.to_string())?;
    Ok(true)
}

fn read_bookmarks(dir: &Path) -> Vec<ImportItem> {
    let mut out = Vec::new();
    if let Ok(text) = std::fs::read_to_string(dir.join("Bookmarks")) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&text) {
            if let Some(roots) = v.get("roots").and_then(|r| r.as_object()) {
                for node in roots.values() {
                    collect_bookmarks(node, &mut out);
                }
            }
        }
    }
    out
}

fn collect_bookmarks(node: &serde_json::Value, out: &mut Vec<ImportItem>) {
    match node.get("type").and_then(|t| t.as_str()) {
        Some("url") => {
            if let Some(url) = node.get("url").and_then(|u| u.as_str()) {
                out.push(ImportItem {
                    url: url.to_string(),
                    title: node.get("name").and_then(|n| n.as_str()).unwrap_or("").to_string(),
                });
            }
        }
        _ => {
            if let Some(children) = node.get("children").and_then(|c| c.as_array()) {
                for c in children {
                    collect_bookmarks(c, out);
                }
            }
        }
    }
}

fn read_history(dir: &Path) -> Result<Vec<ImportItem>, String> {
    let src = dir.join("History");
    if !src.is_file() {
        return Ok(vec![]);
    }
    // Chrome holds the DB open (WAL), so read from a copy.
    let tmp = std::env::temp_dir().join(format!("even-hist-{}.db", std::process::id()));
    std::fs::copy(&src, &tmp).map_err(|e| e.to_string())?;
    let result = (|| -> rusqlite::Result<Vec<ImportItem>> {
        let conn = rusqlite::Connection::open_with_flags(
            &tmp,
            rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
        )?;
        let mut stmt = conn.prepare(
            "SELECT url, title FROM urls WHERE url LIKE 'http%' ORDER BY last_visit_time DESC LIMIT 2000",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(ImportItem {
                url: r.get::<_, String>(0)?,
                title: r.get::<_, String>(1).unwrap_or_default(),
            })
        })?;
        rows.collect()
    })();
    let _ = std::fs::remove_file(&tmp);
    result.map_err(|e| e.to_string())
}


#[cfg(test)]
mod tests {
    use super::*;

    /// The driver is now SQLCipher (see `Cargo.toml`), and SQLCipher is a strict
    /// superset of SQLite: a connection that never issues `PRAGMA key` behaves
    /// exactly like stock SQLite. This test is the guard on that claim for the
    /// one place it matters — Chromium's profile databases are ORDINARY
    /// unencrypted SQLite files we do not own and cannot re-key, so if linking
    /// SQLCipher made `Connection::open*` refuse them, browser import would
    /// break wholesale.
    #[test]
    fn history_import_still_reads_an_unencrypted_sqlite_file() {
        let dir = std::env::temp_dir().join(format!("even-bi-{}-{:?}", std::process::id(), std::thread::current().id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let db = dir.join("History");

        // Build a Chromium-shaped `urls` table the way Chrome does: plain
        // SQLite, no key, no cipher pragmas.
        {
            let conn = rusqlite::Connection::open(&db).unwrap();
            conn.execute_batch(
                "CREATE TABLE urls (id INTEGER PRIMARY KEY, url TEXT, title TEXT, last_visit_time INTEGER);
                 INSERT INTO urls (url, title, last_visit_time) VALUES ('https://even.dev', 'Even', 200);
                 INSERT INTO urls (url, title, last_visit_time) VALUES ('https://news.example', 'News', 100);
                 INSERT INTO urls (url, title, last_visit_time) VALUES ('chrome://settings', 'Settings', 300);",
            )
            .unwrap();
        }

        // The file really is unencrypted: a stock SQLite file starts with this
        // 16-byte magic. If SQLCipher had silently encrypted it (it does not
        // without a key) the header would be ciphertext and this would fail.
        let head = std::fs::read(&db).unwrap();
        assert_eq!(&head[..16], b"SQLite format 3\0", "the profile DB must stay plain SQLite");

        let items = read_history(&dir).unwrap();
        assert_eq!(items.len(), 2, "chrome:// rows are filtered, http(s) rows are kept");
        assert_eq!(items[0].url, "https://even.dev", "ordered by last_visit_time DESC");
        assert_eq!(items[0].title, "Even");
        assert_eq!(items[1].url, "https://news.example");

        let _ = std::fs::remove_dir_all(&dir);
    }

    /// SQLCipher is actually linked in, not just requested in Cargo.toml. On
    /// stock SQLite `PRAGMA cipher_version` returns no row at all, so this
    /// fails loudly if the feature flag ever regresses to plain `bundled` and
    /// the memory database silently goes back to being written in the clear.
    #[test]
    fn the_bundled_driver_is_sqlcipher() {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        let version: String = conn
            .query_row("PRAGMA cipher_version", [], |r| r.get(0))
            .expect("PRAGMA cipher_version returned nothing: this build is NOT SQLCipher");
        assert!(!version.trim().is_empty(), "empty cipher_version");
    }
}
