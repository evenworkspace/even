//! Save passwords typed into Even's browser.
//!
//! A page-world script (nbrowser.rs INIT_SCRIPT) sees a login form submit and
//! posts the username and password to the native "evenPwSave" handler
//! (pwsave.m), which adds the origin from WebKit and calls
//! `even_pwsave_capture`. The login is held here, per tab, and the UI is told
//! only the site and username ("password-save-offer"); the user picks Save,
//! Never for this site, or Not now (`password_save_answer`). Saved logins go
//! into the same encrypted store as logins imported from Chrome
//! (browser_import::passwords), so the toolbar key fills them.

use std::collections::{HashMap, HashSet};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::browser_import::{passwords, reg_domain, url_host};

/// A username step older than this is not joined to a later password step.
const USER_STEP_TTL: Duration = Duration::from_secs(10 * 60);

struct Pending {
    host: String,
    username: String,
    password: String,
}

#[derive(Default)]
struct State {
    /// tab label -> the login waiting for an answer.
    pending: HashMap<String, Pending>,
    /// tab label -> (registrable domain, username, when) from an email-first step.
    user_step: HashMap<String, (String, String, Instant)>,
}

fn state() -> &'static Mutex<State> {
    static S: OnceLock<Mutex<State>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(State::default()))
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Offer {
    pub label: String,
    pub host: String,
    pub username: String,
    pub update: bool,
}

/// What a captured submit should lead to.
#[derive(Debug, PartialEq)]
pub enum Decision {
    /// Nothing to ask (no username, a never-save site, the same password).
    Ignore,
    /// Remembered a username step; wait for the password step.
    Remembered,
    /// Ask the user (update = an existing login gets a new password).
    Ask { host: String, username: String, password: String, update: bool },
}

/// Pure decision logic, so it can be tested without a keychain or a webview.
/// `saved(host, username)` returns the stored password for that login.
pub fn decide(
    label: &str,
    json: &str,
    origin: &str,
    never: &HashSet<String>,
    user_step: &mut HashMap<String, (String, String, Instant)>,
    saved: impl Fn(&str, &str) -> Option<String>,
) -> Decision {
    let scheme_ok = origin.starts_with("https://")
        || origin.starts_with("http://localhost")
        || origin.starts_with("http://127.0.0.1");
    if !scheme_ok {
        return Decision::Ignore;
    }
    let host = url_host(origin);
    if host.is_empty() {
        return Decision::Ignore;
    }
    let domain = reg_domain(&host);
    if never.contains(&domain) {
        return Decision::Ignore;
    }
    let Ok(req) = serde_json::from_str::<serde_json::Value>(json) else { return Decision::Ignore };
    let username = req["username"].as_str().unwrap_or("").trim().to_string();
    match req["op"].as_str() {
        Some("user") => {
            if username.is_empty() || username.len() > 256 {
                return Decision::Ignore;
            }
            user_step.insert(label.to_string(), (domain, username, Instant::now()));
            Decision::Remembered
        }
        Some("login") => {
            let password = req["password"].as_str().unwrap_or("").to_string();
            if password.is_empty() || password.len() > 512 {
                return Decision::Ignore;
            }
            let username = if username.is_empty() {
                match user_step.get(label) {
                    Some((d, u, at)) if *d == domain && at.elapsed() < USER_STEP_TTL => u.clone(),
                    _ => return Decision::Ignore,
                }
            } else {
                username
            };
            if username.len() > 256 {
                return Decision::Ignore;
            }
            user_step.remove(label);
            let existing = saved(&host, &username);
            if existing.as_deref() == Some(password.as_str()) {
                return Decision::Ignore;
            }
            Decision::Ask { host, username, password, update: existing.is_some() }
        }
        _ => Decision::Ignore,
    }
}

// ---- never-save list -------------------------------------------------------
// Registrable domains the user said never to save for. Not secret (a list of
// sites), kept beside the password index.

fn never_path() -> Option<std::path::PathBuf> {
    let home = crate::home_os()?;
    let d = std::path::PathBuf::from(home).join("Library/Application Support/even");
    std::fs::create_dir_all(&d).ok()?;
    Some(d.join("passwords.never"))
}

fn never_list() -> &'static Mutex<HashSet<String>> {
    static N: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    N.get_or_init(|| {
        let set = never_path()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|b| serde_json::from_slice::<Vec<String>>(&b).ok())
            .unwrap_or_default();
        Mutex::new(set.into_iter().collect())
    })
}

fn save_never(set: &HashSet<String>) {
    if let Some(p) = never_path() {
        let mut v: Vec<&String> = set.iter().collect();
        v.sort();
        if let Ok(json) = serde_json::to_vec(&v) {
            let _ = std::fs::write(p, json);
        }
    }
}

// ---- native glue -------------------------------------------------------------

pub static APP: OnceLock<tauri::AppHandle> = OnceLock::new();

fn capture(label: String, json: String, origin: String) {
    // Runs on its own thread (never WebKit's main thread): the stored-password
    // lookup can unlock the vault, which may touch the keychain.
    let never = never_list().lock().unwrap_or_else(|e| e.into_inner()).clone();
    let decision = {
        let mut s = state().lock().unwrap_or_else(|e| e.into_inner());
        decide(&label, &json, &origin, &never, &mut s.user_step, |h, u| passwords::secret(h, u))
    };
    if let Decision::Ask { host, username, password, update } = decision {
        let offer = Offer { label: label.clone(), host: host.clone(), username: username.clone(), update };
        state()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .pending
            .insert(label, Pending { host, username, password });
        if let Some(app) = APP.get() {
            use tauri::Emitter;
            let _ = app.emit("password-save-offer", offer);
        }
    }
}

#[cfg(target_os = "macos")]
mod native {
    use std::ffi::{c_char, c_void, CStr, CString};

    extern "C" {
        fn even_pwsave_install(webview: *mut c_void, label: *const c_char);
    }

    pub fn install(webview: *mut c_void, label: &str) {
        if let Ok(l) = CString::new(label) {
            unsafe { even_pwsave_install(webview, l.as_ptr()) }
        }
    }

    /// Called by pwsave.m on WebKit's main thread for each captured submit.
    #[no_mangle]
    pub extern "C" fn even_pwsave_capture(label: *const c_char, json: *const c_char, origin: *const c_char) {
        let read = |p: *const c_char| {
            if p.is_null() {
                String::new()
            } else {
                unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
            }
        };
        let (label, json, origin) = (read(label), read(json), read(origin));
        std::thread::spawn(move || {
            let _ = std::panic::catch_unwind(|| super::capture(label, json, origin));
        });
    }
}

/// Offer to save logins typed in this tab (macOS). Never call for Tor tabs.
#[cfg(target_os = "macos")]
pub fn install<R: tauri::Runtime>(webview: &tauri::Webview<R>) {
    let label = webview.label().to_string();
    let _ = webview.with_webview(move |pw| native::install(pw.inner(), &label));
}
#[cfg(not(target_os = "macos"))]
pub fn install<R: tauri::Runtime>(_webview: &tauri::Webview<R>) {}

/// The user's answer to a "password-save-offer": "save", "never" or "dismiss".
#[tauri::command]
pub async fn password_save_answer(app: tauri::AppHandle, label: String, choice: String) -> Result<bool, String> {
    let p = state().lock().unwrap_or_else(|e| e.into_inner()).pending.remove(&label);
    let Some(p) = p else { return Ok(false) };
    match choice.as_str() {
        "save" => {
            // Writing the vault can touch the keychain: keep it off the main thread.
            crate::offmain::run(move || {
                passwords::set(vec![passwords::Credential {
                    host: p.host,
                    username: p.username,
                    password: p.password,
                }])
            })
            .await?;
            use tauri::Emitter;
            let _ = app.emit("passwords-changed", ());
            Ok(true)
        }
        "never" => {
            let mut set = never_list().lock().unwrap_or_else(|e| e.into_inner());
            set.insert(reg_domain(&p.host));
            save_never(&set);
            Ok(false)
        }
        _ => Ok(false),
    }
}

/// Forget a tab's unanswered offer (tab closed or navigated somewhere else).
pub fn forget(label: &str) {
    let mut s = state().lock().unwrap_or_else(|e| e.into_inner());
    s.pending.remove(label);
    s.user_step.remove(label);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(json: &str, origin: &str, steps: &mut HashMap<String, (String, String, Instant)>, saved: Option<&str>) -> Decision {
        let never: HashSet<String> = ["blocked.com".to_string()].into_iter().collect();
        decide("t1", json, origin, &never, steps, |_, _| saved.map(String::from))
    }

    #[test]
    fn asks_to_save_a_new_login() {
        let mut s = HashMap::new();
        let d = run(r#"{"op":"login","username":"amy","password":"pw1"}"#, "https://www.github.com", &mut s, None);
        assert_eq!(
            d,
            Decision::Ask { host: "github.com".into(), username: "amy".into(), password: "pw1".into(), update: false }
        );
    }

    #[test]
    fn same_password_is_not_offered_again_and_a_new_one_is_an_update() {
        let mut s = HashMap::new();
        let j = r#"{"op":"login","username":"amy","password":"pw1"}"#;
        assert_eq!(run(j, "https://github.com", &mut s, Some("pw1")), Decision::Ignore);
        assert!(matches!(run(j, "https://github.com", &mut s, Some("old")), Decision::Ask { update: true, .. }));
    }

    #[test]
    fn email_first_flow_joins_the_username_step() {
        let mut s = HashMap::new();
        let u = run(r#"{"op":"user","username":"amy@x.com"}"#, "https://accounts.google.com", &mut s, None);
        assert_eq!(u, Decision::Remembered);
        let d = run(r#"{"op":"login","username":"","password":"pw"}"#, "https://accounts.google.com", &mut s, None);
        assert!(matches!(d, Decision::Ask { ref username, .. } if username == "amy@x.com"));
        // Used once.
        assert!(s.is_empty());
    }

    #[test]
    fn username_step_from_another_site_is_not_used() {
        let mut s = HashMap::new();
        run(r#"{"op":"user","username":"amy"}"#, "https://a.com", &mut s, None);
        let d = run(r#"{"op":"login","password":"pw"}"#, "https://b.com", &mut s, None);
        assert_eq!(d, Decision::Ignore);
    }

    #[test]
    fn ip_sites_are_their_own_site() {
        assert_eq!(reg_domain("127.0.0.1"), "127.0.0.1");
        assert_eq!(reg_domain("mail.google.com"), "google.com");
    }

    #[test]
    fn refuses_plain_http_never_sites_and_junk() {
        let mut s = HashMap::new();
        let j = r#"{"op":"login","username":"amy","password":"pw"}"#;
        assert_eq!(run(j, "http://example.com", &mut s, None), Decision::Ignore);
        assert_eq!(run(j, "https://login.blocked.com", &mut s, None), Decision::Ignore);
        assert_eq!(run("not json", "https://a.com", &mut s, None), Decision::Ignore);
        assert_eq!(run(r#"{"op":"login","username":"amy","password":""}"#, "https://a.com", &mut s, None), Decision::Ignore);
        assert!(matches!(run(j, "http://localhost:3000", &mut s, None), Decision::Ask { .. }));
    }
}
