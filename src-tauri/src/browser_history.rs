//! Browser history on disk: `~/.even/browser-history.json`.
//!
//! The per-Space history (src/lib/history.ts) used to live in the app
//! webview's localStorage, where it shared WebKit's 5 MiB per-origin cap with
//! every other setting. At over a megabyte it was the biggest tenant, and when
//! the origin filled up, themes, layouts and bookmarks silently stopped saving.
//! It now lives here, written atomically (temp file + rename, the same writer
//! agent chat threads use) so a crash never leaves half a file. The webview
//! owns the contents (a JSON object of Space id to visits); Rust only stores
//! and returns it.
//!
//! All commands are async so the file I/O never runs on the macOS main thread.

use std::fs;
use std::path::PathBuf;

fn path() -> Result<PathBuf, String> {
    let home = crate::home_var().map_err(|e| format!("HOME: {e}"))?;
    Ok(PathBuf::from(home).join(".even").join("browser-history.json"))
}

/// Reject anything that is not a JSON object, so a bad write can never replace
/// good history with something the browser cannot read.
fn check_object(json: &str) -> Result<(), String> {
    match serde_json::from_str::<serde_json::Value>(json) {
        Ok(v) if v.is_object() => Ok(()),
        Ok(_) => Err("history must be a JSON object".into()),
        Err(e) => Err(format!("history json: {e}")),
    }
}

/// The stored history, or None before the first save.
#[tauri::command]
pub async fn browser_history_load() -> Result<Option<String>, String> {
    match fs::read_to_string(path()?) {
        Ok(s) => Ok(Some(s)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("read history: {e}")),
    }
}

#[tauri::command]
pub async fn browser_history_save(json: String) -> Result<(), String> {
    check_object(&json)?;
    crate::agent_threads::write_atomic(&path()?, &json)
}

/// Migration from localStorage: write only when no file exists yet, so a stale
/// browser copy can never overwrite newer history. Returns whether it wrote.
#[tauri::command]
pub async fn browser_history_save_if_absent(json: String) -> Result<bool, String> {
    check_object(&json)?;
    let p = path()?;
    if p.exists() {
        return Ok(false);
    }
    crate::agent_threads::write_atomic(&p, &json)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_json_objects_are_stored() {
        assert!(check_object(r#"{"default":[{"url":"https://a.test/","title":"","ts":1}]}"#).is_ok());
        assert!(check_object("[]").is_err());
        assert!(check_object("null").is_err());
        assert!(check_object("{").is_err());
    }
}
