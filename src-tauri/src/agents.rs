//! Manage MCP servers and skills across coding agents. Which agents exist is
//! data: the shared registry `src/lib/codingAgents.json`, with the per-agent
//! config writers below and in `agents/json_mcp.rs`.
//! Agents that aren't installed are skipped and their configs never written.
//!
//! The agents' own on-disk configs are the source of truth — we read them live
//! and present the union, so existing entries (termem, paperclip, …) are
//! manageable too. even-managed items live under `~/.even/`:
//!   - `~/.even/even-browser/`   the bundled even MCP + skill (written on first
//!                               run from the binary-embedded copies below);
//!   - `~/.even/skills/<name>/`  skills authored inside even (single source,
//!                               symlinked into each connected agent);
//!   - `~/.even/registry.json`   user-added MCP / imported-skill definitions, so
//!                               they survive being disconnected from every agent.
//!
//! Mutation rules:
//!   - MCP  → for claude/codex, the agent's own CLI (`claude mcp add-json/remove`,
//!     `codex mcp add/remove`); we never hand-edit `~/.claude.json` /
//!     `~/.codex/config.toml`. opencode has no `mcp remove` CLI, so we edit its
//!     single `~/.config/opencode/opencode.json` (the `mcp` object) in place,
//!     preserving every other key.
//!   - Skill → a directory + `SKILL.md` symlinked into `<agent>/skills/<name>`.
//!     opencode reads the same `SKILL.md` format from `~/.config/opencode/skills/`.
//!
//! Transport: an MCP is either `Stdio` (a local process) or `Http` (a hosted
//! server). All three agents speak HTTP natively, so a hosted server is
//! registered as one — no `npx mcp-remote` bridge process. In a registry entry
//! the `url` field is what carries a hosted server (see
//! docs/integrations-design.md §6). Verified on the CLIs installed here:
//!   - claude 2.1.221 → `claude mcp add --transport http <name> <url>
//!     --header "K: V"`. Header values land in `~/.claude.json` in the clear;
//!     Claude has no env indirection for a user-scope header.
//!   - codex-cli 0.144.1 → `codex mcp add <name> --url <url>
//!     [--bearer-token-env-var <ENV>]`. Codex REFUSES a literal token, so only
//!     the env var NAME reaches `~/.codex/config.toml`. Its CLI exposes no flag
//!     for other headers, so those are reported rather than silently dropped.
//!   - opencode 1.18.12 → `{"type":"remote","url":…,"headers":{…}}`, and its
//!     config expands `{env:VAR}`, so a secret header is written as an env
//!     reference and no token reaches `opencode.json`.
//! Secret header values live in the OS keychain under an `even-secret://` ref
//! (see `mcp_header_secret_ref`); the registry stores the ref, never the value.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};

mod cli_identity;
mod json_mcp;
pub(crate) mod shared_memory;

// The even-browser MCP server + skill, embedded at compile time. Written to
// `~/.even/even-browser/` on first run so the app is self-contained (no loose
// repo paths, no Tauri resource resolution) and the registration path is stable
// across upgrades.
const EVEN_BROWSER_MJS: &str = include_str!("../../even-browser/even-browser.mjs");
// Sibling modules even-browser.mjs imports (`./workspace-compact.mjs`,
// `./launch-wait.mjs`); without them the MCP server dies at boot with
// ERR_MODULE_NOT_FOUND and every even_* tool is gone. Same pattern as
// EVEN_CONNECT_SIGNERS below.
const EVEN_BROWSER_WORKSPACE_COMPACT: &str =
    include_str!("../../even-browser/workspace-compact.mjs");
const EVEN_BROWSER_LAUNCH_WAIT: &str = include_str!("../../even-browser/launch-wait.mjs");
const EVEN_BROWSER_SKILL: &str = include_str!("../../even-browser/SKILL.md");
const EVEN_CONNECT_MJS: &str = include_str!("../../even-connect/runtime/even-connect.mjs");
// Sibling module the runtime imports (`./signers.mjs`); without it the MCP
// server dies at boot with ERR_MODULE_NOT_FOUND and every connector is gone.
const EVEN_CONNECT_SIGNERS: &str = include_str!("../../even-connect/runtime/signers.mjs");
const EVEN_CONNECT_SKILL: &str = include_str!("../../even-connect/SKILL.md");
// The even-memory MCP server + skill, embedded like the above. Written to
// `~/.even/even-memory/` so agents can read the user's local memory graph
// (read-only; see docs in the mjs).
const EVEN_MEMORY_MJS: &str = include_str!("../../even-memory/even-memory.mjs");
const EVEN_MEMORY_SKILL: &str = include_str!("../../even-memory/SKILL.md");

const EVEN_NAME: &str = "even";
/// The Even Connect MCP: 1000+ SaaS services behind six meta-tools (see
/// docs/even-connect-design.md). Bundled like `even`, wired to agents when the
/// user enables the Even Connect integration.
pub(crate) const CONNECT_NAME: &str = "even-connect";
/// The even-memory MCP: read-only access to the user's local memory graph.
pub(crate) const MEMORY_NAME: &str = "even-memory";
/// Pre-rename name of the built-in (it began as browser-only control). Existing
/// installs have this registered as an MCP + skill; bootstrap migrates them to
/// `even` and removes this so the same server isn't loaded twice.
const LEGACY_EVEN_NAME: &str = "even-browser";
const TERMEM_NAME: &str = "termem";

// even ships/owns these — even-browser is bundled, termem is the engine even
// runs on. They can be disconnected per-agent but never removed from the catalog.
pub(crate) fn is_builtin(name: &str) -> bool {
    name == EVEN_NAME || name == TERMEM_NAME || name == CONNECT_NAME || name == MEMORY_NAME
}

// ---------- paths ----------

fn home() -> PathBuf {
    crate::home_os()
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}
pub(crate) fn even_dir() -> PathBuf {
    home().join(".even")
}
fn even_browser_dir() -> PathBuf {
    even_dir().join("even-browser")
}
fn even_connect_dir() -> PathBuf {
    even_dir().join("even-connect")
}
fn even_memory_dir() -> PathBuf {
    even_dir().join("even-memory")
}
/// `~/.even`, for modules outside this one (integrations::connect keeps its
/// state under `~/.even/connect`).
pub(crate) fn even_home() -> PathBuf {
    even_dir()
}
fn termem_skill_dir() -> PathBuf {
    even_dir().join("termem")
}
fn even_skills_dir() -> PathBuf {
    even_dir().join("skills")
}
fn registry_path() -> PathBuf {
    even_dir().join("registry.json")
}
fn bootstrap_marker() -> PathBuf {
    // v2: the old PATH-resolution bug (a non-interactive login shell that skipped
    // ~/.zshrc) left built-ins unconnected on many installs, yet the marker was
    // still written so bootstrap never retried. Bumping the marker name re-runs the
    // auto-connect exactly once on upgrade, now that resolve_bin is fixed.
    even_dir().join(".bootstrapped.v2")
}
/// Records the app version we last reconciled the built-ins for. When this differs
/// from the running build, `even_bootstrap` re-asserts the built-in MCP + skill on
/// every present agent — so a release that adds or changes built-ins reaches all
/// installed agents on the first launch of the new version.
fn version_marker() -> PathBuf {
    even_dir().join(".builtins-version")
}
/// Set once the `even-browser` → `even` rename has been applied to the installed
/// agents. Gates `migrate_even_rename` so it runs exactly once — independently of
/// the version gate, since the old name may already be installed under the SAME
/// app version (the rename shipped without a version bump).
fn rename_marker() -> PathBuf {
    even_dir().join(".renamed-to-even.v1")
}

// ---------- agents ----------

/// The coding agents Even wires MCP servers and skills into. The variant list is
/// the behaviour side of the registry (config paths, MCP writers); the metadata
/// side (ids, labels, binaries, install hints, where each agent is offered) lives
/// in `src/lib/codingAgents.json`, shared with the frontend. `registry_tests`
/// keep the two in lockstep.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Agent {
    Claude,
    Codex,
    Opencode,
    Grok,
    Gemini,
    Antigravity,
    Copilot,
    Kilo,
    Cursor,
    Amp,
    Kimi,
    Qwen,
}

const AGENTS: [Agent; 12] = [
    Agent::Claude,
    Agent::Codex,
    Agent::Opencode,
    Agent::Grok,
    Agent::Gemini,
    Agent::Antigravity,
    Agent::Copilot,
    Agent::Kilo,
    Agent::Cursor,
    Agent::Amp,
    Agent::Kimi,
    Agent::Qwen,
];

/// Where Even offers an agent (see the `$comment` in codingAgents.json).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct AgentCaps {
    #[serde(default)]
    pub mcp: bool,
    #[serde(default)]
    pub skills: bool,
    #[serde(default)]
    pub launch: bool,
    #[serde(default)]
    pub chat: bool,
    #[serde(default)]
    pub headless: bool,
    #[serde(default)]
    pub reviewer: bool,
    #[serde(default)]
    pub inline: bool,
    #[serde(default)]
    pub plan: bool,
}

/// One entry of the shared agent registry.
#[derive(Clone, Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSpec {
    pub id: String,
    pub label: String,
    pub short_label: String,
    pub chip: String,
    pub bin: String,
    #[serde(default)]
    pub aliases: Vec<String>,
    #[serde(default)]
    pub install_hint: String,
    #[serde(default)]
    pub docs_url: String,
    /// Where its newest version is published: `npm:<package>` or a URL.
    #[serde(default)]
    pub latest: String,
    /// The command that updates it; `{version}` is the newest one.
    #[serde(default)]
    pub update: String,
    /// Its maker's own install script (macOS and Linux) and its arguments: what
    /// puts the newest version in place when the updater can not.
    #[serde(default)]
    pub installer: String,
    #[serde(default)]
    pub capabilities: AgentCaps,
}

const CODING_AGENTS_JSON: &str = include_str!("../../src/lib/codingAgents.json");

/// The parsed registry, in display order. The JSON is compiled in, so a parse
/// failure is a build-time bug caught by `registry_tests`; at runtime it degrades
/// to an empty list rather than panicking.
pub fn agent_specs() -> &'static [AgentSpec] {
    static SPECS: OnceLock<Vec<AgentSpec>> = OnceLock::new();
    SPECS.get_or_init(|| {
        #[derive(Deserialize)]
        struct File {
            agents: Vec<AgentSpec>,
        }
        serde_json::from_str::<File>(CODING_AGENTS_JSON)
            .map(|f| f.agents)
            .unwrap_or_default()
    })
}

/// The registry entry for an id or one of its aliases (`claude_code`, ...).
pub fn agent_spec(id: &str) -> Option<&'static AgentSpec> {
    agent_specs()
        .iter()
        .find(|s| s.id == id || s.aliases.iter().any(|a| a == id))
}

/// Display label for an agent id ("Claude Code"); the id itself when unknown.
pub fn agent_label(id: &str) -> String {
    agent_spec(id).map_or_else(|| id.to_string(), |s| s.label.clone())
}

/// Registry ids that have a capability, in display order.
pub fn agent_ids_with(cap: impl Fn(&AgentCaps) -> bool) -> Vec<String> {
    agent_specs()
        .iter()
        .filter(|s| cap(&s.capabilities))
        .map(|s| s.id.clone())
        .collect()
}


/// opencode's global config dir. Unlike claude/codex (`~/.claude`, `~/.codex`),
/// opencode follows the XDG base-dir spec: `$XDG_CONFIG_HOME/opencode`, falling
/// back to `~/.config/opencode`. Its single `opencode.json` holds providers,
/// model, MCP servers, etc.; skills live under `<dir>/skills`.
fn opencode_config_dir() -> PathBuf {
    dir_from_env("XDG_CONFIG_HOME", || home().join(".config")).join("opencode")
}

/// A directory named by an env var, or `default` when it is unset or blank.
fn dir_from_env(var: &str, default: impl FnOnce() -> PathBuf) -> PathBuf {
    std::env::var_os(var)
        .map(PathBuf::from)
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(default)
}

/// opencode's config file. It accepts `opencode.json` or `opencode.jsonc`; we
/// prefer whichever already exists, else default to `opencode.json`.
pub(crate) fn opencode_config_dir_pub() -> PathBuf {
    opencode_config_dir()
}

pub(crate) fn opencode_config_file_pub() -> PathBuf {
    opencode_config_file()
}

fn opencode_config_file() -> PathBuf {
    let dir = opencode_config_dir();
    let jsonc = dir.join("opencode.jsonc");
    if jsonc.is_file() {
        jsonc
    } else {
        dir.join("opencode.json")
    }
}

/// Grok's home: `$GROK_HOME`, else `~/.grok`. Holds `config.toml` (MCP servers
/// under `[mcp_servers.<name>]`) and `skills/`.
fn grok_home() -> PathBuf {
    dir_from_env("GROK_HOME", || home().join(".grok"))
}

fn grok_config_file() -> PathBuf {
    grok_home().join("config.toml")
}

/// Gemini CLI's user dir. `~/.gemini/settings.json` holds `mcpServers`; user
/// skills live in `~/.gemini/skills/<name>/SKILL.md`.
fn gemini_home() -> PathBuf {
    home().join(".gemini")
}

fn gemini_settings_file() -> PathBuf {
    gemini_home().join("settings.json")
}

impl Agent {
    fn key(self) -> &'static str {
        match self {
            Agent::Claude => "claude",
            Agent::Codex => "codex",
            Agent::Opencode => "opencode",
            Agent::Grok => "grok",
            Agent::Gemini => "gemini",
            Agent::Antigravity => "antigravity",
            Agent::Copilot => "copilot",
            Agent::Kilo => "kilo",
            Agent::Cursor => "cursor",
            Agent::Amp => "amp",
            Agent::Kimi => "kimi",
            Agent::Qwen => "qwen",
        }
    }
    fn spec(self) -> Option<&'static AgentSpec> {
        agent_spec(self.key())
    }
    fn label(self) -> String {
        self.spec().map_or_else(|| self.key().to_string(), |s| s.label.clone())
    }
    fn bin(self) -> String {
        self.spec().map_or_else(|| self.key().to_string(), |s| s.bin.clone())
    }
    fn config_dir(self) -> PathBuf {
        match self {
            Agent::Claude => home().join(".claude"),
            Agent::Codex => home().join(".codex"),
            Agent::Opencode => opencode_config_dir(),
            Agent::Grok => grok_home(),
            Agent::Gemini => gemini_home(),
            // The CLI's own folder. `~/.gemini/antigravity` is the desktop app's.
            Agent::Antigravity => gemini_home().join("antigravity-cli"),
            Agent::Copilot => dir_from_env("COPILOT_HOME", || home().join(".copilot")),
            // Kilo is an OpenCode fork and follows XDG the same way.
            Agent::Kilo => dir_from_env("XDG_CONFIG_HOME", || home().join(".config")).join("kilo"),
            Agent::Cursor => home().join(".cursor"),
            Agent::Amp => home().join(".config").join("amp"),
            Agent::Kimi => dir_from_env("KIMI_CODE_HOME", || home().join(".kimi-code")),
            Agent::Qwen => dir_from_env("QWEN_HOME", || home().join(".qwen")),
        }
    }
    /// Agents whose skills folder this one also loads, with no setting of its
    /// own to switch a single skill off. (Grok has one and is handled apart.)
    fn also_loads_skills_of(self) -> &'static [Agent] {
        match self {
            Agent::Antigravity => &[Agent::Gemini],
            Agent::Kilo | Agent::Amp => &[Agent::Claude],
            Agent::Cursor => &[Agent::Claude, Agent::Codex],
            _ => &[],
        }
    }
    /// The other agent this one picks skill `name` up from, if any.
    fn skill_imported_from(self, name: &str) -> Option<Agent> {
        self.also_loads_skills_of()
            .iter()
            .copied()
            .find(|a| a.skills_dir().join(name).join("SKILL.md").is_file())
    }
    fn skills_dir(self) -> PathBuf {
        self.config_dir().join("skills")
    }
    fn from_key(k: &str) -> Option<Agent> {
        AGENTS.into_iter().find(|a| a.key() == k).or_else(|| {
            let id = agent_spec(k)?.id.as_str();
            AGENTS.into_iter().find(|a| a.key() == id)
        })
    }
    /// Files whose presence proves the agent was installed and run here, even
    /// when its CLI is not on the PATH we can see. Claude/Codex/OpenCode own
    /// their whole config dir. `~/.gemini` is shared with other Google tools
    /// (Antigravity), `~/.copilot` and `~/.cursor` with the editors, and `~/.grok`
    /// would be a weak signal on its own, so those need a file only their CLI
    /// writes.
    fn present_markers(self) -> Vec<PathBuf> {
        match self {
            // Even's approval hook puts files in ~/.claude and OpenCode's folder
            // on every computer, so the folder alone says nothing. These are
            // written by the agents themselves.
            #[cfg(not(test))]
            Agent::Claude => vec![home().join(".claude.json"), self.config_dir().join("projects")],
            #[cfg(not(test))]
            Agent::Opencode => vec![dir_from_env("XDG_DATA_HOME", || home().join(".local").join("share")).join("opencode")],
            #[cfg(test)]
            Agent::Claude | Agent::Opencode => vec![self.config_dir()],
            Agent::Codex => vec![self.config_dir()],
            Agent::Grok => vec![grok_home().join("bin").join("grok"), grok_config_file()],
            Agent::Gemini => vec![
                gemini_settings_file(),
                gemini_home().join("oauth_creds.json"),
                gemini_home().join("google_accounts.json"),
            ],
            Agent::Antigravity => vec![self.config_dir()],
            // VS Code's Copilot also creates ~/.copilot (with only `ide/` in it).
            Agent::Copilot => ["config.json", "mcp-config.json", "session-state"]
                .iter()
                .map(|f| self.config_dir().join(f))
                .collect(),
            Agent::Kilo => vec![
                self.config_dir().join("kilo.json"),
                self.config_dir().join("kilo.jsonc"),
                dir_from_env("XDG_DATA_HOME", || home().join(".local").join("share")).join("kilo"),
            ],
            // The Cursor editor owns ~/.cursor too; only the CLI writes this.
            Agent::Cursor => vec![self.config_dir().join("cli-config.json")],
            Agent::Amp => vec![
                self.config_dir().join("settings.json"),
                self.config_dir().join("settings.jsonc"),
                home().join(".amp").join("bin").join("amp"),
            ],
            Agent::Kimi | Agent::Qwen => vec![self.config_dir()],
        }
    }
    /// Present if its CLI resolves or one of its install markers exists. An agent
    /// that is not present is skipped everywhere: Even never writes its config.
    fn present(self) -> bool {
        // Tests decide presence by the marker files in their sandbox HOME only:
        // the PATH lookup would read the developer's real shell and make the
        // result depend on which CLIs happen to be installed.
        #[cfg(not(test))]
        if self.installed_bin().is_some() {
            return true;
        }
        self.present_markers().iter().any(|p| p.exists())
    }
    /// The agent's own CLI on this machine, skipping unrelated programs that
    /// share its command name (see `cli_identity`).
    fn installed_bin(self) -> Option<PathBuf> {
        if !cli_identity::needs_check(self) {
            return resolve_bin(&self.bin()).map(PathBuf::from);
        }
        cli_identity::pick(self, &all_bins(&self.bin())).map(|(p, _)| p)
    }
}

/// What to type in a shell to start an agent: its command name, or a quoted
/// full path when another program with that name comes first on PATH.
pub(crate) fn agent_program(id: &str) -> String {
    let Some(a) = Agent::from_key(id) else { return id.to_string() };
    // Tests must not depend on what the developer has installed.
    if cfg!(test) || !cli_identity::needs_check(a) {
        return a.bin();
    }
    cli_identity::program(a, &all_bins(&a.bin()))
}

/// Whether a running command that has an agent's name can be taken for that
/// agent: true unless the name is shared and the real CLI isn't installed.
pub(crate) fn agent_name_is_trusted(id: &str) -> bool {
    Agent::from_key(id).is_some_and(|a| !cli_identity::needs_check(a) || a.installed_bin().is_some())
}

// ---------- shell / CLI helpers ----------

#[cfg(unix)]
fn login_shell() -> String {
    std::env::var("SHELL").unwrap_or_else(|_| "/bin/zsh".to_string())
}

/// Run a command, giving up after `secs` so a pathological shell profile can't
/// hang the agents panel. stdin is closed so an interactive shell never blocks
/// waiting for input. On timeout the child is KILLED (not abandoned): spawning
/// with piped output and polling try_wait keeps a handle we can kill, where the
/// old `command.output()`-in-a-thread left the process (and its reader thread)
/// alive forever — repeated timeouts leaked processes until app exit.
pub(crate) fn output_with_timeout(command: Command, secs: u64) -> Option<std::process::Output> {
    match output_with_timeout_outcome(command, secs) {
        ProcOutcome::Completed(o) => Some(o),
        ProcOutcome::TimedOut | ProcOutcome::SpawnFailed => None,
    }
}

/// The typed result of running a command under a deadline. `output_with_timeout`
/// collapses a timeout and a failed launch into `None`; callers that must tell
/// them apart (the `even_agent_invoke` failure taxonomy) use this.
pub(crate) enum ProcOutcome {
    Completed(std::process::Output),
    TimedOut,
    SpawnFailed,
}

pub(crate) fn output_with_timeout_outcome(mut command: Command, secs: u64) -> ProcOutcome {
    use std::io::Read;
    use std::time::{Duration, Instant};
    command.stdin(std::process::Stdio::null());
    command.stdout(std::process::Stdio::piped());
    command.stderr(std::process::Stdio::piped());
    let mut child = match command.spawn() {
        Ok(c) => c,
        Err(_) => return ProcOutcome::SpawnFailed,
    };
    // Drain both pipes on threads while we poll — a child that writes more than
    // the pipe buffer would otherwise block forever waiting for a reader. After
    // a kill the pipes hit EOF, so these threads always finish.
    let mut so = child.stdout.take();
    let mut se = child.stderr.take();
    let out_h = std::thread::spawn(move || {
        let mut v = Vec::new();
        if let Some(ref mut s) = so {
            let _ = s.read_to_end(&mut v);
        }
        v
    });
    let err_h = std::thread::spawn(move || {
        let mut v = Vec::new();
        if let Some(ref mut s) = se {
            let _ = s.read_to_end(&mut v);
        }
        v
    });
    let deadline = Instant::now() + Duration::from_secs(secs);
    let status = loop {
        match child.try_wait() {
            Ok(Some(st)) => break st,
            Ok(None) if Instant::now() >= deadline => {
                let _ = child.kill();
                let _ = child.wait(); // reap; never leave a zombie
                return ProcOutcome::TimedOut;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return ProcOutcome::SpawnFailed;
            }
        }
    };
    ProcOutcome::Completed(std::process::Output {
        status,
        stdout: out_h.join().unwrap_or_default(),
        stderr: err_h.join().unwrap_or_default(),
    })
}

/// The user's real PATH. A Finder-launched app inherits a minimal PATH (no
/// Homebrew, no ~/.local/bin, no nvm), so we ask the user's own shell. We use an
/// INTERACTIVE login shell (`-ilc`): `-l` sources ~/.zprofile/.zlogin, and
/// crucially `-i` sources ~/.zshrc / ~/.bashrc, where most installers (the Claude
/// CLI, nvm, npm) put their PATH export. A plain `-lc` skips ~/.zshrc, which is
/// why `claude`/`node` went unfound on fresh machines. Cached (the shell sourcing
/// the profile is slow); `rescan_path()` clears it.
static USER_PATH_CACHE: OnceLock<Mutex<Option<Option<String>>>> = OnceLock::new();

fn user_path() -> Option<String> {
    let cell = USER_PATH_CACHE.get_or_init(|| Mutex::new(None));
    if let Some(v) = cell.lock().unwrap_or_else(|e| e.into_inner()).as_ref() {
        return v.clone();
    }
    let computed = compute_user_path();
    *cell.lock().unwrap_or_else(|e| e.into_inner()) = Some(computed.clone());
    computed
}

/// Forget the cached PATH so the next lookup re-asks the shell — called before the
/// install flows so a CLI installed since launch is picked up without a restart.
fn rescan_path() {
    if let Some(cell) = USER_PATH_CACHE.get() {
        *cell.lock().unwrap_or_else(|e| e.into_inner()) = None;
    }
}

// macOS/Linux: a Finder/dock launch inherits a minimal PATH, so we ask the user's
// own interactive login shell (see `user_path` docs). Windows: the GUI process
// already inherits the full user + system PATH and there is no `-ilc` shell, so we
// read PATH directly. Before this, Windows tried to run `/bin/zsh -ilc` (which does
// not exist), got nothing, and fell through to the Unix-only known_bin_dirs, which
// is why node/claude/codex came back "not found" there.
#[cfg(unix)]
fn compute_user_path() -> Option<String> {
    let mut c = crate::proc::command(login_shell());
    // Sentinels fence the value off from any banner an interactive rc prints.
    c.args(["-ilc", "printf '__EVENPATH__%s__EVENPATH__' \"$PATH\""]);
    let out = output_with_timeout(c, 6)?;
    between_sentinels(&String::from_utf8_lossy(&out.stdout))
}

#[cfg(windows)]
fn compute_user_path() -> Option<String> {
    std::env::var("PATH").ok().filter(|p| !p.trim().is_empty())
}

/// Pull the PATH out from between our sentinels, ignoring any banner an
/// interactive rc file printed before/after it. (Unix-only at runtime; still
/// compiled on Windows for the unit test below.)
#[cfg_attr(windows, allow(dead_code))]
fn between_sentinels(s: &str) -> Option<String> {
    const S: &str = "__EVENPATH__";
    let start = s.find(S)? + S.len();
    let rest = &s[start..];
    let end = rest.find(S)?;
    let p = rest[..end].trim().to_string();
    if p.is_empty() {
        None
    } else {
        Some(p)
    }
}

/// Common locations where the node/agent toolchain lands, as a safety net when the
/// shell-reported PATH is unusual or empty (e.g. a broken profile on a new machine).
#[cfg(unix)]
fn known_bin_dirs() -> Vec<PathBuf> {
    let h = home();
    let mut v = vec![
        h.join(".local/bin"),
        PathBuf::from("/opt/homebrew/bin"),
        PathBuf::from("/usr/local/bin"),
        h.join(".opencode/bin"), // opencode's installer drops its binary here
        h.join(".grok/bin"),     // Grok's installer (x.ai/cli/install.sh) links its binary here
        h.join(".amp/bin"),       // Amp's installer (ampcode.com/install.sh)
        h.join(".kimi-code/bin"), // Kimi Code's installer (code.kimi.ai)
        h.join(".bun/bin"),
        h.join(".deno/bin"),
        h.join(".cargo/bin"),
        h.join(".volta/bin"),
        h.join(".asdf/shims"),
        PathBuf::from("/usr/bin"),
        PathBuf::from("/bin"),
    ];
    // nvm / fnm keep node under a per-version dir; add each version's bin.
    for base in [
        h.join(".nvm/versions/node"),
        h.join("Library/Application Support/fnm/node-versions"),
        h.join(".local/share/fnm/node-versions"),
    ] {
        if let Ok(rd) = fs::read_dir(&base) {
            let mut versions: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
            versions.sort();
            versions.reverse(); // newest-ish first
            for ver in versions {
                v.push(ver.join("bin")); // nvm layout
                v.push(ver.join("installation/bin")); // fnm layout
            }
        }
    }
    // What Even installed for the user comes after anything of their own.
    v.extend(crate::agent_setup::bin_dirs());
    v
}

/// Windows: the official Node MSI (`%ProgramFiles%\nodejs`) and the npm global dir
/// (`%APPDATA%\npm`, where `npm i -g` drops the claude/codex/opencode shims) are the
/// ones that matter; the rest cover the common version managers. Used as a fallback
/// after the inherited PATH.
#[cfg(windows)]
fn known_bin_dirs() -> Vec<PathBuf> {
    let env = |k: &str| std::env::var(k).ok().filter(|s| !s.is_empty());
    let mut v: Vec<PathBuf> = Vec::new();
    if let Some(pf) = env("ProgramFiles") {
        v.push(PathBuf::from(pf).join("nodejs"));
    }
    v.push(PathBuf::from(r"C:\Program Files\nodejs"));
    if let Some(appdata) = env("APPDATA") {
        v.push(PathBuf::from(appdata).join("npm"));
    }
    // nvm-windows: the active symlink, then each installed version (node.exe sits at
    // the version-dir root, newest first).
    if let Some(link) = env("NVM_SYMLINK") {
        v.push(PathBuf::from(link));
    }
    if let Some(nvm_home) = env("NVM_HOME") {
        let base = PathBuf::from(&nvm_home);
        if let Ok(rd) = fs::read_dir(&base) {
            let mut versions: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
            versions.sort();
            versions.reverse();
            v.extend(versions);
        }
        v.push(base);
    }
    if let Some(local) = env("LOCALAPPDATA") {
        let l = PathBuf::from(local);
        v.push(l.join("Volta").join("bin")); // Volta
        v.push(l.join("Microsoft").join("WindowsApps")); // winget shims
        v.push(l.join("Programs")); // some per-user installers
    }
    if let Some(up) = env("USERPROFILE") {
        v.push(PathBuf::from(up).join("scoop").join("shims")); // Scoop
    }
    if let Some(pd) = env("ProgramData") {
        v.push(PathBuf::from(pd).join("chocolatey").join("bin")); // Chocolatey
    }
    // What Even installed for the user comes after anything of their own.
    v.extend(crate::agent_setup::bin_dirs());
    v
}

/// Every directory to search for a binary: the user's real PATH first, then the
/// known fallbacks. Deduplicated, order-preserving.
fn search_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = Vec::new();
    if let Some(p) = user_path() {
        dirs.extend(std::env::split_paths(&p));
    }
    dirs.extend(known_bin_dirs());
    let mut seen = std::collections::HashSet::new();
    dirs.retain(|d| !d.as_os_str().is_empty() && seen.insert(d.clone()));
    dirs
}

fn is_executable(p: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::metadata(p)
            .map(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        p.is_file()
    }
}

fn bin_candidates(dir: &Path, name: &str) -> Vec<PathBuf> {
    if cfg!(windows) {
        vec![
            dir.join(format!("{name}.cmd")),
            dir.join(format!("{name}.exe")),
            dir.join(format!("{name}.bat")),
            dir.join(name),
        ]
    } else {
        vec![dir.join(name)]
    }
}

/// Absolute path to a binary as the user's environment would resolve it, found by
/// scanning the real PATH + known locations. Pure filesystem (the shell is only
/// consulted once, for the PATH itself), so it's cheap to call on every list.
pub(crate) fn resolve_bin(name: &str) -> Option<String> {
    for dir in search_dirs() {
        for cand in bin_candidates(&dir, name) {
            if is_executable(&cand) {
                return Some(cand.to_string_lossy().into_owned());
            }
        }
    }
    None
}

/// Every program called `name`, in the order the shell would find them.
fn all_bins(name: &str) -> Vec<PathBuf> {
    search_dirs()
        .iter()
        .flat_map(|d| bin_candidates(d, name))
        .filter(|c| is_executable(c))
        .collect()
}

/// A Command for `path` with the user's full PATH applied (so child processes —
/// claude, codex, npm — can find `node` and friends). Uses the same dir set we
/// search, so even a broken profile still gets the known fallbacks.
fn cmd(path: &str) -> Command {
    let mut c = crate::proc::command(path);
    if let Ok(p) = std::env::join_paths(search_dirs()) {
        c.env("PATH", p);
    }
    c
}

/// Give an agent-chat CLI its own process group so everything it spawns —
/// including processes it later orphans, like a dev server started in the
/// background — stays discoverable and addressable as a unit. The chat layer
/// registers the group id with even_agents::procmon.
pub(crate) fn own_process_group(c: &mut Command) {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        c.process_group(0);
    }
    #[cfg(not(unix))]
    {
        let _ = c;
    }
}

fn run_cli(bin: &str, args: &[String]) -> Result<(), String> {
    let path = resolve_bin(bin).ok_or_else(|| {
        format!(
            "Couldn't find the `{bin}` command. Make sure {bin} is installed and runs in your terminal (try `{bin} --version`), then try again."
        )
    })?;
    let out = cmd(&path)
        .args(args)
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        return Ok(());
    }
    let err = String::from_utf8_lossy(&out.stderr);
    let err = err.trim();
    Err(if err.is_empty() {
        format!("{bin} exited with {}", out.status)
    } else {
        err.to_string()
    })
}

/// A `Command` for an arbitrary CLI on the user's resolved PATH (e.g. `gh`), for
/// CLI-backed integrations. None if the binary isn't found. The full PATH is
/// applied so a Finder-launched app still finds tools under Homebrew/nvm/etc.
pub fn tool_command(name: &str) -> Option<Command> {
    resolve_bin(name).map(|p| cmd(&p))
}

/// A Command for an agent's own CLI, by registry id (its program can be called
/// something else, and other programs can share its name).
pub(crate) fn installed_command(id: &str) -> Option<Command> {
    Agent::from_key(id)?.installed_bin().map(|p| cmd(&p.to_string_lossy()))
}

pub(crate) fn installed_program(id: &str) -> Option<PathBuf> {
    Agent::from_key(id)?.installed_bin()
}

pub(crate) fn agent_installed(id: &str) -> bool {
    Agent::from_key(id).is_some_and(|a| a.installed_bin().is_some())
}

/// Even's own MCP servers that are not connected to this agent: name, command,
/// arguments, environment.
#[allow(clippy::type_complexity)]
pub(crate) fn builtin_servers_missing_in(id: &str) -> Vec<(String, String, Vec<String>, BTreeMap<String, String>)> {
    mcp_list()
        .into_iter()
        .filter(|m| m.builtin && m.transport == "stdio" && !m.connected.get(id).copied().unwrap_or(false))
        .map(|m| (m.name, m.command, m.args, m.env))
        .collect()
}

/// Whether a CLI is on the user's PATH (e.g. `gh`).
pub fn tool_present(name: &str) -> bool {
    resolve_bin(name).is_some()
}

/// Run a coding-agent CLI once, non-interactively, and return its stdout. Used by
/// the marketplace to have an agent review a skill's safety before install. None
/// if the agent isn't installed, times out, or exits non-zero.
pub fn run_agent_oneshot(id: &str, prompt: &str, timeout_secs: u64) -> Option<String> {
    let spec = agent_spec(id).filter(|s| s.capabilities.reviewer)?;
    let id = spec.id.as_str();
    let path = resolve_bin(&spec.bin)?;
    let mut c = cmd(&path);
    match id {
        // Each has a non-interactive "run this prompt and print the result" mode:
        // `claude -p <prompt>` / `codex exec <prompt>` / `opencode run <prompt>`.
        "claude" => {
            c.args(["-p", prompt]);
        }
        "codex" => {
            c.args(["exec", prompt]);
        }
        // The safety review only needs to read; run it under the credential-deny
        // permission config rather than switching permissions off.
        "opencode" => {
            c.env(
                "OPENCODE_CONFIG_CONTENT",
                crate::even_agents::policy::opencode_credential_deny_config_json(),
            );
            c.args(["run", prompt]);
        }
        // Headless Grok refuses any tool call that needs approval (no
        // --always-approve here), so the review can read but not act.
        "grok" => {
            c.args(["-p", prompt]);
        }
        // Gemini's non-interactive mode in the default approval mode likewise
        // excludes tools that need confirmation (shell, writes).
        "gemini" => {
            c.args(["--approval-mode", "default", "-p", prompt]);
        }
        _ => return None,
    }
    let out = output_with_timeout(c, timeout_secs)?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The per-run opencode permission environment: `OPENCODE_CONFIG_CONTENT` plus the
/// `EVEN_AGENT_BASH_MODE` / `EVEN_AGENT_BASH_ALLOW` signals the opencode gate plugin
/// reads.
///
/// opencode takes its permissions through the process environment rather than argv,
/// so these vars used to travel inside the optional `extra_env` bag — a spawn site
/// could omit them and still compile. One did: `even_agent_invoke` launched an
/// opencode callee with no `permission` block, and opencode treats an unspecified
/// permission as ALLOW, so the callee ignored both its own grants and the caller
/// intersection. Claude and Codex never had that failure mode, because their
/// permissions are positional parameters (`claude_args` / `codex_args`).
///
/// This type restores the symmetry. It is a REQUIRED parameter of every opencode
/// spawn boundary below and has no `Default`, so a new spawn site that forgets the
/// policy does not compile. A site that passes [`OpencodePolicy::not_opencode`] and
/// then spawns opencode anyway fails closed at launch instead of running
/// unrestricted — the bypass is unrepresentable either way.
pub struct OpencodePolicy {
    vars: Vec<(String, String)>,
}

impl OpencodePolicy {
    /// Wrap the compiled permission vars for an opencode run. Callers build them
    /// from a policy snapshot (see `even_agents::chat::opencode_policy_env*`).
    pub fn from_env(vars: Vec<(String, String)>) -> Self {
        Self { vars }
    }

    /// For a turn whose host is known not to be opencode. Spawning opencode with
    /// this is refused, so it can never become a silent permission bypass.
    pub fn not_opencode() -> Self {
        Self { vars: Vec::new() }
    }

    /// True when no non-empty `OPENCODE_CONFIG_CONTENT` is carried, i.e. opencode
    /// would start with no `permission` block. Such a run must not spawn.
    pub fn is_unset(&self) -> bool {
        !self
            .vars
            .iter()
            .any(|(k, v)| k == "OPENCODE_CONFIG_CONTENT" && !v.is_empty())
    }

    pub fn vars(&self) -> &[(String, String)] {
        &self.vars
    }
}

/// Run one non-interactive chat turn with a coding agent, in `cwd`, with extra env
/// (e.g. the Even control-plane bridge), returning its stdout. Used by the Even
/// Agents per-agent chat panel. The agent runs with whatever skills/MCPs are
/// registered into it (including a package's), so it has its full toolset.
pub fn run_agent_chat_turn(
    id: &str,
    prompt: &str,
    cwd: Option<&str>,
    extra_env: &[(String, String)],
    model: Option<&str>,
    // Extra claude flags (S4 capability-derived permission flags). Claude-only; ignored
    // for codex/opencode (their sandbox flags are a follow-up).
    claude_args: &[String],
    // Capability-derived codex `-c` args (R2): permission profile, credential
    // read-denies, network and approval policy. Empty = the caller has no grant
    // snapshot, in which case the safe workspace-write default below applies.
    codex_args: &[String],
    // The opencode counterpart of the two above: its permissions ride in the
    // process env, so they are a required parameter rather than part of
    // `extra_env`. `OpencodePolicy::not_opencode()` for a non-opencode host.
    opencode_policy: &OpencodePolicy,
    // Codex-only: open the sandbox's network for this turn so a
    // delegation curl can reach the loopback bridge. Set only when the prompt
    // carries @even-<agent> delegation instructions; claude/opencode ignore it.
    codex_allow_network: bool,
    timeout_secs: u64,
) -> Result<String, String> {
    let bin = agent_bin(id).ok_or_else(|| format!("unknown agent '{id}'"))?;
    match run_agent_chat_turn_outcome(id, prompt, cwd, extra_env, model, claude_args, codex_args, opencode_policy, codex_allow_network, timeout_secs) {
        TurnRun::Ok(t) => Ok(t),
        TurnRun::TimedOut | TurnRun::SpawnFailed => {
            Err(format!("the `{bin}` agent timed out or could not be launched"))
        }
        TurnRun::ExitFailed(e) => Err(format!("the `{bin}` agent exited with an error: {e}")),
    }
}

/// The typed outcome of one non-interactive agent turn. `run_agent_chat_turn`
/// collapses these back to strings; the `even_agent_invoke` primitive needs to
/// distinguish a timeout from a failed launch from an agent-reported error.
pub enum TurnRun {
    Ok(String),
    TimedOut,
    SpawnFailed,
    ExitFailed(String),
}

fn agent_bin(id: &str) -> Option<&'static str> {
    match id {
        "claude" => Some("claude"),
        "codex" => Some("codex"),
        "opencode" => Some("opencode"),
        _ => None,
    }
}

/// Build and run one non-interactive turn, preserving the failure KIND. Shares
/// the command construction with `run_agent_chat_turn`.
pub fn run_agent_chat_turn_outcome(
    id: &str,
    prompt: &str,
    cwd: Option<&str>,
    extra_env: &[(String, String)],
    model: Option<&str>,
    claude_args: &[String],
    // Capability-derived codex `-c` args (R2): permission profile, credential
    // read-denies, network and approval policy. Empty = no grant snapshot, in
    // which case the safe workspace-write default below applies.
    codex_args: &[String],
    // Required: the opencode permission env (see [`OpencodePolicy`]). An opencode
    // turn whose policy `is_unset()` is refused rather than run unrestricted.
    opencode_policy: &OpencodePolicy,
    codex_allow_network: bool,
    timeout_secs: u64,
) -> TurnRun {
    let bin = match agent_bin(id) {
        Some(b) => b,
        None => return TurnRun::SpawnFailed,
    };
    let path = match resolve_bin(bin) {
        Some(p) => p,
        None => return TurnRun::SpawnFailed,
    };
    let mut c = cmd(&path);
    if let Some(d) = cwd {
        if !d.is_empty() {
            c.current_dir(d);
        }
    }
    for (k, v) in extra_env {
        c.env(k, v);
    }
    // An explicit model (e.g. claude "opus"/"sonnet" alias, or a pinned id) goes
    // BEFORE the subcommand. Only claude's flag placement is verified, so model
    // selection is claude-only for now (codex/opencode run their configured default).
    let model = model.filter(|m| !m.is_empty());
    match id {
        "claude" => {
            if let Some(m) = model {
                c.args(["--model", m]);
            }
            for a in claude_args {
                c.arg(a);
            }
            c.args(["-p", prompt]);
        }
        "codex" => {
            c.arg("exec");
            if let Some(m) = model {
                c.args(["--model", m]);
            }
            // R2: capability-derived `-c` args select the permission profile,
            // credential read-denies and network policy. Never a danger flag.
            if codex_args.is_empty() {
                // No grant snapshot: the conservative workspace-write sandbox.
                c.args(["--sandbox", "workspace-write"]);
                if codex_allow_network {
                    c.args(["-c", "sandbox_workspace_write.network_access=true"]);
                }
            } else {
                for a in codex_args {
                    c.arg(a);
                }
            }
            c.args(["--skip-git-repo-check", prompt]);
        }
        "opencode" => {
            // opencode's permissions ride in the process env, not argv. No config
            // means every unspecified permission defaults to ALLOW, so a policyless
            // turn would run wide open: fail closed instead of spawning it.
            if opencode_policy.is_unset() {
                return TurnRun::SpawnFailed;
            }
            for (k, v) in opencode_policy.vars() {
                c.env(k, v);
            }
            c.arg("run");
            if let Some(m) = model {
                c.args(["--model", m]);
            }
            c.arg(prompt);
        }
        _ => unreachable!(),
    }
    let out = match output_with_timeout_outcome(c, timeout_secs) {
        ProcOutcome::Completed(o) => o,
        ProcOutcome::TimedOut => return TurnRun::TimedOut,
        ProcOutcome::SpawnFailed => return TurnRun::SpawnFailed,
    };
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let tail: String = err.trim().chars().rev().take(400).collect::<String>().chars().rev().collect();
        return TurnRun::ExitFailed(tail);
    }
    TurnRun::Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Spawn Claude Code in streaming mode (`-p ... --output-format stream-json
/// --include-partial-messages --verbose`) so the caller can read token deltas live.
/// stdout is piped (line-delimited JSON); stderr is discarded (errors surface in the
/// stream's `result` event). `resume_session` continues a prior session for multi-turn.
pub fn spawn_claude_stream(
    prompt: &str,
    cwd: Option<&str>,
    extra_env: &[(String, String)],
    model: Option<&str>,
    resume_session: Option<&str>,
    // S4 capability-derived permission flags (--permission-mode/--allowedTools/...).
    claude_args: &[String],
    // Streaming input: the prompt is NOT passed as an argument; the caller
    // writes it (and any mid-turn follow-ups) to the child's stdin as
    // stream-json user messages, and closes stdin to end the session.
    steerable: bool,
) -> Result<std::process::Child, String> {
    let path = resolve_bin("claude").ok_or("the `claude` CLI is not installed or not on PATH")?;
    let mut c = cmd(&path);
    if let Some(d) = cwd {
        if !d.is_empty() {
            c.current_dir(d);
        }
    }
    for (k, v) in extra_env {
        c.env(k, v);
    }
    if let Some(m) = model.filter(|m| !m.is_empty()) {
        c.args(["--model", m]);
    }
    if let Some(s) = resume_session.filter(|s| !s.is_empty()) {
        c.args(["--resume", s]);
    }
    for a in claude_args {
        c.arg(a);
    }
    if steerable {
        let _ = prompt;
        c.args([
            "-p",
            "--input-format",
            "stream-json",
            "--output-format",
            "stream-json",
            "--include-partial-messages",
            "--verbose",
            // Echo each message the CLI takes in, so Even knows whether a
            // message written near a turn's end joined it or starts the next.
            "--replay-user-messages",
        ]);
        c.stdin(std::process::Stdio::piped());
    } else {
        c.args([
            "-p",
            prompt,
            "--output-format",
            "stream-json",
            "--include-partial-messages",
            "--verbose",
        ]);
        c.stdin(std::process::Stdio::null());
    }
    c.stdout(std::process::Stdio::piped());
    c.stderr(std::process::Stdio::null());
    own_process_group(&mut c);
    c.spawn().map_err(|e| format!("spawn claude: {e}"))
}

/// Even's Claude permission flags in Grok's spelling. Grok takes the same rule
/// syntax (`Read(path)`, `Bash(cmd:*)`, `mcp__server__tool`) but one rule per
/// `--allow` / `--deny`, where Claude takes a comma list.
pub fn grok_permission_args(claude_args: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let mut it = claude_args.iter();
    while let Some(a) = it.next() {
        let flag = match a.as_str() {
            "--allowedTools" | "--allowed-tools" => "--allow",
            "--disallowedTools" | "--disallowed-tools" => "--deny",
            "--permission-mode" => {
                if let Some(m) = it.next() {
                    out.push("--permission-mode".to_string());
                    out.push(m.clone());
                }
                continue;
            }
            _ => continue, // a flag Grok has no equivalent for
        };
        if let Some(list) = it.next() {
            for rule in list.split(',').map(str::trim).filter(|r| !r.is_empty()) {
                out.push(flag.to_string());
                out.push(rule.to_string());
            }
        }
    }
    out
}

/// Grok's permission flags for a turn. Unlike Claude Code, a Grok hook's
/// "allow" only means "not blocked" and never approves a call, so a headless run
/// with no rule for a tool refuses it. Where Even supervises with its gate hook
/// (the assistant, legacy records, auto mode: no capability allowlist) the run
/// uses Grok's always-approve mode, under which deny rules and hooks still
/// apply, so risky calls still pause for the user in Even. An install with a
/// capability allowlist keeps Grok's default mode: only its granted tools run.
pub fn grok_launch_permissions(claude_args: &[String]) -> Vec<String> {
    let mut out = grok_permission_args(claude_args);
    let has_allowlist = out.iter().any(|a| a == "--allow");
    let has_mode = out.iter().any(|a| a == "--permission-mode");
    if !has_allowlist && !has_mode {
        out.splice(0..0, ["--permission-mode".to_string(), "bypassPermissions".to_string()]);
    }
    out
}

/// Start Grok's ACP agent mode (`grok agent stdio`) for one chat turn.
/// `--no-leader` keeps it in its own process (a shared leader would run hooks
/// with another turn's environment).
pub fn spawn_grok_acp(cwd: Option<&str>, extra_env: &[(String, String)], model: Option<&str>) -> Result<std::process::Child, String> {
    let path = resolve_bin("grok").ok_or("the `grok` CLI is not installed or not on PATH")?;
    let mut c = cmd(&path);
    if let Some(d) = cwd {
        if !d.is_empty() {
            c.current_dir(d);
        }
    }
    for (k, v) in extra_env {
        c.env(k, v);
    }
    c.arg("agent");
    if let Some(m) = model.filter(|m| !m.is_empty()) {
        c.args(["--model", m]);
    }
    c.args(["--no-leader", "stdio"]);
    c.stdin(std::process::Stdio::piped());
    c.stdout(std::process::Stdio::piped());
    c.stderr(std::process::Stdio::null());
    own_process_group(&mut c);
    c.spawn().map_err(|e| format!("spawn grok: {e}"))
}

/// Spawn xAI's Grok CLI for one streamed turn. Its `streaming-messages-json`
/// output is Claude Code's stream-json (system/init, stream_event deltas,
/// assistant, result), so the Claude stream reader parses it unchanged. Grok
/// also loads the user's Claude MCP servers (~/.claude.json) and hooks
/// (~/.claude/settings.json), so Even's tools, memory and gate apply.
pub fn spawn_grok_stream(
    prompt: &str,
    cwd: Option<&str>,
    extra_env: &[(String, String)],
    model: Option<&str>,
    resume_session: Option<&str>,
    claude_args: &[String],
) -> Result<std::process::Child, String> {
    let path = resolve_bin("grok").ok_or("the `grok` CLI is not installed or not on PATH")?;
    let mut c = cmd(&path);
    if let Some(d) = cwd {
        if !d.is_empty() {
            c.current_dir(d);
        }
    }
    for (k, v) in extra_env {
        c.env(k, v);
    }
    if let Some(m) = model.filter(|m| !m.is_empty()) {
        c.args(["--model", m]);
    }
    if let Some(s) = resume_session.filter(|s| !s.is_empty()) {
        c.args(["--resume", s]);
    }
    for a in grok_launch_permissions(claude_args) {
        c.arg(a);
    }
    c.args([
        "-p",
        prompt,
        "--output-format",
        "streaming-messages-json",
        "--include-partial-messages",
    ]);
    c.stdin(std::process::Stdio::null());
    c.stdout(std::process::Stdio::piped());
    c.stderr(std::process::Stdio::null());
    own_process_group(&mut c);
    c.spawn().map_err(|e| format!("spawn grok: {e}"))
}

/// Start `codex app-server` (JSON-RPC over stdio) for one chat turn, with the
/// same `-c` permission and MCP overrides `codex exec` gets. Used for chat
/// because it accepts follow-ups mid-turn (`turn/steer`).
pub fn spawn_codex_app_server(
    cwd: Option<&str>,
    extra_env: &[(String, String)],
    policy_args: &[String],
) -> Result<std::process::Child, String> {
    let path = resolve_bin("codex").ok_or("the `codex` CLI is not installed or not on PATH")?;
    let mut c = cmd(&path);
    if let Some(d) = cwd {
        if !d.is_empty() {
            c.current_dir(d);
        }
    }
    for (k, v) in extra_env {
        c.env(k, v);
    }
    c.arg("app-server");
    for a in policy_args {
        c.arg(a);
    }
    c.stdin(std::process::Stdio::piped());
    c.stdout(std::process::Stdio::piped());
    c.stderr(std::process::Stdio::null());
    own_process_group(&mut c);
    c.spawn().map_err(|e| format!("spawn codex: {e}"))
}


/// Start `opencode serve` on a loopback port for one chat turn, with the same
/// required permission policy env as `opencode run` (refused without one) and
/// a per-turn password, so nothing else on the machine can drive it.
pub fn spawn_opencode_server(
    cwd: Option<&str>,
    extra_env: &[(String, String)],
    policy: &OpencodePolicy,
    port: u16,
    password: &str,
) -> Result<std::process::Child, String> {
    let path = resolve_bin("opencode").ok_or("the `opencode` CLI is not installed or not on PATH")?;
    if policy.is_unset() {
        return Err("refusing to launch opencode without a permission policy".into());
    }
    let mut c = cmd(&path);
    if let Some(d) = cwd {
        if !d.is_empty() {
            c.current_dir(d);
        }
    }
    for (k, v) in extra_env {
        c.env(k, v);
    }
    for (k, v) in policy.vars() {
        c.env(k, v);
    }
    c.env("OPENCODE_SERVER_PASSWORD", password);
    c.args(["serve", "--hostname", "127.0.0.1", "--port", &port.to_string()]);
    c.stdin(std::process::Stdio::null());
    c.stdout(std::process::Stdio::null());
    c.stderr(std::process::Stdio::piped());
    own_process_group(&mut c);
    c.spawn().map_err(|e| format!("spawn opencode: {e}"))
}


/// Strip a single wrapping ```code fence``` that an agent may add despite being
/// told not to, so an inline edit applies clean text.
fn strip_code_fences(s: &str) -> String {
    let t = s.trim_matches('\n');
    if t.trim_start().starts_with("```") {
        let mut lines: Vec<&str> = t.lines().collect();
        if lines
            .first()
            .map(|l| l.trim_start().starts_with("```"))
            .unwrap_or(false)
        {
            lines.remove(0);
        }
        if lines.last().map(|l| l.trim() == "```").unwrap_or(false) {
            lines.pop();
        }
        return lines.join("\n");
    }
    t.to_string()
}

/// Cmd+K inline edit. Hand the chosen coding agent the FULL file (context), the
/// selection's line range, the EXACT selected text, and an instruction, and get
/// back only the replacement text for that region — which the editor applies to
/// the range. The agent ("claude"/"codex"/"opencode") is the user's pick; we verify it's
/// installed first so the UI can tell them to install it or choose the other one.
#[tauri::command]
pub async fn agent_inline_edit(
    agent_id: String,
    instruction: String,
    selection: String,
    language: String,
    file_path: String,
    file_context: String,
    sel_start_line: u32,
    sel_end_line: u32,
) -> Result<String, String> {
    // Runs a headless agent for up to 90s — async + off_main so that wait never
    // sits on the main thread freezing the UI.
    crate::offmain::run(move || {
        agent_inline_edit_blocking(
            agent_id, instruction, selection, language, file_path, file_context,
            sel_start_line, sel_end_line,
        )
    })
    .await?
}

#[allow(clippy::too_many_arguments)]
fn agent_inline_edit_blocking(
    agent_id: String,
    instruction: String,
    selection: String,
    language: String,
    file_path: String,
    file_context: String,
    sel_start_line: u32,
    sel_end_line: u32,
) -> Result<String, String> {
    let agent = Agent::from_key(&agent_id).ok_or_else(|| "unknown agent".to_string())?;
    if !agent.present() {
        return Err(format!("{} isn't installed", agent.label()));
    }
    let instruction = instruction.trim();
    if instruction.is_empty() {
        return Err("describe the change first".to_string());
    }
    // Bound the context so a huge file can't blow past the CLI's input limits.
    let ctx: String = file_context.chars().take(60_000).collect();
    let system = "You are a silent, precise code-edit engine embedded in a text editor. \
You are given the full file (for context), the exact selected region with its line range, \
and an instruction. Output ONLY the literal text that REPLACES the selected region — \
nothing else. No prose, no explanation, no commentary, no markdown code fences, no leading \
or trailing blank lines. Your entire stdout is pasted verbatim into the file in place of the \
selection, so it MUST be syntactically valid in that exact position and keep the surrounding \
indentation.";
    let prompt = format!(
        "File: `{path}` (language: {lang}). The selection spans lines {start}–{end}.\n\n\
=== FULL FILE (context — do NOT return it) ===\n{ctx}\n\n\
=== SELECTED REGION (lines {start}–{end}; replace EXACTLY this text) ===\n{sel}\n\n\
=== INSTRUCTION ===\n{ins}\n\n\
Return only the replacement for the selected region.",
        path = file_path,
        lang = language,
        start = sel_start_line,
        end = sel_end_line,
        ctx = ctx,
        sel = selection,
        ins = instruction,
    );
    let raw = run_inline_agent(&agent_id, &prompt, system, 90)
        .ok_or_else(|| format!("{} couldn't complete the edit (timed out or errored)", agent.label()))?;
    let cleaned = strip_code_fences(&raw);
    if cleaned.trim().is_empty() {
        return Err("the agent returned an empty edit".to_string());
    }
    Ok(cleaned)
}

/// Run a coding agent for a single inline transform and return ONLY its final
/// answer text. Claude's `-p` text mode leaks the model's reasoning into stdout,
/// so we pass a strict system prompt AND use `--output-format json`, then read the
/// `result` field (the final assistant message only). Codex's `exec` prints just
/// the final message, so we use it directly with the guidance folded into the prompt.
fn run_inline_agent(agent_id: &str, prompt: &str, system: &str, timeout_secs: u64) -> Option<String> {
    // For "claude"/"codex"/"opencode" the agent id equals the binary name.
    let path = resolve_bin(agent_id)?;
    let mut c = cmd(&path);
    match agent_id {
        "claude" => {
            c.args([
                "-p",
                prompt,
                "--append-system-prompt",
                system,
                "--output-format",
                "json",
            ]);
            let out = output_with_timeout(c, timeout_secs)?;
            if !out.status.success() {
                return None;
            }
            let v: serde_json::Value = serde_json::from_slice(&out.stdout).ok()?;
            v.get("result").and_then(|r| r.as_str()).map(|s| s.to_string())
        }
        "codex" => {
            let full = format!("{system}\n\n{prompt}");
            c.args(["exec", &full]);
            let out = output_with_timeout(c, timeout_secs)?;
            if !out.status.success() {
                return None;
            }
            Some(String::from_utf8_lossy(&out.stdout).into_owned())
        }
        // opencode has no append-system-prompt flag, so fold the guidance into the
        // prompt (like codex). `--format json` emits newline-delimited
        // `{type, part}` events; the final answer is the last `type:"text"` event's
        // `part.text`, which avoids any tool/step lines the default format prints.
        "opencode" => {
            let full = format!("{system}\n\n{prompt}");
            // The inline transform only needs the model, so run under the
            // credential-deny permission config instead of switching permissions off.
            c.env(
                "OPENCODE_CONFIG_CONTENT",
                crate::even_agents::policy::opencode_credential_deny_config_json(),
            );
            c.args(["run", "--format", "json", &full]);
            let out = output_with_timeout(c, timeout_secs)?;
            if !out.status.success() {
                return None;
            }
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
                .filter(|v| v.get("type").and_then(|t| t.as_str()) == Some("text"))
                .filter_map(|v| {
                    v.get("part")
                        .and_then(|p| p.get("text"))
                        .and_then(|t| t.as_str())
                        .map(str::to_string)
                })
                .last()
        }
        _ => None,
    }
}

// ---------- registry (user-added MCPs + imported/created skills) ----------

#[derive(Default, Serialize, Deserialize)]
struct Registry {
    #[serde(default)]
    mcps: Vec<RegMcp>,
    #[serde(default)]
    skills: Vec<RegSkill>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct RegMcp {
    name: String,
    /// How the server is reached. Flattened so the on-disk shape is unchanged for
    /// stdio entries (`command`/`args`/`env` sit next to `name`, exactly as they
    /// did before HTTP transport existed) and a hosted entry simply carries
    /// `url`/`headers` in the same place.
    #[serde(flatten)]
    def: McpDef,
    // Even Agents ownership (None = user/unowned entry; set only by packaged installs).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owner_package: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owner_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owner_payload_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owner_component: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owner_install: Option<String>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct RegSkill {
    name: String,
    source_dir: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owner_package: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owner_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owner_payload_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owner_component: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    owner_install: Option<String>,
}

fn read_registry() -> Registry {
    fs::read_to_string(registry_path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

/// Temp-file sequence for `write_registry`. The name must be unique per *call*,
/// not merely per process: two concurrent writers in the same process would
/// otherwise share a temp path, interleave into it, and `rename` a torn file
/// over a good one.
static REGISTRY_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn write_registry(r: &Registry) -> Result<(), String> {
    fs::create_dir_all(even_dir()).map_err(|e| e.to_string())?;
    let s = serde_json::to_string_pretty(r).map_err(|e| e.to_string())?;
    // Write to a per-call temp file in the same directory, then rename. A
    // concurrent reader (or a crash mid-write) can therefore never observe a
    // half-written registry: rename(2) is atomic on the same filesystem, and a
    // reader that raced the old `fs::write` could previously parse a truncated
    // file and silently fall back to an empty registry.
    let path = registry_path();
    let n = REGISTRY_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = path.with_extension(format!("json.tmp-{}-{}", std::process::id(), n));
    fs::write(&tmp, s).map_err(|e| e.to_string())?;
    fs::rename(&tmp, &path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        e.to_string()
    })
}

/// Locks the registry read-modify-write pair. The atomic `write_registry` only
/// prevents torn *reads*; without this, two concurrent RMWs each read the same
/// base and the later write silently drops the earlier one's entry. Kept
/// separate from `mcp_gate` (CLI config) so a slow `claude mcp add` never blocks
/// unrelated skill/registry writes, and no path ever holds both.
fn registry_gate() -> std::sync::MutexGuard<'static, ()> {
    static REGISTRY_GATE: OnceLock<Mutex<()>> = OnceLock::new();
    REGISTRY_GATE
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

/// Load, mutate, and persist the registry atomically under `registry_gate`.
/// `f` returns the value to surface; returning `Err` aborts the whole write, so
/// a rejected change leaves the on-disk registry untouched. Must NOT call any
/// function that itself takes `registry_gate`.
fn update_registry<T>(f: impl FnOnce(&mut Registry) -> Result<T, String>) -> Result<T, String> {
    let _gate = registry_gate();
    let mut reg = read_registry();
    let out = f(&mut reg)?;
    write_registry(&reg)?;
    Ok(out)
}

/// Serializes every MCP registration path that mutates shared state: the
/// `~/.even/registry.json` read-modify-write and each agent CLI's own config
/// (`claude mcp add`, codex config, opencode's JSON). When many sessions/agents
/// start at once these run concurrently on separate threads (Tauri commands via
/// `offmain::run`, bridge requests thread-per-request, integrations, bootstrap),
/// and an interleaved `read_registry` + `write_registry`, or two simultaneous
/// CLI config writes, is exactly the "sporadic, only when many start at once"
/// connect failure. One process-wide gate makes registration order-independent
/// and atomic. It is deliberately NOT re-entrant: callers must acquire it only
/// around work that does not itself call a gated function (see `mcp_register`).
fn mcp_gate() -> std::sync::MutexGuard<'static, ()> {
    static MCP_CONNECT_GATE: OnceLock<Mutex<()>> = OnceLock::new();
    MCP_CONNECT_GATE
        .get_or_init(|| Mutex::new(()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

// ---------- MCP definitions (transport) ----------

/// How an MCP server is reached.
///
/// Serialized UNTAGGED and discriminated by which key is present, so the
/// registry stays backward compatible: an entry stored before HTTP transport
/// existed has a `command` and no `url`, so it still loads as `Stdio`. `Http`
/// is tried first and only matches when `url` is present.
///
/// `Http.headers` values are either a literal or an `even-secret://…` ref — a
/// token is NEVER stored here in the clear (see `mcp_header_secret_ref`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
enum McpDef {
    /// A hosted server reached over streamable HTTP.
    Http {
        url: String,
        #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
        headers: BTreeMap<String, String>,
    },
    /// A local process speaking MCP over stdio.
    Stdio {
        command: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env: BTreeMap<String, String>,
    },
}

impl Default for McpDef {
    fn default() -> Self {
        McpDef::Stdio {
            command: String::new(),
            args: Vec::new(),
            env: BTreeMap::new(),
        }
    }
}

impl McpDef {
    fn stdio(command: String, args: Vec<String>, env: BTreeMap<String, String>) -> McpDef {
        McpDef::Stdio { command, args, env }
    }

    /// `"stdio"` | `"http"` — the tag the frontend switches on.
    fn transport(&self) -> &'static str {
        match self {
            McpDef::Stdio { .. } => "stdio",
            McpDef::Http { .. } => "http",
        }
    }
    fn command(&self) -> &str {
        match self {
            McpDef::Stdio { command, .. } => command,
            McpDef::Http { .. } => "",
        }
    }
    fn args(&self) -> Vec<String> {
        match self {
            McpDef::Stdio { args, .. } => args.clone(),
            McpDef::Http { .. } => Vec::new(),
        }
    }
    fn env(&self) -> BTreeMap<String, String> {
        match self {
            McpDef::Stdio { env, .. } => env.clone(),
            McpDef::Http { .. } => BTreeMap::new(),
        }
    }
    fn url(&self) -> &str {
        match self {
            McpDef::Http { url, .. } => url,
            McpDef::Stdio { .. } => "",
        }
    }
    fn headers(&self) -> BTreeMap<String, String> {
        match self {
            McpDef::Http { headers, .. } => headers.clone(),
            McpDef::Stdio { .. } => BTreeMap::new(),
        }
    }
}

// ---------- hosted (HTTP) MCP: url validation + header secrets ----------

/// A host that may legitimately be reached over plain `http://` — a server the
/// user is running on this machine, where there is no network to eavesdrop on.
fn is_loopback_host(host: &str) -> bool {
    let host = host.trim_start_matches('[').trim_end_matches(']');
    host == "localhost" || host == "127.0.0.1" || host == "::1" || host.ends_with(".localhost")
}

/// Validate a hosted MCP URL. HTTPS is required; plain HTTP is allowed only for
/// loopback, because a bearer token on a cleartext hop to a remote host is a
/// credential handed to anyone on the path.
fn validate_http_url(url: &str) -> Result<(), String> {
    let url = url.trim();
    let rest = if let Some(r) = url.strip_prefix("https://") {
        return if host_of(r).is_empty() {
            Err("that URL has no host".into())
        } else {
            Ok(())
        };
    } else if let Some(r) = url.strip_prefix("http://") {
        r
    } else {
        return Err("a hosted MCP URL must start with https:// (or http:// for localhost)".into());
    };
    let host = host_of(rest);
    if host.is_empty() {
        return Err("that URL has no host".into());
    }
    // Strip the port before the loopback check (`localhost:3000` → `localhost`).
    let bare = match host.rsplit_once(':') {
        Some((h, p)) if !h.is_empty() && p.chars().all(|c| c.is_ascii_digit()) => h,
        _ => host,
    };
    if is_loopback_host(bare) {
        Ok(())
    } else {
        Err(format!(
            "http:// is only allowed for localhost — use https:// for {bare}"
        ))
    }
}

/// The authority segment of a URL remainder (everything before `/`, `?` or `#`),
/// minus any `user:pass@` prefix.
fn host_of(rest: &str) -> &str {
    let end = rest
        .find(['/', '?', '#'])
        .unwrap_or(rest.len());
    let authority = &rest[..end];
    match authority.rsplit_once('@') {
        Some((_, h)) => h,
        None => authority,
    }
}

/// Where a hosted MCP's header value is kept when it is a secret: the OS
/// keychain, under a ref scoped to this MCP + header. The registry stores the
/// REF; the value never lands in `~/.even/registry.json`.
fn mcp_header_secret_ref(name: &str, header: &str) -> String {
    format!(
        "even-secret://local-keychain/mcp/{name}/header/{}",
        header.to_ascii_lowercase()
    )
}

/// The environment variable an agent that supports env indirection reads the
/// header's secret from (opencode's `{env:…}`, Codex's `bearer_token_env_var`).
/// Deterministic so the UI can tell the user exactly what to export.
fn mcp_header_env_var(name: &str, header: &str) -> String {
    let sanitize = |s: &str| {
        s.chars()
            .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_uppercase() } else { '_' })
            .collect::<String>()
    };
    format!("EVEN_MCP_{}_{}", sanitize(name), sanitize(header))
}

/// Split a header value into (literal prefix, embedded secret ref). A secret
/// header is stored as a TEMPLATE — e.g. `"Bearer even-secret://…"` — so the
/// non-secret scheme word stays readable in the registry and each agent can
/// re-assemble the value the way its own config wants it.
fn split_header_secret(value: &str) -> (String, Option<String>) {
    match value.find("even-secret://") {
        Some(i) => (value[..i].to_string(), Some(value[i..].trim().to_string())),
        None => (value.to_string(), None),
    }
}

/// Like `split_header_secret`, but only honours a ref this MCP owns.
///
/// Header values reach the registry from the UI *and* from an agent over the
/// control bridge, and a ref is resolved against the keychain when we write an
/// agent config. Without this check, storing the literal
/// `"Bearer even-secret://local-keychain/agent/<other>/token"` as an ordinary
/// (non-secret) header would make Even read somebody else's secret and write it
/// into a config file. A ref is only ever resolved when it is exactly the one
/// `mcp_add_http_blocking` would have minted for this (server, header).
fn header_secret_of(name: &str, header: &str, value: &str) -> Result<(String, Option<String>), String> {
    let (prefix, secret) = split_header_secret(value);
    match secret {
        None => Ok((prefix, None)),
        Some(sref) if sref == mcp_header_secret_ref(name, header) => Ok((prefix, Some(sref))),
        Some(_) => Err(format!(
            "the '{header}' header of MCP '{name}' points at a secret it does not own — \
             re-add the server and mark that header secret so even mints its own ref"
        )),
    }
}

/// Materialize a header value for an agent config that can only take a literal.
/// Reads the secret out of the OS keychain at the moment of writing; the value
/// is never held in Even's own registry.
fn resolve_header_value(name: &str, header: &str, value: &str) -> Result<String, String> {
    match header_secret_of(name, header, value)? {
        (prefix, None) => Ok(prefix),
        (prefix, Some(sref)) => {
            let v = crate::even_agents::secrets::local_secret_read(&sref)?;
            Ok(format!("{prefix}{}", v.as_str()))
        }
    }
}

/// Absolute path to `node`, resolved through the same toolchain dir set the app
/// uses to launch agents, with a bare `node` as a last resort. The bundled MCP
/// runtimes below are spawned by the coding agent or by a Finder-launched Even
/// whose inherited PATH is minimal (no Homebrew, nvm, ~/.local/bin), so a bare
/// `node` can go unfound and the server "fails to connect"; an absolute path does
/// not depend on PATH.
pub(crate) fn node_command() -> String {
    resolve_bin("node").unwrap_or_else(|| "node".to_string())
}

/// PATH env spanning the full toolchain dir set, injected into a bundled MCP so
/// the runtime (and anything it spawns) resolves the same way an app-launched
/// agent does, even when the app itself inherited a minimal Finder PATH.
fn toolchain_path_env() -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    if let Ok(joined) = std::env::join_paths(search_dirs()) {
        if let Some(s) = joined.to_str() {
            env.insert("PATH".to_string(), s.to_string());
        }
    }
    env
}

/// The canonical even-browser MCP: zero-dep Node script in `~/.even`.
fn even_mcp_def() -> McpDef {
    McpDef::Stdio {
        command: node_command(),
        args: vec![even_browser_dir()
            .join("even-browser.mjs")
            .to_string_lossy()
            .into_owned()],
        env: toolchain_path_env(),
    }
}

/// The even-connect MCP: zero-dep Node script in `~/.even`, one server for
/// every Even Connect connector.
fn even_connect_mcp_def() -> McpDef {
    McpDef::Stdio {
        command: node_command(),
        args: vec![even_connect_dir()
            .join("even-connect.mjs")
            .to_string_lossy()
            .into_owned()],
        env: toolchain_path_env(),
    }
}

/// The even-memory MCP: zero-dep Node script in `~/.even`, read-only access to
/// the user's local memory graph.
fn even_memory_mcp_def() -> McpDef {
    McpDef::Stdio {
        command: node_command(),
        args: vec![even_memory_dir()
            .join("even-memory.mjs")
            .to_string_lossy()
            .into_owned()],
        env: toolchain_path_env(),
    }
}

/// Where Even up to 0.0.38 installed `@termem/cli` from npm.
fn managed_npm_prefix() -> PathBuf {
    even_dir().join("npm")
}

/// Write the shared memory skill into `~/.even/termem/`.
fn ensure_termem_skill() -> Result<(), String> {
    let dir = termem_skill_dir();
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    write_if_changed(&dir.join("SKILL.md"), &shared_memory::skill_text())?;
    let _ = fs::remove_file(dir.join(".termem-version")); // written up to 0.0.38
    Ok(())
}

/// Read Claude's user-scope stdio MCP servers from `~/.claude.json`.
fn read_claude_mcps() -> BTreeMap<String, McpDef> {
    let mut out = BTreeMap::new();
    let Ok(text) = fs::read_to_string(home().join(".claude.json")) else {
        return out;
    };
    let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) else {
        return out;
    };
    let Some(servers) = json.get("mcpServers").and_then(|v| v.as_object()) else {
        return out;
    };
    for (name, v) in servers {
        // Hosted servers come first: claude writes `{type:"http", url, headers}`
        // and no `command`.
        if let Some(url) = v.get("url").and_then(|u| u.as_str()) {
            out.insert(
                name.clone(),
                McpDef::Http {
                    url: url.to_string(),
                    headers: json_str_map(v.get("headers")),
                },
            );
            continue;
        }
        let Some(command) = v.get("command").and_then(|c| c.as_str()) else {
            continue;
        };
        let args = v
            .get("args")
            .and_then(|a| a.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        out.insert(
            name.clone(),
            McpDef::stdio(command.to_string(), args, json_str_map(v.get("env"))),
        );
    }
    out
}

/// A JSON object of string values as a plain map (non-string values dropped).
fn json_str_map(v: Option<&serde_json::Value>) -> BTreeMap<String, String> {
    v.and_then(|e| e.as_object())
        .map(|e| {
            e.iter()
                .filter_map(|(k, val)| val.as_str().map(|s| (k.clone(), s.to_string())))
                .collect()
        })
        .unwrap_or_default()
}

/// The names of the MCP servers in Codex's config (`[mcp_servers.<name>]`).
pub fn codex_mcp_server_names() -> std::collections::BTreeSet<String> {
    fs::read_to_string(home().join(".codex/config.toml"))
        .ok()
        .and_then(|t| toml::from_str::<toml::Value>(&t).ok())
        .and_then(|v| v.get("mcp_servers").and_then(|m| m.as_table()).map(|m| m.keys().cloned().collect()))
        .unwrap_or_default()
}

/// Codex is set up with a model provider of the user's own, which needs no
/// OpenAI account.
pub(crate) fn codex_uses_own_provider() -> bool {
    fs::read_to_string(home().join(".codex/config.toml"))
        .ok()
        .and_then(|t| toml::from_str::<toml::Value>(&t).ok())
        .is_some_and(|v| v.get("model_provider").and_then(|p| p.as_str()).is_some_and(|p| p != "openai"))
}

/// Read Codex's stdio MCP servers from `~/.codex/config.toml` (read-only).
fn read_codex_mcps() -> BTreeMap<String, McpDef> {
    let mut out = BTreeMap::new();
    let Ok(text) = fs::read_to_string(home().join(".codex/config.toml")) else {
        return out;
    };
    let Ok(val) = toml::from_str::<toml::Value>(&text) else {
        return out;
    };
    let Some(servers) = val.get("mcp_servers").and_then(|v| v.as_table()) else {
        return out;
    };
    for (name, v) in servers {
        // Hosted servers: codex writes a bare `url` (plus, when the server needs
        // auth, `bearer_token_env_var` — the NAME of an env var, never a token).
        if let Some(url) = v.get("url").and_then(|u| u.as_str()) {
            let mut headers = toml_str_map(v.get("http_headers"));
            if let Some(var) = v.get("bearer_token_env_var").and_then(|b| b.as_str()) {
                headers.insert("Authorization".into(), format!("Bearer {{env:{var}}}"));
            }
            out.insert(
                name.clone(),
                McpDef::Http {
                    url: url.to_string(),
                    headers,
                },
            );
            continue;
        }
        let Some(command) = v.get("command").and_then(|c| c.as_str()) else {
            continue;
        };
        let args = v
            .get("args")
            .and_then(|a| a.as_array())
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        out.insert(
            name.clone(),
            McpDef::stdio(command.to_string(), args, toml_str_map(v.get("env"))),
        );
    }
    out
}

/// A TOML table of string values as a plain map (non-string values dropped).
fn toml_str_map(v: Option<&toml::Value>) -> BTreeMap<String, String> {
    v.and_then(|e| e.as_table())
        .map(|e| {
            e.iter()
                .filter_map(|(k, val)| val.as_str().map(|s| (k.clone(), s.to_string())))
                .collect()
        })
        .unwrap_or_default()
}

/// Read opencode's MCP servers from its `opencode.json`. opencode keeps MCP under
/// a top-level `mcp` object, and — unlike claude/codex — folds the command and its
/// args into ONE `command` array and names the env map `environment`. Hosted
/// servers are `type:"remote"` with a `url` and a `headers` object. Disabled
/// entries are skipped.
fn read_opencode_mcps() -> BTreeMap<String, McpDef> {
    let mut out = BTreeMap::new();
    let Ok(text) = fs::read_to_string(opencode_config_file()) else {
        return out;
    };
    let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) else {
        return out;
    };
    let Some(servers) = json.get("mcp").and_then(|v| v.as_object()) else {
        return out;
    };
    for (name, v) in servers {
        if v.get("enabled").and_then(|e| e.as_bool()) == Some(false) {
            continue;
        }
        if let Some(url) = v.get("url").and_then(|u| u.as_str()) {
            out.insert(
                name.clone(),
                McpDef::Http {
                    url: url.to_string(),
                    headers: json_str_map(v.get("headers")),
                },
            );
            continue;
        }
        let Some(parts) = v.get("command").and_then(|c| c.as_array()) else {
            continue;
        };
        let mut it = parts.iter().filter_map(|x| x.as_str().map(str::to_string));
        let Some(command) = it.next() else { continue };
        let args: Vec<String> = it.collect();
        out.insert(
            name.clone(),
            McpDef::stdio(command, args, json_str_map(v.get("environment"))),
        );
    }
    out
}

/// Load opencode's config as JSON for surgical MCP edits. opencode also accepts
/// JSONC (comments / trailing commas), which serde can't parse — rather than risk
/// clobbering a commented config we refuse and tell the caller. A missing/empty
/// file yields a minimal object we can safely populate.
fn read_opencode_config_for_edit() -> Result<(PathBuf, serde_json::Value), String> {
    let path = opencode_config_file();
    let root = match fs::read_to_string(&path) {
        Ok(s) if !s.trim().is_empty() => serde_json::from_str(&s).map_err(|_| {
            "opencode.json couldn't be parsed as plain JSON (JSONC comments aren't supported yet) \
             — edit its `mcp` section manually, or remove the comments."
                .to_string()
        })?,
        _ => serde_json::json!({ "$schema": "https://opencode.ai/config.json" }),
    };
    Ok((path, root))
}

fn write_opencode_config(path: &Path, root: &serde_json::Value) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let s = serde_json::to_string_pretty(root).map_err(|e| e.to_string())?;
    fs::write(path, s).map_err(|e| e.to_string())
}

/// The `mcp.<name>` object opencode expects for this definition.
///
/// `type:"local"` folds command+args into one array with `environment`;
/// `type:"remote"` carries `url` + `headers`. A secret header uses opencode's own
/// `{env:VAR}` substitution, so the token never reaches `opencode.json`.
fn opencode_mcp_entry(name: &str, def: &McpDef) -> Result<serde_json::Value, String> {
    Ok(match def {
        McpDef::Stdio { command, args, env } => {
            let mut cmd = vec![command.clone()];
            cmd.extend(args.iter().cloned());
            serde_json::json!({
                "type": "local",
                "command": cmd,
                "enabled": true,
                "environment": env,
            })
        }
        McpDef::Http { url, headers } => {
            validate_http_url(url)?;
            let mut out = serde_json::Map::new();
            for (k, v) in headers {
                let value = match header_secret_of(name, k, v)? {
                    (prefix, None) => prefix,
                    (prefix, Some(_)) => format!("{prefix}{{env:{}}}", mcp_header_env_var(name, k)),
                };
                out.insert(k.clone(), serde_json::Value::String(value));
            }
            serde_json::json!({
                "type": "remote",
                "url": url,
                "enabled": true,
                "headers": serde_json::Value::Object(out),
            })
        }
    })
}

/// Add (or re-point) an MCP server in opencode's config, preserving every other
/// key. Idempotent: an existing entry with the same name is overwritten.
fn opencode_set_mcp(name: &str, def: &McpDef) -> Result<(), String> {
    let entry = opencode_mcp_entry(name, def)?;
    let (path, mut root) = read_opencode_config_for_edit()?;
    if !root.is_object() {
        root = serde_json::Value::Object(Default::default());
    }
    let obj = root.as_object_mut().unwrap();
    let mcp = obj
        .entry("mcp")
        .or_insert_with(|| serde_json::Value::Object(Default::default()));
    if !mcp.is_object() {
        *mcp = serde_json::Value::Object(Default::default());
    }
    mcp.as_object_mut().unwrap().insert(name.to_string(), entry);
    write_opencode_config(&path, &root)
}

/// The argv for `claude mcp add`.
///
/// Verified against Claude Code 2.1.221: `claude mcp add [--transport http]
/// <name> <commandOrUrl> [-s user] [--header "K: V"] [-e K=V] [-- cmd args…]`.
/// Claude has no env indirection for a user-scope header, so a secret header is
/// materialized here and lands in `~/.claude.json` in the clear.
fn claude_mcp_add_args(name: &str, def: &McpDef) -> Result<Vec<String>, String> {
    let mut args: Vec<String> = vec!["mcp".into(), "add".into()];
    match def {
        McpDef::Stdio { command, args: a, env } => {
            args.push(name.into());
            args.push("-s".into());
            args.push("user".into());
            for (k, v) in env {
                args.push("-e".into());
                args.push(format!("{k}={v}"));
            }
            // stdio is the default transport for a `--` command. The flag form
            // (not `add-json`) survives the Windows `.cmd` shim, which mangles a
            // JSON blob passed as one argv element.
            args.push("--".into());
            args.push(command.clone());
            args.extend(a.iter().cloned());
        }
        McpDef::Http { url, headers } => {
            validate_http_url(url)?;
            args.push("--transport".into());
            args.push("http".into());
            args.push(name.into());
            args.push(url.clone());
            args.push("-s".into());
            args.push("user".into());
            for (k, v) in headers {
                args.push("--header".into());
                args.push(format!("{k}: {}", resolve_header_value(name, k, v)?));
            }
        }
    }
    Ok(args)
}

/// The argv for `codex mcp add`.
///
/// Verified against codex-cli 0.144.1: `codex mcp add <name> (--url <URL> |
/// --env K=V … -- <command>…)`, plus `--bearer-token-env-var <ENV>` for a hosted
/// server. Codex REFUSES a literal token ("uses unsupported `bearer_token`; set
/// `bearer_token_env_var`"), and its CLI exposes no flag for arbitrary headers,
/// so auth is expressed as an env var NAME and anything else is reported rather
/// than dropped.
fn codex_mcp_add_args(name: &str, def: &McpDef) -> Result<Vec<String>, String> {
    let mut args: Vec<String> = vec!["mcp".into(), "add".into(), name.into()];
    match def {
        McpDef::Stdio { command, args: a, env } => {
            for (k, v) in env {
                args.push("--env".into());
                args.push(format!("{k}={v}"));
            }
            args.push("--".into());
            args.push(command.clone());
            args.extend(a.iter().cloned());
        }
        McpDef::Http { url, headers } => {
            validate_http_url(url)?;
            args.push("--url".into());
            args.push(url.clone());
            for (k, _) in headers {
                if !k.eq_ignore_ascii_case("authorization") {
                    return Err(format!(
                        "Codex has no config for the '{k}' header on a hosted MCP — it only \
                         carries an Authorization bearer token. Remove that header, or connect \
                         this server to Claude Code and opencode only."
                    ));
                }
            }
            if let Some((k, _)) = headers
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("authorization"))
            {
                args.push("--bearer-token-env-var".into());
                args.push(mcp_header_env_var(name, k));
            }
        }
    }
    Ok(args)
}

/// Remove a local MCP server from opencode's config (no-op if absent or the file
/// doesn't exist). opencode has no `mcp remove` CLI, so we edit the file.
fn opencode_remove_mcp(name: &str) -> Result<(), String> {
    let path = opencode_config_file();
    let Ok(text) = fs::read_to_string(&path) else {
        return Ok(()); // nothing to remove
    };
    if text.trim().is_empty() {
        return Ok(());
    }
    let mut root: serde_json::Value = serde_json::from_str(&text).map_err(|_| {
        "opencode.json couldn't be parsed as plain JSON (JSONC comments aren't supported yet) \
         — remove the `mcp` entry manually."
            .to_string()
    })?;
    let removed = root
        .get_mut("mcp")
        .and_then(|m| m.as_object_mut())
        .map(|mcp| mcp.remove(name).is_some())
        .unwrap_or(false);
    if removed {
        write_opencode_config(&path, &root)
    } else {
        Ok(()) // not present → nothing to write
    }
}

// ---------- Grok: ~/.grok/config.toml ----------
//
// Format (Grok Build docs, ~/.grok/docs/user-guide/07-mcp-servers.md):
//   [mcp_servers.<name>]  command = "...", args = [...], env = { K = "v" }
//   [mcp_servers.<name>]  url = "https://...", headers = { K = "v" }
// Header and env values may reference `${VAR}`. `disabled_mcp_servers = [..]`
// (top level) switches a server off without deleting it, and that list also
// applies to servers Grok imports from Claude Code (`~/.claude.json`), which it
// does by default (`[compat.claude] mcps`). Skills: `~/.grok/skills/<name>`,
// plus `~/.claude/skills` by default (`[compat.claude] skills`), with
// `[skills] disabled = [..]` to switch one off.

fn read_grok_doc() -> Result<toml_edit::DocumentMut, String> {
    // A missing file is an empty config; one that can't be read is an error, so
    // it is never replaced.
    let text = json_mcp::read_text(&grok_config_file())?;
    text.parse::<toml_edit::DocumentMut>()
        .map_err(|e| format!("~/.grok/config.toml couldn't be parsed ({e}); fix it and try again"))
}

fn write_grok_doc(doc: &toml_edit::DocumentMut) -> Result<(), String> {
    let path = grok_config_file();
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    fs::write(&path, doc.to_string()).map_err(|e| e.to_string())
}

/// Read-only view of Grok's config for listing.
fn read_grok_config() -> Option<toml::Value> {
    let text = fs::read_to_string(grok_config_file()).ok()?;
    toml::from_str::<toml::Value>(&text).ok()
}

fn toml_str_list(v: Option<&toml::Value>) -> Vec<String> {
    v.and_then(|a| a.as_array())
        .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
        .unwrap_or_default()
}

/// Grok's `[compat.claude] <cell>` (default true): whether it imports Claude
/// Code's MCP servers (`mcps`) or skills (`skills`).
fn grok_compat_claude(cfg: Option<&toml::Value>, cell: &str) -> bool {
    cfg.and_then(|c| c.get("compat"))
        .and_then(|c| c.get("claude"))
        .and_then(|c| c.get(cell))
        .and_then(|v| v.as_bool())
        .unwrap_or(true)
}

/// Grok's own `[mcp_servers]` (enabled ones only).
fn read_grok_mcps() -> BTreeMap<String, McpDef> {
    let mut out = BTreeMap::new();
    let Some(cfg) = read_grok_config() else {
        return out;
    };
    let disabled = toml_str_list(cfg.get("disabled_mcp_servers"));
    let Some(servers) = cfg.get("mcp_servers").and_then(|v| v.as_table()) else {
        return out;
    };
    for (name, v) in servers {
        if v.get("enabled").and_then(|e| e.as_bool()) == Some(false) || disabled.contains(name) {
            continue;
        }
        if let Some(url) = v.get("url").and_then(|u| u.as_str()) {
            out.insert(
                name.clone(),
                McpDef::Http {
                    url: url.to_string(),
                    headers: toml_str_map(v.get("headers")),
                },
            );
            continue;
        }
        let Some(command) = v.get("command").and_then(|c| c.as_str()) else {
            continue;
        };
        out.insert(
            name.clone(),
            McpDef::stdio(
                command.to_string(),
                toml_str_list(v.get("args")),
                toml_str_map(v.get("env")),
            ),
        );
    }
    out
}

/// The MCP servers a Grok session actually loads: its own, plus Claude Code's
/// when the Claude compat import is on, minus `disabled_mcp_servers`.
fn grok_effective_mcp_names(claude: &BTreeMap<String, McpDef>) -> std::collections::BTreeSet<String> {
    let cfg = read_grok_config();
    let disabled = toml_str_list(cfg.as_ref().and_then(|c| c.get("disabled_mcp_servers")));
    let mut names: std::collections::BTreeSet<String> = read_grok_mcps().into_keys().collect();
    if grok_compat_claude(cfg.as_ref(), "mcps") {
        names.extend(claude.keys().filter(|n| !disabled.contains(n)).cloned());
    }
    names
}

fn toml_inline_map(m: &BTreeMap<String, String>) -> toml_edit::InlineTable {
    let mut t = toml_edit::InlineTable::new();
    for (k, v) in m {
        t.insert(k, v.as_str().into());
    }
    t
}

/// Remove `name` from a top-level string array (no-op when absent).
fn toml_array_remove(table: &mut toml_edit::Table, key: &str, name: &str) {
    if let Some(arr) = table.get_mut(key).and_then(|i| i.as_array_mut()) {
        arr.retain(|v| v.as_str() != Some(name));
    }
}

/// Add `name` to a string array, creating it when missing.
fn toml_array_add(table: &mut toml_edit::Table, key: &str, name: &str) {
    if table.get(key).and_then(|i| i.as_array()).is_none() {
        table.insert(key, toml_edit::value(toml_edit::Array::new()));
    }
    if let Some(arr) = table.get_mut(key).and_then(|i| i.as_array_mut()) {
        if !arr.iter().any(|v| v.as_str() == Some(name)) {
            arr.push(name);
        }
    }
}

/// The `[mcp_servers.<name>]` table Grok expects. A secret header becomes a
/// `${VAR}` reference, which Grok expands from its environment, so the token
/// never lands in config.toml.
fn grok_mcp_table(name: &str, def: &McpDef) -> Result<toml_edit::Table, String> {
    let mut t = toml_edit::Table::new();
    match def {
        McpDef::Stdio { command, args, env } => {
            t.insert("command", toml_edit::value(command.as_str()));
            let mut a = toml_edit::Array::new();
            for x in args {
                a.push(x.as_str());
            }
            t.insert("args", toml_edit::value(a));
            if !env.is_empty() {
                t.insert("env", toml_edit::value(toml_inline_map(env)));
            }
        }
        McpDef::Http { url, headers } => {
            validate_http_url(url)?;
            t.insert("url", toml_edit::value(url.as_str()));
            let mut h = BTreeMap::new();
            for (k, v) in headers {
                let value = match header_secret_of(name, k, v)? {
                    (prefix, None) => prefix,
                    (prefix, Some(_)) => format!("{prefix}${{{}}}", mcp_header_env_var(name, k)),
                };
                h.insert(k.clone(), value);
            }
            if !h.is_empty() {
                t.insert("headers", toml_edit::value(toml_inline_map(&h)));
            }
        }
    }
    Ok(t)
}

/// Add (or re-point) a server in Grok's user config, keeping every other key and
/// comment. Also takes it off `disabled_mcp_servers`. Idempotent.
fn grok_set_mcp(name: &str, def: &McpDef) -> Result<(), String> {
    let entry = grok_mcp_table(name, def)?;
    let mut doc = read_grok_doc()?;
    let root = doc.as_table_mut();
    if root.get("mcp_servers").and_then(|i| i.as_table()).is_none() {
        let mut t = toml_edit::Table::new();
        t.set_implicit(true);
        root.insert("mcp_servers", toml_edit::Item::Table(t));
    }
    if let Some(servers) = root.get_mut("mcp_servers").and_then(|i| i.as_table_mut()) {
        servers.insert(name, toml_edit::Item::Table(entry));
    }
    toml_array_remove(root, "disabled_mcp_servers", name);
    write_grok_doc(&doc)
}

/// Remove a server from Grok. When Grok would still import it from Claude Code
/// (`~/.claude.json`), also list it in `disabled_mcp_servers` so the toggle
/// really turns it off for Grok. Never creates config.toml just to remove.
fn grok_remove_mcp(name: &str) -> Result<(), String> {
    let still_imported = read_claude_mcps().contains_key(name)
        && grok_compat_claude(read_grok_config().as_ref(), "mcps");
    if !grok_config_file().is_file() && !still_imported {
        return Ok(());
    }
    let mut doc = read_grok_doc()?;
    let root = doc.as_table_mut();
    let mut changed = false;
    if let Some(servers) = root.get_mut("mcp_servers").and_then(|i| i.as_table_mut()) {
        changed |= servers.remove(name).is_some();
    }
    if still_imported {
        toml_array_add(root, "disabled_mcp_servers", name);
        changed = true;
    }
    if changed {
        write_grok_doc(&doc)
    } else {
        Ok(())
    }
}

/// Grok's `[skills] disabled` list.
fn grok_disabled_skills(cfg: Option<&toml::Value>) -> Vec<String> {
    toml_str_list(cfg.and_then(|c| c.get("skills")).and_then(|s| s.get("disabled")))
}

/// Take a skill off Grok's `[skills] disabled` list (on connect). No-op, and no
/// write, when it is not listed.
fn grok_enable_skill(name: &str) -> Result<(), String> {
    if !grok_disabled_skills(read_grok_config().as_ref()).iter().any(|n| n == name) {
        return Ok(());
    }
    let mut doc = read_grok_doc()?;
    if let Some(skills) = doc.get_mut("skills").and_then(|i| i.as_table_mut()) {
        toml_array_remove(skills, "disabled", name);
    }
    write_grok_doc(&doc)
}

/// After unlinking a skill from Grok: if Grok still picks it up from
/// `~/.claude/skills`, switch it off with `[skills] disabled`.
fn grok_disable_skill_if_imported(name: &str) -> Result<(), String> {
    let cfg = read_grok_config();
    let imported = grok_compat_claude(cfg.as_ref(), "skills")
        && Agent::Claude.skills_dir().join(name).join("SKILL.md").is_file();
    if !imported || grok_disabled_skills(cfg.as_ref()).iter().any(|n| n == name) {
        return Ok(());
    }
    let mut doc = read_grok_doc()?;
    let root = doc.as_table_mut();
    if root.get("skills").and_then(|i| i.as_table()).is_none() {
        root.insert("skills", toml_edit::Item::Table(toml_edit::Table::new()));
    }
    if let Some(skills) = root.get_mut("skills").and_then(|i| i.as_table_mut()) {
        toml_array_add(skills, "disabled", name);
    }
    write_grok_doc(&doc)
}

/// Whether a Grok session loads skill `name`: linked into `~/.grok/skills`, or
/// imported from `~/.claude/skills`, and not on `[skills] disabled`.
fn grok_skill_active(name: &str, cfg: Option<&toml::Value>) -> bool {
    if grok_disabled_skills(cfg).iter().any(|n| n == name) {
        return false;
    }
    Agent::Grok.skills_dir().join(name).join("SKILL.md").is_file()
        || (grok_compat_claude(cfg, "skills")
            && Agent::Claude.skills_dir().join(name).join("SKILL.md").is_file())
}

// ---------- Gemini CLI: ~/.gemini/settings.json ----------
//
// Format (geminicli.com/docs/tools/mcp-server): a top-level `mcpServers` object;
// each entry is `{command, args, env, cwd}` (stdio), `{httpUrl, headers}`
// (streamable HTTP) or `{url, headers}` (SSE). String values expand `$VAR` /
// `${VAR}`. User skills: `~/.gemini/skills/<name>/SKILL.md`
// (geminicli.com/docs/cli/skills).

/// Gemini's MCP servers from settings.json. Both `httpUrl` and `url` read as
/// hosted servers.
fn read_gemini_mcps() -> BTreeMap<String, McpDef> {
    let mut out = BTreeMap::new();
    let Ok(text) = fs::read_to_string(gemini_settings_file()) else {
        return out;
    };
    let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) else {
        return out;
    };
    let Some(servers) = json.get("mcpServers").and_then(|v| v.as_object()) else {
        return out;
    };
    for (name, v) in servers {
        let url = v
            .get("httpUrl")
            .or_else(|| v.get("url"))
            .and_then(|u| u.as_str());
        if let Some(url) = url {
            out.insert(
                name.clone(),
                McpDef::Http {
                    url: url.to_string(),
                    headers: json_str_map(v.get("headers")),
                },
            );
            continue;
        }
        let Some(command) = v.get("command").and_then(|c| c.as_str()) else {
            continue;
        };
        let args = v
            .get("args")
            .and_then(|a| a.as_array())
            .map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_string)).collect())
            .unwrap_or_default();
        out.insert(
            name.clone(),
            McpDef::stdio(command.to_string(), args, json_str_map(v.get("env"))),
        );
    }
    out
}

/// The `mcpServers.<name>` object Gemini expects. Hosted servers use `httpUrl`
/// (streamable HTTP, what Even's other agents speak); a secret header becomes a
/// `${VAR}` reference Gemini expands, so the token never reaches settings.json.
fn gemini_mcp_entry(name: &str, def: &McpDef) -> Result<serde_json::Value, String> {
    Ok(match def {
        McpDef::Stdio { command, args, env } => {
            let mut o = serde_json::json!({ "command": command, "args": args });
            if !env.is_empty() {
                o["env"] = serde_json::json!(env);
            }
            o
        }
        McpDef::Http { url, headers } => {
            validate_http_url(url)?;
            let mut h = serde_json::Map::new();
            for (k, v) in headers {
                let value = match header_secret_of(name, k, v)? {
                    (prefix, None) => prefix,
                    (prefix, Some(_)) => format!("{prefix}${{{}}}", mcp_header_env_var(name, k)),
                };
                h.insert(k.clone(), serde_json::Value::String(value));
            }
            let mut o = serde_json::json!({ "httpUrl": url });
            if !h.is_empty() {
                o["headers"] = serde_json::Value::Object(h);
            }
            o
        }
    })
}

/// settings.json for a surgical edit. Gemini tolerates comments in it; serde
/// does not, so a commented file is refused rather than rewritten without them.
fn read_gemini_settings_for_edit() -> Result<serde_json::Value, String> {
    let text = json_mcp::read_text(&gemini_settings_file())?;
    if text.trim().is_empty() {
        return Ok(serde_json::json!({}));
    }
    serde_json::from_str(&text).map_err(|_| {
        "~/.gemini/settings.json couldn't be parsed as plain JSON (comments aren't supported \
         yet). Edit its `mcpServers` section manually, or remove the comments."
            .to_string()
    })
}

fn write_gemini_settings(root: &serde_json::Value) -> Result<(), String> {
    let path = gemini_settings_file();
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let s = serde_json::to_string_pretty(root).map_err(|e| e.to_string())?;
    fs::write(path, s).map_err(|e| e.to_string())
}

/// Add (or re-point) a server in Gemini's user settings, keeping every other key.
fn gemini_set_mcp(name: &str, def: &McpDef) -> Result<(), String> {
    let entry = gemini_mcp_entry(name, def)?;
    let mut root = read_gemini_settings_for_edit()?;
    if !root.is_object() {
        root = serde_json::json!({});
    }
    let obj = root.as_object_mut().unwrap();
    let servers = obj
        .entry("mcpServers")
        .or_insert_with(|| serde_json::Value::Object(Default::default()));
    if !servers.is_object() {
        *servers = serde_json::Value::Object(Default::default());
    }
    servers.as_object_mut().unwrap().insert(name.to_string(), entry);
    write_gemini_settings(&root)
}

/// Remove a server from Gemini's settings (no-op, and no write, when absent).
fn gemini_remove_mcp(name: &str) -> Result<(), String> {
    let Ok(text) = fs::read_to_string(gemini_settings_file()) else {
        return Ok(());
    };
    if text.trim().is_empty() {
        return Ok(());
    }
    let mut root = read_gemini_settings_for_edit()?;
    let removed = root
        .get_mut("mcpServers")
        .and_then(|m| m.as_object_mut())
        .map(|m| m.remove(name).is_some())
        .unwrap_or(false);
    if removed {
        write_gemini_settings(&root)
    } else {
        Ok(())
    }
}

/// Every agent's configured MCP servers, read once (for listing).
fn read_agent_mcps(a: Agent) -> BTreeMap<String, McpDef> {
    match a {
        Agent::Claude => read_claude_mcps(),
        Agent::Codex => read_codex_mcps(),
        Agent::Opencode => read_opencode_mcps(),
        Agent::Grok => read_grok_mcps(),
        Agent::Gemini => read_gemini_mcps(),
        _ => json_mcp::read(a),
    }
}

/// The definition to install for `name`: even's own, else the registry, else
/// whatever an agent already has configured (lets you mirror one agent's MCP to
/// another).
fn mcp_def(name: &str) -> Option<McpDef> {
    if name == EVEN_NAME {
        return Some(even_mcp_def());
    }
    if name == CONNECT_NAME {
        return Some(even_connect_mcp_def());
    }
    if name == MEMORY_NAME {
        return Some(even_memory_mcp_def());
    }
    if name == TERMEM_NAME {
        return Some(shared_memory::mcp_def());
    }
    if let Some(m) = read_registry().mcps.into_iter().find(|m| m.name == name) {
        return Some(m.def);
    }
    AGENTS
        .into_iter()
        .find_map(|a| read_agent_mcps(a).remove(name))
}

// ---------- public types ----------

/// An agent as the UI sees it: the registry entry plus whether it is installed.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentInfo {
    id: String,
    label: String,
    present: bool,
    short_label: String,
    chip: String,
    install_hint: String,
    docs_url: String,
    capabilities: AgentCaps,
}

#[derive(Serialize)]
pub struct McpEntry {
    name: String,
    /// "stdio" | "http" — which of the two field groups below is meaningful.
    transport: String,
    // stdio
    command: String,
    args: Vec<String>,
    env: BTreeMap<String, String>,
    // http. Header VALUES here are literals or `even-secret://…` refs, never a
    // token: this struct crosses the IPC boundary to the UI.
    url: String,
    headers: BTreeMap<String, String>,
    /// For each secret header, the env var the agents that use indirection read
    /// it from, so the UI can tell the user exactly what to export.
    header_env: BTreeMap<String, String>,
    source: String, // "even" | "user"
    builtin: bool,
    connected: BTreeMap<String, bool>,
}

#[derive(Serialize)]
pub struct SkillEntry {
    name: String,
    source_dir: String,
    description: String,
    doc: String, // SKILL.md path (for the editor)
    source: String, // "even" | "user" | "external"
    builtin: bool,
    connected: BTreeMap<String, bool>,
}

// ---------- commands: agents ----------

#[tauri::command(async)]
pub fn agents_detect() -> Vec<AgentInfo> {
    AGENTS
        .iter()
        .map(|a| {
            let spec = a.spec().cloned();
            AgentInfo {
                id: a.key().to_string(),
                label: a.label(),
                present: a.present(),
                short_label: spec.as_ref().map_or_else(|| a.label(), |s| s.short_label.clone()),
                chip: spec.as_ref().map_or_else(String::new, |s| s.chip.clone()),
                install_hint: spec.as_ref().map_or_else(String::new, |s| s.install_hint.clone()),
                docs_url: spec.as_ref().map_or_else(String::new, |s| s.docs_url.clone()),
                capabilities: spec.map(|s| s.capabilities).unwrap_or_default(),
            }
        })
        .collect()
}

/// The ids of agents detected on this machine (CLI on PATH or a config dir).
/// Used by the control bridge to default "install on every agent" when a caller
/// (an agent authoring a skill/MCP) doesn't name specific ones.
pub fn present_agent_ids() -> Vec<String> {
    AGENTS
        .iter()
        .filter(|a| a.present())
        .map(|a| a.key().to_string())
        .collect()
}

// ---------- commands: MCPs ----------

/// `mcp_list` with every stdio `env` VALUE masked, for callers that are not the
/// trusted local UI.
///
/// `McpEntry.env` carries the raw environment of every registered stdio MCP
/// server, read straight out of the agents' own config files, which is exactly
/// where personal access tokens live. The HTTP half of this struct was written
/// with that in mind (see the note on `headers`: values there are literals or
/// `even-secret://` refs, never a token). The stdio half never got the same
/// treatment, so `even_mcp_list` handed every agent every token in plaintext.
///
/// That matters more than a normal disclosure because those tokens are for
/// OTHER services: an agent scoped to one connector could read a GitHub PAT and
/// then act as the user over plain HTTP, outside Even's MCP boundary, outside
/// every grant check, and outside the audit ledger.
///
/// Masked on the way OUT, not in state, the same way `redactMessages` works for
/// remote chat surfaces: the local UI keeps full fidelity, and every
/// agent-facing consumer gets the mask. Keys are preserved because callers
/// legitimately need to know WHICH variables are set (to avoid duplicate
/// registrations and to wire servers); the values are never needed for that.
pub(crate) fn mcp_list_redacted() -> Vec<McpEntry> {
    let mut mcps = mcp_list();
    for m in &mut mcps {
        for v in m.env.values_mut() {
            // Empty stays empty (set-but-blank is worth seeing), and an
            // `even-secret://` ref is a pointer rather than a secret, so it
            // survives: masking it would destroy the one value that tells the
            // caller indirection is already set up correctly.
            if v.is_empty() || v.starts_with("even-secret://") {
                continue;
            }
            *v = "[redacted]".to_string();
        }
    }
    mcps
}

#[tauri::command(async)]
pub fn mcp_list() -> Vec<McpEntry> {
    // Every agent's servers, read once. Grok's "connected" is what a Grok
    // session really loads, which includes Claude Code's servers it imports.
    let per_agent: Vec<(Agent, std::collections::BTreeSet<String>)> = {
        let claude = read_claude_mcps();
        AGENTS
            .into_iter()
            .map(|a| {
                let names = match a {
                    _ if !a.present() => Default::default(),
                    Agent::Claude => claude.keys().cloned().collect(),
                    Agent::Grok => grok_effective_mcp_names(&claude),
                    _ => read_agent_mcps(a).into_keys().collect(),
                };
                (a, names)
            })
            .collect()
    };
    let registry = read_registry();

    // Collect the union of names from every source.
    let mut names: Vec<String> = Vec::new();
    let push = |n: &str, names: &mut Vec<String>| {
        if !names.iter().any(|x| x == n) {
            names.push(n.to_string());
        }
    };
    push(EVEN_NAME, &mut names);
    push(CONNECT_NAME, &mut names);
    push(MEMORY_NAME, &mut names);
    push(TERMEM_NAME, &mut names);
    for (_, set) in &per_agent {
        for n in set {
            push(n, &mut names);
        }
    }
    for m in &registry.mcps {
        push(&m.name, &mut names);
    }

    names
        .into_iter()
        .map(|name| {
            let def = mcp_def(&name).unwrap_or_default();
            let connected = per_agent
                .iter()
                .map(|(a, set)| (a.key().to_string(), set.contains(&name)))
                .collect();
            let builtin = is_builtin(&name);
            let headers = def.headers();
            let header_env = headers
                .iter()
                .filter(|(_, v)| split_header_secret(v).1.is_some())
                .map(|(k, _)| (k.clone(), mcp_header_env_var(&name, k)))
                .collect();
            McpEntry {
                transport: def.transport().to_string(),
                command: def.command().to_string(),
                args: def.args(),
                env: def.env(),
                url: def.url().to_string(),
                headers,
                header_env,
                source: if builtin { "even" } else { "user" }.to_string(),
                builtin,
                connected,
                name,
            }
        })
        .collect()
}

// The mcp_* commands shell out to the agents' CLIs (`claude mcp add`, …),
// which can take tens of seconds behind a slow shell profile or npx — async +
// off_main keeps that off the main thread. Internal callers (bridge, first-run
// bootstrap) use the *_blocking forms directly: they already run off-main.
#[tauri::command]
pub async fn mcp_connect(name: String, agent: String) -> Result<(), String> {
    crate::offmain::run(move || mcp_connect_blocking(name, agent)).await?
}

pub(crate) fn mcp_connect_blocking(name: String, agent: String) -> Result<(), String> {
    // Serialize agent-CLI config mutations across threads (see mcp_gate). Without
    // it, concurrent connects from many starting sessions interleave `read` +
    // `write` of the CLI's own config and corrupt/lose entries.
    let _gate = mcp_gate();
    let agent = Agent::from_key(&agent).ok_or("unknown agent")?;
    // Never write into the config of an agent that isn't installed here.
    if !agent.present() {
        return Err(format!("{} isn't installed on this machine", agent.label()));
    }
    let def = mcp_def(&name).ok_or_else(|| format!("no definition for MCP '{name}'"))?;
    // even's MCP needs its script on disk first.
    if name == EVEN_NAME {
        ensure_even_browser_files()?;
    }
    if name == CONNECT_NAME {
        ensure_even_connect_files()?;
    }
    if name == MEMORY_NAME {
        ensure_even_memory_files()?;
    }
    // `claude/codex mcp add` error if the name already exists, so clear any prior
    // entry first. This makes connect idempotent and lets us re-point a server
    // (e.g. migrate even-browser from a repo path to ~/.even).
    let _ = match agent {
        Agent::Claude => run_cli(
            "claude",
            &[
                "mcp".into(),
                "remove".into(),
                name.clone(),
                "-s".into(),
                "user".into(),
            ],
        ),
        Agent::Codex => run_cli("codex", &["mcp".into(), "remove".into(), name.clone()]),
        Agent::Opencode => opencode_remove_mcp(&name),
        // The rest are edited in place and the set is an upsert, so there is
        // nothing to clear first.
        _ => Ok(()),
    };
    match agent {
        Agent::Claude => run_cli("claude", &claude_mcp_add_args(&name, &def)?),
        Agent::Codex => run_cli("codex", &codex_mcp_add_args(&name, &def)?),
        Agent::Opencode => opencode_set_mcp(&name, &def),
        Agent::Grok => grok_set_mcp(&name, &def),
        Agent::Gemini => gemini_set_mcp(&name, &def),
        _ => json_mcp::set(agent, &name, &def),
    }
}

#[tauri::command]
pub async fn mcp_disconnect(name: String, agent: String) -> Result<(), String> {
    crate::offmain::run(move || mcp_disconnect_blocking(name, agent)).await?
}

pub(crate) fn mcp_disconnect_blocking(name: String, agent: String) -> Result<(), String> {
    // Same gate as connect: both mutate the agents' shared config files.
    let _gate = mcp_gate();
    let agent = Agent::from_key(&agent).ok_or("unknown agent")?;
    // An agent that isn't installed has nothing to disconnect, and its config
    // must not be created just to record a removal.
    if !agent.present() {
        return Ok(());
    }
    match agent {
        Agent::Claude => run_cli(
            "claude",
            &[
                "mcp".into(),
                "remove".into(),
                name,
                "-s".into(),
                "user".into(),
            ],
        ),
        Agent::Codex => run_cli("codex", &["mcp".into(), "remove".into(), name]),
        Agent::Opencode => opencode_remove_mcp(&name),
        Agent::Grok => grok_remove_mcp(&name),
        Agent::Gemini => gemini_remove_mcp(&name),
        _ => json_mcp::remove(agent, &name),
    }
}

/// Persist a user MCP to the registry, then connect it to the chosen agents.
#[tauri::command]
pub async fn mcp_add(
    name: String,
    command: String,
    args: Vec<String>,
    env: BTreeMap<String, String>,
    agents: Vec<String>,
) -> Result<(), String> {
    crate::offmain::run(move || mcp_add_blocking(name, command, args, env, agents)).await?
}

pub(crate) fn mcp_add_blocking(
    name: String,
    command: String,
    args: Vec<String>,
    env: BTreeMap<String, String>,
    agents: Vec<String>,
) -> Result<(), String> {
    if command.trim().is_empty() {
        return Err("name and command are required".into());
    }
    mcp_register(
        name,
        McpDef::stdio(command.trim().to_string(), args, env),
        agents,
    )
}

/// Persist a hosted (HTTP) MCP, then connect it to the chosen agents.
///
/// `headers` values arrive as the user typed them. Any value marked secret (its
/// key is listed in `secret_headers`) is moved into the OS keychain here and the
/// registry keeps only the ref, so `~/.even/registry.json` never holds a token.
#[tauri::command]
pub async fn mcp_add_http(
    name: String,
    url: String,
    headers: BTreeMap<String, String>,
    secret_headers: Vec<String>,
    agents: Vec<String>,
) -> Result<(), String> {
    crate::offmain::run(move || mcp_add_http_blocking(name, url, headers, secret_headers, agents))
        .await?
}

pub(crate) fn mcp_add_http_blocking(
    name: String,
    url: String,
    headers: BTreeMap<String, String>,
    secret_headers: Vec<String>,
    agents: Vec<String>,
) -> Result<(), String> {
    let name = name.trim().to_string();
    let url = url.trim().to_string();
    if url.is_empty() {
        return Err("name and URL are required".into());
    }
    validate_http_url(&url)?;
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let mut stored = BTreeMap::new();
    for (k, v) in headers {
        let k = k.trim().to_string();
        if k.is_empty() {
            continue;
        }
        if !secret_headers.iter().any(|s| s == &k) {
            stored.insert(k, v);
            continue;
        }
        // Keep the non-secret auth scheme word ("Bearer ") in the registry as a
        // readable template and put only the credential in the keychain. Codex
        // needs the bare token, so this split is what lets one stored secret
        // serve all three agents.
        let (prefix, credential) = split_auth_scheme(&v);
        let sref = mcp_header_secret_ref(&name, &k);
        crate::even_agents::secrets::even_secret_set_ref(sref.clone(), credential, now)?;
        stored.insert(k, format!("{prefix}{sref}"));
    }
    mcp_register(name, McpDef::Http { url, headers: stored }, agents)
}

/// Split a leading auth scheme off a header value: `"Bearer sk-1"` →
/// `("Bearer ", "sk-1")`. Anything else keeps an empty prefix.
fn split_auth_scheme(value: &str) -> (String, String) {
    let v = value.trim_start();
    for scheme in ["Bearer ", "Basic ", "Token ", "token "] {
        if v.len() >= scheme.len() && v[..scheme.len()].eq_ignore_ascii_case(scheme) {
            return (
                v[..scheme.len()].to_string(),
                v[scheme.len()..].trim().to_string(),
            );
        }
    }
    (String::new(), v.to_string())
}

/// Shared tail of both add paths: validate the name, replace any registry entry,
/// then connect to each requested agent.
fn mcp_register(name: String, def: McpDef, agents: Vec<String>) -> Result<(), String> {
    let name = name.trim().to_string();
    if name.is_empty() {
        return Err("name and command are required".into());
    }
    if is_builtin(&name) {
        return Err("that name is reserved".into());
    }
    // Registry RMW is atomic + serialized (update_registry). The connect loop
    // runs after it and takes mcp_gate itself, so the two gates are never held
    // together (no self-deadlock).
    update_registry(|reg| {
        reg.mcps.retain(|m| m.name != name);
        reg.mcps.push(RegMcp {
            name: name.clone(),
            def,
            ..Default::default()
        });
        Ok(())
    })?;
    // One agent that can't take this server (say, no way to carry a secret
    // header) must not keep it from the agents after it. Report every refusal.
    let failed: Vec<String> = agents
        .into_iter()
        .filter_map(|a| mcp_connect_blocking(name.clone(), a).err())
        .collect();
    if failed.is_empty() {
        Ok(())
    } else {
        Err(failed.join("\n"))
    }
}

#[tauri::command]
pub async fn mcp_remove(name: String) -> Result<(), String> {
    crate::offmain::run(move || mcp_remove_blocking(name)).await?
}

pub(crate) fn mcp_remove_blocking(name: String) -> Result<(), String> {
    if is_builtin(&name) {
        return Err("built-in MCPs cannot be removed — disconnect them instead".into());
    }
    // Best-effort disconnect from every agent, then drop from the registry.
    for a in AGENTS {
        let _ = mcp_disconnect_blocking(name.clone(), a.key().to_string());
    }
    update_registry(|reg| {
        reg.mcps.retain(|m| m.name != name);
        Ok(())
    })
}

// ---------- skills: filesystem helpers ----------

#[cfg(unix)]
fn make_symlink(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(src, dst)
}
#[cfg(windows)]
fn make_symlink(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::os::windows::fs::symlink_dir(src, dst)
}

fn copy_dir(src: &Path, dst: &Path) -> std::io::Result<()> {
    fs::create_dir_all(dst)?;
    for entry in fs::read_dir(src)? {
        let entry = entry?;
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if from.is_dir() {
            copy_dir(&from, &to)?;
        } else {
            fs::copy(&from, &to)?;
        }
    }
    Ok(())
}

/// Remove a skill entry under an agent dir, whether it's a symlink or a real dir.
fn remove_entry(p: &Path) -> std::io::Result<()> {
    let md = match fs::symlink_metadata(p) {
        Ok(m) => m,
        Err(_) => return Ok(()), // already gone
    };
    if md.file_type().is_symlink() {
        // A directory symlink on Windows must be removed with remove_dir.
        #[cfg(windows)]
        {
            return fs::remove_dir(p);
        }
        #[cfg(unix)]
        {
            return fs::remove_file(p);
        }
    }
    if md.is_dir() {
        fs::remove_dir_all(p)
    } else {
        fs::remove_file(p)
    }
}

fn link_skill(source: &Path, agent: Agent, name: &str) -> Result<(), String> {
    if !agent.present() {
        return Err(format!("{} isn't installed on this machine", agent.label()));
    }
    if agent == Agent::Grok {
        grok_enable_skill(name)?;
    }
    let dir = agent.skills_dir();
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let dst = dir.join(name);
    let _ = remove_entry(&dst);
    if make_symlink(source, &dst).is_err() {
        // Windows without Developer Mode, or a cross-device link: copy instead.
        copy_dir(source, &dst).map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn parse_description(skill_md: &Path) -> String {
    let Ok(text) = fs::read_to_string(skill_md) else {
        return String::new();
    };
    let mut in_fm = false;
    for line in text.lines() {
        if line.trim() == "---" {
            if in_fm {
                break;
            }
            in_fm = true;
            continue;
        }
        if in_fm {
            if let Some(rest) = line.strip_prefix("description:") {
                let v = rest.trim();
                if v.is_empty() || v == ">" || v == "|" {
                    return String::new();
                }
                return v.trim_matches('"').to_string();
            }
        }
    }
    String::new()
}

/// Where a skill's canonical source lives (the dir that holds its SKILL.md).
fn skill_source(name: &str) -> Option<PathBuf> {
    if name == EVEN_NAME {
        return Some(even_browser_dir());
    }
    if name == CONNECT_NAME {
        return Some(even_connect_dir());
    }
    if name == MEMORY_NAME {
        return Some(even_memory_dir());
    }
    if name == TERMEM_NAME {
        return Some(termem_skill_dir());
    }
    let created = even_skills_dir().join(name);
    if created.join("SKILL.md").is_file() {
        return Some(created);
    }
    if let Some(s) = read_registry().skills.into_iter().find(|s| s.name == name) {
        return Some(PathBuf::from(s.source_dir));
    }
    // Fall back to whatever an agent currently points at.
    for a in AGENTS {
        let p = a.skills_dir().join(name);
        if p.join("SKILL.md").is_file() {
            return Some(fs::canonicalize(&p).unwrap_or(p));
        }
    }
    None
}

// ---------- commands: skills ----------

#[tauri::command(async)]
pub fn skills_list() -> Vec<SkillEntry> {
    // name -> (source_dir, connected-per-agent)
    let mut found: BTreeMap<String, (PathBuf, BTreeMap<String, bool>)> = BTreeMap::new();

    for a in AGENTS {
        let dir = a.skills_dir();
        let Ok(rd) = fs::read_dir(&dir) else { continue };
        for entry in rd.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with('.') {
                continue;
            }
            let path = entry.path();
            if !path.join("SKILL.md").is_file() {
                continue;
            }
            let source = fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            let e = found
                .entry(name)
                .or_insert_with(|| (source.clone(), BTreeMap::new()));
            e.1.insert(a.key().to_string(), true);
        }
    }

    // Registry skills (created/imported) that may be disconnected from all agents.
    for s in read_registry().skills {
        found
            .entry(s.name)
            .or_insert_with(|| (PathBuf::from(s.source_dir), BTreeMap::new()));
    }
    // even-browser is always present (built-in), even if disconnected everywhere.
    found
        .entry(EVEN_NAME.to_string())
        .or_insert_with(|| (even_browser_dir(), BTreeMap::new()));
    // termem is built-in too; show it once its skill has been materialized.
    if termem_skill_dir().join("SKILL.md").is_file() {
        found
            .entry(TERMEM_NAME.to_string())
            .or_insert_with(|| (termem_skill_dir(), BTreeMap::new()));
    }

    let even_root = even_dir();
    let grok_cfg = read_grok_config();
    let grok_present = Agent::Grok.present();
    let importers: Vec<(Agent, bool)> = AGENTS
        .into_iter()
        .filter(|a| !a.also_loads_skills_of().is_empty())
        .map(|a| (a, a.present()))
        .collect();
    found
        .into_iter()
        .map(|(name, (source, mut connected))| {
            for a in AGENTS {
                connected.entry(a.key().to_string()).or_insert(false);
            }
            // Grok also loads ~/.claude/skills and honours `[skills] disabled`,
            // so its toggle reflects what a Grok session really sees.
            connected.insert(
                "grok".to_string(),
                grok_present && grok_skill_active(&name, grok_cfg.as_ref()),
            );
            for (a, present) in &importers {
                if *present && a.skill_imported_from(&name).is_some() {
                    connected.insert(a.key().to_string(), true);
                }
            }
            let builtin = is_builtin(&name);
            let under_even = source.starts_with(&even_root);
            let source_kind = if builtin {
                "even"
            } else if under_even {
                "user"
            } else {
                "external"
            };
            let doc = source.join("SKILL.md");
            SkillEntry {
                description: parse_description(&doc),
                doc: doc.to_string_lossy().into_owned(),
                source_dir: source.to_string_lossy().into_owned(),
                source: source_kind.to_string(),
                builtin,
                connected,
                name,
            }
        })
        .collect()
}

#[tauri::command]
pub fn skill_connect(name: String, agent: String) -> Result<(), String> {
    let agent = Agent::from_key(&agent).ok_or("unknown agent")?;
    if name == EVEN_NAME {
        ensure_even_browser_files()?;
    }
    if name == MEMORY_NAME {
        ensure_even_memory_files()?;
    }
    if name == TERMEM_NAME {
        ensure_termem_skill()?;
    }
    let source = skill_source(&name).ok_or_else(|| format!("no source for skill '{name}'"))?;
    if !source.join("SKILL.md").is_file() {
        return Err(format!("{} has no SKILL.md", source.display()));
    }
    link_skill(&source, agent, &name)
}

#[tauri::command]
pub fn skill_disconnect(name: String, agent: String) -> Result<(), String> {
    let agent = Agent::from_key(&agent).ok_or("unknown agent")?;
    unlink_skill(agent, &name)
}

/// Take a skill away from one agent. A no-op for an agent that isn't installed.
fn unlink_skill(agent: Agent, name: &str) -> Result<(), String> {
    if !agent.present() {
        return Ok(());
    }
    remove_entry(&agent.skills_dir().join(name)).map_err(|e| e.to_string())?;
    if agent == Agent::Grok {
        grok_disable_skill_if_imported(name)?;
    }
    if let Some(from) = agent.skill_imported_from(name) {
        return Err(format!(
            "{} also loads {}'s skills. Disconnect '{name}' from {} to turn it off here too.",
            agent.label(),
            from.label(),
            from.label()
        ));
    }
    Ok(())
}

/// Create a new, empty skill under `~/.even/skills/<name>` and connect it.
/// Returns the SKILL.md path so the UI can open it for editing.
#[tauri::command]
pub fn skill_create(name: String, agents: Vec<String>) -> Result<String, String> {
    let name = name.trim().to_string();
    if name.is_empty() {
        return Err("a name is required".into());
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err("use letters, numbers, '-' or '_' only".into());
    }
    if is_builtin(&name) {
        return Err("that name is reserved".into());
    }
    let dir = even_skills_dir().join(&name);
    if dir.exists() {
        return Err("a skill with that name already exists".into());
    }
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let doc = dir.join("SKILL.md");
    let body = format!(
        "---\nname: {name}\ndescription: Describe when an agent should use this skill.\n---\n\n# {name}\n\nWrite the skill instructions here.\n"
    );
    fs::write(&doc, body).map_err(|e| e.to_string())?;

    update_registry(|reg| {
        reg.skills.retain(|s| s.name != name);
        reg.skills.push(RegSkill {
            name: name.clone(),
            source_dir: dir.to_string_lossy().into_owned(),
            ..Default::default()
        });
        Ok(())
    })?;

    for a in agents {
        skill_connect(name.clone(), a)?;
    }
    Ok(doc.to_string_lossy().into_owned())
}

/// Register an existing skill folder (must contain SKILL.md) and connect it.
#[tauri::command]
pub fn skill_import(dir: String, agents: Vec<String>) -> Result<String, String> {
    let src = PathBuf::from(dir.trim());
    let doc = src.join("SKILL.md");
    if !doc.is_file() {
        return Err("that folder has no SKILL.md".into());
    }
    let name = src
        .file_name()
        .map(|s| s.to_string_lossy().to_string())
        .filter(|s| !s.is_empty())
        .ok_or("could not derive a skill name from the folder")?;
    if is_builtin(&name) {
        return Err("that name is reserved".into());
    }
    update_registry(|reg| {
        reg.skills.retain(|s| s.name != name);
        reg.skills.push(RegSkill {
            name: name.clone(),
            source_dir: src.to_string_lossy().into_owned(),
            ..Default::default()
        });
        Ok(())
    })?;
    for a in agents {
        skill_connect(name.clone(), a)?;
    }
    Ok(doc.to_string_lossy().into_owned())
}

#[tauri::command]
pub fn skill_remove(name: String) -> Result<(), String> {
    if is_builtin(&name) {
        return Err("built-in skills cannot be removed — disconnect them instead".into());
    }
    // Unlink from every agent (Claude first, so Grok's import check sees it gone).
    for a in AGENTS {
        let _ = unlink_skill(a, &name);
    }
    // Delete the source only if even authored it (under ~/.even/skills).
    let created = even_skills_dir().join(&name);
    if created.starts_with(even_skills_dir()) && created.is_dir() {
        let _ = fs::remove_dir_all(&created);
    }
    update_registry(|reg| {
        reg.skills.retain(|s| s.name != name);
        Ok(())
    })
}

// ---------- authoring (used by the control bridge so agents can read/write skills) ----------

/// Read a skill's SKILL.md by name. Resolves the same canonical source
/// `skill_connect` links from, so an authoring agent can inspect a skill (its
/// own or another's) before editing it.
pub fn skill_read(name: &str) -> Result<String, String> {
    let src = skill_source(name).ok_or_else(|| format!("no skill named '{name}'"))?;
    fs::read_to_string(src.join("SKILL.md")).map_err(|e| e.to_string())
}

/// Overwrite an existing skill's SKILL.md in place. The symlinked agents pick up
/// the change immediately (no re-connect needed). Built-ins are refused — their
/// docs are owned by the app and overwritten from the embedded copy on launch.
pub fn skill_write(name: &str, content: &str) -> Result<String, String> {
    if is_builtin(name) {
        return Err("built-in skills can't be edited".into());
    }
    let src = skill_source(name).ok_or_else(|| format!("no skill named '{name}'"))?;
    let doc = src.join("SKILL.md");
    write_text_file(doc.to_string_lossy().into_owned(), content.to_string())?;
    Ok(doc.to_string_lossy().into_owned())
}

/// Install a skill from raw SKILL.md content (used by the marketplace, AFTER the
/// safety review + user approval): write it under `~/.even/skills/<name>`, register
/// it, and connect it to the chosen agents. Overwrites if the name already exists.
pub fn install_skill_from_content(
    name: &str,
    content: &str,
    agents: &[String],
) -> Result<(), String> {
    let name = name.trim();
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err("invalid skill name".into());
    }
    if is_builtin(name) {
        return Err("that name is reserved".into());
    }
    if content.len() > 2_000_000 {
        return Err("skill content too large".into());
    }
    let dir = even_skills_dir().join(name);
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    fs::write(dir.join("SKILL.md"), content).map_err(|e| e.to_string())?;
    update_registry(|reg| {
        reg.skills.retain(|s| s.name != name);
        reg.skills.push(RegSkill {
            name: name.to_string(),
            source_dir: dir.to_string_lossy().into_owned(),
            ..Default::default()
        });
        Ok(())
    })?;
    for a in agents {
        skill_connect(name.to_string(), a.clone())?;
    }
    Ok(())
}

// ---------- packaged registration (Even Agents installer; owner-checked) ----------

/// Identity of the package install that owns a registered component. The ownership
/// key is (package_id, version, payload_digest, component_id); `install_id` carries
/// rollback authority (only the install that created an entry may remove it).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentPackageOwner {
    pub package_id: String,
    pub version: String,
    pub payload_digest: String,
    pub component_id: String,
    pub install_id: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentPackageComponentKind {
    Skill,
    Mcp,
}

/// May `owner` overwrite an existing registry entry carrying these owner fields?
/// Unowned entries (all None) are NOT overwritable by a package; a different owner
/// key (package/version/payload/component) is refused.
fn pkg_owner_allows_overwrite(
    ex_pkg: &Option<String>,
    ex_ver: &Option<String>,
    ex_dig: &Option<String>,
    ex_comp: &Option<String>,
    owner: &AgentPackageOwner,
) -> bool {
    ex_pkg.as_deref() == Some(owner.package_id.as_str())
        && ex_ver.as_deref() == Some(owner.version.as_str())
        && ex_dig.as_deref() == Some(owner.payload_digest.as_str())
        && ex_comp.as_deref() == Some(owner.component_id.as_str())
}

/// Package registration names are namespaced (`evenpkg_<pkg>_<ver>_<component>`) so
/// they can never collide with a user skill/MCP.
fn valid_pkg_reg_name(name: &str) -> bool {
    name.starts_with("evenpkg_")
        && name.len() <= 200
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !is_builtin(name)
}

/// Register a packaged skill under a namespaced name, owner-checked. `source_dir` is
/// the staged skill directory (must contain SKILL.md). Refuses to overwrite an entry
/// owned by a different package (or an unowned user entry). Returns connected agents.
pub fn register_packaged_skill(
    name: &str,
    source_dir: &Path,
    owner: &AgentPackageOwner,
    agents: &[String],
) -> Result<Vec<String>, String> {
    if !valid_pkg_reg_name(name) {
        return Err(format!("invalid packaged skill name: {name}"));
    }
    if !source_dir.join("SKILL.md").is_file() {
        return Err(format!("staged skill has no SKILL.md: {}", source_dir.display()));
    }
    let dst = even_skills_dir().join(name);
    // Registry RMW (and the staged copy) under the registry gate; released before
    // connecting so skill_connect never runs while the lock is held.
    {
        let _gate = registry_gate();
        let mut reg = read_registry();
        if let Some(ex) = reg.skills.iter().find(|s| s.name == name) {
            if !pkg_owner_allows_overwrite(
                &ex.owner_package,
                &ex.owner_version,
                &ex.owner_payload_digest,
                &ex.owner_component,
                owner,
            ) {
                return Err(format!(
                    "registration '{name}' is owned by another package; refusing to overwrite"
                ));
            }
        }
        let _ = remove_entry(&dst);
        fs::create_dir_all(&dst).map_err(|e| e.to_string())?;
        copy_dir(source_dir, &dst).map_err(|e| e.to_string())?;
        reg.skills.retain(|s| s.name != name);
        reg.skills.push(RegSkill {
            name: name.to_string(),
            source_dir: dst.to_string_lossy().into_owned(),
            owner_package: Some(owner.package_id.clone()),
            owner_version: Some(owner.version.clone()),
            owner_payload_digest: Some(owner.payload_digest.clone()),
            owner_component: Some(owner.component_id.clone()),
            owner_install: Some(owner.install_id.clone()),
        });
        write_registry(&reg)?;
    }
    let mut connected = Vec::new();
    for a in agents {
        match skill_connect(name.to_string(), a.clone()) {
            Ok(()) => connected.push(a.clone()),
            Err(e) => {
                for c in &connected {
                    let _ = skill_disconnect(name.to_string(), c.clone());
                }
                return Err(format!("connect skill '{name}' to {a}: {e}"));
            }
        }
    }
    Ok(connected)
}

/// Register a packaged MCP under a namespaced name, owner-checked. Returns connected agents.
pub fn register_packaged_mcp(
    name: &str,
    command: &str,
    args: &[String],
    env: &BTreeMap<String, String>,
    owner: &AgentPackageOwner,
    agents: &[String],
) -> Result<Vec<String>, String> {
    if !valid_pkg_reg_name(name) {
        return Err(format!("invalid packaged MCP name: {name}"));
    }
    // Registry RMW under the registry gate; the connect loop below runs after it
    // is released, so mcp_connect_blocking (which takes mcp_gate) cannot deadlock.
    {
        let _gate = registry_gate();
        let mut reg = read_registry();
        if let Some(ex) = reg.mcps.iter().find(|m| m.name == name) {
            if !pkg_owner_allows_overwrite(
                &ex.owner_package,
                &ex.owner_version,
                &ex.owner_payload_digest,
                &ex.owner_component,
                owner,
            ) {
                return Err(format!(
                    "registration '{name}' is owned by another package; refusing to overwrite"
                ));
            }
        }
        reg.mcps.retain(|m| m.name != name);
        reg.mcps.push(RegMcp {
            name: name.to_string(),
            def: McpDef::stdio(command.to_string(), args.to_vec(), env.clone()),
            owner_package: Some(owner.package_id.clone()),
            owner_version: Some(owner.version.clone()),
            owner_payload_digest: Some(owner.payload_digest.clone()),
            owner_component: Some(owner.component_id.clone()),
            owner_install: Some(owner.install_id.clone()),
        });
        write_registry(&reg)?;
    }
    let mut connected = Vec::new();
    for a in agents {
        match mcp_connect_blocking(name.to_string(), a.clone()) {
            Ok(()) => connected.push(a.clone()),
            Err(e) => {
                for c in &connected {
                    let _ = mcp_disconnect_blocking(name.to_string(), c.clone());
                }
                return Err(format!("connect mcp '{name}' to {a}: {e}"));
            }
        }
    }
    Ok(connected)
}

/// Remove a packaged component. Owner-checked: only the install that created the entry
/// (matching `owner_install`) may remove it; otherwise this is a safe no-op.
pub fn unregister_packaged_component(
    kind: AgentPackageComponentKind,
    name: &str,
    owner: &AgentPackageOwner,
    agents: &[String],
) -> Result<(), String> {
    // Owner check is advisory (read via the atomic reader); the actual removal is
    // a gated RMW. Disconnects run between the two so no registry lock is held
    // across an agent-CLI call.
    match kind {
        AgentPackageComponentKind::Skill => {
            let owns = read_registry()
                .skills
                .iter()
                .any(|s| s.name == name && s.owner_install.as_deref() == Some(owner.install_id.as_str()));
            if !owns {
                return Ok(());
            }
            for a in agents {
                let _ = skill_disconnect(name.to_string(), a.clone());
            }
            update_registry(|reg| {
                reg.skills.retain(|s| s.name != name);
                Ok(())
            })?;
            let _ = remove_entry(&even_skills_dir().join(name));
        }
        AgentPackageComponentKind::Mcp => {
            let owns = read_registry()
                .mcps
                .iter()
                .any(|m| m.name == name && m.owner_install.as_deref() == Some(owner.install_id.as_str()));
            if !owns {
                return Ok(());
            }
            for a in agents {
                let _ = mcp_disconnect_blocking(name.to_string(), a.clone());
            }
            update_registry(|reg| {
                reg.mcps.retain(|m| m.name != name);
                Ok(())
            })?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod pkg_owner_tests {
    use super::*;

    fn owner() -> AgentPackageOwner {
        AgentPackageOwner {
            package_id: "acme/x".into(),
            version: "1.0.0".into(),
            payload_digest: "sha256:aa".into(),
            component_id: "gh".into(),
            install_id: "i1".into(),
        }
    }

    #[test]
    fn unowned_entry_is_not_overwritable() {
        assert!(!pkg_owner_allows_overwrite(&None, &None, &None, &None, &owner()));
    }

    #[test]
    fn same_owner_key_is_overwritable() {
        assert!(pkg_owner_allows_overwrite(
            &Some("acme/x".into()),
            &Some("1.0.0".into()),
            &Some("sha256:aa".into()),
            &Some("gh".into()),
            &owner(),
        ));
    }

    #[test]
    fn different_package_is_not_overwritable() {
        assert!(!pkg_owner_allows_overwrite(
            &Some("evil/y".into()),
            &Some("1.0.0".into()),
            &Some("sha256:aa".into()),
            &Some("gh".into()),
            &owner(),
        ));
    }

    #[test]
    fn an_edit_never_replaces_a_change_it_has_not_seen() {
        let p = std::env::temp_dir().join(format!("even-base-{}", std::process::id()));
        let path = || p.to_string_lossy().into_owned();
        let _ = fs::remove_file(&p);
        save_text_file(path(), "one".into(), Some(String::new())).unwrap();
        save_text_file(path(), "two".into(), Some("one".into())).unwrap();
        fs::write(&p, "an agent's").unwrap();
        let err = save_text_file(path(), "three".into(), Some("two".into())).unwrap_err();
        assert_eq!((err.as_str(), fs::read_to_string(&p).unwrap().as_str()), (CHANGED_ON_DISK, "an agent's"));
        // The user said to keep theirs.
        save_text_file(path(), "three".into(), None).unwrap();
        fs::remove_file(&p).unwrap();
        assert_eq!(save_text_file(path(), "four".into(), Some("three".into())).unwrap_err(), CHANGED_ON_DISK);
    }

    #[test]
    fn reg_name_gate() {
        assert!(valid_pkg_reg_name("evenpkg_abc_def_gh"));
        assert!(!valid_pkg_reg_name("randomskill"));
        assert!(!valid_pkg_reg_name("evenpkg-dash-bad"));
    }
}

// ---------- editing ----------

/// The file is not what the editor last read (an agent, or another program,
/// wrote it meanwhile). Known to the frontend (src/lib/api.ts).
pub const CHANGED_ON_DISK: &str = "changed-on-disk";

/// Is the file still the text an editor started from? Writing then loses
/// nothing. A file that already holds `content` needs no question either.
pub fn check_base(p: &Path, base: &str, content: &str) -> Result<(), String> {
    match fs::read(p) {
        Ok(now) if now == base.as_bytes() || now == content.as_bytes() => Ok(()),
        Ok(_) => Err(CHANGED_ON_DISK.into()),
        // Deleted under an open editor is a change too.
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && base.is_empty() => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Err(CHANGED_ON_DISK.into()),
        Err(e) => Err(e.to_string()),
    }
}

/// Save what the user edited, unless the file changed since `base` was read.
#[tauri::command]
pub fn save_text_file(path: String, content: String, base: Option<String>) -> Result<(), String> {
    if let Some(base) = base {
        check_base(Path::new(&path), &base, &content)?;
    }
    write_text_file(path, content)
}

/// Save a text file (the skill-doc editor). UTF-8, size-guarded, makes parents.
#[tauri::command]
pub fn write_text_file(path: String, content: String) -> Result<(), String> {
    if content.len() > 2_000_000 {
        return Err("file too large".into());
    }
    let p = PathBuf::from(&path);
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::write(&p, content).map_err(|e| e.to_string())
}

// ---------- first-run bootstrap ----------

/// Write `content` to `path` only when it differs from what's already there.
/// Returns true if it wrote (the bundled version changed).
fn write_if_changed(path: &Path, content: &str) -> Result<bool, String> {
    if fs::read_to_string(path).ok().as_deref() == Some(content) {
        return Ok(false);
    }
    // Swapped in whole: `even_bootstrap` runs beside the rest of startup, and an
    // agent starting at that moment must never load half a file.
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let name = path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let tmp = path.with_file_name(format!(".{name}.{}-{n}.tmp", std::process::id()));
    fs::write(&tmp, content).map_err(|e| e.to_string())?;
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    Ok(true)
}

/// Ensure `~/.even/even-browser/` holds the CURRENT bundled MCP + skill. We
/// overwrite when the bundled version differs (an app upgrade ships new tools) —
/// not just when missing — so the installed MCP server never stays frozen at an
/// old version (which silently starved agents of newly-added tools like
/// even_launch_agent). The MCP registration points at this stable path, so a
/// rewrite is picked up the next time an agent spawns the server.
pub(crate) fn ensure_even_browser_files() -> Result<(), String> {
    let dir = even_browser_dir();
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    write_if_changed(&dir.join("even-browser.mjs"), EVEN_BROWSER_MJS)?;
    write_if_changed(&dir.join("workspace-compact.mjs"), EVEN_BROWSER_WORKSPACE_COMPACT)?;
    write_if_changed(&dir.join("launch-wait.mjs"), EVEN_BROWSER_LAUNCH_WAIT)?;
    write_if_changed(&dir.join("SKILL.md"), EVEN_BROWSER_SKILL)?;
    Ok(())
}

/// Drop the even-connect runtime + skill into `~/.even/even-connect` and
/// mirror the builtin connector manifests to `~/.even/connect/connectors`
/// (where the runtime loads them). Idempotent; safe on every enable/connect.
pub(crate) fn ensure_even_connect_files() -> Result<(), String> {
    let dir = even_connect_dir();
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    write_if_changed(&dir.join("even-connect.mjs"), EVEN_CONNECT_MJS)?;
    write_if_changed(&dir.join("signers.mjs"), EVEN_CONNECT_SIGNERS)?;
    write_if_changed(&dir.join("SKILL.md"), EVEN_CONNECT_SKILL)?;
    crate::integrations::connect::ensure_installed()?;
    Ok(())
}

/// Ensure `~/.even/even-memory/` holds the CURRENT bundled MCP + skill.
/// Idempotent; overwrites when the bundled copy differs (an upgrade ships new
/// tools), exactly like `ensure_even_browser_files`.
pub(crate) fn ensure_even_memory_files() -> Result<(), String> {
    let dir = even_memory_dir();
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    write_if_changed(&dir.join("even-memory.mjs"), EVEN_MEMORY_MJS)?;
    write_if_changed(&dir.join("SKILL.md"), EVEN_MEMORY_SKILL)?;
    Ok(())
}

#[derive(Serialize)]
pub struct Bootstrap {
    first_run: bool,
    upgraded: bool,         // true → we reconciled built-ins because the app version changed
    connected: Vec<String>, // agent labels we (re)connected the built-ins to
}

/// One-time `even-browser` → `even` migration, run on every launch but gated by
/// `rename_marker` so it acts exactly once — independently of the version gate in
/// `even_bootstrap`, so installs already on this version (the rename shipped
/// without a version bump) still flip. For each present agent: drop the old
/// `even-browser` MCP + skill and connect `even` in its place.
fn migrate_even_rename() {
    if rename_marker().exists() {
        return;
    }
    rescan_path();
    for a in AGENTS {
        if !a.present() {
            continue;
        }
        let _ = mcp_disconnect_blocking(LEGACY_EVEN_NAME.to_string(), a.key().to_string());
        let _ = remove_entry(&a.skills_dir().join(LEGACY_EVEN_NAME));
        let _ = mcp_connect_blocking(EVEN_NAME.to_string(), a.key().to_string());
        let _ = skill_connect(EVEN_NAME.to_string(), a.key().to_string());
    }
    let _ = fs::create_dir_all(even_dir());
    let _ = fs::write(rename_marker(), "1");
}

/// Whether any ACTIVE install record carries a `capabilities.memory` grant.
/// Gate for bootstrap-connecting the even-memory MCP: the memory server exposes
/// the user's LOCAL MEMORY GRAPH, so unlike `even` it is never auto-connected
/// unconditionally (contract C5 default-deny, release blocker B1).
fn any_active_install_has_memory_grant() -> bool {
    crate::even_agents::installer::list_install_records()
        .unwrap_or_default()
        .into_iter()
        .filter(|r| r.state == crate::even_agents::installer::InstallState::Active)
        .any(|r| {
            r.policy_grants
                .as_ref()
                .and_then(|g| g.memory.as_ref())
                .is_some()
        })
}

/// Register the even-memory MCP + skill with every present agent CLI. Called
/// when the user's assistant is first set up. Safe to repeat.
pub(crate) fn connect_memory_builtin() {
    rescan_path();
    let _ = ensure_even_memory_files();
    for a in AGENTS {
        if a.present() {
            let _ = mcp_connect_blocking(MEMORY_NAME.to_string(), a.key().to_string());
            let _ = skill_connect(MEMORY_NAME.to_string(), a.key().to_string());
        }
    }
}

/// (Re)connect the built-in even MCP + skill, and shared memory, to every
/// detected agent. Idempotent: `mcp_connect` clears + re-adds, `skill_connect`
/// re-links the symlink. Returns the labels of the agents we touched. `only`
/// limits it to one agent.
pub(crate) fn connect_builtins(dev: bool, only: Option<&str>) -> Vec<String> {
    // A CLI may have been installed since launch — re-read PATH so we see it.
    rescan_path();
    // The user's assistant always reads and writes Even Memory; the bridge
    // still refuses any other agent without a grant, call by call.
    let memory_granted = any_active_install_has_memory_grant() || crate::ea::onboarded();
    let mut connected = Vec::new();
    for a in AGENTS {
        if !a.present() || only.is_some_and(|o| o != a.key()) {
            continue;
        }
        // Migrate the pre-rename built-in: drop the old "even-browser" MCP + skill
        // so it isn't loaded alongside the new "even" entry (same server, which
        // would double every browser_/app_/even_ tool). Harmless when absent.
        let _ = mcp_disconnect_blocking(LEGACY_EVEN_NAME.to_string(), a.key().to_string());
        let _ = remove_entry(&a.skills_dir().join(LEGACY_EVEN_NAME));
        let mut any = false;
        any |= mcp_connect_blocking(EVEN_NAME.to_string(), a.key().to_string()).is_ok();
        any |= skill_connect(EVEN_NAME.to_string(), a.key().to_string()).is_ok();
        // even-memory is a bundled read-only built-in, but it reads the user's
        // LOCAL MEMORY GRAPH, so it is NOT auto-connected at bootstrap. WP8b
        // (contract C5): the MCP is registered only when some active install
        // carries a memory grant (capabilities.memory); otherwise the files are
        // ensured but no registration happens, so a fresh agent cannot read the
        // graph. The bridge /memory/* routes ALSO fail closed per call, so a
        // grant absent at runtime denies even if the server is registered.
        // Registration stays available explicitly via even_mcp_connect / the
        // bridge /mcp/connect route.
        if memory_granted {
            any |= mcp_connect_blocking(MEMORY_NAME.to_string(), a.key().to_string()).is_ok();
            any |= skill_connect(MEMORY_NAME.to_string(), a.key().to_string()).is_ok();
        }
        if crate::integrations::wanted_by(CONNECT_NAME, a.key()) && ensure_even_connect_files().is_ok() {
            any |= mcp_connect_blocking(CONNECT_NAME.to_string(), a.key().to_string()).is_ok();
            let _ = skill_connect(CONNECT_NAME.to_string(), a.key().to_string());
        }
        // The dev app would point them at a build that is rebuilt and deleted.
        if !dev {
            let _ = mcp_connect_blocking(TERMEM_NAME.to_string(), a.key().to_string());
            let _ = skill_connect(TERMEM_NAME.to_string(), a.key().to_string());
        }
        if any {
            connected.push(a.label().to_string());
        }
    }
    if !dev {
        let in_use: Vec<String> = AGENTS
            .into_iter()
            .filter_map(|a| match read_agent_mcps(a).remove(TERMEM_NAME) {
                Some(McpDef::Stdio { command, .. }) => Some(command),
                _ => None,
            })
            .collect();
        shared_memory::retire_managed_cli(&managed_npm_prefix(), &in_use);
    }
    connected
}

/// Install an `even` launcher on the user's PATH (`~/.local/bin/even`) so the app
/// can be opened from a terminal. macOS opens the registered app bundle via
/// `open`, except `even run ...` (the headless CI mode), which must execute the
/// binary in THIS terminal so output streams and the exit code propagates.
/// Idempotent (overwrites the same script).
#[cfg(target_os = "macos")]
fn install_even_launcher() -> Result<String, String> {
    let dir = home().join(".local/bin");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join("even");
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let script = format!(
        "#!/bin/sh\n# Launch the Even app from the terminal (installed by Even).\n# `even run ...` is the headless CI mode: it runs in this terminal and exits.\nif [ \"$1\" = \"run\" ]; then\n  exec \"{}\" \"$@\"\nfi\nexec open -a \"Even\"\n",
        exe.display()
    );
    fs::write(&path, script).map_err(|e| e.to_string())?;
    use std::os::unix::fs::PermissionsExt;
    let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o755));
    Ok(path.to_string_lossy().into_owned())
}

/// Windows: drop an `even.cmd` shim into `%LOCALAPPDATA%\Microsoft\WindowsApps`,
/// which is on the user PATH by default on Windows 10/11 — no PATH edits (setx
/// truncates long PATHs, so we never touch it). The shim launches the installed
/// exe detached via `start`.
#[cfg(target_os = "windows")]
fn install_even_launcher() -> Result<String, String> {
    let base = std::env::var("LOCALAPPDATA").map_err(|_| "LOCALAPPDATA not set".to_string())?;
    let dir = std::path::Path::new(&base).join("Microsoft").join("WindowsApps");
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let path = dir.join("even.cmd");
    // `even run ...` (headless CI mode) executes in this console so the exit
    // code propagates; anything else launches the app detached via `start`.
    let script = format!(
        "@echo off\r\nrem Launch the Even app from the terminal (installed by Even).\r\nif \"%1\"==\"run\" (\r\n  \"{exe}\" %*\r\n  exit /b %errorlevel%\r\n)\r\nstart \"\" \"{exe}\" %*\r\n",
        exe = exe.display()
    );
    fs::write(&path, script).map_err(|e| e.to_string())?;
    Ok(path.to_string_lossy().into_owned())
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn install_even_launcher() -> Result<String, String> {
    Err("the `even` terminal command is not set up on this platform yet".into())
}

/// Install (or repair) the `even` terminal command. Exposed so the UI can offer it
/// explicitly; also run on every launch.
#[tauri::command]
pub fn even_install_cli() -> Result<String, String> {
    install_even_launcher()
}

/// Drop the cached PATH so the next detect/list/connect re-reads the environment.
/// The UI calls this when the user installs Claude Code / Node and wants even to
/// pick it up without a restart.
#[tauri::command]
pub fn agents_rescan() {
    rescan_path();
}

/// Idempotent; runs on every launch. Always refreshes the bundled built-in files
/// (so updated tool sets land at the stable installed path the MCP registration +
/// skill symlink point at — that alone propagates new TOOLS in an EXISTING built-in
/// to every connected agent). Additionally (re)connects the built-ins to every
/// detected agent in two cases: the FIRST run, and after an APP VERSION CHANGE —
/// the latter so a release that adds a NEW built-in MCP/skill, or an agent
/// installed since the last run, gets wired up automatically. Returns what it did,
/// for the UI notice.
#[tauri::command(async)]
pub fn even_bootstrap(app: tauri::AppHandle) -> Bootstrap {
    let dev = app.config().identifier.ends_with(".dev");
    let _ = ensure_even_browser_files();
    let _ = ensure_even_memory_files();
    // Even Connect was NOT refreshed here, unlike the two above: its runtime
    // materialized on enable/connect and then froze. Every even-connect fix
    // after a user's last enable stayed dead on their machine no matter how
    // many app upgrades landed, because nothing rewrote the installed script.
    // That is how a machine running 0.0.31 was still executing the 12 Aug
    // runtime, with no capability-crossing approval path in it at all.
    // Guarded on the directory so a user who never enabled Connect still gets
    // nothing materialized.
    if even_connect_dir().exists() {
        let _ = ensure_even_connect_files();
    }
    let _ = ensure_termem_skill();
    if !dev {
        if let Err(e) = shared_memory::refresh_link() {
            eprintln!("shared memory link failed: {e}");
        }
    }
    let _ = install_even_launcher(); // keep the `even` terminal command present
    migrate_even_rename(); // even-browser → even, exactly once (version-independent)

    let first_run = !bootstrap_marker().exists();
    let cur = env!("CARGO_PKG_VERSION");
    let prev = fs::read_to_string(version_marker()).unwrap_or_default();
    let upgraded = !first_run && prev.trim() != cur;

    // Same version and already bootstrapped → the file refresh above is all that's
    // needed (existing agents pick up new tools via the stable path + symlink).
    if !first_run && !upgraded {
        return Bootstrap {
            first_run: false,
            upgraded: false,
            connected: vec![],
        };
    }

    let connected = connect_builtins(dev, None);

    let _ = fs::create_dir_all(even_dir());
    // Advance the version stamp so the upgrade reconcile runs once per version.
    let _ = fs::write(version_marker(), cur);
    // Mark first-run complete only once the built-ins actually connected to an
    // agent — a first-run PATH miss then retries next launch instead of being
    // permanently skipped (the version stamp is harmless to advance meanwhile:
    // the missing bootstrap marker keeps first_run true until a connect succeeds).
    if first_run && !connected.is_empty() {
        let _ = fs::write(bootstrap_marker(), "1");
    }

    Bootstrap {
        first_run: first_run && !connected.is_empty(),
        upgraded,
        connected,
    }
}

#[cfg(test)]
mod tests {
    /// Every risky-by-name tool in Even's own MCP servers is in the list Codex
    /// refuses (policy::EVEN_RISKY_MCP_TOOLS); a new one must be added there.
    #[test]
    fn even_risky_mcp_tools_list_is_complete() {
        use crate::even_agents::policy::{risky_mcp_name, EVEN_RISKY_MCP_TOOLS};
        let re = regex::Regex::new(r#"name:\s*["']([a-z][a-z0-9_]+)["']"#).unwrap();
        for (server, src) in [("even", EVEN_BROWSER_MJS), ("even-memory", EVEN_MEMORY_MJS), ("even-connect", EVEN_CONNECT_MJS)] {
            let names: std::collections::BTreeSet<&str> = re.captures_iter(src).map(|c| c.get(1).unwrap().as_str()).collect();
            for n in names.iter().filter(|n| n.contains('_') && risky_mcp_name(n)) {
                assert!(EVEN_RISKY_MCP_TOOLS.contains(&(server, *n)), "{server}: {n} is risky by name but not in EVEN_RISKY_MCP_TOOLS");
            }
        }
    }

    use super::*;

    // Point HOME at a throwaway dir so every path helper resolves under it. The
    // skill/registry/file logic is pure filesystem (no agent CLIs), so this is
    // hermetic: it never touches the real ~/.claude or ~/.codex.
    fn sandbox() -> PathBuf {
        let dir = std::env::temp_dir().join(format!("even-agents-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        std::env::set_var("HOME", &dir);
        // Agents count as installed only through their config markers under
        // test (see Agent::present). Claude Code and Codex are "installed" in
        // the sandbox by default; Grok and Gemini only when a test installs them.
        fs::create_dir_all(dir.join(".claude")).unwrap();
        fs::create_dir_all(dir.join(".codex")).unwrap();
        // XDG_*: Linux desktops and CI set them to the real home.
        for v in ["GROK_HOME", "COPILOT_HOME", "KIMI_CODE_HOME", "QWEN_HOME", "XDG_CONFIG_HOME", "XDG_DATA_HOME"] {
            std::env::remove_var(v);
        }
        dir
    }

    /// The registry RMW must be serialized + atomic: N threads each append an
    /// entry and none may be lost (a shared temp path or an interleaved
    /// read-modify-write would drop entries, which is the connect-storm bug).
    #[test]
    fn concurrent_registry_updates_do_not_lose_entries() {
        let _env = crate::test_env_lock();
        let _dir = sandbox();
        const N: usize = 64;
        let mut handles = Vec::new();
        for i in 0..N {
            handles.push(std::thread::spawn(move || {
                update_registry(|reg| {
                    reg.skills.push(RegSkill {
                        name: format!("conc-{i}"),
                        source_dir: format!("/tmp/conc-{i}"),
                        ..Default::default()
                    });
                    Ok(())
                })
                .unwrap();
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
        let reg = read_registry();
        for i in 0..N {
            assert!(
                reg.skills.iter().any(|s| s.name == format!("conc-{i}")),
                "entry conc-{i} was lost under concurrent updates"
            );
        }
        assert_eq!(reg.skills.len(), N);
    }

    #[test]
    fn skills_and_registry_roundtrip() {
        let _env = crate::test_env_lock(); // serialize HOME mutation across tests
        let _dir = sandbox();

        // Built-in even-browser is materialized from the embedded copies.
        ensure_even_browser_files().unwrap();
        assert!(even_browser_dir().join("even-browser.mjs").is_file());
        assert!(even_browser_dir().join("SKILL.md").is_file());

        // Create a skill and connect it to a (sandboxed) agent skills dir.
        let doc = skill_create("test-skill".into(), vec!["claude".into()]).unwrap();
        assert!(PathBuf::from(&doc).is_file());
        let link = Agent::Claude.skills_dir().join("test-skill");
        assert!(link.join("SKILL.md").is_file(), "skill should be linked into the agent dir");

        let listed = skills_list();
        let s = listed.iter().find(|s| s.name == "test-skill").expect("listed");
        assert!(s.connected["claude"], "should report connected to claude");
        assert!(!s.connected["codex"]);
        assert!(!s.builtin);

        // the built-in `even` skill always appears and is built-in.
        assert!(listed.iter().any(|s| s.name == "even" && s.builtin));

        // Disconnect removes the link but keeps the source.
        skill_disconnect("test-skill".into(), "claude".into()).unwrap();
        assert!(!link.exists());
        assert!(even_skills_dir().join("test-skill").join("SKILL.md").is_file());

        // MCP add (no agents → registry only) shows up in the list.
        // mcp_add/mcp_remove are async commands (moved off the main thread);
        // tests drive them with block_on like the bridge does.
        tauri::async_runtime::block_on(mcp_add(
            "m1".into(),
            "node".into(),
            vec!["x.mjs".into()],
            BTreeMap::new(),
            vec![],
        ))
        .unwrap();
        let mcps = mcp_list();
        let m = mcps.iter().find(|m| m.name == "m1").expect("registry mcp listed");
        assert_eq!(m.command, "node");
        assert!(!m.connected["claude"] && !m.connected["codex"]);
        assert!(mcps.iter().any(|m| m.name == "even" && m.builtin));

        // write_text_file persists edits to a skill doc.
        write_text_file(doc.clone(), "edited".into()).unwrap();
        assert_eq!(fs::read_to_string(&doc).unwrap(), "edited");

        // Reserved-name guards: both built-ins (even + termem) are
        // disconnect-only, never removable, and their names can't be reused.
        assert!(skill_remove("even".into()).is_err());
        assert!(tauri::async_runtime::block_on(mcp_remove("even".into())).is_err());
        assert!(skill_remove("termem".into()).is_err());
        assert!(tauri::async_runtime::block_on(mcp_remove("termem".into())).is_err());
        assert!(tauri::async_runtime::block_on(mcp_add(
            "termem".into(),
            "x".into(),
            vec![],
            BTreeMap::new(),
            vec![]
        ))
        .is_err());
        assert!(skill_create("termem".into(), vec![]).is_err());
        assert!(is_builtin("termem") && is_builtin("even") && !is_builtin("m1"));
    }

    #[test]
    fn even_memory_is_a_bundled_builtin() {
        let _env = crate::test_env_lock(); // serialize HOME mutation across tests
        let _dir = sandbox();

        // The mjs is embedded (non-empty, and carries the tool contract) + a
        // skill is embedded too.
        assert!(!EVEN_MEMORY_MJS.trim().is_empty());
        for needle in ["memory_recall", "memory_search", "memory_remember", "memory_status"] {
            assert!(EVEN_MEMORY_MJS.contains(needle), "mjs must expose {needle}");
        }
        assert!(!EVEN_MEMORY_SKILL.trim().is_empty());

        // ensure_*_files materializes both at the stable installed path.
        ensure_even_memory_files().unwrap();
        assert!(even_memory_dir().join("even-memory.mjs").is_file());
        assert!(even_memory_dir().join("SKILL.md").is_file());

        // It's a built-in (never removable) and resolvable through mcp_def.
        assert!(is_builtin(MEMORY_NAME));
        assert!(mcp_def(MEMORY_NAME).is_some());
        let def = mcp_def(MEMORY_NAME).unwrap();
        assert!(def.args().iter().any(|a| a.ends_with("even-memory.mjs")));
    }

    #[test]
    fn memory_mcp_bootstraps_only_when_a_grant_exists() {
        let _env = crate::test_env_lock(); // serialize HOME mutation across tests
        let _dir = sandbox();

        use crate::even_agents::installer::{write_install_record, InstallRecord, InstallState};
        use crate::even_agents::policy::{MemoryGrant, PolicyGrants};

        // Fresh system, no installs → no memory grant → even-memory must NOT be
        // auto-connected at bootstrap (a fresh agent cannot read the graph).
        assert!(!any_active_install_has_memory_grant());

        // An active install without capabilities.memory still means no grant...
        let rec = |memory: Option<MemoryGrant>| InstallRecord {
            install_id: "i1".into(),
            package_id: "acme/x".into(),
            version: "1.0.0".into(),
            display_name: None,
            description: None,
            payload_digest: "sha256:aa".into(),
            package_key: "pk".into(),
            version_key: "vk".into(),
            state: InstallState::Active,
            registered_names: vec![],
            components: vec![],
            secrets_required: vec![],
            installed_at: "0".into(),
            removed_at: None,
            superseded_by: None,
            unsigned_local_dev: true,
            signer_key_ids: vec![],
            policy_grants: Some(PolicyGrants { memory, ..Default::default() }),
            auto_mode: false,
            custom_secrets: vec![],
            builtin: false,
        };
        write_install_record(&rec(None)).unwrap();
        assert!(!any_active_install_has_memory_grant());

        // ...and an install that declares capabilities.memory flips the gate on.
        write_install_record(&rec(Some(MemoryGrant {
            modes: vec!["facts".into()],
            ..Default::default()
        })))
        .unwrap();
        assert!(any_active_install_has_memory_grant());

        // A REMOVED install with a grant does not count (distinct package so it
        // doesn't overwrite the active one above — records are keyed by package).
        let mut removed = rec(Some(MemoryGrant::default()));
        removed.install_id = "i2".into();
        removed.package_id = "acme/removed".into();
        removed.version = "0.1.0".into();
        removed.payload_digest = "sha256:bb".into();
        removed.state = InstallState::Removed;
        write_install_record(&removed).unwrap();
        assert!(any_active_install_has_memory_grant()); // i1's active grant still holds
        // Remove i1 → only the removed install remains → no grant.
        let mut gone = rec(Some(MemoryGrant::default()));
        gone.install_id = "i1".into();
        gone.state = InstallState::Removed;
        write_install_record(&gone).unwrap();
        assert!(!any_active_install_has_memory_grant());
    }

    #[test]
    fn opencode_file_based_mcp_and_skills() {
        let _env = crate::test_env_lock(); // serialize HOME mutation across tests
        let dir = sandbox();
        // opencode is XDG-based; point it inside the sandbox so the test never
        // touches the real ~/.config/opencode.
        std::env::set_var("XDG_CONFIG_HOME", dir.join(".config"));

        assert!(matches!(Agent::from_key("opencode"), Some(Agent::Opencode)));
        // opencode is enumerated by detection (present flag aside).
        assert!(agents_detect().iter().any(|a| a.id == "opencode"));

        // A pre-existing opencode.json with unrelated keys (provider/model) must
        // survive an MCP edit — we only touch the `mcp` object.
        let cfg = opencode_config_file();
        fs::create_dir_all(cfg.parent().unwrap()).unwrap();
        fs::write(&cfg, r#"{"model":"prov/model","provider":{"p":{"name":"P"}}}"#).unwrap();

        ensure_even_browser_files().unwrap();
        mcp_connect_blocking("even".into(), "opencode".into()).unwrap();

        // The even server is wired in opencode's `mcp` object, as a `local` server
        // whose command array is [command, ...args] with an `environment` map.
        let v: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&cfg).unwrap()).unwrap();
        assert_eq!(v["model"], "prov/model", "unrelated keys preserved");
        assert_eq!(v["provider"]["p"]["name"], "P", "unrelated keys preserved");
        assert_eq!(v["mcp"]["even"]["type"], "local");
        assert_eq!(v["mcp"]["even"]["enabled"], true);
        assert_eq!(v["mcp"]["even"]["command"][0].as_str().unwrap(), node_command());

        // read_opencode_mcps round-trips it, and the list marks it connected.
        let oc = read_opencode_mcps();
        let even = oc.get("even").expect("even readable from opencode config");
        assert_eq!(even.command(), node_command());
        assert!(even.args().iter().any(|a| a.ends_with("even-browser.mjs")));
        let listed = mcp_list();
        assert!(listed.iter().find(|m| m.name == "even").unwrap().connected["opencode"]);

        // Disconnect removes only the `mcp.even` entry, leaving the rest intact.
        mcp_disconnect_blocking("even".into(), "opencode".into()).unwrap();
        let v2: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(&cfg).unwrap()).unwrap();
        assert!(v2["mcp"].get("even").is_none(), "even entry removed");
        assert_eq!(v2["model"], "prov/model", "unrelated keys still intact");
        assert!(read_opencode_mcps().get("even").is_none());

        // Skills link into opencode's own skills dir in the standard SKILL.md layout.
        skill_connect("even".into(), "opencode".into()).unwrap();
        assert!(Agent::Opencode.skills_dir().join("even").join("SKILL.md").is_file());

        // A JSONC config (comments) is refused rather than silently clobbered.
        fs::write(&cfg, "{\n  // a comment\n  \"model\": \"x/y\"\n}").unwrap();
        assert!(mcp_connect_blocking("even".into(), "opencode".into()).is_err());
        // and the file is left untouched.
        assert!(fs::read_to_string(&cfg).unwrap().contains("// a comment"));

        std::env::remove_var("XDG_CONFIG_HOME");
    }

    #[test]
    fn sentinel_parse_ignores_rc_banner() {
        // An interactive rc file can print a banner before/after our value; the
        // sentinels must still isolate the PATH exactly.
        let out = "Welcome back!\nnvm loaded\n__EVENPATH__/opt/homebrew/bin:/usr/bin:/bin__EVENPATH__";
        assert_eq!(
            between_sentinels(out).as_deref(),
            Some("/opt/homebrew/bin:/usr/bin:/bin")
        );
        assert_eq!(between_sentinels("no sentinels here"), None);
        assert_eq!(between_sentinels("__EVENPATH____EVENPATH__"), None); // empty PATH
    }

    #[test]
    #[cfg(unix)]
    fn resolve_bin_finds_system_binary() {
        // `sh` lives in /bin, one of the known fallback dirs, so this holds even
        // when the login shell can't be consulted (e.g. a minimal CI runner).
        let p = resolve_bin("sh").expect("sh should resolve from a known dir");
        assert!(p.ends_with("/sh"), "unexpected path: {p}");
        assert!(is_executable(Path::new(&p)));
        // A name that cannot exist resolves to nothing rather than erroring.
        assert!(resolve_bin("definitely-not-a-real-binary-xyz").is_none());
    }

    // ---------- transport: serialization ----------

    /// The compatibility guarantee: a registry written before HTTP transport
    /// existed has no `url` and no transport tag, and must still load as Stdio.
    #[test]
    fn old_stored_stdio_config_still_loads() {
        let old = r#"{
          "mcps": [
            {
              "name": "legacy",
              "command": "node",
              "args": ["server.mjs", "--port=3000"],
              "env": { "API_KEY": "k" }
            },
            { "name": "bare", "command": "termem" }
          ],
          "skills": []
        }"#;
        let reg: Registry = serde_json::from_str(old).expect("old registry must still parse");
        assert_eq!(reg.mcps.len(), 2);

        let legacy = &reg.mcps[0];
        assert_eq!(legacy.name, "legacy");
        assert_eq!(
            legacy.def,
            McpDef::stdio(
                "node".into(),
                vec!["server.mjs".into(), "--port=3000".into()],
                BTreeMap::from([("API_KEY".to_string(), "k".to_string())]),
            )
        );
        assert_eq!(legacy.def.transport(), "stdio");

        // Omitted `args`/`env` default rather than failing.
        assert_eq!(
            reg.mcps[1].def,
            McpDef::stdio("termem".into(), vec![], BTreeMap::new())
        );
    }

    #[test]
    fn http_def_round_trips() {
        let def = McpDef::Http {
            url: "https://mcp.example.com/mcp".into(),
            headers: BTreeMap::from([(
                "Authorization".to_string(),
                "Bearer even-secret://local-keychain/mcp/hosted/header/authorization".to_string(),
            )]),
        };
        let reg = Registry {
            mcps: vec![RegMcp {
                name: "hosted".into(),
                def: def.clone(),
                ..Default::default()
            }],
            skills: vec![],
        };
        let text = serde_json::to_string(&reg).unwrap();
        // `url`/`headers` sit flat next to `name`, the same place `command` does.
        assert!(text.contains(r#""name":"hosted""#), "{text}");
        assert!(text.contains(r#""url":"https://mcp.example.com/mcp""#), "{text}");
        assert!(!text.contains("\"command\""), "http entry must not carry a command: {text}");

        let back: Registry = serde_json::from_str(&text).unwrap();
        assert_eq!(back.mcps[0].def, def);
        assert_eq!(back.mcps[0].def.transport(), "http");
        assert_eq!(back.mcps[0].def.url(), "https://mcp.example.com/mcp");
    }

    // ---------- transport: url validation ----------

    #[test]
    fn hosted_url_must_be_https_unless_loopback() {
        assert!(validate_http_url("https://mcp.example.com/mcp").is_ok());
        assert!(validate_http_url("https://mcp.example.com").is_ok());
        // Plain http is fine on this machine — there is no hop to eavesdrop on.
        assert!(validate_http_url("http://localhost:3000/mcp").is_ok());
        assert!(validate_http_url("http://127.0.0.1:8080/mcp").is_ok());
        assert!(validate_http_url("http://[::1]:8080/mcp").is_ok());

        // A cleartext hop to a remote host would hand the bearer token to anyone
        // on the path.
        assert!(validate_http_url("http://mcp.example.com/mcp").is_err());
        // ...including hosts that merely start with a loopback-looking label.
        assert!(validate_http_url("http://localhost.evil.com/mcp").is_err());
        assert!(validate_http_url("http://127.0.0.1.evil.com/mcp").is_err());
        // Not a URL we can reach at all.
        assert!(validate_http_url("mcp.example.com").is_err());
        assert!(validate_http_url("ws://mcp.example.com").is_err());
        assert!(validate_http_url("https://").is_err());
    }

    // ---------- transport: per-agent writers ----------

    fn hosted() -> McpDef {
        McpDef::Http {
            url: "https://mcp.example.com/mcp".into(),
            headers: BTreeMap::from([(
                "Authorization".to_string(),
                "Bearer even-secret://local-keychain/mcp/hosted/header/authorization".to_string(),
            )]),
        }
    }

    /// Claude Code 2.1.221: `claude mcp add --transport http <name> <url>`, with
    /// `--header "K: V"` for auth (verified against `claude mcp add --help`).
    #[test]
    fn claude_writer_emits_http_transport() {
        let stdio = McpDef::stdio("node".into(), vec!["s.mjs".into()], BTreeMap::new());
        let a = claude_mcp_add_args("local", &stdio).unwrap();
        assert_eq!(
            a,
            vec!["mcp", "add", "local", "-s", "user", "--", "node", "s.mjs"]
        );

        // Claude has no env indirection, so a secret header must be read out of
        // the keychain at write time. With no entry to read, the writer FAILS
        // CLOSED rather than passing the ref through as if it were a token.
        assert!(claude_mcp_add_args("hosted", &hosted()).is_err());

        // A literal (non-secret) header needs no keychain and is passed through.
        let literal = McpDef::Http {
            url: "https://mcp.example.com/mcp".into(),
            headers: BTreeMap::from([("X-Tenant".to_string(), "acme".to_string())]),
        };
        let a = claude_mcp_add_args("hosted", &literal).unwrap();
        assert_eq!(
            a,
            vec![
                "mcp",
                "add",
                "--transport",
                "http",
                "hosted",
                "https://mcp.example.com/mcp",
                "-s",
                "user",
                "--header",
                "X-Tenant: acme",
            ]
        );
    }

    /// codex-cli 0.144.1: `codex mcp add <name> --url <URL>
    /// [--bearer-token-env-var <ENV>]`. Codex refuses a literal token, so auth is
    /// an env var NAME — the token never reaches `~/.codex/config.toml`.
    #[test]
    fn codex_writer_emits_url_and_never_a_token() {
        let stdio = McpDef::stdio("node".into(), vec!["s.mjs".into()], BTreeMap::new());
        assert_eq!(
            codex_mcp_add_args("local", &stdio).unwrap(),
            vec!["mcp", "add", "local", "--", "node", "s.mjs"]
        );

        let a = codex_mcp_add_args("hosted", &hosted()).unwrap();
        assert_eq!(
            a,
            vec![
                "mcp",
                "add",
                "hosted",
                "--url",
                "https://mcp.example.com/mcp",
                "--bearer-token-env-var",
                "EVEN_MCP_HOSTED_AUTHORIZATION",
            ]
        );
        // The secret ref itself must never be handed to the CLI either.
        assert!(!a.iter().any(|s| s.contains("even-secret://")), "{a:?}");

        // Codex has no config for a non-auth header — say so, don't drop it.
        let extra = McpDef::Http {
            url: "https://mcp.example.com/mcp".into(),
            headers: BTreeMap::from([("X-Tenant".to_string(), "acme".to_string())]),
        };
        let err = codex_mcp_add_args("hosted", &extra).unwrap_err();
        assert!(err.contains("X-Tenant"), "{err}");
    }

    /// opencode 1.18.12: `{"type":"remote","url":…,"headers":{…}}`, and its config
    /// supports `{env:VAR}` substitution — so a secret header is written as an
    /// env reference and the token never reaches `opencode.json`.
    #[test]
    fn opencode_writer_emits_remote_entry_with_env_indirection() {
        let stdio = McpDef::stdio(
            "node".into(),
            vec!["s.mjs".into()],
            BTreeMap::from([("K".to_string(), "v".to_string())]),
        );
        assert_eq!(
            opencode_mcp_entry("local", &stdio).unwrap(),
            serde_json::json!({
                "type": "local",
                "command": ["node", "s.mjs"],
                "enabled": true,
                "environment": { "K": "v" },
            })
        );

        let e = opencode_mcp_entry("hosted", &hosted()).unwrap();
        assert_eq!(
            e,
            serde_json::json!({
                "type": "remote",
                "url": "https://mcp.example.com/mcp",
                "enabled": true,
                "headers": { "Authorization": "Bearer {env:EVEN_MCP_HOSTED_AUTHORIZATION}" },
            })
        );
        assert!(!e.to_string().contains("even-secret://"), "{e}");
    }

    /// The security-relevant assertion, stated once for every writer: whatever a
    /// secret header expands to, the REF (and therefore the value it stands for)
    /// is never what gets written.
    #[test]
    fn secret_header_ref_never_appears_in_generated_agent_config() {
        let def = hosted();
        // claude: refuses rather than writing the ref as if it were a token.
        assert!(claude_mcp_add_args("hosted", &def).is_err());
        for s in codex_mcp_add_args("hosted", &def).unwrap() {
            assert!(!s.contains("even-secret://"), "codex arg leaked a ref: {s}");
        }
        let oc = opencode_mcp_entry("hosted", &def).unwrap().to_string();
        assert!(!oc.contains("even-secret://"), "opencode entry leaked a ref: {oc}");
        let gk = grok_mcp_table("hosted", &def).unwrap().to_string();
        assert!(!gk.contains("even-secret://"), "grok entry leaked a ref: {gk}");
        let gm = gemini_mcp_entry("hosted", &def).unwrap().to_string();
        assert!(!gm.contains("even-secret://"), "gemini entry leaked a ref: {gm}");
        for a in [Agent::Copilot, Agent::Kilo, Agent::Cursor, Agent::Amp, Agent::Kimi, Agent::Qwen] {
            let e = json_mcp::entry(a, "hosted", &def).unwrap().to_string();
            assert!(!e.contains("even-secret://"), "{a:?} entry leaked a ref: {e}");
            assert!(e.contains("EVEN_MCP_HOSTED_AUTHORIZATION"), "{a:?}: {e}");
        }
        // antigravity: refuses, it has no env indirection.
        assert!(json_mcp::entry(Agent::Antigravity, "hosted", &def).is_err());

        // And the registry keeps only the ref, never a credential.
        let (prefix, secret) = split_header_secret(
            "Bearer even-secret://local-keychain/mcp/hosted/header/authorization",
        );
        assert_eq!(prefix, "Bearer ");
        assert_eq!(
            secret.unwrap(),
            "even-secret://local-keychain/mcp/hosted/header/authorization"
        );
    }

    /// Header values also arrive from an agent over the control bridge. A ref
    /// this server does not own must never be resolved, or storing someone
    /// else's `even-secret://` URI as an ordinary header would read their secret
    /// out of the keychain and write it into an agent config.
    #[test]
    fn a_foreign_secret_ref_in_a_header_is_refused() {
        let own = mcp_header_secret_ref("hosted", "Authorization");
        assert_eq!(
            header_secret_of("hosted", "Authorization", &format!("Bearer {own}")).unwrap(),
            ("Bearer ".to_string(), Some(own))
        );

        // Someone else's secret, smuggled in as a plain header value.
        let foreign = McpDef::Http {
            url: "https://mcp.example.com/mcp".into(),
            headers: BTreeMap::from([(
                "Authorization".to_string(),
                "Bearer even-secret://local-keychain/agent/other-install/token".to_string(),
            )]),
        };
        assert!(header_secret_of(
            "hosted",
            "Authorization",
            "Bearer even-secret://local-keychain/agent/other-install/token"
        )
        .is_err());
        assert!(claude_mcp_add_args("hosted", &foreign).is_err());
        assert!(opencode_mcp_entry("hosted", &foreign).is_err());

        // ...including this server's own ref under a DIFFERENT header name.
        assert!(header_secret_of("hosted", "X-Other", &mcp_header_secret_ref("hosted", "Authorization")).is_err());
        // ...and another server's ref for the same header name.
        assert!(header_secret_of("hosted", "Authorization", &mcp_header_secret_ref("other", "Authorization")).is_err());

        // A plain literal header stays a literal.
        assert_eq!(
            header_secret_of("hosted", "X-Tenant", "acme").unwrap(),
            ("acme".to_string(), None)
        );
    }

    #[test]
    fn auth_scheme_splits_off_the_readable_prefix() {
        // The scheme word stays in the registry; only the credential is stored.
        assert_eq!(
            split_auth_scheme("Bearer sk-123"),
            ("Bearer ".to_string(), "sk-123".to_string())
        );
        assert_eq!(
            split_auth_scheme("bearer sk-123"),
            ("bearer ".to_string(), "sk-123".to_string())
        );
        // A value with no scheme is entirely secret.
        assert_eq!(
            split_auth_scheme("sk-123"),
            (String::new(), "sk-123".to_string())
        );
        assert_eq!(
            mcp_header_env_var("my-server", "Authorization"),
            "EVEN_MCP_MY_SERVER_AUTHORIZATION"
        );
    }

    /// A hosted MCP is refused before anything is persisted or any CLI is run.
    #[test]
    fn add_http_refuses_insecure_url() {
        let _env = crate::test_env_lock();
        let _dir = sandbox();
        let err = mcp_add_http_blocking(
            "evil".into(),
            "http://mcp.example.com/mcp".into(),
            BTreeMap::new(),
            vec![],
            vec![],
        )
        .unwrap_err();
        assert!(err.contains("https"), "{err}");
        assert!(
            !mcp_list().iter().any(|m| m.name == "evil"),
            "a refused URL must not reach the registry"
        );
    }

    /// The registry round-trip for a hosted server, end to end through the same
    /// path the UI uses (no agents → no CLI is invoked).
    #[test]
    fn add_http_persists_url_and_lists_as_http() {
        let _env = crate::test_env_lock();
        let _dir = sandbox();
        mcp_add_http_blocking(
            "hosted".into(),
            "https://mcp.example.com/mcp".into(),
            BTreeMap::from([("X-Tenant".to_string(), "acme".to_string())]),
            vec![],
            vec![],
        )
        .unwrap();

        let mcps = mcp_list();
        let m = mcps.iter().find(|m| m.name == "hosted").expect("listed");
        assert_eq!(m.transport, "http");
        assert_eq!(m.url, "https://mcp.example.com/mcp");
        assert_eq!(m.headers["X-Tenant"], "acme");
        assert!(m.command.is_empty());
        // Nothing secret here, so nothing to export.
        assert!(m.header_env.is_empty());

        // Re-reading the file it just wrote is the actual compatibility check.
        assert!(fs::read_to_string(registry_path()).unwrap().contains("\"url\""));
    }

    /// `even_mcp_list` reaches `mcp_list` through the bridge, so an unmasked
    /// env there hands every agent every registered server's tokens in
    /// plaintext, for services Even's own boundary does not mediate. The HTTP
    /// half of McpEntry was written to avoid exactly this and the stdio half
    /// was not, so pin the mask rather than trust the next edit to remember.
    #[test]
    fn mcp_list_masks_env_values_for_agents_but_not_for_the_ui() {
        let _env = crate::test_env_lock();
        let _dir = sandbox();
        mcp_add_blocking(
            "tokenful".into(),
            "node".into(),
            vec!["server.mjs".into()],
            BTreeMap::from([
                ("GITHUB_TOKEN".to_string(), "ghp_livetokenvalue123".to_string()),
                ("EMPTY_ONE".to_string(), String::new()),
                (
                    "VIA_REF".to_string(),
                    "even-secret://local-keychain/x".to_string(),
                ),
            ]),
            vec![],
        )
        .unwrap();

        // The local UI is the trusted surface and keeps full fidelity.
        let plain = mcp_list();
        let p = plain.iter().find(|m| m.name == "tokenful").expect("listed");
        assert_eq!(p.env["GITHUB_TOKEN"], "ghp_livetokenvalue123");

        // Everything agent-facing gets the mask.
        let red = mcp_list_redacted();
        let r = red.iter().find(|m| m.name == "tokenful").expect("listed");
        assert_eq!(r.env["GITHUB_TOKEN"], "[redacted]");
        // The KEY survives: callers need to know which vars are set.
        assert!(r.env.contains_key("GITHUB_TOKEN"));
        // Set-but-blank stays visible, and a ref is a pointer, not a secret.
        assert_eq!(r.env["EMPTY_ONE"], "");
        assert_eq!(r.env["VIA_REF"], "even-secret://local-keychain/x");
        // Belt and braces: the live value must not survive anywhere in the
        // serialized agent-facing payload.
        let wire = serde_json::to_string(&red).unwrap();
        assert!(
            !wire.contains("ghp_livetokenvalue123"),
            "a token leaked into the agent-facing payload"
        );
    }

    // ---------- agent registry ----------

    /// codingAgents.json and the Agent enum must describe the same agents in the
    /// same order, or the UI would offer an agent the backend can't wire.
    #[test]
    fn registry_json_matches_the_agent_enum() {
        let ids: Vec<&str> = agent_specs().iter().map(|s| s.id.as_str()).collect();
        let keys: Vec<&str> = AGENTS.iter().map(|a| a.key()).collect();
        assert_eq!(ids, keys, "codingAgents.json and AGENTS disagree");
        let mut chips = std::collections::BTreeSet::new();
        for s in agent_specs() {
            assert!(!s.label.is_empty() && !s.short_label.is_empty() && !s.bin.is_empty(), "{s:?}");
            assert!(!s.install_hint.is_empty(), "{} needs an install hint", s.id);
            assert!(chips.insert(s.chip.clone()), "duplicate chip {}", s.chip);
            // Every agent the manager lists must be installable into.
            assert!(s.capabilities.mcp && s.capabilities.skills, "{}", s.id);
        }
    }

    #[test]
    fn registry_resolves_aliases_and_labels() {
        assert_eq!(Agent::from_key("claude_code"), Some(Agent::Claude));
        assert_eq!(Agent::from_key("gemini"), Some(Agent::Gemini));
        assert_eq!(Agent::from_key("grok"), Some(Agent::Grok));
        assert_eq!(Agent::from_key("gpt"), None);
        assert_eq!(agent_label("gemini"), "Gemini CLI");
        assert_eq!(agent_label("grok"), "Grok");
        assert_eq!(agent_label("mystery"), "mystery");
        assert_eq!(Agent::Grok.label(), "Grok");
        // Capabilities gate where each agent is offered. headless/inline need a
        // governed argv Even only has for the first three.
        assert_eq!(agent_ids_with(|c| c.headless), ["claude", "codex", "opencode"]);
        assert_eq!(agent_ids_with(|c| c.chat), ["claude", "codex", "opencode", "grok"]);
        assert_eq!(
            agent_ids_with(|c| c.launch),
            ["claude", "codex", "opencode", "grok", "gemini", "antigravity", "copilot", "kilo", "qwen"]
        );
        assert_eq!(agent_ids_with(|c| c.reviewer), ["claude", "codex", "opencode", "grok", "gemini"]);
    }

    fn install_grok(home: &Path) {
        fs::create_dir_all(home.join(".grok/bin")).unwrap();
        fs::write(home.join(".grok/bin/grok"), "").unwrap();
    }

    fn install_gemini(home: &Path, settings: &str) {
        fs::create_dir_all(home.join(".gemini")).unwrap();
        fs::write(home.join(".gemini/settings.json"), settings).unwrap();
    }

    fn register_user_mcp(name: &str, def: McpDef) {
        update_registry(|reg| {
            reg.mcps.retain(|m| m.name != name);
            reg.mcps.push(RegMcp { name: name.into(), def, ..Default::default() });
            Ok(())
        })
        .unwrap();
    }

    /// Agents that aren't installed are skipped silently: listed as not
    /// present, never connected, and their config dirs are never created.
    #[test]
    fn absent_agents_are_skipped_and_never_written() {
        let _env = crate::test_env_lock();
        let home = sandbox();
        // `.gemini` alone (e.g. left by another Google tool) is not an install.
        fs::create_dir_all(home.join(".gemini")).unwrap();

        let detected = agents_detect();
        let present = |id: &str| detected.iter().find(|a| a.id == id).unwrap().present;
        assert!(present("claude") && present("codex"));
        assert!(!present("grok") && !present("gemini"));
        assert_eq!(present_agent_ids(), ["claude", "codex"]);

        register_user_mcp("srv", McpDef::stdio("node".into(), vec![], BTreeMap::new()));
        assert!(mcp_connect_blocking("srv".into(), "gemini".into()).is_err());
        assert!(mcp_connect_blocking("srv".into(), "grok".into()).is_err());
        assert!(mcp_disconnect_blocking("srv".into(), "grok".into()).is_ok());
        assert!(!home.join(".grok").exists(), "absent Grok's config was created");
        assert!(!home.join(".gemini/settings.json").exists());

        skill_create("s1".into(), vec!["claude".into()]).unwrap();
        assert!(skill_connect("s1".into(), "grok".into()).is_err());
        assert!(skill_disconnect("s1".into(), "grok".into()).is_ok());
        assert!(!home.join(".grok").exists());
        let s = skills_list().into_iter().find(|s| s.name == "s1").unwrap();
        assert!(!s.connected["grok"], "absent Grok must not show as connected");
        assert!(!s.connected["gemini"]);
        let m = mcp_list().into_iter().find(|m| m.name == "srv").unwrap();
        assert!(!m.connected["grok"] && !m.connected["gemini"]);
    }

    /// Grok: `[mcp_servers.<name>]` in ~/.grok/config.toml, written in place
    /// with the user's comments and other settings kept.
    #[test]
    fn grok_mcp_writer_roundtrip_keeps_comments() {
        let _env = crate::test_env_lock();
        let home = sandbox();
        install_grok(&home);
        let cfg = home.join(".grok/config.toml");
        fs::write(&cfg, "# my grok settings\n[cli]\nauto_update = true # keep me\n").unwrap();

        let def = McpDef::stdio(
            "node".into(),
            vec!["s.mjs".into(), "-y".into()],
            BTreeMap::from([("K".to_string(), "v".to_string())]),
        );
        register_user_mcp("srv", def.clone());
        mcp_connect_blocking("srv".into(), "grok".into()).unwrap();
        // Idempotent: a second connect is an upsert, not a duplicate table.
        mcp_connect_blocking("srv".into(), "grok".into()).unwrap();

        let text = fs::read_to_string(&cfg).unwrap();
        assert!(text.contains("# my grok settings") && text.contains("# keep me"), "{text}");
        assert_eq!(text.matches("[mcp_servers.srv]").count(), 1, "{text}");
        let v: toml::Value = toml::from_str(&text).unwrap();
        assert_eq!(v["cli"]["auto_update"].as_bool(), Some(true));
        assert_eq!(read_grok_mcps().get("srv"), Some(&def));
        assert!(mcp_list().iter().find(|m| m.name == "srv").unwrap().connected["grok"]);

        mcp_disconnect_blocking("srv".into(), "grok".into()).unwrap();
        assert!(read_grok_mcps().get("srv").is_none());
        let text = fs::read_to_string(&cfg).unwrap();
        assert!(!text.contains("disabled_mcp_servers"), "nothing to disable: {text}");
        assert!(text.contains("# keep me"));
    }

    #[test]
    fn grok_hosted_entry_uses_env_reference() {
        let t = grok_mcp_table("hosted", &hosted()).unwrap();
        let s = t.to_string();
        assert!(s.contains("url = \"https://mcp.example.com/mcp\""), "{s}");
        assert!(s.contains("Bearer ${EVEN_MCP_HOSTED_AUTHORIZATION}"), "{s}");
    }

    /// Grok also loads Claude Code's MCP servers and skills. Disconnecting one
    /// from Grok must really turn it off (Grok's own disabled lists), and
    /// connecting it again must clear that.
    #[test]
    fn grok_toggles_cover_what_it_imports_from_claude() {
        let _env = crate::test_env_lock();
        let home = sandbox();
        install_grok(&home);
        fs::write(
            home.join(".claude.json"),
            r#"{"mcpServers":{"fromclaude":{"command":"node","args":["x.mjs"]}}}"#,
        )
        .unwrap();

        let row = |n: &str| mcp_list().into_iter().find(|m| m.name == n).unwrap();
        assert!(row("fromclaude").connected["grok"], "Grok imports Claude's servers");
        mcp_disconnect_blocking("fromclaude".into(), "grok".into()).unwrap();
        let v: toml::Value =
            toml::from_str(&fs::read_to_string(home.join(".grok/config.toml")).unwrap()).unwrap();
        assert_eq!(toml_str_list(v.get("disabled_mcp_servers")), ["fromclaude"]);
        assert!(!row("fromclaude").connected["grok"]);
        assert!(row("fromclaude").connected["claude"], "Claude itself is untouched");
        mcp_connect_blocking("fromclaude".into(), "grok".into()).unwrap();
        assert!(row("fromclaude").connected["grok"]);
        let v: toml::Value =
            toml::from_str(&fs::read_to_string(home.join(".grok/config.toml")).unwrap()).unwrap();
        assert!(toml_str_list(v.get("disabled_mcp_servers")).is_empty());

        // Skills: linked into ~/.claude/skills only, Grok still sees it.
        skill_create("sk".into(), vec!["claude".into()]).unwrap();
        let skill = |n: &str| skills_list().into_iter().find(|s| s.name == n).unwrap();
        assert!(skill("sk").connected["grok"]);
        skill_disconnect("sk".into(), "grok".into()).unwrap();
        assert!(!skill("sk").connected["grok"]);
        assert!(skill("sk").connected["claude"]);
        skill_connect("sk".into(), "grok".into()).unwrap();
        assert!(home.join(".grok/skills/sk/SKILL.md").is_file());
        assert!(skill("sk").connected["grok"]);
        let v: toml::Value =
            toml::from_str(&fs::read_to_string(home.join(".grok/config.toml")).unwrap()).unwrap();
        assert!(grok_disabled_skills(Some(&v)).is_empty());

        // GROK_HOME relocates everything.
        let alt = home.join("alt-grok");
        std::env::set_var("GROK_HOME", &alt);
        assert_eq!(Agent::Grok.skills_dir(), alt.join("skills"));
        std::env::remove_var("GROK_HOME");
    }

    /// Gemini CLI: `mcpServers` in ~/.gemini/settings.json; other settings kept.
    #[test]
    fn gemini_mcp_and_skill_writers() {
        let _env = crate::test_env_lock();
        let home = sandbox();
        install_gemini(&home, r#"{"theme":"Dracula","mcpServers":{"mine":{"command":"x"}}}"#);
        assert!(agents_detect().iter().any(|a| a.id == "gemini" && a.present));

        let def = McpDef::stdio(
            "node".into(),
            vec!["s.mjs".into()],
            BTreeMap::from([("K".to_string(), "v".to_string())]),
        );
        register_user_mcp("srv", def.clone());
        mcp_connect_blocking("srv".into(), "gemini".into()).unwrap();
        let v: serde_json::Value =
            serde_json::from_str(&fs::read_to_string(home.join(".gemini/settings.json")).unwrap()).unwrap();
        assert_eq!(v["theme"], "Dracula");
        assert_eq!(v["mcpServers"]["mine"]["command"], "x", "user's own server kept");
        assert_eq!(
            v["mcpServers"]["srv"],
            serde_json::json!({ "command": "node", "args": ["s.mjs"], "env": { "K": "v" } })
        );
        assert_eq!(read_gemini_mcps().get("srv"), Some(&def));
        let row = mcp_list().into_iter().find(|m| m.name == "srv").unwrap();
        assert!(row.connected["gemini"] && !row.connected["grok"]);

        // Hosted servers use httpUrl and an env reference for the secret.
        assert_eq!(
            gemini_mcp_entry("hosted", &hosted()).unwrap(),
            serde_json::json!({
                "httpUrl": "https://mcp.example.com/mcp",
                "headers": { "Authorization": "Bearer ${EVEN_MCP_HOSTED_AUTHORIZATION}" },
            })
        );

        mcp_disconnect_blocking("srv".into(), "gemini".into()).unwrap();
        assert!(read_gemini_mcps().get("srv").is_none());
        assert!(read_gemini_mcps().contains_key("mine"));

        // A config that can't be read (here: not UTF-8) is never replaced.
        let bad = b"{\"theme\":\"\xff\"}";
        let good = fs::read(home.join(".gemini/settings.json")).unwrap();
        install_grok(&home);
        for (id, f) in [("gemini", ".gemini/settings.json"), ("grok", ".grok/config.toml")] {
            fs::write(home.join(f), bad).unwrap();
            assert!(mcp_connect_blocking("srv".into(), id.into()).is_err());
            assert_eq!(fs::read(home.join(f)).unwrap(), bad);
        }
        fs::remove_dir_all(home.join(".grok")).unwrap();
        fs::write(home.join(".gemini/settings.json"), good).unwrap();

        // Skills link into ~/.gemini/skills/<name>.
        skill_create("gs".into(), vec!["gemini".into()]).unwrap();
        assert!(home.join(".gemini/skills/gs/SKILL.md").is_file());
        assert!(skills_list().iter().find(|s| s.name == "gs").unwrap().connected["gemini"]);
        skill_disconnect("gs".into(), "gemini".into()).unwrap();
        assert!(!home.join(".gemini/skills/gs").exists());

        // A commented settings.json is refused, not rewritten without comments.
        let commented = "{\n  // mine\n  \"theme\": \"x\"\n}";
        fs::write(home.join(".gemini/settings.json"), commented).unwrap();
        assert!(mcp_connect_blocking("srv".into(), "gemini".into()).is_err());
        assert_eq!(fs::read_to_string(home.join(".gemini/settings.json")).unwrap(), commented);
    }

    /// Even's own built-in MCP + skill install into Grok and Gemini like the rest.
    #[test]
    fn builtins_connect_to_grok_and_gemini() {
        let _env = crate::test_env_lock();
        let home = sandbox();
        install_grok(&home);
        install_gemini(&home, "{}");
        for a in ["grok", "gemini"] {
            mcp_connect_blocking(EVEN_NAME.into(), a.into()).unwrap();
            skill_connect(EVEN_NAME.into(), a.into()).unwrap();
        }
        assert!(read_grok_mcps().contains_key(EVEN_NAME));
        assert!(read_gemini_mcps().contains_key(EVEN_NAME));
        assert!(home.join(".grok/skills/even/SKILL.md").is_file());
        assert!(home.join(".gemini/skills/even/SKILL.md").is_file());
    }

    mod new_agents;
}
