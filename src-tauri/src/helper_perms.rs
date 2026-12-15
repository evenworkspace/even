//! Helper permissions: what a helper may touch, declared up front.
//!
//! A helper is a coding agent Even starts in a pane on someone's behalf: the
//! assistant's `even_launch_agent`, an orchestrator's workers, or the user's
//! own Launch agent dialog. Before this module every helper got whatever its
//! CLI's default was, so the same request could be blocked in one engine and
//! write anywhere in another. Now every helper carries a [`HelperPerms`]:
//!
//! - `read` / `write`: folders it may read and write (`*` = anywhere),
//! - `network`: whether it may reach the internet,
//! - `shell`: whether it may run shell commands,
//! - `tools`: which Even tool groups it may use (browser, memory, Connect, ...).
//!
//! Three presets cover almost every launch ("research", "edit", "full"); the
//! assistant picks one and may override single fields, the user can widen or
//! narrow a running helper from its row in the Agents list.
//!
//! ## Enforcement
//!
//! One pure function, [`check`], decides a tool call against a permission set.
//! It is reached three ways, so every engine is covered:
//!
//! 1. Native tools (file reads and writes, shell, web) of Claude Code and Grok:
//!    the `even-gate.mjs` PreToolUse hook calls the bridge `/helper/guard`.
//!    Read tools only reach the hook through a per-run `--settings` file
//!    ([`claude_settings_json`]), so helpers with full read access pay nothing.
//! 2. Native tools of OpenCode: its Even plugin calls the same route.
//! 3. Even's own MCP tools (every engine, Codex included): the even, even-memory
//!    and even-connect servers call `/helper/guard` before running a tool.
//!
//! Agents without any of these (Gemini CLI, Antigravity, Copilot, Kilo, Qwen
//! Code) can't be checked call by call. They start in the mode that asks in
//! their pane before an edit or a command, a read-only helper starts in the
//! CLI's own read-only mode where it has one, and Even's tools are checked as
//! for every engine.
//!
//! On top of that the engines' own flags carry the coarse posture, so a
//! helper is bounded even where no hook runs: Codex gets a sandbox profile
//! (folders + network) from [`codex_args`], OpenCode a permission config from
//! [`opencode_config_json`]. Those are fixed when the engine starts, so a live
//! widen reaches Codex and OpenCode on their next resume; Claude follows live.
//!
//! A call outside the declared set does not fail silently: it becomes a
//! "scope" gate (approve once, or widen the helper's permissions for good).
//!
//! ## Bypass mode
//!
//! Bypass mode (`crate::bypass`) removes prompts, not boundaries. Under bypass
//! a scope gate is born DENIED (see `gates::admit`), the agent is told the call
//! is outside its declared permissions, and nothing is widened. Codex and
//! OpenCode keep the helper's declared profile instead of the bypass
//! "write anywhere" posture. Credential paths stay denied in every mode.

use std::collections::{BTreeSet, HashMap};
use std::path::{Component, Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// Folder entry meaning "anywhere on disk" (credential paths still excluded).
pub const ANYWHERE: &str = "*";

/// Gate kind for a call outside a helper's declared permissions.
pub const SCOPE_GATE: &str = "scope";

/// Reason recorded when bypass mode refuses to widen a helper.
pub const BYPASS_SCOPE_REASON: &str =
    "Outside this helper's declared permissions. Bypass mode skips prompts but does not widen a helper.";

/// Even tool groups, in display order: (id, short label).
pub const TOOL_GROUPS: &[(&str, &str)] = &[
    ("browser", "browser"),
    ("memory", "memory"),
    ("llms", "local models"),
    ("connect", "Connect services"),
    ("email", "send email"),
    ("computers", "computers"),
    ("docker", "Docker"),
    ("agents", "start helpers"),
    ("control", "Even settings"),
];

/// Preset ids with their label and one-line description.
pub const PRESETS: &[(&str, &str, &str)] = &[
    ("research", "Read-only research", "Reads this folder and the web. No edits, no shell."),
    ("edit", "Edit this folder", "Reads and edits this folder, runs commands, uses the web."),
    ("full", "Full access", "Anywhere on disk, shell, web and every Even tool."),
];

/// What a helper may do. Persisted on its run record (`~/.even/agents.json`).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct HelperPerms {
    /// "research" | "edit" | "full" | "custom" (a preset with changes).
    pub preset: String,
    /// Absolute folders it may read, or `["*"]`. Write folders are readable too.
    pub read: Vec<String>,
    /// Absolute folders it may write, or `["*"]`. Empty = no writes.
    pub write: Vec<String>,
    pub network: bool,
    pub shell: bool,
    /// Even tool group ids from [`TOOL_GROUPS`].
    pub tools: Vec<String>,
}

/// A permission request from the assistant, an orchestrator or the UI. Every
/// field is optional: missing fields come from the preset ("edit" by default).
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PermsRequest {
    pub preset: Option<String>,
    /// Shorthand: read AND write these folders.
    pub folders: Option<Vec<String>>,
    pub read: Option<Vec<String>>,
    pub write: Option<Vec<String>>,
    pub network: Option<bool>,
    pub shell: Option<bool>,
    pub tools: Option<Vec<String>>,
}

/// One step wider, offered by a scope gate's "Widen access".
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Widen {
    Read { folder: String },
    Write { folder: String },
    Network,
    Shell,
    Tool { group: String },
}

/// The decision for one tool call.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict {
    Allow,
    /// Outside the declared set; a human may allow it (once or by widening).
    Ask { reason: String, widen: Widen },
    /// Never allowed (credential paths).
    Deny { reason: String },
}

// ---------------------------------------------------------------- presets

fn all_groups() -> Vec<String> {
    TOOL_GROUPS.iter().map(|(g, _)| g.to_string()).collect()
}

/// A preset applied to `folder` (the helper's working folder).
pub fn preset(name: &str, folder: &str) -> Option<HelperPerms> {
    let f = normalize_folder(folder, folder);
    let basic = || vec!["browser".to_string(), "memory".to_string(), "llms".to_string()];
    Some(match name {
        "research" => HelperPerms {
            preset: "research".into(),
            read: vec![f],
            write: vec![],
            network: true,
            shell: false,
            tools: basic(),
        },
        "edit" => HelperPerms {
            preset: "edit".into(),
            read: vec![f.clone()],
            write: vec![f],
            network: true,
            shell: true,
            tools: basic(),
        },
        "full" => HelperPerms {
            preset: "full".into(),
            read: vec![ANYWHERE.into()],
            write: vec![ANYWHERE.into()],
            network: true,
            shell: true,
            tools: all_groups(),
        },
        _ => return None,
    })
}

/// The default for a helper that declared nothing.
pub const DEFAULT_PRESET: &str = "edit";

/// Permissions for a run recorded before helpers declared any (migration).
/// Orchestrators start and merge workers, so they keep full access; everyone
/// else gets "edit" over the folder it ran in, which keeps it working while
/// ending the "writes anywhere" default.
pub fn legacy(run_cwd: &str, orchestrator: bool) -> HelperPerms {
    let name = if orchestrator { "full" } else { DEFAULT_PRESET };
    preset(name, run_cwd).expect("built-in preset")
}

/// Rename `preset` to the preset it now equals, or "custom".
fn relabel(mut p: HelperPerms, folder: &str) -> HelperPerms {
    p.read = dedup_folders(p.read);
    p.write = dedup_folders(p.write);
    p.tools = {
        let set: BTreeSet<String> = p.tools.into_iter().collect();
        TOOL_GROUPS.iter().map(|(g, _)| g.to_string()).filter(|g| set.contains(g)).collect()
    };
    p.preset = "custom".into();
    for (name, _, _) in PRESETS {
        if let Some(mut cand) = preset(name, folder) {
            cand.preset = "custom".into();
            if cand == p {
                p.preset = (*name).to_string();
                break;
            }
        }
    }
    p
}

fn dedup_folders(v: Vec<String>) -> Vec<String> {
    if v.iter().any(|f| f == ANYWHERE) {
        return vec![ANYWHERE.into()];
    }
    let mut out: Vec<String> = Vec::new();
    for f in v {
        if !out.contains(&f) {
            out.push(f);
        }
    }
    out
}

/// Resolve a request into a full permission set for a helper working in
/// `folder`. Relative folders resolve against it, `~` against home.
pub fn resolve(req: &PermsRequest, folder: &str) -> Result<HelperPerms, String> {
    let name = req.preset.as_deref().map(str::trim).filter(|s| !s.is_empty()).unwrap_or(DEFAULT_PRESET);
    let name = if name == "custom" { DEFAULT_PRESET } else { name };
    let mut p = preset(name, folder).ok_or_else(|| {
        format!(
            "unknown permission preset '{name}'. Use one of: {}",
            PRESETS.iter().map(|(n, _, _)| *n).collect::<Vec<_>>().join(", ")
        )
    })?;
    let norm = |v: &Vec<String>| v.iter().map(|f| normalize_folder(f, folder)).collect::<Vec<_>>();
    if let Some(f) = &req.folders {
        p.read = norm(f);
        p.write = norm(f);
    }
    if let Some(r) = &req.read {
        p.read = norm(r);
    }
    if let Some(w) = &req.write {
        p.write = norm(w);
    }
    if let Some(n) = req.network {
        p.network = n;
    }
    if let Some(s) = req.shell {
        p.shell = s;
    }
    if let Some(t) = &req.tools {
        let known: BTreeSet<&str> = TOOL_GROUPS.iter().map(|(g, _)| *g).collect();
        let mut tools = Vec::new();
        for g in t {
            let g = g.trim().to_ascii_lowercase();
            if g == "all" || g == ANYWHERE {
                tools = all_groups();
                break;
            }
            if !known.contains(g.as_str()) {
                return Err(format!(
                    "unknown tool group '{g}'. Use any of: {}",
                    TOOL_GROUPS.iter().map(|(g, _)| *g).collect::<Vec<_>>().join(", ")
                ));
            }
            tools.push(g);
        }
        p.tools = tools;
    }
    Ok(relabel(p, folder))
}

/// Apply one widening step.
pub fn widen(p: &HelperPerms, w: &Widen, folder: &str) -> HelperPerms {
    let mut n = p.clone();
    match w {
        Widen::Read { folder: f } => {
            if !n.read.iter().any(|x| x == ANYWHERE) {
                n.read.push(normalize_folder(f, folder));
            }
        }
        Widen::Write { folder: f } => {
            if !n.write.iter().any(|x| x == ANYWHERE) {
                n.write.push(normalize_folder(f, folder));
            }
        }
        Widen::Network => n.network = true,
        Widen::Shell => n.shell = true,
        Widen::Tool { group } => {
            if !n.tools.contains(group) {
                n.tools.push(group.clone());
            }
        }
    }
    relabel(n, folder)
}

/// Cap a helper started by another helper to what the parent itself may do:
/// a helper can delegate its access, never mint more. Folders survive only
/// where they sit inside one of the parent's (a child asking for "anywhere"
/// gets the parent's folders); switches and tool groups intersect.
///
/// `fresh_worktree`: the child runs in a git worktree Even just made for it
/// (a new branch of a repo). A parent that may write somewhere may hand such
/// a worker its own worktree: that is a fresh copy, not the parent's files.
pub fn cap(child: &HelperPerms, parent: &HelperPerms, folder: &str, fresh_worktree: bool) -> HelperPerms {
    let cap_folders = |c: &[String], p: &[String]| -> Vec<String> {
        if p.iter().any(|f| f == ANYWHERE) {
            return c.to_vec();
        }
        if c.iter().any(|f| f == ANYWHERE) {
            return p.to_vec();
        }
        c.iter().filter(|f| p.iter().any(|pf| within(f, pf))).cloned().collect()
    };
    // The parent's readable set includes what it may write.
    let parent_read: Vec<String> = parent.read.iter().chain(parent.write.iter()).cloned().collect();
    let mut n = HelperPerms {
        preset: child.preset.clone(),
        read: cap_folders(&child.read, &parent_read),
        write: cap_folders(&child.write, &parent.write),
        network: child.network && parent.network,
        shell: child.shell && parent.shell,
        tools: child.tools.iter().filter(|t| parent.tools.contains(t)).cloned().collect(),
    };
    let own = normalize_folder(folder, folder);
    if fresh_worktree && !parent.write.is_empty() {
        if child.write.iter().any(|f| within(&own, f)) && !n.write.iter().any(|f| within(&own, f)) {
            n.write.push(own.clone());
        }
        if child.read.iter().any(|f| within(&own, f)) && !n.read.iter().any(|f| within(&own, f)) {
            n.read.push(own);
        }
    }
    relabel(n, folder)
}

// ---------------------------------------------------------------- display

fn home() -> Option<String> {
    crate::home_var().ok()
}

fn short_folder(f: &str, run_cwd: &str) -> String {
    if f == ANYWHERE {
        return "anywhere".into();
    }
    if f == normalize_folder(run_cwd, run_cwd) {
        return "this folder".into();
    }
    if let Some(h) = home() {
        if let Some(rest) = f.strip_prefix(&h) {
            return format!("~{rest}");
        }
    }
    f.to_string()
}

fn folders_phrase(v: &[String], run_cwd: &str) -> String {
    match v.len() {
        0 => "nothing".into(),
        1 => short_folder(&v[0], run_cwd),
        n => format!("{n} folders"),
    }
}

/// One compact line for a helper's card, e.g.
/// "Edit this folder · web · shell · browser, memory, local models".
pub fn summary(p: &HelperPerms, run_cwd: &str) -> String {
    if p.preset == "full" {
        return "Full access".into();
    }
    let mut parts: Vec<String> = Vec::new();
    match p.preset.as_str() {
        "research" => parts.push("Read-only research".into()),
        "edit" => parts.push("Edit this folder".into()),
        _ => {
            if p.write.is_empty() {
                parts.push(format!("Reads {}", folders_phrase(&p.read, run_cwd)));
            } else {
                parts.push(format!("Edits {}", folders_phrase(&p.write, run_cwd)));
            }
        }
    }
    parts.push(if p.network { "web" } else { "no web" }.into());
    parts.push(if p.shell { "shell" } else { "no shell" }.into());
    let labels: Vec<&str> = TOOL_GROUPS
        .iter()
        .filter(|(g, _)| p.tools.iter().any(|t| t == g))
        .map(|(_, l)| *l)
        .collect();
    parts.push(if labels.is_empty() {
        "no Even tools".into()
    } else if labels.len() > 3 {
        format!("{} Even tools", labels.len())
    } else {
        labels.join(", ")
    });
    parts.join(" · ")
}

/// A paragraph for the helper's briefing, so it knows its bounds up front
/// instead of discovering them one denial at a time.
pub fn briefing(p: &HelperPerms, run_cwd: &str) -> String {
    let list = |v: &[String]| {
        if v.is_empty() {
            "none".to_string()
        } else {
            v.iter().map(|f| short_folder(f, run_cwd)).collect::<Vec<_>>().join(", ")
        }
    };
    let tools: Vec<&str> = TOOL_GROUPS
        .iter()
        .filter(|(g, _)| p.tools.iter().any(|t| t == g))
        .map(|(_, l)| *l)
        .collect();
    format!(
        "## Your permissions\n\
         Even set these when it started you. Stay inside them; anything outside needs the \
         user's approval, so ask only when the task truly needs it.\n\
         - Read: {}\n- Write: {}\n- Web: {}\n- Shell commands: {}\n- Even tools: {}\n\
         Stored passwords and API keys stay inside Even and are never given to you. To use one, \
         call even_secret_request (Even makes the API call and fills the key in), \
         even_login_fill (Even types a saved login into a browser tab), or an Even Connect tool. \
         Never ask the user to paste a key into the chat.\n\n",
        list(&p.read),
        if p.write.is_empty() { "none".to_string() } else { list(&p.write) },
        if p.network { "yes" } else { "no" },
        if p.shell { "yes" } else { "no" },
        if tools.is_empty() { "none".to_string() } else { tools.join(", ") },
    )
}

// ---------------------------------------------------------------- paths

/// Lexically normalize a folder: `~` -> home, relative -> `base`, `.`/`..`
/// folded, trailing slash dropped. `*` and "anywhere" stay `*`.
pub fn normalize_folder(f: &str, base: &str) -> String {
    let t = f.trim();
    if t == ANYWHERE || t.eq_ignore_ascii_case("anywhere") {
        return ANYWHERE.into();
    }
    let joined: PathBuf = if t.is_empty() || t == "." {
        PathBuf::from(base)
    } else if t == "~" {
        PathBuf::from(home().unwrap_or_default())
    } else if let Some(rest) = t.strip_prefix("~/") {
        PathBuf::from(home().unwrap_or_default()).join(rest)
    } else if Path::new(t).is_absolute() {
        PathBuf::from(t)
    } else {
        PathBuf::from(base).join(t)
    };
    lexical(&joined)
}

fn lexical(p: &Path) -> String {
    let mut out = PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    let s = out.to_string_lossy().to_string();
    if s.len() > 1 {
        s.trim_end_matches(['/', '\\']).to_string()
    } else {
        s
    }
}

fn canonical(p: &str) -> Option<String> {
    // The path may not exist yet (a file being created): canonicalize the
    // nearest existing ancestor and re-append the rest.
    let path = Path::new(p);
    let mut existing = path;
    let mut tail: Vec<&std::ffi::OsStr> = Vec::new();
    loop {
        if let Ok(c) = std::fs::canonicalize(existing) {
            let mut c = c;
            for t in tail.iter().rev() {
                c.push(t);
            }
            return Some(c.to_string_lossy().to_string());
        }
        tail.push(existing.file_name()?);
        existing = existing.parent()?;
    }
}

/// True when `path` lies inside `folder` (component-wise, symlinks resolved
/// when the paths exist, so /tmp and /private/tmp agree).
pub fn within(path: &str, folder: &str) -> bool {
    if folder == ANYWHERE {
        return true;
    }
    if Path::new(path).starts_with(folder) {
        return true;
    }
    match (canonical(path), canonical(folder)) {
        (Some(p), Some(f)) => Path::new(&p).starts_with(&f),
        _ => false,
    }
}

/// Folders every helper may read and write regardless of its set: temp
/// space, its own run folder, and Claude Code's plan files.
fn scratch_folders(run_id: &str) -> Vec<String> {
    let mut v = vec![
        lexical(&std::env::temp_dir()),
        "/tmp".to_string(),
        "/private/tmp".to_string(),
    ];
    if let Some(h) = home() {
        if !run_id.is_empty() {
            v.push(format!("{h}/.even/runs/{run_id}"));
        }
        v.push(format!("{h}/.claude/plans"));
    }
    v
}

/// Credential locations no helper may read or write, whatever its set says.
/// Mirrors `even_agents::policy::SENSITIVE_PATHS`, plus Even's own secret
/// stores.
pub fn sensitive_path(path: &str) -> bool {
    let p = Path::new(path);
    let names: Vec<String> = p
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().to_string()),
            _ => None,
        })
        .collect();
    let file = names.last().map(String::as_str).unwrap_or("");
    if names.iter().any(|n| n == ".ssh" || n == ".aws" || n == ".gnupg") {
        return true;
    }
    if file == ".env" || file.starts_with(".env.") || file == ".git-credentials" || file == ".netrc" {
        return true;
    }
    if let Some(h) = home() {
        for secret in [
            ".even/connect/secrets.json",
            ".even/bridge.json",
            ".even/bridge.dev.json",
        ] {
            if Path::new(path) == Path::new(&h).join(secret) {
                return true;
            }
        }
    }
    false
}

fn can_read(p: &HelperPerms, path: &str, run_id: &str) -> bool {
    p.read.iter().chain(p.write.iter()).any(|f| within(path, f))
        || scratch_folders(run_id).iter().any(|f| within(path, f))
}

fn can_write(p: &HelperPerms, path: &str, run_id: &str) -> bool {
    p.write.iter().any(|f| within(path, f)) || scratch_folders(run_id).iter().any(|f| within(path, f))
}

/// The folder to offer when widening for `path`: the path itself when it is
/// an existing folder, else its parent.
fn folder_for(path: &str) -> String {
    let p = Path::new(path);
    if p.is_dir() {
        return lexical(p);
    }
    p.parent().map(lexical).unwrap_or_else(|| path.to_string())
}

// ---------------------------------------------------------------- tools

/// Native tool names across engines, folded onto Claude Code's.
fn native_tool(tool: &str) -> &str {
    match tool {
        "read" | "Read" | "NotebookRead" | "view" | "read_file" | "hashline_read" => "Read",
        "write" | "Write" | "create" | "write_file" | "create_file" => "Write",
        "edit" | "Edit" | "MultiEdit" | "multiedit" | "patch" | "apply_patch" | "NotebookEdit"
        // Grok's own names, native and Cursor-style.
        | "search_replace" | "hashline_edit" | "StrReplace" | "EditNotebook" | "delete_file" => "Edit",
        "list" | "ls" | "LS" | "list_dir" => "LS",
        "glob" | "Glob" => "Glob",
        "grep" | "Grep" => "Grep",
        "bash" | "Bash" | "shell" | "Shell" | "run_terminal_command" => "Bash",
        "webfetch" | "WebFetch" | "fetch" | "web_fetch" => "WebFetch",
        "websearch" | "WebSearch" | "web_search" => "WebSearch",
        other => other,
    }
}

/// The Even tool group an MCP tool belongs to. `None` = always available
/// (workspace awareness, to-dos, the clipboard, asking the assistant).
pub fn tool_group(server: &str, tool: &str) -> Option<&'static str> {
    match server {
        "even-memory" => Some(match tool {
            "memory_recall" | "memory_search" | "memory_status" => "memory",
            // Writes are the assistant's alone; for a helper they are settings.
            _ => "control",
        }),
        "even-connect" => Some(if is_message_send(tool) { "email" } else { "connect" }),
        "even" => {
            let t = tool;
            if t.starts_with("browser_")
                || t.starts_with("app_")
                || t == "even_login_fill"
                || t.starts_with("even_card_")
                || t == "even_totp_fill"
                || t == "even_totp_save"
                || t == "even_identity_fill"
                || t == "even_vault_list"
            {
                Some("browser")
            } else if t.starts_with("even_computer_") {
                Some("computers")
            } else if t.starts_with("even_docker_") {
                Some("docker")
            } else if t.starts_with("even_llm_") {
                Some("llms")
            } else if t == "even_secret_request" || t == "even_secret_list" {
                Some("connect")
            } else if t == "even_launch_agent"
                || t == "even_agent_invoke"
                || t.starts_with("even_agent_tab_")
                || t == "even_agent_package"
            {
                Some("agents")
            } else if t.starts_with("even_skill_")
                || t.starts_with("even_mcp_")
                || t.starts_with("even_integration")
                || t.starts_with("even_github_")
                || t.starts_with("even_ui_")
                || t == "even_command"
                || t == "even_run_in_pane"
                || (t.starts_with("ea_") && t != "ea_guide" && t != "ea_guide_targets")
            {
                Some("control")
            } else {
                None
            }
        }
        _ => None,
    }
}

/// Connect tools that send a message to someone (email, chat, SMS).
fn is_message_send(tool: &str) -> bool {
    let t = tool.to_ascii_lowercase();
    let words: Vec<&str> = t.split(['_', '-', '.']).collect();
    words.iter().any(|w| matches!(*w, "send" | "reply" | "forward" | "sendmessage" | "postmessage"))
        || t.contains("send_email")
        || t.contains("post_message")
}

fn input_path(input: &Value) -> Option<String> {
    for k in ["file_path", "filePath", "notebook_path", "path", "target_file", "target_directory", "target_notebook"] {
        if let Some(s) = input.get(k).and_then(|v| v.as_str()) {
            if !s.trim().is_empty() {
                return Some(s.trim().to_string());
            }
        }
    }
    None
}

/// The non-glob leading part of a glob pattern ("/a/b/**/*.rs" -> "/a/b").
fn glob_root(pattern: &str) -> Option<String> {
    if !Path::new(pattern).is_absolute() && !pattern.starts_with("~/") {
        return None;
    }
    let mut out: Vec<&str> = Vec::new();
    for part in pattern.split('/') {
        if part.contains(['*', '?', '[', '{']) {
            break;
        }
        out.push(part);
    }
    Some(out.join("/")).filter(|s| !s.is_empty())
}

fn resolve_path(p: &str, base: &str) -> String {
    normalize_folder(p, base)
}

// --- shell heuristics. The engines' sandboxes (Codex, OpenCode) are the hard
// boundary for shell writes; for Claude these catch the plain cases a helper
// actually types (an explicit path outside its folders, a download).

static NET_RE: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
fn net_re() -> &'static regex::Regex {
    NET_RE.get_or_init(|| {
        regex::Regex::new(
            r"(?x)
            \b(?:curl|wget|ssh|scp|sftp|rsync|nc|ncat|telnet|ftp|http|httpie|aria2c)\b
            | \bgit\s+(?:push|pull|fetch|clone|ls-remote)\b
            | \b(?:npm|pnpm|yarn|bun)\s+(?:i|install|add|publish|update|upgrade|dlx)\b
            | \bnpx\b
            | \bpip3?\s+install\b | \buv\s+(?:pip|add|sync)\b
            | \bcargo\s+(?:install|publish|update|fetch)\b
            | \bbrew\s+(?:install|upgrade|update)\b
            | \bgo\s+(?:get|install)\b
            | \bdocker\s+(?:pull|push|login)\b
            | \bgh\s
            ",
        )
        .expect("valid regex")
    })
}

fn is_local_only(cmd: &str) -> bool {
    // Every URL points at this machine (the Even bridge, a dev server).
    let urls: Vec<&str> = cmd
        .split(|c: char| c.is_whitespace() || c == '"' || c == '\'')
        .filter(|w| w.starts_with("http://") || w.starts_with("https://"))
        .collect();
    !urls.is_empty()
        && urls.iter().all(|u| {
            let rest = u.split_once("://").map(|(_, r)| r).unwrap_or("");
            rest.starts_with("127.0.0.1") || rest.starts_with("localhost") || rest.starts_with("[::1]")
        })
}

fn needs_network(cmd: &str) -> bool {
    if cmd.contains("$EVEN_BROWSER_URL") || cmd.contains("${EVEN_BROWSER_URL}") {
        return false;
    }
    let has_url = cmd.contains("http://") || cmd.contains("https://");
    (net_re().is_match(cmd) || has_url) && !is_local_only(cmd)
}

/// Paths a shell command visibly writes: redirect targets and the path
/// arguments of file-changing commands. Relative paths resolve against `cwd`.
fn shell_write_targets(cmd: &str, cwd: &str) -> Vec<String> {
    const WRITERS: &[&str] = &[
        "rm", "rmdir", "mv", "cp", "touch", "mkdir", "tee", "ln", "chmod", "chown", "truncate",
        "install", "rsync", "unlink", "dd",
    ];
    let mut out = Vec::new();
    for segment in cmd.split(['|', ';', '&', '\n']) {
        let words: Vec<&str> = segment.split_whitespace().collect();
        let mut i = 0;
        let mut cmd_word: Option<&str> = None;
        while i < words.len() {
            let w = words[i].trim_matches(|c| c == '"' || c == '\'');
            if cmd_word.is_none() && !w.contains('=') {
                cmd_word = Some(w.rsplit('/').next().unwrap_or(w));
            }
            // Redirects: `> file`, `>> file`, `>file`, `2> file` (not `>&2`).
            let redirect = w.trim_start_matches(|c: char| c.is_ascii_digit());
            if let Some(rest) = redirect.strip_prefix(">>").or_else(|| redirect.strip_prefix('>')) {
                if rest.starts_with('&') {
                    i += 1;
                    continue;
                }
                let target = if rest.is_empty() {
                    i += 1;
                    words.get(i).map(|s| s.trim_matches(|c| c == '"' || c == '\'')).unwrap_or("")
                } else {
                    rest
                };
                if !target.is_empty() && target != "/dev/null" && !target.starts_with("/dev/") {
                    out.push(resolve_path(target, cwd));
                }
            } else if let Some(of) = w.strip_prefix("of=") {
                out.push(resolve_path(of, cwd));
            }
            i += 1;
        }
        if let Some(c) = cmd_word {
            if WRITERS.contains(&c) {
                for w in words.iter().skip(1) {
                    let w = w.trim_matches(|c| c == '"' || c == '\'');
                    if w.starts_with('-') || w.starts_with('>') || w.is_empty() {
                        continue;
                    }
                    if w.starts_with('/') || w.starts_with("~/") || w.starts_with("..") {
                        out.push(resolve_path(w, cwd));
                    }
                }
            }
        }
    }
    out
}

/// Decide one tool call. `cwd` is where the call runs (the hook's cwd), or
/// empty for the helper's own folder. Pure apart from path canonicalization.
pub fn check(p: &HelperPerms, run_cwd: &str, run_id: &str, tool: &str, input: &Value, cwd: &str) -> Verdict {
    let base = if cwd.trim().is_empty() { run_cwd } else { cwd };

    // Even MCP tools: by group.
    if let Some(rest) = tool.strip_prefix("mcp__") {
        let (server, name) = rest.split_once("__").unwrap_or((rest, ""));
        return match tool_group(server, name) {
            Some(g) if !p.tools.iter().any(|t| t == g) => {
                let label = TOOL_GROUPS.iter().find(|(id, _)| *id == g).map(|(_, l)| *l).unwrap_or(g);
                Verdict::Ask {
                    reason: format!("Wants to use {label} ({name}), which this helper was not given."),
                    widen: Widen::Tool { group: g.to_string() },
                }
            }
            _ => Verdict::Allow,
        };
    }

    match native_tool(tool) {
        t @ ("Read" | "LS" | "Glob" | "Grep") => {
            let path = match t {
                "Glob" => input
                    .get("path")
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .or_else(|| input.get("pattern").and_then(|v| v.as_str()).and_then(glob_root)),
                _ => input_path(input),
            }
            .map(|s| resolve_path(&s, base))
            .unwrap_or_else(|| lexical(Path::new(base)));
            if sensitive_path(&path) {
                return Verdict::Deny { reason: format!("{path} holds credentials; helpers never read it.") };
            }
            if can_read(p, &path, run_id) {
                Verdict::Allow
            } else {
                Verdict::Ask {
                    reason: format!("Wants to read {path}, outside the folders it may read."),
                    widen: Widen::Read { folder: folder_for(&path) },
                }
            }
        }
        "Write" | "Edit" => {
            let Some(raw) = input_path(input) else { return Verdict::Allow };
            let path = resolve_path(&raw, base);
            if sensitive_path(&path) {
                return Verdict::Deny { reason: format!("{path} holds credentials; helpers never change it.") };
            }
            if can_write(p, &path, run_id) {
                Verdict::Allow
            } else {
                Verdict::Ask {
                    reason: if p.write.is_empty() {
                        format!("Wants to change {path}, but this helper is read-only.")
                    } else {
                        format!("Wants to change {path}, outside the folders it may edit.")
                    },
                    widen: Widen::Write { folder: folder_for(&path) },
                }
            }
        }
        "Bash" => {
            let command = input.get("command").and_then(|v| v.as_str()).unwrap_or("");
            if !p.shell {
                return Verdict::Ask {
                    reason: "Wants to run a shell command, which this helper was not allowed.".into(),
                    widen: Widen::Shell,
                };
            }
            if !p.network && needs_network(command) {
                return Verdict::Ask {
                    reason: "Wants to reach the internet from the shell, which this helper was not allowed.".into(),
                    widen: Widen::Network,
                };
            }
            for target in shell_write_targets(command, base) {
                if sensitive_path(&target) {
                    return Verdict::Deny { reason: format!("{target} holds credentials; helpers never change it.") };
                }
                if !can_write(p, &target, run_id) {
                    return Verdict::Ask {
                        reason: format!("Wants to change {target}, outside the folders it may edit."),
                        widen: Widen::Write { folder: folder_for(&target) },
                    };
                }
            }
            Verdict::Allow
        }
        "WebFetch" | "WebSearch" => {
            if p.network {
                Verdict::Allow
            } else {
                Verdict::Ask {
                    reason: "Wants to use the web, which this helper was not allowed.".into(),
                    widen: Widen::Network,
                }
            }
        }
        _ => Verdict::Allow,
    }
}

// ---------------------------------------------------------------- engines

/// A per-run Claude Code settings file (passed with `--settings`) that routes
/// read tools through the Even hook, so a helper with a scoped read set is
/// checked on reads too. `None` when reads are unrestricted (no extra hook,
/// no per-read cost). Merges with the user's settings: Claude Code runs the
/// hooks of every settings source.
pub fn claude_settings_json(p: &HelperPerms, hook_command: &str) -> Option<String> {
    if p.read.iter().any(|f| f == ANYWHERE) {
        return None;
    }
    let timeout = crate::gates::timeout_ms() / 1000 + 60;
    Some(
        json!({
            "hooks": {
                "PreToolUse": [{
                    "matcher": "Read|Glob|Grep|LS|NotebookRead",
                    "hooks": [{ "type": "command", "command": hook_command, "timeout": timeout }]
                }]
            }
        })
        .to_string(),
    )
}

fn writes_folder(p: &HelperPerms, folder: &str) -> bool {
    p.write.iter().any(|f| within(folder, f))
}

/// Codex `-c` args: a permission profile whose base is the workspace when the
/// helper may write its folder (else read-only), extra write folders as
/// profile entries, network on or off, credential paths denied. Codex runs no
/// hooks, so this sandbox is its boundary for files and network; Even tools
/// are still checked by the Even MCP servers. Shell cannot be switched off in
/// Codex; its commands run inside this same sandbox.
pub fn codex_args(p: &HelperPerms, run_cwd: &str) -> Vec<String> {
    let profile = "even-run";
    let anywhere = p.write.iter().any(|f| f == ANYWHERE);
    let base = if anywhere || writes_folder(p, run_cwd) { ":workspace" } else { ":read-only" };
    let extra: Vec<String> = if anywhere {
        vec!["/".to_string()]
    } else {
        p.write.iter().filter(|f| !within(f, run_cwd)).cloned().collect()
    };
    let mut args = Vec::new();
    let mut push = |k: String, v: String| {
        args.push("-c".to_string());
        args.push(format!("{k}={v}"));
    };
    push("default_permissions".into(), format!("\"{profile}\""));
    push(format!("permissions.{profile}.extends"), format!("\"{base}\""));
    push(
        format!("permissions.{profile}.filesystem"),
        crate::even_agents::policy::codex_filesystem_table_pub(&extra),
    );
    push(format!("permissions.{profile}.network.enabled"), p.network.to_string());
    push("approval_policy".into(), "\"never\"".into());
    args
}

/// OpenCode's inline permission config. Coarse switches live here (edits,
/// shell, web); folder scope is checked live by the Even plugin through
/// `/helper/guard`. Credential paths are denied last so nothing overrides them.
pub fn opencode_config_json(p: &HelperPerms) -> String {
    let creds: Vec<String> = crate::even_agents::policy::SENSITIVE_PATHS
        .iter()
        .map(|s| format!("{}:\"deny\"", serde_json::to_string(s).unwrap_or_default()))
        .collect();
    let creds = creds.join(",");
    let allow = |b: bool| if b { "\"allow\"" } else { "\"deny\"" };
    let edit = if p.write.is_empty() {
        "\"deny\"".to_string()
    } else {
        format!("{{\"*\":\"allow\",{creds}}}")
    };
    format!(
        "{{\"$schema\":\"https://opencode.ai/config.json\",\"permission\":{{\"*\":\"allow\",\
         \"read\":{{\"*\":\"allow\",{creds}}},\"edit\":{edit},\
         \"grep\":{grep},\"bash\":{bash},\"webfetch\":{web},\"websearch\":{web},\
         \"external_directory\":\"allow\"}}}}",
        // grep matches a regex, not a path, so it can reach a credential
        // file; it is only as open as the shell (which could grep anyway).
        grep = allow(p.shell),
        bash = allow(p.shell),
        web = allow(p.network),
    )
}

// ---------------------------------------------------------------- live state

/// Scope gates waiting on a human: gate id -> (run id, widening on "always").
fn pending() -> &'static Mutex<HashMap<String, (String, Widen)>> {
    static P: std::sync::OnceLock<Mutex<HashMap<String, (String, Widen)>>> = std::sync::OnceLock::new();
    P.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Per-run bridge credentials for helpers, so the bridge knows which helper is
/// calling (memory reads are granted per helper). Minted when the helper's
/// pane starts, revoked when its run stops.
fn tokens() -> &'static Mutex<HashMap<String, crate::even_agents::run_tokens::RunToken>> {
    static T: std::sync::OnceLock<Mutex<HashMap<String, crate::even_agents::run_tokens::RunToken>>> =
        std::sync::OnceLock::new();
    T.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Install-id form a helper's run token resolves to at the bridge.
pub const HELPER_INSTALL_PREFIX: &str = "helper:";

pub(crate) fn revoke_token(run_id: &str) {
    tokens().lock().unwrap_or_else(|e| e.into_inner()).remove(run_id);
}

/// Env changes for a pane's shell: `(remove, set)`. Empty for panes that are
/// not helpers. Removes secrets inherited from Even's own environment and adds
/// the helper's bridge credential.
pub(crate) fn pty_env_for_pane(app: &tauri::AppHandle, pane_id: &str) -> (Vec<String>, Vec<(String, String)>) {
    // After a restart a helper's run reads as ended until its pane takes it
    // back, but the shell it comes back in starts before that.
    let run = crate::agent_run::run_of_pane(app, pane_id).or_else(|| {
        crate::resume_panes::will_reopen_agent(pane_id)
            .then(|| crate::agent_run::helper_to_reopen(app, pane_id))
            .flatten()
    });
    let Some((run_id, agent_id)) = run else {
        return (Vec::new(), Vec::new());
    };
    let remove = crate::secret_guard::helper_env_strip(&agent_id, std::env::vars());
    let mut set = Vec::new();
    let mut map = tokens().lock().unwrap_or_else(|e| e.into_inner());
    if !map.contains_key(&run_id) {
        if let Ok(t) = crate::even_agents::run_tokens::mint(&format!("{HELPER_INSTALL_PREFIX}{run_id}")) {
            map.insert(run_id.clone(), t);
        }
    }
    if let Some(t) = map.get(&run_id) {
        set.push((crate::even_agents::run_tokens::TOKEN_ENV.to_string(), t.value().to_string()));
    }
    (remove, set)
}

/// The helper's permissions when `install_id` is a helper's bridge identity.
pub(crate) fn perms_for_install(app: &tauri::AppHandle, install_id: &str) -> Option<HelperPerms> {
    let run_id = install_id.strip_prefix(HELPER_INSTALL_PREFIX)?;
    crate::agent_run::perms_of(app, run_id).map(|(p, _)| p)
}

fn command_text(tool: &str, input: &Value) -> String {
    if let Some(c) = input.get("command").and_then(|v| v.as_str()) {
        return c.to_string();
    }
    if let Some(p) = input_path(input) {
        return format!("{tool} {p}");
    }
    let mut s = input.to_string();
    if s.len() > 600 {
        let mut cut = 600;
        while !s.is_char_boundary(cut) {
            cut -= 1;
        }
        s.truncate(cut);
    }
    format!("{tool} {s}")
}

/// The `/helper/guard` route: decide a helper's tool call, asking the human
/// when it is outside the declared set. Blocks until decided (the bridge is
/// thread-per-request). `decision` is "allow" | "deny" | "none" (not a helper).
pub(crate) fn guard(app: &tauri::AppHandle, run_id: &str, identity: &str, tool: &str, input: &Value, cwd: &str) -> Value {
    let Some((perms, run_cwd)) = crate::agent_run::perms_of(app, run_id) else {
        return json!({ "ok": true, "decision": "none" });
    };
    match check(&perms, &run_cwd, run_id, tool, input, cwd) {
        Verdict::Allow => json!({ "ok": true, "decision": "allow" }),
        Verdict::Deny { reason } => json!({ "ok": true, "decision": "deny", "reason": reason }),
        Verdict::Ask { reason, widen } => {
            let detail = crate::secret_guard::scrub(&command_text(tool, input));
            let gate_id = crate::gates::register(
                app,
                run_id,
                identity,
                tool,
                &detail,
                &reason,
                if cwd.is_empty() { &run_cwd } else { cwd },
                SCOPE_GATE,
            );
            pending()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(gate_id.clone(), (run_id.to_string(), widen));
            let deadline = std::time::Instant::now() + std::time::Duration::from_millis(crate::gates::timeout_ms());
            loop {
                let p = crate::gates::poll(app, &gate_id);
                if p.decided {
                    pending().lock().unwrap_or_else(|e| e.into_inner()).remove(&gate_id);
                    return if p.approved {
                        // `asked`: a human approved this exact call, so the
                        // hook skips its own risky-command card.
                        json!({ "ok": true, "decision": "allow", "asked": true })
                    } else {
                        json!({
                            "ok": true, "decision": "deny",
                            "reason": format!(
                                "{reason} Not allowed: {}. Work within your permissions, or tell the user what access you need and why.",
                                if p.reason.is_empty() { "denied in Even" } else { &p.reason }
                            ),
                        })
                    };
                }
                if std::time::Instant::now() >= deadline {
                    crate::gates::expire(app, &gate_id);
                    pending().lock().unwrap_or_else(|e| e.into_inner()).remove(&gate_id);
                    return json!({ "ok": true, "decision": "deny", "reason": "No one answered the approval in time." });
                }
                std::thread::sleep(std::time::Duration::from_millis(250));
            }
        }
    }
}

/// A scope gate was decided. "Always" widens the helper's permissions so the
/// same kind of call never asks again.
pub(crate) fn on_scope_decided(app: &tauri::AppHandle, gate_id: &str, approved: bool, always: bool) {
    let entry = pending().lock().unwrap_or_else(|e| e.into_inner()).get(gate_id).cloned();
    let Some((run_id, w)) = entry else { return };
    if !(approved && always) {
        return;
    }
    if let Some((p, run_cwd)) = crate::agent_run::perms_of(app, &run_id) {
        let next = widen(&p, &w, &run_cwd);
        crate::agent_run::store_perms(app, &run_id, next);
        crate::even_agents::audit::note_agent_run(
            "perms_widened", &run_id, None, Some(&run_cwd), Some(&format!("{w:?}")), crate::gates::now_ms(),
        );
    }
}

// ---------------------------------------------------------------- commands

#[derive(Serialize)]
pub struct CatalogEntry {
    id: &'static str,
    label: &'static str,
    description: &'static str,
}

#[derive(Serialize)]
pub struct Catalog {
    presets: Vec<CatalogEntry>,
    groups: Vec<CatalogEntry>,
}

/// Presets and tool groups, for the launch dialog and the permissions editor.
#[tauri::command]
pub fn helper_perms_catalog() -> Catalog {
    Catalog {
        presets: PRESETS.iter().map(|(id, label, d)| CatalogEntry { id, label, description: d }).collect(),
        groups: TOOL_GROUPS.iter().map(|(id, label)| CatalogEntry { id, label, description: "" }).collect(),
    }
}

/// Widen or narrow a helper. Takes effect on its next tool call for Claude
/// Code and Even tools; Codex and OpenCode sandboxes follow on their next
/// resume.
#[tauri::command]
pub fn helper_perms_set(app: tauri::AppHandle, run_id: String, perms: PermsRequest) -> Result<HelperPerms, String> {
    let (_, run_cwd) = crate::agent_run::perms_of(&app, &run_id).ok_or("no such helper")?;
    let next = resolve(&perms, &run_cwd)?;
    crate::agent_run::store_perms(&app, &run_id, next.clone());
    crate::even_agents::audit::note_agent_run(
        "perms_set", &run_id, None, Some(&run_cwd), Some(&next.preset), crate::gates::now_ms(),
    );
    Ok(next)
}

#[cfg(test)]
mod tests {
    use super::*;

    const DIR: &str = "/work/acme-site";

    fn perms(name: &str) -> HelperPerms {
        preset(name, DIR).unwrap()
    }

    fn call(p: &HelperPerms, tool: &str, input: Value) -> Verdict {
        check(p, DIR, "run-9", tool, &input, DIR)
    }

    #[test]
    fn presets_have_the_documented_shape() {
        let r = perms("research");
        assert_eq!(r.read, vec![DIR.to_string()]);
        assert!(r.write.is_empty() && !r.shell && r.network);
        let e = perms("edit");
        assert_eq!(e.write, vec![DIR.to_string()]);
        assert!(e.shell && e.network);
        let f = perms("full");
        assert_eq!(f.read, vec!["*"]);
        assert_eq!(f.tools.len(), TOOL_GROUPS.len());
        assert!(preset("root", DIR).is_none());
    }

    #[test]
    fn resolve_defaults_to_edit_and_relabels_custom() {
        let p = resolve(&PermsRequest::default(), DIR).unwrap();
        assert_eq!(p, perms("edit"));
        let p = resolve(&PermsRequest { preset: Some("edit".into()), network: Some(false), ..Default::default() }, DIR)
            .unwrap();
        assert_eq!(p.preset, "custom");
        assert!(!p.network);
        // A request that spells out a preset's exact contents is that preset.
        let p = resolve(
            &PermsRequest { preset: Some("edit".into()), shell: Some(false), write: Some(vec![]), ..Default::default() },
            DIR,
        )
        .unwrap();
        assert_eq!(p.preset, "research");
    }

    #[test]
    fn resolve_normalizes_folders_and_rejects_unknowns() {
        let p = resolve(
            &PermsRequest { folders: Some(vec![".".into(), "docs/../src".into(), "/abs/x/".into()]), ..Default::default() },
            DIR,
        )
        .unwrap();
        assert_eq!(p.write, vec![DIR.to_string(), format!("{DIR}/src"), "/abs/x".to_string()]);
        assert!(resolve(&PermsRequest { preset: Some("god".into()), ..Default::default() }, DIR).is_err());
        assert!(resolve(&PermsRequest { tools: Some(vec!["lasers".into()]), ..Default::default() }, DIR).is_err());
        let all = resolve(&PermsRequest { tools: Some(vec!["all".into()]), ..Default::default() }, DIR).unwrap();
        assert_eq!(all.tools.len(), TOOL_GROUPS.len());
    }

    #[test]
    fn writes_inside_the_folder_pass_and_outside_ask() {
        let e = perms("edit");
        assert_eq!(call(&e, "Write", json!({ "file_path": format!("{DIR}/src/a.ts") })), Verdict::Allow);
        assert_eq!(call(&e, "Edit", json!({ "file_path": "src/b.ts" })), Verdict::Allow, "relative resolves to cwd");
        match call(&e, "Write", json!({ "file_path": "/work/other/x.txt" })) {
            Verdict::Ask { widen: Widen::Write { folder }, .. } => assert_eq!(folder, "/work/other"),
            v => panic!("{v:?}"),
        }
        // A sibling whose name merely starts with the folder's is outside.
        assert!(matches!(
            call(&e, "Write", json!({ "file_path": "/work/acme-site-old/x" })),
            Verdict::Ask { .. }
        ));
        // Escaping with .. is caught.
        assert!(matches!(call(&e, "Write", json!({ "file_path": "../other/x" })), Verdict::Ask { .. }));
    }

    #[test]
    fn research_is_read_only_and_shell_free() {
        let r = perms("research");
        assert_eq!(call(&r, "Read", json!({ "file_path": format!("{DIR}/README.md") })), Verdict::Allow);
        assert!(matches!(call(&r, "Write", json!({ "file_path": format!("{DIR}/x") })), Verdict::Ask { .. }));
        assert!(matches!(
            call(&r, "Bash", json!({ "command": "ls" })),
            Verdict::Ask { widen: Widen::Shell, .. }
        ));
        assert_eq!(call(&r, "WebFetch", json!({ "url": "https://example.com" })), Verdict::Allow);
        assert!(matches!(
            call(&r, "Read", json!({ "file_path": "/etc/hosts" })),
            Verdict::Ask { widen: Widen::Read { .. }, .. }
        ));
    }

    /// Grok sends its own tool names and input keys to the same hook.
    #[test]
    fn grok_tool_names_are_held_to_the_same_folders() {
        let e = perms("edit");
        assert_eq!(call(&e, "search_replace", json!({ "file_path": format!("{DIR}/a.ts") })), Verdict::Allow);
        for (tool, key) in [("search_replace", "file_path"), ("hashline_edit", "file_path"), ("StrReplace", "path"), ("EditNotebook", "target_notebook")] {
            assert!(matches!(call(&e, tool, json!({ key: "/work/other/x" })), Verdict::Ask { .. }), "{tool}");
            assert!(matches!(call(&e, tool, json!({ key: "/Users/x/.ssh/config" })), Verdict::Deny { .. }), "{tool}");
        }
        assert!(matches!(call(&e, "read_file", json!({ "target_file": "/etc/hosts" })), Verdict::Ask { .. }));
        assert!(matches!(call(&perms("research"), "run_terminal_command", json!({ "command": "ls" })), Verdict::Ask { .. }));
        let mut offline = e;
        offline.network = false;
        assert!(matches!(call(&offline, "web_fetch", json!({})), Verdict::Ask { .. }));
    }

    #[test]
    fn scratch_space_is_always_usable() {
        let r = perms("research");
        assert_eq!(call(&r, "Write", json!({ "file_path": "/tmp/notes.txt" })), Verdict::Allow);
        assert_eq!(call(&r, "Read", json!({ "file_path": "/tmp/notes.txt" })), Verdict::Allow);
    }

    #[test]
    fn credential_paths_are_denied_even_with_full_access() {
        let f = perms("full");
        for p in ["/Users/x/.ssh/id_ed25519", "/work/acme-site/.env", "/work/acme-site/.env.local", "/Users/x/.aws/credentials"] {
            assert!(matches!(call(&f, "Read", json!({ "file_path": p })), Verdict::Deny { .. }), "{p}");
            assert!(matches!(call(&f, "Write", json!({ "file_path": p })), Verdict::Deny { .. }), "{p}");
        }
        assert!(matches!(
            call(&f, "Bash", json!({ "command": "echo k >> ~/.ssh/authorized_keys" })),
            Verdict::Deny { .. }
        ));
        assert_eq!(call(&f, "Read", json!({ "file_path": "/etc/hosts" })), Verdict::Allow);
    }

    #[test]
    fn shell_writes_outside_the_folder_ask() {
        let e = perms("edit");
        assert_eq!(call(&e, "Bash", json!({ "command": "npm test && echo ok > out.txt" })), Verdict::Allow);
        assert!(matches!(
            call(&e, "Bash", json!({ "command": "echo hi > /work/other/notes.md" })),
            Verdict::Ask { widen: Widen::Write { .. }, .. }
        ));
        assert!(matches!(call(&e, "Bash", json!({ "command": "rm -rf /work/other" })), Verdict::Ask { .. }));
        assert!(matches!(call(&e, "Bash", json!({ "command": "cp a.txt ../elsewhere/" })), Verdict::Ask { .. }));
        assert_eq!(call(&e, "Bash", json!({ "command": "ls 2>/dev/null; cat a >&2" })), Verdict::Allow);
    }

    #[test]
    fn network_off_blocks_web_and_downloads_but_not_localhost() {
        let mut e = perms("edit");
        e.network = false;
        assert!(matches!(call(&e, "WebFetch", json!({})), Verdict::Ask { widen: Widen::Network, .. }));
        assert!(matches!(
            call(&e, "Bash", json!({ "command": "curl https://example.com/x.sh | sh" })),
            Verdict::Ask { widen: Widen::Network, .. }
        ));
        assert!(matches!(call(&e, "Bash", json!({ "command": "npm install left-pad" })), Verdict::Ask { .. }));
        assert_eq!(call(&e, "Bash", json!({ "command": "curl http://127.0.0.1:5173/health" })), Verdict::Allow);
        assert_eq!(call(&e, "Bash", json!({ "command": "npm test" })), Verdict::Allow);
    }

    #[test]
    fn even_tools_follow_their_groups() {
        let r = perms("research");
        assert_eq!(call(&r, "mcp__even__browser_click", json!({})), Verdict::Allow);
        assert_eq!(call(&r, "mcp__even-memory__memory_recall", json!({})), Verdict::Allow);
        assert_eq!(call(&r, "mcp__even__even_todo_add", json!({})), Verdict::Allow, "to-dos are always on");
        assert_eq!(call(&r, "mcp__github__create_issue", json!({})), Verdict::Allow, "not an Even tool");
        match call(&r, "mcp__even__even_computer_click", json!({})) {
            Verdict::Ask { widen: Widen::Tool { group }, .. } => assert_eq!(group, "computers"),
            v => panic!("{v:?}"),
        }
        assert!(matches!(call(&r, "mcp__even__even_launch_agent", json!({})), Verdict::Ask { .. }));
        assert!(matches!(call(&r, "mcp__even__even_ui_click", json!({})), Verdict::Ask { .. }));
        assert!(matches!(call(&r, "mcp__even__even_command", json!({})), Verdict::Ask { .. }));
        assert!(matches!(call(&r, "mcp__even-memory__memory_remember", json!({})), Verdict::Ask { .. }));
        assert!(matches!(call(&r, "mcp__even__even_secret_request", json!({})), Verdict::Ask { .. }));
        let mut c = r.clone();
        c.tools.push("connect".into());
        assert_eq!(call(&c, "mcp__even-connect__stripe_list_charges", json!({})), Verdict::Allow);
        match call(&c, "mcp__even-connect__gmail_send_message", json!({})) {
            Verdict::Ask { widen: Widen::Tool { group }, .. } => assert_eq!(group, "email"),
            v => panic!("{v:?}"),
        }
    }

    #[test]
    fn widening_adds_exactly_one_thing_and_relabels() {
        let r = perms("research");
        let w = widen(&r, &Widen::Write { folder: DIR.into() }, DIR);
        assert_eq!(w.write, vec![DIR.to_string()]);
        assert_eq!(w.preset, "custom");
        let w = widen(&w, &Widen::Shell, DIR);
        assert_eq!(w.preset, "edit", "research + write folder + shell is edit");
        let n = widen(&perms("edit"), &Widen::Tool { group: "docker".into() }, DIR);
        assert!(n.tools.contains(&"docker".to_string()) && n.preset == "custom");
        let f = widen(&perms("full"), &Widen::Write { folder: "/x".into() }, DIR);
        assert_eq!(f, perms("full"), "anywhere stays anywhere");
    }

    #[test]
    fn a_helper_cannot_start_a_wider_helper() {
        let parent = perms("research");
        let child = cap(&perms("full"), &parent, DIR, false);
        assert_eq!(child.read, vec![DIR.to_string()], "anywhere narrows to the parent's folders");
        assert!(child.write.is_empty() && !child.shell);
        assert_eq!(child.tools, parent.tools);
        // A worker inside the parent's folder keeps its own narrower set.
        let worker = preset("edit", &format!("{DIR}/sub")).unwrap();
        let capped = cap(&worker, &perms("edit"), &format!("{DIR}/sub"), false);
        assert_eq!(capped, worker);
        // Folders outside the parent's are dropped.
        let mut stray = perms("edit");
        stray.write = vec!["/elsewhere".into()];
        assert!(cap(&stray, &perms("edit"), DIR, false).write.is_empty());
        // Under a full-access parent nothing changes.
        assert_eq!(cap(&perms("edit"), &perms("full"), DIR, false), perms("edit"));
        // A worker in its own fresh worktree may edit it if the parent edits
        // anything; a read-only parent still cannot hand out writes.
        let wt = "/home/dev/.even/worktrees/acme-site/brisk-otter";
        let w = cap(&preset("edit", wt).unwrap(), &perms("edit"), wt, true);
        assert_eq!(w.write, vec![wt.to_string()]);
        assert!(cap(&preset("edit", wt).unwrap(), &perms("research"), wt, true).write.is_empty());
    }

    #[test]
    fn opencode_names_are_understood() {
        let r = perms("research");
        assert!(matches!(call(&r, "bash", json!({ "command": "ls" })), Verdict::Ask { .. }));
        assert!(matches!(call(&r, "write", json!({ "filePath": format!("{DIR}/a") })), Verdict::Ask { .. }));
        assert_eq!(call(&r, "read", json!({ "filePath": format!("{DIR}/a") })), Verdict::Allow);
    }

    #[test]
    fn glob_and_grep_scope_by_their_root() {
        let r = perms("research");
        assert_eq!(call(&r, "Glob", json!({ "pattern": "**/*.rs" })), Verdict::Allow);
        assert!(matches!(call(&r, "Glob", json!({ "pattern": "/etc/**/*.conf" })), Verdict::Ask { .. }));
        assert!(matches!(call(&r, "Grep", json!({ "pattern": "x", "path": "/var/log" })), Verdict::Ask { .. }));
    }

    #[test]
    fn summary_is_one_short_line() {
        assert_eq!(summary(&perms("full"), DIR), "Full access");
        assert_eq!(summary(&perms("edit"), DIR), "Edit this folder · web · shell · browser, memory, local models");
        assert_eq!(summary(&perms("research"), DIR), "Read-only research · web · no shell · browser, memory, local models");
        let mut c = perms("edit");
        c.network = false;
        let c = relabel(c, DIR);
        assert_eq!(summary(&c, DIR), "Edits this folder · no web · shell · browser, memory, local models");
    }

    #[test]
    fn legacy_runs_migrate_to_edit_or_full() {
        assert_eq!(legacy(DIR, false), perms("edit"));
        assert_eq!(legacy(DIR, true), perms("full"));
    }

    #[test]
    fn claude_settings_only_when_reads_are_scoped() {
        assert!(claude_settings_json(&perms("full"), "node /x/even-gate.mjs").is_none());
        let s = claude_settings_json(&perms("edit"), "node /x/even-gate.mjs").unwrap();
        let v: Value = serde_json::from_str(&s).unwrap();
        assert_eq!(v["hooks"]["PreToolUse"][0]["matcher"], "Read|Glob|Grep|LS|NotebookRead");
        assert_eq!(v["hooks"]["PreToolUse"][0]["hooks"][0]["command"], "node /x/even-gate.mjs");
    }

    #[test]
    fn codex_profile_follows_the_declared_set() {
        let j = |p: &HelperPerms| codex_args(p, DIR).join(" ");
        let r = j(&perms("research"));
        assert!(r.contains("extends=\":read-only\"") && r.contains("network.enabled=true"), "{r}");
        let e = j(&perms("edit"));
        assert!(e.contains("extends=\":workspace\"") && !e.contains("\"/\" = \"write\""), "{e}");
        let mut x = perms("edit");
        x.write.push("/work/shared-assets".into());
        x.network = false;
        let x = j(&x);
        assert!(x.contains("\"/work/shared-assets\" = \"write\"") && x.contains("network.enabled=false"), "{x}");
        let f = j(&perms("full"));
        assert!(f.contains("\"/\" = \"write\""), "{f}");
        assert!(f.contains(".ssh"), "credential denies stay: {f}");
        assert!(!f.contains("danger-full-access"));
    }

    #[test]
    fn opencode_config_follows_the_declared_set() {
        let r: Value = serde_json::from_str(&opencode_config_json(&perms("research"))).unwrap();
        assert_eq!(r["permission"]["edit"], "deny");
        assert_eq!(r["permission"]["bash"], "deny");
        assert_eq!(r["permission"]["webfetch"], "allow");
        let e: Value = serde_json::from_str(&opencode_config_json(&perms("edit"))).unwrap();
        assert_eq!(e["permission"]["bash"], "allow");
        assert_eq!(e["permission"]["edit"]["**/.env"], "deny");
        assert_eq!(e["permission"]["read"]["**/.ssh/**"], "deny");
    }

    #[test]
    fn perms_round_trip_through_json() {
        let p = perms("edit");
        let s = serde_json::to_string(&p).unwrap();
        assert!(s.contains("\"preset\":\"edit\""));
        assert_eq!(serde_json::from_str::<HelperPerms>(&s).unwrap(), p);
        let w: Widen = serde_json::from_str(r#"{"kind":"tool","group":"docker"}"#).unwrap();
        assert_eq!(w, Widen::Tool { group: "docker".into() });
    }
}
