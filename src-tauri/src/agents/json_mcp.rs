//! MCP config for the agents that keep their servers in a JSON file: Antigravity,
//! Copilot, Kilo, Cursor, Amp, Kimi Code and Qwen Code.
//!
//! They differ only in file, key and field names, so one reader and one writer
//! serve all seven. Checked against the real CLIs (a local MCP server saw each
//! of them connect) unless marked "docs":
//!
//! | agent       | file                                | key              | hosted field              | secret header          |
//! |-------------|-------------------------------------|------------------|---------------------------|------------------------|
//! | antigravity | ~/.gemini/config/mcp_config.json    | `mcpServers`     | `serverUrl`               | not possible, refused  |
//! | copilot     | ~/.copilot/mcp-config.json          | `mcpServers`     | `type:"http"`, `url`      | `${VAR}`               |
//! | kilo        | ~/.config/kilo/kilo.json(c)         | `mcp`            | `type:"remote"`, `url`    | `{env:VAR}`            |
//! | cursor      | ~/.cursor/mcp.json                  | `mcpServers`     | `url`                     | `${env:VAR}`           |
//! | amp         | ~/.config/amp/settings.json(c)      | `amp.mcpServers` | `url`                     | `${VAR}` (docs)        |
//! | kimi        | ~/.kimi-code/mcp.json               | `mcpServers`     | `url`                     | `bearerTokenEnvVar`    |
//! | qwen        | ~/.qwen/settings.json               | `mcpServers`     | `httpUrl`                 | `${VAR}`               |
//!
//! Edits go through a JSONC syntax tree, so comments, key order and the user's
//! other servers survive. A file that doesn't parse is refused, never rewritten.

use super::*;
use jsonc_parser::cst::{CstInputValue, CstRootNode};
use jsonc_parser::ParseOptions;

/// How an agent lets a header value point at an environment variable.
#[derive(Clone, Copy, PartialEq)]
enum EnvRef {
    /// `${VAR}`
    Dollar,
    /// `${env:VAR}`
    DollarEnv,
    /// `{env:VAR}`
    BraceEnv,
    /// No expansion, but `bearerTokenEnvVar` names the variable that holds the
    /// token for an `Authorization: Bearer` header.
    BearerField,
    /// No way to do it: a secret header has to be refused.
    Unsupported,
}

struct JsonMcp {
    /// Candidate files, in the order to prefer them when none has the server.
    files: Vec<PathBuf>,
    /// Top-level key holding the servers object.
    key: &'static str,
    env_ref: EnvRef,
}

fn json_mcp(a: Agent) -> Option<JsonMcp> {
    let dir = a.config_dir();
    let (files, key, env_ref) = match a {
        // Antigravity's MCP file is shared by its CLI and its desktop app.
        Agent::Antigravity => (
            vec![gemini_home().join("config").join("mcp_config.json")],
            "mcpServers",
            EnvRef::Unsupported,
        ),
        Agent::Copilot => (vec![dir.join("mcp-config.json")], "mcpServers", EnvRef::Dollar),
        Agent::Kilo => (
            vec![dir.join("kilo.json"), dir.join("kilo.jsonc"), dir.join("config.json")],
            "mcp",
            EnvRef::BraceEnv,
        ),
        Agent::Cursor => (vec![dir.join("mcp.json")], "mcpServers", EnvRef::DollarEnv),
        Agent::Amp => (
            vec![dir.join("settings.json"), dir.join("settings.jsonc")],
            "amp.mcpServers",
            EnvRef::Dollar,
        ),
        Agent::Kimi => (vec![dir.join("mcp.json")], "mcpServers", EnvRef::BearerField),
        Agent::Qwen => (vec![dir.join("settings.json")], "mcpServers", EnvRef::Dollar),
        Agent::Claude | Agent::Codex | Agent::Opencode | Agent::Grok | Agent::Gemini => return None,
    };
    Some(JsonMcp { files, key, env_ref })
}

/// A file's text, or "" when it is missing. Any other read error (permissions,
/// not UTF-8) is reported, so an unreadable config is never replaced.
pub(super) fn read_text(path: &Path) -> Result<String, String> {
    match fs::read_to_string(path) {
        Ok(s) => Ok(s),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(e) => Err(format!("{} couldn't be read ({e})", path.display())),
    }
}

/// Parse a config for editing. Blank files (Antigravity creates a 0-byte one)
/// count as an empty object.
fn parse_for_edit(path: &Path) -> Result<CstRootNode, String> {
    let text = read_text(path)?;
    let text = if text.trim().is_empty() { "{}\n" } else { text.as_str() };
    let refuse = || format!("{} isn't valid JSON. Fix it and try again.", path.display());
    let root = CstRootNode::parse(text, &ParseOptions::default()).map_err(|_| refuse())?;
    if root.object_value().is_none() {
        return Err(refuse());
    }
    Ok(root)
}

/// Read-only view for listing. Comments are fine; anything unreadable is empty.
fn parse_for_read(path: &Path) -> Option<serde_json::Value> {
    let text = fs::read_to_string(path).ok()?;
    CstRootNode::parse(&text, &ParseOptions::default()).ok()?.to_serde_value()
}

fn has_server(path: &Path, key: &str, name: &str) -> bool {
    parse_for_read(path)
        .and_then(|v| v.get(key)?.get(name).cloned())
        .is_some()
}

/// The agent's enabled servers, merged over its config files.
pub(super) fn read(a: Agent) -> BTreeMap<String, McpDef> {
    let mut out = BTreeMap::new();
    let Some(cfg) = json_mcp(a) else { return out };
    for file in &cfg.files {
        let Some(root) = parse_for_read(file) else { continue };
        let Some(servers) = root.get(cfg.key).and_then(|v| v.as_object()) else { continue };
        for (name, v) in servers {
            let flag = |k: &str| v.get(k).and_then(|e| e.as_bool());
            if flag("enabled") == Some(false) || flag("disabled") == Some(true) {
                continue;
            }
            if let Some(def) = read_entry(v) {
                out.insert(name.clone(), def);
            }
        }
    }
    out
}

fn read_entry(v: &serde_json::Value) -> Option<McpDef> {
    let url = ["httpUrl", "serverUrl", "url"]
        .iter()
        .find_map(|k| v.get(*k).and_then(|u| u.as_str()));
    if let Some(url) = url {
        let mut headers = json_str_map(v.get("headers"));
        if let Some(var) = v.get("bearerTokenEnvVar").and_then(|x| x.as_str()) {
            headers.insert("Authorization".into(), format!("Bearer ${{{var}}}"));
        }
        return Some(McpDef::Http { url: url.to_string(), headers });
    }
    let strings = |x: Option<&serde_json::Value>| -> Vec<String> {
        x.and_then(|a| a.as_array())
            .map(|a| a.iter().filter_map(|s| s.as_str().map(str::to_string)).collect())
            .unwrap_or_default()
    };
    // Kilo folds the command and its args into one array.
    if v.get("command").is_some_and(|c| c.is_array()) {
        let mut parts = strings(v.get("command")).into_iter();
        let command = parts.next()?;
        return Some(McpDef::stdio(command, parts.collect(), json_str_map(v.get("environment"))));
    }
    let command = v.get("command")?.as_str()?.to_string();
    Some(McpDef::stdio(command, strings(v.get("args")), json_str_map(v.get("env"))))
}

/// Header names whose value is a credential, whoever typed it.
fn is_credential_header(k: &str) -> bool {
    let k = k.to_ascii_lowercase();
    k.contains("authorization") || k.contains("token") || k.contains("cookie") || k.contains("secret")
        || k.ends_with("api-key") || k.ends_with("apikey") || k.ends_with("api_key")
}

/// A header value with every environment reference in one spelling, `${VAR}`.
/// Servers can be copied from another agent's config, and each agent writes
/// these differently.
fn normal_env_refs(v: &str) -> String {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    RE.get_or_init(|| regex::Regex::new(r"\$\{(?:env:)?([A-Za-z_][A-Za-z0-9_]*)\}|\{env:([A-Za-z_][A-Za-z0-9_]*)\}").expect("static regex"))
        .replace_all(v, "$${$1$2}")
        .into_owned()
}

/// The `headers` object, plus Kimi's `bearerTokenEnvVar` when that is the only
/// way to carry the token. A secret is written as a reference to an environment
/// variable or the whole server is refused: its value never reaches the file.
fn headers_json(
    a: Agent,
    env_ref: EnvRef,
    name: &str,
    headers: &BTreeMap<String, String>,
) -> Result<(serde_json::Map<String, serde_json::Value>, Option<String>), String> {
    let mut out = serde_json::Map::new();
    let mut bearer = None;
    for (k, v) in headers {
        let value = match header_secret_of(name, k, v)? {
            (prefix, None) => normal_env_refs(&prefix),
            (prefix, Some(_)) => format!("{prefix}${{{}}}", mcp_header_env_var(name, k)),
        };
        if !value.contains("${") {
            if is_credential_header(k) {
                return Err(format!(
                    "The {k} header is stored as plain text, so Even won't copy it to {}. Add \
                     the server again in Even and mark that header as secret.",
                    a.label()
                ));
            }
            out.insert(k.clone(), value.into());
            continue;
        }
        let refused = || {
            format!(
                "{} can't read the {k} header from an environment variable, and Even won't write \
                 the secret into its config file. Use this server with another agent.",
                a.label()
            )
        };
        let value = match env_ref {
            EnvRef::Dollar => value,
            EnvRef::DollarEnv => value.replace("${", "${env:"),
            EnvRef::BraceEnv => value.replace("${", "{env:"),
            EnvRef::BearerField => {
                let var = value
                    .strip_prefix("Bearer ${")
                    .and_then(|r| r.strip_suffix('}'))
                    .filter(|r| k.eq_ignore_ascii_case("authorization") && !r.contains(['$', '{', '}']))
                    .ok_or_else(refused)?;
                bearer = Some(var.to_string());
                continue;
            }
            EnvRef::Unsupported => return Err(refused()),
        };
        out.insert(k.clone(), value.into());
    }
    Ok((out, bearer))
}

/// The object an agent expects under `<key>.<name>`.
pub(super) fn entry(a: Agent, name: &str, def: &McpDef) -> Result<serde_json::Value, String> {
    use serde_json::json;
    let cfg = json_mcp(a).ok_or("this agent has no JSON MCP config")?;
    Ok(match def {
        McpDef::Stdio { command, args, env } => {
            if a == Agent::Kilo {
                let parts: Vec<&String> = std::iter::once(command).chain(args).collect();
                return Ok(json!({ "type": "local", "command": parts, "enabled": true, "environment": env }));
            }
            let mut o = json!({ "command": command, "args": args });
            if a == Agent::Copilot {
                o["type"] = json!("local");
                o["tools"] = json!(["*"]);
            }
            if !env.is_empty() {
                o["env"] = json!(env);
            }
            o
        }
        McpDef::Http { url, headers } => {
            validate_http_url(url)?;
            let (headers, bearer) = headers_json(a, cfg.env_ref, name, headers)?;
            let mut o = match a {
                Agent::Antigravity => json!({ "serverUrl": url }),
                Agent::Copilot => json!({ "type": "http", "url": url, "tools": ["*"] }),
                Agent::Kilo => json!({ "type": "remote", "url": url, "enabled": true }),
                Agent::Qwen => json!({ "httpUrl": url }),
                _ => json!({ "url": url }),
            };
            if !headers.is_empty() {
                o["headers"] = serde_json::Value::Object(headers);
            }
            if let Some(var) = bearer {
                o["bearerTokenEnvVar"] = json!(var);
            }
            o
        }
    })
}

fn to_cst(v: serde_json::Value) -> CstInputValue {
    use serde_json::Value;
    match v {
        Value::Null => CstInputValue::Null,
        Value::Bool(b) => CstInputValue::Bool(b),
        Value::Number(n) => CstInputValue::Number(n.to_string()),
        Value::String(s) => CstInputValue::String(s),
        Value::Array(a) => CstInputValue::Array(a.into_iter().map(to_cst).collect()),
        Value::Object(o) => CstInputValue::Object(o.into_iter().map(|(k, v)| (k, to_cst(v))).collect()),
    }
}

/// Add (or re-point) a server, keeping everything else in the file as it was.
/// Goes to the file that already defines the server, else the first existing
/// file, else the agent's default one. Idempotent.
pub(super) fn set(a: Agent, name: &str, def: &McpDef) -> Result<(), String> {
    let cfg = json_mcp(a).ok_or("this agent has no JSON MCP config")?;
    let value = to_cst(entry(a, name, def)?);
    let path = cfg
        .files
        .iter()
        .find(|f| has_server(f, cfg.key, name))
        .or_else(|| cfg.files.iter().find(|f| f.is_file()))
        .unwrap_or(&cfg.files[0]);
    let root = parse_for_edit(path)?;
    let servers = root
        .object_value_or_set()
        .object_value_or_create(cfg.key)
        .ok_or_else(|| format!("`{}` in {} isn't an object. Fix it and try again.", cfg.key, path.display()))?;
    match servers.get(name) {
        Some(prop) => prop.set_value(value),
        None => {
            servers.append(name, value);
        }
    }
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    fs::write(path, root.to_string()).map_err(|e| e.to_string())
}

/// Remove a server from every config file that defines it. Nothing is written
/// when it isn't there.
pub(super) fn remove(a: Agent, name: &str) -> Result<(), String> {
    let Some(cfg) = json_mcp(a) else { return Ok(()) };
    for path in &cfg.files {
        // The substring check keeps a broken file from blocking the removal of
        // a server it doesn't mention.
        if !read_text(path)?.contains(name) {
            continue;
        }
        let root = parse_for_edit(path)?;
        let prop = root
            .object_value()
            .and_then(|o| o.object_value(cfg.key))
            .and_then(|s| s.get(name));
        if let Some(prop) = prop {
            prop.remove();
            fs::write(path, root.to_string()).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}
