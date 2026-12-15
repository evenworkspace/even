//! Approval gates for autonomous agents.
//!
//! A Claude Code PreToolUse hook (`even-gate.mjs`, installed into the user's
//! `~/.claude/settings.json`) calls the bridge `/gate` route when an Even-launched
//! agent tries a risky Bash command. We register a pending gate + emit `even-gate`
//! so the UI shows an approve/deny card, then the hook polls `/gate-poll` for the
//! human's decision (`gate_decide` sets it).

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::json;
use tauri::{AppHandle, Emitter, Manager};

/// The PreToolUse hook script, written to ~/.even/even-gate.mjs at startup.
const GATE_SCRIPT: &str = include_str!("../even-gate.mjs");
/// The OpenCode equivalent: a plugin with the same gate posture plus flight
/// recording. OpenCode has no PreToolUse hook, so this is how its tool calls
/// become visible at all.
const GATE_PLUGIN_OPENCODE: &str = include_str!("../even-gate-opencode.ts");

static SEQ: AtomicU64 = AtomicU64::new(0);

pub(crate) fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[derive(Clone)]
struct Gate {
    run_id: String,
    /// The chat (or routine run) that waits, when the hook could say.
    thread: String,
    identity: String,
    tool: String,
    command: String,
    cwd: String,
    created_at: i64,
    decided: bool,
    approved: bool,
    /// Decided because the hook's wait elapsed (vs an explicit human deny). Lets
    /// the relay edit the card to "auto-denied" instead of "denied".
    expired: bool,
    reason: String,
    /// Approved-with-modification: the command the hook should run instead
    /// (phone edit-before-approve; Bash only).
    edited_command: Option<String>,
    /// "risky" (destructive-by-name, the classic gate) or "ungranted" (a packaged
    /// agent asked for an MCP tool outside its declared capabilities — the card
    /// offers "Always allow", which persists the grant on the install).
    kind: String,
    /// ms the decision landed; 0 while pending. Drives prune + relay transition.
    decided_at: i64,
}

#[derive(Default)]
pub(crate) struct GateState {
    gates: Mutex<HashMap<String, Gate>>,
    /// (identity, tool, command) triples approved for the rest of this app
    /// session: `register` auto-approves exact matches without a card or a
    /// page. Populated by scope="session" approvals; in-memory on purpose.
    session_allow: Mutex<std::collections::HashSet<(String, String, String)>>,
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Time an agent stood still until a person answered. Run history and the
/// scoreboard take it off what a run took: it is not the agent's.
#[derive(Clone, Debug)]
struct Wait {
    run_id: String,
    thread: String,
    from: i64,
    to: i64,
}

static WAITS: Mutex<std::collections::VecDeque<Wait>> = Mutex::new(std::collections::VecDeque::new());
const WAITS_MAX: usize = 2000;

fn note_wait(g: &Gate) {
    if g.decided_at <= g.created_at {
        return;
    }
    let mut w = lock(&WAITS);
    if w.len() >= WAITS_MAX {
        w.pop_front();
    }
    w.push_back(Wait { run_id: g.run_id.clone(), thread: g.thread.clone(), from: g.created_at, to: g.decided_at });
}

/// How much of `from..to` a run (by its run id, or the chat it ran in) spent
/// waiting for an answer. Two cards open at once count once.
pub(crate) fn waited_ms(run_id: &str, thread: &str, from: i64, to: i64) -> i64 {
    let mine = |w: &&Wait| (!run_id.is_empty() && w.run_id == run_id) || (!thread.is_empty() && w.thread == thread);
    let spans = lock(&WAITS).iter().filter(mine).map(|w| (w.from.max(from), w.to.min(to))).collect();
    union_ms(spans)
}

fn union_ms(mut spans: Vec<(i64, i64)>) -> i64 {
    spans.retain(|(a, b)| b > a);
    spans.sort_unstable();
    let (mut total, mut end) = (0, i64::MIN);
    for (a, b) in spans {
        total += (b - a.max(end)).max(0);
        end = end.max(b);
    }
    total
}

/// The hook said which chat is waiting on this gate.
pub(crate) fn note_thread(app: &AppHandle, gate_id: &str, thread: &str) {
    if thread.is_empty() || thread.len() > 200 {
        return;
    }
    let state = app.state::<GateState>();
    let mut map = lock(&state.gates);
    if let Some(g) = map.get_mut(gate_id) {
        g.thread = thread.to_string();
    }
}

/// How a new gate was born.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Born {
    /// Undecided: a human (card, phone, Telegram) has to answer.
    Pending,
    /// Already approved: an earlier "allow for this session" matched.
    SessionAllowed,
    /// Already approved: bypass mode was on when the agent asked.
    Bypassed,
    /// Already DENIED: bypass mode was on, but this gate asks to widen what
    /// a helper declared (its folders, tools, or where a stored key may go).
    /// Bypass removes prompts, never boundaries (helper_perms).
    BypassRefused,
}

/// Gate kinds bypass mode never approves: each one widens a declared
/// boundary rather than confirming an action inside it.
pub(crate) fn bypass_never_approves(kind: &str) -> bool {
    kind == crate::helper_perms::SCOPE_GATE || kind == crate::secret_guard::SECRET_GATE
}

/// Gate kinds that always wait for a human: a card payment and filling saved
/// personal details on a new site (src/vault). Bypass mode does not approve
/// them, an earlier "allow for this session" does not match them, and an
/// "always" answer on a card is treated as "once".
pub(crate) fn always_asks(kind: &str) -> bool {
    kind == crate::vault::CARD_GATE || kind == crate::vault::VAULT_GATE || desk_only(kind)
}

/// Gate kinds answered in Even on this computer and nowhere else: a card into
/// a payment frame Even does not know, and a guided fill. They are never sent
/// to a phone or chat, and an approval from one does not count.
pub(crate) fn desk_only(kind: &str) -> bool {
    kind == crate::vault::DESK_GATE
}

/// Gate kinds only a person may answer: in Even itself, or on a phone or chat
/// the user paired inside Even (vault/approvers.rs). Never over the bridge,
/// where every agent has the token.
pub(crate) fn human_only(kind: &str) -> bool {
    always_asks(kind) || bypass_never_approves(kind)
}

/// Where a decision came from.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum Via {
    /// A paired phone or Telegram chat. `trusted`: it is on the approver list
    /// in the vault, not just in a file an agent could have written.
    Remote { trusted: bool },
}

pub(crate) const DESK_ONLY: &str = "This one can only be approved in Even on your computer.";
pub(crate) const ASK_IN_EVEN: &str = "Approve this one in Even on your computer. To approve payments and saved details from here, allow it in Even under Settings.";

/// May this route answer a gate of `kind`? A remote "no" is always fine.
pub(crate) fn may_answer(kind: &str, approved: bool, via: Via) -> Result<(), String> {
    if !human_only(kind) {
        return Ok(());
    }
    match via {
        Via::Remote { .. } if approved && desk_only(kind) => Err(DESK_ONLY.into()),
        Via::Remote { trusted } if trusted || !approved => Ok(()),
        Via::Remote { .. } => Err(ASK_IN_EVEN.into()),
    }
}

/// Gate kinds a hook may register over HTTP. The rest are Even's own prompts
/// (a payment, saved details, a stored key, helper access): registered from
/// outside they would be a convincing forgery.
pub(crate) fn hook_kind(kind: &str) -> Result<(), String> {
    match kind {
        "" | "risky" | "ungranted" | "crossing" => Ok(()),
        _ => Err(format!("'{kind}' approvals are raised by Even itself")),
    }
}

pub(crate) const BYPASS_REASON: &str = "Auto-approved (bypass mode)";

/// Insert a new gate into `state` and decide whether it is born decided.
/// `bypass` is the live bypass flag, read by the caller at the moment the
/// agent asks (never a value captured at launch). Pure state, no AppHandle, so
/// the decision is unit-testable.
#[allow(clippy::too_many_arguments)]
pub(crate) fn admit(
    state: &GateState,
    gate_id: &str,
    run_id: &str,
    identity: &str,
    tool: &str,
    command: &str,
    cwd: &str,
    kind: &str,
    bypass: bool,
) -> Born {
    // A command approved earlier with scope="session" skips the card and the
    // page entirely: the gate is born decided and the hook proceeds.
    let session_allowed = lock(&state.session_allow).contains(&(
        identity.to_string(),
        tool.to_string(),
        command.to_string(),
    ));
    // Bypass mode covers every prompt-type gate kind (risky, ungranted,
    // crossing). Widening gates (scope, secret) are refused instead.
    let born = if always_asks(kind) {
        Born::Pending
    } else if bypass && bypass_never_approves(kind) {
        Born::BypassRefused
    } else if bypass {
        Born::Bypassed
    } else if session_allowed {
        Born::SessionAllowed
    } else {
        Born::Pending
    };
    let decided = born != Born::Pending;
    let approved = matches!(born, Born::Bypassed | Born::SessionAllowed);
    // Bound memory: drop decided gates older than 1h. They're retained only
    // for late observers (relay, fleet view) to see a recent transition.
    let mut map = lock(&state.gates);
    let cutoff = now_ms() - 3_600_000;
    map.retain(|_, g| !g.decided || g.decided_at >= cutoff);
    map.insert(
        gate_id.to_string(),
        Gate {
            run_id: run_id.to_string(),
            thread: String::new(),
            identity: identity.to_string(),
            tool: tool.to_string(),
            command: command.to_string(),
            cwd: cwd.to_string(),
            created_at: now_ms(),
            decided,
            approved,
            expired: false,
            reason: match born {
                Born::Bypassed => BYPASS_REASON.into(),
                Born::BypassRefused => crate::helper_perms::BYPASS_SCOPE_REASON.into(),
                Born::SessionAllowed => "Allowed for this session".into(),
                Born::Pending => String::new(),
            },
            edited_command: None,
            kind: if kind.is_empty() { "risky" } else { kind }.to_string(),
            decided_at: if decided { now_ms() } else { 0 },
        },
    );
    born
}

/// Register a pending gate; emit `even-gate` for the UI. Returns the gate id.
/// `description` is the agent's own plain-English summary of the command (from
/// the Bash tool input), `cwd` where it would run — both may be empty.
///
/// Every agent's approval request lands here (Claude Code and Grok through the
/// PreToolUse hook, OpenCode through its plugin), so this is where bypass mode
/// is enforced. The flag is read live on each call: flipping the toggle
/// reaches a running agent on its next tool call, no restart.
#[allow(clippy::too_many_arguments)]
pub(crate) fn register(
    app: &AppHandle,
    run_id: &str,
    identity: &str,
    tool: &str,
    command: &str,
    description: &str,
    cwd: &str,
    kind: &str,
) -> String {
    let n = SEQ.fetch_add(1, Ordering::Relaxed) + 1;
    let gate_id = format!("gate-{n}");
    let state = app.state::<GateState>();
    // A call through Even Connect says which connected account it acts as, on
    // every surface. It is part of what is approved: "allow for this session"
    // covers this account, not whichever is the default later.
    let named = crate::integrations::connect::acting_account(tool, command).map(|who| format!("Account: {who}\n{command}"));
    let command = named.as_deref().unwrap_or(command);
    let bypass = crate::bypass::enabled();
    let born = admit(&state, &gate_id, run_id, identity, tool, command, cwd, kind, bypass);
    match born {
        Born::SessionAllowed => return gate_id,
        Born::BypassRefused => {
            let kind = if kind.is_empty() { "risky" } else { kind };
            crate::even_agents::audit::note_agent_run(
                "scope_refused_bypass", run_id, None, Some(cwd), Some(kind), now_ms(),
            );
            return gate_id;
        }
        Born::Bypassed => {
            // Born approved: no card, no phone push, no Telegram. Not silent:
            // the ledger records it, and the UI gets a passive notice it can
            // show in an activity feed (it is not a prompt).
            let kind = if kind.is_empty() { "risky" } else { kind };
            crate::even_agents::audit::note_bypass_gate(
                &gate_id, run_id, identity, tool, kind, command, cwd, now_ms(),
            );
            let _ = app.emit(
                "even-gate-bypassed",
                json!({
                    "gateId": gate_id, "runId": run_id, "identity": identity,
                    "tool": tool, "command": command, "kind": kind,
                }),
            );
            return gate_id;
        }
        Born::Pending => {}
    }
    let _ = app.emit(
        "even-gate",
        json!({
            "gateId": gate_id,
            "runId": run_id,
            "identity": identity,
            "tool": tool,
            "command": command,
            "description": description,
            "cwd": cwd,
            "kind": if kind.is_empty() { "risky" } else { kind },
        }),
    );
    // Agent Pager: push the gate to any paired phone (no-op when none is
    // paired or managed policy disables it). Runs in the background; the local
    // card above and the phone race, first decision wins.
    // Dev-only: the vault's live test keeps its card prompts on this desktop
    // (Even Dev shares the paired phone and Telegram with the real Even).
    if always_asks(kind) && crate::dev_switch::on("EVEN_VAULT_TEST_LOCAL_ONLY") {
        return gate_id;
    }
    if desk_only(kind) {
        return gate_id;
    }
    crate::pager::on_gate_registered(
        app,
        &gate_id,
        run_id,
        identity,
        tool,
        command,
        description,
        cwd,
        if kind.is_empty() { "risky" } else { kind },
    );
    // Same gate, second surface. Telegram no-ops unless it is enabled, paired,
    // and this folder is on its allowlist.
    if always_asks(kind) {
        // Vault prompts carry no folder and are written to be safe to show
        // (site, amount, card label and last four), so they go to the paired
        // chat whenever Telegram is on, not only for allowlisted folders.
        crate::telegram::on_vault_gate(app, &gate_id, identity, command, description);
    } else {
        crate::telegram::on_gate(app, &gate_id, identity, tool, command, cwd);
    }
    gate_id
}

/// Record a decision if the gate is still undecided. Returns true when this
/// call decided it (false = unknown gate or already decided). Emits
/// `even-gate-decided` so every surface (local card, Agents panel) drops the
/// gate, whichever side answered.
pub(crate) fn decide_internal(
    app: &AppHandle,
    gate_id: &str,
    approved: bool,
    reason: &str,
) -> bool {
    decide_with_options(app, gate_id, approved, reason, None, false, false)
}

/// Full-featured decision: `edited_command` (approve a rewritten Bash
/// command; the hook applies it via updatedInput), `session_scope`
/// (allowlist this exact (identity, tool, command) until the app restarts;
/// when an edit is present the EDITED command is what gets allowlisted), and
/// `always_scope` (an "ungranted" gate approval that also persists the MCP
/// tool into the install's grants, so it never asks again).
pub(crate) fn decide_with_options(
    app: &AppHandle,
    gate_id: &str,
    approved: bool,
    reason: &str,
    edited_command: Option<&str>,
    session_scope: bool,
    always_scope: bool,
) -> bool {
    let state = app.state::<GateState>();
    let mut map = lock(&state.gates);
    let Some(g) = map.get_mut(gate_id) else {
        return false;
    };
    if g.decided {
        return false;
    }
    g.decided = true;
    g.approved = approved;
    g.expired = false;
    g.decided_at = now_ms();
    note_wait(g);
    g.reason = reason.to_string();
    // An edit only makes sense on an approval of a Bash command, and only
    // when it actually differs; anything else is ignored.
    let edited = edited_command
        .map(str::trim)
        .filter(|c| approved && g.tool == "Bash" && !c.is_empty() && *c != g.command)
        .map(String::from);
    g.edited_command = edited.clone();
    let allow_entry = if approved && session_scope && !always_asks(&g.kind) {
        Some((
            g.identity.clone(),
            g.tool.clone(),
            edited.clone().unwrap_or_else(|| g.command.clone()),
        ))
    } else {
        None
    };
    let gate_kind = g.kind.clone();
    let gate_run = g.run_id.clone();
    let gate_tool = g.tool.clone();
    drop(map);
    // A helper's widening gates: "always" widens its declared permissions /
    // remembers the host a stored key may go to.
    if gate_kind == crate::helper_perms::SCOPE_GATE {
        crate::helper_perms::on_scope_decided(app, gate_id, approved, always_scope);
    } else if gate_kind == crate::secret_guard::SECRET_GATE {
        crate::secret_guard::on_secret_decided(gate_id, approved, always_scope);
    } else if gate_kind == crate::vault::VAULT_GATE {
        crate::vault::on_vault_gate_decided(gate_id, approved, always_scope);
    } else if gate_kind == crate::vault::CARD_GATE {
        // "Allow 15 min": the vault turns it into a scoped, expiring grant
        // (vault/grants.rs). It never enters session_allow.
        crate::vault::on_card_gate_decided(gate_id, approved, session_scope);
    }
    if let Some(entry) = allow_entry {
        lock(&state.session_allow).insert(entry);
    }
    // Escalation gates are for packaged-agent installs (run id "chat:<install_id>"):
    // audit every human decision, and on "Always allow" persist the grant so this
    // tool never asks again.
    if gate_kind == "ungranted" || gate_kind == "crossing" {
        if let Some(install_id) = gate_run.strip_prefix("chat:") {
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            // "crossing" is deliberately per-call and never persists a grant.
            // The point of a blocked capability crossing is that a human sees
            // each write that follows untrusted input, so an "always" here
            // would silently authorize every later send in the run.
            if approved && always_scope && gate_kind == "ungranted" {
                let _ = crate::even_agents::installer::add_mcp_grant(install_id, &gate_tool, now_ms);
            }
            crate::even_agents::audit::note_runtime_gate(
                install_id,
                &gate_tool,
                approved,
                always_scope,
                reason,
                now_ms,
            );
        }
    }
    let _ = app.emit(
        "even-gate-decided",
        json!({ "gateId": gate_id, "approved": approved, "reason": reason }),
    );
    // Also fire the unified "resolved anywhere" event so non-UI surfaces
    // (Telegram, the Agent Pager phone) dismiss a card decided from
    // the desktop UI rather than from them.
    let _ = app.emit(
        "even-gate-resolved",
        json!({ "gateId": gate_id, "status": if approved { "approved" } else { "denied" } }),
    );
    true
}

/// Decision state for a gate. Unknown gate → denied.
pub(crate) struct GatePoll {
    pub decided: bool,
    pub approved: bool,
    pub reason: String,
    pub edited_command: Option<String>,
    pub expired: bool,
    pub decided_at: i64,
}

/// "pending" | "approved" | "denied" | "expired" for a poll result.
pub(crate) fn poll_status(p: &GatePoll) -> &'static str {
    status_str(p.decided, p.approved, p.expired)
}

pub(crate) fn poll(app: &AppHandle, gate_id: &str) -> GatePoll {
    match lock(&app.state::<GateState>().gates).get(gate_id) {
        Some(g) => GatePoll {
            decided: g.decided,
            approved: g.approved,
            reason: g.reason.clone(),
            edited_command: g.edited_command.clone(),
            expired: g.expired,
            decided_at: g.decided_at,
        },
        None => GatePoll {
            decided: true,
            approved: false,
            reason: "unknown gate".into(),
            edited_command: None,
            expired: false,
            decided_at: 0,
        },
    }
}

/// The kind of a gate, if it exists.
pub(crate) fn kind_of(app: &AppHandle, gate_id: &str) -> Option<String> {
    lock(&app.state::<GateState>().gates).get(gate_id).map(|g| g.kind.clone())
}

/// Run ids that currently have an undecided gate (fleet "waiting on you").
pub(crate) fn waiting_runs(app: &AppHandle) -> std::collections::HashSet<String> {
    lock(&app.state::<GateState>().gates)
        .values()
        .filter(|g| !g.decided)
        .map(|g| g.run_id.clone())
        .collect()
}

/// The human's decision, from the Agents panel's gate card. `scope` is "once"
/// (default), "session" (allowlist this exact call until restart), or "always"
/// (ungranted gates: persist the MCP tool into the install's grants).
#[tauri::command]
pub fn gate_decide(
    app: AppHandle,
    gate_id: String,
    approved: bool,
    reason: String,
    scope: Option<String>,
) {
    let scope = scope.as_deref().unwrap_or("once");
    decide_with_options(
        &app,
        &gate_id,
        approved,
        &reason,
        None,
        scope == "session",
        scope == "always",
    );
}

/// Bypass was just turned on: approve every gate still waiting on a human, so
/// an agent paused on a card resumes without anyone answering it. Each one is
/// audited like a gate born under bypass.
pub(crate) fn release_pending_for_bypass(app: &AppHandle) {
    let pending: Vec<(String, String, String, String, String, String, String)> = {
        let state = app.state::<GateState>();
        let map = lock(&state.gates);
        map.iter()
            // Widening gates keep waiting for a human: bypass never widens.
            .filter(|(_, g)| !g.decided && !bypass_never_approves(&g.kind) && !always_asks(&g.kind))
            .map(|(id, g)| {
                (
                    id.clone(),
                    g.run_id.clone(),
                    g.identity.clone(),
                    g.tool.clone(),
                    g.kind.clone(),
                    g.command.clone(),
                    g.cwd.clone(),
                )
            })
            .collect()
    };
    for (id, run, identity, tool, kind, command, cwd) in pending {
        if decide_internal(app, &id, true, BYPASS_REASON) {
            crate::even_agents::audit::note_bypass_gate(
                &id, &run, &identity, &tool, &kind, &command, &cwd, now_ms(),
            );
        }
    }
}

/// Hook timeout: mark the gate auto-denied (distinct from a human deny so the
/// relay can label it "auto-denied"). Returns true when it was still pending.
pub(crate) fn expire(app: &AppHandle, gate_id: &str) -> bool {
    let resolved = {
        let state = app.state::<GateState>();
        let mut map = lock(&state.gates);
        match map.get_mut(gate_id) {
            Some(g) if !g.decided => {
                g.decided = true;
                g.approved = false;
                g.expired = true;
                g.reason = "timed out (no decision)".into();
                g.decided_at = now_ms();
                note_wait(g);
                true
            }
            _ => false,
        }
    };
    if resolved {
        let _ = app.emit("even-gate-resolved", json!({ "gateId": gate_id, "status": "expired" }));
    }
    resolved
}

/// How long the hook waits for a human before auto-denying. Configurable via
/// EVEN_GATE_TIMEOUT_MS; default 30 min.
pub(crate) fn timeout_ms() -> u64 {
    std::env::var("EVEN_GATE_TIMEOUT_MS")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(1_800_000)
}

/// "pending" | "approved" | "denied" | "expired" from a decision triple.
pub(crate) fn status_str(decided: bool, approved: bool, expired: bool) -> &'static str {
    if !decided {
        "pending"
    } else if expired {
        "expired"
    } else if approved {
        "approved"
    } else {
        "denied"
    }
}

/// Pending (undecided) gates with their context, newest first.
#[cfg(feature = "vault-e2e")]
pub(crate) fn list_pending(app: &AppHandle) -> serde_json::Value {
    let state = app.state::<GateState>();
    let map = lock(&state.gates);
    let mut gates: Vec<serde_json::Value> = map
        .iter()
        .filter(|(_, g)| !g.decided)
        .map(|(id, g)| {
            json!({
                "gateId": id,
                "runId": g.run_id,
                "identity": g.identity,
                "tool": g.tool,
                "command": g.command,
                "kind": g.kind,
                "cwd": g.cwd,
                "createdAt": g.created_at,
            })
        })
        .collect();
    gates.sort_by(|a, b| {
        b["createdAt"]
            .as_i64()
            .unwrap_or(0)
            .cmp(&a["createdAt"].as_i64().unwrap_or(0))
    });
    json!(gates)
}

/// Write the hook script to ~/.even/even-gate.mjs and register it as a Claude
/// Code PreToolUse (Bash) hook in ~/.claude/settings.json. Idempotent.
pub fn install_gate_hook() {
    let Ok(home) = crate::home_var() else {
        return;
    };
    let even_dir = format!("{home}/.even");
    let _ = std::fs::create_dir_all(&even_dir);
    let script_path = format!("{even_dir}/even-gate.mjs");
    let _ = std::fs::write(&script_path, GATE_SCRIPT);

    install_opencode_plugin();

    let claude_dir = format!("{home}/.claude");
    let _ = std::fs::create_dir_all(&claude_dir);
    let settings_path = format!("{claude_dir}/settings.json");
    let mut settings: serde_json::Value = std::fs::read_to_string(&settings_path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| json!({}));
    if !settings.is_object() {
        settings = json!({});
    }

    let obj = settings.as_object_mut().unwrap();
    let hooks = obj.entry("hooks").or_insert_with(|| json!({}));
    if !hooks.is_object() {
        *hooks = json!({});
    }
    let hobj = hooks.as_object_mut().unwrap();
    let pre = hobj.entry("PreToolUse").or_insert_with(|| json!([]));
    if !pre.is_array() {
        *pre = json!([]);
    }
    let arr = pre.as_array_mut().unwrap();
    // Match every tool that prompts by default — Bash/Write/Edit, web fetch, and
    // ALL MCP tools (mcp__*) — so the hook can auto-allow them (keeping the agent
    // autonomous with Even as the single approval surface) and gate only risky
    // Bash. Read-only tools (Read/Glob/Grep) don't prompt, so we skip them to
    // avoid spawning the hook on every file read.
    let want_matcher = "Bash|Write|Edit|MultiEdit|NotebookEdit|WebFetch|WebSearch|mcp__.*";
    // Claude Code kills a hook after its own default timeout (60s) and then
    // falls back to its normal permission flow, which in a non-interactive run
    // means "denied": an approval given from the phone a minute later was lost.
    // The hook must be allowed to wait as long as Even's gate does.
    let hook_timeout_s = timeout_ms() / 1000 + 60;
    let already = arr.iter().any(|e| {
        e.to_string().contains("even-gate.mjs")
            && e.get("matcher").and_then(|m| m.as_str()) == Some(want_matcher)
            && e.pointer("/hooks/0/timeout").and_then(|t| t.as_u64()) == Some(hook_timeout_s)
    });
    if already {
        return;
    }
    // Replace any prior Even gate entry (self-heal an older matcher).
    arr.retain(|e| !e.to_string().contains("even-gate.mjs"));
    arr.push(json!({
        "matcher": want_matcher,
        "hooks": [ { "type": "command", "command": format!("node {script_path}"), "timeout": hook_timeout_s } ]
    }));
    if let Ok(s) = serde_json::to_string_pretty(&settings) {
        let _ = std::fs::write(&settings_path, s);
    }
}


/// Install the OpenCode gate + recorder plugin.
///
/// Two steps, both required: the file goes in `<config>/plugin/even-gate.ts`,
/// AND the config's `plugin` array must reference it. Verified against opencode
/// 1.18.10: dropping the file in the global plugin dir alone loads nothing, so
/// without the config entry an OpenCode run records no tool calls at all.
/// Idempotent, and every other key in the config is preserved.
pub fn install_opencode_plugin() {
    let dir = crate::agents::opencode_config_dir_pub();
    let plugin_dir = dir.join("plugin");
    if std::fs::create_dir_all(&plugin_dir).is_err() {
        return;
    }
    let plugin_path = plugin_dir.join("even-gate.ts");
    if std::fs::read_to_string(&plugin_path).ok().as_deref() != Some(GATE_PLUGIN_OPENCODE) {
        if std::fs::write(&plugin_path, GATE_PLUGIN_OPENCODE).is_err() {
            return;
        }
    }

    let cfg_path = crate::agents::opencode_config_file_pub();
    let mut cfg: serde_json::Value = std::fs::read_to_string(&cfg_path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| json!({}));
    if !cfg.is_object() {
        cfg = json!({});
    }
    let entry = "./plugin/even-gate.ts";
    let obj = cfg.as_object_mut().expect("object above");
    let list = obj.entry("plugin").or_insert_with(|| json!([]));
    if !list.is_array() {
        *list = json!([]);
    }
    let arr = list.as_array_mut().expect("array above");
    if arr.iter().any(|v| v.as_str() == Some(entry)) {
        return; // already registered; leave the file untouched
    }
    arr.push(json!(entry));
    if let Ok(body) = serde_json::to_string_pretty(&cfg) {
        let _ = std::fs::write(&cfg_path, body);
    }
}

#[cfg(test)]
mod bypass_tests {
    use super::*;

    fn get(state: &GateState, id: &str) -> Gate {
        lock(&state.gates).get(id).cloned().expect("gate exists")
    }

    #[test]
    fn waiting_is_counted_once_and_only_for_the_run_that_waited() {
        assert_eq!(union_ms(vec![(0, 10), (5, 20), (30, 40), (9, 9)]), 30);
        let state = GateState::default();
        admit(&state, "w1", "chat:ea", "Nova", "Bash", "git push", "", "risky", false);
        {
            let mut map = lock(&state.gates);
            let g = map.get_mut("w1").unwrap();
            (g.thread, g.created_at, g.decided_at) = ("ea--waits".into(), 1_000, 61_000);
            note_wait(g);
        }
        assert_eq!(waited_ms("", "ea--waits", 0, 100_000), 60_000);
        // It began waiting before this run started.
        assert_eq!(waited_ms("", "ea--waits", 31_000, 100_000), 30_000);
        assert_eq!(waited_ms("", "ea--other", 0, 100_000), 0);
    }

    #[test]
    fn bypass_auto_approves_every_gate_kind() {
        let state = GateState::default();
        for (i, kind) in ["risky", "ungranted", "crossing", ""].iter().enumerate() {
            let id = format!("g{i}");
            let born = admit(&state, &id, "chat:ea", "Assistant", "Bash", "git push", "/tmp", kind, true);
            assert_eq!(born, Born::Bypassed, "kind {kind:?}");
            let g = get(&state, &id);
            assert!(g.decided && g.approved && !g.expired, "kind {kind:?}");
            assert_eq!(g.reason, BYPASS_REASON);
            assert!(g.decided_at > 0);
        }
    }

    #[test]
    fn bypass_refuses_widening_gates() {
        let state = GateState::default();
        for kind in ["scope", "secret"] {
            let born = admit(&state, kind, "run-4", "claude-agent-4", "Write", "Write /x", "/w", kind, true);
            assert_eq!(born, Born::BypassRefused, "kind {kind}");
            let g = get(&state, kind);
            assert!(g.decided && !g.approved, "kind {kind}");
            assert_eq!(g.reason, crate::helper_perms::BYPASS_SCOPE_REASON);
        }
        // Without bypass they wait for a human like any other gate.
        assert_eq!(admit(&state, "s2", "run-4", "c", "Write", "x", "", "scope", false), Born::Pending);
    }

    #[test]
    fn card_and_identity_gates_always_wait_for_a_human() {
        let state = GateState::default();
        for kind in ["card", "vault", "card-desk"] {
            // Not under bypass mode.
            let born = admit(&state, &format!("{kind}-b"), "chat:ea", "Nova", "even_card_fill", "Pay 1.00 USD", "", kind, true);
            assert_eq!(born, Born::Pending, "kind {kind}");
            // Not under a session allowance for the very same command.
            lock(&state.session_allow).insert(("Nova".into(), "even_card_fill".into(), "Pay 2.00 USD".into()));
            let born = admit(&state, &format!("{kind}-s"), "chat:ea", "Nova", "even_card_fill", "Pay 2.00 USD", "", kind, false);
            assert_eq!(born, Born::Pending, "kind {kind}");
            let g = get(&state, &format!("{kind}-s"));
            assert!(!g.decided && !g.approved);
        }
    }

    #[test]
    fn only_a_person_answers_card_vault_secret_and_scope_gates() {
        for kind in ["card", "vault", "secret", "scope"] {
            // A pairing an agent wrote into ~/.even/pager.json or telegram.json.
            assert!(may_answer(kind, true, Via::Remote { trusted: false }).is_err(), "{kind}");
            assert!(may_answer(kind, true, Via::Remote { trusted: true }).is_ok());
            assert!(may_answer(kind, false, Via::Remote { trusted: false }).is_ok());
            // Nor can one be raised over HTTP to look like Even asking.
            assert!(hook_kind(kind).is_err(), "{kind}");
        }
        for kind in ["", "risky", "ungranted", "crossing"] {
            assert!(hook_kind(kind).is_ok());
        }
    }

    /// A payment frame Even does not know: no phone, no Telegram, no bridge,
    /// no hook, whatever is paired or trusted.
    #[test]
    fn a_desk_approval_is_answered_at_the_desk_only() {
        let kind = crate::vault::DESK_GATE;
        assert!(desk_only(kind) && !desk_only(crate::vault::CARD_GATE) && !desk_only(crate::vault::VAULT_GATE));
        for trusted in [true, false] {
            assert_eq!(may_answer(kind, true, Via::Remote { trusted }), Err(DESK_ONLY.to_string()));
            assert!(may_answer(kind, false, Via::Remote { trusted }).is_ok(), "a no is always fine");
        }
        assert!(hook_kind(kind).is_err());
        // Nothing on the localhost bridge answers an approval: any local program,
        // agents included, can call it.
        assert!(!include_str!("bridge.rs").contains(concat!("gates::", "decide")));
        // It is not sent out in the first place.
        let src = include_str!("gates.rs");
        let reg = &src[src.find("pub(crate) fn register(").unwrap()..];
        let stop = reg.find("if desk_only(kind) {\n        return gate_id;").unwrap();
        assert!(stop < reg.find("crate::pager::on_gate_registered(").unwrap() && stop < reg.find("crate::telegram::on_vault_gate(").unwrap());
    }

    #[test]
    fn without_bypass_gates_stay_pending() {
        let state = GateState::default();
        for kind in ["risky", "ungranted", "crossing"] {
            let born = admit(&state, kind, "run-1", "claude", "Bash", "rm -rf build", "", kind, false);
            assert_eq!(born, Born::Pending);
            let g = get(&state, kind);
            assert!(!g.decided && !g.approved);
        }
    }

    #[test]
    fn session_allow_still_works_without_bypass() {
        let state = GateState::default();
        lock(&state.session_allow).insert(("claude".into(), "Bash".into(), "git push".into()));
        assert_eq!(
            admit(&state, "a", "run-1", "claude", "Bash", "git push", "", "risky", false),
            Born::SessionAllowed
        );
        assert_eq!(get(&state, "a").reason, "Allowed for this session");
    }

    /// The live pickup: the flag is read per gate, so a run that hit a pending
    /// gate gets the next one auto-approved once the toggle flips, and pending
    /// again once it flips back. No restart in between.
    #[test]
    fn toggling_mid_run_changes_the_next_decision() {
        let _env = crate::test_env_lock(); // bypass mode is global
        let state = GateState::default();
        let ask = |id: &str| {
            admit(&state, id, "run-7", "codex", "Bash", "git commit -m x", "", "risky", crate::bypass::enabled())
        };
        crate::bypass::set_live(false);
        assert_eq!(ask("1"), Born::Pending);
        crate::bypass::set_live(true);
        assert_eq!(ask("2"), Born::Bypassed);
        assert_eq!(ask("3"), Born::Bypassed);
        crate::bypass::set_live(false);
        assert_eq!(ask("4"), Born::Pending);
        // The earlier pending gate is untouched by admit; only an explicit
        // release (bypass_mode_set) decides it.
        assert!(!get(&state, "1").decided);
    }
}
