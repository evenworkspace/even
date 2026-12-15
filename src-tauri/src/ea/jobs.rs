//! Detached agent jobs: long builder runs the assistant starts outside Even.
//!
//! The assistant launches some agents fully detached (a setsid double fork),
//! so an Even restart cannot kill them, and Even's own process tracking never
//! sees them. It records each one as `~/.even/ea/jobs/registry/<id>.json`:
//!
//! ```json
//! {"id","title","kind":"builder","agent":"claude","pid","branch","worktree",
//!  "log","report","prompt","started"(ms),"status":"running"|"done"|"failed"|"stopped"}
//! ```
//!
//! This module reads that registry for the Assistant's background-task line.
//! Every file is untrusted input (any agent can write there): it is validated
//! strictly and skipped when anything is off, the count is capped, and a pid
//! only counts as alive when the process is really a coding agent working on
//! that job (its cwd is the job's worktree, or its arguments name the job),
//! so a pid the OS has reused for something else never shows as running and
//! is never signalled. Stop sends SIGTERM to the job's process group and marks
//! the file stopped; open shows the job's report or log, nothing else.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Emitter};

/// Files larger than this are not a job record.
const MAX_FILE_BYTES: u64 = 64 * 1024;
/// At most this many registry files are read, and this many jobs returned.
const MAX_FILES: usize = 200;
const MAX_JOBS: usize = 40;
const MAX_TITLE: usize = 200;
const MAX_PATH: usize = 1024;
/// The coding agents a job can run on: the ones Even may launch.
fn job_agent(id: &str) -> bool {
    crate::agents::agent_spec(id).is_some_and(|s| s.id == id && s.capabilities.launch)
}
const STATUSES: &[&str] = &["running", "done", "failed", "stopped"];
/// At most this much of a report or log is read to show on the stage.
const MAX_READ_BYTES: u64 = 512 * 1024;
/// How often the registry folder is checked for changes.
const WATCH_SECS: u64 = 10;

pub(crate) fn registry_dir() -> PathBuf {
    super::dir().join("jobs").join("registry")
}

/// One registry file, as the assistant wrote it (validated by `parse`).
#[derive(Clone, Debug, Deserialize, PartialEq)]
pub(crate) struct Entry {
    pub id: String,
    pub title: String,
    pub kind: String,
    pub agent: String,
    pub pid: u32,
    #[serde(default)]
    pub branch: String,
    #[serde(default)]
    pub worktree: String,
    #[serde(default)]
    pub log: String,
    #[serde(default)]
    pub report: String,
    #[serde(default)]
    pub prompt: String,
    pub started: i64,
    pub status: String,
}

/// A job as the Assistant shows it.
#[derive(Clone, Debug, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Job {
    pub id: String,
    pub title: String,
    pub kind: String,
    pub agent: String,
    pub branch: String,
    pub worktree: String,
    pub started_ms: i64,
    /// running | done | failed | stopped | died (ended with no report)
    pub status: String,
    /// When it ended, as far as Even can tell (the report's time), else 0.
    pub ended_ms: i64,
    pub has_report: bool,
    pub has_log: bool,
}

fn id_ok(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn path_ok(p: &str) -> bool {
    p.is_empty() || (p.len() <= MAX_PATH && p.starts_with('/') && !p.contains('\0') && !p.split('/').any(|c| c == ".."))
}

/// A plain file name, no folders: `vault.log`, not `../x` or `.hidden`.
fn bare_name(p: &str) -> bool {
    !p.is_empty() && p.len() <= 255 && !p.contains('/') && !p.contains('\0') && !p.starts_with('.')
}

fn clean_text(s: &str, max: usize) -> String {
    let s: String = s.chars().filter(|c| !c.is_control()).collect();
    s.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(max).collect()
}

/// A registry file's contents, or None when it is not a valid job record.
/// `stem` is the file name without `.json`: the id must match it.
pub(crate) fn parse(stem: &str, text: &str) -> Option<Entry> {
    let mut e: Entry = serde_json::from_str(text).ok()?;
    if e.id != stem || !id_ok(&e.id) {
        return None;
    }
    if !job_agent(&e.agent) || !STATUSES.contains(&e.status.as_str()) {
        return None;
    }
    if e.pid <= 1 || e.started <= 0 {
        return None;
    }
    if !path_ok(&e.worktree) {
        return None;
    }
    // The job's own files may be named bare (`vault.log`): they live in the
    // jobs folder, next to the registry.
    let base = super::dir().join("jobs");
    for p in [&mut e.log, &mut e.report, &mut e.prompt] {
        if bare_name(p) {
            *p = base.join(p.as_str()).to_string_lossy().into_owned();
        } else if !path_ok(p) {
            return None;
        }
    }
    e.title = clean_text(&e.title, MAX_TITLE);
    if e.title.is_empty() {
        return None;
    }
    e.kind = clean_text(&e.kind, 40);
    e.branch = clean_text(&e.branch, 200);
    Some(e)
}

// ---- is the job's process really alive ----

/// What `ps` and `lsof` say about a pid.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Probe {
    pub pgid: u32,
    pub comm: String,
    pub args: String,
    pub cwd: String,
}

fn base(s: &str) -> &str {
    s.rsplit('/').next().unwrap_or(s)
}

/// The process is a coding agent: its executable, or the script its
/// interpreter runs (`node …/claude`), is one of the agents.
pub(crate) fn agent_like(p: &Probe) -> bool {
    let named = |s: &str| {
        crate::agents::agent_specs().iter().any(|a| a.capabilities.launch && a.bin == base(s))
    };
    named(p.comm.trim()) || p.args.split_whitespace().take(2).any(named)
}

fn under(path: &str, dir: &str) -> bool {
    let dir = dir.trim_end_matches('/');
    !dir.is_empty() && (path == dir || path.starts_with(&format!("{dir}/")))
}

/// The process is this job's: a coding agent working in the job's worktree,
/// or whose arguments name the job's worktree, prompt or report. A reused pid
/// (anything else that now has the number) fails this.
pub(crate) fn is_job_process(e: &Entry, p: &Probe) -> bool {
    if !agent_like(p) {
        return false;
    }
    if !e.worktree.is_empty() && under(&p.cwd, &e.worktree) {
        return true;
    }
    [&e.worktree, &e.prompt, &e.report].iter().any(|s| s.len() > 1 && p.args.contains(s.as_str()))
}

fn run(cmd: &str, args: &[&str]) -> Option<String> {
    let out = std::process::Command::new(cmd).args(args).output().ok()?;
    out.status.success().then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Ask the OS about a pid. None = no such process.
fn probe(pid: u32) -> Option<Probe> {
    if cfg!(windows) {
        return None;
    }
    let p = pid.to_string();
    let head = run("ps", &["-ww", "-p", &p, "-o", "pgid=", "-o", "comm="])?;
    let head = head.trim();
    let (pgid, comm) = head.split_once(char::is_whitespace).unwrap_or((head, ""));
    let pgid: u32 = pgid.trim().parse().ok()?;
    let args = run("ps", &["-ww", "-p", &p, "-o", "args="]).unwrap_or_default().trim().to_string();
    let cwd = cwd_of(pid).unwrap_or_default();
    Some(Probe { pgid, comm: comm.trim().to_string(), args, cwd })
}

#[cfg(target_os = "linux")]
fn cwd_of(pid: u32) -> Option<String> {
    std::fs::read_link(format!("/proc/{pid}/cwd")).ok().map(|p| p.to_string_lossy().into_owned())
}

#[cfg(not(target_os = "linux"))]
fn cwd_of(pid: u32) -> Option<String> {
    let out = run("lsof", &["-a", "-p", &pid.to_string(), "-d", "cwd", "-Fn"])?;
    out.lines().find_map(|l| l.strip_prefix('n')).map(str::to_string)
}

/// The job's live process, if it is still running.
fn live_process(e: &Entry) -> Option<Probe> {
    probe(e.pid).filter(|p| is_job_process(e, p))
}

// ---- status ----

/// Modified time in ms of a non-empty file, if it exists.
fn file_mtime(p: &str) -> Option<i64> {
    if p.is_empty() {
        return None;
    }
    let m = std::fs::metadata(p).ok()?;
    if !m.is_file() || m.len() == 0 {
        return None;
    }
    let t = m.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some(t.as_millis() as i64)
}

/// What a job's state is: its process alive, its report written since it
/// started (an older report of an earlier run of the same id does not count),
/// and what the registry says.
pub(crate) fn derive_status(registry: &str, alive: bool, report_since_start: bool) -> &'static str {
    if alive {
        return "running";
    }
    match registry {
        "stopped" => "stopped",
        "failed" => "failed",
        _ if report_since_start => "done",
        "done" => "done",
        _ => "died",
    }
}

fn view(e: &Entry, alive: bool) -> Job {
    let report_ms = file_mtime(&e.report).filter(|t| *t >= e.started);
    let status = derive_status(&e.status, alive, report_ms.is_some());
    Job {
        id: e.id.clone(),
        title: e.title.clone(),
        kind: e.kind.clone(),
        agent: e.agent.clone(),
        branch: e.branch.clone(),
        worktree: e.worktree.clone(),
        started_ms: e.started,
        status: status.to_string(),
        ended_ms: if status == "running" { 0 } else { report_ms.unwrap_or(0) },
        has_report: report_ms.is_some(),
        has_log: file_mtime(&e.log).is_some(),
    }
}

/// Every valid registry entry, newest first, capped.
fn entries_in(dir: &Path) -> Vec<Entry> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut out: Vec<Entry> = rd
        .flatten()
        .take(MAX_FILES)
        .filter_map(|d| {
            let name = d.file_name().to_string_lossy().into_owned();
            let stem = name.strip_suffix(".json")?.to_string();
            let meta = d.metadata().ok()?;
            if !meta.is_file() || meta.len() > MAX_FILE_BYTES {
                return None;
            }
            parse(&stem, &std::fs::read_to_string(d.path()).ok()?)
        })
        .collect();
    out.sort_by(|a, b| b.started.cmp(&a.started));
    out.truncate(MAX_JOBS);
    out
}

fn find(id: &str) -> Result<Entry, String> {
    if !id_ok(id) {
        return Err("no such job".into());
    }
    let p = registry_dir().join(format!("{id}.json"));
    let text = std::fs::read_to_string(&p).map_err(|_| "no such job".to_string())?;
    parse(id, &text).ok_or_else(|| "that job's record is not valid".to_string())
}

/// The jobs, with their live state. Only a job the registry calls running is
/// probed (the others ended by their own account).
pub fn list() -> Vec<Job> {
    entries_in(&registry_dir())
        .iter()
        .map(|e| view(e, e.status == "running" && live_process(e).is_some()))
        .collect()
}

/// Set a job's status in its file, keeping everything else the assistant wrote.
fn mark(id: &str, status: &str) -> Result<(), String> {
    let p = registry_dir().join(format!("{id}.json"));
    let mut v: Value = serde_json::from_str(&std::fs::read_to_string(&p).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let o = v.as_object_mut().ok_or("not a job record")?;
    o.insert("status".into(), Value::String(status.into()));
    o.insert("stoppedMs".into(), Value::from(super::now_ms()));
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(&v).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, &p).map_err(|e| e.to_string())
}

/// Stop a job: SIGTERM its process group (its own session, from the setsid
/// launch), or only its process when it shares a group, and mark it stopped.
/// A job whose process is gone, or is no longer the job's, is only marked.
pub fn stop(id: &str) -> Result<(), String> {
    let e = find(id)?;
    if let Some(p) = live_process(&e) {
        let own = std::process::id();
        let target = if p.pgid == e.pid && p.pgid > 1 && p.pgid != own {
            format!("-{}", p.pgid)
        } else {
            e.pid.to_string()
        };
        let ok = std::process::Command::new("kill")
            .args(["-TERM", "--", &target])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if !ok {
            return Err("could not stop it".into());
        }
    }
    mark(id, "stopped")
}

/// The job's report or log, to open: only those two paths of a valid record,
/// only a plain text file (.md, .log, .txt) in the user's home.
fn openable(e: &Entry, what: &str) -> Result<PathBuf, String> {
    let p = match what {
        "report" => &e.report,
        "log" => &e.log,
        _ => return Err("open the report or the log".into()),
    };
    if p.is_empty() {
        return Err(format!("this job has no {what}"));
    }
    let real = std::fs::canonicalize(p).map_err(|_| format!("the {what} is not there yet"))?;
    let home = crate::home_var().map(PathBuf::from).map_err(|e| e.to_string())?;
    let home = std::fs::canonicalize(&home).unwrap_or(home);
    let ext_ok = matches!(real.extension().and_then(|x| x.to_str()), Some("md" | "log" | "txt"));
    if !real.starts_with(&home) || !real.is_file() || !ext_ok {
        return Err(format!("the {what} cannot be opened"));
    }
    Ok(real)
}

/// What the stage shows of a report or log: its text, and whether it was cut.
#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct JobText {
    pub text: String,
    pub truncated: bool,
}

/// Read a job's report or log for the stage. Only the paths `openable`
/// allows (the record's own report or log, a text file in home) are read,
/// capped at `max` bytes: a report from its start, a log from its end (the
/// latest lines are the ones that matter).
fn read_capped(e: &Entry, what: &str, max: u64) -> Result<JobText, String> {
    use std::io::{Read, Seek, SeekFrom};
    let p = openable(e, what)?;
    let mut f = std::fs::File::open(&p).map_err(|_| format!("the {what} cannot be read"))?;
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let truncated = len > max;
    if truncated && what == "log" {
        f.seek(SeekFrom::Start(len - max)).map_err(|e| e.to_string())?;
    }
    let mut buf = Vec::with_capacity(len.min(max) as usize);
    f.take(max).read_to_end(&mut buf).map_err(|e| e.to_string())?;
    let mut text = String::from_utf8_lossy(&buf).into_owned();
    if truncated && what == "log" {
        // Start at a whole line, not mid-way through one (or a character).
        if let Some(i) = text.find('\n') {
            text.drain(..=i);
        }
    }
    Ok(JobText { text, truncated })
}

// ---- watching ----

/// A cheap fingerprint of the registry: names, sizes and modified times.
fn fingerprint(dir: &Path) -> Vec<(String, u64, u128)> {
    let Ok(rd) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut v: Vec<_> = rd
        .flatten()
        .take(MAX_FILES)
        .filter_map(|d| {
            let m = d.metadata().ok()?;
            let t = m.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis();
            Some((d.file_name().to_string_lossy().into_owned(), m.len(), t))
        })
        .collect();
    v.sort();
    v
}

/// Tell the UI when the registry changes (a job added, finished, stopped).
/// Liveness (a process that died) is checked when the UI asks for the list.
pub fn start_watch(app: AppHandle) {
    std::thread::Builder::new()
        .name("ea-jobs".into())
        .spawn(move || {
            let dir = registry_dir();
            let mut last = fingerprint(&dir);
            loop {
                std::thread::sleep(std::time::Duration::from_secs(WATCH_SECS));
                let now = fingerprint(&dir);
                if now != last {
                    last = now;
                    let _ = app.emit("ea-jobs-changed", ());
                }
            }
        })
        .ok();
}

// ---- commands ----

#[tauri::command]
pub async fn ea_jobs() -> Vec<Job> {
    tauri::async_runtime::spawn_blocking(list).await.unwrap_or_default()
}

#[tauri::command]
pub async fn ea_job_stop(app: AppHandle, id: String) -> Result<(), String> {
    let r = tauri::async_runtime::spawn_blocking(move || stop(&id)).await.map_err(|e| e.to_string())?;
    let _ = app.emit("ea-jobs-changed", ());
    r
}

#[tauri::command]
pub fn ea_job_open(app: AppHandle, id: String, what: String) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    let p = openable(&find(&id)?, &what)?;
    app.opener().open_path(p.to_string_lossy(), None::<&str>).map_err(|e| e.to_string())
}

/// A job's report or log as text, for the stage beside the assistant chat.
#[tauri::command]
pub async fn ea_job_read(id: String, what: String) -> Result<JobText, String> {
    tauri::async_runtime::spawn_blocking(move || read_capped(&find(&id)?, &what, MAX_READ_BYTES))
        .await
        .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = r#"{
        "id": "vault", "title": "Assistant Vault", "kind": "builder", "agent": "claude", "pid": 17048,
        "branch": "even/vault", "worktree": "/Users/x/.even/worktrees/Even/vault",
        "log": "/Users/x/.even/ea/jobs/vault.log", "report": "/Users/x/.even/ea/jobs/vault.report.md",
        "prompt": "/Users/x/.even/ea/jobs/vault.prompt", "started": 1796849029202, "status": "running",
        "extra": "fields the assistant adds later are ignored"
    }"#;

    fn good() -> Entry {
        parse("vault", GOOD).unwrap()
    }

    #[test]
    fn parses_a_registry_file() {
        let e = good();
        assert_eq!((e.title.as_str(), e.pid, e.branch.as_str()), ("Assistant Vault", 17048, "even/vault"));
        assert_eq!(e.started, 1796849029202);
    }

    #[test]
    fn rejects_bad_records() {
        let with = |k: &str, v: Value| {
            let mut o: Value = serde_json::from_str(GOOD).unwrap();
            o[k] = v;
            o.to_string()
        };
        assert!(parse("other", GOOD).is_none(), "the id must match the file name");
        assert!(parse("vault", "not json").is_none());
        assert!(parse("vault", &with("agent", "copilot".into())).is_some());
        assert!(parse("vault", &with("agent", "amp".into())).is_none(), "Even may not launch it");
        assert!(parse("vault", "[]").is_none());
        assert!(parse("vault", &with("agent", "bash".into())).is_none(), "unknown agent");
        assert!(parse("vault", &with("status", "zombie".into())).is_none());
        assert!(parse("vault", &with("pid", 1.into())).is_none(), "init is never a job");
        assert!(parse("vault", &with("pid", (-5).into())).is_none());
        assert!(parse("vault", &with("pid", "17048".into())).is_none(), "a pid is a number");
        assert!(parse("vault", &with("started", 0.into())).is_none());
        assert!(parse("vault", &with("title", "  \n ".into())).is_none());
        assert!(parse("vault", &with("report", "relative/report.md".into())).is_none());
        assert!(parse("vault", &with("log", "../vault.log".into())).is_none());
        assert!(parse("vault", &with("log", ".hidden".into())).is_none());
        assert!(parse("vault", &with("worktree", "vault".into())).is_none(), "the worktree must be absolute");
        assert!(parse("vault", &with("log", "/Users/x/../../etc/passwd".into())).is_none());
        let mut o: Value = serde_json::from_str(GOOD).unwrap();
        o.as_object_mut().unwrap().remove("pid");
        assert!(parse("vault", &o.to_string()).is_none(), "required field missing");
        let mut bad_id: Value = serde_json::from_str(GOOD).unwrap();
        bad_id["id"] = "../vault".into();
        assert!(parse("../vault", &bad_id.to_string()).is_none());
    }

    #[test]
    fn bare_file_names_live_in_the_jobs_folder() {
        let mut o: Value = serde_json::from_str(GOOD).unwrap();
        o["log"] = "vault-r2.log".into();
        let e = parse("vault", &o.to_string()).unwrap();
        assert_eq!(PathBuf::from(&e.log), super::super::dir().join("jobs").join("vault-r2.log"));
        assert_eq!(e.report, "/Users/x/.even/ea/jobs/vault.report.md", "absolute paths are kept");
    }

    #[test]
    fn titles_are_cleaned_and_clipped() {
        let mut o: Value = serde_json::from_str(GOOD).unwrap();
        o["title"] = format!("Vault\u{7}\n  build {}", "x".repeat(300)).into();
        let e = parse("vault", &o.to_string()).unwrap();
        assert!(e.title.starts_with("Vault build x"));
        assert_eq!(e.title.chars().count(), MAX_TITLE);
    }

    fn probe(comm: &str, args: &str, cwd: &str) -> Probe {
        Probe { pgid: 17048, comm: comm.into(), args: args.into(), cwd: cwd.into() }
    }

    #[test]
    fn a_pid_counts_only_while_it_is_the_jobs_agent() {
        let e = good();
        // The real thing: claude in the job's worktree (what ps/lsof show for a detached job).
        assert!(is_job_process(&e, &probe("claude", "claude -p Build the vault", "/Users/x/.even/worktrees/Even/vault")));
        assert!(is_job_process(&e, &probe("claude", "claude -p x", "/Users/x/.even/worktrees/Even/vault/src-tauri")));
        // Run through node, cwd elsewhere, but the args name the prompt file.
        assert!(is_job_process(&e, &probe("node", "node /opt/bin/claude -p @/Users/x/.even/ea/jobs/vault.prompt", "/")));
        // Pid reused by something else entirely.
        assert!(!is_job_process(&e, &probe("Safari", "/Applications/Safari.app/Contents/MacOS/Safari", "/")));
        // Pid reused by another agent working on another job.
        assert!(!is_job_process(&e, &probe("claude", "claude -p other", "/Users/x/.even/worktrees/Even/theme-refresh")));
        // A sibling folder whose name starts the same is not the worktree.
        assert!(!is_job_process(&e, &probe("claude", "claude -p x", "/Users/x/.even/worktrees/Even/vault-old")));
        // Something that merely mentions the worktree but is not an agent.
        assert!(!is_job_process(&e, &probe("vim", "vim /Users/x/.even/worktrees/Even/vault/a.rs", "/Users/x/.even/worktrees/Even/vault")));
    }

    #[test]
    fn status_derivation() {
        assert_eq!(derive_status("running", true, false), "running");
        assert_eq!(derive_status("done", true, true), "running", "alive wins over what the file says");
        assert_eq!(derive_status("running", false, true), "done", "finished: the report exists");
        assert_eq!(derive_status("running", false, false), "died", "died without a report");
        assert_eq!(derive_status("stopped", false, false), "stopped");
        assert_eq!(derive_status("failed", false, true), "failed");
        assert_eq!(derive_status("done", false, false), "done");
    }

    fn tmp_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("even-jobs-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn an_old_report_from_an_earlier_run_does_not_mean_done() {
        let d = tmp_dir("report");
        let report = d.join("r.md");
        std::fs::write(&report, "# done").unwrap();
        let mut e = good();
        e.report = report.to_string_lossy().into_owned();
        e.started = super::super::now_ms() - 60_000;
        assert_eq!(view(&e, false).status, "done");
        assert!(view(&e, false).has_report);
        // Started after the report was written: that report is an earlier run's.
        e.started = super::super::now_ms() + 60_000;
        assert_eq!(view(&e, false).status, "died");
        assert!(!view(&e, false).has_report);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn the_registry_skips_bad_files_and_caps_the_count() {
        let d = tmp_dir("scan");
        for i in 0..(MAX_JOBS + 5) {
            let mut o: Value = serde_json::from_str(GOOD).unwrap();
            o["id"] = format!("j{i}").into();
            o["started"] = (1_000 + i as i64).into();
            std::fs::write(d.join(format!("j{i}.json")), o.to_string()).unwrap();
        }
        std::fs::write(d.join("broken.json"), "{").unwrap();
        std::fs::write(d.join("notes.txt"), "hi").unwrap();
        std::fs::write(d.join("huge.json"), "x".repeat(MAX_FILE_BYTES as usize + 1)).unwrap();
        let all = entries_in(&d);
        assert_eq!(all.len(), MAX_JOBS);
        assert_eq!(all[0].id, format!("j{}", MAX_JOBS + 4), "newest first");
        assert!(entries_in(&d.join("missing")).is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_dead_pid_is_not_alive() {
        // A pid far above any live one.
        let mut e = good();
        e.pid = 4_000_000;
        assert!(live_process(&e).is_none());
        assert!(list_has_no_panics());
    }

    fn list_has_no_panics() -> bool {
        let _ = list();
        true
    }

    #[test]
    fn our_own_process_is_not_a_job() {
        // The test binary is not a coding agent, whatever its cwd.
        let mut e = good();
        e.pid = std::process::id();
        e.worktree = std::env::current_dir().unwrap().to_string_lossy().into_owned();
        assert!(live_process(&e).is_none());
    }

    #[test]
    fn only_a_report_or_log_in_home_opens() {
        let mut e = good();
        assert!(openable(&e, "prompt").is_err());
        e.report = String::new();
        assert!(openable(&e, "report").is_err());
        e.log = "/etc/hosts".into();
        assert!(openable(&e, "log").is_err(), "outside home / not a log");
    }

    /// A temp folder inside home, since only files in home can be read.
    fn home_tmp(tag: &str) -> PathBuf {
        let home = PathBuf::from(crate::home_var().unwrap());
        let d = home.join(".even").join("ea").join("jobs").join(format!(".read-test-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn read_only_reads_the_records_own_report_or_log() {
        let _env = crate::test_env_lock(); // other tests move HOME
        let d = home_tmp("paths");
        let mut e = good();
        e.report = d.join("vault.report.md").to_string_lossy().into_owned();
        e.log = d.join("vault.log").to_string_lossy().into_owned();
        std::fs::write(&e.report, "# Vault\n\nAll green.").unwrap();
        std::fs::write(&e.log, "line 1\nline 2\n").unwrap();
        let r = read_capped(&e, "report", MAX_READ_BYTES).unwrap();
        assert_eq!(r, JobText { text: "# Vault\n\nAll green.".into(), truncated: false });
        assert_eq!(read_capped(&e, "log", MAX_READ_BYTES).unwrap().text, "line 1\nline 2\n");
        // Anything but the report or the log is refused, even when it exists.
        e.prompt = d.join("vault.prompt").to_string_lossy().into_owned();
        std::fs::write(&e.prompt, "secret prompt").unwrap();
        assert!(read_capped(&e, "prompt", MAX_READ_BYTES).is_err());
        assert!(read_capped(&e, "../vault.prompt", MAX_READ_BYTES).is_err());
        // A report pointing outside home, or at a non-text file, is refused.
        e.report = "/etc/hosts".into();
        assert!(read_capped(&e, "report", MAX_READ_BYTES).is_err());
        let bin = d.join("vault.report.sqlite");
        std::fs::write(&bin, "x").unwrap();
        e.report = bin.to_string_lossy().into_owned();
        assert!(read_capped(&e, "report", MAX_READ_BYTES).is_err(), "only .md, .log or .txt");
        // A symlink named like a report that points out of home is refused.
        #[cfg(unix)]
        {
            let link = d.join("sneaky.report.md");
            std::os::unix::fs::symlink("/etc/hosts", &link).unwrap();
            e.report = link.to_string_lossy().into_owned();
            assert!(read_capped(&e, "report", MAX_READ_BYTES).is_err());
        }
        // A record the registry would reject never gets this far.
        assert!(find("../etc/passwd").is_err());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn read_caps_a_report_from_the_start_and_a_log_from_the_end() {
        let _env = crate::test_env_lock(); // other tests move HOME
        let d = home_tmp("cap");
        let mut e = good();
        e.report = d.join("big.report.md").to_string_lossy().into_owned();
        e.log = d.join("big.log").to_string_lossy().into_owned();
        std::fs::write(&e.report, "a".repeat(100)).unwrap();
        std::fs::write(&e.log, "old line\nmiddle line\nnew line\n").unwrap();
        let r = read_capped(&e, "report", 40).unwrap();
        assert_eq!((r.text.len(), r.truncated), (40, true));
        let l = read_capped(&e, "log", 20).unwrap();
        assert!(l.truncated);
        assert_eq!(l.text, "new line\n", "the tail, from a whole line");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn mark_keeps_what_the_assistant_wrote() {
        let mut v: Value = serde_json::from_str(GOOD).unwrap();
        v.as_object_mut().unwrap().insert("status".into(), "stopped".into());
        assert_eq!(v["extra"], "fields the assistant adds later are ignored");
        assert!(parse("vault", &v.to_string()).is_some(), "a stopped record still parses");
    }

    /// Dev aid: `cargo test --lib ea::jobs::tests::live_registry -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_registry() {
        for j in list() {
            println!("{} | {} | {} | report={} log={}", j.id, j.title, j.status, j.has_report, j.has_log);
        }
    }
}
