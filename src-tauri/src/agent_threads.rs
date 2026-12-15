//! Agent chat threads on disk: `~/.even/agent-threads/<install_id>.json`.
//!
//! The chat panel used to keep every thread in the app webview's localStorage,
//! which WebKit caps at 5 MiB per origin and fails silently past it. A handful
//! of long agent chats filled it, and then themes, layouts and every other
//! setting stopped saving too. Threads now live here, one file per install,
//! written atomically (temp file + rename) so a crash never leaves half a
//! thread. The webview owns the contents (a JSON object it builds); Rust only
//! stores, returns and deletes it.
//!
//! An agent can hold several threads. The original one is `<install_id>.json`;
//! every other is `<install_id>--<thread>.json`, and its file stem is the
//! thread's key everywhere in the app.
//!
//! All commands are async so the file I/O never runs on the macOS main thread.

use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;

fn dir() -> Result<PathBuf, String> {
    let home = crate::home_var().map_err(|e| format!("HOME: {e}"))?;
    Ok(PathBuf::from(home).join(".even").join("agent-threads"))
}

/// Install ids are hex digests; anything else could escape the directory.
fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 128 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn path_for(id: &str) -> Result<PathBuf, String> {
    if !valid_id(id) {
        return Err(format!("invalid install id: {id:?}"));
    }
    Ok(dir()?.join(format!("{id}.json")))
}

pub(crate) fn write_atomic(path: &PathBuf, body: &str) -> Result<(), String> {
    let parent = path.parent().ok_or("thread path has no parent")?;
    fs::create_dir_all(parent).map_err(|e| format!("create {}: {e}", parent.display()))?;
    let tmp = path.with_extension("json.tmp");
    fs::write(&tmp, body.as_bytes()).map_err(|e| format!("write thread: {e}"))?;
    fs::rename(&tmp, path).map_err(|e| format!("commit thread: {e}"))
}

/// Reject anything that is not a JSON object, so a bad write can never replace
/// a good thread with something the panel cannot read.
fn check_object(json: &str) -> Result<(), String> {
    match serde_json::from_str::<serde_json::Value>(json) {
        Ok(v) if v.is_object() => Ok(()),
        Ok(_) => Err("thread must be a JSON object".into()),
        Err(e) => Err(format!("thread json: {e}")),
    }
}

/// The stored thread, or None when this install has none yet.
#[tauri::command]
pub async fn agent_thread_load(install_id: String) -> Result<Option<String>, String> {
    let path = path_for(&install_id)?;
    match fs::read_to_string(&path) {
        Ok(s) => Ok(Some(s)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!("read thread: {e}")),
    }
}

#[tauri::command]
pub async fn agent_thread_save(install_id: String, json: String) -> Result<(), String> {
    check_object(&json)?;
    write_atomic(&path_for(&install_id)?, &json)
}

/// Migration from localStorage: write only when no file exists yet, so a stale
/// browser copy can never overwrite a newer thread. Returns whether it wrote.
#[tauri::command]
pub async fn agent_thread_save_if_absent(install_id: String, json: String) -> Result<bool, String> {
    check_object(&json)?;
    let path = path_for(&install_id)?;
    if path.exists() {
        return Ok(false);
    }
    write_atomic(&path, &json)?;
    Ok(true)
}

#[tauri::command]
pub async fn agent_thread_delete(install_id: String) -> Result<(), String> {
    match fs::remove_file(path_for(&install_id)?) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("delete thread: {e}")),
    }
}

/// One thread of an agent, for the panel's thread picker.
#[derive(serde::Serialize)]
pub struct ThreadInfo {
    /// The file stem: `<install_id>` or `<install_id>--<thread>`.
    key: String,
    /// The first thing the user asked, cut short; empty for a thread with no
    /// user message yet.
    title: String,
    updated_ms: u64,
    messages: usize,
}

/// The install a thread key belongs to.
fn install_of(key: &str) -> &str {
    key.split_once("--").map(|(i, _)| i).unwrap_or(key)
}

fn thread_title(v: &serde_json::Value) -> (String, usize) {
    let msgs = v.get("messages").and_then(|m| m.as_array());
    let count = msgs.map(|m| m.len()).unwrap_or(0);
    if let Some(t) = v.get("title").and_then(|t| t.as_str()).filter(|t| !t.trim().is_empty()) {
        return (t.trim().to_string(), count);
    }
    let first_user = msgs.into_iter().flatten().find(|m| m.get("role").and_then(|r| r.as_str()) == Some("user"));
    let text: String = first_user
        .and_then(|m| m.get("parts"))
        .and_then(|p| p.as_array())
        .into_iter()
        .flatten()
        .filter_map(|p| p.get("text").and_then(|t| t.as_str()))
        .collect::<Vec<_>>()
        .join(" ");
    // Attachments ride in the message text after a marker; the title is the ask.
    let text = text.split("[Attached files]").next().unwrap_or("").split_whitespace().collect::<Vec<_>>().join(" ");
    let title: String = text.chars().take(60).collect();
    (if text.chars().count() > 60 { format!("{title}…") } else { title }, count)
}

/// When the thread was last talked in: its newest message's time. (The file's
/// own time also moves when the thread is renamed or saved again.)
fn last_message_ms(v: &serde_json::Value) -> Option<u64> {
    let msgs = v.get("messages")?.as_array()?;
    msgs.iter().filter_map(|m| m.get("ts").and_then(|t| t.as_u64())).max()
}

/// Every stored thread of one install, newest first.
#[tauri::command]
pub async fn agent_thread_list(install_id: String) -> Result<Vec<ThreadInfo>, String> {
    if !valid_id(&install_id) {
        return Err(format!("invalid install id: {install_id:?}"));
    }
    list_in(&dir()?, &install_id)
}

fn list_in(dir: &PathBuf, install_id: &str) -> Result<Vec<ThreadInfo>, String> {
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("list threads: {e}")),
    };
    let mut out = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(key) = name.strip_suffix(".json") else { continue };
        if install_of(key) != install_id {
            continue;
        }
        let updated_ms = entry
            .metadata()
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        let v = fs::read_to_string(entry.path()).ok().and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok());
        let updated_ms = v.as_ref().and_then(last_message_ms).unwrap_or(updated_ms);
        let (title, messages) = v.map(|v| thread_title(&v)).unwrap_or_default();
        out.push(ThreadInfo { key: key.to_string(), title, updated_ms, messages });
    }
    out.sort_by(|a, b| b.updated_ms.cmp(&a.updated_ms));
    Ok(out)
}

/// Delete the threads of every install not in `keep` (removed agents, and
/// versions an update superseded). Every thread of a kept install stays.
/// Returns how many it deleted.
#[tauri::command]
pub async fn agent_thread_prune(keep: Vec<String>) -> Result<usize, String> {
    prune_in(&dir()?, &keep.into_iter().collect())
}

fn prune_in(dir: &PathBuf, keep: &HashSet<String>) -> Result<usize, String> {
    let entries = match fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(format!("list threads: {e}")),
    };
    let mut removed = 0;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let Some(id) = name.strip_suffix(".json") else { continue };
        // The assistant is not an installed package, so no list of those names it.
        if install_of(id) == crate::ea::INSTALL_ID {
            continue;
        }
        if !keep.contains(install_of(id)) && fs::remove_file(entry.path()).is_ok() {
            removed += 1;
        }
    }
    Ok(removed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_ids_that_could_escape_the_directory() {
        assert!(valid_id("8fb39873be26dd8232c0c06a4327d4ef"));
        assert!(!valid_id(""));
        assert!(!valid_id("../secrets"));
        assert!(!valid_id("a/b"));
        assert!(!valid_id("a.json"));
    }

    #[test]
    fn only_json_objects_are_stored() {
        assert!(check_object(r#"{"messages":[]}"#).is_ok());
        assert!(check_object("[]").is_err());
        assert!(check_object("{").is_err());
    }

    #[test]
    fn prune_keeps_only_listed_installs_and_ignores_other_files() {
        let d = std::env::temp_dir().join(format!("even-threads-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        for f in ["keep.json", "keep--t2.json", "gone.json", "notes.txt", "ea.json", "ea--t1.json"] {
            fs::write(d.join(f), "{}").unwrap();
        }
        let removed = prune_in(&d, &["keep".to_string()].into_iter().collect()).unwrap();
        assert_eq!(removed, 1);
        assert!(d.join("keep.json").exists());
        assert!(d.join("keep--t2.json").exists(), "every thread of a kept install stays");
        assert!(!d.join("gone.json").exists());
        assert!(d.join("ea.json").exists() && d.join("ea--t1.json").exists(), "the assistant's chats are never pruned");
        assert!(d.join("notes.txt").exists());
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn lists_one_installs_threads_with_titles() {
        let d = std::env::temp_dir().join(format!("even-threads-list-{}", std::process::id()));
        let _ = fs::remove_dir_all(&d);
        fs::create_dir_all(&d).unwrap();
        let msg = |t: &str| format!(r#"{{"v":1,"sessions":{{}},"messages":[{{"id":"a","role":"user","parts":[{{"type":"text","text":"{t}"}}]}}]}}"#);
        fs::write(d.join("abc.json"), msg("first thread")).unwrap();
        fs::write(d.join("abc--t2.json"), msg("second thread\\n\\n[Attached files]\\n- /x")).unwrap();
        fs::write(d.join("other.json"), msg("not mine")).unwrap();
        let mut got: Vec<(String, String)> = list_in(&d, "abc").unwrap().into_iter().map(|t| (t.key, t.title)).collect();
        got.sort();
        assert_eq!(got, [("abc".into(), "first thread".into()), ("abc--t2".into(), "second thread".into())]);
        let _ = fs::remove_dir_all(&d);
    }

    #[test]
    fn a_thread_is_as_old_as_its_newest_message() {
        let v = serde_json::json!({ "title": "Kept", "messages": [
            { "role": "user", "ts": 1000 }, { "role": "assistant" }, { "role": "user", "ts": 5000 }, { "role": "assistant" }
        ]});
        assert_eq!(last_message_ms(&v), Some(5000));
        assert_eq!(last_message_ms(&serde_json::json!({ "messages": [{ "role": "user" }] })), None);
        assert_eq!(thread_title(&v).0, "Kept");
    }
}
