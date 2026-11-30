// "Tor routing" for the in-app browser: Tor Spaces whose tabs reach the web
// through a local tor daemon. Routing only. It hides the user's IP; it is NOT
// Tor Browser's fingerprint uniformity (WKWebView exposes a Safari fingerprint
// and has no resistFingerprinting). See docs/privacy-research-tor-brave.md.
//
// The shape is Brave's "Private Window with Tor":
//  - tor is NOT bundled with Even. On first use we download the official Tor
//    Expert Bundle, check it against a SHA-256 pinned below, and unpack it into
//    ~/.even/tor/bin.
//  - We launch it with Tor Browser's argument set (TorProcess.sys.mjs): our own
//    torrc, DataDirectory, a 127.0.0.1 SocksPort with IsolateSOCKSAuth, an
//    auto ControlPort written to a file, cookie auth, __OwningControllerProcess
//    and AvoidDiskWrites.
//  - Over the control port we AUTHENTICATE with the cookie, TAKEOWNERSHIP (tor
//    exits when our control connection closes, i.e. when Even dies), poll
//    status/bootstrap-phase for the UI, and send SIGNAL NEWNYM for New Identity.
//  - Each Tor tab gets its own ephemeral WKWebsiteDataStore whose SOCKS5 proxy
//    carries per-tab credentials (tor_proxy.m). IsolateSOCKSAuth turns distinct
//    credentials into distinct circuits, so every tab has its own circuit.
//  - Linux (WebKitGTK): each Tor tab is incognito, so wry gives it its own
//    ephemeral WebContext; we set that context's proxy to
//    socks5://<tab>:<nonce>@127.0.0.1:<port>. GLib's SOCKS5 proxy sends the
//    credentials (RFC 1929) and the hostname (remote DNS), so this is the macOS
//    model: per-tab circuits, New circuit = new nonce.
//  - Windows (WebView2): the proxy is a browser-process argument and Chromium's
//    SOCKS5 has no authentication, so per-tab credentials are impossible. Each
//    Tor tab instead gets its own throwaway user-data folder (its own WebView2
//    browser process) pointed at its own tor SocksPort. tor never shares a
//    circuit between listeners, so tabs still get separate circuits. New circuit
//    can't retarget one tab's process, so it is NEWNYM for all Tor tabs.
//
// tor is started lazily, the first time a Tor tab opens, and killed on exit.

use serde::Serialize;
use std::collections::{BTreeMap, VecDeque};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};

// ---------- pinned tor build ----------
//
// Version bump procedure (do all of it; the hashes are the trust anchor):
//  1. Current version:
//       curl -s https://aus1.torproject.org/torbrowser/update_3/release/downloads.json | jq -r .version
//  2. From https://dist.torproject.org/torbrowser/<ver>/ fetch, with their .asc:
//       tor-expert-bundle-macos-aarch64-<ver>.tar.gz
//       tor-expert-bundle-macos-x86_64-<ver>.tar.gz
//       sha256sums-signed-build.txt
//  3. gpg --verify every .asc. It must say "Good signature" from the Tor Browser
//     Developers signing key EF6E 286D DA85 EA2A 4BA7 DE68 4E2C 6E87 9329 8290.
//  4. shasum -a 256 both tarballs and check that each value equals its line in
//     sha256sums-signed-build.txt.
//  5. Update TOR_BUNDLE_VERSION and the two hashes below, then run the smoke test:
//       cargo test --lib tor::tests::smoke_bootstrap -- --ignored --nocapture
//
// 15.0.25: both hashes computed locally AND matched against the release's
// sha256sums-signed-build.txt; the tarballs and that file each carry a good
// signature from the key above (verified 2026-10-13).
pub(crate) const TOR_BUNDLE_VERSION: &str = "15.0.25";
const BUNDLE_SHA256_AARCH64: &str = "a3febb6179152b0b4f56a0f5cc57bf5cc8ecef7db35e7c3e9d5a044c8158c26c";
const BUNDLE_SHA256_X86_64: &str = "e1ae4d4a734d28bb590839188511deb3cebc26fcbce9df66d01b2c452060fe95";
// Linux and Windows, same release and the same verification (good signature
// from the key above on each tarball and on sha256sums-signed-build.txt, and
// each value equal to its line there; verified 2026-10-13). Tor ships no
// linux-aarch64 or windows-aarch64 expert bundle, so those have no Tor routing.
const BUNDLE_SHA256_LINUX_X86_64: &str = "19cf18726eecb362e0f21d27afa9ea9efe5da928bfdfbb1ceb5fe54519e87f4a";
const BUNDLE_SHA256_LINUX_I686: &str = "e3195aa30946de60b1a31ef584f2e8bc2623a99815f4a102a89257a01bef9a77";
const BUNDLE_SHA256_WINDOWS_X86_64: &str = "c1988c701de2f24f7d098d1d6d7f507b58f27740d097f29c246e0524d639b252";
const BUNDLE_SHA256_WINDOWS_I686: &str = "55a1e4c9b6df47c6e5fde1b3d755c858374d6cc0809c1dd1533a8622bb52de96";

/// (platform tag in the bundle file name, pinned SHA-256) for this build target.
fn bundle_for_target() -> Option<(&'static str, &'static str)> {
    if cfg!(target_os = "macos") {
        if cfg!(target_arch = "aarch64") {
            Some(("macos-aarch64", BUNDLE_SHA256_AARCH64))
        } else if cfg!(target_arch = "x86_64") {
            Some(("macos-x86_64", BUNDLE_SHA256_X86_64))
        } else {
            None
        }
    } else if cfg!(target_os = "linux") {
        if cfg!(target_arch = "x86_64") {
            Some(("linux-x86_64", BUNDLE_SHA256_LINUX_X86_64))
        } else if cfg!(target_arch = "x86") {
            Some(("linux-i686", BUNDLE_SHA256_LINUX_I686))
        } else {
            None
        }
    } else if cfg!(target_os = "windows") {
        if cfg!(target_arch = "x86_64") {
            Some(("windows-x86_64", BUNDLE_SHA256_WINDOWS_X86_64))
        } else if cfg!(target_arch = "x86") {
            Some(("windows-i686", BUNDLE_SHA256_WINDOWS_I686))
        } else {
            None
        }
    } else {
        None
    }
}

fn bundle_url(platform: &str) -> String {
    format!(
        "https://dist.torproject.org/torbrowser/{v}/tor-expert-bundle-{platform}-{v}.tar.gz",
        v = TOR_BUNDLE_VERSION
    )
}

/// The tor binary's name inside the bundle's tor/ directory.
const TOR_EXE: &str = if cfg!(windows) { "tor.exe" } else { "tor" };

// ---------- paths ----------

/// Where tor lives. `root` is ~/.even/tor in the app; tests point it at a temp dir.
#[derive(Clone, Debug)]
pub(crate) struct TorPaths {
    /// The unpacked expert bundle (tor/tor, tor/libevent, data/geoip...).
    pub bin: PathBuf,
    /// tor's DataDirectory (keys, consensus cache, cookie, control-port file).
    pub data: PathBuf,
    pub torrc: PathBuf,
    pub torrc_defaults: PathBuf,
}

impl TorPaths {
    pub(crate) fn under(root: &Path) -> Self {
        TorPaths {
            bin: root.join("bin"),
            data: root.join("data"),
            torrc: root.join("torrc"),
            torrc_defaults: root.join("torrc-defaults"),
        }
    }
    fn exe(&self) -> PathBuf {
        self.bin.join("tor").join(TOR_EXE)
    }
    /// Windows: one throwaway WebView2 user-data folder per Tor tab lives here.
    #[cfg_attr(not(windows), allow(dead_code))]
    fn webviews(&self) -> PathBuf {
        self.bin.parent().unwrap_or(&self.bin).join("webview")
    }
    fn control_port_file(&self) -> PathBuf {
        self.data.join("control-port")
    }
    fn cookie_file(&self) -> PathBuf {
        self.data.join("control_auth_cookie")
    }
    /// Marker written after a verified install: "<version> <sha256>".
    fn stamp(&self) -> PathBuf {
        self.bin.join("EVEN_TOR_BUNDLE")
    }
}

fn default_paths() -> Option<TorPaths> {
    let home = crate::home_var().ok()?;
    Some(TorPaths::under(&PathBuf::from(home).join(".even").join("tor")))
}

// ---------- status ----------

#[derive(Serialize, Clone, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct TorStatus {
    /// "off" | "downloading" | "starting" | "bootstrapping" | "ready" | "error"
    pub state: String,
    /// Bootstrap progress 0-100 (download progress while "downloading").
    pub progress: u8,
    /// Human summary from tor ("Loading relay descriptors") or from us.
    pub summary: String,
    pub socks_port: Option<u16>,
    pub error: Option<String>,
    /// False where Tor tabs can't be routed (macOS < 14, other OSes).
    pub supported: bool,
    /// What "New circuit" renews: "tab" (that tab only) or "all" (every Tor tab,
    /// Windows, where one tab's proxy can't be changed after creation).
    pub circuit_scope: &'static str,
}

impl TorStatus {
    fn off() -> Self {
        TorStatus {
            state: "off".into(),
            progress: 0,
            summary: String::new(),
            socks_port: None,
            error: None,
            supported: supported(),
            circuit_scope: CIRCUIT_SCOPE,
        }
    }
    fn with(state: &str, progress: u8, summary: &str) -> Self {
        TorStatus {
            state: state.into(),
            progress,
            summary: summary.into(),
            socks_port: None,
            error: None,
            supported: supported(),
            circuit_scope: CIRCUIT_SCOPE,
        }
    }
}

static STATUS: Mutex<Option<TorStatus>> = Mutex::new(None);
static DAEMON: Mutex<Option<Daemon>> = Mutex::new(None);
static STARTING: AtomicBool = AtomicBool::new(false);
static APP: OnceLock<AppHandle> = OnceLock::new();

fn current() -> TorStatus {
    STATUS.lock().unwrap_or_else(|e| e.into_inner()).clone().unwrap_or_else(TorStatus::off)
}

fn set_status(st: TorStatus) {
    *STATUS.lock().unwrap_or_else(|e| e.into_inner()) = Some(st.clone());
    if let Some(app) = APP.get() {
        let _ = app.emit("tor-status", st);
    }
}

fn set_error(msg: String) {
    let mut st = TorStatus::with("error", 0, "Tor could not start");
    st.error = Some(msg);
    set_status(st);
}

/// The SOCKS port to route Tor tabs through, only once tor is fully bootstrapped.
fn ready_socks_port() -> Option<u16> {
    let st = current();
    if st.state == "ready" {
        st.socks_port
    } else {
        None
    }
}

// ---------- platform support ----------

#[cfg(target_os = "macos")]
mod ffi {
    use std::os::raw::{c_char, c_int, c_ushort};
    extern "C" {
        pub fn even_tor_supported() -> c_int;
        pub fn even_tor_apply_proxy(
            wv: *mut std::ffi::c_void,
            host: *const c_char,
            port: c_ushort,
            user: *const c_char,
            pass: *const c_char,
        ) -> c_int;
    }
}

/// True where a Tor tab can be routed:
/// - macOS 14+ (WKWebsiteDataStore proxyConfigurations);
/// - Linux with an official tor build for the CPU. Even already requires a
///   WebKitGTK new enough for per-context proxy settings (wry links 2.38 API);
/// - Windows with an official tor build for the CPU (every WebView2 runtime
///   honors --proxy-server).
/// Everywhere else Tor tabs are refused outright.
pub(crate) fn supported() -> bool {
    #[cfg(target_os = "macos")]
    {
        unsafe { ffi::even_tor_supported() == 1 }
    }
    #[cfg(any(target_os = "linux", windows))]
    {
        bundle_for_target().is_some()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        false
    }
}

#[cfg(target_os = "macos")]
const UNSUPPORTED: &str = "Tor routing needs macOS 14 or later. Tor tabs are never loaded without Tor.";
#[cfg(any(target_os = "linux", windows))]
const UNSUPPORTED: &str =
    "Tor routing needs a 64-bit or 32-bit Intel/AMD processor here (the Tor Project ships no ARM build for this system). Tor tabs are never loaded without Tor.";
#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
const UNSUPPORTED: &str = "Tor routing is not available on this system. Tor tabs are never loaded without Tor.";

#[cfg(windows)]
const CIRCUIT_SCOPE: &str = "all";
#[cfg(not(windows))]
const CIRCUIT_SCOPE: &str = "tab";

// ---------- install (download + verify + unpack) ----------

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(bytes))
}

/// Ensure a verified tor is unpacked under `paths.bin`. Downloads on first use
/// (or after a version bump). `progress` gets 0-100 while downloading.
pub(crate) fn ensure_installed(paths: &TorPaths, progress: &dyn Fn(u8)) -> Result<(), String> {
    let (platform, sha) = bundle_for_target().ok_or("no Tor build for this CPU")?;
    let want_stamp = format!("{TOR_BUNDLE_VERSION} {sha}");
    let have = std::fs::read_to_string(paths.stamp()).unwrap_or_default();
    if have.trim() == want_stamp && paths.exe().is_file() {
        return Ok(());
    }

    let url = bundle_url(platform);
    let resp = ureq::builder()
        .timeout_connect(Duration::from_secs(20))
        .timeout_read(Duration::from_secs(60))
        .redirects(5)
        .build()
        .get(&url)
        .call()
        .map_err(|e| format!("download failed: {e}"))?;
    let total: Option<usize> = resp.header("Content-Length").and_then(|v| v.parse().ok());
    let mut reader = resp.into_reader().take(200 * 1024 * 1024);
    let mut buf = Vec::with_capacity(total.unwrap_or(20 * 1024 * 1024));
    let mut chunk = [0u8; 64 * 1024];
    let mut last = 255u8;
    loop {
        let n = reader.read(&mut chunk).map_err(|e| format!("download failed: {e}"))?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(t) = total.filter(|t| *t > 0) {
            let p = ((buf.len() * 100) / t).min(100) as u8;
            if p != last {
                last = p;
                progress(p);
            }
        }
    }

    // Integrity BEFORE anything touches the archive's contents.
    let got = sha256_hex(&buf);
    if got != sha {
        return Err(format!(
            "the downloaded Tor bundle failed its integrity check (sha256 {got}, expected {sha}); nothing was installed"
        ));
    }

    // Unpack into a staging dir, then swap it in, so a half-written bin never
    // looks installed.
    let parent = paths.bin.parent().ok_or("bad tor dir")?;
    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    let staging = parent.join("bin.new");
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging).map_err(|e| e.to_string())?;
    let archive = parent.join("bundle.tar.gz");
    std::fs::write(&archive, &buf).map_err(|e| e.to_string())?;
    // bsdtar (macOS, Windows 10 1803+) and GNU tar (Linux) both refuse absolute
    // and ".." member paths by default.
    let mut tar = Command::new(tar_exe());
    hide_console(&mut tar);
    let out = tar
        .arg("-xzf")
        .arg(&archive)
        .arg("-C")
        .arg(&staging)
        .output()
        .map_err(|e| format!("unpack failed: {e}"))?;
    let _ = std::fs::remove_file(&archive);
    if !out.status.success() {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(format!("unpack failed: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    // The expert bundle's Mach-Os are unsigned (Tor Browser signs them inside
    // its .app), and Apple Silicon refuses to run unsigned arm64 code. Ad-hoc
    // sign the binary and its dylib; the pinned hash above is what vouches
    // for their contents.
    #[cfg(target_os = "macos")]
    {
        let tor_dir = staging.join("tor");
        let mut targets: Vec<PathBuf> = std::fs::read_dir(&tor_dir)
            .map_err(|e| e.to_string())?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().map_or(false, |x| x == "dylib"))
            .collect();
        targets.push(tor_dir.join("tor"));
        for t in &targets {
            let st = Command::new("/usr/bin/codesign")
                .args(["--force", "--sign", "-"])
                .arg(t)
                .output()
                .map_err(|e| format!("codesign failed: {e}"))?;
            if !st.status.success() {
                let _ = std::fs::remove_dir_all(&staging);
                return Err(format!("codesign failed: {}", String::from_utf8_lossy(&st.stderr).trim()));
            }
        }
    }
    if !staging.join("tor").join(TOR_EXE).is_file() {
        let _ = std::fs::remove_dir_all(&staging);
        return Err(format!("the Tor bundle did not contain tor/{TOR_EXE}"));
    }
    std::fs::write(staging.join("EVEN_TOR_BUNDLE"), &want_stamp).map_err(|e| e.to_string())?;
    let _ = std::fs::remove_dir_all(&paths.bin);
    std::fs::rename(&staging, &paths.bin).map_err(|e| e.to_string())?;
    Ok(())
}

/// The system tar: bsdtar on macOS and on Windows (System32\tar.exe, shipped
/// since Windows 10 1803), GNU tar on Linux. Absolute paths, never a PATH lookup
/// that a planted tar.exe in the working directory could win.
fn tar_exe() -> PathBuf {
    #[cfg(windows)]
    {
        let root = std::env::var_os("SystemRoot").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Windows"));
        root.join("System32").join("tar.exe")
    }
    #[cfg(not(windows))]
    {
        ["/usr/bin/tar", "/bin/tar"]
            .iter()
            .map(PathBuf::from)
            .find(|p| p.is_file())
            .unwrap_or_else(|| PathBuf::from("/usr/bin/tar"))
    }
}

/// Windows: run a child without flashing a console window. No-op elsewhere.
fn hide_console(cmd: &mut Command) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    #[cfg(not(windows))]
    let _ = cmd;
}

// ---------- torrc ----------

/// A torrc value: quoted, with C escapes, so paths with spaces survive.
fn torrc_quote(p: &Path) -> Result<String, String> {
    let s = p.to_string_lossy();
    if s.contains('\n') || s.contains('\r') {
        return Err("tor path contains a newline".into());
    }
    Ok(format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\"")))
}

/// The torrc we generate on every start. Mirrors Tor Browser's launch arguments
/// (TorProcess.sys.mjs) plus its torrc-defaults, minus pluggable transports.
pub(crate) fn torrc(paths: &TorPaths, owner_pid: u32) -> Result<String, String> {
    let q = torrc_quote;
    let geo = paths.bin.join("data");
    let lines = [
        "# Generated by Even on every Tor start. Edits are overwritten.".to_string(),
        format!("DataDirectory {}", q(&paths.data)?),
        format!("ClientOnionAuthDir {}", q(&paths.data.join("onion-auth"))?),
        format!("GeoIPFile {}", q(&geo.join("geoip"))?),
        format!("GeoIPv6File {}", q(&geo.join("geoip6"))?),
        // Loopback only, on a free port. IsolateSOCKSAuth (tor's default, made
        // explicit) gives every distinct SOCKS username/password its own
        // circuit; that is what makes per-tab credentials per-tab circuits.
        // SafeSocks refuses requests that carry only an IP address: if WebKit
        // ever resolved a hostname locally, loads fail visibly instead of
        // quietly working after a DNS leak.
        "SocksPort 127.0.0.1:auto IsolateSOCKSAuth".to_string(),
        "SafeSocks 1".to_string(),
        "ControlPort 127.0.0.1:auto".to_string(),
        format!("ControlPortWriteToFile {}", q(&paths.control_port_file())?),
        "CookieAuthentication 1".to_string(),
        format!("CookieAuthFile {}", q(&paths.cookie_file())?),
        // tor exits if Even dies before we TAKEOWNERSHIP of it.
        format!("__OwningControllerProcess {owner_pid}"),
        "AvoidDiskWrites 1".to_string(),
        "DormantCanceledByStartup 1".to_string(),
        "Log notice stdout".to_string(),
    ];
    Ok(lines.join("\n") + "\n")
}

// ---------- per-platform tab routing (pure parts) ----------

/// SETCONF line for the base SocksPort plus per-tab ones. Every listener keeps
/// IsolateSOCKSAuth; tor never puts streams from different listeners on one
/// circuit, which is what gives each Windows Tor tab its own circuit.
pub(crate) fn socks_setconf(base: u16, extra: &[u16]) -> String {
    let mut cmd = format!("SETCONF SocksPort=\"127.0.0.1:{base} IsolateSOCKSAuth\"");
    for p in extra {
        cmd.push_str(&format!(" SocksPort=\"127.0.0.1:{p} IsolateSOCKSAuth\""));
    }
    cmd
}

/// Percent-encode a SOCKS username for a proxy URI's userinfo.
fn userinfo_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Linux: the proxy URI for one Tor tab. GLib splits the userinfo into the
/// SOCKS5 username/password (RFC 1929) and, for socks5, hands the hostname to
/// the proxy instead of resolving it, so DNS goes through tor too.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn socks_uri(label: &str, nonce: &str, port: u16) -> String {
    format!("socks5://{}:{}@127.0.0.1:{port}", userinfo_escape(label), userinfo_escape(nonce))
}

/// Windows: the WebView2 browser arguments for one Tor tab's own environment.
/// wry drops its defaults (and its own --proxy-server) once custom arguments are
/// given, so its default flags are repeated here. Chromium's SOCKS5 sends
/// hostnames to the proxy; the host-resolver rule (Chromium's documented recipe)
/// also makes every LOCAL lookup fail, so prefetch / preconnect can't leak DNS.
/// Loopback is proxied too (no implicit bypass), and WebRTC may not use UDP
/// outside the proxy.
#[cfg_attr(not(windows), allow(dead_code))]
pub(crate) fn webview2_args(port: u16) -> String {
    [
        "--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection".to_string(),
        format!("--proxy-server=socks5://127.0.0.1:{port}"),
        "--proxy-bypass-list=<-loopback>".to_string(),
        "--host-resolver-rules=\"MAP * ~NOTFOUND , EXCLUDE 127.0.0.1\"".to_string(),
        "--force-webrtc-ip-handling-policy=disable_non_proxied_udp".to_string(),
        "--disable-quic".to_string(),
    ]
    .join(" ")
}

// ---------- control port ----------

/// One control-port reply: the status code and its lines (code + separator
/// stripped; a "+" data block is folded into its line as `key=<data>`).
#[derive(Debug, PartialEq)]
pub(crate) struct Reply {
    pub code: u16,
    pub lines: Vec<String>,
}

/// Read one reply (control-spec section 2.3): "NNN-" mid lines, "NNN+" data
/// lines terminated by ".", and a final "NNN " line.
pub(crate) fn read_reply<R: BufRead>(r: &mut R) -> Result<Reply, String> {
    let mut lines = Vec::new();
    loop {
        let mut line = String::new();
        let n = r.read_line(&mut line).map_err(|e| format!("control port: {e}"))?;
        if n == 0 {
            return Err("control port closed".into());
        }
        let line = line.trim_end_matches(['\r', '\n']);
        if line.len() < 4 || !line.is_char_boundary(3) {
            return Err(format!("control port: malformed reply {line:?}"));
        }
        let code: u16 = line[..3].parse().map_err(|_| format!("control port: bad code in {line:?}"))?;
        let rest = &line[4..];
        match line.as_bytes()[3] {
            b'-' => lines.push(rest.to_string()),
            b' ' => {
                lines.push(rest.to_string());
                return Ok(Reply { code, lines });
            }
            b'+' => {
                let mut data = Vec::new();
                loop {
                    let mut d = String::new();
                    if r.read_line(&mut d).map_err(|e| format!("control port: {e}"))? == 0 {
                        return Err("control port closed".into());
                    }
                    let d = d.trim_end_matches(['\r', '\n']);
                    if d == "." {
                        break;
                    }
                    // Dot-stuffing: a leading "." is escaped as "..".
                    data.push(d.strip_prefix('.').filter(|x| x.starts_with('.')).unwrap_or(d).to_string());
                }
                lines.push(format!("{rest}{}", data.join("\n")));
            }
            _ => return Err(format!("control port: malformed reply {line:?}")),
        }
    }
}

/// The value of `key` in a GETINFO reply ("key=value").
pub(crate) fn getinfo_value(reply: &Reply, key: &str) -> Option<String> {
    let prefix = format!("{key}=");
    reply.lines.iter().find_map(|l| l.strip_prefix(&prefix).map(|v| v.to_string()))
}

/// Split `KEY=value KEY2="quoted \"value\""` into a map. Bare words are skipped.
pub(crate) fn parse_kv(s: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        while i < b.len() && b[i] == b' ' {
            i += 1;
        }
        let start = i;
        while i < b.len() && b[i] != b' ' && b[i] != b'=' {
            i += 1;
        }
        let key = &s[start..i];
        if i >= b.len() || b[i] != b'=' {
            continue; // a bare word (NOTICE, BOOTSTRAP)
        }
        i += 1;
        let mut val = String::new();
        if i < b.len() && b[i] == b'"' {
            i += 1;
            while i < b.len() && b[i] != b'"' {
                if b[i] == b'\\' && i + 1 < b.len() {
                    i += 1;
                }
                let ch = s[i..].chars().next().unwrap_or(' ');
                val.push(ch);
                i += ch.len_utf8();
            }
            i += 1; // closing quote
        } else {
            let vs = i;
            while i < b.len() && b[i] != b' ' {
                i += 1;
            }
            val.push_str(&s[vs..i]);
        }
        out.insert(key.to_string(), val);
    }
    out
}

/// A status/bootstrap-phase value, e.g.
/// `NOTICE BOOTSTRAP PROGRESS=100 TAG=done SUMMARY="Done"`.
#[derive(Debug, PartialEq)]
pub(crate) struct Bootstrap {
    pub progress: u8,
    pub tag: String,
    pub summary: String,
    /// Set on a WARN phase (tor is having trouble connecting).
    pub warning: Option<String>,
}

pub(crate) fn parse_bootstrap(v: &str) -> Option<Bootstrap> {
    let kv = parse_kv(v);
    let progress: u8 = kv.get("PROGRESS")?.parse().ok()?;
    let warning = if v.starts_with("WARN") {
        kv.get("WARNING").cloned().or_else(|| Some("connection trouble".into()))
    } else {
        None
    };
    Some(Bootstrap {
        progress: progress.min(100),
        tag: kv.get("TAG").cloned().unwrap_or_default(),
        summary: kv.get("SUMMARY").cloned().unwrap_or_default(),
        warning,
    })
}

/// First listener port in a net/listeners/socks value (`"127.0.0.1:9150"`).
pub(crate) fn parse_listener_port(v: &str) -> Option<u16> {
    let first = v.split_whitespace().next()?.trim_matches('"');
    first.rsplit_once(':')?.1.parse().ok()
}

/// The address in a ControlPortWriteToFile file (`PORT=127.0.0.1:9151`).
pub(crate) fn parse_control_port_file(s: &str) -> Option<SocketAddr> {
    s.lines().find_map(|l| l.trim().strip_prefix("PORT=")?.parse().ok())
}

struct Control {
    reader: BufReader<TcpStream>,
    writer: TcpStream,
}

impl Control {
    fn connect(addr: SocketAddr) -> Result<Self, String> {
        // Never talk to a non-loopback control port (Brave guards this too).
        if !addr.ip().is_loopback() {
            return Err("tor: control port has a non-local address".into());
        }
        let s = TcpStream::connect_timeout(&addr, Duration::from_secs(5)).map_err(|e| format!("control port: {e}"))?;
        s.set_read_timeout(Some(Duration::from_secs(15))).ok();
        let writer = s.try_clone().map_err(|e| e.to_string())?;
        Ok(Control { reader: BufReader::new(s), writer })
    }

    fn command(&mut self, cmd: &str) -> Result<Reply, String> {
        self.writer
            .write_all(format!("{cmd}\r\n").as_bytes())
            .map_err(|e| format!("control port: {e}"))?;
        let r = read_reply(&mut self.reader)?;
        if r.code != 250 {
            // Never echo the AUTHENTICATE secret back in an error.
            let verb = cmd.split_whitespace().next().unwrap_or("");
            return Err(format!("tor refused {verb}: {} {}", r.code, r.lines.join(" ")));
        }
        Ok(r)
    }

    fn getinfo(&mut self, key: &str) -> Result<String, String> {
        let r = self.command(&format!("GETINFO {key}"))?;
        getinfo_value(&r, key).ok_or_else(|| format!("tor: no {key} in reply"))
    }
}

// ---------- the daemon ----------

pub(crate) struct Daemon {
    child: Child,
    ctl: Control,
    pub socks_port: u16,
    /// Last lines tor printed, for error messages.
    log: Arc<Mutex<VecDeque<String>>>,
}

impl Daemon {
    fn bootstrap(&mut self) -> Result<Bootstrap, String> {
        let v = self.ctl.getinfo("status/bootstrap-phase")?;
        parse_bootstrap(&v).ok_or_else(|| format!("tor: unreadable bootstrap status {v:?}"))
    }

    fn signal(&mut self, sig: &str) -> Result<(), String> {
        self.ctl.command(&format!("SIGNAL {sig}")).map(|_| ())
    }

    /// Windows: make tor listen on the base SocksPort plus one per Tor tab, and
    /// confirm every one is open. The base port is named explicitly so tor keeps
    /// that listener (and its streams) as it is.
    #[cfg_attr(not(windows), allow(dead_code))]
    fn set_socks_ports(&mut self, extra: &[u16]) -> Result<(), String> {
        self.ctl.command(&socks_setconf(self.socks_port, extra))?;
        let v = self.ctl.getinfo("net/listeners/socks")?;
        for p in extra {
            if !v.contains(&format!("\"127.0.0.1:{p}\"")) {
                return Err(format!("tor did not open SOCKS port {p}"));
            }
        }
        Ok(())
    }

    fn exited(&mut self) -> bool {
        !matches!(self.child.try_wait(), Ok(None))
    }

    fn log_tail(&self) -> String {
        last_lines(&self.log)
    }
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn last_lines(log: &Arc<Mutex<VecDeque<String>>>) -> String {
    let l = log.lock().unwrap_or_else(|e| e.into_inner());
    l.iter().rev().take(3).rev().cloned().collect::<Vec<_>>().join(" | ")
}

/// Write the torrc, spawn tor, and take control of it. Returns once the control
/// connection is authenticated and owns tor and the SOCKS port is known;
/// bootstrapping continues in tor (poll `Daemon::bootstrap`).
pub(crate) fn launch(paths: &TorPaths, owner_pid: u32) -> Result<Daemon, String> {
    // tor refuses to start if ClientOnionAuthDir is missing.
    let onion_auth = paths.data.join("onion-auth");
    std::fs::create_dir_all(&onion_auth).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // tor refuses a DataDirectory (or onion key dir) other users can read.
        for d in [&paths.data, &onion_auth] {
            let _ = std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o700));
        }
    }
    // Stale files from a previous run would point us at a dead port / old cookie.
    let _ = std::fs::remove_file(paths.control_port_file());
    let _ = std::fs::remove_file(paths.cookie_file());
    std::fs::write(&paths.torrc, torrc(paths, owner_pid)?).map_err(|e| e.to_string())?;
    // An empty defaults file, so tor never reads a system-wide torrc-defaults.
    std::fs::write(&paths.torrc_defaults, "# Even: intentionally empty\n").map_err(|e| e.to_string())?;

    let exe = paths.exe();
    let mut cmd = Command::new(&exe);
    hide_console(&mut cmd);
    // The Linux bundle keeps libevent/libssl/libcrypto next to tor.
    #[cfg(target_os = "linux")]
    if let Some(dir) = exe.parent() {
        cmd.env("LD_LIBRARY_PATH", dir);
    }
    let mut child = cmd
        .arg("-f")
        .arg(&paths.torrc)
        .arg("--defaults-torrc")
        .arg(&paths.torrc_defaults)
        .current_dir(exe.parent().unwrap_or(&paths.bin))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("could not run tor: {e}"))?;

    // Drain tor's output (it would block on a full pipe), keeping a short tail.
    let log: Arc<Mutex<VecDeque<String>>> = Arc::new(Mutex::new(VecDeque::new()));
    for pipe in [child.stdout.take().map(|p| Box::new(p) as Box<dyn Read + Send>), child.stderr.take().map(|p| Box::new(p) as Box<dyn Read + Send>)]
        .into_iter()
        .flatten()
    {
        let log = log.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(pipe).lines().map_while(Result::ok) {
                let mut l = log.lock().unwrap_or_else(|e| e.into_inner());
                if l.len() >= 40 {
                    l.pop_front();
                }
                l.push_back(line);
            }
        });
    }

    let fail = |child: &mut Child, msg: String| -> String {
        let _ = child.kill();
        let _ = child.wait();
        let tail = last_lines(&log);
        if tail.is_empty() {
            msg
        } else {
            format!("{msg} (tor: {tail})")
        }
    };

    // Wait for tor to publish its control port.
    let deadline = Instant::now() + Duration::from_secs(30);
    let addr = loop {
        if let Some(a) = std::fs::read_to_string(paths.control_port_file()).ok().as_deref().and_then(parse_control_port_file) {
            break a;
        }
        if !matches!(child.try_wait(), Ok(None)) {
            return Err(fail(&mut child, "tor exited during startup".into()));
        }
        if Instant::now() > deadline {
            return Err(fail(&mut child, "tor did not open its control port".into()));
        }
        std::thread::sleep(Duration::from_millis(100));
    };

    let mut ctl = match Control::connect(addr) {
        Ok(c) => c,
        Err(e) => return Err(fail(&mut child, e)),
    };
    let setup = (|| -> Result<u16, String> {
        let cookie = std::fs::read(paths.cookie_file()).map_err(|e| format!("tor cookie: {e}"))?;
        ctl.command(&format!("AUTHENTICATE {}", hex::encode(cookie)))?;
        // Tie tor's life to this control connection, then drop the pid-based
        // owner (TorControlPort.sys.mjs does the same pair).
        ctl.command("TAKEOWNERSHIP")?;
        ctl.command("RESETCONF __OwningControllerProcess")?;
        let v = ctl.getinfo("net/listeners/socks")?;
        parse_listener_port(&v).ok_or_else(|| format!("tor: unreadable SOCKS listener {v:?}"))
    })();
    match setup {
        Ok(socks_port) => Ok(Daemon { child, ctl, socks_port, log }),
        Err(e) => Err(fail(&mut child, e)),
    }
}

/// Poll bootstrap until 100% (or failure), reporting each change.
pub(crate) fn wait_bootstrapped(
    daemon: &Mutex<Option<Daemon>>,
    timeout: Duration,
    report: &dyn Fn(&Bootstrap),
) -> Result<(), String> {
    let deadline = Instant::now() + timeout;
    let mut last: Option<(u8, String)> = None;
    loop {
        let b = {
            let mut g = daemon.lock().unwrap_or_else(|e| e.into_inner());
            let d = g.as_mut().ok_or("Tor was stopped")?;
            if d.exited() {
                return Err(format!("tor exited while connecting ({})", d.log_tail()));
            }
            d.bootstrap()?
        };
        let key = (b.progress, b.summary.clone());
        if last.as_ref() != Some(&key) {
            report(&b);
            last = Some(key);
        }
        if b.progress >= 100 {
            return Ok(());
        }
        if Instant::now() > deadline {
            return Err(match b.warning {
                Some(w) => format!("Tor could not connect: {w}"),
                None => "Tor took too long to connect".into(),
            });
        }
        std::thread::sleep(Duration::from_millis(400));
    }
}

// ---------- app-level lifecycle ----------

/// Start tor in the background if it isn't running. Idempotent: returns the
/// current status, and progress arrives as "tor-status" events.
pub(crate) fn start(app: &AppHandle) -> TorStatus {
    let _ = APP.set(app.clone());
    if !supported() {
        set_error(UNSUPPORTED.into());
        return current();
    }
    let alive = DAEMON.lock().unwrap_or_else(|e| e.into_inner()).as_mut().map_or(false, |d| !d.exited());
    if alive && matches!(current().state.as_str(), "ready" | "bootstrapping") {
        return current();
    }
    if STARTING.swap(true, Ordering::SeqCst) {
        return current();
    }
    set_status(TorStatus::with("starting", 0, "Starting Tor"));
    std::thread::spawn(|| {
        let r = run_start();
        STARTING.store(false, Ordering::SeqCst);
        // A tor_stop during startup already reported "off"; don't overwrite it.
        if let Err(e) = r {
            *DAEMON.lock().unwrap_or_else(|e| e.into_inner()) = None;
            if current().state != "off" {
                set_error(e);
            }
        }
    });
    current()
}

fn run_start() -> Result<(), String> {
    let paths = default_paths().ok_or("no home directory")?;
    #[cfg(windows)]
    win::sweep(&paths);
    ensure_installed(&paths, &|p| {
        set_status(TorStatus::with("downloading", p, "Downloading Tor"));
    })?;
    set_status(TorStatus::with("starting", 0, "Starting Tor"));
    // Replace any previous (dead) daemon; dropping it kills the process.
    *DAEMON.lock().unwrap_or_else(|e| e.into_inner()) = None;
    let daemon = launch(&paths, std::process::id())?;
    let port = daemon.socks_port;
    *DAEMON.lock().unwrap_or_else(|e| e.into_inner()) = Some(daemon);
    wait_bootstrapped(&DAEMON, Duration::from_secs(180), &|b| {
        let mut st = TorStatus::with("bootstrapping", b.progress, &b.summary);
        st.socks_port = Some(port);
        if b.progress >= 100 {
            st.state = "ready".into();
        }
        set_status(st);
    })?;
    spawn_watchdog();
    Ok(())
}

/// Notice tor dying under us: Tor tabs are closed (their proxy now points at a
/// dead port) and the UI is told.
fn spawn_watchdog() {
    std::thread::spawn(|| loop {
        std::thread::sleep(Duration::from_secs(2));
        let mut g = DAEMON.lock().unwrap_or_else(|e| e.into_inner());
        let Some(d) = g.as_mut() else { return };
        if d.exited() {
            let tail = d.log_tail();
            *g = None;
            drop(g);
            // Status first, so nothing reopens a Tor tab against the dead port.
            set_error(format!("tor stopped unexpectedly ({tail})"));
            close_tor_tabs("stopped");
            return;
        }
    });
}

/// Stop tor and close every Tor tab.
pub(crate) fn stop() {
    let taken = DAEMON.lock().unwrap_or_else(|e| e.into_inner()).take();
    drop(taken); // Drop kills + reaps the process.
    // Status first, so nothing reopens a Tor tab against the dead port.
    set_status(TorStatus::off());
    close_tor_tabs("stopped");
}

/// App exit: kill tor without touching webviews (they are going away too).
pub(crate) fn shutdown() {
    let taken = DAEMON.lock().unwrap_or_else(|e| e.into_inner()).take();
    drop(taken);
}

// ---------- Tor tabs ----------

/// Tor tabs by webview label -> whether their proxy is in place yet.
static TABS: Mutex<BTreeMap<String, bool>> = Mutex::new(BTreeMap::new());

/// A store id that asks for Tor routing: "tor" or "tor:<anything>".
pub(crate) fn is_tor_store(store: Option<&str>) -> bool {
    matches!(store, Some(s) if s == "tor" || s.starts_with("tor:"))
}

pub(crate) fn is_tor_label(label: &str) -> bool {
    TABS.lock().unwrap_or_else(|e| e.into_inner()).contains_key(label)
}

/// May a Tor tab be created right now? Refuses (never loads direct) when the OS
/// can't route it or tor isn't bootstrapped.
pub(crate) fn check_can_open() -> Result<u16, String> {
    if !supported() {
        return Err(UNSUPPORTED.into());
    }
    ready_socks_port().ok_or_else(|| "Tor is not connected yet".to_string())
}

/// May this Tor tab navigate yet (its proxy is applied)? Non-Tor labels: yes.
pub(crate) fn navigate_allowed(label: &str) -> Result<(), String> {
    match TABS.lock().unwrap_or_else(|e| e.into_inner()).get(label) {
        Some(false) => Err("this Tor tab is not connected yet".into()),
        _ => Ok(()),
    }
}

/// Navigation policy for Tor tabs: plain http:// only for .onion (the onion
/// service is already end-to-end encrypted); everything else must be https.
pub(crate) fn url_allowed(url: &tauri::Url) -> bool {
    match url.scheme() {
        "http" => url.host_str().map_or(false, |h| h.trim_end_matches('.').ends_with(".onion")),
        "ws" => url.host_str().map_or(false, |h| h.trim_end_matches('.').ends_with(".onion")),
        _ => true,
    }
}

pub(crate) fn forget(label: &str) {
    TABS.lock().unwrap_or_else(|e| e.into_inner()).remove(label);
    #[cfg(windows)]
    win::release(label);
}

/// Windows: each Tor tab's own WebView2 environment (user-data folder + browser
/// arguments) and tor SocksPort. Must exist before the tab's webview is built:
/// WebView2 fixes the proxy when its browser process starts.
#[cfg(windows)]
pub(crate) mod win {
    use super::*;

    /// label -> (its SocksPort, its user-data folder)
    static WIN_TABS: Mutex<BTreeMap<String, (u16, PathBuf)>> = Mutex::new(BTreeMap::new());

    pub(crate) struct TabEnv {
        pub dir: PathBuf,
        pub args: String,
    }

    fn free_port() -> Result<u16, String> {
        let l = std::net::TcpListener::bind("127.0.0.1:0").map_err(|e| e.to_string())?;
        l.local_addr().map(|a| a.port()).map_err(|e| e.to_string())
    }

    fn sync_ports(ports: &[u16]) -> Result<(), String> {
        let mut g = DAEMON.lock().unwrap_or_else(|e| e.into_inner());
        match g.as_mut() {
            Some(d) => d.set_socks_ports(ports),
            None => Err("Tor is not running".into()),
        }
    }

    fn ports() -> Vec<u16> {
        WIN_TABS.lock().unwrap_or_else(|e| e.into_inner()).values().map(|(p, _)| *p).collect()
    }

    /// Open a SocksPort and a fresh user-data folder for a new Tor tab.
    pub(crate) fn tab_env(label: &str) -> Result<TabEnv, String> {
        check_can_open()?;
        let paths = default_paths().ok_or("no home directory")?;
        let port = free_port()?;
        let safe: String = label.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).collect();
        let dir = paths.webviews().join(format!("{safe}-{}", &new_nonce()[..8]));
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        WIN_TABS.lock().unwrap_or_else(|e| e.into_inner()).insert(label.to_string(), (port, dir.clone()));
        if let Err(e) = sync_ports(&ports()) {
            release(label);
            return Err(e);
        }
        Ok(TabEnv { dir, args: webview2_args(port) })
    }

    pub(crate) fn has_env(label: &str) -> bool {
        WIN_TABS.lock().unwrap_or_else(|e| e.into_inner()).contains_key(label)
    }

    /// Close a tab's SocksPort and delete its user-data folder (in the
    /// background: its WebView2 browser process may hold files for a moment).
    pub(crate) fn release(label: &str) {
        let Some((_, dir)) = WIN_TABS.lock().unwrap_or_else(|e| e.into_inner()).remove(label) else { return };
        let _ = sync_ports(&ports());
        remove_later(dir);
    }

    /// Every Tor tab is gone (stop / identity / tor died): drop all listeners
    /// and folders.
    pub(crate) fn release_all() {
        let dirs: Vec<PathBuf> =
            std::mem::take(&mut *WIN_TABS.lock().unwrap_or_else(|e| e.into_inner())).into_values().map(|(_, d)| d).collect();
        let _ = sync_ports(&[]);
        for d in dirs {
            remove_later(d);
        }
    }

    /// Startup: folders left by a crash, when no Tor tab is open.
    pub(crate) fn sweep(paths: &TorPaths) {
        if WIN_TABS.lock().unwrap_or_else(|e| e.into_inner()).is_empty() {
            let _ = std::fs::remove_dir_all(paths.webviews());
        }
    }

    fn remove_later(dir: PathBuf) {
        std::thread::spawn(move || {
            for _ in 0..30 {
                if std::fs::remove_dir_all(&dir).is_ok() || !dir.exists() {
                    return;
                }
                std::thread::sleep(Duration::from_secs(1));
            }
        });
    }
}

fn new_nonce() -> String {
    let mut b = [0u8; 16];
    // 128 bits, as TorDomainIsolator's crypto.getRandomValues(new Uint8Array(16)).
    if getrandom::getrandom(&mut b).is_err() {
        // Never reuse a fixed credential: fall back to time + address entropy.
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
        b.copy_from_slice(&t.to_le_bytes());
    }
    hex::encode(b)
}

#[derive(Serialize, Clone)]
#[cfg_attr(windows, allow(dead_code))]
struct TabEvent {
    label: String,
    error: String,
}

/// Point a freshly built Tor tab (still on about:blank) at tor with fresh
/// credentials, then load `url`. The proxy is set on the main thread BEFORE the
/// navigation is issued, so the tab's first request already goes through Tor.
/// If the proxy can't be applied the tab is closed, never loaded direct.
pub(crate) fn attach_tab<R: tauri::Runtime>(webview: &tauri::Webview<R>, url: Option<tauri::Url>) -> Result<(), String> {
    let port = check_can_open()?;
    let label = webview.label().to_string();
    TABS.lock().unwrap_or_else(|e| e.into_inner()).insert(label.clone(), false);
    apply_proxy(webview, port, url)
}

fn apply_proxy<R: tauri::Runtime>(webview: &tauri::Webview<R>, port: u16, then: Option<tauri::Url>) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let label = webview.label().to_string();
        let wv = webview.clone();
        let user = std::ffi::CString::new(label.clone()).map_err(|e| e.to_string())?;
        let pass = std::ffi::CString::new(new_nonce()).map_err(|e| e.to_string())?;
        webview
            .with_webview(move |pw| {
                let host = c"127.0.0.1";
                let ok = unsafe { ffi::even_tor_apply_proxy(pw.inner(), host.as_ptr(), port, user.as_ptr(), pass.as_ptr()) } == 1;
                if ok {
                    TABS.lock().unwrap_or_else(|e| e.into_inner()).insert(label.clone(), true);
                    if let Some(u) = then {
                        let _ = wv.navigate(u);
                    }
                } else {
                    forget(&label);
                    let _ = wv.emit("tor-tab-failed", TabEvent { label: label.clone(), error: UNSUPPORTED.into() });
                    let _ = wv.close();
                }
            })
            .map_err(|e| e.to_string())
    }
    #[cfg(target_os = "linux")]
    {
        use webkit2gtk::{NetworkProxyMode, NetworkProxySettings, WebContextExt, WebViewExt, WebsiteDataManagerExt};
        let label = webview.label().to_string();
        let wv = webview.clone();
        let uri = socks_uri(&label, &new_nonce(), port);
        webview
            .with_webview(move |pw| {
                // Only a tab's own ephemeral context (incognito, see
                // nbrowser::apply_store) may be proxied: setting the shared
                // context's proxy would route, and expose, every other tab.
                let ok = (|| {
                    let ctx = pw.inner().context()?;
                    if !ctx.is_ephemeral() {
                        return None;
                    }
                    let dm = ctx.website_data_manager()?;
                    let mut settings = NetworkProxySettings::new(Some(uri.as_str()), &[]);
                    dm.set_network_proxy_settings(NetworkProxyMode::Custom, Some(&mut settings));
                    Some(())
                })()
                .is_some();
                if ok {
                    TABS.lock().unwrap_or_else(|e| e.into_inner()).insert(label.clone(), true);
                    if let Some(u) = then {
                        let _ = wv.navigate(u);
                    }
                } else {
                    forget(&label);
                    let _ = wv.emit("tor-tab-failed", TabEvent { label: label.clone(), error: UNSUPPORTED.into() });
                    let _ = wv.close();
                }
            })
            .map_err(|e| e.to_string())
    }
    #[cfg(windows)]
    {
        // The proxy was fixed when the tab's own WebView2 environment started
        // (win::tab_env, from nbrowser). A Tor tab without one is closed.
        let _ = port;
        let label = webview.label().to_string();
        if !win::has_env(&label) {
            forget(&label);
            let _ = webview.close();
            return Err(UNSUPPORTED.into());
        }
        TABS.lock().unwrap_or_else(|e| e.into_inner()).insert(label, true);
        if let Some(u) = then {
            webview.navigate(u).map_err(|e| e.to_string())?;
        }
        Ok(())
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        let _ = (webview, port, then);
        Err(UNSUPPORTED.into())
    }
}

/// Close every Tor tab's webview (dropping its ephemeral data store) and tell
/// the browser panes to drop those tabs.
fn close_tor_tabs(reason: &str) {
    let labels: Vec<String> = std::mem::take(&mut *TABS.lock().unwrap_or_else(|e| e.into_inner())).into_keys().collect();
    let Some(app) = APP.get() else { return };
    for l in &labels {
        crate::bridge::stop_media_label(app, l);
        if let Some(wv) = app.get_webview(l) {
            let _ = wv.close();
        }
        crate::nbrowser::untrack(l);
    }
    #[cfg(windows)]
    win::release_all();
    let _ = app.emit("tor-tabs-reset", serde_json::json!({ "reason": reason, "labels": labels }));
}

// ---------- commands ----------

#[tauri::command]
pub fn tor_start(app: AppHandle) -> TorStatus {
    start(&app)
}

#[tauri::command]
pub fn tor_stop(app: AppHandle) -> TorStatus {
    let _ = APP.set(app);
    stop();
    current()
}

#[tauri::command]
pub fn tor_status(app: AppHandle) -> TorStatus {
    let _ = APP.set(app);
    let mut st = current();
    st.supported = supported();
    st
}

/// "New Tor identity": close all Tor tabs (their data stores go with them) and
/// ask tor for fresh circuits for everything new (SIGNAL NEWNYM).
#[tauri::command]
pub fn tor_new_identity(app: AppHandle) -> Result<(), String> {
    let _ = APP.set(app);
    close_tor_tabs("identity");
    let mut g = DAEMON.lock().unwrap_or_else(|e| e.into_inner());
    match g.as_mut() {
        Some(d) => d.signal("NEWNYM"),
        None => Ok(()), // nothing running: the next start is a fresh identity anyway
    }
}

/// "New circuit for this tab": new SOCKS credentials for the tab's store (so
/// IsolateSOCKSAuth puts it on a new circuit), then reload.
#[tauri::command]
pub fn tor_new_circuit(app: AppHandle, label: String) -> Result<(), String> {
    if !is_tor_label(&label) {
        return Err("not a Tor tab".into());
    }
    let port = check_can_open()?;
    let wv = app.get_webview(&label).ok_or("no webview")?;
    // Windows: a tab's WebView2 process keeps the proxy it started with, so
    // the only renewal is NEWNYM: new circuits for every Tor tab's new
    // connections (TorStatus.circuit_scope = "all" tells the UI).
    #[cfg(windows)]
    {
        let _ = port;
        let mut g = DAEMON.lock().unwrap_or_else(|e| e.into_inner());
        g.as_mut().ok_or("Tor is not running")?.signal("NEWNYM")?;
    }
    #[cfg(not(windows))]
    apply_proxy(&wv, port, None)?;
    // Queued after the proxy swap on the main thread, so the reload uses it.
    wv.reload().map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn paths() -> TorPaths {
        TorPaths::under(Path::new("/Users/me/.even/tor"))
    }

    #[test]
    fn torrc_has_tor_browser_argument_set() {
        let t = torrc(&paths(), 4242).unwrap();
        for want in [
            "DataDirectory \"/Users/me/.even/tor/data\"",
            "SocksPort 127.0.0.1:auto IsolateSOCKSAuth",
            "ControlPort 127.0.0.1:auto",
            "ControlPortWriteToFile \"/Users/me/.even/tor/data/control-port\"",
            "CookieAuthentication 1",
            "CookieAuthFile \"/Users/me/.even/tor/data/control_auth_cookie\"",
            "__OwningControllerProcess 4242",
            "AvoidDiskWrites 1",
            "GeoIPFile \"/Users/me/.even/tor/bin/data/geoip\"",
        ] {
            assert!(t.lines().any(|l| l == want), "missing {want:?} in\n{t}");
        }
        // Loopback only: no listener may bind a public interface.
        for l in t.lines().filter(|l| l.starts_with("SocksPort") || l.starts_with("ControlPort ")) {
            assert!(l.contains("127.0.0.1:"), "{l}");
        }
    }

    #[test]
    fn torrc_quotes_paths() {
        let p = TorPaths::under(Path::new("/Users/a b/q\"x"));
        let t = torrc(&p, 1).unwrap();
        assert!(t.contains("DataDirectory \"/Users/a b/q\\\"x/data\""), "{t}");
        let bad = TorPaths::under(Path::new("/tmp/a\nControlPort 0.0.0.0:1"));
        assert!(torrc(&bad, 1).is_err());
    }

    #[test]
    fn reads_single_and_multiline_replies() {
        let mut c = Cursor::new("250 OK\r\n");
        assert_eq!(read_reply(&mut c).unwrap(), Reply { code: 250, lines: vec!["OK".into()] });

        let mut c = Cursor::new(
            "250-status/bootstrap-phase=NOTICE BOOTSTRAP PROGRESS=100 TAG=done SUMMARY=\"Done\"\r\n250 OK\r\n",
        );
        let r = read_reply(&mut c).unwrap();
        assert_eq!(r.code, 250);
        let v = getinfo_value(&r, "status/bootstrap-phase").unwrap();
        assert_eq!(v, "NOTICE BOOTSTRAP PROGRESS=100 TAG=done SUMMARY=\"Done\"");

        let mut c = Cursor::new("515 Authentication failed: Wrong length on authentication cookie.\r\n");
        let r = read_reply(&mut c).unwrap();
        assert_eq!(r.code, 515);
    }

    #[test]
    fn reads_data_blocks_and_dot_stuffing() {
        let mut c = Cursor::new("250+config-text=\r\nSocksPort 1\r\n..dotted\r\n.\r\n250 OK\r\n");
        let r = read_reply(&mut c).unwrap();
        assert_eq!(getinfo_value(&r, "config-text").unwrap(), "SocksPort 1\n.dotted");
        assert_eq!(r.lines.last().unwrap(), "OK");
    }

    #[test]
    fn rejects_truncated_and_malformed_replies() {
        assert!(read_reply(&mut Cursor::new("")).is_err());
        assert!(read_reply(&mut Cursor::new("250-partial\r\n")).is_err());
        assert!(read_reply(&mut Cursor::new("25\r\n")).is_err());
        assert!(read_reply(&mut Cursor::new("abc OK\r\n")).is_err());
    }

    #[test]
    fn parses_bootstrap_phases() {
        let b = parse_bootstrap("NOTICE BOOTSTRAP PROGRESS=45 TAG=requesting_descriptors SUMMARY=\"Asking for relay descriptors\"").unwrap();
        assert_eq!(b.progress, 45);
        assert_eq!(b.tag, "requesting_descriptors");
        assert_eq!(b.summary, "Asking for relay descriptors");
        assert_eq!(b.warning, None);

        let w = parse_bootstrap(
            "WARN BOOTSTRAP PROGRESS=10 TAG=conn_done SUMMARY=\"Connected to a relay\" WARNING=\"Connection refused\" REASON=CONNECTREFUSED COUNT=3 RECOMMENDATION=ignore",
        )
        .unwrap();
        assert_eq!(w.progress, 10);
        assert_eq!(w.warning.as_deref(), Some("Connection refused"));

        let q = parse_kv("SUMMARY=\"say \\\"hi\\\"\" X=1");
        assert_eq!(q["SUMMARY"], "say \"hi\"");
        assert_eq!(q["X"], "1");
        assert!(parse_bootstrap("NOTICE BOOTSTRAP TAG=done").is_none());
    }

    #[test]
    fn parses_ports() {
        assert_eq!(parse_listener_port("\"127.0.0.1:9150\""), Some(9150));
        assert_eq!(parse_listener_port("\"127.0.0.1:41001\" \"[::1]:41002\""), Some(41001));
        assert_eq!(parse_listener_port(""), None);
        assert_eq!(parse_control_port_file("PORT=127.0.0.1:9151\n"), "127.0.0.1:9151".parse().ok());
        assert_eq!(parse_control_port_file("garbage"), None);
    }

    #[test]
    fn tor_store_ids_and_nav_policy() {
        assert!(is_tor_store(Some("tor")));
        assert!(is_tor_store(Some("tor:tab-t3")));
        assert!(!is_tor_store(Some("torrent")));
        assert!(!is_tor_store(Some("incognito")));
        assert!(!is_tor_store(None));
        let u = |s: &str| tauri::Url::parse(s).unwrap();
        assert!(url_allowed(&u("https://example.com/")));
        assert!(url_allowed(&u("about:blank")));
        assert!(url_allowed(&u("http://duckduckgogg42xjoc72x3sjasowoarfbgcmvfimaftt6twagswzczad.onion/")));
        assert!(!url_allowed(&u("http://example.com/")));
        assert!(!url_allowed(&u("http://onion.example.com/")));
        assert!(!url_allowed(&u("ws://example.com/")));
        assert_eq!(new_nonce().len(), 32);
        assert_ne!(new_nonce(), new_nonce());
    }

    /// End-to-end daemon path: download + verify + unpack + launch + bootstrap,
    #[test]
    fn bundle_names_and_pins_per_platform() {
        // Hosts with no official build (linux/windows on ARM) get None, and
        // supported() follows it there.
        match bundle_for_target() {
            Some((platform, sha)) => {
                assert_eq!(sha.len(), 64);
                let url = bundle_url(platform);
                assert!(url.starts_with("https://dist.torproject.org/torbrowser/15.0.25/tor-expert-bundle-"), "{url}");
                assert!(url.ends_with(&format!("{platform}-15.0.25.tar.gz")), "{url}");
                if cfg!(target_os = "macos") {
                    assert!(platform.starts_with("macos-"));
                }
            }
            None => {
                assert!(!cfg!(target_os = "macos"));
                if cfg!(any(target_os = "linux", windows)) {
                    assert!(!supported());
                }
            }
        }
        // Every pin is a distinct lowercase SHA-256.
        let pins = [
            BUNDLE_SHA256_AARCH64,
            BUNDLE_SHA256_X86_64,
            BUNDLE_SHA256_LINUX_X86_64,
            BUNDLE_SHA256_LINUX_I686,
            BUNDLE_SHA256_WINDOWS_X86_64,
            BUNDLE_SHA256_WINDOWS_I686,
        ];
        for p in pins {
            assert!(p.len() == 64 && p.bytes().all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()), "{p}");
        }
        let uniq: std::collections::BTreeSet<_> = pins.iter().collect();
        assert_eq!(uniq.len(), pins.len());
    }

    #[test]
    fn linux_proxy_uri_carries_escaped_credentials() {
        assert_eq!(socks_uri("tab-t2", "ab12", 9150), "socks5://tab-t2:ab12@127.0.0.1:9150");
        // Anything outside the unreserved set is percent-encoded, so a label can
        // never break out of the userinfo.
        assert_eq!(socks_uri("b tab@x:y/z", "n", 1), "socks5://b%20tab%40x%3Ay%2Fz:n@127.0.0.1:1");
    }

    #[test]
    fn windows_args_proxy_everything_and_keep_wry_defaults() {
        let a = webview2_args(51234);
        assert!(a.contains("--disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection"));
        assert!(a.contains("--proxy-server=socks5://127.0.0.1:51234"));
        assert!(a.contains("--proxy-bypass-list=<-loopback>"));
        assert!(a.contains("--host-resolver-rules=\"MAP * ~NOTFOUND , EXCLUDE 127.0.0.1\""));
        assert!(a.contains("--force-webrtc-ip-handling-policy=disable_non_proxied_udp"));
    }

    #[test]
    fn per_tab_socks_ports_keep_the_base_listener() {
        assert_eq!(socks_setconf(9150, &[]), "SETCONF SocksPort=\"127.0.0.1:9150 IsolateSOCKSAuth\"");
        assert_eq!(
            socks_setconf(9150, &[50001, 50002]),
            "SETCONF SocksPort=\"127.0.0.1:9150 IsolateSOCKSAuth\" SocksPort=\"127.0.0.1:50001 IsolateSOCKSAuth\" SocksPort=\"127.0.0.1:50002 IsolateSOCKSAuth\""
        );
    }

    /// in a temp dir (never ~/.even). Network heavy, so ignored by default:
    ///   cargo test --lib tor::tests::smoke_bootstrap -- --ignored --nocapture
    #[test]
    #[ignore]
    fn smoke_bootstrap() {
        let root = std::env::temp_dir().join(format!("even-tor-smoke-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let p = TorPaths::under(&root);
        ensure_installed(&p, &|pct| {
            if pct % 25 == 0 {
                eprintln!("download {pct}%");
            }
        })
        .expect("install");
        // A second call must be a no-op (stamp matches).
        ensure_installed(&p, &|_| panic!("re-downloaded")).unwrap();
        let d = launch(&p, std::process::id()).expect("launch");
        let port = d.socks_port;
        eprintln!("socks port {port}");
        let m = Mutex::new(Some(d));
        wait_bootstrapped(&m, Duration::from_secs(180), &|b| eprintln!("bootstrap {}% {}", b.progress, b.summary))
            .expect("bootstrap");
        let out = Command::new("curl")
            .args(["-s", "--max-time", "60", "--socks5-hostname"])
            .arg(format!("127.0.0.1:{port}"))
            .arg("https://check.torproject.org/api/ip")
            .output()
            .expect("curl");
        let body = String::from_utf8_lossy(&out.stdout).to_string();
        eprintln!("check.torproject.org: {body}");
        // NEWNYM must be accepted by the owning controller.
        m.lock().unwrap().as_mut().unwrap().signal("NEWNYM").expect("newnym");
        drop(m); // kills tor
        let _ = std::fs::remove_dir_all(&root);
        assert!(body.contains("\"IsTor\":true"), "{body}");
    }
}
