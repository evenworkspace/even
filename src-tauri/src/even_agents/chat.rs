//! Even Agent chat (S-UI-2b) — the per-agent panel's Chat tab backend.
//!
//! An Even Agent is a normal coding agent (Claude Code / Codex / OpenCode)
//! configured by its package: it runs with whatever skills/MCPs the package
//! registered into it, plus access to the Even control plane (the bridge env),
//! sandboxed by its capabilities. "Chat" drives that configured agent: each turn
//! runs the agent non-interactively in the chosen workspace with the agent's
//! IDENTITY injected (so it behaves as the specialist, not a generic assistant)
//! and returns its reply.
//!
//! The command is async: the agent run happens off the main thread so the UI never
//! blocks (your message paints immediately). Token streaming + multi-turn memory
//! are the next enhancement (S-UI-2b v2).
//!
//! Agent-tab control (Feature B): agents can list/open/close the agent chat tabs
//! through the bridge, using the AGENT_TABS store that the frontend keeps current.
#![allow(dead_code)]

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use tauri::Manager;

use crate::agents::OpencodePolicy;
use crate::even_agents::installer::{self, InstallRecord};
use crate::even_agents::run_tokens;

/// One agent chat tab, reported by the frontend on every change.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TabInfo {
    pub install_id: String,
    pub active: bool,
    pub streaming: bool,
}

/// The frontend's current agent-tab state, reported via `even_agent_tabs_report`.
/// The frontend is the source of truth; the bridge reads this to serve `/agent-tabs/*`.
static AGENT_TABS: std::sync::Mutex<Option<Vec<TabInfo>>> = std::sync::Mutex::new(None);

/// Read the current agent-tab snapshot (for the bridge).
pub fn read_agent_tabs() -> Vec<TabInfo> {
    AGENT_TABS.lock().unwrap_or_else(|e| e.into_inner()).clone().unwrap_or_default()
}

/// The frontend calls this on every state change to keep the store current.
#[tauri::command]
pub fn even_agent_tabs_report(tabs: Vec<TabInfo>) {
    *AGENT_TABS.lock().unwrap_or_else(|e| e.into_inner()) = Some(tabs);
}

#[derive(Clone, Debug, Serialize)]
pub struct ChatReply {
    /// Which coding agent answered (claude / codex / opencode).
    pub agent: String,
    /// The agent's reply text (markdown).
    pub text: String,
}

fn find_install(install_id: &str) -> Option<InstallRecord> {
    installer::list_install_records()
        .ok()?
        .into_iter()
        .find(|r| r.install_id == install_id)
}

/// The coding agents this install can chat through: the agents its components were
/// registered into that are actually present, else any installed agent. Drives the
/// model picker in the panel.
#[tauri::command]
pub fn even_agent_chat_agents(install_id: String) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    if let Some(rec) = find_install(&install_id) {
        for comp in &rec.components {
            for a in &comp.agents {
                if !out.contains(a) && crate::agents::tool_present(a) {
                    out.push(a.clone());
                }
            }
        }
    }
    if out.is_empty() {
        for a in ["claude", "codex", "opencode"] {
            if crate::agents::tool_present(a) {
                out.push(a.to_string());
            }
        }
    }
    out
}

/// Pick the agent for a turn: an explicit, present choice wins; else the first
/// agent the package registered into; else the first installed agent.
fn resolve_chat_agent(install_id: &str, requested: Option<&str>) -> Result<String, String> {
    if let Some(a) = requested {
        if crate::agents::tool_present(a) {
            return Ok(a.to_string());
        }
    }
    let agents = even_agent_chat_agents(install_id.to_string());
    agents
        .into_iter()
        .next()
        .ok_or_else(|| "no coding agent (claude / codex / opencode) is installed".to_string())
}

/// Build the agent's identity preamble from its install record, so the coding agent
/// behaves as THIS specialist (knows its name, purpose, tools) rather than a generic
/// assistant. Prepended to each turn (one-shot has no memory yet).
fn build_identity(install_id: &str) -> Option<String> {
    let rec = find_install(install_id)?;
    let name = rec.display_name.clone().unwrap_or_else(|| rec.package_id.clone());
    let mut s = format!(
        "You are \"{name}\", a specialized Even Agent (package {} v{}). You are NOT a generic \
         assistant — you are this configured, sandboxed specialist.",
        rec.package_id, rec.version
    );
    if let Some(d) = &rec.description {
        if !d.trim().is_empty() {
            s.push_str(&format!(" Your purpose: {}", d.trim()));
        }
    }
    let skills: Vec<&str> = rec
        .components
        .iter()
        .filter(|c| matches!(c.kind, crate::agents::AgentPackageComponentKind::Skill))
        .map(|c| c.component_id.as_str())
        .collect();
    let mcps: Vec<&str> = rec
        .components
        .iter()
        .filter(|c| matches!(c.kind, crate::agents::AgentPackageComponentKind::Mcp))
        .map(|c| c.component_id.as_str())
        .collect();
    if !skills.is_empty() {
        s.push_str(&format!(" Your skills: {}.", skills.join(", ")));
    }
    if !mcps.is_empty() {
        s.push_str(&format!(" Your bundled MCP tools: {}.", mcps.join(", ")));
    }
    if !rec.custom_secrets.is_empty() {
        let names: Vec<String> = rec
            .custom_secrets
            .iter()
            .map(|k| format!("EVEN_SECRET_{}", k.to_ascii_uppercase()))
            .collect();
        s.push_str(&format!(
            " The user has set secrets for you, available as environment variables: {}. Use them where \
             your job needs them; never print their values.",
            names.join(", ")
        ));
    }
    s.push_str(
        " You also have Even's control-plane tools (Docker/Stacks, in-app browser, etc.) as granted \
         by your capabilities. Follow your skill(s) to do your job. If asked who or what you are, or \
         what you can do, describe THIS role and these specific capabilities. Stay within your \
         declared capabilities; if an action is outside them, say so.",
    );
    Some(s)
}

// --- @even-<agent> mentions + agent-to-agent delegation ----------------------
//
// Tagging another installed specialist in a chat message ("summarize this with
// @even-release-notes") lets the HOST agent delegate sub-tasks to the tagged
// agent and use its result — chaining workflows across agents. The mechanics:
//
// 1. The composer autosuggests installed agents (even_agent_mentions).
// 2. even_agent_chat_start detects mentions in the outgoing message and appends
//    a delegation preamble: which agents were tagged and the exact bridge call
//    (`POST /agent-run`) that runs one.
// 3. The bridge route runs the TARGET agent as a one-shot chat turn — its own
//    identity, its own capability sandbox, its own gate supervision — and
//    returns the final text to the caller.
//
// Guardrails: the caller is authenticated by its per-run token (the bridge's
// Caller::Agent), self-delegation is refused, chains are depth-limited, and a
// global cap bounds concurrent delegated runs. A delegated run's shell/tool
// use hits the SAME approval gates as any chat turn.

/// One suggestable mention target. `slug` is what rides in the message text
/// after "@even-"; both the composer and the parser use THIS list, so they
/// can never disagree on names.
#[derive(Clone, Debug, Serialize)]
pub struct MentionEntry {
    pub slug: String,
    pub install_id: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

/// Lowercase alnum runs joined by single dashes ("Release Notes  Writer!" ->
/// "release-notes-writer").
fn mention_slug(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut dash = true; // suppress a leading dash
    for c in name.chars() {
        if c.is_ascii_alphanumeric() {
            out.push(c.to_ascii_lowercase());
            dash = false;
        } else if !dash {
            out.push('-');
            dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    out
}

/// Active installed specialists as mention targets, slugs deduplicated
/// deterministically (ordered by install time then id; a duplicate name gets a
/// short install-id suffix so every agent stays addressable).
pub(crate) fn mention_catalog() -> Vec<MentionEntry> {
    let mut recs: Vec<InstallRecord> = installer::list_install_records()
        .unwrap_or_default()
        .into_iter()
        .filter(|r| matches!(r.state, installer::InstallState::Active))
        .collect();
    recs.sort_by(|a, b| {
        a.installed_at.cmp(&b.installed_at).then_with(|| a.install_id.cmp(&b.install_id))
    });
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for r in recs {
        let name = r
            .display_name
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| r.package_id.clone());
        let mut slug = mention_slug(&name);
        if slug.is_empty() {
            slug = "agent".to_string();
        }
        if !seen.insert(slug.clone()) {
            let suffix: String = r.install_id.chars().take(4).collect();
            slug = format!("{slug}-{suffix}");
            if !seen.insert(slug.clone()) {
                continue; // same package twice in a corrupt store; skip
            }
        }
        out.push(MentionEntry {
            slug,
            install_id: r.install_id.clone(),
            name,
            description: r.description.clone().filter(|s| !s.trim().is_empty()),
        });
    }
    out
}

/// Mention targets for the composer's autosuggest.
#[tauri::command]
pub fn even_agent_mentions() -> Vec<MentionEntry> {
    mention_catalog()
}

/// Resolve `@even-<slug>` mentions in a message against the catalog. A token is
/// the maximal [a-z0-9-] run after "@even-"; trailing segments are trimmed until
/// a known slug matches ("@even-release-notes-please" still finds
/// "release-notes"). The host itself is never a target.
fn parse_mentions(message: &str, host_install: &str) -> Vec<MentionEntry> {
    parse_mentions_in(message, host_install, &mention_catalog())
}

fn parse_mentions_in(message: &str, host_install: &str, catalog: &[MentionEntry]) -> Vec<MentionEntry> {
    let mut found: Vec<MentionEntry> = Vec::new();
    let lower = message.to_ascii_lowercase();
    let mut rest = lower.as_str();
    while let Some(i) = rest.find("@even-") {
        let after = &rest[i + "@even-".len()..];
        let token: String = after
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
            .collect();
        rest = &after[token.len()..];
        let mut t = token.trim_matches('-').to_string();
        loop {
            if !t.is_empty() {
                if let Some(m) = catalog.iter().find(|m| m.slug == t) {
                    if m.install_id != host_install && !found.iter().any(|f| f.install_id == m.install_id) {
                        found.push(m.clone());
                    }
                    break;
                }
            }
            match t.rfind('-') {
                Some(cut) => t.truncate(cut),
                None => break,
            }
        }
    }
    found
}

/// The delegation instructions appended to a message that tags other agents.
/// Curl-based on purpose: it works identically for claude, codex, and opencode
/// hosts, and the run inherits the host's own shell gating (an agent without
/// shell capability cannot delegate — that is the capability model working).
fn delegation_preamble(mentions: &[MentionEntry]) -> String {
    let mut s = String::from(
        "\n\n---\n[Even agent delegation]\nThe user tagged other Even Agents in this message. \
         You may delegate sub-tasks to them and use their results. Each tagged agent runs as its \
         own sandboxed specialist and does NOT see this conversation, so give it ONE self-contained \
         task carrying all the context it needs.\nTagged agents:\n",
    );
    for m in mentions {
        match &m.description {
            Some(d) => s.push_str(&format!("- @even-{} — {}: {}\n", m.slug, m.name, d)),
            None => s.push_str(&format!("- @even-{} — {}\n", m.slug, m.name)),
        }
    }
    s.push_str(
        "To run one, execute this shell command (blocks until that agent finishes, up to 10 \
         minutes; prints JSON {\"ok\":true,\"text\":\"<its answer>\"}):\n\
         curl -sS -m 620 -X POST \"$EVEN_BROWSER_URL/agent-run\" -H \"X-Even-Token: $EVEN_BROWSER_TOKEN\" \
         -H \"X-Even-Agent-Token: $EVEN_AGENT_TOKEN\" -H \"content-type: application/json\" \
         --data '{\"agent\":\"<slug>\",\"task\":\"<the sub-task>\"}'\n\
         Use the slug exactly as tagged (without \"@even-\"). JSON-escape the task; for long tasks \
         write the JSON body to a temp file and pass --data @that-file. Delegate only when it helps, \
         never to yourself, and keep chains shallow (a delegate may have delegates of its own).",
    );
    s
}

/// Delegation depth per install while a delegated run is active (host depth 0 =
/// a user-initiated chat). Bounds A->B->C chains; see `run_delegated`.
static DELEGATION_DEPTH: std::sync::Mutex<Option<std::collections::HashMap<String, u32>>> =
    std::sync::Mutex::new(None);
static ACTIVE_DELEGATIONS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
/// A host at this depth may not delegate further (0 and 1 may; 2 may not).
const MAX_DELEGATION_DEPTH: u32 = 2;
/// Concurrent delegated runs across the whole app.
const MAX_ACTIVE_DELEGATIONS: u32 = 4;

fn depth_of(install: &str) -> u32 {
    DELEGATION_DEPTH
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|m| m.get(install).copied())
        .unwrap_or(0)
}

/// RAII registration of a delegated run's depth (restores the previous value —
/// normally absence — when the run ends, even on panic).
struct DepthGuard {
    install: String,
    prev: Option<u32>,
}

impl DepthGuard {
    fn new(install: &str, depth: u32) -> Self {
        let mut m = DELEGATION_DEPTH.lock().unwrap_or_else(|e| e.into_inner());
        let map = m.get_or_insert_with(Default::default);
        let prev = map.insert(install.to_string(), depth);
        DepthGuard { install: install.to_string(), prev }
    }
}

impl Drop for DepthGuard {
    fn drop(&mut self) {
        let mut m = DELEGATION_DEPTH.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(map) = m.as_mut() {
            match self.prev {
                Some(p) => {
                    map.insert(self.install.clone(), p);
                }
                None => {
                    map.remove(&self.install);
                }
            }
        }
        ACTIVE_DELEGATIONS.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// Why a delegated run could not be admitted. Shared by @-mention delegation
/// (`run_delegated`) and `even_agent_invoke` so both obey one depth limit.
#[derive(Debug)]
enum DelegationGuardError {
    TooDeep,
    Busy,
}

/// Admit a delegated run: enforce the chain-depth limit, take a concurrency slot,
/// and register the callee at the caller's depth + 1. The returned `DepthGuard`
/// releases the slot on drop. `host_install` is the authenticated caller (None =
/// the user, at depth 0).
fn enter_delegation(host_install: Option<&str>, callee: &str) -> Result<DepthGuard, DelegationGuardError> {
    let depth = host_install.map(depth_of).unwrap_or(0);
    if depth >= MAX_DELEGATION_DEPTH {
        return Err(DelegationGuardError::TooDeep);
    }
    if ACTIVE_DELEGATIONS.fetch_add(1, std::sync::atomic::Ordering::SeqCst) >= MAX_ACTIVE_DELEGATIONS {
        ACTIVE_DELEGATIONS.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
        return Err(DelegationGuardError::Busy);
    }
    // From here the active count is held; DepthGuard's Drop releases it.
    Ok(DepthGuard::new(callee, depth + 1))
}

/// Effective policy per install while an invoked run is active.
///
/// A chain must intersect against what each link ACTUALLY holds, not the raw
/// envelope persisted for it. When an agent is invoked, its effective (already
/// narrowed) policy is registered here for the duration of its run, so a further
/// `even_agent_invoke` from inside it intersects against the narrowed envelope. A
/// callee narrowed by its own caller therefore cannot pass its raw grants on to a
/// further callee — the chain only ever narrows at every depth. RAII-restored,
/// like `DELEGATION_DEPTH`.
static ACTIVE_POLICY: std::sync::Mutex<
    Option<std::collections::HashMap<String, crate::even_agents::policy::PolicyInvocation>>,
> = std::sync::Mutex::new(None);

fn active_policy_of(install: &str) -> Option<crate::even_agents::policy::PolicyInvocation> {
    ACTIVE_POLICY
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .and_then(|m| m.get(install).cloned())
}

/// RAII registration of an invoked run's effective policy (restores the previous
/// value — normally absence — when the run ends, even on panic).
struct PolicyGuard {
    install: String,
    prev: Option<crate::even_agents::policy::PolicyInvocation>,
}

impl PolicyGuard {
    fn new(install: &str, policy: crate::even_agents::policy::PolicyInvocation) -> Self {
        let mut m = ACTIVE_POLICY.lock().unwrap_or_else(|e| e.into_inner());
        let map = m.get_or_insert_with(Default::default);
        let prev = map.insert(install.to_string(), policy);
        PolicyGuard { install: install.to_string(), prev }
    }
}

impl Drop for PolicyGuard {
    fn drop(&mut self) {
        let mut m = ACTIVE_POLICY.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(map) = m.as_mut() {
            match self.prev.take() {
                Some(p) => {
                    map.insert(self.install.clone(), p);
                }
                None => {
                    map.remove(&self.install);
                }
            }
        }
    }
}

/// The effective policy a caller contributes to the intersection: its registered
/// (already narrowed) envelope if it is itself an invoked run, else its own
/// persisted grants. `None` only when there is no caller at all — the user is the
/// root of the chain.
fn caller_effective_policy(
    host_install: Option<&str>,
) -> Option<crate::even_agents::policy::PolicyInvocation> {
    let host = host_install?;
    if let Some(p) = active_policy_of(host) {
        return Some(p);
    }
    match find_install(host) {
        Some(r) => Some(crate::even_agents::policy::persisted_policy(&r)),
        // An authenticated caller with no resolvable record is fail-closed: an
        // empty envelope intersects the callee down to nothing.
        None => Some(crate::even_agents::policy::PolicyInvocation {
            grants: Some(Default::default()),
            auto_mode: false,
        }),
    }
}

/// The effective policy for a run, for enforcement points OUTSIDE the Claude CLI
/// flags (the PreToolUse gate hook's `/agent-grants`, even-connect's
/// `/agent/grants`, the memory gate). An invoked callee's run is registered in
/// `ACTIVE_POLICY`; every other run falls back to its persisted record. This is
/// what keeps the intersection from leaking: without it, the hook and MCP
/// boundary would read the callee's RAW `auto_mode` and `mcp_tools`, so a
/// narrowed callee would keep a bypass the intersection stripped.
pub(crate) fn effective_policy_for_install(
    install_id: &str,
) -> Option<crate::even_agents::policy::PolicyInvocation> {
    if let Some(p) = active_policy_of(install_id) {
        return Some(p);
    }
    find_install(install_id).map(|r| crate::even_agents::policy::persisted_policy(&r))
}

/// Run a tagged agent one-shot for a host agent and return its final text.
/// Called from the bridge's `/agent-run` route (the caller blocks on it).
/// `host_install` is the AUTHENTICATED caller (None = the user probing by
/// hand with the bare bridge token).
pub(crate) fn run_delegated(
    app: &tauri::AppHandle,
    host_install: Option<&str>,
    target: &str,
    task: &str,
    timeout_secs: Option<u64>,
) -> Result<serde_json::Value, String> {
    let task = task.trim();
    if task.is_empty() {
        return Err("empty task".into());
    }
    let target = target.trim().trim_start_matches("@even-").trim_start_matches("even-");
    let catalog = mention_catalog();
    let entry = catalog
        .iter()
        .find(|m| m.slug == target || m.install_id == target)
        .ok_or_else(|| format!("no installed Even Agent matches '{target}'"))?
        .clone();
    if host_install == Some(entry.install_id.as_str()) {
        return Err("an agent cannot delegate to itself".into());
    }
    let _guard = match enter_delegation(host_install, &entry.install_id) {
        Ok(g) => g,
        Err(DelegationGuardError::TooDeep) => {
            return Err(format!(
                "delegation chain too deep (max {MAX_DELEGATION_DEPTH}): do this part of the work yourself"
            ))
        }
        Err(DelegationGuardError::Busy) => {
            return Err("too many delegated agent runs are active; try again shortly".into())
        }
    };

    let agent = resolve_chat_agent(&entry.install_id, None)?;
    let identity_label = display_name(&entry.install_id);
    let (extra_env, run_token) = chat_env(app, &entry.install_id, &identity_label);
    // GST-54: this route's grants are the raw install record — the delegation
    // intersection is not applied on ANY host here, including claude/codex above.
    let opencode_policy = OpencodePolicy::from_env(opencode_policy_env(&entry.install_id));
    let claude_args = claude_perm_args(&entry.install_id);
    // The target's own workspace when it exists; otherwise no cwd (same as a
    // panel chat before the workspace is created).
    let cwd = workspace_dir(&entry.install_id)
        .ok()
        .filter(|d| d.is_dir())
        .map(|d| d.to_string_lossy().to_string());
    let host_label = host_install.map(display_name).unwrap_or_else(|| "the user".to_string());
    let note = format!(
        "Delegated task from \"{host_label}\" (the user tagged you with @even-{}): complete it and \
         reply with the result — your reply goes back to the delegating agent, not the user.",
        entry.slug
    );
    // Chained delegation: @even-<agent> tags INSIDE the delegated task get the
    // same instructions this run's host got, so B can run C. The depth guard
    // above is what bounds the chain, not the preamble.
    let nested = parse_mentions_in(task, &entry.install_id, &catalog);
    // A codex delegate that must itself delegate needs the loopback bridge
    // reachable from inside its sandbox.
    let codex_args = codex_policy_args_for(&entry.install_id, !nested.is_empty());
    let task_full = if nested.is_empty() {
        task.to_string()
    } else {
        format!("{task}{}", delegation_preamble(&nested))
    };
    let prompt = match build_identity(&entry.install_id) {
        Some(identity) => format!("{identity}\n\n---\n\n{note}\n\n{task_full}"),
        None => format!("{note}\n\n{task_full}"),
    };
    append_chat_turn(&entry.install_id, "user", &format!("[delegated by {host_label}] {task}"));
    let timeout = timeout_secs.unwrap_or(600).clamp(30, 900);
    let result = crate::agents::run_agent_chat_turn(
        &agent,
        &prompt,
        cwd.as_deref(),
        &extra_env,
        None,
        &claude_args,
        &codex_args,
        &opencode_policy,
        // A codex delegate that must itself delegate needs the loopback bridge
        // reachable from inside its sandbox.
        !nested.is_empty(),
        timeout,
    );
    drop(run_token);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    crate::even_agents::audit::note_agent_run(
        "delegate",
        &format!("chat:{}", entry.install_id),
        host_install,
        cwd.as_deref(),
        Some(if result.is_ok() { "ok" } else { "error" }),
        now,
    );
    match result {
        Ok(text) => {
            append_chat_turn(&entry.install_id, "assistant", &text);
            Ok(serde_json::json!({
                "ok": true,
                "agent": entry.slug,
                "name": entry.name,
                "text": text,
            }))
        }
        Err(e) => Err(format!("{} failed: {e}", entry.name)),
    }
}

/// The structured failure payload `even_agent_invoke` returns. Every failure is a
/// distinct `error_code` so a meta agent can branch on it instead of parsing prose.
fn invoke_failure(code: &str, message: &str) -> serde_json::Value {
    serde_json::json!({ "ok": false, "error_code": code, "error": message })
}

/// The structured error code for a callee install that is present but not
/// invocable. Pure, so the failure taxonomy is unit-testable without an AppHandle.
fn callee_state_error(state: &installer::InstallState) -> Option<&'static str> {
    match state {
        installer::InstallState::Active => None,
        _ => Some("callee_denied_by_policy"),
    }
}

/// The structured `error_code` for a failed agent turn, or `None` on success.
/// Pure, so the timeout-vs-launch-failure distinction is unit-testable without a
/// real coding agent.
fn turn_run_error_code(outcome: &crate::agents::TurnRun) -> Option<&'static str> {
    match outcome {
        crate::agents::TurnRun::Ok(_) => None,
        crate::agents::TurnRun::TimedOut => Some("timeout"),
        crate::agents::TurnRun::SpawnFailed => Some("callee_failed_to_start"),
        crate::agents::TurnRun::ExitFailed(_) => Some("callee_failed"),
    }
}

/// A callee's display label, mirroring `mention_slug`'s input.
fn callee_label(r: &InstallRecord) -> String {
    r.display_name
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| r.package_id.clone())
}

/// Claude permission flags for an invoked agent, compiled from its EFFECTIVE
/// (intersected) policy instead of its raw install record.
fn claude_perm_args_effective(
    callee: &InstallRecord,
    policy: &crate::even_agents::policy::PolicyInvocation,
) -> Vec<String> {
    if callee.install_id.starts_with("pager:") {
        return Vec::new();
    }
    if policy.auto_mode {
        return crate::even_agents::policy::claude_bypass_args();
    }
    match &policy.grants {
        Some(g) => crate::even_agents::policy::claude_permission_args(g),
        None => crate::even_agents::policy::claude_legacy_args(),
    }
}

/// Codex permission `-c` args for an invoked agent, compiled from its EFFECTIVE
/// (intersected) policy instead of its raw install record. A legacy callee or an
/// auto-mode callee (host tools bypassed) still carries the credential read-denies;
/// they are never bypassed.
fn codex_args_effective(
    callee: &InstallRecord,
    policy: &crate::even_agents::policy::PolicyInvocation,
) -> Vec<String> {
    use crate::even_agents::policy;
    if callee.install_id.starts_with("pager:") {
        return policy::codex_credential_deny_args(false);
    }
    if policy.auto_mode {
        return policy::codex_credential_deny_args(false);
    }
    match &policy.grants {
        Some(g) => policy::codex_policy_args(g, false),
        None => policy::codex_credential_deny_args(false),
    }
}

/// `even_agent_invoke` — run an installed Even Agent one-shot and return its final
/// result as DATA, never scraped pane text.
///
/// The callee runs under its own install grants INTERSECTED with the caller's
/// (`policy::effective_policy`), so a chain can only ever narrow: a caller with
/// arbitrary shell cannot lend it to a callee, and a callee never exceeds its own
/// grants. Reuses the shared delegation-depth/concurrency guard.
///
/// `host_install` is the authenticated caller (None = the user). Every failure
/// returns `{ ok:false, error_code, error }` with a code the caller can branch on:
/// `callee_not_installed`, `self_invoke`, `depth_exceeded`, `busy`,
/// `callee_denied_by_policy`, `callee_failed_to_start`, `timeout`, `callee_failed`.
pub(crate) fn invoke_agent(
    app: &tauri::AppHandle,
    host_install: Option<&str>,
    install_id: &str,
    prompt: &str,
    timeout_secs: Option<u64>,
) -> serde_json::Value {
    let prompt = prompt.trim();
    if prompt.is_empty() {
        return invoke_failure("empty_prompt", "prompt is empty");
    }
    let target = install_id
        .trim()
        .trim_start_matches("@even-")
        .trim_start_matches("even-");
    // Resolve by install id first, then by slug, so callers can name an agent
    // either way. The record (not just the active catalog) is what tells a
    // "not installed" apart from a "installed but not active" policy denial.
    let records = installer::list_install_records().unwrap_or_default();
    let callee = match records.iter().find(|r| r.install_id == target).cloned() {
        Some(r) => r,
        None => match records
            .iter()
            .find(|r| mention_slug(&callee_label(r)) == target)
            .cloned()
        {
            Some(r) => r,
            None => {
                return invoke_failure(
                    "callee_not_installed",
                    &format!("no Even Agent matches '{install_id}'"),
                )
            }
        },
    };
    if host_install == Some(callee.install_id.as_str()) {
        return invoke_failure("self_invoke", "an agent cannot invoke itself");
    }
    if let Some(code) = callee_state_error(&callee.state) {
        return invoke_failure(
            code,
            &format!("\"{}\" is not active and cannot be invoked", callee_label(&callee)),
        );
    }

    let caller_policy = caller_effective_policy(host_install);
    let policy = crate::even_agents::policy::effective_policy(&callee, caller_policy.as_ref());

    let _guard = match enter_delegation(host_install, &callee.install_id) {
        Ok(g) => g,
        Err(DelegationGuardError::TooDeep) => {
            return invoke_failure(
                "depth_exceeded",
                &format!("delegation chain too deep (max {MAX_DELEGATION_DEPTH})"),
            )
        }
        Err(DelegationGuardError::Busy) => {
            return invoke_failure("busy", "too many delegated agent runs are active; try again shortly")
        }
    };
    // Register the callee's EFFECTIVE (narrowed) policy for the duration of its
    // run, so a nested even_agent_invoke intersects against it, not the raw record.
    let _policy_guard = PolicyGuard::new(&callee.install_id, policy.clone());

    let coding_agent = match resolve_chat_agent(&callee.install_id, None) {
        Ok(a) => a,
        Err(e) => return invoke_failure("callee_failed_to_start", &e),
    };
    let identity_label = display_name(&callee.install_id);
    let (extra_env, run_token) = chat_env(app, &callee.install_id, &identity_label);
    // The three host policies, each compiled from the EFFECTIVE (intersected)
    // policy so the callee runs under its own grants narrowed by the caller's.
    let claude_args = claude_perm_args_effective(&callee, &policy);
    let codex_args = codex_args_effective(&callee, &policy);
    let opencode_policy =
        OpencodePolicy::from_env(opencode_policy_env_effective(&callee.install_id, &policy));
    let cwd = workspace_dir(&callee.install_id)
        .ok()
        .filter(|d| d.is_dir())
        .map(|d| d.to_string_lossy().to_string());
    let host_label = host_install.map(display_name).unwrap_or_else(|| "the user".to_string());
    let note = format!(
        "Task invoked by \"{host_label}\" via even_agent_invoke: complete it and reply with the result \
         — your reply is returned to the invoking agent as data, not shown to the user."
    );
    let prompt_full = match build_identity(&callee.install_id) {
        Some(identity) => format!("{identity}\n\n---\n\n{note}\n\n{prompt}"),
        None => format!("{note}\n\n{prompt}"),
    };
    append_chat_turn(&callee.install_id, "user", &format!("[invoked by {host_label}] {prompt}"));
    let timeout = timeout_secs.unwrap_or(600).clamp(30, 900);
    let outcome = crate::agents::run_agent_chat_turn_outcome(
        &coding_agent,
        &prompt_full,
        cwd.as_deref(),
        &extra_env,
        None,
        &claude_args,
        &codex_args,
        &opencode_policy,
        false,
        timeout,
    );
    drop(run_token);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0);
    let outcome_label = match &outcome {
        crate::agents::TurnRun::Ok(_) => "ok",
        _ => "error",
    };
    crate::even_agents::audit::note_agent_run(
        "invoke",
        &format!("chat:{}", callee.install_id),
        host_install,
        cwd.as_deref(),
        Some(outcome_label),
        now,
    );
    let name = callee_label(&callee);
    if let crate::agents::TurnRun::Ok(text) = &outcome {
        append_chat_turn(&callee.install_id, "assistant", text);
        return serde_json::json!({
            "ok": true,
            "install_id": callee.install_id,
            "slug": mention_slug(&name),
            "name": name,
            "coding_agent": coding_agent,
            "result": { "text": text },
        });
    }
    let code = turn_run_error_code(&outcome).unwrap_or("callee_failed");
    let message = match &outcome {
        crate::agents::TurnRun::TimedOut => format!("{name} did not finish within {timeout}s"),
        crate::agents::TurnRun::SpawnFailed => format!("{name} could not be launched"),
        crate::agents::TurnRun::ExitFailed(e) => format!("{name} failed: {e}"),
        crate::agents::TurnRun::Ok(_) => unreachable!(),
    };
    invoke_failure(code, &message)
}

/// The Even control-plane bridge env, so the chatting agent can drive the in-app
/// browser etc. (same vars Even injects into panes). Empty if the bridge is down.
fn bridge_env(app: &tauri::AppHandle) -> Vec<(String, String)> {
    let mut env = Vec::new();
    let state = app.state::<crate::bridge::BridgeState>();
    let origin = state.origin.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let token = state.token.lock().unwrap_or_else(|e| e.into_inner()).clone();
    if let (Some(o), Some(t)) = (origin, token) {
        env.push(("EVEN_BROWSER_URL".into(), o));
        env.push(("EVEN_BROWSER_TOKEN".into(), t));
    }
    env
}

/// Environment for one chat turn: the bridge, plus the tags that make the
/// PreToolUse gate hook engage. Without EVEN_AGENT_RUN the hook exits at its
/// first line, so a chat agent would run entirely ungated — which is how these
/// runs behaved before, and why they once needed a permission-skipping flag.
/// A human label for this chat, used on approval cards and in the ledger.
/// The install's own label ("Release notes writer"), or `None` when the install
/// is unknown or unlabelled. Even Memory names an agent's behaviour after this
/// (`memory_capture::agent_label`), so a correction pattern reads as "opencode's
/// drafts" instead of a 32-hex install id.
pub(crate) fn install_label(install_id: &str) -> Option<String> {
    find_install(install_id)
        .and_then(|r| r.display_name)
        .filter(|s| !s.trim().is_empty())
}

fn display_name(install_id: &str) -> String {
    find_install(install_id)
        .and_then(|r| r.display_name)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Even chat".to_string())
}

/// Environment for one chat run, plus the credential that makes its identity
/// real (WP16 / B2).
///
/// `EVEN_AGENT_RUN` names the install; `EVEN_AGENT_TOKEN` PROVES it. The token
/// is minted here, reaches only this run's child process, and is revoked when
/// the returned `RunToken` drops, so the caller must hold that guard for as
/// long as the run may call the bridge. A run without a token still works; it
/// simply has no agent identity at the bridge, so `/memory/*` refuses it.
fn chat_env(
    app: &tauri::AppHandle,
    install_id: &str,
    identity: &str,
) -> (Vec<(String, String)>, Option<run_tokens::RunToken>) {
    let mut env = bridge_env(app);
    env.push(("EVEN_AGENT_RUN".into(), format!("chat:{install_id}")));
    env.push(("EVEN_AGENT_IDENTITY".into(), identity.to_string()));
    let token = match run_tokens::mint(install_id) {
        Ok(t) => {
            env.push((run_tokens::TOKEN_ENV.into(), t.value().to_string()));
            Some(t)
        }
        // Never fatal to the chat, and never a fallback to an unauthenticated
        // identity: the agent runs, and its memory reads fail closed. The value
        // is never logged, only the fact that minting failed.
        Err(e) => {
            eprintln!("even: no agent run token for {install_id} ({e}); its memory reads will be refused");
            None
        }
    };
    env.extend(custom_secret_env(install_id));
    (env, token)
}

/// The secret_ref for a user-defined per-agent secret (Settings tab key/value store).
fn custom_secret_ref(install_id: &str, key: &str) -> String {
    format!("even-secret://local-keychain/agent/{install_id}/{key}")
}

/// Valid custom-secret key: 1-64 chars of letters/digits/underscore. The agent sees
/// it as `EVEN_SECRET_<KEY uppercased>`.
fn valid_secret_key(key: &str) -> bool {
    !key.is_empty() && key.len() <= 64 && key.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// Resolve the install's user-defined secrets through the broker (scope policy +
/// fail-closed audit) into EVEN_SECRET_<KEY> env vars for the chat process. A
/// missing or denied secret is skipped, never fatal to the chat.
fn custom_secret_env(install_id: &str) -> Vec<(String, String)> {
    use crate::even_agents::secrets::{broker, MaterializeFormat, MaterializeRequest, ResolveRequest, SecretRef};
    let Some(rec) = find_install(install_id) else { return Vec::new() };
    let now = now_secs();
    let mut out = Vec::new();
    for key in &rec.custom_secrets {
        let Ok(sref) = SecretRef::parse(&custom_secret_ref(install_id, key)) else { continue };
        let req = ResolveRequest {
            secret_ref: sref,
            subject: "agent-chat".into(),
            package: rec.package_id.clone(),
            workspace: install_id.to_string(),
            purpose: "chat_env".into(),
        };
        let name = format!("EVEN_SECRET_{}", key.to_ascii_uppercase());
        let Ok(handle) = broker().resolve(req, now) else { continue };
        let Ok(m) = broker().materialize(MaterializeRequest {
            handle,
            consumer: "chat-env".into(),
            ttl_seconds: 900,
            format: MaterializeFormat::Env { name: name.clone() },
            now_unix: now,
        }) else {
            continue;
        };
        if let Ok(v) = std::str::from_utf8(m.secret_bytes()) {
            out.push((name, v.to_string()));
        }
    }
    out
}

// ---------------- durable on-disk chat history (GAP-10) ----------------

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChatTurn {
    pub role: String, // "user" | "assistant"
    pub text: String,
    pub ts: i64,
    /// The chat thread this turn belongs to. None is the agent's original
    /// thread (every turn written before threads existed); the panel can open
    /// more, and each replays and clears only its own turns.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thread: Option<String>,
}

/// A thread id from the panel: short and filename-safe, or None for the
/// original thread. Anything else is treated as the original thread.
fn norm_thread(thread: Option<&str>) -> Option<String> {
    let t = thread?.trim();
    if t.is_empty() || t.len() > 64 || !t.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_') {
        return None;
    }
    Some(t.to_string())
}

fn chat_history_path(install_id: &str) -> Result<PathBuf, String> {
    Ok(installer::root()?.join("runs").join(install_id).join("chat.jsonl"))
}

fn now_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Best-effort durable append of a chat turn to the original thread.
fn append_chat_turn(install_id: &str, role: &str, text: &str) {
    append_chat_turn_in(install_id, None, role, text)
}

/// Best-effort durable append of a chat turn (survives a localStorage clear; auditable).
fn append_chat_turn_in(install_id: &str, thread: Option<&str>, role: &str, text: &str) {
    if text.trim().is_empty() {
        return;
    }
    let Ok(p) = chat_history_path(install_id) else { return };
    if let Some(parent) = p.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let turn = ChatTurn {
        role: role.to_string(),
        text: text.to_string(),
        ts: now_secs(),
        thread: thread.map(str::to_string),
    };
    if let Ok(mut line) = serde_json::to_string(&turn) {
        line.push('\n');
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&p) {
            use std::io::Write;
            let _ = f.write_all(line.as_bytes());
        }
    }
    // Even Memory WP3 capture: mirror the turn into the memory spool (source
    // "agent", kind "chat_turn", session = install id; settings-gated).
    crate::memory_capture::spool_chat_turn(install_id, role, text);
}

/// Role of the marker "Clear chat" writes into the transcript. The transcript is
/// the durable, auditable record, so clearing must not delete it — it starts a
/// new THREAD inside it. Everything before the last marker is history the agent
/// is no longer meant to remember.
const RESET_ROLE: &str = "reset";

fn read_chat_lines(install_id: &str) -> Vec<ChatTurn> {
    let Ok(p) = chat_history_path(install_id) else { return Vec::new() };
    let Ok(data) = std::fs::read_to_string(&p) else { return Vec::new() };
    data.lines()
        .filter(|l| !l.trim().is_empty())
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect()
}

fn read_chat_history(install_id: &str, thread: Option<&str>, limit: usize) -> Vec<ChatTurn> {
    thread_turns(read_chat_lines(install_id), thread, limit)
}

/// One thread's live turns: only that thread's lines (other threads of the
/// same agent are separate conversations), only after its last "Clear chat",
/// and at most `limit` of the newest.
fn thread_turns(mut turns: Vec<ChatTurn>, thread: Option<&str>, limit: usize) -> Vec<ChatTurn> {
    turns.retain(|t| t.thread.as_deref() == thread);
    if let Some(i) = turns.iter().rposition(|t| t.role == RESET_ROLE) {
        turns.drain(0..=i);
    }
    if turns.len() > limit {
        turns.drain(0..turns.len() - limit);
    }
    turns
}

/// The agent's durable chat history (newest last), for the History tab. Shows
/// every thread, markers excluded.
#[tauri::command]
pub fn even_agent_chat_history(install_id: String) -> Result<Vec<ChatTurn>, String> {
    let mut turns = read_chat_lines(&install_id);
    turns.retain(|t| t.role != RESET_ROLE);
    if turns.len() > 1000 {
        turns.drain(0..turns.len() - 1000);
    }
    Ok(turns)
}

/// End the current thread: "Clear chat" in the panel calls this so the next turn
/// starts with no memory of what came before, while the durable transcript (and
/// the History tab) keep the whole record.
#[tauri::command]
pub fn even_agent_chat_reset(install_id: String, thread: Option<String>) -> Result<(), String> {
    let p = chat_history_path(&install_id)?;
    if !p.exists() {
        return Ok(()); // nothing recorded yet: already a clean thread
    }
    let turn = ChatTurn {
        role: RESET_ROLE.to_string(),
        text: "cleared".into(),
        ts: now_secs(),
        thread: norm_thread(thread.as_deref()),
    };
    let mut line = serde_json::to_string(&turn).map_err(|e| e.to_string())?;
    line.push('\n');
    use std::io::Write;
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&p)
        .and_then(|mut f| f.write_all(line.as_bytes()))
        .map_err(|e| format!("could not clear the thread: {e}"))
}

/// How many prior turns a fresh (non-resumed) run gets replayed, and the byte
/// ceiling for the whole transcript block. Newest turns win: an old turn is
/// dropped before a recent one when the budget is tight.
const HISTORY_TURNS: usize = 40;
const HISTORY_CHARS: usize = 24_000;
/// A single replayed turn is truncated to this much text, so one enormous paste
/// cannot eat the whole budget.
const HISTORY_TURN_CHARS: usize = 4_000;

fn clip(s: &str, max: usize) -> String {
    let t = s.trim();
    if t.chars().count() <= max {
        return t.to_string();
    }
    let head: String = t.chars().take(max).collect();
    format!("{head}\n[… turn truncated …]")
}

/// Replay the thread so a run that is NOT resuming a CLI session still knows
/// what was said. Even keeps its own durable transcript per install
/// (`runs/<install_id>/chat.jsonl`), so thread memory does not depend on the
/// coding agent's session store still holding the conversation — which is what
/// made every fresh turn read as a brand-new conversation.
///
/// `turns` must NOT include the message being sent this turn.
fn history_preamble(turns: &[ChatTurn]) -> Option<String> {
    let recent: &[ChatTurn] = if turns.len() > HISTORY_TURNS {
        &turns[turns.len() - HISTORY_TURNS..]
    } else {
        turns
    };
    // Build newest-first so trimming to the byte budget drops the OLDEST turns,
    // then flip back to chronological order for the prompt.
    let mut blocks: Vec<String> = Vec::new();
    let mut used = 0usize;
    for t in recent.iter().rev() {
        let text = clip(&t.text, HISTORY_TURN_CHARS);
        if text.is_empty() {
            continue;
        }
        let who = if t.role == "assistant" { "You" } else { "User" };
        let block = format!("{who}: {text}");
        if used + block.len() > HISTORY_CHARS {
            break;
        }
        used += block.len();
        blocks.push(block);
    }
    if blocks.is_empty() {
        return None;
    }
    blocks.reverse();
    Some(format!(
        "## Conversation so far\n\nThis is an ONGOING conversation with the same user. \
         Earlier turns in this thread, oldest first:\n\n{}\n\n\
         Treat the message below as the next turn of that conversation, not as a new \
         request. Do not greet the user again or re-introduce yourself.",
        blocks.join("\n\n")
    ))
}

/// Save a pasted image (clipboard paste into the chat composer) to
/// `~/.even/attachments/paste-<ts>.<ext>` and return the path, so it can ride
/// along as a normal file attachment.
#[tauri::command]
pub fn even_agent_save_pasted(data_b64: String, ext: String) -> Result<String, String> {
    use base64::Engine as _;
    // Cap BEFORE decoding so an oversized paste never allocates its decoded form.
    if data_b64.len() > 32 * 1024 * 1024 * 4 / 3 + 4 {
        return Err("pasted file exceeds 32 MB".into());
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data_b64.as_bytes())
        .map_err(|e| e.to_string())?;
    let ext: String = ext
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(8)
        .collect();
    let ext = if ext.is_empty() { "png".to_string() } else { ext };
    let home = crate::home_var().map_err(|e| e.to_string())?;
    let dir = std::path::PathBuf::from(home).join(".even").join("attachments");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let path = dir.join(format!("paste-{}.{ext}", now_secs()));
    std::fs::write(&path, &bytes).map_err(|e| e.to_string())?;
    Ok(path.to_string_lossy().into_owned())
}

/// Native multi-file picker for chat attachments (pictures, docs, anything).
/// Returns the chosen paths; empty if cancelled. The paths are handed to the
/// agent in the message text — the file contents never cross the IPC boundary.
#[tauri::command]
pub async fn even_agent_pick_attachments() -> Result<Vec<String>, String> {
    let files = rfd::AsyncFileDialog::new()
        .set_title("Attach files to the agent chat")
        .pick_files()
        .await;
    Ok(files
        .unwrap_or_default()
        .into_iter()
        .map(|h| h.path().to_string_lossy().into_owned())
        .collect())
}

/// Send one chat turn to an installed agent and return its reply. Async: the agent
/// runs off the main thread so the UI stays responsive. `agent` overrides which
/// coding agent handles it; `cwd` is the workspace (defaults to the agent's CWD).
#[tauri::command]
pub async fn even_agent_chat_send(
    app: tauri::AppHandle,
    install_id: String,
    message: String,
    cwd: Option<String>,
    agent: Option<String>,
    model: Option<String>,
) -> Result<ChatReply, String> {
    let message = message.trim().to_string();
    if message.is_empty() {
        return Err("empty message".into());
    }
    let agent = resolve_chat_agent(&install_id, agent.as_deref())?;
    let identity_label = display_name(&install_id);
    // `run_token` is this turn's credential: held until the agent process is
    // done, then dropped, which revokes it.
    let (extra_env, run_token) = chat_env(&app, &install_id, &identity_label);
    let opencode_policy = OpencodePolicy::from_env(opencode_policy_env(&install_id));
    let claude_args = claude_perm_args(&install_id);
    let codex_args = codex_policy_args_for(&install_id, false);
    let user_msg = message.clone();
    let prompt = match build_identity(&install_id) {
        Some(identity) => format!("{identity}\n\n---\n\n{message}"),
        None => message,
    };
    let agent_run = agent.clone();
    let text = tauri::async_runtime::spawn_blocking(move || {
        crate::agents::run_agent_chat_turn(&agent_run, &prompt, cwd.as_deref(), &extra_env, model.as_deref(), &claude_args, &codex_args, &opencode_policy, false, 600)
    })
    .await
    .map_err(|e| format!("chat task panicked: {e}"))??;
    drop(run_token); // the turn is over: its token stops authenticating here
    append_chat_turn(&install_id, "user", &user_msg);
    append_chat_turn(&install_id, "assistant", &text);
    Ok(ChatReply { agent, text })
}

// ---------------- streaming chat (S-UI-2b v2) ----------------

#[derive(Clone, Serialize)]
struct StreamMsg {
    request_id: String,
    /// "delta" | "reasoning" | "tool" | "tool_result" | "session" | "done" | "error"
    kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    session_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    agent: Option<String>,
    // Tool-call detail so the UI can show real parameters + output (not just the
    // name). `tool_id` correlates a "tool" event with its later "tool_result".
    #[serde(skip_serializing_if = "Option::is_none", rename = "toolId")]
    tool_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", rename = "toolInput")]
    tool_input: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", rename = "toolOutput")]
    tool_output: Option<String>,
}

/// Start a streaming chat turn. Returns immediately; results stream as Tauri events
/// named "even-agent-chat" (filter by request_id): kind = delta (text chunk) | reasoning
/// (chain-of-thought / extended thinking) | tool (a tool the agent is using) | session
/// (session_id for multi-turn resume) | done | error. Claude streams token-by-token (and
/// thinking, when enabled); codex/opencode fall back to one delta + done.
#[tauri::command]
pub fn even_agent_chat_start(
    app: tauri::AppHandle,
    install_id: String,
    message: String,
    cwd: Option<String>,
    agent: Option<String>,
    model: Option<String>,
    request_id: String,
    resume_session: Option<String>,
    thread: Option<String>,
) -> Result<(), String> {
    use tauri::Emitter;
    let thread = norm_thread(thread.as_deref());
    let message = message.trim().to_string();
    if message.is_empty() {
        return Err("empty message".into());
    }
    let agent = resolve_chat_agent(&install_id, agent.as_deref())?;
    let identity_label = display_name(&install_id);
    let (extra_env, run_token) = chat_env(&app, &install_id, &identity_label);
    let opencode_policy = OpencodePolicy::from_env(opencode_policy_env(&install_id));
    let claude_args = claude_perm_args(&install_id);
    let resuming = resume_session.as_deref().map(|s| !s.is_empty()).unwrap_or(false);
    let user_msg = message.clone();
    // @even-<agent> mentions: when the message tags other installed agents,
    // append the delegation instructions (every turn — mentions can appear
    // mid-conversation, and a resumed session has not seen the preamble for a
    // newly tagged agent).
    let mentions = parse_mentions(&message, &install_id);
    // Codex only: a turn that may delegate needs the loopback bridge reachable
    // from inside codex's (default network-sealed) sandbox.
    let delegating = !mentions.is_empty();
    let codex_args = codex_policy_args_for(&install_id, delegating);
    let message = if mentions.is_empty() {
        message
    } else {
        format!("{message}{}", delegation_preamble(&mentions))
    };
    // Thread memory. A resumed run already carries the conversation in the coding
    // agent's own session, so it gets the bare message. A FRESH run gets identity
    // plus Even's own transcript of the thread replayed into the prompt — read
    // BEFORE this turn is appended, so the message is not duplicated. That is what
    // keeps a chat continuous when there is no session to resume: a first turn
    // after a restart, an agent the CLI cannot resume, or a session the CLI has
    // since pruned.
    let prior = read_chat_history(&install_id, thread.as_deref(), HISTORY_TURNS);
    let fresh_prompt = {
        let with_history = match history_preamble(&prior) {
            Some(h) => format!("{h}\n\n---\n\n{message}"),
            None => message.clone(),
        };
        match build_identity(&install_id) {
            Some(identity) => format!("{identity}\n\n---\n\n{with_history}"),
            None => with_history,
        }
    };
    // A resumed turn sends the bare message and keeps `fresh_prompt` in reserve:
    // it is what the retry runs on if the session turns out to be unresumable.
    let prompt = if resuming { message } else { fresh_prompt.clone() };
    let retry_prompt = fresh_prompt;

    // Durable history: record the user turn now; accumulate the streamed assistant text and
    // record it when the turn completes.
    append_chat_turn_in(&install_id, thread.as_deref(), "user", &user_msg);
    let hist_install = install_id.clone();
    let hist_thread = thread.clone();
    let assistant_acc = std::sync::Arc::new(std::sync::Mutex::new(String::new()));
    let acc_for_emit = assistant_acc.clone();

    std::thread::spawn(move || {
        use std::sync::atomic::{AtomicBool, Ordering};
        // A resumed turn is attempted first; if the coding agent cannot resume the
        // session (pruned transcript, a session from another machine, a CLI that
        // renumbered its threads) the run dies without producing anything. Rather
        // than surface that as a dead end, the turn is retried fresh with the
        // thread replayed from Even's own transcript. `produced` marks that the
        // attempt got real output, so a mid-stream failure is never retried (that
        // would duplicate the answer); `swallowed` holds the first attempt's error
        // so it can still be reported if the retry is not taken.
        let produced = AtomicBool::new(false);
        let retrying = AtomicBool::new(false);
        let swallowed: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

        let emit = |kind: &str, text: Option<String>, name: Option<String>, session_id: Option<String>| {
            if kind == "delta" {
                if let Some(t) = text.as_ref() {
                    if let Ok(mut a) = acc_for_emit.lock() {
                        a.push_str(t);
                    }
                }
            }
            // "done" means the CLI ran the turn to completion — even a turn whose
            // answer was empty must never be re-run. delta/reasoning cover the
            // other case: a run that produced output and then failed mid-stream.
            if kind == "done"
                || (matches!(kind, "delta" | "reasoning")
                    && text.as_deref().is_some_and(|t| !t.is_empty()))
            {
                produced.store(true, Ordering::Relaxed);
            }
            // First attempt of a RESUMED turn: hold the error back until we know
            // whether the retry runs, so the user never sees a spurious failure.
            if kind == "error"
                && resuming
                && !retrying.load(Ordering::Relaxed)
                && !produced.load(Ordering::Relaxed)
            {
                *swallowed.lock().unwrap_or_else(|e| e.into_inner()) = text;
                return;
            }
            let _ = app.emit(
                "even-agent-chat",
                StreamMsg {
                    request_id: request_id.clone(),
                    kind: kind.to_string(),
                    text,
                    name,
                    session_id,
                    agent: Some(agent.clone()),
                    tool_id: None,
                    tool_input: None,
                    tool_output: None,
                },
            );
        };

        // Tool detail events (params + output), correlated by `id`. kind is "tool"
        // (name + optional input) or "tool_result" (output). The UI upserts a tool
        // block by id, so a "tool" then its "tool_result" fill one block.
        let emit_tool = |kind: &str,
                         id: String,
                         name: Option<String>,
                         input: Option<String>,
                         output: Option<String>| {
            // Tool activity counts as real output: a turn that got this far must
            // never be retried, or its side effects would run twice.
            produced.store(true, Ordering::Relaxed);
            let _ = app.emit(
                "even-agent-chat",
                StreamMsg {
                    request_id: request_id.clone(),
                    kind: kind.to_string(),
                    text: None,
                    name,
                    session_id: None,
                    agent: Some(agent.clone()),
                    tool_id: Some(id),
                    tool_input: input,
                    tool_output: output,
                },
            );
        };

        let run_turn = |prompt: &str, resume: Option<&str>| match agent.as_str() {
            "claude" => stream_claude(
                &install_id,
                prompt,
                cwd.as_deref(),
                &extra_env,
                model.as_deref(),
                resume,
                &claude_args,
                &emit,
                &emit_tool,
            ),
            "codex" => stream_codex(
                &install_id,
                prompt,
                cwd.as_deref(),
                &extra_env,
                model.as_deref(),
                &codex_args,
                resume,
                &emit,
                &emit_tool,
            ),
            "opencode" => stream_opencode(
                &install_id,
                prompt,
                cwd.as_deref(),
                &extra_env,
                model.as_deref(),
                resume,
                &opencode_policy,
                &emit,
            ),
            // Unknown agent: one-shot fallback.
            _ => match crate::agents::run_agent_chat_turn(&agent, prompt, cwd.as_deref(), &extra_env, model.as_deref(), &claude_args, &codex_args, &opencode_policy, delegating, 600) {
                Ok(text) => {
                    emit("delta", Some(text), None, None);
                    emit("done", None, None, None);
                }
                Err(e) => emit("error", Some(e), None, None),
            },
        };

        run_turn(&prompt, resume_session.as_deref());

        // The resume could not be started and nothing came back: run the turn
        // again from scratch, with the thread replayed from Even's transcript, so
        // a dead session id degrades into a fresh-but-informed turn instead of an
        // error. If the retry is not taken, the held-back error is released now so
        // the UI still terminates the stream.
        let failed_cold = resuming && !produced.load(Ordering::Relaxed);
        if failed_cold {
            retrying.store(true, Ordering::Relaxed);
            run_turn(&retry_prompt, None);
        } else if let Some(err) = swallowed.lock().unwrap_or_else(|e| e.into_inner()).take() {
            emit("error", Some(err), None, None);
        }

        // Stream finished: the agent process is gone, so its credential goes with
        // it. (The guard is owned by this thread, so a panic revokes it too.)
        drop(run_token);
        // Persist the accumulated assistant turn (best-effort).
        let final_text = assistant_acc.lock().map(|a| a.clone()).unwrap_or_default();
        append_chat_turn_in(&hist_install, hist_thread.as_deref(), "assistant", &final_text);
    });
    Ok(())
}

/// Capability-derived Claude permission flags for an install (S4-runtime). Empty for a
/// legacy record without persisted grants — those are supervised by the gate hook
/// instead, which escalates every MCP call to an approval card ("Always allow" then
/// starts building the record a real grant set).
fn claude_perm_args(install_id: &str) -> Vec<String> {
    // Phone/Telegram-initiated ad-hoc chats (synthetic `pager:` install id) are
    // driven by the user from a paired device, against a folder they pinned.
    //
    // They used to run with permissions switched off so tool calls worked
    // at all. They no longer do: the run is tagged with EVEN_AGENT_RUN (see
    // `chat_env`), which engages the PreToolUse gate hook. The hook AUTO-ALLOWS
    // everything non-risky — so the agent stays just as autonomous — and pauses
    // only on risky Bash or a destructive MCP call, which then needs a human on
    // whichever surface is paired. That is strictly better than skipping
    // permissions outright, and it is the same posture a terminal launch gets.
    if install_id.starts_with("pager:") {
        return Vec::new();
    }
    match find_install(install_id) {
        // User-enabled auto mode: skip the capability allowlist, keep credential denies.
        Some(r) if r.auto_mode => crate::even_agents::policy::claude_bypass_args(),
        Some(r) => match r.policy_grants {
            Some(g) => crate::even_agents::policy::claude_permission_args(&g),
            // Legacy record: hook-supervised, but credential paths stay denied.
            None => crate::even_agents::policy::claude_legacy_args(),
        },
        None => Vec::new(),
    }
}

/// Capability-derived codex `-c` args for an install (R2). Legacy records and
/// auto mode still get the credential read-denies; they are never bypassed.
fn codex_policy_args_for(install_id: &str, allow_network: bool) -> Vec<String> {
    use crate::even_agents::policy;
    if install_id.starts_with("pager:") {
        return policy::codex_credential_deny_args(allow_network);
    }
    match find_install(install_id) {
        Some(r) if r.auto_mode => policy::codex_credential_deny_args(allow_network),
        Some(r) => match r.policy_grants {
            Some(g) => policy::codex_policy_args(&g, allow_network),
            None => policy::codex_credential_deny_args(allow_network),
        },
        None => policy::codex_credential_deny_args(allow_network),
    }
}

/// The per-run opencode environment for an install (R2): the generated
/// `permission` config plus the shell allowlist the gate hook enforces as
/// defense-in-depth. Never returns "permissions off": a legacy record or auto
/// mode still carries the credential-path denies.
fn opencode_policy_env(install_id: &str) -> Vec<(String, String)> {
    use crate::even_agents::policy;
    let credential_only = || {
        (
            policy::opencode_credential_deny_config_json(),
            "any".to_string(),
            String::new(),
        )
    };
    let (cfg, mode, allow) = if install_id.starts_with("pager:") {
        credential_only()
    } else {
        match find_install(install_id) {
            Some(r) if r.auto_mode => credential_only(),
            Some(r) => match r.policy_grants {
                Some(g) => (
                    policy::opencode_config_json(&g),
                    policy::opencode_bash_mode(&g),
                    policy::opencode_bash_allow(&g),
                ),
                None => credential_only(),
            },
            None => credential_only(),
        }
    };
    vec![
        ("OPENCODE_CONFIG_CONTENT".into(), cfg),
        ("EVEN_AGENT_BASH_MODE".into(), mode),
        ("EVEN_AGENT_BASH_ALLOW".into(), allow),
    ]
}

/// The per-run opencode environment for an INVOKED agent, compiled from its
/// EFFECTIVE (credential-denied + intersected) policy instead of its raw install
/// record — the opencode counterpart of `claude_perm_args_effective` /
/// `codex_args_effective`.
///
/// `invoke_agent` intersects the callee's grants with the caller's before the run
/// (see `policy::effective_policy`), so `policy.grants` — not the persisted
/// record — is what must reach `OPENCODE_CONFIG_CONTENT`. Compiling from the raw
/// record here would hand a narrowed callee its full envelope and defeat the
/// intersection. `None` grants (legacy) and user-enabled auto mode still carry the
/// credential-path denies: this never returns "permissions off".
fn opencode_policy_env_effective(
    install_id: &str,
    policy: &crate::even_agents::policy::PolicyInvocation,
) -> Vec<(String, String)> {
    use crate::even_agents::policy;
    let credential_only = || {
        (
            policy::opencode_credential_deny_config_json(),
            "any".to_string(),
            String::new(),
        )
    };
    let (cfg, mode, allow) = if install_id.starts_with("pager:") {
        credential_only()
    } else if policy.auto_mode {
        credential_only()
    } else {
        match &policy.grants {
            Some(g) => (
                policy::opencode_config_json(g),
                policy::opencode_bash_mode(g),
                policy::opencode_bash_allow(g),
            ),
            None => credential_only(),
        }
    };
    vec![
        ("OPENCODE_CONFIG_CONTENT".into(), cfg),
        ("EVEN_AGENT_BASH_MODE".into(), mode),
        ("EVEN_AGENT_BASH_ALLOW".into(), allow),
    ]
}

/// Flatten a Claude tool_result `content` (a string, or an array of text/other
/// blocks) into displayable text for the tool block's output.
fn tool_result_text(content: Option<&serde_json::Value>) -> String {
    match content {
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(serde_json::Value::Array(arr)) => arr
            .iter()
            .filter_map(|b| b.get("text").and_then(|t| t.as_str()).map(String::from))
            .collect::<Vec<_>>()
            .join("\n"),
        Some(other) => other.to_string(),
        None => String::new(),
    }
}

#[allow(clippy::too_many_arguments)]
fn stream_claude(
    install_id: &str,
    prompt: &str,
    cwd: Option<&str>,
    extra_env: &[(String, String)],
    model: Option<&str>,
    resume_session: Option<&str>,
    claude_args: &[String],
    emit: &dyn Fn(&str, Option<String>, Option<String>, Option<String>),
    emit_tool: &dyn Fn(&str, String, Option<String>, Option<String>, Option<String>),
) {
    // content-block index -> (tool_use id, name, accumulated input JSON). Claude
    // streams a tool call's args as `input_json_delta` chunks between
    // content_block_start and content_block_stop; we accumulate and flush on stop.
    let mut tool_blocks: std::collections::HashMap<i64, (String, String, String)> =
        std::collections::HashMap::new();
    use std::io::{BufRead, BufReader};
    let mut child = match crate::agents::spawn_claude_stream(prompt, cwd, extra_env, model, resume_session, claude_args) {
        Ok(c) => c,
        Err(e) => {
            emit("error", Some(e), None, None);
            return;
        }
    };
    crate::even_agents::procmon::register(install_id, "claude", child.id(), now_secs());
    let Some(stdout) = child.stdout.take() else {
        emit("error", Some("no stdout from claude".into()), None, None);
        return;
    };
    let mut saw_result = false;
    for line in BufReader::new(stdout).lines() {
        let line = match line {
            Ok(l) => l,
            Err(_) => break,
        };
        if line.trim().is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        match v.get("type").and_then(|t| t.as_str()) {
            Some("system") => {
                if v.get("subtype").and_then(|s| s.as_str()) == Some("init") {
                    if let Some(sid) = v.get("session_id").and_then(|s| s.as_str()) {
                        emit("session", None, None, Some(sid.to_string()));
                    }
                }
            }
            Some("stream_event") => {
                let ev = v.get("event");
                match ev.and_then(|e| e.get("type")).and_then(|t| t.as_str()) {
                    Some("content_block_delta") => {
                        let delta = ev.and_then(|e| e.get("delta"));
                        // Text deltas -> the answer.
                        if let Some(txt) = delta.and_then(|d| d.get("text")).and_then(|t| t.as_str()) {
                            if !txt.is_empty() {
                                emit("delta", Some(txt.to_string()), None, None);
                            }
                        }
                        // Extended-thinking deltas -> chain-of-thought (rendered separately).
                        if delta.and_then(|d| d.get("type")).and_then(|t| t.as_str()) == Some("thinking_delta") {
                            if let Some(th) = delta.and_then(|d| d.get("thinking")).and_then(|t| t.as_str()) {
                                if !th.is_empty() {
                                    emit("reasoning", Some(th.to_string()), None, None);
                                }
                            }
                        }
                        // Tool-args deltas -> accumulate this block's input JSON.
                        if delta.and_then(|d| d.get("type")).and_then(|t| t.as_str()) == Some("input_json_delta") {
                            if let (Some(idx), Some(pj)) = (
                                ev.and_then(|e| e.get("index")).and_then(|i| i.as_i64()),
                                delta.and_then(|d| d.get("partial_json")).and_then(|p| p.as_str()),
                            ) {
                                if let Some(b) = tool_blocks.get_mut(&idx) {
                                    b.2.push_str(pj);
                                }
                            }
                        }
                    }
                    Some("content_block_start") => {
                        let cb = ev.and_then(|e| e.get("content_block"));
                        if cb.and_then(|c| c.get("type")).and_then(|t| t.as_str()) == Some("tool_use") {
                            let idx = ev.and_then(|e| e.get("index")).and_then(|i| i.as_i64()).unwrap_or(0);
                            let id = cb
                                .and_then(|c| c.get("id"))
                                .and_then(|i| i.as_str())
                                .map(String::from)
                                .unwrap_or_else(|| format!("tool-{idx}"));
                            let name = cb.and_then(|c| c.get("name")).and_then(|n| n.as_str()).unwrap_or("tool").to_string();
                            // Show the block immediately (running); input fills in on stop.
                            emit_tool("tool", id.clone(), Some(name.clone()), None, None);
                            tool_blocks.insert(idx, (id, name, String::new()));
                        }
                    }
                    Some("content_block_stop") => {
                        let idx = ev.and_then(|e| e.get("index")).and_then(|i| i.as_i64()).unwrap_or(0);
                        if let Some((id, name, input)) = tool_blocks.remove(&idx) {
                            let input = if input.trim().is_empty() { None } else { Some(input) };
                            emit_tool("tool", id, Some(name), input, None);
                        }
                    }
                    _ => {}
                }
            }
            // Tool results come back as `user` messages; correlate by tool_use_id.
            Some("user") => {
                if let Some(content) = v.pointer("/message/content").and_then(|c| c.as_array()) {
                    for block in content {
                        if block.get("type").and_then(|t| t.as_str()) == Some("tool_result") {
                            if let Some(id) = block.get("tool_use_id").and_then(|i| i.as_str()) {
                                emit_tool(
                                    "tool_result",
                                    id.to_string(),
                                    None,
                                    None,
                                    Some(tool_result_text(block.get("content"))),
                                );
                            }
                        }
                    }
                }
            }
            Some("result") => {
                saw_result = true;
                let sid = v.get("session_id").and_then(|s| s.as_str()).map(String::from);
                if v.get("is_error").and_then(|b| b.as_bool()).unwrap_or(false) {
                    let msg = v
                        .get("result")
                        .and_then(|r| r.as_str())
                        .unwrap_or("the agent reported an error")
                        .to_string();
                    emit("error", Some(msg), None, sid);
                } else {
                    emit("done", None, None, sid);
                }
            }
            _ => {}
        }
    }
    let status = child.wait();
    if !saw_result {
        match status {
            Ok(s) if s.success() => emit("done", None, None, None),
            _ => emit("error", Some("the claude agent exited before completing".into()), None, None),
        }
    }
}

/// The assistant text of a codex `item.completed` event (agent_message items only).
fn codex_item_text(item: &serde_json::Value) -> Option<String> {
    if item.get("type").and_then(|t| t.as_str()) == Some("agent_message") {
        return item.get("text").and_then(|t| t.as_str()).map(|s| s.to_string());
    }
    None
}

/// Stream a Codex turn: parse `codex exec --json` JSONL events (thread.started -> session,
/// agent_message items -> delta, command/tool items -> tool, turn end -> done).
#[allow(clippy::too_many_arguments)]
fn stream_codex(
    install_id: &str,
    prompt: &str,
    cwd: Option<&str>,
    extra_env: &[(String, String)],
    model: Option<&str>,
    codex_args: &[String],
    resume_session: Option<&str>,
    emit: &dyn Fn(&str, Option<String>, Option<String>, Option<String>),
    emit_tool: &dyn Fn(&str, String, Option<String>, Option<String>, Option<String>),
) {
    use std::io::{BufRead, BufReader};
    let mut child = match crate::agents::spawn_codex_stream(prompt, cwd, extra_env, model, codex_args, resume_session) {
        Ok(c) => c,
        Err(e) => {
            emit("error", Some(e), None, None);
            return;
        }
    };
    crate::even_agents::procmon::register(install_id, "codex", child.id(), now_secs());
    let Some(stdout) = child.stdout.take() else {
        emit("error", Some("no stdout from codex".into()), None, None);
        return;
    };
    let mut emitted = false;
    for line in BufReader::new(stdout).lines() {
        let line = match line {
            Ok(l) => l,
            Err(_) => break,
        };
        if line.trim().is_empty() {
            continue;
        }
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        match v.get("type").and_then(|t| t.as_str()) {
            Some("thread.started") => {
                if let Some(id) = v.get("thread_id").and_then(|s| s.as_str()) {
                    emit("session", None, None, Some(id.to_string()));
                }
            }
            Some("item.completed") => {
                if let Some(item) = v.get("item") {
                    if let Some(txt) = codex_item_text(item) {
                        if !txt.is_empty() {
                            emit("delta", Some(txt), None, None);
                            emitted = true;
                        }
                    } else {
                        let itype = item.get("type").and_then(|t| t.as_str()).unwrap_or("");
                        if itype.contains("command") || itype.contains("tool") || itype.contains("exec") || itype.contains("mcp") {
                            // Codex items arrive already completed, so name + input +
                            // output are all present here → one tool block, filled.
                            let cmd = item.get("command").and_then(|c| c.as_str());
                            let id = item
                                .get("id")
                                .and_then(|i| i.as_str())
                                .map(String::from)
                                .unwrap_or_else(|| format!("codex-{itype}-{}", cmd.unwrap_or("")));
                            let name = item.get("name").and_then(|n| n.as_str()).or(cmd).unwrap_or(itype).to_string();
                            let input = cmd
                                .map(String::from)
                                .or_else(|| item.get("arguments").map(|a| a.to_string()));
                            let mut output = item
                                .get("aggregated_output")
                                .and_then(|o| o.as_str())
                                .or_else(|| item.get("output").and_then(|o| o.as_str()))
                                .map(String::from)
                                .or_else(|| item.get("result").map(|r| r.as_str().map(String::from).unwrap_or_else(|| r.to_string())));
                            if let Some(code) = item.get("exit_code").and_then(|c| c.as_i64()) {
                                let note = format!("exit {code}");
                                output = Some(match output {
                                    Some(o) if !o.is_empty() => format!("{o}\n[{note}]"),
                                    _ => note,
                                });
                            }
                            emit_tool("tool", id, Some(name), input, output);
                        }
                    }
                }
            }
            Some("turn.failed") | Some("error") => {
                let msg = v
                    .pointer("/error/message")
                    .and_then(|m| m.as_str())
                    .unwrap_or("the codex agent reported an error")
                    .to_string();
                emit("error", Some(msg), None, None);
            }
            _ => {}
        }
    }
    match child.wait() {
        Ok(s) if s.success() => emit("done", None, None, None),
        _ if emitted => emit("done", None, None, None),
        _ => emit("error", Some("the codex agent exited before completing".into()), None, None),
    }
}

/// Stream an OpenCode turn: opencode `run` prints its response to stdout; stream it
/// line-by-line as deltas (best-effort; opencode has no documented token-stream format we
/// rely on here). `--model` + `--session` are threaded for selection + multi-turn.
fn stream_opencode(
    install_id: &str,
    prompt: &str,
    cwd: Option<&str>,
    extra_env: &[(String, String)],
    model: Option<&str>,
    resume_session: Option<&str>,
    // Required: opencode's permissions ride in its env, so they are a parameter
    // of this path rather than something `extra_env` may or may not carry.
    policy: &OpencodePolicy,
    emit: &dyn Fn(&str, Option<String>, Option<String>, Option<String>),
) {
    use std::io::{BufRead, BufReader};
    let mut child = match crate::agents::spawn_opencode_stream(prompt, cwd, extra_env, model, resume_session, policy) {
        Ok(c) => c,
        Err(e) => {
            emit("error", Some(e), None, None);
            return;
        }
    };
    crate::even_agents::procmon::register(install_id, "opencode", child.id(), now_secs());
    let Some(stdout) = child.stdout.take() else {
        emit("error", Some("no stdout from opencode".into()), None, None);
        return;
    };
    let mut emitted = false;
    for line in BufReader::new(stdout).lines() {
        let line = match line {
            Ok(l) => l,
            Err(_) => break,
        };
        emit("delta", Some(format!("{line}\n")), None, None);
        emitted = true;
    }
    match child.wait() {
        Ok(s) if s.success() => emit("done", None, None, None),
        _ if emitted => emit("done", None, None, None),
        _ => emit("error", Some("the opencode agent exited before completing".into()), None, None),
    }
}

// ---------------- model catalog (real, auto-updating) ----------------

#[derive(Clone, Debug, Serialize)]
pub struct ModelInfo {
    /// Value passed to the agent's `--model` (empty = the agent's default).
    pub id: String,
    pub label: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct AgentModels {
    pub agent: String,
    pub models: Vec<ModelInfo>,
}

/// Selectable models per agent, restricted to what each CLI actually accepts so
/// the picker never offers an inactive model:
/// - claude: the `/model` aliases (they resolve to the latest build).
/// - codex: the current codex lineup (`--model`; codex has no list command).
/// opencode is handled separately from a live `opencode models` query.
fn curated_models(agent: &str) -> Vec<ModelInfo> {
    match agent {
        "claude" => vec![
            ModelInfo { id: "opus".into(), label: "Claude Opus".into() },
            ModelInfo { id: "sonnet".into(), label: "Claude Sonnet".into() },
            ModelInfo { id: "haiku".into(), label: "Claude Haiku".into() },
            ModelInfo { id: "fable".into(), label: "Claude Fable".into() },
        ],
        "codex" => vec![
            ModelInfo { id: "gpt-5.5".into(), label: "gpt-5.5".into() },
            ModelInfo { id: "gpt-5-codex".into(), label: "gpt-5-codex".into() },
            ModelInfo { id: "gpt-5".into(), label: "gpt-5".into() },
            ModelInfo { id: "o3".into(), label: "o3".into() },
            ModelInfo { id: "o4-mini".into(), label: "o4-mini".into() },
        ],
        _ => vec![],
    }
}

/// The models the INSTALLED opencode can actually use, via `opencode models`
/// (one `provider/model` per line). Empty if opencode isn't installed / fails,
/// so the picker just shows "Auto".
fn opencode_models() -> Vec<ModelInfo> {
    let Some(mut c) = crate::agents::tool_command("opencode") else {
        return Vec::new();
    };
    let Ok(out) = c.arg("models").output() else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    // `opencode models` lists every configured model, including image /
    // embedding / vision ones (flux, bge, esm, paligemma, ...). Drop those so the
    // chat picker only offers text models.
    const NON_CHAT: &[&str] = &[
        "flux", "bge", "esm", "esmfold", "paligemma", "guard", "whisper", "tts",
        "embed", "rerank", "diffusion", "sdxl", "kontext", "schnell", "klein",
    ];
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty() && l.contains('/'))
        .filter(|l| {
            let low = l.to_lowercase();
            !NON_CHAT.iter().any(|k| low.contains(k))
        })
        .map(|l| ModelInfo { id: l.to_string(), label: l.to_string() })
        .collect()
}

/// Per-agent model catalog for the picker: "Auto (agent default)" plus only the
/// models the installed CLI actually accepts (claude /model aliases, codex
/// lineup, live opencode list). Deduped by id.
#[tauri::command]
pub async fn even_agent_models(install_id: String) -> Result<Vec<AgentModels>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        use std::collections::HashSet;
        let agents = even_agent_chat_agents(install_id);
        let mut out = Vec::new();
        for agent in agents {
            let mut models = vec![ModelInfo { id: String::new(), label: "Auto (agent default)".into() }];
            let mut seen: HashSet<String> = HashSet::new();
            let list = match agent.as_str() {
                "opencode" => opencode_models(),
                other => curated_models(other),
            };
            for m in list {
                if seen.insert(m.id.to_lowercase()) {
                    models.push(m);
                }
            }
            out.push(AgentModels { agent, models });
        }
        out
    })
    .await
    .map_err(|e| format!("models task panicked: {e}"))
}

/// Run one fully-specified agent CLI invocation, non-interactively, and return
/// its stdout. Unlike [`crate::agents::run_agent_chat_turn`] this adds NOTHING
/// to argv or env — the caller owns the exact flags (Even Memory's tier-2 uses
/// this with tools-disabled invocations, where an extra permission flag would
/// widen the surface). Runs in the OS temp dir so project-level agent config
/// (CLAUDE.md, .opencode) never leaks into the session.
pub(crate) fn run_model_oneshot(
    bin: &str,
    args: &[String],
    env: &[(String, String)],
    timeout_secs: u64,
) -> Result<String, String> {
    let mut c = crate::agents::tool_command(bin)
        .ok_or_else(|| format!("the `{bin}` CLI is not installed or not on PATH"))?;
    c.current_dir(std::env::temp_dir());
    for (k, v) in env {
        c.env(k, v);
    }
    c.args(args);
    let out = crate::agents::output_with_timeout(c, timeout_secs)
        .ok_or_else(|| format!("the `{bin}` agent timed out or could not be launched"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        let tail: String = err.trim().chars().rev().take(400).collect::<String>().chars().rev().collect();
        return Err(format!("the `{bin}` agent exited with an error: {tail}"));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

// ---------------- per-agent working folder (S-UI-2b v2b) ----------------

#[derive(Clone, Debug, Serialize)]
pub struct WorkspaceInfo {
    pub path: String,
    /// True once the folder exists (its existence is the user's consent to use it).
    pub ready: bool,
}

/// `~/.even/agent-workspaces/<install_id>` — an agent's own sandboxed working dir.
fn workspace_dir(install_id: &str) -> Result<PathBuf, String> {
    let safe: String = install_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    if safe.is_empty() {
        return Err("invalid install id".into());
    }
    let home = crate::home_var().map_err(|e| format!("HOME: {e}"))?;
    Ok(PathBuf::from(home).join(".even").join("agent-workspaces").join(safe))
}

/// Where an agent runs + whether its workspace exists yet (consent gate).
#[tauri::command]
pub fn even_agent_workspace(install_id: String) -> Result<WorkspaceInfo, String> {
    let p = workspace_dir(&install_id)?;
    Ok(WorkspaceInfo { ready: p.is_dir(), path: p.to_string_lossy().into_owned() })
}

/// Create the agent's workspace folder (the user's one-time consent to give it a
/// place to work). Drops a small README so it's obvious what the folder is.
#[tauri::command]
pub fn even_agent_workspace_create(install_id: String) -> Result<WorkspaceInfo, String> {
    let p = workspace_dir(&install_id)?;
    std::fs::create_dir_all(&p).map_err(|e| format!("create workspace {}: {e}", p.display()))?;
    let readme = p.join("README.txt");
    if !readme.exists() {
        let name = find_install(&install_id)
            .and_then(|r| r.display_name.or(Some(r.package_id)))
            .unwrap_or_else(|| "Even Agent".into());
        let _ = std::fs::write(
            &readme,
            format!("This folder is the working directory for the Even Agent \"{name}\".\nThe agent runs here when you chat with it.\n"),
        );
    }
    Ok(WorkspaceInfo { ready: true, path: p.to_string_lossy().into_owned() })
}

// ---------------- secrets panel (S-UI-2b v2b-2) ----------------

#[derive(Clone, Debug, Serialize)]
pub struct AgentSecret {
    pub secret_ref: String,
    pub name: String,
    pub consumer_component_id: String,
    pub max_ttl_seconds: Option<u64>,
    /// True if a value is currently available for this ref (set in the keychain or
    /// brokerable via CLI). Never the value itself.
    pub present: bool,
    /// True for a user-defined key/value secret (vs one the package declares).
    pub custom: bool,
}

/// The secrets this agent declares it needs + whether each is set, so the panel can
/// show what to provide before chatting. Values never cross the boundary.
#[tauri::command]
pub fn even_agent_secrets(install_id: String) -> Result<Vec<AgentSecret>, String> {
    let rec = find_install(&install_id).ok_or("no such install")?;
    let mut out = Vec::new();
    for s in &rec.secrets_required {
        let present = crate::even_agents::secrets::even_secret_status(s.secret_ref.clone()).unwrap_or(false);
        out.push(AgentSecret {
            secret_ref: s.secret_ref.clone(),
            name: s.name.clone(),
            consumer_component_id: s.consumer_component_id.clone(),
            max_ttl_seconds: s.max_ttl_seconds,
            present,
            custom: false,
        });
    }
    for key in &rec.custom_secrets {
        let sref = custom_secret_ref(&install_id, key);
        let present = crate::even_agents::secrets::even_secret_status(sref.clone()).unwrap_or(false);
        out.push(AgentSecret {
            secret_ref: sref,
            name: key.clone(),
            consumer_component_id: "chat env".into(),
            max_ttl_seconds: None,
            present,
            custom: true,
        });
    }
    Ok(out)
}

/// Add or update a user-defined key/value secret for this agent. The value goes
/// straight to the OS keychain; only the key name is recorded on the install. The
/// agent's chats see it as `EVEN_SECRET_<KEY>`.
#[tauri::command]
pub fn even_agent_secret_add(
    install_id: String,
    key: String,
    value: String,
    now_unix: i64,
) -> Result<(), String> {
    let key = key.trim().to_string();
    if !valid_secret_key(&key) {
        return Err("secret key must be 1-64 letters, digits, or underscores".into());
    }
    let mut rec = find_install(&install_id).ok_or("no such install")?;
    crate::even_agents::secrets::even_secret_set_ref(
        custom_secret_ref(&install_id, &key),
        value,
        now_unix,
    )?;
    if !rec.custom_secrets.iter().any(|k| k == &key) {
        rec.custom_secrets.push(key);
        installer::write_install_record(&rec)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn agent_tabs_report_roundtrip() {
        // Start empty.
        assert!(read_agent_tabs().is_empty());

        // Report some tabs.
        let tabs = vec![
            TabInfo { install_id: "a".into(), active: true, streaming: false },
            TabInfo { install_id: "b".into(), active: false, streaming: true },
        ];
        even_agent_tabs_report(tabs.clone());

        // Read back.
        let got = read_agent_tabs();
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].install_id, "a");
        assert!(got[0].active);
        assert!(!got[0].streaming);
        assert_eq!(got[1].install_id, "b");
        assert!(!got[1].active);
        assert!(got[1].streaming);

        // Replace with empty.
        even_agent_tabs_report(vec![]);
        assert!(read_agent_tabs().is_empty());
    }

    #[test]
    fn mention_slugs_are_clean() {
        assert_eq!(mention_slug("Release Notes  Writer!"), "release-notes-writer");
        assert_eq!(mention_slug("PR-Reviewer"), "pr-reviewer");
        assert_eq!(mention_slug("  --Weird__Name--  "), "weird-name");
        assert_eq!(mention_slug("日本語"), "");
    }

    fn cat(entries: &[(&str, &str)]) -> Vec<MentionEntry> {
        entries
            .iter()
            .map(|(slug, id)| MentionEntry {
                slug: slug.to_string(),
                install_id: id.to_string(),
                name: slug.to_string(),
                description: None,
            })
            .collect()
    }

    #[test]
    fn mentions_parse_exact_and_trimmed() {
        let c = cat(&[("release-notes", "i1"), ("pr-reviewer", "i2")]);
        // Exact.
        let m = parse_mentions_in("please ask @even-release-notes to draft", "host", &c);
        assert_eq!(m.iter().map(|x| x.install_id.as_str()).collect::<Vec<_>>(), ["i1"]);
        // Trailing words folded into the token get trimmed back to a known slug.
        let m = parse_mentions_in("use @even-pr-reviewer-for-this", "host", &c);
        assert_eq!(m.iter().map(|x| x.install_id.as_str()).collect::<Vec<_>>(), ["i2"]);
        // Case-insensitive, punctuation-terminated, deduped.
        let m = parse_mentions_in("@Even-Release-Notes, then @even-release-notes.", "host", &c);
        assert_eq!(m.len(), 1);
        // Unknown slug: nothing.
        assert!(parse_mentions_in("@even-nope", "host", &c).is_empty());
        // No mentions: nothing.
        assert!(parse_mentions_in("plain message", "host", &c).is_empty());
    }

    #[test]
    fn mentions_never_target_the_host() {
        let c = cat(&[("release-notes", "i1")]);
        assert!(parse_mentions_in("@even-release-notes", "i1", &c).is_empty());
    }

    #[test]
    fn delegation_preamble_names_each_agent() {
        let c = cat(&[("release-notes", "i1")]);
        let p = delegation_preamble(&c);
        assert!(p.contains("@even-release-notes"));
        assert!(p.contains("/agent-run"));
        assert!(p.contains("X-Even-Agent-Token"));
    }

    #[test]
    fn depth_guard_restores_on_drop() {
        assert_eq!(depth_of("dg-test"), 0);
        ACTIVE_DELEGATIONS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        {
            let _g = DepthGuard::new("dg-test", 1);
            assert_eq!(depth_of("dg-test"), 1);
        }
        assert_eq!(depth_of("dg-test"), 0);
    }

    // ---- thread memory ----

    fn turn(role: &str, text: &str) -> ChatTurn {
        ChatTurn { role: role.into(), text: text.into(), ts: 0, thread: None }
    }

    fn turn_in(thread: &str, role: &str, text: &str) -> ChatTurn {
        ChatTurn { thread: Some(thread.into()), ..turn(role, text) }
    }

    #[test]
    fn threads_replay_and_clear_independently() {
        let lines = vec![
            turn("user", "original thread"),
            turn_in("t2", "user", "second thread"),
            turn_in("t2", RESET_ROLE, "cleared"),
            turn_in("t2", "user", "second thread after clear"),
            turn("assistant", "original reply"),
        ];
        let main: Vec<String> = thread_turns(lines.clone(), None, 40).into_iter().map(|t| t.text).collect();
        assert_eq!(main, ["original thread", "original reply"], "a clear in t2 leaves the original thread alone");
        let t2: Vec<String> = thread_turns(lines, Some("t2"), 40).into_iter().map(|t| t.text).collect();
        assert_eq!(t2, ["second thread after clear"]);
    }

    #[test]
    fn thread_ids_must_be_filename_safe() {
        assert_eq!(norm_thread(Some("t1a2b")), Some("t1a2b".into()));
        assert_eq!(norm_thread(Some("")), None);
        assert_eq!(norm_thread(Some("../x")), None);
        assert_eq!(norm_thread(None), None);
    }

    #[test]
    fn history_preamble_replays_the_thread_in_order() {
        let turns = vec![
            turn("user", "my name is Amos"),
            turn("assistant", "noted"),
            turn("user", "I use zsh"),
            turn("assistant", "got it"),
        ];
        let p = history_preamble(&turns).expect("a thread with turns has a preamble");
        let amos = p.find("my name is Amos").expect("replays the first user turn");
        let zsh = p.find("I use zsh").expect("replays the later user turn");
        assert!(amos < zsh, "turns replay oldest first");
        assert!(p.contains("You: noted"), "assistant turns are labelled as the agent");
        assert!(p.contains("ONGOING"), "the agent is told this is a continuation");
    }

    #[test]
    fn history_preamble_is_none_for_a_new_thread() {
        assert!(history_preamble(&[]).is_none());
        // Whitespace-only turns carry nothing to remember.
        assert!(history_preamble(&[turn("user", "   ")]).is_none());
    }

    #[test]
    fn history_preamble_drops_oldest_turns_to_fit_the_budget() {
        // Each turn is a third of the budget: only the newest few can fit, and the
        // newest must always survive.
        let big = "x".repeat(HISTORY_CHARS / 3);
        let turns: Vec<ChatTurn> = (0..10)
            .map(|i| turn("user", &format!("{i}-{big}")))
            .collect();
        let p = history_preamble(&turns).expect("preamble");
        assert!(p.contains("9-"), "the newest turn is always kept");
        assert!(!p.contains("0-"), "the oldest turns are dropped");
        assert!(p.len() < HISTORY_CHARS * 2, "stays near the budget: {}", p.len());
    }

    #[test]
    fn history_preamble_truncates_one_huge_turn() {
        let huge = "y".repeat(HISTORY_TURN_CHARS * 3);
        let p = history_preamble(&[turn("user", &huge), turn("user", "and the point is?")])
            .expect("preamble");
        assert!(p.contains("turn truncated"), "an oversized turn is clipped");
        assert!(p.contains("and the point is?"), "the later turn still fits");
    }

    #[test]
    fn read_chat_history_starts_after_the_last_clear() {
        // read_chat_history's thread-scoping rule, applied to parsed lines: only
        // what follows the last reset marker is the agent's current thread.
        let mut turns = vec![
            turn("user", "old thread"),
            turn("assistant", "old reply"),
            turn(RESET_ROLE, "cleared"),
            turn("user", "new thread"),
        ];
        if let Some(i) = turns.iter().rposition(|t| t.role == RESET_ROLE) {
            turns.drain(0..=i);
        }
        assert_eq!(turns.len(), 1);
        assert_eq!(turns[0].text, "new thread");
    }

    #[test]
    fn invoke_failure_codes_are_structured_and_distinct() {
        // Every failure carries a machine-readable code, not prose.
        let f = invoke_failure("timeout", "took too long");
        assert_eq!(f["ok"], serde_json::json!(false));
        assert_eq!(f["error_code"], serde_json::json!("timeout"));
        assert!(f["error"].as_str().unwrap().contains("took too long"));

        // The taxonomy distinguishes an inactive callee (a policy denial) from an
        // invocable one.
        assert_eq!(
            callee_state_error(&installer::InstallState::Removed),
            Some("callee_denied_by_policy")
        );
        assert_eq!(
            callee_state_error(&installer::InstallState::Superseded),
            Some("callee_denied_by_policy")
        );
        assert_eq!(callee_state_error(&installer::InstallState::Active), None);

        // The typed turn outcome keeps a timeout distinct from a failed launch
        // from an agent-reported error — the branch a meta agent must act on.
        use crate::agents::TurnRun;
        assert_eq!(turn_run_error_code(&TurnRun::Ok("done".into())), None);
        assert_eq!(turn_run_error_code(&TurnRun::TimedOut), Some("timeout"));
        assert_eq!(turn_run_error_code(&TurnRun::SpawnFailed), Some("callee_failed_to_start"));
        assert_eq!(
            turn_run_error_code(&TurnRun::ExitFailed("boom".into())),
            Some("callee_failed")
        );
    }

    #[test]
    fn enter_delegation_bounds_the_chain_depth() {
        // host at depth 0 -> 1 -> 2 admissible; a host already at the max is refused.
        let g1 = enter_delegation(None, "chain-a").expect("depth 0 admits");
        let g2 = enter_delegation(Some("chain-a"), "chain-b").expect("depth 1 admits");
        assert!(matches!(
            enter_delegation(Some("chain-b"), "chain-c"),
            Err(DelegationGuardError::TooDeep)
        ));
        drop(g2);
        drop(g1);
        // Both guards released: neither install stays registered.
        assert_eq!(depth_of("chain-a"), 0);
        assert_eq!(depth_of("chain-b"), 0);
    }

    #[test]
    fn active_policy_registration_narrows_nested_invokes() {
        use crate::even_agents::policy::{PolicyGrants, PolicyInvocation};
        // Nothing registered until a run is admitted.
        assert!(active_policy_of("reg-callee").is_none());

        // A narrowed envelope registered for the callee's run is what a nested
        // invoke from inside it must intersect against — not its raw record.
        let narrowed = PolicyInvocation {
            grants: Some(PolicyGrants {
                shell_level: Some("none".into()),
                ..Default::default()
            }),
            auto_mode: false,
        };
        let guard = PolicyGuard::new("reg-callee", narrowed.clone());
        let live = active_policy_of("reg-callee").expect("registered");
        assert_eq!(live.grants.unwrap().shell_level.as_deref(), Some("none"));

        // Enforcement points outside the Claude CLI flags read the same registry:
        // a nested invoke's caller, and the gate/MCP/memory grant lookups.
        let as_caller = caller_effective_policy(Some("reg-callee")).expect("caller policy");
        assert_eq!(
            as_caller.grants.unwrap().shell_level.as_deref(),
            Some("none"),
            "a nested invoke must intersect against the narrowed envelope"
        );
        let as_grant = effective_policy_for_install("reg-callee").expect("effective grant");
        assert_eq!(as_grant.grants.unwrap().shell_level.as_deref(), Some("none"));

        drop(guard);
        // Run ended -> the registration is gone, so a later invoke falls back to
        // the persisted record rather than a stale narrowed envelope.
        assert!(active_policy_of("reg-callee").is_none());
        assert!(effective_policy_for_install("reg-callee").is_none());
    }

    /// Regression for GST-51: `even_agent_invoke` must hand an opencode callee the
    /// permission env compiled from its EFFECTIVE (intersected) policy. Without it
    /// `opencode run` starts with no permission block, which defaults to allow, so
    /// the callee ignores its own grants and the caller intersection.
    #[test]
    fn invoke_injects_effective_opencode_policy_env_only_for_opencode() {
        use crate::even_agents::policy::{PolicyGrants, PolicyInvocation};

        fn env_of(env: &[(String, String)], key: &str) -> Option<String> {
            env.iter().find(|(k, _)| k == key).map(|(_, v)| v.clone())
        }
        // The same compilation `invoke_agent` now performs, wrapped in the typed
        // policy the spawn boundary requires.
        fn invoke_policy(
            install_id: &str,
            policy: &PolicyInvocation,
        ) -> (OpencodePolicy, Vec<(String, String)>) {
            let env = opencode_policy_env_effective(install_id, policy);
            (OpencodePolicy::from_env(env.clone()), env)
        }

        // A callee intersected down to no shell and no filesystem: the compiled
        // config must deny bash and file access, not fall back to opencode's
        // allow-by-default. A shell-less callee is the acceptance-bar example.
        let shell_less = PolicyInvocation {
            grants: Some(PolicyGrants {
                shell_level: Some("none".into()),
                fs_read: false,
                fs_write: false,
                ..Default::default()
            }),
            auto_mode: false,
        };
        let (typed, env) = invoke_policy("callee-x", &shell_less);
        assert!(
            !typed.is_unset(),
            "the invoke path must hand the spawn boundary a real policy, not an unset one"
        );

        assert_eq!(env_of(&env, "EVEN_AGENT_BASH_MODE").as_deref(), Some("deny"));
        assert!(
            env.iter().any(|(k, _)| k == "EVEN_AGENT_BASH_ALLOW"),
            "the allowlist env var rides alongside the mode"
        );
        let cfg = env_of(&env, "OPENCODE_CONFIG_CONTENT").expect("config present");
        let v: serde_json::Value = serde_json::from_str(&cfg).expect("valid opencode config json");
        assert_eq!(v["permission"]["read"], serde_json::json!("deny"));
        assert_eq!(v["permission"]["edit"], serde_json::json!("deny"));
        assert_eq!(v["permission"]["bash"], serde_json::json!("deny"));

        // A scoped grant compiles its allowlist into the config rather than a
        // blanket deny, proving the effective grants — not an empty fallback —
        // are what reach opencode.
        let scoped = PolicyInvocation {
            grants: Some(PolicyGrants {
                shell_level: Some("curated".into()),
                shell_allowed_binaries: vec!["git".into()],
                fs_read: true,
                fs_scopes: vec!["repo".into()],
                ..Default::default()
            }),
            auto_mode: false,
        };
        let (_, env) = invoke_policy("callee-x", &scoped);
        assert_eq!(env_of(&env, "EVEN_AGENT_BASH_MODE").as_deref(), Some("allowlist"));
        assert_eq!(env_of(&env, "EVEN_AGENT_BASH_ALLOW").as_deref(), Some("git *"));
        let cfg = env_of(&env, "OPENCODE_CONFIG_CONTENT").expect("config present");
        let v: serde_json::Value = serde_json::from_str(&cfg).expect("valid opencode config json");
        assert_eq!(v["permission"]["read"]["*"], serde_json::json!("deny"));
        assert_eq!(v["permission"]["read"]["**"], serde_json::json!("allow"));

        // Claude/Codex carry permissions as CLI args, and the opencode env is now
        // applied inside the opencode arm of the spawn boundary rather than mixed
        // into `extra_env` — so those paths see no opencode vars at all.
        assert!(
            OpencodePolicy::not_opencode().is_unset(),
            "a non-opencode host's policy carries no config, and an opencode run \
             handed one is refused instead of started unrestricted"
        );
    }
}

/// Remove a user-defined secret: deletes the keychain value and drops the key from
/// the install record.
#[tauri::command]
pub fn even_agent_secret_remove(
    install_id: String,
    key: String,
    now_unix: i64,
) -> Result<(), String> {
    let mut rec = find_install(&install_id).ok_or("no such install")?;
    crate::even_agents::secrets::even_secret_delete(custom_secret_ref(&install_id, &key), now_unix)?;
    rec.custom_secrets.retain(|k| k != &key);
    installer::write_install_record(&rec)
}
