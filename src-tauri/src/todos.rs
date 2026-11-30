//! Per-folder to-do lists, persisted to `~/.even/todos.json`.
//!
//! Shared between the UI (Tauri commands) and agents (the control bridge's
//! `/todos` routes), so an agent can fill the list, work through it, and check
//! items off in the SAME view the user sees. Each pinned/selected folder gets its
//! own list, keyed by its path; the home/no-folder case is keyed `"~"` (matching
//! the frontend). A process-wide lock serialises the read-modify-write so the UI
//! and a bridge call never clobber each other.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::json;
use tauri::{AppHandle, Emitter};

fn home() -> PathBuf {
    crate::home_os()
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

fn store_path() -> PathBuf {
    home().join(".even").join("todos.json")
}

/// Serialises all read-modify-write access to the JSON store.
fn lock() -> &'static Mutex<()> {
    static L: OnceLock<Mutex<()>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(()))
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Todo {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub notes: String,
    /// Lifecycle status (see STATUSES). Kept in sync with `done`.
    #[serde(default)]
    pub status: String,
    /// Convenience flag mirroring status ∈ {done, closed}. Retained for back-compat.
    #[serde(default)]
    pub done: bool,
    #[serde(default, rename = "createdAt")]
    pub created_at: i64,
    #[serde(default, rename = "updatedAt")]
    pub updated_at: i64,
}

type Store = BTreeMap<String, Vec<Todo>>;

/// The status lifecycle, in cycle order. `done` and `closed` count as complete.
pub const STATUSES: [&str; 5] = ["pending", "in_progress", "review", "done", "closed"];

fn is_status(s: &str) -> bool {
    STATUSES.contains(&s)
}
fn done_from_status(s: &str) -> bool {
    s == "done" || s == "closed"
}

/// Fill in a todo's `status` (older items carry only the `done` bool) and keep
/// `done` in sync with it, so both fields are always coherent on the way out.
fn normalize(t: &mut Todo) {
    if !is_status(&t.status) {
        t.status = if t.done { "done" } else { "pending" }.to_string();
    }
    t.done = done_from_status(&t.status);
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Time + per-process counter so two adds in the same millisecond don't collide.
fn mint_id() -> String {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{:x}-{:x}", now_ms(), n)
}

/// Normalise a folder argument to a store key (empty/none → home "~"). Trailing
/// slashes are stripped so `/path` and `/path/` (the UI vs an agent via the
/// bridge) can never split one folder's list into two buckets.
pub fn folder_key(folder: Option<String>) -> String {
    match folder {
        Some(f) if !f.is_empty() => {
            let trimmed = f.trim_end_matches('/');
            if trimmed.is_empty() { "/".to_string() } else { trimmed.to_string() }
        }
        _ => "~".to_string(),
    }
}

fn read_store() -> Store {
    let mut store: Store = fs::read_to_string(store_path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    for list in store.values_mut() {
        for t in list.iter_mut() {
            normalize(t);
        }
    }
    store
}

fn write_store(store: &Store) -> Result<(), String> {
    let p = store_path();
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let body = serde_json::to_string_pretty(store).map_err(|e| e.to_string())?;
    fs::write(&p, body).map_err(|e| e.to_string())
}

fn emit_changed(app: &AppHandle, folder: &str, action: &str, changed: Option<&Todo>) {
    let _ = app.emit("even-todos-changed", json!({ "folder": folder }));
    // Even Memory WP3 capture: spool a "todo" event for the changed item
    // (source "todo", kind "todo", session = folder; settings-gated).
    crate::memory_capture::spool_todo_change(folder, action, changed);
}

// ---------- core ops (shared by the Tauri commands and the control bridge) ----------

/// The list for a folder (empty if none).
pub fn list(folder: &str) -> Vec<Todo> {
    let _g = lock().lock().unwrap_or_else(|e| e.into_inner());
    read_store().remove(folder).unwrap_or_default()
}

/// Append a todo (optional notes + initial status); returns the updated list.
pub fn add(
    app: &AppHandle,
    folder: &str,
    title: &str,
    notes: &str,
    status: &str,
) -> Result<Vec<Todo>, String> {
    let title = title.trim();
    if title.is_empty() {
        return Err("a title is required".into());
    }
    let out = {
        let _g = lock().lock().unwrap_or_else(|e| e.into_inner());
        let mut store = read_store();
        let now = now_ms();
        let list = store.entry(folder.to_string()).or_default();
        let mut todo = Todo {
            id: mint_id(),
            title: title.to_string(),
            notes: notes.to_string(),
            status: if is_status(status) { status } else { "pending" }.to_string(),
            done: false,
            created_at: now,
            updated_at: now,
        };
        normalize(&mut todo);
        list.push(todo);
        let out = list.clone();
        write_store(&store)?;
        out
    };
    emit_changed(app, folder, "add", out.last());
    Ok(out)
}

/// Patch a todo's title/notes/status/done (each optional); returns the updated
/// list. `status` takes precedence over the legacy `done` flag when both are given.
pub fn update(
    app: &AppHandle,
    folder: &str,
    id: &str,
    title: Option<String>,
    notes: Option<String>,
    done: Option<bool>,
    status: Option<String>,
) -> Result<Vec<Todo>, String> {
    if let Some(ref s) = status {
        if !is_status(s) {
            return Err(format!(
                "invalid status '{s}' — use one of: {}",
                STATUSES.join(", ")
            ));
        }
    }
    let out = {
        let _g = lock().lock().unwrap_or_else(|e| e.into_inner());
        let mut store = read_store();
        let list = store.get_mut(folder).ok_or("no todos for that folder")?;
        let t = list.iter_mut().find(|t| t.id == id).ok_or("no such todo")?;
        if let Some(v) = title {
            t.title = v;
        }
        if let Some(v) = notes {
            t.notes = v;
        }
        if let Some(v) = status {
            t.status = v;
        } else if let Some(v) = done {
            t.status = if v { "done" } else { "pending" }.to_string();
        }
        t.updated_at = now_ms();
        normalize(t);
        let out = list.clone();
        write_store(&store)?;
        out
    };
    emit_changed(app, folder, "update", out.iter().find(|t| t.id == id));
    Ok(out)
}

/// Quick toggle between complete (done) and pending; returns the updated list.
pub fn toggle(app: &AppHandle, folder: &str, id: &str) -> Result<Vec<Todo>, String> {
    let out = {
        let _g = lock().lock().unwrap_or_else(|e| e.into_inner());
        let mut store = read_store();
        let list = store.get_mut(folder).ok_or("no todos for that folder")?;
        let t = list.iter_mut().find(|t| t.id == id).ok_or("no such todo")?;
        t.status = if done_from_status(&t.status) { "pending" } else { "done" }.to_string();
        t.updated_at = now_ms();
        normalize(t);
        let out = list.clone();
        write_store(&store)?;
        out
    };
    emit_changed(app, folder, "toggle", out.iter().find(|t| t.id == id));
    Ok(out)
}

/// Remove a todo by id; returns the updated list (an emptied bucket is dropped).
pub fn remove(app: &AppHandle, folder: &str, id: &str) -> Result<Vec<Todo>, String> {
    let removed;
    let out = {
        let _g = lock().lock().unwrap_or_else(|e| e.into_inner());
        let mut store = read_store();
        let list = store.entry(folder.to_string()).or_default();
        removed = list.iter().find(|t| t.id == id).cloned();
        list.retain(|t| t.id != id);
        let out = list.clone();
        if out.is_empty() {
            store.remove(folder);
        }
        write_store(&store)?;
        out
    };
    emit_changed(app, folder, "remove", removed.as_ref());
    Ok(out)
}

/// Merge legacy localStorage buckets, only for folders the store doesn't already
/// have — a one-time migration the frontend runs with its `even.todos.v1` data.
pub fn import_legacy(raw: &str) -> Result<(), String> {
    let incoming: Store = serde_json::from_str(raw).map_err(|e| e.to_string())?;
    let _g = lock().lock().unwrap_or_else(|e| e.into_inner());
    let mut store = read_store();
    let mut changed = false;
    for (k, v) in incoming {
        if !store.contains_key(&k) {
            store.insert(k, v);
            changed = true;
        }
    }
    if changed {
        write_store(&store)?;
    }
    Ok(())
}

// ---------- Tauri commands (the UI) ----------

#[tauri::command]
pub fn todos_list(folder: Option<String>) -> Vec<Todo> {
    list(&folder_key(folder))
}

#[tauri::command]
pub fn todos_add(
    app: AppHandle,
    folder: Option<String>,
    title: String,
    notes: Option<String>,
    status: Option<String>,
) -> Result<Vec<Todo>, String> {
    add(
        &app,
        &folder_key(folder),
        &title,
        notes.as_deref().unwrap_or(""),
        status.as_deref().unwrap_or(""),
    )
}

#[tauri::command]
pub fn todos_update(
    app: AppHandle,
    folder: Option<String>,
    id: String,
    title: Option<String>,
    notes: Option<String>,
    done: Option<bool>,
    status: Option<String>,
) -> Result<Vec<Todo>, String> {
    update(&app, &folder_key(folder), &id, title, notes, done, status)
}

#[tauri::command]
pub fn todos_toggle(
    app: AppHandle,
    folder: Option<String>,
    id: String,
) -> Result<Vec<Todo>, String> {
    toggle(&app, &folder_key(folder), &id)
}

#[tauri::command]
pub fn todos_remove(
    app: AppHandle,
    folder: Option<String>,
    id: String,
) -> Result<Vec<Todo>, String> {
    remove(&app, &folder_key(folder), &id)
}

#[tauri::command]
pub fn todos_import_legacy(json: String) -> Result<(), String> {
    import_legacy(&json)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sandbox() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("even-todos-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        std::env::set_var("HOME", &dir);
        dir
    }

    #[test]
    fn store_roundtrip_without_app_emit() {
        let _env = crate::test_env_lock(); // serialize HOME mutation across tests
        let _dir = sandbox();
        // Exercise the file logic directly (no AppHandle needed): write the store
        // by hand through read/write, mirroring what add/update/remove persist.
        assert!(list("~").is_empty());

        let mut store = read_store();
        let now = now_ms();
        store.entry("~".to_string()).or_default().push(Todo {
            id: mint_id(),
            title: "first".into(),
            notes: String::new(),
            status: String::new(),
            done: false,
            created_at: now,
            updated_at: now,
        });
        write_store(&store).unwrap();

        let got = list("~");
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].title, "first");
        // An empty status normalises to "pending" on read.
        assert_eq!(got[0].status, "pending");

        // Legacy import only fills folders we don't already have.
        import_legacy(
            r#"{"~":[{"id":"x","title":"legacy"}],"/p":[{"id":"y","title":"kept","done":true}]}"#,
        )
        .unwrap();
        assert_eq!(list("~").len(), 1, "existing folder is not clobbered");
        let p = list("/p");
        assert_eq!(p.len(), 1);
        assert_eq!(p[0].title, "kept");
        // A legacy done=true item (no status) normalises to status "done".
        assert!(p[0].done && p[0].status == "done" && p[0].notes.is_empty());
    }

    #[test]
    fn folder_key_normalizes_trailing_slashes() {
        assert_eq!(folder_key(Some("/a/b/".into())), "/a/b");
        assert_eq!(folder_key(Some("/a/b//".into())), "/a/b");
        assert_eq!(folder_key(Some("/a/b".into())), "/a/b");
        assert_eq!(folder_key(Some("/".into())), "/");
        assert_eq!(folder_key(Some(String::new())), "~");
        assert_eq!(folder_key(None), "~");
    }

    #[test]
    fn status_lifecycle_is_validated_and_synced() {
        assert!(is_status("in_progress") && !is_status("nope"));
        // done flag derives from status.
        let mut t = Todo {
            id: "1".into(),
            title: "t".into(),
            notes: String::new(),
            status: "review".into(),
            done: true, // stale; normalize should clear it
            created_at: 0,
            updated_at: 0,
        };
        normalize(&mut t);
        assert!(!t.done, "review is not complete");
        t.status = "closed".into();
        normalize(&mut t);
        assert!(t.done, "closed counts as complete");
    }
}
