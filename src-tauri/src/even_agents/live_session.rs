//! Persistent Claude Code chat sessions.
//!
//! A Claude chat used to run one `claude -p --resume <id>` process per turn
//! and close its stdin when the turn's `result` arrived, which ended the
//! process. That had three costs, all seen on the assistant chat:
//!
//! - every message restarted the session, so background sub-agents the
//!   previous turn started were killed ("didn't finish before the previous
//!   session ended");
//! - nothing stopped a second turn for the same thread from spawning while
//!   one was live (another surface, a routine, a race with the turn ending),
//!   so two `claude --resume <same id>` processes fought over one session;
//! - a follow-up written just as a turn ended was taken by the CLI after its
//!   `result`, when the UI had already stopped listening, so its answer was
//!   never shown.
//!
//! Now each chat thread keeps ONE live process with streaming input. A new
//! message is written to that process: mid-turn it is folded into the running
//! turn, between turns it starts the next one. The process only ends when the
//! thread is cleared, the user stops it, it sits idle for a long time, or the
//! chat switches model/folder. `--replay-user-messages` makes the CLI echo
//! each message it consumes, so a turn's end is only reported once every
//! message written so far has been taken in, and output the CLI produces on
//! its own (a background task finishing) is adopted into a new reply rather
//! than dropped.
//!
//! Background work (Bash `run_in_background`, background sub-agents, Monitor)
//! outlives the turn that started it. The CLI keeps the process up until it
//! ends, takes new messages meanwhile, and when it ends reports a
//! `task_notification` and runs a turn of its own. So a session with
//! background tasks running is never treated as idle: it is not reaped and not
//! swapped for a new process on a model/folder change, since a second
//! `--resume` beside it would see the task as killed ("didn't finish before
//! the previous session ended") and run an empty turn first. When a resume
//! does meet such a leftover (Even restarted), that empty pre-turn is skipped
//! instead of ending the user's request with nothing.
//!
//! The registry is keyed by thread, and also answers by CLI session id: a
//! message that resumes a session some other thread key already runs goes
//! into that process. Before a process resumes a session, `procguard` ends
//! any other process still resuming it (an orphan of a previous Even, a
//! stray of ours) and refuses when another live Even runs it, so there is
//! never a second `--resume <id>` beside the live one.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::process::Child;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

/// An idle session (no turn running) is closed after this long without output.
pub const IDLE_TTL: Duration = Duration::from_secs(45 * 60);
/// At most this many idle sessions stay open; the longest idle closes first.
pub const MAX_IDLE: usize = 4;

/// One event for the UI, addressed to a request id.
#[derive(Clone, Debug, PartialEq)]
pub enum Out {
    Session(String),
    Delta(String),
    Reasoning(String),
    Tool { id: String, name: Option<String>, input: Option<String> },
    /// `failed`: the tool said it did not work (a command that exits non-zero
    /// counts).
    ToolResult { id: String, output: String, failed: bool },
    Done,
    /// The turn goes on, but its output now goes to another request (a
    /// message joined it mid-turn). For the UI this ends the old request.
    HandedOver,
    /// The user stopped the turn (its process is being ended).
    Stopped,
    Error(String),
    /// The CLI began a turn no request is waiting on (a background task
    /// finished, or a follow-up landed just after the last turn ended). The UI
    /// opens a reply for it. Always the first event of its request id.
    Adopt,
    /// The background tasks running in the thread's process now (the whole
    /// list; empty once they are all done or the process is gone). Sent to
    /// the thread's [`bg_request_id`], not to a turn.
    Tasks(Vec<BgTask>),
    /// One background task ended (completed, failed, stopped). Sent to the
    /// thread's [`bg_request_id`], just before the turn the CLI runs about it.
    TaskEnded(TaskEnd),
}

/// Thread-level events (the running tasks, a task ending) go to this request id.
pub fn bg_request_id(key: &str) -> String {
    format!("live:{key}:bg")
}

/// A background task (Bash `run_in_background`, a background sub-agent,
/// Monitor) as `background_tasks_changed` lists it.
#[derive(Clone, Debug, PartialEq, Default, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct BgTask {
    pub id: String,
    /// The CLI's task type ("local_bash", "local_agent", ...).
    pub kind: String,
    /// The short description the model gave the task.
    pub description: String,
    /// When it started (epoch ms).
    pub started_ms: i64,
}

/// A background task ended (`task_notification`).
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct TaskEnd {
    pub id: String,
    /// "completed" | "failed" | "stopped" | ... as the CLI says it.
    pub status: String,
    /// The CLI's one-line summary ("Background command ... completed (exit code 0)").
    pub summary: String,
    /// The task's description, from the running list (may be empty).
    pub description: String,
    pub duration_ms: Option<i64>,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

/// Sends one event to the UI: (request id, event).
pub type Emitter = Arc<dyn Fn(&str, Out) + Send + Sync>;
/// Appends a finished assistant turn to the durable transcript.
pub type HistorySink = Arc<dyn Fn(&str) + Send + Sync>;

// ---------------- Claude stream-json parsing ----------------

#[derive(Clone, Debug, PartialEq)]
pub enum ClaudeEv {
    Init(String),
    Delta(String),
    Reasoning(String),
    /// A tool block opened (shown running; its input arrives on stop).
    ToolStart { id: String, name: String },
    /// A tool block closed with its full input.
    ToolInput { id: String, name: String, input: Option<String> },
    /// `failed`: the tool said it did not work (a command that exits non-zero
    /// counts).
    ToolResult { id: String, output: String, failed: bool },
    /// One of OUR user messages, consumed by the CLI (`--replay-user-messages`).
    Echo,
    /// The background tasks running now (`background_tasks_changed`).
    /// `started_ms` is 0 when the CLI did not say.
    Background(Vec<BgTask>),
    /// A background task ended (or was found dead on resume): the CLI runs a
    /// turn about it next. `description` is empty here; the session fills it.
    TaskNote(TaskEnd),
    Result { is_error: bool, text: String, session_id: Option<String> },
}

/// Flatten a Claude tool_result `content` (a string, or an array of text/other
/// blocks) into displayable text.
pub fn tool_result_text(content: Option<&serde_json::Value>) -> String {
    match content {
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(serde_json::Value::Array(arr)) => arr
            .iter()
            .filter_map(|b| b.get("text").and_then(|t| t.as_str()).map(String::from))
            .collect::<Vec<_>>()
            .join("\n"),
        Some(other) => other.to_string(),
        None => String::new(),
    }
}

/// Line parser for Claude Code's (and Grok's) stream-json output. Keeps the
/// partial tool-input JSON between a block's start and stop.
#[derive(Default)]
pub struct ClaudeParser {
    tool_blocks: HashMap<i64, (String, String, String)>,
}

impl ClaudeParser {
    pub fn parse(&mut self, line: &str) -> Vec<ClaudeEv> {
        let mut out = Vec::new();
        if line.trim().is_empty() {
            return out;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else { return out };
        let s = |v: Option<&serde_json::Value>| v.and_then(|x| x.as_str()).map(String::from);
        match v.get("type").and_then(|t| t.as_str()) {
            Some("system") => match v.get("subtype").and_then(|s| s.as_str()) {
                Some("init") => {
                    if let Some(sid) = s(v.get("session_id")) {
                        out.push(ClaudeEv::Init(sid));
                    }
                }
                Some("background_tasks_changed") => {
                    let tasks = v
                        .get("tasks")
                        .and_then(|t| t.as_array())
                        .map(|a| {
                            a.iter()
                                .enumerate()
                                .map(|(i, t)| BgTask {
                                    id: s(t.get("task_id")).unwrap_or_else(|| format!("task-{i}")),
                                    kind: s(t.get("task_type")).unwrap_or_default(),
                                    description: s(t.get("description")).unwrap_or_default(),
                                    started_ms: t.get("start_time").and_then(|x| x.as_i64()).unwrap_or(0),
                                })
                                .collect()
                        })
                        .unwrap_or_default();
                    out.push(ClaudeEv::Background(tasks));
                }
                Some("task_notification") => out.push(ClaudeEv::TaskNote(TaskEnd {
                    id: s(v.get("task_id")).unwrap_or_default(),
                    status: s(v.get("status")).unwrap_or_else(|| "completed".into()),
                    summary: s(v.get("summary")).unwrap_or_default(),
                    description: String::new(),
                    duration_ms: v.get("duration_ms").and_then(|x| x.as_i64()),
                })),
                _ => {}
            },
            Some("stream_event") => {
                let ev = v.get("event");
                let idx = ev.and_then(|e| e.get("index")).and_then(|i| i.as_i64()).unwrap_or(0);
                match ev.and_then(|e| e.get("type")).and_then(|t| t.as_str()) {
                    Some("content_block_delta") => {
                        let delta = ev.and_then(|e| e.get("delta"));
                        let dtype = delta.and_then(|d| d.get("type")).and_then(|t| t.as_str());
                        if let Some(txt) = s(delta.and_then(|d| d.get("text"))) {
                            if !txt.is_empty() {
                                out.push(ClaudeEv::Delta(txt));
                            }
                        }
                        if dtype == Some("thinking_delta") {
                            if let Some(th) = s(delta.and_then(|d| d.get("thinking"))) {
                                if !th.is_empty() {
                                    out.push(ClaudeEv::Reasoning(th));
                                }
                            }
                        }
                        if dtype == Some("input_json_delta") {
                            if let (Some(pj), Some(b)) = (s(delta.and_then(|d| d.get("partial_json"))), self.tool_blocks.get_mut(&idx)) {
                                b.2.push_str(&pj);
                            }
                        }
                    }
                    Some("content_block_start") => {
                        let cb = ev.and_then(|e| e.get("content_block"));
                        if cb.and_then(|c| c.get("type")).and_then(|t| t.as_str()) == Some("tool_use") {
                            let id = s(cb.and_then(|c| c.get("id"))).unwrap_or_else(|| format!("tool-{idx}"));
                            let name = s(cb.and_then(|c| c.get("name"))).unwrap_or_else(|| "tool".into());
                            out.push(ClaudeEv::ToolStart { id: id.clone(), name: name.clone() });
                            self.tool_blocks.insert(idx, (id, name, String::new()));
                        }
                    }
                    Some("content_block_stop") => {
                        if let Some((id, name, input)) = self.tool_blocks.remove(&idx) {
                            let input = if input.trim().is_empty() { None } else { Some(input) };
                            out.push(ClaudeEv::ToolInput { id, name, input });
                        }
                    }
                    _ => {}
                }
            }
            Some("user") => {
                if v.get("isReplay").and_then(|b| b.as_bool()).unwrap_or(false) {
                    out.push(ClaudeEv::Echo);
                    return out;
                }
                // Tool results come back as `user` messages; correlate by tool_use_id.
                if let Some(content) = v.pointer("/message/content").and_then(|c| c.as_array()) {
                    for block in content {
                        if block.get("type").and_then(|t| t.as_str()) == Some("tool_result") {
                            if let Some(id) = s(block.get("tool_use_id")) {
                                let failed = block.get("is_error").and_then(|b| b.as_bool()).unwrap_or(false);
                                out.push(ClaudeEv::ToolResult { id, output: tool_result_text(block.get("content")), failed });
                            }
                        }
                    }
                }
            }
            Some("result") => {
                let is_error = v.get("is_error").and_then(|b| b.as_bool()).unwrap_or(false);
                let text = s(v.get("result")).unwrap_or_else(|| {
                    if is_error {
                        "the agent reported an error".into()
                    } else {
                        String::new()
                    }
                });
                out.push(ClaudeEv::Result { is_error, text, session_id: s(v.get("session_id")) });
            }
            // How much of the plan is used; the Usage screen shows it.
            Some("rate_limit_event") => crate::agent_usage::note_claude_limits(&v),
            _ => {}
        }
        out
    }
}

// ---------------- the stream-json user message ----------------

/// Image types Claude takes as content blocks, by extension.
fn image_media_type(path: &str) -> Option<&'static str> {
    let ext = std::path::Path::new(path).extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "webp" => Some("image/webp"),
        _ => None,
    }
}

/// The API's per-image limit (base64 grows it by a third, so stay under 3.75 MB raw).
const MAX_IMAGE_BYTES: u64 = 3_750_000;
/// Attachments past this count are ignored.
pub const MAX_ATTACHMENTS: usize = 20;

/// Attachments for one message: the paths that exist (listed for the agent
/// to read, images included so it can reopen them) and the images small
/// enough to send inline as content blocks.
#[derive(Default, Debug)]
pub struct Attachments {
    pub paths: Vec<String>,
    pub images: Vec<serde_json::Value>,
}

impl Attachments {
    pub fn load(paths: &[String]) -> Self {
        use base64::Engine as _;
        let mut out = Attachments::default();
        for p in paths.iter().map(|p| p.trim()).filter(|p| !p.is_empty()).take(MAX_ATTACHMENTS) {
            let Ok(meta) = std::fs::metadata(p) else { continue };
            if !meta.is_file() {
                continue;
            }
            out.paths.push(p.to_string());
            if let Some(mt) = image_media_type(p) {
                if meta.len() <= MAX_IMAGE_BYTES {
                    if let Ok(bytes) = std::fs::read(p) {
                        out.images.push(serde_json::json!({
                            "type": "image",
                            "source": {
                                "type": "base64",
                                "media_type": mt,
                                "data": base64::engine::general_purpose::STANDARD.encode(bytes),
                            }
                        }));
                    }
                }
            }
        }
        out
    }

    /// The message text with the attached paths listed under it.
    pub fn annotate(&self, text: &str) -> String {
        if self.paths.is_empty() {
            return text.to_string();
        }
        let list = self.paths.iter().map(|p| format!("- {p}")).collect::<Vec<_>>().join("\n");
        format!("{text}\n\n[Attached files]\n{list}").trim().to_string()
    }
}

/// One stream-json user message line: the text, then any images.
pub fn user_line(text: &str, images: &[serde_json::Value]) -> String {
    let mut content = vec![serde_json::json!({ "type": "text", "text": text })];
    content.extend(images.iter().cloned());
    serde_json::json!({ "type": "user", "message": { "role": "user", "content": content } }).to_string() + "\n"
}

// ---------------- the session state machine ----------------

/// What a live process was started with. A message that needs something else
/// (another model, folder or permission set) gets a new process.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct Spec {
    pub model: Option<String>,
    pub cwd: Option<String>,
    pub args: Vec<String>,
}

struct State {
    /// None while a failed resume is being respawned (or once closed).
    stdin: Option<Box<dyn Write + Send>>,
    /// Lines written while the process is being respawned: they go to the
    /// fresh process right after its first line.
    backlog: Vec<String>,
    /// The request the current turn's output goes to.
    target: Option<String>,
    /// A turn is running.
    busy: bool,
    /// Messages written but not yet echoed back as consumed.
    pending: u32,
    /// The CLI echoes consumed messages (so `pending` can be trusted).
    echo_seen: bool,
    /// The first turn after a `--resume` spawn: retried fresh if it dies cold.
    resuming: bool,
    produced: bool,
    retry_line: Option<String>,
    swallowed: Option<String>,
    session_id: Option<String>,
    acc: String,
    last_active: Instant,
    adopted: u64,
    closed: bool,
    /// The user stopped it: the process is being ended. It takes no more
    /// messages, and its end is a stop, not a failure.
    stopped: bool,
    /// Background tasks running in the process (they outlive turns).
    tasks: Vec<BgTask>,
    /// A task notification arrived since the last `result`.
    noted: bool,
    /// The running turn is one the CLI began on its own (adopted).
    target_adopted: bool,
    /// A request whose message arrived during an adopted turn: it takes over
    /// once the CLI takes the message in (its echo, or the adopted turn's
    /// end), so the background report and the answer stay apart.
    waiting: Option<String>,
}

pub struct Session {
    pub key: String,
    pub spec: Spec,
    /// The CLI process (0 until spawned).
    pid: std::sync::atomic::AtomicU32,
    st: Mutex<State>,
    parser: Mutex<ClaudeParser>,
    emit: Emitter,
    history: HistorySink,
}

pub enum EofAction {
    /// Respawn fresh (no --resume) and write this first line.
    Retry(String),
    Closed,
}

impl Session {
    /// A session whose process was just spawned; `first_line` is written now.
    /// `retry_line` is set when the spawn resumes a CLI session: if the process
    /// dies before producing anything, it is respawned fresh with that line.
    #[allow(clippy::too_many_arguments)]
    pub fn start(
        key: &str,
        spec: Spec,
        stdin: Box<dyn Write + Send>,
        request_id: &str,
        first_line: &str,
        retry_line: Option<String>,
        emit: Emitter,
        history: HistorySink,
    ) -> Result<Arc<Session>, String> {
        let sess = Arc::new(Session {
            key: key.to_string(),
            spec,
            pid: std::sync::atomic::AtomicU32::new(0),
            st: Mutex::new(State {
                stdin: Some(stdin),
                backlog: Vec::new(),
                target: Some(request_id.to_string()),
                busy: true,
                pending: 0,
                echo_seen: false,
                resuming: retry_line.is_some(),
                produced: false,
                retry_line,
                swallowed: None,
                session_id: None,
                acc: String::new(),
                last_active: Instant::now(),
                adopted: 0,
                closed: false,
                stopped: false,
                tasks: Vec::new(),
                noted: false,
                target_adopted: false,
                waiting: None,
            }),
            parser: Mutex::new(ClaudeParser::default()),
            emit,
            history,
        });
        {
            let mut st = sess.lock();
            if !Self::write(&mut st, first_line) {
                return Err("could not start the claude turn".into());
            }
        }
        Ok(sess)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.st.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn write(st: &mut State, line: &str) -> bool {
        if st.closed || st.stopped {
            return false;
        }
        let Some(w) = st.stdin.as_mut() else {
            // Respawning after a failed resume: hold it for the fresh process.
            st.backlog.push(line.to_string());
            st.pending += 1;
            return true;
        };
        if w.write_all(line.as_bytes()).and_then(|_| w.flush()).is_err() {
            st.stdin = None;
            st.closed = true;
            return false;
        }
        st.pending += 1;
        st.last_active = Instant::now();
        true
    }

    /// The CLI's process id (0 before it is known).
    pub fn pid(&self) -> u32 {
        self.pid.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn set_pid(&self, pid: u32) {
        self.pid.store(pid, std::sync::atomic::Ordering::Relaxed);
    }

    /// The CLI session this process runs, once it said.
    pub fn session_id(&self) -> Option<String> {
        self.lock().session_id.clone()
    }

    /// The process is running, or being respawned after a failed resume.
    pub fn is_open(&self) -> bool {
        let st = self.lock();
        !st.closed && !st.stopped
    }

    /// The user stopped the thread: true when this process should be ended.
    /// With `ids` (the replies that were running when they pressed Stop), only
    /// when the running turn is one of them: a late stop leaves the next turn
    /// alone. From here on a new message starts a new process.
    pub fn stop(&self, ids: Option<&[String]>) -> bool {
        let mut st = self.lock();
        let mine = |r: &Option<String>| r.as_ref().is_some_and(|r| ids.is_none_or(|ids| ids.contains(r)));
        if st.closed || (ids.is_some() && !(mine(&st.target) || mine(&st.waiting))) {
            return false;
        }
        st.stopped = true;
        // It ends on screen now, not when the process has wound down: that
        // takes it a moment, and what it still says meanwhile is not shown.
        self.drop_tasks(&mut st);
        self.end_stopped(&mut st);
        true
    }

    /// Keep what the stopped turn said, and tell whoever waits that it ended.
    fn end_stopped(&self, st: &mut State) {
        if !st.busy {
            return;
        }
        let acc = std::mem::take(&mut st.acc);
        if !acc.is_empty() {
            (self.history)(&acc);
        }
        if let Some(w) = st.waiting.take() {
            (self.emit)(&w, Out::Stopped);
        }
        self.send(st, Out::Stopped);
        st.busy = false;
        st.target = None;
    }

    pub fn is_busy(&self) -> bool {
        self.lock().busy
    }

    /// Background tasks (background Bash, sub-agents, Monitor) are running.
    pub fn has_background(&self) -> bool {
        !self.lock().tasks.is_empty()
    }

    /// The background tasks running now.
    pub fn tasks(&self) -> Vec<BgTask> {
        self.lock().tasks.clone()
    }

    /// Tell the UI the task list is now empty (the process is gone, so its
    /// tasks are too). Only when it showed some.
    fn drop_tasks(&self, st: &mut State) {
        if !st.tasks.is_empty() {
            st.tasks.clear();
            (self.emit)(&bg_request_id(&self.key), Out::Tasks(Vec::new()));
        }
    }

    /// How long the session has been idle, or None while a turn or a
    /// background task runs (closing it would kill that task).
    pub fn idle_for(&self) -> Option<Duration> {
        let st = self.lock();
        (!st.busy && st.tasks.is_empty()).then(|| st.last_active.elapsed())
    }

    /// Hand a new request's message to the live process. Mid-turn it joins the
    /// running turn: the request that was waiting on it is told the turn moved
    /// on ("done"; what it already showed stays), and the rest goes to the new
    /// request. Between turns it starts the next turn. False = the process is
    /// gone; the caller starts a new one.
    pub fn deliver(&self, request_id: &str, line: &str) -> bool {
        let mut st = self.lock();
        if !Self::write(&mut st, line) {
            return false;
        }
        if st.busy && st.target_adopted {
            // A background report is streaming: let it finish in its own
            // reply; this request takes over when its message is taken in.
            if let Some(old) = st.waiting.replace(request_id.to_string()).filter(|o| o != request_id) {
                (self.emit)(&old, Out::HandedOver);
            }
        } else if st.busy {
            if let Some(old) = st.target.take().filter(|o| o != request_id) {
                (self.emit)(&old, Out::HandedOver);
            }
            st.target = Some(request_id.to_string());
        } else {
            st.busy = true;
            st.acc.clear();
            st.target = Some(request_id.to_string());
            st.target_adopted = false;
        }
        if let Some(sid) = st.session_id.clone() {
            (self.emit)(request_id, Out::Session(sid));
        }
        true
    }

    /// A follow-up for the RUNNING turn. False when no turn is running (the
    /// caller then sends it as a new turn, which reuses this process).
    pub fn steer(&self, line: &str) -> bool {
        let mut st = self.lock();
        if !st.busy || st.closed {
            return false;
        }
        Self::write(&mut st, line)
    }

    /// Output began with no turn running: open one for it.
    fn adopt(&self, st: &mut State) {
        // A closed session (thread cleared) is not shown again.
        if (st.busy && st.target.is_some()) || st.closed {
            return;
        }
        st.adopted += 1;
        let rid = format!("live:{}:{}", self.key, st.adopted);
        st.busy = true;
        st.acc.clear();
        st.target = Some(rid.clone());
        st.target_adopted = true;
        (self.emit)(&rid, Out::Adopt);
        if let Some(sid) = st.session_id.clone() {
            (self.emit)(&rid, Out::Session(sid));
        }
    }

    /// The adopted turn ends here; the request that waited on it takes over.
    fn take_over(&self, st: &mut State) -> bool {
        let Some(next) = st.waiting.take() else { return false };
        let acc = std::mem::take(&mut st.acc);
        if !acc.is_empty() {
            (self.history)(&acc);
        }
        self.send(st, Out::Done);
        st.target = Some(next);
        st.target_adopted = false;
        st.busy = true;
        true
    }

    fn send(&self, st: &State, out: Out) {
        if let Some(t) = st.target.as_deref() {
            (self.emit)(t, out);
        }
    }

    /// One line of the process's stdout.
    pub fn on_line(&self, line: &str) {
        let evs = self.parser.lock().unwrap_or_else(|e| e.into_inner()).parse(line);
        if evs.is_empty() {
            return;
        }
        let mut st = self.lock();
        if st.stopped {
            return;
        }
        st.last_active = Instant::now();
        for ev in evs {
            match ev {
                ClaudeEv::Init(sid) => {
                    st.session_id = Some(sid.clone());
                    self.send(&st, Out::Session(sid));
                }
                ClaudeEv::Background(list) => {
                    // A task keeps the start time it was first seen with.
                    let list: Vec<BgTask> = list
                        .into_iter()
                        .map(|mut t| {
                            if t.started_ms == 0 {
                                t.started_ms = st.tasks.iter().find(|o| o.id == t.id).map_or_else(now_ms, |o| o.started_ms);
                            }
                            t
                        })
                        .collect();
                    if list != st.tasks && !st.closed {
                        (self.emit)(&bg_request_id(&self.key), Out::Tasks(list.clone()));
                    }
                    st.tasks = list;
                }
                ClaudeEv::TaskNote(mut end) => {
                    st.noted = true;
                    if !st.closed {
                        if let Some(t) = st.tasks.iter().find(|t| t.id == end.id) {
                            end.description = t.description.clone();
                            if end.duration_ms.is_none() && t.started_ms > 0 {
                                end.duration_ms = Some(now_ms() - t.started_ms);
                            }
                        }
                        (self.emit)(&bg_request_id(&self.key), Out::TaskEnded(end));
                    }
                    // Between turns the CLI now runs a turn about it: open its
                    // reply at once, so a message sent meanwhile hands over
                    // from it instead of merging into it.
                    if !st.busy {
                        self.adopt(&mut st);
                    }
                }
                ClaudeEv::Echo => {
                    st.echo_seen = true;
                    st.pending = st.pending.saturating_sub(1);
                    self.take_over(&mut st);
                    // A message taken in after the last turn ended starts a
                    // new turn nobody is listening to yet.
                    if !st.busy {
                        self.adopt(&mut st);
                    }
                }
                ClaudeEv::Delta(t) => {
                    self.adopt(&mut st);
                    st.produced = true;
                    st.acc.push_str(&t);
                    self.send(&st, Out::Delta(t));
                }
                ClaudeEv::Reasoning(t) => {
                    self.adopt(&mut st);
                    st.produced = true;
                    self.send(&st, Out::Reasoning(t));
                }
                ClaudeEv::ToolStart { id, name } => {
                    self.adopt(&mut st);
                    st.produced = true;
                    self.send(&st, Out::Tool { id, name: Some(name), input: None });
                }
                ClaudeEv::ToolInput { id, name, input } => {
                    self.adopt(&mut st);
                    st.produced = true;
                    self.send(&st, Out::Tool { id, name: Some(name), input });
                }
                ClaudeEv::ToolResult { id, output, failed } => {
                    self.adopt(&mut st);
                    st.produced = true;
                    self.send(&st, Out::ToolResult { id, output, failed });
                }
                ClaudeEv::Result { is_error, text, session_id } => {
                    if let Some(sid) = session_id {
                        st.session_id = Some(sid);
                    }
                    // The resumed session could not be continued: hold the
                    // error, end the process, and let on_eof retry it fresh.
                    if is_error && st.resuming && !st.produced && st.retry_line.is_some() {
                        st.swallowed = Some(text);
                        st.stdin = None;
                        continue;
                    }
                    let noted = std::mem::take(&mut st.noted);
                    // A resumed process found a background task of the
                    // previous process dead and ran a turn about it BEFORE
                    // reading our message: not the answer, keep waiting.
                    if noted && !st.echo_seen && st.pending > 0 {
                        continue;
                    }
                    st.resuming = false;
                    st.produced = true;
                    // The adopted turn ended before the waiting message was
                    // echoed: its answer is the next turn.
                    if self.take_over(&mut st) {
                        continue;
                    }
                    // Messages written but not taken in yet: the CLI runs
                    // another turn for them right away. Keep the turn open so
                    // its answer reaches the same request.
                    if st.echo_seen && st.pending > 0 {
                        continue;
                    }
                    let acc = std::mem::take(&mut st.acc);
                    if st.target.is_some() || !acc.is_empty() {
                        (self.history)(&acc);
                    }
                    self.send(&st, if is_error { Out::Error(text) } else { Out::Done });
                    st.busy = false;
                    st.target = None;
                }
            }
        }
    }

    /// The process's stdout closed (it exited).
    pub fn on_eof(&self) -> EofAction {
        let mut st = self.lock();
        st.stdin = None;
        if st.resuming && !st.produced && !st.stopped {
            if let Some(line) = st.retry_line.take() {
                return EofAction::Retry(line);
            }
        }
        st.closed = true;
        self.drop_tasks(&mut st);
        if st.busy {
            let acc = std::mem::take(&mut st.acc);
            (self.history)(&acc);
            let swallowed = st.swallowed.take();
            let end = Out::Error(swallowed.unwrap_or_else(|| "the claude agent exited before completing".into()));
            if let Some(w) = st.waiting.take() {
                (self.emit)(&w, end.clone());
            }
            self.send(&st, end);
            st.busy = false;
            st.target = None;
        }
        EofAction::Closed
    }

    /// After a Retry: the fresh process's stdin, and its first line.
    pub fn restart(&self, stdin: Box<dyn Write + Send>, first_line: &str) -> bool {
        let mut st = self.lock();
        if st.closed {
            return false;
        }
        st.stdin = Some(stdin);
        st.resuming = false;
        st.pending = 0;
        *self.parser.lock().unwrap_or_else(|e| e.into_inner()) = ClaudeParser::default();
        let backlog = std::mem::take(&mut st.backlog);
        Self::write(&mut st, first_line) && backlog.iter().all(|l| Self::write(&mut st, l))
    }

    /// Report a failure on the running turn and mark the session closed.
    pub fn fail(&self, msg: &str) {
        let mut st = self.lock();
        st.closed = true;
        st.stdin = None;
        st.backlog.clear();
        self.drop_tasks(&mut st);
        if let Some(w) = st.waiting.take() {
            (self.emit)(&w, Out::Error(msg.to_string()));
        }
        if st.busy {
            self.send(&st, Out::Error(msg.to_string()));
            st.busy = false;
            st.target = None;
        }
    }

    /// End the session: closing stdin lets the CLI exit on its own.
    pub fn close(&self) {
        let mut st = self.lock();
        st.stdin = None;
        // Its output is no longer shown (the thread was cleared or replaced),
        // so neither are its tasks.
        self.drop_tasks(&mut st);
        st.closed = true;
    }
}

// ---------------- the registry: one live process per chat thread ----------------

fn registry() -> &'static Mutex<HashMap<String, Arc<Session>>> {
    static R: OnceLock<Mutex<HashMap<String, Arc<Session>>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(HashMap::new()))
}

fn reg() -> std::sync::MutexGuard<'static, HashMap<String, Arc<Session>>> {
    registry().lock().unwrap_or_else(|e| e.into_inner())
}

/// The live session for a thread, if its process is still running.
pub fn get(key: &str) -> Option<Arc<Session>> {
    let mut r = reg();
    match r.get(key) {
        Some(s) if s.is_open() => Some(s.clone()),
        Some(_) => {
            r.remove(key);
            None
        }
        None => None,
    }
}

/// The open session running CLI session `sid`, under any key.
fn by_session(r: &HashMap<String, Arc<Session>>, sid: &str) -> Option<Arc<Session>> {
    r.values().find(|s| s.is_open() && s.session_id().as_deref() == Some(sid)).cloned()
}

/// Is a turn running in the thread's live process.
pub fn busy(key: &str) -> bool {
    get(key).is_some_and(|s| s.is_busy())
}

/// The background tasks running in every live session, by thread key.
/// After an Even restart this is empty: the processes (and their tasks) are gone.
pub fn running_tasks() -> Vec<(String, Vec<BgTask>)> {
    reg().iter().filter(|(_, s)| s.is_open()).map(|(k, s)| (k.clone(), s.tasks())).filter(|(_, t)| !t.is_empty()).collect()
}

/// Close a thread's live session (chat cleared).
pub fn close(key: &str) {
    if let Some(s) = reg().remove(key) {
        s.close();
    }
}

/// A follow-up for the thread's running turn. None = no live session (the
/// caller falls back to the other agents' steering); Some(false) = live but
/// between turns (the caller sends it as a new turn, which reuses it).
pub fn steer(key: &str, line: &str) -> Option<bool> {
    get(key).map(|s| s.steer(line))
}

pub enum Sent {
    /// Written to the thread's already-running process.
    Joined,
    /// A new process was started.
    Spawned,
}

/// The pieces a new process needs. `spawn(resume)` starts the CLI (with
/// `--resume` when `resume` is true and there is a session to resume).
pub struct Launch {
    pub spec: Spec,
    pub request_id: String,
    /// The message for a process that already holds the conversation.
    pub live_line: String,
    /// The first line for a new process (the live line when resuming).
    pub spawn_line: String,
    /// Set when the new process resumes a CLI session: the fresh first line
    /// it is retried with if the resume fails.
    pub retry_line: Option<String>,
    pub spawn: Box<dyn Fn(bool) -> Result<Child, String> + Send>,
    pub on_spawned: Box<dyn Fn(u32) + Send>,
    pub emit: Emitter,
    pub history: HistorySink,
    /// Held until the process exits (the run's credential).
    pub guard: Box<dyn Send>,
    /// The CLI session the spawn resumes, if any: a live process already
    /// running it takes the message instead of a second process.
    pub resume_session: Option<String>,
}

/// Send one message on a thread. Never starts a second process for a thread
/// that has one running: the message goes into it. A different model, folder
/// or permission set replaces an IDLE process; a busy one (or one running
/// background tasks) takes the message anyway (the new choice applies from the next turn), so nothing is dropped
/// and no turn in flight is killed.
pub fn send(key: &str, l: Launch) -> Result<Sent, String> {
    // Orphans of the previous Even are gone before anything resumes.
    super::procguard::wait_launch_reap();
    let mut r = reg();
    // The session already runs under another key: that process takes it.
    if !r.get(key).is_some_and(|s| s.is_open()) {
        if let Some(sid) = l.resume_session.as_deref().filter(|s| !s.is_empty()) {
            if let Some(s) = by_session(&r, sid) {
                if s.deliver(&l.request_id, &l.live_line) {
                    return Ok(Sent::Joined);
                }
            }
        }
    }
    if let Some(s) = r.get(key).cloned() {
        // Busy, or holding background tasks: replacing it would kill that
        // work and put a second `--resume` beside it.
        if s.is_open() && (s.spec == l.spec || s.is_busy() || s.has_background()) {
            if s.deliver(&l.request_id, &l.live_line) {
                return Ok(Sent::Joined);
            }
        }
        r.remove(key);
        s.close();
    }
    let resume = l.retry_line.is_some();
    if resume {
        if let Some(sid) = l.resume_session.as_deref() {
            let own: Vec<u32> = r.values().filter(|s| s.is_open()).map(|s| s.pid()).filter(|p| *p != 0).collect();
            super::procguard::clear_session(sid, &own)?;
        }
    }
    let mut child = (l.spawn)(resume)?;
    let stdin = child.stdin.take().ok_or("no stdin for claude")?;
    let sess = match Session::start(key, l.spec, Box::new(stdin), &l.request_id, &l.spawn_line, l.retry_line, l.emit, l.history) {
        Ok(s) => s,
        Err(e) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(e);
        }
    };
    sess.set_pid(child.id());
    (l.on_spawned)(child.id());
    r.insert(key.to_string(), sess.clone());
    drop(r);
    ensure_reaper();
    let (spawn, on_spawned, guard) = (l.spawn, l.on_spawned, l.guard);
    std::thread::spawn(move || {
        let _guard = guard;
        read_until_closed(&sess, child, &*spawn, &*on_spawned);
        let mut r = reg();
        if r.get(&sess.key).is_some_and(|s| Arc::ptr_eq(s, &sess)) {
            r.remove(&sess.key);
        }
    });
    Ok(Sent::Spawned)
}

fn read_until_closed(sess: &Arc<Session>, mut child: Child, spawn: &dyn Fn(bool) -> Result<Child, String>, on_spawned: &dyn Fn(u32)) {
    loop {
        if let Some(out) = child.stdout.take() {
            for line in BufReader::new(out).lines() {
                match line {
                    Ok(l) => sess.on_line(&l),
                    Err(_) => break,
                }
            }
        }
        let _ = child.wait();
        match sess.on_eof() {
            EofAction::Closed => return,
            EofAction::Retry(first) => match spawn(false) {
                Ok(mut c) => {
                    let Some(stdin) = c.stdin.take() else {
                        let _ = c.kill();
                        sess.fail("no stdin for claude");
                        return;
                    };
                    sess.set_pid(c.id());
                    on_spawned(c.id());
                    if !sess.restart(Box::new(stdin), &first) {
                        let _ = c.kill();
                        let _ = c.wait();
                        sess.fail("could not start the claude turn");
                        return;
                    }
                    child = c;
                }
                Err(e) => {
                    sess.fail(&e);
                    return;
                }
            },
        }
    }
}

/// Closes sessions idle past IDLE_TTL, and the longest-idle ones past MAX_IDLE.
fn ensure_reaper() {
    static STARTED: OnceLock<()> = OnceLock::new();
    STARTED.get_or_init(|| {
        std::thread::spawn(|| loop {
            std::thread::sleep(Duration::from_secs(30));
            reap(&mut reg(), IDLE_TTL, MAX_IDLE);
        });
    });
}

fn reap(r: &mut HashMap<String, Arc<Session>>, ttl: Duration, max_idle: usize) {
    let mut idle: Vec<(String, Duration)> = r
        .iter()
        .filter_map(|(k, s)| s.idle_for().map(|d| (k.clone(), d)))
        .collect();
    idle.sort_by(|a, b| b.1.cmp(&a.1));
    let over = idle.len().saturating_sub(max_idle);
    for (i, (k, d)) in idle.iter().enumerate() {
        if i < over || *d >= ttl {
            if let Some(s) = r.remove(k) {
                s.close();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Default)]
    struct Pipe(Arc<Mutex<Vec<u8>>>);
    impl Write for Pipe {
        fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(b);
            Ok(b.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    impl Pipe {
        fn lines(&self) -> Vec<String> {
            String::from_utf8(self.0.lock().unwrap().clone()).unwrap().lines().map(String::from).collect()
        }
    }

    struct Broken;
    impl Write for Broken {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(std::io::Error::new(std::io::ErrorKind::BrokenPipe, "gone"))
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    type Log = Arc<Mutex<Vec<(String, Out)>>>;

    fn session(retry: Option<&str>) -> (Arc<Session>, Pipe, Log, Arc<Mutex<Vec<String>>>) {
        let pipe = Pipe::default();
        let log: Log = Arc::default();
        let hist: Arc<Mutex<Vec<String>>> = Arc::default();
        let (l2, h2) = (log.clone(), hist.clone());
        let s = Session::start(
            "ea|",
            Spec::default(),
            Box::new(pipe.clone()),
            "r1",
            &user_line("hello", &[]),
            retry.map(String::from),
            Arc::new(move |rid: &str, o: Out| l2.lock().unwrap().push((rid.to_string(), o))),
            Arc::new(move |t: &str| h2.lock().unwrap().push(t.to_string())),
        )
        .unwrap();
        (s, pipe, log, hist)
    }

    const INIT: &str = r#"{"type":"system","subtype":"init","session_id":"S1"}"#;
    const ECHO: &str = r#"{"type":"user","isReplay":true,"message":{"role":"user","content":[{"type":"text","text":"x"}]}}"#;
    const OK: &str = r#"{"type":"result","is_error":false,"result":"ok","session_id":"S1"}"#;
    fn delta(t: &str) -> String {
        format!(r#"{{"type":"stream_event","event":{{"type":"content_block_delta","index":0,"delta":{{"type":"text_delta","text":"{t}"}}}}}}"#)
    }
    fn events(log: &Log) -> Vec<(String, Out)> {
        log.lock().unwrap().clone()
    }

    #[test]
    fn a_turn_streams_to_its_request_and_the_process_stays_up() {
        let (s, pipe, log, hist) = session(None);
        for l in [INIT, ECHO, &delta("Hi"), OK] {
            s.on_line(l);
        }
        assert_eq!(
            events(&log),
            vec![
                ("r1".into(), Out::Session("S1".into())),
                ("r1".into(), Out::Delta("Hi".into())),
                ("r1".into(), Out::Done),
            ]
        );
        assert_eq!(*hist.lock().unwrap(), vec!["Hi".to_string()]);
        // The process is NOT ended by the turn finishing.
        assert!(s.is_open());
        assert!(!s.is_busy());
        assert_eq!(pipe.lines().len(), 1);
    }

    #[test]
    fn a_stop_is_not_a_crash_and_a_late_stop_spares_the_next_turn() {
        let (s, _pipe, log, _) = session(None);
        for l in [INIT, ECHO, &delta("one"), OK] {
            s.on_line(l);
        }
        assert!(s.deliver("r2", &user_line("again", &[])));
        // The user pressed Stop on r1, which had just ended: r2 goes on.
        assert!(!s.stop(Some(&["r1".to_string()])));
        assert!(s.is_open() && s.is_busy());
        // A stop of the running reply ends it, and says so.
        assert!(s.stop(Some(&["r2".to_string()])));
        assert!(!s.deliver("r3", &user_line("new", &[])), "a new message starts a new process");
        assert!(matches!(s.on_eof(), EofAction::Closed));
        assert_eq!(events(&log).last(), Some(&("r2".into(), Out::Stopped)));
        // A process that dies by itself is still an error.
        let (s, _pipe, log, _) = session(None);
        s.on_line(INIT);
        s.on_eof();
        assert!(matches!(events(&log).last(), Some((_, Out::Error(_)))));
    }

    #[test]
    fn a_stopped_resume_is_not_run_again() {
        let (s, _pipe, _, _) = session(Some("fresh"));
        assert!(s.stop(None));
        assert!(matches!(s.on_eof(), EofAction::Closed));
    }

    #[test]
    fn a_stop_ends_the_reply_at_once_and_shows_nothing_after_it() {
        let (s, _pipe, log, _) = session(None);
        for l in [INIT, ECHO, &delta("part")] {
            s.on_line(l);
        }
        assert!(s.stop(Some(&["r1".to_string()])));
        assert_eq!(events(&log).last(), Some(&("r1".into(), Out::Stopped)), "before the process is gone");
        let so_far = events(&log).len();
        s.on_line(&delta(" and more"));
        s.on_line(OK);
        assert!(matches!(s.on_eof(), EofAction::Closed));
        assert_eq!(events(&log).len(), so_far, "what it says as it goes down is not shown, and it ends once");
        assert!(!s.deliver("r2", &user_line("next", &[])), "the next message starts a new process");
    }

    #[test]
    fn the_next_message_reuses_the_live_process() {
        let (s, pipe, log, _) = session(None);
        for l in [INIT, ECHO, &delta("one"), OK] {
            s.on_line(l);
        }
        assert!(s.deliver("r2", &user_line("again", &[])));
        assert_eq!(pipe.lines().len(), 2, "written to the same stdin, nothing respawned");
        for l in [INIT, ECHO, &delta("two"), OK] {
            s.on_line(l);
        }
        let ev = events(&log);
        assert!(ev.contains(&("r2".into(), Out::Delta("two".into()))));
        assert_eq!(ev.last(), Some(&("r2".into(), Out::Done)));
    }

    #[test]
    fn a_message_mid_turn_joins_it_and_the_old_request_hands_over() {
        let (s, _pipe, log, _) = session(None);
        for l in [INIT, ECHO, &delta("part")] {
            s.on_line(l);
        }
        assert!(s.deliver("r2", &user_line("also this", &[])));
        for l in [ECHO, &delta(" more"), OK] {
            s.on_line(l);
        }
        let ev = events(&log);
        assert!(ev.contains(&("r1".into(), Out::HandedOver)), "{ev:?}");
        assert!(ev.contains(&("r2".into(), Out::Session("S1".into()))));
        assert!(ev.contains(&("r2".into(), Out::Delta(" more".into()))));
        assert_eq!(ev.last(), Some(&("r2".into(), Out::Done)));
    }

    #[test]
    fn a_follow_up_taken_after_the_result_keeps_the_turn_open() {
        // The steer reached stdin while the CLI was finishing: its `result`
        // comes BEFORE the follow-up is echoed, and the CLI then runs another
        // turn for it. That answer must reach the request, not be dropped.
        let (s, _pipe, log, _) = session(None);
        for l in [INIT, ECHO, &delta("a")] {
            s.on_line(l);
        }
        assert!(s.steer(&user_line("wait, also b", &[])));
        s.on_line(OK);
        assert!(s.is_busy(), "turn stays open for the pending follow-up");
        assert!(!events(&log).iter().any(|(_, o)| *o == Out::Done));
        for l in [INIT, ECHO, &delta("b"), OK] {
            s.on_line(l);
        }
        let ev = events(&log);
        assert!(ev.contains(&("r1".into(), Out::Delta("b".into()))));
        assert_eq!(ev.last(), Some(&("r1".into(), Out::Done)));
    }

    #[test]
    fn output_with_no_turn_running_is_adopted_not_dropped() {
        let (s, _pipe, log, hist) = session(None);
        for l in [INIT, ECHO, &delta("a"), OK] {
            s.on_line(l);
        }
        // A background task finished and the CLI reports on its own.
        s.on_line(&delta("bg done"));
        s.on_line(OK);
        let ev = events(&log);
        let rid = "live:ea|:1".to_string();
        assert!(ev.contains(&(rid.clone(), Out::Adopt)));
        assert!(ev.contains(&(rid.clone(), Out::Delta("bg done".into()))));
        assert_eq!(ev.last(), Some(&(rid, Out::Done)));
        assert_eq!(hist.lock().unwrap().last().map(String::as_str), Some("bg done"));
    }

    #[test]
    fn steering_needs_a_running_turn() {
        let (s, _pipe, _log, _) = session(None);
        for l in [INIT, ECHO, OK] {
            s.on_line(l);
        }
        assert!(!s.steer(&user_line("late", &[])));
    }

    #[test]
    fn a_dead_process_reports_the_error_and_refuses_delivery() {
        let (s, _pipe, log, _) = session(None);
        s.on_line(INIT);
        assert!(matches!(s.on_eof(), EofAction::Closed));
        assert_eq!(
            events(&log).last(),
            Some(&("r1".into(), Out::Error("the claude agent exited before completing".into())))
        );
        assert!(!s.deliver("r2", &user_line("x", &[])));
    }

    #[test]
    fn a_failed_resume_is_retried_fresh_without_showing_the_error() {
        let (s, pipe, log, _) = session(Some("FRESH\n"));
        s.on_line(r#"{"type":"result","is_error":true,"result":"No conversation found"}"#);
        assert!(events(&log).is_empty(), "the resume error is held back");
        match s.on_eof() {
            EofAction::Retry(l) => assert_eq!(l, "FRESH\n"),
            EofAction::Closed => panic!("should retry"),
        }
        let fresh = Pipe::default();
        assert!(s.restart(Box::new(fresh.clone()), "FRESH\n"));
        assert_eq!(fresh.lines(), vec!["FRESH"]);
        for l in [INIT, ECHO, &delta("ok"), OK] {
            s.on_line(l);
        }
        assert_eq!(events(&log).last(), Some(&("r1".into(), Out::Done)));
        let _ = pipe;
    }

    #[test]
    fn a_message_sent_while_a_failed_resume_respawns_waits_for_the_new_process() {
        let (s, _pipe, log, _) = session(Some("FRESH\n"));
        s.on_line(r#"{"type":"result","is_error":true,"result":"No conversation found"}"#);
        // Still the thread's session: a second message must not start another process.
        assert!(s.is_open());
        assert!(s.deliver("r2", "LATER\n"));
        assert!(matches!(s.on_eof(), EofAction::Retry(_)));
        let fresh = Pipe::default();
        assert!(s.restart(Box::new(fresh.clone()), "FRESH\n"));
        assert_eq!(fresh.lines(), vec!["FRESH", "LATER"]);
        for l in [INIT, ECHO, ECHO, &delta("both"), OK] {
            s.on_line(l);
        }
        let ev = events(&log);
        assert!(ev.contains(&("r1".into(), Out::HandedOver)), "{ev:?}");
        assert_eq!(ev.last(), Some(&("r2".into(), Out::Done)));
    }

    #[test]
    fn a_broken_pipe_is_not_a_delivery() {
        let s = Session::start("k", Spec::default(), Box::new(Broken), "r1", "x\n", None, Arc::new(|_: &str, _| {}), Arc::new(|_: &str| {}));
        assert!(s.is_err());
    }

    #[test]
    fn without_echo_support_the_result_still_ends_the_turn() {
        // An older CLI that never echoes: pending is not trusted.
        let (s, _pipe, log, _) = session(None);
        for l in [INIT, &delta("a")] {
            s.on_line(l);
        }
        assert!(s.steer(&user_line("b", &[])));
        s.on_line(OK);
        assert_eq!(events(&log).last(), Some(&("r1".into(), Out::Done)));
    }

    #[test]
    fn parser_reads_tools_and_results() {
        let mut p = ClaudeParser::default();
        assert_eq!(
            p.parse(r#"{"type":"stream_event","event":{"type":"content_block_start","index":1,"content_block":{"type":"tool_use","id":"t1","name":"Read"}}}"#),
            vec![ClaudeEv::ToolStart { id: "t1".into(), name: "Read".into() }]
        );
        p.parse(r#"{"type":"stream_event","event":{"type":"content_block_delta","index":1,"delta":{"type":"input_json_delta","partial_json":"{\"a\":1}"}}}"#);
        assert_eq!(
            p.parse(r#"{"type":"stream_event","event":{"type":"content_block_stop","index":1}}"#),
            vec![ClaudeEv::ToolInput { id: "t1".into(), name: "Read".into(), input: Some("{\"a\":1}".into()) }]
        );
        assert_eq!(
            p.parse(r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":[{"type":"text","text":"out"}]}]}}"#),
            vec![ClaudeEv::ToolResult { id: "t1".into(), output: "out".into(), failed: false }]
        );
        assert_eq!(
            p.parse(r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t2","is_error":true,"content":"Exit code 1"}]}}"#),
            vec![ClaudeEv::ToolResult { id: "t2".into(), output: "Exit code 1".into(), failed: true }]
        );
        assert_eq!(p.parse(ECHO), vec![ClaudeEv::Echo]);
    }

    #[test]
    fn attachments_send_images_inline_and_list_every_path() {
        let dir = std::env::temp_dir().join(format!("even-attach-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let img = dir.join("shot.PNG");
        let doc = dir.join("notes.txt");
        std::fs::write(&img, [0x89, b'P', b'N', b'G']).unwrap();
        std::fs::write(&doc, "hi").unwrap();
        let paths = vec![
            img.to_string_lossy().into_owned(),
            doc.to_string_lossy().into_owned(),
            dir.join("missing.txt").to_string_lossy().into_owned(),
        ];
        let a = Attachments::load(&paths);
        assert_eq!(a.paths.len(), 2, "missing files are skipped");
        assert_eq!(a.images.len(), 1);
        assert_eq!(a.images[0]["source"]["media_type"], "image/png");
        let text = a.annotate("look");
        assert!(text.starts_with("look\n\n[Attached files]\n- "));
        assert!(text.contains("notes.txt"));
        let line: serde_json::Value = serde_json::from_str(user_line(&text, &a.images).trim()).unwrap();
        let content = line["message"]["content"].as_array().unwrap();
        assert_eq!(content[0]["type"], "text");
        assert_eq!(content[1]["type"], "image");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A stand-in CLI: answers every stdin line with one full turn.
    #[cfg(unix)]
    /// `sid`: its own per test, because sessions are found by id across the
    /// registry every test shares.
    fn fake_claude(sid: &str) -> Result<Child, String> {
        let script = r#"while IFS= read -r l; do
echo '{"type":"system","subtype":"init","session_id":"SID"}'
echo '{"type":"user","isReplay":true}'
echo '{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"ok"}}}'
echo '{"type":"result","is_error":false,"result":"ok","session_id":"SID"}'
done"#;
        std::process::Command::new("/bin/sh")
            .args(["-c", &script.replace("SID", sid)])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())
    }

    #[cfg(unix)]
    #[test]
    fn a_thread_never_gets_a_second_process() {
        let spawns = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let log: Log = Arc::default();
        let launch = |rid: &str| {
            let (sp, l2) = (spawns.clone(), log.clone());
            Launch {
                spec: Spec::default(),
                request_id: rid.to_string(),
                live_line: user_line("m", &[]),
                spawn_line: user_line("m", &[]),
                retry_line: None,
                spawn: Box::new(move |_| {
                    sp.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    fake_claude("one-process")
                }),
                on_spawned: Box::new(|_| {}),
                emit: Arc::new(move |rid: &str, o: Out| l2.lock().unwrap().push((rid.to_string(), o))),
                history: Arc::new(|_: &str| {}),
                guard: Box::new(()),
                resume_session: None,
            }
        };
        let done = |rid: &str| {
            let deadline = Instant::now() + Duration::from_secs(10);
            while Instant::now() < deadline {
                if events(&log).contains(&(rid.to_string(), Out::Done)) {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            false
        };
        let key = "e2e|";
        assert!(matches!(send(key, launch("r1")), Ok(Sent::Spawned)));
        // Sent while the first turn may still be running, then after it ended.
        assert!(matches!(send(key, launch("r2")), Ok(Sent::Joined)));
        assert!(done("r2"));
        assert!(matches!(send(key, launch("r3")), Ok(Sent::Joined)));
        assert!(done("r3"));
        assert_eq!(spawns.load(std::sync::atomic::Ordering::SeqCst), 1, "one process for the thread");
        // Clearing the thread ends it; the next message starts a new one.
        close(key);
        assert!(matches!(send(key, launch("r4")), Ok(Sent::Spawned)));
        assert!(done("r4"));
        close(key);
    }

    #[cfg(unix)]
    #[test]
    fn a_session_running_under_another_key_takes_the_message() {
        let spawns = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let log: Log = Arc::default();
        let launch = |rid: &str, resume: Option<&str>| {
            let (sp, l2) = (spawns.clone(), log.clone());
            Launch {
                spec: Spec::default(),
                request_id: rid.to_string(),
                live_line: user_line("m", &[]),
                spawn_line: user_line("m", &[]),
                retry_line: resume.map(|_| user_line("fresh", &[])),
                spawn: Box::new(move |_| {
                    sp.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    fake_claude("by-session")
                }),
                on_spawned: Box::new(|_| {}),
                emit: Arc::new(move |rid: &str, o: Out| l2.lock().unwrap().push((rid.to_string(), o))),
                history: Arc::new(|_: &str| {}),
                guard: Box::new(()),
                resume_session: resume.map(String::from),
            }
        };
        let done = |rid: &str| {
            let deadline = Instant::now() + Duration::from_secs(10);
            while Instant::now() < deadline {
                if events(&log).contains(&(rid.to_string(), Out::Done)) {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            false
        };
        // The fake CLI reports session "by-session".
        assert!(matches!(send("bysid-a|", launch("a1", None)), Ok(Sent::Spawned)));
        assert!(done("a1"));
        let first = get("bysid-a|").unwrap();
        assert_ne!(first.pid(), 0, "the process id is tracked");
        // Another surface resumes the same session under its own key.
        assert!(matches!(send("bysid-b|", launch("b1", Some("by-session"))), Ok(Sent::Joined)));
        assert!(done("b1"));
        assert_eq!(spawns.load(std::sync::atomic::Ordering::SeqCst), 1, "no second process for the session");
        close("bysid-a|");
    }

    /// Against the real `claude` CLI (needs it installed and signed in):
    /// `cargo test --lib live_session::tests::real_claude -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn real_claude_one_process_mid_turn_join_and_an_image() {
        let spawns = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let log: Log = Arc::default();
        let dir = std::env::temp_dir().join(format!("even-live-e2e-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let cwd = dir.to_string_lossy().into_owned();
        let launch = |rid: &str, line: String| {
            let (sp, l2, cwd) = (spawns.clone(), log.clone(), cwd.clone());
            Launch {
                spec: Spec { model: Some("haiku".into()), cwd: Some(cwd.clone()), args: vec![] },
                request_id: rid.to_string(),
                live_line: line.clone(),
                spawn_line: line,
                retry_line: None,
                spawn: Box::new(move |_| {
                    sp.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    crate::agents::spawn_claude_stream("", Some(&cwd), &[], Some("haiku"), None, &[], true)
                }),
                on_spawned: Box::new(|_| {}),
                emit: Arc::new(move |rid: &str, o: Out| {
                    eprintln!("{rid}: {o:?}");
                    l2.lock().unwrap().push((rid.to_string(), o))
                }),
                history: Arc::new(|_: &str| {}),
                guard: Box::new(()),
                resume_session: None,
            }
        };
        let ended = |rid: &str| {
            let deadline = Instant::now() + Duration::from_secs(120);
            while Instant::now() < deadline {
                if let Some((_, o)) = events(&log).iter().rev().find(|(r, o)| r == rid && matches!(o, Out::Done | Out::Error(_))) {
                    return Some(o.clone());
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            None
        };
        let text_of = |rid: &str| {
            events(&log)
                .iter()
                .filter_map(|(r, o)| match o {
                    Out::Delta(t) if r == rid => Some(t.clone()),
                    _ => None,
                })
                .collect::<String>()
        };
        let key = "real-e2e|";
        let r = send(key, launch("r1", user_line("Write the numbers from 1 to 400 as English words, one per line. Do not stop early.", &[])));
        assert!(matches!(r, Ok(Sent::Spawned)), "{:?}", r.err());
        // Wait until it is visibly mid-answer.
        let deadline = Instant::now() + Duration::from_secs(60);
        while text_of("r1").len() < 40 && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        // Mid-turn: joins the running turn, no second process.
        assert!(matches!(send(key, launch("r2", user_line("Stop counting. Reply with only the word: banana", &[]))), Ok(Sent::Joined)));
        assert_eq!(ended("r2"), Some(Out::Done));
        assert!(events(&log).contains(&("r1".into(), Out::HandedOver)), "r1 was still running, so it hands over");
        assert!(text_of("r2").to_lowercase().contains("banana"), "r2 said: {}", text_of("r2"));
        // Between turns, with an image: same process.
        let png = dir.join("red.png");
        // 1x1 red PNG.
        std::fs::write(&png, [
            0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0x00, 0x00, 0x00, 0x0d, 0x49, 0x48, 0x44, 0x52, 0x00, 0x00, 0x00, 0x01, 0x00, 0x00,
            0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90, 0x77, 0x53, 0xde, 0x00, 0x00, 0x00, 0x0c, 0x49, 0x44, 0x41, 0x54, 0x08, 0xd7, 0x63,
            0xf8, 0xcf, 0xc0, 0x00, 0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xdd, 0x8d, 0xb0, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4e, 0x44, 0xae,
            0x42, 0x60, 0x82,
        ])
        .unwrap();
        let att = Attachments::load(&[png.to_string_lossy().into_owned()]);
        assert_eq!(att.images.len(), 1);
        let line = user_line(&att.annotate("What single color is the attached image? Answer in one word."), &att.images);
        assert!(matches!(send(key, launch("r3", line)), Ok(Sent::Joined)));
        assert_eq!(ended("r3"), Some(Out::Done));
        assert!(text_of("r3").to_lowercase().contains("red"), "r3 said: {}", text_of("r3"));
        assert_eq!(spawns.load(std::sync::atomic::Ordering::SeqCst), 1, "one claude process for the thread");
        close(key);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // ---- background tasks (Bash run_in_background, background agents, Monitor) ----
    // Line shapes copied from claude 2.1.340's stream-json output.

    const BG1: &str = r#"{"type":"system","subtype":"background_tasks_changed","tasks":[{"task_id":"b1","run_id":"0mxg15ddv-b4faef2d","task_type":"local_bash","description":"Background probe: sleep 15 then echo","start_time":1796814816259}],"uuid":"5e854219","session_id":"S1"}"#;
    const BG0: &str = r#"{"type":"system","subtype":"background_tasks_changed","tasks":[]}"#;
    const NOTE_DONE: &str = r#"{"type":"system","subtype":"task_notification","task_id":"b1","run_id":"0mxg15ddv-b4faef2d","tool_use_id":"toolu_01","status":"completed","output_file":"/tmp/b1.output","summary":"Background command \"Background probe: sleep 15 then echo\" completed (exit code 0)","duration_ms":15027,"session_id":"S1"}"#;
    const NOTE_STALE: &str = r#"{"type":"system","subtype":"task_notification","task_id":"b1","status":"stopped","summary":"Background shell command didn't finish before the previous session ended"}"#;
    const EMPTY_RESULT: &str = r#"{"type":"result","is_error":false,"result":"","session_id":"S1"}"#;

    fn texts(log: &Log, rid: &str) -> String {
        events(log)
            .iter()
            .filter_map(|(r, o)| match o {
                Out::Delta(t) if r == rid => Some(t.clone()),
                _ => None,
            })
            .collect()
    }

    fn probe_task() -> BgTask {
        BgTask {
            id: "b1".into(),
            kind: "local_bash".into(),
            description: "Background probe: sleep 15 then echo".into(),
            started_ms: 1796814816259,
        }
    }

    #[test]
    fn parser_reads_background_tasks_and_notifications() {
        let mut p = ClaudeParser::default();
        assert_eq!(p.parse(BG1), vec![ClaudeEv::Background(vec![probe_task()])]);
        assert_eq!(p.parse(BG0), vec![ClaudeEv::Background(vec![])]);
        assert_eq!(
            p.parse(NOTE_DONE),
            vec![ClaudeEv::TaskNote(TaskEnd {
                id: "b1".into(),
                status: "completed".into(),
                summary: r#"Background command "Background probe: sleep 15 then echo" completed (exit code 0)"#.into(),
                description: String::new(),
                duration_ms: Some(15027),
            })]
        );
        // Older or sparser lines: missing fields get defaults, never a panic.
        assert_eq!(
            p.parse(r#"{"type":"system","subtype":"background_tasks_changed","tasks":[{"task_type":"local_agent"}]}"#),
            vec![ClaudeEv::Background(vec![BgTask { id: "task-0".into(), kind: "local_agent".into(), description: String::new(), started_ms: 0 }])]
        );
        let stale = p.parse(NOTE_STALE);
        assert!(matches!(&stale[..], [ClaudeEv::TaskNote(e)] if e.status == "stopped" && e.duration_ms.is_none()));
    }

    #[test]
    fn running_tasks_and_their_end_reach_the_thread() {
        let (s, _pipe, log, _) = session(None);
        for l in [INIT, ECHO, BG1, &delta("started"), OK] {
            s.on_line(l);
        }
        let bg = bg_request_id("ea|");
        assert!(events(&log).contains(&(bg.clone(), Out::Tasks(vec![probe_task()]))));
        assert_eq!(s.tasks(), vec![probe_task()]);
        // The same list again is not re-sent.
        s.on_line(BG1);
        assert_eq!(events(&log).iter().filter(|(r, o)| *r == bg && matches!(o, Out::Tasks(_))).count(), 1);
        // The task ends: its end (with the description from the list) comes
        // first, then the report's own reply, then the empty list.
        for l in [NOTE_DONE, BG0, INIT, &delta("report"), OK] {
            s.on_line(l);
        }
        let ev = events(&log);
        let end = ev.iter().position(|(r, o)| *r == bg && matches!(o, Out::TaskEnded(_))).expect("task end sent");
        let adopt = ev.iter().position(|(_, o)| *o == Out::Adopt).expect("report adopted");
        assert!(end < adopt, "the end line goes above the report");
        match &ev[end].1 {
            Out::TaskEnded(e) => {
                assert_eq!(e.description, "Background probe: sleep 15 then echo");
                assert_eq!(e.status, "completed");
                assert_eq!(e.duration_ms, Some(15027));
            }
            _ => unreachable!(),
        }
        assert_eq!(ev.iter().filter(|(r, o)| *r == bg && *o == Out::Tasks(vec![])).count(), 1);
        assert!(!s.has_background());
    }

    #[test]
    fn a_task_without_a_start_time_keeps_the_first_one_seen() {
        let (s, ..) = session(None);
        s.on_line(r#"{"type":"system","subtype":"background_tasks_changed","tasks":[{"task_id":"x"}]}"#);
        let first = s.tasks()[0].started_ms;
        assert!(first > 0);
        std::thread::sleep(Duration::from_millis(5));
        s.on_line(r#"{"type":"system","subtype":"background_tasks_changed","tasks":[{"task_id":"x"},{"task_id":"y"}]}"#);
        let t = s.tasks();
        assert_eq!(t[0].started_ms, first);
        assert!(t[1].started_ms >= first);
    }

    #[test]
    fn closing_or_losing_the_process_clears_the_running_tasks() {
        let bg = bg_request_id("ea|");
        let (s, _pipe, log, _) = session(None);
        for l in [INIT, ECHO, BG1, OK] {
            s.on_line(l);
        }
        s.close();
        assert_eq!(events(&log).last(), Some(&(bg.clone(), Out::Tasks(vec![]))));
        // Late output of a closed session does not bring them back.
        s.on_line(BG1);
        s.on_line(NOTE_DONE);
        assert!(!events(&log).iter().any(|(_, o)| matches!(o, Out::TaskEnded(_))));

        let (s, _pipe, log, _) = session(None);
        for l in [INIT, ECHO, BG1, OK] {
            s.on_line(l);
        }
        assert!(matches!(s.on_eof(), EofAction::Closed));
        assert_eq!(events(&log).last(), Some(&(bg, Out::Tasks(vec![]))));
    }

    #[test]
    fn a_message_while_a_background_task_runs_is_answered_and_the_session_is_kept() {
        let (s, _pipe, log, _) = session(None);
        for l in [INIT, ECHO, BG1, &delta("started"), OK] {
            s.on_line(l);
        }
        assert_eq!(events(&log).last(), Some(&("r1".into(), Out::Done)));
        assert!(s.has_background());
        assert_eq!(s.idle_for(), None, "a session holding background work is not idle");
        // Neither the cap nor the TTL closes it.
        let mut map = HashMap::from([("k".to_string(), s.clone())]);
        reap(&mut map, Duration::from_millis(0), 0);
        assert!(s.is_open());
        // The CLI takes the message at once and answers it.
        assert!(s.deliver("r2", &user_line("2+2?", &[])));
        for l in [INIT, ECHO, &delta("4"), OK] {
            s.on_line(l);
        }
        assert_eq!(texts(&log, "r2"), "4");
        assert_eq!(events(&log).last(), Some(&("r2".into(), Out::Done)));
    }

    #[test]
    fn a_finished_background_task_opens_its_own_reply_at_once() {
        let (s, _pipe, log, hist) = session(None);
        for l in [INIT, ECHO, BG1, OK] {
            s.on_line(l);
        }
        s.on_line(NOTE_DONE);
        let rid = "live:ea|:1".to_string();
        assert!(events(&log).contains(&(rid.clone(), Out::Adopt)), "opened before any text");
        for l in [BG0, INIT, &delta("the job finished"), OK] {
            s.on_line(l);
        }
        assert!(!s.has_background());
        assert_eq!(texts(&log, &rid), "the job finished");
        assert_eq!(events(&log).last(), Some(&(rid, Out::Done)));
        assert_eq!(hist.lock().unwrap().last().map(String::as_str), Some("the job finished"));
        assert!(s.idle_for().is_some());
    }

    #[test]
    fn a_message_during_the_background_report_gets_its_own_answer() {
        // Sent right as the task finished: the report has begun, our message
        // is queued behind it, and the CLI answers it in the next turn.
        let (s, _pipe, log, _) = session(None);
        for l in [INIT, ECHO, BG1, OK, NOTE_DONE, BG0, INIT, &delta("the job ")] {
            s.on_line(l);
        }
        assert!(s.deliver("r2", &user_line("pineapple?", &[])));
        for l in [&delta("finished") as &str, OK, INIT, ECHO, &delta("pineapple"), OK] {
            s.on_line(l);
        }
        let rid = "live:ea|:1";
        assert_eq!(texts(&log, rid), "the job finished", "the report stays whole in its reply");
        assert_eq!(texts(&log, "r2"), "pineapple");
        let ev = events(&log);
        assert!(ev.contains(&(rid.into(), Out::Done)));
        assert!(!ev.contains(&(rid.into(), Out::HandedOver)));
        assert_eq!(ev.last(), Some(&("r2".into(), Out::Done)));
    }

    #[test]
    fn a_message_folded_into_the_background_report_switches_at_its_echo() {
        // The CLI may also take the message in mid-report.
        let (s, _pipe, log, _) = session(None);
        for l in [INIT, ECHO, BG1, OK, NOTE_DONE, INIT] {
            s.on_line(l);
        }
        assert!(s.deliver("r2", &user_line("2+2?", &[])));
        for l in [&delta("report") as &str, ECHO, &delta("4"), OK] {
            s.on_line(l);
        }
        assert_eq!(texts(&log, "live:ea|:1"), "report");
        assert_eq!(texts(&log, "r2"), "4");
        assert_eq!(events(&log).last(), Some(&("r2".into(), Out::Done)));
    }

    #[test]
    fn a_resume_beside_a_dead_background_task_skips_the_empty_pre_turn() {
        // A resumed process finds the previous process's background task dead
        // and runs an empty turn about it BEFORE reading our message. That
        // `result` is not the answer (the old code showed nothing and dropped
        // the real answer that followed).
        let (s, _pipe, log, _) = session(Some("FRESH\n"));
        for l in [NOTE_STALE, INIT, EMPTY_RESULT] {
            s.on_line(l);
        }
        assert!(s.is_busy(), "still waiting for the answer");
        assert!(!events(&log).iter().any(|(_, o)| matches!(o, Out::Done | Out::Error(_))));
        for l in [INIT, ECHO, &delta("4"), OK] {
            s.on_line(l);
        }
        assert_eq!(texts(&log, "r1"), "4");
        assert_eq!(events(&log).iter().filter(|(_, o)| *o == Out::Done).count(), 1);
        assert_eq!(events(&log).last(), Some(&("r1".into(), Out::Done)));
    }

    #[test]
    fn a_cleared_thread_does_not_adopt_its_old_process_output() {
        let (s, _pipe, log, _) = session(None);
        for l in [INIT, ECHO, BG1, OK] {
            s.on_line(l);
        }
        s.close();
        for l in [NOTE_DONE, INIT, &delta("late"), OK] {
            s.on_line(l);
        }
        assert!(!events(&log).iter().any(|(_, o)| *o == Out::Adopt));
    }

    /// A stand-in CLI with a background task: the first message starts a
    /// "task" that reports 1.5 s later with a turn of its own; every message
    /// is answered at once with "ok", task running or not.
    #[cfg(unix)]
    fn fake_claude_with_background() -> Result<Child, String> {
        let script = r#"n=0
while IFS= read -r l; do
n=$((n+1))
echo '{"type":"system","subtype":"init","session_id":"S"}'
echo '{"type":"user","isReplay":true}'
if [ $n -eq 1 ]; then
echo '{"type":"system","subtype":"background_tasks_changed","tasks":[{"task_id":"b1","task_type":"local_bash","description":"sleep then echo","start_time":1796814816259}]}'
( sleep 1.5
echo '{"type":"system","subtype":"task_notification","task_id":"b1","status":"completed","summary":"Background command completed (exit code 0)","duration_ms":1500}'
echo '{"type":"system","subtype":"background_tasks_changed","tasks":[]}'
echo '{"type":"system","subtype":"init","session_id":"S"}'
echo '{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"report"}}}'
echo '{"type":"result","is_error":false,"result":"report","session_id":"S"}' ) &
fi
echo '{"type":"stream_event","event":{"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":"ok"}}}'
echo '{"type":"result","is_error":false,"result":"ok","session_id":"S"}'
done
wait"#;
        std::process::Command::new("/bin/sh")
            .args(["-c", script])
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| e.to_string())
    }

    #[cfg(unix)]
    #[test]
    fn background_task_messages_are_answered_and_the_report_is_adopted() {
        let spawns = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let log: Log = Arc::default();
        let launch = |rid: &str, model: Option<&str>| {
            let (sp, l2) = (spawns.clone(), log.clone());
            Launch {
                spec: Spec { model: model.map(String::from), ..Spec::default() },
                request_id: rid.to_string(),
                live_line: user_line("m", &[]),
                spawn_line: user_line("m", &[]),
                retry_line: None,
                spawn: Box::new(move |_| {
                    sp.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    fake_claude_with_background()
                }),
                on_spawned: Box::new(|_| {}),
                emit: Arc::new(move |rid: &str, o: Out| l2.lock().unwrap().push((rid.to_string(), o))),
                history: Arc::new(|_: &str| {}),
                guard: Box::new(()),
                resume_session: None,
            }
        };
        let wait_for = |rid: &str, o: Out| {
            let deadline = Instant::now() + Duration::from_secs(10);
            while Instant::now() < deadline {
                if events(&log).contains(&(rid.to_string(), o.clone())) {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
            false
        };
        let key = "e2e-bg|";
        assert!(matches!(send(key, launch("r1", None)), Ok(Sent::Spawned)));
        assert!(wait_for("r1", Out::Done));
        // While the task runs: answered in the same process, even with another
        // model picked (replacing it would kill the task).
        assert!(matches!(send(key, launch("r2", Some("other")), ), Ok(Sent::Joined)));
        assert!(wait_for("r2", Out::Done));
        assert_eq!(texts(&log, "r2"), "ok");
        // The task's report arrives as its own reply.
        let rid = format!("live:{key}:1");
        assert!(wait_for(&rid, Out::Adopt));
        assert!(wait_for(&rid, Out::Done));
        assert_eq!(texts(&log, &rid), "report");
        // The indicator saw the task start and end, and the end came with
        // its description, before the report.
        let bg = bg_request_id(key);
        let ev = events(&log);
        let started = ev.iter().position(|(r, o)| *r == bg && matches!(o, Out::Tasks(t) if t.len() == 1 && t[0].description == "sleep then echo"));
        let ended = ev.iter().position(|(r, o)| *r == bg && matches!(o, Out::TaskEnded(e) if e.description == "sleep then echo" && e.duration_ms == Some(1500)));
        let adopt = ev.iter().position(|(r, o)| *r == rid && *o == Out::Adopt);
        assert!(started.is_some() && ended.is_some() && adopt.is_some(), "{ev:?}");
        assert!(started < ended && ended < adopt);
        assert!(ev.iter().any(|(r, o)| *r == bg && *o == Out::Tasks(vec![])), "count back to 0");
        assert!(running_tasks().iter().all(|(k, _)| k != key));
        // And the thread keeps working afterwards.
        assert!(matches!(send(key, launch("r3", None)), Ok(Sent::Joined)));
        assert!(wait_for("r3", Out::Done));
        assert_eq!(spawns.load(std::sync::atomic::Ordering::SeqCst), 1, "one process for the thread");
        assert!(!events(&log).iter().any(|(_, o)| matches!(o, Out::Error(_))), "{:?}", events(&log));
        close(key);
    }

    /// Against the real `claude` CLI with a background Bash task `sleep 20` (about 50 s):
    /// `cargo test --lib live_session::tests::real_claude_background -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn real_claude_background_task_never_swallows_a_message() {
        let spawns = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let log: Log = Arc::default();
        let dir = std::env::temp_dir().join(format!("even-live-bg-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let cwd = dir.to_string_lossy().into_owned();
        let args = vec!["--allowedTools".to_string(), "Bash".to_string()];
        let launch = |rid: &str, text: &str, model: &str| {
            let (sp, l2, cwd, args) = (spawns.clone(), log.clone(), cwd.clone(), args.clone());
            let m = model.to_string();
            Launch {
                spec: Spec { model: Some(m.clone()), cwd: Some(cwd.clone()), args: args.clone() },
                request_id: rid.to_string(),
                live_line: user_line(text, &[]),
                spawn_line: user_line(text, &[]),
                retry_line: None,
                spawn: Box::new(move |_| {
                    sp.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    crate::agents::spawn_claude_stream("", Some(&cwd), &[], Some(&m), None, &args, true)
                }),
                on_spawned: Box::new(|_| {}),
                emit: Arc::new(move |rid: &str, o: Out| {
                    eprintln!("{rid}: {o:?}");
                    l2.lock().unwrap().push((rid.to_string(), o))
                }),
                history: Arc::new(|_: &str| {}),
                guard: Box::new(()),
                resume_session: None,
            }
        };
        let ended = |rid: &str, secs: u64| {
            let deadline = Instant::now() + Duration::from_secs(secs);
            while Instant::now() < deadline {
                if let Some((_, o)) = events(&log).iter().rev().find(|(r, o)| r == rid && matches!(o, Out::Done | Out::Error(_))) {
                    return Some(o.clone());
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            None
        };
        let adopted = |n: u64, secs: u64| {
            let rid = format!("live:real-bg|:{n}");
            let deadline = Instant::now() + Duration::from_secs(secs);
            while Instant::now() < deadline {
                if events(&log).contains(&(rid.clone(), Out::Adopt)) {
                    return Some(rid);
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            None
        };
        let key = "real-bg|";
        let start = "Use the Bash tool with run_in_background set to true to run exactly: sleep 20; echo done-marker . Do not wait for it. Then reply with just: started";
        assert!(matches!(send(key, launch("r1", start, "haiku")), Ok(Sent::Spawned)));
        assert_eq!(ended("r1", 90), Some(Out::Done));
        let session = get(key).expect("live");
        assert!(session.has_background(), "the CLI reported the background task");
        let bg = bg_request_id(key);
        assert!(
            events(&log).iter().any(|(r, o)| *r == bg && matches!(o, Out::Tasks(t) if t.len() == 1 && !t[0].description.is_empty() && t[0].started_ms > 0)),
            "count 1, with a description and a start time"
        );
        assert_eq!(running_tasks().iter().find(|(k, _)| k == key).map(|(_, t)| t.len()), Some(1));
        // 1. While the task sleeps: answered right away, in the same process,
        //    even with another model picked.
        let t = Instant::now();
        assert!(matches!(send(key, launch("r2", "While that runs: what is 2+2? Reply with only the number.", "sonnet")), Ok(Sent::Joined)));
        assert_eq!(ended("r2", 30), Some(Out::Done));
        assert!(t.elapsed() < Duration::from_secs(30), "answered before the task ended");
        assert!(texts(&log, "r2").contains('4'), "r2 said: {}", texts(&log, "r2"));
        // 2. Right as the task finishes: the report opens its own reply, and a
        //    message sent at that moment still gets its answer.
        let report = adopted(1, 90).expect("the background report was adopted");
        assert!(matches!(send(key, launch("r3", "Reply with only the word: pineapple", "haiku")), Ok(Sent::Joined)));
        assert_eq!(ended("r3", 90), Some(Out::Done));
        assert!(texts(&log, "r3").to_lowercase().contains("pineapple"), "r3 said: {}", texts(&log, "r3"));
        assert_eq!(ended(&report, 30), Some(Out::Done));
        assert!(!session.has_background());
        let ev = events(&log);
        assert!(ev.iter().any(|(r, o)| *r == bg && matches!(o, Out::TaskEnded(e) if e.status == "completed" && !e.description.is_empty())), "finished event");
        assert!(ev.iter().any(|(r, o)| *r == bg && *o == Out::Tasks(vec![])), "count back to 0");
        assert_eq!(spawns.load(std::sync::atomic::Ordering::SeqCst), 1, "one claude process for the thread");
        assert!(!events(&log).iter().any(|(_, o)| matches!(o, Out::Error(_))));
        close(key);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reaper_closes_the_longest_idle_over_the_cap() {
        let mut map = HashMap::new();
        let mut mk = |k: &str| {
            let (s, ..) = session(None);
            s.on_line(INIT);
            s.on_line(ECHO);
            s.on_line(OK);
            map.insert(k.to_string(), s.clone());
            s
        };
        let a = mk("a");
        std::thread::sleep(Duration::from_millis(5));
        let b = mk("b");
        let (busy, ..) = session(None); // a running turn is never reaped
        map.insert("busy".into(), busy.clone());
        reap(&mut map, Duration::from_secs(3600), 1);
        assert!(!a.is_open(), "the longest idle closed");
        assert!(b.is_open());
        assert!(busy.is_open());
        std::thread::sleep(Duration::from_millis(5));
        reap(&mut map, Duration::from_millis(1), 10);
        assert!(!b.is_open(), "idle past the TTL closed");
        assert!(busy.is_open());
    }
}
