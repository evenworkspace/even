//! One agent process per conversation, across Even restarts and instances.
//!
//! `live_session` keeps ONE Claude process per chat thread inside this Even.
//! What it cannot see are agent CLIs it did not start:
//!
//! - orphans of a previous Even (quit, crash, app update). A CLI spawned in
//!   its own process group outlives Even; with stdin gone it still finishes
//!   its turn (and waits for its background tasks), so a resumed session
//!   would run beside it and both would act;
//! - a stray `claude --resume <id>` for the very session about to be resumed
//!   (left by an older build that spawned one process per message);
//! - a process another live Even instance (Even Dev beside Even) runs for the
//!   same session.
//!
//! At launch, before any turn starts (`launch_reap`), the agent CLIs Even
//! registered (procmon's process groups) that lost their parent are
//! terminated. Before a Claude process resumes a session
//! (`clear_session`), any other process resuming that session is terminated
//! when it is an orphan or ours, and the spawn is refused when another live
//! Even owns it. At quit (`kill_our_clis`) the agent CLIs this Even started
//! are terminated, so nothing runs on unattended.
//!
//! Unix only (it reads `ps`); on Windows these are no-ops.

use std::sync::{Condvar, Mutex};
use std::time::Duration;

/// One `ps` row.
#[derive(Clone, Debug, PartialEq)]
pub struct Proc {
    pub pid: u32,
    pub ppid: u32,
    pub pgid: u32,
    pub command: String,
}

/// The process table (empty on Windows or when `ps` fails).
pub fn table() -> Vec<Proc> {
    if cfg!(windows) {
        return Vec::new();
    }
    let Ok(out) = std::process::Command::new("ps").args(["-axo", "pid=,ppid=,pgid=,command="]).output() else {
        return Vec::new();
    };
    parse_table(&String::from_utf8_lossy(&out.stdout))
}

pub fn parse_table(text: &str) -> Vec<Proc> {
    text.lines()
        .filter_map(|line| {
            let mut it = line.split_whitespace();
            let pid = it.next()?.parse().ok()?;
            let ppid = it.next()?.parse().ok()?;
            let pgid = it.next()?.parse().ok()?;
            let command = it.collect::<Vec<_>>().join(" ");
            Some(Proc { pid, ppid, pgid, command })
        })
        .collect()
}

/// Which agent CLI a command line is, in the forms Even spawns them for chat
/// turns. Anything else (a dev server a turn started, a shell) is None.
pub fn agent_cli(command: &str) -> Option<&'static str> {
    let has = |s: &str| command.contains(s);
    let words: Vec<&str> = command.split_whitespace().collect();
    let names = |n: &str| words.iter().take(3).any(|w| w.rsplit('/').next() == Some(n) || w.ends_with(&format!("/{n}.js")));
    if names("claude") && has("--output-format") && has("stream-json") {
        return Some("claude");
    }
    if names("grok") && ((has(" agent") && has("stdio")) || has("streaming-messages-json")) {
        return Some("grok");
    }
    if names("codex") && has("app-server") {
        return Some("codex");
    }
    if names("opencode") && has(" serve") {
        return Some("opencode");
    }
    None
}

fn alive(rows: &[Proc], pid: u32) -> bool {
    rows.iter().any(|p| p.pid == pid)
}

/// A process whose parent is gone: re-parented to launchd/init, or on a Linux
/// desktop to the user's own `systemd --user`.
fn orphaned(rows: &[Proc], p: &Proc) -> bool {
    p.ppid <= 1
        || !alive(rows, p.ppid)
        || rows.iter().any(|q| q.pid == p.ppid && q.command.split_whitespace().next().is_some_and(|c| c.rsplit('/').next() == Some("systemd")))
}

/// Agent CLIs Even registered (their group ids, from procmon) that lost
/// their parent: leftovers of a previous Even. Only group leaders (the CLI
/// itself, pid == pgid) are picked, never what they started.
pub fn orphans(rows: &[Proc], registered: &[u32]) -> Vec<u32> {
    rows.iter()
        .filter(|p| p.pid == p.pgid && registered.contains(&p.pgid))
        .filter(|p| agent_cli(&p.command).is_some() && orphaned(rows, p))
        .map(|p| p.pid)
        .collect()
}

/// The command line resumes exactly this session (`--resume <id>`).
fn resumes(command: &str, session: &str) -> bool {
    let w: Vec<&str> = command.split_whitespace().collect();
    w.windows(2).any(|p| p[0] == "--resume" && p[1] == session)
}

/// What runs a session besides the process about to resume it.
#[derive(Debug, Default, PartialEq)]
pub struct Holders {
    /// Orphans and this Even's own strays: safe to terminate.
    pub stray: Vec<u32>,
    /// Owned by another live process (another Even instance).
    pub foreign: Vec<u32>,
}

/// Every Claude process resuming `session` that is not one of `own` (the
/// live sessions this Even is talking to).
pub fn holders(rows: &[Proc], session: &str, own: &[u32], me: u32) -> Holders {
    let mut h = Holders::default();
    if session.is_empty() {
        return h;
    }
    for p in rows {
        if own.contains(&p.pid) || !resumes(&p.command, session) || agent_cli(&p.command).is_none() {
            continue;
        }
        if p.ppid == me || orphaned(rows, p) {
            h.stray.push(p.pid);
        } else {
            h.foreign.push(p.pid);
        }
    }
    h
}

/// SIGTERM, then SIGKILL for whatever is still there a moment later.
pub fn terminate(pids: &[u32]) {
    if pids.is_empty() || cfg!(windows) {
        return;
    }
    #[cfg(unix)]
    {
        for &pid in pids {
            // SAFETY: plain kill(2) on a pid we just read from ps.
            unsafe {
                libc::kill(pid as libc::pid_t, libc::SIGTERM);
            }
        }
        for _ in 0..15 {
            std::thread::sleep(Duration::from_millis(100));
            let rows = table();
            if !pids.iter().any(|p| alive(&rows, *p)) {
                return;
            }
        }
        let rows = table();
        for &pid in pids.iter().filter(|p| alive(&rows, **p)) {
            // SAFETY: as above.
            unsafe {
                libc::kill(pid as libc::pid_t, libc::SIGKILL);
            }
        }
    }
}

// ---------------- launch ----------------

/// 0 = no launch reap was started (tests, tools), 1 = running, 2 = done.
static LAUNCH: (Mutex<u8>, Condvar) = (Mutex::new(0), Condvar::new());

/// At launch, before anything can start a turn: mark the reap as running
/// (turns wait for it) and run it on its own thread. `then` runs after it.
pub fn start_launch_reap(then: impl FnOnce() + Send + 'static) {
    *LAUNCH.0.lock().unwrap_or_else(|e| e.into_inner()) = 1;
    std::thread::spawn(move || {
        launch_reap();
        then();
    });
}

/// Terminate the agent CLIs left by a previous Even. Returns how many.
pub fn launch_reap() -> usize {
    let rows = table();
    let registered = crate::even_agents::procmon::registered_pgids();
    let dead = orphans(&rows, &registered);
    if !dead.is_empty() {
        eprintln!("even: terminating {} agent process(es) left by the previous run: {dead:?}", dead.len());
        terminate(&dead);
    }
    let (lock, cv) = &LAUNCH;
    *lock.lock().unwrap_or_else(|e| e.into_inner()) = 2;
    cv.notify_all();
    dead.len()
}

/// Wait (briefly) for a running launch reap, so no turn resumes a session an
/// orphan still runs.
pub fn wait_launch_reap() {
    let (lock, cv) = &LAUNCH;
    let g = lock.lock().unwrap_or_else(|e| e.into_inner());
    let _ = cv.wait_timeout_while(g, Duration::from_secs(8), |st| *st == 1);
}

/// Before resuming `session`: terminate the strays resuming it, and refuse
/// when another live Even runs it.
pub fn clear_session(session: &str, own: &[u32]) -> Result<(), String> {
    if cfg!(windows) || session.is_empty() {
        return Ok(());
    }
    let rows = table();
    let h = holders(&rows, session, own, std::process::id());
    if !h.foreign.is_empty() {
        return Err("This conversation is still running in another Even window. Try again once it has finished there.".into());
    }
    if !h.stray.is_empty() {
        eprintln!("even: terminating {} stray process(es) on session {session}: {:?}", h.stray.len(), h.stray);
        terminate(&h.stray);
    }
    Ok(())
}

/// At quit: terminate the agent CLIs this Even started (its direct children).
/// Fast: one SIGTERM each, no waiting.
pub fn kill_our_clis() {
    if cfg!(windows) {
        return;
    }
    let me = std::process::id();
    #[cfg(unix)]
    for p in table().into_iter().filter(|p| p.ppid == me && agent_cli(&p.command).is_some()) {
        // SAFETY: kill(2) on our own child.
        unsafe {
            libc::kill(p.pid as libc::pid_t, libc::SIGTERM);
        }
    }
    let _ = me;
}

#[cfg(test)]
mod tests {
    use super::*;

    const ME: u32 = 500;

    fn row(pid: u32, ppid: u32, pgid: u32, cmd: &str) -> Proc {
        Proc { pid, ppid, pgid, command: cmd.into() }
    }

    const CLAUDE_SID: &str = "/opt/homebrew/bin/claude --model opus --resume S1 -p --input-format stream-json --output-format stream-json --verbose";

    #[test]
    fn parses_ps_rows() {
        let rows = parse_table("  12   1  12 /usr/bin/claude -p --output-format stream-json\n bad line\n 13 12 12 sleep 5\n");
        assert_eq!(rows, vec![row(12, 1, 12, "/usr/bin/claude -p --output-format stream-json"), row(13, 12, 12, "sleep 5")]);
    }

    #[test]
    fn knows_each_agent_cli_and_nothing_else() {
        assert_eq!(agent_cli(CLAUDE_SID), Some("claude"));
        assert_eq!(agent_cli("node /Users/x/.npm/bin/claude.js -p --output-format stream-json"), Some("claude"));
        assert_eq!(agent_cli("/usr/local/bin/codex app-server"), Some("codex"));
        assert_eq!(agent_cli("/usr/local/bin/opencode serve --port 4096"), Some("opencode"));
        assert_eq!(agent_cli("/usr/local/bin/grok agent --no-leader stdio"), Some("grok"));
        assert_eq!(agent_cli("/usr/local/bin/grok -p hi --output-format streaming-messages-json"), Some("grok"));
        // What a turn started, and an interactive claude in a pane.
        assert_eq!(agent_cli("npm run dev"), None);
        assert_eq!(agent_cli("/opt/homebrew/bin/claude --continue"), None);
        assert_eq!(agent_cli("vim claude-notes.md --output-format stream-json"), None);
    }

    #[test]
    fn orphans_are_parentless_registered_cli_leaders_only() {
        let rows = vec![
            row(ME, 1, ME, "/Applications/Even.app/Contents/MacOS/Even"),
            row(100, 1, 100, CLAUDE_SID),                     // orphan, registered: reaped
            row(101, 100, 100, "npm run dev"),                // what it started: kept
            row(200, ME, 200, CLAUDE_SID),                    // our child: kept
            row(300, 1, 300, "/usr/local/bin/codex app-server"), // orphan, NOT registered: kept
            row(400, 999, 400, "/usr/local/bin/opencode serve"), // parent 999 gone: reaped
            row(900, 1, 900, "/usr/lib/systemd/systemd --user"),
            row(500, 900, 500, CLAUDE_SID), // Linux desktop orphan: reaped
        ];
        assert_eq!(orphans(&rows, &[100, 200, 400, 500]), vec![100, 400, 500]);
    }

    #[test]
    fn holders_split_strays_from_another_evens_process() {
        let rows = vec![
            row(ME, 1, ME, "Even"),
            row(700, 1, 700, "Even Dev"),
            row(10, ME, 10, CLAUDE_SID), // our live session: own
            row(11, ME, 11, CLAUDE_SID), // ours but not live: stray
            row(12, 1, 12, CLAUDE_SID),  // orphan: stray
            row(13, 700, 13, CLAUDE_SID), // another Even's: foreign
            row(14, 1, 14, "/opt/homebrew/bin/claude --resume S2 -p --output-format stream-json"),
        ];
        let h = holders(&rows, "S1", &[10], ME);
        assert_eq!(h, Holders { stray: vec![11, 12], foreign: vec![13] });
        assert_eq!(holders(&rows, "", &[], ME), Holders::default());
        // The session id is matched whole: S1 is not S10.
        let rows = vec![row(20, 1, 20, "/opt/homebrew/bin/claude --resume S10 -p --output-format stream-json")];
        assert!(holders(&rows, "S1", &[], ME).stray.is_empty());
    }

    #[test]
    fn a_real_orphan_is_found_and_terminated() {
        if cfg!(windows) {
            return;
        }
        // A fake "claude" (sh renamed via exec -a is not portable): spawn a
        // detached sleeper whose argv looks like a turn, from a shell that exits.
        let dir = std::env::temp_dir().join(format!("even-procguard-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let bin = dir.join("claude");
        std::fs::write(&bin, "#!/bin/sh\nsleep 30\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        // bash, because dash (Ubuntu's sh) has no job control without a terminal.
        let out = std::process::Command::new("bash")
            .arg("-c")
            .arg(format!("set -m; '{}' --resume SX -p --output-format stream-json >/dev/null 2>&1 & echo $!", bin.display()))
            .output()
            .unwrap();
        let pid: u32 = String::from_utf8_lossy(&out.stdout).trim().parse().unwrap();
        // The shell exited: the fake CLI is an orphan leading its own group.
        let mut found = Vec::new();
        for _ in 0..30 {
            found = orphans(&table(), &[pid]);
            if !found.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        let rows = table();
        let me = rows.iter().find(|p| p.pid == pid);
        let parent = me.and_then(|m| rows.iter().find(|p| p.pid == m.ppid));
        assert_eq!(found, vec![pid], "{me:?} under {parent:?}");
        assert_eq!(holders(&table(), "SX", &[], std::process::id()).stray, vec![pid]);
        terminate(&[pid]);
        assert!(!alive(&table(), pid), "terminated");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
