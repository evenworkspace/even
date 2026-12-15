// App webviews.
//
// An "app" is a user-added (later: even-native, self-registered) hosted web app
// rendered as a native child webview, with the even bridge shim injected so it
// can drive the in-app browser via the same bridge the MCP/skill uses. Position
// / show / hide / close reuse the nbrowser_* commands (they act on any webview
// by label); this module only adds the shimmed create command.

use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};
use tauri::{
    webview::{NewWindowResponse, WebviewBuilder},
    AppHandle, Manager, PhysicalPosition, PhysicalSize, WebviewUrl,
};

/// Labels of app webviews that are currently SHOWN. The per-app poller only
/// does work for shown apps; a hidden app's poller idles (just checking whether
/// the webview was closed) instead of evaling every 150ms forever.
fn active_apps() -> &'static Mutex<HashSet<String>> {
    static S: OnceLock<Mutex<HashSet<String>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(HashSet::new()))
}

fn set_app_active(label: &str, active: bool) {
    let mut s = active_apps().lock().unwrap_or_else(|e| e.into_inner());
    if active {
        s.insert(label.to_string());
    } else {
        s.remove(label);
    }
}

pub(crate) fn app_is_active(label: &str) -> bool {
    active_apps()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(label)
}

/// The frontend toggles this as an app column is shown / hidden, so the poller
/// can pause its work while the app isn't visible.
#[tauri::command]
pub fn napp_set_active(label: String, active: bool) {
    set_app_active(&label, active);
}

/// Install the runtime patch that lets JS window.close() close auth popups
/// (wry omits webViewDidClose:). Pass the main window's NSWindow so child
/// webviews (which share it) are never closed. Call once at startup on the main
/// thread. No-op off macOS.
#[cfg(target_os = "macos")]
pub fn install_popup_close(webview: *mut std::ffi::c_void, main_window: *mut std::ffi::c_void) {
    extern "C" {
        fn even_install_popup_close(webview: *mut std::ffi::c_void, main_window: *mut std::ffi::c_void);
    }
    unsafe { even_install_popup_close(webview, main_window) };
}

#[cfg(not(target_os = "macos"))]
pub fn install_popup_close(_webview: *mut std::ffi::c_void, _main_window: *mut std::ffi::c_void) {}

/// Let the in-app browser use the camera & microphone (e.g. Google Meet): patch
/// wry's WKUIDelegate to grant getUserMedia, which it otherwise denies. macOS
/// still shows its own TCC consent prompt (driven by the Info.plist usage
/// strings) the first time. Call once at startup, after a webview exists so the
/// wry delegate class is loaded. No-op off macOS.
#[cfg(target_os = "macos")]
pub fn install_media_permissions(webview: *mut std::ffi::c_void) {
    extern "C" {
        fn even_install_media_permissions(webview: *mut std::ffi::c_void);
    }
    unsafe { even_install_media_permissions(webview) };
}

#[cfg(not(target_os = "macos"))]
pub fn install_media_permissions(_webview: *mut std::ffi::c_void) {}

// Injected at document start. Implements the Chrome-extension message protocol
// apps like fsa speak (chrome.runtime.sendMessage / connect, and the
// window.parent.postMessage fallback). Requests are queued in window.__evenReq;
// the native pump (app_bridge_pump) drains them, runs each against the active
// browser tab, and calls window.__evenResolve(id, response). This eval-based
// channel needs no network, so an https app reaches the bridge without the
// mixed-content block an http fetch would hit.
const APP_SHIM: &str = r#"
(function () {
  window.__evenReq = window.__evenReq || [];
  window.__evenCbs = window.__evenCbs || {};
  var seq = 0;
  window.__evenResolve = function (id, response) {
    var e = window.__evenCbs[id];
    if (!e) return;
    delete window.__evenCbs[id];
    if (e.cb) { try { e.cb(response); } catch (err) {} }
    if (e.requestId != null) {
      var out = {}; for (var k in response) out[k] = response[k]; out.requestId = e.requestId;
      try { window.postMessage(out, "*"); } catch (err) {}
    }
  };
  function enqueue(action, params, cb, requestId) {
    var id = ++seq;
    window.__evenCbs[id] = { cb: cb, requestId: requestId };
    window.__evenReq.push({ id: id, action: action || "", params: params || {} });
  }
  window.chrome = window.chrome || {};
  window.chrome.runtime = window.chrome.runtime || {};
  if (!window.chrome.runtime.id) window.chrome.runtime.id = "even-bridge";
  window.chrome.runtime.lastError = undefined;
  window.chrome.runtime.sendMessage = function () {
    var a = Array.prototype.slice.call(arguments);
    var msg = (a.length > 1 && typeof a[1] === "object") ? a[1] : a[0];
    var cb = (typeof a[a.length - 1] === "function") ? a[a.length - 1] : null;
    var d = (msg && msg.data) || {};
    if (msg && msg.type === "chromeAPIRequest") enqueue(d.action, d.params, cb, msg.requestId);
    else if (cb) cb({ success: false, error: "even: only chromeAPIRequest supported" });
    return true;
  };
  window.chrome.runtime.connect = function () {
    var listeners = [];
    return {
      name: "even-bridge",
      onMessage: { addListener: function (fn) { listeners.push(fn); } },
      onDisconnect: { addListener: function () {} },
      postMessage: function (msg) {
        var d = (msg && msg.data) || {};
        if (msg && msg.type === "chromeAPIRequest")
          enqueue(d.action, d.params, function (resp) {
            var out = {}; for (var k in resp) out[k] = resp[k]; out.requestId = msg.requestId;
            listeners.forEach(function (fn) { try { fn(out); } catch (e) {} });
          }, msg.requestId);
      },
      disconnect: function () {}
    };
  };
  // Some code paths post the request to the window directly (window.parent ===
  // window here). Catch those too; respond on window with the matching requestId.
  window.addEventListener("message", function (ev) {
    var m = ev.data;
    if (m && m.type === "chromeAPIRequest" && m.data && m.data.action) {
      enqueue(m.data.action, m.data.params, null, m.requestId);
    }
  });
  // window.open / target=_blank handled natively (on_new_window).
})();
"#;

/// Drain an app webview's queued bridge requests once, run each against the
/// active browser tab, and deliver responses back. Runs on the app's poller
/// thread (NOT the main thread): the eval calls block on a channel, so doing
/// this on the main thread would deadlock run_on_main_thread and freeze the UI.
fn pump_once(app: &AppHandle, label: &str) {
    let reqs = match crate::bridge::eval_json(app, label, "(window.__evenReq||[]).splice(0)") {
        Ok(v) => v,
        Err(_) => return,
    };
    let arr = match reqs.as_array() {
        Some(a) if !a.is_empty() => a.clone(),
        _ => return,
    };
    for r in arr {
        let id = r.get("id").cloned().unwrap_or(serde_json::Value::Null);
        let action = r.get("action").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let params = r.get("params").cloned().unwrap_or_else(|| serde_json::json!({}));
        let response = crate::bridge::dispatch(app, &action, &params);
        let id_s = serde_json::to_string(&id).unwrap_or_else(|_| "null".into());
        let resp_s = serde_json::to_string(&response).unwrap_or_else(|_| "null".into());
        crate::bridge::eval_fire(
            app,
            label,
            &format!("window.__evenResolve && window.__evenResolve({id_s}, {resp_s})"),
        );
    }
}

/// Create an app webview (loads `url`) with the bridge shim injected. Reuses the
/// nbrowser_* commands for bounds/show/hide/close.
///
/// MUST stay `async` for the same reason as `nbrowser_new`: a synchronous
/// command runs inside the IPC handler on the main thread, where WebView2's
/// controller-creation callback can never be delivered — `add_child` hangs and
/// freezes the whole app on Windows.
#[tauri::command]
pub async fn napp_new(
    app: AppHandle,
    label: String,
    url: String,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    store: Option<String>,
) -> Result<(), String> {
    // Created shown — the frontend mounts an app webview to display it.
    build_app_webview(&app, &label, &url, x, y, w, h, store, true)
}

/// Ensure an app's webview exists, creating it HIDDEN + offscreen if missing, so
/// an agent can drive an app (via the bridge /app/* routes) without the user
/// opening its column. Safe to call from any thread — webview creation is
/// marshalled onto the main thread. No-op if the webview already exists. When the
/// user later opens the column, AppPane's napp_new no-ops on the existing webview
/// and simply positions + shows it (no reload), preserving the agent's work.
pub fn ensure_app_webview(app: &AppHandle, id: &str, url: &str) -> Result<(), String> {
    let label = format!("app-{id}");
    if app.get_webview(&label).is_some() {
        return Ok(());
    }
    let (tx, rx) = std::sync::mpsc::channel::<Result<(), String>>();
    let app2 = app.clone();
    let url = url.to_string();
    app.run_on_main_thread(move || {
        // Offscreen, default size so the page lays out a real viewport; hidden.
        let r = build_app_webview(&app2, &label, &url, 0.0, 0.0, 1024.0, 768.0, None, false);
        let _ = tx.send(r);
    })
    .map_err(|e| e.to_string())?;
    rx.recv_timeout(std::time::Duration::from_secs(10))
        .map_err(|_| "app webview creation timed out".to_string())?
}

/// Build an app webview (bridge shim injected) and start its request pump.
/// `shown` controls initial visibility + whether the pump runs (a hidden app's
/// pump idles). Must run on a context where `window.add_child` is valid — the
/// frontend command path, or `ensure_app_webview`'s main-thread marshal.
fn build_app_webview(
    app: &AppHandle,
    label: &str,
    url: &str,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    store: Option<String>,
    shown: bool,
) -> Result<(), String> {
    if app.get_webview(label).is_some() {
        return Ok(());
    }
    let window = app.get_window("main").ok_or("no main window")?;
    let target = crate::own_ui::check_agent_address(app, url)
        .unwrap_or_else(|_| tauri::Url::parse("about:blank").unwrap());
    // Handle window.open / target=_blank natively. NewWindowResponse::Allow uses
    // wry's built-in popup: it creates the popup inline with the caller's webview
    // configuration and returns it to WebKit, which links window.opener and
    // handles window.close() — required for auth flows (e.g. Google sign-in via
    // Firebase, which posts the credential back to the opener). Doing this
    // natively also avoids the https-page -> http-bridge mixed-content block.
    let app_dl = app.clone();
    let dl_store = store.clone();
    let label_pl = label.to_string();
    let (app_nav, label_nav) = (app.clone(), label.to_string());
    let (app_pl, app_pop, label_pop) = (app.clone(), app.clone(), label.to_string());
    let builder = crate::nbrowser::apply_store(
        WebviewBuilder::new(label, WebviewUrl::External(target))
            .user_agent(crate::nbrowser::ua())
            // First-commit tracking: until a navigation commits, wry queues eval
            // JS and drops the callback, so the bridge refuses evals on an
            // uncommitted webview (see nbrowser::is_uncommitted).
            .on_navigation(move |u| {
                let ok = crate::own_ui::navigation_ok(&app_nav, &label_nav, u);
                if !ok {
                    crate::own_ui::note_refused(&label_nav, u);
                }
                ok
            })
            .on_page_load(move |wv, payload| {
                if crate::own_ui::bad_page(&app_pl, &label_pl, payload.url()) {
                    let _ = wv.navigate(tauri::Url::parse("about:blank").unwrap());
                    return;
                }
                if matches!(payload.event(), tauri::webview::PageLoadEvent::Started) {
                    crate::nbrowser::mark_committed(&label_pl);
                    crate::vault::scripted::committed(&wv, payload.url());
                }
            })
            // Make Flutter / canvas-app text input work in this child webview (see FOCUS_SHIM).
            .initialization_script(crate::nbrowser::FOCUS_SHIM)
            // Fix WebKit's gray dead-zone on `in oklab` fade-to-transparent gradients.
            .initialization_script(crate::nbrowser::GRADIENT_FIX)
            .initialization_script(APP_SHIM)
            .on_new_window(move |url, _features| {
                if !crate::own_ui::popup_ok(&app_pop, url.as_str()) {
                    return NewWindowResponse::Deny;
                }
                crate::vault::scripted::popup_opened(&label_pop);
                NewWindowResponse::Allow
            })
            // Apps can trigger downloads too — route them through the same logic.
            .on_download(move |_wv, event| crate::download::handle(&app_dl, dl_store.as_deref(), event)),
        store.as_deref(),
    );
    // Register for first-commit tracking BEFORE creation so a bridge eval racing
    // the add_child can never observe the app as untracked-and-uncommitted.
    crate::nbrowser::track_created(label);
    let webview = match window.add_child(
        builder,
        PhysicalPosition::new(x as i32, y as i32),
        PhysicalSize::new(w.max(1.0) as u32, h.max(1.0) as u32),
    ) {
        Ok(wv) => wv,
        Err(e) => {
            crate::nbrowser::untrack(label);
            return Err(e.to_string());
        }
    };
    // Linux: see linux_overlay (child webviews otherwise split the window).
    #[cfg(target_os = "linux")]
    crate::linux_overlay::attach(&webview, x, y, w, h);

    // Shields: attach the native ad-block rule lists (no-op until they compile).
    // Scriptlets + URL cleanup ride on the nav proxy installed just below.
    crate::adblock::attach(&webview);
    // macOS: rewrite cookies that carry an RFC 2965 port attribute (cPanel
    // webmail logins bounce without this, see cookie_ports.m). No-op elsewhere.
    // The same proxy runs Shields' per-navigation hook (adblock.m).
    crate::bridge::install_cookie_ports_fix(&webview);
    // Even's isolated script, on every OS. Apps are never filled; it names their
    // pages, so a scripted app counts for its site (vault/scripted.rs), and it
    // types for agents.
    crate::vault::fill::install(&webview);
    // macOS: report cursor entry into this webview so the frontend can clear
    // pointer-derived UI state (pane-divider hover) that the DOM can no longer
    // clear itself. Needs the ptr->label registry entry to name the event.
    #[cfg(target_os = "macos")]
    crate::nbrowser::navfail::register(&webview);
    crate::bridge::install_mouse_track(&webview);

    // A headless (agent-created) app starts hidden; its poller idles until the
    // user opens the column (napp_set_active → true).
    if !shown {
        let _ = webview.hide();
    }
    set_app_active(label, shown);

    // Pump this app's bridge requests on a background thread until the webview
    // is closed. Off the main thread so the blocking evals never freeze the UI.
    // While the app is hidden (not active) the loop idles — it only checks for
    // close — instead of evaling every 150ms forever.
    let app2 = app.clone();
    let label2 = label.to_string();
    std::thread::spawn(move || {
        let mut n: u32 = 0;
        let mut last_url = String::new();
        loop {
            std::thread::sleep(std::time::Duration::from_millis(150));
            if app2.get_webview(&label2).is_none() {
                set_app_active(&label2, false);
                crate::nbrowser::untrack(&label2);
                crate::own_ui::forget(&label2);
                crate::vault::forget_tab(&label2);
                break;
            }
            if !app_is_active(&label2) {
                continue;
            }
            n = n.wrapping_add(1);
            if n % 7 == 1 {
                // Push the active browser URL to the app as CURRENT_URL_RESPONSE
                // (the extension pushes this; some fsa UI is fed by it rather than
                // by its own getCurrentUrl poll). Only push on an actual change.
                if let Ok(blabel) = crate::bridge::active_label(&app2) {
                    if let Ok(url) = crate::bridge::eval_json(&app2, &blabel, "location.href") {
                        if let Some(u) = url.as_str() {
                            if u != last_url {
                                last_url = u.to_string();
                                let uj = serde_json::to_string(u).unwrap_or_else(|_| "\"\"".into());
                                crate::bridge::eval_fire(
                                    &app2,
                                    &label2,
                                    &format!(
                                        "window.postMessage({{type:'CURRENT_URL_RESPONSE', url:{uj}}}, '*')"
                                    ),
                                );
                            }
                        }
                    }
                }
            }
            pump_once(&app2, &label2);
        }
    });
    Ok(())
}
