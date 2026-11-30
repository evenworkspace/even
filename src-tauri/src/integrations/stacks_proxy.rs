//! Even Stacks HTTPS proxy: a managed Caddy that fronts local web services with
//! trusted TLS, so they load over `https://<service>.localhost:7443` instead of
//! plain http (which breaks secure cookies, Safari/WKWebView, and "open over
//! HTTP" guards). Cross-OS by design: a per-OS/arch Caddy binary, a single high
//! port so root is never needed, the local CA kept under `~/.even/stacks`, and
//! `caddy trust` to install that CA on macOS / Windows / Linux.

use serde_json::{json, Value};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use tauri::{AppHandle, Emitter};

/// Caddy release we target. Pinned and bumped deliberately after testing.
const CADDY_VERSION: &str = "2.11.4";
const HTTPS_PORT_DEFAULT: u16 = 7443;
const ADMIN_ADDR: &str = "localhost:2019";

// ---------- paths ----------

fn stacks_home() -> PathBuf {
    crate::home_os()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".even")
        .join("stacks")
}
fn caddy_dir() -> PathBuf {
    stacks_home().join("bin").join(CADDY_VERSION)
}
fn caddy_binary() -> PathBuf {
    let exe = if std::env::consts::OS == "windows" { "caddy.exe" } else { "caddy" };
    caddy_dir().join(exe)
}
fn caddyfile_path() -> PathBuf {
    stacks_home().join("Caddyfile")
}
/// Caddy keeps its CA + state here (we point XDG_DATA_HOME at it on every OS, so
/// the same CA is used by `run` and `trust`, and it stays under our tree).
fn caddy_data_home() -> PathBuf {
    stacks_home().join("data")
}
fn caddy_config_home() -> PathBuf {
    stacks_home().join("config")
}
fn ca_root_cert() -> PathBuf {
    caddy_data_home()
        .join("caddy")
        .join("pki")
        .join("authorities")
        .join("local")
        .join("root.crt")
}
fn state_file() -> PathBuf {
    stacks_home().join("https.json")
}

fn https_port() -> u16 {
    std::env::var("EVEN_STACKS_HTTPS_PORT")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(HTTPS_PORT_DEFAULT)
}

// ---------- persisted state (enabled / trusted survive restarts) ----------

fn read_state() -> Value {
    std::fs::read_to_string(state_file())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| json!({ "enabled": false, "trusted": false }))
}
fn write_state(enabled: bool, trusted: bool) {
    if let Some(p) = state_file().parent() {
        let _ = std::fs::create_dir_all(p);
    }
    let _ = std::fs::write(state_file(), json!({ "enabled": enabled, "trusted": trusted }).to_string());
}

// ---------- caddy binary download ----------

fn caddy_asset() -> (String, bool) {
    let os = match std::env::consts::OS {
        "macos" => "mac",
        "windows" => "windows",
        _ => "linux",
    };
    let arch = if std::env::consts::ARCH == "x86_64" { "amd64" } else { "arm64" };
    let is_win = os == "windows";
    let ext = if is_win { "zip" } else { "tar.gz" };
    (format!("caddy_{CADDY_VERSION}_{os}_{arch}.{ext}"), is_win)
}

/// Download a single file with a few retries (Caddy is ~15 MB, no resume needed).
fn fetch(url: &str, dest: &Path) -> Result<(), String> {
    use std::io::Write;
    if let Some(p) = dest.parent() {
        std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
    }
    let mut last = String::from("download failed");
    for attempt in 0..4u32 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(600 * attempt as u64));
        }
        let resp = match ureq::get(url).timeout(Duration::from_secs(60)).call() {
            Ok(r) => r,
            Err(e) => {
                last = e.to_string();
                continue;
            }
        };
        let mut reader = resp.into_reader();
        let mut buf = Vec::new();
        if let Err(e) = reader.read_to_end(&mut buf) {
            last = e.to_string();
            continue;
        }
        let tmp = dest.with_extension("part");
        if let Err(e) = std::fs::File::create(&tmp).and_then(|mut f| f.write_all(&buf)) {
            last = e.to_string();
            continue;
        }
        std::fs::rename(&tmp, dest).map_err(|e| e.to_string())?;
        return Ok(());
    }
    Err(last)
}

fn extract(archive: &Path, dest: &Path, is_zip: bool) -> Result<(), String> {
    std::fs::create_dir_all(dest).map_err(|e| e.to_string())?;
    let mut cmd = crate::proc::command("tar");
    cmd.arg(if is_zip { "-xf" } else { "-xzf" }).arg(archive).arg("-C").arg(dest);
    if cmd.status().map_err(|e| e.to_string())?.success() {
        Ok(())
    } else {
        Err("failed to extract caddy archive".into())
    }
}

fn caddy_ensure(app: &AppHandle) -> Result<(), String> {
    if caddy_binary().exists() {
        return Ok(());
    }
    let _ = app.emit("stacks-https-changed", json!({ "stage": "downloading" }));
    let (asset, is_zip) = caddy_asset();
    let url = format!("https://github.com/caddyserver/caddy/releases/download/v{CADDY_VERSION}/{asset}");
    let dir = caddy_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let tmp = dir.join(&asset);
    fetch(&url, &tmp)?;
    extract(&tmp, &dir, is_zip)?;
    let _ = std::fs::remove_file(&tmp);

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let bin = caddy_binary();
        if let Ok(meta) = std::fs::metadata(&bin) {
            let mut perm = meta.permissions();
            perm.set_mode(0o755);
            let _ = std::fs::set_permissions(&bin, perm);
        }
    }
    #[cfg(target_os = "macos")]
    {
        let _ = crate::proc::command("xattr").arg("-dr").arg("com.apple.quarantine").arg(&dir).status();
    }
    if !caddy_binary().exists() {
        return Err("caddy binary missing after extract".into());
    }
    Ok(())
}

// ---------- caddy process ----------

struct Proxy {
    child: Child,
}
fn proxy() -> &'static Mutex<Option<Proxy>> {
    static P: OnceLock<Mutex<Option<Proxy>>> = OnceLock::new();
    P.get_or_init(|| Mutex::new(None))
}

/// A `caddy` command with our isolated data/config dirs, so the CA + state live
/// under `~/.even/stacks` on every platform (Caddy honors XDG_*_HOME).
fn caddy_cmd() -> Command {
    let mut cmd = crate::proc::command(caddy_binary());
    cmd.env("XDG_DATA_HOME", caddy_data_home())
        .env("XDG_CONFIG_HOME", caddy_config_home())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd
}

/// The Caddy admin API answering means an instance is up (ours, or one orphaned
/// by a previous app run that still holds the port).
fn caddy_admin_up() -> bool {
    ureq::get(&format!("http://{ADMIN_ADDR}/config/"))
        .timeout(Duration::from_millis(400))
        .call()
        .is_ok()
}

fn proxy_alive() -> bool {
    {
        let mut g = proxy().lock().unwrap();
        if let Some(p) = g.as_mut() {
            match p.child.try_wait() {
                Ok(Some(_)) => *g = None, // our child died; fall through to admin check
                _ => return true,
            }
        }
    }
    // No live child handle (e.g. after an app restart): an orphaned Caddy may
    // still be serving. The admin API answering confirms it.
    caddy_admin_up()
}

/// Build the Caddyfile: internal CA for all sites, bound to loopback, one TLS
/// vhost per web service on the shared high port. Empty routes is valid (the
/// proxy runs with nothing to forward yet).
fn caddyfile_contents(port: u16, routes: &[(String, u16)]) -> String {
    // `auto_https disable_redirects` keeps cert automation but drops the :80
    // HTTP->HTTPS redirect server, which would need root to bind a privileged port.
    // Bind both loopbacks: `<host>.localhost` resolves to ::1 and 127.0.0.1, and
    // WebViews often try IPv6 first. Loopback-only keeps it off the LAN.
    let mut s = String::new();
    s.push_str(&format!(
        "{{\n\tadmin {ADMIN_ADDR}\n\tskip_install_trust\n\tlocal_certs\n\tauto_https disable_redirects\n\tdefault_bind 127.0.0.1 ::1\n}}\n\n"
    ));
    for (sub, upstream) in routes {
        s.push_str(&format!(
            "https://{sub}.localhost:{port} {{\n\treverse_proxy 127.0.0.1:{upstream}\n}}\n\n"
        ));
    }
    s
}

async fn current_routes() -> Vec<(String, u16)> {
    crate::integrations::docker::web_services().await.unwrap_or_default()
}

fn write_caddyfile(routes: &[(String, u16)]) -> Result<(), String> {
    if let Some(p) = caddyfile_path().parent() {
        std::fs::create_dir_all(p).map_err(|e| e.to_string())?;
    }
    std::fs::write(caddyfile_path(), caddyfile_contents(https_port(), routes)).map_err(|e| e.to_string())
}

/// Start Caddy (idempotent). Waits until the admin API answers.
fn start_proxy(app: &AppHandle, routes: &[(String, u16)]) -> Result<(), String> {
    caddy_ensure(app)?;
    write_caddyfile(routes)?;
    // If an instance is already up (ours or an orphan from a prior run), push the
    // new config to it instead of spawning a second one that would fail to bind.
    if caddy_admin_up() {
        return reload_proxy();
    }
    let port = https_port();
    let mut cmd = caddy_cmd();
    cmd.arg("run").arg("--config").arg(caddyfile_path()).arg("--adapter").arg("caddyfile");
    let child = cmd.spawn().map_err(|e| e.to_string())?;
    *proxy().lock().unwrap() = Some(Proxy { child });

    // Wait for the admin API to come up (config provisioning issues the CA + certs).
    let admin = format!("http://{ADMIN_ADDR}/config/");
    for _ in 0..40 {
        if ureq::get(&admin).timeout(Duration::from_millis(500)).call().is_ok() {
            let _ = app.emit("stacks-https-changed", json!({ "stage": "running", "port": port }));
            return Ok(());
        }
        if !proxy_alive() {
            return Err("caddy exited on startup (port in use or bad config)".into());
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    Err("caddy did not become ready in time".into())
}

/// Push a new config to a running Caddy via the admin API; restart if reload fails.
fn reload_proxy() -> Result<(), String> {
    let status = caddy_cmd()
        .arg("reload")
        .arg("--config")
        .arg(caddyfile_path())
        .arg("--adapter")
        .arg("caddyfile")
        .status()
        .map_err(|e| e.to_string())?;
    if status.success() {
        Ok(())
    } else {
        // Reload can fail if Caddy died; force a fresh start.
        if let Some(mut p) = proxy().lock().unwrap().take() {
            let _ = p.child.kill();
        }
        Err("caddy reload failed".into())
    }
}

fn stop_proxy() {
    if let Some(mut p) = proxy().lock().unwrap().take() {
        let _ = p.child.kill();
    }
    // Also stop an instance we don't hold a handle to (adopted orphan) via the
    // admin API, so "disable" actually frees the port.
    if caddy_admin_up() {
        let _ = caddy_cmd().arg("stop").status();
    }
}

/// Whether Caddy's local CA is installed in the OS trust store. macOS can be
/// checked live (System keychain); elsewhere we fall back to the persisted flag
/// set after the user runs the trust command.
fn detect_trusted() -> bool {
    #[cfg(target_os = "macos")]
    {
        if let Ok(out) = crate::proc::command("security")
            .args(["find-certificate", "-a", "-c", "Caddy Local Authority", "/Library/Keychains/System.keychain"])
            .output()
        {
            if out.status.success() && !out.stdout.is_empty() {
                return true;
            }
        }
    }
    read_state().get("trusted").and_then(|v| v.as_bool()).unwrap_or(false)
}

/// The shell command that installs the local CA. Must run in a terminal so sudo
/// (macOS/Linux) can prompt for a password / UAC (Windows) can elevate; it fails
/// silently when spawned headless from the app.
fn caddy_trust_command() -> String {
    let q = |p: PathBuf| {
        let s = p.to_string_lossy().to_string();
        if std::env::consts::OS == "windows" { format!("\"{s}\"") } else { format!("'{s}'") }
    };
    if std::env::consts::OS == "windows" {
        format!("set XDG_DATA_HOME={} && set XDG_CONFIG_HOME={} && {} trust",
            caddy_data_home().to_string_lossy(), caddy_config_home().to_string_lossy(), q(caddy_binary()))
    } else {
        format!("XDG_DATA_HOME={} XDG_CONFIG_HOME={} {} trust",
            q(caddy_data_home()), q(caddy_config_home()), q(caddy_binary()))
    }
}

fn status_value() -> Value {
    let st = read_state();
    json!({
        "installed": caddy_binary().exists(),
        "running": proxy_alive(),
        "enabled": st.get("enabled").and_then(|v| v.as_bool()).unwrap_or(false),
        "trusted": detect_trusted(),
        "ca_present": ca_root_cert().exists(),
        "port": https_port(),
        "version": CADDY_VERSION,
    })
}

// ---------- commands ----------

/// Proxy status (installed / running / enabled / trusted / port).
#[tauri::command]
pub async fn stacks_https_status() -> Result<Value, String> {
    Ok(status_value())
}

/// Turn HTTPS on: download Caddy if needed, route every web service, start the
/// proxy. Persisted so it auto-resumes on next launch.
#[tauri::command]
pub async fn stacks_https_enable(app: AppHandle) -> Result<Value, String> {
    let routes = current_routes().await;
    let services = routes.len();
    tauri::async_runtime::spawn_blocking(move || {
        start_proxy(&app, &routes)?;
        let trusted = read_state().get("trusted").and_then(|v| v.as_bool()).unwrap_or(false);
        write_state(true, trusted);
        crate::telemetry::track("stacks.https_enabled", json!({ "services": services }));
        Ok::<Value, String>(status_value())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Turn HTTPS off (stops the proxy; the CA stays installed).
#[tauri::command]
pub async fn stacks_https_disable(app: AppHandle) -> Result<Value, String> {
    stop_proxy();
    let trusted = read_state().get("trusted").and_then(|v| v.as_bool()).unwrap_or(false);
    write_state(false, trusted);
    let _ = app.emit("stacks-https-changed", json!({ "stage": "stopped" }));
    crate::telemetry::track("stacks.https_disabled", Value::Null);
    Ok(status_value())
}

/// Re-route after a service starts/stops/launches. No-op unless HTTPS is on.
#[tauri::command]
pub async fn stacks_https_sync(app: AppHandle) -> Result<Value, String> {
    let enabled = read_state().get("enabled").and_then(|v| v.as_bool()).unwrap_or(false);
    if !enabled {
        return Ok(status_value());
    }
    let routes = current_routes().await;
    tauri::async_runtime::spawn_blocking(move || {
        // start_proxy reloads if already running, starts it otherwise.
        let _ = start_proxy(&app, &routes);
        Ok::<Value, String>(status_value())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Prepare to install Caddy's local CA and return the command to run in a
/// terminal. We don't execute it from here: `caddy trust` shells to sudo/UAC,
/// which needs an interactive prompt and fails when spawned headless. The panel
/// runs the returned command in an Even terminal where the user can authenticate.
/// After it succeeds, `https://<service>.localhost` is trusted by browsers + WebViews.
#[tauri::command]
pub async fn stacks_https_trust(app: AppHandle) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        caddy_ensure(&app)?;
        // A CA must exist to install; a brief proxy run provisions it if missing.
        if !ca_root_cert().exists() {
            let _ = start_proxy(&app, &[]);
        }
        Ok::<Value, String>(json!({
            "command": caddy_trust_command(),
            "trusted": detect_trusted(),
        }))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Auto-start the proxy on app launch if the user left HTTPS enabled.
pub fn resume_if_enabled(app: &AppHandle) {
    if read_state().get("enabled").and_then(|v| v.as_bool()) != Some(true) {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        let routes = current_routes().await;
        let _ = tauri::async_runtime::spawn_blocking(move || start_proxy(&app, &routes)).await;
    });
}
