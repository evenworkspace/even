//! What agent chats have in flight, kept on disk so a restart can pick it up.
//!
//! Quitting Even (or an update, or a crash) ends every agent process, and with
//! it the turn that was running, the messages queued behind it and the
//! background tasks (background shell commands, sub-agents) the session had
//! going. This file (`~/.even/agent-inflight.json`) records each of those
//! while it lives:
//!
//! - a `running` turn: from `even_agent_chat_start` until its request ends
//!   (done, error, handed over to a later message, or stopped by the user);
//! - a `queued` turn: held behind a running one (`turn_gate`);
//! - a thread's `tasks`: the background tasks its Claude process runs, from
//!   the CLI's own list, until they are all over.
//!
//! An ending that happens because Even is quitting is NOT recorded (see
//! [`shutdown`]): those are exactly the runs to pick up. A run the user
//! stopped or cleared is dropped here, so a quit cannot resume it.
//!
//! At the next launch ([`prepare_launch`]) the records left by a previous Even
//! (their owner process is gone; another live Even's records are left alone)
//! become one resume per chat thread: a prompt that tells the agent what it
//! was doing and what was waiting, sent on the thread's own session (resumed
//! where the CLI supports it, otherwise the thread is replayed), with one
//! short line in the chat. A thread whose work stopped over a day ago is not
//! resumed without asking, and one that was already resumed twice is not
//! tried again; both get a line saying so instead.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex};

use super::live_session::BgTask;

/// Work that stopped longer ago than this is not resumed without asking.
pub const MAX_AGE_MS: i64 = 24 * 3_600_000;
/// A thread is resumed at most this many times in a row.
pub const MAX_ATTEMPTS: u32 = 2;
/// The user's words kept for the resume prompt.
const MESSAGE_CAP: usize = 4000;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Run {
    pub id: String,
    pub install_id: String,
    pub thread: Option<String>,
    pub request_id: String,
    /// The coding agent ("claude", "codex", "opencode", "grok").
    pub agent: String,
    pub model: Option<String>,
    pub cwd: Option<String>,
    /// The CLI session, once known (what a resume continues).
    pub session_id: Option<String>,
    pub channel: String,
    /// The routine this turn runs (the assistant), if any.
    pub routine_id: Option<String>,
    /// Every routine this record releases when it ends. A pickup after a
    /// restart can cover the run that was going and routines that were waiting.
    #[serde(default)]
    pub covered_routines: Vec<String>,
    /// What was asked (the user's words or the routine's task).
    pub message: String,
    /// "running" | "queued" | "tasks".
    pub kind: String,
    pub tasks: Vec<BgTask>,
    pub started_ms: i64,
    /// How many times this was resumed after a restart.
    pub attempts: u32,
    /// The Even process that runs it.
    pub owner_pid: u32,
}

impl Run {
    /// Every routine to release when this record ends.
    pub fn routines(&self) -> Vec<String> {
        let mut ids = Vec::new();
        if let Some(id) = &self.routine_id {
            if !id.is_empty() {
                ids.push(id.clone());
            }
        }
        for id in &self.covered_routines {
            if !id.is_empty() && !ids.contains(id) {
                ids.push(id.clone());
            }
        }
        ids
    }
}

#[derive(Serialize, Deserialize, Default)]
struct Store {
    #[serde(default)]
    version: u32,
    #[serde(default)]
    runs: Vec<Run>,
}

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

fn path() -> Option<PathBuf> {
    crate::home_var().ok().map(|h| PathBuf::from(h).join(".even").join("agent-inflight.json"))
}

fn lock() -> std::sync::MutexGuard<'static, ()> {
    static L: Mutex<()> = Mutex::new(());
    L.lock().unwrap_or_else(|e| e.into_inner())
}

fn load() -> Vec<Run> {
    path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str::<Store>(&s).ok())
        .map(|s| s.runs)
        .unwrap_or_default()
}

fn save(runs: &[Run]) {
    let Some(p) = path() else { return };
    let body = serde_json::to_string_pretty(&Store { version: 1, runs: runs.to_vec() }).unwrap_or_default();
    let _ = crate::agent_threads::write_atomic(&p, &body);
}

fn with<T>(f: impl FnOnce(&mut Vec<Run>) -> (T, bool)) -> T {
    let _g = lock();
    let mut runs = load();
    let (out, changed) = f(&mut runs);
    if changed {
        save(&runs);
    }
    out
}

static SHUTTING_DOWN: AtomicBool = AtomicBool::new(false);

/// Even is quitting: from here on, turns and tasks that end are ending
/// because of the quit, so their records stay for the next launch.
pub fn shutdown() {
    SHUTTING_DOWN.store(true, Ordering::SeqCst);
}

fn quitting() -> bool {
    SHUTTING_DOWN.load(Ordering::SeqCst)
}

fn new_id() -> String {
    let mut b = [0u8; 6];
    let _ = getrandom::getrandom(&mut b);
    format!("f_{}", b.iter().map(|x| format!("{x:02x}")).collect::<String>())
}

/// Record a turn. `reuse` are the records of an interrupted run this turn
/// resumes: the first is carried on (its original ask, start time and
/// attempt count), the rest are dropped (their content is in this turn's
/// prompt). Returns the record id.
pub fn begin(mut run: Run, reuse: &[String]) -> String {
    run.message = run.message.chars().take(MESSAGE_CAP).collect();
    run.owner_pid = std::process::id();
    if run.started_ms == 0 {
        run.started_ms = now_ms();
    }
    if run.kind.is_empty() {
        run.kind = "running".into();
    }
    with(|runs| (apply_begin(runs, run, reuse), true))
}

fn apply_begin(runs: &mut Vec<Run>, mut run: Run, reuse: &[String]) -> String {
    let mut covered = Vec::new();
    for old in runs.iter().filter(|r| reuse.contains(&r.id)) {
        for id in old.routines() {
            if !covered.contains(&id) {
                covered.push(id);
            }
        }
    }
    let carried = reuse.first().and_then(|id| runs.iter().find(|r| &r.id == id)).cloned();
    runs.retain(|r| !reuse.contains(&r.id));
    if let Some(old) = carried {
        run.id = old.id;
        run.message = old.message;
        run.started_ms = old.started_ms;
        run.attempts = old.attempts;
        if run.routine_id.is_none() {
            run.routine_id = old.routine_id;
        }
    } else if run.id.is_empty() {
        run.id = new_id();
    }
    if run.routine_id.is_none() {
        run.routine_id = covered.first().cloned();
    }
    if let Some(id) = run.routine_id.clone() {
        if !id.is_empty() && !covered.contains(&id) {
            covered.insert(0, id);
        }
    }
    run.covered_routines = covered;
    let id = run.id.clone();
    runs.push(run);
    id
}

/// A queued turn started running.
pub fn running(request_id: &str) {
    with(|runs| {
        let mut changed = false;
        for r in runs.iter_mut().filter(|r| r.request_id == request_id && r.kind == "queued") {
            r.kind = "running".into();
            changed = true;
        }
        ((), changed)
    })
}

/// The turn waits behind a running one.
pub fn queued(request_id: &str) {
    with(|runs| {
        let mut changed = false;
        for r in runs.iter_mut().filter(|r| r.request_id == request_id && r.kind == "running") {
            r.kind = "queued".into();
            changed = true;
        }
        ((), changed)
    })
}

/// The turn's CLI session is known.
pub fn session(request_id: &str, session_id: &str) {
    with(|runs| {
        let mut changed = false;
        for r in runs.iter_mut().filter(|r| r.request_id == request_id && r.session_id.as_deref() != Some(session_id)) {
            r.session_id = Some(session_id.to_string());
            changed = true;
        }
        ((), changed)
    })
}

/// The request is over (done, failed, handed over, stopped). Not while Even
/// quits. Returns its record.
pub fn end(request_id: &str) -> Option<Run> {
    if quitting() {
        return None;
    }
    with(|runs| {
        let i = runs.iter().position(|r| r.request_id == request_id && r.kind != "tasks");
        (i.map(|i| runs.remove(i)), i.is_some())
    })
}

/// Another of this Even's turns is already on this routine (running or
/// queued): its request id.
pub fn routine_in_flight(routine_id: &str) -> Option<String> {
    let me = std::process::id();
    let _g = lock();
    load()
        .into_iter()
        .find(|r| r.owner_pid == me && r.kind != "tasks" && r.routine_id.as_deref() == Some(routine_id))
        .map(|r| r.request_id)
}

/// The background tasks a thread's process runs now (the whole list; empty
/// = none left). Not while Even quits.
#[allow(clippy::too_many_arguments)]
pub fn tasks(
    install_id: &str,
    thread: Option<&str>,
    agent: &str,
    model: Option<&str>,
    cwd: Option<&str>,
    session_id: Option<&str>,
    list: &[BgTask],
) {
    if quitting() {
        return;
    }
    let me = std::process::id();
    with(|runs| {
        let at = runs.iter().position(|r| r.kind == "tasks" && r.install_id == install_id && r.thread.as_deref() == thread);
        match (at, list.is_empty()) {
            (Some(i), true) => {
                runs.remove(i);
                ((), true)
            }
            (None, true) => ((), false),
            (Some(i), false) => {
                let r = &mut runs[i];
                r.tasks = list.to_vec();
                r.owner_pid = me;
                if let Some(s) = session_id {
                    r.session_id = Some(s.to_string());
                }
                ((), true)
            }
            (None, false) => {
                runs.push(Run {
                    id: new_id(),
                    install_id: install_id.to_string(),
                    thread: thread.map(String::from),
                    agent: agent.to_string(),
                    model: model.map(String::from),
                    cwd: cwd.map(String::from),
                    session_id: session_id.map(String::from),
                    kind: "tasks".into(),
                    tasks: list.to_vec(),
                    started_ms: list.iter().map(|t| t.started_ms).filter(|t| *t > 0).min().unwrap_or_else(now_ms),
                    owner_pid: me,
                    ..Default::default()
                });
                ((), true)
            }
        }
    })
}

/// Drop this Even's records for a thread so a later quit does not resume them.
/// `running_and_tasks_only` keeps queued turns (the user stopped the reply;
/// their waiting messages still go). Otherwise the thread was cleared and
/// everything goes. Returns what was removed.
pub fn take_thread(install_id: &str, thread: Option<&str>, running_and_tasks_only: bool) -> Vec<Run> {
    let me = std::process::id();
    with(|runs| {
        let taken = split_off(runs, me, install_id, thread, running_and_tasks_only);
        let changed = !taken.is_empty();
        (taken, changed)
    })
}

fn split_off(runs: &mut Vec<Run>, me: u32, install_id: &str, thread: Option<&str>, running_and_tasks_only: bool) -> Vec<Run> {
    let mut kept = Vec::with_capacity(runs.len());
    let mut taken = Vec::new();
    for r in runs.drain(..) {
        let mine = r.owner_pid == me && r.install_id == install_id && r.thread.as_deref() == thread;
        let drop_it = mine && (!running_and_tasks_only || r.kind == "running" || r.kind == "tasks");
        if drop_it {
            taken.push(r);
        } else {
            kept.push(r);
        }
    }
    *runs = kept;
    taken
}

// ---------------- the next launch ----------------

/// One chat thread's interrupted work, for the UI to act on.
#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Resume {
    pub install_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thread: Option<String>,
    /// "resume": send `prompt` on the thread; "too_old" | "gave_up": only show `notice`.
    pub action: String,
    pub agent: String,
    pub model: Option<String>,
    pub cwd: Option<String>,
    pub session_id: Option<String>,
    pub channel: String,
    pub routine_id: Option<String>,
    /// Every routine the pickup covers. Marked running until that turn ends,
    /// so a waiting routine is not fired again on top of it.
    #[serde(default)]
    pub routine_ids: Vec<String>,
    /// The records this resume carries (passed back to chat start).
    pub inflight: Vec<String>,
    pub prompt: String,
    /// The one line shown in the chat.
    pub notice: String,
}

fn clip(s: &str, n: usize) -> String {
    let one = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if one.chars().count() <= n {
        one
    } else {
        format!("{}…", one.chars().take(n).collect::<String>().trim_end())
    }
}

/// What a thread's interrupted work was, in a few words.
fn what(running: Option<&Run>, queued: &[&Run], tasks: Option<&Run>) -> String {
    if let Some(r) = running {
        return format!("\"{}\"", clip(&r.message, 70));
    }
    if let Some(t) = tasks {
        let n = t.tasks.len();
        let first = t.tasks.first().map(|t| t.description.as_str()).filter(|d| !d.is_empty());
        return match (n, first) {
            (1, Some(d)) => format!("background task \"{}\"", clip(d, 60)),
            (1, None) => "1 background task".into(),
            (n, _) => format!("{n} background tasks"),
        };
    }
    match queued.len() {
        1 => format!("\"{}\"", clip(&queued[0].message, 70)),
        n => format!("{n} waiting messages"),
    }
}

/// The message that picks a thread's work back up.
pub fn resume_prompt(running: Option<&Run>, queued: &[&Run], tasks: Option<&Run>) -> String {
    let mut p = String::from(
        "[Even restarted] Even quit or restarted while you were working, which stopped you partway. Nothing new \
         was asked; this is Even picking the work back up.\n",
    );
    if let Some(r) = running {
        p.push_str(&format!("\nYou were working on:\n{}\n", r.message.trim()));
    }
    if let Some(t) = tasks.filter(|t| !t.tasks.is_empty()) {
        p.push_str("\nThese background tasks were stopped before they finished:\n");
        for task in &t.tasks {
            let d = if task.description.is_empty() { task.kind.as_str() } else { task.description.as_str() };
            p.push_str(&format!("- {d}\n"));
        }
    }
    if !queued.is_empty() {
        p.push_str("\nThese messages were waiting for you and have not been answered yet:\n");
        for q in queued {
            p.push_str(&format!("- {}\n", clip(&q.message, 1500)));
        }
    }
    p.push_str(
        "\nCarry on where you left off. First check what was already done (files, notes, this chat) so nothing is \
         done twice, and never repeat something that already went out (a message, a post, a payment). Start again \
         any background task that is still needed, then finish the work and answer what was waiting.",
    );
    p
}

/// Turn the records left by a previous Even into one resume per thread.
/// Returns (resumes, records to keep on disk). `live_owner(pid)` says whether
/// that Even is still running (its records are left alone).
pub fn plan(runs: Vec<Run>, now: i64, me: u32, live_owner: impl Fn(u32) -> bool) -> (Vec<Resume>, Vec<Run>) {
    let mut keep = Vec::new();
    let mut groups: BTreeMap<(String, Option<String>), Vec<Run>> = BTreeMap::new();
    for r in runs {
        if r.owner_pid != me && r.owner_pid != 0 && live_owner(r.owner_pid) {
            keep.push(r);
            continue;
        }
        groups.entry((r.install_id.clone(), r.thread.clone())).or_default().push(r);
    }
    let mut out = Vec::new();
    for ((install_id, thread), mut g) in groups {
        g.sort_by_key(|r| r.started_ms);
        let running = g.iter().filter(|r| r.kind == "running").max_by_key(|r| r.started_ms);
        let queued: Vec<&Run> = g.iter().filter(|r| r.kind == "queued").collect();
        let tasks = g.iter().find(|r| r.kind == "tasks" && !r.tasks.is_empty());
        if running.is_none() && queued.is_empty() && tasks.is_none() {
            continue;
        }
        let lead = running.or(tasks).or(queued.first().copied()).expect("non-empty group");
        let newest = g.iter().map(|r| r.started_ms).max().unwrap_or(0);
        let attempts = g.iter().map(|r| r.attempts).max().unwrap_or(0);
        let w = what(running, &queued, tasks);
        let (action, notice) = if now - newest > MAX_AGE_MS {
            ("too_old", format!("Not picked up after the restart: {w} stopped over a day ago. Ask to continue it if it still matters."))
        } else if attempts >= MAX_ATTEMPTS {
            ("gave_up", format!("Stopped picking up {w} after {attempts} restarts. Ask to continue it if it still matters."))
        } else {
            ("resume", format!("Even restarted. Picking up {w}."))
        };
        let resume = action == "resume";
        let mut routine_ids = Vec::new();
        for r in &g {
            if let Some(id) = r.routine_id.clone() {
                if !id.is_empty() && !routine_ids.contains(&id) {
                    routine_ids.push(id);
                }
            }
        }
        // A session from another agent than the one resuming cannot be continued.
        let session_id = lead.session_id.clone().or_else(|| g.iter().rev().find_map(|r| r.session_id.clone().filter(|_| r.agent == lead.agent)));
        out.push(Resume {
            install_id,
            thread,
            action: action.into(),
            agent: lead.agent.clone(),
            model: lead.model.clone(),
            cwd: lead.cwd.clone(),
            session_id,
            channel: "routine".into(),
            routine_id: if resume { running.and_then(|r| r.routine_id.clone()).or_else(|| routine_ids.first().cloned()) } else { None },
            routine_ids: if resume { routine_ids } else { Vec::new() },
            inflight: if resume { g.iter().map(|r| r.id.clone()).collect() } else { Vec::new() },
            prompt: if resume { resume_prompt(running, &queued, tasks) } else { String::new() },
            notice,
        });
        if resume {
            // Kept until the resumed turn takes them over; a crash before
            // that counts as another attempt.
            for mut r in g {
                r.attempts = attempts + 1;
                r.owner_pid = me;
                keep.push(r);
            }
        }
    }
    (out, keep)
}

/// The launch plan, computed once (after orphans are gone), handed to the UI once.
static PLAN: (Mutex<Option<Option<Vec<Resume>>>>, Condvar) = (Mutex::new(None), Condvar::new());

/// At launch: plan the resumes, rewrite the file (this Even owns the kept
/// records now), and keep routines marked running only where their run is
/// resumed. Returns the routine ids being resumed.
pub fn prepare_launch() -> Vec<Resume> {
    let me = std::process::id();
    let rows = super::procguard::table();
    let alive = |pid: u32| rows.is_empty() || rows.iter().any(|p| p.pid == pid);
    let plan_out = {
        let _g = lock();
        let (resumes, keep) = plan(load(), now_ms(), me, alive);
        save(&keep);
        resumes
    };
    let (m, cv) = &PLAN;
    *m.lock().unwrap_or_else(|e| e.into_inner()) = Some(Some(plan_out.clone()));
    cv.notify_all();
    plan_out
}

/// The launch plan, once per Even process (a reloaded UI gets nothing, the
/// resumes are already running). Waits briefly for `prepare_launch`.
pub fn take_plan() -> Vec<Resume> {
    let (m, cv) = &PLAN;
    let g = m.lock().unwrap_or_else(|e| e.into_inner());
    let (mut g, _) = cv
        .wait_timeout_while(g, std::time::Duration::from_secs(15), |p| p.is_none())
        .unwrap_or_else(|e| e.into_inner());
    match g.as_mut() {
        Some(slot) => slot.take().unwrap_or_default(),
        None => Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: u32 = 42;
    const NOW: i64 = 10 * MAX_AGE_MS;

    fn run(id: &str, kind: &str, msg: &str, started: i64) -> Run {
        Run {
            id: id.into(),
            install_id: "ea".into(),
            request_id: format!("rq-{id}"),
            agent: "claude".into(),
            kind: kind.into(),
            message: msg.into(),
            started_ms: started,
            owner_pid: 7,
            ..Default::default()
        }
    }

    fn task(desc: &str) -> BgTask {
        BgTask { id: format!("t-{desc}"), kind: "local_bash".into(), description: desc.into(), started_ms: NOW - 1000 }
    }

    #[test]
    fn one_resume_per_thread_with_everything_it_had_in_flight() {
        let mut t = run("c", "tasks", "", NOW - 5000);
        t.tasks = vec![task("npm test"), task("watch deploy")];
        let mut r = run("a", "running", "Draft the investor update", NOW - 4000);
        r.session_id = Some("S1".into());
        r.routine_id = Some("r_1".into());
        let q = run("b", "queued", "Also book the room", NOW - 3000);
        let (out, keep) = plan(vec![t, r, q], NOW, ME, |_| false);
        assert_eq!(out.len(), 1);
        let x = &out[0];
        assert_eq!(x.action, "resume");
        assert_eq!(x.session_id.as_deref(), Some("S1"));
        assert_eq!(x.routine_id.as_deref(), Some("r_1"));
        assert_eq!(x.inflight.len(), 3);
        assert!(x.prompt.contains("Draft the investor update"));
        assert!(x.prompt.contains("- npm test") && x.prompt.contains("- watch deploy"));
        assert!(x.prompt.contains("Also book the room"));
        assert!(x.notice.contains("Picking up \"Draft the investor update\""), "{}", x.notice);
        assert!(keep.iter().all(|r| r.attempts == 1 && r.owner_pid == ME));
    }

    #[test]
    fn threads_are_resumed_separately() {
        let a = run("a", "running", "one", NOW - 10);
        let mut b = run("b", "running", "two", NOW - 10);
        b.thread = Some("t2".into());
        let (out, _) = plan(vec![a, b], NOW, ME, |_| false);
        assert_eq!(out.len(), 2);
        assert_eq!(out[1].thread.as_deref(), Some("t2"));
    }

    #[test]
    fn work_older_than_a_day_is_not_resumed_without_asking() {
        let (out, keep) = plan(vec![run("a", "running", "old work", NOW - MAX_AGE_MS - 1)], NOW, ME, |_| false);
        assert_eq!(out[0].action, "too_old");
        assert!(out[0].prompt.is_empty() && out[0].inflight.is_empty());
        assert!(out[0].notice.contains("over a day ago"));
        assert!(keep.is_empty(), "dropped from disk");
    }

    #[test]
    fn retries_are_capped() {
        let mut r = run("a", "running", "flaky", NOW - 10);
        r.attempts = MAX_ATTEMPTS;
        let (out, keep) = plan(vec![r], NOW, ME, |_| false);
        assert_eq!(out[0].action, "gave_up");
        assert!(keep.is_empty());
        let mut r = run("a", "running", "flaky", NOW - 10);
        r.attempts = MAX_ATTEMPTS - 1;
        let (out, keep) = plan(vec![r], NOW, ME, |_| false);
        assert_eq!(out[0].action, "resume");
        assert_eq!(keep[0].attempts, MAX_ATTEMPTS);
    }

    #[test]
    fn another_live_evens_work_is_left_alone() {
        let mut r = run("a", "running", "theirs", NOW - 10);
        r.owner_pid = 900;
        let (out, keep) = plan(vec![r.clone()], NOW, ME, |pid| pid == 900);
        assert!(out.is_empty());
        assert_eq!(keep, vec![r]);
    }

    #[test]
    fn begin_carries_the_resumed_record_and_drops_the_rest() {
        let mut runs = vec![run("a", "running", "original ask", 100), run("b", "queued", "later", 200)];
        runs[0].attempts = 1;
        runs[0].routine_id = Some("r_9".into());
        let id = apply_begin(
            &mut runs,
            Run { request_id: "new".into(), kind: "running".into(), message: "[Even restarted] ...".into(), started_ms: 999, ..Default::default() },
            &["a".to_string(), "b".to_string()],
        );
        assert_eq!(id, "a");
        assert_eq!(runs.len(), 1);
        let r = &runs[0];
        assert_eq!((r.request_id.as_str(), r.message.as_str(), r.started_ms, r.attempts), ("new", "original ask", 100, 1));
        assert_eq!(r.routine_id.as_deref(), Some("r_9"));
        assert_eq!(r.covered_routines, vec!["r_9".to_string()]);
    }

    #[test]
    fn a_waiting_routine_is_covered_by_the_resume() {
        let user = run("a", "running", "hello", NOW - 20);
        let mut q = run("b", "queued", "Write the metrics report", NOW - 10);
        q.routine_id = Some("r_metrics".into());
        let (out, _) = plan(vec![user, q], NOW, ME, |_| false);
        assert_eq!(out[0].action, "resume");
        assert_eq!(out[0].routine_id.as_deref(), Some("r_metrics"));
        assert_eq!(out[0].routine_ids, vec!["r_metrics".to_string()]);
        assert!(out[0].prompt.contains("Write the metrics report"));
    }

    #[test]
    fn stopping_drops_the_running_turn_and_keeps_a_waiting_user_message() {
        let me = 7;
        let mut runs = vec![
            run("a", "running", "the reply", NOW - 10),
            run("b", "queued", "also this", NOW - 5),
            run("c", "tasks", "", NOW - 8),
        ];
        runs[2].tasks = vec![task("npm test")];
        let taken = split_off(&mut runs, me, "ea", None, true);
        assert_eq!(taken.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), vec!["a", "c"]);
        assert_eq!(runs.iter().map(|r| r.id.as_str()).collect::<Vec<_>>(), vec!["b"]);
        let taken = split_off(&mut runs, me, "ea", None, false);
        assert_eq!(taken.len(), 1);
        assert!(runs.is_empty(), "a cleared thread keeps nothing");
    }

    #[test]
    fn a_lone_tasks_record_names_its_task() {
        let mut t = run("c", "tasks", "", NOW - 50);
        t.tasks = vec![task("long build")];
        let (out, _) = plan(vec![t], NOW, ME, |_| false);
        assert!(out[0].notice.contains("background task \"long build\""), "{}", out[0].notice);
        assert!(out[0].routine_id.is_none());
    }

    #[test]
    fn old_files_and_unknown_fields_load() {
        let s: Store = serde_json::from_str(r#"{"runs":[{"id":"x","installId":"ea","kind":"running","future":1}]}"#).unwrap();
        assert_eq!(s.runs[0].id, "x");
        assert!(s.runs[0].tasks.is_empty());
    }
}
