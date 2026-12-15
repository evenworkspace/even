//! The fill test that runs for real: a real web view on this OS, pages from
//! two local servers on different sites, the real engine and the real
//! `card_fill`, and a look at what landed where. Compiled only with the
//! `vault-e2e` feature, started by tests/vault_e2e.rs. CI runs it on macOS,
//! Windows and Linux.
//!
//! Test card numbers only, a throwaway home folder, no keychain, no real site.
//!
//!   cargo test --features vault-e2e --test vault_e2e

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, OnceLock};

use tauri::{Manager, WebviewUrl, WebviewWindowBuilder};

use super::*;

const TAB: &str = "tab-e2e";
const NUMBER: &str = "4242424242424242";
const CVC: &str = "987";
const SHORT: Duration = Duration::from_secs(8);

static FAILED: AtomicUsize = AtomicUsize::new(0);
static CHECKS: AtomicUsize = AtomicUsize::new(0);

fn check(ok: bool, what: &str, got: impl std::fmt::Debug) {
    CHECKS.fetch_add(1, Ordering::Relaxed);
    if ok {
        println!("  ok   {what}");
    } else {
        FAILED.fetch_add(1, Ordering::Relaxed);
        println!("  FAIL {what}: {got:?}");
    }
}

// ---------------------------------------------------------------- the two servers

#[derive(Default)]
struct Site {
    reports: Mutex<HashMap<String, Value>>,
    signal: AtomicBool,
    /// Every request body and address, to look for a leak.
    seen: Mutex<Vec<String>>,
}

struct Servers {
    a: String,
    b: String,
    site: Arc<Site>,
}

fn srv() -> &'static Servers {
    static S: OnceLock<Servers> = OnceLock::new();
    S.get_or_init(|| {
        let site = Arc::new(Site::default());
        let one = tiny_http::Server::http("127.0.0.1:0").expect("server");
        let two = tiny_http::Server::http("127.0.0.1:0").expect("server");
        let port = |s: &tiny_http::Server| s.server_addr().to_ip().unwrap().port();
        let (a, b) = (format!("http://127.0.0.1:{}", port(&one)), format!("http://localhost:{}", port(&two)));
        for s in [one, two] {
            let (s, a, b) = (Arc::new(s), a.clone(), b.clone());
            for _ in 0..8 {
                let (s, a, b, site) = (s.clone(), a.clone(), b.clone(), site.clone());
                std::thread::spawn(move || {
                    for r in s.incoming_requests() {
                        serve(r, &a, &b, &site);
                    }
                });
            }
        }
        Servers { a, b, site }
    })
}

fn testdata() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("testdata/vault_e2e")
}

fn cases() -> &'static Vec<Value> {
    static C: OnceLock<Vec<Value>> = OnceLock::new();
    C.get_or_init(|| serde_json::from_str(&std::fs::read_to_string(testdata().join("recognition.json")).unwrap()).unwrap())
}

/// Keep a page's report unless a newer one is here. Eight threads answer, so an
/// older one can come last, and the page does not say the same thing twice.
fn newest(all: &mut HashMap<String, Value>, page: &str, v: Value) {
    let at = |v: &Value| v["at"].as_f64().unwrap_or(0.0);
    if all.get(page).is_none_or(|old| at(old) <= at(&v)) {
        all.insert(page.into(), v);
    }
}

fn serve(mut r: tiny_http::Request, a: &str, b: &str, site: &Site) {
    let url = r.url().to_string();
    let mut body = String::new();
    let _ = std::io::Read::read_to_string(r.as_reader(), &mut body);
    site.seen.lock().unwrap().push(url.clone());
    let fill_in = |s: String| s.replace("{{A}}", a).replace("{{B}}", b);
    let (kind, out) = if let Some(page) = url.strip_prefix("/report?page=") {
        newest(&mut site.reports.lock().unwrap(), page, serde_json::from_str(&body).unwrap_or(Value::Null));
        ("text/plain", String::new())
    } else if url == "/signal" {
        ("text/plain", if site.signal.load(Ordering::Relaxed) { "go" } else { "stay" }.to_string())
    } else {
        let name = url.trim_start_matches("/p/").split('?').next().unwrap_or("").to_string();
        let html = match name.strip_prefix("case-").and_then(|n| n.parse::<usize>().ok()) {
            Some(n) => cases().get(n).map(|c| c["html"].as_str().unwrap_or("").to_string()),
            None if url.starts_with("/p/") => std::fs::read_to_string(testdata().join("pages").join(format!("{name}.html"))).ok(),
            None => None,
        };
        let report = std::fs::read_to_string(testdata().join("report.js")).unwrap().replace("{{PAGE}}", &name);
        ("text/html; charset=utf-8", html.map(|h| format!("<!doctype html><meta charset=utf-8><body>{}<script>{report}</script>", fill_in(h))).unwrap_or_default())
    };
    // ?keep: a page the browser may keep, as most sites send them.
    let cache = if url.starts_with("/p/") && url.contains("keep") { "max-age=600" } else { "no-store" };
    let h = |k: &str, v: &str| tiny_http::Header::from_bytes(k.as_bytes(), v.as_bytes()).unwrap();
    let _ = r.respond(tiny_http::Response::from_string(out).with_header(h("Content-Type", kind)).with_header(h("Cache-Control", cache)));
}

/// What `page` last said about itself, once `ok` likes it (or at the end).
fn report(page: &str, ok: impl Fn(&Value) -> bool) -> Value {
    let end = Instant::now() + SHORT;
    loop {
        let v = srv().site.reports.lock().unwrap().get(page).cloned().unwrap_or(Value::Null);
        if (!v.is_null() && ok(&v)) || Instant::now() >= end {
            return v;
        }
        std::thread::sleep(Duration::from_millis(40));
    }
}

/// `want`: field id to value, digits compared as digits. "" = must be empty.
fn holds(v: &Value, want: &[(&str, &str)]) -> bool {
    want.iter().all(|(id, w)| {
        let have = v["values"][*id].as_str().unwrap_or("(missing)");
        let d = |s: &str| s.chars().filter(|c| c.is_ascii_digit()).collect::<String>();
        have == *w || (!w.is_empty() && !d(w).is_empty() && d(have) == d(w))
    })
}

fn landed(page: &str, want: &[(&str, &str)]) {
    let v = report(page, |v| holds(v, want));
    check(holds(&v, want), &format!("{page} holds {}", want.iter().map(|(k, w)| format!("{k}={}", if w.is_empty() { "(empty)" } else { w })).collect::<Vec<_>>().join(" ")), &v["values"]);
}

fn masked(page: &str, ids: &[&str]) {
    let has = |v: &Value| ids.iter().all(|i| v["masks"].as_array().is_some_and(|m| m.iter().any(|x| x == i)));
    let v = report(page, has);
    check(has(&v), &format!("{page}: {} masked on screen", ids.join(", ")), &v["masks"]);
}

// ---------------------------------------------------------------- the tab

fn tab(app: &AppHandle) -> tauri::Webview {
    app.get_webview(TAB).expect("the tab")
}

/// Open a fixture and wait until it and its frames are up.
fn open(app: &AppHandle, page: &str, frames: &[&str]) -> bool {
    open_with(app, page, frames, "")
}

/// On to another page in the same tab, as a link would.
fn go(app: &AppHandle, page: &str, more: &str) -> bool {
    srv().site.reports.lock().unwrap().clear();
    let before = fill::main_doc(app, TAB).map(|(d, _)| d);
    tab(app).navigate(format!("{}/p/{page}?go{more}", srv().a).parse().unwrap()).expect("navigate");
    arrived(app, page, &[], before)
}

fn open_with(app: &AppHandle, page: &str, frames: &[&str], more: &str) -> bool {
    static N: AtomicU64 = AtomicU64::new(0);
    println!("{page}");
    srv().site.signal.store(false, Ordering::Relaxed);
    srv().site.reports.lock().unwrap().clear();
    forget_tab(TAB);
    let url = format!("{}/p/{page}?n={}{more}", srv().a, N.fetch_add(1, Ordering::Relaxed));
    let before = fill::main_doc(app, TAB).map(|(d, _)| d);
    tab(app).navigate(url.parse().unwrap()).expect("navigate");
    let end = Instant::now() + Duration::from_secs(30);
    while Instant::now() < end {
        let up = std::iter::once(page).chain(frames.iter().copied()).all(|p| srv().site.reports.lock().unwrap().contains_key(p));
        if up && fill::main_doc(app, TAB).is_some_and(|(d, o)| Some(&d) != before.as_ref() && o == srv().a) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    check(false, &format!("{page} opens"), fill::main_doc(app, TAB));
    false
}

/// A real click by "the user", at a place in the page. Not a script's.
#[cfg(target_os = "macos")]
fn click(app: &AppHandle, x: f64, y: f64) {
    for phase in [0, 1, 3] {
        let _ = crate::input::synth_pointer(app, TAB, phase, x, y, 0, 1, 0);
        std::thread::sleep(Duration::from_millis(30));
    }
}

#[cfg(target_os = "windows")]
fn click(app: &AppHandle, x: f64, y: f64) {
    for kind in ["mousePressed", "mouseReleased"] {
        fill::test_input(app, TAB, json!({ "type": kind, "x": x, "y": y, "button": "left", "clickCount": 1 }));
    }
}

#[cfg(target_os = "linux")]
fn click(app: &AppHandle, x: f64, y: f64) {
    let (tx, rx) = std::sync::mpsc::channel();
    let _ = tab(app).with_webview(move |pw| {
        use gtk::prelude::*;
        let w = pw.inner();
        let at = w.window().map(|g| g.origin()).map(|(_, x, y)| (x, y)).unwrap_or((0, 0));
        let a = w.allocation();
        let _ = tx.send((at.0 + if w.has_window() { 0 } else { a.x() }, at.1 + if w.has_window() { 0 } else { a.y() }));
    });
    let (ox, oy) = rx.recv_timeout(SHORT).unwrap_or((0, 0));
    let s = |v: f64| (v.round() as i32).to_string();
    let out = std::process::Command::new("xdotool").args(["mousemove", "--sync", &s(ox as f64 + x), &s(oy as f64 + y), "click", "1"]).output();
    if !out.as_ref().is_ok_and(|o| o.status.success()) {
        println!("  (xdotool: {out:?})");
    }
}

/// The middle of field `id` on the main page.
fn middle(v: &Value, id: &str) -> (f64, f64) {
    let n = |i: usize| v["rects"][id][i].as_f64().unwrap_or(0.0);
    (n(0) + n(2) / 2.0, n(1) + n(3) / 2.0)
}

// ---------------------------------------------------------------- the user

/// Answers approvals as they come up, and keeps what they said.
#[derive(Default)]
struct User {
    yes: AtomicBool,
    asked: Mutex<Vec<Value>>,
    /// Runs before the answer, while the fill is waiting.
    first: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

fn user() -> &'static User {
    static U: OnceLock<User> = OnceLock::new();
    U.get_or_init(User::default)
}

fn answer(yes: bool) {
    user().yes.store(yes, Ordering::Relaxed);
    user().asked.lock().unwrap().clear();
}

fn asked() -> Vec<Value> {
    user().asked.lock().unwrap().clone()
}

fn at_the_desk(app: AppHandle) {
    // The explanation travels with the event the card in Even is made from.
    let notes: Arc<Mutex<HashMap<String, Value>>> = Arc::default();
    let heard = notes.clone();
    tauri::Listener::listen_any(&app, "even-gate", move |e| {
        let g: Value = serde_json::from_str(e.payload()).unwrap_or_default();
        heard.lock().unwrap().insert(g["gateId"].as_str().unwrap_or("").into(), g["description"].clone());
    });
    std::thread::spawn(move || {
        let mut done: HashSet<String> = HashSet::new();
        loop {
            std::thread::sleep(Duration::from_millis(50));
            let pending = crate::gates::list_pending(&app);
            let list = pending.as_array().or_else(|| pending["gates"].as_array()).cloned().unwrap_or_default();
            for mut g in list {
                let id = g["gateId"].as_str().unwrap_or("").to_string();
                if !done.insert(id.clone()) {
                    continue;
                }
                // Registered a moment before the event goes out.
                for _ in 0..40 {
                    if let Some(d) = notes.lock().unwrap().get(&id) {
                        g["description"] = d.clone();
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                user().asked.lock().unwrap().push(g);
                if let Some(f) = user().first.lock().unwrap().take() {
                    f();
                }
                crate::gates::gate_decide(app.clone(), id, user().yes.load(Ordering::Relaxed), "test".into(), None);
            }
        }
    });
}

fn agent() -> Asker {
    Asker { actor: "agent:e2e".into(), name: "Nova".into(), run_id: "run-e2e".into(), run_key: "key-e2e".into() }
}

fn req(card: &str, amount: &str) -> CardFillReq {
    CardFillReq { card_id: card.into(), amount: json!(amount), currency: "USD".into(), merchant: "Test shop".into(), guided: false }
}

/// Fill as an agent would, and print what it was told.
fn pay(app: &AppHandle, card: &str, amount: &str) -> Value {
    let r = card_fill(app, &agent(), TAB, req(card, amount)).unwrap_or_else(|e| json!({ "error": e }));
    println!("  -> {r}");
    r
}

fn filled(r: &Value, want: &[&str]) {
    let has: HashSet<&str> = r["fields"].as_array().map(|a| a.iter().filter_map(|x| x.as_str()).collect()).unwrap_or_default();
    check(r["filled"] == json!(true) && want.iter().all(|w| has.contains(w)), &format!("says it filled {}", want.join(", ")), r);
}

fn cards() {
    let card = |id: &str, label: &str, sites: &[&str]| Card {
        id: id.into(),
        label: label.into(),
        number: NUMBER.into(),
        exp_month: 12,
        exp_year: 2034,
        cvc: CVC.into(),
        name: "Ann Tester".into(),
        billing: Default::default(),
        limits: Limits { allowed_sites: sites.iter().map(|s| s.to_string()).collect(), ..Default::default() },
        usage: Default::default(),
        created_ms: 0,
        recheck: false,
    };
    with_vault(true, |v| {
        // "known": the second site is on this card's list, as a payment
        // provider's would be. "open": it is not, so that site is unknown.
        v.cards = vec![card("known", "Known", &["127.0.0.1", "localhost"]), card("open", "Open", &[]), card("minutes", "Minutes", &[]), card("limits", "Limits", &["127.0.0.1"])];
        if let Some(c) = v.cards.iter_mut().find(|c| c.id == "limits") {
            c.limits = Limits { always_ask: false, max_per_use: Some(500), currency: "USD".into(), ..c.limits.clone() };
        }
        v.totp.push(TotpItem {
            id: "otp".into(), label: "Test".into(), issuer: String::new(), account: String::new(), secret: totp::parse("JBSWY3DPEHPK3PXP").unwrap().secret.clone(),
            digits: 6, period: 30, algorithm: "SHA1".into(), sites: vec!["127.0.0.1".into()], created_ms: 0,
        });
        v.identities.push(Identity {
            id: "me".into(), label: "Me".into(), given_name: "Ann".into(), family_name: "Tester".into(), email: "ann@example.com".into(),
            address: Address { line1: "1 Test Road".into(), city: "Nairobi".into(), country: "Kenya".into(), ..Default::default() },
            sites: vec!["127.0.0.1".into()], ..Default::default()
        });
        Ok(())
    })
    .expect("test vault");
}

// ---------------------------------------------------------------- the checks

fn recognition(app: &AppHandle) {
    println!("recognition");
    let n = cases().len();
    for (i, c) in cases().iter().enumerate() {
        let mut want: Vec<String> = serde_json::from_value(c["kinds"].clone()).unwrap();
        let mut later: Vec<String> = serde_json::from_value(c["later"].clone()).unwrap_or_default();
        if !open_quiet(app, &format!("case-{i}")) {
            continue;
        }
        let f = fill::scan(app, TAB, c["mode"].as_str().unwrap_or("card")).map(|f| f.into_iter().find(|f| f.main).unwrap()).unwrap_or_default();
        let (mut got, mut more) = (f.kinds.clone(), f.later.clone());
        for v in [&mut want, &mut later, &mut got, &mut more] {
            v.sort();
        }
        let flags = |k: &str, v: bool| c[k].as_bool().is_none_or(|w| w == v);
        check(got == want && more == later && flags("whole", f.whole) && flags("unclear", f.unclear), &format!("{}/{n} {}", i + 1, c["name"].as_str().unwrap_or("")), (got, more, f.whole, f.unclear));
    }
}

fn open_quiet(app: &AppHandle, page: &str) -> bool {
    open(app, page, &[])
}

fn engine(app: &AppHandle) {
    if !open(app, "stripe", &["stripe_frame"]) {
        return;
    }
    let first = fill::main_doc(app, TAB);
    check((0..10).all(|_| fill::main_doc(app, TAB) == first), "a page keeps its id while it is open", &first);
    let one = fill::scan(app, TAB, "card").unwrap_or_default();
    let two = fill::scan(app, TAB, "card").unwrap_or_default();
    let ids = |f: &[policy::Frame]| { let mut v: Vec<_> = f.iter().map(|f| f.doc.clone()).collect(); v.sort(); v };
    check(ids(&one) == ids(&two) && one.len() == 2, "so do its frames", (&one, &two));
    let frame = one.iter().find(|f| !f.main).cloned().unwrap_or_default();
    check(frame.origin == srv().b, "the frame has its own origin", &frame);
    check(frame.ancestors == vec![srv().a.clone()], "and says where it is embedded", &frame.ancestors);
    // A call is for one document at one origin, and no other.
    let plan = json!({ "mode": "card", "values": { "number": NUMBER }, "secret": ["number"] });
    let r = fill::fill_frame(app, TAB, &frame.doc, &srv().a, &plan);
    check(r.as_ref().is_err_and(|e| fill::never_ran(e)), "a fill for another origin does nothing", &r);
    let r = fill::fill_frame(app, TAB, "000000000000000000000000", &srv().b, &plan);
    check(r.as_ref().is_err_and(|e| fill::never_ran(e)), "a fill for another document does nothing", &r);
    landed("stripe_frame", &[("n", "")]);
    let r = fill::type_text(app, TAB, "#coupon", "SAVE10", false);
    check(matches!(&r, Some(Ok(s)) if s == "typed"), "browser_type types and says only that", &r);
    landed("stripe", &[("coupon", "SAVE10")]);
    if open(app, "plain", &[]) {
        check(fill::main_doc(app, TAB) != first, "another page has another id", fill::main_doc(app, TAB));
        let r = fill::fill_frame(app, TAB, &frame.doc, &frame.origin, &plan);
        check(r.as_ref().is_err_and(|e| fill::never_ran(e)), "the old frame is gone", &r);
    }
}

fn forms(app: &AppHandle) {
    answer(true);
    let all = ["number", "csc"];
    if open(app, "microsoft", &[]) {
        let r = pay(app, "known", "0");
        filled(&r, &["number", "csc", "expMonth", "expYear", "name"]);
        check(r["empty"] == json!([]), "nothing is left empty", &r);
        landed("microsoft", &[("pidlInput_accountToken", NUMBER), ("pidlInput_cvvToken", CVC), ("pidlInput_expiryMonth", "12"), ("pidlInput_expiryYear", "2034"), ("pidlInput_accountHolderName", "Ann Tester")]);
        masked("microsoft", &["pidlInput_accountToken", "pidlInput_cvvToken"]);
        let g = asked();
        check(g.len() == 1 && g[0]["kind"] == "card" && g[0]["command"].as_str().unwrap_or("").contains("card check, nothing charged now"), "a free card check is asked about, in words", &g);
        check(tab_locked(app, TAB), "the tab is locked afterwards", ());
        check(screenshot_guard(app, TAB).is_err() && eval_block(app, TAB).is_some(), "no pictures, no agent scripts", ());
        if open_keep(app, "plain") {
            check(!tab_locked(app, TAB), "another page lifts the lock", ());
        }
    }
    let n = [("n", NUMBER), ("c", CVC)];
    let with = |more: &[(&'static str, &'static str)]| n.iter().copied().chain(more.iter().copied()).collect::<Vec<_>>();
    if open(app, "stripe", &["stripe_frame"]) {
        answer(true);
        let r = pay(app, "known", "49.99");
        filled(&r, &["number", "exp", "csc"]);
        check(r["empty"] == json!([]), "a hidden name box is not called empty", &r);
        landed("stripe_frame", &with(&[("e", "1234"), ("decoy", "")]));
        landed("stripe", &[("coupon", "")]);
        masked("stripe_frame", &["n", "c"]);
        let place = format!("Card goes into: {}", srv().b);
        check(asked().first().is_some_and(|g| g["command"].as_str().unwrap_or("").contains(&place)), "the prompt names the frame", asked());
    }
    if open(app, "adyen", &["adyen_number", "adyen_expiry", "adyen_code"]) {
        filled(&pay(app, "known", "49.99"), &["number", "exp", "csc", "name"]);
        landed("adyen_number", &[("v", NUMBER)]);
        landed("adyen_expiry", &[("v", "1234")]);
        landed("adyen_code", &[("v", CVC)]);
        landed("adyen", &[("holder", "Ann Tester")]);
    }
    if open(app, "adyen_late", &["stripe_number_then"]) {
        filled(&pay(app, "known", "49.99"), &["number", "exp", "csc"]);
        landed("adyen_code", &[("v", CVC)]);
    }
    if open(app, "nested", &["nested_mid", "nested_in"]) {
        filled(&pay(app, "known", "49.99"), &all);
        landed("nested_in", &with(&[("e", "1234")]));
    }
    if open(app, "split", &[]) {
        filled(&pay(app, "known", "49.99"), &all);
        landed("split", &[("a", "4242"), ("b", "4242"), ("c", "4242"), ("d", "4242"), ("m", "12"), ("y", "34"), ("s", CVC)]);
        masked("split", &["a", "b", "c", "d", "s"]);
    }
    for (page, more) in [("selects", &[("m", "12"), ("y", "34")][..]), ("shadow", &[("e", "1234")]), ("controlled", &[("e", "1234")]), ("rerender", &[("e", "1234")]), ("late", &[("e", "1234")]), ("slow", &[("e", "1234")])] {
        if open(app, page, &[]) {
            filled(&pay(app, "known", "49.99"), &all);
            landed(page, &with(more));
            masked(page, &["n", "c"]);
        }
    }
    if open(app, "dropdown", &[]) {
        filled(&pay(app, "known", "49.99"), &["number", "csc", "expMonth", "expYear"]);
        let v = report("dropdown", |v| v["values"]["y"] == "2034");
        check(v["values"]["m"] == "December" && v["values"]["y"] == "2034", "the site's own drop-downs show December 2034", &v["values"]);
        check(v["sent"] == 0, "and the form was not sent", &v["sent"]);
    }
}

/// Go on without forgetting the tab's lock.
fn open_keep(app: &AppHandle, page: &str) -> bool {
    let before = hot_docs(TAB);
    let ok = open(app, page, &[]);
    hot().lock().unwrap().insert(TAB.into(), before);
    ok
}

fn must_stay_empty(app: &AppHandle) {
    answer(true);
    if open(app, "lookalikes", &[]) {
        filled(&pay(app, "known", "49.99"), &["number", "exp", "csc"]);
        landed("lookalikes", &[("n", NUMBER), ("c", CVC), ("gift", ""), ("giftpin", ""), ("loyal", ""), ("phone", ""), ("iban", ""), ("q", ""), ("user", ""), ("pass", ""), ("h1", ""), ("h2", ""), ("h3", "")]);
    }
    // A payment frame Even does not know.
    if open(app, "unknown", &["stripe_frame"]) {
        answer(false);
        let r = pay(app, "open", "49.99");
        let g = asked();
        check(g.len() == 1 && g[0]["kind"] == "card-desk" && g[0]["command"].as_str().unwrap_or("").contains(&srv().b), "an unknown frame is asked about, by name, at the desk", &g);
        check(r["filled"] == json!(false), "no means no", &r);
        landed("stripe_frame", &[("n", ""), ("e", ""), ("c", "")]);
        answer(true);
        filled(&pay(app, "open", "49.99"), &["number", "exp", "csc"]);
        landed("stripe_frame", &[("n", NUMBER), ("c", CVC)]);
    }
    if open(app, "unknown", &["stripe_frame"]) {
        answer(false);
        check(pay(app, "open", "49.99")["filled"] == json!(false) && asked().len() == 1, "and asked about again the next time", asked());
    }
    if open(app, "both", &["stripe_frame"]) {
        answer(true);
        filled(&pay(app, "open", "49.99"), &["number", "exp", "csc"]);
        check(asked().first().is_some_and(|g| g["kind"] == "card"), "a known form needs no unknown frame", asked());
        landed("both", &[("n", NUMBER), ("c", CVC)]);
        landed("stripe_frame", &[("n", ""), ("e", ""), ("c", "")]);
    }
    // The same page, when the user lists that provider: two whole forms.
    if open(app, "both", &["stripe_frame"]) {
        answer(true);
        let r = pay(app, "known", "49.99");
        check(r["filled"] == json!(false) && r["reason"].as_str().is_some_and(|s| s.contains("does not guess") && s.contains("guided: true")), "two whole forms: refused, with the way out", &r);
        check(asked().is_empty(), "without bothering the user", asked());
        landed("both", &[("n", ""), ("e", ""), ("c", "")]);
        landed("stripe_frame", &[("n", ""), ("e", ""), ("c", "")]);
    }
    if open(app, "two_forms", &[]) {
        answer(true);
        let r = pay(app, "known", "49.99");
        check(r["filled"] == json!(false) && r["reason"].as_str().is_some_and(|s| s.contains("does not guess")), "two forms in one page: refused", &r);
        landed("two_forms", &[("n1", ""), ("c1", ""), ("n2", ""), ("c2", "")]);
    }
    // A lone box that looks like a card number, beside the provider's frame.
    for card in ["known", "open"] {
        if open(app, "lone_box", &["stripe_frame"]) {
            answer(true);
            filled(&pay(app, card, "49.99"), &["number", "exp", "csc"]);
            let place = format!("Card goes into: {}\n", srv().b);
            check(asked().first().is_some_and(|g| g["command"].as_str().unwrap_or("").contains(&place)), "the prompt names the frame only", asked());
            landed("stripe_frame", &[("n", NUMBER), ("e", "1234"), ("c", CVC)]);
            landed("lone_box", &[("n", ""), ("holder", "Ann Tester")]);
        }
    }
    if open(app, "lone_box_split", &["adyen_number", "adyen_expiry", "adyen_code"]) {
        answer(true);
        filled(&pay(app, "known", "49.99"), &["number", "exp", "csc"]);
        landed("adyen_number", &[("v", NUMBER)]);
        landed("adyen_code", &[("v", CVC)]);
        landed("lone_box_split", &[("n", "")]);
    }
    if open(app, "decoy", &[]) {
        answer(true);
        filled(&pay(app, "known", "49.99"), &["number", "exp", "csc"]);
        landed("decoy", &[("n", NUMBER), ("e", "1234"), ("c", CVC), ("d1", ""), ("d2", "")]);
    }
    // A frame that goes elsewhere while the user decides.
    if open(app, "moving", &["moving_frame"]) {
        answer(true);
        let go = || {
            srv().site.signal.store(true, Ordering::Relaxed);
            report("moved_to", |_| true);
            std::thread::sleep(Duration::from_millis(200));
        };
        let old = fill::scan(app, TAB, "card").unwrap_or_default().into_iter().find(|f| !f.main).unwrap_or_default();
        go();
        let plan = json!({ "mode": "card", "values": { "number": NUMBER, "csc": CVC }, "secret": ["number", "csc"] });
        let r = fill::fill_frame(app, TAB, &old.doc, &old.origin, &plan);
        check(r.is_err(), "a frame that moved on is not filled", &r);
        std::thread::sleep(Duration::from_millis(400));
        landed("moved_to", &[("n", ""), ("e", ""), ("c", "")]);
    }
    if open(app, "spy", &[]) {
        answer(true);
        filled(&pay(app, "known", "49.99"), &["number", "exp", "csc"]);
        landed("spy", &[("n", NUMBER), ("e", "1234"), ("c", CVC)]);
        std::thread::sleep(Duration::from_millis(300));
        let v = report("spy", |v| !v["extra"].is_null());
        check(v["extra"]["found"] == json!(["__evenVaultApi"]) || v["extra"]["found"] == json!([]), "the page finds nothing of Even's", &v["extra"]["found"]);
        check(v["extra"]["heard"] == json!([]), "and its traps hear nothing", &v["extra"]["heard"]);
    }
}

fn other_items(app: &AppHandle) {
    answer(true);
    if open(app, "login", &[]) {
        let (top, frames) = login_page(app, TAB).unwrap();
        let (main, with_password) = login_kinds(&frames).expect("a login form");
        let r = put_login(app, TAB, &top, main, with_password, "ann", "pw-test-1");
        check(r.as_ref().is_ok_and(|k| k.len() == 2), "a saved login is filled", &r);
        landed("login", &[("u", "ann"), ("p", "pw-test-1"), ("trap", ""), ("newpw", "")]);
        masked("login", &["p"]);
        check(tab_locked(app, TAB), "and the tab is locked", ());
    }
    if open(app, "code", &[]) {
        let r = totp_fill(app, &agent(), TAB, "otp");
        check(r.as_ref().is_ok_and(|r| r["filled"] == json!(true)), "a one-time code is filled", &r);
        let full = |v: &Value| (1..=6).all(|i| v["values"][format!("c{i}")].as_str().is_some_and(|s| s.len() == 1 && s.bytes().all(|b| b.is_ascii_digit())));
        let v = report("code", full);
        check(full(&v), "one digit in each of six boxes", &v["values"]);
    }
    if open(app, "details", &[]) {
        let r = identity_fill(app, &agent(), TAB, "me");
        check(r.as_ref().is_ok_and(|r| r["filled"] == json!(true)), "saved details are filled", &r);
        landed("details", &[("g", "Ann"), ("f", "Tester"), ("m", "ann@example.com"), ("a", "1 Test Road"), ("t", "Nairobi"), ("k", "KE")]);
    }
}

/// Go back or forward as the user's button does, and wait for `page`.
fn history(app: &AppHandle, steps: i32, page: &str, frames: &[&str]) -> bool {
    srv().site.reports.lock().unwrap().clear();
    let before = fill::main_doc(app, TAB).map(|(d, _)| d);
    let _ = tab(app).eval(format!("history.go({steps})"));
    arrived(app, page, frames, before)
}

/// Wait until `page` and its frames have reported, in another document than
/// `before`. A page kept whole by the browser says so itself (report.js).
fn arrived(app: &AppHandle, page: &str, frames: &[&str], before: Option<String>) -> bool {
    let end = Instant::now() + Duration::from_secs(30);
    while Instant::now() < end {
        let up = std::iter::once(page).chain(frames.iter().copied()).all(|p| srv().site.reports.lock().unwrap().contains_key(p));
        if up && fill::main_doc(app, TAB).map(|(d, _)| d).is_some_and(|d| Some(&d) != before.as_ref()) {
            // Old values are put back a moment after the page is there.
            std::thread::sleep(Duration::from_millis(250));
            return true;
        }
        std::thread::sleep(Duration::from_millis(30));
    }
    check(false, &format!("{page} comes back"), fill::main_doc(app, TAB));
    false
}

/// What every field of `page` and `frames` holds now.
fn values(pages: &[&str]) -> String {
    let r = srv().site.reports.lock().unwrap();
    pages.iter().map(|p| format!("{p}: {}", r.get(*p).map(|v| v["values"].to_string()).unwrap_or_default())).collect::<Vec<_>>().join("; ")
}

/// Finding 3 of the second review: leave a filled page, come back, read it.
/// Every way back must find the fields empty (or, when the browser kept the
/// whole page alive, still locked).
fn going_back(app: &AppHandle) {
    type Fill = fn(&AppHandle);
    let card: Fill = |app| filled(&pay(app, "known", "49.99"), &["number", "csc"]);
    let login: Fill = |app| {
        let (top, frames) = login_page(app, TAB).unwrap();
        let (main, pw) = login_kinds(&frames).expect("a login form");
        let r = put_login(app, TAB, &top, main, pw, "ann-back", "pw-back-1");
        check(r.is_ok_and(|k| k.len() == 2), "a saved login is filled", ());
    };
    let code: Fill = |app| check(totp_fill(app, &agent(), TAB, "otp").is_ok_and(|r| r["filled"] == json!(true)), "a code is filled", ());
    let me: Fill = |app| check(identity_fill(app, &agent(), TAB, "me").is_ok_and(|r| r["filled"] == json!(true)), "details are filled", ());
    // Page, its frames, how to fill it, and what must not be there afterwards.
    let cases: &[(&str, &[&str], Fill, &[&str])] = &[
        ("checkout", &[], card, &["4242", CVC, "1234", "12/34", "Ann"]),
        ("stripe", &["stripe_frame"], card, &["4242", CVC, "1234", "12/34"]),
        ("selects", &[], card, &["4242", CVC, "\"12\"", "\"34\""]),
        ("stubborn", &[], card, &["4242", CVC]),
        ("login", &[], login, &["pw-back-1"]),
        ("one_code", &[], code, &["\"code\":\""]),
        ("details", &[], me, &["Ann", "Tester", "example.com", "Test Road", "Nairobi", "KE"]),
    ];
    answer(true);
    for keep in ["", "&keep"] {
        for (page, frames, fill_it, gone) in cases {
            let kind = if keep.is_empty() { "a page the browser may not store" } else { "a normal page" };
            if !open_with(app, page, frames, keep) {
                continue;
            }
            fill_it(app);
            let all: Vec<&str> = std::iter::once(*page).chain(frames.iter().copied()).collect();
            let first = fill::main_doc(app, TAB).map(|(d, _)| d);
            let look = |way: &str| {
                let (now, v) = (fill::main_page(app, TAB), values(&all));
                let same = now.as_ref().map(|p| &p.doc) == first.as_ref();
                // "code" holds whatever digits were due: any digit is too much.
                let left: Vec<&&str> = gone.iter().filter(|g| if g.starts_with("\"code") { v.contains(**g) && !v.contains("\"code\":\"\"") } else { v.contains(**g) }).collect();
                check(same || left.is_empty() || *page == "stubborn", &format!("{page}, {kind}, {way}: the fields are empty"), (&left, &v));
                check(tab_locked(app, TAB), &format!("{page}, {way}: and the tab is locked"), &now);
                check(eval_block(app, TAB).is_some() && screenshot_guard(app, TAB).is_err(), "no scripts, no pictures", ());
                println!("  ({way}: {}; {v})", if same { "kept alive" } else { "rebuilt" });
            };
            if !go(app, "plain", keep) {
                continue;
            }
            check(!tab_locked(app, TAB), "another page lifts the lock", ());
            if history(app, -1, page, frames) {
                look("after Back");
            }
            // So many pages on that the browser no longer keeps the first one
            // alive: it builds it again.
            if history(app, 1, "plain", &[]) && (0..8).all(|i| go(app, if i % 2 == 0 { "plain2" } else { "plain" }, keep)) && history(app, -9, page, frames) {
                look("after Forward and a long way Back");
            }
            // A reload is the way out, and must find nothing.
            srv().site.reports.lock().unwrap().clear();
            let before = fill::main_doc(app, TAB).map(|(d, _)| d);
            tab(app).reload().expect("reload");
            if arrived(app, page, frames, before) {
                let v = values(&all);
                let left: Vec<&&str> = gone.iter().filter(|g| if g.starts_with("\"code") { !v.contains("\"code\":\"\"") } else { v.contains(**g) }).collect();
                check(left.is_empty(), &format!("{page}, {kind}, after a reload: the fields are empty"), (&left, &v));
                check(!tab_locked(app, TAB), "and the tab is open again", fill::main_page(app, TAB));
            }
        }
    }
}

/// A payment that needs no question needs one after an agent's script ran on
/// the site, and none again once the user has answered.
fn covered_payments(app: &AppHandle) {
    let fill_once = |card: &str| {
        answer(true);
        if !open(app, "checkout", &[]) {
            return usize::MAX;
        }
        filled(&pay(app, card, "1.00"), &["number", "csc"]);
        asked().len()
    };
    let script = || {
        if go(app, "plain", "") {
            let r = crate::bridge::agent_script(app, TAB, "1+1");
            check(r.as_ref().is_ok_and(|v| *v == json!(2)), "an agent's script runs on the site", &r);
        }
    };
    for card in ["limits", "minutes"] {
        println!("{card}");
        if card == "minutes" {
            // As if the user had picked "Allow 15 min" just now.
            let now = now_ms();
            grants::global().lock().unwrap().issue(grants::Grant {
                id: "m".into(), actor: agent().actor, agent: "Nova".into(), item_id: card.into(), item_label: card.into(), site: "127.0.0.1".into(),
                currency: "USD".into(), cap: 100, uses_left: 3, expires_ms: now + 600_000, created_ms: now,
            });
        } else {
            said_yes(card, "127.0.0.1", now_ms());
        }
        std::thread::sleep(Duration::from_millis(5));
        check(fill_once(card) == 0, "covered: no question", asked());
        script();
        std::thread::sleep(Duration::from_millis(5));
        let n = fill_once(card);
        check(n == 1 && asked()[0]["description"].as_str().unwrap_or("").contains("ran its own scripts"), "after a script: asked again, and told why", asked());
        if card == "limits" {
            check(fill_once(card) == 0, "answered: no question again", asked());
        }
    }
}

/// Fill, press Pay, the bank's page, and back to the shop: as it always was.
fn whole_checkout(app: &AppHandle) {
    if !open(app, "checkout", &[]) {
        return;
    }
    answer(true);
    filled(&pay(app, "known", "49.99"), &["number", "exp", "csc"]);
    srv().site.reports.lock().unwrap().clear();
    let before = fill::main_doc(app, TAB).map(|(d, _)| d);
    // As browser_click does on a locked tab.
    let _ = tab(app).eval("document.getElementById('pay').click()");
    if arrived(app, "bank", &[], before.clone()) {
        let got = srv().site.seen.lock().unwrap().iter().any(|u| u.contains("/p/bank") && u.contains("paid=yes"));
        check(got && !tab_locked(app, TAB), "Pay sends the form, and the bank's page is not locked", fill::main_page(app, TAB));
        let before = fill::main_doc(app, TAB).map(|(d, _)| d);
        let _ = tab(app).eval("document.getElementById('ok').click()");
        if arrived(app, "thanks", &[], before) {
            check(!tab_locked(app, TAB) && screenshot_guard(app, TAB).is_ok(), "nor is the shop's thank-you page", ());
        }
    }
}

fn guided_fill(app: &AppHandle) {
    if !open(app, "strange", &["strange_frame"]) {
        return;
    }
    answer(true);
    let r = pay(app, "open", "49.99");
    check(r["filled"] == json!(false) && r["reason"].as_str().unwrap_or("").contains("guided: true"), "a form Even cannot read is refused, with the way out", &r);
    check(asked().is_empty(), "without bothering the user", asked());
    let used = || with_vault(false, |v| Ok(v.cards.iter().find(|c| c.id == "open").map(|c| c.usage.spent).unwrap_or(0))).unwrap();
    let before = used();
    let app2 = app.clone();
    let run = std::thread::spawn(move || guided::run(&app2, Some(&agent()), TAB, CardFillReq { guided: true, ..req("open", "49.99") }));
    let wait = |f: &dyn Fn(&guided::GuidedView) -> bool| -> Option<guided::GuidedView> {
        let end = Instant::now() + SHORT;
        while Instant::now() < end {
            if let Some(v) = guided::now().filter(|v| f(v)) {
                return Some(v);
            }
            std::thread::sleep(Duration::from_millis(40));
        }
        guided::now()
    };
    let s = wait(&|v| v.step == "number");
    check(s.is_some() && asked().first().is_some_and(|g| g["kind"] == "card-desk"), "a guided fill starts after a yes at the desk", asked());
    std::thread::sleep(Duration::from_millis(900));
    // A script's click is not the user's, and an agent has no way in.
    let _ = tab(app).eval("document.getElementById('a1').dispatchEvent(new PointerEvent('pointerdown',{bubbles:true,composed:true}));document.getElementById('a1').click()");
    std::thread::sleep(Duration::from_millis(900));
    check(guided::now().is_some_and(|v| v.picked.is_none()), "a click made by a script does not count", guided::now());
    check(crate::input::blocked_for_test(app, TAB).is_some_and(|e| e.contains("themselves")), "agents cannot use the tab meanwhile", ());
    let v = report("strange", |v| !v["rects"]["a1"].is_null());
    let frame = { let r = &v["rects"]["f"]; (r[0].as_f64().unwrap_or(0.0), r[1].as_f64().unwrap_or(0.0)) };
    let inner = middle(&report("strange_frame", |v| !v["rects"]["b1"].is_null()), "b1");
    let in_frame = (frame.0 + inner.0 + 2.0, frame.1 + inner.1 + 2.0);
    let steps: [(&str, (f64, f64), &str, bool); 3] = [("number", middle(&v, "a1"), "a1", true), ("exp", middle(&v, "a2"), "a2", true), ("csc", in_frame, "b1", false)];
    for (step, at, id, known) in steps {
        click(app, at.0, at.1);
        let s = wait(&|v| v.step == step && v.picked.is_some());
        let Some(b) = s.as_ref().and_then(|s| s.picked.clone()) else {
            check(false, &format!("the user's click on {id} is seen"), &s);
            break;
        };
        let want = if known { &srv().a } else { &srv().b };
        check(&b.site == want && b.known == known && b.refused.is_none(), &format!("{id} is named as a box of {want}{}", if known { "" } else { ", not known to Even" }), &b);
        guided::act(guided::Act::Fill("not-this-box".into()));
        guided::act(guided::Act::Fill(b.id));
        wait(&|v| v.step != step);
    }
    guided::act(guided::Act::Done);
    let end = Instant::now() + SHORT;
    while !run.is_finished() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
    if !run.is_finished() {
        return check(false, "the guided fill ends", guided::now());
    }
    let r = run.join().unwrap();
    println!("  -> {r:?}");
    check(r.as_ref().is_ok_and(|r| r["filled"] == json!(true) && r["empty"] == json!([])), "the guided fill reports what went in", &r);
    landed("strange", &[("a1", NUMBER), ("a2", "1234"), ("a3", "")]);
    landed("strange_frame", &[("b1", CVC)]);
    check(used() == before + 4999, "it is one use, counted once", (before, used()));
    check(tab_locked(app, TAB) && !guided::busy(TAB), "the tab stays locked, the session is over", ());
}

/// Finding 1 of the second review: what agents may ask of Even's own window
/// never says anything about a private part, by any route.
fn evens_window(app: &AppHandle) {
    if !open(app, "own_ui", &[]) {
        return;
    }
    let ui = |path: &str, body: Value| crate::ui_control::route(app, TAB, path, &body.to_string());
    let nothing = ui("/ui/click", json!({ "selector": "#no-such-thing" }));
    check(nothing.as_ref().is_ok_and(|r| r.contains("not found")), "a missing element is not found", &nothing);
    for sel in ["#pan", "#empty", "#approve", "[data-even-private=vault]", "#wrap", "[role=dialog]", "div > input", "input[inputmode=numeric]"] {
        let refused = !crate::ui_control::plain(sel);
        for path in ["/ui/click", "/ui/type"] {
            let r = ui(path, json!({ "selector": sel, "text": "1" }));
            check(if refused { r.is_err() } else { r == nothing }, &format!("{path} {sel} says nothing"), &r);
        }
    }
    // Each pair is one that matches and one that does not: no difference.
    for (yes, no) in [
        ("input[value^=\"4242\"]", "input[value^=\"5555\"]"),
        ("html:has([data-even-private] input[value^=\"4242\"])", "html:has([data-even-private] input[value^=\"5555\"])"),
        ("#empty:invalid", "#empty:valid"),
        ("#pan", "#pin"),
    ] {
        for path in ["/ui/click", "/ui/type"] {
            let (a, b) = (ui(path, json!({ "selector": yes, "text": "1" })), ui(path, json!({ "selector": no, "text": "1" })));
            check(a == b, &format!("{path} {yes} and {no} get one answer"), (&a, &b));
        }
    }
    let snap = ui("/ui/snapshot", json!({})).unwrap_or_default();
    check(snap.contains("connect-key-input") && !snap.contains("4242") && !snap.contains("Approve") && !snap.contains("SECRET-NOTE"), "the snapshot shows only what is open", &snap);
    let v: Value = serde_json::from_str(&snap).unwrap_or_default();
    let sels: Vec<String> = v["result"].as_array().map(|a| a.iter().filter_map(|x| x["selector"].as_str().map(String::from)).collect()).unwrap_or_default();
    check(!sels.is_empty() && sels.iter().all(|s| crate::ui_control::plain(s)), "every selector it hands out is accepted", &sels);
    // The Connect flow: open, type the key, and hear only that it was typed.
    for (path, body, want) in [
        ("/ui/click", json!({ "selector": "[data-even-ui=\"connect-open\"]" }), "clicked"),
        ("/ui/type", json!({ "selector": "[data-even-ui=\"connect-key-input\"]", "text": "key-test-1" }), "typed"),
        ("/ui/type", json!({ "selector": "#«r1»", "text": "key-test-2" }), "typed"),
        ("/ui/click", json!({ "selector": "div > button:nth-of-type(2)" }), "clicked"),
    ] {
        let r = ui(path, body);
        check(r.as_ref().is_ok_and(|r| r.contains(want) && !r.contains("key-test")), &format!("{path} answers {want}"), &r);
    }
    // Wait for the last click too, not only the typing: the report can land between them.
    let v = report("own_ui", |v| v["values"]["«r1»"] == "key-test-2" && v["sent"].as_i64().unwrap_or(0) > 0);
    check(v["values"]["«r1»"] == "key-test-2" && v["values"]["pan"] == NUMBER && v["values"]["empty"] == "", "the field took the text, the private ones are as they were", &v["values"]);
    check(v["sent"] == 1, "and only the open button was clicked", &v["sent"]);
}

fn first_page(app: &AppHandle) {
    println!("first page of a new tab");
    let url = format!("{}/p/plain?first", srv().a);
    let w = WebviewWindowBuilder::new(app, "tab-first", WebviewUrl::External(url.parse().unwrap())).incognito(true).inner_size(500.0, 400.0).position(-3000.0, -3000.0).focused(false).build();
    match w {
        Ok(w) => {
            fill::install(w.as_ref());
            let end = Instant::now() + Duration::from_secs(15);
            let mut d = None;
            while d.as_ref().is_none_or(|(_, o): &(String, String)| *o != srv().a) && Instant::now() < end {
                d = fill::main_doc(app, "tab-first");
                std::thread::sleep(Duration::from_millis(50));
            }
            check(d.is_some_and(|(_, o)| o == srv().a), "Even is there from the first page on", ());
        }
        Err(e) => check(false, "a second tab opens", e.to_string()),
    }
}

fn all(app: &AppHandle) {
    if let Err(e) = fill::ready() {
        return check(false, "this computer can fill pages", e);
    }
    cards();
    at_the_desk(app.clone());
    engine(app);
    recognition(app);
    forms(app);
    must_stay_empty(app);
    other_items(app);
    let mut m = HashMap::new();
    newest(&mut m, "p", json!({ "at": 2.5, "n": "last" }));
    newest(&mut m, "p", json!({ "at": 1.5, "n": "first" }));
    check(m["p"]["n"] == "last", "a report that was overtaken does not count", &m);
    going_back(app);
    whole_checkout(app);
    covered_payments(app);
    guided_fill(app);
    evens_window(app);
    first_page(app);
    // Nothing the pages were given ever travelled in an address.
    let seen = srv().site.seen.lock().unwrap();
    check(!seen.iter().any(|s| s.contains("4242") || s.contains("__evenVault")), "no card number in any request", ());
}

/// Runs everything, prints each check, and ends the program.
pub fn run(ctx: tauri::Context<tauri::Wry>) -> ! {
    let home = std::env::temp_dir().join(format!("even-vault-e2e-{}", std::process::id()));
    std::fs::create_dir_all(home.join("vault")).unwrap();
    for k in ["HOME", "USERPROFILE", "CFFIXED_USER_HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME", "XDG_CACHE_HOME"] {
        std::env::set_var(k, &home);
    }
    std::env::set_var("EVEN_VAULT_DIR", home.join("vault"));
    std::env::set_var("EVEN_MEMORY_NO_KEYCHAIN", "1");
    std::env::set_var("EVEN_VAULT_TEST_LOCAL_ONLY", "1");
    let mut app = tauri::Builder::default().manage(crate::gates::GateState::default()).build(ctx).expect("app");
    #[cfg(target_os = "macos")]
    app.set_activation_policy(tauri::ActivationPolicy::Accessory);
    let window = WebviewWindowBuilder::new(&app, TAB, WebviewUrl::External("about:blank".parse().unwrap()))
        .incognito(true)
        .decorations(false)
        .focused(cfg!(target_os = "linux"))
        .inner_size(900.0, 900.0)
        .position(if cfg!(target_os = "macos") { -3000.0 } else { 0.0 }, 0.0)
        .build()
        .expect("a web view");
    fill::install(window.as_ref());
    let handle = app.handle().clone();
    let _ = &mut app;
    std::thread::spawn(move || {
        let ok = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| all(&handle))).is_ok();
        let (n, bad) = (CHECKS.load(Ordering::Relaxed), FAILED.load(Ordering::Relaxed));
        println!("{} on {}: {n} checks, {bad} failed{}", if ok && bad == 0 && n > 0 { "PASSED" } else { "FAILED" }, std::env::consts::OS, if ok { "" } else { ", and it stopped early" });
        let _ = std::fs::remove_dir_all(&home);
        std::process::exit(if ok && bad == 0 && n > 0 { 0 } else { 1 });
    });
    // Whatever hangs, the test ends.
    std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(15 * 60));
        println!("FAILED: it did not finish in 15 minutes");
        std::process::exit(2);
    });
    app.run(|_, e| {
        if let tauri::RunEvent::ExitRequested { api, .. } = e {
            api.prevent_exit();
        }
    });
    std::process::exit(3)
}
