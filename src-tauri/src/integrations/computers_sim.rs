//! Even Computer backends that are not QEMU virtual machines:
//! - iOS: Apple's iOS Simulator (Xcode, macOS only) driven with `simctl` plus
//!   Meta's open-source `idb` (taps, swipes, text, accessibility tree, and an
//!   MJPEG video stream for the pane).
//! - Android: Google's Android Emulator (itself QEMU) with open-source AOSP
//!   system images, driven with `adb`.
//!
//! `computers.rs` owns the shared model (config, phases, tools); it dispatches
//! here on `ComputerConfig.kind`.

use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// Like `run`, but kills the command after `secs` (idb can hang forever on an
/// unsupported runtime; an agent must get an error instead).
fn run_timeout(bin: &str, args: &[&str], secs: u64) -> Result<String, String> {
    let mut child = crate::proc::command(bin)
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .map_err(|e| format!("{bin}: {e}"))?;
    let mut so = child.stdout.take().ok_or("no stdout")?;
    let mut se = child.stderr.take().ok_or("no stderr")?;
    let t1 = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = so.read_to_end(&mut b);
        b
    });
    let t2 = std::thread::spawn(move || {
        let mut b = Vec::new();
        let _ = se.read_to_end(&mut b);
        b
    });
    let deadline = Instant::now() + Duration::from_secs(secs);
    let status = loop {
        match child.try_wait().map_err(|e| e.to_string())? {
            Some(st) => break st,
            None if Instant::now() > deadline => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "{} timed out after {secs}s (this iOS runtime may not support it; beta runtimes often don't)",
                    Path::new(bin).file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default()
                ));
            }
            None => std::thread::sleep(Duration::from_millis(50)),
        }
    };
    let out = String::from_utf8_lossy(&t1.join().unwrap_or_default()).trim().to_string();
    let err = String::from_utf8_lossy(&t2.join().unwrap_or_default()).trim().to_string();
    if status.success() {
        Ok(out)
    } else {
        Err(if err.is_empty() { format!("{bin} failed") } else { err })
    }
}

fn run(bin: &str, args: &[&str]) -> Result<String, String> {
    let out = crate::proc::command(bin).args(args).output().map_err(|e| format!("{bin}: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        let e = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(if e.is_empty() { format!("{bin} failed") } else { e })
    }
}

// =====================================================================
// iOS Simulator
// =====================================================================

pub fn xcrun() -> Option<String> {
    if std::env::consts::OS != "macos" {
        return None;
    }
    crate::agents::resolve_bin("xcrun")
}

pub fn idb() -> Option<String> {
    crate::agents::resolve_bin("idb")
}

/// Whether iOS computers can be made here, and why not if they can't.
pub fn ios_status() -> Value {
    let Some(x) = xcrun() else {
        return json!({ "available": false, "reason": "iOS Simulator needs a Mac with Xcode." });
    };
    // Asked every few seconds while the Computers list is open; which iOS
    // versions are installed changes only in Xcode.
    static SEEN: Mutex<Option<(Instant, Vec<String>)>> = Mutex::new(None);
    let runtimes = {
        let mut g = SEEN.lock().unwrap_or_else(|e| e.into_inner());
        match g.as_ref().filter(|(t, _)| t.elapsed() < Duration::from_secs(60)) {
            Some((_, names)) => names.clone(),
            None => {
                let names: Vec<String> = ios_runtimes(&x).into_iter().map(|r| r.0).collect();
                // "None yet" is asked again at once, so a new install shows up.
                *g = (!names.is_empty()).then(|| (Instant::now(), names.clone()));
                names
            }
        }
    };
    if runtimes.is_empty() {
        return json!({ "available": false, "reason": "No iOS Simulator runtime installed. Install one in Xcode > Settings > Components." });
    }
    let has_idb = idb().is_some() && crate::agents::resolve_bin("idb_companion").is_some();
    json!({
        "available": true,
        "runtimes": runtimes,
        "idb": has_idb,
        "reason": if has_idb { "" } else { "Install idb for taps and typing: brew install facebook/fb/idb-companion && pip3 install fb-idb" },
    })
}

/// (name, identifier, iPhone device types) for each available iOS runtime,
/// newest version first.
fn ios_runtimes(xcrun: &str) -> Vec<(String, String, Vec<(String, String)>)> {
    let Ok(out) = run(xcrun, &["simctl", "list", "runtimes", "-j"]) else {
        return vec![];
    };
    let v: Value = serde_json::from_str(&out).unwrap_or(Value::Null);
    let mut rs: Vec<(bool, Vec<u32>, String, String, Vec<(String, String)>)> = v["runtimes"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|r| r["isAvailable"].as_bool() == Some(true) && r["platform"].as_str().unwrap_or("iOS") == "iOS")
        .filter(|r| r["name"].as_str().unwrap_or("").starts_with("iOS"))
        .map(|r| {
            let ver: Vec<u32> = r["version"].as_str().unwrap_or("0").split('.').filter_map(|p| p.parse().ok()).collect();
            let devs = r["supportedDeviceTypes"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter(|d| d["name"].as_str().unwrap_or("").starts_with("iPhone"))
                .map(|d| (d["name"].as_str().unwrap_or("").to_string(), d["identifier"].as_str().unwrap_or("").to_string()))
                .collect();
            // Newest iOS first. Release builds (22G86) win ties over seeds
            // (24A5423a) of the same version.
            let build = r["buildversion"].as_str().unwrap_or("");
            let release = !build.chars().last().map(|c| c.is_ascii_lowercase()).unwrap_or(false);
            (release, ver, r["name"].as_str().unwrap_or("").to_string(), r["identifier"].as_str().unwrap_or("").to_string(), devs)
        })
        .collect();
    rs.sort_by(|a, b| (&b.1, b.0).cmp(&(&a.1, a.0)));
    rs.into_iter().map(|(_, _, n, i, d)| (n, i, d)).collect()
}

/// Pick a modern iPhone the runtime supports (the newest Pro Max if possible).
fn pick_iphone(devs: &[(String, String)]) -> Option<(String, String)> {
    let score = |n: &str| -> (u32, u32) {
        let num: u32 = n.split_whitespace().nth(1).and_then(|s| s.parse().ok()).unwrap_or(0);
        let pro = if n.ends_with(" Pro Max") { 2 } else { u32::from(n.ends_with(" Pro")) };
        (num, pro)
    };
    devs.iter().max_by_key(|(n, _)| score(n)).cloned()
}

/// Create a simulator; returns (udid, description). `runtime` may name a
/// version ("18.6") to pin it; default is the newest installed.
pub fn ios_create(name: &str, runtime: Option<&str>) -> Result<(String, String), String> {
    let x = xcrun().ok_or("iOS Simulator needs a Mac with Xcode")?;
    let rts = ios_runtimes(&x);
    let rt = match runtime {
        Some(want) => rts.iter().find(|r| r.0.contains(want)).ok_or(format!("no iOS runtime matching '{want}'"))?,
        None => rts.first().ok_or("no iOS Simulator runtime installed")?,
    };
    let (dev_name, dev_id) = pick_iphone(&rt.2).ok_or("runtime supports no iPhone")?;
    let udid = run(&x, &["simctl", "create", name, &dev_id, &rt.1])?;
    Ok((udid.trim().to_string(), format!("{dev_name}, {}", rt.0)))
}

pub fn ios_booted(udid: &str) -> bool {
    booted_udids().contains(udid)
}

/// The simulators that are on, from one `simctl` call.
fn booted_udids() -> HashSet<String> {
    let Some(x) = xcrun() else { return HashSet::new() };
    run(&x, &["simctl", "list", "devices", "-j"])
        .ok()
        .and_then(|o| serde_json::from_str::<Value>(&o).ok())
        .map(|v| booted_in(&v))
        .unwrap_or_default()
}

fn booted_in(v: &Value) -> HashSet<String> {
    v["devices"]
        .as_object()
        .into_iter()
        .flatten()
        .flat_map(|(_, list)| list.as_array().into_iter().flatten())
        .filter(|d| d["state"] == "Booted")
        .filter_map(|d| d["udid"].as_str().map(String::from))
        .collect()
}

/// How long one answer serves the polled computer list. Shorter than its 4 s
/// poll, so each poll asks once, however many iOS computers there are.
const BOOTED_FRESH: Duration = Duration::from_secs(2);
static BOOTED: Mutex<Option<(Instant, HashSet<String>)>> = Mutex::new(None);

/// `ios_booted` for the polled list. Anything that acts on the answer uses
/// `ios_booted`, which always asks.
pub fn ios_booted_polled(udid: &str) -> bool {
    let mut g = BOOTED.lock().unwrap_or_else(|e| e.into_inner());
    if !g.as_ref().is_some_and(|(t, _)| t.elapsed() < BOOTED_FRESH) {
        *g = Some((Instant::now(), booted_udids()));
    }
    g.as_ref().is_some_and(|(_, on)| on.contains(udid))
}

/// A simulator was started or stopped: the next poll asks again.
fn forget_booted() {
    *BOOTED.lock().unwrap_or_else(|e| e.into_inner()) = None;
}

pub fn ios_boot(udid: &str) -> Result<(), String> {
    let x = xcrun().ok_or("Xcode not found")?;
    if !ios_booted(udid) {
        run(&x, &["simctl", "boot", udid])?;
    }
    // Wait until SpringBoard is up so the first screenshot is not black.
    let _ = run(&x, &["simctl", "bootstatus", udid, "-b"]);
    forget_booted();
    // A companion left over from the previous boot cannot send input.
    reset_companion(udid);
    // Warm up input in the background: the simulator's HID service starts
    // lazily and makes the first tap wait ~20s. A tap on the status bar's top
    // corner does nothing visible.
    if let Some(i) = idb() {
        let u = udid.to_string();
        std::thread::spawn(move || {
            let _ = run_timeout(&i, &["ui", "tap", "2", "2", "--udid", &u], 60);
        });
    }
    Ok(())
}

pub fn ios_shutdown(udid: &str) -> Result<(), String> {
    stop_stream(udid);
    let x = xcrun().ok_or("Xcode not found")?;
    if ios_booted(udid) {
        run(&x, &["simctl", "shutdown", udid])?;
    }
    forget_booted();
    reset_companion(udid);
    Ok(())
}

/// Drop idb's companion for this device. idb keeps one companion per device
/// running across simulator reboots, and after a reboot its input connection
/// is dead: every tap, swipe and key fails with "The dtuhidd connection ... has
/// been invalidated". The next idb call starts a fresh companion (~7s).
fn reset_companion(udid: &str) {
    if let Some(i) = idb() {
        let _ = run_timeout(&i, &["disconnect", udid], 10);
    }
    #[cfg(unix)]
    {
        let _ = std::process::Command::new("pkill")
            .args(["-f", &format!("idb_companion --udid {udid}")])
            .status();
    }
}

fn stale_companion(err: &str) -> bool {
    err.contains("has been invalidated") || err.contains("Failed to connect to companion")
}

pub fn ios_delete(udid: &str) -> Result<(), String> {
    let _ = ios_shutdown(udid);
    let x = xcrun().ok_or("Xcode not found")?;
    run(&x, &["simctl", "delete", udid]).map(|_| ())
}

pub fn ios_screenshot(udid: &str, tmp: &Path) -> Result<Vec<u8>, String> {
    let x = xcrun().ok_or("Xcode not found")?;
    run(&x, &["simctl", "io", udid, "screenshot", "--type=png", &tmp.to_string_lossy()])?;
    let b = std::fs::read(tmp).map_err(|e| e.to_string());
    let _ = std::fs::remove_file(tmp);
    b
}

/// Screen size in points of the CURRENT interface orientation (idb taps in
/// points; screenshots are in pixels). Cached briefly: it flips on rotation.
fn ios_points(udid: &str) -> Result<(f64, f64), String> {
    static CACHE: OnceLock<Mutex<HashMap<String, (Instant, (f64, f64))>>> = OnceLock::new();
    let m = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some((t, v)) = m.lock().unwrap_or_else(|e| e.into_inner()).get(udid) {
        if t.elapsed() < Duration::from_millis(1500) {
            return Ok(*v);
        }
    }
    let tree = ios_ui_tree(udid)?;
    let f = tree.as_array().and_then(|a| a.first()).map(|e| e["frame"].clone()).unwrap_or(Value::Null);
    let (w, h) = (f["width"].as_f64().unwrap_or(0.0), f["height"].as_f64().unwrap_or(0.0));
    if w <= 0.0 || h <= 0.0 {
        return Err("could not read the simulator screen size".into());
    }
    m.lock().unwrap_or_else(|e| e.into_inner()).insert(udid.to_string(), (Instant::now(), (w, h)));
    Ok((w, h))
}

/// Turn the simulated iPhone (portrait | landscape_left | landscape_right).
/// Apps that support it rotate; the Home Screen stays portrait, like a real iPhone.
pub fn ios_rotate(udid: &str, o: &str) -> Result<(), String> {
    let i = idb().ok_or("idb is not installed (brew install facebook/fb/idb-companion && pip3 install fb-idb)")?;
    let v = match o {
        "landscape_left" => "LANDSCAPE_LEFT",
        "landscape_right" => "LANDSCAPE_RIGHT",
        _ => "PORTRAIT",
    };
    match run_timeout(&i, &["rotation", v, "--udid", udid], 30) {
        Err(e) if stale_companion(&e) => {
            reset_companion(udid);
            run_timeout(&i, &["rotation", v, "--udid", udid], 30).map(|_| ())
        }
        r => r.map(|_| ()),
    }
}

/// The last line of what a tool said is the reason; the first is its log prefix.
fn tree_not_ready(said: &str) -> String {
    let why = said.lines().map(str::trim).filter(|l| !l.is_empty()).next_back().unwrap_or("no answer");
    format!("The phone cannot list what is on its screen yet ({why}). Try again in a few seconds, or use a screenshot")
}

pub fn ios_ui_tree(udid: &str) -> Result<Value, String> {
    let i = idb().ok_or("idb is not installed (brew install facebook/fb/idb-companion && pip3 install fb-idb)")?;
    // Right after boot the accessibility service reports "no frontmost
    // application" for a few seconds: retry that, fail fast on anything else.
    let mut last = String::new();
    for attempt in 0..6 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(2500));
        }
        match run_timeout(&i, &["ui", "describe-all", "--udid", udid, "--json"], 30) {
            Ok(out) => match serde_json::from_str::<Value>(&out) {
                Ok(v) => return Ok(with_centers(v)),
                Err(_) => last = out,
            },
            Err(e) => last = e,
        }
        // A helper left from before the last boot fails every time: start anew, once.
        if attempt == 0 && (stale_companion(&last) || last.contains("Exception thrown in main")) {
            reset_companion(udid);
            continue;
        }
        if !(last.contains("frontmost") || last.contains("accessibility service") || last.contains("Expecting")) {
            break;
        }
    }
    Err(tree_not_ready(&last))
}

/// Add `center: {x, y}` (points) to every element, ready for
/// even_computer_click with units:"points".
fn with_centers(mut v: Value) -> Value {
    if let Some(a) = v.as_array_mut() {
        for e in a {
            let f = &e["frame"];
            if let (Some(x), Some(y), Some(w), Some(h)) =
                (f["x"].as_f64(), f["y"].as_f64(), f["width"].as_f64(), f["height"].as_f64())
            {
                e["center"] = json!({ "x": (x + w / 2.0).round(), "y": (y + h / 2.0).round() });
            }
        }
    }
    v
}

fn idb_ui(udid: &str, args: &[&str]) -> Result<(), String> {
    let i = idb().ok_or("idb is not installed (brew install facebook/fb/idb-companion && pip3 install fb-idb)")?;
    let mut a = vec!["ui"];
    a.extend_from_slice(args);
    a.extend_from_slice(&["--udid", udid]);
    // The first HID call after boot waits for dtuhidd to start (~20s on iOS 27).
    match run_timeout(&i, &a, 45) {
        // A stale companion (the simulator restarted under it, e.g. from Xcode
        // or after a Mac restart): replace it once and retry.
        Err(e) if stale_companion(&e) => {
            reset_companion(udid);
            run_timeout(&i, &a, 45).map(|_| ())
        }
        r => r.map(|_| ()),
    }
}

/// HID usage codes for the keys agents name most.
fn hid_key(name: &str) -> Option<u32> {
    let n = name.trim().to_lowercase();
    Some(match n.as_str() {
        "enter" | "return" | "ret" => 40,
        "esc" | "escape" => 41,
        "backspace" | "delete" | "del" => 42,
        "tab" => 43,
        "space" => 44,
        "right" | "arrowright" => 79,
        "left" | "arrowleft" => 80,
        "down" | "arrowdown" => 81,
        "up" | "arrowup" => 82,
        _ if n.len() == 1 && n.as_bytes()[0].is_ascii_lowercase() => 4 + u32::from(n.as_bytes()[0] - b'a'),
        _ => return None,
    })
}

/// Mouse/keyboard for iOS. Coordinates are screenshot PIXELS (like every
/// other computer) and are converted to points here, unless the caller sends
/// `units: "points"` (straight from ui_tree frames).
pub fn ios_input(udid: &str, spec: &super::computers::InputSpec, px_size: (u32, u32), orientation: &str) -> Result<String, String> {
    let (pw, ph) = ios_points(udid)?;
    // units:"frame" / "frame_wide" = fractions (0..1) of the stream frame the
    // pane shows (tall / wide). The stream follows the app's orientation, so
    // they map straight to the app's points; a frame that is still the other
    // way (the stream lags a rotation) holds the app sideways.
    if matches!(spec.units.as_deref(), Some("frame") | Some("frame_wide")) {
        let sideways = (spec.units.as_deref() == Some("frame_wide")) != (pw > ph);
        let conv = |a: f64, b: f64| -> (f64, f64) {
            match (sideways, orientation) {
                (true, "landscape_right") => ((1.0 - b) * pw, a * ph),
                (true, _) => (b * pw, (1.0 - a) * ph),
                _ => (a * pw, b * ph),
            }
        };
        let mut s2 = spec.clone();
        if let (Some(x), Some(y)) = (spec.x, spec.y) {
            let (u, v) = conv(x, y);
            s2.x = Some(u);
            s2.y = Some(v);
        }
        if let (Some(x), Some(y)) = (spec.to_x, spec.to_y) {
            let (u, v) = conv(x, y);
            s2.to_x = Some(u);
            s2.to_y = Some(v);
        }
        s2.units = Some("points".into());
        return ios_input(udid, &s2, px_size, orientation);
    }
    // Points (what ui_tree reports) go to idb unchanged; pixels are scaled.
    let (sx, sy) = if spec.units.as_deref() == Some("points") {
        (1.0, 1.0)
    } else {
        (
            if px_size.0 > 0 { pw / px_size.0 as f64 } else { 1.0 / 3.0 },
            if px_size.1 > 0 { ph / px_size.1 as f64 } else { 1.0 / 3.0 },
        )
    };
    let pt = |x: Option<f64>, y: Option<f64>| -> Option<(String, String)> {
        Some((format!("{:.0}", x? * sx), format!("{:.0}", y? * sy)))
    };
    match spec.action.as_str() {
        "click" | "double_click" => {
            let (x, y) = pt(spec.x, spec.y).ok_or("click needs x and y")?;
            idb_ui(udid, &["tap", &x, &y])?;
            if spec.action == "double_click" {
                idb_ui(udid, &["tap", &x, &y])?;
            }
            Ok(format!("tapped {x},{y} (points)"))
        }
        "long_press" => {
            let (x, y) = pt(spec.x, spec.y).ok_or("long_press needs x and y")?;
            idb_ui(udid, &["tap", &x, &y, "--duration", "1.0"])?;
            Ok("long-pressed".into())
        }
        "drag" => {
            let (x, y) = pt(spec.x, spec.y).ok_or("drag needs x and y")?;
            let (tx, ty) = pt(spec.to_x, spec.to_y).ok_or("drag needs to_x and to_y")?;
            idb_ui(udid, &["swipe", &x, &y, &tx, &ty, "--duration", "0.4"])?;
            Ok("swiped".into())
        }
        "scroll" => {
            let amt = spec.amount.unwrap_or(3) as f64;
            let cx = spec.x.map(|x| x * sx).unwrap_or(pw / 2.0);
            let cy = spec.y.map(|y| y * sy).unwrap_or(ph / 2.0);
            let dy = (amt * 80.0).clamp(-ph * 0.4, ph * 0.4);
            // Scrolling down = finger moves up.
            let (y1, y2) = (cy + dy / 2.0, cy - dy / 2.0);
            idb_ui(
                udid,
                &["swipe", &format!("{cx:.0}"), &format!("{y1:.0}"), &format!("{cx:.0}"), &format!("{y2:.0}"), "--duration", "0.3"],
            )?;
            Ok(format!("scrolled {amt}"))
        }
        "type" => {
            let text = spec.text.as_deref().ok_or("type needs text")?;
            // idb types a trailing newline as Return; keep text and Return separate.
            for (i, line) in text.split('\n').enumerate() {
                if i > 0 {
                    idb_ui(udid, &["key", "40"])?;
                }
                if !line.is_empty() {
                    idb_ui(udid, &["text", line])?;
                    // idb returns before iOS has taken every character; a
                    // Return sent right away submits a truncated field.
                    let ms = (line.chars().count() as u64 * 35).clamp(300, 4000);
                    std::thread::sleep(Duration::from_millis(ms));
                }
            }
            Ok(format!("typed {} chars", text.chars().count()))
        }
        "key" => {
            let combo = spec.keys.as_deref().or(spec.text.as_deref()).ok_or("key needs keys")?;
            let k = combo.trim().to_lowercase();
            match k.as_str() {
                "home" | "super" | "meta" | "cmd+shift+h" => idb_ui(udid, &["button", "HOME"])?,
                "lock" | "power" => idb_ui(udid, &["button", "LOCK"])?,
                "siri" => idb_ui(udid, &["button", "SIRI"])?,
                _ => {
                    let code = hid_key(&k).ok_or(format!("unsupported key '{combo}' on iOS (try enter, esc, tab, backspace, arrows, home)"))?;
                    idb_ui(udid, &["key", &code.to_string()])?
                }
            }
            Ok(format!("pressed {combo}"))
        }
        "move" | "down" | "up" => Err("iOS has no mouse pointer: use click, long_press, drag or scroll".into()),
        other => Err(format!("unknown action '{other}'")),
    }
}

/// Run a command on the Mac with $UDID set to this simulator (e.g.
/// `xcrun simctl install $UDID App.app`, `xcrun simctl openurl $UDID https://…`).

// ---------- MJPEG stream for the pane ----------

struct Stream {
    port: u16,
    token: String,
    frame: Arc<(Mutex<(u64, Vec<u8>)>, Condvar)>,
    child: Arc<Mutex<Option<std::process::Child>>>,
    alive: Arc<std::sync::atomic::AtomicBool>,
}

fn streams() -> &'static Mutex<HashMap<String, Stream>> {
    static S: OnceLock<Mutex<HashMap<String, Stream>>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(HashMap::new()))
}

pub fn stop_stream(key: &str) {
    if let Some(s) = streams().lock().unwrap_or_else(|e| e.into_inner()).remove(key) {
        s.alive.store(false, std::sync::atomic::Ordering::Relaxed);
        if let Some(mut c) = s.child.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        s.frame.1.notify_all();
        // Unblock the accept loop.
        let _ = std::net::TcpStream::connect(("127.0.0.1", s.port));
    }
}

/// Split a byte stream of concatenated JPEGs (FFD8 … FFD9) or PNGs (signature
/// … IEND chunk) into frames, whichever comes first.
fn next_jpeg(buf: &mut Vec<u8>) -> Option<Vec<u8>> {
    const PNG_SIG: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A];
    const IEND: [u8; 8] = [b'I', b'E', b'N', b'D', 0xAE, 0x42, 0x60, 0x82];
    let jpg = buf.windows(2).position(|w| w == [0xFF, 0xD8]);
    let png = buf.windows(8).position(|w| w == PNG_SIG);
    let (start, is_png) = match (jpg, png) {
        (Some(j), Some(p)) if p < j => (p, true),
        (Some(j), _) => (j, false),
        (None, Some(p)) => (p, true),
        (None, None) => return None,
    };
    let end = if is_png {
        buf[start + 8..].windows(8).position(|w| w == IEND)? + start + 16
    } else {
        buf[start + 2..].windows(2).position(|w| w == [0xFF, 0xD9])? + start + 4
    };
    let frame = buf[start..end].to_vec();
    buf.drain(..end);
    Some(frame)
}

/// Start (once) a localhost MJPEG endpoint fed by `producer` (a process that
/// writes concatenated JPEGs to stdout). Returns the URL for an <img>.
pub fn mjpeg_url(key: &str, producer: impl Fn() -> Result<std::process::Child, String> + Send + 'static) -> Result<String, String> {
    if let Some(s) = streams().lock().unwrap_or_else(|e| e.into_inner()).get(key) {
        if s.alive.load(std::sync::atomic::Ordering::Relaxed) {
            return Ok(format!("http://127.0.0.1:{}/{}", s.port, s.token));
        }
    }
    stop_stream(key);
    let server = tiny_http::Server::http("127.0.0.1:0").map_err(|e| e.to_string())?;
    let port = server.server_addr().to_ip().map(|a| a.port()).ok_or("no port")?;
    let token = {
        use sha2::{Digest, Sha256};
        let n = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_nanos()).unwrap_or(0);
        hex::encode(Sha256::digest(format!("{key}-{n}-{}", std::process::id())))[..24].to_string()
    };
    let frame = Arc::new((Mutex::new((0u64, Vec::new())), Condvar::new()));
    let alive = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let child = Arc::new(Mutex::new(None::<std::process::Child>));

    // Producer: (re)spawn the frame source and parse JPEGs off its stdout.
    {
        let (frame, alive, child) = (frame.clone(), alive.clone(), child.clone());
        std::thread::spawn(move || {
            while alive.load(std::sync::atomic::Ordering::Relaxed) {
                let mut c = match producer() {
                    Ok(c) => c,
                    Err(_) => {
                        std::thread::sleep(Duration::from_secs(2));
                        continue;
                    }
                };
                let Some(mut out) = c.stdout.take() else { break };
                *child.lock().unwrap_or_else(|e| e.into_inner()) = Some(c);
                let mut buf = Vec::with_capacity(1 << 20);
                let mut chunk = vec![0u8; 256 << 10];
                loop {
                    let n = match out.read(&mut chunk) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => n,
                    };
                    buf.extend_from_slice(&chunk[..n]);
                    while let Some(f) = next_jpeg(&mut buf) {
                        let (m, cv) = &*frame;
                        let mut g = m.lock().unwrap_or_else(|e| e.into_inner());
                        g.0 += 1;
                        g.1 = f;
                        cv.notify_all();
                    }
                    if buf.len() > 32 << 20 {
                        buf.clear(); // garbage; resync on the next SOI
                    }
                }
                if let Some(mut c) = child.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    let _ = c.kill();
                    let _ = c.wait();
                }
                std::thread::sleep(Duration::from_millis(800));
            }
        });
    }
    // HTTP: each viewer gets a multipart/x-mixed-replace stream of frames.
    {
        let (frame, alive, token) = (frame.clone(), alive.clone(), token.clone());
        std::thread::spawn(move || {
            for req in server.incoming_requests() {
                if !alive.load(std::sync::atomic::Ordering::Relaxed) {
                    break;
                }
                if req.url().trim_start_matches('/') != token {
                    let _ = req.respond(tiny_http::Response::empty(404));
                    continue;
                }
                let (frame, alive) = (frame.clone(), alive.clone());
                std::thread::spawn(move || {
                    let mut w = req.into_writer();
                    let head = "HTTP/1.1 200 OK\r\nContent-Type: multipart/x-mixed-replace; boundary=evenframe\r\nCache-Control: no-store\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n";
                    if w.write_all(head.as_bytes()).is_err() {
                        return;
                    }
                    let mut seen = 0u64;
                    while alive.load(std::sync::atomic::Ordering::Relaxed) {
                        let data = {
                            let (m, cv) = &*frame;
                            let mut g = m.lock().unwrap_or_else(|e| e.into_inner());
                            let deadline = Instant::now() + Duration::from_secs(5);
                            while g.0 == seen && Instant::now() < deadline {
                                g = cv.wait_timeout(g, Duration::from_millis(500)).map(|r| r.0).unwrap_or_else(|e| e.into_inner().0);
                            }
                            if g.0 == seen {
                                continue; // no new frame; keep waiting
                            }
                            seen = g.0;
                            g.1.clone()
                        };
                        let ctype = if data.starts_with(&[0x89, b'P']) { "image/png" } else { "image/jpeg" };
                        let part = format!("--evenframe\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\n\r\n", data.len());
                        if w.write_all(part.as_bytes()).and_then(|_| w.write_all(&data)).and_then(|_| w.write_all(b"\r\n")).and_then(|_| w.flush()).is_err() {
                            return;
                        }
                    }
                });
            }
        });
    }
    streams().lock().unwrap_or_else(|e| e.into_inner()).insert(key.to_string(), Stream { port, token: token.clone(), frame, child, alive });
    Ok(format!("http://127.0.0.1:{port}/{token}"))
}

pub fn ios_stream_url(udid: &str) -> Result<String, String> {
    let i = idb().ok_or("idb is not installed")?;
    let u = udid.to_string();
    mjpeg_url(udid, move || {
        crate::proc::command(&i)
            .args(["video-stream", "--udid", &u, "--format", "mjpeg", "--fps", "20", "--compression-quality", "0.6"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())
    })
}

// =====================================================================
// Android Emulator
// =====================================================================

pub fn android_sdk() -> Option<PathBuf> {
    let cands = [
        std::env::var_os("ANDROID_HOME").map(PathBuf::from),
        std::env::var_os("ANDROID_SDK_ROOT").map(PathBuf::from),
        crate::home_os().map(|h| {
            let h = PathBuf::from(h);
            match std::env::consts::OS {
                "macos" => h.join("Library/Android/sdk"),
                "windows" => h.join("AppData/Local/Android/Sdk"),
                _ => h.join("Android/Sdk"),
            }
        }),
    ];
    cands.into_iter().flatten().find(|p| p.join("platform-tools").is_dir() || p.join("cmdline-tools").is_dir())
}

fn exe(name: &str) -> String {
    if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    }
}

pub fn emulator_bin() -> Option<PathBuf> {
    let p = android_sdk()?.join("emulator").join(exe("emulator"));
    p.exists().then_some(p)
}

pub fn adb_bin() -> Option<PathBuf> {
    let p = android_sdk()?.join("platform-tools").join(exe("adb"));
    if p.exists() {
        return Some(p);
    }
    crate::agents::resolve_bin("adb").map(PathBuf::from)
}

pub fn sdkmanager_bin() -> Option<PathBuf> {
    let base = android_sdk()?.join("cmdline-tools");
    let name = if cfg!(windows) { "sdkmanager.bat" } else { "sdkmanager" };
    ["latest/bin", "bin"].iter().map(|d| base.join(d).join(name)).find(|p| p.exists())
}

pub fn avdmanager_bin() -> Option<PathBuf> {
    let base = android_sdk()?.join("cmdline-tools");
    let name = if cfg!(windows) { "avdmanager.bat" } else { "avdmanager" };
    ["latest/bin", "bin"].iter().map(|d| base.join(d).join(name)).find(|p| p.exists())
}

/// An Android image spec is "<api>;<variant>", e.g. "37.0;google_apis_playstore"
/// (variant defaults to the open-source AOSP "default" image).
fn split_spec(spec: &str) -> (&str, &str) {
    match spec.split_once(';') {
        Some((a, v)) if !v.is_empty() => (a, v),
        Some((a, _)) => (a, "default"),
        None => (spec, "default"),
    }
}

pub fn android_image_id(spec: &str) -> String {
    let (api, variant) = split_spec(spec);
    let abi = if std::env::consts::ARCH == "aarch64" { "arm64-v8a" } else { "x86_64" };
    format!("system-images;android-{api};{variant};{abi}")
}

pub fn android_image_dir(spec: &str) -> Option<PathBuf> {
    let (api, variant) = split_spec(spec);
    let abi = if std::env::consts::ARCH == "aarch64" { "arm64-v8a" } else { "x86_64" };
    Some(android_sdk()?.join("system-images").join(format!("android-{api}")).join(variant).join(abi))
}

pub fn android_status(api: &str) -> Value {
    let Some(sdk) = android_sdk() else {
        return json!({ "available": false, "reason": "Android SDK not found. Install Android Studio (or the command-line tools), then try again." });
    };
    let image = android_image_dir(api).map(|p| p.join("system.img").exists()).unwrap_or(false);
    json!({
        "available": true,
        "sdk": sdk.to_string_lossy(),
        "emulator": emulator_bin().is_some(),
        "image": image,
        "sdkmanager": sdkmanager_bin().is_some(),
        "adb": adb_bin().is_some(),
    })
}

/// Install the emulator + the AOSP system image (open source, no Google apps).
pub fn android_install(api: &str) -> Result<(), String> {
    if emulator_bin().is_some() && android_image_dir(api).map(|p| p.join("system.img").exists()).unwrap_or(false) {
        return Ok(());
    }
    let sm = sdkmanager_bin().ok_or("Android command-line tools not found (install them from Android Studio > SDK Manager)")?;
    let mut c = crate::proc::command(&sm);
    c.args(["--install", "emulator", "platform-tools", &android_image_id(api)])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped());
    let mut child = c.spawn().map_err(|e| e.to_string())?;
    if let Some(mut si) = child.stdin.take() {
        // Accept the SDK licenses.
        let _ = si.write_all("y\n".repeat(20).as_bytes());
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!("sdkmanager failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(())
}

/// Create the AVD inside the computer's own folder.
pub fn android_create(dir: &Path, api: &str) -> Result<(), String> {
    let am = avdmanager_bin().ok_or("avdmanager not found (Android command-line tools)")?;
    let avd_home = dir.join("avd");
    std::fs::create_dir_all(&avd_home).map_err(|e| e.to_string())?;
    let mut c = crate::proc::command(&am);
    c.env("ANDROID_AVD_HOME", &avd_home)
        .args(["create", "avd", "-n", "even", "-k", &android_image_id(api), "-d", "pixel_10_pro", "--force"])
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped());
    let mut child = c.spawn().map_err(|e| e.to_string())?;
    if let Some(mut si) = child.stdin.take() {
        let _ = si.write_all(b"no\n"); // no custom hardware profile
    }
    let out = child.wait_with_output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(format!("avdmanager failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    // Keyboard input from the host, sensible RAM, GPU via the host.
    let ini = avd_home.join("even.avd").join("config.ini");
    if let Ok(mut s) = std::fs::read_to_string(&ini) {
        for (k, v) in [("hw.keyboard", "yes"), ("hw.gpu.enabled", "yes"), ("hw.gpu.mode", "swiftshader_indirect")] {
            if s.lines().any(|l| l.starts_with(&format!("{k}="))) {
                s = s.lines().map(|l| if l.starts_with(&format!("{k}=")) { format!("{k}={v}") } else { l.to_string() }).collect::<Vec<_>>().join("\n");
            } else {
                s.push_str(&format!("\n{k}={v}"));
            }
        }
        let _ = std::fs::write(&ini, s);
    }
    Ok(())
}

/// `emulator-<port>` serial for adb.
pub fn android_serial(port: u16) -> String {
    format!("emulator-{port}")
}

pub fn adb(serial: &str, args: &[&str]) -> Result<String, String> {
    let a = adb_bin().ok_or("adb not found")?;
    let mut v = vec!["-s", serial];
    v.extend_from_slice(args);
    run(&a.to_string_lossy(), &v)
}

pub fn adb_bytes(serial: &str, args: &[&str]) -> Result<Vec<u8>, String> {
    let a = adb_bin().ok_or("adb not found")?;
    let mut v = vec!["-s", serial];
    v.extend_from_slice(args);
    let out = crate::proc::command(&a).args(&v).output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        return Err(String::from_utf8_lossy(&out.stderr).trim().to_string());
    }
    Ok(out.stdout)
}

pub fn android_booted(serial: &str) -> bool {
    adb(serial, &["shell", "getprop", "sys.boot_completed"]).map(|s| s.trim() == "1").unwrap_or(false)
}

pub fn android_screenshot(serial: &str) -> Result<Vec<u8>, String> {
    adb_bytes(serial, &["exec-out", "screencap", "-p"])
}

/// Android `input text` needs spaces as %s and shell-special chars escaped.
fn android_text_arg(t: &str) -> String {
    let mut o = String::new();
    for ch in t.chars() {
        match ch {
            ' ' => o.push_str("%s"),
            '\'' | '"' | '\\' | '`' | '$' | '&' | '|' | ';' | '<' | '>' | '(' | ')' | '*' | '?' | '~' | '#' | '!' | '[' | ']' | '{' | '}' => {
                o.push('\\');
                o.push(ch);
            }
            _ => o.push(ch),
        }
    }
    o
}

fn android_keycode(name: &str) -> Option<&'static str> {
    Some(match name.trim().to_lowercase().as_str() {
        "enter" | "return" | "ret" => "KEYCODE_ENTER",
        "esc" | "escape" | "back" => "KEYCODE_BACK",
        "home" | "super" | "meta" => "KEYCODE_HOME",
        "backspace" | "del" | "delete" => "KEYCODE_DEL",
        "tab" => "KEYCODE_TAB",
        "space" => "KEYCODE_SPACE",
        "up" | "arrowup" => "KEYCODE_DPAD_UP",
        "down" | "arrowdown" => "KEYCODE_DPAD_DOWN",
        "left" | "arrowleft" => "KEYCODE_DPAD_LEFT",
        "right" | "arrowright" => "KEYCODE_DPAD_RIGHT",
        "menu" | "recents" | "app_switch" => "KEYCODE_APP_SWITCH",
        "power" | "lock" => "KEYCODE_POWER",
        "volume_up" => "KEYCODE_VOLUME_UP",
        "volume_down" => "KEYCODE_VOLUME_DOWN",
        _ => return None,
    })
}

/// Turn the Android device: auto-rotate off, then a fixed display rotation
/// (0 = portrait, 1 = 90 degrees, 3 = 270 degrees). Kept across reboots.
pub fn android_rotate(serial: &str, o: &str) -> Result<(), String> {
    let r = match o {
        "landscape_left" => "1",
        "landscape_right" => "3",
        _ => "0",
    };
    adb(serial, &["shell", "settings", "put", "system", "accelerometer_rotation", "0"])?;
    adb(serial, &["shell", "settings", "put", "system", "user_rotation", r])?;
    Ok(())
}

pub fn android_input(serial: &str, spec: &super::computers::InputSpec) -> Result<String, String> {
    let xy = |x: Option<f64>, y: Option<f64>| -> Option<(String, String)> { Some((format!("{:.0}", x?), format!("{:.0}", y?))) };
    match spec.action.as_str() {
        "click" | "double_click" => {
            let (x, y) = xy(spec.x, spec.y).ok_or("click needs x and y")?;
            adb(serial, &["shell", "input", "tap", &x, &y])?;
            if spec.action == "double_click" {
                adb(serial, &["shell", "input", "tap", &x, &y])?;
            }
            Ok(format!("tapped {x},{y}"))
        }
        "long_press" => {
            let (x, y) = xy(spec.x, spec.y).ok_or("long_press needs x and y")?;
            adb(serial, &["shell", "input", "swipe", &x, &y, &x, &y, "800"])?;
            Ok("long-pressed".into())
        }
        "drag" => {
            let (x, y) = xy(spec.x, spec.y).ok_or("drag needs x and y")?;
            let (tx, ty) = xy(spec.to_x, spec.to_y).ok_or("drag needs to_x and to_y")?;
            adb(serial, &["shell", "input", "swipe", &x, &y, &tx, &ty, "400"])?;
            Ok("swiped".into())
        }
        "scroll" => {
            let amt = spec.amount.unwrap_or(3);
            let size = adb(serial, &["shell", "wm", "size"]).unwrap_or_default();
            let (w, h) = size
                .rsplit(':')
                .next()
                .and_then(|s| s.trim().split_once('x'))
                .and_then(|(a, b)| Some((a.trim().parse::<f64>().ok()?, b.trim().parse::<f64>().ok()?)))
                .unwrap_or((1080.0, 2400.0));
            let cx = spec.x.unwrap_or(w / 2.0);
            let cy = spec.y.unwrap_or(h / 2.0);
            let dy = (amt as f64 * 200.0).clamp(-h * 0.4, h * 0.4);
            adb(
                serial,
                &["shell", "input", "swipe", &format!("{cx:.0}"), &format!("{:.0}", cy + dy / 2.0), &format!("{cx:.0}"), &format!("{:.0}", cy - dy / 2.0), "300"],
            )?;
            Ok(format!("scrolled {amt}"))
        }
        "type" => {
            let text = spec.text.as_deref().ok_or("type needs text")?;
            for (i, line) in text.split('\n').enumerate() {
                if i > 0 {
                    adb(serial, &["shell", "input", "keyevent", "KEYCODE_ENTER"])?;
                }
                if !line.is_empty() {
                    adb(serial, &["shell", "input", "text", &android_text_arg(line)])?;
                }
            }
            Ok(format!("typed {} chars", text.chars().count()))
        }
        "key" => {
            let combo = spec.keys.as_deref().or(spec.text.as_deref()).ok_or("key needs keys")?;
            let code = android_keycode(combo).ok_or(format!("unsupported key '{combo}' on Android (try enter, back, home, backspace, tab, arrows, recents)"))?;
            adb(serial, &["shell", "input", "keyevent", code])?;
            Ok(format!("pressed {combo}"))
        }
        "move" | "down" | "up" => Err("Android has no mouse pointer here: use click, long_press, drag or scroll".into()),
        other => Err(format!("unknown action '{other}'")),
    }
}

/// Fallback pane stream for Android: screencap frames in a loop (a few fps).
pub fn android_stream_url(serial: &str) -> Result<String, String> {
    let a = adb_bin().ok_or("adb not found")?;
    let s = serial.to_string();
    mjpeg_url(&format!("android-{serial}"), move || {
        // Loop only while the emulator answers, so the producer ends on its
        // own when the emulator stops (or outlives an app restart).
        let adb = shell_quote_host(&a.to_string_lossy());
        let script = format!("while {adb} -s {s} get-state >/dev/null 2>&1; do {adb} -s {s} exec-out screencap -p || sleep 1; done");
        crate::proc::command("sh")
            .args(["-c", &script])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|e| e.to_string())
    })
}

pub fn android_ui_tree(serial: &str) -> Result<String, String> {
    // Busy after a boot, it writes no file and still says it went well. The old
    // file goes first, or the answer would be an earlier screen.
    let mut last = String::new();
    for attempt in 0..4 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(2000));
        }
        let script = "f=/sdcard/even-ui.xml; rm -f $f 2>/dev/null; m=$(uiautomator dump $f 2>&1); cat $f 2>/dev/null || echo \"$m\"";
        last = adb(serial, &["exec-out", script])?;
        if last.trim_start().starts_with('<') {
            return Ok(last);
        }
    }
    Err(tree_not_ready(&last))
}

pub fn android_command(serial: &str, cmd: &str) -> Result<std::process::Command, String> {
    let a = adb_bin().ok_or("adb not found")?;
    let full = format!("{} -s {serial} shell {}", shell_quote_host(&a.to_string_lossy()), shell_quote_host(cmd));
    Ok(super::computers::local_command(&full, &[("ANDROID_SERIAL", serial)]))
}

fn shell_quote_host(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_simctl_answer_covers_every_simulator() {
        let v = json!({ "devices": {
            "iOS-18": [{ "udid": "a", "state": "Booted" }, { "udid": "b", "state": "Shutdown" }],
            "iOS-26": [{ "udid": "c", "state": "Booted" }],
        }});
        let on = booted_in(&v);
        assert!(on.contains("a") && on.contains("c") && !on.contains("b"), "{on:?}");
        assert!(booted_in(&Value::Null).is_empty());
    }

    #[test]
    fn jpeg_split() {
        let mut b = vec![1, 2, 0xFF, 0xD8, 9, 9, 0xFF, 0xD9, 0xFF, 0xD8, 7];
        assert_eq!(next_jpeg(&mut b), Some(vec![0xFF, 0xD8, 9, 9, 0xFF, 0xD9]));
        assert_eq!(b, vec![0xFF, 0xD8, 7]);
        assert_eq!(next_jpeg(&mut b), None);
        let mut p = vec![0, 0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 5, b'I', b'E', b'N', b'D', 0xAE, 0x42, 0x60, 0x82, 3];
        let f = next_jpeg(&mut p).unwrap();
        assert_eq!(f.len(), 17);
        assert_eq!(p, vec![3]);
    }

    #[test]
    fn android_specs() {
        assert!(android_image_id("37.0;google_apis_playstore").contains("android-37.0;google_apis_playstore;"));
        assert!(android_image_id("36").contains("android-36;default;"));
    }

    #[test]
    fn android_text_escapes() {
        assert_eq!(android_text_arg("hi there's"), "hi%sthere\\'s");
    }

    #[test]
    fn iphone_pick() {
        let d = vec![
            ("iPhone 11".to_string(), "a".to_string()),
            ("iPhone 16 Pro".to_string(), "b".to_string()),
            ("iPhone 16".to_string(), "c".to_string()),
            ("iPhone 16 Pro Max".to_string(), "e".to_string()),
            ("iPhone Xs".to_string(), "d".to_string()),
        ];
        assert_eq!(pick_iphone(&d).unwrap().1, "e");
        assert_eq!(hid_key("enter"), Some(40));
        assert_eq!(hid_key("a"), Some(4));
    }
}
