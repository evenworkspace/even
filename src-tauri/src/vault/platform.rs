//! Where the vault key lives and how the user proves it is them, per OS.
//!
//! | OS | key store (`VaultStore`) | unlock (`VaultUnlock`) |
//! | --- | --- | --- |
//! | macOS | Keychain | Touch ID or the Mac password (passkeys.m) |
//! | Windows | Credential Manager, else a DPAPI-sealed file | Windows Hello, else the Windows sign-in password |
//! | Linux | Secret Service (GNOME Keyring, KWallet), else an Even passphrase (argon2id) | polkit (auth_self), else the Even passphrase |
//!
//! The vault file itself (store.rs, AES-256-GCM) is the same everywhere;
//! only the 32-byte key's home and the "is this the user" check differ.
//! Nothing here ever writes the key or a secret in plain text.

use std::path::PathBuf;

#[allow(unused_imports)]
use super::store::{self, FileKey, KeychainKey, PassphraseKey, VaultStore};
use tauri::AppHandle;

/// How the user confirms. The UI names it ("Confirm with Touch ID").
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum UnlockMethod {
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    TouchId,
    WindowsHello,
    /// The OS account password (Windows without Hello, Linux polkit).
    SystemPassword,
    /// An Even passphrase (Linux with no Secret Service or no polkit).
    Passphrase,
}

impl UnlockMethod {
    pub fn label(self) -> &'static str {
        match self {
            UnlockMethod::TouchId => "Touch ID",
            UnlockMethod::WindowsHello => "Windows Hello",
            UnlockMethod::SystemPassword => "your system password",
            UnlockMethod::Passphrase => "your Even passphrase",
        }
    }
}

pub trait VaultUnlock: Send + Sync {
    fn method(&self) -> UnlockMethod;
    /// Ask the user. Ok(false) = they cancelled or failed; Err = this machine
    /// cannot ask at all. `passphrase` is only used by passphrase unlock.
    fn verify(&self, app: Option<&AppHandle>, reason: &str, passphrase: Option<&str>) -> Result<bool, String>;
}

/// Dev/live-test hook: skip the OS prompt. Debug builds only.
fn test_approve() -> bool {
    crate::dev_switch::on("EVEN_VAULT_TEST_APPROVE")
}

fn wrapped_key_path() -> PathBuf {
    store::vault_dir().join("vault.key.wrapped")
}

/// Passphrase mode on any OS (debug only): exercises the Linux fallback on a
/// Mac or Windows box.
fn force_passphrase() -> bool {
    crate::dev_switch::on("EVEN_VAULT_FORCE_PASSPHRASE")
}

/// True when the key is wrapped under an Even passphrase instead of living in
/// an OS credential store.
pub fn passphrase_mode() -> bool {
    // Forced (debug), or the user chose a passphrase because this computer's
    // keychain is unusable (vault_use_passphrase wrote the wrapped key).
    if force_passphrase() || wrapped_key_path().exists() {
        return true;
    }
    #[cfg(target_os = "linux")]
    {
        !linux::secret_service_ok()
    }
    #[cfg(not(target_os = "linux"))]
    {
        false
    }
}

/// The key store for this machine.
pub fn store() -> Box<dyn VaultStore> {
    if crate::dev_switch::get("EVEN_MEMORY_NO_KEYCHAIN").is_some() {
        return Box::new(FileKey(store::vault_dir().join("vault.key")));
    }
    if passphrase_mode() {
        return Box::new(PassphraseKey(wrapped_key_path()));
    }
    #[cfg(windows)]
    {
        Box::new(windows::CredOrDpapi)
    }
    #[cfg(not(windows))]
    {
        Box::new(KeychainKey)
    }
}

/// The unlock check for this machine.
pub fn unlocker() -> Box<dyn VaultUnlock> {
    if passphrase_mode() {
        return Box::new(PassphraseUnlock);
    }
    #[cfg(target_os = "macos")]
    {
        Box::new(mac::TouchId)
    }
    #[cfg(windows)]
    {
        Box::new(windows::Hello)
    }
    #[cfg(target_os = "linux")]
    {
        Box::new(linux::Polkit)
    }
    #[cfg(not(any(target_os = "macos", windows, target_os = "linux")))]
    {
        Box::new(PassphraseUnlock)
    }
}

/// Unlock = unwrap the vault key with the passphrase (or set it the first
/// time). A wrong passphrase is Ok(false), like a failed fingerprint.
pub struct PassphraseUnlock;

impl VaultUnlock for PassphraseUnlock {
    fn method(&self) -> UnlockMethod {
        UnlockMethod::Passphrase
    }
    fn verify(&self, _app: Option<&AppHandle>, _reason: &str, passphrase: Option<&str>) -> Result<bool, String> {
        let pass = passphrase.filter(|p| !p.is_empty()).ok_or("enter your Even passphrase")?;
        match PassphraseKey(wrapped_key_path()).open(pass) {
            Ok(()) => Ok(true),
            Err(e) if e == "wrong passphrase" => Ok(false),
            Err(e) => Err(e),
        }
    }
}

/// Whether the passphrase still has to be chosen (first run in passphrase
/// mode), so the UI can ask for it twice.
pub fn passphrase_unset() -> bool {
    passphrase_mode() && !wrapped_key_path().exists() && !store::vault_file_exists()
}

/// Where the key lives, in words.
pub fn store_backend() -> &'static str {
    if crate::dev_switch::get("EVEN_MEMORY_NO_KEYCHAIN").is_some() {
        return "a local key file (test mode)";
    }
    if passphrase_mode() {
        return "a file encrypted with your Even passphrase";
    }
    if cfg!(target_os = "macos") {
        "the macOS Keychain"
    } else if cfg!(windows) {
        "Windows Credential Manager"
    } else {
        "the Secret Service keyring"
    }
}

/// What the Vault screen says this system does NOT stop, in plain words.
pub fn limits_note() -> &'static str {
    note_for(std::env::consts::OS, passphrase_mode())
}

fn note_for(os: &str, passphrase: bool) -> &'static str {
    match (os, passphrase) {
        // Measured: a program Even starts answers AXIsProcessTrusted with yes
        // when the user gave Even that permission.
        ("macos", _) => "If you gave Even the Accessibility permission in System Settings, every program Even starts has it too, \
                         including an agent with a terminal. Such a program can click Approve for you. macOS keeps the vault key \
                         behind its own question: if it asks whether a program you do not know may use it, choose Deny.",
        (_, false) => "On this system, any program running as you can ask the system for the vault key and open your vault, and can \
                       click Approve for you. That includes an agent with a terminal. Save only what you would trust the programs \
                       on this computer with.",
        (_, true) => "On this system, any program running as you can click Approve for you, and may read what Even holds in memory \
                      while the vault is unlocked. That includes an agent with a terminal. Save only what you would trust the \
                      programs on this computer with.",
    }
}

/// The keychain refused and there is no vault yet: lock the vault with an
/// Even passphrase instead. The key is minted and stored wrapped (argon2id,
/// AES-256-GCM) in `vault.key.wrapped`, mode 0600. Never plain text.
pub fn adopt_passphrase(pass: &str) -> Result<(), String> {
    if store::vault_file_exists() {
        return Err("your vault already lives in the keychain; click Retry and choose Allow to open it".into());
    }
    if wrapped_key_path().exists() {
        return Err("the vault already uses a passphrase".into());
    }
    PassphraseKey(wrapped_key_path()).open(pass)
}

/// The key from the credential store, else from the fallback. "The store
/// refused" stays an error unless the fallback has the key: calling it
/// "missing" would let a new key be made over an existing one.
#[cfg_attr(not(windows), allow(dead_code))]
fn first_key<K>(store: Result<Option<K>, String>, fallback: impl FnOnce() -> Result<Option<K>, String>) -> Result<Option<K>, String> {
    match store {
        Ok(Some(k)) => Ok(Some(k)),
        Ok(None) => fallback(),
        Err(refused) => match fallback() {
            Ok(Some(k)) => Ok(Some(k)),
            _ => Err(refused),
        },
    }
}

/// Two user ids are known and equal. Unknown is never a match.
#[cfg_attr(not(windows), allow(dead_code))]
fn same_user(a: Option<Vec<u8>>, b: Option<Vec<u8>>) -> bool {
    matches!((a, b), (Some(a), Some(b)) if !a.is_empty() && a == b)
}

/// Forget an unwrapped passphrase-mode key (Lock now).
pub fn lock() {
    PassphraseKey::close();
}

// ---------------------------------------------------------------- macOS

#[cfg(target_os = "macos")]
mod mac {
    use super::*;

    /// Touch ID, or the Mac login password when Touch ID is unavailable
    /// (LAPolicyDeviceOwnerAuthentication in passkeys.m). Unchanged from the
    /// first vault release.
    pub struct TouchId;

    impl VaultUnlock for TouchId {
        fn method(&self) -> UnlockMethod {
            UnlockMethod::TouchId
        }
        fn verify(&self, _app: Option<&AppHandle>, reason: &str, _p: Option<&str>) -> Result<bool, String> {
            extern "C" {
                fn even_passkey_verify(reason: *const std::ffi::c_char) -> i32;
            }
            if test_approve() {
                return Ok(true);
            }
            let r = std::ffi::CString::new(reason.replace('\0', "")).unwrap_or_default();
            match unsafe { even_passkey_verify(r.as_ptr()) } {
                1 => Ok(true),
                -1 => Err("this Mac has no Touch ID or login password to confirm with".into()),
                _ => Ok(false),
            }
        }
    }
}

// ---------------------------------------------------------------- Windows

#[cfg(windows)]
mod windows {
    use super::*;
    use ::windows::core::{HSTRING, PCWSTR};
    use ::windows::Win32::Foundation::{CloseHandle, LocalFree, HANDLE, HLOCAL, HWND};
    use zeroize::Zeroizing;

    // ---- key store: Credential Manager, DPAPI file as the fallback

    pub struct CredOrDpapi;

    fn dpapi_path() -> PathBuf {
        store::vault_dir().join("vault.key.dpapi")
    }

    impl VaultStore for CredOrDpapi {
        fn get(&self) -> Option<Zeroizing<Vec<u8>>> {
            self.read().ok().flatten()
        }
        fn read(&self) -> Result<Option<Zeroizing<Vec<u8>>>, String> {
            first_key(KeychainKey.read(), || match std::fs::read(dpapi_path()) {
                Ok(sealed) => match dpapi(&sealed, false).map(Zeroizing::new) {
                    Ok(k) if k.len() == 32 => Ok(Some(k)),
                    _ => Err("the sealed vault key file does not open for this Windows user".into()),
                },
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
                Err(e) => Err(format!("could not read the sealed vault key: {e}")),
            })
        }
        // The counter lives in Credential Manager; a sealed key file means it
        // refused, so there is none to compare with.
        fn rev(&self) -> Option<Option<String>> {
            if dpapi_path().exists() { None } else { KeychainKey.rev() }
        }
        fn set_rev(&self, sealed: &str) {
            if !dpapi_path().exists() {
                KeychainKey.set_rev(sealed);
            }
        }
        fn set(&self, key: &[u8]) -> Result<(), String> {
            match KeychainKey.set(key) {
                Ok(()) => Ok(()),
                Err(cred_err) => {
                    // Credential Manager refused (policy, roaming profile
                    // quirks): seal the key to this Windows user with DPAPI.
                    let sealed = dpapi(key, true).map_err(|e| format!("{cred_err}; DPAPI fallback failed: {e}"))?;
                    store::write_private(&dpapi_path(), &sealed)
                }
            }
        }
        fn missing(&self) -> String {
            "the vault key is missing from Windows Credential Manager".into()
        }
    }

    /// CryptProtectData / CryptUnprotectData for the current user, no UI.
    fn dpapi(input: &[u8], seal: bool) -> Result<Vec<u8>, String> {
        use ::windows::Win32::Security::Cryptography::{
            CryptProtectData, CryptUnprotectData, CRYPTPROTECT_UI_FORBIDDEN, CRYPT_INTEGER_BLOB,
        };
        let entropy = b"even-assistant-vault";
        let inb = CRYPT_INTEGER_BLOB { cbData: input.len() as u32, pbData: input.as_ptr() as *mut u8 };
        let ent = CRYPT_INTEGER_BLOB { cbData: entropy.len() as u32, pbData: entropy.as_ptr() as *mut u8 };
        let mut out = CRYPT_INTEGER_BLOB::default();
        unsafe {
            if seal {
                CryptProtectData(&inb, PCWSTR::null(), Some(&ent), None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out)
            } else {
                CryptUnprotectData(&inb, None, Some(&ent), None, None, CRYPTPROTECT_UI_FORBIDDEN, &mut out)
            }
            .map_err(|e| e.to_string())?;
            let bytes = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
            std::ptr::write_bytes(out.pbData, 0, out.cbData as usize);
            let _ = LocalFree(Some(HLOCAL(out.pbData as *mut core::ffi::c_void)));
            Ok(bytes)
        }
    }

    // ---- unlock: Windows Hello, else the sign-in password

    pub struct Hello;

    fn main_hwnd(app: Option<&AppHandle>) -> HWND {
        use tauri::Manager;
        app.and_then(|a| a.get_webview_window("main"))
            .and_then(|w| w.hwnd().ok())
            .map(|h| HWND(h.0 as *mut core::ffi::c_void))
            .unwrap_or_default()
    }

    fn hello_available() -> bool {
        use ::windows::Security::Credentials::UI::{UserConsentVerifier, UserConsentVerifierAvailability};
        UserConsentVerifier::CheckAvailabilityAsync()
            .and_then(|op| op.join())
            .map(|a| a == UserConsentVerifierAvailability::Available)
            .unwrap_or(false)
    }

    fn hello(hwnd: HWND, reason: &str) -> Result<bool, String> {
        use ::windows::Security::Credentials::UI::{UserConsentVerificationResult, UserConsentVerifier};
        use ::windows::Win32::System::WinRT::IUserConsentVerifierInterop;
        use windows_future::IAsyncOperation;
        let interop = ::windows::core::factory::<UserConsentVerifier, IUserConsentVerifierInterop>().map_err(|e| e.to_string())?;
        let op: IAsyncOperation<UserConsentVerificationResult> =
            unsafe { interop.RequestVerificationForWindowAsync(hwnd, &HSTRING::from(reason)) }.map_err(|e| e.to_string())?;
        let r = op.join().map_err(|e| e.to_string())?;
        Ok(r == UserConsentVerificationResult::Verified)
    }

    /// The classic "enter your Windows password" dialog for the signed-in
    /// account, checked with LogonUserW. The password buffer is wiped.
    fn windows_password(hwnd: HWND, reason: &str) -> Result<bool, String> {
        use ::windows::Win32::Security::Credentials::{
            CredUIPromptForWindowsCredentialsW, CredUnPackAuthenticationBufferW, CREDUIWIN_ENUMERATE_CURRENT_USER,
            CREDUI_INFOW, CRED_PACK_FLAGS,
        };
        use ::windows::Win32::Security::{LogonUserW, LOGON32_LOGON_INTERACTIVE, LOGON32_PROVIDER_DEFAULT};
        use ::windows::Win32::System::Com::CoTaskMemFree;
        let caption = HSTRING::from("Even Vault");
        let message = HSTRING::from(reason);
        let info = CREDUI_INFOW {
            cbSize: std::mem::size_of::<CREDUI_INFOW>() as u32,
            hwndParent: hwnd,
            pszMessageText: PCWSTR(message.as_ptr()),
            pszCaptionText: PCWSTR(caption.as_ptr()),
            ..Default::default()
        };
        let mut package = 0u32;
        let mut out: *mut core::ffi::c_void = std::ptr::null_mut();
        let mut out_len = 0u32;
        let rc = unsafe {
            CredUIPromptForWindowsCredentialsW(
                Some(&info),
                0,
                &mut package,
                None,
                0,
                &mut out,
                &mut out_len,
                None,
                CREDUIWIN_ENUMERATE_CURRENT_USER,
            )
        };
        if rc != 0 {
            // ERROR_CANCELLED (1223) and anything else: not confirmed.
            return Ok(false);
        }
        let mut user = vec![0u16; 514];
        let mut domain = vec![0u16; 338];
        let mut pass = Zeroizing::new(vec![0u16; 514]);
        let (mut ul, mut dl, mut pl) = (user.len() as u32, domain.len() as u32, pass.len() as u32);
        let unpacked = unsafe {
            CredUnPackAuthenticationBufferW(
                CRED_PACK_FLAGS(0),
                out,
                out_len,
                Some(::windows::core::PWSTR(user.as_mut_ptr())),
                &mut ul,
                Some(::windows::core::PWSTR(domain.as_mut_ptr())),
                Some(&mut dl),
                Some(::windows::core::PWSTR(pass.as_mut_ptr())),
                &mut pl,
            )
        };
        unsafe {
            std::ptr::write_bytes(out as *mut u8, 0, out_len as usize);
            CoTaskMemFree(Some(out));
        }
        if unpacked.is_err() {
            return Ok(false);
        }
        let mut token = HANDLE::default();
        let ok = unsafe {
            LogonUserW(
                PCWSTR(user.as_ptr()),
                if domain[0] == 0 { PCWSTR::null() } else { PCWSTR(domain.as_ptr()) },
                PCWSTR(pass.as_ptr()),
                LOGON32_LOGON_INTERACTIVE,
                LOGON32_PROVIDER_DEFAULT,
                &mut token,
            )
        }
        .is_ok();
        if !ok {
            return Ok(false);
        }
        let theirs = token_sid(token);
        unsafe {
            let _ = CloseHandle(token);
        }
        // The dialog lets the user type any account; only this one counts.
        Ok(same_user(theirs, my_sid()))
    }

    /// The user SID of an access token, as bytes.
    fn token_sid(token: HANDLE) -> Option<Vec<u8>> {
        use ::windows::Win32::Security::{GetLengthSid, GetTokenInformation, TokenUser, TOKEN_USER};
        unsafe {
            let mut len = 0u32;
            let _ = GetTokenInformation(token, TokenUser, None, 0, &mut len);
            if len == 0 {
                return None;
            }
            // u64 for the alignment TOKEN_USER needs.
            let mut buf = vec![0u64; (len as usize).div_ceil(8)];
            GetTokenInformation(token, TokenUser, Some(buf.as_mut_ptr().cast()), len, &mut len).ok()?;
            let sid = (*buf.as_ptr().cast::<TOKEN_USER>()).User.Sid;
            let n = GetLengthSid(sid) as usize;
            Some(std::slice::from_raw_parts(sid.0.cast::<u8>(), n).to_vec())
        }
    }

    /// The SID Even itself runs as.
    fn my_sid() -> Option<Vec<u8>> {
        use ::windows::Win32::Security::TOKEN_QUERY;
        use ::windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
        let mut token = HANDLE::default();
        unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) }.ok()?;
        let sid = token_sid(token);
        unsafe {
            let _ = CloseHandle(token);
        }
        sid
    }

    #[cfg(test)]
    mod tests {
        #[test]
        fn even_can_read_its_own_user() {
            let me = super::my_sid().expect("a process token has a user");
            assert!(me.len() >= 12 && me[0] == 1, "a SID starts with revision 1");
            assert!(super::same_user(Some(me.clone()), super::my_sid()));
        }
    }

    impl VaultUnlock for Hello {
        fn method(&self) -> UnlockMethod {
            if hello_available() {
                UnlockMethod::WindowsHello
            } else {
                UnlockMethod::SystemPassword
            }
        }
        fn verify(&self, app: Option<&AppHandle>, reason: &str, _p: Option<&str>) -> Result<bool, String> {
            if test_approve() {
                return Ok(true);
            }
            let hwnd = main_hwnd(app);
            if hello_available() {
                hello(hwnd, reason)
            } else {
                windows_password(hwnd, reason)
            }
        }
    }
}

// ---------------------------------------------------------------- Linux

#[cfg(target_os = "linux")]
mod linux {
    use super::*;

    /// The polkit action Even ships in its .deb/.rpm
    /// (src-tauri/linux/io.tryeven.app.vault.policy): `auth_self`, so it asks
    /// for the user's own password every time.
    pub const POLKIT_ACTION: &str = "io.tryeven.app.vault-unlock";

    /// "pid,start-time" for pkcheck: naming the process by pid alone is racy
    /// (polkit warns and some versions refuse it).
    fn subject() -> String {
        let pid = std::process::id();
        let start = std::fs::read_to_string("/proc/self/stat")
            .ok()
            .and_then(|s| s.rsplit_once(')').map(|(_, rest)| rest.to_string()))
            .and_then(|rest| rest.split_whitespace().nth(19).map(String::from));
        match start {
            Some(t) => format!("{pid},{t}"),
            None => pid.to_string(),
        }
    }

    /// Is a Secret Service (GNOME Keyring, KWallet) answering on D-Bus?
    /// Decided once per run: "no such item" means it works.
    pub fn secret_service_ok() -> bool {
        static OK: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
        *OK.get_or_init(|| match keyring::Entry::new(&store::keychain_service(), "vault-key") {
            Ok(e) => matches!(e.get_password(), Ok(_) | Err(keyring::Error::NoEntry)),
            Err(_) => false,
        })
    }

    // Full paths: PATH can point at another program of the same name.
    const PKCHECK: &str = "/usr/bin/pkcheck";
    const PKACTION: &str = "/usr/bin/pkaction";

    fn polkit_ready() -> bool {
        std::path::Path::new(PKCHECK).exists()
            && std::process::Command::new(PKACTION)
            .args(["--action-id", POLKIT_ACTION])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }

    /// polkit asks for the user's password through the desktop's auth agent.
    /// Without the packaged action (AppImage) or pkcheck, unlock falls back to
    /// an Even passphrase whose argon2id verifier lives inside the vault.
    pub struct Polkit;

    impl VaultUnlock for Polkit {
        fn method(&self) -> UnlockMethod {
            if polkit_ready() {
                UnlockMethod::SystemPassword
            } else {
                UnlockMethod::Passphrase
            }
        }
        fn verify(&self, _app: Option<&AppHandle>, _reason: &str, passphrase: Option<&str>) -> Result<bool, String> {
            if test_approve() {
                return Ok(true);
            }
            if !polkit_ready() {
                return super::super::verify_vault_passphrase(passphrase);
            }
            let st = std::process::Command::new(PKCHECK)
                .args(["--action-id", POLKIT_ACTION, "--process", &subject(), "--allow-user-interaction"])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .status()
                .map_err(|e| format!("could not ask polkit: {e}"))?;
            Ok(st.success())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_unlock_method_has_a_user_facing_name() {
        for m in [UnlockMethod::TouchId, UnlockMethod::WindowsHello, UnlockMethod::SystemPassword, UnlockMethod::Passphrase] {
            assert!(!m.label().is_empty());
        }
        assert_eq!(serde_json::to_value(UnlockMethod::WindowsHello).unwrap(), "windowsHello");
    }

    #[test]
    fn passphrase_unlock_needs_a_passphrase() {
        assert!(PassphraseUnlock.verify(None, "test", None).is_err());
        assert!(PassphraseUnlock.verify(None, "test", Some("")).is_err());
        assert_eq!(PassphraseUnlock.method(), UnlockMethod::Passphrase);
    }

    #[test]
    fn a_refused_store_is_not_a_missing_key() {
        let no = || Err::<Option<u8>, String>("refused".into());
        assert_eq!(first_key(Ok(Some(1)), || panic!("not asked")), Ok(Some(1)));
        assert_eq!(first_key(Ok(None), || Ok(Some(2))), Ok(Some(2)));
        assert_eq!(first_key::<u8>(Ok(None), || Ok(None)), Ok(None));
        assert_eq!(first_key(no(), || Ok(Some(2))), Ok(Some(2)));
        assert_eq!(first_key(no(), || Ok(None)), no());
        assert_eq!(first_key(no(), || Err("file".into())), no());
        assert!(first_key::<u8>(Ok(None), || Err("sealed".into())).is_err());
    }

    #[test]
    fn another_windows_account_does_not_unlock() {
        assert!(same_user(Some(vec![1, 2]), Some(vec![1, 2])));
        assert!(!same_user(Some(vec![1, 2]), Some(vec![1, 3])));
        assert!(!same_user(None, None));
        assert!(!same_user(Some(vec![]), Some(vec![])));
        let src = include_str!("platform.rs");
        assert!(src.contains("Ok(same_user(theirs, my_sid()))"), "the password check compares the account");
    }

    #[test]
    fn the_screen_says_what_each_system_does_not_stop() {
        for os in ["windows", "linux"] {
            let n = note_for(os, false);
            assert!(n.contains("any program running as you can ask the system for the vault key") && n.contains("can click Approve"), "{os}: {n}");
            assert!(note_for(os, true).contains("click Approve"));
        }
        assert!(note_for("macos", false).contains("every program Even starts has it too"));
        assert_eq!(limits_note(), note_for(std::env::consts::OS, passphrase_mode()));
    }

    #[test]
    fn polkit_tools_are_named_by_full_path() {
        let src = include_str!("platform.rs");
        for tool in ["pkcheck", "pkaction"] {
            assert!(!src.contains(&format!("Command::new(\"{tool}\")")));
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn mac_keeps_keychain_and_touch_id() {
        if crate::dev_switch::get("EVEN_VAULT_FORCE_PASSPHRASE").is_none() {
            assert!(!passphrase_mode());
            assert_eq!(unlocker().method(), UnlockMethod::TouchId);
        }
    }
}
