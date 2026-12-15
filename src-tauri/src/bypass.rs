//! Bypass mode: agents run every action without asking.
//!
//! The Even equivalent of Claude Code's `--dangerously-skip-permissions`, for
//! when the user wants the assistant and its agents to keep working while
//! nobody is at the keyboard. One machine-wide switch, persisted to
//! `~/.even/bypass.json`.
//!
//! Two layers honor it:
//!
//! 1. The Even gate (`gates::register`), the one choke point every agent's
//!    approval request flows through: Claude Code and Grok via the PreToolUse
//!    hook, OpenCode via its plugin. While bypass is on a gate is born
//!    approved: no card, no phone push, no Telegram message. The flag is read
//!    LIVE on every gate, so flipping it reaches a running agent on its very
//!    next tool call with no restart. Turning it on also releases any gate
//!    already waiting.
//! 2. Launch posture: a run started while bypass is on gets its CLI's own
//!    "never ask" mode (Claude/Grok `bypassPermissions`, OpenCode allow-all
//!    with a shell, Codex full-disk write + network + every MCP tool
//!    approved). Chat turns respawn the CLI per turn, so they pick the
//!    current setting up on the next turn.
//!
//! What it does NOT do: credential paths (`~/.ssh`, `~/.aws`, ...) stay denied,
//! and an installed agent with a declared capability allowlist keeps it.
//! Bypass removes the asking, not the agent's declared boundary.
//!
//! Helpers (agents Even starts in panes) declare their own boundary up front
//! (`crate::helper_perms`: folders, web, shell, Even tools). Under bypass:
//! - a call inside that boundary runs without a prompt, like any other;
//! - a call outside it is DENIED, not approved: its "scope" gate is born
//!   refused (`gates::Born::BypassRefused`) and the agent is told the call is
//!   outside its declared permissions. Nothing is widened silently;
//! - Even sending a stored key to a host not yet approved for it ("secret"
//!   gate) is refused the same way;
//! - Codex and OpenCode helpers keep their declared sandbox; only Codex's MCP
//!   approval prompts are switched off (`agent_run::codex_flags`). The
//!   write-anywhere posture below is for runs with no declared boundary.
//! Turning bypass on releases waiting prompt gates, never waiting scope gates.
//!
//! Nothing is silent: every toggle and every auto-approved gate is written to
//! the audit ledger.

use std::sync::atomic::AtomicBool;
#[cfg(not(test))]
use std::sync::atomic::Ordering;

use serde_json::json;
use tauri::{AppHandle, Emitter};

/// Live value. Loaded from disk at startup, flipped by `bypass_mode_set`.
static ENABLED: AtomicBool = AtomicBool::new(false);

/// Event emitted on every change: `{ enabled: bool }`.
pub const EVENT: &str = "even-bypass-mode";

/// True when agents should run without asking. Cheap: an atomic load, called
/// on every gate. Managed policy can forbid it outright.
pub fn enabled() -> bool {
    !crate::policy::get().bypass_disabled && live()
}

#[cfg(not(test))]
fn live() -> bool {
    ENABLED.load(Ordering::SeqCst)
}

/// Flip the live value only (no disk, no event). `load` uses it.
#[cfg(not(test))]
pub(crate) fn set_live(on: bool) {
    ENABLED.store(on, Ordering::SeqCst);
}

// Under test the flag is per thread, so a test that turns bypass on can never
// leak into another test running in parallel.
#[cfg(test)]
thread_local! {
    static TEST_ENABLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

#[cfg(test)]
fn live() -> bool {
    let _ = &ENABLED;
    TEST_ENABLED.with(|c| c.get())
}

#[cfg(test)]
pub(crate) fn set_live(on: bool) {
    TEST_ENABLED.with(|c| c.set(on));
}

fn file() -> Option<std::path::PathBuf> {
    let home = crate::home_var().ok()?;
    Some(std::path::Path::new(&home).join(".even").join("bypass.json"))
}

/// Read the persisted value into the live flag. Called once at startup.
pub fn load() {
    let on = file()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .and_then(|v| v.get("enabled").and_then(|b| b.as_bool()))
        .unwrap_or(false);
    set_live(on);
}

fn persist(on: bool) -> Result<(), String> {
    let p = file().ok_or("no home directory")?;
    if let Some(dir) = p.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let body = json!({ "enabled": on, "changedAt": crate::gates::now_ms() });
    std::fs::write(&p, body.to_string()).map_err(|e| e.to_string())
}

#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BypassState {
    pub enabled: bool,
    /// Managed policy forbids bypass: the UI hides the toggle.
    pub locked: bool,
}

fn state() -> BypassState {
    BypassState { enabled: enabled(), locked: crate::policy::get().bypass_disabled }
}

#[tauri::command]
pub fn bypass_mode_get() -> BypassState {
    state()
}

/// Turn bypass on or off. Persists, updates the live flag, audits the change,
/// emits `even-bypass-mode` so every open window updates, and on "on" releases
/// any gate that is already waiting on a human.
#[tauri::command]
pub fn bypass_mode_set(app: AppHandle, enabled: bool) -> Result<BypassState, String> {
    if enabled && crate::policy::get().bypass_disabled {
        return Err("Bypass mode is turned off by your organization's policy.".into());
    }
    let was = self::enabled();
    persist(enabled)?;
    set_live(enabled);
    if was != enabled {
        crate::even_agents::audit::note_bypass_toggle(enabled, crate::gates::now_ms());
    }
    let _ = app.emit(EVENT, json!({ "enabled": enabled }));
    if enabled {
        crate::gates::release_pending_for_bypass(&app);
    }
    Ok(state())
}

// ---------------- launch posture ----------------
//
// Each CLI's native "never ask" posture, for runs launched while bypass is on.
// Credential-path denies are kept in every one of them.

/// Claude Code (and Grok, via `agents::grok_permission_args`): bypassPermissions
/// plus the credential-path denies. The PreToolUse gate hook still runs in this
/// mode, so turning bypass OFF mid-run re-engages the Even gate on the next
/// risky call.
pub fn claude_args() -> Vec<String> {
    crate::even_agents::policy::claude_bypass_args()
}

/// OpenCode: allow every tool (shell and grep included, which the plain
/// credential-deny config switches off) while reads and edits of credential
/// paths stay denied. The Even plugin's own credential check also stays.
pub fn opencode_config_json() -> String {
    crate::even_agents::policy::opencode_bypass_config_json()
}

/// Codex: Codex runs no hooks, so the Even gate never sees its calls. Its
/// posture is set at launch: approval never, writes anywhere on disk, network
/// on, and every configured MCP server approved (risky-by-name tools
/// included), with the credential read-denies kept in the permission profile.
/// Never `danger-full-access`: the profile and sandbox_mode do not compose.
pub fn codex_args() -> Vec<String> {
    let configured = crate::agents::codex_mcp_server_names();
    let mut args = crate::even_agents::policy::codex_bypass_args();
    args.extend(crate::even_agents::policy::codex_mcp_bypass_approval_args(&configured));
    args.extend(crate::even_agents::policy::codex_even_mcp_env_args(&configured));
    args
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn live_flag_round_trips() {
        let _env = crate::test_env_lock(); // the flag is global
        set_live(true);
        assert!(enabled());
        set_live(false);
        assert!(!enabled());
    }

    #[test]
    fn claude_posture_bypasses_but_keeps_credential_denies() {
        let a = claude_args();
        let j = a.join(" ");
        assert!(j.contains("--permission-mode bypassPermissions"), "{j}");
        assert!(j.contains("Read(~/.ssh/**)") || j.contains(".ssh"), "{j}");
    }

    #[test]
    fn opencode_posture_allows_shell_keeps_credential_denies() {
        let v: serde_json::Value = serde_json::from_str(&opencode_config_json()).unwrap();
        let p = &v["permission"];
        assert_eq!(p["*"], "allow", "{v}");
        assert_eq!(p["bash"], "allow", "{v}");
        assert_eq!(p["grep"], "allow", "{v}");
        let read = p["read"].as_object().unwrap();
        assert!(read.iter().any(|(k, v)| k.contains(".ssh") && v == "deny"), "{v}");
    }
}
