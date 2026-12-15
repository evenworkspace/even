//! Linux: WebKitGTK 2.40 or newer.
//!
//! The script goes into every frame in a script world of Even's own
//! ("EvenVault"), as on macOS. WebKitGTK can call into the page itself, but
//! not into the frames inside it, and it does not say which frame a message is
//! from. So in those frames the script asks for work through a message
//! handler that exists in its world only, and the reply to that message is the
//! job. The page can neither see the handler nor the messages. Each frame's
//! origin is what the isolated script reads (`self.origin`), where macOS and
//! Windows have the browser's own word for it.
//!
//! The functions 2.40 added are looked up when Even runs, so an older system
//! still starts Even and gets a clear message instead.

use super::*;
use gtk::glib::{self, ffi as gffi, gobject_ffi, translate::*, ToVariant};
use gtk::prelude::*;
use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::sync::mpsc::{self, Sender};
use std::sync::OnceLock;
use tauri::Manager;
use webkit2gtk::{UserContentInjectedFrames, UserContentManagerExt, UserScript, UserScriptInjectionTime, WebViewExt};

const WORLD: &str = "EvenVault";
const MAX_FRAMES: usize = 200;

type Ptr = *mut c_void;

/// The functions of WebKitGTK 2.40 and JavaScriptCore this needs.
struct Api {
    register: unsafe extern "C" fn(Ptr, *const c_char, *const c_char) -> c_int,
    reply_ref: unsafe extern "C" fn(Ptr) -> Ptr,
    reply_unref: unsafe extern "C" fn(Ptr),
    reply_value: unsafe extern "C" fn(Ptr, Ptr),
    call: unsafe extern "C" fn(Ptr, *const c_char, isize, *mut gffi::GVariant, *const c_char, *const c_char, Ptr, gtk::gio::ffi::GAsyncReadyCallback, Ptr),
    call_finish: unsafe extern "C" fn(Ptr, *mut gtk::gio::ffi::GAsyncResult, *mut *mut gffi::GError) -> Ptr,
    js_context: unsafe extern "C" fn(Ptr) -> Ptr,
    js_string: unsafe extern "C" fn(Ptr, *const c_char) -> Ptr,
    js_to_string: unsafe extern "C" fn(Ptr) -> *mut c_char,
}

fn api() -> Result<&'static Api, String> {
    static A: OnceLock<Option<Api>> = OnceLock::new();
    A.get_or_init(|| unsafe {
        macro_rules! sym {
            ($n:literal) => {{
                let p = libc::dlsym(libc::RTLD_DEFAULT, concat!($n, "\0").as_ptr() as *const c_char);
                if p.is_null() {
                    return None;
                }
                std::mem::transmute(p)
            }};
        }
        Some(Api {
            register: sym!("webkit_user_content_manager_register_script_message_handler_with_reply"),
            reply_ref: sym!("webkit_script_message_reply_ref"),
            reply_unref: sym!("webkit_script_message_reply_unref"),
            reply_value: sym!("webkit_script_message_reply_return_value"),
            call: sym!("webkit_web_view_call_async_javascript_function"),
            call_finish: sym!("webkit_web_view_call_async_javascript_function_finish"),
            js_context: sym!("jsc_value_get_context"),
            js_string: sym!("jsc_value_new_string"),
            js_to_string: sym!("jsc_value_to_string"),
        })
    })
    .as_ref()
    .ok_or_else(|| {
        let (a, b) = unsafe { (webkit2gtk::ffi::webkit_get_major_version(), webkit2gtk::ffi::webkit_get_minor_version()) };
        too_old(a, b)
    })
}

fn too_old(major: u32, minor: u32) -> String {
    format!(
        "Even cannot fill pages here: this computer has WebKitGTK {major}.{minor}, and filling needs 2.40 or newer. \
         Update the system's webkit2gtk-4.1 package and restart Even. The vault still stores items and uses API keys"
    )
}

pub fn ready() -> Result<(), String> {
    api().map(|_| ())
}

struct Job {
    id: u64,
    json: zeroize::Zeroizing<String>,
    tx: Sender<Result<String, String>>,
}

/// A frame inside a page. `waiting` is its open question, and the JavaScript
/// value it came with (its context makes the answer).
struct Doc {
    origin: String,
    seen: u64,
    waiting: Option<(Ptr, glib::Object)>,
    queue: VecDeque<Job>,
    running: Option<(u64, Sender<Result<String, String>>)>,
}

impl Doc {
    /// Hand the next job to the frame, if it is asking and there is one.
    fn serve(&mut self, api: &Api) {
        if self.waiting.is_none() || self.queue.is_empty() {
            return;
        }
        let (Some((reply, value)), Some(job)) = (self.waiting.take(), self.queue.pop_front()) else { return };
        unsafe {
            if let Ok(s) = CString::new(job.json.as_bytes()) {
                let js = (api.js_string)((api.js_context)(value.as_ptr() as Ptr), s.as_ptr());
                (api.reply_value)(reply, js);
                gobject_ffi::g_object_unref(js as *mut _);
                let mut bytes = s.into_bytes_with_nul();
                zeroize::Zeroize::zeroize(&mut bytes);
            }
            (api.reply_unref)(reply);
        }
        self.running = Some((job.id, job.tx));
    }
}

impl Drop for Doc {
    fn drop(&mut self) {
        if let (Some((reply, _)), Ok(api)) = (self.waiting.take(), api()) {
            unsafe { (api.reply_unref)(reply) };
        }
        for j in self.queue.drain(..) {
            let _ = j.tx.send(Err("frame gone".into()));
        }
        if let Some((_, tx)) = self.running.take() {
            let _ = tx.send(Err("frame unavailable".into()));
        }
    }
}

thread_local! {
    /// Main thread only, by web view. Gone when the web view is.
    static VIEWS: RefCell<HashMap<usize, HashMap<String, Doc>>> = RefCell::new(HashMap::new());
}

fn count() -> u64 {
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

unsafe fn text_of(api: &Api, value: Ptr) -> String {
    let p = (api.js_to_string)(value);
    if p.is_null() {
        return String::new();
    }
    let s = CStr::from_ptr(p).to_string_lossy().into_owned();
    gffi::g_free(p as *mut _);
    s
}

/// A frame's script asks for work, hands in an answer, or leaves.
unsafe extern "C" fn on_message(_manager: Ptr, value: Ptr, reply: Ptr, view: Ptr) -> gffi::gboolean {
    let Ok(api) = api() else { return 0 };
    let m: Value = serde_json::from_str(&text_of(api, value)).unwrap_or(Value::Null);
    let doc = m["doc"].as_str().filter(|d| d.len() == 24).unwrap_or("").to_string();
    if doc.is_empty() {
        return 0;
    }
    VIEWS.with(|v| {
        let mut v = v.borrow_mut();
        let Some(docs) = v.get_mut(&(view as usize)) else { return 0 };
        match m["op"].as_str() {
            Some("wait") => {
                if docs.len() >= MAX_FRAMES && !docs.contains_key(&doc) {
                    if let Some(old) = docs.iter().min_by_key(|(_, d)| d.seen).map(|(k, _)| k.clone()) {
                        docs.remove(&old);
                    }
                }
                let d = docs.entry(doc).or_insert_with(|| Doc { origin: String::new(), seen: count(), waiting: None, queue: VecDeque::new(), running: None });
                d.origin = m["origin"].as_str().unwrap_or("null").to_string();
                if let Some((old, _)) = d.waiting.take() {
                    (api.reply_unref)(old);
                }
                if let Some((_, tx)) = d.running.take() {
                    let _ = tx.send(Err("frame unavailable".into()));
                }
                let keep: glib::Object = from_glib_none(value as *mut gobject_ffi::GObject);
                d.waiting = Some(((api.reply_ref)(reply), keep));
                d.serve(api);
            }
            Some("answer") => {
                if let Some(d) = docs.get_mut(&doc) {
                    if d.running.as_ref().is_some_and(|(id, _)| Some(*id) == m["id"].as_u64()) {
                        if let Some((_, tx)) = d.running.take() {
                            let _ = tx.send(m["value"].as_str().map(String::from).ok_or_else(|| "frame unavailable".to_string()));
                        }
                    }
                }
                (api.reply_value)(reply, value);
            }
            Some("bye") => {
                docs.remove(&doc);
                (api.reply_value)(reply, value);
            }
            _ => return 0,
        }
        1
    })
}

pub fn install<R: tauri::Runtime>(webview: &tauri::Webview<R>) {
    let Ok(api) = api() else { return };
    let _ = webview.with_webview(move |pw| unsafe {
        let wv = pw.inner();
        let Some(ucm) = wv.user_content_manager() else { return };
        let key = wv.as_ptr() as usize;
        if VIEWS.with(|v| v.borrow().contains_key(&key)) {
            return;
        }
        let (name, world) = (c"evenVault", CString::new(WORLD).unwrap());
        let ucm_ptr = ucm.as_ptr() as Ptr;
        if (api.register)(ucm_ptr, name.as_ptr(), world.as_ptr()) == 0 {
            eprintln!("[even] vault: could not install in this tab");
            return;
        }
        gobject_ffi::g_signal_connect_data(
            ucm_ptr as *mut _,
            c"script-message-with-reply-received::evenVault".as_ptr(),
            Some(std::mem::transmute::<unsafe extern "C" fn(Ptr, Ptr, Ptr, Ptr) -> gffi::gboolean, unsafe extern "C" fn()>(on_message)),
            key as Ptr,
            None,
            0,
        );
        let js = WORLD_JS.replacen("var PULL = false;", "var PULL = true;", 1);
        ucm.add_script(&UserScript::for_world(&js, UserContentInjectedFrames::AllFrames, UserScriptInjectionTime::Start, WORLD, &[], &[]));
        VIEWS.with(|v| v.borrow_mut().insert(key, HashMap::new()));
        wv.connect_destroy(move |_| {
            let gone = VIEWS.with(|v| v.borrow_mut().remove(&key));
            drop(gone);
        });
    });
}

pub fn frames(app: &AppHandle, label: &str) -> Result<Vec<RawFrame>, String> {
    api()?;
    let wv = app.get_webview(label).ok_or("that browser tab is not open")?;
    let (tx, rx) = mpsc::channel();
    wv.with_webview(move |pw| {
        let key = pw.inner().as_ptr() as usize;
        let list = VIEWS.with(|v| {
            v.borrow().get(&key).map(|docs| docs.iter().map(|(doc, d)| RawFrame { doc: doc.clone(), origin: d.origin.clone(), main: false }).collect::<Vec<_>>())
        });
        let _ = tx.send(list);
    })
    .map_err(|e| e.to_string())?;
    rx.recv_timeout(CALL_WAIT).map_err(|_| NO_ANSWER.to_string())?.ok_or_else(|| NOT_THERE.to_string())
}

unsafe extern "C" fn called(view: *mut gobject_ffi::GObject, res: *mut gtk::gio::ffi::GAsyncResult, data: Ptr) {
    let tx = Box::from_raw(data as *mut Sender<Result<String, String>>);
    let Ok(api) = api() else { return };
    let mut err: *mut gffi::GError = std::ptr::null_mut();
    let value = (api.call_finish)(view as Ptr, res, &mut err);
    let _ = tx.send(if value.is_null() {
        if !err.is_null() {
            gffi::g_error_free(err);
        }
        Err("frame unavailable".into())
    } else {
        let s = text_of(api, value);
        gobject_ffi::g_object_unref(value as *mut _);
        Ok(s)
    });
}

pub fn call(app: &AppHandle, label: &str, target: Target, op: &str, args: &Value, wait: Duration) -> Result<String, String> {
    let api = api()?;
    let wv = app.get_webview(label).ok_or("that browser tab is not open")?;
    let (tx, rx) = mpsc::channel::<Result<String, String>>();
    let id = count();
    let doc = match target { Target::Main => None, Target::Doc(d) => Some(d.to_string()) };
    let until = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis()).unwrap_or(0) as u64 + wait.as_millis() as u64;
    let job = zeroize::Zeroizing::new(json!({ "id": id, "op": op, "args": args, "until": until }).to_string());
    let (op, args, doc2) = (op.to_string(), zeroize::Zeroizing::new(args.to_string()), doc.clone());
    wv.with_webview(move |pw| unsafe {
        let view = pw.inner();
        let key = view.as_ptr() as usize;
        // A frame inside the page: its script picks the job up.
        let mut tx = Some(tx);
        VIEWS.with(|v| {
            if let Some(d) = doc.and_then(|d| v.borrow_mut().get_mut(&key).and_then(|docs| docs.get_mut(&d).map(|d| d as *mut Doc))) {
                let d = &mut *d;
                if let Some(tx) = tx.take() {
                    d.queue.push_back(Job { id, json: job, tx });
                    d.serve(api);
                }
            }
        });
        // The page itself. The script checks that it is the document meant.
        let Some(tx) = tx else { return };
        let vars = HashMap::from([("op".to_string(), op.to_variant()), ("args".to_string(), args.as_str().to_variant())]).to_variant();
        let body = c"return await __evenVaultApi.run(op, JSON.parse(args));";
        let world = CString::new(WORLD).unwrap();
        (api.call)(
            key as Ptr,
            body.as_ptr(),
            -1,
            vars.to_glib_none().0,
            world.as_ptr(),
            std::ptr::null(),
            std::ptr::null_mut(),
            Some(called),
            Box::into_raw(Box::new(tx)) as Ptr,
        );
    })
    .map_err(|e| e.to_string())?;
    if let Ok(r) = rx.recv_timeout(wait) {
        return r;
    }
    // Take the job back if the frame never fetched it.
    let Some(doc) = doc2 else { return Err(NO_ANSWER.into()) };
    let (tx, rx) = mpsc::channel();
    let _ = wv.with_webview(move |pw| {
        let key = pw.inner().as_ptr() as usize;
        let back = VIEWS.with(|v| {
            let mut v = v.borrow_mut();
            let Some(docs) = v.get_mut(&key) else { return true };
            let Some(d) = docs.get_mut(&doc) else { return true };
            let before = d.queue.len();
            d.queue.retain(|j| j.id != id);
            let back = d.queue.len() < before;
            if back {
                docs.remove(&doc);
            }
            back
        });
        let _ = tx.send(back);
    });
    Err(if rx.recv_timeout(Duration::from_secs(5)) == Ok(true) { "frame gone" } else { NO_ANSWER }.into())
}

fn holds_web_view(w: &gtk::Widget) -> bool {
    if w.is::<webkit2gtk::WebView>() {
        return true;
    }
    w.downcast_ref::<gtk::Container>().is_some_and(|c| c.children().iter().any(holds_web_view))
}

/// Pop-ups are windows of their own here. Any other window with a web page in
/// it might be one.
pub fn if_no_popups<R: tauri::Runtime>(webview: &tauri::Webview<R>, then: impl FnOnce() + Send + 'static) {
    let _ = webview.with_webview(move |pw| {
        let own = pw.inner().toplevel();
        let other = gtk::Window::list_toplevels().into_iter().any(|w| Some(&w) != own.as_ref() && holds_web_view(&w));
        if !other {
            then();
        }
    });
}

pub use super::qr::decode as decode_qr;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_old_webkitgtk_gets_a_clear_message() {
        let m = too_old(2, 38);
        assert!(m.contains("WebKitGTK 2.38") && m.contains("2.40 or newer") && m.contains("Update"), "{m}");
    }

    #[test]
    fn frames_ask_for_work_on_linux_only() {
        assert!(WORLD_JS.contains("var PULL = false;"));
        assert_eq!(WORLD_JS.matches("var PULL").count(), 1);
    }
}
