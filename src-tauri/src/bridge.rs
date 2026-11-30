// The browser-control bridge.
//
// A tiny localhost HTTP server, token-gated, that drives the *active* in-app
// browser tab. It is the single control surface two kinds of caller share:
//   - terminal agents (Claude Code, Codex, ...) via the `even-browser` MCP/skill;
//   - in-app apps (e.g. fsa) via an injected `chromeAPIRequest` shim (later).
//
// Discovery: the chosen url + token are (a) injected into every terminal pane's
// env as EVEN_BROWSER_URL / EVEN_BROWSER_TOKEN, and (b) written to
// ~/.even/bridge.json (0600) so an MCP server launched outside a pane can find
// it too.
//
// All webview ops are marshalled onto the main thread (WKWebView is main-thread
// only) and we read JS results via `eval_with_callback`, same as nbrowser_info.

use std::collections::BTreeMap;
use std::ffi::c_void;
use std::io::Read;
use std::sync::mpsc;
use std::sync::Mutex;
use std::time::Duration;

use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager};

/// Bridge runtime state. `active_tab` is the webview label the bridge targets;
/// the browser UI keeps it current via `bridge_set_active`.
#[derive(Default)]
pub struct BridgeState {
    pub origin: Mutex<Option<String>>,
    pub token: Mutex<Option<String>>,
    pub active_tab: Mutex<Option<String>>,
    /// Per-browser-pane tab inventory (paneId -> JSON array of
    /// `{id,url,title,active,ws}`), pushed by each BrowserPane via
    /// `bridge_set_tabs`. Lets agents enumerate and target background tabs (even
    /// in another workspace), not just the active one. Keyed by pane so a split
    /// browser's two panes don't clobber each other.
    pub tabs: Mutex<BTreeMap<String, Value>>,
    /// Per-browser-pane Spaces list (paneId -> JSON array of
    /// `{id,name,color,active}`), pushed via `bridge_set_spaces`. Lets agents see
    /// which browser workspaces exist (each with its own cookies/logins), which
    /// one the user is viewing, and target one by name/id in /newtab.
    pub spaces: Mutex<BTreeMap<String, Value>>,
    /// Latest workspace snapshot JSON, pushed by the frontend, so agents can
    /// "see everything" via /workspace.
    pub workspace: Mutex<Option<String>>,
    /// Per-agent-pane RENDERED xterm screen (paneId -> text), pushed by the
    /// frontend. The raw PTY byte stream is redraw soup for a full-screen TUI;
    /// this is the laid-out screen, so /terminal can serve readable text.
    pub screens: Mutex<BTreeMap<String, String>>,
}

/// Webview label -> last agent access. The idle-discard sweep reads this (via
/// bridge_agent_touches) so it never unloads a tab an agent is working in.
static AGENT_TOUCH: Mutex<BTreeMap<String, std::time::Instant>> = Mutex::new(BTreeMap::new());

pub(crate) fn note_agent_touch(label: &str) {
    AGENT_TOUCH
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(label.to_string(), std::time::Instant::now());
}

/// The browser UI calls this whenever the active tab changes so the bridge knows
/// which webview to drive.
#[tauri::command]
pub fn bridge_set_active(state: tauri::State<BridgeState>, label: String) {
    *state.active_tab.lock().unwrap_or_else(|e| e.into_inner()) = Some(label);
}

/// A BrowserPane pushes its full tab inventory here (all workspaces' tabs, each
/// `{id,url,title,active,ws}` where `id` is the webview label) whenever its tabs
/// change. `id` doubles as the opaque handle agents pass as `tabId` to drive a
/// specific (possibly hidden / other-workspace) tab. Keyed by `paneId` so a
/// split browser's two panes merge instead of overwriting.
#[tauri::command]
pub fn bridge_set_tabs(state: tauri::State<BridgeState>, pane_id: String, json: String) {
    let v = serde_json::from_str::<Value>(&json).unwrap_or_else(|_| json!([]));
    state
        .tabs
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(pane_id, v);
}

/// A BrowserPane pushes its Spaces list here (`[{id,name,color,active}]`, where
/// `active` marks the Space that pane is currently showing) whenever the list or
/// the active Space changes. The list itself is shared across panes; `active`
/// is per pane.
#[tauri::command]
pub fn bridge_set_spaces(state: tauri::State<BridgeState>, pane_id: String, json: String) {
    let v = serde_json::from_str::<Value>(&json).unwrap_or_else(|_| json!([]));
    state
        .spaces
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(pane_id, v);
}

/// The frontend pushes a JSON snapshot of the whole workspace here (selected
/// folder, open panes, apps, running agents) so agents can "see everything"
/// through the /workspace route. The string is returned verbatim.
#[tauri::command]
pub fn bridge_set_workspace(state: tauri::State<BridgeState>, json: String) {
    *state.workspace.lock().unwrap_or_else(|e| e.into_inner()) = Some(json);
}

/// The frontend pushes each agent pane's RENDERED xterm screen here (proper
/// spacing + the final frame, unlike the raw PTY stream). `/terminal` serves it
/// so the relay reads a clean terminal. Empty text clears the entry.
#[tauri::command]
pub fn bridge_set_screen(state: tauri::State<BridgeState>, pane_id: String, text: String) {
    let mut map = state.screens.lock().unwrap_or_else(|e| e.into_inner());
    if text.trim().is_empty() {
        map.remove(&pane_id);
    } else {
        map.insert(pane_id, text);
    }
}

/// Seconds since the last agent access per webview label. The frontend's idle
/// discard sweep calls this to exempt agent-touched tabs (the hot set).
#[tauri::command]
pub fn bridge_agent_touches() -> std::collections::BTreeMap<String, u64> {
    AGENT_TOUCH
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .iter()
        .map(|(k, v)| (k.clone(), v.elapsed().as_secs()))
        .collect()
}

/// Expose the bridge endpoint to the frontend (used later to wire the app shim).
#[tauri::command]
pub fn bridge_endpoint(state: tauri::State<BridgeState>) -> Option<(String, String)> {
    let o = state.origin.lock().unwrap_or_else(|e| e.into_inner()).clone()?;
    let t = state.token.lock().unwrap_or_else(|e| e.into_inner()).clone()?;
    Some((o, t))
}

/// The bridge's localhost origin (`http://127.0.0.1:<port>`), for building the
/// OAuth loopback redirect URI (`<origin>/connect/callback`). Rust-only.
pub fn origin(app: &AppHandle) -> Option<String> {
    app.state::<BridgeState>()
        .origin
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()
}

fn gen_token() -> String {
    // getrandom = the OS CSPRNG everywhere. The old /dev/urandom read ALWAYS
    // failed on Windows, so the token guarding this localhost control surface
    // degraded to a guessable timestamp+pid on every Windows install.
    let mut buf = [0u8; 16];
    if getrandom::getrandom(&mut buf).is_ok() {
        buf.iter().map(|b| format!("{b:02x}")).collect()
    } else {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        format!("{nanos:x}{:x}", std::process::id())
    }
}

/// Bind the server, publish its endpoint, and spawn the request loop. Called
/// once from `setup`, synchronously, so the endpoint is known before any pane
/// (which inherits EVEN_BROWSER_URL) is spawned.
pub fn start(app: AppHandle) {
    // Use a fixed port so the OAuth redirect URI is stable across restarts
    // (port 0 = OS-assigned, changes every launch → registered redirect URIs
    // break). Port 28901 is in the unprivileged range and well above the
    // ephemeral floor on macOS (~49152), so collision is rare. A dev instance
    // (identifier *.dev) uses 28902 so it never steals prod's stable port.
    // Fall back to port 0 if the fixed port is busy — the redirect URI will
    // change but the flow still works within a single session.
    let addr = if app.config().identifier.ends_with(".dev") {
        "127.0.0.1:28902"
    } else {
        "127.0.0.1:28901"
    };
    let Ok(server) = tiny_http::Server::http(addr)
        .or_else(|_| tiny_http::Server::http("127.0.0.1:0"))
        else {
        eprintln!("[bridge] failed to start");
        return;
    };
    let port = server
        .server_addr()
        .to_ip()
        .map(|a| a.port())
        .unwrap_or(0);
    let origin = format!("http://127.0.0.1:{port}");
    let token = gen_token();
    let instance_id = gen_instance_id();

    {
        let st = app.state::<BridgeState>();
        *st.origin.lock().unwrap_or_else(|e| e.into_inner()) = Some(origin.clone());
        *st.token.lock().unwrap_or_else(|e| e.into_inner()) = Some(token.clone());
    }
    let suffix = if app.config().identifier.ends_with(".dev") { "dev" } else { "" };
    publish_discovery(&origin, &token, suffix, &instance_id);
    eprintln!("[bridge] listening on {origin}");

    let token2 = token.clone();
    std::thread::spawn(move || {
        for req in server.incoming_requests() {
            // Handle each request on its own thread: a request blocks up to 15s
            // on a webview eval, so serving them serially would let one slow eval
            // stall every other bridge client (MCP, skill, app shim).
            let app = app.clone();
            let token = token2.clone();
            std::thread::spawn(move || handle(&app, &token, req));
        }
    });
}

/// Write the endpoint to ~/.even/bridge.json (0600) as a discovery fallback.
/// When `suffix` is non-empty (e.g. "dev"), writes ~/.even/bridge.{suffix}.json
/// instead so a dev build never overwrites prod's bridge file. Also writes a
/// per-instance registry file `~/.even/bridges/<instanceId>.json` so the
/// Mission Control relay can discover and route to EVERY running Even window.
fn publish_discovery(origin: &str, token: &str, suffix: &str, instance_id: &str) {
    let Ok(home) = crate::home_var() else {
        return;
    };
    let dir = format!("{home}/.even");
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let name = if suffix.is_empty() { "bridge.json".to_string() } else { format!("bridge.{suffix}.json") };
    let path = format!("{dir}/{name}");
    let body = json!({ "url": origin, "token": token }).to_string();
    write_0600(&path, &body);

    let reg_dir = format!("{dir}/bridges");
    if std::fs::create_dir_all(&reg_dir).is_ok() {
        let started_at = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as i64)
            .unwrap_or(0);
        let reg_body = json!({
            "url": origin,
            "token": token,
            "instanceId": instance_id,
            "pid": std::process::id(),
            "startedAt": started_at,
        })
        .to_string();
        write_0600(&format!("{reg_dir}/{instance_id}.json"), &reg_body);
    }
}

/// A stable-per-process id so the multi-instance bridge registry can list and
/// prune each running Even window's endpoint.
fn gen_instance_id() -> String {
    let mut buf = [0u8; 8];
    if std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut buf))
        .is_ok()
    {
        buf.iter().map(|b| format!("{b:02x}")).collect()
    } else {
        format!("{:x}", std::process::id())
    }
}

fn write_0600(path: &str, body: &str) {
    if std::fs::write(path, body).is_ok() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
        }
    }
}

fn hdr(k: &str, v: &str) -> tiny_http::Header {
    tiny_http::Header::from_bytes(k.as_bytes(), v.as_bytes()).unwrap()
}

fn respond(req: tiny_http::Request, status: u16, body: String) {
    let resp = tiny_http::Response::from_string(body)
        .with_status_code(status)
        .with_header(hdr("Content-Type", "application/json"))
        .with_header(hdr("Access-Control-Allow-Origin", "*"))
        .with_header(hdr("Access-Control-Allow-Headers", "*"))
        .with_header(hdr("Access-Control-Allow-Methods", "*"));
    let _ = req.respond(resp);
}

fn err_json(msg: &str) -> String {
    json!({ "ok": false, "error": msg }).to_string()
}

/// The value of the first header named `name` (case-insensitive), if present.
fn header_val(req: &tiny_http::Request, name: &str) -> Option<String> {
    req.headers()
        .iter()
        .find(|h| format!("{}", h.field).eq_ignore_ascii_case(name))
        .map(|h| format!("{}", h.value))
}

/// True if a `Host`-header authority (`host` or `host:port`, IPv6 bracketed) is
/// loopback. A DNS-rebinding attacker serves their own domain as the Host, so a
/// loopback-only check refuses the rebind.
fn host_is_local(host: &str) -> bool {
    let h = if let Some(rest) = host.strip_prefix('[') {
        rest.split(']').next().unwrap_or("") // [::1]:port -> ::1
    } else {
        host.split(':').next().unwrap_or("") // 127.0.0.1:port -> 127.0.0.1
    };
    h.eq_ignore_ascii_case("localhost") || h == "127.0.0.1" || h == "::1"
}

/// True if an `Origin` header is a loopback / Tauri app origin. A real remote
/// web origin (or the opaque `null` origin from a sandboxed frame) is refused.
fn origin_is_local(origin: &str) -> bool {
    if origin.eq_ignore_ascii_case("null") {
        return false;
    }
    let authority = origin.splitn(2, "://").nth(1).unwrap_or(origin);
    host_is_local(authority)
}

fn handle(app: &AppHandle, token: &str, mut req: tiny_http::Request) {
    // Defense-in-depth for this localhost control surface, on top of the bearer
    // token. Legitimate callers are non-browser agents (curl/Node using
    // EVEN_BROWSER_URL) that hit 127.0.0.1 and send no Origin; in-app apps use
    // the native eval channel, not HTTP. So refuse anything that looks like a
    // browser cross-origin call or a DNS-rebind BEFORE touching the token —
    // exactly the gap behind MCP SDK GHSA-w48q-cv73-mx4w, Playwright MCP
    // CVE-2025-9611, and Docker Desktop's CVE-2025-9074.
    if let Some(host) = header_val(&req, "Host") {
        if !host_is_local(&host) {
            respond(req, 403, err_json("forbidden host"));
            return;
        }
    }
    if let Some(origin) = header_val(&req, "Origin") {
        if !origin_is_local(&origin) {
            respond(req, 403, err_json("forbidden origin"));
            return;
        }
    }
    // CORS preflight (kept minimal; no browser legitimately calls the bridge).
    if req.method() == &tiny_http::Method::Options {
        respond(req, 204, String::new());
        return;
    }

    // OAuth redirect landing. The provider redirects the BROWSER here, so it
    // carries no X-Even-Token: this route is exempt from the token check and
    // gated instead by the unguessable `state` param matching a pending flow
    // (Host/Origin checks above still apply). Returns an HTML page, not JSON.
    let raw_url_pre = req.url().to_string();
    if raw_url_pre.split('?').next() == Some("/connect/callback") {
        let html = crate::integrations::connect::oauth_callback(app, &raw_url_pre);
        let resp = tiny_http::Response::from_string(html)
            .with_status_code(200)
            .with_header(hdr("Content-Type", "text/html; charset=utf-8"));
        let _ = req.respond(resp);
        return;
    }

    let authed = req.headers().iter().any(|h| {
        format!("{}", h.field).eq_ignore_ascii_case("x-even-token") && format!("{}", h.value) == token
    });
    if !authed {
        respond(req, 401, err_json("unauthorized"));
        return;
    }
    let raw_url = req.url().to_string();
    let path = raw_url.split('?').next().unwrap_or("").to_string();

    // /screenshot (active browser tab) and /app/screenshot?id=<appId> (a specific
    // app webview) return binary PNG, not JSON.
    // /computers/screenshot?id=<computerId>: the VM's screen as PNG.
    if path == "/computers/screenshot" {
        let shot = match query_param(&raw_url, "id") {
            Some(id) => crate::integrations::computers::screenshot_impl(&id),
            None => Err("missing 'id' query param".to_string()),
        };
        match shot {
            Ok(png) => {
                let resp = tiny_http::Response::from_data(png)
                    .with_status_code(200)
                    .with_header(hdr("Content-Type", "image/png"));
                let _ = req.respond(resp);
            }
            Err(e) => respond(req, 400, err_json(&e)),
        }
        return;
    }
    if path == "/screenshot" || path == "/app/screenshot" {
        let shot = if path == "/app/screenshot" {
            match query_param(&raw_url, "id") {
                Some(id) => app_label(app, &id).and_then(|l| snapshot_label(app, &l)),
                None => Err("missing 'id' query param".to_string()),
            }
        } else {
            // `?tabId=` snapshots a specific tab (must be the visible one — a
            // hidden tab can't be rendered); otherwise the active tab.
            match query_param(&raw_url, "tabId") {
                Some(id) => ensure_tab_label(app, &id).and_then(|l| snapshot_label(app, &l)),
                None => screenshot(app),
            }
        };
        match shot {
            Ok(png) => {
                let resp = tiny_http::Response::from_data(png)
                    .with_status_code(200)
                    .with_header(hdr("Content-Type", "image/png"))
                    .with_header(hdr("Access-Control-Allow-Origin", "*"));
                let _ = req.respond(resp);
            }
            Err(e) => respond(req, 400, err_json(&e)),
        }
        return;
    }

    let mut body = String::new();
    let _ = req.as_reader().read_to_string(&mut body);

    // Who this request speaks for (WP8b identity, authenticated per-run in
    // WP16). Gated routes (/memory/*) fail closed for anything unproven.
    let caller = caller_of(&req);

    match route(app, &path, &body, &caller) {
        Ok(json_out) => respond(req, 200, json_out),
        Err(e) => respond(req, 400, err_json(&e)),
    }
}

// --- Even Memory routes (WP8a) ------------------------------------------------
//
// Read + write surface for Even Memory, consumed by the bundled `even-memory`
// MCP server (and usable by any token-gated caller). Read-only routes open the
// DB directly and take NO lock; write routes go through the memory module's own
// `write_lock`, so nothing here needs a bridge-level lock. Response shapes are
// `{ok:true, ...}` merged with each Tauri command's own return.
//
// WP8b (C5 default-deny): these routes are GATED on a per-agent memory grant.
// The bridge is the enforcement point — it is where MCP tools actually enter.
// Every `/memory/*` call must resolve to an active install with a
// `capabilities.memory` grant, else it FAILS CLOSED. The grant rewrites the
// request (mode allowlist, forced entity/trust filters, time clamp) and every
// ALLOWED read is written to the audit ledger. The Memory PANE calls the Tauri
// commands directly (never these routes), so it is unaffected.

/// How far back a `since_days` grant reaches, in ms (24h).
const DAY_MS: i64 = 86_400_000;

fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Who a request speaks for, resolved once per request (WP16 / B2).
///
/// Only `Agent` is an authenticated identity, and the ONLY way to reach it is a
/// live per-run token. The install id, which is what the caller used to send,
/// is a name, not a credential: it is world-readable in `install.json` and rides
/// in every agent's environment, so anyone who could set one header could wear a
/// granted agent's identity. It no longer authenticates anything.
#[derive(Debug, Clone, PartialEq)]
enum Caller {
    /// `X-Even-Agent-Token` matched a live run: this is that run's install id.
    Agent(String),
    /// No agent credential at all: the user's own shell, curl, an MCP server
    /// someone started by hand.
    Untagged,
    /// Only the legacy `X-Even-Agent-Install` id (or `?agent=`): an agent from a
    /// build before WP16, or a process claiming an identity it cannot prove.
    /// Treated exactly like `Untagged`, with an error that says to relaunch.
    Legacy,
    /// A token WAS presented and no live run owns it: never minted, forged, or
    /// its run has ended. Always refused, because a caller holding a dead credential is
    /// not the same as a caller holding none, and must not silently fall back to
    /// the terminal-access path.
    Stale,
}

/// Resolve a caller from the two headers, without touching a request: the
/// verification logic is the part worth testing directly.
///
/// Backward compatibility, decided (WP16): option (a), refuse and require a
/// relaunch. There is no `memory.legacy_identity` escape hatch, because there is
/// no path where (a) breaks a running user: a chat turn is a fresh process per
/// message, so the very next message an agent receives after the upgrade carries
/// a token. The only casualty is a turn already streaming across the upgrade,
/// which the restart ends anyway. Accepting the legacy header for a deprecation
/// window would mean shipping the hole B2 describes, with a setting attached.
fn resolve_caller(token: Option<&str>, legacy_id: Option<&str>) -> Caller {
    let token = token.map(str::trim).filter(|s| !s.is_empty());
    if let Some(t) = token {
        return match crate::even_agents::run_tokens::install_for_token(t) {
            Some(install_id) => Caller::Agent(install_id),
            None => Caller::Stale,
        };
    }
    match legacy_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(_) => Caller::Legacy,
        None => Caller::Untagged,
    }
}

/// The request's caller. `?agent=` is folded in with the legacy header: it is
/// the same unprovable claim, and is kept only so the error can say so.
fn caller_of(req: &tiny_http::Request) -> Caller {
    let token = header_val(req, crate::even_agents::run_tokens::TOKEN_HEADER);
    let legacy =
        header_val(req, "x-even-agent-install").or_else(|| query_param(req.url(), "agent"));
    resolve_caller(token.as_deref(), legacy.as_deref())
}

/// The caller-scoped memory grant, resolved once per request so the audit
/// entry can name the package identity as well as the agent.
struct MemoryGate {
    install_id: String,
    package_id: String,
    version: String,
    digest: String,
    grant: crate::even_agents::policy::MemoryGrant,
}

/// Resolve the memory grant for an authenticated install. Fail closed: an
/// unauthenticated caller, no active record, or no memory grant → Err (the route
/// refuses the request).
/// Whether the user has opened memory reads to their own terminal sessions.
/// Setting `terminal_access` in the memory settings table; default false.
/// This is a deliberate, user-owned widening: any local process that can read
/// the bridge token can then read the graph, which is the same trust boundary
/// the token already has.
fn terminal_access_allowed() -> bool {
    crate::memory::memory_settings_get()
        .ok()
        .and_then(|v| v.get("terminal_access").and_then(|b| b.as_bool()))
        .unwrap_or(false)
}

/// The read-only grant an untagged local caller gets once the user opens
/// terminal access.
fn terminal_gate() -> MemoryGate {
    MemoryGate {
        install_id: "terminal".into(),
        package_id: "terminal".into(),
        version: String::new(),
        digest: String::new(),
        grant: crate::even_agents::policy::MemoryGrant {
            modes: vec![
                "facts".into(),
                "hops".into(),
                "grep".into(),
                "semantic".into(),
                "digest".into(),
            ],
            ..Default::default()
        },
    }
}

/// Precedence (WP16 / B2): a valid per-run token authenticates and gets that
/// install's grant; no token plus terminal access gets the read-only terminal
/// grant; anything else is refused. Errors name what to do and never echo the
/// token. `Caller::Stale` does not even carry it, so no format string can.
fn resolve_memory_gate(caller: &Caller) -> Result<MemoryGate, String> {
    let install_id = match caller {
        Caller::Agent(id) => id.clone(),
        // A dead or forged credential is a hard refusal, never a downgrade to
        // the terminal path: the caller is claiming to be an agent, and that
        // claim failed.
        Caller::Stale => {
            return Err(
                "memory access denied: this run's identity is not valid. Its token was never \
                 issued by Even, or the run that owned it has ended. Start the agent again."
                    .to_string(),
            )
        }
        // No agent identity: a plain terminal session (the user's own shell,
        // a Claude Code or opencode they started themselves). Deny unless the
        // user has explicitly opened terminal access, which is a setting they
        // own and can revoke. Read-only: the write routes stay refused for
        // every caller regardless.
        Caller::Untagged => {
            if terminal_access_allowed() {
                return Ok(terminal_gate());
            }
            return Err(
                "memory access needs a grant: this caller is not an Even-agent run. \
                 Turn on terminal access in Memory settings to let your own terminal \
                 sessions read the graph."
                    .to_string(),
            );
        }
        // An install id with nothing to back it. Same standing as an untagged
        // caller (it proved nothing), but the message says what changed.
        Caller::Legacy => {
            if terminal_access_allowed() {
                return Ok(terminal_gate());
            }
            return Err(
                "memory access needs a grant: an install id alone no longer identifies an agent, \
                 because it is not a secret. This agent was started before the upgrade, so it has \
                 no run token; start it again to restore its memory access."
                    .to_string(),
            );
        }
    };
    let rec = crate::even_agents::installer::list_install_records()
        .map_err(|e| format!("memory grant lookup failed: {e}"))?
        .into_iter()
        .find(|r| {
            r.install_id == install_id
                && r.state == crate::even_agents::installer::InstallState::Active
        })
        .ok_or_else(|| format!("memory access needs a grant: no active install '{install_id}'"))?;
    // Use the EFFECTIVE policy: an invoked callee's memory grant is narrowed by
    // its caller, so it must not read memory the chain removed.
    let effective = crate::even_agents::chat::effective_policy_for_install(&install_id)
        .unwrap_or_else(|| crate::even_agents::policy::persisted_policy(&rec));
    let grant = effective
        .grants
        .as_ref()
        .and_then(|g| g.memory.clone())
        .ok_or_else(|| format!("memory access needs a grant: agent '{install_id}' has none"))?;
    Ok(MemoryGate {
        install_id: rec.install_id,
        package_id: rec.package_id,
        version: rec.version,
        digest: rec.payload_digest,
        grant,
    })
}

/// Apply the grant's scoping to a `/memory/query` request: refuse a mode the
/// grant doesn't list, force the grant's `entity_types` / `trust_tiers`
/// allowlists into the params (overwriting anything the caller asked for), and
/// clamp `as_of` / time-range params so a read can't reach back before the
/// grant's `since_days` window. Returns the rewritten params JSON.
fn apply_memory_grant(gate: &MemoryGate, mode: &str, params: &str) -> Result<String, String> {
    // A grant with no explicit modes grants NOTHING. The least-effort manifest
    // declaration (`"memory": {}`) must not be the most powerful one.
    if gate.grant.modes.is_empty() {
        return Err(
            "memory access denied: this agent's grant lists no modes (declare capabilities.memory.modes)"
                .into(),
        );
    }
    if !gate.grant.modes.iter().any(|m| m == mode) {
        return Err(format!(
            "memory access denied: mode '{mode}' is outside this agent's grant (granted modes: {})",
            gate.grant.modes.join(", ")
        ));
    }
    // entity_types / trust_tiers describe FACTS. `grep` and `semantic` return
    // raw episodes and `hops` walks the entity graph, so none of them can honor
    // those restrictions. Rather than silently ignoring the restriction (which
    // would let a narrowly-granted agent read everything), refuse the mode.
    let restricted = !gate.grant.entity_types.is_empty() || !gate.grant.trust_tiers.is_empty();
    if restricted && matches!(mode, "grep" | "semantic" | "hops") {
        return Err(format!(
            "memory access denied: mode '{mode}' cannot honor this grant's entity_types/trust_tiers \
             restrictions, so it is refused"
        ));
    }
    let mut p: Value = serde_json::from_str(params).map_err(|_| "bad json body")?;
    {
        let obj = p.as_object_mut().ok_or("params must be an object")?;
        if !gate.grant.entity_types.is_empty() {
            obj.insert("entity_types".into(), json!(gate.grant.entity_types));
        }
        if !gate.grant.trust_tiers.is_empty() {
            obj.insert("trust_tiers".into(), json!(gate.grant.trust_tiers));
        }
        if let Some(days) = gate.grant.since_days {
            let floor = now_ms() - (days as i64).saturating_mul(DAY_MS);
            // A LOWER bound, always forced: without it `since_days` did nothing
            // on the common path, since `as_of` is a point-in-time upper bound
            // and callers simply omit it.
            obj.insert("since".into(), json!(floor));
            if let Some(as_of) = obj.get("as_of").and_then(|v| v.as_i64()) {
                obj.insert("as_of".into(), json!(as_of.max(floor)));
            }
            if mode == "digest" {
                let since = obj.get("since_ts").and_then(|v| v.as_i64()).unwrap_or(floor);
                obj.insert("since_ts".into(), json!(since.max(floor)));
                if let Some(until) = obj.get("until_ts").and_then(|v| v.as_i64()) {
                    obj.insert("until_ts".into(), json!(until.min(now_ms())));
                }
            }
        }
    }
    Ok(p.to_string())
}

/// Behavioural proof for the `memory` matrix cell, exposed to the host-proof
/// registry (`even_agents::host_proofs`). No host binary holds the memory grant —
/// the bridge does — so the proof runs the real gate: a mode outside the grant
/// and a grant with no modes are both refused.
#[cfg(test)]
pub(crate) fn memory_gate_proof() -> Result<(), String> {
    let gate = MemoryGate {
        install_id: "proof".into(),
        package_id: "proof".into(),
        version: "0".into(),
        digest: "d".into(),
        grant: crate::even_agents::policy::MemoryGrant {
            modes: vec!["facts".into()],
            ..Default::default()
        },
    };
    apply_memory_grant(&gate, "facts", "{}")?;
    if apply_memory_grant(&gate, "semantic", "{}").is_ok() {
        return Err("a mode outside the grant was allowed".into());
    }
    let empty = MemoryGate {
        install_id: "proof".into(),
        package_id: "proof".into(),
        version: "0".into(),
        digest: "d".into(),
        grant: crate::even_agents::policy::MemoryGrant::default(),
    };
    if apply_memory_grant(&empty, "facts", "{}").is_ok() {
        return Err("a grant with no modes allowed a mode".into());
    }
    Ok(())
}

/// Number of "rows" a memory query returned, for the audit entry. Never the
/// contents — just the count.
fn memory_row_count(mode: &str, res: &Value) -> u64 {
    let key = match mode {
        "facts" => "facts",
        "staged" => "staged",
        "hops" => "nodes",
        "grep" | "semantic" => "hits",
        "digest" => "digest",
        _ => "",
    };
    match res.get(key) {
        Some(Value::Array(a)) => a.len() as u64,
        Some(Value::Object(o)) => o.len() as u64,
        _ => 0,
    }
}

fn route_memory(path: &str, body: &str, caller: &Caller) -> Result<String, String> {
    // C5 default-deny: every /memory/* call must belong to an active install
    // carrying a memory grant. Unidentified callers and un-granted agents are
    // refused before any query runs.
    let gate = resolve_memory_gate(caller)?;
    match path {
        "/memory/query" => {
            let mode = field(body, "mode").ok_or("missing 'mode'")?;
            let params = memory_query_params(body)?;
            let params = match apply_memory_grant(&gate, &mode, &params) {
                Ok(p) => p,
                Err(e) => {
                    crate::even_agents::audit::note_memory_denied(
                        &gate.install_id,
                        &gate.package_id,
                        &gate.version,
                        &gate.digest,
                        &mode,
                        now_ms(),
                    );
                    return Err(e);
                }
            };
            let res = crate::memory::query::memory_query(mode.clone(), params)?;
            let rows = memory_row_count(&mode, &res);
            crate::even_agents::audit::note_memory_read(
                &gate.install_id,
                &gate.package_id,
                &gate.version,
                &gate.digest,
                &mode,
                rows,
                now_ms(),
            );
            Ok(merge_ok(res).to_string())
        }
        "/memory/reprocess" => {
            // Re-derivation, not a write to the graph's content: it only clears
            // the processed flag so the pipeline distils the episodes again.
            let res = crate::memory::memory_reprocess()?;
            Ok(merge_ok(res).to_string())
        }
        "/memory/status" => {
            let status = serde_json::to_value(crate::memory::memory_status()?)
                .unwrap_or_else(|_| json!({}));
            crate::even_agents::audit::note_memory_read(
                &gate.install_id,
                &gate.package_id,
                &gate.version,
                &gate.digest,
                "status",
                0,
                now_ms(),
            );
            Ok(json!({ "ok": true, "status": status }).to_string())
        }
        "/memory/staged" => {
            let limit = field(body, "limit")
                .and_then(|s| s.parse::<u32>().ok())
                .unwrap_or(50);
            // Staged facts ARE facts: scope them exactly like a facts query, or
            // a digest-only grant could read every staged statement in full.
            let scoped = match apply_memory_grant(&gate, "facts", "{}") {
                Ok(p) => p,
                Err(e) => {
                    crate::even_agents::audit::note_memory_denied(
                        &gate.install_id,
                        &gate.package_id,
                        &gate.version,
                        &gate.digest,
                        "staged",
                        now_ms(),
                    );
                    return Err(e);
                }
            };
            let res = crate::memory::query::memory_staged_list_scoped(Some(limit), &scoped)?;
            let rows = memory_row_count("staged", &res);
            crate::even_agents::audit::note_memory_read(
                &gate.install_id,
                &gate.package_id,
                &gate.version,
                &gate.digest,
                "staged",
                rows,
                now_ms(),
            );
            Ok(merge_ok(res).to_string())
        }
        "/memory/settings" => {
            let settings = crate::memory::memory_settings_get()?;
            crate::even_agents::audit::note_memory_read(
                &gate.install_id,
                &gate.package_id,
                &gate.version,
                &gate.digest,
                "settings",
                0,
                now_ms(),
            );
            Ok(json!({ "ok": true, "settings": settings }).to_string())
        }
        // Write routes: the memory grant model (modes / entity_types /
        // trust_tiers / since_days) authorizes READS only, and the bundled
        // even-memory MCP server exposes read-only tools. No bridge caller gets
        // to mutate the graph — fail closed even with a grant.
        "/memory/decide"
        | "/memory/fact/update"
        | "/memory/fact/delete"
        | "/memory/settings/set" => Err(format!(
            "memory writes are not granted to agents: the memory grant authorizes reads only"
        )),
        other => Err(format!("unknown route {other}")),
    }
}

/// `/memory/query` takes `{mode, params}` where `params` is the same object the
/// Tauri command's `params_json` arg parses. Round-trip it through JSON so the
/// route dispatches exactly what a frontend would send; missing `params` → `{}`.
fn memory_query_params(body: &str) -> Result<String, String> {
    let v: Value = serde_json::from_str(body).map_err(|_| "bad json body")?;
    let params = v.get("params").cloned().unwrap_or_else(|| json!({}));
    Ok(params.to_string())
}

/// Fold a memory command's `Value` result into a `{ok:true, ...}` response
/// shape like the neighbouring routes: an object result is merged (with `ok`
/// added when the command didn't already set it); anything else is tucked
/// under `result`.
fn merge_ok(res: Value) -> Value {
    let mut map = match res {
        Value::Object(m) => m,
        other => {
            let mut m = serde_json::Map::new();
            m.insert("result".into(), other);
            m
        }
    };
    if !map.contains_key("ok") {
        map.insert("ok".into(), json!(true));
    }
    Value::Object(map)
}

/// Run a bridge route in-process as the user, for Even's own backend features
/// that reuse bridge capabilities (Even Computer drives the in-app browser to
/// fetch the Windows installer link through Microsoft's page).
pub(crate) fn route_as_user(app: &AppHandle, path: &str, body: &str) -> Result<String, String> {
    route(app, path, body, &Caller::Untagged)
}

fn route(app: &AppHandle, path: &str, body: &str, caller: &Caller) -> Result<String, String> {
    // Even Memory (WP8a): the read/write surface the even-memory MCP server
    // calls. Kept in its own dispatch fn so the routes are testable without an
    // AppHandle — the memory commands take no app state, only the DB (which
    // follows $HOME, so tests point it at a sandbox). `caller` is who the
    // request authenticated as (WP8b identity, WP16 proof of it).
    if path.starts_with("/memory/") {
        return route_memory(path, body, caller);
    }
    match path {
        "/health" => {
            let active = active_label(app).is_ok();
            Ok(json!({ "ok": true, "activeTab": active }).to_string())
        }
        "/tabs" => Ok(json!({
            "ok": true,
            "tabs": all_tabs(app),
            // The browser Spaces (each its own cookies/logins); `active` is the
            // one the user is currently viewing. Tabs reference these via `ws`.
            "workspaces": all_spaces(app),
        })
        .to_string()),
        "/info" => {
            let label = browser_label(app, body)?;
            let v = eval_json(app, &label, "[location.href||'', document.title||'']")?;
            let url = v.get(0).and_then(|x| x.as_str()).unwrap_or("");
            let title = v.get(1).and_then(|x| x.as_str()).unwrap_or("");
            Ok(json!({ "ok": true, "url": url, "title": title }).to_string())
        }
        "/nav" => {
            let label = browser_label(app, body)?;
            let url = field(body, "url").ok_or("missing 'url'")?;
            navigate(app, &label, &url)?;
            Ok(json!({ "ok": true }).to_string())
        }
        "/newtab" => {
            // Open the URL in a NEW browser tab instead of replacing the active
            // one (which /nav does). The frontend owns tabs, so emit an event the
            // BrowserPane handles by spawning a tab. We tag it with the active
            // tab's label so the correct pane handles it when the browser is split
            // (each pane ignores the other's labels), and mint the new tab's id
            // here so we can return its handle — the agent can then keep driving
            // that tab (via `tabId`) even after the user switches away from it.
            let url = field(body, "url").ok_or("missing 'url'")?;
            let active = active_label(app)?;
            // The pane prefix is whatever precedes "tab-" in the active label
            // ("" for the primary pane, "b-" for the split one); the new tab's
            // label shares it, so our handle matches the frontend's label(id).
            let pfx = active.find("tab-").map(|i| &active[..i]).unwrap_or("");
            let new_id = mint_tab_id();
            let new_label = format!("{pfx}tab-{new_id}");
            note_agent_touch(&new_label);
            // Optional `workspace` (Space id or name): open the tab in THAT
            // Space's cookie store, regardless of which Space the user is
            // currently viewing — so a visual switch mid-task can't strand an
            // agent's tab in the wrong login context. Omitted → the pane's
            // currently-active Space (today's behavior).
            let ws = match field(body, "workspace") {
                Some(w) if !w.is_empty() => Some(resolve_space(app, &w)?),
                _ => None,
            };
            let _ = app.emit(
                "even-open-tab",
                json!({ "label": active, "url": url, "id": new_id, "ws": ws }),
            );
            Ok(json!({ "ok": true, "tabId": new_label }).to_string())
        }
        "/eval" => {
            let label = browser_label(app, body)?;
            let js = field(body, "js").ok_or("missing 'js'")?;
            let v = eval_json(app, &label, &js)?;
            if let Some(e) = v.get("__evenError").and_then(|x| x.as_str()) {
                return Err(format!("page error: {e}"));
            }
            Ok(json!({ "ok": true, "result": v }).to_string())
        }
        // --- Trusted input (src/input.rs): real native events into the page,
        //     for everything the synthetic-DOM /eval path can't drive — Radix
        //     menus, canvas editors, drags, shortcuts. Coordinates are CSS
        //     viewport px; selector targets resolve to their viewport center. ---
        "/pointer" => {
            let label = browser_label(app, body)?;
            crate::input::pointer_action(app, &label, body)
        }
        "/key" => {
            let label = browser_label(app, body)?;
            crate::input::key_action(app, &label, body)
        }
        "/upload" => {
            let label = browser_label(app, body)?;
            crate::input::upload_action(app, &label, body)
        }
        // --- App control: the same primitives as the browser routes above, but
        //     each targets a specific app webview (`app-<id>`) instead of the
        //     active browser tab. App ids come from the /workspace snapshot's
        //     `apps[]`. Kept as their own routes so app control stays cleanly
        //     separate from the single-active-tab browser control. ---
        "/app/info" => {
            let id = field(body, "id").ok_or("missing 'id'")?;
            let label = ensure_app_label(app, &id)?;
            let v = eval_json(app, &label, "[location.href||'', document.title||'']")?;
            let url = v.get(0).and_then(|x| x.as_str()).unwrap_or("");
            let title = v.get(1).and_then(|x| x.as_str()).unwrap_or("");
            Ok(json!({ "ok": true, "url": url, "title": title }).to_string())
        }
        "/app/nav" => {
            let id = field(body, "id").ok_or("missing 'id'")?;
            let label = ensure_app_label(app, &id)?;
            let url = field(body, "url").ok_or("missing 'url'")?;
            navigate(app, &label, &url)?;
            Ok(json!({ "ok": true }).to_string())
        }
        "/app/eval" => {
            let id = field(body, "id").ok_or("missing 'id'")?;
            let label = ensure_app_label(app, &id)?;
            let js = field(body, "js").ok_or("missing 'js'")?;
            let v = eval_json(app, &label, &js)?;
            if let Some(e) = v.get("__evenError").and_then(|x| x.as_str()) {
                return Err(format!("page error: {e}"));
            }
            Ok(json!({ "ok": true, "result": v }).to_string())
        }
        "/app/pointer" => {
            let id = field(body, "id").ok_or("missing 'id'")?;
            let label = ensure_app_label(app, &id)?;
            crate::input::pointer_action(app, &label, body)
        }
        "/app/key" => {
            let id = field(body, "id").ok_or("missing 'id'")?;
            let label = ensure_app_label(app, &id)?;
            crate::input::key_action(app, &label, body)
        }
        "/app/upload" => {
            let id = field(body, "id").ok_or("missing 'id'")?;
            let label = ensure_app_label(app, &id)?;
            crate::input::upload_action(app, &label, body)
        }
        // --- Even Connect: the surface the even-connect MCP runtime calls
        //     (docs/even-connect-design.md §3). Token-gated localhost like every
        //     other route; /connect/secret hands vault values to the runtime so
        //     they never need to live in an agent-readable file or env. ---
        "/connect/begin" => {
            let service = field(body, "service").ok_or("missing 'service'")?;
            let account = field(body, "account");
            let add = field_bool(body, "add_account").unwrap_or(false);
            let label = field(body, "label");
            let handle = crate::integrations::connect::begin(
                app,
                &service,
                account.as_deref(),
                add,
                label.as_deref(),
            )?;
            Ok(json!({ "ok": true, "handle": handle }).to_string())
        }
        "/connect/status" => {
            let handle = field(body, "handle").ok_or("missing 'handle'")?;
            Ok(crate::integrations::connect::status(&handle).to_string())
        }
        // Account-aware: `account` is an account id (or, with `service`, an
        // id or label); omitted is the main account's plain name.
        "/connect/secret" => {
            use crate::integrations::connect as c;
            let name = field(body, "name").ok_or("missing 'name'")?;
            let account = match (field(body, "service"), field(body, "account")) {
                (Some(svc), acct) => c::resolve_service_account(&svc, acct.as_deref())?,
                (None, Some(acct)) if c::valid_account_id(&acct) => acct,
                (None, Some(acct)) => return Err(format!("bad account id {acct}")),
                (None, None) => c::MAIN_ACCOUNT.to_string(),
            };
            let value = c::secret_value(&c::account_secret(&name, &account));
            Ok(json!({ "ok": true, "value": value }).to_string())
        }
        "/connect/accounts" => Ok(crate::integrations::connect::accounts_overview().to_string()),
        "/connect/refresh" => {
            let service = field(body, "service").ok_or("missing 'service'")?;
            let account = crate::integrations::connect::resolve_service_account(
                &service,
                field(body, "account").as_deref(),
            )?;
            crate::integrations::connect_oauth::refresh(app, &service, &account)?;
            Ok(json!({ "ok": true }).to_string())
        }
        "/connect/hooks-changed" => {
            // The runtime mutated ~/.even/connect/hooks.json (custom hooks);
            // nudge the frontend so catalog badges reload.
            let _ = app.emit("even-connect-changed", json!({}));
            Ok(json!({ "ok": true }).to_string())
        }
        // --- Even-control surface: see + control the whole app ---
        "/workspace" => {
            let stored = app
                .state::<BridgeState>()
                .workspace
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
                .unwrap_or_else(|| json!({ "ok": true, "workspace": null }).to_string());
            // Fold the live browser-tab inventory into the snapshot so
            // even_workspace shows tabs (with their `id` handles) too — the
            // frontend builds the rest of the snapshot but tabs live here.
            let mut v: Value = serde_json::from_str(&stored)
                .unwrap_or_else(|_| json!({ "ok": true, "workspace": null }));
            if let Some(ws) = v.get_mut("workspace").and_then(|w| w.as_object_mut()) {
                ws.insert("tabs".to_string(), json!(all_tabs(app)));
            }
            Ok(v.to_string())
        }
        "/terminal" => match field(body, "paneId") {
            // With a paneId: prefer the frontend's RENDERED screen (clean,
            // laid-out); fall back to the raw PTY stream. Without: list panes.
            Some(pid) => {
                let screen = {
                    let st = app.state::<BridgeState>();
                    let map = st.screens.lock().unwrap_or_else(|e| e.into_inner());
                    map.get(&pid).cloned()
                };
                let (output, rendered) = match screen {
                    Some(s) if !s.trim().is_empty() => (s, true),
                    _ => (crate::pane_output(app, &pid, 8000).unwrap_or_default(), false),
                };
                Ok(json!({ "ok": true, "paneId": pid, "output": output, "rendered": rendered })
                    .to_string())
            }
            None => Ok(json!({ "ok": true, "panes": crate::pane_ids(app) }).to_string()),
        },
        "/control" => {
            // Fire a control action at the frontend (open an app, focus a pane,
            // run text in a pane, launch an agent, …); it performs it and the
            // result is observable via /workspace.
            let v: Value = serde_json::from_str(body).map_err(|_| "bad json body")?;
            let action = v.get("action").and_then(|x| x.as_str()).ok_or("missing 'action'")?;
            let _ = app.emit(
                "even-control",
                json!({
                    "action": action,
                    "params": v.get("params").cloned().unwrap_or_else(|| json!({})),
                }),
            );
            Ok(json!({ "ok": true }).to_string())
        }
        // --- Even UI control: drive Even's OWN React UI (sidebar, dialogs, top
        //     bar) from a SELECTOR — the JS is built server-side in Rust from the
        //     selector/text parameters, NEVER taken from the agent. This is a
        //     CONSTRAINED capability: click/type/snapshot only, deliberately no
        //     arbitrary-eval route for the main window. Targets app.get_webview("main").
        //     The serde_json::to_string calls JSON-encode the selector/text into JS
        //     string literals, which prevents injection: the agent only supplies data,
        //     never code.
        //
        //     Drive Even's own privileged UI — sidebar sections, top bar buttons,
        //     dialog inputs — for flows like agent-driven Even Connect where the
        //     agent needs to click "Connect" and type the key into the secure field. ---
        "/ui/click" => {
            let selector = field(body, "selector").ok_or("missing 'selector'")?;
            let sel = serde_json::to_string(&selector).map_err(|e| e.to_string())?;
            let js = format!("(()=>{{const el=document.querySelector({sel});if(!el)return 'not found';el.scrollIntoView({{block:'center'}});el.click();return 'clicked'}})()");
            let v = eval_json(app, "main", &js)?;
            Ok(json!({ "ok": true, "result": v }).to_string())
        }
        "/ui/type" => {
            let selector = field(body, "selector").ok_or("missing 'selector'")?;
            let text = field(body, "text").ok_or("missing 'text'")?;
            let submit = field_bool(body, "submit").unwrap_or(false);
            let sel = serde_json::to_string(&selector).map_err(|e| e.to_string())?;
            let txt = serde_json::to_string(&text).map_err(|e| e.to_string())?;
            let sub = if submit { "true" } else { "false" };
            let js = format!(
                "(()=>{{const el=document.querySelector({sel});if(!el)return 'not found';el.focus();\
                 const proto=el instanceof HTMLTextAreaElement?HTMLTextAreaElement.prototype:HTMLInputElement.prototype;\
                 const d=Object.getOwnPropertyDescriptor(proto,'value');if(d&&d.set)d.set.call(el,{txt});else el.value={txt};\
                 el.dispatchEvent(new Event('input',{{bubbles:true}}));el.dispatchEvent(new Event('change',{{bubbles:true}}));\
                 if({sub}){{el.dispatchEvent(new KeyboardEvent('keydown',{{key:'Enter',keyCode:13,which:13,bubbles:true}}));\
                 const f=el.form;if(f){{f.requestSubmit?f.requestSubmit():f.submit();}}}}\
                 return el.value!==undefined?String(el.value):'typed'}})()"
            );
            let v = eval_json(app, "main", &js)?;
            Ok(json!({ "ok": true, "result": v }).to_string())
        }
        "/ui/snapshot" => {
            // Fixed JS that walks the main document for VISIBLE interactive
            // elements and returns a JSON array of { selector, text, tag, type,
            // ariaLabel }. The JS is a compile-time constant in Rust — no
            // agent-supplied input at all. Cap at 200 elements.
            let js = "(function(){const e=document.querySelectorAll('button,a,[role=button],input,textarea,select');const r=[];for(let i=0;i<e.length;i++){const n=e[i];if(!(n.offsetParent||n.getClientRects().length>0))continue;if(r.length>=200)break;let s='';if(n.hasAttribute('data-even-ui')){s='[data-even-ui=\"'+n.getAttribute('data-even-ui')+'\"]'}else if(n.id){s='#'+CSS.escape(n.id)}else{let t=n.tagName.toLowerCase();let c=1;let p=n.parentElement;if(p){for(let x=p.firstElementChild;x;x=x.nextElementSibling){if(x===n)break;if(x.tagName===n.tagName)c++}}s=t+':nth-of-type('+c+')'}r.push({selector:s,text:(n.textContent||'').trim().slice(0,100),tag:n.tagName.toLowerCase(),type:n.type||null,ariaLabel:n.getAttribute('aria-label')||null})}return r})()";
            let v = eval_json(app, "main", &js)?;
            Ok(json!({ "ok": true, "result": v }).to_string())
        }

        // --- approval gates (the PreToolUse hook talks to these) ---
        "/gate" => {
            let v: Value = serde_json::from_str(body).map_err(|_| "bad json body")?;
            let g = |k: &str| v.get(k).and_then(|x| x.as_str()).unwrap_or("");
            let gate_id = crate::gates::register(
                app,
                g("runId"),
                g("identity"),
                g("tool"),
                g("command"),
                g("description"),
                g("cwd"),
                g("kind"),
            );
            Ok(json!({
                "ok": true,
                "gateId": gate_id,
                // Backend-authoritative wait window so a human can approve from a
                // phone or the Telegram relay within minutes, not seconds.
                "timeoutMs": crate::gates::timeout_ms(),
            })
            .to_string())
        }
        // Put text on the user's clipboard. Agents have no pbcopy (shell may be
        // denied) and the webview clipboard API is unreliable, so this is the one
        // sanctioned path. Capped at 1 MB.
        "/clipboard/write" => {
            let v: Value = serde_json::from_str(body).map_err(|_| "bad json body")?;
            let text = v.get("text").and_then(|x| x.as_str()).ok_or("missing 'text'")?;
            crate::clipboard::write_text(text)?;
            Ok(json!({ "ok": true, "bytes": text.len() }).to_string())
        }
        // Package-authoring surface for agents (the Agent Creator uses these through
        // the MCP server): parse/validate a manifest, canonical JCS digest, and
        // assemble a ready-to-install unsigned-dev .even envelope.
        // Grant lookup for Even's MCP boundary: the even-connect runtime asks for
        // the calling install's persisted grants (EVEN_AGENT_RUN=chat:<install_id>)
        // and enforces dispatcher resource_targets per call. Fail-closed contract:
        // found:false means the runtime must refuse tool execution for that run.
        "/agent/grants" => {
            let v: Value = serde_json::from_str(body).map_err(|_| "bad json body")?;
            let install_id =
                v.get("install_id").and_then(|x| x.as_str()).ok_or("missing 'install_id'")?;
            let rec = crate::even_agents::installer::list_install_records()?
                .into_iter()
                .find(|r| {
                    r.install_id == install_id
                        && r.state == crate::even_agents::installer::InstallState::Active
                });
            match rec {
                Some(r) => {
                    let tainted: Vec<String> = crate::even_agents::installer::root()
                        .ok()
                        .map(|root| root.join("runs").join(&r.install_id).join("taint.json"))
                        .and_then(|p| std::fs::read_to_string(p).ok())
                        .and_then(|s| serde_json::from_str(&s).ok())
                        .unwrap_or_default();
                    // The boundary enforces the EFFECTIVE grants, so an invoked
                    // callee is bounded by its caller-intersected envelope rather
                    // than its raw record.
                    let effective = crate::even_agents::chat::effective_policy_for_install(&r.install_id)
                        .unwrap_or_else(|| crate::even_agents::policy::persisted_policy(&r));
                    Ok(json!({
                        "ok": true,
                        "found": true,
                        "package_id": r.package_id,
                        "version": r.version,
                        "auto_mode": effective.auto_mode,
                        "grants": effective.grants,
                        "tainted_refs": tainted,
                    })
                    .to_string())
                }
                None => Ok(json!({ "ok": true, "found": false }).to_string()),
            }
        }
        // Flight recorder: one tool call, posted by the PreToolUse gate hook
        // (the only place that sees every call with its run id). Best-effort and
        // always 200 so a recording problem can never block an agent's tool.
        "/recording/tool" => {
            let v: Value = serde_json::from_str(body).map_err(|_| "bad json body")?;
            let run_id = v.get("runId").and_then(|x| x.as_str()).unwrap_or("");
            let name = v.get("name").and_then(|x| x.as_str()).unwrap_or("");
            if !run_id.is_empty() && !name.is_empty() {
                crate::recorder::record_tool(
                    run_id,
                    name,
                    v.get("summary").and_then(|x| x.as_str()).unwrap_or(""),
                    v.get("risky").and_then(|x| x.as_bool()).unwrap_or(false),
                );
                // A browser tool means this run is now driving that tab, so its
                // navigations (redirects, clicks) get attributed to this run.
                // No tabId means the tool acted on the active tab.
                if name.starts_with("even:browser_") {
                    // ensure_tab_label (not resolve_): a dormant tab is hydrated
                    // first, so claiming ownership works even for a discarded tab.
                    let label: Option<String> = match v.get("tabId").and_then(|x| x.as_str()) {
                        Some(id) if !id.is_empty() => ensure_tab_label(app, id).ok(),
                        _ => active_label(app).ok(),
                    };
                    if let Some(l) = label {
                        crate::recorder::claim_tab(&l, run_id);
                    }
                }
            }
            Ok(json!({ "ok": true }).to_string())
        }
        // Persistent taint marks: the runtime's in-memory session taint dies
        // with the MCP server process, but the host agent's context (with the
        // ingested untrusted content) survives reconnects, so the mark must
        // too. Stored per install in runs/<id>/taint.json and served back via
        // /agent/grants as tainted_refs.
        "/agent/taint" => {
            let v: Value = serde_json::from_str(body).map_err(|_| "bad json body")?;
            let install_id =
                v.get("install_id").and_then(|x| x.as_str()).ok_or("missing 'install_id'")?;
            let r = v.get("ref").and_then(|x| x.as_str()).ok_or("missing 'ref'")?;
            let dir = crate::even_agents::installer::root()?.join("runs").join(install_id);
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            let p = dir.join("taint.json");
            let mut refs: Vec<String> = std::fs::read_to_string(&p)
                .ok()
                .and_then(|s| serde_json::from_str(&s).ok())
                .unwrap_or_default();
            if !refs.iter().any(|x| x == r) {
                refs.push(r.to_string());
                std::fs::write(&p, serde_json::to_string(&refs).map_err(|e| e.to_string())?)
                    .map_err(|e| e.to_string())?;
            }
            Ok(json!({ "ok": true, "refs": refs }).to_string())
        }
        // Audit sink for boundary scope decisions (denies and taint blocks).
        // Best-effort: the runtime posts fire-and-forget; a missing record still
        // lands an entry keyed by the install id alone.
        "/agent/scope-audit" => {
            let v: Value = serde_json::from_str(body).map_err(|_| "bad json body")?;
            let install_id =
                v.get("install_id").and_then(|x| x.as_str()).ok_or("missing 'install_id'")?;
            let target = v.get("target").and_then(|x| x.as_str()).ok_or("missing 'target'")?;
            let allowed = v.get("allowed").and_then(|x| x.as_bool()).unwrap_or(false);
            let reason = v.get("reason").and_then(|x| x.as_str()).map(str::to_string);
            let rec = crate::even_agents::installer::list_install_records()
                .ok()
                .and_then(|rs| rs.into_iter().find(|r| r.install_id == install_id));
            let (pkg, ver, digest) = match &rec {
                Some(r) => (r.package_id.clone(), r.version.clone(), r.payload_digest.clone()),
                None => (String::new(), String::new(), String::new()),
            };
            let now_ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_millis() as i64)
                .unwrap_or(0);
            crate::even_agents::audit::note_scope_decision(
                install_id, &pkg, &ver, &digest, target, allowed, reason, now_ms,
            );
            Ok(json!({ "ok": true }).to_string())
        }
        "/agent/parse-manifest" => {
            let v: Value = serde_json::from_str(body).map_err(|_| "bad json body")?;
            let json = v.get("json").and_then(|x| x.as_str()).ok_or("missing 'json'")?;
            let m = crate::even_agents::manifest::even_agent_parse_manifest(json.to_string())?;
            Ok(json!({ "ok": true, "manifest": m }).to_string())
        }
        "/agent/canonical-digest" => {
            let v: Value = serde_json::from_str(body).map_err(|_| "bad json body")?;
            let json = v.get("json").and_then(|x| x.as_str()).ok_or("missing 'json'")?;
            let d = crate::even_agents::canonical::canonical_digest(json)?;
            Ok(json!({ "ok": true, "digest": d }).to_string())
        }
        "/agent/package" => {
            let v: Value = serde_json::from_str(body).map_err(|_| "bad json body")?;
            let manifest = v
                .get("manifestJson")
                .and_then(|x| x.as_str())
                .ok_or("missing 'manifestJson'")?;
            let comps: Vec<(String, Vec<u8>)> = v
                .get("components")
                .and_then(|x| x.as_array())
                .ok_or("missing 'components'")?
                .iter()
                .map(|c| {
                    let id = c
                        .get("componentId")
                        .or_else(|| c.get("component_id"))
                        .and_then(|x| x.as_str())
                        .ok_or("component missing componentId")?;
                    let content = c
                        .get("content")
                        .and_then(|x| x.as_str())
                        .ok_or("component missing content")?;
                    Ok((id.to_string(), content.as_bytes().to_vec()))
                })
                .collect::<Result<_, &str>>()?;
            let now = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_secs() as i64)
                .unwrap_or(0);
            let envelope =
                crate::even_agents::installer::assemble_unsigned_envelope(manifest, &comps, now)?;
            let out_path = v.get("outPath").and_then(|x| x.as_str()).unwrap_or("");
            let mut resp = json!({ "ok": true, "bytes": envelope.len() });
            if out_path.trim().is_empty() {
                resp["envelope"] = json!(envelope);
            } else {
                // Confined to $HOME, no `..` — agents reach this route.
                let pb = crate::even_agents::installer::safe_package_out_path(out_path)?;
                if let Some(parent) = pb.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                std::fs::write(&pb, &envelope).map_err(|e| format!("write {}: {e}", pb.display()))?;
                resp["path"] = json!(pb.to_string_lossy());
            }
            Ok(resp.to_string())
        }
        // The gate hook asks which tools a packaged-agent install may use, so it can
        // allow granted MCP calls, escalate ungranted ones, and skip prompts entirely
        // in auto mode. Grants only — never secrets. The EFFECTIVE policy is used,
        // so an invoked callee gets its caller-intersected auto_mode and mcp_tools,
        // not its raw record's (which would leak a bypass the chain stripped).
        "/agent-grants" => {
            let v: Value = serde_json::from_str(body).map_err(|_| "bad json body")?;
            let install = v.get("install").and_then(|x| x.as_str()).unwrap_or("");
            let rec = crate::even_agents::installer::list_install_records()
                .ok()
                .and_then(|rs| rs.into_iter().find(|r| r.install_id == install));
            Ok(match rec {
                Some(r) => {
                    let effective = crate::even_agents::chat::effective_policy_for_install(install)
                        .unwrap_or_else(|| crate::even_agents::policy::persisted_policy(&r));
                    let tools: Vec<Value> = effective
                        .grants
                        .as_ref()
                        .map(|g| {
                            g.mcp_tools
                                .iter()
                                .map(|t| json!({ "server": t.server, "method": t.method }))
                                .collect()
                        })
                        .unwrap_or_default();
                    json!({
                        "ok": true, "found": true, "autoMode": effective.auto_mode,
                        // Legacy records (no grant snapshot) get pager-style treatment
                        // in the hook: allow non-risky non-MCP, ask for MCP.
                        "hasGrants": effective.grants.is_some(), "mcpTools": tools,
                    })
                }
                None => json!({ "ok": true, "found": false }),
            }
            .to_string())
        }
        "/agent-tabs/list" => {
            let tabs = crate::even_agents::chat::read_agent_tabs();
            Ok(json!({ "ok": true, "tabs": tabs }).to_string())
        }
        "/agent-tabs/open" => {
            let v: Value = serde_json::from_str(body).map_err(|_| "bad json body")?;
            let install = v.get("install").and_then(|x| x.as_str()).ok_or("missing 'install'")?;
            let _ = app.emit("even-agent-open", json!({ "installId": install }));
            Ok(json!({ "ok": true }).to_string())
        }
        "/agent-tabs/close" => {
            let v: Value = serde_json::from_str(body).map_err(|_| "bad json body")?;
            let install = v.get("install").and_then(|x| x.as_str()).ok_or("missing 'install'")?;
            let _ = app.emit("even-agent-close", json!({ "installId": install }));
            Ok(json!({ "ok": true }).to_string())
        }
        "/gate-poll" => {
            let v: Value = serde_json::from_str(body).map_err(|_| "bad json body")?;
            let id = v.get("id").and_then(|x| x.as_str()).ok_or("missing 'id'")?;
            let p = crate::gates::poll(app, id);
            let mut out = json!({
                "ok": true, "decided": p.decided, "approved": p.approved, "reason": p.reason,
                "expired": p.expired, "decidedAt": p.decided_at,
                "status": crate::gates::poll_status(&p),
            });
            // Approve-with-edit (phone): the hook rewrites the tool input to
            // this command via PreToolUse updatedInput.
            if let Some(edited) = p.edited_command {
                out["editedCommand"] = json!(edited);
            }
            Ok(out.to_string())
        }
        // Hook calls this on timeout so the gate transitions to "expired" and the
        // relay can edit its card to "auto-denied".
        "/gate-expire" => {
            let v: Value = serde_json::from_str(body).map_err(|_| "bad json body")?;
            let id = v.get("id").and_then(|x| x.as_str()).ok_or("missing 'id'")?;
            Ok(json!({ "ok": crate::gates::expire(app, id) }).to_string())
        }
        // Authoritative fleet snapshot (status + last_activity), straight from
        // AgentRunState — what a remote supervisor polls for live/idle/stuck,
        // always current rather than the frontend-cached /workspace snapshot.
        "/agents" => {
            Ok(json!({ "ok": true, "agents": crate::agent_run::snapshot(app) }).to_string())
        }
        // Agent-to-agent delegation (@even-<agent> mentions): run an installed
        // specialist one-shot and return its final text. BLOCKS until the run
        // ends (the bridge is thread-per-request, so nested bridge calls from
        // the delegate keep working). The caller's authenticated run identity
        // (Caller::Agent) drives the self/depth guards; a stale credential is
        // refused rather than treated as anonymous.
        "/agent-run" => {
            let host = match caller {
                Caller::Agent(id) => Some(id.as_str()),
                Caller::Untagged | Caller::Legacy => None,
                Caller::Stale => return Err(
                    "stale agent credential; relaunch the agent and retry".into(),
                ),
            };
            let v: Value = serde_json::from_str(body).map_err(|_| "bad json body")?;
            let target = v.get("agent").and_then(|x| x.as_str()).ok_or("missing 'agent'")?;
            let task = v.get("task").and_then(|x| x.as_str()).ok_or("missing 'task'")?;
            let timeout = v.get("timeout_secs").and_then(|x| x.as_u64());
            crate::even_agents::chat::run_delegated(app, host, target, task, timeout)
                .map(|out| out.to_string())
        }
        // even_agent_invoke: run an installed Even Agent under its own grants
        // INTERSECTED with the caller's, and return a STRUCTURED result (success
        // or a machine-readable error_code) — never scraped pane text. The
        // caller's authenticated run identity is what the intersection is against;
        // a stale credential is refused structurally, not degraded to the user.
        "/agent/invoke" => {
            let host = match caller {
                Caller::Agent(id) => Some(id.as_str()),
                Caller::Untagged | Caller::Legacy => None,
                Caller::Stale => {
                    return Ok(json!({
                        "ok": false,
                        "error_code": "caller_unauthenticated",
                        "error": "stale agent credential; relaunch the agent and retry",
                    })
                    .to_string())
                }
            };
            let v: Value = serde_json::from_str(body).map_err(|_| "bad json body")?;
            let install_id = v
                .get("install_id")
                .or_else(|| v.get("installId"))
                .and_then(|x| x.as_str())
                .ok_or("missing 'install_id'")?;
            let prompt = v.get("prompt").and_then(|x| x.as_str()).ok_or("missing 'prompt'")?;
            let timeout = v.get("timeout").and_then(|x| x.as_u64());
            Ok(crate::even_agents::chat::invoke_agent(app, host, install_id, prompt, timeout).to_string())
        }
        // The installed Even Agents a caller can invoke (id, slug, name,
        // description) — the discovery path for even_agent_invoke, so a meta agent
        // never has to scrape the board or a pane to find a specialist.
        "/agent/catalog" => {
            Ok(json!({ "ok": true, "agents": crate::even_agents::chat::mention_catalog() }).to_string())
        }
        // Enumerate pending gates + decide one from a non-UI client (the
        // Telegram relay, or a remote CLI) — the round-trip half of remote approval.
        "/gate-list" => {
            Ok(json!({ "ok": true, "gates": crate::gates::list_pending(app) }).to_string())
        }
        "/gate-decide" => {
            let v: Value = serde_json::from_str(body).map_err(|_| "bad json body")?;
            let id = v.get("id").and_then(|x| x.as_str()).ok_or("missing 'id'")?;
            let approved = v.get("approved").and_then(|x| x.as_bool()).unwrap_or(false);
            let reason = v
                .get("reason")
                .and_then(|x| x.as_str())
                .unwrap_or("")
                .to_string();
            // Capture before deciding: the gate is gone from the pending view
            // once it resolves.
            let brief = crate::gates::gate_brief(app, id);
            let ok = crate::gates::decide(app, id, approved, &reason);
            // Every FIRST-PARTY surface decides in process: the Agents panel via
            // the `gate_decide` command, the phone via the pager's paired
            // channel, Telegram via its own handler. This route exists for the
            // standalone even-relay, and it authenticates with nothing but the
            // shared bridge token, which any local process running as the user
            // can read out of ~/.even/bridge.json. So a gated agent can clear
            // its own gate here. That cannot be closed with another secret on
            // the same disk; until the bridge token is scoped per run, the least
            // we owe the user is a tamper-evident record that the decision came
            // in over HTTP rather than from a human at a surface.
            if ok {
                if let Some((run_id, tool, created_at)) = brief {
                    crate::even_agents::audit::note_remote_approval(
                        id,
                        &run_id,
                        &tool,
                        "bridge /gate-decide (caller not identified)",
                        approved,
                        created_at,
                        crate::gates::now_ms(),
                    );
                }
            }
            Ok(json!({ "ok": ok }).to_string())
        }
        "/audit/log" => {
            // The tamper-evident audit ledger: last N entries (default 100, cap 500),
            // newest first, plus a server-side re-verification of the whole hash chain.
            // Entries carry subjects only (refs/ids), never secret values.
            let limit = serde_json::from_str::<Value>(body)
                .ok()
                .and_then(|v| v.get("limit").and_then(|x| x.as_u64()))
                .unwrap_or(100)
                .clamp(1, 500) as usize;
            let ledger =
                crate::even_agents::audit::ledger().ok_or("audit ledger unavailable")?;
            let report = ledger.verify_chain();
            let mut entries = ledger.tail(limit);
            entries.reverse();
            let rows: Vec<Value> = entries
                .iter()
                .map(|e| {
                    let (action, subject, outcome) =
                        crate::even_agents::audit::entry_summary(e);
                    json!({
                        "ts": e.ts_unix_ms,
                        "action": action,
                        "subject": subject,
                        "outcome": outcome,
                        "hash": e.entry_hash,
                        "prev_hash": e.prev_hash,
                    })
                })
                .collect();
            Ok(json!({
                "ok": true,
                "chainValid": report.ok,
                "count": report.count,
                "entries": rows,
            })
            .to_string())
        }
        // --- agents / skills / MCP authoring: let an agent see the catalog and
        //     create/edit/connect skills + MCP servers across the coding agents,
        //     calling the same `agents` module the UI panel does. Each mutation
        //     emits `even-agents-changed` so the panel refreshes live. ---
        "/agents/list" => {
            let agents = serde_json::to_value(crate::agents::agents_detect())
                .unwrap_or_else(|_| json!([]));
            Ok(json!({ "ok": true, "agents": agents }).to_string())
        }
        "/skills/list" => {
            let skills = serde_json::to_value(crate::agents::skills_list())
                .unwrap_or_else(|_| json!([]));
            Ok(json!({ "ok": true, "skills": skills }).to_string())
        }
        "/skills/read" => {
            let name = field(body, "name").ok_or("missing 'name'")?;
            let content = crate::agents::skill_read(&name)?;
            Ok(json!({ "ok": true, "content": content }).to_string())
        }
        "/skills/create" => {
            let name = field(body, "name").ok_or("missing 'name'")?;
            let agents = agents_or_present(body);
            let doc = crate::agents::skill_create(name.clone(), agents)?;
            // Optional initial content; when omitted the created skill keeps its
            // template so the agent (or user) can fill it in.
            if let Some(content) = field(body, "content") {
                if !content.is_empty() {
                    crate::agents::write_text_file(doc.clone(), content)?;
                }
            }
            let _ = app.emit("even-agents-changed", json!({}));
            Ok(json!({ "ok": true, "name": name, "doc": doc }).to_string())
        }
        "/skills/edit" => {
            let name = field(body, "name").ok_or("missing 'name'")?;
            let content = field(body, "content").ok_or("missing 'content'")?;
            let doc = crate::agents::skill_write(&name, &content)?;
            let _ = app.emit("even-agents-changed", json!({}));
            Ok(json!({ "ok": true, "doc": doc }).to_string())
        }
        "/skills/connect" => {
            let name = field(body, "name").ok_or("missing 'name'")?;
            let agent = field(body, "agent").ok_or("missing 'agent'")?;
            crate::agents::skill_connect(name, agent)?;
            let _ = app.emit("even-agents-changed", json!({}));
            Ok(json!({ "ok": true }).to_string())
        }
        "/skills/disconnect" => {
            let name = field(body, "name").ok_or("missing 'name'")?;
            let agent = field(body, "agent").ok_or("missing 'agent'")?;
            crate::agents::skill_disconnect(name, agent)?;
            let _ = app.emit("even-agents-changed", json!({}));
            Ok(json!({ "ok": true }).to_string())
        }
        "/skills/remove" => {
            let name = field(body, "name").ok_or("missing 'name'")?;
            crate::agents::skill_remove(name)?;
            let _ = app.emit("even-agents-changed", json!({}));
            Ok(json!({ "ok": true }).to_string())
        }
        "/mcp/list" => {
            // Agent-facing: `even_mcp_list` reaches this route, so the stdio env
            // VALUES are masked here. The Tauri command keeps full fidelity for
            // the local UI, which is the trusted surface.
            let mcps = serde_json::to_value(crate::agents::mcp_list_redacted())
                .unwrap_or_else(|_| json!([]));
            Ok(json!({ "ok": true, "mcps": mcps }).to_string())
        }
        "/mcp/add" => {
            let name = field(body, "name").ok_or("missing 'name'")?;
            let command = field(body, "command").ok_or("missing 'command'")?;
            let args = field_arr(body, "args");
            let env = field_map(body, "env");
            let agents = agents_or_present(body);
            crate::agents::mcp_add_blocking(name, command, args, env, agents)?;
            let _ = app.emit("even-agents-changed", json!({}));
            Ok(json!({ "ok": true }).to_string())
        }
        // A hosted server: `url` instead of `command`. Header values marked in
        // `secret_headers` are moved to the OS keychain, never the registry.
        "/mcp/add-http" => {
            let name = field(body, "name").ok_or("missing 'name'")?;
            let url = field(body, "url").ok_or("missing 'url'")?;
            let headers = field_map(body, "headers");
            let secret_headers = field_arr(body, "secret_headers");
            let agents = agents_or_present(body);
            crate::agents::mcp_add_http_blocking(name, url, headers, secret_headers, agents)?;
            let _ = app.emit("even-agents-changed", json!({}));
            Ok(json!({ "ok": true }).to_string())
        }
        "/mcp/connect" => {
            let name = field(body, "name").ok_or("missing 'name'")?;
            let agent = field(body, "agent").ok_or("missing 'agent'")?;
            crate::agents::mcp_connect_blocking(name, agent)?;
            let _ = app.emit("even-agents-changed", json!({}));
            Ok(json!({ "ok": true }).to_string())
        }
        "/mcp/disconnect" => {
            let name = field(body, "name").ok_or("missing 'name'")?;
            let agent = field(body, "agent").ok_or("missing 'agent'")?;
            crate::agents::mcp_disconnect_blocking(name, agent)?;
            let _ = app.emit("even-agents-changed", json!({}));
            Ok(json!({ "ok": true }).to_string())
        }
        "/mcp/remove" => {
            let name = field(body, "name").ok_or("missing 'name'")?;
            crate::agents::mcp_remove_blocking(name)?;
            let _ = app.emit("even-agents-changed", json!({}));
            Ok(json!({ "ok": true }).to_string())
        }
        // --- to-do list: the per-folder task list. Defaults to the folder the
        //     user has selected in the app, so an agent reads/writes the SAME list
        //     the user sees. The core ops emit `even-todos-changed` to refresh it. ---
        "/todos/list" => {
            let folder = todo_folder(app, body);
            let todos = serde_json::to_value(crate::todos::list(&folder))
                .unwrap_or_else(|_| json!([]));
            Ok(json!({ "ok": true, "folder": folder, "todos": todos }).to_string())
        }
        "/todos/add" => {
            let folder = todo_folder(app, body);
            let title = field(body, "title").ok_or("missing 'title'")?;
            let notes = field(body, "notes").unwrap_or_default();
            let status = field(body, "status").unwrap_or_default();
            let todos = crate::todos::add(app, &folder, &title, &notes, &status)?;
            let todos = serde_json::to_value(todos).unwrap_or_else(|_| json!([]));
            Ok(json!({ "ok": true, "folder": folder, "todos": todos }).to_string())
        }
        "/todos/update" => {
            let folder = todo_folder(app, body);
            let id = field(body, "id").ok_or("missing 'id'")?;
            let todos = crate::todos::update(
                app,
                &folder,
                &id,
                field(body, "title"),
                field(body, "notes"),
                field_bool(body, "done"),
                field(body, "status"),
            )?;
            let todos = serde_json::to_value(todos).unwrap_or_else(|_| json!([]));
            Ok(json!({ "ok": true, "folder": folder, "todos": todos }).to_string())
        }
        "/todos/remove" => {
            let folder = todo_folder(app, body);
            let id = field(body, "id").ok_or("missing 'id'")?;
            let todos = crate::todos::remove(app, &folder, &id)?;
            let todos = serde_json::to_value(todos).unwrap_or_else(|_| json!([]));
            Ok(json!({ "ok": true, "folder": folder, "todos": todos }).to_string())
        }
        // --- integrations: let an agent see + manage the integration catalog
        //     (enable/disable, switch the gh account) to help the user. ---
        "/integrations/list" => {
            let v = serde_json::to_value(crate::integrations::integrations_list())
                .unwrap_or_else(|_| json!([]));
            Ok(json!({ "ok": true, "integrations": v }).to_string())
        }
        "/integrations/enable" => {
            let id = field(body, "id").ok_or("missing 'id'")?;
            let agents = field_arr(body, "agents");
            let auth = field_map(body, "auth");
            crate::integrations::integration_enable(app.clone(), id, agents, auth)?;
            Ok(json!({ "ok": true }).to_string())
        }
        "/integrations/disable" => {
            let id = field(body, "id").ok_or("missing 'id'")?;
            crate::integrations::integration_disable(app.clone(), id)?;
            Ok(json!({ "ok": true }).to_string())
        }
        "/integrations/github-accounts" => {
            let v = serde_json::to_value(crate::integrations::github::github_accounts_blocking())
                .unwrap_or_else(|_| json!({}));
            Ok(json!({ "ok": true, "github": v }).to_string())
        }
        "/integrations/github-switch" => {
            let login = field(body, "login").ok_or("missing 'login'")?;
            crate::integrations::github::github_switch_blocking(login)?;
            Ok(json!({ "ok": true }).to_string())
        }
        // --- docker: let agents control containers + launch one-click services
        //     and stacks. bollard ops are async → block_on (this runs on the
        //     bridge's own thread, never the tokio runtime, so it can't deadlock). ---
        "/docker/status" => {
            let v = serde_json::to_value(tauri::async_runtime::block_on(
                crate::integrations::docker::docker_status(),
            ))
            .unwrap_or_else(|_| json!({}));
            Ok(json!({ "ok": true, "status": v }).to_string())
        }
        "/docker/ps" => {
            let all = field_bool(body, "all").unwrap_or(true);
            let list = tauri::async_runtime::block_on(crate::integrations::docker::docker_ps(all))?;
            Ok(json!({ "ok": true, "containers": list }).to_string())
        }
        "/docker/start" => {
            let id = field(body, "id").ok_or("missing 'id'")?;
            tauri::async_runtime::block_on(crate::integrations::docker::docker_start(id))?;
            Ok(json!({ "ok": true }).to_string())
        }
        "/docker/stop" => {
            let id = field(body, "id").ok_or("missing 'id'")?;
            tauri::async_runtime::block_on(crate::integrations::docker::docker_stop(id))?;
            Ok(json!({ "ok": true }).to_string())
        }
        "/docker/restart" => {
            let id = field(body, "id").ok_or("missing 'id'")?;
            tauri::async_runtime::block_on(crate::integrations::docker::docker_restart(id))?;
            Ok(json!({ "ok": true }).to_string())
        }
        "/docker/remove" => {
            let id = field(body, "id").ok_or("missing 'id'")?;
            let volumes = field_bool(body, "volumes").unwrap_or(false);
            let images = field_bool(body, "images").unwrap_or(false);
            tauri::async_runtime::block_on(crate::integrations::docker::docker_remove(id, volumes, images))?;
            Ok(json!({ "ok": true }).to_string())
        }
        "/docker/images" => {
            let list = tauri::async_runtime::block_on(crate::integrations::docker::docker_images())?;
            Ok(json!({ "ok": true, "images": list }).to_string())
        }
        "/docker/run" => {
            let spec_val = serde_json::from_str::<Value>(body)
                .ok()
                .and_then(|b| b.get("spec").cloned())
                .ok_or("missing 'spec'")?;
            let spec = serde_json::from_value(spec_val).map_err(|e: serde_json::Error| e.to_string())?;
            let id = crate::integrations::docker::run_spec(spec)?;
            Ok(json!({ "ok": true, "id": id }).to_string())
        }
        "/docker/pull" => {
            let image = field(body, "image").ok_or("missing 'image'")?;
            let out = crate::integrations::docker::pull_image(&image)?;
            Ok(json!({ "ok": true, "output": out }).to_string())
        }
        "/docker/templates" => {
            let v = serde_json::to_value(crate::integrations::docker::docker_templates())
                .unwrap_or_else(|_| json!([]));
            Ok(json!({ "ok": true, "templates": v }).to_string())
        }
        "/docker/add-template" => {
            let template = serde_json::from_str::<Value>(body)
                .ok()
                .and_then(|b| b.get("template").cloned())
                .ok_or("missing 'template'")?;
            crate::integrations::docker::add_template_impl(template)?;
            Ok(json!({ "ok": true }).to_string())
        }
        "/docker/launch" => {
            let id = field(body, "id").ok_or("missing 'id'")?;
            let name = field(body, "name");
            let cid = crate::integrations::docker::launch_template_impl(&id, name)?;
            Ok(json!({ "ok": true, "id": cid }).to_string())
        }
        "/docker/compose-up" => {
            let path = field(body, "path").ok_or("missing 'path'")?;
            let out = crate::integrations::docker::compose(&path, true)?;
            Ok(json!({ "ok": true, "output": out }).to_string())
        }
        "/docker/compose-down" => {
            let path = field(body, "path").ok_or("missing 'path'")?;
            let out = crate::integrations::docker::compose(&path, false)?;
            Ok(json!({ "ok": true, "output": out }).to_string())
        }
        "/docker/exec" => {
            let id = field(body, "id").ok_or("missing 'id'")?;
            let cmd = field(body, "cmd").ok_or("missing 'cmd'")?;
            let workdir = field(body, "workdir");
            let user = field(body, "user");
            let out = crate::integrations::docker::exec_impl(&id, &cmd, workdir.as_deref(), user.as_deref())?;
            Ok(json!({ "ok": true, "result": out }).to_string())
        }
        "/docker/logs" => {
            let id = field(body, "id").ok_or("missing 'id'")?;
            let tail = field(body, "tail").and_then(|s| s.parse::<u32>().ok()).unwrap_or(200);
            let logs = crate::integrations::docker::logs_impl(&id, tail)?;
            Ok(json!({ "ok": true, "logs": logs }).to_string())
        }
        "/docker/cp" => {
            let id = field(body, "id").ok_or("missing 'id'")?;
            let src = field(body, "src").ok_or("missing 'src'")?;
            let dest = field(body, "dest").ok_or("missing 'dest'")?;
            let to_container = field_bool(body, "to_container").unwrap_or(true);
            let out = crate::integrations::docker::cp_impl(&id, &src, &dest, to_container)?;
            Ok(json!({ "ok": true, "output": out }).to_string())
        }
        "/docker/inspect" => {
            let id = field(body, "id").ok_or("missing 'id'")?;
            let v = tauri::async_runtime::block_on(crate::integrations::docker::docker_inspect(id))?;
            Ok(json!({ "ok": true, "inspect": v }).to_string())
        }
        "/docker/volumes" => {
            let list = tauri::async_runtime::block_on(crate::integrations::docker::docker_volumes())?;
            Ok(json!({ "ok": true, "volumes": list }).to_string())
        }
        "/docker/volume-remove" => {
            let name = field(body, "name").ok_or("missing 'name'")?;
            tauri::async_runtime::block_on(crate::integrations::docker::docker_volume_remove(name))?;
            Ok(json!({ "ok": true }).to_string())
        }
        "/docker/image-remove" => {
            let id = field(body, "id").ok_or("missing 'id'")?;
            tauri::async_runtime::block_on(crate::integrations::docker::docker_image_remove(id))?;
            Ok(json!({ "ok": true }).to_string())
        }
        "/docker/recreate" => {
            let id = field(body, "id").ok_or("missing 'id'")?;
            let env = field_arr(body, "env");
            let cid = tauri::async_runtime::block_on(crate::integrations::docker::docker_recreate(id, env))?;
            Ok(json!({ "ok": true, "id": cid }).to_string())
        }

        // ---- Even Stacks HTTPS proxy (managed Caddy + local CA) ----
        "/stacks/https/status" => {
            let v = tauri::async_runtime::block_on(crate::integrations::stacks_proxy::stacks_https_status())?;
            Ok(json!({ "ok": true, "status": v }).to_string())
        }
        "/stacks/https/enable" => {
            let v = tauri::async_runtime::block_on(crate::integrations::stacks_proxy::stacks_https_enable(app.clone()))?;
            Ok(json!({ "ok": true, "status": v }).to_string())
        }
        "/stacks/https/disable" => {
            let v = tauri::async_runtime::block_on(crate::integrations::stacks_proxy::stacks_https_disable(app.clone()))?;
            Ok(json!({ "ok": true, "status": v }).to_string())
        }
        "/stacks/https/sync" => {
            let v = tauri::async_runtime::block_on(crate::integrations::stacks_proxy::stacks_https_sync(app.clone()))?;
            Ok(json!({ "ok": true, "status": v }).to_string())
        }
        "/stacks/https/trust" => {
            let v = tauri::async_runtime::block_on(crate::integrations::stacks_proxy::stacks_https_trust(app.clone()))?;
            Ok(json!({ "ok": true, "status": v }).to_string())
        }

        // ---- Even LLMs (local models via a managed llama.cpp server) ----
        "/llms/status" => {
            let v = serde_json::to_value(tauri::async_runtime::block_on(
                crate::integrations::llms::llms_status(),
            ))
            .unwrap_or_else(|_| json!({}));
            Ok(json!({ "ok": true, "status": v }).to_string())
        }
        "/llms/hardware" => {
            let v = serde_json::to_value(tauri::async_runtime::block_on(
                crate::integrations::llms::llms_hardware(),
            ))
            .unwrap_or_else(|_| json!({}));
            Ok(json!({ "ok": true, "hardware": v }).to_string())
        }
        "/llms/catalog" => {
            let v = serde_json::to_value(tauri::async_runtime::block_on(
                crate::integrations::llms::llms_catalog(),
            ))
            .unwrap_or_else(|_| json!([]));
            Ok(json!({ "ok": true, "catalog": v }).to_string())
        }
        "/llms/recommended" => {
            let v = serde_json::to_value(tauri::async_runtime::block_on(
                crate::integrations::llms::llms_recommended(),
            ))
            .unwrap_or_else(|_| json!([]));
            Ok(json!({ "ok": true, "models": v }).to_string())
        }
        "/llms/models" => {
            let v = tauri::async_runtime::block_on(crate::integrations::llms::llms_models());
            Ok(json!({ "ok": true, "models": v }).to_string())
        }
        "/llms/engine-ensure" => {
            tauri::async_runtime::block_on(crate::integrations::llms::llms_engine_ensure(app.clone()))?;
            Ok(json!({ "ok": true }).to_string())
        }
        "/llms/download" => {
            let id = field(body, "id").ok_or("missing 'id'")?;
            tauri::async_runtime::block_on(crate::integrations::llms::llms_download(app.clone(), id))?;
            Ok(json!({ "ok": true }).to_string())
        }
        "/llms/remove" => {
            let id = field(body, "id").ok_or("missing 'id'")?;
            tauri::async_runtime::block_on(crate::integrations::llms::llms_remove(id))?;
            Ok(json!({ "ok": true }).to_string())
        }
        "/llms/run" => {
            let id = field(body, "id").ok_or("missing 'id'")?;
            let info = tauri::async_runtime::block_on(crate::integrations::llms::llms_run(
                app.clone(),
                id,
                None,
            ))?;
            Ok(json!({ "ok": true, "server": info }).to_string())
        }
        "/llms/stop" => {
            let id = field(body, "id").ok_or("missing 'id'")?;
            tauri::async_runtime::block_on(crate::integrations::llms::llms_stop(app.clone(), id))?;
            Ok(json!({ "ok": true }).to_string())
        }
        "/llms/endpoint" => {
            let id = field(body, "id").ok_or("missing 'id'")?;
            let v = tauri::async_runtime::block_on(crate::integrations::llms::llms_endpoint(id))?;
            Ok(json!({ "ok": true, "endpoint": v }).to_string())
        }
        "/llms/chat" => {
            let b: Value = serde_json::from_str(body).map_err(|e: serde_json::Error| e.to_string())?;
            let id = b
                .get("id")
                .and_then(|v| v.as_str())
                .ok_or("missing 'id'")?
                .to_string();
            let messages = b.get("messages").cloned().ok_or("missing 'messages'")?;
            let tools = b.get("tools").cloned();
            let temperature = b.get("temperature").and_then(|v| v.as_f64());
            let max_tokens = b.get("max_tokens").and_then(|v| v.as_u64());
            let msg = tauri::async_runtime::block_on(crate::integrations::llms::llms_chat(
                id,
                messages,
                tools,
                temperature,
                max_tokens,
                None,
                None,
            ))?;
            Ok(json!({ "ok": true, "message": msg }).to_string())
        }
        "/llms/search" => {
            let query = field(body, "query").ok_or("missing 'query'")?;
            let v = tauri::async_runtime::block_on(crate::integrations::llms::llms_search(query))?;
            Ok(json!({ "ok": true, "models": v }).to_string())
        }
        "/llms/repo-files" => {
            let repo = field(body, "repo").ok_or("missing 'repo'")?;
            let v = tauri::async_runtime::block_on(crate::integrations::llms::llms_repo_files(repo))?;
            Ok(json!({ "ok": true, "files": v }).to_string())
        }
        "/llms/download-file" => {
            let repo = field(body, "repo").ok_or("missing 'repo'")?;
            let file = field(body, "file").ok_or("missing 'file'")?;
            let id = tauri::async_runtime::block_on(crate::integrations::llms::llms_download_file(
                app.clone(),
                repo,
                file,
            ))?;
            Ok(json!({ "ok": true, "id": id }).to_string())
        }

        // ---- Even Computer (local VMs via QEMU) ----
        "/computers/status" => {
            let v = serde_json::to_value(crate::integrations::computers::status_impl()).unwrap_or_else(|_| json!({}));
            Ok(json!({ "ok": true, "status": v }).to_string())
        }
        "/computers/templates" => {
            Ok(json!({ "ok": true, "templates": crate::integrations::computers::templates() }).to_string())
        }
        "/computers/list" => {
            Ok(json!({ "ok": true, "computers": crate::integrations::computers::list_impl() }).to_string())
        }
        "/computers/get" => {
            let id = field(body, "id").ok_or("missing 'id'")?;
            Ok(json!({ "ok": true, "computer": crate::integrations::computers::get_impl(&id)? }).to_string())
        }
        "/computers/create" => {
            let spec: crate::integrations::computers::CreateSpec =
                serde_json::from_str(if body.trim().is_empty() { "{}" } else { body }).map_err(|e| e.to_string())?;
            let c = crate::integrations::computers::create_impl(Some(app), spec)?;
            let _ = app.emit("computers://changed", json!({ "id": c.config.id }));
            Ok(json!({ "ok": true, "computer": c }).to_string())
        }
        "/computers/start" => {
            let id = field(body, "id").ok_or("missing 'id'")?;
            let c = crate::integrations::computers::start_impl(&id)?;
            let _ = app.emit("computers://changed", json!({ "id": id }));
            Ok(json!({ "ok": true, "computer": c }).to_string())
        }
        "/computers/stop" => {
            let id = field(body, "id").ok_or("missing 'id'")?;
            let force = serde_json::from_str::<Value>(body).ok().and_then(|v| v.get("force").and_then(|f| f.as_bool())).unwrap_or(false);
            crate::integrations::computers::stop_impl(&id, force)?;
            let _ = app.emit("computers://changed", json!({ "id": id }));
            Ok(json!({ "ok": true }).to_string())
        }
        "/computers/restart" => {
            let id = field(body, "id").ok_or("missing 'id'")?;
            crate::integrations::computers::restart_impl(&id)?;
            Ok(json!({ "ok": true }).to_string())
        }
        "/computers/delete" => {
            let id = field(body, "id").ok_or("missing 'id'")?;
            crate::integrations::computers::delete_impl(&id)?;
            let _ = app.emit("computers://changed", json!({ "id": id }));
            Ok(json!({ "ok": true }).to_string())
        }
        "/computers/input" => {
            let id = field(body, "id").ok_or("missing 'id'")?;
            let spec: crate::integrations::computers::InputSpec =
                serde_json::from_str(body).map_err(|e| e.to_string())?;
            let r = crate::integrations::computers::input_impl(&id, spec)?;
            Ok(json!({ "ok": true, "result": r }).to_string())
        }
        "/computers/exec" => {
            let b: Value = serde_json::from_str(body).map_err(|e: serde_json::Error| e.to_string())?;
            let id = b.get("id").and_then(|v| v.as_str()).ok_or("missing 'id'")?;
            let cmd = b.get("cmd").and_then(|v| v.as_str()).ok_or("missing 'cmd'")?;
            let timeout = b.get("timeout").and_then(|v| v.as_u64()).unwrap_or(120);
            let gui = b.get("gui").and_then(|v| v.as_bool()).unwrap_or(false);
            let background = b.get("background").and_then(|v| v.as_bool()).unwrap_or(false);
            let r = crate::integrations::computers::ssh_exec(id, cmd, timeout, gui, background)?;
            Ok(json!({ "ok": true, "result": r }).to_string())
        }
        "/computers/copy" => {
            let b: Value = serde_json::from_str(body).map_err(|e: serde_json::Error| e.to_string())?;
            let id = b.get("id").and_then(|v| v.as_str()).ok_or("missing 'id'")?;
            let src = b.get("src").and_then(|v| v.as_str()).ok_or("missing 'src'")?;
            // Optional: installing an app on a phone has no destination.
            let dest = b.get("dest").and_then(|v| v.as_str()).unwrap_or("");
            let to_guest = b.get("to_guest").and_then(|v| v.as_bool()).unwrap_or(true);
            let r = crate::integrations::computers::copy_impl(id, src, dest, to_guest)?;
            Ok(json!({ "ok": true, "result": r }).to_string())
        }
        "/computers/shell-command" => {
            let id = field(body, "id").ok_or("missing 'id'")?;
            Ok(json!({ "ok": true, "command": crate::integrations::computers::shell_command_impl(&id)? }).to_string())
        }
        "/computers/fit-display" => {
            let b: Value = serde_json::from_str(body).map_err(|e: serde_json::Error| e.to_string())?;
            let id = b.get("id").and_then(|v| v.as_str()).ok_or("missing 'id'")?;
            let w = b.get("width").and_then(|v| v.as_u64()).ok_or("missing 'width'")? as u32;
            let h = b.get("height").and_then(|v| v.as_u64()).ok_or("missing 'height'")? as u32;
            let r = crate::integrations::computers::fit_display_impl(id, w, h)?;
            Ok(json!({ "ok": true, "result": r }).to_string())
        }
        "/computers/rotate" => {
            let id = field(body, "id").ok_or("missing 'id'")?;
            let o = field(body, "orientation").unwrap_or_else(|| "toggle".into());
            Ok(json!({ "ok": true, "orientation": crate::integrations::computers::rotate_impl(&id, &o)? }).to_string())
        }
        "/computers/ui-tree" => {
            let id = field(body, "id").ok_or("missing 'id'")?;
            Ok(json!({ "ok": true, "tree": crate::integrations::computers::ui_tree_impl(&id)? }).to_string())
        }
        "/computers/get-windows" => {
            // Fetch the Windows installer (Microsoft's page in Even's browser,
            // then a parallel download). Returns at once; poll /computers/status.
            let r = crate::integrations::computers::get_windows_impl(app.clone())?;
            Ok(json!({ "ok": true, "result": r }).to_string())
        }
        "/computers/import-windows-iso" => {
            let path = field(body, "path").ok_or("missing 'path'")?;
            let r = crate::integrations::computers::import_windows_iso_impl(&path)?;
            Ok(json!({ "ok": true, "path": r }).to_string())
        }
        "/computers/open" => {
            // Show a computer's screen in Even's Computer column (UI listens).
            let id = field(body, "id").ok_or("missing 'id'")?;
            crate::integrations::computers::get_impl(&id)?;
            app.emit("computers://open", json!({ "id": id })).map_err(|e| e.to_string())?;
            Ok(json!({ "ok": true }).to_string())
        }

        other => Err(format!("unknown route {other}")),
    }
}

/// Read a boolean field from a JSON body (e.g. `done`). Missing/non-bool → None.
fn field_bool(body: &str, key: &str) -> Option<bool> {
    serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| v.get(key).and_then(|x| x.as_bool()))
}

/// The folder a `/todos` request targets: an explicit `folder` field, else the
/// folder the user has selected in the app (from the workspace snapshot), else
/// the home key `"~"`. So an agent edits the list the user is looking at by default.
fn todo_folder(app: &AppHandle, body: &str) -> String {
    // Same key normalization as the UI commands (todos::folder_key), so an
    // agent-passed `/path/` and the UI's `/path` share one bucket.
    if let Some(f) = field(body, "folder") {
        if !f.is_empty() {
            return crate::todos::folder_key(Some(f));
        }
    }
    crate::todos::folder_key(selected_folder(app))
}

/// The `workspace.selectedFolder` from the latest snapshot the frontend pushed.
fn selected_folder(app: &AppHandle) -> Option<String> {
    let snap = app
        .state::<BridgeState>()
        .workspace
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()?;
    let v: Value = serde_json::from_str(&snap).ok()?;
    v.get("workspace")?
        .get("selectedFolder")?
        .as_str()
        .map(String::from)
}

/// Parse a JSON string-array field (e.g. `args`, `agents`). Missing/non-array → [].
fn field_arr(body: &str, key: &str) -> Vec<String> {
    serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| {
            v.get(key).and_then(|x| x.as_array()).map(|a| {
                a.iter()
                    .filter_map(|x| x.as_str().map(str::to_string))
                    .collect()
            })
        })
        .unwrap_or_default()
}

/// Parse a JSON `{string: string}` object field (e.g. `env`). Missing → empty.
fn field_map(body: &str, key: &str) -> BTreeMap<String, String> {
    serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| {
            v.get(key).and_then(|x| x.as_object()).map(|o| {
                o.iter()
                    .filter_map(|(k, val)| val.as_str().map(|s| (k.clone(), s.to_string())))
                    .collect()
            })
        })
        .unwrap_or_default()
}

/// The `agents` array from the body, defaulting to every detected agent when
/// omitted/empty — so "author a skill and install it" reaches all agents unless
/// the caller scopes it to specific ones.
fn agents_or_present(body: &str) -> Vec<String> {
    let a = field_arr(body, "agents");
    if a.is_empty() {
        crate::agents::present_agent_ids()
    } else {
        a
    }
}

pub(crate) fn active_label(app: &AppHandle) -> Result<String, String> {
    app.state::<BridgeState>()
        .active_tab
        .lock()
        .unwrap()
        .clone()
        .ok_or_else(|| "no active browser tab; open the in-app browser first".to_string())
}

/// Mint a unique handle for a new tab. Random (not a counter) so it never
/// collides with a tab persisted from a previous run, and prefixed `a` ("agent")
/// to stay out of the frontend's `t<n>` / `g<n>` id namespaces.
fn mint_tab_id() -> String {
    let mut buf = [0u8; 4];
    if std::fs::File::open("/dev/urandom")
        .and_then(|mut f| f.read_exact(&mut buf))
        .is_ok()
    {
        format!("a{}", buf.iter().map(|b| format!("{b:02x}")).collect::<String>())
    } else {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        format!("a{nanos:x}")
    }
}

/// The flattened browser-tab inventory across all panes: each
/// `{id,url,title,active,ws}` where `id` is the webview label (the handle agents
/// pass as `tabId`). Empty until a BrowserPane has pushed via `bridge_set_tabs`.
fn all_tabs(app: &AppHandle) -> Vec<Value> {
    app.state::<BridgeState>()
        .tabs
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .values()
        .filter_map(|v| v.as_array().cloned())
        .flatten()
        .collect()
}

/// The Spaces list agents see: the primary pane's ("a") when pushed, else any
/// pane's. Each entry is `{id,name,color,active}`. Empty until a BrowserPane
/// has pushed via `bridge_set_spaces`.
fn all_spaces(app: &AppHandle) -> Vec<Value> {
    let map = app.state::<BridgeState>();
    let map = map.spaces.lock().unwrap_or_else(|e| e.into_inner());
    map.get("a")
        .or_else(|| map.values().next())
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default()
}

/// Resolve an agent-supplied workspace reference (a Space id or, case-insensitive,
/// its name) to the Space id, erroring with the available names when unknown.
fn resolve_space(app: &AppHandle, wants: &str) -> Result<String, String> {
    let spaces = all_spaces(app);
    let found = spaces.iter().find(|s| {
        s.get("id").and_then(|x| x.as_str()) == Some(wants)
            || s.get("name")
                .and_then(|x| x.as_str())
                .is_some_and(|n| n.eq_ignore_ascii_case(wants))
    });
    match found {
        Some(s) => Ok(s.get("id").and_then(|x| x.as_str()).unwrap_or(wants).to_string()),
        None => {
            let names: Vec<&str> = spaces
                .iter()
                .filter_map(|s| s.get("name").and_then(|x| x.as_str()))
                .collect();
            Err(format!(
                "unknown workspace '{wants}' — available: {}",
                if names.is_empty() { "(none pushed yet; open the browser first)".to_string() } else { names.join(", ") }
            ))
        }
    }
}

/// Resolve the browser webview a request targets: an explicit `tabId` (a handle
/// from /tabs) when given, else the active tab. A `tabId` must be a tab we know
/// about (so agents can't poke arbitrary webviews) and still open.
fn browser_label(app: &AppHandle, body: &str) -> Result<String, String> {
    match field(body, "tabId") {
        Some(id) if !id.is_empty() => ensure_tab_label(app, &id),
        _ => {
            let label = active_label(app)?;
            note_agent_touch(&label);
            Ok(label)
        }
    }
}

/// Resolve an agent-supplied tabId to its webview label, HYDRATING the tab
/// (creating its webview hidden + muted, at its persisted URL and Space cookie
/// store) when it is dormant. This is what lets an agent drive any tab in any
/// Space without the user having opened it this session. Mirrors ensure_app_label.
/// A tabId must be a tab we know about (so agents can't poke arbitrary webviews);
/// the "tab-" constraint keeps them from targeting apps (app-*) or the shell (main).
fn ensure_tab_label(app: &AppHandle, id: &str) -> Result<String, String> {
    let tab = all_tabs(app)
        .into_iter()
        .find(|t| t.get("id").and_then(|x| x.as_str()) == Some(id));
    if tab.is_none() && !id.contains("tab-") {
        return Err(format!(
            "unknown tabId '{id}' — list open tabs with browser_list_tabs"
        ));
    }
    if app.get_webview(id).is_none() {
        // Dormant: hydrate from the pushed inventory. A tab-shaped label with
        // no inventory entry (a tab just minted via /newtab whose pane has not
        // pushed yet) cannot be hydrated here; ask the caller to retry.
        let Some(t) = tab else {
            return Err(format!(
                "tab '{id}' is not open yet — retry shortly, or list tabs with browser_list_tabs"
            ));
        };
        let url = t.get("url").and_then(|x| x.as_str()).unwrap_or("").to_string();
        let store = t.get("store").and_then(|x| x.as_str()).map(String::from);
        // A blank tab hydrates at about:blank; the frontend routes it to the
        // themed new-tab page when it adopts the webview.
        let target = if url.is_empty() { "about:blank".to_string() } else { url.clone() };
        crate::nbrowser::ensure_tab_webview(app, id, &target, store.as_deref())?;
        // Wait briefly for the first navigation to commit so a follow-up eval
        // dispatches instead of being refused. Best effort: a slow page just
        // gets eval_raw's honest retry error.
        if !url.is_empty() {
            let deadline = std::time::Instant::now() + Duration::from_secs(8);
            while crate::nbrowser::is_uncommitted(id) && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(100));
            }
        }
    }
    note_agent_touch(id);
    Ok(id.to_string())
}

/// Resolve an app's webview label (`app-<id>`) from its id, erroring clearly if
/// that app isn't open yet (its webview hasn't been created). Used by the
/// screenshot path, which needs the app actually visible. Ids come from the
/// /workspace snapshot's `apps[]`.
fn app_label(app: &AppHandle, id: &str) -> Result<String, String> {
    let label = format!("app-{id}");
    if app.get_webview(&label).is_some() {
        Ok(label)
    } else {
        Err(format!(
            "app '{id}' is not open — open it first (even_open_app) so its webview exists, then retry"
        ))
    }
}

/// Resolve an app's webview label, CREATING it hidden + offscreen if it doesn't
/// exist yet, so an agent can drive an app without the user opening its column.
/// The app's URL comes from the /workspace snapshot's `apps[]`. Used by the
/// drive routes (info/nav/eval); screenshot still requires a visible column.
fn ensure_app_label(app: &AppHandle, id: &str) -> Result<String, String> {
    let label = format!("app-{id}");
    if app.get_webview(&label).is_some() {
        return Ok(label);
    }
    let url = app_url_from_snapshot(app, id)
        .ok_or_else(|| format!("unknown app '{id}' — list apps with app_list"))?;
    crate::napp::ensure_app_webview(app, id, &url)?;
    Ok(label)
}

/// Look up an app's configured URL in the latest workspace snapshot's `apps[]`.
fn app_url_from_snapshot(app: &AppHandle, id: &str) -> Option<String> {
    let snap = app
        .state::<BridgeState>()
        .workspace
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()?;
    let v: Value = serde_json::from_str(&snap).ok()?;
    let apps = v.get("workspace")?.get("apps")?.as_array()?;
    apps.iter()
        .find(|a| a.get("id").and_then(|x| x.as_str()) == Some(id))
        .and_then(|a| a.get("url").and_then(|x| x.as_str()).map(String::from))
}

fn field(body: &str, key: &str) -> Option<String> {
    let v: Value = serde_json::from_str(body).ok()?;
    v.get(key)?.as_str().map(|s| s.to_string())
}

/// Read a query-string parameter from a request URL (app ids are alphanumeric,
/// so no percent-decoding is needed).
fn query_param(url: &str, key: &str) -> Option<String> {
    let q = url.split('?').nth(1)?;
    q.split('&').find_map(|pair| {
        let mut it = pair.splitn(2, '=');
        (it.next()? == key).then(|| it.next().unwrap_or("").to_string())
    })
}

/// Evaluate `expr` (a JS expression) in the tab and return its value as JSON.
/// We stringify on the JS side and decode once, mirroring nbrowser_info, so
/// objects/arrays round-trip. Page exceptions come back as {__evenError}.
pub(crate) fn eval_json(app: &AppHandle, label: &str, expr: &str) -> Result<Value, String> {
    let wrapped = format!(
        "(function(){{ try {{ return JSON.stringify({expr}); }} catch(e) {{ return JSON.stringify({{__evenError:String(e)}}); }} }})()"
    );
    let raw = eval_raw(app, label, &wrapped)?;
    // `raw` is the JSON encoding of the returned (already-JSON) string.
    let inner = serde_json::from_str::<String>(&raw).unwrap_or(raw);
    Ok(serde_json::from_str(&inner).unwrap_or(Value::Null))
}

fn eval_raw(app: &AppHandle, label: &str, js: &str) -> Result<String, String> {
    // Until a webview's FIRST navigation commits, wry queues eval JS and drops
    // the callback: the eval would never return AND the queued JS would replay
    // later against whatever page eventually loads there. Refuse fast instead.
    if crate::nbrowser::is_uncommitted(label) {
        return Err(format!(
            "'{label}' has no loaded page yet: its first navigation never finished \
             (site unreachable, bad URL, or still loading). Navigate or reload it, then retry."
        ));
    }
    // A hidden tab whose WebContent process the OS reclaimed never answers an
    // eval. Kick off the revival reload here (it otherwise only happens when the
    // user focuses the tab) and tell the caller to retry.
    if crate::nbrowser::is_dead(label) {
        crate::nbrowser::revive_if_dead(app, label);
        return Err(format!(
            "'{label}' lost its web process while hidden (reclaimed by the OS); \
             reloading it now. Retry in a few seconds."
        ));
    }
    let (tx, rx) = mpsc::channel::<Result<String, String>>();
    let app2 = app.clone();
    let label = label.to_string();
    let js = js.to_string();
    app.run_on_main_thread(move || match app2.get_webview(&label) {
        Some(wv) => {
            let txc = tx.clone();
            if let Err(e) = wv.eval_with_callback(&js, move |raw| {
                let _ = txc.send(Ok(raw));
            }) {
                let _ = tx.send(Err(e.to_string()));
            }
        }
        None => {
            let _ = tx.send(Err("active browser tab not found".into()));
        }
    })
    .map_err(|e| e.to_string())?;
    match rx.recv_timeout(Duration::from_secs(15)) {
        Ok(r) => r,
        // Timeout: the eval was dispatched but the completion handler never
        // fired within 15s. On a hidden tab that usually means the page's web
        // process is suspended (or the page is wedged in long-running JS).
        Err(mpsc::RecvTimeoutError::Timeout) => Err(
            "eval timed out after 15s: the page is busy or its web process is \
             suspended (hidden background tab). Bring the tab into view or reload \
             it, then retry."
                .to_string(),
        ),
        // Disconnected: every sender dropped without a result, i.e. wry queued
        // the JS (page not committed) and dropped our callback. Backstop for
        // webviews the commit tracker doesn't cover.
        Err(mpsc::RecvTimeoutError::Disconnected) => Err(
            "eval was dropped before the page could run it (the page has not \
             finished loading its first navigation). Reload the tab and retry."
                .to_string(),
        ),
    }
}

fn navigate(app: &AppHandle, label: &str, url: &str) -> Result<(), String> {
    let (tx, rx) = mpsc::channel::<Result<(), String>>();
    let app2 = app.clone();
    let label = label.to_string();
    let target = tauri::Url::parse(url.trim())
        .unwrap_or_else(|_| tauri::Url::parse("about:blank").unwrap());
    app.run_on_main_thread(move || {
        let r = match app2.get_webview(&label) {
            Some(wv) => wv.navigate(target).map_err(|e| e.to_string()),
            None => Err("active browser tab not found".into()),
        };
        let _ = tx.send(r);
    })
    .map_err(|e| e.to_string())?;
    rx.recv_timeout(Duration::from_secs(5))
        .map_err(|_| "navigate timed out".to_string())?
}

/// Fire-and-forget eval into a webview (used to deliver app bridge responses).
pub(crate) fn eval_fire(app: &AppHandle, label: &str, js: &str) {
    let app2 = app.clone();
    let label = label.to_string();
    let js = js.to_string();
    let _ = app.run_on_main_thread(move || {
        if let Some(wv) = app2.get_webview(&label) {
            let _ = wv.eval(&js);
        }
    });
}

// --- app bridge: run a Chrome-extension action against the active browser tab ---

// ProseMirror composer selectors fsa/AgentTools target, in priority order.
const INTERCOM_PASTE_JS: &str = r#"(function(html){
  var sels=['div[contenteditable="true"][role="textbox"][dir="auto"][data-insertable="true"][translate="no"].ProseMirror','.ProseMirror[contenteditable="true"][role="textbox"]','div[contenteditable="true"][role="textbox"].ProseMirror','div[contenteditable="true"][role="textbox"]','.embercom-prosemirror-composer-editor[contenteditable="true"]'];
  var el=null; for(var i=0;i<sels.length;i++){ el=document.querySelector(sels[i]); if(el) break; }
  if(!el) return {success:false, error:'intercom composer not found'};
  try { el.focus(); } catch(e){}
  try { document.execCommand('selectAll', false, null); document.execCommand('insertHTML', false, html); }
  catch(e){ try { el.innerHTML = html; } catch(e2){ return {success:false, error:String(e2)}; } }
  try { el.dispatchEvent(new InputEvent('input', {inputType:'insertFromPaste', data:html, bubbles:true})); } catch(e){}
  return {success:true, message:'pasted', chars:(html||'').length};
})(__HTML__)"#;

/// Run a Chrome-extension `action` (the protocol fsa speaks) against the active
/// browser tab, returning the response in fsa's exact nested envelope:
/// `{ success, data: <handler result>, error? }` where the handler result is
/// itself e.g. `{ success: true, url }`.
pub(crate) fn dispatch(app: &AppHandle, action: &str, params: &Value) -> Value {
    // Put the handler result both nested (data.*) and flattened at the top level,
    // so fsa finds it whichever shape its build reads (response.data.url or
    // response.url).
    let ok = |data: Value| {
        let mut obj = data.as_object().cloned().unwrap_or_default();
        obj.insert("success".to_string(), Value::Bool(true));
        obj.insert("data".to_string(), data);
        Value::Object(obj)
    };
    let fail = |msg: String| json!({ "success": false, "error": msg });
    let p = |k: &str| params.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string();

    let browser = match active_label(app) {
        Ok(l) => l,
        Err(e) => return fail(e),
    };

    match action {
        "getCurrentUrl" => match eval_json(app, &browser, "location.href") {
            Ok(url) => ok(json!({ "success": true, "url": url })),
            Err(e) => fail(e),
        },
        "getCurrentTab" => match eval_json(app, &browser, "[location.href||'', document.title||'']") {
            Ok(v) => ok(json!({ "success": true, "tab": {
                "url": v.get(0).and_then(|x| x.as_str()).unwrap_or(""),
                "title": v.get(1).and_then(|x| x.as_str()).unwrap_or(""),
            }})),
            Err(e) => fail(e),
        },
        "executeScript" => {
            let script = if !p("script").is_empty() { p("script") } else { p("code") };
            match eval_json(app, &browser, &script) {
                Ok(v) => ok(json!({ "success": true, "result": v })),
                Err(e) => fail(e),
            }
        }
        "navigate" | "navigateTab" | "openTab" => {
            // Apps (this dispatch path) may only send the browser to http(s) or
            // about:blank — not file:// (which would expose local files to a
            // subsequent eval). Agents using the raw /nav route are unrestricted.
            let url = p("url");
            let u = url.trim().to_ascii_lowercase();
            if !(u.starts_with("http://") || u.starts_with("https://") || u == "about:blank") {
                return fail("even: navigation scheme not allowed (use http/https)".into());
            }
            match navigate(app, &browser, &url) {
                Ok(_) => ok(json!({ "success": true })),
                Err(e) => fail(e),
            }
        }
        "reloadTab" => {
            eval_fire(app, &browser, "location.reload()");
            ok(json!({ "success": true, "message": "reloaded" }))
        }
        "pasteInIntercomTextbox" => {
            let html = serde_json::to_string(&p("text")).unwrap_or_else(|_| "\"\"".into());
            let js = INTERCOM_PASTE_JS.replace("__HTML__", &html);
            match eval_json(app, &browser, &js) {
                // the inner result already carries {success, message|error}
                Ok(v) => ok(v),
                Err(e) => fail(e),
            }
        }
        other => fail(format!("even: action '{other}' is not implemented")),
    }
}

// --- screenshot (native WKWebView takeSnapshot via snapshot.m) ---

#[cfg(target_os = "macos")]
extern "C" {
    fn even_snapshot(
        webview: *mut c_void,
        cb: extern "C" fn(*mut c_void, *const u8, i32),
        ctx: *mut c_void,
    );
    fn even_set_muted(webview: *mut c_void, muted: i32);
    fn even_stop_media(webview: *mut c_void);
    fn even_reload_from_origin(webview: *mut c_void);
    fn even_set_bg(webview: *mut c_void, r: u8, g: u8, b: u8, a: u8);
    fn even_cookie_ports_install(webview: *mut c_void);
    fn even_install_media_permissions(webview: *mut c_void);
    fn even_configure_fullscreen_pip(webview: *mut c_void);
    fn even_mouse_track_install(webview: *mut c_void);
}

/// Tint a freshly-created tab webview's native background to the theme color so a
/// sub-pixel gap at the pane's top edge never flashes the WKWebView default
/// white. macOS-only: Tauri's `WebviewBuilder::background_color` is documented as
/// "not implemented" on macOS, so we set it natively here. A clean no-op
/// elsewhere (the builder color covers Windows / Linux).
#[cfg(target_os = "macos")]
pub(crate) fn set_webview_bg<R: tauri::Runtime>(webview: &tauri::Webview<R>, r: u8, g: u8, b: u8) {
    let _ = webview.with_webview(move |pw| unsafe { even_set_bg(pw.inner(), r, g, b, 255) });
}
#[cfg(not(target_os = "macos"))]
pub(crate) fn set_webview_bg<R: tauri::Runtime>(_webview: &tauri::Webview<R>, _r: u8, _g: u8, _b: u8) {}

/// Make cookies with an RFC 2965 `port=` attribute (cPanel webmail) usable:
/// CFNetwork stores them but only sends them to the listed ports, so logins
/// bounce. Installs a cookie-store observer plus a navigation-delegate proxy
/// (see cookie_ports.m) that rewrite such cookies without the port list.
/// macOS-only: Windows (Chromium) and Linux (libsoup) ignore the attribute.
#[cfg(target_os = "macos")]
pub(crate) fn install_cookie_ports_fix<R: tauri::Runtime>(webview: &tauri::Webview<R>) {
    let _ = webview.with_webview(|pw| unsafe { even_cookie_ports_install(pw.inner()) });
}
#[cfg(not(target_os = "macos"))]
pub(crate) fn install_cookie_ports_fix<R: tauri::Runtime>(_webview: &tauri::Webview<R>) {}

/// Report when the cursor crosses into this native webview (mouse_track.m) so
/// the frontend can clear pointer-derived UI state — the DOM stops receiving
/// pointer events at that exact moment, with no leave event ever delivered.
/// macOS-only; a no-op elsewhere.
#[cfg(target_os = "macos")]
pub(crate) fn install_mouse_track<R: tauri::Runtime>(webview: &tauri::Webview<R>) {
    let _ = webview.with_webview(|pw| unsafe { even_mouse_track_install(pw.inner()) });
}
#[cfg(not(target_os = "macos"))]
pub(crate) fn install_mouse_track<R: tauri::Runtime>(_webview: &tauri::Webview<R>) {}

/// Install the camera/mic permission granter on this webview's UI-delegate
/// class (see media_permissions.m). Called on every new browser tab for
/// safety, even though the startup-time class patch in lib.rs should cover
/// all wry webviews — the class patch may not reach child webviews if wry
/// creates per-webview delegate subclasses.
#[cfg(target_os = "macos")]
pub(crate) fn install_media_permissions<R: tauri::Runtime>(webview: &tauri::Webview<R>) {
    let _ = webview.with_webview(|pw| unsafe { even_install_media_permissions(pw.inner()) });
}
#[cfg(not(target_os = "macos"))]
pub(crate) fn install_media_permissions<R: tauri::Runtime>(_webview: &tauri::Webview<R>) {}

/// Enable HTML5 element fullscreen and Picture-in-Picture on this webview
/// (see fullscreen.m). Called on every new browser tab.
#[cfg(target_os = "macos")]
pub(crate) fn configure_fullscreen_pip<R: tauri::Runtime>(webview: &tauri::Webview<R>) {
    let _ = webview.with_webview(|pw| unsafe { even_configure_fullscreen_pip(pw.inner()) });
}
#[cfg(not(target_os = "macos"))]
pub(crate) fn configure_fullscreen_pip<R: tauri::Runtime>(_webview: &tauri::Webview<R>) {}

/// Mute / unmute a tab's audio natively (WKWebView `_setPageMuted:`) — reliable
/// and persistent across navigation, unlike eval'ing into a child webview.
#[cfg(target_os = "macos")]
pub(crate) fn set_muted_label(app: &AppHandle, label: &str, muted: bool) {
    if let Some(wv) = app.get_webview(label) {
        let m = if muted { 1 } else { 0 };
        let _ = wv.with_webview(move |pw| unsafe { even_set_muted(pw.inner(), m) });
    }
}

/// Stop a tab's media (mute + pause) — call right before closing it so audio
/// doesn't keep playing in the orphaned content process.
#[cfg(target_os = "macos")]
pub(crate) fn stop_media_label(app: &AppHandle, label: &str) {
    if let Some(wv) = app.get_webview(label) {
        let _ = wv.with_webview(move |pw| unsafe { even_stop_media(pw.inner()) });
    }
}

/// Windows / Linux fallback: no `_setPageMuted:` equivalent is exposed through
/// wry, so mute via JS — flip every current media element and remember the
/// state on the page so late-created elements can be caught by the same flag.
/// Weaker than the native path (a page can create new elements unmuted) but
/// covers the practical tab-mute case.
#[cfg(not(target_os = "macos"))]
pub(crate) fn set_muted_label(app: &AppHandle, label: &str, muted: bool) {
    let m = if muted { "true" } else { "false" };
    eval_fire(
        app,
        label,
        &format!(
            "(function(){{try{{window.__evenMuted={m};document.querySelectorAll('audio,video').forEach(function(el){{el.muted={m};}});}}catch(e){{}}}})()"
        ),
    );
}
/// Windows / Linux fallback: pause + mute everything before the tab is closed
/// so audio doesn't keep playing while the webview tears down.
#[cfg(not(target_os = "macos"))]
pub(crate) fn stop_media_label(app: &AppHandle, label: &str) {
    eval_fire(
        app,
        label,
        "(function(){try{document.querySelectorAll('audio,video').forEach(function(el){el.pause();el.muted=true;});}catch(e){}})()",
    );
}

/// Hard reload a tab (Cmd/Ctrl+Shift+R): refetch the page and all of its
/// subresources from the network instead of the cache, so a freshly deployed
/// site shows its latest version. macOS: WKWebView `reloadFromOrigin`, after
/// unregistering a service worker that controls the page (see snapshot.m).
#[cfg(target_os = "macos")]
pub(crate) fn hard_reload_label(app: &AppHandle, label: &str) -> Result<(), String> {
    let wv = app.get_webview(label).ok_or("no webview")?;
    wv.with_webview(|pw| unsafe { even_reload_from_origin(pw.inner()) })
        .map_err(|e| e.to_string())
}

/// Windows: WebView2 has no reload-from-origin call, so issue the DevTools
/// `Page.reload { ignoreCache: true }`, the same thing Chrome's own
/// Ctrl+Shift+R does (it also bypasses the page's service worker).
#[cfg(windows)]
pub(crate) fn hard_reload_label(app: &AppHandle, label: &str) -> Result<(), String> {
    use webview2_com::CallDevToolsProtocolMethodCompletedHandler;
    use windows::core::w;

    // Fire and forget: the command calling this runs on the UI thread, which
    // is also where this closure runs, so waiting on it here would deadlock.
    let wv = app.get_webview(label).ok_or("no webview")?;
    let label = label.to_string();
    wv.with_webview(move |pw| {
        let res = unsafe { pw.controller().CoreWebView2() }.and_then(|core| {
            let handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(|_, _| Ok(())));
            unsafe { core.CallDevToolsProtocolMethod(w!("Page.reload"), w!(r#"{"ignoreCache":true}"#), &handler) }
        });
        if let Err(e) = res {
            eprintln!("[nbrowser] hard reload failed for '{label}': {e}");
        }
    })
    .map_err(|e| e.to_string())
}

/// Linux: wry doesn't expose WebKitGTK's `reload_bypass_cache`, so this is a
/// plain reload.
#[cfg(not(any(target_os = "macos", windows)))]
pub(crate) fn hard_reload_label(app: &AppHandle, label: &str) -> Result<(), String> {
    app.get_webview(label).ok_or("no webview")?.reload().map_err(|e| e.to_string())
}

#[cfg(target_os = "macos")]
extern "C" fn snapshot_cb(ctx: *mut c_void, png: *const u8, len: i32) {
    // ctx is the boxed Sender we leaked before calling takeSnapshot.
    let tx = unsafe { Box::from_raw(ctx as *mut mpsc::Sender<Vec<u8>>) };
    let bytes = if png.is_null() || len <= 0 {
        Vec::new()
    } else {
        unsafe { std::slice::from_raw_parts(png, len as usize).to_vec() }
    };
    let _ = tx.send(bytes);
}

/// Snapshot a specific webview (by label) to PNG bytes. Blocks the calling
/// thread on a channel while WKWebView's async takeSnapshot completes on the
/// main queue — so this MUST be called off the main thread (a Tauri worker /
/// the bridge thread / spawn_blocking), never on it, or it deadlocks.
#[cfg(target_os = "macos")]
pub(crate) fn snapshot_label(app: &AppHandle, label: &str) -> Result<Vec<u8>, String> {
    let wv = app.get_webview(label).ok_or("webview not found")?;
    let (tx, rx) = mpsc::channel::<Vec<u8>>();
    let ctx = Box::into_raw(Box::new(tx)) as usize; // usize is Send across the closure
    wv.with_webview(move |pw| {
        let inner = pw.inner(); // *mut c_void -> WKWebView
        unsafe { even_snapshot(inner, snapshot_cb, ctx as *mut c_void) };
    })
    .map_err(|e| e.to_string())?;
    let bytes = rx
        .recv_timeout(Duration::from_secs(15))
        .map_err(|_| "snapshot timed out".to_string())?;
    if bytes.is_empty() {
        return Err("snapshot was empty (open/show the pane, then retry)".into());
    }
    Ok(bytes)
}

/// Windows: WebView2's `CapturePreview` — a PNG of the webview's visible
/// viewport. Same contract as the macOS path: blocks the CALLING thread on a
/// channel while the async capture completes on the main/UI thread, so this
/// MUST be called off the main thread (the bridge thread / spawn_blocking).
#[cfg(windows)]
pub(crate) fn snapshot_label(app: &AppHandle, label: &str) -> Result<Vec<u8>, String> {
    use webview2_com::CapturePreviewCompletedHandler;
    use webview2_com::Microsoft::Web::WebView2::Win32::COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG;
    use windows::Win32::Foundation::HGLOBAL;
    use windows::Win32::System::Com::StructuredStorage::CreateStreamOnHGlobal;
    use windows::Win32::System::Com::{IStream, STREAM_SEEK_SET};

    let wv = app.get_webview(label).ok_or("webview not found")?;
    let (tx, rx) = mpsc::channel::<Result<Vec<u8>, String>>();
    wv.with_webview(move |pw| {
        // Main/UI thread: kick off the capture; the completion handler fires
        // later on this same thread and reports through the channel.
        let controller = pw.controller();
        let core = match unsafe { controller.CoreWebView2() } {
            Ok(c) => c,
            Err(e) => {
                let _ = tx.send(Err(e.to_string()));
                return;
            }
        };
        let stream: IStream = match unsafe { CreateStreamOnHGlobal(HGLOBAL::default(), true) } {
            Ok(s) => s,
            Err(e) => {
                let _ = tx.send(Err(e.to_string()));
                return;
            }
        };
        let stream2 = stream.clone();
        let tx2 = tx.clone();
        let handler = CapturePreviewCompletedHandler::create(Box::new(move |result| {
            let out = result.map_err(|e| e.to_string()).and_then(|_| {
                // Rewind the memory stream and drain it into a Vec.
                let mut png = Vec::new();
                unsafe {
                    stream2.Seek(0, STREAM_SEEK_SET, None).map_err(|e| e.to_string())?;
                    let mut buf = [0u8; 65536];
                    loop {
                        let mut read: u32 = 0;
                        let hr = stream2.Read(
                            buf.as_mut_ptr() as *mut _,
                            buf.len() as u32,
                            Some(&mut read),
                        );
                        if read > 0 {
                            png.extend_from_slice(&buf[..read as usize]);
                        }
                        if hr.is_err() || read == 0 {
                            break;
                        }
                    }
                }
                Ok(png)
            });
            let _ = tx2.send(out);
            Ok(())
        }));
        if let Err(e) = unsafe {
            core.CapturePreview(COREWEBVIEW2_CAPTURE_PREVIEW_IMAGE_FORMAT_PNG, &stream, &handler)
        } {
            let _ = tx.send(Err(e.to_string()));
        }
    })
    .map_err(|e| e.to_string())?;
    let bytes = rx
        .recv_timeout(Duration::from_secs(15))
        .map_err(|_| "snapshot timed out".to_string())??;
    if bytes.is_empty() {
        return Err("snapshot was empty (open/show the pane, then retry)".into());
    }
    Ok(bytes)
}

#[cfg(not(any(target_os = "macos", windows)))]
pub(crate) fn snapshot_label(_app: &AppHandle, _label: &str) -> Result<Vec<u8>, String> {
    Err("snapshot is not supported on Linux yet".into())
}

#[cfg(any(target_os = "macos", windows))]
fn screenshot(app: &AppHandle) -> Result<Vec<u8>, String> {
    snapshot_label(app, &active_label(app)?)
}

#[cfg(not(any(target_os = "macos", windows)))]
fn screenshot(_app: &AppHandle) -> Result<Vec<u8>, String> {
    Err("screenshot is not supported on Linux yet".into())
}

#[cfg(test)]
mod tests {
    use super::{host_is_local, origin_is_local};

    // Point HOME at a throwaway dir so memory's DB (`~/.even/memory/graph.db`)
    // is created fresh instead of touching the real one.
    fn sandbox() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("even-bridge-memory-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("HOME", &dir);
        // The audit ledger is a process-global handle bound to whichever sandbox
        // opened it FIRST, and it only creates its directory at open time. The
        // wipe above removes that directory, so recreate it here: otherwise every
        // append after the first test in this module silently fails, and whether
        // an audit assertion passes depends on test order.
        if let Ok(audit) = crate::even_agents::audit::audit_dir() {
            let _ = std::fs::create_dir_all(&audit);
        }
        dir
    }

    #[test]
    fn host_validation_allows_only_loopback() {
        for ok in ["127.0.0.1", "127.0.0.1:54321", "localhost", "localhost:80", "[::1]", "[::1]:8080", "LOCALHOST"] {
            assert!(host_is_local(ok), "should allow {ok}");
        }
        for bad in ["evil.com", "evil.com:54321", "127.0.0.1.evil.com", "169.254.1.1", "0.0.0.0", "192.168.1.5:54321"] {
            assert!(!host_is_local(bad), "should reject {bad}");
        }
    }

    #[test]
    fn origin_validation_rejects_remote_and_null() {
        for ok in ["http://localhost:1420", "http://127.0.0.1:54321", "tauri://localhost", "https://localhost"] {
            assert!(origin_is_local(ok), "should allow {ok}");
        }
        for bad in ["https://evil.com", "http://attacker.example:1420", "null", "https://127.0.0.1.evil.com"] {
            assert!(!origin_is_local(bad), "should reject {bad}");
        }
    }

    #[test]
    fn memory_query_params_roundtrips_the_params_object() {
        let params = super::memory_query_params(
            r#"{"mode":"facts","params":{"subject":"Amos","limit":5}}"#,
        )
        .unwrap();
        let v: serde_json::Value = serde_json::from_str(&params).unwrap();
        assert_eq!(v["subject"], "Amos");
        assert_eq!(v["limit"], 5);
        // params omitted → the command layer's defaults apply.
        assert_eq!(super::memory_query_params(r#"{"mode":"grep"}"#).unwrap(), "{}");
        // non-JSON body → an error, not a panic.
        assert!(super::memory_query_params("not json").is_err());
    }

    /// Write an active install record in the sandbox with the given memory
    /// grant, returning its install id. `Some(None)` still writes a grant
    /// snapshot — just one with NO memory access (the default-deny state).
    fn install_with_memory(
        grant: Option<crate::even_agents::policy::MemoryGrant>,
    ) -> String {
        use crate::even_agents::installer::{write_install_record, InstallRecord, InstallState};
        let rec = InstallRecord {
            install_id: "mem-test".into(),
            package_id: "acme/mem".into(),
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
            policy_grants: Some(crate::even_agents::policy::PolicyGrants {
                memory: grant,
                ..Default::default()
            }),
            auto_mode: false,
            custom_secrets: vec![],
            builtin: false,
        };
        let id = rec.install_id.clone();
        write_install_record(&rec).unwrap();
        id
    }

    /// An already-authenticated caller, for the grant-scoping tests that are not
    /// about authentication. The WP16 tests below go through `resolve_caller`
    /// with real headers instead.
    fn agent(install_id: &str) -> super::Caller {
        super::Caller::Agent(install_id.into())
    }

    #[test]
    fn memory_read_routes_dispatch_to_the_command_layer() {
        let _env = crate::test_env_lock(); // serialize HOME mutation across tests
        let _dir = sandbox();
        // A grant listing every read mode, with no other restriction.
        install_with_memory(Some(crate::even_agents::policy::MemoryGrant {
            modes: vec![
                "facts".into(),
                "hops".into(),
                "grep".into(),
                "semantic".into(),
                "digest".into(),
            ],
            ..Default::default()
        }));
        let caller = &super::Caller::Agent("mem-test".into());

        // status against a fresh (empty) DB.
        let status = super::route_memory("/memory/status", "", caller).unwrap();
        let v: serde_json::Value = serde_json::from_str(&status).unwrap();
        assert_eq!(v["ok"], true);
        assert!(v["status"]["db_path"].is_string());
        assert!(v["status"]["schema_version"].is_number());

        // query dispatches by mode and merges the command result under ok:true.
        let facts = super::route_memory(
            "/memory/query",
            r#"{"mode":"facts","params":{"subject":"Amos"}}"#,
            caller,
        )
        .unwrap();
        let v: serde_json::Value = serde_json::from_str(&facts).unwrap();
        assert_eq!(v["ok"], true);
        assert_eq!(v["mode"], "facts");
        assert!(v["facts"].is_array());

        let grep = super::route_memory(
            "/memory/query",
            r#"{"mode":"grep","params":{"query":"nope"}}"#,
            caller,
        )
        .unwrap();
        let v: serde_json::Value = serde_json::from_str(&grep).unwrap();
        assert_eq!(v["mode"], "grep");
        assert!(v["hits"].is_array());

        // staged list + settings read need no body.
        let staged = super::route_memory("/memory/staged", "", caller).unwrap();
        let v: serde_json::Value = serde_json::from_str(&staged).unwrap();
        assert_eq!(v["ok"], true);
        assert!(v["staged"].is_array());

        let settings = super::route_memory("/memory/settings", "", caller).unwrap();
        let v: serde_json::Value = serde_json::from_str(&settings).unwrap();
        assert_eq!(v["ok"], true);
        assert!(v["settings"].is_object());

        // unknown mode surfaces the command's error (the unrestricted grant
        // passes the gate, so the command layer rejects the mode).
        assert!(super::route_memory("/memory/query", r#"{"mode":"nope","params":{}}"#, caller).is_err());
        // unknown route errors too.
        assert!(super::route_memory("/memory/nope", "", caller).is_err());
    }

    #[test]
    fn memory_write_routes_are_denied_even_with_a_grant() {
        let _env = crate::test_env_lock(); // serialize HOME mutation across tests
        let _dir = sandbox();
        install_with_memory(Some(crate::even_agents::policy::MemoryGrant::default()));
        let caller = &super::Caller::Agent("mem-test".into());

        // The memory grant model authorizes reads only (the bundled even-memory
        // MCP is read-only), so every write route fails closed — even well-formed
        // ones — rather than letting an agent mutate the graph.
        for (path, body) in [
            ("/memory/decide", r#"{"id":"f1","accept":true}"#),
            ("/memory/fact/update", r#"{"id":"f1","statement":"x"}"#),
            ("/memory/fact/delete", r#"{"id":"f1"}"#),
            ("/memory/settings/set", r#"{"key":"retention_days","value":30}"#),
        ] {
            let e = super::route_memory(path, body, caller).unwrap_err();
            assert!(e.contains("reads only"), "{path}: {e}");
        }
    }

    #[test]
    fn memory_route_fails_closed_without_a_grant() {
        let _env = crate::test_env_lock(); // serialize HOME mutation across tests
        let _dir = sandbox();

        // No caller at all (a raw curl, or an MCP server spawned outside an
        // Even-agent run): refused.
        let e = super::route_memory("/memory/status", "", &super::Caller::Untagged).unwrap_err();
        assert!(e.contains("grant"), "{e}");

        // A caller that is not an active install: refused.
        let e = super::route_memory("/memory/status", "", &agent("ghost")).unwrap_err();
        assert!(e.contains("grant"), "{e}");

        // An active install whose grant snapshot has no memory grant: refused.
        install_with_memory(None);
        let e = super::route_memory("/memory/status", "", &agent("mem-test")).unwrap_err();
        assert!(e.contains("grant"), "{e}");
    }

    #[test]
    fn memory_grant_mode_allowlist_refuses_other_modes() {
        let _env = crate::test_env_lock(); // serialize HOME mutation across tests
        let _dir = sandbox();
        install_with_memory(Some(crate::even_agents::policy::MemoryGrant {
            modes: vec!["facts".into()],
            ..Default::default()
        }));
        let caller = &super::Caller::Agent("mem-test".into());

        // The granted mode runs...
        assert!(super::route_memory("/memory/query", r#"{"mode":"facts","params":{}}"#, caller).is_ok());
        // ...and an un-granted mode is refused at the gate.
        let e = super::route_memory(
            "/memory/query",
            r#"{"mode":"grep","params":{"query":"x"}}"#,
            caller,
        )
        .unwrap_err();
        assert!(e.contains("grep"), "{e}");
    }

    #[test]
    fn memory_grant_forces_filters_and_clamps_time() {
        let _env = crate::test_env_lock(); // serialize HOME mutation across tests
        let _dir = sandbox();
        install_with_memory(Some(crate::even_agents::policy::MemoryGrant {
            modes: vec!["facts".into(), "digest".into()],
            entity_types: vec!["person".into()],
            trust_tiers: vec!["user_stated".into()],
            since_days: Some(30),
        }));
        let caller = &super::Caller::Agent("mem-test".into());
        let gate = super::resolve_memory_gate(caller).unwrap();

        // trust_tiers / entity_types are FORCED into the params, overwriting the
        // caller's own (weaker) request.
        let params = super::apply_memory_grant(
            &gate,
            "facts",
            r#"{"subject":"Amos","trust_tiers":["api"]}"#,
        )
        .unwrap();
        let p: serde_json::Value = serde_json::from_str(&params).unwrap();
        assert_eq!(p["trust_tiers"], serde_json::json!(["user_stated"]));
        assert_eq!(p["entity_types"], serde_json::json!(["person"]));

        // since_days clamps as_of into the window (it was 1ms after epoch).
        //
        // The bound is taken BEFORE the call. `apply_memory_grant` computes its
        // floor from its own `now_ms()`, so recomputing the threshold afterwards
        // makes it strictly tighter than the value under test and the assertion
        // fails as soon as a single millisecond elapses between the two — which
        // it does whenever the machine is loaded, e.g. a full parallel test run.
        let before = super::now_ms();
        let params = super::apply_memory_grant(&gate, "facts", r#"{"as_of":1}"#).unwrap();
        let p: serde_json::Value = serde_json::from_str(&params).unwrap();
        let as_of = p["as_of"].as_i64().unwrap();
        assert!(as_of >= before - 30 * super::DAY_MS, "as_of {as_of} outside the window");

        // and a digest window's since_ts is clamped the same way, until_ts capped
        // to now.
        let before = super::now_ms();
        let params = super::apply_memory_grant(
            &gate,
            "digest",
            r#"{"since_ts":1,"until_ts":99999999999999}"#,
        )
        .unwrap();
        let p: serde_json::Value = serde_json::from_str(&params).unwrap();
        assert!(p["since_ts"].as_i64().unwrap() >= before - 30 * super::DAY_MS);
        assert!(p["until_ts"].as_i64().unwrap() <= super::now_ms());

        // End-to-end: the forced filters are what the command layer runs.
        let out = super::route_memory(
            "/memory/query",
            r#"{"mode":"facts","params":{"subject":"Amos","trust_tiers":["api"]}}"#,
            caller,
        )
        .unwrap();
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["ok"], true);
        assert!(v["facts"].is_array());
    }

    /// Build a gate without touching HOME or the audit ledger, so grant-logic
    /// tests stay independent of the process-global ledger handle.
    fn gate_with(grant: crate::even_agents::policy::MemoryGrant) -> super::MemoryGate {
        super::MemoryGate {
            install_id: "i".into(),
            package_id: "p".into(),
            version: "1".into(),
            digest: "d".into(),
            grant,
        }
    }

    #[test]
    fn terminal_access_is_off_until_the_user_opens_it() {
        let _env = crate::test_env_lock();
        let _dir = sandbox();
        // A plain terminal (no agent identity) is refused by default...
        let err = super::route_memory("/memory/query", r#"{"mode":"facts","params":{}}"#, &super::Caller::Untagged)
            .expect_err("terminal access must be closed by default");
        assert!(err.contains("terminal access"), "the error must say how to open it: {err}");

        // ...and opens when the user says so, read-only.
        crate::memory::memory_settings_set("terminal_access".into(), serde_json::json!(true))
            .unwrap();
        let ok = super::route_memory("/memory/query", r#"{"mode":"facts","params":{}}"#, &super::Caller::Untagged);
        assert!(ok.is_ok(), "terminal reads must work once opened: {ok:?}");
        let denied = super::route_memory("/memory/fact/delete", r#"{"id":"f1"}"#, &super::Caller::Untagged)
            .expect_err("writes stay refused for terminal callers");
        assert!(denied.contains("not granted") || denied.contains("write"), "{denied}");
    }

    #[test]
    fn an_empty_memory_grant_grants_nothing() {
        // `"capabilities": {"memory": {}}` is the least-effort declaration; it
        // must be the WEAKEST, not the strongest.
        let gate = gate_with(crate::even_agents::policy::MemoryGrant::default());
        for mode in ["facts", "grep", "semantic", "hops", "digest"] {
            let out = super::apply_memory_grant(&gate, mode, "{}");
            assert!(out.is_err(), "mode {mode} must be refused by an empty grant");
        }
    }

    #[test]
    fn modes_that_cannot_honor_a_restriction_are_refused_not_ignored() {
        // grep/semantic return raw episodes and hops walks entities, so none of
        // them can apply a trust_tier restriction. Silently ignoring it would
        // hand a narrowly-granted agent the whole episodic log.
        let gate = gate_with(crate::even_agents::policy::MemoryGrant {
            modes: vec!["facts".into(), "grep".into(), "semantic".into(), "hops".into()],
            trust_tiers: vec!["user_stated".into()],
            ..Default::default()
        });
        for mode in ["grep", "semantic", "hops"] {
            let err = super::apply_memory_grant(&gate, mode, "{}")
                .expect_err("restricted grant must refuse unenforceable modes");
            assert!(err.contains("cannot honor"), "unexpected error: {err}");
        }
        // facts CAN honor it, so it still runs, with the filter forced in.
        let out = super::apply_memory_grant(&gate, "facts", "{}").unwrap();
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["trust_tiers"], serde_json::json!(["user_stated"]));
    }

    #[test]
    fn since_days_forces_a_lower_bound_even_when_the_caller_omits_it() {
        let _env = crate::test_env_lock();
        let _dir = sandbox();
        let grant = crate::even_agents::policy::MemoryGrant {
            modes: vec!["facts".into()],
            since_days: Some(7),
            ..Default::default()
        };
        let gate = gate_with(grant);
        // Caller supplies no time bounds at all.
        let out = super::apply_memory_grant(&gate, "facts", "{}").unwrap();
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        let since = v["since"].as_i64().expect("a lower bound must be forced");
        let expected = super::now_ms() - 7 * super::DAY_MS;
        assert!((since - expected).abs() < 5_000, "since={since} expected~{expected}");

        // And a caller cannot widen it by asking for older history.
        let out = super::apply_memory_grant(&gate, "facts", r#"{"since":0}"#).unwrap();
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert!(v["since"].as_i64().unwrap() >= expected - 5_000, "caller must not widen the window");
    }

    #[test]
    fn allowed_memory_read_writes_an_audit_entry() {
        let _env = crate::test_env_lock(); // serialize HOME mutation across tests
        let _dir = sandbox();
        install_with_memory(Some(crate::even_agents::policy::MemoryGrant {
            modes: vec!["facts".into()],
            ..Default::default()
        }));
        let caller = &super::Caller::Agent("mem-test".into());

        let out = super::route_memory(
            "/memory/query",
            r#"{"mode":"facts","params":{"subject":"Amos"}}"#,
            caller,
        )
        .unwrap();
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v["ok"], true);

        // The ledger tail carries a memory_read entry naming the agent, mode and
        // row count — never the fact contents.
        use crate::even_agents::audit::{EntryKind, LedgerDecision};
        // Read through the SAME process-global handle the writer used: it is a
        // OnceLock bound to whichever sandbox initialized it first, so opening a
        // fresh Ledger at this test's own path can look at the wrong file.
        let l = crate::even_agents::audit::ledger().expect("ledger");
        let rows = l.tail(50);
        let e = rows
            .iter()
            .find(|e| matches!(&e.kind, EntryKind::MemoryRead { mode, .. } if mode == "facts"))
            .expect("a memory_read entry for the facts mode");
        assert_eq!(e.install_id.as_deref(), Some("mem-test"));
        assert_eq!(e.package_id.as_deref(), Some("acme/mem"));
        let row_count = match &e.kind {
            EntryKind::MemoryRead { rows, .. } => *rows,
            _ => unreachable!(),
        };
        assert_eq!(row_count, 0); // empty sandbox DB
        assert_eq!(e.decision, Some(LedgerDecision::Allowed));
    }

    // ---- WP16 (B2): agent identity is authenticated, not asserted ----

    #[test]
    fn the_install_id_alone_no_longer_identifies_an_agent() {
        let _env = crate::test_env_lock();
        let _dir = sandbox();
        install_with_memory(Some(crate::even_agents::policy::MemoryGrant {
            modes: vec!["facts".into()],
            ..Default::default()
        }));

        // What any local process could send before WP16: the install id, read
        // out of a world-readable install.json. It buys nothing now.
        let caller = super::resolve_caller(None, Some("mem-test"));
        assert_eq!(caller, super::Caller::Legacy);
        let e = super::route_memory("/memory/query", r#"{"mode":"facts","params":{}}"#, &caller)
            .expect_err("an install id is not a credential");
        assert!(e.contains("not a secret"), "the error must say why: {e}");
        assert!(e.contains("start it again") || e.contains("Start"), "and what to do: {e}");

        // Same for the `?agent=` query fallback, which is the same claim.
        assert_eq!(super::resolve_caller(None, Some("  mem-test  ")), super::Caller::Legacy);
    }

    #[test]
    fn a_live_token_resolves_to_its_install_and_its_grant() {
        let _env = crate::test_env_lock();
        let _dir = sandbox();
        install_with_memory(Some(crate::even_agents::policy::MemoryGrant {
            modes: vec!["facts".into()],
            ..Default::default()
        }));
        let run = crate::even_agents::run_tokens::mint("mem-test").unwrap();

        let caller = super::resolve_caller(Some(run.value()), None);
        assert_eq!(caller, super::Caller::Agent("mem-test".into()));

        // It resolves to THAT install's grant, not a blanket one.
        let gate = super::resolve_memory_gate(&caller).unwrap();
        assert_eq!(gate.install_id, "mem-test");
        assert_eq!(gate.package_id, "acme/mem");
        assert_eq!(gate.grant.modes, vec!["facts".to_string()]);
        assert!(
            super::route_memory("/memory/query", r#"{"mode":"facts","params":{}}"#, &caller).is_ok()
        );
        // ...and the grant still binds: an un-granted mode is refused.
        assert!(super::route_memory(
            "/memory/query",
            r#"{"mode":"grep","params":{"query":"x"}}"#,
            &caller
        )
        .is_err());

        // A token minted for one install cannot borrow another's grant: it
        // resolves to its own install id, which has no record here.
        let other = crate::even_agents::run_tokens::mint("someone-else").unwrap();
        let caller = super::resolve_caller(Some(other.value()), Some("mem-test"));
        assert_eq!(caller, super::Caller::Agent("someone-else".into()));
        assert!(super::route_memory("/memory/status", "", &caller).is_err());
    }

    #[test]
    fn a_token_that_was_never_minted_is_refused() {
        let _env = crate::test_env_lock();
        let _dir = sandbox();
        install_with_memory(Some(crate::even_agents::policy::MemoryGrant {
            modes: vec!["facts".into()],
            ..Default::default()
        }));
        // 32 bytes of the right shape, guessed. Presenting it with the correct
        // install id does not help.
        let forged = "f".repeat(64);
        let caller = super::resolve_caller(Some(&forged), Some("mem-test"));
        assert_eq!(caller, super::Caller::Stale);
        let e = super::route_memory("/memory/query", r#"{"mode":"facts","params":{}}"#, &caller)
            .expect_err("a token Even never issued must be refused");
        assert!(!e.contains(&forged), "the error must not echo the token: {e}");
    }

    #[test]
    fn a_token_whose_run_has_ended_is_refused() {
        let _env = crate::test_env_lock();
        let _dir = sandbox();
        install_with_memory(Some(crate::even_agents::policy::MemoryGrant {
            modes: vec!["facts".into()],
            ..Default::default()
        }));
        let run = crate::even_agents::run_tokens::mint("mem-test").unwrap();
        let token = run.value().to_string();
        assert!(super::route_memory(
            "/memory/query",
            r#"{"mode":"facts","params":{}}"#,
            &super::resolve_caller(Some(&token), None)
        )
        .is_ok());

        // The run ends (the chat turn finished, or the agent was stopped).
        drop(run);
        let caller = super::resolve_caller(Some(&token), None);
        assert_eq!(caller, super::Caller::Stale);
        let e = super::route_memory("/memory/query", r#"{"mode":"facts","params":{}}"#, &caller)
            .expect_err("a token outliving its run must not authenticate");
        assert!(e.contains("has ended"), "{e}");
    }

    #[test]
    fn a_dead_token_does_not_fall_back_to_terminal_access() {
        let _env = crate::test_env_lock();
        let _dir = sandbox();
        crate::memory::memory_settings_set("terminal_access".into(), serde_json::json!(true))
            .unwrap();

        // Untagged callers read (the user opened that door)...
        assert!(super::route_memory(
            "/memory/query",
            r#"{"mode":"facts","params":{}}"#,
            &super::Caller::Untagged
        )
        .is_ok());
        // ...but a caller presenting a credential that failed is refused
        // outright, rather than quietly downgraded to the terminal grant.
        let caller = super::resolve_caller(Some(&"a".repeat(64)), None);
        assert!(super::route_memory("/memory/query", r#"{"mode":"facts","params":{}}"#, &caller)
            .is_err());
    }

    #[test]
    fn terminal_access_still_gates_callers_with_no_token() {
        let _env = crate::test_env_lock();
        let _dir = sandbox();
        // No token at all, terminal access off → refused.
        for caller in [super::Caller::Untagged, super::Caller::Legacy] {
            let e = super::route_memory("/memory/query", r#"{"mode":"facts","params":{}}"#, &caller)
                .expect_err("closed by default");
            assert!(e.contains("grant"), "{e}");
        }
        // On → the read-only terminal grant, for both.
        crate::memory::memory_settings_set("terminal_access".into(), serde_json::json!(true))
            .unwrap();
        for caller in [super::Caller::Untagged, super::Caller::Legacy] {
            let gate = super::resolve_memory_gate(&caller).unwrap();
            assert_eq!(gate.install_id, "terminal");
            assert!(super::route_memory(
                "/memory/query",
                r#"{"mode":"facts","params":{}}"#,
                &caller
            )
            .is_ok());
        }
    }

    #[test]
    fn no_token_ever_reaches_an_audit_entry_or_an_error() {
        let _env = crate::test_env_lock();
        let _dir = sandbox();
        install_with_memory(Some(crate::even_agents::policy::MemoryGrant {
            modes: vec!["facts".into()],
            ..Default::default()
        }));
        let run = crate::even_agents::run_tokens::mint("mem-test").unwrap();
        let token = run.value().to_string();
        let caller = super::resolve_caller(Some(&token), None);

        // An allowed read, a denied mode, and a refused identity: every path
        // that writes a ledger entry or returns an error.
        super::route_memory("/memory/query", r#"{"mode":"facts","params":{}}"#, &caller).unwrap();
        let denied = super::route_memory(
            "/memory/query",
            r#"{"mode":"grep","params":{"query":"x"}}"#,
            &caller,
        )
        .unwrap_err();
        assert!(!denied.contains(&token), "denial echoed the token: {denied}");
        drop(run);
        // Re-resolved, as a real request would be: the same token, now dead.
        let stale = super::route_memory(
            "/memory/query",
            r#"{"mode":"facts","params":{}}"#,
            &super::resolve_caller(Some(&token), None),
        )
        .unwrap_err();
        assert!(!stale.contains(&token), "refusal echoed the token: {stale}");

        // The ledger names the install, never the credential.
        let l = crate::even_agents::audit::ledger().expect("ledger");
        for e in l.tail(50) {
            let line = serde_json::to_string(&e).unwrap_or_default();
            assert!(!line.contains(&token), "the audit ledger carries a token: {line}");
        }
    }
}
