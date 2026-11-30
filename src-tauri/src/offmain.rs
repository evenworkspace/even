//! Run blocking work off the main thread from async commands.
//!
//! A synchronous `#[tauri::command]` executes on the main thread, inside the
//! calling webview's IPC handler — any blocking call there (subprocess wait,
//! HTTP, SQLite, keychain) freezes the entire UI, and creating a webview
//! deadlocks on Windows. Commands that do blocking work should be `async fn`s
//! that push the work through this helper onto tokio's blocking pool.

/// Run `f` on the blocking pool and await its result. The outer `Err` is a
/// join failure (the closure panicked) — callers either `?` it into their own
/// error type or fall back to a default.
pub(crate) async fn run<T: Send + 'static>(
    f: impl FnOnce() -> T + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| e.to_string())
}
