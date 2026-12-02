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

/// Register a pending gate; emit `even-gate` for the UI. Returns the gate id.
/// `description` is the agent's own plain-English summary of the command (from
/// the Bash tool input), `cwd` where it would run — both may be empty.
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
    // A command approved earlier with scope="session" skips the card and the
    // page entirely: the gate is born decided and the hook proceeds.
    let session_allowed = lock(&state.session_allow).contains(&(
        identity.to_string(),
        tool.to_string(),
        command.to_string(),
    ));
    {
        // Bound memory: drop decided gates older than 1h. They're retained only
        // for late observers (relay, fleet view) to see a recent transition.
        let mut map = lock(&state.gates);
        let cutoff = now_ms() - 3_600_000;
        map.retain(|_, g| !g.decided || g.decided_at >= cutoff);
        map.insert(
            gate_id.clone(),
            Gate {
                run_id: run_id.to_string(),
                identity: identity.to_string(),
                tool: tool.to_string(),
                command: command.to_string(),
                cwd: cwd.to_string(),
                created_at: now_ms(),
                decided: session_allowed,
                approved: session_allowed,
                expired: false,
                reason: if session_allowed {
                    "Allowed for this session".into()
                } else {
                    String::new()
                },
                edited_command: None,
                kind: if kind.is_empty() { "risky" } else { kind }.to_string(),
                decided_at: if session_allowed { now_ms() } else { 0 },
            },
        );
    }
    if session_allowed {
        return gate_id;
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
    crate::telegram::on_gate(app, &gate_id, identity, tool, command, cwd);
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
    g.reason = reason.to_string();
    // An edit only makes sense on an approval of a Bash command, and only
    // when it actually differs; anything else is ignored.
    let edited = edited_command
        .map(str::trim)
        .filter(|c| approved && g.tool == "Bash" && !c.is_empty() && *c != g.command)
        .map(String::from);
    g.edited_command = edited.clone();
    let allow_entry = if approved && session_scope {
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
    // (the Telegram relay, the Agent Pager phone) dismiss a card decided from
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

/// (run_id, tool, created_at) for a gate, so a caller that decides it from
/// outside the process can name what it decided in the audit ledger.
pub(crate) fn gate_brief(app: &AppHandle, gate_id: &str) -> Option<(String, String, i64)> {
    lock(&app.state::<GateState>().gates)
        .get(gate_id)
        .map(|g| (g.run_id.clone(), g.tool.clone(), g.created_at))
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

/// Bridge-friendly decision: simple (approved/deny, no scope/edit). Used by the
/// Telegram relay's `/gate-decide` route. Returns true when this call decided
/// it (false = unknown or already decided). Emits `even-gate-resolved`.
pub(crate) fn decide(app: &AppHandle, gate_id: &str, approved: bool, reason: &str) -> bool {
    decide_with_options(app, gate_id, approved, reason, None, false, false)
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

/// Pending (undecided) gates with their context, newest first. Lets the bridge
/// `/gate-list` route expose what needs a human decision to a non-UI caller
/// (the Telegram relay), since the UI otherwise only learns via the transient
/// `even-gate` event.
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
