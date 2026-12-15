//! termem app backend.
//!
//! Two halves:
//!  - a PTY layer (portable-pty, WezTerm's crate) that spawns a real login shell
//!    per pane and streams its output to xterm.js via Tauri events;
//!  - the termem engine in-process (the `termem` crate): projects, sessions, and
//!    the board are read straight from termem's index, no subprocess.
//!  - native WKWebView in-app browser + apps (`nbrowser`, `napp`) and the
//!    browser-control bridge (`bridge`).

mod adblock;
mod shields;
mod assistant_window;
mod agent_market;
mod agent_run;
mod agent_setup;
mod agent_threads;
mod agent_updates;
mod agents;
mod bridge;
mod bypass;
mod browser_history;
mod browser_import;
mod clipboard;
mod cloud;
mod dirsearch;
mod dev_switch;
mod download;
mod even_agents;
mod favicon;
mod gates;
mod git;
mod hangs;
mod headless;
mod helper_perms;
mod idle;
mod input;
mod integrations;
mod market;
mod memory;
mod ea;
mod serve;
mod sites;
mod menu;
mod napp;
mod nbrowser;
mod passkeys;
mod pwsave;
mod ui_control;
mod vault;
#[cfg(feature = "vault-e2e")]
pub use vault::e2e::run as vault_e2e;
#[cfg(target_os = "linux")]
mod linux_overlay;
mod offmain;
mod own_ui;
mod pager;
mod pty_stream;
mod policy;
mod proc;
mod recorder;
mod resume_panes;
mod scoreboard;
mod agent_usage;
mod secret_guard;
mod crash;
mod deeplink;
mod telegram;
mod telemetry;
mod theme;
mod todos;
mod tor;
mod webkit_storage;

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};

use portable_pty::{native_pty_system, Child, CommandBuilder, MasterPty, PtySize};
use serde::Serialize;
use tauri::ipc::Channel;
use tauri::{AppHandle, Emitter, Manager, State};

use termem::index::Index;
use termem::query::{self, Scope};

// ---------- PTY ----------

/// A pane's output: the replay ring and the view currently streaming it,
/// behind ONE lock. A reattach snapshots the ring and swaps the sink in the
/// same critical section, so replay and live output meet with no gap (output
/// lost while a listener attached) and no overlap (a duplicated prompt).
struct PtyOut {
    ring: pty_stream::OutRing,
    sink: Option<Channel<String>>,
}

struct PtySession {
    /// Keystrokes go to a per-pane writer thread, in order. A ConPTY write can
    /// block, and doing it on the command thread froze the whole app.
    input: mpsc::Sender<Vec<u8>>,
    /// Behind its own lock so a resize never holds the session map.
    master: Arc<Mutex<Box<dyn MasterPty + Send>>>,
    child: Box<dyn Child + Send + Sync>,
    out: Arc<Mutex<PtyOut>>,
    /// Current PTY geometry (cols, rows). The flight recorder stores this with
    /// the output so a replay can render at the width the output was drawn for;
    /// a TUI redrawn at 234 columns is unreadable replayed into 80.
    size: Arc<Mutex<(u16, u16)>>,
    /// Total bytes ever read from this PTY (monotonic, never drained, unlike
    /// the ring, which is capped). The agent watchdog samples this to tell
    /// a live (still producing output) agent from an idle/stuck one.
    activity: Arc<AtomicU64>,
}

#[derive(Default)]
struct PtyState(Mutex<HashMap<String, PtySession>>);

#[derive(Serialize)]
struct ConnectResult {
    existed: bool,
    buffer: String,
}

/// The user's REAL login shell. $SHELL when set (terminal-launched dev runs), else
/// the user database via getpwuid — GUI-launched apps on macOS don't inherit SHELL,
/// and falling back to /bin/zsh silently robbed bash/fish users of their whole shell
/// config (aliases, functions, prompt): "my shortcuts don't work in Even". Treat a
/// set-but-EMPTY $SHELL as absent (env::var returns Ok("") for it).
fn login_shell() -> String {
    if let Ok(s) = std::env::var("SHELL") {
        if !s.is_empty() {
            return s;
        }
    }
    #[cfg(unix)]
    unsafe {
        let pw = libc::getpwuid(libc::getuid());
        if !pw.is_null() {
            let sh = std::ffi::CStr::from_ptr((*pw).pw_shell);
            if let Ok(s) = sh.to_str() {
                if !s.is_empty() {
                    return s.to_string();
                }
            }
        }
    }
    if cfg!(windows) { "powershell.exe".to_string() } else { "/bin/zsh".to_string() }
}

/// Connect a pane to its terminal: reattach to an existing PTY (returning its
/// buffered output so the xterm can replay scrollback), or spawn a fresh shell.
/// PTYs are NOT killed when the frontend disconnects, so terminals survive UI
/// reloads and folder switches; only `pty_close` tears one down.
///
/// Output streams over `on_output` from the moment of spawn (or reattach), so
/// nothing a fresh shell prints before the view is ready is lost. Runs off the
/// main thread: a restart reconnects every pane at once, and forking several
/// login shells there stalled the first paint.
#[tauri::command(async)]
fn pty_connect(
    app: AppHandle,
    state: State<'_, PtyState>,
    id: String,
    cwd: Option<String>,
    cols: u16,
    rows: u16,
    on_output: Channel<String>,
) -> Result<ConnectResult, String> {
    // Reattach if this pane's PTY is still alive. Snapshot the buffer at its
    // CURRENT size and do NOT resize here: the frontend resizes after replaying,
    // so the shell's resize-redraw streams live into the correctly-sized xterm
    // instead of being captured at the old width and replayed (which duplicated
    // the prompt).
    {
        let map = state.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(sess) = map.get(&id) {
            let mut out = sess.out.lock().unwrap_or_else(|e| e.into_inner());
            let buffer = out.ring.snapshot();
            out.sink = Some(on_output);
            return Ok(ConnectResult {
                existed: true,
                buffer,
            });
        }
    }

    let (cols, rows) = pty_stream::usable_size(cols, rows).unwrap_or(pty_stream::DEFAULT_SIZE);
    let pty_system = native_pty_system();
    let pair = pty_system
        .openpty(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|e| e.to_string())?;

    let shell = login_shell();
    let mut cmd = CommandBuilder::new(&shell);
    #[cfg(unix)]
    cmd.arg("-l"); // login shell on unix; PowerShell / cmd.exe don't take -l
    // Start in the pane's folder if it has one, else HOME. Never fall through to
    // the app process's working directory (Downloads / System32 on a Start-Menu
    // launch) — a terminal with no folder should open at home.
    let start_dir = cwd
        .filter(|d| !d.is_empty())
        .or_else(|| home_var().ok());
    if let Some(dir) = start_dir {
        cmd.cwd(dir);
    }
    cmd.env("TERM", "xterm-256color");
    // Which pane this is, so an agent here can say where to answer it.
    cmd.env("EVEN_PANE_ID", &id);
    // `npm` launches the app and sets `npm_config_prefix`, which leaks into the
    // shell, breaks nvm, and trips Powerlevel10k's instant prompt. Strip it.
    cmd.env_remove("npm_config_prefix");
    // Agents Even installed for the user work in its terminals too.
    if let Some(p) = agent_setup::path_with_ours(std::env::var_os("PATH")) {
        cmd.env("PATH", p);
    }
    // Hand every pane the browser-control bridge endpoint so any agent running
    // in it can drive the in-app browser via the even-browser MCP/skill.
    {
        let bs = app.state::<bridge::BridgeState>();
        let origin = bs.origin.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let token = bs.token.lock().unwrap_or_else(|e| e.into_inner()).clone();
        if let (Some(o), Some(t)) = (origin, token) {
            cmd.env("EVEN_BROWSER_URL", o);
            cmd.env("EVEN_BROWSER_TOKEN", t);
        }
    }
    // A helper agent's pane: drop inherited secrets, add its bridge identity
    // (helper_perms). No-op for ordinary terminals.
    {
        let (remove, set) = helper_perms::pty_env_for_pane(&app, &id);
        for k in remove {
            cmd.env_remove(k);
        }
        for (k, v) in set {
            cmd.env(k, v);
        }
    }
    // Route CLI browser-opens (e.g. `gh auth login`) into Even's in-app browser.
    #[cfg(unix)]
    if let Some(home) = home_os() {
        let helper = std::path::PathBuf::from(home).join(".even/bin/even-open");
        if helper.is_file() {
            cmd.env("BROWSER", helper);
        }
    }

    let child = pair.slave.spawn_command(cmd).map_err(|e| e.to_string())?;
    drop(pair.slave);

    let mut reader = pair.master.try_clone_reader().map_err(|e| e.to_string())?;
    let mut writer = pair.master.take_writer().map_err(|e| e.to_string())?;
    let out = Arc::new(Mutex::new(PtyOut {
        ring: pty_stream::OutRing::default(),
        sink: Some(on_output),
    }));
    let activity = Arc::new(AtomicU64::new(0));
    let (input, keys) = mpsc::channel::<Vec<u8>>();

    {
        let mut map = state.0.lock().unwrap_or_else(|e| e.into_inner());
        if map.contains_key(&id) {
            // A concurrent connect for the same pane won the race. Keep its
            // session; ours (child, master) drops here and the shell exits.
            return Err(format!("pane {id} connected twice"));
        }
        map.insert(
            id.clone(),
            PtySession {
                input,
                master: Arc::new(Mutex::new(pair.master)),
                child,
                out: out.clone(),
                activity: activity.clone(),
                size: Arc::new(Mutex::new((cols, rows))),
            },
        );
    }

    // Writer: drains keystrokes in order; ends when the session is dropped.
    std::thread::spawn(move || {
        for data in keys {
            if writer.write_all(&data).and_then(|_| writer.flush()).is_err() {
                break;
            }
        }
    });

    // Reader: only reads, so the PTY is drained as fast as the program
    // writes. The pump below does the decoding and IPC.
    let (chunks_tx, chunks) = mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        let mut buf = [0u8; 16 * 1024];
        loop {
            match reader.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    activity.fetch_add(n as u64, Ordering::Relaxed);
                    if chunks_tx.send(buf[..n].to_vec()).is_err() {
                        break;
                    }
                }
            }
        }
    });

    // Pump: coalesces whatever the reader queued while the last message was
    // in flight into one message. Interactive echo still goes out at once
    // (nothing is queued); a burst like `claude --resume` printing a long
    // conversation becomes a few large writes instead of thousands of small
    // ones, which is what made resumed sessions crawl in.
    let app_handle = app.clone();
    let pane_id = id.clone();
    std::thread::spawn(move || {
        while let Ok(mut batch) = chunks.recv() {
            while batch.len() < pty_stream::MAX_BATCH {
                match chunks.try_recv() {
                    Ok(more) => batch.extend_from_slice(&more),
                    Err(_) => break,
                }
            }
            let mut o = out.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(text) = o.ring.push(&batch) {
                // A view that went away (webview reload) fails the send; drop
                // it and keep buffering until the next connect swaps one in.
                if o.sink.as_ref().is_some_and(|s| s.send(text).is_err()) {
                    o.sink = None;
                }
            }
        }
        let _ = app_handle.emit("pty-exit", pane_id);
    });

    Ok(ConnectResult {
        existed: false,
        buffer: String::new(),
    })
}

#[tauri::command]
fn pty_write(state: State<PtyState>, id: String, data: String) -> Result<(), String> {
    // Hand the bytes to the pane's writer thread and return: a ConPTY write
    // can block, and blocking here froze every pane and command. One thread
    // per pane keeps keystrokes in order.
    let map = state.0.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(sess) = map.get(&id) {
        let _ = sess.input.send(data.into_bytes());
    }
    Ok(())
}

/// Resize a pane's PTY and return the size now in effect as [cols, rows]
/// ([0, 0] when the pane is gone). Sizes too small to be a real terminal
/// (a hidden pane measuring to nothing) are refused and the current size is
/// kept; an unchanged size is a no-op, so the program is not sent a SIGWINCH
/// and does not redraw for nothing.
#[tauri::command]
fn pty_resize(state: State<PtyState>, id: String, cols: u16, rows: u16) -> Result<Vec<u16>, String> {
    let (master, size) = {
        let map = state.0.lock().unwrap_or_else(|e| e.into_inner());
        match map.get(&id) {
            Some(sess) => (sess.master.clone(), sess.size.clone()),
            None => return Ok(vec![0, 0]),
        }
    };
    let mut cur = size.lock().unwrap_or_else(|e| e.into_inner());
    let Some((cols, rows)) = pty_stream::usable_size(cols, rows) else {
        return Ok(vec![cur.0, cur.1]);
    };
    if *cur == (cols, rows) {
        return Ok(vec![cols, rows]);
    }
    // Outside the session-map lock: a slow ConPTY resize must not stall the
    // other panes.
    master
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .resize(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|e| e.to_string())?;
    *cur = (cols, rows);
    Ok(vec![cols, rows])
}

/// End a pane's session for good. Dropping the PTY alone left the program
/// running: the reader keeps the master open, so nothing hung up, and the
/// dropped writer typed a newline into it (an Enter keypress in a raw-mode
/// agent). Hang up the foreground job and the shell instead, and reap them.
fn close_session(mut sess: PtySession) {
    #[cfg(unix)]
    if let Some(pgid) = foreground_leader(&sess).filter(|p| *p > 0) {
        unsafe {
            libc::killpg(pgid, libc::SIGHUP);
        }
    }
    let _ = sess.child.kill();
    std::thread::spawn(move || {
        let _ = sess.child.wait();
    });
}

#[tauri::command]
fn pty_kill(state: State<PtyState>, id: String) {
    let sess = state.0.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
    if let Some(sess) = sess {
        close_session(sess);
    }
}

/// A pane's current PTY geometry as [cols, rows], or [0, 0] if the pane is gone.
/// Read by the flight recorder so a replay can reproduce the terminal the
/// output was written for.
#[tauri::command]
fn pty_size(state: State<PtyState>, id: String) -> Vec<u16> {
    let map = state.0.lock().unwrap_or_else(|e| e.into_inner());
    match map.get(&id) {
        Some(sess) => {
            let (c, r) = *sess.size.lock().unwrap_or_else(|e| e.into_inner());
            vec![c, r]
        }
        None => vec![0, 0],
    }
}

/// Return the current scrollback buffer for `id` (raw, the whole ring). Read
/// by the flight recorder.
#[tauri::command]
fn pty_snapshot(state: State<PtyState>, id: String) -> Result<String, String> {
    let map = state.0.lock().unwrap_or_else(|e| e.into_inner());
    match map.get(&id) {
        Some(sess) => {
            let out = sess.out.lock().unwrap_or_else(|e| e.into_inner());
            Ok(String::from_utf8_lossy(out.ring.raw()).into_owned())
        }
        None => Ok(String::new()),
    }
}

/// Read a pane's recent terminal output (raw, with escape codes) for the
/// Even-control bridge's /terminal route. `max` caps the returned tail bytes.
pub(crate) fn pane_output(app: &AppHandle, id: &str, max: usize) -> Option<String> {
    let state = app.state::<PtyState>();
    let map = state.0.lock().unwrap_or_else(|e| e.into_inner());
    let sess = map.get(id)?;
    let out = sess.out.lock().unwrap_or_else(|e| e.into_inner());
    let buf = out.ring.raw();
    let start = buf.len().saturating_sub(max);
    Some(String::from_utf8_lossy(&buf[start..]).into_owned())
}

/// Render a pane's terminal to clean, readable text by parsing its raw PTY
/// byte stream through a real VT screen model. The raw buffer is control-code
/// soup (cursor moves, `\r` overwrites, alt-screen switches, line clears); a
/// naive strip-escapes pass linearizes redraws into scrambled text. Feeding the
/// bytes to a vt100 grid sized to the pane's TRUE dimensions reproduces exactly
/// what the desktop shows, which is what the Agent Pager streams to the phone.
///
/// Returns the visible screen with trailing blank rows/columns trimmed.
pub(crate) fn pane_screen(app: &AppHandle, id: &str) -> Option<String> {
    let state = app.state::<PtyState>();
    let map = state.0.lock().unwrap_or_else(|e| e.into_inner());
    let sess = map.get(id)?;
    // Render at the PTY's current size so wrapping matches the program's own
    // layout (it positioned its output against this size). Fall back to 24x80.
    let (rows, cols) = sess
        .master
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get_size()
        .map(|s| (s.rows.max(1), s.cols.max(1)))
        .unwrap_or((24, 80));
    let bytes = sess.out.lock().unwrap_or_else(|e| e.into_inner()).ring.raw().to_vec();
    drop(map);
    let mut parser = vt100::Parser::new(rows, cols, 0);
    parser.process(&bytes);
    let contents = parser.screen().contents();
    // Trim trailing blank lines so a mostly-empty screen doesn't stream as a
    // wall of whitespace.
    let trimmed = contents.trim_end_matches(['\n', ' ', '\t']);
    Some(trimmed.to_string())
}

/// Write raw bytes into a pane's PTY from Rust (no webview round-trip), for
/// the Agent Pager's remote prompt injection. Same per-writer locking rule as
/// `pty_write`: never hold the session-map lock across the blocking write.
pub(crate) fn pane_write(app: &AppHandle, id: &str, data: &str) -> Result<(), String> {
    let state = app.state::<PtyState>();
    let map = state.0.lock().unwrap_or_else(|e| e.into_inner());
    match map.get(id) {
        Some(sess) => sess
            .input
            .send(data.as_bytes().to_vec())
            .map_err(|_| format!("pane {id} has exited")),
        None => Err(format!("pane {id} is not connected")),
    }
}

/// Tear down a pane's PTY session from Rust (Agent Pager kill switch). The
/// reader thread ends with the session, which emits pty-exit and lets the
/// frontend close the pane like any other exit.
pub(crate) fn pane_kill(app: &AppHandle, id: &str) {
    let state = app.state::<PtyState>();
    let sess = state.0.lock().unwrap_or_else(|e| e.into_inner()).remove(id);
    if let Some(sess) = sess {
        close_session(sess);
    }
}

/// Live pane ids (the open terminals) for the Even-control /terminal listing.
pub(crate) fn pane_ids(app: &AppHandle) -> Vec<String> {
    let state = app.state::<PtyState>();
    let map = state.0.lock().unwrap_or_else(|e| e.into_inner());
    map.keys().cloned().collect()
}

/// Total bytes ever produced by a pane's PTY (monotonic). `None` if the pane has
/// no live PTY yet (not connected). The agent watchdog samples this to classify
/// a run as live (counter grew) vs idle (counter stalled).
pub(crate) fn pane_activity(app: &AppHandle, id: &str) -> Option<u64> {
    let state = app.state::<PtyState>();
    let map = state.0.lock().unwrap_or_else(|e| e.into_inner());
    map.get(id).map(|s| s.activity.load(Ordering::Relaxed))
}

/// Every pane's (id, shell pid, foreground process-group leader). The leader
/// comes from tcgetpgrp on the PTY master, so it is THE process currently
/// owning the terminal (an agent CLI, a dev server, or the shell itself when
/// idle at a prompt). Consumed by the resume_panes capture poller.
pub(crate) fn pane_foregrounds(app: &AppHandle) -> Vec<(String, u32, Option<i32>)> {
    let state = app.state::<PtyState>();
    let map = state.0.lock().unwrap_or_else(|e| e.into_inner());
    map.iter()
        .filter_map(|(id, s)| {
            let shell = s.child.process_id()?;
            // portable-pty only exposes the foreground process group on Unix;
            // on Windows the leader is unknown, so resume capture just records
            // the shell (no foreground-command tracking there).
            let leader = crate::foreground_leader(s);
            Some((id.clone(), shell, leader))
        })
        .collect()
}

/// True when the pane's shell is sitting at a prompt (it owns the terminal's
/// foreground process group), so text typed into it runs as a shell command.
/// False when something else runs in the foreground (an agent, a dev server),
/// and false when unknown (no such pane, or Windows), so callers fall back to
/// a fresh tab instead of typing into a running program.
#[tauri::command]
fn pty_shell_idle(app: AppHandle, id: String) -> bool {
    let state = app.state::<PtyState>();
    let map = state.0.lock().unwrap_or_else(|e| e.into_inner());
    let Some(s) = map.get(&id) else { return false };
    match (s.child.process_id(), foreground_leader(s)) {
        (Some(shell), Some(leader)) => leader as u32 == shell,
        _ => false,
    }
}

/// The foreground process-group leader for a pane's PTY master
/// (`tcgetpgrp`), or `None` on platforms portable-pty cannot report it.
fn foreground_leader(s: &PtySession) -> Option<i32> {
    #[cfg(unix)]
    {
        s.master
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .process_group_leader()
            .map(|p| p as i32)
    }
    #[cfg(not(unix))]
    {
        let _ = s;
        None
    }
}

// ---------- termem engine ----------

/// The termem index, opened once and reused. `None` if it could not be opened.
/// `pub(crate)` so sibling modules (e.g. `agent_run`) can share the one index.
pub(crate) struct TermemState(pub(crate) Mutex<Option<Index>>);

#[derive(Serialize)]
struct Project {
    name: String,
    path: String,
    sessions: usize,
    last_active: i64,
}

#[derive(Serialize)]
struct SessionDto {
    id: String,
    source: String,
    title: String,
    cwd: String,
    first_prompt: String,
    model: Option<String>,
    git_branch: Option<String>,
    msg_count: i64,
    started_at: i64,
    last_active: i64,
    bypass: bool,
}

#[derive(Serialize)]
struct ResumeCmd {
    cmd: String,
    cwd: String,
    source: String,
    title: String,
}

#[derive(Serialize)]
struct PostDto {
    id: i64,
    author: Option<String>,
    kind: String,
    body: String,
    at: i64,
}

fn basename(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| path.to_string())
}

/// Re-read the agents' session files in the background and tell the sidebar when
/// something changed. On a connection of its own: after a busy day this runs for
/// seconds, and the shared one sits behind a lock every session command takes.
fn refresh_sessions_soon(app: AppHandle) {
    static BUSY: AtomicBool = AtomicBool::new(false);
    static LAST: Mutex<Option<std::time::Instant>> = Mutex::new(None);
    let recent = LAST
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(20));
    if recent || BUSY.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(move || {
        let stats = Index::open_default().and_then(|mut index| index.refresh());
        *LAST.lock().unwrap_or_else(|e| e.into_inner()) = Some(std::time::Instant::now());
        BUSY.store(false, Ordering::SeqCst);
        if stats.is_ok_and(|s| s.parsed + s.deleted > 0) {
            let _ = app.emit("sessions-changed", ());
        }
    });
}

/// Distinct directories that have sessions, newest first — these are "projects".
#[tauri::command(async)]
fn projects(state: State<TermemState>) -> Vec<Project> {
    let mut guard = state.0.lock().unwrap_or_else(|e| e.into_inner());
    let Some(index) = guard.as_mut() else {
        return vec![];
    };
    let sessions =
        query::query(index.conn(), "", Scope::All, &[], None, 1_000_000).unwrap_or_default();

    let mut map: HashMap<String, (usize, i64)> = HashMap::new();
    for s in &sessions {
        let e = map.entry(s.cwd.clone()).or_insert((0, 0));
        e.0 += 1;
        e.1 = e.1.max(s.updated_at);
    }
    let mut out: Vec<Project> = map
        .into_iter()
        .map(|(path, (count, last))| Project {
            name: basename(&path),
            path,
            sessions: count,
            last_active: last,
        })
        .collect();
    out.sort_by(|a, b| b.last_active.cmp(&a.last_active));
    out
}

/// Sessions in a project's directory tree, newest first.
#[tauri::command(async)]
fn sessions(app: AppHandle, state: State<TermemState>, cwd: String) -> Vec<SessionDto> {
    refresh_sessions_soon(app);
    let mut guard = state.0.lock().unwrap_or_else(|e| e.into_inner());
    let Some(index) = guard.as_mut() else {
        return vec![];
    };
    let rows =
        query::query(index.conn(), &cwd, Scope::Subtree, &[], None, 200).unwrap_or_default();
    rows.into_iter()
        .map(|s| SessionDto {
            id: s.id,
            source: s.source.as_str().to_string(),
            title: s.title,
            cwd: s.cwd,
            first_prompt: s.first_prompt,
            model: s.model,
            git_branch: s.git_branch,
            msg_count: s.msg_count,
            started_at: s.started_at,
            last_active: s.updated_at,
            bypass: s.bypass,
        })
        .collect()
}

/// The shell command + cwd that resumes a session in a new pane. `cmd` is empty
/// for shell sessions (just open a shell in the directory).
#[tauri::command(async)]
fn resume_command(state: State<TermemState>, id: String) -> Result<ResumeCmd, String> {
    let mut guard = state.0.lock().unwrap_or_else(|e| e.into_inner());
    let index = match guard.as_mut() {
        Some(i) => i,
        None => {
            return Err("index unavailable".into());
        }
    };
    let session = match termem::query::find_one(index.conn(), &id) {
        Ok(Some(s)) => s,
        Ok(None) => {
            return Err(format!("no session matching {id}"));
        }
        Err(e) => {
            return Err(e.to_string());
        }
    };
    let cmd = match termem::resume::command_for(&session) {
        Some((program, args)) => std::iter::once(program)
            .chain(args)
            .map(|a| termem::resume::shell_quote(&a))
            .collect::<Vec<_>>()
            .join(" "),
        None => String::new(),
    };
    Ok(ResumeCmd {
        cmd,
        cwd: session.cwd,
        source: session.source.as_str().to_string(),
        title: session.title,
    })
}

/// Active board posts for a project's directory tree.
#[tauri::command(async)]
fn board(state: State<TermemState>, cwd: String) -> Vec<PostDto> {
    let guard = state.0.lock().unwrap_or_else(|e| e.into_inner());
    let Some(index) = guard.as_ref() else {
        return vec![];
    };
    let posts =
        termem::board::read(index.conn(), &cwd, Scope::Subtree, 0, None, false, 50).unwrap_or_default();
    posts
        .into_iter()
        .map(|p| PostDto {
            id: p.id,
            author: p.author,
            kind: p.kind,
            body: p.body,
            at: p.created_at,
        })
        .collect()
}

// ---------- filesystem (finder + file tree) ----------

#[derive(Serialize)]
struct FsEntry {
    name: String,
    path: String,
    is_dir: bool,
}

/// The user's home directory, cross-platform: `HOME` on macOS/Linux, falling back
/// to `USERPROFILE` on Windows (where `HOME` is usually unset for GUI apps). Use
/// this everywhere instead of raw `env::var("HOME")` so `~/.even/...` paths,
/// caches, agent runs, and compose stacks resolve on Windows too.
pub(crate) fn home_var() -> Result<String, std::env::VarError> {
    // Treat an EMPTY `HOME` as absent, not a valid value: on Windows `HOME` is
    // sometimes set to "" (git/msys/some shells), and `env::var` returns Ok("")
    // for a set-but-empty var, so a plain `.or_else` would never fall back to
    // USERPROFILE. An empty home breaks everything that resolves `~` (the folder
    // finder, terminal cwd, ~/.even MCP/skill paths).
    match std::env::var("HOME") {
        Ok(h) if !h.is_empty() => Ok(h),
        _ => std::env::var("USERPROFILE"),
    }
}

/// Serializes tests that mutate the process-global `HOME` env var. `cargo test`
/// runs tests in parallel by default, so two tests each pointing `HOME` at their
/// own temp dir would clobber each other (one test's `cas_put` writes under HOME
/// A while a concurrent test flips HOME to B, so the paired read misses) — which
/// is exactly how `install_then_remove_roundtrip` flaked. Every HOME-mutating
/// test holds this guard for its full duration so they run one at a time.
#[cfg(test)]
pub(crate) fn test_env_lock() -> std::sync::MutexGuard<'static, ()> {
    static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// Same, as an `OsString` (for building `PathBuf`s). Also treats an empty `HOME`
/// as absent (see `home_var`).
pub(crate) fn home_os() -> Option<std::ffi::OsString> {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .or_else(|| std::env::var_os("USERPROFILE"))
}

#[tauri::command]
fn home_dir() -> String {
    home_var().unwrap_or_else(|_| "/".to_string())
}

/// Wake-from-sleep media stop: WebKit resumes media that was playing when the
/// machine slept (it treats sleep as an ended interruption), including in
/// webviews the user cannot see — a reopened laptop suddenly playing audio
/// from an invisible tab. On NSWorkspaceDidWakeNotification (observer lives in
/// wake.m, fires on the main queue), pause all media in every tab/app webview.
/// The main UI webview is exempt; nothing there autoplays.
#[cfg(target_os = "macos")]
mod wake {
    use std::sync::OnceLock;
    use tauri::{AppHandle, Manager};

    static APP: OnceLock<AppHandle> = OnceLock::new();

    extern "C" {
        fn even_install_wake_observer(cb: extern "C" fn());
        fn even_pause_media(wv: *mut std::ffi::c_void);
    }

    extern "C" fn on_wake() {
        let Some(app) = APP.get() else { return };
        for (label, wv) in app.webviews() {
            if crate::own_ui::is_own_ui(&label) {
                continue;
            }
            let _ = wv.with_webview(|pw| unsafe { even_pause_media(pw.inner()) });
        }
    }

    pub fn install(app: AppHandle) {
        let _ = APP.set(app);
        unsafe { even_install_wake_observer(on_wake) };
    }
}

/// List a directory: subdirectories then files, alphabetical, hidden entries
/// skipped. Used by both the folder finder and the per-project file tree.
#[tauri::command(async)]
fn list_dir(path: String) -> Result<Vec<FsEntry>, String> {
    let rd = std::fs::read_dir(&path).map_err(|e| e.to_string())?;
    let mut out: Vec<FsEntry> = Vec::new();
    for entry in rd.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.starts_with('.') {
            continue;
        }
        let p = entry.path();
        out.push(FsEntry {
            is_dir: p.is_dir(),
            name,
            path: p.to_string_lossy().to_string(),
        });
    }
    out.sort_by(|a, b| match (a.is_dir, b.is_dir) {
        (true, false) => std::cmp::Ordering::Less,
        (false, true) => std::cmp::Ordering::Greater,
        _ => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
    });
    Ok(out)
}

/// Create one new folder inside `parent` (the folder picker). Returns its path.
#[tauri::command(async)]
fn create_folder(parent: String, name: String) -> Result<String, String> {
    let name = name.trim();
    if name.is_empty() {
        return Err("Give the folder a name.".into());
    }
    if name == "." || name == ".." || name.contains(['/', '\\', '\0']) {
        return Err("A folder name cannot contain slashes.".into());
    }
    if cfg!(windows) && (name.contains(['<', '>', ':', '"', '|', '?', '*']) || name.ends_with('.')) {
        return Err("Windows does not allow that folder name.".into());
    }
    let path = std::path::Path::new(&parent).join(name);
    // Not create_dir_all: an existing folder must be reported, not reused.
    std::fs::create_dir(&path).map_err(|e| match e.kind() {
        std::io::ErrorKind::AlreadyExists => format!("\u{201c}{name}\u{201d} already exists here."),
        std::io::ErrorKind::PermissionDenied => "Even is not allowed to create folders here.".into(),
        _ => format!("Could not create the folder: {e}"),
    })?;
    Ok(path.to_string_lossy().into_owned())
}

#[cfg(test)]
mod create_folder_tests {
    use super::create_folder;

    #[test]
    fn makes_one_folder_and_refuses_bad_names() {
        let base = std::env::temp_dir().join(format!("even-new-folder-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let parent = base.to_string_lossy().into_owned();
        let made = create_folder(parent.clone(), "  My app ".into()).unwrap();
        assert_eq!(std::path::Path::new(&made), base.join("My app"));
        assert!(base.join("My app").is_dir());
        assert!(create_folder(parent.clone(), "My app".into()).unwrap_err().contains("already exists"));
        for bad in ["", "  ", "..", ".", "a/b", "../x", "a\\b"] {
            assert!(create_folder(parent.clone(), bad.into()).is_err(), "{bad:?}");
        }
        assert_eq!(std::fs::read_dir(&base).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(&base);
    }
}

/// Read a UTF-8 text file for the code viewer. Rejects oversized or binary files.
#[tauri::command(async)]
fn read_text_file(path: String) -> Result<String, String> {
    let meta = std::fs::metadata(&path).map_err(|e| e.to_string())?;
    if meta.len() > 2_000_000 {
        return Err("file too large to preview".into());
    }
    let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
    String::from_utf8(bytes).map_err(|_| "binary or non-UTF8 file".to_string())
}

/// Read a (binary) file as standard base64 — used by the code viewer to render
/// images as data: URLs without enabling the asset protocol. Capped so a huge
/// file can't blow up the webview.
#[tauri::command(async)]
fn read_file_base64(path: String) -> Result<String, String> {
    use base64::Engine;
    let meta = std::fs::metadata(&path).map_err(|e| e.to_string())?;
    if meta.len() > 16_000_000 {
        return Err("file too large to preview".into());
    }
    let bytes = std::fs::read(&path).map_err(|e| e.to_string())?;
    Ok(base64::engine::general_purpose::STANDARD.encode(bytes))
}

/// Write `~/.even/bin/even-open` — a tiny `$BROWSER` shim set in every Even
/// terminal, so a CLI auth flow (e.g. `gh auth login`) opens its page in Even's
/// in-app browser instead of the system browser. Falls back to the OS opener when
/// run outside an Even pane. Idempotent.
#[cfg(unix)]
fn ensure_browser_helper() -> Option<std::path::PathBuf> {
    let home = home_os().map(std::path::PathBuf::from)?;
    let dir = home.join(".even/bin");
    std::fs::create_dir_all(&dir).ok()?;
    let path = dir.join("even-open");
    let script = "#!/bin/sh\n\
# even-open: open a URL in Even's in-app browser (set as $BROWSER in Even panes).\n\
[ -z \"$1\" ] && exit 0\n\
if [ -n \"$EVEN_BROWSER_URL\" ] && [ -n \"$EVEN_BROWSER_TOKEN\" ]; then\n\
  curl -s -X POST \"$EVEN_BROWSER_URL/control\" -H \"X-Even-Token: $EVEN_BROWSER_TOKEN\" -H \"Content-Type: application/json\" -d '{\"action\":\"open_browser\",\"params\":{}}' >/dev/null 2>&1\n\
  sleep 0.3\n\
  curl -s -X POST \"$EVEN_BROWSER_URL/newtab\" -H \"X-Even-Token: $EVEN_BROWSER_TOKEN\" -H \"Content-Type: application/json\" -d \"{\\\"url\\\":\\\"$1\\\"}\" >/dev/null 2>&1\n\
  exit 0\n\
fi\n\
command -v open >/dev/null 2>&1 && exec open \"$1\"\n\
command -v xdg-open >/dev/null 2>&1 && exec xdg-open \"$1\"\n";
    std::fs::write(&path, script).ok()?;
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755));
    Some(path)
}
#[cfg(not(unix))]
fn ensure_browser_helper() -> Option<std::path::PathBuf> {
    None
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    // Wrapper mode: when this binary is spawned as ~/.even/bin/even-mcp-launch
    // (argv0 basename), act as the packaged-MCP launcher — resolve the pinned
    // artifact and exec it — and exit. Never start the GUI in that mode.
    if let Some(code) = even_agents::launcher::maybe_run_as_wrapper() {
        std::process::exit(code);
    }
    // Headless CI mode: `even run --task "..."` executes one governed agent task
    // and exits with its status. Must run BEFORE any Tauri bootstrap: this path
    // never creates windows, webviews, or the tray. Any other argv falls through
    // to the desktop app unchanged.
    {
        let argv: Vec<String> = std::env::args().collect();
        if argv.len() >= 2 && argv[1] == "run" {
            std::process::exit(headless::run_headless(&argv[2..]));
        }
        // Coding agents start Even this way for recall, search and the board.
        if argv.len() >= 2 && argv[1] == agents::shared_memory::SERVE_ARG {
            std::process::exit(agents::shared_memory::serve());
        }
    }
    // Install the crash panic hook first, so panics during startup are captured.
    crash::init();
    let index = Index::open_default().ok();

    let builder = tauri::Builder::default()
        // MUST be the first plugin. A second launch (e.g. double-click, or an
        // installer that couldn't stop the running copy) focuses the existing
        // window instead of starting a rival process — two instances contend for
        // the bridge port + WebView2 user-data lock and wedge the UI on Windows.
        .plugin(tauri_plugin_single_instance::init(|app, _argv, _cwd| {
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.unminimize();
                let _ = w.show();
                let _ = w.set_focus();
            }
        }))
        // Deep links (even://...). MUST come after single-instance: clicking a link
        // while Even is running has to reach the live window, not spawn a rival.
        .plugin(tauri_plugin_deep_link::init())
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_process::init())
        .plugin({
            // Enforce a managed `pinned_version`: with a pin set, the updater
            // only offers the exact pinned version and never moves off it (up or
            // down), so IT controls which build the fleet runs. No pin → the
            // default "remote is newer" behavior. The frontend check() honors
            // this comparator. (disable_update is enforced separately in the UI;
            // a policy update_endpoint mirror is set via the release endpoints.)
            let pinned = policy::get().pinned_version.clone();
            tauri_plugin_updater::Builder::new()
                .default_version_comparator(move |current, release| match &pinned {
                    Some(pin) => release.version.to_string() == *pin && current != release.version,
                    None => release.version > current,
                })
                .build()
        })
        .manage(PtyState::default())
        .manage(deeplink::PendingDeepLink::default())
        .manage(TermemState(Mutex::new(index)))
        .manage(bridge::BridgeState::default())
        .manage(agent_run::AgentRunState::load())
        .manage(gates::GateState::default())
        .manage(pager::PagerState::load())
        .manage(telegram::TelegramState::load())
        .manage(dirsearch::DirIndex::default())
        .manage(download::DownloadState::load())
        .setup(|app| {
            let _ = passkeys::APP.set(app.handle().clone());
            let _ = pwsave::APP.set(app.handle().clone());
            // even:// deep links. The handler NEVER installs: it parses, validates the
            // source host, and hands the URL to the UI so the user sees what arrived.
            // A link that launched Even is buffered, because the frontend is not
            // listening yet at this point and a cold start would otherwise drop it.
            {
                use tauri_plugin_deep_link::DeepLinkExt;
                let handle = app.handle().clone();
                app.deep_link().on_open_url(move |event| {
                    for url in event.urls() {
                        match deeplink::parse(url.as_str()) {
                            Ok(req) => {
                                if let Some(w) = handle.get_webview_window("main") {
                                    let _ = w.unminimize();
                                    let _ = w.show();
                                    let _ = w.set_focus();
                                }
                                // Buffer first, then notify: if the UI is not up yet,
                                // it collects this on mount via even_deep_link_take.
                                *handle
                                    .state::<deeplink::PendingDeepLink>()
                                    .0
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner()) = Some(req.clone());
                                let _ = handle.emit("even://deep-link", req);
                            }
                            Err(e) => eprintln!("ignoring deep link: {e}"),
                        }
                    }
                });
            }
            // Drop/refresh the even-mcp-launch helper so packaged MCPs can be spawned
            // by the coding agent. Best-effort; never blocks startup.
            if app.config().identifier.ends_with(".dev") {
                eprintln!("[dev] skipping even-mcp-launch wrapper install");
            } else if let Err(e) = even_agents::launcher::ensure_wrapper_installed() {
                eprintln!("even-mcp-launch helper install failed: {e}");
            }
            // Start the peer-credentialed launch socket so the wrapper can fetch
            // brokered MCP secrets at spawn. Best-effort background thread.
            even_agents::launch_ipc::start_server();
            // Silence on wake: pause all webview media when the machine wakes.
            #[cfg(target_os = "macos")]
            wake::install(app.handle().clone());
            if let Some(w) = app.get_webview_window("main") {
                // Make JS window.close() actually close auth popups (wry omits
                // webViewDidClose:); the main window is guarded out so child
                // webviews never close it.
                #[cfg(target_os = "macos")]
                {
                    let _ = w.with_webview(|pw| {
                        // Patch wry's UI-delegate class (derived from the live
                        // webview, since objc2 mangles its runtime name) so JS
                        // window.close() closes auth popups and getUserMedia
                        // (camera/mic) is granted. Runs on the main thread with the
                        // webview live.
                        napp::install_popup_close(pw.inner(), pw.ns_window());
                        napp::install_media_permissions(pw.inner());
                    });
                }
            }
            // Hang recorder: main-thread stall watchdog. Stalls and stack
            // samples land in ~/.even/logs/hangs/ (see hangs.rs).
            hangs::start(app.handle().clone());
            // The executive assistant's heartbeat (routines scheduler).
            // Agent CLIs a previous Even left running are ended before any
            // turn starts; then what it had in flight is planned for resume.
            even_agents::procguard::start_launch_reap(even_agents::chat::prepare_launch_resumes);
            ea::start(app.handle().clone());
            ea::jobs::start_watch(app.handle().clone());
            // `even serve` / Always on: start hidden, keep running when closed.
            serve::start(app.handle());
            // Start the browser-control bridge (localhost HTTP, token-gated).
            bridge::start(app.handle().clone());
            // Anonymous, opt-out usage telemetry (no-op until a PostHog key is
            // baked in). Records install + launch and starts the flusher.
            telemetry::init();
            // $BROWSER shim so CLI auth flows open in Even's in-app browser.
            let _ = ensure_browser_helper();
            // Keep the installed even-browser MCP server in sync with this build,
            // so agents always get the current tool set (e.g. even_launch_agent).
            let _ = agents::ensure_even_browser_files();
            // Same for the even-memory MCP (WP8a): agents read the user's local
            // memory graph through it.
            let _ = agents::ensure_even_memory_files();
            // Install the agent approval-gate hook into ~/.claude/settings.json.
            gates::install_gate_hook();
            // Bypass mode (agents run without asking) survives restarts.
            bypass::load();
            // Monitor agents: flip live <-> idle from PTY activity, emit changes.
            agent_run::spawn_watchdog(app.handle().clone());
            // Session survival: continuously capture what runs in each pane so
            // a restart (app or machine) can resume every session in place.
            resume_panes::start(app.handle().clone());
            // Agent Pager v2: background fallback poller for phone-initiated
            // messages (prompts, kill, fleet, tail); realtime is the fast path.
            pager::start_up_poller(app.handle());
            // Telegram surface: long-polls getUpdates itself (no webhook). Parks
            // until the user enables it and adds a bot token.
            telegram::start_poller(app.handle());
            // Resume the Even Stacks HTTPS proxy if the user left it enabled, so
            // services keep loading over https://<service>.localhost across restarts.
            integrations::stacks_proxy::resume_if_enabled(app.handle());
            // Ad blocker: fetch/convert filter lists + compile the native rule
            // lists in the background, then attach to browser tabs as they open.
            adblock::spawn_init();
            // Checkpoint WebKit localStorage logs that sites grew to gigabytes
            // (background thread, first sweep a minute after launch, then every 30 min).
            webkit_storage::start(&app.config().identifier);
            // What the coding agents used, kept current in the background.
            agent_usage::start(app.handle().clone());
            // Pull the curated Docker services catalog in the background (cached;
            // built-in templates are the fallback if offline / not yet published).
            std::thread::spawn(|| {
                let _ = integrations::docker::refresh_catalog_impl();
            });
            // Even Connect keys: move ~/.even/connect/secrets.json into the OS
            // keychain (a keychain write can block, so off the main thread).
            std::thread::spawn(integrations::connect_vault::migrate_on_startup);
            // Preinstall bundled Even Agents on first launch (agent-creator).
            even_agents::builtin::ensure_builtin_agents();
            Ok(())
        })
        .invoke_handler(own_ui::only_own_ui(tauri::generate_handler![
            pty_connect, pty_write, pty_resize, pty_kill, pty_snapshot, projects, sessions, board,
            home_dir, list_dir, create_folder, read_text_file, read_file_base64, resume_command,
            resume_panes::pane_resume_take,
            resume_panes::pane_agents,
            resume_panes::pane_agent_session,
            nbrowser::nbrowser_new, nbrowser::nbrowser_bounds, nbrowser::nbrowser_show,
            nbrowser::nbrowser_hide, nbrowser::nbrowser_raise, nbrowser::nbrowser_close, nbrowser::nbrowser_navigate,
            nbrowser::nbrowser_eval, nbrowser::nbrowser_zoom, nbrowser::nbrowser_info,
            nbrowser::nbrowser_open_external, nbrowser::nbrowser_reload, nbrowser::nbrowser_snapshot, nbrowser::nbrowser_probe, nbrowser::nbrowser_labels, hangs::hang_report,
            nbrowser::nbrowser_mute, nbrowser::nbrowser_bg,
            bridge::bridge_set_active, bridge::bridge_set_tabs, bridge::bridge_set_spaces, bridge::bridge_endpoint, bridge::bridge_set_workspace, bridge::bridge_set_screen, bridge::bridge_agent_touches,
            napp::napp_new, napp::napp_set_active,
            agents::agents_detect, agent_updates::agent_updates, agent_updates::agent_update,
            agent_setup::agent_setup_state, agent_setup::agent_install, agent_setup::agent_sign_in,
            agent_setup::agent_sign_in_code, agent_setup::agent_sign_in_cancel, agent_setup::github_connect, agents::mcp_list, agents::mcp_connect,
            agents::mcp_disconnect, agents::mcp_add, agents::mcp_add_http, agents::mcp_remove,
            agents::skills_list, agents::skill_connect, agents::skill_disconnect,
            agents::skill_create, agents::skill_import, agents::skill_remove,
            agents::save_text_file, agents::even_bootstrap,
            agents::agents_rescan, agents::even_install_cli, agents::agent_inline_edit,
            theme::even_theme_publish, theme::even_theme_read,
            todos::todos_list, todos::todos_add, todos::todos_update,
            todos::todos_toggle, todos::todos_remove, todos::todos_import_legacy,
            market::market_list, market::market_get, market::market_inspect,
            market::market_install, market::market_publish, market::market_report,
            market::publisher_get, market::publisher_claim,
            market::pack_list, market::pack_get, market::pack_install,
            market::pack_uninstall, market::pack_recommended_connectors,
            integrations::integrations_list, integrations::integration_enable,
            integrations::integration_disable, integrations::github::github_status, integrations::github::github_repo,
            integrations::connect::connect_catalog, integrations::connect::connect_begin,
            integrations::connect::connect_status, integrations::connect::connect_cancel, integrations::connect::connect_submit_key,
            integrations::connect::connect_set_secret, integrations::connect::connect_disconnect,
            integrations::connect::connect_oauth_set_app, integrations::connect::connect_set_default,
            integrations::connect::connect_rename_account,
            integrations::github::github_accounts, integrations::github::github_switch,
            integrations::docker::docker_status, integrations::docker::docker_ps,
            integrations::docker::docker_start, integrations::docker::docker_stop,
            integrations::docker::docker_restart, integrations::docker::docker_remove,
            integrations::docker::docker_images, integrations::docker::docker_image_remove,
            integrations::docker::docker_run, integrations::docker::docker_pull,
            integrations::docker::docker_compose_up, integrations::docker::docker_compose_down,
            integrations::docker::docker_templates, integrations::docker::docker_launch_template,
            integrations::docker::docker_add_template, integrations::docker::docker_refresh_catalog,
            integrations::docker::docker_exec, integrations::docker::docker_logs,
            integrations::docker::docker_cp, integrations::docker::docker_inspect,
            integrations::docker::docker_volumes, integrations::docker::docker_volume_remove,
            integrations::docker::docker_recreate,
            telemetry::telemetry_status,
            telemetry::telemetry_set_consent,
            telemetry::telemetry_track,
            telemetry::telemetry_usage,
            telemetry::send_feedback,
            cloud::cloud_device_context,
            cloud::cloud_apply_control_state,
            cloud::cloud_sync_key_store,
            cloud::cloud_sync_key_load,
            cloud::cloud_sync_key_clear,
            policy::policy_get,
            integrations::stacks_proxy::stacks_https_status,
            integrations::stacks_proxy::stacks_https_enable,
            integrations::stacks_proxy::stacks_https_disable,
            integrations::stacks_proxy::stacks_https_sync,
            integrations::stacks_proxy::stacks_https_trust,
            integrations::llms::llms_status, integrations::llms::llms_hardware,
            integrations::llms::llms_catalog, integrations::llms::llms_recommended,
            integrations::llms::llms_models, integrations::llms::llms_engine_ensure,
            integrations::llms::llms_download, integrations::llms::llms_remove,
            integrations::llms::llms_run, integrations::llms::llms_stop,
            integrations::llms::llms_endpoint, integrations::llms::llms_chat,
            integrations::llms::llms_embed, integrations::llms::llms_search,
            integrations::llms::llms_repo_files,
            integrations::llms::llms_download_file,
            integrations::computers::computers_status,
            integrations::computers::computers_templates,
            integrations::computers::computers_list,
            integrations::computers::computers_create,
            integrations::computers::computers_start,
            integrations::computers::computers_stop,
            integrations::computers::computers_restart,
            integrations::computers::computers_delete,
            integrations::computers::computers_rename,
            integrations::computers::computers_display,
            integrations::computers::computers_shell_command,
            integrations::computers::computers_input,
            integrations::computers::computers_set_scale,
            integrations::computers::computers_set_zoom,
            integrations::computers::computers_rotate,
            integrations::computers::computers_get_windows,
            integrations::computers::computers_ui_tree,
            integrations::computers::computers_fit_display,
            integrations::computers::computers_import_windows_iso,
            browser_import::browser_profiles, browser_import::browser_import,
            browser_import::open_full_disk_access,
            browser_import::password_accounts, browser_import::password_fill,
            agent_run::agent_launch, agent_run::agent_orchestrate, agent_run::agent_list,
            agent_threads::agent_thread_load, agent_threads::agent_thread_save,
            agent_threads::agent_thread_save_if_absent, agent_threads::agent_thread_delete,
            agent_threads::agent_thread_prune, agent_threads::agent_thread_list,
            browser_history::browser_history_load, browser_history::browser_history_save,
            browser_history::browser_history_save_if_absent,
            agent_run::agent_stop, agent_run::agent_resume, agent_run::agent_discard,
            pty_size,
            recorder::recording_append, recorder::recording_read, recorder::recording_exists,
            recorder::recording_export,
            scoreboard::scoreboard_runs,
            agent_usage::agent_usage,
            git::git_branch, git::git_status, git::git_file_head, git::git_log, git::git_stage,
            git::git_unstage, git::git_commit, git::git_push,
            git::git_branches, git::git_checkout,
            git::create_worktree, git::remove_worktree, git::worktree_for_branch, pty_shell_idle,
            git::list_worktrees, git::delete_branch, git::prune_worktrees,
            menu::menu_set_layouts,
            menu::menu_set_shortcuts,
            menu::menu_pause_shortcuts,
            dirsearch::dir_search, dirsearch::dir_index_warm,
            download::download_settings, download::download_set_ask, download::download_choose_dir,
            download::downloads_list, download::downloads_clear, download::download_cancel,
            download::download_reveal, download::download_open, download::download_save_data,
            clipboard::clipboard_write_text,
            favicon::favicon,
            adblock::adblock_update, adblock::adblock_set_enabled, adblock::adblock_status,
            tor::tor_start, tor::tor_stop, tor::tor_status, tor::tor_new_identity, tor::tor_new_circuit,
            adblock::adblock_site_status, adblock::adblock_site_set,
            gates::gate_decide,
            helper_perms::helper_perms_catalog,
            helper_perms::helper_perms_set,
            bypass::bypass_mode_get,
            bypass::bypass_mode_set,
            pager::pager_status,
            pager::pager_pair_begin,
            pager::pager_pair_poll, pager::pager_approvers, pager::pager_allow_payments,
            pager::pager_pair_cancel,
            pager::pager_unpair,
            pager::pager_test,
            pager::pager_set_appearance,
            pager::pager_remote_response,
            pager::pager_remote_up,
            pager::pager_set_capability,
            pager::pager_push_chat,
            pager::pager_send_usage,
            telegram::telegram_status,
            telegram::telegram_set_token,
            telegram::telegram_clear_token,
            telegram::telegram_pair_begin,
            telegram::telegram_unpair,
            telegram::telegram_set_enabled,
            telegram::telegram_set_folder,
            telegram::telegram_test, telegram::telegram_can_approve, telegram::telegram_allow_payments,
            even_agents::manifest::even_agent_parse_manifest,
            even_agents::canonical::even_agent_canonical_digest,
            even_agents::verify::even_agent_verify_package,
            even_agents::trust::even_agent_trust_info,
            even_agents::trust::even_agent_sign_package,
            even_agents::trust::even_agent_publish_auth,
            agent_market::agent_market_list,
            agent_market::agent_market_get,
            agent_market::agent_market_envelope,
            agent_market::agent_market_install,
            agent_market::agent_market_publish,
            deeplink::even_deep_link_take,
            even_agents::installer::even_agent_list_packages,
            even_agents::installer::even_agent_set_auto_mode,
            even_agents::installer::even_agent_install_card,
            even_agents::installer::even_agent_compatibility_report,
            even_agents::installer::even_agent_install_package,
            even_agents::procmon::even_agent_processes,
            even_agents::procmon::even_agent_process_kill,
            even_agents::installer::even_agent_load_source,
            even_agents::installer::even_agent_pick_file,
            even_agents::installer::even_agent_remove_package,
            even_agents::installer::even_agent_gc,
            even_agents::installer::even_agent_package,
            even_agents::chat::even_agent_secret_add,
            even_agents::chat::even_agent_secret_remove,
            even_agents::chat::even_agent_chat_send,
            even_agents::chat::even_agent_chat_start,
            even_agents::chat::even_agent_chat_cancel,
            even_agents::chat::even_agent_chat_stop,
            even_agents::chat::even_agent_chat_live,
            even_agents::chat::even_agent_chat_compact,
            even_agents::chat::even_agent_chat_interrupted,
            even_agents::chat::even_agent_chat_agents,
            even_agents::chat::even_agent_chat_history,
            even_agents::chat::even_agent_chat_reset,
            even_agents::chat::even_agent_pick_attachments,
            even_agents::chat::even_agent_save_pasted,
            even_agents::chat::even_agent_models,
            even_agents::chat::even_agent_mentions,
            even_agents::chat::even_agent_workspace,
            even_agents::chat::even_agent_workspace_create,
            even_agents::chat::even_agent_chat_steer,
            even_agents::chat::even_agent_chat_bg_tasks,
            even_agents::chat::even_agent_chat_notify,
            even_agents::secrets::even_secret_set,
            even_agents::secrets::even_secret_set_ref,
            even_agents::secrets::even_secret_status,
            even_agents::secrets::even_secret_delete,
            even_agents::chat::even_agent_tabs_report,
            even_agents::chat::even_agent_secrets,
            even_agents::audit::even_agent_audit_verify,
            even_agents::audit::even_agent_audit_tail,
            even_agents::audit::even_agent_audit_get_head,
            even_agents::audit::even_agent_audit_checkpoint,
            even_agents::audit::even_agent_audit_export,
            even_agents::audit::even_agent_audit_siem_config,
            even_agents::org::even_agent_org_policy_summary,
            even_agents::org::even_agent_org_whoami,
            even_agents::org::even_agent_approvals_pending,
            even_agents::org::even_agent_approval_grant,
            even_agents::org::even_agent_approval_import,
            even_agents::org::even_agent_grants_list,
            even_agents::identity::even_agent_identity_verify,
            even_agents::identity::even_agent_roster_import,
            even_agents::identity::even_agent_roster_list,
            ea::ea_config_get,
            serve::ea_always_on_get,
            serve::ea_always_on_set,
            telegram::ea_remote_reply,
            ea::ea_config_set,
            ea::model_use::ea_model_use,
            ea::ea_routines,
            ea::ea_tasks,
            ea::ea_thread_title,
            ea::ea_task_dismiss,
            ea::ea_routine_create,
            ea::ea_company_create,
            ea::ea_mission_delete,
            ea::ea_routine_set,
            ea::ea_routine_delete,
            ea::ea_routine_run,
            ea::ea_routine_result,
            ea::ea_runs,
            ea::ea_run_get,
            ea::ea_routine_checklist,
            ea::ea_mission_measure,
            ea::ea_companies,
            ea::ea_company_set,
            ea::ea_company_delete,
            ea::ea_missions,
            ea::ea_mission_set,
            ea::jobs::ea_jobs,
            ea::jobs::ea_job_stop,
            ea::jobs::ea_job_open,
            ea::jobs::ea_job_read,
            ea::attachments::ea_attachment_open,
            ea::attachments::ea_attachment_reveal,
            ea::attachments::ea_attachment_preview,
            ea::stage::ea_stage_bookmarks,
            ea::stage::ea_stage_bookmark_save,
            ea::stage::ea_stage_bookmark_remove,
            ea::stage::ea_stage_find,
            ea::stage::ea_stage_write_file,
            ea::stage::ea_stage_read_media,
            memory::memory_list,
            passkeys::passkeys_list,
            pwsave::password_save_answer,
            passkeys::passkeys_delete,
            vault::vault_overview,
            vault::vault_unlock,
            vault::vault_lock,
            vault::vault_close,
            vault::vault_use_passphrase,
            vault::vault_card_save,
            vault::guided::vault_guided_state,
            vault::guided::vault_guided_act,
            vault::guided::vault_guided_start,
            vault::vault_card_limits,
            vault::vault_card_reveal,
            vault::vault_card_profile,
            vault::vault_card_delete,
            vault::vault_card_reset_usage,
            vault::vault_totp_add,
            vault::vault_totp_add_qr,
            vault::vault_totp_reveal,
            vault::vault_totp_delete,
            vault::vault_identity_get,
            vault::vault_identity_save,
            vault::vault_identity_delete,
            vault::vault_login_reveal,
            vault::vault_login_delete,
            vault::vault_audit,
            vault::vault_grants,
            vault::vault_grant_revoke,
            vault::vault_secret_hosts_set,
            vault::vault_api_key_add,
            vault::vault_api_key_remove,
            memory::memory_add,
            memory::memory_update,
            memory::memory_confirm,
            memory::memory_forget,
            memory::memory_recall,
            memory::memory_journal_get,
            memory::memory_journal_set,
            memory::memory_episodes,
            memory::memory_stats,
            memory::memory_wipe,
            memory::tidy::memory_tidy_status,
            memory::tidy::memory_tidy_run,
            memory::tidy::memory_tidy_undo,
            memory::tidy::memory_tidy_config_set,
            memory::tidy::memory_tidy_flag_resolve,
            memory::tidy::memory_tidy_take_note,
            memory::tidy::memory_journal_archive,
            idle::idle_status,
            assistant_window::assistant_window_open,
            assistant_window::assistant_window_close,
            assistant_window::assistant_window_is_open,
            assistant_window::main_window_show
        ]));

    // macOS kills WebContent processes under memory pressure (hidden tabs first)
    // and the WKWebView then stays permanently blank white. Revive: the visible
    // webview reloads immediately; hidden tabs revive on their next show/raise.
    #[cfg(target_os = "macos")]
    let builder = builder.on_web_content_process_terminate(|wv| nbrowser::web_process_died(wv));

    // Native menu (macOS + Windows): its accelerators fire even when a child
    // webview holds focus (which DOM shortcuts can't), and it makes the top menu
    // bar's items actually do something when clicked. Windows already had the menu
    // applied (via menu_set_layouts) but no on_menu_event, so clicks were dead.
    // The frontend gates its own DOM shortcut listener off on these platforms so
    // there's no double-firing. (Linux keeps the DOM listener and no custom menu.)
    #[cfg(any(target_os = "macos", target_os = "windows"))]
    let builder = builder
        .menu(|app| menu::build(app, &menu::Model::default()))
        .on_menu_event(|app, event| menu::on_event(app, event.id().0.as_str()));

    builder
        .build(tauri::generate_context!())
        .expect("error while running tauri application")
        .run(|app, event| match event {
            // Tor routing: kill the tor daemon on exit. (It would also exit on
            // its own once our owning control connection closes; this makes it
            // immediate and covers a tor that never finished starting.)
            tauri::RunEvent::Exit => {
                // What agent chats have in flight stays recorded for the next
                // launch, and their CLIs do not run on unattended.
                even_agents::inflight::shutdown();
                even_agents::procguard::kill_our_clis();
                agent_setup::stop_all();
                tor::shutdown();
                serve::shutdown();
                telemetry::shutdown();
            }
            // Always on: closing the main window hides it; the assistant's
            // routines, Telegram and the pager keep running. Quit from the
            // menu (Cmd+Q) still quits.
            tauri::RunEvent::WindowEvent {
                label,
                event: tauri::WindowEvent::CloseRequested { api, .. },
                ..
            } if label == "main" && serve::keep_running() => {
                api.prevent_close();
                if let Some(w) = app.get_webview_window("main") {
                    let _ = w.hide();
                }
            }
            // The assistant's own window: closing it puts the assistant back
            // in the main window. (Quitting does not come through here, so a
            // detached assistant is detached again on the next launch.)
            tauri::RunEvent::WindowEvent {
                label,
                event: tauri::WindowEvent::CloseRequested { .. },
                ..
            } if label == assistant_window::LABEL => assistant_window::closed_by_user(app),
            tauri::RunEvent::WindowEvent {
                label,
                event: tauri::WindowEvent::Destroyed,
                ..
            } if label == "main" => assistant_window::main_gone(app),
            // Dock click (macOS) brings a hidden window back.
            #[cfg(target_os = "macos")]
            tauri::RunEvent::Reopen { .. } => serve::show_main(app),
            _ => {}
        });
}

#[cfg(all(test, unix))]
mod pty_tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn wait_until(limit: Duration, mut f: impl FnMut() -> bool) -> bool {
        let start = Instant::now();
        while start.elapsed() < limit {
            if f() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        false
    }

    // Closing a pane must end what runs in it. Dropping the PTY alone left a
    // foreground job alive (the reader still held the master open) and typed
    // a stray newline into it.
    #[test]
    fn closing_a_session_ends_its_foreground_job() {
        let pair = native_pty_system()
            .openpty(PtySize { rows: 24, cols: 80, pixel_width: 0, pixel_height: 0 })
            .unwrap();
        let mut cmd = CommandBuilder::new("/bin/bash");
        cmd.args(["--norc", "--noprofile", "-i"]);
        cmd.cwd("/tmp");
        let child = pair.slave.spawn_command(cmd).unwrap();
        drop(pair.slave);
        let shell = child.process_id().unwrap() as i32;
        let mut reader = pair.master.try_clone_reader().unwrap();
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            while matches!(reader.read(&mut buf), Ok(n) if n > 0) {}
        });
        let mut writer = pair.master.take_writer().unwrap();
        let (input, keys) = mpsc::channel::<Vec<u8>>();
        std::thread::spawn(move || {
            for data in keys {
                let _ = writer.write_all(&data).and_then(|_| writer.flush());
            }
        });
        let sess = PtySession {
            input,
            master: Arc::new(Mutex::new(pair.master)),
            child,
            out: Arc::new(Mutex::new(PtyOut { ring: pty_stream::OutRing::default(), sink: None })),
            size: Arc::new(Mutex::new((80, 24))),
            activity: Arc::new(AtomicU64::new(0)),
        };

        sess.input.send(b"sleep 300\n".to_vec()).unwrap();
        let mut job = 0;
        assert!(
            wait_until(Duration::from_secs(5), || {
                job = foreground_leader(&sess).unwrap_or(0);
                job > 0 && job != shell
            }),
            "sleep never took the foreground"
        );

        close_session(sess);
        let gone = |pid: i32| unsafe { libc::kill(pid, 0) } != 0;
        assert!(wait_until(Duration::from_secs(5), || gone(job)), "foreground job survived the close");
        assert!(wait_until(Duration::from_secs(5), || gone(shell)), "shell survived the close");
    }
}
