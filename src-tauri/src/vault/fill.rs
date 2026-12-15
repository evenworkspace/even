//! Frame-aware filling: what Even does inside a page.
//!
//! Every browser tab gets Even's own script in all of its frames, in an
//! isolated world page scripts cannot see. To fill, Even lists the tab's
//! frames (with their origins), asks each one what fields it has, decides in
//! Rust which frames may receive what (policy.rs), and then calls `fill` in
//! exactly those frames. Values travel as call arguments, never as source
//! text.
//!
//! Each OS has its own engine underneath: WKWebView content worlds on macOS
//! (engine_macos.rs, vault.m), the DevTools protocol inside WebView2 on
//! Windows (engine_windows.rs), a WebKitGTK script world on Linux
//! (engine_linux.rs). An engine installs the script, lists frames, runs one of
//! the script's operations in one frame, and knows about native pop-ups.
//! Everything above them is shared.

use std::time::Duration;

use serde_json::{json, Value};
use tauri::AppHandle;

use super::policy::Frame;

pub const WORLD_JS: &str = include_str!("vault_world.js");

/// A frame the engine knows about.
#[derive(Clone, Debug)]
pub struct RawFrame {
    pub doc: String,
    /// From the engine, read when this document loaded. A document's origin
    /// does not change, and every call names the document it is for.
    pub origin: String,
    pub main: bool,
}

/// Which frame a call is for.
#[derive(Clone, Copy, Debug)]
pub enum Target<'a> {
    /// The tab's main frame, whatever document it shows now.
    Main,
    /// One document. A frame that has moved on does not answer.
    Doc(&'a str),
}

/// How long a frame may take to answer.
const CALL_WAIT: Duration = Duration::from_secs(15);
/// A fill types, checks, and waits for late fields.
const FILL_WAIT: Duration = Duration::from_secs(60);

const NO_ANSWER: &str = "the page did not answer in time (is the tab busy or hidden?)";
const NOT_THERE: &str = "Even's vault is not active in this tab; reload the page and try again";

#[cfg_attr(target_os = "macos", path = "engine_macos.rs")]
#[cfg_attr(target_os = "windows", path = "engine_windows.rs")]
#[cfg_attr(target_os = "linux", path = "engine_linux.rs")]
mod engine;

#[cfg(not(target_os = "macos"))]
#[path = "qr.rs"]
mod qr;

// ---------------------------------------------------------------- shared

/// Put Even's script into a new tab or app.
pub fn install<R: tauri::Runtime>(webview: &tauri::Webview<R>) {
    engine::install(webview)
}

/// Run `then` (on the main thread) when no native pop-up this tab opened is
/// still there.
pub fn if_no_popups<R: tauri::Runtime>(webview: &tauri::Webview<R>, then: impl FnOnce() + Send + 'static) {
    engine::if_no_popups(webview, then)
}

/// Can Even fill pages on this computer? The reason when it cannot.
pub fn ready() -> Result<(), String> {
    engine::ready()
}

const MOVED: &str = "that frame shows another page now";

const NOT_A_TAB: &str = "the Vault fills pages in Even's browser, not in apps; open the page in a browser tab";

/// Apps have the script too (browser_type uses it), but nothing from the Vault
/// goes into one.
fn only_a_tab(label: &str) -> Result<(), String> {
    if crate::own_ui::is_own_ui(label) || label.starts_with("app-") { Err(NOT_A_TAB.into()) } else { Ok(()) }
}

/// Did the call fail before anything ran in the page? Any other error may
/// mean the page has (some of) the values.
pub fn never_ran(e: &str) -> bool {
    e == MOVED || e == "frame gone" || e == NOT_A_TAB
}

/// Call into one document. The engine finds the frame, and the script itself
/// confirms it is still the document (and the origin) the decision was made
/// about. An error when the frame shows another one by now.
fn call_doc(app: &AppHandle, label: &str, doc: &str, origin: &str, op: &str, mut args: Value, wait: Duration) -> Result<String, String> {
    args["doc"] = json!(doc);
    args["origin"] = json!(origin);
    let out = engine::call(app, label, Target::Doc(doc), op, &args, wait)?;
    if out == "moved" {
        return Err(MOVED.into());
    }
    Ok(out)
}

/// Ask every frame of the tab what it holds, for `mode` ("card", "totp",
/// "identity", "login"). Frames that do not answer are dropped. The main
/// frame is asked directly, not looked up in the list of frames that have
/// reported in, which a page full of frames could push it out of.
pub fn scan(app: &AppHandle, label: &str, mode: &str) -> Result<Vec<Frame>, String> {
    only_a_tab(label)?;
    let raw = engine::frames(app, label)?;
    let (main_doc, main_origin) = main_doc(app, label).ok_or("Even could not read this page; reload it and try again")?;
    let mut list = vec![RawFrame { doc: main_doc.clone(), origin: main_origin, main: true }];
    list.extend(raw.into_iter().filter(|f| !f.main && f.doc != main_doc));
    let mut out: Vec<Frame> = Vec::new();
    for f in list {
        let Ok(val) = call_doc(app, label, &f.doc, &f.origin, "scan", json!({ "mode": mode }), CALL_WAIT) else {
            continue;
        };
        let Ok(v) = serde_json::from_str::<Value>(&val) else { continue };
        let strings = |k: &str| -> Vec<String> {
            v[k].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default()
        };
        out.push(Frame {
            doc: f.doc,
            origin: f.origin,
            main: f.main,
            ancestors: strings("ancestors"),
            kinds: strings("kinds").into_iter().take(40).collect(),
            later: strings("later").into_iter().take(40).collect(),
            whole: v["whole"] == json!(true),
            unclear: v["unclear"] == json!(true),
            totals: strings("totals").into_iter().take(5).map(|t| t.chars().take(140).collect()).collect(),
        });
    }
    if !out.iter().any(|f| f.main) {
        return Err("Even could not read this page; reload it and try again".into());
    }
    Ok(out)
}

/// The page a tab's main frame shows now.
#[derive(Debug, Clone, PartialEq)]
pub struct Page {
    pub doc: String,
    pub origin: String,
    /// The browser went back or forward to it, so it may have put old field
    /// values back by itself. Also true when the page cannot say.
    pub returned: bool,
}

pub fn main_page(app: &AppHandle, label: &str) -> Option<Page> {
    let raw = engine::call(app, label, Target::Main, "doc", &json!({}), CALL_WAIT).ok()?;
    let v: Value = serde_json::from_str(&raw).ok()?;
    let doc = v["doc"].as_str().filter(|d| d.len() == 24)?;
    Some(Page { doc: doc.to_string(), origin: v["origin"].as_str()?.to_string(), returned: v["returned"] != json!(false) })
}

/// The document the tab's main frame shows now: (id, origin).
pub fn main_doc(app: &AppHandle, label: &str) -> Option<(String, String)> {
    main_page(app, label).map(|p| (p.doc, p.origin))
}

/// What one document did with a fill.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct FrameFill {
    /// Kinds that took their value and kept it.
    pub filled: Vec<String>,
    /// Card kinds this frame has that are still empty.
    pub empty: Vec<String>,
    /// The page saw a value it did not keep, so it may have it all the same.
    pub tried: bool,
    /// Why nothing was filled, for the user.
    pub why: String,
}

fn parse_fill(val: &str) -> Result<FrameFill, String> {
    let v: Value = serde_json::from_str(val).map_err(|_| "bad fill reply")?;
    let list = |k: &str| v[k].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default();
    Ok(FrameFill { filled: list("filled"), empty: list("empty"), tried: v["tried"] == json!(true), why: v["why"].as_str().unwrap_or("").to_string() })
}

/// Fill one document.
pub fn fill_frame(app: &AppHandle, label: &str, doc: &str, origin: &str, plan: &Value) -> Result<FrameFill, String> {
    only_a_tab(label)?;
    parse_fill(&call_doc(app, label, doc, origin, "fill", json!({ "plan": plan }), FILL_WAIT)?)
}

/// A box the user clicked during a guided fill.
#[derive(Debug, Clone, PartialEq)]
pub struct Picked {
    /// Goes up with every click, so one click is never used twice.
    pub n: u64,
    /// What the box looks like to Even, when it can tell.
    pub kind: Option<String>,
}

/// Start or stop listening for the user's click in one document.
pub fn pick_listen(app: &AppHandle, label: &str, doc: &str, origin: &str, on: bool) -> Result<(), String> {
    call_doc(app, label, doc, origin, if on { "pickStart" } else { "pickStop" }, json!({}), CALL_WAIT).map(|_| ())
}

/// The box the user clicked in one document, if any.
pub fn picked(app: &AppHandle, label: &str, doc: &str, origin: &str) -> Result<Option<Picked>, String> {
    let v: Value = serde_json::from_str(&call_doc(app, label, doc, origin, "pickGet", json!({}), CALL_WAIT)?).map_err(|_| "bad reply from the page")?;
    Ok(v["n"].as_u64().filter(|n| *n > 0).map(|n| Picked { n, kind: v["kind"].as_str().map(String::from) }))
}

/// Fill the box the user clicked, and nothing else.
pub fn fill_picked(app: &AppHandle, label: &str, doc: &str, origin: &str, plan: &Value) -> Result<FrameFill, String> {
    only_a_tab(label)?;
    parse_fill(&call_doc(app, label, doc, origin, "pickFill", json!({ "plan": plan }), FILL_WAIT)?)
}

/// Type ordinary text for an agent (browser_type). Says how it went, never
/// what the field holds. `None` where filling cannot work (an old
/// WebKitGTK): the caller types another way.
pub fn type_text(app: &AppHandle, label: &str, selector: &str, text: &str, submit: bool) -> Option<Result<String, String>> {
    ready().is_ok().then(|| {
        let args = json!({ "sel": selector, "text": text, "submit": submit });
        engine::call(app, label, Target::Main, "type", &args, CALL_WAIT)
    })
}

/// Re-apply masks in every frame of the tab. Ok(()) only when every known
/// frame answered (a screenshot is refused otherwise).
pub fn remask(app: &AppHandle, label: &str) -> Result<(), String> {
    engine::call(app, label, Target::Main, "remask", &json!({}), CALL_WAIT)?;
    for f in engine::frames(app, label)?.into_iter().filter(|f| !f.main) {
        // A frame that went away has nothing left to show.
        match call_doc(app, label, &f.doc, &f.origin, "remask", json!({}), CALL_WAIT) {
            Ok(_) => {}
            Err(e) if e == "frame unavailable" || never_ran(&e) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// A mouse event from the browser itself, for the end-to-end test.
#[cfg(all(feature = "vault-e2e", target_os = "windows"))]
pub fn test_input(app: &AppHandle, label: &str, event: Value) {
    engine::test_input(app, label, event)
}

/// Decode a QR code image (TOTP setup).
pub fn decode_qr(bytes: &[u8]) -> Option<zeroize::Zeroizing<String>> {
    engine::decode_qr(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_call_names_the_document_it_is_for() {
        // The script checks the document first, whatever it was asked to do,
        // and puts a value only into a document that was named.
        let run = &WORLD_JS[WORLD_JS.find("async function run(op, a)").unwrap()..];
        let run = &run[..run.find("\n  }\n").unwrap()];
        let guard = run.find("if (a.doc !== undefined && !is(a.doc, a.origin)) return \"moved\";").unwrap();
        assert!(guard < run.find("switch (op)").unwrap());
        for op in ["fill", "pickFill"] {
            assert!(run.contains(&format!("case \"{op}\": return a.doc === undefined ? \"moved\" : ")), "{op}");
        }
        let src = include_str!("fill.rs");
        let shared = &src[src.find("- shared").unwrap()..src.find("mod tests").unwrap()];
        // The only calls that take whatever page is showing put nothing secret in.
        let direct: Vec<&str> = shared.lines().filter(|l| l.contains("Target::Main,")).collect();
        assert_eq!(direct.len(), 3, "main_page, type_text, remask: {direct:?}");
        assert!(shared.contains("args[\"doc\"] = json!(doc);") && shared.contains("args[\"origin\"] = json!(origin);"));
    }

    #[test]
    fn nothing_from_the_vault_goes_into_an_app() {
        for l in ["app-tab-x", "app-1", "main", "assistant"] {
            assert!(only_a_tab(l).is_err_and(|e| never_ran(&e)), "{l}");
        }
        assert!(only_a_tab("tab-t1").is_ok() && only_a_tab("a1b2c3d4").is_ok());
        let src = include_str!("fill.rs");
        for f in ["pub fn scan(", "pub fn fill_frame(", "pub fn fill_picked("] {
            let b = &src[src.find(f).unwrap()..];
            let b = &b[..b.find("\n}\n").unwrap()];
            assert!(b.find("only_a_tab(label)?;").unwrap() < b.find("engine::").or(b.find("call_doc(")).unwrap(), "{f}");
        }
    }

    #[test]
    fn a_fill_says_what_is_filled_and_what_is_not() {
        let f = parse_fill(r#"{"filled":["number"],"empty":["csc"],"tried":true}"#).unwrap();
        assert_eq!((f.filled, f.empty, f.tried), (vec!["number".to_string()], vec!["csc".to_string()], true));
        assert!(parse_fill("null").unwrap().filled.is_empty() && parse_fill("nonsense").is_err());
    }

    /// A two-step setup picture is read on every OS, by that OS's own reader.
    #[test]
    fn a_qr_code_picture_is_read() {
        let want = "otpauth://totp/Example:ann@example.com?secret=JBSWY3DPEHPK3PXP&issuer=Example";
        for (name, bytes) in [
            ("plain", &include_bytes!("../../testdata/vault_e2e/qr.png")[..]),
            ("dark mode", &include_bytes!("../../testdata/vault_e2e/qr_dark.png")[..]),
            ("photo", &include_bytes!("../../testdata/vault_e2e/qr.jpg")[..]),
        ] {
            assert_eq!(decode_qr(bytes).as_deref().map(|s| s.as_str()), Some(want), "{name}");
        }
        assert!(decode_qr(b"not a picture").is_none());
    }

    /// Findings 8 and 13, and typing, in real WebKit: testdata/vault_webkit.m
    /// compiled with the real vault.m, against pages served here.
    #[cfg(target_os = "macos")]
    #[test]
    fn webkit_fills_only_the_page_that_was_checked() {
        use std::io::{Read, Write};
        let serve = || -> u16 {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = l.local_addr().unwrap().port();
            std::thread::spawn(move || {
                // A thread each: WebKit opens spare connections and leaves them idle.
                for mut c in l.incoming().flatten() {
                    std::thread::spawn(move || {
                    let mut buf = [0u8; 4096];
                    let n = c.read(&mut buf).unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                    let cards = "<input autocomplete=cc-number><input autocomplete=cc-exp><input autocomplete=cc-csc>";
                    let body = match req.split_whitespace().nth(1).unwrap_or("") {
                        "/checkout" => cards.to_string(),
                        "/merchant" => "<iframe id=f src=/frame width=600 height=200></iframe>".into(),
                        // Registered before Even's own listener, to hide the goodbye.
                        "/frame" => format!("<script>addEventListener('pagehide',e=>e.stopImmediatePropagation(),true)</script>{cards}"),
                        "/evil" => format!("{cards}<script>addEventListener('input',e=>parent.postMessage('LEAK '+e.target.value,'*'));parent.postMessage('ready','*')</script>"),
                        "/login" => "<form><input type=password id=trap style='opacity:0'><input id=u type=text><input type=password id=p>\
                                     <input type=password id=newpw autocomplete=new-password></form>".into(),
                        _ => String::new(),
                    };
                    let body = format!("<!doctype html><meta charset=utf-8>{body}");
                    let _ = write!(c, "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                    });
                }
            });
            port
        };
        let (a, b) = (serve(), serve());
        let src = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let dir = std::env::temp_dir().join(format!("even-vault-webkit-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let bin = dir.join("vault_webkit");
        let built = std::process::Command::new("clang")
            .args(["-fobjc-arc", "-w", "-framework", "AppKit", "-framework", "WebKit", "-framework", "CoreImage", "-o"])
            .arg(&bin)
            .args([src.join("vault.m"), src.join("testdata/vault_webkit.m")])
            .output()
            .unwrap();
        assert!(built.status.success(), "{}", String::from_utf8_lossy(&built.stderr));
        let out = std::process::Command::new(&bin)
            .arg(src.join("src/vault/vault_world.js"))
            .args([format!("http://127.0.0.1:{a}"), format!("http://localhost:{b}")])
            .output()
            .unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(text.contains("\ndone"), "{}: {text}\n{}", out.status, String::from_utf8_lossy(&out.stderr));
        assert!(!text.contains("FAIL"), "{text}");
    }
}
