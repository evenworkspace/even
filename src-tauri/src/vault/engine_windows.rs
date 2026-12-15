//! Windows: WebView2, through the DevTools protocol it offers inside the app
//! (CallDevToolsProtocolMethod). No debugging port is opened, and the Runtime
//! and Debugger domains stay off, so a page cannot tell.
//! https://learn.microsoft.com/en-us/microsoft-edge/webview2/how-to/chromium-devtools-protocol
//!
//! `Page.createIsolatedWorld` gives each frame a script world of Even's own,
//! the same idea as the macOS content world: the page cannot see into it.
//! Frames of other sites run in other processes; each is a DevTools session
//! of its own (`Target.setAutoAttach`, flat), and the ones inside those are
//! attached in turn, because attaching does not reach further by itself.
//! A frame's origin is what the browser says (`Page.getFrameTree`), and the
//! isolated script has to agree.

use super::*;
use std::collections::{HashMap, HashSet};
use std::sync::{mpsc, Mutex, OnceLock};
use tauri::Manager;
use webview2_com::Microsoft::Web::WebView2::Win32::{ICoreWebView2, ICoreWebView2DevToolsProtocolEventReceivedEventArgs, ICoreWebView2_11};
use webview2_com::{CallDevToolsProtocolMethodCompletedHandler, DevToolsProtocolEventReceivedEventHandler};
use windows::core::{Interface, HSTRING, PWSTR};

const WORLD: &str = "EvenVault";
const MAX_FRAMES: usize = 200;

/// One document in one frame, as Even reached it.
#[derive(Clone)]
struct Place {
    /// DevTools session; empty for the tab's own process.
    session: String,
    ctx: i64,
    doc: String,
    origin: String,
    main: bool,
}

#[derive(Default)]
struct Tab {
    attached: bool,
    /// Sessions of frames in other processes, and whether the frames inside
    /// them are being attached too.
    sessions: HashMap<String, bool>,
    /// By session, frame and loader id: a new document has a new loader.
    places: HashMap<(String, String, String), Place>,
}

fn tabs() -> &'static Mutex<HashMap<String, Tab>> {
    static T: OnceLock<Mutex<HashMap<String, Tab>>> = OnceLock::new();
    T.get_or_init(|| Mutex::new(HashMap::new()))
}
fn with_tab<T>(label: &str, f: impl FnOnce(&mut Tab) -> T) -> T {
    f(tabs().lock().unwrap_or_else(|e| e.into_inner()).entry(label.to_string()).or_default())
}

pub fn ready() -> Result<(), String> {
    Ok(())
}

/// A string WebView2 allocated for us.
fn take(p: PWSTR) -> String {
    if p.is_null() {
        return String::new();
    }
    let s = unsafe { p.to_string() }.unwrap_or_default();
    unsafe { windows::Win32::System::Com::CoTaskMemFree(Some(p.as_ptr() as *const _)) };
    s
}

/// Follow which frames run in other processes. Nothing is put in the page
/// here: Even enters a frame's world only when it needs to.
pub fn install<R: tauri::Runtime>(webview: &tauri::Webview<R>) {
    let label = webview.label().to_string();
    tabs().lock().unwrap_or_else(|e| e.into_inner()).insert(label.clone(), Tab::default());
    let _ = webview.with_webview(move |pw| unsafe {
        let Ok(wv) = pw.controller().CoreWebView2() else { return };
        for (event, came) in [("Target.attachedToTarget", true), ("Target.detachedFromTarget", false)] {
            let Ok(rx) = wv.GetDevToolsProtocolEventReceiver(&HSTRING::from(event)) else { continue };
            let label = label.clone();
            let handler = DevToolsProtocolEventReceivedEventHandler::create(Box::new(
                move |_, args: Option<ICoreWebView2DevToolsProtocolEventReceivedEventArgs>| {
                    let Some(args) = args else { return Ok(()) };
                    let mut p = PWSTR::null();
                    args.ParameterObjectAsJson(&mut p)?;
                    let v: Value = serde_json::from_str(&take(p)).unwrap_or(Value::Null);
                    let Some(sid) = v["sessionId"].as_str() else { return Ok(()) };
                    with_tab(&label, |t| {
                        if !came {
                            t.sessions.remove(sid);
                            t.places.retain(|(s, _, _), _| s != sid);
                        } else if v["targetInfo"]["type"] == "iframe" {
                            t.sessions.entry(sid.to_string()).or_insert(false);
                        }
                    });
                    Ok(())
                },
            ));
            let mut token = 0i64;
            let _ = rx.add_DevToolsProtocolEventReceived(&handler, &mut token);
        }
    });
}

/// One DevTools call, answered with its result.
fn cdp(app: &AppHandle, label: &str, session: &str, method: &'static str, params: String, wait: Duration) -> Result<Value, String> {
    let wv = app.get_webview(label).ok_or("that browser tab is not open")?;
    let (tx, rx) = mpsc::channel::<Result<Value, String>>();
    let session = session.to_string();
    // The parameters can hold a card number.
    let params = zeroize::Zeroizing::new(params);
    wv.with_webview(move |pw| unsafe {
        let done = tx.clone();
        let handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |hr, json: String| {
            let _ = done.send(match hr {
                Ok(()) => serde_json::from_str(&json).map_err(|_| "bad reply from the page".to_string()),
                Err(e) => Err(format!("{e} {json}")),
            });
            Ok(())
        }));
        let m = HSTRING::from(method);
        let p = HSTRING::from(params.as_str());
        let sent = (|| -> windows::core::Result<()> {
            let core: ICoreWebView2 = pw.controller().CoreWebView2()?;
            if session.is_empty() {
                core.CallDevToolsProtocolMethod(&m, &p, &handler)
            } else {
                core.cast::<ICoreWebView2_11>()?.CallDevToolsProtocolMethodForSession(&HSTRING::from(session.as_str()), &m, &p, &handler)
            }
        })();
        if let Err(e) = sent {
            let _ = tx.send(Err(format!("not sent: {e}")));
        }
    })
    .map_err(|e| e.to_string())?;
    rx.recv_timeout(wait).map_err(|_| NO_ANSWER.to_string())?
}

/// Attach to the frames that live in other processes, at every depth.
fn attach(app: &AppHandle, label: &str) -> Result<(), String> {
    let params = || json!({ "autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true }).to_string();
    if !with_tab(label, |t| t.attached) {
        cdp(app, label, "", "Target.setAutoAttach", params(), CALL_WAIT)?;
        with_tab(label, |t| t.attached = true);
    }
    for _ in 0..8 {
        let next: Vec<String> = with_tab(label, |t| t.sessions.iter().filter(|(_, done)| !**done).map(|(s, _)| s.clone()).take(MAX_FRAMES).collect());
        if next.is_empty() {
            break;
        }
        for s in next {
            // A frame that just went away is no reason to stop.
            let _ = cdp(app, label, &s, "Target.setAutoAttach", params(), CALL_WAIT);
            with_tab(label, |t| {
                if let Some(done) = t.sessions.get_mut(&s) {
                    *done = true;
                }
            });
        }
    }
    Ok(())
}

fn evaluate(app: &AppHandle, label: &str, session: &str, ctx: i64, op: &str, args: &Value, wait: Duration) -> Result<String, String> {
    let args_s = zeroize::Zeroizing::new(args.to_string());
    let params = json!({
        "functionDeclaration": "function (op, a) { return __evenVaultApi.run(op, JSON.parse(a)); }",
        "executionContextId": ctx,
        "arguments": [{ "value": op }, { "value": args_s.as_str() }],
        "awaitPromise": true,
        "returnByValue": true,
        "silent": true,
    })
    .to_string();
    let v = cdp(app, label, session, "Runtime.callFunctionOn", params, wait).map_err(|e| lost(&e))?;
    if !v["exceptionDetails"].is_null() {
        return Err("frame unavailable".into());
    }
    Ok(v["result"]["value"].as_str().unwrap_or("null").to_string())
}

/// What a failed call means: "frame gone" when nothing can have run.
fn lost(e: &str) -> String {
    if e == NO_ANSWER {
        e.into()
    } else if e.starts_with("not sent:") || e.contains("Cannot find context") || e.contains("Session with given id not found") {
        "frame gone".into()
    } else {
        "frame unavailable".into()
    }
}

/// Enter one frame's isolated world, or find that Even is already there.
fn enter(app: &AppHandle, label: &str, session: &str, frame: &Value, main: bool) -> Result<Place, String> {
    let id = |k: &str| frame[k].as_str().unwrap_or("").to_string();
    let key = (session.to_string(), id("id"), id("loaderId"));
    if let Some(p) = with_tab(label, |t| t.places.get(&key).cloned()) {
        return Ok(p);
    }
    let v = cdp(app, label, session, "Page.createIsolatedWorld", json!({ "frameId": key.1, "worldName": WORLD }).to_string(), CALL_WAIT)?;
    let ctx = v["executionContextId"].as_i64().ok_or("no script world in that frame")?;
    let v = cdp(app, label, session, "Runtime.evaluate", json!({ "expression": WORLD_JS, "contextId": ctx, "silent": true }).to_string(), CALL_WAIT)?;
    if !v["exceptionDetails"].is_null() {
        return Err("Even's script did not start in that frame".into());
    }
    let d: Value = serde_json::from_str(&evaluate(app, label, session, ctx, "doc", &json!({}), CALL_WAIT)?).map_err(|_| "bad reply from the page")?;
    let place = Place {
        session: session.into(),
        ctx,
        doc: d["doc"].as_str().unwrap_or("").into(),
        origin: origin_of(&id("url"), &id("securityOrigin"), d["origin"].as_str().unwrap_or("null")),
        main,
    };
    with_tab(label, |t| {
        if t.places.len() >= MAX_FRAMES * 2 {
            t.places.clear();
        }
        t.places.insert(key, place.clone());
    });
    Ok(place)
}

/// The browser's word for a frame's origin. Its answer comes from the address,
/// so a sandboxed frame still shows its site there: the isolated script, which
/// the page cannot reach, must give the same one. A page without an address of
/// its own (about:blank, srcdoc) has the origin it was opened with, which only
/// that script can say.
fn origin_of(url: &str, browser: &str, script: &str) -> String {
    if browser == script || url.is_empty() || url.starts_with("about:") {
        script.into()
    } else {
        "null".into()
    }
}

/// All frames of one session's process.
fn flat(tree: &Value, out: &mut Vec<Value>) {
    if out.len() >= MAX_FRAMES {
        return;
    }
    out.push(tree["frame"].clone());
    for c in tree["childFrames"].as_array().into_iter().flatten() {
        flat(c, out);
    }
}

fn tree(app: &AppHandle, label: &str, session: &str) -> Result<Vec<Value>, String> {
    let v = cdp(app, label, session, "Page.getFrameTree", "{}".into(), CALL_WAIT)?;
    let mut out = Vec::new();
    flat(&v["frameTree"], &mut out);
    Ok(out)
}

pub fn frames(app: &AppHandle, label: &str) -> Result<Vec<RawFrame>, String> {
    attach(app, label)?;
    let mut sessions: Vec<String> = with_tab(label, |t| t.sessions.keys().cloned().collect());
    sessions.sort();
    let (mut out, mut live) = (Vec::new(), HashSet::new());
    for s in std::iter::once(String::new()).chain(sessions) {
        let list = match tree(app, label, &s) {
            Ok(l) => l,
            Err(e) if s.is_empty() => return Err(e),
            Err(_) => continue,
        };
        for (i, f) in list.iter().enumerate() {
            if out.len() >= MAX_FRAMES {
                break;
            }
            let main = s.is_empty() && i == 0;
            if let Ok(p) = enter(app, label, &s, f, main) {
                live.insert(p.doc.clone());
                out.push(RawFrame { doc: p.doc, origin: p.origin, main });
            }
        }
    }
    with_tab(label, |t| t.places.retain(|_, p| live.contains(&p.doc)));
    Ok(out)
}

pub fn call(app: &AppHandle, label: &str, target: Target, op: &str, args: &Value, wait: Duration) -> Result<String, String> {
    let find = || -> Result<Place, String> {
        match target {
            Target::Main => {
                let list = tree(app, label, "")?;
                enter(app, label, "", list.first().ok_or(NOT_THERE)?, true)
            }
            Target::Doc(d) => with_tab(label, |t| t.places.values().find(|p| p.doc == d).cloned()).ok_or_else(|| "frame gone".to_string()),
        }
    };
    let mut again = matches!(target, Target::Main);
    loop {
        let p = find()?;
        match evaluate(app, label, &p.session, p.ctx, op, args, wait) {
            Err(e) if e != NO_ANSWER => {
                with_tab(label, |t| t.places.retain(|_, x| x.doc != p.doc));
                // The page changed under our feet before anything ran.
                if e == "frame gone" && again && p.main {
                    again = false;
                    continue;
                }
                return Err(e);
            }
            r => return r,
        }
    }
}

#[cfg(feature = "vault-e2e")]
pub fn test_input(app: &AppHandle, label: &str, event: Value) {
    let r = cdp(app, label, "", "Input.dispatchMouseEvent", event.to_string(), CALL_WAIT);
    if let Err(e) = r {
        println!("  (mouse: {e})");
    }
}

/// WebView2 does not say which windows a tab opened, so one is assumed to
/// still be there.
pub fn if_no_popups<R: tauri::Runtime>(_webview: &tauri::Webview<R>, _then: impl FnOnce() + Send + 'static) {}

pub use super::qr::decode as decode_qr;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_frame_gets_an_origin_only_when_browser_and_script_agree() {
        assert_eq!(origin_of("https://js.stripe.com/v3", "https://js.stripe.com", "https://js.stripe.com"), "https://js.stripe.com");
        assert_eq!(origin_of("https://js.stripe.com/v3", "https://js.stripe.com", "null"), "null", "sandboxed");
        assert_eq!(origin_of("https://evil.example/", "https://evil.example", "https://shop.example"), "null");
        assert_eq!(origin_of("about:srcdoc", "://", "https://shop.example"), "https://shop.example");
        assert_eq!(origin_of("about:srcdoc", "://", "null"), "null");
    }

    #[test]
    fn only_a_call_that_cannot_have_run_counts_as_not_run() {
        assert!(never_ran(&lost("not sent: 0x80070057")) && never_ran(&lost("0x80004005 {\"code\":-32000,\"message\":\"Cannot find context with specified id\"}")));
        assert!(!never_ran(&lost("0x80004005 {\"message\":\"Inspected target navigated or closed\"}")) && !never_ran(&lost(NO_ANSWER)));
    }
}
