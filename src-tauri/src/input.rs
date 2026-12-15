// Trusted input for the browser-control bridge: /pointer, /key, /upload.
//
// The synthetic-DOM click/type path (built client-side in even-browser.mjs and
// run through /eval) can't drive anything that checks event trust or needs a
// real gesture: Radix-style menus, canvas/WebGL editors, drag surfaces,
// keyboard shortcuts. The pointer/key routes here synthesize real NSEvents
// (input_events.m) and deliver them to the WKWebView's responder chain, so the
// page sees trusted events exactly as if the user produced them.
//
// Coordinates are CSS viewport pixels — the same space getBoundingClientRect
// and browser_eval measurements report. The native side converts through the
// webview's pageZoom, so callers never handle zoom or devicePixelRatio.
//
// /upload is pure JS (no trust gate applies): the file is read here, base64'd,
// and materialized in-page as a File via DataTransfer — assigned to an
// <input type=file> or dropped on a dropzone — which works on every platform.

use std::path::Path;
use std::sync::mpsc;
use std::time::Duration;

use serde_json::{json, Value};
use tauri::{AppHandle, Manager};

// Pointer phases — keep in sync with input_events.m.
const PHASE_MOVE: i32 = 0;
const PHASE_DOWN: i32 = 1;
const PHASE_DRAG: i32 = 2;
const PHASE_UP: i32 = 3;

// NSEventModifierFlags bits.
const FLAG_SHIFT: u64 = 1 << 17;
const FLAG_CONTROL: u64 = 1 << 18;
const FLAG_OPTION: u64 = 1 << 19;
const FLAG_COMMAND: u64 = 1 << 20;

#[cfg(not(target_os = "macos"))]
const NATIVE_UNSUPPORTED: &str =
    "trusted input synthesis is not supported on this platform yet (macOS only)";

#[cfg(target_os = "macos")]
extern "C" {
    fn even_synth_pointer(
        webview: *mut std::ffi::c_void,
        phase: i32,
        x: f64,
        y: f64,
        button: i32,
        click_count: i32,
        modifiers: u64,
    ) -> i32;
    fn even_synth_key(
        webview: *mut std::ffi::c_void,
        key_code: u16,
        chars: *const std::os::raw::c_char,
        unmod: *const std::os::raw::c_char,
        modifiers: u64,
        is_down: i32,
    ) -> i32;
}

fn rc_result(rc: Result<i32, mpsc::RecvTimeoutError>) -> Result<(), String> {
    match rc {
        Ok(0) => Ok(()),
        Ok(-1) => Err("the webview is not attached to a window (closed or tearing down)".into()),
        Ok(rc) => Err(format!("native event synthesis failed (rc {rc})")),
        Err(_) => Err("native event synthesis timed out".into()),
    }
}

/// Deliver one pointer transition. Blocks the calling (bridge) thread while the
/// event is handed over on the main thread — never call from the main thread.
#[cfg(target_os = "macos")]
pub(crate) fn synth_pointer(
    app: &AppHandle,
    label: &str,
    phase: i32,
    x: f64,
    y: f64,
    button: i32,
    clicks: i32,
    mods: u64,
) -> Result<(), String> {
    let wv = app.get_webview(label).ok_or("webview not found")?;
    let (tx, rx) = mpsc::channel::<i32>();
    wv.with_webview(move |pw| {
        let rc = unsafe { even_synth_pointer(pw.inner(), phase, x, y, button, clicks, mods) };
        let _ = tx.send(rc);
    })
    .map_err(|e| e.to_string())?;
    rc_result(rx.recv_timeout(Duration::from_secs(5)))
}

#[cfg(not(target_os = "macos"))]
fn synth_pointer(
    _app: &AppHandle,
    _label: &str,
    _phase: i32,
    _x: f64,
    _y: f64,
    _button: i32,
    _clicks: i32,
    _mods: u64,
) -> Result<(), String> {
    Err(NATIVE_UNSUPPORTED.into())
}

#[cfg(target_os = "macos")]
fn synth_key(
    app: &AppHandle,
    label: &str,
    code: u16,
    chars: &str,
    unmod: &str,
    mods: u64,
    down: bool,
) -> Result<(), String> {
    let wv = app.get_webview(label).ok_or("webview not found")?;
    let chars = std::ffi::CString::new(chars).map_err(|_| "key characters contain NUL")?;
    let unmod = std::ffi::CString::new(unmod).map_err(|_| "key characters contain NUL")?;
    let (tx, rx) = mpsc::channel::<i32>();
    wv.with_webview(move |pw| {
        let rc = unsafe {
            even_synth_key(
                pw.inner(),
                code,
                chars.as_ptr(),
                unmod.as_ptr(),
                mods,
                if down { 1 } else { 0 },
            )
        };
        let _ = tx.send(rc);
    })
    .map_err(|e| e.to_string())?;
    rc_result(rx.recv_timeout(Duration::from_secs(5)))
}

#[cfg(not(target_os = "macos"))]
fn synth_key(
    _app: &AppHandle,
    _label: &str,
    _code: u16,
    _chars: &str,
    _unmod: &str,
    _mods: u64,
    _down: bool,
) -> Result<(), String> {
    Err(NATIVE_UNSUPPORTED.into())
}

/// Same fast-fail guards as eval_raw: a page that never committed would swallow
/// coordinate events silently, and a reclaimed hidden tab needs its revival
/// kicked before anything can land.
///
/// Also refuses Even's own pages and the page where the user answers approvals
/// (own_ui.rs). Returns whether the tab is locked after a Vault fill.
fn ready(app: &AppHandle, label: &str) -> Result<bool, String> {
    ensure_page_live(app, label)?;
    let here = crate::bridge::page_url(app, label)?;
    crate::own_ui::agent_may_act(app, here.as_ref())?;
    if crate::vault::guided::busy(label) {
        return Err(crate::vault::guided::BUSY_MSG.into());
    }
    Ok(crate::vault::tab_locked(app, label))
}

/// Why an agent may not touch the tab now (the Vault's end-to-end test).
#[cfg(feature = "vault-e2e")]
pub(crate) fn blocked_for_test(app: &AppHandle, label: &str) -> Option<String> {
    ready(app, label).err()
}

/// Selectors that cannot ask what a field holds. On a locked tab "did it
/// match?" is an answer an agent can read a card number out of, one character
/// at a time (`input[value^="4"]`), so only names are allowed there: tags,
/// #id, .class, and [attribute=value] for a few attributes that name a field,
/// joined by spaces or `>`. No pseudo-classes, escapes, partial matches or
/// lists.
fn plain_selector(sel: &str) -> bool {
    static RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
    let re = RE.get_or_init(|| {
        let ident = r"-?[A-Za-z_][A-Za-z0-9_-]*";
        let attr = format!(r#"\[(?:type|name|id|data-testid|role)=(?:{ident}|"[A-Za-z0-9 _.-]*"|'[A-Za-z0-9 _.-]*')\]"#);
        let part = format!(r"(?:{ident}|[#.]{ident}|{attr})(?:[#.]{ident}|{attr})*");
        regex::Regex::new(&format!(r"^{part}(?:\s*[ >]\s*{part})*$")).unwrap()
    });
    let s = sel.trim();
    // A page may mirror a value into an id, so even a name must not be a
    // number to guess at.
    s.len() <= 200 && re.is_match(s) && !has_digit_run(s, 3)
}

fn has_digit_run(s: &str, n: usize) -> bool {
    s.split(|c: char| !c.is_ascii_digit()).any(|r| r.len() >= n)
}

/// What a pointer or type request may do on a locked tab.
fn locked_ok(v: &Value) -> Result<(), String> {
    let refuse = |why: &str| Err(crate::vault::locked_refusal(why));
    if v.get("action").and_then(|a| a.as_str()) == Some("drag") {
        return refuse("dragging is blocked");
    }
    if v.get("button").and_then(|b| b.as_str()) == Some("right") {
        return refuse("right-click is blocked");
    }
    if parse_modifiers(v.get("modifiers"))? & (FLAG_COMMAND | FLAG_CONTROL | FLAG_OPTION) != 0 {
        return refuse("shortcuts are blocked");
    }
    match v.get("selector") {
        None | Some(Value::Null) => Ok(()),
        Some(Value::String(s)) if plain_selector(s) => Ok(()),
        _ => refuse("that selector is not a simple one"),
    }
}

/// POST /type and /app/type: {selector, text, submit}. Types in Even's own
/// isolated world, so it does not count as an agent script on the page, and
/// never says what the field holds. Where this OS has no such world the same
/// fixed steps run in the page.
pub(crate) fn type_action(app: &AppHandle, label: &str, body: &str) -> Result<String, String> {
    let locked = ready(app, label)?;
    let v: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    let selector = v.get("selector").and_then(|x| x.as_str()).ok_or("missing 'selector'")?;
    let text = v.get("text").and_then(|x| x.as_str()).ok_or("missing 'text'")?;
    let submit = v.get("submit").and_then(|x| x.as_bool()).unwrap_or(false);
    if locked {
        locked_ok(&v)?;
    }
    let out = match crate::vault::fill::type_text(app, label, selector, text, submit) {
        Some(r) => r?,
        None => {
            let js = format!("({TYPE_JS})({},{},{submit})", json!(selector), json!(text));
            crate::bridge::eval_json(app, label, &js)?.as_str().unwrap_or("the page did not answer").to_string()
        }
    };
    match out.as_str() {
        "typed" => ok_result("typed".into()),
        "not found" => Err(format!("no element matches selector {selector:?}")),
        other => Err(format!("could not type there: {other}")),
    }
}

const TYPE_JS: &str = r#"function(sel,text,submit){
  var el;try{el=document.querySelector(sel)}catch(e){return 'bad selector'}
  if(!el)return 'not found';
  try{el.scrollIntoView({block:'center'});el.focus()}catch(e){}
  var P=el.tagName==='INPUT'?HTMLInputElement:el.tagName==='TEXTAREA'?HTMLTextAreaElement:null;
  if(P&&el.type!=='file'){Object.getOwnPropertyDescriptor(P.prototype,'value').set.call(el,text);
    el.dispatchEvent(new Event('input',{bubbles:true}));el.dispatchEvent(new Event('change',{bubbles:true}));}
  else if(el.isContentEditable){document.execCommand('selectAll');document.execCommand('insertText',false,text);}
  else return 'not a text field';
  if(submit){el.dispatchEvent(new KeyboardEvent('keydown',{key:'Enter',keyCode:13,which:13,bubbles:true}));
    if(el.form)el.form.requestSubmit();}
  return 'typed'}"#;

/// A plain DOM click, for systems without native events. Even's own fixed
/// script, so it does not count as an agent's.
#[cfg(not(target_os = "macos"))]
fn dom_click(app: &AppHandle, label: &str, v: &Value) -> Result<String, String> {
    let sel = v.get("selector").and_then(|s| s.as_str()).ok_or(NATIVE_UNSUPPORTED)?;
    let js = format!(
        "(function(){{var el=document.querySelector({});if(!el)return null;el.scrollIntoView({{block:'center'}});el.click();return true}})()",
        json!(sel)
    );
    match crate::bridge::eval_json(app, label, &js)? {
        Value::Bool(true) => ok_result("clicked (plain page click; native events are not available on this system)".into()),
        _ => Err(format!("no element matches selector {sel:?}")),
    }
}

fn ensure_page_live(app: &AppHandle, label: &str) -> Result<(), String> {
    if crate::nbrowser::is_uncommitted(label) {
        return Err(format!(
            "'{label}' has no loaded page yet: its first navigation never finished. \
             Navigate or reload it, then retry."
        ));
    }
    if crate::nbrowser::is_dead(label) {
        crate::nbrowser::revive_if_dead(app, label);
        return Err(format!(
            "'{label}' lost its web process while hidden; reloading it now. Retry in a few seconds."
        ));
    }
    Ok(())
}

fn parse_modifiers(v: Option<&Value>) -> Result<u64, String> {
    let Some(arr) = v.and_then(|x| x.as_array()) else {
        return Ok(0);
    };
    let mut flags = 0u64;
    for m in arr {
        let name = m.as_str().unwrap_or("");
        flags |= match name.to_ascii_lowercase().as_str() {
            "shift" => FLAG_SHIFT,
            "control" | "ctrl" => FLAG_CONTROL,
            "alt" | "option" => FLAG_OPTION,
            "meta" | "cmd" | "command" | "super" => FLAG_COMMAND,
            other => return Err(format!("unknown modifier '{other}' (use Shift, Control, Alt, Meta)")),
        };
    }
    Ok(flags)
}

/// Resolve a target point: explicit `x_key`/`y_key` coordinates win; otherwise
/// `sel_key` names a CSS selector whose element is scrolled into view and its
/// viewport center used. Coordinates are CSS viewport px in both cases.
fn resolve_point(
    app: &AppHandle,
    label: &str,
    v: &Value,
    sel_key: &str,
    x_key: &str,
    y_key: &str,
) -> Result<(f64, f64), String> {
    let x = v.get(x_key).and_then(|n| n.as_f64());
    let y = v.get(y_key).and_then(|n| n.as_f64());
    if let (Some(x), Some(y)) = (x, y) {
        return Ok((x, y));
    }
    let Some(sel) = v.get(sel_key).and_then(|s| s.as_str()) else {
        return Err(format!("pass either '{sel_key}' or both '{x_key}' and '{y_key}'"));
    };
    let sel_js = serde_json::to_string(sel).map_err(|e| e.to_string())?;
    let js = format!(
        "(function(){{var el=document.querySelector({sel_js});if(!el)return null;\
         el.scrollIntoView({{block:'center',inline:'center'}});\
         var r=el.getBoundingClientRect();if(r.width===0&&r.height===0)return 'invisible';\
         return [r.left+r.width/2,r.top+r.height/2];}})()"
    );
    let out = crate::bridge::eval_json(app, label, &js)?;
    if out.as_str() == Some("invisible") {
        return Err(format!(
            "element {sel:?} exists but has no visible box (display:none or collapsed) — \
             reveal it first (e.g. hover its container) or click by coordinates"
        ));
    }
    match (
        out.get(0).and_then(|n| n.as_f64()),
        out.get(1).and_then(|n| n.as_f64()),
    ) {
        (Some(x), Some(y)) => Ok((x, y)),
        _ => Err(format!("no element matches selector {sel:?}")),
    }
}

fn ok_result(msg: String) -> Result<String, String> {
    Ok(json!({ "ok": true, "result": msg }).to_string())
}

/// Evenly spaced intermediate points for a drag, endpoints excluded/included:
/// returns `steps` points ending exactly at (to_x, to_y).
fn drag_steps(from: (f64, f64), to: (f64, f64), steps: i64) -> Vec<(f64, f64)> {
    (1..=steps)
        .map(|i| {
            let t = i as f64 / steps as f64;
            (from.0 + (to.0 - from.0) * t, from.1 + (to.1 - from.1) * t)
        })
        .collect()
}

/// POST /pointer and /app/pointer: {action: click|hover|drag, selector|x/y,
/// toSelector|toX/toY, button, clickCount, steps, modifiers}.
pub(crate) fn pointer_action(app: &AppHandle, label: &str, body: &str) -> Result<String, String> {
    let locked = ready(app, label)?;
    let v: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    if locked {
        locked_ok(&v)?;
    }
    let action = v.get("action").and_then(|x| x.as_str()).unwrap_or("click");
    let mods = parse_modifiers(v.get("modifiers"))?;
    let button = match v.get("button").and_then(|x| x.as_str()) {
        None | Some("left") => 0,
        Some("right") => 1,
        Some(other) => return Err(format!("unknown button '{other}' (use left or right)")),
    };
    #[cfg(not(target_os = "macos"))]
    if action == "click" {
        return dom_click(app, label, &v);
    }
    let from = resolve_point(app, label, &v, "selector", "x", "y")?;
    match action {
        "hover" => {
            synth_pointer(app, label, PHASE_MOVE, from.0, from.1, 0, 0, mods)?;
            if locked {
                return ok_result("hovering".into());
            }
            ok_result(format!("hovering at ({:.0}, {:.0})", from.0, from.1))
        }
        "click" => {
            let count = v
                .get("clickCount")
                .and_then(|x| x.as_i64())
                .unwrap_or(1)
                .clamp(1, 3) as i32;
            synth_pointer(app, label, PHASE_MOVE, from.0, from.1, 0, 0, mods)?;
            // clickCount on the Nth press marks it as the Nth click of a
            // multi-click, which is how WebKit detects dblclick.
            for i in 1..=count {
                synth_pointer(app, label, PHASE_DOWN, from.0, from.1, button, i, mods)?;
                std::thread::sleep(Duration::from_millis(40));
                synth_pointer(app, label, PHASE_UP, from.0, from.1, button, i, mods)?;
                if i < count {
                    std::thread::sleep(Duration::from_millis(60));
                }
            }
            if locked {
                return ok_result("clicked".into());
            }
            ok_result(format!(
                "clicked at ({:.0}, {:.0}) with trusted native events",
                from.0, from.1
            ))
        }
        "drag" => {
            let to = resolve_point(app, label, &v, "toSelector", "toX", "toY")?;
            let steps = v.get("steps").and_then(|x| x.as_i64()).unwrap_or(12).clamp(2, 60);
            synth_pointer(app, label, PHASE_MOVE, from.0, from.1, 0, 0, mods)?;
            synth_pointer(app, label, PHASE_DOWN, from.0, from.1, button, 1, mods)?;
            // Spaced dragged events: WebKit's drag recognition needs movement
            // over time, not a single teleporting move.
            std::thread::sleep(Duration::from_millis(60));
            for (x, y) in drag_steps(from, to, steps) {
                synth_pointer(app, label, PHASE_DRAG, x, y, button, 1, mods)?;
                std::thread::sleep(Duration::from_millis(16));
            }
            std::thread::sleep(Duration::from_millis(60));
            synth_pointer(app, label, PHASE_UP, to.0, to.1, button, 1, mods)?;
            ok_result(format!(
                "dragged ({:.0}, {:.0}) -> ({:.0}, {:.0})",
                from.0, from.1, to.0, to.1
            ))
        }
        other => Err(format!("unknown pointer action '{other}' (use click, hover, or drag)")),
    }
}

/// macOS virtual key code + the characters a key produces, for a US-ANSI
/// layout. `implied` carries Shift for keys that need it (uppercase letters,
/// shifted symbols).
struct KeySpec {
    code: u16,
    chars: String,
    unmod: String,
    implied: u64,
}

fn char_key(c: char) -> Option<(u16, char, bool)> {
    // (virtual key code, unshifted character on that key, needs shift)
    const UNSHIFTED: &[(char, u16)] = &[
        ('a', 0), ('s', 1), ('d', 2), ('f', 3), ('h', 4), ('g', 5), ('z', 6), ('x', 7),
        ('c', 8), ('v', 9), ('b', 11), ('q', 12), ('w', 13), ('e', 14), ('r', 15), ('y', 16),
        ('t', 17), ('1', 18), ('2', 19), ('3', 20), ('4', 21), ('6', 22), ('5', 23), ('=', 24),
        ('9', 25), ('7', 26), ('-', 27), ('8', 28), ('0', 29), (']', 30), ('o', 31), ('u', 32),
        ('[', 33), ('i', 34), ('p', 35), ('l', 37), ('j', 38), ('\'', 39), ('k', 40), (';', 41),
        ('\\', 42), (',', 43), ('/', 44), ('n', 45), ('m', 46), ('.', 47), ('`', 50),
    ];
    const SHIFTED: &[(char, char)] = &[
        ('!', '1'), ('@', '2'), ('#', '3'), ('$', '4'), ('%', '5'), ('^', '6'), ('&', '7'),
        ('*', '8'), ('(', '9'), (')', '0'), ('_', '-'), ('+', '='), ('{', '['), ('}', ']'),
        ('|', '\\'), (':', ';'), ('"', '\''), ('<', ','), ('>', '.'), ('?', '/'), ('~', '`'),
    ];
    let lookup = |base: char| UNSHIFTED.iter().find(|(k, _)| *k == base).map(|(_, code)| *code);
    if c.is_ascii_uppercase() {
        let base = c.to_ascii_lowercase();
        return lookup(base).map(|code| (code, base, true));
    }
    if let Some((_, base)) = SHIFTED.iter().find(|(s, _)| *s == c) {
        return lookup(*base).map(|code| (code, *base, true));
    }
    lookup(c).map(|code| (code, c, false))
}

fn key_spec(key: &str) -> Result<KeySpec, String> {
    let named: Option<(u16, char)> = match key.to_ascii_lowercase().as_str() {
        "enter" | "return" => Some((36, '\r')),
        "tab" => Some((48, '\t')),
        "escape" | "esc" => Some((53, '\u{1b}')),
        "space" => Some((49, ' ')),
        "backspace" => Some((51, '\u{7f}')),
        "delete" | "forwarddelete" => Some((117, '\u{f728}')),
        "arrowup" | "up" => Some((126, '\u{f700}')),
        "arrowdown" | "down" => Some((125, '\u{f701}')),
        "arrowleft" | "left" => Some((123, '\u{f702}')),
        "arrowright" | "right" => Some((124, '\u{f703}')),
        "home" => Some((115, '\u{f729}')),
        "end" => Some((119, '\u{f72b}')),
        "pageup" => Some((116, '\u{f72c}')),
        "pagedown" => Some((121, '\u{f72d}')),
        "f1" => Some((122, '\u{f704}')),
        "f2" => Some((120, '\u{f705}')),
        "f3" => Some((99, '\u{f706}')),
        "f4" => Some((118, '\u{f707}')),
        "f5" => Some((96, '\u{f708}')),
        "f6" => Some((97, '\u{f709}')),
        "f7" => Some((98, '\u{f70a}')),
        "f8" => Some((100, '\u{f70b}')),
        "f9" => Some((101, '\u{f70c}')),
        "f10" => Some((109, '\u{f70d}')),
        "f11" => Some((103, '\u{f70e}')),
        "f12" => Some((111, '\u{f70f}')),
        _ => None,
    };
    if let Some((code, c)) = named {
        let s = c.to_string();
        return Ok(KeySpec { code, chars: s.clone(), unmod: s, implied: 0 });
    }
    let mut it = key.chars();
    match (it.next(), it.next()) {
        (Some(c), None) => {
            let (code, base, shifted) = char_key(c)
                .ok_or_else(|| format!("key '{key}' is not on the US layout; use a named key or a single character"))?;
            Ok(KeySpec {
                code,
                chars: c.to_string(),
                unmod: base.to_string(),
                implied: if shifted { FLAG_SHIFT } else { 0 },
            })
        }
        _ => Err(format!(
            "unknown key '{key}': use a single character or a named key \
             (Enter, Tab, Escape, Space, Backspace, Delete, ArrowUp/Down/Left/Right, \
             Home, End, PageUp, PageDown, F1-F12)"
        )),
    }
}

/// POST /key and /app/key: {key, modifiers?} — one trusted key press
/// (keyDown + keyUp) into the page, e.g. Escape, ArrowLeft, Delete, or a
/// shortcut like {key: "a", modifiers: ["Meta"]}.
pub(crate) fn key_action(app: &AppHandle, label: &str, body: &str) -> Result<String, String> {
    let locked = ready(app, label)?;
    let v: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    let key = v.get("key").and_then(|x| x.as_str()).ok_or("missing 'key'")?;
    if locked {
        locked_ok(&v)?;
    }
    let mods = parse_modifiers(v.get("modifiers"))?;
    let spec = key_spec(key)?;
    let flags = mods | spec.implied;
    synth_key(app, label, spec.code, &spec.chars, &spec.unmod, flags, true)?;
    synth_key(app, label, spec.code, &spec.chars, &spec.unmod, flags, false)?;
    ok_result(format!("pressed {key}"))
}

const UPLOAD_MAX_BYTES: usize = 16 * 1024 * 1024;

fn mime_for(path: &Path) -> &'static str {
    match path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
        .as_str()
    {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "svg" => "image/svg+xml",
        "pdf" => "application/pdf",
        "txt" | "md" | "log" => "text/plain",
        "csv" => "text/csv",
        "json" => "application/json",
        "html" => "text/html",
        "zip" => "application/zip",
        "mp4" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "mp3" => "audio/mpeg",
        "wav" => "audio/wav",
        _ => "application/octet-stream",
    }
}

/// POST /upload and /app/upload: {selector, path} — read the file here,
/// materialize it in-page as a real File, and either assign it to a file input
/// or synthesize a drop on a dropzone. No trust gate applies to `.files`
/// assignment, so this is pure JS and works on every platform.
pub(crate) fn upload_action(app: &AppHandle, label: &str, body: &str) -> Result<String, String> {
    use base64::Engine as _;
    if ready(app, label)? {
        return Err(crate::vault::locked_refusal("uploading is blocked"));
    }
    let v: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    let selector = v.get("selector").and_then(|x| x.as_str()).ok_or("missing 'selector'")?;
    let path_str = v.get("path").and_then(|x| x.as_str()).ok_or("missing 'path'")?;
    let path = Path::new(path_str);
    // Even's own folder is not the agent's: the tool makes the path absolute.
    if !path.is_absolute() {
        return Err(format!("'path' must be absolute, got {path_str}"));
    }
    let bytes = std::fs::read(path).map_err(|e| format!("cannot read {path_str}: {e}"))?;
    if bytes.len() > UPLOAD_MAX_BYTES {
        return Err(format!(
            "file is {} bytes; uploads are capped at {} MB",
            bytes.len(),
            UPLOAD_MAX_BYTES / (1024 * 1024)
        ));
    }
    let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("upload.bin");
    let sel_js = serde_json::to_string(selector).map_err(|e| e.to_string())?;
    let name_js = serde_json::to_string(name).map_err(|e| e.to_string())?;
    let mime = mime_for(path);
    let js = format!(
        "(function(){{var el=document.querySelector({sel_js});if(!el)return 'no element matches selector';\
         var bin=atob('{b64}');var arr=new Uint8Array(bin.length);\
         for(var i=0;i<bin.length;i++)arr[i]=bin.charCodeAt(i);\
         var file=new File([arr],{name_js},{{type:'{mime}'}});\
         var dt=new DataTransfer();dt.items.add(file);\
         if(el instanceof HTMLInputElement&&el.type==='file'){{\
           el.files=dt.files;\
           el.dispatchEvent(new Event('input',{{bubbles:true}}));\
           el.dispatchEvent(new Event('change',{{bubbles:true}}));\
           return 'attached '+file.name+' ('+file.size+' bytes) to the file input';}}\
         var r=el.getBoundingClientRect();\
         var opts={{bubbles:true,cancelable:true,clientX:r.left+r.width/2,clientY:r.top+r.height/2}};\
         ['dragenter','dragover','drop'].forEach(function(t){{\
           var ev=new DragEvent(t,opts);\
           if(!ev.dataTransfer)Object.defineProperty(ev,'dataTransfer',{{value:dt}});\
           el.dispatchEvent(ev);}});\
         return 'dropped '+file.name+' ('+file.size+' bytes) on the element';}})()"
    );
    let out = crate::bridge::eval_json(app, label, &js)?;
    let msg = out.as_str().unwrap_or("done").to_string();
    if msg == "no element matches selector" {
        return Err(format!("no element matches selector {selector:?}"));
    }
    ok_result(msg)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn modifiers_parse_and_reject() {
        let v = json!(["Meta", "shift"]);
        assert_eq!(parse_modifiers(Some(&v)).unwrap(), FLAG_COMMAND | FLAG_SHIFT);
        assert_eq!(parse_modifiers(None).unwrap(), 0);
        assert!(parse_modifiers(Some(&json!(["Hyper"]))).is_err());
    }

    #[test]
    fn key_specs_cover_named_chars_and_shifted() {
        let enter = key_spec("Enter").unwrap();
        assert_eq!((enter.code, enter.chars.as_str()), (36, "\r"));
        let del = key_spec("Delete").unwrap();
        assert_eq!(del.code, 117);
        let a = key_spec("a").unwrap();
        assert_eq!((a.code, a.implied), (0, 0));
        let upper = key_spec("A").unwrap();
        assert_eq!((upper.code, upper.implied), (0, FLAG_SHIFT));
        assert_eq!(upper.chars, "A");
        assert_eq!(upper.unmod, "a");
        let q = key_spec("?").unwrap();
        assert_eq!((q.code, q.implied), (44, FLAG_SHIFT));
        assert!(key_spec("NoSuchKey").is_err());
        assert!(key_spec("é").is_err());
    }

    #[test]
    fn drag_steps_end_at_target() {
        let pts = drag_steps((0.0, 0.0), (100.0, 50.0), 4);
        assert_eq!(pts.len(), 4);
        assert_eq!(pts[3], (100.0, 50.0));
        assert_eq!(pts[1], (50.0, 25.0));
    }

    #[test]
    fn mime_guess_falls_back() {
        assert_eq!(mime_for(Path::new("a.png")), "image/png");
        assert_eq!(mime_for(Path::new("a.unknown")), "application/octet-stream");
    }

    /// Finding 5: the selector oracle. Each of these could read a field.
    #[test]
    fn a_locked_tab_takes_only_names_as_selectors() {
        for ok in [
            "#pay", ".btn-primary", "button", "form button.primary", "form > button", "input[name=cardnumber]",
            "input[name=\"email\"]", "button[type='submit']", "#checkout .row > button.pay",
        ] {
            assert!(plain_selector(ok), "{ok}");
        }
        for bad in [
            "input[value^=\"4\"]", "input[name=cardnumber][value^=\"42\"]", "[value=\"4242\"]", "input[value]", "input:valid",
            "input:placeholder-shown", "form:has(input[value^='4'])", "input[name^=c]", "input[aria-label='4']",
            "#\\34 242", "a, input", "input + span", "input ~ b", "*", "", "[style*=a]", "#v4242", "input[name='4242']",
            "input[name=a i]", "a/**/b", "input[data-value=x]",
        ] {
            assert!(!plain_selector(bad), "{bad}");
        }
    }

    #[test]
    fn a_locked_tab_refuses_drags_shortcuts_and_right_clicks() {
        for bad in [
            json!({"action":"drag","selector":"#a","toSelector":"#b"}),
            json!({"action":"click","x":1,"y":1,"button":"right"}),
            json!({"key":"c","modifiers":["Meta"]}),
            json!({"key":"a","modifiers":["Control"]}),
            json!({"selector":"input[value^='4']","text":"x"}),
            json!({"selector":["#a"]}),
        ] {
            assert!(locked_ok(&bad).is_err(), "{bad}");
        }
        for ok in [
            json!({"action":"click","x":1,"y":1}),
            json!({"action":"click","selector":"#pay"}),
            json!({"key":"Enter"}),
            json!({"key":"A","modifiers":["Shift"]}),
        ] {
            assert!(locked_ok(&ok).is_ok(), "{ok}");
        }
    }

    /// Every input route asks both questions first: is this Even's own page,
    /// and is the tab locked?
    #[test]
    fn every_input_route_checks_the_page_first() {
        let src = include_str!("input.rs");
        for f in ["type_action", "pointer_action", "key_action", "upload_action"] {
            let at = src.find(&format!("pub(crate) fn {f}(")).unwrap();
            let body = &src[at..at + src[at..].find("\n}\n").unwrap()];
            assert!(body.contains("ready(app, label)?"), "{f}");
            assert!(body.contains("locked_ok(&v)?") || body.contains("uploading is blocked"), "{f}");
        }
    }
}
