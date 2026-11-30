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
            .filter_map(|r| r.run_id.strip_prefix("run-").and_then(|s| s.parse::<u64>().ok()))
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

fn build_command(agent_id: &str, run_id: &str, identity: &str, system: &str, task: &str, plan: bool) -> String {
    // EVEN_AGENT_RUN/IDENTITY tag the process so the PreToolUse gate hook (a)
    // auto-allows safe tools — keeping the agent autonomous WITHOUT a
    // permission-skipping flag, which would bypass the hook entirely — and
    // (b) pauses risky Bash for approval. codex and opencode now carry the
    // credential denies themselves (R2): codex through a generated permission
    // profile, opencode through OPENCODE_CONFIG_CONTENT.
    let env = env_tag(run_id, identity);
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
            let plan_flag = if plan { "--permission-mode plan " } else { "" };
            format!("{env} claude {plan_flag}--append-system-prompt {sys_ref} {task_ref}")
        }
        // Codex has no append-system-prompt flag, so fold the context + task into
        // one prompt — also read from a file to keep the command line clean. The
        // permission profile keeps the credential paths denied and the sandbox
        // on workspace-write; never danger-full-access.
        "codex" => {
            let prompt = format!("{system}\n\n# Task\n{task}");
            let prompt_r = prompt_ref(run_id, "prompt.md", &prompt);
            let policy = crate::even_agents::policy::codex_credential_deny_args(false)
                .iter()
                .map(|a| termem::resume::shell_quote(a))
                .collect::<Vec<_>>()
                .join(" ");
            format!("{env} codex {policy} {prompt_r}")
        }
        // opencode likewise has no append-system-prompt flag, so the briefing + task
        // ride as one message. Its permission policy is a config file pointed to by
        // OPENCODE_CONFIG — no permission-skipping flag.
        "opencode" => {
            let prompt = format!("{system}\n\n# Task\n{task}");
            let prompt_r = prompt_ref(run_id, "prompt.md", &prompt);
            let cfg = crate::even_agents::policy::opencode_credential_deny_config_json();
            let cfg_env = match run_config_file(run_id, "opencode.json", &cfg) {
                Some(path) => format!("OPENCODE_CONFIG={} ", termem::resume::shell_quote(&path)),
                None => String::new(),
            };
            format!("{env} {cfg_env}opencode run {prompt_r}")
        }
        _ => format!("printf '%s\\n' {task_q}"),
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

/// Command to RESUME an agent in its existing worktree (continue its session).
fn resume_command(agent_id: &str, run_id: &str, identity: &str) -> String {
    let env = env_tag(run_id, identity);
    match agent_id {
        "claude" => format!("{env} claude --continue"),
        "codex" => format!("{env} codex resume --last"),
        // Resume continues the last session in opencode's interactive TUI (-c),
        // so the human can pick the work back up and drive it.
        "opencode" => format!("{env} opencode --continue"),
        _ => format!("{env} true"),
    }
}

fn run_git(repo: &str, args: &[&str]) -> Result<String, String> {
    let out = crate::proc::command("git")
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
const BRIEF_DIGEST_DAYS: i64 = 7;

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

/// This project's facts, relevance-ordered and bounded. Staged facts are
/// EXCLUDED: a staged fact is a claim the pipeline derived (often from a web
/// page) that the user has not reviewed, and an unreviewed claim must never
/// reach an agent as established context.
fn project_fact_lines(conn: &rusqlite::Connection, repo_cwd: &str) -> Vec<String> {
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut lines: Vec<String> = Vec::new();
    for name in project_aliases(repo_cwd) {
        if lines.len() >= BRIEF_FACT_LIMIT {
            break;
        }
        let q = crate::memory::query::FactQuery {
            entity: Some(name),
            staged: Some(false),
            limit: BRIEF_FACT_LIMIT,
            ..Default::default()
        };
        let Ok(rows) = crate::memory::query::facts(conn, &q) else {
            continue;
        };
        for r in rows {
            if lines.len() >= BRIEF_FACT_LIMIT {
                break;
            }
            let statement = r.statement.trim().to_string();
            if statement.is_empty() || !seen.insert(r.id) {
                continue;
            }
            // dom/inferred facts are guesses the user never confirmed. Say so
            // inline, so the agent weighs them as leads rather than as truth.
            lines.push(match r.trust_tier.as_str() {
                "user_stated" | "api" => format!("- {statement}"),
                tier => format!("- {statement} (unverified, from {tier})"),
            });
        }
    }
    lines
}

/// The digest rendered as briefing bullets. Empty when the window was quiet.
fn digest_lines(d: &crate::memory::query::Digest) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    if d.episodes > 0 || d.new_facts > 0 {
        lines.push(format!("- {} events captured, {} new facts.", d.episodes, d.new_facts));
    }
    let focus: Vec<&str> = d.top_entities.iter().take(5).map(|e| e.name.as_str()).collect();
    if !focus.is_empty() {
        lines.push(format!("- Focus: {}.", focus.join(", ")));
    }
    for s in d.open_commitment_statements.iter().take(5) {
        let s = s.trim();
        if !s.is_empty() {
            lines.push(format!("- Still open: {s}"));
        }
    }
    lines
}

/// The project's context out of Even Memory: what Even knows about this folder,
/// plus what happened in it lately.
///
/// Degrades to an empty string, never an error and never a stall: memory turned
/// off by managed policy is not consulted at all, an unopenable or empty graph
/// contributes nothing, and a failed query drops only its own section. An agent
/// launch must never depend on memory being there.
fn memory_context(repo_cwd: &str) -> String {
    if !crate::memory::memory_policy_gate(crate::policy::get()) {
        return String::new();
    }
    let Ok(conn) = crate::memory::db::open() else {
        return String::new();
    };

    let mut out = String::new();
    let facts = project_fact_lines(&conn, repo_cwd);
    if !facts.is_empty() {
        out.push_str("## Known context (from memory)\n");
        out.push_str(&facts.join("\n"));
        out.push_str("\n\n");
    }

    let now = now_ms();
    let since = now - BRIEF_DIGEST_DAYS * 24 * 60 * 60 * 1000;
    if let Ok(d) = crate::memory::query::digest(&conn, since, now) {
        let recent = digest_lines(&d);
        if !recent.is_empty() {
            out.push_str(&format!("## Recent activity (last {BRIEF_DIGEST_DAYS} days)\n"));
            out.push_str(&recent.join("\n"));
            out.push_str("\n\n");
        }
    }
    out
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
           browser (browser_*); apps (even_open_app / app_*); Even's own UI (even_ui_snapshot, \
           even_ui_click, even_ui_type: click any button and fill any field in Even's chrome - \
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
          app_*); Even's own UI (even_ui_snapshot, even_ui_click, even_ui_type: click any button and \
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

#[tauri::command]
pub fn agent_launch(
    termem: State<TermemState>,
    runs: State<AgentRunState>,
    agent_id: String,
    cwd: String,
    task: String,
    isolate: bool,
    plan: bool,
) -> Result<AgentRunDto, String> {
    if cwd.trim().is_empty() {
        return Err("pick a folder first".into());
    }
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

    let system = assemble_briefing(&termem, &cwd, &run_cwd, branch.as_deref(), &identity);
    let claim_body = match &branch {
        Some(b) => format!("{task} (agent in pane {pane_id}, worktree {b})"),
        None => format!("{task} (agent in pane {pane_id})"),
    };
    let claim_id = post_claim(&termem, &cwd, &identity, &claim_body);
    let command = build_command(&agent_id, &run_id, &identity, &system, &task, plan);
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
    crate::memory_capture::spool_agent_event("launch", &out.run_id, &out.agent_id, &out.task, &out.cwd);
    Ok(out)
}

/// Launch an ORCHESTRATOR: an agent that decomposes a goal and runs a TEAM of
/// worker agents (each in its own worktree) via its Even-control tools, then
/// reviews + integrates their branches. Runs in the repo itself (not isolated)
/// so it can merge the workers' work.
#[tauri::command]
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
    let n = SEQ.fetch_add(1, Ordering::Relaxed) + 1;
    let run_id = format!("run-{n}");
    let pane_id = format!("agent-{n}");
    let identity = format!("orchestrator-{n}");
    crate::telemetry::track("agent.orchestrated", serde_json::json!({ "agent": agent_id.clone() }));

    let system = assemble_orchestrator_briefing(&termem, &cwd, &identity);
    let claim_id = post_claim(
        &termem,
        &cwd,
        &identity,
        &format!("ORCHESTRATING: {goal} (running a team from pane {pane_id})"),
    );
    // An orchestrator decomposes + spawns workers; plan-mode (read-only) would
    // defeat that, so it always runs in normal mode.
    let command = build_command(&agent_id, &run_id, &identity, &system, &goal, false);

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
#[tauri::command]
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
    if let Some((agent_id, cwd, identity, task, branch, claim_id)) = info {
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
        crate::memory_capture::spool_agent_event("stop", &run_id, &agent_id, &task, &cwd);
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
#[tauri::command]
pub fn agent_resume(
    termem: State<TermemState>,
    runs: State<AgentRunState>,
    run_id: String,
) -> Result<AgentRunDto, String> {
    let (repo_cwd, identity) = {
        let map = runs.0.lock().unwrap_or_else(|e| e.into_inner());
        let r = map.get(&run_id).ok_or("no such agent")?;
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
    let command = resume_command(&r.agent_id, &r.run_id, &r.identity);
    let out = dto(r, command);
    persist(&map);
    drop(map);
    crate::even_agents::audit::note_agent_run(
        "resume", &out.run_id, Some(&out.agent_id), Some(&out.repo_cwd), None, now,
    );
    crate::recorder::record_resume(&out.run_id);
    // Even Memory WP3 capture: agent resume lifecycle event (source "agent", kind "tool").
    crate::memory_capture::spool_agent_event("resume", &out.run_id, &out.agent_id, &out.task, &out.cwd);
    Ok(out)
}

/// Discard an ended agent: remove its worktree + branch and drop the record.
#[tauri::command]
pub fn agent_discard(runs: State<AgentRunState>, run_id: String) {
    let mut map = runs.0.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(r) = map.remove(&run_id) {
        if let Some(wt) = &r.worktree {
            remove_worktree(&r.repo_cwd, wt, r.branch.as_deref());
        }
        crate::recorder::delete_recording(&r.run_id);
        crate::scoreboard::note_discarded(
            &r.run_id, &r.agent_id, &r.repo_cwd, &r.task, r.started_at, r.branch.clone(),
        );
    }
    persist(&map);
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
    use crate::memory::db;
    use rusqlite::params;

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

    /// Point HOME at a throwaway dir so the memory graph under test is this
    /// test's own, and nothing touches the developer's real `~/.even`.
    fn sandbox(tag: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("even-briefing-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("HOME", &dir);
        dir
    }

    fn insert_entity(conn: &rusqlite::Connection, id: &str, name: &str) {
        conn.execute(
            "INSERT INTO entities(id, type, name, aliases) VALUES (?1, 'project', ?2, ?3)",
            params![id, name, serde_json::json!([name]).to_string()],
        )
        .unwrap();
    }

    fn insert_fact(
        conn: &rusqlite::Connection,
        id: &str,
        subject: &str,
        statement: &str,
        trust_tier: &str,
        staged: i64,
    ) {
        conn.execute(
            "INSERT INTO facts(id, subject, predicate, object, statement, t_valid, t_invalid,
                               t_ingested, confidence, trust_tier, actor, decay_class, staged)
             VALUES (?1, ?2, 'works_on', NULL, ?3, 1, NULL, 1, 0.9, ?4, 'harvester', 'stable', ?5)",
            params![id, subject, statement, trust_tier, staged],
        )
        .unwrap();
    }

    /// A briefing with no memory to draw on is still a valid briefing: identity
    /// and control surface, no memory sections, no error.
    #[test]
    fn empty_memory_briefs_without_erroring() {
        let _env = crate::test_env_lock();
        let _dir = sandbox("empty");

        let brief = memory_context("/Users/dev/acme");
        assert!(brief.is_empty(), "empty graph must contribute nothing, got: {brief}");

        let full = assemble_briefing(
            &crate::TermemState(Mutex::new(None)),
            "/Users/dev/acme",
            "/Users/dev/acme",
            None,
            "claude-agent-1",
        );
        assert!(full.contains("you are claude-agent-1"), "identity still briefed");
        assert!(!full.contains("## Known context"));
        assert!(!full.contains("## Recent activity"));
    }

    /// A folder Even knows about briefs its facts, whether they hang off the
    /// project entity or off the raw path, and marks the unverified ones.
    #[test]
    fn folder_facts_reach_the_briefing() {
        let _env = crate::test_env_lock();
        let _dir = sandbox("facts");
        let conn = db::open().unwrap();
        insert_entity(&conn, "ent_acme", "acme");
        insert_fact(&conn, "f_stack", "ent_acme", "acme ships on Tauri + SQLite", "user_stated", 0);
        insert_fact(&conn, "f_path", "/Users/dev/acme", "the release script lives in ci/", "api", 0);
        insert_fact(&conn, "f_guess", "ent_acme", "acme may use pnpm", "inferred", 0);

        let brief = assemble_briefing(
            &crate::TermemState(Mutex::new(None)),
            "/Users/dev/acme",
            "/Users/dev/acme",
            None,
            "claude-agent-1",
        );
        assert!(brief.contains("## Known context (from memory)"), "brief: {brief}");
        assert!(brief.contains("- acme ships on Tauri + SQLite"));
        assert!(brief.contains("- the release script lives in ci/"), "path-keyed facts count too");
        assert!(
            brief.contains("- acme may use pnpm (unverified, from inferred)"),
            "an inferred fact must be labelled, not stated as truth"
        );
    }

    /// Staged facts are the pipeline's UNREVIEWED claims (often scraped off a
    /// page). They must never brief an agent as established context.
    #[test]
    fn staged_facts_are_excluded() {
        let _env = crate::test_env_lock();
        let _dir = sandbox("staged");
        let conn = db::open().unwrap();
        insert_entity(&conn, "ent_acme", "acme");
        insert_fact(&conn, "f_ok", "ent_acme", "acme deploys from main", "user_stated", 0);
        insert_fact(&conn, "f_staged", "ent_acme", "acme was acquired last week", "dom", 1);

        let brief = memory_context("/Users/dev/acme");
        assert!(brief.contains("acme deploys from main"));
        assert!(
            !brief.contains("acquired"),
            "a staged claim must not reach an agent: {brief}"
        );
    }

    /// Managed policy that disables memory means memory is not consulted at
    /// all: no graph read, nothing in the briefing.
    #[test]
    fn disabled_memory_contributes_nothing() {
        let _env = crate::test_env_lock();
        let _dir = sandbox("disabled");
        let conn = db::open().unwrap();
        insert_entity(&conn, "ent_acme", "acme");
        insert_fact(&conn, "f_ok", "ent_acme", "acme deploys from main", "user_stated", 0);
        drop(conn);

        let policy = crate::policy::Policy { memory_disabled: true, ..Default::default() };
        assert!(!crate::memory::memory_policy_gate(&policy), "gate must close when disabled");
    }

    /// The digest is a real section, and only appears when the window has
    /// something in it.
    #[test]
    fn recent_activity_appears_when_the_window_has_events() {
        let _env = crate::test_env_lock();
        let _dir = sandbox("digest");
        let conn = db::open().unwrap();
        let ts = now_ms() - 60_000;
        conn.execute(
            "INSERT INTO episodes(id, ts, source, session, origin, kind, hash, text, attention, meta)
             VALUES ('ep1', ?1, 'terminal', 's', 'pane-1', 'screen', 'h1h1h1h1h1h1h1h1h1h1', 'built the thing', '{}', '{}')",
            params![ts],
        )
        .unwrap();

        let brief = memory_context("/Users/dev/acme");
        assert!(brief.contains("## Recent activity (last 7 days)"), "brief: {brief}");
        assert!(brief.contains("1 events captured"));
    }

    #[test]
    fn project_aliases_cover_basename_and_path() {
        assert_eq!(project_aliases("/Users/dev/acme"), vec!["acme", "/Users/dev/acme"]);
        assert_eq!(project_aliases("/Users/dev/acme/"), vec!["acme", "/Users/dev/acme"]);
        assert!(project_aliases("   ").is_empty(), "no folder means no fact query");
    }
}
