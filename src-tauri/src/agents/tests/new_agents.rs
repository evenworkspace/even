//! Antigravity, Copilot, Kilo, Cursor, Amp, Kimi Code and Qwen Code.
//! Everything runs in the sandbox HOME; no CLI is started.

use super::*;

struct Case {
    agent: Agent,
    /// A path only this CLI creates. Ends in `/` for a folder.
    marker: &'static str,
    /// A path another product creates in the same place: not an install.
    decoy: Option<&'static str>,
    config: &'static str,
    key: &'static str,
    skills: &'static str,
}

const CASES: [Case; 7] = [
    Case {
        agent: Agent::Antigravity,
        marker: ".gemini/antigravity-cli/",
        decoy: Some(".gemini/antigravity/"),
        config: ".gemini/config/mcp_config.json",
        key: "mcpServers",
        skills: ".gemini/antigravity-cli/skills",
    },
    Case {
        agent: Agent::Copilot,
        marker: ".copilot/config.json",
        decoy: Some(".copilot/ide/"),
        config: ".copilot/mcp-config.json",
        key: "mcpServers",
        skills: ".copilot/skills",
    },
    Case {
        agent: Agent::Kilo,
        marker: ".local/share/kilo/",
        decoy: Some(".config/opencode/"),
        config: ".config/kilo/kilo.json",
        key: "mcp",
        skills: ".config/kilo/skills",
    },
    Case {
        agent: Agent::Cursor,
        marker: ".cursor/cli-config.json",
        decoy: Some(".cursor/extensions/"),
        config: ".cursor/mcp.json",
        key: "mcpServers",
        skills: ".cursor/skills",
    },
    Case {
        agent: Agent::Amp,
        marker: ".config/amp/settings.json",
        decoy: Some(".config/amp/themes/"),
        config: ".config/amp/settings.json",
        key: "amp.mcpServers",
        skills: ".config/amp/skills",
    },
    Case {
        agent: Agent::Kimi,
        marker: ".kimi-code/",
        decoy: Some(".kimi/"),
        config: ".kimi-code/mcp.json",
        key: "mcpServers",
        skills: ".kimi-code/skills",
    },
    Case {
        agent: Agent::Qwen,
        marker: ".qwen/",
        decoy: None,
        config: ".qwen/settings.json",
        key: "mcpServers",
        skills: ".qwen/skills",
    },
];

fn make(home: &Path, rel: &str) {
    let p = home.join(rel);
    if rel.ends_with('/') {
        fs::create_dir_all(p).unwrap();
    } else {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, "").unwrap();
    }
}

/// Every file and folder under `dir`, to prove nothing was created.
fn tree(dir: &Path) -> Vec<PathBuf> {
    let mut out = vec![];
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in fs::read_dir(&d).into_iter().flatten().flatten() {
            if e.path().is_dir() {
                stack.push(e.path());
            }
            out.push(e.path());
        }
    }
    out.sort();
    out
}

fn stdio() -> McpDef {
    McpDef::stdio(
        "node".into(),
        vec!["s.mjs".into(), "-y".into()],
        BTreeMap::from([("K".to_string(), "v".to_string())]),
    )
}

fn parsed(path: &Path) -> serde_json::Value {
    jsonc_parser::cst::CstRootNode::parse(&fs::read_to_string(path).unwrap(), &Default::default())
        .unwrap()
        .to_serde_value()
        .unwrap()
}

#[test]
fn mcp_round_trip_keeps_the_rest_of_the_file() {
    let _env = crate::test_env_lock();
    for c in CASES {
        let home = sandbox();
        make(&home, c.marker);
        let id = c.agent.key();
        let cfg = home.join(c.config);
        let mine = if c.agent == Agent::Kilo {
            r#"{ "type": "local", "command": ["x"] }"#
        } else {
            r#"{ "command": "x" }"#
        };
        fs::create_dir_all(cfg.parent().unwrap()).unwrap();
        let before = format!(
            "{{\n  // my settings\n  \"theme\": \"dark\", /* keep */\n  \"{}\": {{\n    // my own server\n    \"mine\": {mine}\n  }}\n}}\n",
            c.key
        );
        fs::write(&cfg, &before).unwrap();

        register_user_mcp("srv", stdio());
        mcp_connect_blocking("srv".into(), id.into()).unwrap();
        mcp_connect_blocking("srv".into(), id.into()).unwrap(); // an upsert, not a duplicate

        let text = fs::read_to_string(&cfg).unwrap();
        for kept in ["// my settings", "/* keep */", "// my own server"] {
            assert!(text.contains(kept), "{id} lost {kept}: {text}");
        }
        assert_eq!(text.matches("\"srv\"").count(), 1, "{id}: {text}");
        let v = parsed(&cfg);
        assert_eq!(v["theme"], "dark", "{id}");
        assert!(v[c.key]["mine"].is_object(), "{id}");
        let got = json_mcp::read(c.agent);
        assert_eq!(got.get("srv"), Some(&stdio()), "{id}");
        assert!(got.contains_key("mine"), "{id}");
        let row = mcp_list().into_iter().find(|m| m.name == "srv").unwrap();
        for other in CASES {
            assert_eq!(row.connected[other.agent.key()], other.agent == c.agent, "{id}");
        }

        mcp_disconnect_blocking("srv".into(), id.into()).unwrap();
        assert_eq!(parsed(&cfg)[c.key].get("srv"), None, "{id}");
        assert!(json_mcp::read(c.agent).contains_key("mine"), "{id}");
        let text = fs::read_to_string(&cfg).unwrap();
        assert!(text.contains("// my own server") && text.contains("/* keep */"), "{id}: {text}");
    }
}

#[test]
fn mcp_starts_a_missing_or_empty_config_and_refuses_a_broken_one() {
    let _env = crate::test_env_lock();
    for c in CASES {
        let home = sandbox();
        make(&home, c.marker);
        let id = c.agent.key();
        let cfg = home.join(c.config);
        register_user_mcp("srv", stdio());

        // Nothing to remove: no file is created.
        let _ = fs::remove_file(&cfg);
        let before = tree(&home);
        json_mcp::remove(c.agent, "srv").unwrap();
        assert_eq!(tree(&home), before, "{id}");

        json_mcp::set(c.agent, "srv", &stdio()).unwrap();
        assert_eq!(json_mcp::read(c.agent).get("srv"), Some(&stdio()), "{id}");

        // Antigravity leaves a 0-byte file behind on first run.
        fs::write(&cfg, "").unwrap();
        json_mcp::set(c.agent, "srv", &stdio()).unwrap();
        assert!(parsed(&cfg)[c.key]["srv"].is_object(), "{id}");

        for broken in ["{ \"srv\": ", "[]", &format!("{{\"{}\": 5}}", c.key)] {
            fs::write(&cfg, broken).unwrap();
            assert!(json_mcp::set(c.agent, "srv", &stdio()).is_err(), "{id}: {broken}");
            assert_eq!(fs::read_to_string(&cfg).unwrap(), broken, "{id}: a broken file was rewritten");
        }
    }
}

#[test]
fn switched_off_servers_are_not_listed() {
    let _env = crate::test_env_lock();
    let home = sandbox();
    let put = |rel: &str, body: &str| {
        make(&home, rel);
        fs::write(home.join(rel), body).unwrap();
    };
    put(".gemini/config/mcp_config.json", r#"{"mcpServers":{"a":{"command":"x","disabled":true},"b":{"serverUrl":"https://h/mcp"}}}"#);
    assert_eq!(json_mcp::read(Agent::Antigravity).into_keys().collect::<Vec<_>>(), ["b"]);
    put(".kimi-code/mcp.json", r#"{"mcpServers":{"a":{"command":"x","enabled":false}}}"#);
    assert!(json_mcp::read(Agent::Kimi).is_empty());
    put(".config/kilo/kilo.jsonc", r#"{"mcp":{"a":{"type":"local","command":["x"],"enabled":false}}}"#);
    assert!(json_mcp::read(Agent::Kilo).is_empty());
}

#[test]
fn edits_go_to_the_file_the_user_already_has() {
    let _env = crate::test_env_lock();
    let home = sandbox();
    make(&home, ".config/kilo/kilo.jsonc");
    fs::write(home.join(".config/kilo/kilo.jsonc"), "{ // mine\n}\n").unwrap();
    json_mcp::set(Agent::Kilo, "srv", &stdio()).unwrap();
    assert!(!home.join(".config/kilo/kilo.json").exists());
    assert!(json_mcp::read(Agent::Kilo).contains_key("srv"));

    // In both files: an update goes where it is defined, a removal clears both.
    fs::write(home.join(".config/kilo/kilo.json"), "{}").unwrap();
    json_mcp::set(Agent::Kilo, "srv", &stdio()).unwrap();
    assert_eq!(fs::read_to_string(home.join(".config/kilo/kilo.json")).unwrap(), "{}");
    fs::write(home.join(".config/kilo/kilo.json"), r#"{"mcp":{"srv":{"command":["old"]}}}"#).unwrap();
    json_mcp::remove(Agent::Kilo, "srv").unwrap();
    assert!(json_mcp::read(Agent::Kilo).is_empty());
}

#[test]
fn hosted_entries_use_each_agents_own_shape() {
    use serde_json::json;
    let e = |a| json_mcp::entry(a, "hosted", &hosted()).unwrap();
    let url = "https://mcp.example.com/mcp";
    let dollar = json!({ "Authorization": "Bearer ${EVEN_MCP_HOSTED_AUTHORIZATION}" });
    assert_eq!(
        e(Agent::Copilot),
        json!({ "type": "http", "url": url, "tools": ["*"], "headers": dollar })
    );
    assert_eq!(
        e(Agent::Kilo),
        json!({ "type": "remote", "url": url, "enabled": true,
                "headers": { "Authorization": "Bearer {env:EVEN_MCP_HOSTED_AUTHORIZATION}" } })
    );
    assert_eq!(
        e(Agent::Cursor),
        json!({ "url": url, "headers": { "Authorization": "Bearer ${env:EVEN_MCP_HOSTED_AUTHORIZATION}" } })
    );
    assert_eq!(e(Agent::Amp), json!({ "url": url, "headers": dollar }));
    assert_eq!(e(Agent::Kimi), json!({ "url": url, "bearerTokenEnvVar": "EVEN_MCP_HOSTED_AUTHORIZATION" }));
    assert_eq!(e(Agent::Qwen), json!({ "httpUrl": url, "headers": dollar }));

    // Antigravity can't read one from the environment, so it is refused.
    let err = json_mcp::entry(Agent::Antigravity, "hosted", &hosted()).unwrap_err();
    assert!(err.starts_with("Antigravity can't read"), "{err}");
    let open = McpDef::Http {
        url: url.into(),
        headers: BTreeMap::from([("X-Tenant".to_string(), "acme".to_string())]),
    };
    assert_eq!(
        json_mcp::entry(Agent::Antigravity, "hosted", &open).unwrap(),
        json!({ "serverUrl": url, "headers": { "X-Tenant": "acme" } })
    );
    let insecure = McpDef::Http { url: "http://mcp.example.com/mcp".into(), headers: BTreeMap::new() };
    for c in CASES {
        assert!(json_mcp::entry(c.agent, "hosted", &insecure).is_err());
    }
}

/// Servers can be copied from another agent's config, where the token may sit
/// in plain text or use that agent's own placeholder.
#[test]
fn copied_headers_never_carry_a_secret_or_a_foreign_placeholder() {
    let with = |k: &str, v: &str| McpDef::Http {
        url: "https://mcp.example.com/mcp".into(),
        headers: BTreeMap::from([(k.to_string(), v.to_string())]),
    };
    for c in CASES {
        for k in ["Authorization", "X-Api-Key", "X-Auth-Token", "Cookie"] {
            assert!(json_mcp::entry(c.agent, "s", &with(k, "sk-live-123")).is_err(), "{:?} {k}", c.agent);
        }
        let foreign = with("Authorization", "Bearer even-secret://local-keychain/agent/other/token");
        assert!(json_mcp::entry(c.agent, "s", &foreign).is_err(), "{:?}", c.agent);
    }
    for style in ["Bearer ${TOK}", "Bearer ${env:TOK}", "Bearer {env:TOK}"] {
        let def = with("Authorization", style);
        let value = |a| json_mcp::entry(a, "s", &def).unwrap();
        assert_eq!(value(Agent::Copilot)["headers"]["Authorization"], "Bearer ${TOK}");
        assert_eq!(value(Agent::Kilo)["headers"]["Authorization"], "Bearer {env:TOK}");
        assert_eq!(value(Agent::Cursor)["headers"]["Authorization"], "Bearer ${env:TOK}");
        assert_eq!(value(Agent::Kimi)["bearerTokenEnvVar"], "TOK");
        assert!(json_mcp::entry(Agent::Antigravity, "s", &def).is_err());
    }
    // Kimi can only do this for a bearer token.
    assert!(json_mcp::entry(Agent::Kimi, "s", &with("X-Api-Key", "${TOK}")).is_err());
}

/// One agent refusing a server must not keep it from the agents after it.
#[test]
fn a_refusal_does_not_stop_the_other_agents() {
    let _env = crate::test_env_lock();
    let home = sandbox();
    make(&home, ".gemini/antigravity-cli/");
    make(&home, ".qwen/");
    let err = mcp_add_http_blocking(
        "hosted".into(),
        "https://mcp.example.com/mcp".into(),
        BTreeMap::from([("X-Api-Key".to_string(), "${MY_KEY}".to_string())]),
        vec![],
        vec!["antigravity".into(), "qwen".into()],
    )
    .unwrap_err();
    assert!(err.contains("Antigravity") && !err.contains("Qwen"), "{err}");
    assert!(json_mcp::read(Agent::Qwen).contains_key("hosted"));
    assert!(!home.join(".gemini/config").exists());
}

#[test]
fn absent_agents_are_never_written() {
    let _env = crate::test_env_lock();
    let home = sandbox();
    // Other products' folders are there, but none of the CLIs.
    for c in CASES {
        if let Some(d) = c.decoy {
            make(&home, d);
        }
    }
    register_user_mcp("srv", stdio());
    skill_create("sk".into(), vec![]).unwrap();
    let before = tree(&home);
    for c in CASES {
        let id = c.agent.key();
        assert!(!c.agent.present(), "{id} counted as installed");
        let e = mcp_connect_blocking("srv".into(), id.into()).unwrap_err();
        assert!(e.contains("isn't installed"), "{e}");
        assert!(skill_connect("sk".into(), id.into()).is_err());
        mcp_disconnect_blocking("srv".into(), id.into()).unwrap();
        skill_disconnect("sk".into(), id.into()).unwrap();
        assert!(!mcp_list().iter().any(|m| m.connected[id]), "{id}");
        assert!(!skills_list().iter().any(|s| s.connected[id]), "{id}");
    }
    assert_eq!(tree(&home), before, "something was written for an absent agent");
}

/// Gemini CLI, Antigravity's CLI and its desktop app share ~/.gemini.
#[test]
fn antigravity_and_gemini_are_told_apart() {
    let _env = crate::test_env_lock();
    let home = sandbox();
    make(&home, ".gemini/antigravity-cli/");
    assert!(Agent::Antigravity.present() && !Agent::Gemini.present());
    let home = sandbox();
    install_gemini(&home, "{}");
    assert!(Agent::Gemini.present() && !Agent::Antigravity.present());
}

#[test]
fn skills_link_and_unlink() {
    let _env = crate::test_env_lock();
    for c in CASES {
        let home = sandbox();
        make(&home, c.marker);
        let id = c.agent.key();
        skill_create("sk".into(), vec![id.into()]).unwrap();
        assert!(home.join(c.skills).join("sk/SKILL.md").is_file(), "{id}");
        let on = |n: &str| skills_list().into_iter().find(|s| s.name == n).unwrap().connected[id];
        assert!(on("sk"), "{id}");
        skill_disconnect("sk".into(), id.into()).unwrap();
        assert!(!on("sk") && !home.join(c.skills).join("sk").exists(), "{id}");

        // Even's own server and skill install like on any other agent.
        mcp_connect_blocking(EVEN_NAME.into(), id.into()).unwrap();
        skill_connect(EVEN_NAME.into(), id.into()).unwrap();
        assert!(json_mcp::read(c.agent).contains_key(EVEN_NAME), "{id}");
        assert!(home.join(c.skills).join("even/SKILL.md").is_file(), "{id}");
    }
}

/// Some agents also load other agents' skill folders and can't switch a single
/// one off. The list says so, and switching it off says what to do.
#[test]
fn skills_loaded_from_another_agent_are_shown_and_explained() {
    let _env = crate::test_env_lock();
    for (agent, from) in [
        (Agent::Cursor, Agent::Claude),
        (Agent::Cursor, Agent::Codex),
        (Agent::Kilo, Agent::Claude),
        (Agent::Amp, Agent::Claude),
        (Agent::Antigravity, Agent::Gemini),
    ] {
        let home = sandbox();
        install_gemini(&home, "{}");
        make(&home, CASES.iter().find(|c| c.agent == agent).unwrap().marker);
        skill_create("sk".into(), vec![from.key().into()]).unwrap();
        let on = || skills_list().into_iter().find(|s| s.name == "sk").unwrap().connected[agent.key()];
        assert!(on(), "{agent:?} loads {from:?}'s skills");
        let e = skill_disconnect("sk".into(), agent.key().into()).unwrap_err();
        assert!(e.contains(&from.label()) && e.contains("'sk'"), "{e}");
        skill_disconnect("sk".into(), from.key().into()).unwrap();
        assert!(!on());
        skill_disconnect("sk".into(), agent.key().into()).unwrap();
    }
}

#[test]
fn config_folders_follow_each_clis_own_variable() {
    let _env = crate::test_env_lock();
    let home = sandbox();
    for (var, a) in [
        ("COPILOT_HOME", Agent::Copilot),
        ("KIMI_CODE_HOME", Agent::Kimi),
        ("QWEN_HOME", Agent::Qwen),
    ] {
        std::env::set_var(var, home.join("alt"));
        assert_eq!(a.skills_dir(), home.join("alt/skills"));
        std::env::remove_var(var);
        assert!(a.skills_dir().starts_with(home.join(format!(".{}", a.key()))) || a == Agent::Kimi);
    }
}

// ---------- same command name, different program ----------

#[cfg(unix)]
fn program_file(path: &Path, body: &[u8]) {
    use std::os::unix::fs::PermissionsExt;
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, body).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

#[cfg(unix)]
const MACHO: &[u8] = &[0xcf, 0xfa, 0xed, 0xfe, 0, 0, 0, 0];

#[cfg(unix)]
#[test]
fn look_alike_programs_are_not_taken_for_the_agent() {
    let _env = crate::test_env_lock();
    let home = sandbox();
    let file = |rel: &str, body: &[u8]| {
        program_file(&home.join(rel), body);
        home.join(rel)
    };
    let native = |tail: &str| [MACHO, &[0u8; 3000], tail.as_bytes()].concat();

    // (agent, not the agent, the agent)
    let cases = [
        (Agent::Copilot, file("aws/copilot", &native("github.com/aws/copilot-cli/cmd")), file("gh/copilot", &native("https://github.com/github/copilot-cli"))),
        (Agent::Kilo, file("ed/kilo", &native("Kilo editor -- version 0.0.1")), file("nm/@kilocode/cli/bin/kilo", b"#!/usr/bin/env node\n")),
        (Agent::Amp, file("ed/amp", &native("amp text editor")), file(".amp/bin/amp", MACHO)),
        (
            Agent::Kimi,
            file("uv/tools/kimi-cli/bin/kimi", b"#!/usr/bin/env python\nfrom kimi_cli import main  # see kimi-code\n"),
            file(".kimi-code/bin/kimi", MACHO),
        ),
        (
            Agent::Qwen,
            file(".local/bin/qwen", b"#!/bin/zsh\nexec opencode --model ollama/qwen3 \"$@\"\n"),
            file("nm/@qwen-code/qwen-code/cli.js", b"#!/usr/bin/env node\n"),
        ),
        (
            Agent::Antigravity,
            file("ide/agy", b"#!/usr/bin/env bash\nexec Electron \"$@\"\n"),
            file("cli/agy", MACHO),
        ),
        (Agent::Antigravity, file("Antigravity.app/Contents/agy", MACHO), file("cli2/agy", MACHO)),
    ];
    for (agent, other, real) in &cases {
        assert!(!cli_identity::is_agent_bin(*agent, other), "{agent:?} took {}", other.display());
        assert!(cli_identity::is_agent_bin(*agent, real), "{agent:?} missed {}", real.display());

        // Real one first on PATH: the plain name. Hidden behind another program:
        // its full path. Not there at all: nothing to run.
        let name = agent.bin();
        assert_eq!(cli_identity::program(*agent, &[real.clone(), other.clone()]), name);
        let full = cli_identity::program(*agent, &[other.clone(), real.clone()]);
        assert!(full.contains(&*real.to_string_lossy()), "{full}");
        assert!(cli_identity::pick(*agent, &[other.clone()]).is_none());
    }

    // npm and brew put a link on PATH; the package is recognised behind it.
    let link = home.join("bin/kilo");
    fs::create_dir_all(link.parent().unwrap()).unwrap();
    std::os::unix::fs::symlink(home.join("nm/@kilocode/cli/bin/kilo"), &link).unwrap();
    assert!(cli_identity::is_agent_bin(Agent::Kilo, &link));

    // npm's Windows shim names the package with backslashes.
    let shim = file("win/qwen.cmd", b"\"%dp0%\\node_modules\\@qwen-code\\qwen-code\\cli.js\" %*");
    assert!(cli_identity::is_agent_bin(Agent::Qwen, &shim));
}

/// A signature can straddle two reads of a large binary.
#[cfg(unix)]
#[test]
fn a_signature_is_found_anywhere_in_a_large_binary() {
    let _env = crate::test_env_lock();
    let home = sandbox();
    for at in [(1 << 20) - 4, 1 << 20, (1 << 20) + 9, (3 << 20) - 1] {
        let mut body = vec![0u8; at];
        body.extend_from_slice(b"qwen-code");
        body.extend_from_slice(&[0; 64]);
        let p = home.join(format!("big-{at}/qwen"));
        program_file(&p, &body);
        assert!(cli_identity::is_agent_bin(Agent::Qwen, &p), "missed at {at}");
    }
}

/// Cursor's installer also adds an `agent` command, which is Grok's here.
#[test]
fn cursor_is_only_looked_up_by_its_own_command_name() {
    assert_eq!(Agent::Cursor.bin(), "cursor-agent");
    assert!(agent_specs().iter().all(|s| s.bin != "agent" && !s.aliases.iter().any(|a| a == "agent")));
}
