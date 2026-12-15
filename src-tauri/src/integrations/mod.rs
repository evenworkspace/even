//! Integrations — per-service bundles of {auth + MCP server(s) + skills + (later)
//! native UI surfaces}. Enabling an integration wires its MCP servers and skills
//! into the chosen agents (reusing the `agents` module) with its auth injected
//! into the MCP env. Tier-1 (this module) is MCP-only; Tier-2 native surfaces +
//! pollers come later (see docs/integrations-design.md).

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::json;
use tauri::{AppHandle, Emitter};

pub mod connect;
pub mod connect_broker;
mod connect_call;
pub mod connect_oauth;
pub mod computer_jobs;
pub mod computers;
pub mod computers_sim;
pub mod connect_vault;
pub mod docker;
pub mod github;
pub mod llms;
pub mod stacks_proxy;

const CATALOG_JSON: &str = include_str!("catalog.json");

// ---------- manifest (catalog entry) ----------

#[derive(Clone, Serialize, Deserialize)]
pub struct AuthField {
    key: String, // also the env var the MCP receives
    label: String,
    #[serde(default)]
    help: String,
}

/// CLI-backed auth: reuse an installed, logged-in CLI (e.g. `gh`). The token is
/// resolved from `<bin> <tokenArgs>` (e.g. `gh auth token`) at enable time and
/// injected into the MCP env as `tokenEnv` — nothing is pasted or stored.
#[derive(Clone, Default, Serialize, Deserialize)]
pub struct CliAuth {
    #[serde(default)]
    bin: String,
    #[serde(default, rename = "tokenEnv")]
    token_env: String,
    #[serde(default, rename = "tokenArgs")]
    token_args: Vec<String>,
    #[serde(default, rename = "loginHint")]
    login_hint: String,
    #[serde(default, rename = "installHint")]
    install_hint: String,
    #[serde(default, rename = "loginCmd")]
    login_cmd: String,
    #[serde(default, rename = "installCmd")]
    install_cmd: String,
    #[serde(default, rename = "installCmdWindows")]
    install_cmd_windows: String,
    #[serde(default, rename = "installCmdLinux")]
    install_cmd_linux: String,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub struct AuthSpec {
    #[serde(default)]
    kind: String, // "" / "token" (default) | "cli"
    #[serde(default)]
    fields: Vec<AuthField>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cli: Option<CliAuth>,
}

/// Resolve a token from a CLI-auth integration (e.g. `gh auth token`).
fn cli_token(cli: &CliAuth) -> Result<String, String> {
    let mut c = crate::agents::tool_command(&cli.bin)
        .ok_or_else(|| format!("`{}` is not installed or not on your PATH", cli.bin))?;
    c.args(&cli.token_args);
    let out = c.output().map_err(|e| e.to_string())?;
    if !out.status.success() {
        let hint = if cli.login_hint.is_empty() {
            String::new()
        } else {
            format!(" {}", cli.login_hint)
        };
        return Err(format!("not logged in with `{}`.{hint}", cli.bin));
    }
    let t = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if t.is_empty() {
        Err(format!("`{}` returned no token", cli.bin))
    } else {
        Ok(t)
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub struct McpRef {
    name: String,
    command: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    env: BTreeMap<String, String>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Manifest {
    id: String,
    name: String,
    #[serde(default)]
    icon: String,
    #[serde(default)]
    summary: String,
    #[serde(default)]
    categories: Vec<String>,
    #[serde(default)]
    auth: AuthSpec,
    #[serde(default)]
    mcp: Vec<McpRef>,
    #[serde(default)]
    skills: Vec<String>,
}

fn catalog() -> Vec<Manifest> {
    serde_json::from_str(CATALOG_JSON).unwrap_or_default()
}

// ---------- on-disk state + secrets ----------

fn home() -> PathBuf {
    crate::home_os()
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}
fn state_path() -> PathBuf {
    home().join(".even").join("integrations.json")
}
fn secrets_path() -> PathBuf {
    home().join(".even").join("integrations.secrets.json")
}
fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[derive(Clone, Default, Serialize, Deserialize)]
struct Installed {
    id: String,
    enabled: bool,
    #[serde(default)]
    agents: Vec<String>,
    #[serde(default, rename = "connectedAt")]
    connected_at: i64,
}

#[derive(Default, Serialize, Deserialize)]
struct State {
    #[serde(default)]
    installed: Vec<Installed>,
}

fn read_state() -> State {
    fs::read_to_string(state_path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}
fn write_state(s: &State) -> Result<(), String> {
    let p = state_path();
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::write(&p, serde_json::to_string_pretty(s).map_err(|e| e.to_string())?).map_err(|e| e.to_string())
}

/// integration id -> { auth field key -> secret value }. 0600, Rust-only.
type Secrets = BTreeMap<String, BTreeMap<String, String>>;
fn read_secrets() -> Secrets {
    fs::read_to_string(secrets_path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}
/// A stored secret for an integration (e.g. an API token), for native data
/// sources like the GitHub CI poller. Rust-only — never surfaced to a webview.
pub fn integration_secret(id: &str, key: &str) -> Option<String> {
    read_secrets().get(id).and_then(|m| m.get(key)).cloned()
}

/// On until the user turns them off: they only show a section that sets itself
/// up when it is used. GitHub is not one of them, because turning it on gives
/// agents the user's account.
const ON_FROM_THE_START: [&str; 4] = ["docker", "llms", "computers", "even-connect"];

fn on(installed: &[Installed], id: &str) -> bool {
    installed.iter().find(|i| i.id == id).map_or_else(|| ON_FROM_THE_START.contains(&id), |i| i.enabled)
}

/// Whether an agent gets an integration's tools when Even connects its own: the
/// agents the user picked, or every agent when they never chose.
pub(crate) fn wanted_by(id: &str, agent: &str) -> bool {
    let state = read_state();
    on(&state.installed, id)
        && state.installed.iter().find(|i| i.id == id).is_none_or(|i| i.agents.is_empty() || i.agents.iter().any(|a| a == agent))
}

/// Whether the integration `id` is on. Surfaced to the
/// agent-facing Docker tools so an agent can tell the user to enable it in Even.
pub fn is_enabled(id: &str) -> bool {
    on(&read_state().installed, id)
}

fn write_secrets(s: &Secrets) -> Result<(), String> {
    let p = secrets_path();
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::write(&p, serde_json::to_string_pretty(s).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(&p, fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

// ---------- public DTO ----------

#[derive(Serialize)]
pub struct IntegrationDto {
    id: String,
    name: String,
    icon: String,
    summary: String,
    categories: Vec<String>,
    auth: AuthSpec,
    enabled: bool,
    /// All auth fields already have stored secrets (so re-enable needs no re-auth).
    configured: bool,
    agents: Vec<String>,
}

// ---------- commands ----------

#[tauri::command(async)]
pub fn integrations_list() -> Vec<IntegrationDto> {
    let state = read_state();
    let secrets = read_secrets();
    catalog()
        .into_iter()
        .map(|m| {
            let inst = state.installed.iter().find(|i| i.id == m.id);
            let creds = secrets.get(&m.id);
            let configured = if m.auth.kind == "cli" {
                m.auth
                    .cli
                    .as_ref()
                    .map(|c| crate::agents::tool_present(&c.bin))
                    .unwrap_or(false)
            } else {
                m.auth.fields.iter().all(|f| {
                    creds
                        .and_then(|c| c.get(&f.key))
                        .map(|v| !v.is_empty())
                        .unwrap_or(false)
                })
            };
            IntegrationDto {
                enabled: on(&state.installed, &m.id),
                agents: inst.map(|i| i.agents.clone()).unwrap_or_default(),
                configured,
                id: m.id,
                name: m.name,
                icon: m.icon,
                summary: m.summary,
                categories: m.categories,
                auth: m.auth,
            }
        })
        .collect()
}

/// Enable an integration: store its auth, then connect its MCP server(s) (auth
/// injected into env) and skills to the chosen agents. Idempotent.
#[tauri::command]
pub fn integration_enable(
    app: AppHandle,
    id: String,
    agents: Vec<String>,
    auth: BTreeMap<String, String>,
) -> Result<(), String> {
    let m = catalog()
        .into_iter()
        .find(|m| m.id == id)
        .ok_or("unknown integration")?;

    // The env to inject into the MCP server(s): from a logged-in CLI (cli kind,
    // resolved fresh, nothing stored) or from stored token fields (token kind).
    let inject: BTreeMap<String, String> = if m.auth.kind == "cli" {
        let cli = m.auth.cli.as_ref().ok_or("integration is missing its cli config")?;
        let mut map = BTreeMap::new();
        // Only resolve a token when the integration actually uses one — a cli
        // integration may need only presence detection (e.g. Docker via the
        // local socket), with no token to inject.
        if !cli.token_env.is_empty() || !cli.token_args.is_empty() {
            let token = cli_token(cli)?;
            if !cli.token_env.is_empty() {
                map.insert(cli.token_env.clone(), token);
            }
        }
        map
    } else {
        // Persist any provided secrets (merge), then require all fields.
        if !auth.is_empty() {
            let mut s = read_secrets();
            let entry = s.entry(id.clone()).or_default();
            for (k, v) in auth {
                entry.insert(k, v);
            }
            write_secrets(&s)?;
        }
        let creds = read_secrets().get(&id).cloned().unwrap_or_default();
        for f in &m.auth.fields {
            if creds.get(&f.key).map(|v| v.is_empty()).unwrap_or(true) {
                return Err(format!("{} is required", f.label));
            }
        }
        creds
    };

    let agents = if agents.is_empty() {
        crate::agents::present_agent_ids()
    } else {
        agents
    };

    // Even Connect ships inside the app: materialize its runtime + connector
    // manifests before wiring the MCP (the $EVEN_CONNECT_MJS arg below points
    // at the installed script).
    if id == "even-connect" {
        crate::agents::ensure_even_connect_files()?;
    }

    // Connect each MCP server with the resolved auth injected as env.
    for mcp in &m.mcp {
        let mut env = mcp.env.clone();
        for (k, v) in &inject {
            env.insert(k.clone(), v.clone());
        }
        let args: Vec<String> = mcp
            .args
            .iter()
            .map(|a| {
                if a == "$EVEN_CONNECT_MJS" {
                    crate::agents::even_home()
                        .join("even-connect")
                        .join("even-connect.mjs")
                        .to_string_lossy()
                        .into_owned()
                } else {
                    a.clone()
                }
            })
            .collect();
        if crate::agents::is_builtin(&mcp.name) {
            for a in &agents {
                crate::agents::mcp_connect_blocking(mcp.name.clone(), a.clone())?;
            }
        } else {
            crate::agents::mcp_add_blocking(
                mcp.name.clone(),
                mcp.command.clone(),
                args,
                env,
                agents.clone(),
            )?;
        }
    }
    // Connect skills (best-effort: only those already present locally).
    for slug in &m.skills {
        for a in &agents {
            let _ = crate::agents::skill_connect(slug.clone(), a.clone());
        }
    }

    let mut state = read_state();
    state.installed.retain(|i| i.id != id);
    state.installed.push(Installed {
        id: id.clone(),
        enabled: true,
        agents,
        connected_at: now_ms(),
    });
    write_state(&state)?;
    let _ = app.emit("integrations-changed", json!({}));
    crate::telemetry::track("integration.enabled", json!({ "id": id }));
    Ok(())
}

/// Disable an integration: disconnect its MCP server(s) + skills from the agents
/// it was enabled on. Keeps stored auth so re-enable is one click.
#[tauri::command]
pub fn integration_disable(app: AppHandle, id: String) -> Result<(), String> {
    let m = catalog()
        .into_iter()
        .find(|m| m.id == id)
        .ok_or("unknown integration")?;
    let mut state = read_state();
    let agents = state
        .installed
        .iter()
        .find(|i| i.id == id)
        .map(|i| i.agents.clone())
        .unwrap_or_else(crate::agents::present_agent_ids);
    for mcp in &m.mcp {
        for a in &agents {
            let _ = crate::agents::mcp_disconnect_blocking(mcp.name.clone(), a.clone());
        }
    }
    for slug in &m.skills {
        for a in &agents {
            let _ = crate::agents::skill_disconnect(slug.clone(), a.clone());
        }
    }
    match state.installed.iter_mut().find(|i| i.id == id) {
        Some(i) => i.enabled = false,
        // It was on from the start: remember that the user said no.
        None => state.installed.push(Installed { id: id.clone(), ..Default::default() }),
    }
    write_state(&state)?;
    let _ = app.emit("integrations-changed", json!({}));
    crate::telemetry::track("integration.disabled", json!({ "id": id }));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn on_from_the_start_until_the_user_says_no() {
        let rec = |id: &str, enabled| Installed { id: id.into(), enabled, ..Default::default() };
        assert!(on(&[], "docker") && on(&[], "even-connect"));
        assert!(!on(&[], "github"), "needs the user's account");
        assert!(!on(&[rec("docker", false)], "docker"));
        assert!(on(&[rec("github", true)], "github"));
        for id in ON_FROM_THE_START {
            let m = catalog().into_iter().find(|m| m.id == id).expect(id);
            assert!(m.auth.fields.is_empty(), "{id} would need a key first");
        }
    }
}
