//! `even serve`: Even always on, so the assistant's routines, Telegram and the
//! phone pager keep working while the window is closed.
//!
//! * `even serve` / `--serve` (or `EVEN_SERVE=1`) starts with the window hidden.
//! * While serving, or with "Always on" enabled, closing the window hides it
//!   instead of quitting, and the machine is kept from idle-sleeping (macOS
//!   `caffeinate`, Linux `systemd-inhibit`) so the heartbeat keeps beating.
//! * "Always on" also registers Even to start at login in serve mode
//!   (macOS LaunchAgent, Linux XDG autostart, Windows Run key).
//! * A headless Linux server runs it under a virtual display: `xvfb-run even serve`.

use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use tauri::{AppHandle, Manager};

static SERVING: AtomicBool = AtomicBool::new(false);
static AWAKE: Mutex<Option<Child>> = Mutex::new(None);

pub fn requested() -> bool {
    let argv: Vec<String> = std::env::args().collect();
    argv.get(1).map(|a| a == "serve").unwrap_or(false)
        || argv.iter().any(|a| a == "--serve")
        || std::env::var("EVEN_SERVE").map(|v| v == "1").unwrap_or(false)
}

#[derive(Default, Serialize, Deserialize, Clone)]
#[serde(rename_all = "camelCase", default)]
pub struct AlwaysOn {
    pub enabled: bool,
}

fn always_on() -> AlwaysOn {
    crate::ea::read_json("always-on.json")
}

/// Whether closing the window should hide it rather than quit.
pub fn keep_running() -> bool {
    SERVING.load(Ordering::Relaxed) || always_on().enabled
}

/// Called from setup.
pub fn start(app: &AppHandle) {
    if requested() {
        SERVING.store(true, Ordering::Relaxed);
        if let Some(w) = app.get_webview_window("main") {
            let _ = w.hide();
        }
    }
    if keep_running() {
        keep_awake(true);
    }
}

pub fn show_main(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

/// Hold (or release) a "do not idle-sleep" assertion for as long as Even runs.
fn keep_awake(on: bool) {
    let mut g = AWAKE.lock().unwrap_or_else(|e| e.into_inner());
    if !on {
        if let Some(mut c) = g.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        return;
    }
    if g.is_some() {
        return;
    }
    let pid = std::process::id().to_string();
    #[cfg(target_os = "macos")]
    let child = std::process::Command::new("caffeinate").args(["-is", "-w", &pid]).spawn();
    #[cfg(target_os = "linux")]
    let child = {
        let _ = &pid;
        std::process::Command::new("systemd-inhibit")
            .args([
                "--what=idle:sleep",
                "--who=Even",
                "--why=Your assistant is always on",
                "--mode=block",
                "sleep",
                "infinity",
            ])
            .spawn()
    };
    #[cfg(target_os = "windows")]
    let child: std::io::Result<Child> = {
        let _ = &pid;
        Err(std::io::Error::other("Windows keeps running; sleep is the OS power plan's call"))
    };
    if let Ok(c) = child {
        *g = Some(c);
    }
}

pub fn shutdown() {
    keep_awake(false);
}

fn exe() -> Result<String, String> {
    std::env::current_exe()
        .map(|p| p.display().to_string())
        .map_err(|e| e.to_string())
}

fn home() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

fn set_login_item(enabled: bool) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        let p = home().join("Library/LaunchAgents/dev.even.serve.plist");
        if enabled {
            let exe = exe()?;
            let esc = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
            let plist = format!(
                r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>dev.even.serve</string>
  <key>ProgramArguments</key><array><string>{}</string><string>--serve</string></array>
  <key>RunAtLoad</key><true/>
  <key>ProcessType</key><string>Interactive</string>
</dict>
</plist>
"#,
                esc(&exe)
            );
            if let Some(d) = p.parent() {
                std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
            }
            std::fs::write(&p, plist).map_err(|e| e.to_string())?;
        } else {
            let _ = std::fs::remove_file(&p);
        }
    }
    #[cfg(target_os = "linux")]
    {
        let p = home().join(".config/autostart/even-serve.desktop");
        if enabled {
            let exe = exe()?;
            let desktop = format!(
                "[Desktop Entry]\nType=Application\nName=Even (always on)\nExec=\"{exe}\" --serve\nX-GNOME-Autostart-enabled=true\nNoDisplay=true\n"
            );
            if let Some(d) = p.parent() {
                std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
            }
            std::fs::write(&p, desktop).map_err(|e| e.to_string())?;
        } else {
            let _ = std::fs::remove_file(&p);
        }
    }
    #[cfg(target_os = "windows")]
    {
        let key = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
        let status = if enabled {
            let exe = exe()?;
            std::process::Command::new("reg")
                .args(["add", key, "/v", "EvenServe", "/t", "REG_SZ", "/d", &format!("\"{exe}\" --serve"), "/f"])
                .status()
        } else {
            std::process::Command::new("reg").args(["delete", key, "/v", "EvenServe", "/f"]).status()
        };
        if enabled && !status.map(|s| s.success()).unwrap_or(false) {
            return Err("could not register Even to start at login".into());
        }
    }
    Ok(())
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServeStatus {
    pub always_on: bool,
    pub serving: bool,
}

#[tauri::command]
pub fn ea_always_on_get() -> ServeStatus {
    ServeStatus { always_on: always_on().enabled, serving: SERVING.load(Ordering::Relaxed) }
}

#[tauri::command]
pub fn ea_always_on_set(enabled: bool) -> Result<ServeStatus, String> {
    set_login_item(enabled)?;
    crate::ea::write_json("always-on.json", &AlwaysOn { enabled })?;
    keep_awake(enabled || SERVING.load(Ordering::Relaxed));
    Ok(ea_always_on_get())
}
