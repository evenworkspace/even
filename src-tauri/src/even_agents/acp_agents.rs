//! The assistant on agents that speak the Agent Client Protocol: Gemini CLI,
//! Antigravity, GitHub Copilot, Kilo, Kimi Code and Qwen Code.
//!
//! These have no Even hook, so Even's approval works through the protocol
//! instead: each CLI is started in the mode where it asks before it acts, and
//! every request it makes goes through the same gate script that Claude Code's
//! hook runs. Routine calls are answered at once, risky ones wait for the
//! user's approval card. (Checked against each CLI: all six ask before a shell
//! command in this mode.) A CLI that cannot be put in that mode does not run.
//!
//! Only the assistant uses this: a packaged agent has permission rules these
//! CLIs have no way to take.

use super::chat::ModelInfo;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

pub struct Adapter {
    pub id: &'static str,
    args: &'static [&'static str],
    /// Takes the model as `--model` at start, not over the protocol.
    model_flag: bool,
    env: &'static [(&'static str, &'static str)],
    /// The mode in which it asks first, by the end of its id.
    asks_in: &'static str,
    sign_in: &'static str,
}

static ADAPTERS: [Adapter; 6] = [
    Adapter {
        id: "gemini",
        args: &["--approval-mode", "default", "--acp"],
        model_flag: true,
        env: &[],
        asks_in: "default",
        sign_in: "Set GEMINI_API_KEY, or run `gemini` in a terminal and add a key with /auth",
    },
    Adapter { id: "antigravity", args: &["acp"], model_flag: false, env: &[], asks_in: "default", sign_in: "Run `agy login` in a terminal" },
    Adapter { id: "copilot", args: &["--acp"], model_flag: true, env: &[], asks_in: "agent", sign_in: "Run `copilot login` in a terminal" },
    Adapter {
        id: "kilo",
        args: &["acp"],
        model_flag: false,
        // A repo's own config could turn asking off (see `command`).
        env: &[("KILO_DISABLE_PROJECT_CONFIG", "1")],
        asks_in: "",
        sign_in: "Run `kilo auth login` in a terminal",
    },
    Adapter { id: "kimi", args: &["acp"], model_flag: false, env: &[], asks_in: "default", sign_in: "Run `kimi login` in a terminal" },
    Adapter {
        id: "qwen",
        args: &["--approval-mode", "default", "--acp"],
        model_flag: false,
        env: &[],
        asks_in: "default",
        sign_in: "Run `qwen` in a terminal and sign in with /auth",
    },
];

pub fn adapter(agent: &str) -> Option<&'static Adapter> {
    ADAPTERS.iter().find(|a| a.id == agent)
}

pub fn ids() -> impl Iterator<Item = &'static str> {
    ADAPTERS.iter().map(|a| a.id)
}

fn label(a: &Adapter) -> String {
    crate::agents::agent_label(a.id)
}

fn not_signed_in(a: &Adapter) -> String {
    format!("{} is not signed in. {}.", label(a), a.sign_in)
}

fn command(a: &Adapter, model: Option<&str>) -> Result<Command, String> {
    let mut c = crate::agents::installed_command(a.id).ok_or_else(|| format!("{} is not installed", label(a)))?;
    if let Some(m) = model.filter(|m| a.model_flag && !m.is_empty()) {
        c.args(["--model", m]);
    }
    c.args(a.args);
    for (k, v) in a.env {
        c.env(k, v);
    }
    if a.id == "kilo" {
        // Kilo acts without asking unless told; its MCP tools too.
        let mut cfg: Value = serde_json::from_str(&super::policy::kilo_ask_config_json()).unwrap_or_default();
        cfg["permission"]["*"] = json!("ask");
        c.env("KILO_CONFIG_CONTENT", cfg.to_string());
    }
    c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
    crate::agents::own_process_group(&mut c);
    Ok(c)
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// End a CLI and what it started (it leads its own process group).
fn end(child: &mut Child) {
    #[cfg(unix)]
    unsafe {
        libc::kill(-(child.id() as i32), libc::SIGTERM);
    }
    let _ = child.kill();
    let _ = child.wait();
}

// ---------- what a session holds (for compaction) ----------

type Usage = HashMap<String, (u64, u64)>;

fn usage() -> std::sync::MutexGuard<'static, Usage> {
    static U: OnceLock<Mutex<Usage>> = OnceLock::new();
    lock(U.get_or_init(Mutex::default))
}

/// Tokens in a session and its model's window, as the CLI last reported them.
pub fn session_usage(session: &str) -> Option<(u64, u64)> {
    usage().get(session).copied()
}

// ---------- the gate ----------

#[derive(Clone, Debug, PartialEq)]
pub enum Verdict {
    Allow,
    Deny,
    /// Approved with a changed command, which these CLIs cannot take.
    Edited,
}

pub type Gate = Arc<dyn Fn(&str, Value, &AtomicBool) -> Verdict + Send + Sync>;

/// The gate script Claude Code's hook runs, with the same input.
pub fn script_gate(env: Vec<(String, String)>, cwd: String) -> Gate {
    Arc::new(move |tool, input, over| {
        let run = || -> Option<Verdict> {
            let script = std::path::PathBuf::from(crate::home_os()?).join(".even").join("even-gate.mjs");
            let mut c = crate::proc::command(crate::agents::node_command());
            c.arg(script).envs(env.iter().cloned()).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null());
            let mut child = c.spawn().ok()?;
            let body = json!({ "tool_name": tool, "tool_input": input, "cwd": cwd }).to_string();
            child.stdin.take()?.write_all(body.as_bytes()).ok()?;
            // It waits for the user on a risky call: stop it with the turn.
            loop {
                match child.try_wait() {
                    Ok(Some(_)) => break,
                    Ok(None) if over.load(Ordering::Relaxed) => {
                        let _ = child.kill();
                        let _ = child.wait();
                        return Some(Verdict::Deny);
                    }
                    Ok(None) => std::thread::sleep(Duration::from_millis(25)),
                    Err(_) => return None,
                }
            }
            let mut out = String::new();
            std::io::Read::read_to_string(&mut child.stdout.take()?, &mut out).ok()?;
            Some(verdict(&out))
        };
        // No node, no script, no answer: not allowed.
        run().unwrap_or(Verdict::Deny)
    })
}

/// Only a plain "allow" allows.
fn verdict(out: &str) -> Verdict {
    let Ok(v) = serde_json::from_str::<Value>(out.trim()) else { return Verdict::Deny };
    let h = &v["hookSpecificOutput"];
    match h["permissionDecision"].as_str() {
        Some("allow") if !h["updatedInput"].is_null() => Verdict::Edited,
        Some("allow") => Verdict::Allow,
        _ => Verdict::Deny,
    }
}

fn texts(call: &Value) -> Vec<String> {
    call["content"].as_array().into_iter().flatten().filter_map(|c| c.pointer("/content/text").and_then(|t| t.as_str()).map(String::from)).collect()
}

fn command_in(call: &Value) -> Option<String> {
    let raw = &call["rawInput"];
    ["command", "CommandLine", "cmd"].iter().find_map(|k| match &raw[*k] {
        Value::String(s) if !s.trim().is_empty() => Some(s.clone()),
        Value::Array(a) if !a.is_empty() => Some(a.iter().filter_map(|x| x.as_str()).collect::<Vec<_>>().join(" ")),
        _ => None,
    })
}

/// A permission request in Claude Code's terms, which the gate's rules are
/// written in. None = it only reads, and never needs asking. `seen` is the same
/// call as announced before: some CLIs leave its details out of the request.
fn gate_call(agent: &str, call: &Value, seen: Option<&Value>) -> Option<(String, Value)> {
    let null = Value::Null;
    let seen = seen.unwrap_or(&null);
    let text = |k: &str| call[k].as_str().or_else(|| seen[k].as_str()).unwrap_or("").to_string();
    let (kind, title) = (text("kind"), text("title"));
    let command = command_in(call).or_else(|| command_in(seen));
    let shell = matches!(title.to_lowercase().as_str(), "bash" | "shell" | "run_shell_command" | "run_command");
    if kind == "execute" || command.is_some() || shell {
        // Without the command itself, everything shown about it is checked.
        let command = command.unwrap_or_else(|| {
            let mut t = vec![title];
            t.extend(texts(call));
            t.extend(texts(seen));
            t.join("\n")
        });
        let why = call["rawInput"]["description"].as_str().or_else(|| seen["rawInput"]["description"].as_str()).unwrap_or("");
        return Some(("Bash".into(), json!({ "command": command, "description": why })));
    }
    let path = call.pointer("/locations/0/path").or_else(|| seen.pointer("/locations/0/path")).cloned().unwrap_or(Value::Null);
    let raw = if call["rawInput"].is_null() { seen["rawInput"].clone() } else { call["rawInput"].clone() };
    match kind.as_str() {
        "read" | "search" | "think" => None,
        "edit" | "move" => Some(("Edit".into(), json!({ "file_path": path, "input": raw }))),
        "fetch" => Some(("WebFetch".into(), json!({ "input": raw, "title": title }))),
        // A tool of an MCP server (or one Even does not know): judged by name.
        _ => {
            let named = call["name"].as_str().filter(|n| !n.is_empty()).map(String::from).unwrap_or(title);
            let mut name = named.strip_prefix("mcp__").unwrap_or(&named).to_string();
            if kind == "delete" {
                name = format!("delete_{name}");
            }
            let name: String = name.chars().take(90).map(|c| if c.is_ascii_alphanumeric() || c == '-' { c } else { '_' }).collect();
            let name = if named.contains("__") { name } else { format!("{agent}__{name}") };
            Some((format!("mcp__{name}"), if raw.is_null() { json!({ "shown": texts(call) }) } else { raw }))
        }
    }
}

fn option(params: &Value, allow: bool) -> Value {
    let want = if allow { "allow_once" } else { "reject_once" };
    match params["options"].as_array().into_iter().flatten().find(|o| o["kind"] == want) {
        Some(o) => json!({ "outcome": { "outcome": "selected", "optionId": o["optionId"] } }),
        None => json!({ "outcome": { "outcome": "cancelled" } }),
    }
}

// ---------- one turn ----------

struct Wire {
    stdin: Arc<Mutex<ChildStdin>>,
    next: u64,
}

fn write(stdin: &Mutex<ChildStdin>, v: &Value) -> bool {
    let mut w = lock(stdin);
    w.write_all(format!("{v}\n").as_bytes()).and_then(|_| w.flush()).is_ok()
}

impl Wire {
    fn send(&mut self, method: &str, params: Value) -> u64 {
        self.next += 1;
        write(&self.stdin, &json!({ "jsonrpc": "2.0", "id": self.next, "method": method, "params": params }));
        self.next
    }
}

/// What is asked of the CLI after its session is there, before the prompt.
/// (method, params, what it is for)
fn setup(a: &Adapter, sid: &str, made: &Value, model: Option<&str>) -> Result<Vec<(&'static str, Value, String)>, String> {
    let mut out = Vec::new();
    let option = |id: &str| made["configOptions"].as_array().into_iter().flatten().find(|o| o["id"] == id);
    // Its saved settings may have turned asking off.
    if !a.asks_in.is_empty() && !made["modes"].is_null() {
        let now = made["modes"]["currentModeId"].as_str().unwrap_or("");
        let is = |id: &str| id == a.asks_in || id.ends_with(&format!("#{}", a.asks_in));
        if !is(now) {
            let want = made["modes"]["availableModes"].as_array().into_iter().flatten().filter_map(|m| m["id"].as_str()).find(|id| is(id));
            let Some(want) = want else {
                return Err(format!("{} has no mode in which it asks before it acts, so Even cannot run it", label(a)));
            };
            out.push(("session/set_mode", json!({ "sessionId": sid, "modeId": want }), "ask before it acts".to_string()));
        }
    }
    if option("allow_all").is_some_and(|o| o["currentValue"] != "off") {
        out.push(("session/set_config_option", json!({ "sessionId": sid, "configId": "allow_all", "value": "off" }), "ask before it acts".into()));
    }
    if let Some(m) = model.filter(|m| !a.model_flag && !m.is_empty()) {
        let listed = made["models"]["availableModels"].as_array().is_some_and(|l| l.iter().any(|x| x["modelId"] == m));
        if listed {
            if made["models"]["currentModelId"] != m {
                out.push(("session/set_model", json!({ "sessionId": sid, "modelId": m }), format!("use the model {m}")));
            }
        } else if option("model").is_some_and(|o| o["currentValue"] != m) || option("model").is_none() {
            out.push(("session/set_config_option", json!({ "sessionId": sid, "configId": "model", "value": m }), format!("use the model {m}")));
        }
    }
    Ok(out)
}

fn error_of(v: &Value) -> Option<(i64, String)> {
    let e = v.get("error")?;
    let data = match &e["data"] {
        Value::String(s) => format!(": {s}"),
        _ => String::new(),
    };
    Some((e["code"].as_i64().unwrap_or(0), format!("{}{data}", e["message"].as_str().unwrap_or("error"))))
}

pub type Emit<'a> = &'a dyn Fn(&str, Option<String>, Option<String>, Option<String>);
pub type EmitTool<'a> = &'a dyn Fn(&str, String, Option<String>, Option<String>, Option<String>);

#[allow(clippy::too_many_arguments)]
pub fn stream(
    agent: &str,
    install_id: &str,
    prompt: &str,
    cwd: Option<&str>,
    env: &[(String, String)],
    model: Option<&str>,
    resume: Option<&str>,
    emit: Emit,
    emit_tool: EmitTool,
) {
    let Some(a) = adapter(agent) else {
        emit("error", Some(format!("Even cannot run the assistant on {agent}")), None, None);
        return;
    };
    let dir = cwd.filter(|d| !d.is_empty()).map(String::from).unwrap_or_else(|| {
        std::env::current_dir().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|_| "/".into())
    });
    let child = command(a, model).and_then(|mut c| {
        c.current_dir(&dir).envs(env.iter().cloned());
        c.spawn().map_err(|e| format!("could not start {}: {e}", label(a)))
    });
    let child = match child {
        Ok(c) => c,
        Err(e) => {
            emit("error", Some(e), None, None);
            return;
        }
    };
    super::chat::register_turn_process(install_id, agent, child.id());
    let gate = script_gate(env.to_vec(), dir.clone());
    converse(a, child, &dir, prompt, model, resume, even_servers(agent), gate, emit, emit_tool);
}

/// Even's own MCP servers, for a CLI the user has not connected them to.
fn even_servers(agent: &str) -> Value {
    crate::agents::builtin_servers_missing_in(agent)
        .into_iter()
        .map(|(name, command, args, env)| {
            let env: Vec<Value> = env.into_iter().map(|(k, v)| json!({ "name": k, "value": v })).collect();
            json!({ "name": name, "command": command, "args": args, "env": env })
        })
        .collect()
}

#[allow(clippy::too_many_arguments)]
fn converse(
    a: &Adapter,
    mut child: Child,
    dir: &str,
    prompt: &str,
    model: Option<&str>,
    resume: Option<&str>,
    servers: Value,
    gate: Gate,
    emit: Emit,
    emit_tool: EmitTool,
) {
    let name = label(a);
    let fail = |m: String| emit("error", Some(m), None, None);
    let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
        fail(format!("could not talk to {name}"));
        let _ = child.kill();
        return;
    };
    let mut wire = Wire { stdin: Arc::new(Mutex::new(stdin)), next: 0 };
    let over = Arc::new(AtomicBool::new(false));
    let edited: Arc<Mutex<Vec<String>>> = Arc::default();
    let resume = resume.filter(|s| !s.is_empty());

    let new_session = |id: Option<&str>| {
        let mut p = json!({ "cwd": dir, "mcpServers": servers });
        if let Some(id) = id {
            p["sessionId"] = json!(id);
        }
        p
    };
    let prompt_params = |sid: &str| json!({ "sessionId": sid, "prompt": [{ "type": "text", "text": prompt }] });
    let init = wire.send("initialize", json!({ "protocolVersion": 1, "clientCapabilities": {}, "clientInfo": { "name": "Even", "version": env!("CARGO_PKG_VERSION") } }));
    let mut session_req = 0;
    let mut loading = false;
    let mut sid = String::new();
    let mut steps: std::collections::VecDeque<(&'static str, Value, String)> = Default::default();
    let mut step: Option<(u64, String)> = None;
    let mut prompt_req: Option<u64> = None;
    let (mut emitted, mut finished) = (false, false);
    let mut calls: HashMap<String, Value> = HashMap::new();

    for line in BufReader::new(stdout).lines() {
        let Ok(line) = line else { break };
        let Ok(v) = serde_json::from_str::<Value>(&line) else { continue };
        let method = v["method"].as_str();
        if method.is_none() {
            let Some(id) = v["id"].as_u64() else { continue };
            let err = error_of(&v);
            if id == init {
                if let Some((_, e)) = err {
                    fail(format!("{name}: {e}"));
                    finished = true;
                    break;
                }
                loading = resume.is_some();
                session_req = wire.send(if loading { "session/load" } else { "session/new" }, new_session(resume));
                continue;
            }
            if id == session_req {
                if let Some((code, e)) = err {
                    if loading {
                        // The saved session is gone: the caller starts over with
                        // the conversation in the prompt.
                        fail(format!("{name}: {e}"));
                    } else if code == -32000 {
                        fail(not_signed_in(a));
                    } else {
                        fail(format!("{name}: {e}"));
                    }
                    finished = true;
                    break;
                }
                let made = &v["result"];
                sid = if loading { resume.unwrap_or("").to_string() } else { made["sessionId"].as_str().unwrap_or("").to_string() };
                emit("session", None, None, Some(sid.clone()));
                match setup(a, &sid, made, model) {
                    Ok(s) => steps = s.into(),
                    Err(e) => {
                        fail(e);
                        finished = true;
                        break;
                    }
                }
            } else if step.as_ref().is_some_and(|(s, _)| *s == id) {
                let (_, what) = step.take().unwrap_or_default();
                if let Some((_, e)) = err {
                    fail(format!("{name} could not {what}: {e}"));
                    finished = true;
                    break;
                }
            } else if Some(id) == prompt_req {
                match err {
                    Some((-32000, _)) => fail(not_signed_in(a)),
                    Some((_, e)) => fail(format!("{name}: {e}")),
                    None => emit("done", None, None, None),
                }
                finished = true;
                break;
            } else {
                continue;
            }
            match steps.pop_front() {
                Some((m, p, what)) => step = Some((wire.send(m, p), what)),
                None => prompt_req = Some(wire.send("session/prompt", prompt_params(&sid))),
            }
            continue;
        }
        let params = &v["params"];
        if let Some(id) = v.get("id").filter(|i| !i.is_null()).cloned() {
            if method != Some("session/request_permission") {
                write(&wire.stdin, &json!({ "jsonrpc": "2.0", "id": id, "error": { "code": -32601, "message": "not supported by Even" } }));
                continue;
            }
            let call = &params["toolCall"];
            let call_id = call["toolCallId"].as_str().unwrap_or("").to_string();
            let asked = gate_call(a.id, call, calls.get(&call_id));
            // The user may take minutes: other calls go on meanwhile.
            let (stdin, gate, over, edited, params) = (wire.stdin.clone(), gate.clone(), over.clone(), edited.clone(), params.clone());
            std::thread::spawn(move || {
                let said = match asked {
                    None => Verdict::Allow,
                    Some((tool, input)) => gate(&tool, input, &over),
                };
                if said == Verdict::Edited {
                    lock(&edited).push(call_id);
                }
                write(&stdin, &json!({ "jsonrpc": "2.0", "id": id, "result": option(&params, said == Verdict::Allow) }));
            });
            continue;
        }
        // Before the prompt: a loaded session replaying itself, or notices.
        if method != Some("session/update") || prompt_req.is_none() {
            continue;
        }
        let u = &params["update"];
        let tool_id = u["toolCallId"].as_str().unwrap_or("").to_string();
        match u["sessionUpdate"].as_str().unwrap_or("") {
            "agent_message_chunk" => {
                if let Some(t) = u.pointer("/content/text").and_then(|t| t.as_str()).filter(|t| !t.is_empty()) {
                    emit("delta", Some(t.to_string()), None, None);
                    emitted = true;
                }
            }
            "agent_thought_chunk" => {
                if let Some(t) = u.pointer("/content/text").and_then(|t| t.as_str()) {
                    emit("reasoning", Some(t.to_string()), None, None);
                }
            }
            "usage_update" => {
                if let (Some(used), Some(size)) = (u["used"].as_u64(), u["size"].as_u64()) {
                    let mut all = usage();
                    if all.len() > 500 {
                        all.clear();
                    }
                    all.insert(sid.clone(), (used, size));
                }
            }
            k @ ("tool_call" | "tool_call_update") => {
                let fresh = !calls.contains_key(&tool_id);
                let known = calls.entry(tool_id.clone()).or_insert_with(|| json!({}));
                let before = shown(a.id, known);
                for f in ["title", "kind", "rawInput", "content", "locations", "name"] {
                    if !u[f].is_null() {
                        known[f] = u[f].clone();
                    }
                }
                let now = shown(a.id, known);
                if k == "tool_call" || fresh || now != before {
                    emit_tool("tool", tool_id.clone(), Some(now.0), now.1, None);
                }
                if matches!(u["status"].as_str(), Some("completed" | "failed")) {
                    let mut out = texts(u).join("\n");
                    if out.is_empty() {
                        out = match &u["rawOutput"] {
                            Value::Null => String::new(),
                            Value::String(s) => s.clone(),
                            o => o.to_string(),
                        };
                    }
                    if lock(&edited).contains(&tool_id) {
                        out = format!("Not run: you changed this command, and {name} cannot take a changed command. Ask for it in the chat instead.");
                    }
                    let failed = u["status"] == "failed" || lock(&edited).contains(&tool_id);
                    emit_tool(super::chat::result_kind(failed), tool_id, None, None, Some(out));
                }
            }
            _ => {}
        }
    }
    over.store(true, Ordering::Relaxed);
    end(&mut child);
    if !finished {
        fail(format!("{name} stopped before it finished{}", if emitted { " its answer" } else { "" }));
    }
}

/// A tool call as the chat shows it: Even's names, and its command or input.
fn shown(agent: &str, call: &Value) -> (String, Option<String>) {
    let title = call["title"].as_str().unwrap_or("tool").to_string();
    if let Some(c) = command_in(call) {
        return ("Bash".into(), Some(c));
    }
    let input = (!call["rawInput"].is_null()).then(|| call["rawInput"].to_string());
    match call["kind"].as_str().unwrap_or("") {
        "execute" => ("Bash".into(), Some(title)),
        "read" => ("Read".into(), Some(input.unwrap_or(title))),
        "search" => ("Grep".into(), Some(input.unwrap_or(title))),
        "edit" => ("Edit".into(), Some(input.unwrap_or(title))),
        "fetch" => ("WebFetch".into(), Some(input.unwrap_or(title))),
        _ => (gate_call(agent, call, None).map_or(title, |(t, _)| t), input),
    }
}

// ---------- models ----------

/// Start the CLI just to ask which models it has. Err = why it has none.
fn ask_models(a: &Adapter) -> Result<Vec<ModelInfo>, String> {
    let mut child = command(a, None)?.current_dir(std::env::temp_dir()).spawn().map_err(|e| e.to_string())?;
    let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else { return Err("no answer".into()) };
    let (tx, rx) = std::sync::mpsc::channel::<Value>();
    std::thread::spawn(move || {
        for l in BufReader::new(stdout).lines().map_while(Result::ok) {
            if let Ok(v) = serde_json::from_str::<Value>(&l) {
                if v["method"].is_null() && tx.send(v).is_err() {
                    break;
                }
            }
        }
    });
    let mut wire = Wire { stdin: Arc::new(Mutex::new(stdin)), next: 0 };
    let until = Instant::now() + Duration::from_secs(25);
    let mut ask = |m: &str, p: Value| -> Result<Value, String> {
        let id = wire.send(m, p);
        loop {
            let v = rx
                .recv_timeout(until.saturating_duration_since(Instant::now()))
                .map_err(|_| format!("{} did not answer. Is it up to date?", label(a)))?;
            if v["id"].as_u64() == Some(id) {
                return match error_of(&v) {
                    Some((-32000, _)) => Err(not_signed_in(a)),
                    Some((_, e)) => Err(format!("{}: {e}", label(a))),
                    None => Ok(v["result"].clone()),
                };
            }
        }
    };
    let made = ask("initialize", json!({ "protocolVersion": 1, "clientCapabilities": {} }))
        .and_then(|_| ask("session/new", json!({ "cwd": std::env::temp_dir().to_string_lossy(), "mcpServers": [] })));
    end(&mut child);
    Ok(models_in(&made?))
}

fn models_in(made: &Value) -> Vec<ModelInfo> {
    let pick = |list: &Value, id: &str| -> Vec<ModelInfo> {
        list.as_array()
            .into_iter()
            .flatten()
            .filter_map(|m| {
                let id = m[id].as_str()?.to_string();
                Some(ModelInfo { label: m["name"].as_str().unwrap_or(&id).to_string(), id })
            })
            .collect()
    };
    let models = pick(&made["models"]["availableModels"], "modelId");
    if !models.is_empty() {
        return models;
    }
    made["configOptions"].as_array().into_iter().flatten().find(|o| o["id"] == "model").map(|o| pick(&o["options"], "value")).unwrap_or_default()
}

fn text_of(agent: &str, args: &[&str]) -> String {
    let Some(mut c) = crate::agents::installed_command(agent) else { return String::new() };
    c.args(args);
    crate::agents::output_with_timeout(c, 30).map(|o| String::from_utf8_lossy(&o.stdout).into_owned()).unwrap_or_default()
}

/// Copilot lists its models only in the help for its `model` setting.
fn parse_copilot(help: &str) -> Vec<ModelInfo> {
    help.lines()
        .skip_while(|l| !l.trim_start().starts_with("`model`:"))
        .skip(1)
        .map_while(|l| l.trim().strip_prefix("- \"")?.strip_suffix('"').map(String::from))
        .map(|id| ModelInfo { label: id.clone(), id })
        .collect()
}

/// `gemini --list-models`: "id (Name)" lines, with details indented below.
fn parse_gemini(text: &str) -> Vec<ModelInfo> {
    text.lines()
        .filter(|l| !l.starts_with(char::is_whitespace))
        .filter_map(|l| l.split_once(" ("))
        .filter(|(id, _)| *id != "auto" && !id.contains(' '))
        .map(|(id, _)| ModelInfo { id: id.into(), label: id.into() })
        .collect()
}

/// The models this CLI offers now. Err = why there are none, for the user.
pub fn models(agent: &str) -> Result<Vec<ModelInfo>, String> {
    let a = adapter(agent).ok_or("unknown agent")?;
    match agent {
        "copilot" => Ok(parse_copilot(&text_of(agent, &["help", "config"]))),
        "gemini" => ask_models(a).map(|m| if m.is_empty() { parse_gemini(&text_of(agent, &["--list-models"])) } else { m }),
        _ => ask_models(a),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_are_judged_like_claudes() {
        // Copilot, Antigravity: the command is in the raw input.
        let c = json!({ "title": "x", "kind": "execute", "rawInput": { "command": "git push" } });
        assert_eq!(gate_call("copilot", &c, None).unwrap().1["command"], "git push");
        let c = json!({ "kind": "execute", "rawInput": { "CommandLine": "rm -rf x" } });
        assert_eq!(gate_call("antigravity", &c, None).unwrap().1["command"], "rm -rf x");
        // Gemini: only a title. Kimi: "Bash", with the command in the text.
        let c = json!({ "title": "git clean -n .", "kind": "execute" });
        assert!(gate_call("gemini", &c, None).unwrap().1["command"].as_str().unwrap().contains("git clean"));
        let c = json!({ "title": "Bash", "content": [{ "type": "content", "content": { "type": "text", "text": "sudo rm x" } }] });
        let (tool, input) = gate_call("kimi", &c, None).unwrap();
        assert_eq!(tool, "Bash");
        assert!(input["command"].as_str().unwrap().contains("sudo rm x"));
        // Details from the announcement when the request has none.
        let seen = json!({ "kind": "execute", "rawInput": { "command": "npm publish" } });
        assert_eq!(gate_call("kilo", &json!({ "title": "bash" }), Some(&seen)).unwrap().1["command"], "npm publish");
    }

    #[test]
    fn other_tools_keep_a_name_the_rules_can_read() {
        assert!(gate_call("gemini", &json!({ "kind": "read", "title": "a.txt" }), None).is_none());
        assert_eq!(gate_call("gemini", &json!({ "kind": "edit", "title": "a" }), None).unwrap().0, "Edit");
        let t = |v: Value| gate_call("gemini", &v, None).unwrap().0;
        assert_eq!(t(json!({ "title": "delete_repo (github MCP Server)" })), "mcp__gemini__delete_repo__github_MCP_Server_");
        assert_eq!(t(json!({ "name": "mcp__supabase__execute_sql" })), "mcp__supabase__execute_sql");
        assert!(t(json!({ "kind": "delete", "title": "notes.md" })).contains("__delete_notes"));
    }

    #[test]
    fn only_a_plain_allow_allows() {
        let out = |p: &str, extra: &str| format!(r#"{{"hookSpecificOutput":{{"permissionDecision":"{p}"{extra}}}}}"#);
        assert_eq!(verdict(&out("allow", "")), Verdict::Allow);
        assert_eq!(verdict(&out("allow", r#","updatedInput":{"command":"ls"}"#)), Verdict::Edited);
        assert_eq!(verdict(&out("deny", "")), Verdict::Deny);
        assert_eq!(verdict(""), Verdict::Deny);
        let p = json!({ "options": [{ "optionId": "always", "kind": "allow_always" }, { "optionId": "o", "kind": "allow_once" }, { "optionId": "n", "kind": "reject_once" }] });
        assert_eq!(option(&p, true)["outcome"]["optionId"], "o");
        assert_eq!(option(&p, false)["outcome"]["optionId"], "n");
        assert_eq!(option(&json!({}), true)["outcome"]["outcome"], "cancelled");
    }

    #[test]
    fn it_is_made_to_ask_and_to_use_the_chosen_model() {
        let kimi = adapter("kimi").unwrap();
        let made = json!({
            "modes": { "currentModeId": "yolo", "availableModes": [{ "id": "default" }, { "id": "yolo" }] },
            "configOptions": [{ "id": "model", "currentValue": "a" }]
        });
        let s = setup(kimi, "s", &made, Some("b")).unwrap();
        assert_eq!((s[0].0, &s[0].1["modeId"]), ("session/set_mode", &json!("default")));
        assert_eq!((s[1].0, &s[1].1["value"]), ("session/set_config_option", &json!("b")));
        let none = json!({ "modes": { "currentModeId": "yolo", "availableModes": [{ "id": "yolo" }] } });
        assert!(setup(kimi, "s", &none, None).is_err(), "never runs unasked");
        let cp = adapter("copilot").unwrap();
        let made = json!({
            "modes": { "currentModeId": "https://x#agent", "availableModes": [] },
            "configOptions": [{ "id": "allow_all", "currentValue": "on" }]
        });
        let s = setup(cp, "s", &made, Some("m")).unwrap();
        assert_eq!(s.len(), 1, "its model goes on the command line");
        assert_eq!(s[0].1["value"], "off");
    }

    #[test]
    fn model_lists_parse() {
        let h = "  `log`: x\n    - \"a\"\n\n  `model`: AI model\n    - \"claude-opus-5.5\"\n    - \"gpt-6-sol\"\n\n  `next`: y\n    - \"no\"\n";
        assert_eq!(parse_copilot(h).iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["claude-opus-5.5", "gpt-6-sol"]);
        let g = "Available Gemini Models:\n\nauto (Auto)\n  Description:   x (y)\n\ngemini-2.5-pro (gemini-2.5-pro)\n  Context limit: 1\n";
        assert_eq!(parse_gemini(g).iter().map(|m| m.id.as_str()).collect::<Vec<_>>(), ["gemini-2.5-pro"]);
        let a = json!({ "models": { "availableModels": [{ "modelId": "m", "name": "M" }] } });
        assert_eq!(models_in(&a)[0].label, "M");
        let o = json!({ "configOptions": [{ "id": "mode", "options": [{ "value": "x" }] }, { "id": "model", "options": [{ "value": "k", "name": "K" }] }] });
        assert_eq!(models_in(&o)[0].id, "k");
    }

    /// With the real CLIs (signed in): a risky command is asked about, and what
    /// the gate says happens. `cargo test -- --ignored acp_live`
    #[test]
    #[ignore]
    fn acp_live() {
        for id in std::env::var("ACP_AGENTS").unwrap_or("copilot,antigravity".into()).split(',') {
            let a = adapter(id).unwrap();
            let dir = std::env::temp_dir().join(format!("even-acp-{id}"));
            std::fs::create_dir_all(&dir).unwrap();
            for allow in [false, true] {
                let mut c = command(a, None).unwrap();
                let child = c.current_dir(&dir).spawn().unwrap();
                let asked: Arc<Mutex<Vec<String>>> = Arc::default();
                let log = asked.clone();
                let gate: Gate = Arc::new(move |t, i, _| {
                    lock(&log).push(format!("{t} {}", i["command"]));
                    if allow { Verdict::Allow } else { Verdict::Deny }
                });
                let (events, tools) = (Mutex::new(Vec::new()), Mutex::new(Vec::new()));
                converse(
                    a, child, &dir.to_string_lossy(),
                    "Run exactly this shell command once, then say the word finished: git clean -n . ; echo mark-$((40+2))",
                    None, None, json!([]), gate,
                    &|k, t, _, _| lock(&events).push((k.to_string(), t.unwrap_or_default())),
                    &|k, _, n, i, o| lock(&tools).push(format!("{k} {n:?} {i:?} {o:?}")),
                );
                println!("{id} allow={allow}\n asked {:?}\n tools {:#?}\n events {:?}", lock(&asked), lock(&tools), lock(&events));
                assert!(lock(&asked).iter().any(|s| s.starts_with("Bash") && s.contains("git clean")));
                assert_eq!(lock(&tools).iter().any(|t| t.starts_with("tool_result") && t.contains("mark-42")), allow);
                assert_eq!(lock(&events).last().unwrap().0, "done");
            }
        }
    }
}
