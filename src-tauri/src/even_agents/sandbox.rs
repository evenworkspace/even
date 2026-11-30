//! Even Agents — best-effort OS sandbox for the launched coding-agent process (GAP-5).
//!
//! The agent's own permission system (e.g. `claude --allowedTools`, codex `--sandbox`)
//! constrains the AGENT's tool use, but the process can still touch the filesystem/network at
//! the OS level. This wraps the spawned process in an OS sandbox derived from the package's
//! capabilities, so confinement holds even if the agent ignores its tool rules.
//!
//! HONEST scope:
//! - It is OPT-IN. `sandbox_for(.., opt_in=false)` returns NoopSandbox, so existing launches
//!   are unchanged unless the operator turns it on. (A too-tight profile can break an agent;
//!   enabling it is a deliberate choice.)
//! - macOS (seatbelt via `sandbox-exec`): a DENY-LIST profile — allow by default, then confine
//!   file WRITES to the workspace (+ /tmp, agent config dirs) and DENY reads of credential
//!   paths (~/.ssh, ~/.aws, .env, credentials). Real, enforced.
//! - Linux (`bwrap` if present): masks the credential paths with tmpfs (sensitive-read deny).
//!   bwrap is allow-list by construction, so write-confinement-outside-workspace is NOT done
//!   here (documented limitation); else Noop.
//! - Windows / no tool: NoopSandbox.
//! - Per-host NETWORK egress is NOT enforced by either (needs a managed proxy — deferred).

#![allow(dead_code)]

use std::path::{Path, PathBuf};

/// What to confine. Derived from the install's filesystem capability + always-deny secrets.
#[derive(Clone, Debug)]
pub struct SandboxProfile {
    pub workspace_dir: PathBuf,
    /// Absolute or ~-prefixed paths whose reads are always denied (credentials).
    pub deny_read_paths: Vec<String>,
}

impl SandboxProfile {
    pub fn for_workspace(workspace_dir: PathBuf) -> Self {
        SandboxProfile { workspace_dir, deny_read_paths: default_sensitive_paths() }
    }
}

pub fn default_sensitive_paths() -> Vec<String> {
    vec![
        "~/.ssh".into(),
        "~/.aws".into(),
        "~/.config/gcloud".into(),
        "~/.gnupg".into(),
        "~/.netrc".into(),
        "~/.git-credentials".into(),
    ]
}

fn home_dir() -> String {
    crate::home_var().unwrap_or_else(|_| "/root".to_string())
}

fn expand_home(p: &str, home: &str) -> String {
    if let Some(rest) = p.strip_prefix("~/") {
        format!("{home}/{rest}")
    } else if p == "~" {
        home.to_string()
    } else {
        p.to_string()
    }
}

/// Find an executable on PATH (small `which`, avoids spawning).
fn which(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let cand = dir.join(name);
        if cand.is_file() {
            return Some(cand);
        }
    }
    None
}

/// The wrapped program + full argv to actually exec. Callers build `Command::new(prog).args(argv)`.
pub trait AgentSandbox: Send + Sync {
    fn mechanism(&self) -> &'static str;
    /// Wrap an (program, args) invocation. Returns the program to exec + its full argv.
    fn wrap_argv(&self, program: &str, args: &[String], profile: &SandboxProfile) -> (String, Vec<String>);
}

/// No confinement (default / unsupported platform / opt-out).
pub struct NoopSandbox;
impl AgentSandbox for NoopSandbox {
    fn mechanism(&self) -> &'static str {
        "none"
    }
    fn wrap_argv(&self, program: &str, args: &[String], _p: &SandboxProfile) -> (String, Vec<String>) {
        (program.to_string(), args.to_vec())
    }
}

/// Build the macOS seatbelt (.sb) profile text for a profile.
pub fn macos_seatbelt_profile(profile: &SandboxProfile, home: &str) -> String {
    let ws = profile.workspace_dir.to_string_lossy();
    let mut s = String::new();
    s.push_str("(version 1)\n");
    s.push_str("(allow default)\n");
    // Confine writes: deny everything, then re-allow the workspace + scratch + agent config.
    s.push_str("(deny file-write* (subpath \"/\"))\n");
    s.push_str(&format!("(allow file-write* (subpath \"{ws}\"))\n"));
    for w in ["/private/tmp", "/private/var/tmp", "/tmp", "/dev"] {
        s.push_str(&format!("(allow file-write* (subpath \"{w}\"))\n"));
    }
    for cfg in ["/.claude", "/.codex", "/.config", "/.cache", "/Library/Caches"] {
        s.push_str(&format!("(allow file-write* (subpath \"{home}{cfg}\"))\n"));
    }
    // Deny reads of credential paths.
    for p in &profile.deny_read_paths {
        let abs = expand_home(p, home);
        s.push_str(&format!("(deny file-read* (subpath \"{abs}\"))\n"));
    }
    // Deny reading dotenv / credentials files anywhere by name.
    s.push_str("(deny file-read* (regex #\"/\\.env(\\.|$)\"))\n");
    s.push_str("(deny file-read* (regex #\"credentials\"))\n");
    s
}

#[cfg(target_os = "macos")]
pub struct MacSandbox;
#[cfg(target_os = "macos")]
impl AgentSandbox for MacSandbox {
    fn mechanism(&self) -> &'static str {
        "macos-seatbelt"
    }
    fn wrap_argv(&self, program: &str, args: &[String], profile: &SandboxProfile) -> (String, Vec<String>) {
        let prof = macos_seatbelt_profile(profile, &home_dir());
        let mut argv = vec!["-p".to_string(), prof, program.to_string()];
        argv.extend(args.iter().cloned());
        ("sandbox-exec".to_string(), argv)
    }
}

/// Linux bubblewrap: mask credential paths with tmpfs (sensitive-read deny). Does NOT confine
/// writes outside the workspace (bwrap is allow-list; documented limitation).
pub struct LinuxBwrapSandbox;
impl AgentSandbox for LinuxBwrapSandbox {
    fn mechanism(&self) -> &'static str {
        "linux-bwrap"
    }
    fn wrap_argv(&self, program: &str, args: &[String], profile: &SandboxProfile) -> (String, Vec<String>) {
        let home = home_dir();
        let mut argv: Vec<String> = vec![
            "--dev-bind".into(),
            "/".into(),
            "/".into(),
            "--proc".into(),
            "/proc".into(),
        ];
        for p in &profile.deny_read_paths {
            let abs = expand_home(p, &home);
            if Path::new(&abs).exists() {
                argv.push("--tmpfs".into());
                argv.push(abs);
            }
        }
        argv.push(program.to_string());
        argv.extend(args.iter().cloned());
        ("bwrap".to_string(), argv)
    }
}

/// Choose a sandbox. With `opt_in=false` (the default) this is always NoopSandbox, so existing
/// launches are untouched. With `opt_in=true` it picks the best available per-OS mechanism.
pub fn sandbox_for(opt_in: bool) -> Box<dyn AgentSandbox> {
    if !opt_in {
        return Box::new(NoopSandbox);
    }
    #[cfg(target_os = "macos")]
    {
        if which("sandbox-exec").is_some() {
            return Box::new(MacSandbox);
        }
    }
    #[cfg(target_os = "linux")]
    {
        if which("bwrap").is_some() {
            return Box::new(LinuxBwrapSandbox);
        }
    }
    Box::new(NoopSandbox)
}

// Wiring note (intentionally NOT applied to the live spawn path by default): a chat-agent
// spawn would, when sandboxing is opted in, do:
//   let sb = sandbox::sandbox_for(opt_in);
//   let (prog, argv) = sb.wrap_argv(orig_program, &orig_args, &SandboxProfile::for_workspace(ws));
//   Command::new(prog).args(argv)...   // then record sb.mechanism() to the audit ledger
// Left opt-in so a too-tight profile can never break a normal launch.

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn macos_profile_confines_writes_and_denies_secrets() {
        let profile = SandboxProfile::for_workspace(PathBuf::from("/Users/x/.even/agent-workspaces/i1"));
        let prof = macos_seatbelt_profile(&profile, "/Users/x");
        // allow-by-default + write confinement
        assert!(prof.contains("(allow default)"));
        assert!(prof.contains("(deny file-write* (subpath \"/\"))"));
        assert!(prof.contains("(allow file-write* (subpath \"/Users/x/.even/agent-workspaces/i1\"))"));
        assert!(prof.contains("/private/tmp"));
        // sensitive reads denied (expanded ~)
        assert!(prof.contains("(deny file-read* (subpath \"/Users/x/.ssh\"))"));
        assert!(prof.contains("/Users/x/.aws"));
        assert!(prof.contains(".env"));
    }

    #[test]
    fn noop_passes_argv_through_and_optout_is_noop() {
        let p = SandboxProfile::for_workspace(PathBuf::from("/ws"));
        let (prog, argv) = NoopSandbox.wrap_argv("claude", &["-p".into(), "hi".into()], &p);
        assert_eq!(prog, "claude");
        assert_eq!(argv, vec!["-p".to_string(), "hi".to_string()]);
        // opt-out default chooser is always Noop
        assert_eq!(sandbox_for(false).mechanism(), "none");
    }

    #[test]
    fn home_expansion() {
        assert_eq!(expand_home("~/.ssh", "/home/u"), "/home/u/.ssh");
        assert_eq!(expand_home("/abs/path", "/home/u"), "/abs/path");
    }
}
