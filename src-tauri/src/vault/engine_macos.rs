//! macOS: the native half is vault.m. Frames report themselves from Even's
//! isolated content world, and WebKit says which origin each report is from.

use super::*;
use std::ffi::{c_char, c_void, CStr, CString};
use tauri::Manager;

extern "C" {
    fn even_vault_install(webview: *mut c_void, js: *const c_char);
    fn even_vault_frames(webview: *mut c_void, ctx: *mut c_void);
    fn even_vault_popups(webview: *mut c_void) -> i32;
    fn even_vault_call(webview: *mut c_void, doc: *const c_char, body: *const c_char, args: *const c_char, ctx: *mut c_void);
    fn even_vault_qr(bytes: *const u8, len: usize) -> *mut c_char;
    fn even_vault_free(p: *mut c_char);
}

/// vault.m replies here exactly once per request.
#[no_mangle]
pub extern "C" fn even_vault_reply(ctx: *mut c_void, json: *const c_char) {
    if ctx.is_null() {
        return;
    }
    let tx = unsafe { Box::from_raw(ctx as *mut std::sync::mpsc::Sender<String>) };
    let s = if json.is_null() { String::new() } else { unsafe { CStr::from_ptr(json) }.to_string_lossy().into_owned() };
    let _ = tx.send(s);
}

pub fn ready() -> Result<(), String> {
    Ok(())
}

pub fn install<R: tauri::Runtime>(webview: &tauri::Webview<R>) {
    let _ = webview.with_webview(|pw| {
        if let Ok(js) = CString::new(WORLD_JS) {
            unsafe { even_vault_install(pw.inner(), js.as_ptr()) }
        }
    });
}

fn request(app: &AppHandle, label: &str, wait: Duration, f: impl FnOnce(*mut c_void, *mut c_void) + Send + 'static) -> Result<Value, String> {
    let wv = app.get_webview(label).ok_or("that browser tab is not open")?;
    let (tx, rx) = std::sync::mpsc::channel::<String>();
    let ctx = Box::into_raw(Box::new(tx)) as usize;
    wv.with_webview(move |pw| f(pw.inner(), ctx as *mut c_void)).map_err(|e| e.to_string())?;
    let raw = rx.recv_timeout(wait).map_err(|_| NO_ANSWER.to_string())?;
    serde_json::from_str(&raw).map_err(|_| "bad reply from the page".to_string())
}

pub fn frames(app: &AppHandle, label: &str) -> Result<Vec<RawFrame>, String> {
    let v = request(app, label, CALL_WAIT, |wv, ctx| unsafe { even_vault_frames(wv, ctx) })?;
    if v["ok"] != json!(true) {
        return Err(NOT_THERE.into());
    }
    Ok(v["frames"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|f| RawFrame {
                    doc: f["doc"].as_str().unwrap_or("").to_string(),
                    origin: f["origin"].as_str().unwrap_or("null").to_string(),
                    main: f["main"].as_bool().unwrap_or(false),
                })
                .collect()
        })
        .unwrap_or_default())
}

pub fn call(app: &AppHandle, label: &str, target: Target, op: &str, args: &Value, wait: Duration) -> Result<String, String> {
    let doc_c = CString::new(match target { Target::Main => "", Target::Doc(d) => d }).map_err(|_| "bad frame id")?;
    let body_c = CString::new(format!("return await __evenVaultApi.run({}, a);", json!(op))).map_err(|_| "bad call")?;
    // The args can hold a card number: keep the C copy in a zeroizing buffer.
    let args_s = zeroize::Zeroizing::new(args.to_string());
    let args_c = CString::new(args_s.as_bytes()).map_err(|_| "bad args")?;
    let holder = std::sync::Arc::new(std::sync::Mutex::new(Some(args_c)));
    let h2 = holder.clone();
    let v = request(app, label, wait, move |wv, ctx| {
        let guard = h2.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(a) = guard.as_ref() {
            unsafe { even_vault_call(wv, doc_c.as_ptr(), body_c.as_ptr(), a.as_ptr(), ctx) }
        }
    });
    // Wipe the C copy of the arguments.
    if let Some(c) = holder.lock().unwrap_or_else(|e| e.into_inner()).take() {
        let mut bytes = c.into_bytes_with_nul();
        zeroize::Zeroize::zeroize(&mut bytes);
    }
    let v = v?;
    if v["ok"] != json!(true) {
        return Err(v["error"].as_str().unwrap_or("frame unavailable").to_string());
    }
    Ok(v["value"].as_str().unwrap_or("null").to_string())
}

pub fn if_no_popups<R: tauri::Runtime>(webview: &tauri::Webview<R>, then: impl FnOnce() + Send + 'static) {
    let _ = webview.with_webview(move |pw| {
        if unsafe { even_vault_popups(pw.inner()) } == 0 {
            then();
        }
    });
}

pub fn decode_qr(bytes: &[u8]) -> Option<zeroize::Zeroizing<String>> {
    unsafe {
        let p = even_vault_qr(bytes.as_ptr(), bytes.len());
        if p.is_null() {
            return None;
        }
        let s = zeroize::Zeroizing::new(CStr::from_ptr(p).to_string_lossy().into_owned());
        even_vault_free(p);
        Some(s)
    }
}
