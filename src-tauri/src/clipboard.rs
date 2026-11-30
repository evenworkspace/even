// System-clipboard writes for the app's own UI. The wry webview's async
// clipboard API is unreliable (WKWebView rejects writes without a paste
// grant, and execCommand support varies), so the frontend shim routes copies
// through this command. The bridge's /clipboard/write endpoint for agents
// shares the same helper.
use std::io::Write as _;

pub fn write_text(text: &str) -> Result<(), String> {
    if text.len() > 1_000_000 {
        return Err("clipboard text exceeds 1 MB".into());
    }
    let mut cmd = if cfg!(target_os = "macos") {
        std::process::Command::new("pbcopy")
    } else if cfg!(target_os = "windows") {
        std::process::Command::new("clip")
    } else if std::env::var("WAYLAND_DISPLAY").is_ok() {
        std::process::Command::new("wl-copy")
    } else {
        let mut c = std::process::Command::new("xclip");
        c.args(["-selection", "clipboard"]);
        c
    };
    let mut child = cmd
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|e| format!("clipboard helper: {e}"))?;
    child
        .stdin
        .take()
        .ok_or("clipboard helper has no stdin")?
        .write_all(text.as_bytes())
        .map_err(|e| e.to_string())?;
    let status = child.wait().map_err(|e| e.to_string())?;
    if !status.success() {
        return Err("clipboard helper failed".into());
    }
    Ok(())
}

// Async so the helper spawn/wait never runs on the main thread (Windows `clip`
// in particular).
#[tauri::command]
pub async fn clipboard_write_text(text: String) -> Result<(), String> {
    write_text(&text)
}
