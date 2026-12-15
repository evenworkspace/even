//! Even agent runtime + monitoring.
//!
//! Launch a context-briefed coding agent into a terminal pane (optionally
//! isolated in a git worktree), track it, coordinate it on the termem board, and
//! REMEMBER it across restarts:
//!   - runs persist to ~/.even/agents.json;
//!   - on a fresh backend, any run that was `running` is reconciled to `ended`
//!     (its process died with the previous backend);
//!   - ended runs stay in the panel so you can review / resume / discard them.
//!
//! Worktree isolation: brief/claim/memory anchor to the REPO cwd, but the agent
//! RUNS in a `git worktree` on branch `even/agent-N`. The agent's process is a
//! child of Even (it dies on a full restart), but its work lives on its branch,
//! and Even can `resume` it (claude --continue) in that worktree.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};

use termem::query::Scope;

use crate::TermemState;

/// No PTY output for this long → the agent is "idle" (waiting for input, gated,
/// or finished thinking). Below it the agent is "live". The frontend further
/// derives a "stuck" cue from `last_activity` when an agent stays idle for long.
const IDLE_AFTER_MS: i64 = 20_000;

/// Idle for at least this long → "stuck": a derived read-side flag on the DTO
/// (the watchdog status itself stays live/idle). A remote supervisor polls this
/// to know which agents need attention.
const STUCK_AFTER_MS: i64 = 120_000;

static SEQ: AtomicU64 = AtomicU64::new(0);

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[derive(Clone, Serialize, Deserialize)]
struct AgentRun {
    run_id: String,
    pane_id: String,
    agent_id: String,
    identity: String,
    repo_cwd: String,
    run_cwd: String,
    worktree: Option<String>,
    branch: Option<String>,
    task: String,
    claim_id: i64,
    started_at: i64,
    /// "live" | "idle" | "ended". live/idle are set by the watchdog from PTY
    /// activity; ended is set on stop / pane exit / restart reconciliation.
    status: String,
    /// ms timestamp of the last observed PTY output. Drives idle + stuck.
    #[serde(default)]
    last_activity: i64,
    /// Last observed PTY byte counter (watchdog bookkeeping; not user-facing).
    #[serde(default)]
    last_bytes: u64,
    /// True once orchestrator/launch; an ORCHESTRATOR run supervises a team of
    /// worker agents (it spawns them itself) rather than doing the work directly.
    #[serde(default)]
    orchestrator: bool,
    /// What this helper may touch, declared at launch (helper_perms). `None`
    /// only on records written before permissions existed; `load` migrates
    /// those, so a live record always has one.
    #[serde(default)]
    perms: Option<crate::helper_perms::HelperPerms>,
}

#[derive(Default)]
pub(crate) struct AgentRunState(Mutex<HashMap<String, AgentRun>>);

#[derive(Serialize, Clone)]
pub struct AgentRunDto {
    run_id: String,
    pane_id: String,
    agent_id: String,
    identity: String,
    /// The pane's cwd — the worktree when isolated, else the repo.
    cwd: String,
    /// The folder the agent was launched against (for folder-scoping the list).
    repo_cwd: String,
    task: String,
    started_at: i64,
    status: String,
    /// ms of last PTY output, so the UI can show "idle 4m" / "stuck".
    last_activity: i64,
    /// Derived: idle past STUCK_AFTER_MS. Lets a non-UI reader (relay) flag a
    /// stuck agent without re-deriving it from last_activity.
    stuck: bool,
    orchestrator: bool,
    /// The shell command to spawn/resume the pane with. Only set by launch/resume.
    command: String,
    worktree: Option<String>,
    branch: Option<String>,
    /// The helper's declared permissions, and one compact line describing them.
    perms: Option<crate::helper_perms::HelperPerms>,
    perms_summary: String,
}

fn dto(r: &AgentRun, command: String) -> AgentRunDto {
    AgentRunDto {
        run_id: r.run_id.clone(),
        pane_id: r.pane_id.clone(),
        agent_id: r.agent_id.clone(),
        identity: r.identity.clone(),
        cwd: r.run_cwd.clone(),
        repo_cwd: r.repo_cwd.clone(),
        task: r.task.clone(),
        started_at: r.started_at,
        status: r.status.clone(),
        last_activity: r.last_activity,
        stuck: r.status == "idle" && now_ms() - r.last_activity >= STUCK_AFTER_MS,
        orchestrator: r.orchestrator,
        command,
        worktree: r.worktree.clone(),
        branch: r.branch.clone(),
        perms: r.perms.clone(),
        perms_summary: r
            .perms
            .as_ref()
            .map(|p| crate::helper_perms::summary(p, &r.run_cwd))
            .unwrap_or_default(),
    }
}

// ---------- persistence ----------

fn agents_path() -> Option<String> {
    crate::home_var().ok().map(|h| format!("{h}/.even/agents.json"))
}

/// How many ended runs to keep. Ended runs were never pruned: 266 of them (with
/// full task prompts) made agents.json 800 KB, all of it re-sent to the UI on
/// every live/idle flip, each one re-rendering the whole app. Live and idle runs
/// are always kept; the newest ended ones stay for review/resume.
const MAX_ENDED_RUNS: usize = 100;

/// Run ids to drop so at most MAX_ENDED_RUNS ended runs remain (oldest first).
fn excess_ended(map: &HashMap<String, AgentRun>) -> Vec<String> {
    let mut ended: Vec<&AgentRun> = map.values().filter(|r| r.status == "ended").collect();
    if ended.len() <= MAX_ENDED_RUNS {
        return Vec::new();
    }
    ended.sort_by(|a, b| b.started_at.cmp(&a.started_at));
    ended[MAX_ENDED_RUNS..].iter().map(|r| r.run_id.clone()).collect()
}

fn persist(map: &HashMap<String, AgentRun>) {
    let Some(p) = agents_path() else {
        return;
    };
    let drop: std::collections::HashSet<String> = excess_ended(map).into_iter().collect();
    let mut runs: Vec<&AgentRun> = map.values().filter(|r| !drop.contains(&r.run_id)).collect();
    runs.sort_by(|a, b| a.started_at.cmp(&b.started_at));
    if let Ok(s) = serde_json::to_string_pretty(&runs) {
        if let Some(dir) = std::path::Path::new(&p).parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(&p, s);
    }
}

impl AgentRunState {
    /// Load persisted runs at backend startup: reconcile any non-ended run to
    /// `ended` (its process died with the previous backend) and seed the id
    /// counter past the highest existing run so new ids don't collide.
    pub(crate) fn load() -> Self {
        let mut reconciled: Vec<String> = Vec::new();
        let mut map: HashMap<String, AgentRun> = agents_path()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|s| serde_json::from_str::<Vec<AgentRun>>(&s).ok())
            .unwrap_or_default()
            .into_iter()
            .map(|mut r| {
                // Migration: runs recorded before helpers declared permissions
                // get the posture they would be launched with today.
                if r.perms.is_none() {
                    r.perms = Some(crate::helper_perms::legacy(&r.run_cwd, r.orchestrator));
                }
                if r.status != "ended" {
                    r.status = "ended".into();
                    crate::recorder::record_end(&r.run_id, "restart");
                    reconciled.push(r.run_id.clone());
                }
                (r.run_id.clone(), r)
            })
            .collect();
        for id in excess_ended(&map) {
            map.remove(&id);
        }
        let max = map
            .values()
            // Pane ids too: a resumed run sits in a pane numbered past its own
            // id, and a new helper must not be given that pane's name.
            .flat_map(|r| [r.run_id.strip_prefix("run-"), r.pane_id.strip_prefix("agent-")])
            .filter_map(|s| s.and_then(|s| s.parse::<u64>().ok()))
            .max()
            .unwrap_or(0);
        SEQ.store(max, Ordering::Relaxed);
        persist(&map);
        // Scoreboard reads the persisted run records back, so this rides after persist.
        for id in &reconciled {
            crate::scoreboard::note_run_end(id, "restart");
        }
        AgentRunState(Mutex::new(map))
    }
}

// ---------- launch command + git ----------

/// Write `content` to a per-run file and return a shell reference that reads it
/// back at run time — `"$(cat <path>)"`. This keeps the big multi-line briefing
/// OUT of the visible launch command (otherwise the shell echoes it as a wall of
/// `quote>` continuation lines). Falls back to inline quoting if the write fails.
fn prompt_ref(run_id: &str, name: &str, content: &str) -> String {
    if let Ok(home) = crate::home_var() {
        let path = format!("{home}/.even/runs/{run_id}/{name}");
        if let Some(dir) = std::path::Path::new(&path).parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if std::fs::write(&path, content).is_ok() {
            return format!("\"$(cat {})\"", termem::resume::shell_quote(&path));
        }
    }
    termem::resume::shell_quote(content)
}

/// Write a per-run config file under `~/.even/runs/<run_id>/` and return its path,
/// for CLIs that take configuration by path (opencode's `OPENCODE_CONFIG`). The
/// path is NOT shell-quoted with a `$(cat ...)` reference — it is the file itself.
fn run_config_file(run_id: &str, name: &str, content: &str) -> Option<String> {
    let home = crate::home_var().ok()?;
    let path = format!("{home}/.even/runs/{run_id}/{name}");
    if let Some(dir) = std::path::Path::new(&path).parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    std::fs::write(&path, content).ok()?;
    Some(path)
}

#[allow(clippy::too_many_arguments)]
fn build_command(
    agent_id: &str,
    run_id: &str,
    identity: &str,
    system: &str,
    task: &str,
    plan: bool,
    perms: &crate::helper_perms::HelperPerms,
    run_cwd: &str,
) -> String {
    // EVEN_AGENT_RUN/IDENTITY tag the process so the PreToolUse gate hook (a)
    // auto-allows safe tools, keeping the agent autonomous, (b) pauses risky
    // Bash for approval, and (c) checks every call against the helper's
    // declared permissions (helper_perms). The hook keeps firing under
    // Claude's bypassPermissions mode (verified on Claude Code 2.1.340), which
    // is what lets bypass mode (crate::bypass) be switched off mid-run, and
    // what keeps bypass from widening a helper's declared scope.
    //
    // `unset` first: the pane's login shell re-reads the user's rc files,
    // which may export the very secrets Even keeps from helpers.
    let env = format!("{}{}", crate::secret_guard::helper_unset_prefix(agent_id), env_tag(run_id, identity));
    // An agent without Even's gate hook can't be held to a read-only helper's
    // permissions call by call, so it starts in its own read-only mode.
    let plan = plan || (is_gateless(agent_id) && perms.write.is_empty() && !perms.shell);
    let task_q = termem::resume::shell_quote(task);
    match agent_id {
        // Both the briefing (system prompt) and the task (first user message) are
        // read from files, so the launch command is a single clean line — the
        // human sees the task in the agent's own UI, not as a wall of `quote>`.
        "claude" => {
            let sys_ref = prompt_ref(run_id, "system.md", system);
            let task_ref = prompt_ref(run_id, "task.md", task);
            // Plan-first: launch in Claude Code's read-only plan mode. It
            // researches and proposes a plan WITHOUT editing files or running
            // commands, then waits for the human to approve (in the agent's own
            // TUI) before acting — a natural review gate. Only Claude Code has a
            // native plan mode; codex/opencode ignore this.
            // Bypass mode (read at launch): Claude's own never-ask posture. The
            // gate hook still runs under it, so the Even gate stays live and
            // follows the toggle mid-run. An explicit plan-first launch wins.
            let mode_flag = if plan {
                "--permission-mode plan ".to_string()
            } else {
                bypass_claude_flags()
            };
            format!(
                "{env} claude {mode_flag}{}--append-system-prompt {sys_ref} {task_ref}",
                claude_settings_flag(run_id, perms)
            )
        }
        // Codex has no append-system-prompt flag, so fold the context + task into
        // one prompt — also read from a file to keep the command line clean.
        "codex" => {
            let prompt = format!("{system}\n\n# Task\n{task}");
            let prompt_r = prompt_ref(run_id, "prompt.md", &prompt);
            format!("{env} codex {}{prompt_r}", codex_flags(perms, run_cwd))
        }
        // opencode likewise has no append-system-prompt flag, so the briefing + task
        // ride as one message. Its permission policy is a config file pointed to by
        // OPENCODE_CONFIG — no permission-skipping flag.
        "opencode" => {
            let prompt = format!("{system}\n\n# Task\n{task}");
            let prompt_r = prompt_ref(run_id, "prompt.md", &prompt);
            format!("{env} {}opencode run {prompt_r}", opencode_env(run_id, perms))
        }
        // Grok's TUI takes the first message as a positional prompt and extra
        // system rules via --rules. It loads Claude Code's hooks
        // (~/.claude/settings.json), so the Even gate hook applies as it does
        // for Claude. Plan-first uses Grok's own plan mode; bypass maps
        // Claude's never-ask flags onto Grok's spelling.
        "grok" => {
            let sys_ref = prompt_ref(run_id, "system.md", system);
            let task_ref = prompt_ref(run_id, "task.md", task);
            format!("{env} grok {}--rules {sys_ref} {task_ref}", grok_flags(plan))
        }
        // Gemini CLI has no append-system-prompt flag, so the briefing + task
        // ride as one message, started in the interactive TUI (-i). It runs in
        // its default approval mode, which asks in the pane before any shell
        // command or file write: Even has no gate hook in Gemini yet, so bypass
        // mode is deliberately not applied to it.
        "gemini" => {
            let prompt = format!("{system}\n\n# Task\n{task}");
            let prompt_r = prompt_ref(run_id, "prompt.md", &prompt);
            format!("{env} gemini --approval-mode default -i {prompt_r}")
        }
        // The rest have no Even gate hook either, so they follow Gemini's rule:
        // each starts in the mode that asks in the pane, and bypass mode is
        // never applied. Plan-first uses the CLI's own read-only mode.
        "antigravity" | "copilot" | "kilo" | "cursor" => {
            // Kilo is started without the project's own config (see
            // asking_command), which also stops it reading AGENTS.md itself.
            let first = if agent_id == "kilo" {
                "Before you start, read AGENTS.md in your folder if there is one.\n\n"
            } else {
                ""
            };
            let prompt = format!("{system}\n\n{first}# Task\n{task}");
            let prompt_r = prompt_ref(run_id, "prompt.md", &prompt);
            let start = asking_command(agent_id, run_id);
            match agent_id {
                "antigravity" if plan => format!("{env} {start} --mode plan -i {prompt_r}"),
                "copilot" if plan => format!("{env} {start} --mode plan -i {prompt_r}"),
                "antigravity" | "copilot" => format!("{env} {start} -i {prompt_r}"),
                "kilo" if plan => format!("{env} {start} --agent plan --prompt {prompt_r}"),
                "kilo" => format!("{env} {start} --prompt {prompt_r}"),
                // Cursor's plan switch is off in the registry until it has been
                // tried on a signed-in, current build.
                _ if plan => format!("{env} {start} --plan {prompt_r}"),
                _ => format!("{env} {start} {prompt_r}"),
            }
        }
        // Qwen Code is a Gemini CLI fork that also takes extra system rules.
        "qwen" => {
            let sys_ref = prompt_ref(run_id, "system.md", system);
            let task_ref = prompt_ref(run_id, "task.md", task);
            let program = crate::agents::agent_program(agent_id);
            let trust = qwen_folder_trust_env(run_id);
            let mode = if plan { "plan" } else { "default" };
            format!("{env} {trust}{program} --approval-mode {mode} --append-system-prompt {sys_ref} -i {task_ref}")
        }
        _ => format!("printf '%s\\n' {task_q}"),
    }
}

/// Agents Even launches that never reach its permission checks (no gate hook,
/// plugin or sandbox profile): their own prompts in the pane are the boundary.
/// The registry keeps `chat` off for exactly these. Codex counts as covered: its
/// sandbox profile carries the helper's permissions.
fn is_gateless(agent_id: &str) -> bool {
    crate::agents::agent_spec(agent_id).is_some_and(|s| !s.capabilities.chat)
}

/// Turns off Antigravity's auto mode for one session. `agentMode` defaults to
/// "auto", which edits files without asking; blank is its ask-first default.
/// `--settings` applies to this run only, so the user's own setting is kept.
const ANTIGRAVITY_ASK_FLAGS: &str = r#"--settings '{"agentMode":""}'"#;

/// How a CLI without Even's gate hook is started so that it asks in the pane
/// before it edits files or runs commands.
fn asking_command(agent_id: &str, run_id: &str) -> String {
    let program = crate::agents::agent_program(agent_id);
    match agent_id {
        "antigravity" => format!("{program} {ANTIGRAVITY_ASK_FLAGS}"),
        // Kilo runs commands in the workspace without asking unless told not
        // to. The inline config sits on top of the user's own. A kilo.json in
        // the repo could still loosen it through its agent rules, and Kilo has
        // no trust prompt, so project config is left out.
        "kilo" => {
            let cfg = crate::even_agents::policy::kilo_ask_config_json();
            let cfg = prompt_ref(run_id, "kilo.json", &cfg);
            format!("KILO_DISABLE_PROJECT_CONFIG=1 KILO_CONFIG_CONTENT={cfg} {program}")
        }
        "qwen" => format!("{}{program} --approval-mode default", qwen_folder_trust_env(run_id)),
        _ => program,
    }
}

/// Continue the latest session of an agent without Even's gate hook, in the
/// same ask-first mode a launch uses. None for any other agent.
pub(crate) fn asking_resume(agent_id: &str, run_id: &str) -> Option<String> {
    let flag = match agent_id {
        "antigravity" | "copilot" | "kilo" | "qwen" => "--continue",
        // `resume` (the latest chat) works in old and new Cursor CLI builds;
        // older ones have no `--continue`.
        "cursor" => "resume",
        _ => return None,
    };
    Some(format!("{} {flag}", asking_command(agent_id, run_id)))
}

/// `asking_resume`'s command, in the CLI's own read-only mode.
fn read_only_resume(agent_id: &str, cmd: &str) -> String {
    match agent_id {
        "antigravity" | "copilot" => cmd.replacen(" --continue", " --mode plan --continue", 1),
        "kilo" => cmd.replacen(" --continue", " --agent plan --continue", 1),
        "qwen" => cmd.replacen("--approval-mode default", "--approval-mode plan", 1),
        _ => cmd.to_string(),
    }
}

/// Turns on Qwen Code's own folder trust prompt for a run. It is off by
/// default, and without it a `.qwen/settings.json` in the repo can pre-approve
/// shell commands. The answer is remembered per folder. On a machine where an
/// administrator manages Qwen's settings, theirs are left in place.
fn qwen_folder_trust_env(run_id: &str) -> String {
    let managed = [
        "/Library/Application Support/QwenCode/settings.json",
        "/etc/qwen-code/settings.json",
        "C:\\ProgramData\\qwen-code\\settings.json",
    ];
    if std::env::var_os("QWEN_CODE_SYSTEM_SETTINGS_PATH").is_some()
        || managed.iter().any(|p| std::path::Path::new(p).exists())
    {
        return String::new();
    }
    run_config_file(run_id, "qwen.json", r#"{"security":{"folderTrust":{"enabled":true}}}"#)
        .map(|p| format!("QWEN_CODE_SYSTEM_SETTINGS_PATH={} ", termem::resume::shell_quote(&p)))
        .unwrap_or_default()
}

/// `--settings <file> ` routing read tools through the Even hook, for a
/// helper whose reads are scoped; "" otherwise.
fn claude_settings_flag(run_id: &str, perms: &crate::helper_perms::HelperPerms) -> String {
    let Ok(home) = crate::home_var() else { return String::new() };
    let hook = format!("node {home}/.even/even-gate.mjs");
    match crate::helper_perms::claude_settings_json(perms, &hook)
        .and_then(|j| run_config_file(run_id, "claude-settings.json", &j))
    {
        Some(path) => format!("--settings {} ", termem::resume::shell_quote(&path)),
        None => String::new(),
    }
}

/// Codex's `-c` args from the helper's declared permissions (shell-quoted,
/// trailing space). Codex runs no hooks, so its sandbox profile is its
/// boundary. Bypass mode only removes MCP approval prompts here: it no longer
/// swaps in the write-anywhere profile, because bypass must not widen a
/// helper beyond what it declared.
fn codex_flags(perms: &crate::helper_perms::HelperPerms, run_cwd: &str) -> String {
    let mut args = crate::helper_perms::codex_args(perms, run_cwd);
    let configured = crate::agents::codex_mcp_server_names();
    // Always: without the run's id, Even's MCP servers can't tell a helper from
    // the user and skip its permission check.
    args.extend(crate::even_agents::policy::codex_even_mcp_env_args(&configured));
    if crate::bypass::enabled() {
        args.extend(crate::even_agents::policy::codex_mcp_bypass_approval_args(&configured));
    }
    let mut out = String::new();
    for a in args {
        out.push_str(&termem::resume::shell_quote(&a));
        out.push(' ');
    }
    out
}

/// `OPENCODE_CONFIG=<file> ` with the helper's permission config.
fn opencode_env(run_id: &str, perms: &crate::helper_perms::HelperPerms) -> String {
    match run_config_file(run_id, "opencode.json", &crate::helper_perms::opencode_config_json(perms)) {
        Some(path) => format!("OPENCODE_CONFIG={} ", termem::resume::shell_quote(&path)),
        None => String::new(),
    }
}

/// The env prefix a launched run carries. Deliberately NO `EVEN_AGENT_TOKEN`
/// (WP16 / B2): this string is a shell command line typed into a visible pane.
/// It lands in the scrollback, the user's shell history and `ps` output, so a
/// secret placed here would not be one. Nor would it buy anything today: a
/// pane-launched run has no install id (`EVEN_AGENT_RUN=run-N`, not
/// `chat:<install_id>`), so it carries no memory grant and the bridge treats it
/// as an untagged caller, the same as the user's own shell. It reads memory only
/// when the user turns terminal access on. If a pane run ever needs a real
/// identity, the token must reach it off the command line (an env passed to the
/// PTY, not a prefix), not by loosening this.
fn env_tag(run_id: &str, identity: &str) -> String {
    format!(
        "EVEN_AGENT_RUN={} EVEN_AGENT_IDENTITY={}",
        termem::resume::shell_quote(run_id),
        termem::resume::shell_quote(identity)
    )
}

/// Grok's flags for a pane command line, in Claude's rules spelled for Grok
/// (shell-quoted, trailing space): plan mode when asked for, else the never-ask
/// mode while bypass is on. The credential-path denies go along every time,
/// because Grok's file reads don't reach the Even hook.
fn grok_flags(plan: bool) -> String {
    let mut args = if crate::bypass::enabled() && !plan {
        crate::bypass::claude_args()
    } else {
        crate::even_agents::policy::claude_legacy_args()
    };
    if plan {
        args.splice(0..0, ["--permission-mode".to_string(), "plan".to_string()]);
    }
    let mut out = String::new();
    for a in crate::agents::grok_permission_args(&args) {
        out.push_str(&termem::resume::shell_quote(&a));
        out.push(' ');
    }
    out
}

/// Claude's bypass flags for a pane command line (shell-quoted, trailing
/// space), or "" when bypass mode is off.
fn bypass_claude_flags() -> String {
    if !crate::bypass::enabled() {
        return String::new();
    }
    let mut out = String::new();
    for a in crate::bypass::claude_args() {
        out.push_str(&termem::resume::shell_quote(&a));
        out.push(' ');
    }
    out
}

/// Which conversation a resume picks up.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Continue {
    /// The most recent one in the folder.
    Latest,
    /// Ask in the CLI's own picker, where it has one.
    Pick,
    /// This one: a session id, or Gemini's chat file.
    Session(String),
}

/// Command to RESUME an agent in its existing worktree (continue its session),
/// under its (possibly widened or narrowed) declared permissions. A resume
/// launched while bypass mode is on drops the prompts, not the boundary.
fn resume_command(
    agent_id: &str,
    run_id: &str,
    identity: &str,
    perms: &crate::helper_perms::HelperPerms,
    run_cwd: &str,
    which: &Continue,
) -> String {
    let env = format!("{}{}", crate::secret_guard::helper_unset_prefix(agent_id), env_tag(run_id, identity));
    let session = match which {
        Continue::Session(s) => Some(termem::resume::shell_quote(s)),
        _ => None,
    };
    let pick = *which == Continue::Pick;
    match agent_id {
        "claude" => {
            let how = match &session {
                Some(s) => format!("--resume {s}"),
                None if pick => "--resume".to_string(),
                None => "--continue".to_string(),
            };
            format!("{env} claude {}{}{how}", bypass_claude_flags(), claude_settings_flag(run_id, perms))
        }
        "codex" => {
            let how = match &session {
                Some(s) => s.as_str(),
                None if pick => "",
                None => "--last",
            };
            format!("{env} codex resume {}{how}", codex_flags(perms, run_cwd)).trim_end().to_string()
        }
        // Resume continues the last session in opencode's interactive TUI (-c),
        // so the human can pick the work back up and drive it.
        "opencode" => {
            let how = session.map(|s| format!("--session {s}")).unwrap_or_else(|| "--continue".into());
            format!("{env} {}opencode {how}", opencode_env(run_id, perms))
        }
        "grok" => format!("{env} grok {}--continue", grok_flags(false)),
        "gemini" => {
            let how = session.map(|s| format!("--session-file {s}")).unwrap_or_else(|| "--resume latest".into());
            format!("{env} gemini --approval-mode default {how}")
        }
        _ => match asking_resume(agent_id, run_id) {
            // Read-only helpers of these agents launch in the CLI's own plan
            // mode (build_command), so they come back in it.
            Some(cmd) if perms.write.is_empty() && !perms.shell => {
                format!("{env} {}", read_only_resume(agent_id, &cmd))
            }
            Some(cmd) => format!("{env} {cmd}"),
            None => format!("{env} true"),
        },
    }
}

/// The run a pane belonged to, ended or not: the one last active in it.
fn last_run_in_pane<'a>(map: &'a HashMap<String, AgentRun>, pane_id: &str) -> Option<&'a AgentRun> {
    map.values().filter(|r| r.pane_id == pane_id).max_by_key(|r| (r.last_activity, r.started_at))
}

/// `(run id, agent id)` of the helper whose pane Even is about to bring back.
pub(crate) fn helper_to_reopen(app: &AppHandle, pane_id: &str) -> Option<(String, String)> {
    let state = app.try_state::<AgentRunState>()?;
    let map = state.0.lock().unwrap_or_else(|e| e.into_inner());
    last_run_in_pane(&map, pane_id).map(|r| (r.run_id.clone(), r.agent_id.clone()))
}

/// Bring a helper back in its own pane after a restart, with its run id and
/// the permissions saved for it. A plain resume would start it as if the user
/// had, with no limits. None when there is no record of the run any more, or
/// when the agent in the pane is one Even may not start.
pub(crate) fn reopen_in_pane(app: &AppHandle, pane_id: &str, agent_id: &str, which: &Continue) -> Option<String> {
    launchable_agent(agent_id).ok()?;
    let now = now_ms();
    let (run_id, repo_cwd, command) = {
        let state = app.try_state::<AgentRunState>()?;
        let mut map = state.0.lock().unwrap_or_else(|e| e.into_inner());
        let run_id = last_run_in_pane(&map, pane_id)?.run_id.clone();
        let r = map.get_mut(&run_id)?;
        let command = reopen_command(r, agent_id, which);
        r.status = "live".into();
        r.last_activity = now;
        r.last_bytes = 0;
        let repo_cwd = r.repo_cwd.clone();
        persist(&map);
        (run_id, repo_cwd, command)
    };
    crate::even_agents::audit::note_agent_run(
        "resume", &run_id, Some(agent_id), Some(&repo_cwd), None, now,
    );
    crate::recorder::record_resume(&run_id);
    let _ = app.emit("agents-changed", ());
    Some(command)
}

fn reopen_command(r: &AgentRun, agent_id: &str, which: &Continue) -> String {
    let perms = r.perms.clone().unwrap_or_else(|| crate::helper_perms::legacy(&r.run_cwd, r.orchestrator));
    resume_command(agent_id, &r.run_id, &r.identity, &perms, &r.run_cwd, which)
}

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

fn make_worktree(repo: &str, n: u64) -> Option<(String, String)> {
    let home = crate::home_var().ok()?;
    let base = std::path::Path::new(repo)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| "repo".into());
    let dir = format!("{home}/.even/worktrees");
    let _ = std::fs::create_dir_all(&dir);
    let path = format!("{dir}/{base}-agent-{n}");
    let branch = format!("even/agent-{n}");
    // One at a time: launches run beside each other, and two `worktree add` in
    // one repository can fail on git's own lock files.
    static ONE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    run_git(repo, &["worktree", "add", "-b", &branch, &path])
        .ok()
        .map(|_| (path, branch))
}

fn remove_worktree(repo: &str, worktree: &str, branch: Option<&str>) {
    let _ = run_git(repo, &["worktree", "remove", "--force", worktree]);
    if let Some(b) = branch {
        let _ = run_git(repo, &["branch", "-D", b]);
    }
}

/// How many facts a briefing may carry. A briefing is an agent's OPENING
/// context, not a memory dump: past ~20 lines it stops orienting the agent and
/// starts crowding out the actual task.
const BRIEF_FACT_LIMIT: usize = 20;

/// The window "recent activity" covers, in days.

/// The names a project answers to in the graph: the folder's basename (how
/// people and extracted facts refer to it, e.g. "Even") and its absolute path
/// (how tooling refers to it). Entity matching is case-insensitive over names
/// and aliases, so both are worth asking for.
fn project_aliases(repo_cwd: &str) -> Vec<String> {
    let path = repo_cwd.trim().trim_end_matches(['/', '\\']);
    if path.is_empty() {
        return vec![];
    }
    let base = std::path::Path::new(path)
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .filter(|s| !s.is_empty());
    match base {
        Some(b) if b != path => vec![b, path.to_string()],
        Some(b) => vec![b],
        None => vec![path.to_string()],
    }
}

/// The project's context out of Even Memory: facts the user's assistant holds
/// about this folder's project or company (never personal profile facts).
///
/// Degrades to an empty string, never an error and never a stall: memory turned
/// off by managed policy is not consulted at all, and an unopenable memory
/// contributes nothing. An agent launch must never depend on memory.
fn memory_context(repo_cwd: &str) -> String {
    if crate::policy::get().memory_disabled {
        return String::new();
    }
    let Ok(conn) = crate::memory::open() else {
        return String::new();
    };
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut lines: Vec<String> = Vec::new();
    for name in project_aliases(repo_cwd) {
        let q = crate::memory::ListQuery {
            status: Some("active".into()),
            query: Some(name),
            limit: Some(BRIEF_FACT_LIMIT),
            ..Default::default()
        };
        let Ok(rows) = crate::memory::list(&conn, &q) else { continue };
        for f in rows {
            if lines.len() >= BRIEF_FACT_LIMIT {
                break;
            }
            if !matches!(f.kind.as_str(), "project" | "company" | "procedure" | "commitment") {
                continue;
            }
            if seen.insert(f.id.clone()) {
                lines.push(format!("- {}", f.text.trim()));
            }
        }
    }
    if lines.is_empty() {
        return String::new();
    }
    format!("## Known context (from Even Memory)\n{}\n\n", lines.join("\n"))
}

/// The agent's CONTEXT, delivered as a system prompt (the task itself rides as
/// the first user message). Identity, Even control surface, worktree rules, this
/// project's memory, and active board claims.
fn assemble_briefing(
    termem: &TermemState,
    repo_cwd: &str,
    run_cwd: &str,
    branch: Option<&str>,
    identity: &str,
) -> String {
    let mut out = String::new();
    out.push_str(&format!("# Even briefing — you are {identity}\n"));
    out.push_str(&format!(
"You're working in {run_cwd}, launched via Even to do the task in the first message. You \
           control all of Even through your wired MCP tools: the workspace + terminals \
           (even_workspace, even_terminal_read, even_run_in_pane, even_focus_pane); the in-app \
           browser (browser_*); apps (even_open_app / app_*); any of Even's own commands (even_command); Even's own UI (even_ui_snapshot, \
           even_ui_click, even_ui_type, even_ui_key: click any button and fill any field in Even's chrome - \
           sidebar, dialogs, top bar - e.g. to connect an Even Connect service end to end after \
           the user gives you the key); the Even to-do list (even_todo_* -- this is the user-visible \
           sidebar list; use it for user-facing todos, NOT your built-in task tracker); skills \
           (even_skill_*); MCP servers (even_mcp_*); integrations \
           (even_integration_*); Docker (even_docker_*); local LLMs (even_llm_*); virtual computers (even_computer_*); launching more \
            agents (even_launch_agent); and the shared board + memory. To show the user another \
            agent's progress, list running agents with even_workspace and read that agent's pane \
            output with even_terminal_read(paneId). Do this on demand when asked, not in a loop, \
            to keep your context lean. Coordinate on the Even board: \
            claim what you touch, post a \"done\" when finished, and do not work on the areas \
            already claimed below.\n\n"
    ));
    if let Some(b) = branch {
        out.push_str(&format!(
            "You are in an ISOLATED git worktree on branch `{b}` (your cwd above). Commit your \
             work to this branch — the human reviews and merges it. Do not switch branches.\n\n"
        ));
    }

    out.push_str(&memory_context(repo_cwd));

    let guard = termem.0.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(index) = guard.as_ref() {
        let conn = index.conn();
        if let Ok(posts) =
            termem::board::read(conn, repo_cwd, Scope::Subtree, 0, Some("claim"), false, 50)
        {
            let lines: Vec<String> = posts
                .iter()
                .map(|p| format!("- {}: {}", p.author.clone().unwrap_or_default(), p.body.trim()))
                .collect();
            if !lines.is_empty() {
                out.push_str("## Active claims (do not collide)\n");
                out.push_str(&lines.join("\n"));
                out.push_str("\n\n");
            }
        }
    }
    out
}

/// Briefing for an ORCHESTRATOR run: decompose a goal, spawn isolated workers
/// via even_launch_agent, supervise them via the board + even_terminal_read, and
/// integrate their branches. Shares the repo's memory + active claims as context.
/// Returned as a system prompt; the goal rides as the first user message.
fn assemble_orchestrator_briefing(termem: &TermemState, repo_cwd: &str, identity: &str) -> String {
    let mut out = String::new();
    out.push_str(&format!("# Even briefing — you are the ORCHESTRATOR ({identity})\n"));
    out.push_str(&format!(
        "You're in {repo_cwd}. Your job is NOT to do the work yourself — it is to break the goal \
         you're given (the first message) into independent subtasks and run a small TEAM of worker \
         agents to accomplish it, then integrate their work. You drive Even through your MCP \
         tools.\n\n\
Your full Even capability set: workspace + terminals (even_workspace, even_terminal_read, \
          even_run_in_pane, even_focus_pane); the in-app browser (browser_*); apps (even_open_app / \
          app_*); any of Even's own commands (even_command); Even's own UI (even_ui_snapshot, even_ui_click, even_ui_type, even_ui_key: click any button and \
          fill any field in Even's chrome - sidebar, dialogs, top bar - e.g. to connect an Even \
          Connect service end to end after the user gives you the key); the Even to-do list \
          (even_todo_* -- this is the user-visible sidebar list; use it for user-facing todos, \
          NOT your built-in task tracker); skills (even_skill_*); MCP servers \
          (even_mcp_*); integrations (even_integration_*); Docker (even_docker_*); local LLMs \
          (even_llm_*); virtual computers (even_computer_*); launching more agents (even_launch_agent); and the shared board + memory.\n\n\
         How to run the team:\n\
         1. DECOMPOSE the goal into 2–4 INDEPENDENT subtasks that won't collide (separate files / \
            areas). If it can't be parallelized, say so and do it as a single worker.\n\
         2. SPAWN a worker per subtask with even_launch_agent (it isolates each worker in its own \
            git worktree on branch even/agent-N off HEAD). Give each a precise, self-contained task.\n\
         3. SUPERVISE: watch progress with even_workspace (see every pane + agent) and \
            even_terminal_read (read a worker's output); each worker also posts claims + a \"done\" \
            to the shared board. If a worker is stuck or wrong, read its pane and relaunch or correct it.\n\
         4. INTEGRATE: when a worker is done, review its branch (git -C its worktree log/diff) and \
            merge it into this working tree, resolving conflicts. Keep subtasks non-overlapping so \
            merges stay clean.\n\
         5. REPORT: post board updates so the human can follow along; post a final \"done\" summary \
            when everything is integrated. Don't spawn more than ~4 workers at once.\n\n"
    ));

    let guard = termem.0.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(index) = guard.as_ref() {
        let conn = index.conn();
        if let Ok(posts) =
            termem::board::read(conn, repo_cwd, Scope::Subtree, 0, Some("claim"), false, 50)
        {
            let lines: Vec<String> = posts
                .iter()
                .map(|p| format!("- {}: {}", p.author.clone().unwrap_or_default(), p.body.trim()))
                .collect();
            if !lines.is_empty() {
                out.push_str("## Active claims (already in progress — don't double-assign)\n");
                out.push_str(&lines.join("\n"));
                out.push_str("\n\n");
            }
        }
    }
    out
}

fn post_claim(termem: &TermemState, cwd: &str, identity: &str, body: &str) -> i64 {
    let guard = termem.0.lock().unwrap_or_else(|e| e.into_inner());
    match guard.as_ref() {
        Some(index) => termem::board::post(index.conn(), cwd, Some(identity), "claim", body).unwrap_or(0),
        None => 0,
    }
}

// ---------- headless (`even run`) support ----------
//
// Thin additive wrappers so the headless CI path (headless.rs) reuses the exact
// governance surface of a UI launch: same briefing, same board claim, same run
// persistence. No pane, PTY, or Tauri State involved.

/// The same context briefing a UI launch assembles (identity, Even control
/// surface, worktree rules, project memory, active board claims).
pub(crate) fn headless_briefing(
    termem: &TermemState,
    repo_cwd: &str,
    run_cwd: &str,
    branch: Option<&str>,
    identity: &str,
) -> String {
    assemble_briefing(termem, repo_cwd, run_cwd, branch, identity)
}

/// Claim the task on the shared board under the run's identity. Returns the
/// claim id (0 when the board is unavailable).
pub(crate) fn headless_claim(termem: &TermemState, cwd: &str, identity: &str, body: &str) -> i64 {
    post_claim(termem, cwd, identity, body)
}

/// Record a finished headless run in ~/.even/agents.json as an ended run (so it
/// shows in the Agents panel for review/resume) and close out its board claim.
/// Reads the file directly instead of going through AgentRunState::load, which
/// would mark a concurrently running desktop app's live agents as ended.
#[allow(clippy::too_many_arguments)]
pub(crate) fn headless_record_end(
    termem: &TermemState,
    run_id: &str,
    agent_id: &str,
    identity: &str,
    repo_cwd: &str,
    run_cwd: &str,
    worktree: Option<String>,
    branch: Option<String>,
    task: &str,
    claim_id: i64,
    started_at: i64,
) {
    let now = now_ms();
    let mut map: HashMap<String, AgentRun> = agents_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str::<Vec<AgentRun>>(&s).ok())
        .unwrap_or_default()
        .into_iter()
        .map(|r| (r.run_id.clone(), r))
        .collect();
    map.insert(
        run_id.to_string(),
        AgentRun {
            run_id: run_id.to_string(),
            pane_id: String::new(),
            agent_id: agent_id.to_string(),
            identity: identity.to_string(),
            repo_cwd: repo_cwd.to_string(),
            run_cwd: run_cwd.to_string(),
            worktree,
            branch: branch.clone(),
            task: task.to_string(),
            claim_id,
            started_at,
            status: "ended".into(),
            last_activity: now,
            last_bytes: 0,
            orchestrator: false,
            perms: None,
        },
    );
    persist(&map);
    let done = match &branch {
        Some(b) => format!("{task} (finished headless, review branch {b})"),
        None => format!("{task} (finished headless)"),
    };
    let guard = termem.0.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(index) = guard.as_ref() {
        let _ = termem::board::post(index.conn(), repo_cwd, Some(identity), "done", &done);
        if claim_id > 0 {
            let _ = termem::board::resolve(index.conn(), claim_id);
        }
    }
}

// ---------- commands ----------

/// The canonical id of a registry agent Even can launch in a pane (aliases such
/// as `claude_code` resolve to `claude`), or an error for anything else.
fn launchable_agent(agent_id: &str) -> Result<String, String> {
    match crate::agents::agent_spec(agent_id) {
        Some(s) if s.capabilities.launch => Ok(s.id.clone()),
        _ => Err(format!("Even can't launch '{agent_id}' as a coding agent")),
    }
}

#[tauri::command(async)]
#[allow(clippy::too_many_arguments)]
pub fn agent_launch(
    termem: State<TermemState>,
    runs: State<AgentRunState>,
    agent_id: String,
    cwd: String,
    task: String,
    isolate: bool,
    plan: bool,
    perms: Option<crate::helper_perms::PermsRequest>,
    launcher_run: Option<String>,
) -> Result<AgentRunDto, String> {
    if cwd.trim().is_empty() {
        return Err("pick a folder first".into());
    }
    let agent_id = launchable_agent(&agent_id)?;
    // Secrets stay behind Even: a key pasted into a task never reaches the
    // helper, its prompt files, the board or the run record.
    let task = crate::secret_guard::scrub(&task);
    let n = SEQ.fetch_add(1, Ordering::Relaxed) + 1;
    let run_id = format!("run-{n}");
    let pane_id = format!("agent-{n}");
    let identity = format!("{agent_id}-agent-{n}");

    let (run_cwd, worktree, branch) = if isolate && is_git_repo(&cwd) {
        match make_worktree(&cwd, n) {
            Some((p, b)) => (p.clone(), Some(p), Some(b)),
            None => (cwd.clone(), None, None),
        }
    } else {
        (cwd.clone(), None, None)
    };

    // Declared up front: what the helper may touch. Folders resolve against
    // where it actually runs (its worktree when isolated).
    let mut perms = crate::helper_perms::resolve(&perms.unwrap_or_default(), &run_cwd)?;
    // Started by another helper: never wider than that helper itself.
    if let Some(parent) = launcher_run.as_deref().filter(|r| r.starts_with("run-")) {
        let map = runs.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(p) = map.get(parent) {
            let pp = p.perms.clone().unwrap_or_else(|| crate::helper_perms::legacy(&p.run_cwd, p.orchestrator));
            // A worktree under ~/.even/worktrees is one Even just made (here or
            // by the UI's isolated launch): a fresh branch, not the parent's files.
            let fresh = worktree.is_some()
                || crate::home_var()
                    .map(|h| std::path::Path::new(&run_cwd).starts_with(format!("{h}/.even/worktrees")))
                    .unwrap_or(false);
            perms = crate::helper_perms::cap(&perms, &pp, &run_cwd, fresh);
        }
    }
    let system = format!(
        "{}{}",
        assemble_briefing(&termem, &cwd, &run_cwd, branch.as_deref(), &identity),
        crate::helper_perms::briefing(&perms, &run_cwd)
    );
    let system = crate::secret_guard::scrub(&system);
    let claim_body = match &branch {
        Some(b) => format!("{task} (agent in pane {pane_id}, worktree {b})"),
        None => format!("{task} (agent in pane {pane_id})"),
    };
    let claim_id = post_claim(&termem, &cwd, &identity, &claim_body);
    let command = build_command(&agent_id, &run_id, &identity, &system, &task, plan, &perms, &run_cwd);
    crate::telemetry::track(
        "agent.launched",
        serde_json::json!({ "agent": agent_id.clone(), "isolated": worktree.is_some(), "plan": plan }),
    );

    let now = now_ms();
    let run = AgentRun {
        run_id: run_id.clone(),
        pane_id,
        agent_id,
        identity,
        repo_cwd: cwd,
        run_cwd,
        worktree,
        branch,
        task,
        claim_id,
        started_at: now,
        status: "live".into(),
        last_activity: now,
        last_bytes: 0,
        orchestrator: false,
        perms: Some(perms),
    };
    let out = dto(&run, command);
    {
        let mut map = runs.0.lock().unwrap_or_else(|e| e.into_inner());
        map.insert(run_id, run);
        persist(&map);
    }
    crate::even_agents::audit::note_agent_run(
        "launch", &out.run_id, Some(&out.agent_id), Some(&out.repo_cwd), None, now,
    );
    crate::recorder::record_start(&out.run_id, &out.agent_id, &out.identity, &out.task, &out.cwd, out.branch.as_deref());
    // Even Memory WP3 capture: agent launch lifecycle event (source "agent", kind "tool").
    Ok(out)
}

/// Launch an ORCHESTRATOR: an agent that decomposes a goal and runs a TEAM of
/// worker agents (each in its own worktree) via its Even-control tools, then
/// reviews + integrates their branches. Runs in the repo itself (not isolated)
/// so it can merge the workers' work.
#[tauri::command(async)]
pub fn agent_orchestrate(
    termem: State<TermemState>,
    runs: State<AgentRunState>,
    agent_id: String,
    cwd: String,
    goal: String,
) -> Result<AgentRunDto, String> {
    if cwd.trim().is_empty() {
        return Err("pick a folder first".into());
    }
    let agent_id = launchable_agent(&agent_id)?;
    let goal = crate::secret_guard::scrub(&goal);
    let n = SEQ.fetch_add(1, Ordering::Relaxed) + 1;
    let run_id = format!("run-{n}");
    let pane_id = format!("agent-{n}");
    let identity = format!("orchestrator-{n}");
    crate::telemetry::track("agent.orchestrated", serde_json::json!({ "agent": agent_id.clone() }));

    // An orchestrator starts workers, reads their worktrees and merges them:
    // full access is the only preset that can do its job.
    let perms = crate::helper_perms::preset("full", &cwd).expect("built-in preset");
    let system = crate::secret_guard::scrub(&format!(
        "{}{}",
        assemble_orchestrator_briefing(&termem, &cwd, &identity),
        crate::helper_perms::briefing(&perms, &cwd)
    ));
    let claim_id = post_claim(
        &termem,
        &cwd,
        &identity,
        &format!("ORCHESTRATING: {goal} (running a team from pane {pane_id})"),
    );
    // An orchestrator decomposes + spawns workers; plan-mode (read-only) would
    // defeat that, so it always runs in normal mode.
    let command = build_command(&agent_id, &run_id, &identity, &system, &goal, false, &perms, &cwd);

    let now = now_ms();
    let run = AgentRun {
        run_id: run_id.clone(),
        pane_id,
        agent_id,
        identity,
        repo_cwd: cwd.clone(),
        run_cwd: cwd,
        worktree: None,
        branch: None,
        task: goal,
        claim_id,
        started_at: now,
        status: "live".into(),
        last_activity: now,
        last_bytes: 0,
        orchestrator: true,
        perms: Some(perms),
    };
    let out = dto(&run, command);
    {
        let mut map = runs.0.lock().unwrap_or_else(|e| e.into_inner());
        map.insert(run_id, run);
        persist(&map);
    }
    crate::even_agents::audit::note_agent_run(
        "launch", &out.run_id, Some(&out.agent_id), Some(&out.repo_cwd), None, now,
    );
    crate::recorder::record_start(&out.run_id, &out.agent_id, &out.identity, &out.task, &out.cwd, out.branch.as_deref());
    Ok(out)
}

/// Current fleet snapshot from the authoritative AgentRunState — active
/// (live/idle) first, then most recent. Shared by the `agent_list` command and
/// the bridge `/agents` route, so a non-UI client (a remote relay) can read live
/// fleet status (`status` + `last_activity` to derive stuck) without depending on
/// a frontend-pushed workspace snapshot.
pub(crate) fn snapshot(app: &AppHandle) -> Vec<AgentRunDto> {
    let state = app.state::<AgentRunState>();
    let map = state.0.lock().unwrap_or_else(|e| e.into_inner());
    let mut v: Vec<AgentRunDto> = map.values().map(|r| dto(r, String::new())).collect();
    v.sort_by(|a, b| {
        let (ar, br) = (a.status != "ended", b.status != "ended");
        br.cmp(&ar).then(b.started_at.cmp(&a.started_at))
    });
    v
}

/// All runs — active (live/idle) first, then most recent. For the Agents panel.
#[tauri::command]
pub async fn agent_list(app: AppHandle) -> Vec<AgentRunDto> {
    // async: a sync command runs on the main thread, and this one serializes
    // every run record, so it stalled the UI on every "agents-changed".
    snapshot(&app)
}

/// Mark a run finished (post done + resolve its claim). Keeps the record so it
/// can be reviewed / resumed / discarded. The frontend kills the PTY + pane.
#[tauri::command(async)]
pub fn agent_stop(termem: State<TermemState>, runs: State<AgentRunState>, run_id: String) {
    let info = {
        let mut map = runs.0.lock().unwrap_or_else(|e| e.into_inner());
        match map.get_mut(&run_id) {
            Some(r) if r.status != "ended" => {
                r.status = "ended".into();
                Some((r.agent_id.clone(), r.repo_cwd.clone(), r.identity.clone(), r.task.clone(), r.branch.clone(), r.claim_id))
            }
            _ => None,
        }
    };
    // The helper's bridge identity dies with its run.
    crate::helper_perms::revoke_token(&run_id);
    if let Some((_agent_id, cwd, identity, task, branch, claim_id)) = info {
        let done = match &branch {
            Some(b) => format!("{task} — finished (review branch {b})"),
            None => format!("{task} — finished"),
        };
        {
            let guard = termem.0.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(index) = guard.as_ref() {
                let _ = termem::board::post(index.conn(), &cwd, Some(&identity), "done", &done);
                let _ = termem::board::resolve(index.conn(), claim_id);
            }
        }
        crate::even_agents::audit::note_agent_run(
            "run_end", &run_id, None, Some(&cwd), Some("ended"), now_ms(),
        );
        crate::recorder::record_end(&run_id, "stopped");
        persist(&runs.0.lock().unwrap_or_else(|e| e.into_inner()));
        // Scoreboard reads the persisted run record back, so this rides after persist.
        crate::scoreboard::note_run_end(&run_id, "stopped");
        // Even Memory WP3 capture: agent stop lifecycle event (source "agent", kind "tool").
        return;
    }
    persist(&runs.0.lock().unwrap_or_else(|e| e.into_inner()));
}

/// A running agent as the Agent Pager sees it (sealed into fleet payloads).
#[derive(Clone, serde::Serialize)]
pub(crate) struct FleetAgent {
    pub run_id: String,
    pub pane_id: String,
    pub agent_id: String,
    pub identity: String,
    pub task: String,
    pub status: String,
    pub last_activity: i64,
}

/// Non-ended runs for the pager's fleet screen, most recent first.
pub(crate) fn list_for_pager(app: &tauri::AppHandle) -> Vec<FleetAgent> {
    let state = app.state::<AgentRunState>();
    let map = state.0.lock().unwrap_or_else(|e| e.into_inner());
    let mut v: Vec<FleetAgent> = map
        .values()
        .filter(|r| r.status != "ended")
        .map(|r| FleetAgent {
            run_id: r.run_id.clone(),
            pane_id: r.pane_id.clone(),
            agent_id: r.agent_id.clone(),
            identity: r.identity.clone(),
            task: r.task.clone(),
            status: r.status.clone(),
            last_activity: r.last_activity,
        })
        .collect();
    v.sort_by_key(|a| std::cmp::Reverse(a.last_activity));
    v
}

/// The pane id of a non-ended run, for prompt injection and tailing.
pub(crate) fn pane_of_run(app: &tauri::AppHandle, run_id: &str) -> Option<String> {
    let state = app.state::<AgentRunState>();
    let map = state.0.lock().unwrap_or_else(|e| e.into_inner());
    map.get(run_id)
        .filter(|r| r.status != "ended")
        .map(|r| r.pane_id.clone())
}

/// Stop a run on behalf of the Agent Pager: the same bookkeeping as
/// `agent_stop`, then tear down the PTY from Rust (there is no frontend click
/// in this path; the pty-exit that follows lets the UI close the pane).
/// Returns true when a non-ended run was actually stopped.
pub(crate) fn stop_for_pager(app: &tauri::AppHandle, run_id: &str) -> bool {
    let pane_id = pane_of_run(app, run_id);
    let Some(pane_id) = pane_id else { return false };
    {
        let termem = app.state::<TermemState>();
        let runs = app.state::<AgentRunState>();
        agent_stop(termem, runs, run_id.to_string());
    }
    crate::pane_kill(app, &pane_id);
    let _ = app.emit("agents-changed", ());
    true
}

/// Resume an ended agent: re-claim, mark running with a fresh pane, and return
/// the resume command (continue its session in its worktree).
#[tauri::command(async)]
pub fn agent_resume(
    termem: State<TermemState>,
    runs: State<AgentRunState>,
    run_id: String,
) -> Result<AgentRunDto, String> {
    let (repo_cwd, identity) = {
        let map = runs.0.lock().unwrap_or_else(|e| e.into_inner());
        let r = map.get(&run_id).ok_or("no such agent")?;
        launchable_agent(&r.agent_id)?;
        (r.repo_cwd.clone(), r.identity.clone())
    };
    let n = SEQ.fetch_add(1, Ordering::Relaxed) + 1;
    let pane_id = format!("agent-{n}");
    let claim_id = post_claim(&termem, &repo_cwd, &identity, &format!("resumed (pane {pane_id})"));

    let now = now_ms();
    let mut map = runs.0.lock().unwrap_or_else(|e| e.into_inner());
    let r = map.get_mut(&run_id).ok_or("no such agent")?;
    r.pane_id = pane_id;
    r.claim_id = claim_id;
    r.status = "live".into();
    r.last_activity = now;
    r.last_bytes = 0;
    let perms = r
        .perms
        .get_or_insert_with(|| crate::helper_perms::legacy(&r.run_cwd, r.orchestrator))
        .clone();
    let command = resume_command(&r.agent_id, &r.run_id, &r.identity, &perms, &r.run_cwd, &Continue::Latest);
    let out = dto(r, command);
    persist(&map);
    drop(map);
    crate::even_agents::audit::note_agent_run(
        "resume", &out.run_id, Some(&out.agent_id), Some(&out.repo_cwd), None, now,
    );
    crate::recorder::record_resume(&out.run_id);
    // Even Memory WP3 capture: agent resume lifecycle event (source "agent", kind "tool").
    Ok(out)
}

/// Discard an ended agent: remove its worktree + branch and drop the record.
#[tauri::command(async)]
pub fn agent_discard(runs: State<AgentRunState>, run_id: String) {
    // Not held while git removes the worktree: that can take seconds, and
    // everything that lists agents waits on this lock.
    let gone = {
        let mut map = runs.0.lock().unwrap_or_else(|e| e.into_inner());
        let gone = map.remove(&run_id);
        persist(&map);
        gone
    };
    if let Some(r) = gone {
        if let Some(wt) = &r.worktree {
            remove_worktree(&r.repo_cwd, wt, r.branch.as_deref());
        }
        crate::recorder::delete_recording(&r.run_id);
        crate::scoreboard::note_discarded(
            &r.run_id, &r.agent_id, &r.repo_cwd, &r.task, r.started_at, r.branch.clone(),
        );
    }
}

// ---------- helper permissions ----------

/// A run's declared permissions and the folder it runs in.
pub(crate) fn perms_of(app: &AppHandle, run_id: &str) -> Option<(crate::helper_perms::HelperPerms, String)> {
    let state = app.state::<AgentRunState>();
    let map = state.0.lock().unwrap_or_else(|e| e.into_inner());
    let r = map.get(run_id)?;
    Some((
        r.perms.clone().unwrap_or_else(|| crate::helper_perms::legacy(&r.run_cwd, r.orchestrator)),
        r.run_cwd.clone(),
    ))
}

/// The name Even gave a helper run, for prompts.
pub(crate) fn name_of(app: &AppHandle, run_id: &str) -> Option<String> {
    let state = app.state::<AgentRunState>();
    let map = state.0.lock().unwrap_or_else(|e| e.into_inner());
    map.get(run_id).map(|r| format!("{} (helper)", if r.identity.trim().is_empty() { &r.agent_id } else { &r.identity }))
}

/// Replace a run's permissions (widen/narrow), persist, refresh the UI.
pub(crate) fn store_perms(app: &AppHandle, run_id: &str, perms: crate::helper_perms::HelperPerms) {
    {
        let state = app.state::<AgentRunState>();
        let mut map = state.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(r) = map.get_mut(run_id) {
            r.perms = Some(perms);
        }
        persist(&map);
    }
    let _ = app.emit("agents-changed", ());
}

/// The non-ended run that owns a pane, if the pane is a helper.
pub(crate) fn run_of_pane(app: &AppHandle, pane_id: &str) -> Option<(String, String)> {
    let state = app.try_state::<AgentRunState>()?;
    let map = state.0.lock().unwrap_or_else(|e| e.into_inner());
    map.values()
        .find(|r| r.pane_id == pane_id && r.status != "ended")
        .map(|r| (r.run_id.clone(), r.agent_id.clone()))
}

// ---------- watchdog ----------

/// Background monitor: every few seconds, sample each non-ended run's PTY
/// activity counter. If it grew, the agent is producing output → "live" and we
/// stamp `last_activity`. If it stalled past `IDLE_AFTER_MS`, → "idle". On any
/// status change, persist + emit "agents-changed" so the Agents panel refreshes.
/// (→ended is handled by the frontend's pty-exit handler, since a finished
/// process keeps its PTY session until the pane is closed.)
pub(crate) fn spawn_watchdog(app: AppHandle) {
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_secs(5));
        let now = now_ms();
        let mut changed = false;
        {
            let state = app.state::<AgentRunState>();
            let mut map = state.0.lock().unwrap_or_else(|e| e.into_inner());
            for r in map.values_mut() {
                if r.status == "ended" {
                    continue;
                }
                // None = pane not connected yet (launch race) → leave as-is.
                if let Some(cur) = crate::pane_activity(&app, &r.pane_id) {
                    if cur > r.last_bytes {
                        r.last_bytes = cur;
                        r.last_activity = now;
                        if r.status != "live" {
                            r.status = "live".into();
                            changed = true;
                        }
                    } else if now - r.last_activity >= IDLE_AFTER_MS && r.status != "idle" {
                        r.status = "idle".into();
                        changed = true;
                    }
                }
            }
            if changed {
                persist(&map);
            }
        }
        if changed {
            let _ = app.emit("agents-changed", ());
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use rusqlite::params;

    fn edit(dir: &str) -> crate::helper_perms::HelperPerms {
        crate::helper_perms::preset("edit", dir).unwrap()
    }

    /// After a restart a helper comes back as the same run, with the limits
    /// saved for it and the session it was in, never as the user's own agent.
    #[test]
    fn a_reopened_helper_keeps_its_run_and_limits() {
        let _env = crate::test_env_lock();
        let mut r = run(41, "ended");
        r.run_cwd = "/work/acme".into();
        r.perms = crate::helper_perms::preset("research", "/work/acme");
        assert!(r.perms.is_some(), "the read-only preset exists");
        let perms = r.perms.clone().unwrap();
        let this = Continue::Session("ses-1".into());
        for id in ["claude", "codex", "opencode", "grok", "gemini", "copilot", "antigravity", "kilo", "qwen"] {
            let cmd = reopen_command(&r, id, &this);
            assert!(cmd.contains("EVEN_AGENT_RUN=run-41"), "{id}: {cmd}");
            assert!(!cmd.contains("dangerously"), "{id}: {cmd}");
        }
        // Agents without Even's hook come back in their own read-only mode.
        for (id, flag) in [
            ("copilot", "--mode plan --continue"),
            ("antigravity", "--mode plan --continue"),
            ("kilo", "--agent plan --continue"),
            ("qwen", "--approval-mode plan --continue"),
        ] {
            let cmd = reopen_command(&r, id, &this);
            assert!(cmd.ends_with(flag), "{id}: {cmd}");
        }
        assert!(reopen_command(&r, "claude", &this).ends_with("--resume ses-1"));
        assert!(reopen_command(&r, "claude", &Continue::Pick).ends_with("--resume"));
        assert!(reopen_command(&r, "claude", &Continue::Latest).ends_with("--continue"));
        let codex = reopen_command(&r, "codex", &this);
        assert!(codex.ends_with(" ses-1"), "{codex}");
        for a in crate::helper_perms::codex_args(&perms, "/work/acme") {
            assert!(codex.contains(&termem::resume::shell_quote(&a)), "missing {a}: {codex}");
        }
        assert!(reopen_command(&r, "opencode", &this).contains("OPENCODE_CONFIG="));
        assert!(reopen_command(&r, "opencode", &this).ends_with("--session ses-1"));
    }

    /// Two runs can name one pane (a helper resumed into it later): the one
    /// last active there is the one that was running.
    #[test]
    fn a_pane_belongs_to_the_run_last_active_in_it() {
        let mut old = run(1, "ended");
        old.pane_id = "agent-9".into();
        old.last_activity = 10;
        let mut new = run(2, "ended");
        new.pane_id = "agent-9".into();
        new.last_activity = 20;
        let map = HashMap::from([(old.run_id.clone(), old), (new.run_id.clone(), new)]);
        assert_eq!(last_run_in_pane(&map, "agent-9").map(|r| r.run_id.as_str()), Some("run-2"));
        assert!(last_run_in_pane(&map, "agent-8").is_none());
    }

    /// A launch while bypass is on starts every CLI in its never-ask posture;
    /// plan-first still wins for Claude; off leaves the commands as before.
    /// Bypass never widens the declared folder scope (Codex keeps its profile).
    #[test]
    fn launch_commands_follow_bypass_mode() {
        let _env = crate::test_env_lock(); // bypass mode is global
        let p = edit("/work/acme");
        let mut offline = p.clone();
        offline.network = false;
        crate::bypass::set_live(true);
        let c = build_command("claude", "bypass-test-1", "claude", "sys", "task", false, &p, "/work/acme");
        assert!(c.contains("bypassPermissions"), "{c}");
        let pl = build_command("claude", "bypass-test-1", "claude", "sys", "task", true, &p, "/work/acme");
        assert!(pl.contains("--permission-mode plan") && !pl.contains("bypassPermissions"), "{pl}");
        let x = build_command("codex", "bypass-test-1", "codex", "sys", "task", false, &offline, "/work/acme");
        assert!(x.contains("approval_policy") && x.contains("network.enabled=false"), "declared, not widened: {x}");
        assert!(!x.contains("\"/\" = \"write\""), "bypass must not grant write-anywhere: {x}");
        assert!(resume_command("claude", "bypass-test-1", "c", &p, "/work/acme", &Continue::Latest).contains("bypassPermissions"));
        assert!(resume_command("codex", "bypass-test-1", "c", &p, "/work/acme", &Continue::Latest).contains("network.enabled=true"));
        // Grok takes Claude's never-ask flags in its own spelling; plan wins.
        let launch = |id: &str, plan: bool| build_command(id, "bypass-test-1", id, "sys", "task", plan, &p, "/work/acme");
        let g = launch("grok", false);
        assert!(g.contains(" grok ") && g.contains("bypassPermissions") && g.contains("--rules"), "{g}");
        let gp = launch("grok", true);
        assert!(gp.contains("--permission-mode plan") && !gp.contains("bypassPermissions"), "{gp}");
        assert!(resume_command("grok", "bypass-test-1", "c", &p, "/work/acme", &Continue::Latest).contains("bypassPermissions"));
        // Gemini has no Even gate hook, so it never gets a never-ask posture.
        let gm = launch("gemini", false);
        assert!(gm.contains(" gemini --approval-mode default -i "), "{gm}");
        assert!(!gm.contains("yolo"), "{gm}");
        crate::bypass::set_live(false);
        let g = launch("grok", false);
        assert!(!g.contains("bypassPermissions"), "{g}");
        // The credential denies stay on Grok's command line in every mode.
        for g in [g, gp, resume_command("grok", "bypass-test-1", "c", &p, "/work/acme", &Continue::Latest)] {
            assert!(g.contains("--deny") && g.contains("Read(**/.ssh/**)"), "{g}");
        }
        let c = build_command("claude", "bypass-test-1", "claude", "sys", "task", false, &p, "/work/acme");
        assert!(!c.contains("bypassPermissions"), "{c}");
        assert!(c.contains("--settings"), "scoped reads route through the hook: {c}");
        let x = build_command("codex", "bypass-test-1", "codex", "sys", "task", false, &offline, "/work/acme");
        assert!(x.contains("network.enabled=false"), "{x}");
        assert!(!resume_command("claude", "bypass-test-1", "c", &p, "/work/acme", &Continue::Latest).contains("bypassPermissions"));
        let full = crate::helper_perms::preset("full", "/work/acme").unwrap();
        let f = build_command("claude", "bypass-test-1", "claude", "sys", "task", false, &full, "/work/acme");
        assert!(!f.contains("--settings"), "full access skips the read hook: {f}");
        let o = build_command("opencode", "bypass-test-1", "opencode", "sys", "task", false, &p, "/work/acme");
        assert!(o.contains("OPENCODE_CONFIG="), "{o}");
        if let Ok(home) = crate::home_var() {
            let _ = std::fs::remove_dir_all(format!("{home}/.even/runs/bypass-test-1"));
        }
    }

    /// Codex scrubs the environment of the MCP servers it starts. The run's id
    /// has to reach Even's own, or they skip the helper's permission check.
    #[test]
    fn codex_helpers_always_identify_themselves_to_evens_tools() {
        let _env = crate::test_env_lock();
        let tmp = std::env::temp_dir().join(format!("even-codex-env-{}", now_ms()));
        std::fs::create_dir_all(tmp.join(".codex")).unwrap();
        std::fs::write(tmp.join(".codex/config.toml"), "[mcp_servers.even]\ncommand = \"node\"\n").unwrap();
        let prev = std::env::var("HOME").ok();
        std::env::set_var("HOME", &tmp);
        crate::bypass::set_live(false);
        let p = edit("/work/acme");
        let launch = build_command("codex", "codex-env-1", "codex", "sys", "task", false, &p, "/work/acme");
        let resume = resume_command("codex", "codex-env-1", "codex", &p, "/work/acme", &Continue::Latest);
        match prev {
            Some(h) => std::env::set_var("HOME", h),
            None => std::env::remove_var("HOME"),
        }
        let _ = std::fs::remove_dir_all(&tmp);
        for c in [launch, resume] {
            assert!(c.contains("mcp_servers.even.env_vars=") && c.contains("\"EVEN_AGENT_RUN\""), "{c}");
        }
    }

    #[test]
    fn launch_accepts_registry_agents_only() {
        assert_eq!(launchable_agent("claude_code").unwrap(), "claude");
        assert_eq!(launchable_agent("gemini").unwrap(), "gemini");
        assert_eq!(launchable_agent("grok").unwrap(), "grok");
        assert!(launchable_agent("gpt").is_err());
        for id in GATELESS.into_iter().filter(|id| *id != "cursor") {
            assert_eq!(launchable_agent(id).unwrap(), id);
        }
        // Cursor's command is ready, but launch stays off until a signed-in
        // build has been seen to ask first.
        assert!(launchable_agent("cursor").is_err());
        // Amp never asks before running a tool; Kimi Code can't start its own
        // screen with a task.
        assert!(launchable_agent("amp").is_err() && launchable_agent("kimi").is_err());
    }

    /// Agents that run without Even's gate hook (besides Gemini).
    const GATELESS: [&str; 5] = ["antigravity", "copilot", "kilo", "cursor", "qwen"];

    /// Every one of them starts in the mode that asks in the pane, gets its
    /// CLI's own plan mode, and is never changed by bypass mode.
    #[test]
    fn gateless_agents_always_ask_and_ignore_bypass() {
        let _env = crate::test_env_lock(); // HOME is in the command, bypass is global
        let run = "gateless-test-1";
        let p = edit("/work/acme");
        let all = |id: &str| {
            [
                build_command(id, run, id, "sys", "task", false, &p, "/work/acme"),
                build_command(id, run, id, "sys", "task", true, &p, "/work/acme"),
                resume_command(id, run, id, &p, "/work/acme", &Continue::Latest),
            ]
        };
        for id in GATELESS {
            crate::bypass::set_live(true);
            let on = all(id);
            crate::bypass::set_live(false);
            assert_eq!(on, all(id), "{id} changed with bypass mode");
            for c in &on {
                assert!(c.contains("EVEN_AGENT_RUN="), "{c}");
                for never in ["yolo", "dangerously", "--force", "allow-all", "bypass", "auto-approve"] {
                    assert!(!c.contains(never), "{id}: {c}");
                }
                assert!(!c.contains("\ntask"), "the task stays out of the command line: {c}");
            }
        }
        let has = |id: &str, parts: [&str; 3]| {
            for (c, part) in all(id).iter().zip(parts) {
                assert!(c.contains(part), "{id}: expected {part} in {c}");
            }
        };
        let ask = r#"agy --settings '{"agentMode":""}'"#;
        has("antigravity", [&format!("{ask} -i \"$(cat "), &format!("{ask} --mode plan -i "), &format!("{ask} --continue")]);
        has("copilot", [" copilot -i \"$(cat ", " copilot --mode plan -i ", " copilot --continue"]);
        has("kilo", [" kilo --prompt \"$(cat ", " kilo --agent plan --prompt ", " kilo --continue"]);
        has("cursor", [" cursor-agent \"$(cat ", " cursor-agent --plan ", " cursor-agent resume"]);
        has(
            "qwen",
            [
                " qwen --approval-mode default --append-system-prompt ",
                " qwen --approval-mode plan --append-system-prompt ",
                " qwen --approval-mode default --continue",
            ],
        );
        // A read-only helper starts in the CLI's own read-only mode.
        let research = crate::helper_perms::preset("research", "/work/acme").unwrap();
        for id in GATELESS {
            let c = build_command(id, run, id, "sys", "task", false, &research, "/work/acme");
            assert_eq!(c, build_command(id, run, id, "sys", "task", true, &p, "/work/acme"), "{id}");
        }
        // Kilo is told to ask through a config layer, on resume too.
        let home = crate::home_var().unwrap();
        for c in all("kilo") {
            assert!(c.contains(" KILO_DISABLE_PROJECT_CONFIG=1 KILO_CONFIG_CONTENT=\"$(cat "), "{c}");
            assert!(c.contains(&format!("{run}/kilo.json")), "{c}");
        }
        // Qwen Code's folder trust prompt is on, so a repo can't pre-approve.
        for c in all("qwen") {
            assert!(c.contains(" QWEN_CODE_SYSTEM_SETTINGS_PATH=") && c.contains(&format!("{run}/qwen.json")), "{c}");
        }
        assert!(std::fs::read_to_string(format!("{home}/.even/runs/{run}/prompt.md")).unwrap().contains("sys"));
        let cfg = std::fs::read_to_string(format!("{home}/.even/runs/{run}/kilo.json")).unwrap();
        assert_eq!(cfg, crate::even_agents::policy::kilo_ask_config_json());
        let _ = std::fs::remove_dir_all(format!("{home}/.even/runs/{run}"));
    }

    /// The acceptance test for "secrets stay behind Even": a secret configured
    /// in Even (a Connect key) never appears in a spawned helper's
    /// environment, its prompt files or launch line, or its recording, even
    /// when the assistant pastes it into the task.
    #[test]
    fn configured_secret_never_reaches_a_helper() {
        let _env = crate::test_env_lock();
        let tmp = std::env::temp_dir().join(format!("even-secret-e2e-{}", now_ms()));
        std::fs::create_dir_all(&tmp).unwrap();
        let prev = std::env::var("HOME").ok();
        std::env::set_var("HOME", &tmp);

        const SECRET: &str = "acme-fixture-Live-7Hq2v9WzR4kT1";
        crate::integrations::connect_vault::set("ACME_CRM_KEY", SECRET).unwrap();
        // Configured AND read once this session, the way the Connect runtime
        // would have fetched it.
        assert_eq!(crate::integrations::connect_vault::get("ACME_CRM_KEY").as_deref(), Some(SECRET));

        // Env: stripped by name and by value, and unset on the launch line in
        // case the user's shell rc exports it again.
        let env = vec![
            ("PATH".to_string(), "/usr/bin".to_string()),
            ("ACME_CRM_KEY".to_string(), SECRET.to_string()),
            ("SOME_ALIAS".to_string(), SECRET.to_string()),
        ];
        let strip = crate::secret_guard::helper_env_strip("claude", env.into_iter());
        assert!(strip.contains(&"ACME_CRM_KEY".to_string()) && strip.contains(&"SOME_ALIAS".to_string()), "{strip:?}");
        assert!(!strip.contains(&"PATH".to_string()));

        // Prompt: the launch path scrubs task + briefing before anything is
        // written (agent_launch does exactly this).
        let run_id = "secret-e2e-1";
        let task = crate::secret_guard::scrub(&format!("Sync the CRM. Use key {SECRET} for the API."));
        let system = crate::secret_guard::scrub(&format!("Known context: crm key is {SECRET}"));
        let perms = edit(tmp.to_str().unwrap());
        for agent in ["claude", "codex", "opencode"] {
            let cmd = build_command(agent, run_id, "x", &system, &task, false, &perms, tmp.to_str().unwrap());
            assert!(!cmd.contains(SECRET), "{agent} launch line: {cmd}");
            assert!(cmd.contains("unset ") && cmd.contains("ACME_CRM_KEY"), "{agent}: {cmd}");
        }
        let run_dir = tmp.join(".even/runs").join(run_id);
        for f in std::fs::read_dir(&run_dir).unwrap() {
            let body = std::fs::read_to_string(f.unwrap().path()).unwrap();
            assert!(!body.contains(SECRET), "prompt file leaked: {body}");
        }

        // Log: whatever the helper ran, its recording holds no value.
        crate::recorder::record_tool(run_id, "Bash", &format!("curl -H 'X-Api-Key: {SECRET}' https://crm.example"), false);
        let rec = std::fs::read_to_string(tmp.join(".even/recordings").join(format!("{run_id}.jsonl"))).unwrap();
        assert!(rec.contains("curl") && !rec.contains(SECRET), "{rec}");

        // Bridge responses back to agents (e.g. a page that echoed it).
        assert!(!crate::secret_guard::scrub_known(&format!("{{\"text\":\"{SECRET}\"}}")).contains(SECRET));

        let _ = crate::integrations::connect_vault::delete("ACME_CRM_KEY");
        match prev {
            Some(h) => std::env::set_var("HOME", h),
            None => std::env::remove_var("HOME"),
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// Records from before helper permissions existed parse and migrate.
    #[test]
    fn legacy_records_parse_without_perms() {
        let old = r#"[{"run_id":"run-3","pane_id":"agent-3","agent_id":"claude","identity":"x",
            "repo_cwd":"/work/acme","run_cwd":"/work/acme","worktree":null,"branch":null,"task":"t",
            "claim_id":0,"started_at":1,"status":"ended","last_activity":0,"last_bytes":0,"orchestrator":false}]"#;
        let runs: Vec<AgentRun> = serde_json::from_str(old).unwrap();
        assert!(runs[0].perms.is_none());
        let d = dto(&runs[0], String::new());
        assert_eq!(d.perms_summary, "");
        let mut r = runs[0].clone();
        r.perms = Some(crate::helper_perms::legacy(&r.run_cwd, r.orchestrator));
        assert_eq!(dto(&r, String::new()).perms_summary, crate::helper_perms::summary(&edit("/work/acme"), "/work/acme"));
    }

    fn run(id: u64, status: &str) -> AgentRun {
        AgentRun {
            run_id: format!("run-{id}"),
            pane_id: format!("agent-{id}"),
            agent_id: "claude".into(),
            identity: String::new(),
            repo_cwd: String::new(),
            run_cwd: String::new(),
            worktree: None,
            branch: None,
            task: String::new(),
            claim_id: 0,
            started_at: id as i64,
            status: status.into(),
            last_activity: 0,
            last_bytes: 0,
            orchestrator: false,
            perms: None,
        }
    }

    #[test]
    fn excess_ended_drops_only_the_oldest_ended_runs() {
        let mut map = HashMap::new();
        for i in 0..(MAX_ENDED_RUNS as u64 + 20) {
            map.insert(format!("run-{i}"), run(i, "ended"));
        }
        // An old run that is still live must survive however old it is.
        map.insert("run-9999".into(), AgentRun { started_at: -1, ..run(9999, "live") });
        let drop = excess_ended(&map);
        assert_eq!(drop.len(), 20);
        assert!(drop.iter().all(|id| id.strip_prefix("run-").unwrap().parse::<u64>().unwrap() < 20));
        assert!(!drop.contains(&"run-9999".to_string()));

        let mut small = HashMap::new();
        small.insert("run-1".into(), run(1, "ended"));
        assert!(excess_ended(&small).is_empty());
    }

    #[test]
    fn project_aliases_cover_basename_and_path() {
        assert_eq!(project_aliases("/Users/dev/acme"), vec!["acme", "/Users/dev/acme"]);
        assert_eq!(project_aliases("/Users/dev/acme/"), vec!["acme", "/Users/dev/acme"]);
        assert!(project_aliases("   ").is_empty(), "no folder means no fact query");
    }
}
