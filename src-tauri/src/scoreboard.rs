//! Agent scoreboard: one outcome record per agent run, kept locally so Even can
//! answer "which agent works best in this folder?".
//!
//! Store: `~/.even/scoreboard.jsonl`, append-only. The newest record per run_id
//! wins, with one exception: a `discarded` record is only replaced by `merged`
//! (a late background classifier must not resurrect work the user threw away).
//!
//! Result classification (see docs/agent-scoreboard.md):
//!   timeout  the run was killed at its deadline (headless)
//!   error    the agent process exited non-zero or failed to spawn (headless)
//!   merged   an isolated run's commits are reachable from the repo's HEAD
//!   committed  the run produced work: commits on its branch, or edits in its tree
//!   clean    the run ended with no detectable changes
//!   discarded  the user discarded the run (worktree + branch deleted)
//!   unknown  not enough data to tell (mostly backfilled history)
//!
//! Everything here is best-effort: recording an outcome must never break or
//! slow a run, so every write swallows errors and git work runs off the caller
//! thread on the UI path. All data stays on this machine; nothing is uploaded.

use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::even_agents::audit::EntryKind;

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// One per-run outcome record, as stored and as returned to the frontend.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RunOutcome {
    pub run_id: String,
    pub agent_id: String,
    /// The folder the agent was launched against (repo_cwd), the scoreboard's
    /// grouping key.
    pub folder: String,
    #[serde(default)]
    pub task: String,
    pub started_at: i64,
    pub ended_at: i64,
    pub duration_ms: i64,
    /// merged | committed | clean | discarded | timeout | error | unknown
    pub result: String,
    /// How the outcome was recorded: stopped | restart | discarded |
    /// headless_ok | headless_failed | headless_timeout | merge_detected | backfill
    pub reason: String,
    #[serde(default)]
    pub files: u64,
    #[serde(default)]
    pub insertions: u64,
    #[serde(default)]
    pub deletions: u64,
    /// Commits the run made on top of its base (0 when unknown).
    #[serde(default)]
    pub commits: u64,
    #[serde(default)]
    pub branch: Option<String>,
    /// Tip sha of the run's tree when the outcome was recorded, so a merge that
    /// happens later (after the branch is gone) is still detectable.
    #[serde(default)]
    pub head_sha: Option<String>,
    /// ui | headless | backfill
    #[serde(default)]
    pub source: String,
}

// ---------- store ----------

static WRITE_LOCK: Mutex<()> = Mutex::new(());

fn store_path() -> Option<PathBuf> {
    crate::home_var().ok().map(|h| PathBuf::from(h).join(".even").join("scoreboard.jsonl"))
}

fn append_record(rec: &RunOutcome) {
    let Some(p) = store_path() else { return };
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _guard = WRITE_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&p) else {
        return;
    };
    if let Ok(line) = serde_json::to_string(rec) {
        let _ = writeln!(f, "{line}");
    }
}

fn load_raw() -> Vec<RunOutcome> {
    store_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map(|s| {
            s.lines()
                .filter(|l| !l.trim().is_empty())
                .filter_map(|l| serde_json::from_str(l).ok())
                .collect()
        })
        .unwrap_or_default()
}

/// Which record survives when two records exist for the same run. Later wins,
/// except a user's `discarded` verdict is only ever upgraded to `merged`.
pub(crate) fn merge_pair(prev: RunOutcome, next: RunOutcome) -> RunOutcome {
    if prev.result == "discarded" && next.result != "merged" {
        prev
    } else {
        next
    }
}

/// Fold raw store lines into one record per run, newest ended first.
pub(crate) fn dedup(records: Vec<RunOutcome>) -> Vec<RunOutcome> {
    let mut by_id: HashMap<String, RunOutcome> = HashMap::new();
    let mut order: Vec<String> = Vec::new();
    for rec in records {
        match by_id.remove(&rec.run_id) {
            Some(prev) => {
                by_id.insert(rec.run_id.clone(), merge_pair(prev, rec));
            }
            None => {
                order.push(rec.run_id.clone());
                by_id.insert(rec.run_id.clone(), rec);
            }
        }
    }
    let mut out: Vec<RunOutcome> = order.into_iter().filter_map(|id| by_id.remove(&id)).collect();
    out.sort_by(|a, b| b.ended_at.cmp(&a.ended_at));
    out
}

// ---------- classification ----------

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Diff {
    pub files: u64,
    pub insertions: u64,
    pub deletions: u64,
}

/// Everything classification needs, gathered by the caller.
#[derive(Default)]
pub(crate) struct EndFacts {
    pub timed_out: bool,
    pub exit_error: bool,
    pub merged: bool,
    pub commits_ahead: u64,
    /// None when the run's base sha could not be determined (no diff info).
    pub diff: Option<Diff>,
}

/// Pure result classifier. Precedence: how the process died beats what the
/// tree looks like; produced work beats a clean tree.
pub(crate) fn classify(f: &EndFacts) -> &'static str {
    if f.timed_out {
        return "timeout";
    }
    if f.exit_error {
        return "error";
    }
    if f.merged {
        return "merged";
    }
    if f.commits_ahead > 0 {
        return "committed";
    }
    match f.diff {
        // Uncommitted edits still count as produced work.
        Some(d) if d.files > 0 => "committed",
        Some(_) => "clean",
        None => "unknown",
    }
}

/// Parse `git diff --shortstat` output, e.g.
/// " 3 files changed, 120 insertions(+), 7 deletions(-)". Empty input is a
/// clean tree (all zeros).
pub(crate) fn parse_shortstat(out: &str) -> Diff {
    let mut d = Diff::default();
    for part in out.split(',') {
        let p = part.trim();
        let n: u64 = p.split_whitespace().next().and_then(|x| x.parse().ok()).unwrap_or(0);
        if p.contains("file") {
            d.files = n;
        } else if p.contains("insertion") {
            d.insertions = n;
        } else if p.contains("deletion") {
            d.deletions = n;
        }
    }
    d
}

// ---------- git helpers (local copies; recorder.rs is owned by the recorder) ----------

fn git_out(cwd: &str, args: &[&str]) -> Option<String> {
    let out = crate::proc::git().arg("-C").arg(cwd).args(args).output().ok()?;
    if out.status.success() {
        Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        None
    }
}

/// True when `sha` is reachable from the folder's current HEAD.
fn is_ancestor(folder: &str, sha: &str) -> bool {
    git_out(folder, &["merge-base", "--is-ancestor", sha, "HEAD"]).is_some()
}

// ---------- run records on disk (agents.json + recordings, both read-only) ----------

/// The subset of ~/.even/agents.json this module needs. Unknown fields are
/// ignored, so this never fights agent_run.rs over the schema.
#[derive(Clone, Deserialize)]
pub(crate) struct StoredRun {
    pub run_id: String,
    pub agent_id: String,
    pub repo_cwd: String,
    pub run_cwd: String,
    #[serde(default)]
    pub branch: Option<String>,
    #[serde(default)]
    pub task: String,
    #[serde(default)]
    pub started_at: i64,
    #[serde(default)]
    pub status: String,
}

fn stored_runs() -> Vec<StoredRun> {
    crate::home_var()
        .ok()
        .and_then(|h| std::fs::read_to_string(format!("{h}/.even/agents.json")).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

/// What a flight recording contributes: launch facts from its start event and
/// the diff stat from its end event.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct RecordingInfo {
    pub agent: Option<String>,
    pub task: Option<String>,
    pub cwd: Option<String>,
    pub branch: Option<String>,
    pub base: Option<String>,
    pub start_ts: Option<i64>,
    pub end_ts: Option<i64>,
    pub diff: Option<Diff>,
}

/// Parse a flight-recorder JSONL timeline (recorder.rs owns the format; this is
/// a tolerant read-only consumer).
pub(crate) fn parse_recording(text: &str) -> RecordingInfo {
    let mut info = RecordingInfo::default();
    for line in text.lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        let s = |k: &str| v.get(k).and_then(|x| x.as_str()).map(|x| x.to_string());
        match v.get("kind").and_then(|k| k.as_str()) {
            Some("start") if info.start_ts.is_none() => {
                info.agent = s("agent");
                info.task = s("task");
                info.cwd = s("cwd");
                info.branch = s("branch");
                info.base = s("base");
                info.start_ts = v.get("ts").and_then(|t| t.as_i64());
            }
            Some("end") => {
                info.end_ts = v.get("ts").and_then(|t| t.as_i64());
                info.diff = v.get("diff").and_then(|d| {
                    Some(Diff {
                        files: d.get("files")?.as_u64()?,
                        insertions: d.get("insertions").and_then(|x| x.as_u64()).unwrap_or(0),
                        deletions: d.get("deletions").and_then(|x| x.as_u64()).unwrap_or(0),
                    })
                });
            }
            _ => {}
        }
    }
    info
}

fn read_recording(run_id: &str) -> Option<RecordingInfo> {
    // Same character policy as recorder::recording_path, kept local.
    if run_id.is_empty() || !run_id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_') {
        return None;
    }
    let h = crate::home_var().ok()?;
    let text = std::fs::read_to_string(format!("{h}/.even/recordings/{run_id}.jsonl")).ok()?;
    Some(parse_recording(&text))
}

// ---------- recording an outcome ----------

/// Gather git facts for a finished run and append its outcome record.
/// Synchronous (headless calls it inline before the process exits); UI hooks
/// wrap it in a thread via note_run_end.
#[allow(clippy::too_many_arguments)]
fn record_outcome(run: &StoredRun, reason: &str, exit_error: bool, timed_out: bool, source: &str) {
    let ended_at = now_ms();
    let head_sha = git_out(&run.run_cwd, &["rev-parse", "HEAD"]);
    // Base = the sha the run started from: the flight recording's start event
    // when there is one, else the fork point of an isolated worktree vs the repo.
    let base = read_recording(&run.run_id).and_then(|r| r.base).or_else(|| {
        if run.run_cwd != run.repo_cwd {
            let repo_head = git_out(&run.repo_cwd, &["rev-parse", "HEAD"])?;
            git_out(&run.run_cwd, &["merge-base", "HEAD", &repo_head])
        } else {
            None
        }
    });
    let commits_ahead = base
        .as_ref()
        .and_then(|b| git_out(&run.run_cwd, &["rev-list", "--count", &format!("{b}..HEAD")]))
        .and_then(|s| s.parse::<u64>().ok())
        .unwrap_or(0);
    let diff = base
        .as_ref()
        .and_then(|b| git_out(&run.run_cwd, &["diff", "--shortstat", b]))
        .map(|o| parse_shortstat(&o));
    // Merged means an ISOLATED run's commits reached the repo's history. A
    // non-isolated run commits straight into the repo, which stays "committed".
    let merged = run.run_cwd != run.repo_cwd
        && commits_ahead > 0
        && head_sha.as_ref().map(|h| is_ancestor(&run.repo_cwd, h)).unwrap_or(false);
    let facts = EndFacts { timed_out, exit_error, merged, commits_ahead, diff };
    let d = diff.unwrap_or_default();
    append_record(&RunOutcome {
        run_id: run.run_id.clone(),
        agent_id: run.agent_id.clone(),
        folder: run.repo_cwd.clone(),
        task: run.task.clone(),
        started_at: run.started_at,
        ended_at,
        duration_ms: (ended_at - run.started_at - crate::gates::waited_ms(&run.run_id, "", run.started_at, ended_at)).max(0),
        result: classify(&facts).to_string(),
        reason: reason.to_string(),
        files: d.files,
        insertions: d.insertions,
        deletions: d.deletions,
        commits: commits_ahead,
        branch: run.branch.clone(),
        head_sha,
        source: source.to_string(),
    });
}

/// UI hook: a run just ended (stop, pane exit, or restart reconciliation).
/// Reads the persisted run record back from ~/.even/agents.json, so callers
/// only pass the id, and never blocks the caller on git.
pub(crate) fn note_run_end(run_id: &str, reason: &str) {
    let (run_id, reason) = (run_id.to_string(), reason.to_string());
    std::thread::spawn(move || {
        if let Some(run) = stored_runs().into_iter().find(|r| r.run_id == run_id) {
            record_outcome(&run, &reason, false, false, "ui");
        }
    });
}

/// Headless hook: runs inline (the CLI process exits right after, so a
/// background thread could be killed mid-write).
#[allow(clippy::too_many_arguments)]
pub(crate) fn note_headless_end(
    run_id: &str,
    agent_id: &str,
    folder: &str,
    run_cwd: &str,
    branch: Option<String>,
    task: &str,
    started_at: i64,
    exit_code: i32,
    timed_out: bool,
) {
    let reason = if timed_out {
        "headless_timeout"
    } else if exit_code == 0 {
        "headless_ok"
    } else {
        "headless_failed"
    };
    let run = StoredRun {
        run_id: run_id.to_string(),
        agent_id: agent_id.to_string(),
        repo_cwd: folder.to_string(),
        run_cwd: run_cwd.to_string(),
        branch,
        task: task.to_string(),
        started_at,
        status: "ended".into(),
    };
    record_outcome(&run, reason, !timed_out && exit_code != 0, timed_out, "headless");
}

/// Discard hook: the user threw the run's worktree + branch away. If the work
/// was actually merged first, the record says merged; otherwise discarded.
/// Only reads the repo (the worktree is being deleted concurrently).
pub(crate) fn note_discarded(
    run_id: &str,
    agent_id: &str,
    folder: &str,
    task: &str,
    started_at: i64,
    branch: Option<String>,
) {
    let (run_id, agent_id, folder, task) =
        (run_id.to_string(), agent_id.to_string(), folder.to_string(), task.to_string());
    std::thread::spawn(move || {
        let existing = dedup(load_raw()).into_iter().find(|r| r.run_id == run_id);
        let mut rec = existing.unwrap_or(RunOutcome {
            run_id,
            agent_id,
            folder: folder.clone(),
            task,
            started_at,
            ended_at: now_ms(),
            duration_ms: 0,
            result: "unknown".into(),
            reason: String::new(),
            files: 0,
            insertions: 0,
            deletions: 0,
            commits: 0,
            branch,
            head_sha: None,
            source: "ui".into(),
        });
        let merged = rec.result == "merged"
            || (rec.commits > 0
                && rec.head_sha.as_ref().map(|h| is_ancestor(&folder, h)).unwrap_or(false));
        rec.result = if merged { "merged".into() } else { "discarded".into() };
        rec.reason = "discarded".into();
        append_record(&rec);
    });
}

// ---------- lazy merge detection ----------

/// A merge usually happens well after the run ends. On read, re-check the most
/// recent `committed` isolated runs against their repo's HEAD and upgrade the
/// ones whose commits have landed. Capped so a read never spawns unbounded git.
fn refresh_merged(recs: &mut [RunOutcome]) {
    let mut checked = 0;
    for rec in recs.iter_mut() {
        if checked >= 25 {
            break;
        }
        if rec.result != "committed" || rec.commits == 0 || rec.branch.is_none() {
            continue;
        }
        let Some(sha) = rec.head_sha.clone() else { continue };
        checked += 1;
        if is_ancestor(&rec.folder, &sha) {
            rec.result = "merged".into();
            rec.reason = "merge_detected".into();
            append_record(rec);
        }
    }
}

// ---------- backfill ----------

/// One AgentRun lifecycle event lifted out of the audit ledger.
pub(crate) struct LedgerAgentEvent {
    pub action: String,
    pub run_id: String,
    pub agent_id: Option<String>,
    pub folder: Option<String>,
    pub status: Option<String>,
    pub ts: i64,
}

fn ledger_agent_events(limit: usize) -> Vec<LedgerAgentEvent> {
    let Some(l) = crate::even_agents::audit::ledger() else {
        return Vec::new();
    };
    l.tail(limit)
        .into_iter()
        .filter_map(|e| match e.kind {
            EntryKind::AgentRun { action, run_id, agent_id, folder, status } => {
                Some(LedgerAgentEvent { action, run_id, agent_id, folder, status, ts: e.ts_unix_ms })
            }
            _ => None,
        })
        .collect()
}

/// Merge the three history sources into per-run outcome records. Pure, so the
/// pairing rules are unit-testable. Precedence per field: the persisted run
/// record, then the flight recording, then the ledger.
pub(crate) fn build_backfill(
    stored: &[StoredRun],
    events: &[LedgerAgentEvent],
    recordings: &HashMap<String, RecordingInfo>,
) -> Vec<RunOutcome> {
    // Ledger pass: launches carry agent + folder, run_ends carry status + end ts.
    struct LedgerRun {
        agent_id: Option<String>,
        folder: Option<String>,
        launch_ts: Option<i64>,
        end_ts: Option<i64>,
        end_status: Option<String>,
    }
    let mut ledger: HashMap<String, LedgerRun> = HashMap::new();
    for ev in events {
        let e = ledger.entry(ev.run_id.clone()).or_insert(LedgerRun {
            agent_id: None,
            folder: None,
            launch_ts: None,
            end_ts: None,
            end_status: None,
        });
        match ev.action.as_str() {
            "launch" => {
                e.agent_id = ev.agent_id.clone().or(e.agent_id.take());
                e.folder = ev.folder.clone().or(e.folder.take());
                e.launch_ts = Some(ev.ts);
            }
            "run_end" => {
                // Keep the LAST end (a resumed run ends more than once).
                e.end_ts = Some(ev.ts);
                e.end_status = ev.status.clone().or(e.end_status.take());
                e.agent_id = e.agent_id.take().or_else(|| ev.agent_id.clone());
                e.folder = e.folder.take().or_else(|| ev.folder.clone());
            }
            _ => {}
        }
    }

    let stored_by_id: HashMap<&str, &StoredRun> =
        stored.iter().map(|r| (r.run_id.as_str(), r)).collect();

    // Universe of run ids: ended stored runs, ledger runs, recordings.
    let mut ids: Vec<String> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for r in stored {
        if r.status == "ended" && seen.insert(r.run_id.clone()) {
            ids.push(r.run_id.clone());
        }
    }
    for id in ledger.keys() {
        if seen.insert(id.clone()) {
            ids.push(id.clone());
        }
    }
    for id in recordings.keys() {
        if seen.insert(id.clone()) {
            ids.push(id.clone());
        }
    }

    let mut out = Vec::new();
    for id in ids {
        let st = stored_by_id.get(id.as_str());
        let lg = ledger.get(&id);
        let rc = recordings.get(&id);
        // A stored run that is still live has no outcome yet; ledger-only or
        // recording-only runs are historical, so they are always included.
        if let Some(s) = st {
            if s.status != "ended" {
                continue;
            }
        }
        let agent_id = st
            .map(|s| s.agent_id.clone())
            .or_else(|| rc.and_then(|r| r.agent.clone()))
            .or_else(|| lg.and_then(|l| l.agent_id.clone()))
            .unwrap_or_else(|| "unknown".into());
        let folder = st
            .map(|s| s.repo_cwd.clone())
            .or_else(|| lg.and_then(|l| l.folder.clone()))
            .or_else(|| rc.and_then(|r| r.cwd.clone()))
            .unwrap_or_default();
        let task = st
            .map(|s| s.task.clone())
            .or_else(|| rc.and_then(|r| r.task.clone()))
            .unwrap_or_default();
        let started_at = st
            .map(|s| s.started_at)
            .filter(|t| *t > 0)
            .or_else(|| rc.and_then(|r| r.start_ts))
            .or_else(|| lg.and_then(|l| l.launch_ts))
            .unwrap_or(0);
        let ended_at = lg
            .and_then(|l| l.end_ts)
            .or_else(|| rc.and_then(|r| r.end_ts))
            .unwrap_or(started_at);
        let diff = rc.and_then(|r| r.diff);
        let status = lg.and_then(|l| l.end_status.as_deref());
        let facts = EndFacts {
            timed_out: status == Some("timeout"),
            exit_error: matches!(status, Some("failed") | Some("spawn_failed")),
            merged: false,
            commits_ahead: 0,
            diff,
        };
        let d = diff.unwrap_or_default();
        out.push(RunOutcome {
            run_id: id,
            agent_id,
            folder,
            task,
            started_at,
            ended_at,
            duration_ms: (ended_at - started_at).max(0),
            result: classify(&facts).to_string(),
            reason: "backfill".into(),
            files: d.files,
            insertions: d.insertions,
            deletions: d.deletions,
            commits: 0,
            branch: st.and_then(|s| s.branch.clone()).or_else(|| rc.and_then(|r| r.branch.clone())),
            head_sha: None,
            source: "backfill".into(),
        });
    }
    out.sort_by(|a, b| a.ended_at.cmp(&b.ended_at));
    out
}

/// For backfilled runs whose branch still exists, resolve real git facts
/// (commits, diff, merged) that the pure pass could not know. Capped.
fn enrich_backfill(recs: &mut [RunOutcome]) {
    let mut checked = 0;
    for rec in recs.iter_mut().rev() {
        if checked >= 50 {
            break;
        }
        if !matches!(rec.result.as_str(), "committed" | "clean" | "unknown") || rec.folder.is_empty() {
            continue;
        }
        let Some(branch) = rec.branch.clone() else { continue };
        let Some(sha) = git_out(&rec.folder, &["rev-parse", "--verify", &format!("refs/heads/{branch}")])
        else {
            continue;
        };
        checked += 1;
        let head = git_out(&rec.folder, &["rev-parse", "HEAD"]);
        let base = head.as_ref().and_then(|h| git_out(&rec.folder, &["merge-base", &sha, h]));
        let commits = base
            .as_ref()
            .and_then(|b| git_out(&rec.folder, &["rev-list", "--count", &format!("{b}..{sha}")]))
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0);
        if let Some(b) = &base {
            if let Some(out) = git_out(&rec.folder, &["diff", "--shortstat", b, &sha]) {
                let d = parse_shortstat(&out);
                rec.files = d.files;
                rec.insertions = d.insertions;
                rec.deletions = d.deletions;
            }
        }
        rec.commits = commits;
        rec.head_sha = Some(sha.clone());
        if commits > 0 {
            rec.result = if is_ancestor(&rec.folder, &sha) { "merged".into() } else { "committed".into() };
        }
    }
}

/// Build the store once from existing history (audit ledger + agents.json +
/// flight recordings). The empty file marks backfill as done.
fn ensure_backfill() {
    let Some(p) = store_path() else { return };
    if p.exists() {
        return;
    }
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    // Mark done first so a concurrent call cannot double-backfill.
    if std::fs::OpenOptions::new().create_new(true).write(true).open(&p).is_err() {
        return;
    }
    let stored = stored_runs();
    let events = ledger_agent_events(4000);
    let mut recordings: HashMap<String, RecordingInfo> = HashMap::new();
    if let Ok(home) = crate::home_var() {
        if let Ok(rd) = std::fs::read_dir(format!("{home}/.even/recordings")) {
            for ent in rd.flatten() {
                let name = ent.file_name().to_string_lossy().to_string();
                if let Some(id) = name.strip_suffix(".jsonl") {
                    if let Ok(text) = std::fs::read_to_string(ent.path()) {
                        recordings.insert(id.to_string(), parse_recording(&text));
                    }
                }
            }
        }
    }
    let mut recs = build_backfill(&stored, &events, &recordings);
    enrich_backfill(&mut recs);
    for r in &recs {
        append_record(r);
    }
}

// ---------- command ----------

/// All outcome records, one per run, newest first. Runs the one-time backfill
/// and lazy merge detection. Async so the git work stays off the main thread.
#[tauri::command]
pub async fn scoreboard_runs() -> Vec<RunOutcome> {
    ensure_backfill();
    let mut recs = dedup(load_raw());
    refresh_merged(&mut recs);
    recs
}

// ---------- tests ----------

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(run_id: &str, result: &str, ended_at: i64) -> RunOutcome {
        RunOutcome {
            run_id: run_id.into(),
            agent_id: "claude".into(),
            folder: "/repo".into(),
            task: "t".into(),
            started_at: 0,
            ended_at,
            duration_ms: ended_at,
            result: result.into(),
            reason: "stopped".into(),
            files: 0,
            insertions: 0,
            deletions: 0,
            commits: 0,
            branch: None,
            head_sha: None,
            source: "ui".into(),
        }
    }

    #[test]
    fn classify_precedence() {
        // Process death beats tree state.
        assert_eq!(classify(&EndFacts { timed_out: true, ..Default::default() }), "timeout");
        assert_eq!(
            classify(&EndFacts { timed_out: true, exit_error: true, ..Default::default() }),
            "timeout"
        );
        assert_eq!(classify(&EndFacts { exit_error: true, commits_ahead: 3, ..Default::default() }), "error");
        // Merged beats committed.
        assert_eq!(classify(&EndFacts { merged: true, commits_ahead: 2, ..Default::default() }), "merged");
        assert_eq!(classify(&EndFacts { commits_ahead: 1, ..Default::default() }), "committed");
        // Uncommitted edits still count as produced work.
        assert_eq!(
            classify(&EndFacts {
                diff: Some(Diff { files: 2, insertions: 5, deletions: 1 }),
                ..Default::default()
            }),
            "committed"
        );
        assert_eq!(classify(&EndFacts { diff: Some(Diff::default()), ..Default::default() }), "clean");
        assert_eq!(classify(&EndFacts::default()), "unknown");
    }

    #[test]
    fn shortstat_parses() {
        assert_eq!(
            parse_shortstat(" 3 files changed, 120 insertions(+), 7 deletions(-)"),
            Diff { files: 3, insertions: 120, deletions: 7 }
        );
        assert_eq!(
            parse_shortstat("1 file changed, 1 insertion(+)"),
            Diff { files: 1, insertions: 1, deletions: 0 }
        );
        assert_eq!(
            parse_shortstat("2 files changed, 4 deletions(-)"),
            Diff { files: 2, insertions: 0, deletions: 4 }
        );
        assert_eq!(parse_shortstat(""), Diff::default());
    }

    #[test]
    fn dedup_last_wins_but_discard_sticks() {
        let out = dedup(vec![rec("run-1", "committed", 10), rec("run-1", "merged", 20)]);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].result, "merged");

        // A late classifier write must not resurrect a discarded run.
        let out = dedup(vec![rec("run-1", "discarded", 10), rec("run-1", "committed", 20)]);
        assert_eq!(out[0].result, "discarded");

        // But a merge upgrade may.
        let out = dedup(vec![rec("run-1", "discarded", 10), rec("run-1", "merged", 20)]);
        assert_eq!(out[0].result, "merged");
    }

    #[test]
    fn dedup_sorts_newest_first() {
        let out = dedup(vec![rec("a", "clean", 5), rec("b", "clean", 50), rec("c", "clean", 20)]);
        let ids: Vec<&str> = out.iter().map(|r| r.run_id.as_str()).collect();
        assert_eq!(ids, vec!["b", "c", "a"]);
    }

    #[test]
    fn recording_parse_reads_start_and_end() {
        let text = concat!(
            r#"{"kind":"start","ts":100,"agent":"claude","identity":"claude-agent-1","task":"fix bug","cwd":"/wt","branch":"even/agent-1","base":"abc123"}"#,
            "\n",
            r#"{"kind":"term","ts":150,"data":"hi"}"#,
            "\n",
            r#"{"kind":"end","ts":900,"status":"ended","reason":"stopped","diff":{"files":2,"insertions":10,"deletions":3}}"#,
            "\n"
        );
        let info = parse_recording(text);
        assert_eq!(info.agent.as_deref(), Some("claude"));
        assert_eq!(info.task.as_deref(), Some("fix bug"));
        assert_eq!(info.base.as_deref(), Some("abc123"));
        assert_eq!(info.start_ts, Some(100));
        assert_eq!(info.end_ts, Some(900));
        assert_eq!(info.diff, Some(Diff { files: 2, insertions: 10, deletions: 3 }));
        // Garbage lines are skipped, empty input yields an empty info.
        assert_eq!(parse_recording("not json\n"), RecordingInfo::default());
    }

    fn ev(action: &str, run_id: &str, status: Option<&str>, ts: i64) -> LedgerAgentEvent {
        LedgerAgentEvent {
            action: action.into(),
            run_id: run_id.into(),
            agent_id: Some("codex".into()),
            folder: Some("/repo".into()),
            status: status.map(|s| s.into()),
            ts,
        }
    }

    #[test]
    fn backfill_pairs_ledger_launch_and_end() {
        let events = vec![ev("launch", "run-7", None, 1000), ev("run_end", "run-7", Some("ended"), 5000)];
        let out = build_backfill(&[], &events, &HashMap::new());
        assert_eq!(out.len(), 1);
        let r = &out[0];
        assert_eq!(r.run_id, "run-7");
        assert_eq!(r.agent_id, "codex");
        assert_eq!(r.folder, "/repo");
        assert_eq!(r.started_at, 1000);
        assert_eq!(r.ended_at, 5000);
        assert_eq!(r.duration_ms, 4000);
        // No diff data anywhere: honest "unknown", never a fake result.
        assert_eq!(r.result, "unknown");
        assert_eq!(r.source, "backfill");
    }

    #[test]
    fn backfill_classifies_headless_statuses() {
        let events = vec![
            ev("launch", "ci-1", None, 0),
            ev("run_end", "ci-1", Some("timeout"), 100),
            ev("launch", "ci-2", None, 0),
            ev("run_end", "ci-2", Some("failed"), 100),
            ev("launch", "ci-3", None, 0),
            ev("run_end", "ci-3", Some("spawn_failed"), 100),
        ];
        let out = build_backfill(&[], &events, &HashMap::new());
        let by_id: HashMap<&str, &str> =
            out.iter().map(|r| (r.run_id.as_str(), r.result.as_str())).collect();
        assert_eq!(by_id["ci-1"], "timeout");
        assert_eq!(by_id["ci-2"], "error");
        assert_eq!(by_id["ci-3"], "error");
    }

    #[test]
    fn backfill_prefers_stored_fields_and_recording_diff() {
        let stored = vec![StoredRun {
            run_id: "run-9".into(),
            agent_id: "claude".into(),
            repo_cwd: "/repo".into(),
            run_cwd: "/wt".into(),
            branch: Some("even/agent-9".into()),
            task: "build the thing".into(),
            started_at: 2000,
            status: "ended".into(),
        }];
        let events = vec![ev("launch", "run-9", None, 1999), ev("run_end", "run-9", Some("ended"), 9000)];
        let mut recordings = HashMap::new();
        recordings.insert(
            "run-9".to_string(),
            RecordingInfo {
                diff: Some(Diff { files: 4, insertions: 40, deletions: 2 }),
                end_ts: Some(8000),
                ..Default::default()
            },
        );
        let out = build_backfill(&stored, &events, &recordings);
        assert_eq!(out.len(), 1);
        let r = &out[0];
        // Stored fields win, ledger supplies the end ts, recording the diff.
        assert_eq!(r.agent_id, "claude");
        assert_eq!(r.task, "build the thing");
        assert_eq!(r.started_at, 2000);
        assert_eq!(r.ended_at, 9000);
        assert_eq!(r.result, "committed");
        assert_eq!((r.files, r.insertions, r.deletions), (4, 40, 2));
        assert_eq!(r.branch.as_deref(), Some("even/agent-9"));
    }

    #[test]
    fn backfill_skips_live_stored_runs() {
        let stored = vec![StoredRun {
            run_id: "run-3".into(),
            agent_id: "claude".into(),
            repo_cwd: "/repo".into(),
            run_cwd: "/repo".into(),
            branch: None,
            task: "t".into(),
            started_at: 1,
            status: "live".into(),
        }];
        let events = vec![ev("launch", "run-3", None, 1)];
        let out = build_backfill(&stored, &events, &HashMap::new());
        assert!(out.is_empty());
    }

    fn sandbox(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("even-scoreboard-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("HOME", &dir);
        dir
    }

    fn git(cwd: &std::path::Path, args: &[&str]) {
        let ok = crate::proc::git()
            .arg("-C")
            .arg(cwd)
            .args(["-c", "user.email=t@t", "-c", "user.name=t", "-c", "commit.gpgsign=false"])
            .args(args)
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false);
        assert!(ok, "git {args:?} failed in {cwd:?}");
    }

    #[test]
    fn end_to_end_ui_outcome_then_merge_detection() {
        let _env = crate::test_env_lock(); // serialize HOME mutation across tests
        let home = sandbox("e2e");

        // A repo with one commit, and an isolated worktree where the "agent"
        // commits one change (the exact shape of an isolated UI/headless run).
        let repo = home.join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "main"]);
        std::fs::write(repo.join("a.txt"), "one\n").unwrap();
        git(&repo, &["add", "."]);
        git(&repo, &["commit", "-q", "-m", "init"]);
        let wt = home.join("wt");
        git(&repo, &["worktree", "add", "-q", "-b", "even/agent-1", wt.to_str().unwrap()]);
        std::fs::write(wt.join("b.txt"), "two\nthree\n").unwrap();
        git(&wt, &["add", "."]);
        git(&wt, &["commit", "-q", "-m", "agent work"]);

        let run = StoredRun {
            run_id: "run-1".into(),
            agent_id: "claude".into(),
            repo_cwd: repo.to_string_lossy().into_owned(),
            run_cwd: wt.to_string_lossy().into_owned(),
            branch: Some("even/agent-1".into()),
            task: "add b".into(),
            started_at: 5,
            status: "ended".into(),
        };
        record_outcome(&run, "stopped", false, false, "ui");

        let recs = dedup(load_raw());
        assert_eq!(recs.len(), 1);
        let r = &recs[0];
        assert_eq!(r.result, "committed");
        assert_eq!(r.commits, 1);
        assert_eq!(r.files, 1);
        assert!(r.insertions >= 2);
        assert!(r.head_sha.is_some());
        assert_eq!(r.agent_id, "claude");
        assert!(r.duration_ms >= 0);

        // The user merges the branch later: the next read upgrades the record.
        git(&repo, &["merge", "-q", "--no-edit", "even/agent-1"]);
        let mut recs = dedup(load_raw());
        refresh_merged(&mut recs);
        assert_eq!(recs[0].result, "merged");
        assert_eq!(recs[0].reason, "merge_detected");
        // And the upgrade was persisted, so a fresh read agrees without git.
        assert_eq!(dedup(load_raw())[0].result, "merged");

        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn ensure_backfill_builds_store_once() {
        let _env = crate::test_env_lock();
        let home = sandbox("backfill");
        let even = home.join(".even");
        std::fs::create_dir_all(even.join("recordings")).unwrap();
        std::fs::write(
            even.join("agents.json"),
            r#"[{"run_id":"run-2","pane_id":"agent-2","agent_id":"codex","identity":"codex-agent-2",
                "repo_cwd":"/repo","run_cwd":"/wt","worktree":"/wt","branch":"even/agent-2",
                "task":"old work","claim_id":1,"started_at":100,"status":"ended"}]"#,
        )
        .unwrap();
        std::fs::write(
            even.join("recordings/run-2.jsonl"),
            concat!(
                r#"{"kind":"start","ts":100,"agent":"codex","task":"old work","cwd":"/wt","branch":"even/agent-2","base":"abc"}"#,
                "\n",
                r#"{"kind":"end","ts":700,"status":"ended","reason":"stopped","diff":{"files":1,"insertions":2,"deletions":0}}"#,
                "\n"
            ),
        )
        .unwrap();

        ensure_backfill();
        let recs = dedup(load_raw());
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0].run_id, "run-2");
        assert_eq!(recs[0].result, "committed");
        assert_eq!(recs[0].source, "backfill");
        assert_eq!(recs[0].ended_at, 700);

        // Second call is a no-op: the store file itself is the done marker.
        ensure_backfill();
        assert_eq!(dedup(load_raw()).len(), 1);

        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn backfill_clean_recording_diff_is_clean() {
        let mut recordings = HashMap::new();
        recordings.insert(
            "run-4".to_string(),
            RecordingInfo {
                agent: Some("opencode".into()),
                cwd: Some("/repo".into()),
                start_ts: Some(10),
                end_ts: Some(20),
                diff: Some(Diff::default()),
                ..Default::default()
            },
        );
        let out = build_backfill(&[], &[], &recordings);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].result, "clean");
        assert_eq!(out[0].agent_id, "opencode");
    }
}
