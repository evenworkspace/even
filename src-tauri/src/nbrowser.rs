// Native in-app browser. Each tab is a real WKWebView embedded as a child of
// the main window via Tauri's unstable multi-webview API. The OS renders it
// directly (no screencast), so it is light and feels native. We position /
// show / hide the child webviews to track the browser pane in the UI.

use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tauri::{
    webview::{Color, NewWindowResponse, PageLoadEvent, WebviewBuilder},
    AppHandle, Emitter, Manager, PhysicalPosition, PhysicalSize, WebviewUrl,
};

// --- WebContent-process death recovery (macOS) -------------------------------
// When macOS terminates a webview's WebContent process (memory pressure sweeps
// hidden tabs first; a page can also crash its own process), the WKWebView goes
// permanently blank white — WebKit never respawns the process until something
// reloads the view. `web_process_died` (registered app-wide in lib.rs) revives
// the visible webview immediately; a hidden tab is only marked dead and revived
// on its next show/raise, so a pressure sweep of N background tabs doesn't
// re-inflate them all at once — that memory is exactly what the OS reclaimed.

/// Labels whose content process died while hidden; reloaded on next show/raise.
static DEAD: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
/// Last auto-revive per label: at most one reload per 10s, so a page that kills
/// its process on every load (e.g. OOMs instantly) can't spin in a reload loop.
static REVIVED: Mutex<BTreeMap<String, Instant>> = Mutex::new(BTreeMap::new());

// --- First-commit tracking (for the bridge eval path) ------------------------
// wry queues ALL eval JS until a webview's FIRST navigation commits, and the
// queued path silently drops the eval callback (wry 0.55 wkwebview/mod.rs). So
// an eval into a tab whose page never committed (site unreachable, bad URL)
// (a) never returns and (b) leaves the JS queued, to be replayed later against
// whatever page EVENTUALLY loads in that webview. The bridge checks
// `is_uncommitted` before dispatching so agent evals fail fast with an honest
// error instead of queueing against a stale target. Tracked only for webviews
// we create (tabs + apps); "main" and wry-internal popups are never tracked.

/// Labels created with commit tracking (tabs via nbrowser_new, apps via napp).
static TRACKED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
/// Tracked labels whose first navigation has committed (pending queue flushed).
static COMMITTED: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// Register a freshly created webview for first-commit tracking.
pub(crate) fn track_created(label: &str) {
    TRACKED.lock().unwrap_or_else(|e| e.into_inner()).insert(label.to_string());
    COMMITTED.lock().unwrap_or_else(|e| e.into_inner()).remove(label);
    DEAD.lock().unwrap_or_else(|e| e.into_inner()).remove(label);
}

/// Record that a webview's first navigation committed (wry's queue is flushed;
/// evals now dispatch natively). Idempotent.
pub(crate) fn mark_committed(label: &str) {
    COMMITTED.lock().unwrap_or_else(|e| e.into_inner()).insert(label.to_string());
}

/// Drop all per-label bookkeeping when a webview closes.
pub(crate) fn untrack(label: &str) {
    TRACKED.lock().unwrap_or_else(|e| e.into_inner()).remove(label);
    COMMITTED.lock().unwrap_or_else(|e| e.into_inner()).remove(label);
    DEAD.lock().unwrap_or_else(|e| e.into_inner()).remove(label);
    REVIVED.lock().unwrap_or_else(|e| e.into_inner()).remove(label);
    crate::tor::forget(label);
    #[cfg(target_os = "macos")]
    navfail::unregister(label);
}

// --- Real load-failure reporting (macOS) --------------------------------------
// wry's on_navigation (decidePolicyForNavigationAction) fires for EVERY
// navigation action, subframes included, and wry surfaces no failure callback
// at all. The frontend used to infer failures with a watchdog armed on each
// nav event — an iframe navigating (ad rotation, auth-token refresh) armed a
// watchdog that could never be satisfied, flashing the "This site can't be
// reached" page over a perfectly healthy tab until the next info poll cleared
// it. The navigation-delegate proxy in cookie_ports.m now forwards WKWebView's
// didFail(Provisional)Navigation — main-frame only by contract — into
// `even_nav_failed` below, giving the UI the true failure signal instead.
#[cfg(target_os = "macos")]
pub(crate) mod navfail {
    use std::collections::BTreeMap;
    use std::sync::{Mutex, OnceLock};
    use tauri::{AppHandle, Emitter, Manager};

    static APP: OnceLock<AppHandle> = OnceLock::new();
    /// WKWebView pointer -> label, for the C callbacks (which only have the
    /// webview). Browser tabs and app webviews register (apps for the
    /// mouse-entered hook); the main webview never does, so its events are
    /// ignored. Load-failed events for app labels don't match any tab id on
    /// the frontend and fall through harmlessly.
    static PTRS: Mutex<BTreeMap<usize, String>> = Mutex::new(BTreeMap::new());

    pub(crate) fn register(webview: &tauri::Webview) {
        let _ = APP.set(webview.app_handle().clone());
        let label = webview.label().to_string();
        let _ = webview.with_webview(move |pw| {
            let ptr = pw.inner() as usize;
            PTRS.lock().unwrap_or_else(|e| e.into_inner()).insert(ptr, label);
        });
    }

    pub(crate) fn unregister(label: &str) {
        PTRS.lock().unwrap_or_else(|e| e.into_inner()).retain(|_, l| l != label);
    }

    /// The mouse-entry hook (mouse_track.m) fires when the cursor crosses into
    /// a native webview — the moment the DOM stops receiving pointer events.
    /// The frontend uses it to clear pointer-derived UI state (the pane-divider
    /// hover highlight) that would otherwise stick until the cursor came back.
    /// # Safety
    /// `webview` is the WKWebView pointer this module registered.
    #[no_mangle]
    pub extern "C" fn even_webview_mouse_entered(webview: *const std::ffi::c_void) {
        let label = {
            let ptrs = PTRS.lock().unwrap_or_else(|e| e.into_inner());
            match ptrs.get(&(webview as usize)) {
                Some(l) => l.clone(),
                None => return,
            }
        };
        let Some(app) = APP.get() else { return };
        let _ = app.emit("even-webview-mouse-entered", serde_json::json!({ "label": label }));
    }

    #[derive(serde::Serialize, Clone)]
    struct FailEvent {
        label: String,
        url: String,
        code: i64,
        desc: String,
    }

    /// Benign WKWebView/NSURLSession failure codes that are not load failures:
    /// -999 = NSURLErrorCancelled (navigation superseded by another one),
    /// 102 = WebKitErrorFrameLoadInterruptedByPolicyChange (became a download
    /// or was denied by policy), 204 = WebKitErrorPlugInWillHandleLoad (media
    /// handed off). Everything else is a page that genuinely failed to load.
    fn benign(code: i64) -> bool {
        matches!(code, -999 | 102 | 204)
    }

    /// Called from cookie_ports.m on WKWebView didFail(Provisional)Navigation.
    /// # Safety
    /// `url` and `desc` are valid NUL-terminated UTF-8 C strings from ObjC.
    #[no_mangle]
    pub extern "C" fn even_nav_failed(
        webview: *const std::ffi::c_void,
        url: *const std::os::raw::c_char,
        code: std::os::raw::c_long,
        desc: *const std::os::raw::c_char,
    ) {
        let code = code as i64;
        if benign(code) {
            return;
        }
        let label = {
            let ptrs = PTRS.lock().unwrap_or_else(|e| e.into_inner());
            match ptrs.get(&(webview as usize)) {
                Some(l) => l.clone(),
                None => return, // not a browser tab
            }
        };
        let cstr = |p: *const std::os::raw::c_char| {
            if p.is_null() {
                String::new()
            } else {
                unsafe { std::ffi::CStr::from_ptr(p) }.to_string_lossy().into_owned()
            }
        };
        let Some(app) = APP.get() else { return };
        let _ = app.emit(
            "nbrowser-load-failed",
            FailEvent { label, url: cstr(url), code, desc: cstr(desc) },
        );
    }
}

/// True for a tracked webview that has never committed a navigation: an eval
/// would be queued (callback dropped) instead of dispatched.
pub(crate) fn is_uncommitted(label: &str) -> bool {
    TRACKED.lock().unwrap_or_else(|e| e.into_inner()).contains(label)
        && !COMMITTED.lock().unwrap_or_else(|e| e.into_inner()).contains(label)
}

/// True if this label's content process died while hidden (awaiting revival).
pub(crate) fn is_dead(label: &str) -> bool {
    DEAD.lock().unwrap_or_else(|e| e.into_inner()).contains(label)
}

fn note_revive(label: &str) -> bool {
    let mut m = REVIVED.lock().unwrap_or_else(|e| e.into_inner());
    if m.get(label).is_some_and(|t| t.elapsed() < Duration::from_secs(10)) {
        return false;
    }
    m.insert(label.to_string(), Instant::now());
    true
}

/// The app-wide `on_web_content_process_terminate` hook (see comment above).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub fn web_process_died(wv: &tauri::Webview) {
    let label = wv.label().to_string();
    let visible = crate::own_ui::is_own_ui(&label)
        || crate::bridge::active_label(wv.app_handle()).map(|l| l == label).unwrap_or(false)
        || crate::napp::app_is_active(&label);
    if visible && note_revive(&label) {
        eprintln!("[nbrowser] web process died for visible '{label}', reloading");
        let _ = wv.reload();
    } else {
        eprintln!("[nbrowser] web process died for hidden '{label}', will revive on show");
        DEAD.lock().unwrap_or_else(|e| e.into_inner()).insert(label);
    }
}

/// Reload `label` now if its content process died while it was hidden. Also
/// called from the bridge eval path so an agent driving a hidden tab doesn't
/// stay stuck on a dead process until the user happens to focus the tab.
pub(crate) fn revive_if_dead(app: &AppHandle, label: &str) {
    if !DEAD.lock().unwrap_or_else(|e| e.into_inner()).contains(label) {
        return;
    }
    if note_revive(label) {
        DEAD.lock().unwrap_or_else(|e| e.into_inner()).remove(label);
        if let Some(wv) = app.get_webview(label) {
            let _ = wv.reload();
        }
    }
}

/// A fresh navigate/reload spawns a new content process on its own.
fn clear_dead(label: &str) {
    DEAD.lock().unwrap_or_else(|e| e.into_inner()).remove(label);
}

// Present as Safari so Google sign-in is more likely to allow it (Google blocks
// obviously-embedded / automated user agents). Shared with app webviews (napp).
//
// The Version/ number is read from the installed Safari at first use instead of
// being hardcoded. A stale claim is worse than no claim: anti-bot services score
// "UA version inconsistent with engine features" heavily, and a frozen 17.4 on a
// machine whose WebKit answers yes to RegExp.escape / cookieStore / CSS
// anchor-name is exactly that signal. StackShare's "Bot access denied" was
// traced to it. `Intel Mac OS X 10_15_7` stays frozen because real Safari
// freezes it too.
const UA_VERSION_FALLBACK: &str = "26.0";

fn safari_version() -> String {
    #[cfg(target_os = "macos")]
    {
        let out = std::process::Command::new("defaults")
            .args([
                "read",
                "/Applications/Safari.app/Contents/Info.plist",
                "CFBundleShortVersionString",
            ])
            .output();
        if let Ok(o) = out {
            let v = String::from_utf8_lossy(&o.stdout).trim().to_string();
            // Only trust a plain dotted number; anything else means the read
            // failed or the plist moved.
            if !v.is_empty()
                && v.len() <= 10
                && v.chars().all(|c| c.is_ascii_digit() || c == '.')
                && v.chars().next().is_some_and(|c| c.is_ascii_digit())
            {
                return v;
            }
        }
    }
    UA_VERSION_FALLBACK.to_string()
}

pub(crate) fn ua() -> &'static str {
    static UA_CACHE: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    UA_CACHE
        .get_or_init(|| {
            format!(
                "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/{} Safari/605.1.15",
                safari_version()
            )
        })
        .as_str()
}

// Runs at document start in every tab. macOS WKWebView blocks detached popups,
// so we intercept window.open and target=_blank and stash their URLs in a page
// variable; the UI drains it (via the info poll) and opens them as real tabs.
const INIT_SCRIPT: &str = r#"
(function () {
  // Desktop Safari exposes `window.safari` (it backs safari.pushNotification);
  // an embedded WKWebView does not, so `typeof window.safari === 'undefined'`
  // while the UA says Safari is the classic "in-app browser pretending to be
  // Safari" check, and sites like StackShare fail form posts on it. Provide the
  // object with an honest denied push permission rather than leaving the
  // contradiction. Defined non-enumerably so page code that enumerates window
  // sees what Safari shows.
  try {
    if (!('safari' in window)) {
      var pushNotification = {
        toString: function () { return '[object SafariRemoteNotification]'; },
        permission: function () { return { deviceToken: null, permission: 'denied' }; },
        requestPermission: function (url, id, opts, cb) {
          if (typeof cb === 'function') cb({ deviceToken: null, permission: 'denied' });
        }
      };
      Object.defineProperty(window, 'safari', {
        value: Object.freeze({ pushNotification: Object.freeze(pushNotification) }),
        configurable: false,
        enumerable: false,
        writable: false
      });
    }
  } catch (e) {}
  window.__termemPopups = window.__termemPopups || [];
  var push = function (u) {
    try { if (u) { var a = document.createElement('a'); a.href = u; window.__termemPopups.push(a.href); } } catch (e) {}
  };
  // A REAL popup — window.open with window features (a size/position string, as
  // OAuth "sign in" windows use) — must open natively so its window.opener link
  // survives; the auth provider posts the credential back to opener.postMessage,
  // which a captured-as-a-tab popup can't receive. Those featured calls fall
  // through to the native new-window handler (which Allows them). Plain
  // window.open() and target=_blank stay captured as Even tabs.
  var _open = window.open;
  window.open = function (u, name, features) {
    if (features && /\b(width|height|left|top|popup)\b/i.test(String(features))) {
      try { return _open.call(window, u, name, features); } catch (e) {}
    }
    push(u);
    return { closed: false, close: function () {}, focus: function () {}, blur: function () {}, postMessage: function () {}, location: {}, document: {} };
  };
  document.addEventListener('click', function (e) {
    try {
      var t = e.target && e.target.closest ? e.target.closest('a[target="_blank"]') : null;
      if (t && t.href) { e.preventDefault(); push(t.href); }
    } catch (err) {}
  }, true);
  // Even Passkeys (src/passkeys.rs). WebKit refuses WebAuthn in an embedded
  // webview without Apple's browser entitlement, so publicKey requests go to
  // Even's native handler, which takes the origin from WebKit (not from this
  // script), asks for Touch ID and returns a standard credential. Password /
  // federated requests still go to WebKit. When Even has no passkey for the
  // site (it may be in iCloud Keychain), __evenPasskey flags the tab and the
  // UI offers the system browser.
  try {
    var creds = navigator.credentials;
    var PKC = window.PublicKeyCredential;
    // Only where Even installed its handler (macOS). Elsewhere, and in any
    // webview without it, the engine's own WebAuthn (Windows Hello) applies.
    var handler = function () {
      return window.webkit && window.webkit.messageHandlers && window.webkit.messageHandlers.evenPasskey;
    };
    var post = function (req) {
      var h = handler();
      return h.postMessage(JSON.stringify(req)).then(function (r) { return JSON.parse(r); }, function (e) {
        var m = String((e && e.message) || e), i = m.indexOf(':');
        var name = i > 0 ? m.slice(0, i) : 'NotAllowedError', msg = i > 0 ? m.slice(i + 1).trim() : m;
        if (name === 'NoPasskey') { window.__evenPasskey = 1; name = 'NotAllowedError'; }
        throw pkErr(name, msg);
      });
    };
    var pkErr = function (name, msg) {
      try { return new DOMException(msg || name, name); } catch (e) { var x = new Error(msg); x.name = name; return x; }
    };
    var b64u = function (v) {
      var b = v instanceof ArrayBuffer ? new Uint8Array(v) : new Uint8Array(v.buffer, v.byteOffset, v.byteLength);
      var s = ''; for (var i = 0; i < b.length; i++) s += String.fromCharCode(b[i]);
      return btoa(s).replace(/\+/g, '-').replace(/\//g, '_').replace(/=+$/, '');
    };
    var buf = function (s) {
      s = String(s).replace(/-/g, '+').replace(/_/g, '/'); while (s.length % 4) s += '=';
      var r = atob(s), b = new Uint8Array(r.length); for (var i = 0; i < r.length; i++) b[i] = r.charCodeAt(i);
      return b.buffer;
    };
    var enc = function (v) {
      if (v instanceof ArrayBuffer || ArrayBuffer.isView(v)) return b64u(v);
      if (Array.isArray(v)) return v.map(enc);
      if (v && typeof v === 'object') { var o = {}; for (var k in v) o[k] = enc(v[k]); return o; }
      return v;
    };
    var def = function (o, k, v) { Object.defineProperty(o, k, { value: v, enumerable: true, configurable: true }); };
    var proto = function (name) { var C = window[name]; return C && C.prototype ? C.prototype : Object.prototype; };
    var credential = function (r) {
      var R = r.response, resp;
      if (R.attestationObject) {
        resp = Object.create(proto('AuthenticatorAttestationResponse'));
        def(resp, 'clientDataJSON', buf(R.clientDataJSON));
        def(resp, 'attestationObject', buf(R.attestationObject));
        def(resp, 'getTransports', function () { return R.transports.slice(); });
        def(resp, 'getAuthenticatorData', function () { return buf(R.authenticatorData); });
        def(resp, 'getPublicKey', function () { return buf(R.publicKey); });
        def(resp, 'getPublicKeyAlgorithm', function () { return R.publicKeyAlgorithm; });
      } else {
        resp = Object.create(proto('AuthenticatorAssertionResponse'));
        def(resp, 'clientDataJSON', buf(R.clientDataJSON));
        def(resp, 'authenticatorData', buf(R.authenticatorData));
        def(resp, 'signature', buf(R.signature));
        def(resp, 'userHandle', R.userHandle ? buf(R.userHandle) : null);
      }
      var c = Object.create(proto('PublicKeyCredential'));
      def(c, 'id', r.id);
      def(c, 'rawId', buf(r.id));
      def(c, 'type', 'public-key');
      def(c, 'authenticatorAttachment', 'platform');
      def(c, 'response', resp);
      def(c, 'getClientExtensionResults', function () { return r.clientExtensionResults || {}; });
      def(c, 'toJSON', function () {
        return { id: r.id, rawId: r.id, type: 'public-key', authenticatorAttachment: 'platform',
          response: R, clientExtensionResults: r.clientExtensionResults || {} };
      });
      return c;
    };
    var aborted = function (o) { return o && o.signal && o.signal.aborted; };
    if (creds) {
      var origGet = creds.get && creds.get.bind(creds);
      var origCreate = creds.create && creds.create.bind(creds);
      creds.create = function (o) {
        if (!o || !o.publicKey || !handler()) return origCreate(o);
        if (aborted(o)) return Promise.reject(pkErr('AbortError', 'aborted'));
        return post({ op: 'create', publicKey: enc(o.publicKey) }).then(credential);
      };
      creds.get = function (o) {
        if (!o || !o.publicKey || !handler()) return origGet(o);
        if (aborted(o)) return Promise.reject(pkErr('AbortError', 'aborted'));
        var pk = enc(o.publicKey);
        if (o.mediation !== 'conditional') return post({ op: 'get', publicKey: pk }).then(credential);
        // Autofill sign-in: nothing pops up on its own. When the person
        // focuses a passkey-enabled field and Even has a passkey for this
        // site, Touch ID asks; cancelling re-arms it.
        return new Promise(function (resolve, reject) {
          var state = 'idle';
          var arm = function () { document.addEventListener('focusin', onFocus, true); };
          var disarm = function () { document.removeEventListener('focusin', onFocus, true); };
          var go = function () {
            if (state !== 'idle') return;
            state = 'busy'; disarm();
            post({ op: 'get', publicKey: pk }).then(function (r) { state = 'done'; resolve(credential(r)); }, function (e) {
              if (state === 'done') return;
              if (e && e.name === 'NotAllowedError') { state = 'idle'; arm(); } else { state = 'done'; reject(e); }
            });
          };
          var wants = function (el) {
            return el && el.matches && el.matches('input[autocomplete*="webauthn" i], textarea[autocomplete*="webauthn" i]');
          };
          var onFocus = function (e) { if (wants(e.target)) go(); };
          if (o.signal) o.signal.addEventListener('abort', function () {
            if (state === 'done') return; state = 'done'; disarm(); reject(pkErr('AbortError', 'aborted'));
          });
          post({ op: 'has', publicKey: pk }).then(function (r) {
            if (!r || !r.has || state !== 'idle') return;
            arm();
            if (wants(document.activeElement)) go();
          }, function () {});
        });
      };
    }
    var caps = function () {
      return Promise.resolve({ conditionalCreate: false, conditionalGet: true, hybridTransport: false,
        passkeyPlatformAuthenticator: true, userVerifyingPlatformAuthenticator: true, relatedOrigins: false,
        signalAllAcceptedCredentials: false, signalCurrentUserDetails: false, signalUnknownCredential: false });
    };
    if (!PKC && creds) {
      PKC = function PublicKeyCredential() { throw new TypeError('Illegal constructor'); };
      window.PublicKeyCredential = PKC;
    }
    if (PKC) {
      var orig = function (name) {
        var f = PKC[name] && PKC[name].bind(PKC);
        return function () { return f ? f() : Promise.resolve(false); };
      };
      var uv = orig('isUserVerifyingPlatformAuthenticatorAvailable');
      var cm = orig('isConditionalMediationAvailable');
      var gc = orig('getClientCapabilities');
      PKC.isUserVerifyingPlatformAuthenticatorAvailable = function () { return handler() ? Promise.resolve(true) : uv(); };
      PKC.isConditionalMediationAvailable = function () { return handler() ? Promise.resolve(true) : cm(); };
      PKC.getClientCapabilities = function () { return handler() ? caps() : gc(); };
    }
  } catch (e) {}
  // Save passwords (src/pwsave.rs). When a login form is submitted (a real
  // submit, Enter in a password field, or a click on the form's button) the
  // username and password go to Even's native "evenPwSave" handler, which takes
  // the origin from WebKit and asks the user whether to save the login in
  // Even's password store. Email-first flows (Google, Microsoft) send the
  // username alone first; the password page then completes it. Only tabs that
  // may save passwords get the handler (never Tor), so this is inert elsewhere.
  try {
    var pwh = function () {
      return window.top === window && window.webkit && window.webkit.messageHandlers && window.webkit.messageHandlers.evenPwSave;
    };
    if (pwh()) {
      var vis = function (el) {
        if (!el || el.disabled) return false;
        var r = el.getBoundingClientRect();
        return r.width > 0 && r.height > 0;
      };
      var isUser = function (el) {
        var t = (el.type || '').toLowerCase(), ac = (el.autocomplete || '').toLowerCase();
        if (ac.indexOf('username') >= 0 || ac.indexOf('email') >= 0) return true;
        if (t !== 'text' && t !== 'email' && t !== 'tel') return false;
        if (/one-time-code|cc-|search/.test(ac)) return false;
        return /user|login|mail|account|identifier|phone|name/i.test((el.name || '') + ' ' + (el.id || '') + ' ' + (el.placeholder || '') + ' ' + (el.getAttribute('aria-label') || '')) || t === 'email';
      };
      var lastSent = '';
      var collect = function (root) {
        root = root || document;
        var pws = Array.prototype.filter.call(root.querySelectorAll('input[type="password"]'), function (p) { return p.value && vis(p); });
        var ins = Array.prototype.slice.call(document.querySelectorAll('input'));
        if (!pws.length) {
          // Username-only step of an email-first login.
          var u0 = Array.prototype.filter.call(root.querySelectorAll('input'), function (i) { return i.value && vis(i) && isUser(i); })[0];
          return u0 ? { op: 'user', username: u0.value.trim() } : null;
        }
        // Sign-up / change-password forms: save the NEW password.
        var pw = pws.filter(function (p) { return (p.autocomplete || '').indexOf('new-password') >= 0; })[0] || (pws.length > 1 ? pws[pws.length - 1] : pws[0]);
        var first = ins.indexOf(pws[0]), user = '';
        for (var i = first - 1; i >= 0; i--) {
          if (ins[i].value && isUser(ins[i]) && (vis(ins[i]) || ins[i].type === 'hidden' || (ins[i].autocomplete || '').indexOf('username') >= 0)) { user = ins[i].value.trim(); break; }
        }
        if (!user) {
          var hu = document.querySelector('input[autocomplete~="username"]');
          if (hu && hu.value) user = hu.value.trim();
        }
        return { op: 'login', username: user, password: pw.value };
      };
      var send = function (root) {
        try {
          var c = collect(root);
          if (!c || (c.op === 'login' && (c.password.length > 512 || !c.password))) return;
          if (c.op === 'user' && (!c.username || c.username.length > 256)) return;
          var key = c.op + '\u0000' + c.username + '\u0000' + (c.password || '');
          if (key === lastSent) return;
          lastSent = key;
          pwh().postMessage(JSON.stringify(c));
        } catch (e) {}
      };
      document.addEventListener('submit', function (e) { send(e.target); }, true);
      document.addEventListener('keydown', function (e) {
        if (e.key !== 'Enter' || !e.target || e.target.tagName !== 'INPUT') return;
        send(e.target.form || document);
      }, true);
      document.addEventListener('click', function (e) {
        var b = e.target && e.target.closest ? e.target.closest('button,input[type="submit"],input[type="button"],[role="button"]') : null;
        if (!b) return;
        // A plain button inside a form (show password, add field) is not a submit.
        if (b.form && (b.getAttribute('type') || '').toLowerCase() === 'button') return;
        // A form-less SPA login reads the whole page.
        send(b.form || (b.closest && b.closest('form')) || document);
      }, true);
    }
  } catch (e) {}
  // macOS WebKit: with a non-1.0 page zoom set (we zoom every tab by
  // CONTENT_SCALE), an iframe whose document loads while the iframe is not
  // rendered and is revealed later (claude.ai artifacts do exactly this) never
  // gets wheel-event geometry — trackpad/wheel scroll over it is silently
  // swallowed until a real click lands inside the frame. The reveal isn't
  // observable natively, so flag iframe-related DOM changes here; the UI
  // drains this counter through the info poll and re-asserts the zoom with an
  // imperceptibly different factor, which rebuilds the frame's event regions.
  try {
    var iframePend = 0;
    var iframeMut = function () {
      if (iframePend) return;
      iframePend = 1;
      setTimeout(function () { iframePend = 0; window.__evenIframeMut = (window.__evenIframeMut || 0) + 1; }, 250);
    };
    var imo = new MutationObserver(function (muts) {
      for (var i = 0; i < muts.length; i++) {
        var m = muts[i];
        if (m.type === 'attributes') {
          if (m.target && m.target.tagName === 'IFRAME') { iframeMut(); return; }
        } else {
          var added = m.addedNodes;
          for (var j = 0; added && j < added.length; j++) {
            var n = added[j];
            if (n.nodeType !== 1) continue;
            if (n.tagName === 'IFRAME' || (n.querySelector && n.querySelector('iframe'))) { iframeMut(); return; }
          }
        }
      }
    });
    var imoStart = function () {
      if (document.documentElement)
        imo.observe(document.documentElement, { childList: true, subtree: true, attributes: true, attributeFilter: ['class', 'style', 'hidden'] });
      else setTimeout(imoStart, 50);
    };
    imoStart();
  } catch (e) {}
  // Unsaved-state signal for the idle-discard sweep (the probe reads
  // window.__evenEdited): the user typed into an editable field on this page
  // since its last navigation. A beforeunload listener alone is NOT that
  // signal: apps register one for housekeeping (Paperclip releases a cross-tab
  // leader lock there), and treating it as unsaved state kept such tabs alive
  // forever. A form submit or an SPA navigation clears the flag.
  try {
    document.addEventListener('input', function (e) {
      try {
        var t = e.target;
        if (e.isTrusted && t && (t.isContentEditable || /^(INPUT|TEXTAREA|SELECT)$/.test(t.tagName || ''))) window.__evenEdited = 1;
      } catch (x) {}
    }, true);
    document.addEventListener('submit', function () { window.__evenEdited = 0; }, true);
    window.addEventListener('popstate', function () { window.__evenEdited = 0; });
    var _ps = history.pushState;
    history.pushState = function () { window.__evenEdited = 0; return _ps.apply(history, arguments); };
  } catch (e) {}
  // Memory: track the page's deepest scroll depth (0-100) in
  // window.__evenScroll; the nbrowser_info poll drains it for the attention
  // summary (same window-var mechanism as popups / iframe flags — no new IPC).
  try {
    var evenScroll = function () {
      try {
        var h = document.documentElement;
        var denom = (h.scrollHeight || 1) - window.innerHeight;
        var pct = denom > 0 ? Math.max(0, Math.min(100, Math.round((window.scrollY / denom) * 100))) : 0;
        window.__evenScroll = Math.max(window.__evenScroll || 0, pct);
      } catch (e) {}
    };
    window.addEventListener('scroll', evenScroll, { passive: true, capture: true });
    window.addEventListener('load', evenScroll);
    evenScroll();
  } catch (e) {}
  // Memory: settle-triggered text extraction. On load, wait 2s of quiet
  // (mutations keep resetting the timer, capped at 10s) then write the page's
  // visible text to window.__evenDomText for the nbrowser_info poll to drain.
  // Skips script/style/noscript/nav/header/footer/aside, credential fields
  // (password / one-time-code / cc-number and the subtrees holding them), and
  // non-rendered (prerender/empty) documents; whitespace is collapsed and the
  // result capped at 64000 chars. Rust still applies the consent + domain
  // policy gates when it spools.
  //
  // What the user WRITES is captured: textarea and contenteditable are read,
  // because that is where a person composes an email, a message, an issue —
  // the highest-value personal context there is. Excluding every editable
  // region to protect passwords threw that away too. Credentials are excluded
  // by TYPE instead, which is the narrow rule that was actually wanted.
  try {
    var DOM_TEXT_MAX = 64000;
    var domSkipTags = { SCRIPT: 1, STYLE: 1, NOSCRIPT: 1, NAV: 1, HEADER: 1, FOOTER: 1, ASIDE: 1 };
    // App shells (Gmail, Slack, Linear) are divs with ARIA roles, so the tag
    // list above matches nothing and we end up storing the sidebar instead of
    // the content. Skip chrome by ROLE, and prefer the main region when one
    // exists.
    var domSkipRoles = {
      navigation: 1, banner: 1, complementary: 1, toolbar: 1, menu: 1,
      menubar: 1, menuitem: 1, tablist: 1, tab: 1, search: 1, alert: 1,
      status: 1, dialog: 1, contentinfo: 1, presentation: 1
    };
    var domTimer = null;
    var domDeadline = 0;
    var domSecretSet = null;
    var domSecretSel = 'input[type="password"], input[autocomplete*="one-time-code"], ' +
      'input[autocomplete*="cc-number"], input[autocomplete*="cc-csc"], ' +
      'input[name*="otp" i], input[name*="cvv" i], [data-even-vault], [data-even-no-capture]';
    var domCollect = function () {
      try {
        if (document.visibilityState === 'prerender') return;
        var body = document.body;
        if (!body || !body.innerText) return;
        // Prefer the main content region: in an app shell this is the thread,
        // the document, the issue. Falling back to <body> only when a page has
        // no main landmark at all.
        var root = null;
        try {
          root = document.querySelector('main, [role="main"]');
        } catch (e) {}
        if (!root || !root.innerText || root.innerText.length < 40) root = body;
        // Recomputed per collection: a credential field can appear after load
        // (a login modal, a checkout step), and a stale set would miss it.
        domSecretSet = (typeof Set !== 'undefined') ? new Set() : null;
        if (domSecretSet && body.querySelectorAll) {
          var secrets = body.querySelectorAll(domSecretSel);
          for (var i = 0; i < secrets.length; i++) {
            var p = secrets[i];
            while (p && p.nodeType === 1) { domSecretSet.add(p); p = p.parentNode; }
          }
        }
        var parts = [];
        var walker = document.createTreeWalker(root, NodeFilter.SHOW_ELEMENT);
        var node;
        while ((node = walker.nextNode())) {
          var tag = node.tagName;
          var role = node.getAttribute ? (node.getAttribute('role') || '') : '';
          var hidden = node.getAttribute && node.getAttribute('aria-hidden') === 'true';
          if (
            domSkipTags[tag] ||
            (role && domSkipRoles[role.toLowerCase()]) ||
            hidden ||
            (domSecretSet && domSecretSet.has(node))
          ) {
            walker.currentNode = node; // skip the whole subtree
            continue;
          }
          // What the user typed: a textarea's text lives in .value, and a
          // contenteditable's in innerText, neither of which the leaf walk
          // below would reach.
          if (tag === 'TEXTAREA') {
            var tv = (node.value || '').replace(/\s+/g, ' ').trim();
            if (tv) parts.push(tv);
            walker.currentNode = node;
            continue;
          }
          if (node.isContentEditable && node.getAttribute('contenteditable') !== 'false') {
            var ce = (node.innerText || node.textContent || '').replace(/\s+/g, ' ').trim();
            if (ce) parts.push(ce);
            walker.currentNode = node; // its children are already covered
            continue;
          }
          if (node.childElementCount === 0) {
            var t = node.innerText || node.textContent || '';
            t = t.replace(/\s+/g, ' ');
            if (t) parts.push(t);
          }
        }
        var text = parts.join(' ').replace(/\s+/g, ' ').trim();
        if (!text) return;
        if (text.length > DOM_TEXT_MAX) text = text.slice(0, DOM_TEXT_MAX);
        // An app shell renders its chrome long before its content ("Fetching
        // mail..."), and the settle timer fires into that gap. Publish only
        // when two consecutive collections agree, so what we store is the
        // loaded page rather than its loading state.
        if (window.__evenDomPending !== text) {
          window.__evenDomPending = text;
          try { window.setTimeout(domCollect, 1500); } catch (e) {}
          return;
        }
        window.__evenDomText = [location.href || '', document.title || '', text];
      } catch (e) {}
    };
    var domSettle = function () {
      try { if (domTimer) { window.clearTimeout(domTimer); domTimer = null; } } catch (e) {}
      if (Date.now() > domDeadline) { domCollect(); return; }
      try { domTimer = window.setTimeout(function () { domTimer = null; domCollect(); }, 2000); } catch (e) {}
    };
    var domStart = function () {
      domDeadline = Date.now() + 10000; // cap the wait so a chatty page still captures
      domSettle();
      try {
        var mo = new MutationObserver(function () { domSettle(); });
        mo.observe(document.documentElement, { childList: true, subtree: true, characterData: true });
      } catch (e) {}
    };
    if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', domStart);
    else domStart();
    window.addEventListener('load', domSettle);
  } catch (e) {}
})();
"#;

// Fix the "gray/dark bars on white pages" artifact. WebKit renders a CSS gradient
// that carries an explicit color-interpolation hint (`... in oklab`, `in oklch`,
// `in lab`, …) AND fades to a zero-alpha stop with a gray dead-zone — its
// oklab-space alpha interpolation isn't premultiplied, so `white → transparent`
// passes through gray. Tailwind v4 emits `in oklab` on EVERY gradient by default,
// so fade-to-transparent strips (chart edge-fades, text-truncation scrims,
// carousel masks) show gray vertical/edge bars across huge numbers of modern
// sites. The same gradient WITHOUT the hint interpolates premultiplied sRGB and
// renders clean, so we strip only the hint — and only when a zero-alpha stop is
// present (opaque multi-hue gradients keep oklab, which looks better and doesn't
// trigger the bug). Tailwind buries the hint in the `--tw-gradient-position`
// custom property; rewriting that (rather than the resolved background-image)
// re-flows via var() so hover/state gradients stay dynamic instead of frozen.
pub(crate) const GRADIENT_FIX: &str = r#"
(function () {
  var TEST = / in (oklab|oklch|lab|lch|srgb-linear|xyz(-d50|-d65)?|hsl|hwb)\b/;
  var STRIP = / in (oklab|oklch|lab|lch|srgb-linear|xyz(-d50|-d65)?|hsl|hwb)\b/g;
  // A zero-alpha stop in a computed value: `transparent` normalizes to
  // `rgba(0, 0, 0, 0)` (…, 0)); modern `oklab(… / 0)` forms end in `/ 0)`.
  function zeroAlpha(s) { return /,\s*0\s*\)/.test(s) || /\/\s*0(\.0+)?\s*\)/.test(s) || s.indexOf('transparent') >= 0; }
  var seen = (typeof WeakSet !== 'undefined') ? new WeakSet() : null;
  function fix(el) {
    var cs = window.getComputedStyle(el), st = el.style;
    // Tailwind v4 path: the hint lives in --tw-gradient-position, the stops
    // (with any transparent stop) in --tw-gradient-stops. Rewrite the position
    // so the gradient re-assembles via var() without the hint, staying dynamic.
    var pos = cs.getPropertyValue('--tw-gradient-position');
    if (pos && TEST.test(pos)) {
      if (zeroAlpha(cs.getPropertyValue('--tw-gradient-stops')))
        st.setProperty('--tw-gradient-position', pos.replace(STRIP, ''), 'important');
      return;
    }
    // Generic path: a literal hint in an authored gradient. Rewriting the
    // resolved value freezes it, so only touch a gradient that actually has the
    // hint AND a zero-alpha stop (the bug); opaque gradients are left alone.
    var props = ['background-image', '-webkit-mask-image', 'mask-image'];
    for (var i = 0; i < props.length; i++) {
      var v = cs.getPropertyValue(props[i]);
      if (v && v.indexOf('gradient') >= 0 && TEST.test(v) && zeroAlpha(v))
        st.setProperty(props[i], v.replace(STRIP, ''), 'important');
    }
  }
  function scan(root) {
    if (!root || root.nodeType !== 1) return;
    var list = root.querySelectorAll ? root.querySelectorAll('*') : [];
    if (!(seen && seen.has(root))) { if (seen) seen.add(root); try { fix(root); } catch (e) {} }
    for (var i = 0; i < list.length; i++) {
      var el = list[i];
      if (seen) { if (seen.has(el)) continue; seen.add(el); }
      try { fix(el); } catch (e) {}
    }
  }
  function run() { try { scan(document.documentElement); } catch (e) {} }
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', run);
  else run();
  window.addEventListener('load', run);
  // Late hydration: two bounded passes catch content rendered after first paint
  // (the WeakSet keeps each element scanned at most once, so these are cheap).
  setTimeout(run, 400);
  setTimeout(run, 1200);
  // Future DOM: patch only newly-inserted subtrees (not a full re-scan).
  try {
    var mo = new MutationObserver(function (muts) {
      for (var i = 0; i < muts.length; i++) {
        var added = muts[i].addedNodes;
        for (var j = 0; added && j < added.length; j++) scan(added[j]);
      }
    });
    var start = function () {
      if (document.documentElement) mo.observe(document.documentElement, { childList: true, subtree: true });
      else setTimeout(start, 50);
    };
    start();
  } catch (e) {}
})();
"#;

// Flutter web (and other canvas / "non-DOM" apps, e.g. C-Mail / email.manity.io)
// focus their hidden text-input element PROGRAMMATICALLY (element.focus()) when
// you tap a field, instead of relying on a native click landing on a real
// <input>. WebKit only honors a programmatic focus for keyboard input when the
// page is the focused document, but a child webview in our multi-webview window
// can route keys (so ordinary <input>s type fine) while still reporting
// document.hasFocus() === false. WebKit then rejects Flutter's focus call and
// typing silently does nothing. This shim, injected at document-start in every
// tab and every app, fixes both halves: it forces hasFocus to report true (which
// Flutter's focus bookkeeping reads), and re-grabs page focus synchronously
// inside the pointer gesture so the programmatic focus that follows is accepted.
// It is a no-op for ordinary DOM pages, which already focus their inputs on click.
pub(crate) const FOCUS_SHIM: &str = r#"
(function () {
  try {
    Object.defineProperty(Document.prototype, 'hasFocus', {
      configurable: true,
      value: function () { return true; }
    });
  } catch (e) {
    try { document.hasFocus = function () { return true; }; } catch (e2) {}
  }
  var grab = function () { try { window.focus(); } catch (e) {} };
  ['pointerdown', 'mousedown', 'touchstart'].forEach(function (t) {
    window.addEventListener(t, grab, true);
  });
})();
"#;

// Paint ONLY our own blank canvas (about:blank) at document-start so a new tab
// doesn't flash white on a dark app — WKWebView renders that default canvas white
// and neither `color-scheme` nor the native surface darkens it, but a direct
// html/body background does. Real sites are left completely alone: their
// dark/light is driven by `prefers-color-scheme` (which tracks the native window
// theme set in theme.ts), so dark-capable sites follow Even's theme while
// light-only sites render exactly as designed. We deliberately do NOT inject
// `color-scheme` onto page content — that forced the dark UA canvas/controls onto
// sites that have no dark mode, breaking them.
fn themed_init(dark: bool) -> String {
    let color = if dark { "#181818" } else { "#ffffff" };
    format!(
        "(function(){{function f(){{try{{var h=location.href||'';if(h===''||h==='about:blank'){{document.documentElement.style.background='{color}';if(document.body){{document.body.style.background='{color}';}}}}}}catch(e){{}}}}f();document.addEventListener('DOMContentLoaded',f);}})();\n{INIT_SCRIPT}"
    )
}

// Leak hardening for Tor tabs only, at document start in every frame. WebRTC
// gathers ICE candidates over UDP outside the SOCKS proxy (the classic Tor IP
// leak), so the peer-connection constructors go; camera/mic and geolocation go
// too (their prompts are also denied natively). Tor Browser turns the same
// things off by pref (media.peerconnection.enabled, media.navigator.enabled,
// geo.enabled). tor_proxy.m also disables them through WKPreferences where
// WebKit allows it; this script is the layer that doesn't depend on that.
const TOR_HARDEN: &str = r#"
(function () {
  var kill = function (o, k) {
    try { Object.defineProperty(o, k, { value: undefined, configurable: false, writable: false }); } catch (e) {}
    try { delete o[k]; } catch (e) {}
  };
  ['RTCPeerConnection', 'webkitRTCPeerConnection', 'RTCDataChannel', 'RTCSessionDescription',
   'RTCIceCandidate', 'RTCRtpSender', 'RTCRtpReceiver', 'RTCRtpTransceiver'].forEach(function (k) { kill(window, k); });
  try { kill(Navigator.prototype, 'mediaDevices'); } catch (e) {}
  try { kill(Navigator.prototype, 'geolocation'); } catch (e) {}
  try { kill(navigator, 'mediaDevices'); kill(navigator, 'geolocation'); } catch (e) {}
  try { kill(Navigator.prototype, 'getUserMedia'); kill(Navigator.prototype, 'webkitGetUserMedia'); } catch (e) {}
})();
"#;

/// A Tor tab refused a navigation (plain http:// to a non-onion host).
#[derive(Serialize, Clone)]
struct TorBlockedEvent {
    label: String,
    url: String,
}

#[derive(Serialize, Clone)]
struct NavEvent {
    label: String,
    url: String,
}

#[derive(Serialize, Clone)]
struct InfoEvent {
    label: String,
    url: String,
    title: String,
    popups: Vec<String>,
    loading: bool,
    /// The page attempted a WebAuthn/passkey ceremony (navigator.credentials
    /// .get/.create with a publicKey). Passkeys can't complete in an embedded
    /// webview, so the UI surfaces a "open in your system browser" handoff.
    passkey: bool,
    /// Count of iframe insert/attribute mutations since the last poll. On
    /// macOS the UI answers a non-zero count by re-asserting the page zoom
    /// with a nudged factor: WebKit never builds wheel-event geometry for an
    /// iframe revealed after loading hidden while a non-1.0 zoom is set, and
    /// the zoom change rebuilds it (see INIT_SCRIPT).
    reveals: u64,
    /// The page's deepest scroll depth (0-100) since it loaded, tracked in
    /// `window.__evenScroll` by INIT_SCRIPT. The UI folds it into the memory
    /// attention summary for this tab.
    scroll_pct: u64,
}

// Page-load lifecycle for a tab. `finished` = the main frame committed and
// finished loading (WKWebView didFinishNavigation). A navigation that fails to
// commit (bad host, connection refused, invalid URL) fires a start but never a
// finish, which is how the UI detects a failed load and shows an error.
#[derive(Serialize, Clone)]
struct LoadEvent {
    label: String,
    url: String,
    finished: bool,
}

fn parse_url(raw: &str) -> tauri::Url {
    let raw = raw.trim();
    tauri::Url::parse(raw).unwrap_or_else(|_| tauri::Url::parse("about:blank").unwrap())
}

/// True for our OWN blank canvas: about:blank, a data: page, or the served
/// new-tab dashboard. Only these get the theme-colored native background; every
/// real site gets a WHITE backing so the dark app-theme color never bleeds
/// through the page's composited layers (the "dark bars over content" artifact).
fn is_own_blank(url: &str) -> bool {
    let u = url.trim();
    u.is_empty()
        || u == "about:blank"
        || u.starts_with("data:text/html")
        || u.contains("/newtab.html")
}

/// The native backing color for a tab showing `url` under `dark`: the theme
/// color for our own blank canvas (so a dark app doesn't flash white on a new
/// tab), white for any real site.
fn backing_color(url: &str, dark: bool) -> (u8, u8, u8) {
    if is_own_blank(url) && dark {
        (0x18, 0x18, 0x18)
    } else {
        (0xff, 0xff, 0xff)
    }
}

/// A workspace store id is 32 hex chars (16 bytes) → a WKWebsiteDataStore UUID.
pub(crate) fn parse_store_id16(hex: &str) -> Option<[u8; 16]> {
    if hex.len() != 32 {
        return None;
    }
    let mut out = [0u8; 16];
    for i in 0..16 {
        out[i] = u8::from_str_radix(hex.get(i * 2..i * 2 + 2)?, 16).ok()?;
    }
    Some(out)
}

/// Apply per-workspace storage isolation to a webview builder. `None`/"default"
/// uses the shared store (today's behavior); "incognito" an ephemeral one; a
/// 32-hex id an isolated persistent store (macOS 14+ / WebView2 / WebKitGTK; wry
/// falls back to the default store where unsupported). "tor" / "tor:<tab>" is
/// an ephemeral store of its own per tab (wry makes a fresh non-persistent store
/// for every incognito webview); build_tab_webview then routes it through tor.
pub(crate) fn apply_store<R: tauri::Runtime>(
    b: WebviewBuilder<R>,
    store: Option<&str>,
) -> WebviewBuilder<R> {
    match store {
        Some("incognito") => b.incognito(true),
        s if crate::tor::is_tor_store(s) => b.incognito(true),
        Some(s) if !s.is_empty() && s != "default" => match parse_store_id16(s) {
            Some(id) => b.data_store_identifier(id),
            None => b,
        },
        _ => b,
    }
}

/// Build a tab's webview as a child of the main window. Internal function
/// extracted for both synchronous (nbrowser_new) and lazy (ensure_tab_webview)
/// creation paths.
fn build_tab_webview(
    app: &AppHandle,
    label: &str,
    url: &str,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    store: Option<&str>,
    dark: bool,
) -> Result<(), String> {
    if app.get_webview(label).is_some() {
        return Ok(()); // already exists
    }
    // Tor tab: refuse up front (unsupported OS, tor not bootstrapped) rather
    // than ever creating a webview that could load direct. It is built on
    // about:blank (no network) and only navigated to `url` once its proxy is
    // in place (tor::attach_tab, after add_child below).
    let tor = crate::tor::is_tor_store(store);
    if tor {
        crate::tor::check_can_open()?;
    }
    let first_url = if tor { "about:blank" } else { url };
    let window = app.get_window("main").ok_or("no main window")?;
    let app2 = app.clone();
    let label2 = label.to_string();
    let app3 = app.clone();
    let label3 = label.to_string();
    let app4 = app.clone();
    let label4 = label.to_string();
    let app_dl = app.clone();
    let dl_store = store.map(String::from);
    let init = themed_init(dark);
    // Paint the webview's own backing so a sub-pixel edge never flashes white: the
    // theme color ONLY for our own blank canvas (a fresh dark tab), WHITE for any
    // real site — otherwise the dark app-theme backing bleeds through the page's
    // composited layers as dark bars over the content (seen on the Cloudflare
    // domains list). The frontend re-asserts this on every navigation via
    // nbrowser_bg. Effective on Windows / Linux; on macOS the builder color is a
    // no-op, handled natively after add_child via crate::bridge::set_webview_bg.
    let (br, bg_, bb) = backing_color(url, dark);
    let bg = Color(br, bg_, bb, 0xff);
    let mut base = WebviewBuilder::new(label, WebviewUrl::External(parse_url(first_url)));
    if tor {
        base = base.initialization_script_for_all_frames(TOR_HARDEN);
    }
    let builder = apply_store(
        base
        .background_color(bg)
        .user_agent(ua())
        .initialization_script(&init)
        // Make Flutter / canvas-app text input work in this child webview (see FOCUS_SHIM).
        .initialization_script(FOCUS_SHIM)
        // Fix WebKit's gray dead-zone on `in oklab` fade-to-transparent gradients.
        .initialization_script(GRADIENT_FIX)
        .on_navigation(move |u| {
            // Even's own address, files and scripts are not for pages to open.
            if !crate::own_ui::navigation_ok(&app2, &label2, u) {
                crate::own_ui::note_refused(&label2, u);
                return false;
            }
            // Tor tabs: plain http only for .onion. Refused, never downgraded
            // or retried direct.
            if tor && !crate::tor::url_allowed(u) {
                let _ = app2.emit(
                    "tor-blocked",
                    TorBlockedEvent {
                        label: label2.clone(),
                        url: u.to_string(),
                    },
                );
                return false;
            }
            let _ = app2.emit(
                "nbrowser-nav",
                NavEvent {
                    label: label2.clone(),
                    url: u.to_string(),
                },
            );
            // Memory: record the visit as a C1 nav event. Consent + domain
            // policy gate inside (returns a bool, never panics); a no-op when
            // browser capture is off or the domain isn't allowed. Never for a
            // Tor tab: its browsing stays out of Even Memory.
            let _ = tor;
            true
        })
        // Page-load lifecycle → the UI clears its "loading" watchdog on finish and
        // shows an error page when a navigation starts but never finishes.
        .on_page_load(move |wv, payload| {
            if crate::own_ui::bad_page(&app4, &label4, payload.url()) {
                crate::own_ui::note_refused(&label4, payload.url());
                let _ = wv.navigate(parse_url("about:blank"));
                return;
            }
            // Started = the navigation committed (wry has flushed its pending
            // eval queue), so the bridge may dispatch evals natively from here on.
            if matches!(payload.event(), PageLoadEvent::Started) {
                mark_committed(&label4);
                crate::vault::scripted::committed(&wv, payload.url());
                // Flight recorder: the browser path an agent took, including
                // click-driven navigations that no MCP call names. Server-side
                // redirect chains land as their final URL (nothing commits until
                // then). A no-op unless an agent currently owns this tab.
                crate::recorder::record_nav(&label4, payload.url().as_str());
            }
            let _ = app4.emit(
                "nbrowser-load",
                LoadEvent {
                    label: label4.clone(),
                    url: payload.url().to_string(),
                    finished: matches!(payload.event(), PageLoadEvent::Finished),
                },
            );
        })
        // New-window requests — window.open, target=_blank, and the OS-level
        // "open in new tab" gestures (Cmd/Ctrl-click, middle-click, the WKWebView
        // right-click item) — surface here. macOS would otherwise block the
        // detached popup, so we capture the URL, open it as a real tab in the UI,
        // and deny the native window. (The INIT_SCRIPT handles plain window.open /
        // target=_blank by preventing them, so those never reach this path twice.)
        .on_new_window(move |u, features| {
            if !crate::own_ui::popup_ok(&app3, u.as_str()) {
                return NewWindowResponse::Deny;
            }
            // A featured popup (the OS reports a requested size) is a real popup
            // window — typically an OAuth sign-in that posts back to
            // window.opener. Let wry create it natively so the opener link is
            // preserved (same as app webviews). A sizeless request is a link /
            // Cmd-click / middle-click "open in new tab" gesture — capture it and
            // open it as an Even tab instead.
            // Tor tabs never get a native popup: open it as a tab instead, so
            // it is built (and proxied) like every other Tor tab.
            if features.size().is_some() && !tor {
                crate::vault::scripted::popup_opened(&label3);
                return NewWindowResponse::Allow;
            }
            let _ = app3.emit(
                "nbrowser-popup",
                NavEvent {
                    label: label3.clone(),
                    url: u.to_string(),
                },
            );
            NewWindowResponse::Deny
        })
        // Enable downloads (WKWebView installs no download delegate unless wry is
        // given a handler) and route them through our save-or-ask logic. The
        // store id lets the handler read this webview's cookies when it takes the
        // download over in Rust (real progress / cancel).
        .on_download(move |_wv, event| crate::download::handle(&app_dl, dl_store.as_deref(), event)),
        store,
    );
    // Windows: a Tor tab runs in its own WebView2 environment (own user-data
    // folder, own browser process) whose proxy is its own tor SocksPort, fixed
    // at process start. Built before the webview, so it never exists unproxied.
    #[cfg(windows)]
    let builder = if tor {
        let env = crate::tor::win::tab_env(label)?;
        builder.data_directory(env.dir).additional_browser_args(&env.args)
    } else {
        builder
    };
    // Register for first-commit tracking BEFORE creation so an eval racing the
    // add_child can never observe the tab as untracked-and-uncommitted.
    track_created(label);
    let webview = match window.add_child(
        builder,
        PhysicalPosition::new(x.round() as i32, y.round() as i32),
        PhysicalSize::new((w.max(1.0)).round() as u32, (h.max(1.0)).round() as u32),
    ) {
        Ok(wv) => wv,
        Err(e) => {
            untrack(label);
            #[cfg(windows)]
            if tor {
                crate::tor::forget(label);
            }
            return Err(e.to_string());
        }
    };
    // Hide IMMEDIATELY (same call, before the runloop paints) — add_child shows a
    // child webview by default, and native webviews paint ABOVE the DOM, so a
    // freshly-created tab would punch through the launch splash / loading screen
    // (the "browser cutout over the loading screen" bug) until the frontend's
    // async hide arrived. The UI shows it via layout() only once the splash is
    // gone. Hiding here closes that window entirely.
    let _ = webview.hide();
    // Linux: tauri packs child webviews into the window's GtkBox, so they split
    // the window height instead of sitting over their pane. Move into an overlay.
    #[cfg(target_os = "linux")]
    crate::linux_overlay::attach(&webview, x, y, w, h);
    // Attach the native ad-block rule lists to this tab (no-op until they compile).
    crate::adblock::attach(&webview);
    // macOS: rewrite cookies that carry an RFC 2965 port attribute (cPanel
    // webmail logins bounce without this, see cookie_ports.m). No-op elsewhere.
    // The same proxy reports real main-frame load failures (see navfail).
    crate::bridge::install_cookie_ports_fix(&webview);
    #[cfg(target_os = "macos")]
    navfail::register(&webview);
    // macOS: report cursor entry into this webview (the DOM loses pointer
    // events at that boundary; the frontend clears hover states on it).
    crate::bridge::install_mouse_track(&webview);
    // macOS: install the camera/mic permission granter on this tab's delegate
    // class (see media_permissions.m). The startup-time class patch in lib.rs
    // should cover all wry webviews, but we do it per-tab too for safety.
    crate::bridge::install_media_permissions(&webview);
    // macOS: answer WebAuthn with Even Passkeys (Touch ID), see passkeys.rs.
    crate::passkeys::install(&webview);
    // macOS: offer to save logins typed here (never in a Tor tab), see pwsave.rs.
    if !tor {
        crate::pwsave::install(&webview);
    }
    // The Assistant Vault's isolated fill script in every frame, on every OS
    // (vault/fill.rs). Even fills cards and codes only when asked; the
    // script itself never reads or sends anything.
    crate::vault::fill::install(&webview);
    // macOS: enable HTML5 element fullscreen and Picture-in-Picture so <video>
    // fullscreen buttons and detach/PiP work (see fullscreen.m). No-op elsewhere.
    crate::bridge::configure_fullscreen_pip(&webview);
    // macOS: tint the WKWebView's native backing (the builder color is a no-op
    // there). White for a real site, theme color for our own blank canvas — same
    // rule as the builder above, so no dark bleed on light pages. No-op elsewhere.
    let (r, g, b) = backing_color(url, dark);
    crate::bridge::set_webview_bg(&webview, r, g, b);
    // Tor tab: route its store through tor, THEN load the real URL. If that
    // fails the tab is torn down, never left to load direct.
    if tor {
        let target = Some(parse_url(url)).filter(|u| !is_own_blank(u.as_str()));
        if let Err(e) = crate::tor::attach_tab(&webview, target) {
            let _ = webview.close();
            untrack(label);
            return Err(e);
        }
    }
    Ok(())
}

/// Create a new tab webview as a child of the main window.
///
/// MUST stay `async`: on Windows, WebView2 controller creation completes via a
/// callback that cannot be delivered while a synchronous command (which runs
/// inside the caller webview's IPC handler, on the main thread) is still on the
/// stack — `add_child` then pumps forever and freezes the app. An async command
/// runs on the tokio pool, so creation is posted to a clean event-loop tick.
/// See wry #583 / the WebviewBuilder docs; this was the "Windows browser tab
/// hang" in debug.md.
#[tauri::command]
pub async fn nbrowser_new(
    app: AppHandle,
    label: String,
    url: String,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    store: Option<String>,
    dark: Option<bool>,
) -> Result<(), String> {
    crate::own_ui::allow_from_ui(&app, &label, &url)?;
    build_tab_webview(&app, &label, &url, x, y, w, h, store.as_deref(), dark.unwrap_or(false))
}

/// Ensure a tab's webview exists, creating it HIDDEN and offscreen if missing, so
/// an agent can drive a tab (via the bridge) without the user opening it. Safe
/// to call from any thread: creation is marshalled onto the main thread. The
/// freshly created webview is muted natively (a hydrating background tab must
/// never make a sound) and announced to the frontend via "nbrowser-hydrated"
/// so the UI adopts it (zoom, color scheme, unmute-on-first-show).
pub(crate) fn ensure_tab_webview(app: &AppHandle, label: &str, url: &str, store: Option<&str>) -> Result<(), String> {
    if app.get_webview(label).is_some() {
        return Ok(());
    }
    let (tx, rx) = std::sync::mpsc::channel::<Result<(), String>>();
    let app2 = app.clone();
    let label_s = label.to_string();
    let url_s = url.to_string();
    let store = store.map(String::from);
    let label_c = label_s.clone();
    let url_c = url_s.clone();
    app.run_on_main_thread(move || {
        let r = build_tab_webview(&app2, &label_c, &url_c, 0.0, 0.0, 1024.0, 768.0, store.as_deref(), false);
        let _ = tx.send(r);
    }).map_err(|e| e.to_string())?;
    rx.recv_timeout(Duration::from_secs(10))
        .map_err(|_| "tab webview creation timed out".to_string())??;
    crate::bridge::set_muted_label(app, &label_s, true);
    let _ = app.emit("nbrowser-hydrated", NavEvent { label: label_s, url: url_s });
    Ok(())
}

/// Re-set a tab's native backing color at runtime. The frontend calls this on
/// every navigation so a tab that moves from our dark new-tab canvas to a real
/// (light) site switches its backing to white, and the dark app-theme color
/// never bleeds through the page's composited layers.
#[tauri::command]
pub fn nbrowser_bg(app: AppHandle, label: String, r: u8, g: u8, b: u8) -> Result<(), String> {
    let wv = app.get_webview(&label).ok_or("no webview")?;
    // macOS: native KVC path (drawsBackground + backgroundColor). No-op elsewhere.
    crate::bridge::set_webview_bg(&wv, r, g, b);
    // Windows / Linux: wry's runtime setter (documented "not implemented" on macOS,
    // where the native path above already handled it).
    let _ = wv.set_background_color(Some(Color(r, g, b, 0xff)));
    Ok(())
}

/// Position + size a tab to match its placeholder in the UI.
#[tauri::command]
pub fn nbrowser_bounds(
    app: AppHandle,
    label: String,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
) -> Result<(), String> {
    let wv = app.get_webview(&label).ok_or("no webview")?;
    wv.set_position(PhysicalPosition::new(x.round() as i32, y.round() as i32))
        .map_err(|e| e.to_string())?;
    wv.set_size(PhysicalSize::new((w.max(1.0)).round() as u32, (h.max(1.0)).round() as u32))
        .map_err(|e| e.to_string())?;
    // Linux: wry ignores bounds for box-packed webviews (see linux_overlay).
    #[cfg(target_os = "linux")]
    crate::linux_overlay::set_bounds(&wv, x, y, w, h);
    Ok(())
}

#[tauri::command]
pub fn nbrowser_show(app: AppHandle, label: String) -> Result<(), String> {
    app.get_webview(&label).ok_or("no webview")?.show().map_err(|e| e.to_string())?;
    revive_if_dead(&app, &label);
    Ok(())
}

/// Raise a tab to the FRONT of the window's z-order. Native child webviews layer
/// strictly by add-order, and `show()` only unhides — it never reorders — so a
/// second browser whose webviews were added earlier stays under the first where
/// they overlap (the split-browser bug). Reparenting to the SAME main window
/// re-runs `addSubview` on macOS, which moves the view to the front.
#[tauri::command]
pub fn nbrowser_raise(app: AppHandle, label: String) -> Result<(), String> {
    let wv = app.get_webview(&label).ok_or("no webview")?;
    // Linux: reparent would pack the webview back into the window's GtkBox
    // (splitting the window); reorder inside the overlay instead.
    #[cfg(target_os = "linux")]
    crate::linux_overlay::raise(&wv);
    #[cfg(not(target_os = "linux"))]
    {
        let window = app.get_window("main").ok_or("no main window")?;
        wv.reparent(&window).map_err(|e| e.to_string())?;
    }
    revive_if_dead(&app, &label);
    Ok(())
}

#[tauri::command]
pub fn nbrowser_hide(app: AppHandle, label: String) -> Result<(), String> {
    app.get_webview(&label).ok_or("no webview")?.hide().map_err(|e| e.to_string())
}

/// Every live native-webview label. The frontend's reconcile sweep compares
/// this against its restored tab list to find ORPHANED webviews — a webview
/// whose tab is gone (e.g. a main-webview reload restored an older persisted
/// list) is invisible and uncontrollable but keeps running, and can keep
/// playing audio with nothing in the UI to pause it.
#[tauri::command]
pub fn nbrowser_labels(app: AppHandle) -> Vec<String> {
    app.webviews().keys().cloned().collect()
}

#[tauri::command]
pub fn nbrowser_close(app: AppHandle, label: String) -> Result<(), String> {
    // Stop media FIRST — close() alone can leave audio playing in the orphaned
    // content process. Both dispatch to the main queue in order, so the mute/pause
    // lands before the webview is torn down.
    crate::bridge::stop_media_label(&app, &label);
    if let Some(wv) = app.get_webview(&label) {
        wv.close().map_err(|e| e.to_string())?;
    }
    untrack(&label);
    crate::own_ui::forget(&label);
    crate::pwsave::forget(&label);
    crate::vault::forget_tab(&label);
    Ok(())
}

/// Mute / unmute a tab's audio natively (WKWebView-level, persists across
/// navigation) — the reliable replacement for eval'ing mute JS into the page.
#[tauri::command]
pub fn nbrowser_mute(app: AppHandle, label: String, muted: bool) -> Result<(), String> {
    crate::bridge::set_muted_label(&app, &label, muted);
    Ok(())
}

#[tauri::command]
pub fn nbrowser_navigate(app: AppHandle, label: String, url: String) -> Result<(), String> {
    // The native navigate() is the reliable path for these child webviews (eval'ing
    // into them is not — see nbrowser_reload). A prior attempt to drive navigation
    // via eval window.location.assign broke page loading entirely, so use navigate().
    clear_dead(&label);
    // A Tor tab only navigates once its proxy is applied (see tor::attach_tab).
    crate::tor::navigate_allowed(&label)?;
    crate::own_ui::allow_from_ui(&app, &label, &url)?;
    app.get_webview(&label)
        .ok_or("no webview")?
        .navigate(parse_url(&url))
        .map_err(|e| e.to_string())
}

/// Reload a tab via the native webview API — more reliable than eval'ing
/// `location.reload()` into a child webview. `hard` bypasses the cache
/// (Cmd/Ctrl+Shift+R, Shift-click on the reload button).
#[tauri::command]
pub fn nbrowser_reload(app: AppHandle, label: String, hard: Option<bool>) -> Result<(), String> {
    clear_dead(&label);
    if hard.unwrap_or(false) {
        return crate::bridge::hard_reload_label(&app, &label);
    }
    app.get_webview(&label).ok_or("no webview")?.reload().map_err(|e| e.to_string())
}

/// Inject JS (back/forward today; the DIY automation hook later).
#[tauri::command]
pub fn nbrowser_eval(app: AppHandle, label: String, js: String) -> Result<(), String> {
    app.get_webview(&label).ok_or("no webview")?.eval(js).map_err(|e| e.to_string())
}

/// Native page zoom so browser content tracks the app font size.
#[tauri::command]
pub fn nbrowser_zoom(app: AppHandle, label: String, factor: f64) -> Result<(), String> {
    app.get_webview(&label)
        .ok_or("no webview")?
        .set_zoom(factor)
        .map_err(|e| e.to_string())
}

/// Report a tab's live url + document.title (the UI polls this to keep tab
/// names current, since on_navigation is unreliable for child webviews).
#[tauri::command]
pub fn nbrowser_info(app: AppHandle, label: String) -> Result<(), String> {
    let wv = app.get_webview(&label).ok_or("no webview")?;
    let app2 = app.clone();
    let label2 = label.clone();
    // Get url + title + drained popup urls from JS (not webview.url(), which
    // panics + aborts the app when the url is nil).
    let _ = wv.eval_with_callback(
        "JSON.stringify([location.href || '', document.title || '', (window.__termemPopups || []).splice(0), document.readyState, (function(){var p=window.__evenPasskey?1:0;window.__evenPasskey=0;return p;})(), (function(){var n=window.__evenIframeMut||0;window.__evenIframeMut=0;return n;})(), (window.__evenScroll||0), (function(){var d=window.__evenDomText;window.__evenDomText=null;return d||null;})()])",
        move |raw| {
            let inner = serde_json::from_str::<String>(&raw).unwrap_or_else(|_| raw.clone());
            let v: serde_json::Value = serde_json::from_str(&inner).unwrap_or(serde_json::Value::Null);
            let url = v.get(0).and_then(|x| x.as_str()).unwrap_or("").to_string();
            let title = v.get(1).and_then(|x| x.as_str()).unwrap_or("").to_string();
            let popups = v
                .get(2)
                .and_then(|x| x.as_array())
                .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).filter(|p| crate::own_ui::popup_ok(&app2, p)).collect())
                .unwrap_or_default();
            let loading = v.get(3).and_then(|x| x.as_str()).map(|s| s != "complete").unwrap_or(false);
            let passkey = v.get(4).and_then(|x| x.as_i64()).unwrap_or(0) != 0;
            let reveals = v.get(5).and_then(|x| x.as_u64()).unwrap_or(0);
            let scroll_pct = v.get(6).and_then(|x| x.as_u64()).unwrap_or(0);
            // Memory: the page settled and stashed its visible text in
            // window.__evenDomText — spool it (consent + domain gates inside;
            // infallible). Same window-var mechanism the popup/iframe flags
            // use, so no new IPC path.
            let dom = v.get(7).and_then(|x| x.as_array()).cloned().unwrap_or_default();
            if dom.len() >= 3 {
                let du = dom[0].as_str().unwrap_or("").to_string();
                let dt = dom[1].as_str().unwrap_or("").to_string();
                let dx = dom[2].as_str().unwrap_or("").to_string();
                let _ = (du, dt, dx);
            }
            let _ = app2.emit(
                "nbrowser-info",
                InfoEvent {
                    label: label2.clone(),
                    url,
                    title,
                    popups,
                    loading,
                    passkey,
                    reveals,
                    scroll_pct,
                },
            );
        },
    );
    Ok(())
}

/// Open a url in the system default browser (for passkeys / flows the embedded
/// webview can't do).
#[tauri::command]
pub fn nbrowser_open_external(app: AppHandle, url: String) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    app.opener()
        .open_url(url, None::<&str>)
        .map_err(|e| e.to_string())
}

/// Minimal standard base64 (padded) — avoids taking base64 as a direct dep just
/// for the freeze-frame data URL.
fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = *chunk.get(1).unwrap_or(&0) as u32;
        let b2 = *chunk.get(2).unwrap_or(&0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(T[((n >> 18) & 63) as usize] as char);
        out.push(T[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 { T[((n >> 6) & 63) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { T[(n & 63) as usize] as char } else { '=' });
    }
    out
}

/// Snapshot a tab to a PNG data URL. The UI shows this frozen frame while a
/// popup covers the browser, so the page reads as paused instead of blank.
/// Async + spawn_blocking: the snapshot blocks on a channel while WKWebView
/// completes on the main thread, so it must not run on the main thread.
#[tauri::command]
pub async fn nbrowser_snapshot(app: AppHandle, label: String) -> Result<String, String> {
    let png = tauri::async_runtime::spawn_blocking(move || crate::bridge::snapshot_label(&app, &label))
        .await
        .map_err(|e| e.to_string())??;
    Ok(format!("data:image/png;base64,{}", base64(&png)))
}

/// Probe a tab for the idle-discard sweep: scroll position, whether media is
/// audibly playing, whether the user typed into the page since its last
/// navigation (unsaved state, see INIT_SCRIPT), and whether it is still loading
/// (read live: the frontend's `loading` flag goes stale for tabs the info poll
/// skips). Errors/timeouts mean "don't know": the caller must skip this tab.
#[tauri::command]
pub async fn nbrowser_probe(app: AppHandle, label: String) -> Result<serde_json::Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let (tx, rx) = std::sync::mpsc::channel::<String>();
        let app2 = app.clone();
        let label2 = label.clone();
        app.run_on_main_thread(move || {
            if let Some(wv) = app2.get_webview(&label2) {
                let _ = wv.eval_with_callback(
                    "JSON.stringify([window.scrollX||0, window.scrollY||0, Array.prototype.some.call(document.querySelectorAll('audio,video'), function(m){return !m.paused && !m.muted && !m.ended}), window.__evenEdited===1, document.readyState!=='complete'])",
                    move |raw| {
                        let _ = tx.send(raw);
                    },
                );
            }
        }).map_err(|e| e.to_string())?;
        let raw = rx.recv_timeout(Duration::from_secs(5))
            .map_err(|_| "probe timed out".to_string())?;
        let inner = serde_json::from_str::<String>(&raw).unwrap_or_else(|_| raw.clone());
        let v: serde_json::Value = serde_json::from_str(&inner).unwrap_or(serde_json::Value::Null);
        let sx = v.get(0).and_then(|x| x.as_f64()).unwrap_or(0.0);
        let sy = v.get(1).and_then(|x| x.as_f64()).unwrap_or(0.0);
        let audio = v.get(2).and_then(|x| x.as_bool()).unwrap_or(false);
        // Unknown (unparseable) reads as "keep": unsaved and loading default true.
        let unsaved = v.get(3).and_then(|x| x.as_bool()).unwrap_or(true);
        let loading = v.get(4).and_then(|x| x.as_bool()).unwrap_or(true);
        Ok(serde_json::json!({"scrollX": sx, "scrollY": sy, "audio": audio, "unsaved": unsaved, "loading": loading}))
    })
    .await
    .map_err(|e| e.to_string())?
}
#[cfg(test)]
mod ua_tests {
    use super::*;

    /// The UA must never claim a Safari version the running engine can't back
    /// up: that inconsistency is what anti-bot services flag (StackShare's "Bot
    /// access denied"). On macOS it has to match the installed Safari exactly.
    #[test]
    fn ua_version_matches_installed_safari() {
        let ua = ua();
        let claimed = ua
            .split("Version/")
            .nth(1)
            .and_then(|s| s.split_whitespace().next())
            .expect("UA carries a Version/ token");
        assert_eq!(claimed, safari_version(), "UA version must track the real Safari");
        assert!(!ua.contains("Version/17.4"), "the stale hardcoded 17.4 is back");

        #[cfg(target_os = "macos")]
        {
            let out = std::process::Command::new("defaults")
                .args([
                    "read",
                    "/Applications/Safari.app/Contents/Info.plist",
                    "CFBundleShortVersionString",
                ])
                .output();
            // Only assert when Safari is actually installed (CI images may not have it).
            if let Ok(o) = out {
                let real = String::from_utf8_lossy(&o.stdout).trim().to_string();
                if !real.is_empty() && real.chars().all(|c| c.is_ascii_digit() || c == '.') {
                    assert_eq!(claimed, real, "UA must present the installed Safari version");
                }
            }
        }
    }

    #[test]
    fn ua_keeps_the_safari_shape() {
        let ua = ua();
        assert!(ua.starts_with("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7)"));
        assert!(ua.ends_with("Safari/605.1.15"));
        assert!(!ua.contains("Even"), "the app name must never leak into the UA");
    }

    /// A malformed or missing plist read must fall back, never yield a UA with
    /// an empty or junk version.
    #[test]
    fn version_is_always_plausible() {
        let v = safari_version();
        assert!(!v.is_empty());
        assert!(v.chars().all(|c| c.is_ascii_digit() || c == '.'), "got {v:?}");
        assert!(v.chars().next().is_some_and(|c| c.is_ascii_digit()));
    }
}
