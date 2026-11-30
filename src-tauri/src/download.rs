// Browser downloads.
//
// WKWebView only installs a download delegate when wry is given a download
// handler, so without `on_download` downloads silently fail. We wire `on_download`
// on every browser tab + app webview to `handle`, which decides where the file
// lands: ask the user via a native Save panel (default), or auto-save to the
// remembered folder. The folder the user last saved into is remembered as the
// default for next time. Progress is surfaced to the UI via `browser-download`
// events; the Save/folder panels are native (filepanel.m) rather than the dialog
// plugin, whose blocking call would deadlock on the download callback's thread.
//
// THE RULE, learned the hard way: `handle` must never open a modal dialog, or
// anything else that pumps a nested run loop. wry invokes it while holding a
// `RefCell::borrow_mut` on this very handler (wkwebview/download.rs, and the same
// shape in webkitgtk/webview2), so a modal loop that delivers the *next*
// download's decide-destination callback re-enters that borrow and aborts the
// whole app. Any page that starts two downloads at once (an "export all" button,
// a link clicked twice) killed Even on the spot. Both paths below therefore pick a
// destination without asking and defer the panel to a worker thread: the http(s)
// take-over path asks before it streams, and the wry-native path (blob:/data:,
// and everything off macOS) parks the bytes in a staging file and asks once they
// have landed.

use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::os::raw::c_char;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use serde::Serialize;
use serde_json::json;
use tauri::webview::DownloadEvent;
use tauri::{AppHandle, Emitter, Manager};

// ---------- native file panels (filepanel.m) ----------

#[cfg(target_os = "macos")]
extern "C" {
    fn even_save_panel(suggested: *const c_char, dir: *const c_char) -> *mut c_char;
    fn even_choose_folder(dir: *const c_char) -> *mut c_char;
    fn even_free_cstr(p: *mut c_char);
    // Read the Cookie header that applies to `url` from a webview's cookie store
    // (download_cookies.m), so a Rust-streamed download keeps the page session.
    fn even_cookies_for(store_id: *const u8, url: *const c_char) -> *mut c_char;
}

#[cfg(target_os = "macos")]
fn take_path(ptr: *mut c_char) -> Option<PathBuf> {
    if ptr.is_null() {
        return None;
    }
    let s = unsafe { CStr::from_ptr(ptr) }.to_string_lossy().into_owned();
    unsafe { even_free_cstr(ptr) };
    if s.is_empty() {
        None
    } else {
        Some(PathBuf::from(s))
    }
}

/// Native "Save As" panel pre-filled with `suggested`, opening at `dir`. `None`
/// means the user cancelled (→ abort the download).
#[cfg(target_os = "macos")]
fn save_panel(suggested: &str, dir: &Path) -> Option<PathBuf> {
    let sug = CString::new(suggested).ok()?;
    let d = CString::new(dir.to_string_lossy().as_bytes()).ok()?;
    take_path(unsafe { even_save_panel(sug.as_ptr(), d.as_ptr()) })
}

/// Native folder picker, opening at `dir`. `None` means cancelled.
#[cfg(target_os = "macos")]
fn pick_folder(dir: &Path) -> Option<PathBuf> {
    let d = CString::new(dir.to_string_lossy().as_bytes()).ok()?;
    take_path(unsafe { even_choose_folder(d.as_ptr()) })
}

/// Windows / Linux: rfd's blocking dialogs (IFileDialog / XDG portal). These
/// pump a modal loop, which is fine from the download callback's UI-thread
/// context, same as the NSSavePanel path on macOS. Returning None on cancel
/// aborts the download — previously these stubs ALWAYS returned None, which
/// silently cancelled every download on Windows while "ask where to save"
/// (the default) was on.
#[cfg(not(target_os = "macos"))]
fn save_panel(suggested: &str, dir: &Path) -> Option<PathBuf> {
    rfd::FileDialog::new()
        .set_directory(dir)
        .set_file_name(suggested)
        .save_file()
}
#[cfg(not(target_os = "macos"))]
fn pick_folder(dir: &Path) -> Option<PathBuf> {
    rfd::FileDialog::new().set_directory(dir).pick_folder()
}

// ---------- settings persistence ----------

fn even_home() -> PathBuf {
    crate::home_var().map(PathBuf::from).unwrap_or_default()
}

fn settings_path() -> PathBuf {
    even_home().join(".even").join("downloads.json")
}

/// The default download folder when nothing has been chosen yet: ~/Downloads,
/// falling back to the home dir.
fn default_dir() -> PathBuf {
    let home = even_home();
    let dl = home.join("Downloads");
    if dl.is_dir() {
        dl
    } else {
        home
    }
}

fn read_settings() -> (PathBuf, bool) {
    if let Ok(txt) = std::fs::read_to_string(settings_path()) {
        if let Ok(v) = serde_json::from_str::<serde_json::Value>(&txt) {
            let dir = v
                .get("dir")
                .and_then(|x| x.as_str())
                .map(PathBuf::from)
                .filter(|d| !d.as_os_str().is_empty())
                .unwrap_or_else(default_dir);
            // Default behaviour: ask where to save each download.
            let ask = v.get("ask").and_then(|x| x.as_bool()).unwrap_or(true);
            return (dir, ask);
        }
    }
    (default_dir(), true)
}

// ---------- state ----------

#[derive(Clone, Serialize)]
pub struct DownloadItem {
    id: u64,
    url: String,
    path: String,
    name: String,
    /// "active" | "done" | "failed" | "cancelled"
    status: String,
    /// Bytes written to disk so far.
    received: u64,
    /// Total bytes if known. For http(s) downloads we stream the file in Rust and
    /// read Content-Length, so this is usually populated → a real progress bar.
    /// None (chunked responses, blob:/data: downloads) → indeterminate bar.
    total: Option<u64>,
    /// True when Rust owns this download (it was taken over and streamed via
    /// ureq). The streamer sets the final status, so wry's post-cancel Finished
    /// event must not touch it. Not sent to the UI.
    #[serde(skip)]
    rust: bool,
    /// True while a wry-native download sits in a staging file and still owes the
    /// user a Save panel (`relocate_after_download` clears it). Not sent to the UI.
    #[serde(skip)]
    ask_where: bool,
}

pub struct DownloadState {
    /// Remembered download folder: where files auto-save, and where the Save panel
    /// opens. Updated whenever the user saves somewhere new.
    dir: Mutex<PathBuf>,
    /// Ask where to save each download (native Save panel) vs. silent auto-save.
    ask: AtomicBool,
    /// Recent downloads (capped), newest last; surfaced to the UI.
    items: Mutex<Vec<DownloadItem>>,
    seq: AtomicU64,
    /// Cancel flags for in-flight Rust-streamed downloads, keyed by id. The
    /// streamer polls its flag between chunks; `download_cancel` sets it.
    cancels: Mutex<HashMap<u64, Arc<AtomicBool>>>,
    /// Urls whose WKDownload we cancelled in order to stream them ourselves. wry
    /// fires a failed-Finished for each one the moment we return false, before the
    /// panel thread has created the item, so without this `finish` would fall back
    /// to failing whatever other download happened to be active.
    #[cfg(target_os = "macos")]
    taken: Mutex<std::collections::HashSet<String>>,
}

impl DownloadState {
    pub fn load() -> Self {
        let (dir, ask) = read_settings();
        Self {
            dir: Mutex::new(dir),
            ask: AtomicBool::new(ask),
            items: Mutex::new(Vec::new()),
            seq: AtomicU64::new(0),
            cancels: Mutex::new(HashMap::new()),
            #[cfg(target_os = "macos")]
            taken: Mutex::new(std::collections::HashSet::new()),
        }
    }

    fn dir(&self) -> PathBuf {
        self.dir.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn set_dir(&self, p: PathBuf) {
        *self.dir.lock().unwrap_or_else(|e| e.into_inner()) = p;
        self.persist();
    }

    fn ask(&self) -> bool {
        self.ask.load(Ordering::Relaxed)
    }

    fn set_ask(&self, v: bool) {
        self.ask.store(v, Ordering::Relaxed);
        self.persist();
    }

    fn persist(&self) {
        let path = settings_path();
        if let Some(parent) = path.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let body = json!({
            "dir": self.dir().to_string_lossy(),
            "ask": self.ask(),
        })
        .to_string();
        let _ = std::fs::write(path, body);
    }

    /// Note that `url`'s WKDownload was cancelled in favour of the Rust streamer.
    #[cfg(target_os = "macos")]
    fn mark_taken(&self, url: &str) {
        let mut taken = self.taken.lock().unwrap_or_else(|e| e.into_inner());
        taken.insert(url.to_string());
        // Bounded. An entry only goes stale if a cancelled download's fail event
        // never arrives, and a stale entry can only swallow an http(s) Finished,
        // which on macOS always belongs to a take-over anyway.
        if taken.len() > 64 {
            taken.clear();
        }
    }

    /// True (once) if this Finished belongs to a WKDownload we took over.
    #[cfg(target_os = "macos")]
    fn was_taken(&self, url: &str) -> bool {
        self.taken
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(url)
    }

    fn push(&self, item: DownloadItem) {
        let mut items = self.items.lock().unwrap_or_else(|e| e.into_inner());
        items.push(item);
        let len = items.len();
        if len > 50 {
            items.drain(0..len - 50);
        }
    }

    /// Mark a wry-native download finished. On macOS the Finished event carries no
    /// path, so we match by url to the item we created; but wry can report a
    /// redirected final url there, so fall back to the most-recent active download
    /// (the one that just finished) rather than leaving it stuck "active" forever.
    /// Rust-owned downloads are skipped — the streamer sets their final status, and
    /// the Finished/cancel event wry fires after we hand the download to Rust must
    /// not clobber it.
    fn finish(&self, url: &str, success: bool) -> Option<DownloadItem> {
        #[cfg(target_os = "macos")]
        if self.was_taken(url) {
            return None; // the cancel we asked for, not a download that failed
        }
        let mut items = self.items.lock().unwrap_or_else(|e| e.into_inner());
        let idx = items
            .iter()
            .rposition(|i| i.url == url && i.status == "active" && !i.rust)
            .or_else(|| items.iter().rposition(|i| i.status == "active" && !i.rust))?;
        items[idx].status = if success { "done" } else { "failed" }.to_string();
        Some(items[idx].clone())
    }

    /// Close out a staged download once the user has answered its Save panel.
    /// `dest` is where the file actually ended up; None leaves the staging path in
    /// place (a cancel, or a move that failed) so the listed name stays the clean
    /// one the user saw while it downloaded. Returns the updated snapshot.
    fn relocate(&self, id: u64, dest: Option<&Path>, status: &str) -> Option<DownloadItem> {
        let mut items = self.items.lock().unwrap_or_else(|e| e.into_inner());
        let item = items.iter_mut().find(|i| i.id == id)?;
        if let Some(dest) = dest {
            item.path = dest.to_string_lossy().into_owned();
            if let Some(name) = dest.file_name() {
                item.name = name.to_string_lossy().into_owned();
            }
        }
        item.status = status.to_string();
        item.ask_where = false;
        Some(item.clone())
    }

    fn list(&self) -> Vec<DownloadItem> {
        self.items
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .rev()
            .cloned()
            .collect()
    }

    fn clear(&self) {
        self.items.lock().unwrap_or_else(|e| e.into_inner()).clear();
    }
}

/// `dir/name`, suffixing " (1)", " (2)", … if it already exists (browser-style).
fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let first = dir.join(name);
    if !first.exists() {
        return first;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s.to_string(), format!(".{e}")),
        _ => (name.to_string(), String::new()),
    };
    let mut n = 1;
    loop {
        let candidate = dir.join(format!("{stem} ({n}){ext}"));
        if !candidate.exists() {
            return candidate;
        }
        n += 1;
    }
}

/// Where a wry-native download parks while it waits for its Save panel: a hidden
/// `.<name>.evenpart` in the download folder, the way Chrome uses `.crdownload`.
/// In the download folder rather than the system temp dir on purpose: it is a
/// directory WebKit already writes downloads into, it is the volume the file will
/// almost always end up on (so the move afterwards is a rename), and a partial
/// left behind by a crash is somewhere the user can find it.
fn staging_path(dir: &Path, name: &str) -> PathBuf {
    unique_path(dir, &format!(".{name}.evenpart"))
}

/// Rename, falling back to copy + delete when the two paths are on different
/// volumes (the download folder → an external drive the user picked).
fn move_file(from: &Path, to: &Path) -> std::io::Result<()> {
    if from == to {
        return Ok(());
    }
    if let Some(parent) = to.parent() {
        std::fs::create_dir_all(parent)?;
    }
    if std::fs::rename(from, to).is_ok() {
        return Ok(());
    }
    std::fs::copy(from, to)?;
    std::fs::remove_file(from)
}

/// Ask where a finished wry-native download should live, then move it out of
/// staging. On a worker thread: `save_panel` hops to the main thread itself, which
/// keeps the modal loop out of wry's download delegate (see THE RULE up top).
/// Cancelling discards the file: the user declined it, same as cancelling the
/// panel up front used to mean.
fn relocate_after_download(app: AppHandle, item: DownloadItem) {
    std::thread::spawn(move || {
        let from = PathBuf::from(&item.path);
        let st = app.state::<DownloadState>();
        let dir = st.dir();
        let (status, dest) = match save_panel(&item.name, &dir) {
            Some(dest) => match move_file(&from, &dest) {
                Ok(()) => {
                    // Remember the chosen folder as the default for next time.
                    if let Some(parent) = dest.parent() {
                        if parent != dir.as_path() {
                            st.set_dir(parent.to_path_buf());
                        }
                    }
                    ("done", Some(dest))
                }
                // Keep the bytes rather than lose them: the staging file stays put.
                Err(_) => ("failed", None),
            },
            None => {
                let _ = std::fs::remove_file(&from);
                ("cancelled", None)
            }
        };
        if let Some(updated) = st.relocate(item.id, dest.as_deref(), status) {
            let _ = app.emit("browser-download", &updated);
        }
    });
}

/// Poll the on-disk size of an active download and emit a `browser-download`
/// progress snapshot every 400ms until it leaves "active" (finished/failed) or is
/// dropped from the list. wry exposes no byte callback, so the file size is the
/// only signal; the frontend turns successive `received` values into a speed.
fn spawn_progress_poller(app: AppHandle, id: u64, path: String) {
    std::thread::spawn(move || {
        // macOS writes to a `<dest>.download` sibling until the transfer completes.
        let tmp = format!("{path}.download");
        let size = |p: &str| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
        loop {
            std::thread::sleep(std::time::Duration::from_millis(400));
            let received = size(&path).max(size(&tmp));
            let st = app.state::<DownloadState>();
            let snapshot = {
                let mut items = st.items.lock().unwrap_or_else(|e| e.into_inner());
                match items.iter_mut().find(|i| i.id == id) {
                    Some(i) if i.status == "active" => {
                        i.received = received;
                        Some(i.clone())
                    }
                    _ => None, // finished, failed, or evicted → stop polling
                }
            };
            match snapshot {
                Some(item) => {
                    let _ = app.emit("browser-download", &item);
                }
                None => break,
            }
        }
    });
}

// ---------- Rust-streamed downloads (real progress + cancel) ----------
//
// wry's WKDownload hides total size, byte progress, and any cancel handle, so the
// progress bar can only ever be indeterminate and downloads can't be cancelled.
// For http(s) downloads we instead return `false` from the Requested handler
// (which cleanly cancels WKDownload) and stream the file ourselves with ureq:
// Content-Length gives a real total, the byte count is exact, and a cancel flag
// makes stopping trivial. To keep authenticated downloads working we copy the
// page's cookies (read from the same WKWebsiteDataStore the webview uses) into
// the request. blob:/data: and non-macOS downloads fall back to wry (below).

/// Read the `Cookie:` header value that applies to `url` from the webview's
/// cookie store (`store_id` = the workspace data-store UUID, or None for the
/// shared store). None if no cookies apply.
#[cfg(target_os = "macos")]
fn cookies_for(store_id: Option<[u8; 16]>, url: &str) -> Option<String> {
    let curl = CString::new(url).ok()?;
    let ptr = unsafe {
        even_cookies_for(
            store_id.as_ref().map(|a| a.as_ptr()).unwrap_or(std::ptr::null()),
            curl.as_ptr(),
        )
    };
    if ptr.is_null() {
        return None;
    }
    let s = unsafe { CStr::from_ptr(ptr) }.to_string_lossy().into_owned();
    unsafe { even_free_cstr(ptr) };
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

/// Stream `url` to `dest` with ureq, updating the download item's `received` /
/// `total` and emitting throttled `browser-download` progress. Honors the cancel
/// flag between chunks. Writes to a `<dest>.evendownload` temp and renames on
/// success so a partial/cancelled transfer never leaves a half file at `dest`.
#[cfg(target_os = "macos")]
fn stream_download(
    app: &AppHandle,
    id: u64,
    url: &str,
    dest: &Path,
    store_id: Option<[u8; 16]>,
    read_cookies: bool,
    cancel: &Arc<AtomicBool>,
) -> Result<(), String> {
    use std::io::{Read, Write};

    let mut req = ureq::builder()
        // No overall timeout — downloads can run for minutes — but cap the connect
        // so a dead host fails fast. Cancellation is handled between chunks.
        .timeout_connect(std::time::Duration::from_secs(30))
        .redirects(5)
        .build()
        .get(url)
        .set("User-Agent", crate::nbrowser::ua())
        .set("Accept", "*/*");
    if read_cookies {
        if let Some(cookie) = cookies_for(store_id, url) {
            req = req.set("Cookie", &cookie);
        }
    }

    let resp = req.call().map_err(|e| e.to_string())?;
    let total: Option<u64> = resp
        .header("Content-Length")
        .and_then(|v| v.trim().parse::<u64>().ok())
        .filter(|n| *n > 0);

    // Publish the real total immediately so the bar becomes determinate.
    set_progress(app, id, 0, total);

    let tmp = PathBuf::from(format!("{}.evendownload", dest.to_string_lossy()));
    let mut file = std::fs::File::create(&tmp).map_err(|e| e.to_string())?;
    let mut reader = resp.into_reader();
    let mut buf = vec![0u8; 64 * 1024];
    let mut received: u64 = 0;
    let mut last_emit = std::time::Instant::now();

    loop {
        if cancel.load(Ordering::Relaxed) {
            drop(file);
            let _ = std::fs::remove_file(&tmp);
            return Err("cancelled".into());
        }
        let n = reader.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        received += n as u64;
        // Throttle UI emits to ~10/s; the frontend derives speed from these.
        if last_emit.elapsed().as_millis() >= 120 {
            set_progress(app, id, received, total);
            last_emit = std::time::Instant::now();
        }
    }

    file.flush().map_err(|e| e.to_string())?;
    drop(file);
    // Finalize atomically into place (replacing any same-named leftover).
    std::fs::rename(&tmp, dest).map_err(|e| e.to_string())?;
    set_progress(app, id, received, total.or(Some(received)));
    Ok(())
}

/// Update an active download's byte counters and emit a progress snapshot.
#[cfg(target_os = "macos")]
fn set_progress(app: &AppHandle, id: u64, received: u64, total: Option<u64>) {
    let st = app.state::<DownloadState>();
    let snapshot = {
        let mut items = st.items.lock().unwrap_or_else(|e| e.into_inner());
        match items.iter_mut().find(|i| i.id == id) {
            Some(i) if i.status == "active" => {
                i.received = received;
                if total.is_some() {
                    i.total = total;
                }
                Some(i.clone())
            }
            _ => None,
        }
    };
    if let Some(item) = snapshot {
        let _ = app.emit("browser-download", &item);
    }
}

/// Take a download over from wry and stream it in Rust on a worker thread, then
/// set the final status (done / failed / cancelled) and emit it.
#[cfg(target_os = "macos")]
fn spawn_rust_download(
    app: AppHandle,
    id: u64,
    url: String,
    dest: PathBuf,
    store_id: Option<[u8; 16]>,
    read_cookies: bool,
    cancel: Arc<AtomicBool>,
) {
    std::thread::spawn(move || {
        let result = stream_download(&app, id, &url, &dest, store_id, read_cookies, &cancel);
        let cancelled = cancel.load(Ordering::Relaxed);
        let st = app.state::<DownloadState>();
        st.cancels
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&id);
        let snapshot = {
            let mut items = st.items.lock().unwrap_or_else(|e| e.into_inner());
            items.iter_mut().find(|i| i.id == id).map(|i| {
                i.status = if result.is_ok() {
                    "done"
                } else if cancelled {
                    "cancelled"
                } else {
                    "failed"
                }
                .to_string();
                i.clone()
            })
        };
        if let Some(item) = snapshot {
            let _ = app.emit("browser-download", &item);
        }
    });
}

/// The http(s) take-over path. Asks where to save on a worker thread, off wry's
/// download callback so the Save panel's modal loop cannot re-enter it, then
/// streams the file. Cancelling the panel drops the download entirely, as before:
/// the WKDownload was already cancelled by returning false from `handle`.
#[cfg(target_os = "macos")]
fn ask_then_stream(
    app: AppHandle,
    url: String,
    suggested: String,
    dir: PathBuf,
    store_id: Option<[u8; 16]>,
    read_cookies: bool,
) {
    std::thread::spawn(move || {
        let st = app.state::<DownloadState>();
        let dest = if st.ask() {
            match save_panel(&suggested, &dir) {
                Some(p) => p,
                None => return, // cancelled → nothing downloaded, nothing listed
            }
        } else {
            unique_path(&dir, &suggested)
        };

        // Remember the chosen folder as the default for next time.
        if let Some(parent) = dest.parent() {
            if parent != dir.as_path() {
                st.set_dir(parent.to_path_buf());
            }
        }

        let name = dest
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or(suggested);
        let id = st.seq.fetch_add(1, Ordering::Relaxed) + 1;
        let item = DownloadItem {
            id,
            url: url.clone(),
            path: dest.to_string_lossy().into_owned(),
            name,
            status: "active".to_string(),
            received: 0,
            total: None,
            rust: true,
            ask_where: false,
        };
        st.push(item.clone());
        let _ = app.emit("browser-download", &item);

        let cancel = Arc::new(AtomicBool::new(false));
        st.cancels
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id, cancel.clone());
        spawn_rust_download(app.clone(), id, url, dest, store_id, read_cookies, cancel);
    });
}

// ---------- the on_download hook (wired into every webview) ----------

/// Decide where a download goes and report progress. Wired into `on_download` for
/// both browser tabs (nbrowser) and app webviews (napp). Runs on the main thread.
/// `store` is the webview's storage id ("default"/None, "incognito", or a 32-hex
/// workspace id) — used to read its cookies when we take an http(s) download over
/// in Rust for real progress + cancel.
pub fn handle(app: &AppHandle, store: Option<&str>, event: DownloadEvent<'_>) -> bool {
    let st = app.state::<DownloadState>();
    match event {
        DownloadEvent::Requested { url, destination } => {
            let dir = st.dir();
            let _ = std::fs::create_dir_all(&dir);
            // wry pre-fills `destination` with <download_dir>/<suggested name>.
            let suggested = destination
                .file_name()
                .map(|s| s.to_string_lossy().into_owned())
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    url.path_segments()
                        .and_then(|s| s.last().map(|x| x.to_string()))
                        .filter(|s| !s.is_empty())
                })
                .unwrap_or_else(|| "download".to_string());

            // No Save panel here, and nothing else that pumps a run loop. See THE
            // RULE at the top of this file. Both paths below hand the decision to a
            // worker thread instead.

            // Take http(s) downloads over in Rust (real total + cancel); leave
            // blob:/data: (client-generated, not refetchable over the network) and
            // non-macOS to wry's native path.
            // Never for a Tor tab: Rust would refetch the file over a DIRECT
            // connection (revealing the real IP); WKDownload stays on the tab's
            // proxied data store.
            #[cfg(target_os = "macos")]
            if !crate::tor::is_tor_store(store) {
                let scheme = url.scheme();
                if scheme == "http" || scheme == "https" {
                    // Incognito stores aren't reachable by identifier; don't leak the
                    // shared store's cookies into one, just send none.
                    let (store_id, read_cookies) = match store {
                        Some("incognito") => (None, false),
                        Some(s) => (crate::nbrowser::parse_store_id16(s), true),
                        None => (None, true),
                    };
                    let raw = url.to_string();
                    st.mark_taken(&raw);
                    ask_then_stream(app.clone(), raw, suggested, dir, store_id, read_cookies);
                    return false; // cancel wry's WKDownload; Rust streams it instead
                }
            }

            // Native (wry) path. wry needs the destination right now, so when we
            // still owe the user a panel the bytes land in staging and get moved
            // once they have (`Finished` → relocate_after_download).
            let _ = store; // only consulted on the macOS take-over path
            let ask_where = st.ask();
            let dest = if ask_where {
                staging_path(&dir, &suggested)
            } else {
                unique_path(&dir, &suggested)
            };
            let name = if ask_where {
                suggested.clone()
            } else {
                dest.file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_else(|| suggested.clone())
            };

            let id = st.seq.fetch_add(1, Ordering::Relaxed) + 1;
            let item = DownloadItem {
                id,
                url: url.to_string(),
                path: dest.to_string_lossy().into_owned(),
                name,
                status: "active".to_string(),
                received: 0,
                total: None,
                rust: false,
                ask_where,
            };
            st.push(item.clone());
            let _ = app.emit("browser-download", &item);

            // wry reports no byte progress, so poll the file size on disk until the
            // download leaves "active". macOS may write to a `<dest>.download`
            // sibling until complete, so take the larger of the two. The frontend
            // derives speed from successive emits.
            *destination = dest;
            spawn_progress_poller(app.clone(), item.id, item.path.clone());
            true
        }
        DownloadEvent::Finished { url, success, .. } => {
            // Rust-owned downloads set their own final status (and wry fires a
            // spurious cancel-Finished after we hand off) — finish() skips them.
            if let Some(item) = st.finish(url.as_str(), success) {
                let _ = app.emit("browser-download", &item);
                if item.ask_where {
                    if success {
                        // The Save panel Requested couldn't open: the bytes are on
                        // disk now and no wry borrow is live across this callback.
                        relocate_after_download(app.clone(), item);
                    } else {
                        // Nothing worth keeping, and staging isn't the user's dir.
                        let _ = std::fs::remove_file(&item.path);
                    }
                }
            }
            true
        }
        _ => true,
    }
}

// ---------- commands ----------

#[derive(Serialize)]
pub struct DownloadSettings {
    dir: String,
    ask: bool,
}

#[tauri::command]
pub fn download_settings(state: tauri::State<DownloadState>) -> DownloadSettings {
    DownloadSettings {
        dir: state.dir().to_string_lossy().into_owned(),
        ask: state.ask(),
    }
}

#[tauri::command]
pub fn download_set_ask(state: tauri::State<DownloadState>, ask: bool) {
    state.set_ask(ask);
}

/// Open the native folder picker; on a choice, remember it as the download folder
/// and return the new path. `None` if the user cancelled.
#[tauri::command]
pub fn download_choose_dir(state: tauri::State<DownloadState>) -> Option<String> {
    let picked = pick_folder(&state.dir())?;
    state.set_dir(picked.clone());
    Some(picked.to_string_lossy().into_owned())
}

#[tauri::command]
pub fn downloads_list(state: tauri::State<DownloadState>) -> Vec<DownloadItem> {
    state.list()
}

/// Cancel an in-flight Rust-streamed download. Sets its cancel flag; the streamer
/// stops at the next chunk, deletes the partial file, and marks it "cancelled".
#[tauri::command]
pub fn download_cancel(state: tauri::State<DownloadState>, id: u64) {
    if let Some(flag) = state
        .cancels
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&id)
    {
        flag.store(true, Ordering::Relaxed);
    }
}

#[tauri::command]
pub fn downloads_clear(state: tauri::State<DownloadState>) {
    state.clear();
}

/// Save in-page data (blob:/data: anchor downloads from the app's own UI, e.g.
/// copy/download buttons on chat code blocks — wry never handles those clicks)
/// into the download folder and surface it in the downloads menu. Bytes arrive
/// base64-encoded; returns the written path.
#[tauri::command]
pub fn download_save_data(
    app: AppHandle,
    state: tauri::State<DownloadState>,
    name: String,
    data_b64: String,
) -> Result<String, String> {
    use base64::Engine;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data_b64.as_bytes())
        .map_err(|e| e.to_string())?;
    // Chat saves always land in ~/Downloads: the configured download dir is a
    // browser-download choice, and a code block saved from a chat should show
    // up where files are expected, not wherever that was last pointed.
    let dir = default_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let safe = name.replace(['/', '\\'], "_");
    let safe = if safe.trim().is_empty() { "download".to_string() } else { safe };
    let path = unique_path(&dir, &safe);
    std::fs::write(&path, &bytes).map_err(|e| e.to_string())?;
    let id = state.seq.fetch_add(1, Ordering::Relaxed) + 1;
    let item = DownloadItem {
        id,
        url: String::new(),
        path: path.to_string_lossy().into_owned(),
        name: safe,
        status: "done".to_string(),
        received: bytes.len() as u64,
        total: Some(bytes.len() as u64),
        rust: true,
        ask_where: false,
    };
    state.push(item.clone());
    let _ = app.emit("browser-download", &item);
    Ok(path.to_string_lossy().into_owned())
}

/// The user's current download folder (the recorder writes run exports there).
pub(crate) fn save_folder(app: &AppHandle) -> PathBuf {
    app.state::<DownloadState>().dir()
}

#[tauri::command]
pub fn download_reveal(app: AppHandle, path: String) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    app.opener()
        .reveal_item_in_dir(path)
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn download_open(app: AppHandle, path: String) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    app.opener()
        .open_path(path, None::<&str>)
        .map_err(|e| e.to_string())
}
