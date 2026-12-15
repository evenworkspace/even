//! Headless CI mode: `even run --task "..."` executes ONE governed agent task
//! without opening the desktop app, then exits with a useful status.
//!
//! Governance parity with a UI launch: the agent gets the same Even briefing
//! (identity, project memory, active board claims), runs in an isolated git
//! worktree by default, its task is claimed on the shared board, and both
//! launch and run_end land in the tamper-evident audit ledger. The final line
//! of output carries the ledger head hash: the CI artifact proving the run is
//! in the ledger.
//!
//! This path must NEVER create windows, webviews, or the tray. lib.rs run()
//! dispatches here before any Tauri bootstrap and exits with our code.
//!
//! Exit codes:
//!   0    agent finished and exited 0
//!   N    agent exited N (passed through)
//!   124  timeout expired, agent killed
//!   2    usage / config error (bad args, unparseable policy, bad cwd,
//!        agent CLI not found)

use std::collections::BTreeSet;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::Deserialize;
use termem::index::Index;

use crate::agent_run;
use crate::TermemState;

pub(crate) const EXIT_USAGE: i32 = 2;
pub(crate) const EXIT_TIMEOUT: i32 = 124;
const DEFAULT_TIMEOUT_MINS: u64 = 30;

const USAGE: &str = "even run: execute one governed agent task headlessly (CI mode)

USAGE:
  even run --task \"...\" [OPTIONS]

OPTIONS:
  --task TEXT        the task to run (required)
  --cwd PATH         repo/folder to run against (default: current directory)
  --agent NAME       claude | codex | opencode (default: claude)
  --policy FILE      JSON file with extra {\"deny\": [...], \"allow\": [...]} rules
  --no-worktree      run directly in --cwd instead of an isolated git worktree
  --timeout MINUTES  kill the agent after this long (default: 30, exit 124)
  --json             emit the final run summary as one JSON line on stdout

EXIT CODES:
  0    agent succeeded
  N    agent exited N
  124  timeout
  2    usage or config error (including an unparseable --policy file)";

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

// ---------- argv ----------

#[derive(Debug, PartialEq)]
pub(crate) struct HeadlessArgs {
    pub task: String,
    pub cwd: Option<String>,
    pub agent: String,
    pub policy: Option<String>,
    pub no_worktree: bool,
    pub timeout_mins: u64,
    pub json: bool,
}

/// Parse the argv AFTER the `run` subcommand. Pure, so it's unit-testable.
pub(crate) fn parse_args(argv: &[String]) -> Result<HeadlessArgs, String> {
    let mut task: Option<String> = None;
    let mut cwd: Option<String> = None;
    let mut agent = "claude".to_string();
    let mut policy: Option<String> = None;
    let mut no_worktree = false;
    let mut timeout_mins = DEFAULT_TIMEOUT_MINS;
    let mut json = false;

    let mut it = argv.iter();
    while let Some(a) = it.next() {
        let mut value = |flag: &str| -> Result<String, String> {
            it.next()
                .map(|s| s.to_string())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| format!("{flag} needs a value"))
        };
        match a.as_str() {
            "--task" => task = Some(value("--task")?),
            "--cwd" => cwd = Some(value("--cwd")?),
            "--agent" => {
                let v = value("--agent")?;
                // Agents with a governed headless mode (registry `headless`
                // capability); agent_argv builds argv for exactly these.
                let ok = crate::agents::agent_ids_with(|c| c.headless);
                let Some(id) = crate::agents::agent_spec(&v).map(|s| s.id.clone()).filter(|id| ok.contains(id)) else {
                    let names: Vec<String> = ok.iter().map(|s| s.to_string()).collect();
                    return Err(format!("--agent must be one of: {} (got {v})", names.join(", ")));
                };
                agent = id;
            }
            "--policy" => policy = Some(value("--policy")?),
            "--no-worktree" => no_worktree = true,
            "--timeout" => {
                let v = value("--timeout")?;
                timeout_mins = v
                    .parse::<u64>()
                    .ok()
                    .filter(|n| *n >= 1)
                    .ok_or_else(|| format!("--timeout must be a positive number of minutes (got {v})"))?;
            }
            "--json" => json = true,
            other => return Err(format!("unknown flag {other}")),
        }
    }
    let task = task.filter(|t| !t.trim().is_empty()).ok_or("--task is required")?;
    Ok(HeadlessArgs {
        task,
        cwd,
        agent,
        policy,
        no_worktree,
        timeout_mins,
        json,
    })
}

// ---------- policy ----------

/// Extra per-run rules layered on top of the headless defaults. Entries are
/// Claude Code tool permission patterns (e.g. "WebFetch", "Bash(git push:*)")
/// or one of the shorthand aliases: "network" (WebFetch + WebSearch),
/// "git_push" (Bash(git push:*)), "shell" (all Bash), "edits" (Edit + Write).
/// Unknown top-level fields are rejected so a typo can't silently drop rules.
#[derive(Debug, Default, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct RunPolicy {
    #[serde(default)]
    pub deny: Vec<String>,
    #[serde(default)]
    pub allow: Vec<String>,
}

pub(crate) fn load_policy(path: &str) -> Result<RunPolicy, String> {
    let s = std::fs::read_to_string(path).map_err(|e| format!("policy file {path}: {e}"))?;
    serde_json::from_str(&s).map_err(|e| format!("policy file {path}: {e}"))
}

fn expand_rule(rule: &str) -> Vec<String> {
    match rule {
        "network" => vec!["WebFetch".into(), "WebSearch".into()],
        "git_push" => vec!["Bash(git push:*)".into()],
        "shell" => vec!["Bash".into()],
        "edits" => vec!["Edit".into(), "Write".into()],
        other => vec![other.to_string()],
    }
}

fn expand_rules(rules: &[String]) -> Vec<String> {
    rules.iter().flat_map(|r| expand_rule(r)).collect()
}

/// Baseline toolset for a headless claude run: local dev work is allowed
/// (files, shell for build/test/commit), open-web egress and the risky Bash
/// families are denied, credential paths are denied to every file tool.
/// A --policy file tightens or extends this per run.
const DEFAULT_ALLOW: &[&str] = &["Read", "Glob", "Grep", "LS", "Edit", "Write", "Bash"];
const DEFAULT_DENY_TOOLS: &[&str] = &["WebFetch", "WebSearch", "Bash(git push:*)", "Bash(sudo:*)"];
const SENSITIVE_PATHS: &[&str] = &[
    "**/.env",
    "**/.env.*",
    "**/.ssh/**",
    "**/.aws/**",
    "**/.git-credentials",
    "**/.netrc",
];

/// The tool name before any "(pattern)" scope, e.g. "WebFetch(domain:x)" -> "WebFetch".
fn tool_head(pattern: &str) -> &str {
    pattern.split('(').next().unwrap_or(pattern)
}

/// Merge defaults + per-run policy into (allowed, disallowed) Claude Code tool
/// lists. A scoped policy allow (e.g. "WebFetch(domain:docs.rs)") lifts the
/// broad default deny of that tool: the scoped pattern becomes the only allowed
/// form, everything else of that tool stays auto-denied by default mode.
/// Explicit policy denies always stick (Claude gives disallow precedence).
pub(crate) fn effective_tools(policy: &RunPolicy) -> (Vec<String>, Vec<String>) {
    let allow_extra = expand_rules(&policy.allow);
    let deny_extra = expand_rules(&policy.deny);

    let lifted: BTreeSet<&str> = allow_extra.iter().map(|p| tool_head(p)).collect();

    let mut allowed: Vec<String> = DEFAULT_ALLOW.iter().map(|s| s.to_string()).collect();
    allowed.extend(allow_extra.iter().cloned());

    let mut disallowed: Vec<String> = DEFAULT_DENY_TOOLS
        .iter()
        .filter(|d| !lifted.contains(tool_head(d)))
        .map(|s| s.to_string())
        .collect();
    // Edit(path) rules cover ALL file-editing tools (Write included) in Claude
    // Code's permission checks; a Write(path) rule would be silently ignored.
    for p in SENSITIVE_PATHS {
        disallowed.push(format!("Read({p})"));
        disallowed.push(format!("Edit({p})"));
    }
    disallowed.extend(deny_extra);

    // A denied pattern must not also be allowed (deny wins; drop the allow).
    let deny_set: BTreeSet<&String> = disallowed.iter().collect();
    allowed.retain(|a| !deny_set.contains(a));
    allowed.dedup();
    disallowed.dedup();
    (allowed, disallowed)
}

/// Human-readable policy section appended to the briefing so every agent kind
/// sees the rules in-context (claude additionally gets them enforced natively).
fn policy_briefing(policy: &RunPolicy) -> String {
    let (_, disallowed) = effective_tools(policy);
    let mut out = String::from(
        "## Headless run rules\nYou are running unattended in CI: no human can approve \
         anything mid-run. Work autonomously, commit your work, and finish. Denied for \
         this run (any attempt resolves as a deny, never a prompt):\n",
    );
    for d in &disallowed {
        out.push_str(&format!("- {d}\n"));
    }
    out.push('\n');
    out
}

// ---------- agent command ----------

/// Build (program, argv) for the chosen agent CLI, mirroring the governance of
/// agent_run::build_command but non-interactive: claude runs in `-p` print mode
/// with --permission-mode default, so any tool outside the allow list is
/// auto-denied without prompting. codex runs under a generated `permissions`
/// profile (R2) with the credential read-denies intact; opencode gets the same
/// credential-deny `permission` block through OPENCODE_CONFIG_CONTENT at spawn.
pub(crate) fn agent_argv(
    agent: &str,
    briefing: &str,
    task: &str,
    policy: &RunPolicy,
) -> (String, Vec<String>) {
    match agent {
        "claude" => {
            let (allowed, disallowed) = effective_tools(policy);
            // The task rides right after -p: claude's tool-list flags are
            // variadic and would swallow a trailing positional prompt.
            let mut args = vec![
                "-p".to_string(),
                task.to_string(),
                "--append-system-prompt".to_string(),
                briefing.to_string(),
                "--permission-mode".to_string(),
                "default".to_string(),
            ];
            if !allowed.is_empty() {
                args.push("--allowedTools".to_string());
                args.push(allowed.join(","));
            }
            if !disallowed.is_empty() {
                args.push("--disallowedTools".to_string());
                args.push(disallowed.join(","));
            }
            ("claude".to_string(), args)
        }
        "codex" => {
            // R2: the codex permission profile (credential read-denies + workspace
            // sandbox + no-approval) replaces the old bypass flag.
            let mut args = vec!["exec".to_string()];
            args.extend(crate::even_agents::policy::codex_credential_deny_args(false));
            args.push(format!("{briefing}\n# Task\n{task}"));
            ("codex".to_string(), args)
        }
        _ => (
            "opencode".to_string(),
            vec!["run".to_string(), format!("{briefing}\n# Task\n{task}")],
        ),
    }
}

// ---------- git / worktree ----------

fn run_git(repo: &str, args: &[&str]) -> Result<String, String> {
    let out = crate::proc::git()
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

fn is_git_repo(cwd: &str) -> bool {
    run_git(cwd, &["rev-parse", "--is-inside-work-tree"])
        .map(|s| s == "true")
        .unwrap_or(false)
}

/// Isolated worktree for a CI run: branch `even/ci-<ts>` under ~/.even/worktrees.
/// The `ci-` namespace can't collide with the desktop app's `even/agent-N`.
fn make_worktree(repo: &str, ts: i64) -> Option<(String, String)> {
    let home = crate::home_var().ok()?;
    let base = std::path::Path::new(repo)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "repo".into());
    let dir = format!("{home}/.even/worktrees");
    let _ = std::fs::create_dir_all(&dir);
    let path = format!("{dir}/{base}-ci-{ts}");
    let branch = format!("even/ci-{ts}");
    run_git(repo, &["worktree", "add", "-b", &branch, &path])
        .ok()
        .map(|_| (path, branch))
}

// ---------- run ----------

struct Summary {
    run_id: String,
    agent: String,
    cwd: String,
    worktree: Option<String>,
    branch: Option<String>,
    exit_code: i32,
    timed_out: bool,
    duration_ms: i64,
    audit_head_seq: Option<u64>,
    audit_head_hash: Option<String>,
}

fn print_summary(s: &Summary, json: bool) {
    if json {
        println!(
            "{}",
            serde_json::json!({
                "run_id": s.run_id,
                "agent": s.agent,
                "cwd": s.cwd,
                "worktree": s.worktree,
                "branch": s.branch,
                "exit_code": s.exit_code,
                "timed_out": s.timed_out,
                "duration_ms": s.duration_ms,
                "audit_head_seq": s.audit_head_seq,
                "audit_head_hash": s.audit_head_hash,
            })
        );
    } else {
        let outcome = if s.timed_out {
            "timed out (killed)".to_string()
        } else if s.exit_code == 0 {
            "succeeded".to_string()
        } else {
            format!("failed (exit {})", s.exit_code)
        };
        println!("even run: {} {} in {}ms", s.run_id, outcome, s.duration_ms);
        if let (Some(w), Some(b)) = (&s.worktree, &s.branch) {
            println!("even run: work is on branch {b} (worktree {w})");
        }
        match (&s.audit_head_hash, s.audit_head_seq) {
            (Some(h), Some(seq)) => {
                println!("even run: audit ledger head seq {seq} hash {h}")
            }
            _ => println!("even run: audit ledger unavailable (run not recorded)"),
        }
    }
}

/// The whole headless path. Returns the process exit code; never touches Tauri.
pub(crate) fn run_headless(argv: &[String]) -> i32 {
    if argv.iter().any(|a| a == "--help" || a == "-h") {
        println!("{USAGE}");
        return 0;
    }
    let args = match parse_args(argv) {
        Ok(a) => a,
        Err(e) => {
            eprintln!("even run: {e}\n\n{USAGE}");
            return EXIT_USAGE;
        }
    };
    // An unparseable policy fails BEFORE anything is spawned or claimed.
    let policy = match &args.policy {
        Some(p) => match load_policy(p) {
            Ok(p) => p,
            Err(e) => {
                eprintln!("even run: {e}");
                return EXIT_USAGE;
            }
        },
        None => RunPolicy::default(),
    };
    let cwd = args
        .cwd
        .clone()
        .unwrap_or_else(|| std::env::current_dir().map(|p| p.to_string_lossy().into_owned()).unwrap_or_default());
    let cwd = match std::fs::canonicalize(&cwd) {
        Ok(p) => p.to_string_lossy().into_owned(),
        Err(e) => {
            eprintln!("even run: --cwd {cwd}: {e}");
            return EXIT_USAGE;
        }
    };

    let started = now_ms();
    let run_id = format!("ci-{started}");
    let identity = format!("{}-ci-{started}", args.agent);

    let (run_cwd, worktree, branch) = if !args.no_worktree && is_git_repo(&cwd) {
        match make_worktree(&cwd, started) {
            Some((p, b)) => (p.clone(), Some(p), Some(b)),
            None => {
                eprintln!("even run: could not create a worktree, running directly in {cwd}");
                (cwd.clone(), None, None)
            }
        }
    } else {
        (cwd.clone(), None, None)
    };

    // Same briefing + board claim a UI launch gets, plus the headless rules.
    let termem = TermemState(Mutex::new(Index::open_default().ok()));
    let mut briefing =
        agent_run::headless_briefing(&termem, &cwd, &run_cwd, branch.as_deref(), &identity);
    briefing.push_str(&policy_briefing(&policy));
    let claim_body = match &branch {
        Some(b) => format!("{} (headless CI run {run_id}, worktree {b})", args.task),
        None => format!("{} (headless CI run {run_id})", args.task),
    };
    let claim_id = agent_run::headless_claim(&termem, &cwd, &identity, &claim_body);

    crate::even_agents::audit::note_agent_run(
        "launch",
        &run_id,
        Some(&args.agent),
        Some(&cwd),
        None,
        started,
    );

    let (program, agent_args) = agent_argv(&args.agent, &briefing, &args.task, &policy);
    eprintln!(
        "even run: {run_id} agent={} cwd={run_cwd} timeout={}m",
        args.agent, args.timeout_mins
    );
    if let Some(b) = &branch {
        eprintln!("even run: isolated on branch {b}");
    }

    // Stdio inherited so CI logs show the agent live. EVEN_AGENT_RUN is
    // deliberately NOT set: it would engage the desktop approval-gate hook,
    // which fails OPEN when the app is unreachable; headless policy must come
    // only from the deny-by-default permission flags above.
    let mut cmd = crate::proc::command(&program);
    cmd.args(&agent_args)
        .current_dir(&run_cwd)
        .env("EVEN_AGENT_IDENTITY", &identity)
        .env("EVEN_HEADLESS", "1");
    if args.agent == "opencode" {
        // R2: opencode's real restriction surface is its inline permission block.
        cmd.env(
            "OPENCODE_CONFIG_CONTENT",
            crate::even_agents::policy::opencode_credential_deny_config_json(),
        );
    }
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("even run: could not start `{program}`: {e} (is the {} CLI installed?)", args.agent);
            crate::even_agents::audit::note_agent_run(
                "run_end",
                &run_id,
                Some(&args.agent),
                Some(&cwd),
                Some("spawn_failed"),
                now_ms(),
            );
            return EXIT_USAGE;
        }
    };

    let deadline = started + (args.timeout_mins as i64) * 60_000;
    let mut timed_out = false;
    let exit_code = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status.code().unwrap_or(1),
            Ok(None) => {
                if now_ms() >= deadline {
                    timed_out = true;
                    let _ = child.kill();
                    let _ = child.wait();
                    break EXIT_TIMEOUT;
                }
                std::thread::sleep(Duration::from_millis(500));
            }
            Err(e) => {
                eprintln!("even run: lost track of the agent process: {e}");
                let _ = child.kill();
                break 1;
            }
        }
    };
    let ended = now_ms();

    let status = if timed_out {
        "timeout"
    } else if exit_code == 0 {
        "ok"
    } else {
        "failed"
    };
    crate::even_agents::audit::note_agent_run(
        "run_end",
        &run_id,
        Some(&args.agent),
        Some(&cwd),
        Some(status),
        ended,
    );
    agent_run::headless_record_end(
        &termem,
        &run_id,
        &args.agent,
        &identity,
        &cwd,
        &run_cwd,
        worktree.clone(),
        branch.clone(),
        &args.task,
        claim_id,
        started,
    );
    // Scoreboard outcome record. Inline (not a thread): the process exits right
    // after, and a background writer could be killed mid-line.
    crate::scoreboard::note_headless_end(
        &run_id,
        &args.agent,
        &cwd,
        &run_cwd,
        branch.clone(),
        &args.task,
        started,
        exit_code,
        timed_out,
    );

    let head = crate::even_agents::audit::ledger().and_then(|l| l.head().ok());
    print_summary(
        &Summary {
            run_id,
            agent: args.agent.clone(),
            cwd,
            worktree,
            branch,
            exit_code,
            timed_out,
            duration_ms: ended - started,
            audit_head_seq: head.as_ref().map(|h| h.seq),
            audit_head_hash: head.map(|h| h.hash),
        },
        args.json,
    );
    exit_code
}

// ---------- tests ----------

#[cfg(test)]
mod tests {
    use super::*;

    fn v(args: &[&str]) -> Vec<String> {
        args.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parse_minimal() {
        let a = parse_args(&v(&["--task", "do things"])).unwrap();
        assert_eq!(a.task, "do things");
        assert_eq!(a.agent, "claude");
        assert_eq!(a.timeout_mins, DEFAULT_TIMEOUT_MINS);
        assert!(!a.no_worktree);
        assert!(!a.json);
        assert!(a.cwd.is_none());
        assert!(a.policy.is_none());
    }

    #[test]
    fn parse_full() {
        let a = parse_args(&v(&[
            "--task", "t", "--cwd", "/x", "--agent", "opencode", "--policy", "/p.json",
            "--no-worktree", "--timeout", "5", "--json",
        ]))
        .unwrap();
        assert_eq!(a.cwd.as_deref(), Some("/x"));
        assert_eq!(a.agent, "opencode");
        assert_eq!(a.policy.as_deref(), Some("/p.json"));
        assert!(a.no_worktree);
        assert_eq!(a.timeout_mins, 5);
        assert!(a.json);
    }

    #[test]
    fn parse_rejects_bad_input() {
        assert!(parse_args(&v(&[])).is_err());
        assert!(parse_args(&v(&["--task", ""])).is_err());
        assert!(parse_args(&v(&["--task"])).is_err());
        assert!(parse_args(&v(&["--task", "t", "--agent", "gpt"])).is_err());
        // Registry agents without a governed headless mode are refused, by name.
        let e = parse_args(&v(&["--task", "t", "--agent", "gemini"])).unwrap_err();
        assert!(e.contains("claude, codex, opencode"), "{e}");
        assert!(parse_args(&v(&["--task", "t", "--agent", "grok"])).is_err());
        assert_eq!(parse_args(&v(&["--task", "t", "--agent", "claude_code"])).unwrap().agent, "claude");
        assert!(parse_args(&v(&["--task", "t", "--timeout", "0"])).is_err());
        assert!(parse_args(&v(&["--task", "t", "--timeout", "abc"])).is_err());
        assert!(parse_args(&v(&["--task", "t", "--frobnicate"])).is_err());
    }

    #[test]
    fn policy_loads_and_rejects_garbage() {
        let dir = std::env::temp_dir().join(format!("even-headless-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let good = dir.join("good.json");
        std::fs::write(&good, r#"{"deny": ["network", "git_push"], "allow": ["Bash(npm test:*)"]}"#)
            .unwrap();
        let p = load_policy(good.to_str().unwrap()).unwrap();
        assert_eq!(p.deny, vec!["network", "git_push"]);
        assert_eq!(p.allow, vec!["Bash(npm test:*)"]);

        let bad = dir.join("bad.json");
        std::fs::write(&bad, "{not json").unwrap();
        assert!(load_policy(bad.to_str().unwrap()).is_err());

        let typo = dir.join("typo.json");
        std::fs::write(&typo, r#"{"denny": ["network"]}"#).unwrap();
        assert!(load_policy(typo.to_str().unwrap()).is_err());

        assert!(load_policy(dir.join("missing.json").to_str().unwrap()).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn effective_tools_defaults() {
        let (allow, deny) = effective_tools(&RunPolicy::default());
        assert!(allow.contains(&"Bash".to_string()));
        assert!(allow.contains(&"Edit".to_string()));
        assert!(deny.contains(&"WebFetch".to_string()));
        assert!(deny.contains(&"Bash(git push:*)".to_string()));
        assert!(deny.contains(&"Read(**/.ssh/**)".to_string()));
    }

    #[test]
    fn effective_tools_aliases_and_deny_wins() {
        let p = RunPolicy {
            deny: vec!["shell".into(), "edits".into()],
            allow: vec![],
        };
        let (allow, deny) = effective_tools(&p);
        assert!(deny.contains(&"Bash".to_string()));
        assert!(deny.contains(&"Edit".to_string()));
        assert!(deny.contains(&"Write".to_string()));
        assert!(!allow.contains(&"Bash".to_string()));
        assert!(!allow.contains(&"Edit".to_string()));
    }

    #[test]
    fn scoped_allow_lifts_broad_default_deny() {
        let p = RunPolicy {
            deny: vec![],
            allow: vec!["WebFetch(domain:docs.rs)".into()],
        };
        let (allow, deny) = effective_tools(&p);
        assert!(allow.contains(&"WebFetch(domain:docs.rs)".to_string()));
        assert!(!deny.contains(&"WebFetch".to_string()));
        assert!(deny.contains(&"WebSearch".to_string()));
    }

    #[test]
    fn claude_argv_is_noninteractive_with_flags() {
        let p = RunPolicy {
            deny: vec!["network".into()],
            allow: vec![],
        };
        let (prog, args) = agent_argv("claude", "SYS", "TASK", &p);
        assert_eq!(prog, "claude");
        assert_eq!(args[0], "-p");
        assert!(args.contains(&"--append-system-prompt".to_string()));
        assert!(args.contains(&"--permission-mode".to_string()));
        let dis = args
            .iter()
            .position(|a| a == "--disallowedTools")
            .map(|i| args[i + 1].clone())
            .unwrap();
        assert!(dis.contains("WebFetch"));
        assert!(dis.contains("Bash(git push:*)"));
        assert!(!dis.contains("Write(**/.env)"));
        assert!(dis.contains("Edit(**/.env)"));
        assert_eq!(args[1], "TASK");
    }

    #[test]
    fn opencode_and_codex_get_briefing_inline() {
        let p = RunPolicy::default();
        let (prog, args) = agent_argv("opencode", "SYS", "TASK", &p);
        assert_eq!(prog, "opencode");
        assert_eq!(args[0], "run");
        assert!(args.last().unwrap().contains("SYS"));
        assert!(args.last().unwrap().contains("# Task\nTASK"));
        let (prog, args) = agent_argv("codex", "SYS", "TASK", &p);
        assert_eq!(prog, "codex");
        assert_eq!(args[0], "exec");
        assert!(args.last().unwrap().contains("# Task\nTASK"));
    }
}
