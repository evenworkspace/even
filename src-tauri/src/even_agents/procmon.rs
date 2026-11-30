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

    #[test]
    fn kill_refuses_unregistered_pids() {
        let err = kill_process("no-such-install", 1).unwrap_err();
        assert!(err.contains("not a live process"), "got: {err}");
    }
}
