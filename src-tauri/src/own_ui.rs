//! Who is Even's own interface, and which addresses may not be reached by
//! anyone else.
//!
//! Browser tabs, apps and popups are webviews of the same Tauri app as Even's
//! own window. Tauri lets any webview whose page is on the app's own address
//! call every app command, so a tab sent to `tauri://localhost/` could start
//! programs, decide approvals and read files. Two layers close that:
//!
//! 1. `only_own_ui` wraps the command handler: a call is answered only when it
//!    comes from a webview on the OWN_UI list, whatever page it shows.
//! 2. Agents and web pages cannot send a tab to Even's own address, to a file,
//!    or to a data:/javascript: address. The one exception is the new-tab page
//!    in a tab where Even itself opened it.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use tauri::{ipc::Invoke, AppHandle, Runtime, Url};

/// Labels of the webviews that ARE Even's interface. Everything else (`tab-…`,
/// `b-tab-…`, `app-…`, and popups, which report their opener's label) shows
/// other people's pages.
pub(crate) const OWN_UI: &[&str] = &["main", crate::assistant_window::LABEL];

pub(crate) fn is_own_ui(label: &str) -> bool {
    OWN_UI.contains(&label)
}

/// The one gate in front of every app command (lib.rs `invoke_handler`).
pub(crate) fn only_own_ui<R: Runtime>(
    commands: impl Fn(Invoke<R>) -> bool + Send + Sync + 'static,
) -> impl Fn(Invoke<R>) -> bool + Send + Sync + 'static {
    move |invoke| {
        if !is_own_ui(invoke.message.webview_ref().label()) {
            invoke.resolver.reject("This page cannot use Even's own commands.");
            return true;
        }
        commands(invoke)
    }
}

// ---------------------------------------------------------------- addresses

/// The page Even shows in a new tab (public/newtab.html).
const NEW_TAB: &str = "/newtab.html";

/// In dev the interface is served by Vite; that address is Even's own too.
fn dev_url(app: &AppHandle) -> Option<Url> {
    if tauri::is_dev() { app.config().build.dev_url.clone() } else { None }
}

/// Is `u` an address Even's own interface is served from, on any OS?
pub(crate) fn is_own_address(u: &Url, dev: Option<&Url>) -> bool {
    if matches!(u.scheme(), "tauri" | "ipc" | "asset" | "isolation") {
        return true;
    }
    let host = u.host_str().unwrap_or("").trim_end_matches('.').to_ascii_lowercase();
    if matches!(host.as_str(), "tauri.localhost" | "ipc.localhost" | "asset.localhost" | "isolation.localhost") {
        return true;
    }
    dev.is_some_and(|d| {
        let loopback = |h: &str| matches!(h, "localhost" | "127.0.0.1" | "[::1]" | "0.0.0.0");
        let dh = d.host_str().unwrap_or("").to_ascii_lowercase();
        u.port_or_known_default() == d.port_or_known_default() && (host == dh || (loopback(&host) && loopback(&dh)))
    })
}

/// An address an agent or an app asked for: web pages and the blank page only.
pub(crate) fn agent_address(raw: &str, dev: Option<&Url>) -> Result<Url, String> {
    let u = Url::parse(raw.trim()).map_err(|_| format!("'{}' is not a full address; use https://...", raw.trim()))?;
    if u.as_str() == "about:blank" {
        return Ok(u);
    }
    if !matches!(u.scheme(), "http" | "https") {
        return Err(format!("{}: addresses cannot be opened here; use http or https", u.scheme()));
    }
    if is_own_address(&u, dev) {
        return Err("that is Even's own interface; agents cannot open it in a tab".into());
    }
    Ok(u)
}

pub(crate) fn check_agent_address(app: &AppHandle, raw: &str) -> Result<Url, String> {
    agent_address(raw, dev_url(app).as_ref())
}

/// What the user (Even's own UI) allowed a tab to show beyond web pages.
#[derive(Default, Clone, Copy, PartialEq, Debug)]
pub(crate) struct Allowed {
    /// Even opened its new-tab page here.
    new_tab: bool,
    /// The user opened a file here.
    file: bool,
}

fn allowed() -> &'static Mutex<HashMap<String, Allowed>> {
    static A: OnceLock<Mutex<HashMap<String, Allowed>>> = OnceLock::new();
    A.get_or_init(|| Mutex::new(HashMap::new()))
}

/// An address Even's own UI is about to open in tab `label` (the address bar,
/// the new-tab page, a restored tab). Remembers what that permits.
pub(crate) fn allow_from_ui(app: &AppHandle, label: &str, raw: &str) -> Result<(), String> {
    let Ok(u) = Url::parse(raw.trim()) else { return Ok(()) }; // opens about:blank
    let more = ui_address(&u, dev_url(app).as_ref())?;
    let mut a = allowed().lock().unwrap_or_else(|e| e.into_inner());
    let e = a.entry(label.to_string()).or_default();
    e.new_tab |= more.new_tab;
    e.file |= more.file;
    Ok(())
}

/// The address bar may open files, but never Even's interface
/// (only its new-tab page) and never a script.
fn ui_address(u: &Url, dev: Option<&Url>) -> Result<Allowed, String> {
    if is_own_address(u, dev) {
        if u.path() == NEW_TAB {
            return Ok(Allowed { new_tab: true, file: false });
        }
        return Err("that is Even's own interface; it does not open in a tab".into());
    }
    match u.scheme() {
        "javascript" => Err("scripts cannot be opened as a page".into()),
        "file" => Ok(Allowed { new_tab: false, file: true }),
        _ => Ok(Allowed::default()),
    }
}

pub(crate) fn forget(label: &str) {
    allowed().lock().unwrap_or_else(|e| e.into_inner()).remove(label);
}

/// May a page in `label` go to `u`? Called for every navigation in a tab or
/// app, frames included: links, redirects, scripts, history.
fn page_may_go(u: &Url, dev: Option<&Url>, has: Allowed) -> bool {
    if is_own_address(u, dev) {
        return has.new_tab && u.path() == NEW_TAB;
    }
    match u.scheme() {
        "file" => has.file,
        "javascript" => false,
        // data: is fine in a frame (it has no origin of its own). A whole
        // page at data: is caught when it loads, see `bad_page`.
        _ => true,
    }
}

pub(crate) fn navigation_ok(app: &AppHandle, label: &str, u: &Url) -> bool {
    let has = allowed().lock().unwrap_or_else(|e| e.into_inner()).get(label).copied().unwrap_or_default();
    page_may_go(u, dev_url(app).as_ref(), has)
}

/// May a PAGE open `raw` as a new tab or popup (window.open, a link)?
pub(crate) fn popup_ok(app: &AppHandle, raw: &str) -> bool {
    page_popup_ok(raw, dev_url(app).as_ref())
}

fn page_popup_ok(raw: &str, dev: Option<&Url>) -> bool {
    match Url::parse(raw.trim()) {
        Ok(u) => !is_own_address(&u, dev) && matches!(u.scheme(), "http" | "https" | "about" | "blob"),
        Err(_) => raw.trim().is_empty(),
    }
}

/// A whole page that loaded from an address `navigation_ok` can only judge
/// for frames. The tab is sent back to the blank page.
pub(crate) fn bad_page(app: &AppHandle, label: &str, u: &Url) -> bool {
    u.scheme() == "data" || !navigation_ok(app, label, u)
}

// ---------------------------------------------------------------- agent scripts

/// Stops an agent's script from running on Even's own address, checked by the
/// page itself so a tab that changes page between Even's check and the script
/// is covered too. Goes first in the program: nothing after a throw runs.
pub(crate) fn script_guard(app: &AppHandle) -> String {
    let dev = dev_url(app).and_then(|u| Some(format!("||location.host==='{}:{}'", u.host_str()?, u.port_or_known_default()?))).unwrap_or_default();
    format!(
        "if(/^(tauri|ipc|asset|isolation):$/.test(location.protocol)||/^(tauri|ipc|asset|isolation)\\.localhost\\.?(:|$)/.test(location.host){dev})throw 0;"
    )
}

/// Even's phone approval page. Driving it in a tab would be answering the
/// user's approvals for them.
fn is_pager(u: &Url) -> bool {
    let host = u.host_str().unwrap_or("").trim_end_matches('.');
    (host == "even.dev" || host.ends_with(".even.dev")) && u.path().trim_start_matches('/').to_ascii_lowercase().starts_with("pager")
}

fn is_telegram(u: &Url) -> bool {
    let host = u.host_str().unwrap_or("").trim_end_matches('.');
    host == "telegram.org" || host.ends_with(".telegram.org")
}

static TELEGRAM_DRIVEN: AtomicBool = AtomicBool::new(false);

/// Has an agent clicked, typed or run a script in Telegram's web app since
/// Even started? Then a tap in Telegram may not be the user's.
pub(crate) fn agent_drove_telegram() -> bool {
    TELEGRAM_DRIVEN.load(Ordering::Relaxed)
}

/// Before an agent acts on a page (script, click, key, typing, upload).
pub(crate) fn agent_may_act(app: &AppHandle, url: Option<&Url>) -> Result<(), String> {
    let Some(u) = url else { return Ok(()) };
    act_on(u, dev_url(app).as_ref())
}

fn act_on(u: &Url, dev: Option<&Url>) -> Result<(), String> {
    if is_own_address(u, dev) && u.path() != NEW_TAB {
        return Err("that tab shows Even's own interface; agents cannot drive it".into());
    }
    if is_pager(u) {
        return Err("that is where the user answers approvals; agents cannot drive it".into());
    }
    if is_telegram(u) {
        TELEGRAM_DRIVEN.store(true, Ordering::Relaxed);
    }
    Ok(())
}

/// Labels that have been refused a page, so the log says it once per tab.
pub(crate) fn note_refused(label: &str, u: &Url) {
    static SEEN: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    let first = SEEN.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner()).insert(label.to_string());
    if first {
        eprintln!("[own-ui] {label}: refused to open a {}: address", u.scheme());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Url {
        Url::parse(s).unwrap()
    }
    fn dev() -> Url {
        u("http://localhost:1420")
    }

    /// The real Tauri command path, with the page ON the app's own address,
    /// which is what made every command reachable from a tab.
    #[test]
    fn only_evens_own_window_may_call_app_commands() {
        use tauri::ipc::{CallbackFn, InvokeBody};
        use tauri::test::{get_ipc_response, mock_builder, mock_context, noop_assets, INVOKE_KEY};

        #[tauri::command]
        fn decide() -> &'static str {
            "approved"
        }
        let app = mock_builder()
            .invoke_handler(only_own_ui(tauri::generate_handler![decide]))
            .build(mock_context(noop_assets()))
            .unwrap();
        let call = |label: &str| {
            let w = tauri::WebviewWindowBuilder::new(&app, label, Default::default()).build().unwrap();
            let own = if cfg!(any(windows, target_os = "android")) { "http://tauri.localhost" } else { "tauri://localhost" };
            get_ipc_response(
                &w,
                tauri::webview::InvokeRequest {
                    cmd: "decide".into(),
                    callback: CallbackFn(0),
                    error: CallbackFn(1),
                    url: own.parse().unwrap(),
                    body: InvokeBody::default(),
                    headers: Default::default(),
                    invoke_key: INVOKE_KEY.to_string(),
                },
            )
        };
        assert!(call("main").is_ok());
        assert!(call("assistant").is_ok());
        for label in ["tab-t1", "b-tab-t1", "app-x", "main2", "Main", "app-assistant", "tab-assistant"] {
            assert!(call(label).is_err(), "{label}");
        }
    }

    /// The plugin commands go by the capability file instead.
    #[test]
    fn plugin_commands_are_only_for_evens_own_webviews() {
        let cap: serde_json::Value = serde_json::from_str(include_str!("../capabilities/default.json")).unwrap();
        assert_eq!(cap["webviews"], serde_json::json!(OWN_UI));
        assert!(cap.get("windows").is_none(), "a window's list covers every tab inside that window");
    }

    #[test]
    fn every_command_goes_through_the_check() {
        let lib = include_str!("lib.rs");
        assert_eq!(lib.matches(".invoke_handler(").count(), 1);
        assert!(lib.contains(".invoke_handler(own_ui::only_own_ui(tauri::generate_handler!["));
    }

    #[test]
    fn agents_open_web_pages_only() {
        let d = dev();
        for ok in ["https://example.com/a", "http://localhost:3000/", "about:blank", " https://x.test "] {
            assert!(agent_address(ok, Some(&d)).is_ok(), "{ok}");
        }
        for bad in [
            "tauri://localhost/",
            "TAURI://LOCALHOST/index.html",
            "http://tauri.localhost/",
            "https://tauri.localhost./newtab.html",
            "http://ipc.localhost/x",
            "asset://localhost/etc/passwd",
            "http://localhost:1420/",
            "http://127.0.0.1:1420/newtab.html",
            "file:///etc/passwd",
            "data:text/html,<script>1</script>",
            "javascript:alert(1)",
            "blob:https://x.test/1",
            "view-source:https://x.test",
            "about:srcdoc",
            "example.com",
        ] {
            assert!(agent_address(bad, Some(&d)).is_err(), "{bad}");
        }
        // In the installed app port 1420 is just somebody's dev server.
        assert!(agent_address("http://localhost:1420/", None).is_ok());
    }

    #[test]
    fn pages_cannot_reach_evens_own_address_but_the_new_tab_page_works() {
        let none = Allowed::default();
        let newtab = ui_address(&u("tauri://localhost/newtab.html?t=dark"), None).unwrap();
        for own in ["tauri://localhost/", "tauri://localhost/index.html", "http://tauri.localhost/"] {
            assert!(!page_may_go(&u(own), None, none), "{own}");
            assert!(!page_may_go(&u(own), None, newtab), "{own}");
            assert!(!page_popup_ok(own, None), "{own}");
            assert!(ui_address(&u(own), None).is_err(), "{own}");
        }
        let page = u("tauri://localhost/newtab.html?t=dark");
        assert!(page_may_go(&page, None, newtab), "Even opened it here, so back and reload work");
        assert!(!page_may_go(&page, None, none), "a site cannot open it");
        assert!(page_may_go(&u("http://localhost:1420/newtab.html"), Some(&dev()), newtab));
    }

    #[test]
    fn pages_cannot_open_files_or_scripts_but_the_user_can_open_a_file() {
        let none = Allowed::default();
        let file = ui_address(&u("file:///tmp/a.html"), None).unwrap();
        assert!(!page_may_go(&u("file:///etc/passwd"), None, none));
        assert!(page_may_go(&u("file:///tmp/b.html"), None, file));
        for s in ["javascript:alert(1)", "file:///etc/passwd", "data:text/html,x"] {
            assert!(!page_popup_ok(s, None), "{s}");
        }
        assert!(ui_address(&u("javascript:alert(1)"), None).is_err());
        for s in ["https://a.test/", "about:blank", ""] {
            assert!(page_popup_ok(s, None), "{s}");
        }
        assert!(page_may_go(&u("https://a.test/"), None, none));
        assert!(page_may_go(&u("about:srcdoc"), None, none));
    }

    #[test]
    fn agents_cannot_drive_the_approval_pages() {
        assert!(act_on(&u("tauri://localhost/"), None).is_err());
        assert!(act_on(&u("tauri://localhost/newtab.html"), None).is_ok());
        assert!(act_on(&u("https://even.dev/pager"), None).is_err());
        assert!(act_on(&u("https://www.even.dev/Pager/x"), None).is_err());
        assert!(act_on(&u("https://even.dev/agents"), None).is_ok());
        assert!(act_on(&u("https://web.telegram.org/k/"), None).is_ok());
        assert!(agent_drove_telegram(), "taps in Telegram stop counting for payments");
    }
}
