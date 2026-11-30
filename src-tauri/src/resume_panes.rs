//! Session survival across Even restarts.
//!
//! Even already restores the pane LAYOUT (localStorage `termem.layouts.v1`),
//! but everything running inside the panes dies with the app: the PTY masters
//! drop on exit, the foreground processes get SIGHUP, and the user had to
//! re-launch and re-resume every agent by hand.
//!
//! This module closes that gap in two halves:
//!
//! CAPTURE (this process, continuously): a background poller samples every
//! pane's foreground process group (portable-pty `process_group_leader`, i.e.
//! tcgetpgrp on the master) and records, per pane id: which agent CLI is in
//! the foreground (claude / codex / opencode), its cwd, argv, and process
//! start time. Written atomically to `~/.even/pane_resume.json` (0600) on
//! every change. Because the file always reflects "what was running a few
//! seconds ago", a clean quit, a crash, and a whole machine reboot all look
//! identical at next launch; no quit hook is needed (and none exists).
//!
//! PLAN (next launch, once): a background thread turns the captured file into
//! per-pane resume commands before this run captures anything, and panes
//! claim theirs with `pane_resume_take` as they mount. Captures of panes that
//! never claimed (folders not opened this run) are carried into the new
//! capture, so they survive another restart. Matching a capture to a concrete
//! session id happens HERE, not at capture time: transcripts get their final
//! writes as the CLIs die, so the freshest index view exists at next launch.
//! The termem index (already in-process for the Sessions sidebar) supplies
//! the sessions; `termem::resume::command_for` builds the exact resume
//! invocation, bypass flags included. A capture that cannot be matched falls
//! back to the CLI's "most recent in this directory" resume. Non-agent
//! foreground commands (dev servers, ssh, editors) are returned with
//! `auto: false`: the frontend pre-types them without pressing Enter, so a
//! restart never re-runs a side-effectful command on its own.
//!
//! The frontend (`src/lib/resumePlan.ts` + TerminalPane) types each entry
//! into its pane once the restored shell settles, exactly like one-shot
//! launch commands.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::{Condvar, LazyLock, Mutex};

use serde::{Deserialize, Serialize};
use tauri::AppHandle;

use termem::model::{Session, Source};
use termem::query::{self, Scope};

/// How often the poller samples pane foregrounds.
const POLL_SECS: u64 = 10;
/// A non-agent foreground process must have been alive this long before it is
/// worth offering back after a restart; a momentary `ls` or `git status` is
/// not a "running session".
const CMD_MIN_AGE_SECS: u64 = 30;
/// A session whose `started_at` is within this window of the process start is
/// treated as "created by this process" and matched by start-time proximity.
const START_MATCH_MS: i64 = 300_000;
/// A session must have been touched during the process's lifetime (with this
/// slack) to be a resume candidate for it at all.
const LIFETIME_SLACK_MS: i64 = 60_000;

#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub(crate) struct PaneRecord {
    /// "claude" | "codex" | "opencode" for agent CLIs, "cmd" for anything else.
    pub kind: String,
    /// Foreground process cwd at capture time.
    pub cwd: String,
    /// Foreground process argv.
    pub args: Vec<String>,
    /// Foreground process start time, epoch milliseconds.
    pub proc_start_ms: i64,
    /// When this record was last confirmed, epoch milliseconds.
    pub captured_at: i64,
}

#[derive(Serialize, Deserialize, Default, PartialEq, Debug)]
struct ResumeFile {
    version: u32,
    updated_at: i64,
    panes: BTreeMap<String, PaneRecord>,
}

#[derive(Serialize, Clone)]
pub(crate) struct PlanEntry {
    #[serde(rename = "paneId")]
    pane_id: String,
    /// Directory the command should run in; the frontend prefixes a `cd` when
    /// the restored pane's shell starts elsewhere.
    cwd: String,
    cmd: String,
    /// true: type and run (agent session resume, idempotent). false: pre-type
    /// only, the user presses Enter (arbitrary command, could have side
    /// effects).
    auto: bool,
}

fn file_path() -> PathBuf {
    crate::agents::even_home().join("pane_resume.json")
}

fn consumed_path() -> PathBuf {
    crate::agents::even_home().join("pane_resume.last.json")
}

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn load_file(path: &PathBuf) -> ResumeFile {
    fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

/// Atomic write (temp + rename), 0600: same discipline as the other ~/.even
/// state files. Losing a tick to a crash mid-write must never corrupt the
/// previous good state.
fn save_file(f: &ResumeFile) {
    let path = file_path();
    let Some(parent) = path.parent() else { return };
    let _ = fs::create_dir_all(parent);
    let tmp = path.with_extension("json.tmp");
    let Ok(body) = serde_json::to_string_pretty(f) else { return };
    if fs::write(&tmp, body).is_err() {
        return;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&tmp, fs::Permissions::from_mode(0o600));
    }
    let _ = fs::rename(&tmp, &path);
}

/// Shell basenames that mean "nothing interesting is in the foreground": a
/// nested shell is just a prompt, not a session to bring back.
const SHELL_NAMES: [&str; 6] = ["zsh", "bash", "fish", "sh", "dash", "nu"];
const AGENT_NAMES: [&str; 3] = ["claude", "codex", "opencode"];

fn basename(s: &str) -> &str {
    s.rsplit('/').next().unwrap_or(s)
}

/// What a capture needs off the process table: argv (to classify the CLI), cwd
/// (to match it to a session), and the start time. Named once so the poller and
/// its test refresh identically — the test is the guard that these fields are
/// actually readable on this platform.
fn process_refresh_kind() -> sysinfo::ProcessRefreshKind {
    use sysinfo::{ProcessRefreshKind, UpdateKind};
    ProcessRefreshKind::nothing()
        .with_cmd(UpdateKind::Always)
        .with_cwd(UpdateKind::Always)
        .with_exe(UpdateKind::Always)
}

/// Classify a foreground argv: Some("claude"|"codex"|"opencode") for agent
/// CLIs (including node/bun-wrapped installs), Some("cmd") for any other
/// process, None for shells (nothing to resume).
pub(crate) fn classify(args: &[String]) -> Option<&'static str> {
    let first = args.first().map(|a| basename(a))?;
    let stripped = first.trim_end_matches(".exe");
    for a in AGENT_NAMES {
        if stripped == a {
            return Some(a);
        }
    }
    // node/bun wrappers: `node /path/to/claude/cli.js ...`
    if matches!(stripped, "node" | "bun") {
        if let Some(second) = args.get(1) {
            for a in AGENT_NAMES {
                if second.contains(a) {
                    return Some(a);
                }
            }
        }
    }
    if SHELL_NAMES.contains(&stripped) {
        return None;
    }
    Some("cmd")
}

/// One capture pass over every pane. Pure state-in/state-out apart from the
/// process table; the pane foreground list comes from lib.rs (PtyState owner).
fn capture_tick(app: &AppHandle) {
    let panes = crate::pane_foregrounds(app);
    let now = now_ms();
    let mut next: BTreeMap<String, PaneRecord> = BTreeMap::new();

    // Only hit the process table when some pane has a foreground process that
    // is not its own shell.
    let interesting: Vec<(String, i32)> = panes
        .iter()
        .filter_map(|(id, shell_pid, leader)| {
            let l = (*leader)?;
            if l <= 0 || l as u32 == *shell_pid {
                return None;
            }
            Some((id.clone(), l))
        })
        .collect();

    if !interesting.is_empty() {
        use sysinfo::{Pid, ProcessesToUpdate, System};
        let pids: Vec<Pid> = interesting.iter().map(|(_, p)| Pid::from(*p as usize)).collect();
        let mut sys = System::new();
        // MUST be the *_specifics form: plain `refresh_processes` uses a minimal
        // refresh kind that leaves `cmd` empty and `cwd` None. Both are required
        // here — a record without a cwd is dropped — so the cheaper call made
        // every capture pass produce nothing at all, and no session ever came
        // back after a restart.
        sys.refresh_processes_specifics(
            ProcessesToUpdate::Some(&pids),
            true,
            process_refresh_kind(),
        );
        for (pane_id, leader) in interesting {
            let Some(proc_) = sys.process(Pid::from(leader as usize)) else { continue };
            let args: Vec<String> = proc_
                .cmd()
                .iter()
                .map(|a| a.to_string_lossy().to_string())
                .collect();
            let args = if args.is_empty() {
                vec![proc_.name().to_string_lossy().to_string()]
            } else {
                args
            };
            let Some(kind) = classify(&args) else { continue };
            let start_secs = proc_.start_time();
            if kind == "cmd" && now / 1000 < start_secs as i64 + CMD_MIN_AGE_SECS as i64 {
                continue; // short-lived foreground command, not a session
            }
            let cwd = proc_
                .cwd()
                .map(|p| p.to_string_lossy().to_string())
                .unwrap_or_default();
            if cwd.is_empty() {
                continue;
            }
            next.insert(
                pane_id,
                PaneRecord {
                    kind: kind.to_string(),
                    cwd,
                    args,
                    proc_start_ms: start_secs as i64 * 1000,
                    captured_at: now,
                },
            );
        }
    }

    {
        let plan = PLAN.0.lock().unwrap_or_else(|e| e.into_inner());
        let live: HashSet<String> = panes.iter().map(|(id, _, _)| id.clone()).collect();
        carry_unclaimed(&mut next, &plan.unclaimed, &live, now);
    }

    let prev = load_file(&file_path());
    if !same_capture(&prev.panes, &next) {
        save_file(&ResumeFile { version: 1, updated_at: now, panes: next });
    }
}

/// Captures older than this are not carried into new captures any more: a
/// pane in a folder untouched for two weeks is not coming back.
const CARRY_MAX_AGE_MS: i64 = 14 * 24 * 60 * 60 * 1000;
/// How long a pane waits for the launch-time plan before giving up on it.
const PLAN_WAIT: std::time::Duration = std::time::Duration::from_secs(20);

/// The plan built at launch from the previous run's capture, handed out pane
/// by pane as panes mount.
#[derive(Default)]
struct PlanState {
    ready: bool,
    entries: HashMap<String, PlanEntry>,
    /// Raw captures of panes that have not claimed their entry yet (a folder
    /// the user has not opened this run). Carried into every new capture, so
    /// a second restart, or a webview reload, still brings them back.
    unclaimed: BTreeMap<String, PaneRecord>,
}

static PLAN: LazyLock<(Mutex<PlanState>, Condvar)> =
    LazyLock::new(|| (Mutex::new(PlanState::default()), Condvar::new()));

/// Capture equality ignoring `captured_at`: the poller must not rewrite the
/// file every tick just because the timestamp moved.
fn same_capture(a: &BTreeMap<String, PaneRecord>, b: &BTreeMap<String, PaneRecord>) -> bool {
    a.len() == b.len()
        && a.iter().all(|(k, v)| {
            b.get(k).is_some_and(|w| {
                v.kind == w.kind
                    && v.cwd == w.cwd
                    && v.args == w.args
                    && v.proc_start_ms == w.proc_start_ms
            })
        })
}

/// Add the unclaimed captures of panes that are not running this run to a
/// fresh capture. A live pane always wins: what it runs now is the truth.
fn carry_unclaimed(
    next: &mut BTreeMap<String, PaneRecord>,
    unclaimed: &BTreeMap<String, PaneRecord>,
    live: &HashSet<String>,
    now: i64,
) {
    for (id, rec) in unclaimed {
        if !live.contains(id) && now - rec.captured_at < CARRY_MAX_AGE_MS {
            next.entry(id.clone()).or_insert_with(|| rec.clone());
        }
    }
}

/// Build the plan from the previous run's capture and publish it. Runs on the
/// poller thread at launch, before any capture is written, so the file it
/// reads is never clobbered by this run's still-empty panes.
fn build_and_publish_plan() {
    let file = load_file(&file_path());
    let entries = if file.panes.is_empty() {
        vec![]
    } else {
        // Keep the capture around for debugging. Not a rename: if Even dies
        // before this run's first capture, the next launch still has it.
        let _ = fs::copy(file_path(), consumed_path());
        // A connection of our own, refreshed ONCE: the shared index sits
        // behind a lock that main-thread commands also take, and a refresh
        // after a busy day of agent work runs for seconds.
        match termem::index::Index::open_default() {
            Ok(mut index) => {
                let _ = index.refresh();
                build_plan(&file, |cwd| {
                    query::query(index.conn(), cwd, Scope::Here, &[], None, 100).unwrap_or_default()
                })
            }
            Err(_) => build_plan(&file, |_| vec![]),
        }
    };
    let (lock, ready) = &*PLAN;
    let mut plan = lock.lock().unwrap_or_else(|e| e.into_inner());
    plan.unclaimed = file
        .panes
        .into_iter()
        .filter(|(id, _)| entries.iter().any(|e| &e.pane_id == id))
        .collect();
    plan.entries = entries.into_iter().map(|e| (e.pane_id.clone(), e)).collect();
    plan.ready = true;
    ready.notify_all();
}

/// Start the plan build and then the capture poller.
pub(crate) fn start(app: AppHandle) {
    std::thread::spawn(move || {
        build_and_publish_plan();
        loop {
            std::thread::sleep(std::time::Duration::from_secs(POLL_SECS));
            capture_tick(&app);
        }
    });
}

/// Pick the session a captured process was writing. Candidates must share the
/// capture's cwd and source. Preference order:
/// 1. a session created around the process start (min |started_at - start|):
///    the normal launch-to-session binding;
/// 2. else the most recently updated session touched during the process's
///    lifetime: covers `/resume` and `/clear` inside a live CLI, where the
///    active session is not the one the process was born with.
/// `taken` holds already-assigned session ids so two panes in the same
/// directory never resume the same session.
pub(crate) fn pick_session<'a>(
    candidates: &'a [Session],
    record: &PaneRecord,
    taken: &HashSet<String>,
) -> Option<&'a Session> {
    let source = Source::from_tag(&record.kind)?;
    let live: Vec<&Session> = candidates
        .iter()
        .filter(|s| {
            s.source == source
                && s.cwd == record.cwd
                && !taken.contains(&s.id)
                && s.updated_at >= record.proc_start_ms - LIFETIME_SLACK_MS
        })
        .collect();
    let born = live
        .iter()
        .filter(|s| (s.started_at - record.proc_start_ms).abs() <= START_MATCH_MS)
        .min_by_key(|s| (s.started_at - record.proc_start_ms).abs())
        .copied();
    if born.is_some() {
        return born;
    }
    live.into_iter().max_by_key(|s| s.updated_at)
}

/// The "most recent in this directory" resume for a capture that could not be
/// matched to a concrete session. `second` switches to the CLI's interactive
/// picker where one exists, so two unmatched panes in one directory do not
/// both grab the same latest session.
pub(crate) fn fallback_cmd(kind: &str, second: bool) -> Option<String> {
    Some(match (kind, second) {
        ("claude", false) => "claude --continue".to_string(),
        ("claude", true) => "claude --resume".to_string(),
        ("codex", false) => "codex resume --last".to_string(),
        ("codex", true) => "codex resume".to_string(),
        ("opencode", _) => "opencode --continue".to_string(),
        _ => return None,
    })
}

fn quote_join(program: String, args: Vec<String>) -> String {
    std::iter::once(program)
        .chain(args)
        .map(|a| termem::resume::shell_quote(&a))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Turn a consumed capture into plan entries. Pure apart from the injected
/// session lookup, so the whole matching/fallback/dedupe policy is unit
/// testable. BTreeMap order keeps assignment deterministic across runs.
pub(crate) fn build_plan(
    file: &ResumeFile,
    mut sessions_for: impl FnMut(&str) -> Vec<Session>,
) -> Vec<PlanEntry> {
    let mut taken: HashSet<String> = HashSet::new();
    let mut fallback_used: HashSet<(String, String)> = HashSet::new();
    let mut out = vec![];
    for (pane_id, rec) in &file.panes {
        let entry = if rec.kind == "cmd" {
            let cmd = rec
                .args
                .iter()
                .map(|a| termem::resume::shell_quote(a))
                .collect::<Vec<_>>()
                .join(" ");
            PlanEntry { pane_id: pane_id.clone(), cwd: rec.cwd.clone(), cmd, auto: false }
        } else {
            let candidates = sessions_for(&rec.cwd);
            match pick_session(&candidates, rec, &taken) {
                Some(session) => {
                    taken.insert(session.id.clone());
                    let cmd = match termem::resume::command_for(session) {
                        Some((program, args)) => quote_join(program, args),
                        None => match fallback_cmd(&rec.kind, false) {
                            Some(c) => c,
                            None => continue,
                        },
                    };
                    PlanEntry { pane_id: pane_id.clone(), cwd: session.cwd.clone(), cmd, auto: true }
                }
                None => {
                    let key = (rec.kind.clone(), rec.cwd.clone());
                    let second = fallback_used.contains(&key);
                    fallback_used.insert(key);
                    match fallback_cmd(&rec.kind, second) {
                        Some(cmd) => PlanEntry {
                            pane_id: pane_id.clone(),
                            cwd: rec.cwd.clone(),
                            cmd,
                            auto: true,
                        },
                        None => continue,
                    }
                }
            }
        };
        out.push(entry);
    }
    out
}

/// A pane's resume entry, at most once per app run. Waits for the launch-time
/// plan build (off the main thread) rather than building anything here.
#[tauri::command]
pub(crate) async fn pane_resume_take(pane_id: String) -> Option<PlanEntry> {
    // The wait can take seconds; keep it off the async workers.
    tauri::async_runtime::spawn_blocking(move || take_entry(&pane_id))
        .await
        .ok()
        .flatten()
}

fn take_entry(pane_id: &str) -> Option<PlanEntry> {
    let (lock, ready) = &*PLAN;
    let guard = lock.lock().unwrap_or_else(|e| e.into_inner());
    let (mut plan, _) = ready
        .wait_timeout_while(guard, PLAN_WAIT, |p| !p.ready)
        .unwrap_or_else(|e| e.into_inner());
    plan.unclaimed.remove(pane_id);
    plan.entries.remove(pane_id)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn carried(kind: &str, cwd: &str, captured_at: i64) -> PaneRecord {
        PaneRecord {
            kind: kind.into(),
            cwd: cwd.into(),
            args: vec![kind.into()],
            proc_start_ms: 1,
            captured_at,
        }
    }

    // A pane in a folder the user has not opened this run keeps its capture
    // through the next save; a pane that is live now is described by what it
    // runs now; a capture weeks old is let go.
    #[test]
    fn unclaimed_captures_carry_into_the_next_capture() {
        let now = 100 * 24 * 60 * 60 * 1000;
        let mut unclaimed = BTreeMap::new();
        unclaimed.insert("away".to_string(), carried("claude", "/a", now - 1000));
        unclaimed.insert("live".to_string(), carried("codex", "/b", now - 1000));
        unclaimed.insert("old".to_string(), carried("claude", "/c", now - CARRY_MAX_AGE_MS - 1));
        let live: HashSet<String> = ["live".to_string()].into();
        let mut next = BTreeMap::new();
        carry_unclaimed(&mut next, &unclaimed, &live, now);
        assert_eq!(next.keys().collect::<Vec<_>>(), vec!["away"]);

        // A fresh capture for the same id is never overwritten by a carry.
        let mut next = BTreeMap::new();
        next.insert("away".to_string(), carried("opencode", "/a", now));
        carry_unclaimed(&mut next, &unclaimed, &HashSet::new(), now);
        assert_eq!(next["away"].kind, "opencode");
    }

    fn session(id: &str, source: Source, cwd: &str, started_at: i64, updated_at: i64) -> Session {
        Session {
            id: id.into(),
            source,
            file_path: format!("/tmp/{id}.jsonl"),
            cwd: cwd.into(),
            title: id.into(),
            first_prompt: String::new(),
            last_prompt: String::new(),
            model: None,
            git_branch: None,
            started_at,
            updated_at,
            msg_count: 1,
            bypass: false,
        }
    }

    fn record(kind: &str, cwd: &str, proc_start_ms: i64) -> PaneRecord {
        PaneRecord {
            kind: kind.into(),
            cwd: cwd.into(),
            args: vec![kind.into()],
            proc_start_ms,
            captured_at: proc_start_ms + 60_000,
        }
    }

    #[test]
    fn classify_knows_agents_shells_and_commands() {
        assert_eq!(classify(&["/usr/local/bin/claude".into(), "--continue".into()]), Some("claude"));
        assert_eq!(classify(&["codex".into()]), Some("codex"));
        assert_eq!(classify(&["/Users/x/.opencode/bin/opencode".into()]), Some("opencode"));
        assert_eq!(classify(&["node".into(), "/x/claude/cli.js".into()]), Some("claude"));
        assert_eq!(classify(&["zsh".into()]), None);
        assert_eq!(classify(&["/bin/bash".into()]), None);
        assert_eq!(classify(&["npm".into(), "run".into(), "dev".into()]), Some("cmd"));
        assert_eq!(classify(&[]), None);
    }

    #[test]
    fn picks_session_born_with_the_process() {
        let t = 1_700_000_000_000;
        let cands = vec![
            session("old", Source::Claude, "/w", t - 86_400_000, t + 1_000),
            session("mine", Source::Claude, "/w", t + 4_000, t + 500_000),
        ];
        let got = pick_session(&cands, &record("claude", "/w", t), &HashSet::new()).unwrap();
        assert_eq!(got.id, "mine");
    }

    #[test]
    fn falls_back_to_most_recently_updated_for_resumed_old_sessions() {
        // The process resumed a session created long before it started; no
        // candidate is start-time close, so recency during the process
        // lifetime decides.
        let t = 1_700_000_000_000;
        let cands = vec![
            session("stale", Source::Claude, "/w", t - 86_400_000, t - 3_600_000),
            session("resumed", Source::Claude, "/w", t - 43_200_000, t + 900_000),
        ];
        let got = pick_session(&cands, &record("claude", "/w", t), &HashSet::new()).unwrap();
        assert_eq!(got.id, "resumed");
    }

    #[test]
    fn ignores_wrong_cwd_wrong_source_and_taken() {
        let t = 1_700_000_000_000;
        let cands = vec![
            session("elsewhere", Source::Claude, "/other", t, t + 1_000),
            session("codex", Source::Codex, "/w", t, t + 1_000),
            session("mine", Source::Claude, "/w", t + 2_000, t + 9_000),
        ];
        let mut taken = HashSet::new();
        let got = pick_session(&cands, &record("claude", "/w", t), &taken).unwrap();
        assert_eq!(got.id, "mine");
        taken.insert("mine".to_string());
        assert!(pick_session(&cands, &record("claude", "/w", t), &taken).is_none());
    }

    #[test]
    fn two_panes_same_cwd_get_distinct_sessions() {
        let t = 1_700_000_000_000;
        let cands = vec![
            session("a", Source::Claude, "/w", t + 1_000, t + 500_000),
            session("b", Source::Claude, "/w", t + 600_000, t + 900_000),
        ];
        let mut taken = HashSet::new();
        let first = pick_session(&cands, &record("claude", "/w", t), &taken).unwrap();
        assert_eq!(first.id, "a"); // start-time proximity wins for pane one
        taken.insert(first.id.clone());
        let second =
            pick_session(&cands, &record("claude", "/w", t + 599_000), &taken).unwrap();
        assert_eq!(second.id, "b");
    }

    #[test]
    fn sessions_from_before_the_process_are_not_candidates() {
        // Updated before the process even started: whatever it was, this
        // process was not writing it.
        let t = 1_700_000_000_000;
        let cands = vec![session("dead", Source::Claude, "/w", t - 9_000_000, t - 8_000_000)];
        assert!(pick_session(&cands, &record("claude", "/w", t), &HashSet::new()).is_none());
    }

    #[test]
    fn fallbacks_per_kind_and_picker_on_second() {
        assert_eq!(fallback_cmd("claude", false).unwrap(), "claude --continue");
        assert_eq!(fallback_cmd("claude", true).unwrap(), "claude --resume");
        assert_eq!(fallback_cmd("codex", false).unwrap(), "codex resume --last");
        assert_eq!(fallback_cmd("codex", true).unwrap(), "codex resume");
        assert_eq!(fallback_cmd("opencode", true).unwrap(), "opencode --continue");
        assert!(fallback_cmd("cmd", false).is_none());
    }

    fn file_with(entries: Vec<(&str, PaneRecord)>) -> ResumeFile {
        ResumeFile {
            version: 1,
            updated_at: 0,
            panes: entries.into_iter().map(|(k, v)| (k.to_string(), v)).collect(),
        }
    }

    #[test]
    fn plan_matched_session_resumes_by_id_in_session_cwd() {
        let t = 1_700_000_000_000;
        let mut s = session("abc-123", Source::Claude, "/w", t + 2_000, t + 60_000);
        s.bypass = true;
        let f = file_with(vec![("pane-1", record("claude", "/w", t))]);
        let plan = build_plan(&f, |_| vec![s.clone()]);
        assert_eq!(plan.len(), 1);
        assert!(plan[0].auto);
        assert_eq!(plan[0].cwd, "/w");
        assert!(plan[0].cmd.contains("--resume") && plan[0].cmd.contains("abc-123"), "{}", plan[0].cmd);
        // Bypass mode must be re-passed: the CLIs do not restore it themselves.
        assert!(plan[0].cmd.contains("--dangerously-skip-permissions"), "{}", plan[0].cmd);
    }

    #[test]
    fn plan_unmatched_agents_fall_back_and_dedupe_per_directory() {
        let t = 1_700_000_000_000;
        let f = file_with(vec![
            ("pane-1", record("claude", "/w", t)),
            ("pane-2", record("claude", "/w", t + 1_000)),
        ]);
        let plan = build_plan(&f, |_| vec![]);
        assert_eq!(plan.len(), 2);
        assert!(plan.iter().all(|e| e.auto));
        let cmds: Vec<&str> = plan.iter().map(|e| e.cmd.as_str()).collect();
        assert!(cmds.contains(&"claude --continue"));
        assert!(cmds.contains(&"claude --resume"), "second pane gets the picker: {cmds:?}");
    }

    #[test]
    fn plan_cmd_entries_are_pretyped_not_run() {
        let mut rec = record("cmd", "/srv", 5);
        rec.args = vec!["npm".into(), "run".into(), "dev".into()];
        let f = file_with(vec![("pane-9", rec)]);
        let plan = build_plan(&f, |_| vec![]);
        assert_eq!(plan.len(), 1);
        assert!(!plan[0].auto, "arbitrary commands must never auto-run");
        assert_eq!(plan[0].cmd, "npm run dev");
        assert_eq!(plan[0].cwd, "/srv");
    }

    #[test]
    fn plan_two_panes_take_distinct_matched_sessions() {
        let t = 1_700_000_000_000;
        let a = session("sa", Source::Claude, "/w", t + 1_000, t + 500_000);
        let b = session("sb", Source::Claude, "/w", t + 600_000, t + 900_000);
        let f = file_with(vec![
            ("pane-1", record("claude", "/w", t)),
            ("pane-2", record("claude", "/w", t + 599_000)),
        ]);
        let plan = build_plan(&f, |_| vec![a.clone(), b.clone()]);
        assert_eq!(plan.len(), 2);
        let joined = format!("{} | {}", plan[0].cmd, plan[1].cmd);
        assert!(joined.contains("sa") && joined.contains("sb"), "{joined}");
    }

    // The OS mechanics the capture poller stands on: the PTY's foreground
    // process group is readable from the master, and sysinfo resolves that
    // pid to argv + start time. Uses a real PTY, no app required.
    #[test]
    #[cfg(unix)]
    fn pty_foreground_and_sysinfo_mechanics() {
        use portable_pty::{native_pty_system, CommandBuilder, PtySize};
        let pty = native_pty_system()
            .openpty(PtySize { rows: 24, cols: 80, pixel_width: 0, pixel_height: 0 })
            .unwrap();
        let mut cmd = CommandBuilder::new("/bin/sleep");
        cmd.arg("30");
        cmd.cwd("/tmp");
        let mut child = pty.slave.spawn_command(cmd).unwrap();
        let pid = child.process_id().unwrap();
        std::thread::sleep(std::time::Duration::from_millis(300));
        let leader = pty.master.process_group_leader().expect("master exposes foreground pgid");
        assert_eq!(leader as u32, pid, "direct child is the foreground process-group leader");

        use sysinfo::{Pid, ProcessesToUpdate, System};
        let mut sys = System::new();
        sys.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[Pid::from(leader as usize)]),
            true,
            process_refresh_kind(),
        );
        let p = sys.process(Pid::from(leader as usize)).expect("sysinfo resolves the pty child");
        // Same fallback the capture uses: argv can be unreadable in restricted
        // environments (sandboxed test runners); the process name still
        // classifies correctly for plain binaries.
        let args: Vec<String> = p.cmd().iter().map(|a| a.to_string_lossy().to_string()).collect();
        let args = if args.is_empty() {
            vec![p.name().to_string_lossy().to_string()]
        } else {
            args
        };
        assert_eq!(classify(&args), Some("cmd"), "{args:?}");
        assert!(p.start_time() > 0);
        // The field the capture cannot do without: a record with no cwd is
        // dropped, so an unreadable cwd silently disables session resume
        // entirely. `refresh_processes` (no _specifics) leaves this None — that
        // is the bug this asserts against.
        let cwd = p.cwd().map(|c| c.to_string_lossy().to_string()).unwrap_or_default();
        assert!(
            cwd.ends_with("/tmp"), // macOS resolves /tmp to /private/tmp
            "sysinfo must report the foreground process's cwd, got {cwd:?}"
        );
        let _ = child.kill();
    }

    #[test]
    fn resume_file_roundtrip() {
        let mut panes = BTreeMap::new();
        panes.insert("pane-1".to_string(), record("claude", "/w", 5));
        let f = ResumeFile { version: 1, updated_at: 6, panes };
        let s = serde_json::to_string(&f).unwrap();
        let back: ResumeFile = serde_json::from_str(&s).unwrap();
        assert_eq!(back, f);
    }
}
