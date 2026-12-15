//! Publish the app's active theme to disk.
//!
//! Even's theme lives in the app webview's localStorage, which is invisible to
//! anything outside that origin. A local surface like Even Canvas (its own
//! loopback server) has no way to ask the app what the user picked. So the app
//! writes the resolved theme out whenever it changes, and those surfaces read
//! the file. One writer, many readers, no IPC to keep alive.

use std::fs;
use std::path::PathBuf;

fn theme_path() -> Result<PathBuf, String> {
    let home = crate::home_var().map_err(|e| format!("HOME: {e}"))?;
    Ok(PathBuf::from(home).join(".even").join("theme.json"))
}

/// Write the active theme snapshot (a JSON object the frontend builds) to
/// `~/.even/theme.json`. Written via a temp file + rename so a reader never sees
/// half a theme.
#[tauri::command]
pub fn even_theme_publish(theme_json: String) -> Result<(), String> {
    // Reject anything that is not a JSON object: this file is read by other
    // surfaces, and a malformed write would break them until the next change.
    let parsed: serde_json::Value =
        serde_json::from_str(&theme_json).map_err(|e| format!("theme json: {e}"))?;
    if !parsed.is_object() {
        return Err("theme must be a JSON object".into());
    }
    let path = theme_path()?;
    let parent = path.parent().ok_or("theme path has no parent")?;
    fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, theme_json.as_bytes()).map_err(|e| format!("write theme: {e}"))?;
    fs::rename(&tmp, &path).map_err(|e| format!("commit theme: {e}"))?;
    Ok(())
}

/// Read the published theme back. Returns `None` when nothing has been published
/// yet (a fresh install, or an app that has not painted once).
#[tauri::command(async)]
pub fn even_theme_read() -> Result<Option<serde_json::Value>, String> {
    let path = theme_path()?;
    match fs::read_to_string(&path) {
        Ok(s) => Ok(serde_json::from_str(&s).ok()),
        Err(_) => Ok(None),
    }
}
