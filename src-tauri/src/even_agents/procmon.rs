//! Background-process visibility for Even Agent chats.
//!
//! Each chat turn's CLI (claude / codex / opencode) runs in its own process
//! group (see the spawn helpers in agents.rs). The group id is registered here
//! and persisted per install, so anything the CLI leaves behind (a dev server,
//! a watcher, a stray node) can still be found by `ps` after the CLI itself
//! exits: orphans keep their process-group id. The panel's Processes section
//! lists live members and can terminate one, but only after verifying the pid
//! really belongs to one of the install's registered groups.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;

/// Retire a registered group once it has no live processes and is this old.
const STALE_GROUP_SECS: i64 = 24 * 3600;
const MAX_GROUPS_PER_INSTALL: usize = 20;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProcGroup {
    pub pgid: u32,
    pub agent: String,
    pub started_unix: i64,
}

#[derive(Clone, Debug, Serialize)]
pub struct ProcessInfo {
    pub pid: u32,
    pub pgid: u32,
    pub agent: String,
    pub started_unix: i64,
    pub rss_kb: u64,
    pub cpu_pct: f32,
    pub elapsed: String,
    pub command: String,
}

static REG: Mutex<Option<HashMap<String, Vec<ProcGroup>>>> = Mutex::new(None);

fn store_path() -> Result<PathBuf, String> {
    crate::home_var()
        .map(|h| PathBuf::from(h).join(".even").join("agent-procs.json"))
        .map_err(|e| format!("HOME: {e}"))
}

fn load() -> HashMap<String, Vec<ProcGroup>> {
    store_path()
        .ok()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save(map: &HashMap<String, Vec<ProcGroup>>) {
    let Ok(p) = store_path() else { return };
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(body) = serde_json::to_string_pretty(map) {
        let _ = std::fs::write(p, body);
    }
}

fn with_reg<T>(f: impl FnOnce(&mut HashMap<String, Vec<ProcGroup>>) -> T) -> T {
    let mut guard = REG.lock().unwrap_or_else(|e| e.into_inner());
    if guard.is_none() {
        *guard = Some(load());
    }
    let out = f(guard.as_mut().expect("initialized above"));
    save(guard.as_ref().expect("initialized above"));
    out
}

/// Read-only view: no disk write, so list calls never touch the store file.
fn with_reg_read<T>(f: impl FnOnce(&HashMap<String, Vec<ProcGroup>>) -> T) -> T {
    let mut guard = REG.lock().unwrap_or_else(|e| e.into_inner());
    if guard.is_none() {
        *guard = Some(load());
    }
    f(guard.as_ref().expect("initialized above"))
}

/// Record a fresh chat turn's process group for an install.
pub fn register(install_id: &str, agent: &str, pgid: u32, now_unix: i64) {
    with_reg(|map| {
        let groups = map.entry(install_id.to_string()).or_default();
        groups.push(ProcGroup { pgid, agent: agent.to_string(), started_unix: now_unix });
        // Prune stale groups with no live members. The cap only ever drops
        // DEAD groups: a long-lived dev server from turn 1 must stay visible
        // and killable no matter how many turns follow.
        let live = live_pgids();
        groups.retain(|g| {
            g.pgid == pgid
                || live.contains(&g.pgid)
                || now_unix - g.started_unix < STALE_GROUP_SECS
        });
        while groups.len() > MAX_GROUPS_PER_INSTALL {
            let Some(idx) = groups
                .iter()
                .position(|g| g.pgid != pgid && !live.contains(&g.pgid))
            else {
                break;
            };
            groups.remove(idx);
        }
    });
}

/// Every process group registered for any install (procguard reaps the
/// agent CLIs among them that a previous Even left behind).
pub fn registered_pgids() -> Vec<u32> {
    with_reg_read(|map| map.values().flatten().map(|g| g.pgid).collect())
}

/// One parsed `ps` row.
struct PsRow {
    pid: u32,
    pgid: u32,
    rss_kb: u64,
    cpu_pct: f32,
    elapsed: String,
    command: String,
}

/// Portable-ish process table: BSD and GNU ps both take -axo with these keys.
/// On Windows there is no ps; background visibility is not implemented there
/// yet and the list comes back empty.
fn ps_table() -> Vec<PsRow> {
    if cfg!(windows) {
        return Vec::new();
    }
    let Ok(out) = std::process::Command::new("ps")
        .args(["-axo", "pid=,pgid=,rss=,pcpu=,etime=,command="])
        .output()
    else {
        return Vec::new();
    };
    let text = String::from_utf8_lossy(&out.stdout);
    text.lines()
        .filter_map(|line| {
            let mut it = line.split_whitespace();
            let pid = it.next()?.parse().ok()?;
            let pgid = it.next()?.parse().ok()?;
            let rss_kb = it.next()?.parse().unwrap_or(0);
            let cpu_pct = it.next()?.parse().unwrap_or(0.0);
            let elapsed = it.next()?.to_string();
            let command = it.collect::<Vec<_>>().join(" ");
            Some(PsRow { pid, pgid, rss_kb, cpu_pct, elapsed, command })
        })
        .collect()
}

fn live_pgids() -> std::collections::HashSet<u32> {
    ps_table().into_iter().map(|r| r.pgid).collect()
}

/// Live processes in any of the install's registered groups.
pub fn processes_for(install_id: &str) -> Vec<ProcessInfo> {
    let groups: Vec<ProcGroup> =
        with_reg_read(|map| map.get(install_id).cloned().unwrap_or_default());
    if groups.is_empty() {
        return Vec::new();
    }
    let by_pgid: HashMap<u32, &ProcGroup> = groups.iter().map(|g| (g.pgid, g)).collect();
    let mut out: Vec<ProcessInfo> = ps_table()
        .into_iter()
        .filter_map(|r| {
            let g = by_pgid.get(&r.pgid)?;
            Some(ProcessInfo {
                pid: r.pid,
                pgid: r.pgid,
                agent: g.agent.clone(),
                started_unix: g.started_unix,
                rss_kb: r.rss_kb,
                cpu_pct: r.cpu_pct,
                elapsed: r.elapsed,
                command: r.command,
            })
        })
        .collect();
    out.sort_by(|a, b| b.started_unix.cmp(&a.started_unix).then(a.pid.cmp(&b.pid)));
    out
}

/// SIGTERM one process, but only if it is currently a member of one of this
/// install's registered groups: this command must never be a general-purpose
/// kill primitive.
pub fn kill_process(install_id: &str, pid: u32) -> Result<(), String> {
    if cfg!(windows) {
        return Err("process termination is not supported on Windows yet".into());
    }
    let owned = processes_for(install_id).iter().any(|p| p.pid == pid);
    if !owned {
        return Err(format!("pid {pid} is not a live process of this agent"));
    }
    let status = std::process::Command::new("kill")
        .args(["-TERM", &pid.to_string()])
        .status()
        .map_err(|e| format!("kill: {e}"))?;
    if !status.success() {
        return Err(format!("kill -TERM {pid} failed"));
    }
    Ok(())
}

/// How long a stopped CLI gets to leave by itself before it is made to.
const STOP_GRACE: std::time::Duration = std::time::Duration::from_millis(1500);

/// End process groups (a chat turn's CLI and what it started), without making
/// the caller wait: asked first, and after a moment ended by force, with any
/// tool still running under them. Only groups registered for this install.
pub fn end_groups(install_id: &str, pgids: Vec<u32>) {
    let own: Vec<u32> = with_reg_read(|map| {
        let of = map.get(install_id);
        pgids.into_iter().filter(|p| *p > 1 && of.is_some_and(|gs| gs.iter().any(|g| g.pgid == *p))).collect()
    });
    if !own.is_empty() {
        std::thread::spawn(move || own.into_iter().for_each(end_now));
    }
}

#[cfg(unix)]
fn end_now(pgid: u32) {
    let group = -(pgid as libc::pid_t);
    // SAFETY: plain kill(2) on a group this app started.
    if unsafe { libc::kill(group, libc::SIGTERM) } != 0 {
        return; // already gone
    }
    let until = std::time::Instant::now() + STOP_GRACE;
    while std::time::Instant::now() < until {
        std::thread::sleep(std::time::Duration::from_millis(50));
        // SAFETY: signal 0 only asks whether the group is still there.
        if unsafe { libc::kill(group, 0) } != 0 {
            return;
        }
    }
    // A CLI runs its tools in groups of their own, which a signal to its own
    // group never reaches. Work detached on purpose has another parent by now.
    let tools = descendants(pgid);
    // SAFETY: as above, and pids read a moment ago.
    unsafe {
        libc::kill(group, libc::SIGKILL);
        for pid in tools {
            libc::kill(pid as libc::pid_t, libc::SIGKILL);
        }
    }
}

/// Windows has no process groups: end the process and all it started.
#[cfg(windows)]
fn end_now(pid: u32) {
    let _ = crate::proc::command("taskkill").args(["/PID", &pid.to_string(), "/T", "/F"]).output();
}

/// Everything below a process in the process tree.
#[cfg(unix)]
fn descendants(root: u32) -> Vec<u32> {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};
    let mut sys = System::new();
    sys.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing());
    let mut found = vec![root];
    let mut at = 0;
    while at < found.len() {
        let parent = found[at];
        at += 1;
        for (pid, p) in sys.processes() {
            let pid = pid.as_u32();
            if p.parent().is_some_and(|pp| pp.as_u32() == parent) && !found.contains(&pid) {
                found.push(pid);
            }
        }
    }
    found.split_off(1)
}

/// List an install's live background/foreground processes (panel Processes
/// section). Async so `ps` never runs on the main thread.
#[tauri::command]
pub async fn even_agent_processes(install_id: String) -> Result<Vec<ProcessInfo>, String> {
    Ok(processes_for(&install_id))
}

/// Terminate one of an install's processes (SIGTERM, membership-checked).
#[tauri::command]
pub async fn even_agent_process_kill(install_id: String, pid: u32) -> Result<(), String> {
    kill_process(&install_id, pid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ps_table_parses_and_sees_ourselves() {
        if cfg!(windows) {
            return;
        }
        let rows = ps_table();
        assert!(!rows.is_empty(), "ps should list something");
        let me = std::process::id();
        assert!(rows.iter().any(|r| r.pid == me), "our own pid should be present");
    }

    /// A CLI that ignores the polite signal still ends, with the tool it runs
    /// in a group of its own; a group that is not ours is left alone.
    #[cfg(unix)]
    #[test]
    fn a_stop_ends_a_stubborn_cli_and_its_tool() {
        use std::os::unix::process::CommandExt;
        let stubborn = || {
            std::process::Command::new("bash")
                .args(["-mc", "trap '' TERM; sleep 60 & echo $!; wait; sleep 60"])
                .stdout(std::process::Stdio::piped())
                .process_group(0)
                .spawn()
                .unwrap()
        };
        let mut child = stubborn();
        let mut tool = String::new();
        std::io::BufRead::read_line(&mut std::io::BufReader::new(child.stdout.take().unwrap()), &mut tool).unwrap();
        let tool: i32 = tool.trim().parse().unwrap();
        // SAFETY: signal 0 asks, it does not signal.
        let there = |pid: i32| unsafe { libc::kill(pid, 0) == 0 };

        end_groups("stop-test", vec![child.id()]);
        std::thread::sleep(std::time::Duration::from_millis(200));
        assert!(child.try_wait().unwrap().is_none(), "not registered: left alone");

        // In memory only: the store file belongs to the person running the tests.
        with_reg_read(|_| ());
        let group = ProcGroup { pgid: child.id(), agent: "claude".into(), started_unix: 0 };
        REG.lock().unwrap().as_mut().unwrap().insert("stop-test".into(), vec![group]);
        let asked = std::time::Instant::now();
        end_groups("stop-test", vec![child.id()]);
        assert!(asked.elapsed() < std::time::Duration::from_millis(100), "the caller does not wait");
        while child.try_wait().unwrap().is_none() {
            assert!(asked.elapsed() < std::time::Duration::from_secs(10), "still running");
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(!there(tool), "its tool ended too");
        REG.lock().unwrap().as_mut().unwrap().remove("stop-test");
    }

    #[test]
    fn kill_refuses_unregistered_pids() {
        let err = kill_process("no-such-install", 1).unwrap_err();
        assert!(err.contains("not a live process"), "got: {err}");
    }
}
