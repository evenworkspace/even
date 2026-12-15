//! Getting a coding agent running for someone who has never used a terminal:
//! install it with one click, sign in through the browser, done.
//!
//! The agents come from npm, which needs Node. When this computer has no usable
//! Node, Even keeps a private copy in `~/.even/node`: a pinned official build,
//! checked against the checksum below before it is unpacked. The agents go in
//! `~/.even/npm`, so nothing needs an administrator and nothing the user
//! installed themselves is touched. Both folders are searched last (see
//! `agents::known_bin_dirs`), so the user's own copies always win.

use crate::agents::{agent_spec, AgentSpec};
use serde::Serialize;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};

const NODE_VERSION: &str = "26.15.0";
/// The oldest Node every agent here runs on.
const NODE_MIN: u64 = 20;

/// From https://nodejs.org/dist/v26.15.0/SHASUMS256.txt. Change these together
/// with NODE_VERSION.
fn node_build(os: &str, arch: &str) -> Option<(&'static str, &'static str)> {
    Some(match (os, arch) {
        ("macos", "aarch64") => ("darwin-arm64.tar.gz", "6de622de10ad1bd66a25d6d5d9cef09aafc9b9985a79e83dfa0d52f0c93be406"),
        ("macos", "x86_64") => ("darwin-x64.tar.gz", "4cb7bb2d4757f21159359588d340a77df31c6055af4948e0891de910474f7f06"),
        ("linux", "aarch64") => ("linux-arm64.tar.gz", "7fee839b2ac4e5f1ed4cf56c2e484b317e9ca8e06b7829fa10ba465a98251e67"),
        ("linux", "x86_64") => ("linux-x64.tar.gz", "a531f5c08156828506cb0db029ef0ed4c4411482a2961763bcb1408ff2dbc0c0"),
        ("windows", "aarch64") => ("win-arm64.zip", "bc314197252db356d936f0e3d9c5e6f7fe3440769d1e34360994dae99cbdf32b"),
        ("windows", "x86_64") => ("win-x64.zip", "879421a4c4fc4c77a55c8e12ac1e1dadb3c4d4a52292d89d86a853468ba97f53"),
        _ => return None,
    })
}

pub(crate) fn node_dir() -> PathBuf {
    crate::agents::even_dir().join("node")
}

pub(crate) fn npm_dir() -> PathBuf {
    crate::agents::even_dir().join("npm")
}

/// Where programs land in Even's own folders, for `known_bin_dirs`.
pub(crate) fn bin_dirs() -> [PathBuf; 3] {
    if cfg!(windows) {
        [npm_dir(), node_dir(), gh_dir().join("bin")]
    } else {
        [npm_dir().join("bin"), node_dir().join("bin"), gh_dir().join("bin")]
    }
}

/// PATH with Even's own folders at the end, once there is something in them.
pub(crate) fn path_with_ours(path: Option<std::ffi::OsString>) -> Option<std::ffi::OsString> {
    let ours: Vec<PathBuf> = bin_dirs().into_iter().filter(|d| d.is_dir()).collect();
    if ours.is_empty() {
        return None;
    }
    std::env::join_paths(std::env::split_paths(&path?).chain(ours)).ok()
}

/// Linux login shells set PATH afresh, so a terminal forgets Even's folders.
/// `~/.local/bin` is on it by default: link what is there, over nothing of the
/// user's own.
#[cfg(target_os = "linux")]
fn link_for_terminals() {
    let Some(bin) = crate::agents::even_dir().parent().map(|h| h.join(".local/bin")) else { return };
    let _ = std::fs::create_dir_all(&bin);
    for from in bin_dirs().iter().filter_map(|d| std::fs::read_dir(d).ok()).flatten().flatten() {
        let to = bin.join(from.file_name());
        if std::fs::symlink_metadata(&to).is_err() {
            let _ = std::os::unix::fs::symlink(from.path(), &to);
        }
    }
}

/// Whether the agent that runs is the copy Even installed.
pub(crate) fn is_ours(program: &Path) -> bool {
    program.starts_with(npm_dir()) || std::fs::read_link(program).is_ok_and(|t| t.starts_with(npm_dir()))
}

#[derive(Clone, Serialize)]
struct Progress<'a> {
    id: &'a str,
    /// "node", "agent" or "connect".
    step: &'a str,
    /// 0 to 100, when it is known.
    percent: Option<u8>,
}

type Report<'a> = &'a (dyn Fn(&str, Option<u8>) + Sync);

fn major(version: &str) -> Option<u64> {
    version.trim().trim_start_matches('v').split('.').next()?.parse().ok()
}

fn node_is_usable() -> bool {
    let Some(mut c) = crate::agents::tool_command("node").filter(|_| crate::agents::tool_present("npm")) else {
        return false;
    };
    c.arg("--version");
    crate::agents::output_with_timeout(c, 15)
        .and_then(|o| major(&String::from_utf8_lossy(&o.stdout)))
        .is_some_and(|m| m >= NODE_MIN)
}

/// Download `url` to `dest`, refusing anything that does not match `sha256`.
fn fetch(url: &str, dest: &Path, sha256: &str, report: &dyn Fn(u8)) -> Result<(), String> {
    use sha2::{Digest, Sha256};
    let http = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(20))
        .timeout_read(Duration::from_secs(60))
        .try_proxy_from_env(true)
        .user_agent("Even")
        .build();
    let resp = http.get(url).call().map_err(|e| e.to_string())?;
    let total: u64 = resp.header("Content-Length").and_then(|s| s.parse().ok()).unwrap_or(0);
    let mut from = resp.into_reader();
    let mut to = std::fs::File::create(dest).map_err(|e| e.to_string())?;
    let (mut hash, mut got, mut shown) = (Sha256::new(), 0u64, 255u8);
    let mut buf = [0u8; 1 << 16];
    loop {
        let n = from.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        to.write_all(&buf[..n]).map_err(|e| e.to_string())?;
        hash.update(&buf[..n]);
        got += n as u64;
        if let Some(p) = (got * 100).checked_div(total).map(|p| p.min(100) as u8).filter(|p| *p != shown) {
            shown = p;
            report(p);
        }
    }
    if format!("{:x}", hash.finalize()) != sha256 {
        return Err("The download was incomplete or changed on the way. Try again.".into());
    }
    Ok(())
}

/// Download an archive, check it, unpack it and hand the folder to `place`.
fn unpack(url: &str, name: &str, sha256: &str, report: &dyn Fn(u8), place: &dyn Fn(&Path) -> Result<(), String>) -> Result<(), String> {
    let work = crate::agents::even_dir().join(format!("setup-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&work);
    let out = work.join("out");
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let done = (|| {
        let archive = work.join(name);
        fetch(url, &archive, sha256, report)?;
        // macOS's tar, and the one Windows 10 and later ship, read zip files
        // too. Named in full on Windows: another tar (Git's) can come first.
        let tar = match std::env::var_os("SystemRoot").filter(|_| cfg!(windows)) {
            Some(root) => PathBuf::from(root).join("System32").join("tar.exe"),
            None => PathBuf::from("tar"),
        };
        let mut c = crate::proc::command(tar);
        c.arg("-xf").arg(&archive).arg("-C").arg(&out);
        let o = crate::agents::output_with_timeout(c, 300).ok_or("Unpacking took too long. Try again.")?;
        if !o.status.success() {
            return Err(format!("Unpacking failed: {}", String::from_utf8_lossy(&o.stderr).trim()));
        }
        place(&out)
    })();
    let _ = std::fs::remove_dir_all(&work);
    done
}

/// The folder in (or one level into) `dir` that holds `file`.
fn root_with(dir: &Path, file: &Path) -> Option<PathBuf> {
    let inside = std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path());
    std::iter::once(dir.to_path_buf()).chain(inside).find(|d| d.join(file).is_file())
}

fn replace_dir(from: &Path, to: &Path) -> Result<(), String> {
    let _ = std::fs::remove_dir_all(to);
    std::fs::rename(from, to).map_err(|e| e.to_string())
}

const NOT_HERE: &str = "Even can't set this up on this kind of computer yet.";

/// Put the pinned Node in `~/.even/node`.
fn install_node(report: Report) -> Result<(), String> {
    let (build, sum) = node_build(std::env::consts::OS, std::env::consts::ARCH).ok_or(NOT_HERE)?;
    report("node", Some(0));
    let url = format!("https://nodejs.org/dist/v{NODE_VERSION}/node-v{NODE_VERSION}-{build}");
    unpack(&url, build, sum, &|p| report("node", Some(p)), &|out| {
        let node = if cfg!(windows) { "node.exe" } else { "bin/node" };
        let root = root_with(out, Path::new(node)).ok_or("The download is missing Node.")?;
        // Only needed to compile add-ons: a third of the size.
        let _ = std::fs::remove_dir_all(root.join("include"));
        replace_dir(&root, &node_dir())
    })
}

// ---------- GitHub ----------

const GH_VERSION: &str = "2.107.0";

/// GitHub's own command line tool, from its release page. Change the checksums
/// together with GH_VERSION.
fn gh_build(os: &str, arch: &str) -> Option<(&'static str, &'static str)> {
    Some(match (os, arch) {
        ("macos", "aarch64") => ("macOS_arm64.zip", "91e143fc21df77ec3130b7e68711f71075dd6aae330296f25fc8819a2f574fbe"),
        ("macos", "x86_64") => ("macOS_amd64.zip", "fdaeb8bc75e2af94ef5beb57723c9d7521e546070479dffa370f98de95f006be"),
        ("linux", "aarch64") => ("linux_arm64.tar.gz", "2aa49071b5cc4665ae6f3af7d513f874fa9a648daf0aa4107f0630444ffbca1f"),
        ("linux", "x86_64") => ("linux_amd64.tar.gz", "3ff57ee1d323cf8ccb836f8fa4e59b9490aec0ebf596478e90f2ddd796bbb270"),
        ("windows", "aarch64") => ("windows_arm64.zip", "1c5eb26bb083ac483871170dfeefb535803b69a327bbebee9b0baa0ca83b3a20"),
        ("windows", "x86_64") => ("windows_amd64.zip", "c3614688f33174151507c695fecdcf6cb66455106a6c6bcd765d6b1ef71c2135"),
        _ => return None,
    })
}

pub(crate) fn gh_dir() -> PathBuf {
    crate::agents::even_dir().join("gh")
}

fn install_gh(report: &dyn Fn(u8)) -> Result<(), String> {
    let (build, sum) = gh_build(std::env::consts::OS, std::env::consts::ARCH).ok_or(NOT_HERE)?;
    let url = format!("https://github.com/cli/cli/releases/download/v{GH_VERSION}/gh_{GH_VERSION}_{build}");
    unpack(&url, build, sum, report, &|out| {
        let gh = if cfg!(windows) { "bin/gh.exe" } else { "bin/gh" };
        let root = root_with(out, Path::new(gh)).ok_or("The download is missing GitHub's tool.")?;
        replace_dir(&root, &gh_dir())
    })
}

/// "AB12-CD34" in a line `gh auth login` printed.
fn github_code(line: &str) -> Option<String> {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r"\b[0-9A-Z]{4}-[0-9A-Z]{4}\b").unwrap());
    line.contains("code").then(|| re.find(line).map(|m| m.as_str().to_string())).flatten()
}

/// Connect a GitHub account: get GitHub's tool if this computer has none, then
/// sign in on github.com with the short code it gives. The tool keeps the
/// result in the system keychain. Progress goes out as `github-setup` events.
#[tauri::command]
pub async fn github_connect(app: AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        crate::agents::agents_rescan();
        if !crate::agents::tool_present("gh") {
            install_gh(&|p| {
                let _ = app.emit("github-setup", serde_json::json!({ "step": "install", "percent": p }));
            })?;
            #[cfg(target_os = "linux")]
            link_for_terminals();
            crate::agents::agents_rescan();
        }
        let c = crate::agents::tool_command("gh").ok_or("GitHub's tool was installed, but it doesn't start. Try again.")?;
        let heard = app.clone();
        let ended = browser_sign_in("github", c, &["auth", "login", "--hostname", "github.com", "--git-protocol", "https", "--web"], move |line| {
            if let Some(code) = github_code(line) {
                let _ = heard.emit("github-setup", serde_json::json!({ "step": "code", "code": code, "url": "https://github.com/login/device" }));
            }
        })?;
        if ended {
            // Even's own copy: let git push and pull with the same account. A
            // gh that was here before is left as its owner set it up.
            if gh_dir().is_dir() {
                if let Some(mut c) = crate::agents::tool_command("gh") {
                    c.args(["auth", "setup-git", "--hostname", "github.com"]);
                    let _ = crate::agents::output_with_timeout(c, 20);
                }
            }
            Ok(())
        } else {
            Err("The GitHub sign-in didn't finish. Try again.".into())
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The npm package an agent is published as, if Even can install it this way.
fn package(spec: &AgentSpec) -> Option<&str> {
    spec.latest.strip_prefix("npm:")
}

/// What went wrong, in words, for the failures people actually meet.
pub(crate) fn npm_error(text: &str) -> String {
    let has = |w: &str| text.contains(w);
    if has("ENOTFOUND") || has("ETIMEDOUT") || has("ECONNRE") || has("EAI_AGAIN") || has("network") {
        "Even couldn't reach the download server. Check your internet connection and try again.".into()
    } else if has("ENOSPC") {
        "There isn't enough free space on this computer. Free about 1 GB and try again.".into()
    } else if has("EACCES") || has("EPERM") {
        "Your account may not change the folder this agent is in. It was probably installed with sudo.".into()
    } else {
        let last: Vec<&str> = text.lines().map(str::trim).filter(|l| !l.is_empty()).collect();
        format!("The install didn't finish. {}", last[last.len().saturating_sub(2)..].join(" "))
    }
}

/// What an interrupted npm leaves next to a package (`.codex-a1B2c3D4`). While
/// one is there, every later update of that package fails with ENOTEMPTY.
fn npm_leftovers(prefix: &Path, pkg: &str) -> Vec<PathBuf> {
    let modules = if cfg!(windows) { prefix.join("node_modules") } else { prefix.join("lib").join("node_modules") };
    let package = modules.join(pkg);
    let (Some(dir), Some(name)) = (package.parent(), package.file_name().and_then(|n| n.to_str())) else { return vec![] };
    let start = format!(".{name}-");
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            let n = e.file_name().to_string_lossy().into_owned();
            n.strip_prefix(&start).is_some_and(|r| r.len() == 8 && r.chars().all(|c| c.is_ascii_alphanumeric()))
        })
        .map(|e| e.path())
        .collect()
}

/// Install or update an agent in `~/.even/npm`.
pub(crate) fn npm_install(spec: &AgentSpec) -> Result<(), String> {
    npm_install_in(spec, &npm_dir())
}

/// The same in another global npm folder: the one the agent is already in.
pub(crate) fn npm_install_in(spec: &AgentSpec, prefix: &Path) -> Result<(), String> {
    let pkg = package(spec).ok_or("Even can't install this agent for you yet.")?;
    for old in npm_leftovers(prefix, pkg) {
        let _ = std::fs::remove_dir_all(old);
    }
    let mut c = crate::agents::tool_command("npm").ok_or("npm was not found")?;
    c.arg("install")
        .arg("--global")
        .arg("--prefix")
        .arg(prefix)
        // Newer npm skips a package's own setup step unless it is named.
        .arg(format!("--allow-scripts={pkg}"))
        .args(["--no-audit", "--no-fund", "--loglevel=error"])
        .arg(format!("{pkg}@latest"));
    let o = crate::agents::output_with_timeout(c, 900).ok_or("The install took too long. Try again.")?;
    if o.status.success() {
        Ok(())
    } else {
        Err(npm_error(&format!("{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))))
    }
}

/// OpenCode fetches a helper for the plugins in its folder (Even's approval
/// gate is one) the first time it starts, and then spins for over a minute
/// before it answers. With the helper there already it starts at once. Best
/// effort: without it OpenCode is slow once, not broken.
pub(crate) fn ready_opencode() {
    let dir = crate::agents::opencode_config_dir_pub();
    let version = crate::agents::installed_command("opencode").and_then(|mut c| {
        c.arg("--version");
        let o = crate::agents::output_with_timeout(c, 20)?;
        let v = String::from_utf8_lossy(&o.stdout).trim().to_string();
        major(&v).map(|_| v)
    });
    let (Some(version), Some(mut c)) = (version, crate::agents::tool_command("npm")) else { return };
    if !dir.join("plugin").is_dir() || !version.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-') {
        return;
    }
    c.arg("install")
        .arg("--prefix")
        .arg(&dir)
        .args(["--save-exact", "--ignore-scripts", "--no-audit", "--no-fund", "--loglevel=error"])
        .arg(format!("@opencode-ai/plugin@{version}"));
    let _ = crate::agents::output_with_timeout(c, 180);
}

fn install(spec: &AgentSpec, dev: bool, report: Report) -> Result<(), String> {
    static ONE: Mutex<()> = Mutex::new(());
    let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
    crate::agents::agents_rescan();
    let node_added = !node_is_usable();
    if node_added {
        install_node(report)?;
    }
    if !crate::agents::agent_installed(&spec.id) {
        report("agent", None);
        npm_install(spec)?;
    }
    #[cfg(target_os = "linux")]
    link_for_terminals();
    crate::agents::agents_rescan();
    if !crate::agents::agent_installed(&spec.id) {
        return Err(format!("{} was installed, but it doesn't start. Try again.", spec.label));
    }
    report("connect", None);
    if spec.id == "opencode" {
        ready_opencode();
    }
    // Even's own tools run on Node: agents connected before there was one need
    // the new path too.
    crate::agents::connect_builtins(dev, Some(spec.id.as_str()).filter(|_| !node_added));
    Ok(())
}

/// Install a coding agent, and Node if needed. Progress goes out as
/// `agent-setup` events.
#[tauri::command]
pub async fn agent_install(app: AppHandle, id: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let spec = agent_spec(&id).ok_or("unknown agent")?;
        let dev = app.config().identifier.ends_with(".dev");
        install(spec, dev, &|step, percent| {
            let _ = app.emit("agent-setup", Progress { id: &spec.id, step, percent });
        })
    })
    .await
    .map_err(|e| e.to_string())?
}

// ---------- signing in ----------

/// Whether an agent is signed in: None when it can't be told (or it needs no
/// account), so a doubt never blocks anyone.
fn signed_in(id: &str) -> Option<bool> {
    let run = |args: &[&str]| {
        let mut c = crate::agents::installed_command(id)?;
        c.args(args);
        crate::agents::output_with_timeout(c, 15)
    };
    match id {
        "claude" => {
            let v: serde_json::Value = serde_json::from_slice(&run(&["auth", "status"])?.stdout).ok()?;
            claude_signed_in(&v)
        }
        "codex" => {
            let o = run(&["login", "status"])?;
            let said = format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
            codex_signed_in(o.status.success(), &said, crate::agents::codex_uses_own_provider())
        }
        _ => None,
    }
}

fn claude_signed_in(v: &serde_json::Value) -> Option<bool> {
    // Bedrock, Vertex and the like have no Anthropic account to sign in to.
    if v["apiProvider"].as_str().is_some_and(|p| p != "firstParty") {
        return None;
    }
    v["loggedIn"].as_bool()
}

fn codex_signed_in(ok: bool, said: &str, own_provider: bool) -> Option<bool> {
    if ok {
        Some(true)
    } else if said.contains("Not logged in") && !own_provider {
        Some(false)
    } else {
        None
    }
}

#[derive(Serialize)]
pub struct SetupAgent {
    id: String,
    installed: bool,
    signed_in: Option<bool>,
}

#[derive(Serialize)]
pub struct SetupState {
    /// The assistant has an agent that can answer.
    ready: bool,
    agents: Vec<SetupAgent>,
}

/// Whether the agent the assistant runs on (the chosen one, else the first
/// installed) can answer.
fn answers(chosen: Option<&str>, can: &[String], agents: &[SetupAgent]) -> bool {
    let Some(runs) = can.iter().find(|a| Some(a.as_str()) == chosen).or(can.first()) else { return false };
    !agents.iter().any(|a| a.id == *runs && a.signed_in == Some(false))
}

/// Whether the assistant has an agent that can answer, and what the three it
/// offers to set up still need.
#[tauri::command]
pub async fn agent_setup_state() -> Result<SetupState, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let offered = ["opencode", "claude", "codex"];
        let agents: Vec<SetupAgent> = std::thread::scope(|s| {
            let asked: Vec<_> = offered
                .iter()
                .map(|id| {
                    s.spawn(move || {
                        let installed = crate::agents::agent_installed(id);
                        SetupAgent { id: id.to_string(), installed, signed_in: if installed { signed_in(id) } else { None } }
                    })
                })
                .collect();
            asked.into_iter().filter_map(|t| t.join().ok()).collect()
        });
        let can = crate::even_agents::chat::even_agent_chat_agents(crate::ea::INSTALL_ID.to_string());
        let ready = answers(Some(crate::ea::config().agent.as_str()), &can, &agents);
        SetupState { ready, agents }
    })
    .await
    .map_err(|e| e.to_string())
}

struct SignIn {
    pid: u32,
    input: Option<ChildStdin>,
}

fn signing_in() -> std::sync::MutexGuard<'static, HashMap<String, SignIn>> {
    static S: OnceLock<Mutex<HashMap<String, SignIn>>> = OnceLock::new();
    S.get_or_init(Mutex::default).lock().unwrap_or_else(|e| e.into_inner())
}

/// The sign-in page in a line an agent printed.
fn page_in(line: &str) -> Option<&str> {
    let at = line.find("https://")?;
    let url = line[at..].split(|c: char| c.is_whitespace() || c.is_control()).next()?;
    ["https://claude.ai/", "https://claude.com/", "https://platform.claude.com/", "https://auth.openai.com/"]
        .iter()
        .any(|p| url.starts_with(p))
        .then_some(url)
}

fn wait_for(child: &mut Child, within: Duration) -> Option<bool> {
    let until = Instant::now() + within;
    while Instant::now() < until {
        match child.try_wait() {
            Ok(Some(s)) => return Some(s.success()),
            Ok(None) => std::thread::sleep(Duration::from_millis(200)),
            Err(_) => return Some(false),
        }
    }
    None
}

/// Sign in to an agent in the browser. The agent opens the page itself and
/// keeps the result; Even never sees a password or a token. The page's address
/// goes out as an `agent-sign-in` event, for a browser that did not open.
#[tauri::command]
pub async fn agent_sign_in(app: AppHandle, id: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let args: &[&str] = match id.as_str() {
            "claude" => &["auth", "login"],
            "codex" => &["login"],
            _ => return Err("This agent has no sign-in of its own.".into()),
        };
        let c = crate::agents::installed_command(&id).ok_or("It isn't installed yet.")?;
        let (heard, who) = (app.clone(), id.clone());
        let ended = browser_sign_in(&id, c, args, move |line| {
            if let Some(url) = page_in(line) {
                let _ = heard.emit("agent-sign-in", serde_json::json!({ "id": who, "url": url }));
            }
        })?;
        match signed_in(&id) {
            Some(true) => Ok(()),
            None if ended => Ok(()),
            _ => Err("The sign-in didn't finish. Try again.".into()),
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Run a program that signs in through the browser, handing on each line it
/// prints. Err("cancelled") when the user stopped it; whether it succeeded
/// otherwise.
fn browser_sign_in(
    id: &str,
    mut c: std::process::Command,
    args: &[&str],
    hear: impl Fn(&str) + Send + Sync + 'static,
) -> Result<bool, String> {
    agent_sign_in_cancel(id.to_string());
    c.args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    crate::agents::own_process_group(&mut c);
    let mut child = c.spawn().map_err(|e| e.to_string())?;
    let pid = child.id();
    signing_in().insert(id.to_string(), SignIn { pid, input: child.stdin.take() });
    let hear = std::sync::Arc::new(hear);
    let outs: [Option<Box<dyn Read + Send>>; 2] =
        [child.stdout.take().map(|o| Box::new(o) as _), child.stderr.take().map(|o| Box::new(o) as _)];
    for out in outs.into_iter().flatten() {
        let hear = hear.clone();
        std::thread::spawn(move || {
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                hear(&line);
            }
        });
    }
    let ended = wait_for(&mut child, Duration::from_secs(15 * 60));
    if ended.is_none() {
        stop_tree(pid);
        let _ = child.wait();
    }
    {
        let mut s = signing_in();
        if s.get(id).is_none_or(|x| x.pid != pid) {
            return Err("cancelled".into());
        }
        s.remove(id);
    }
    ended.ok_or_else(|| "The sign-in page waited too long. Try again.".into())
}

/// Hand over the code a sign-in page showed instead of returning by itself.
#[tauri::command]
pub fn agent_sign_in_code(id: String, code: String) -> Result<(), String> {
    let code = code.trim();
    if code.is_empty() || code.len() > 2000 || code.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("That doesn't look like a sign-in code.".into());
    }
    let mut s = signing_in();
    let input = s.get_mut(&id).and_then(|x| x.input.as_mut()).ok_or("The sign-in has ended. Start again.")?;
    writeln!(input, "{code}").and_then(|_| input.flush()).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn agent_sign_in_cancel(id: String) {
    let going = signing_in().remove(&id);
    if let Some(s) = going {
        stop_tree(s.pid);
    }
}

/// Close every sign-in still waiting (Even is quitting).
pub(crate) fn stop_all() {
    let all: Vec<u32> = signing_in().drain().map(|(_, s)| s.pid).collect();
    all.into_iter().for_each(stop_tree);
}

/// The agent and whatever it started (npm's shims run the real program).
fn stop_tree(pid: u32) {
    #[cfg(unix)]
    // SAFETY: the child leads its own group (own_process_group).
    unsafe {
        libc::kill(-(pid as i32), libc::SIGTERM);
    }
    #[cfg(windows)]
    let _ = crate::proc::command("taskkill").args(["/PID", &pid.to_string(), "/T", "/F"]).output();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_platform_even_ships_on_has_a_node() {
        for os in ["macos", "linux", "windows"] {
            for arch in ["aarch64", "x86_64"] {
                for (build, sum) in [node_build(os, arch).unwrap(), gh_build(os, arch).unwrap()] {
                    assert!(sum.len() == 64 && sum.bytes().all(|b| b.is_ascii_hexdigit()), "{build}");
                }
            }
        }
        assert!(node_build("linux", "riscv64").is_none());
        assert_eq!(major("v26.15.0\n"), Some(26));
        assert!(major(NODE_VERSION).unwrap() >= NODE_MIN);
    }

    #[test]
    fn the_offered_agents_come_from_npm() {
        for id in ["claude", "codex", "opencode"] {
            assert!(package(agent_spec(id).unwrap()).is_some(), "{id}");
        }
        assert!(package(agent_spec("grok").unwrap()).is_none());
    }

    #[test]
    fn only_a_clear_no_counts_as_signed_out() {
        let v = |s: &str| serde_json::from_str::<serde_json::Value>(s).unwrap();
        assert_eq!(claude_signed_in(&v(r#"{"loggedIn":false,"apiProvider":"firstParty"}"#)), Some(false));
        assert_eq!(claude_signed_in(&v(r#"{"loggedIn":true,"apiProvider":"firstParty"}"#)), Some(true));
        assert_eq!(claude_signed_in(&v(r#"{"loggedIn":false,"apiProvider":"bedrock"}"#)), None);
        assert_eq!(claude_signed_in(&v("{}")), None);
        assert_eq!(codex_signed_in(false, "Not logged in\n", false), Some(false));
        assert_eq!(codex_signed_in(false, "Not logged in\n", true), None, "its own provider needs no account");
        assert_eq!(codex_signed_in(false, "error: unknown command", false), None);
        assert_eq!(codex_signed_in(true, "Logged in using ChatGPT", false), Some(true));
    }

    #[test]
    fn the_assistant_is_ready_when_its_own_agent_is() {
        let a = |id: &str, signed_in| SetupAgent { id: id.into(), installed: true, signed_in };
        let can = |ids: &[&str]| ids.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let list = [a("opencode", None), a("claude", Some(false)), a("codex", Some(true))];
        assert!(!answers(None, &[], &list), "nothing installed");
        assert!(!answers(None, &can(&["claude", "opencode"]), &list), "the first one is signed out");
        assert!(answers(Some("opencode"), &can(&["claude", "opencode"]), &list));
        assert!(answers(Some("gone"), &can(&["codex"]), &list), "falls back like a turn does");
        assert!(answers(None, &can(&["grok"]), &list));
    }

    #[test]
    fn only_the_real_sign_in_pages_are_passed_on() {
        assert_eq!(
            page_in("visit: https://claude.com/cai/oauth/authorize?code=true&x=1 now"),
            Some("https://claude.com/cai/oauth/authorize?code=true&x=1")
        );
        assert_eq!(page_in("https://auth.openai.com/oauth/authorize?a=b"), Some("https://auth.openai.com/oauth/authorize?a=b"));
        assert_eq!(page_in("https://claude.ai.evil.example/x"), None);
        assert_eq!(page_in("Starting local login server on http://localhost:1455."), None);
    }

    #[test]
    fn the_github_code_is_found() {
        assert_eq!(github_code("! First copy your one-time code: 1A2B-C3D4").as_deref(), Some("1A2B-C3D4"));
        assert_eq!(github_code("! One-time code (1A2B-C3D4) copied to clipboard").as_deref(), Some("1A2B-C3D4"));
        assert_eq!(github_code("Open this URL to continue: https://github.com/login/device"), None);
    }

    #[test]
    fn only_npms_own_leftovers_are_cleared() {
        let dir = std::env::temp_dir().join(format!("even-npm-left-{}", std::process::id()));
        let scope = if cfg!(windows) { dir.join("node_modules/@openai") } else { dir.join("lib/node_modules/@openai") };
        for n in [".codex-a1B2c3D4", "codex", ".codex-mine", ".codexx-a1B2c3D4"] {
            std::fs::create_dir_all(scope.join(n)).unwrap();
        }
        assert_eq!(npm_leftovers(&dir, "@openai/codex"), [scope.join(".codex-a1B2c3D4")]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn npm_failures_are_in_plain_words() {
        assert!(npm_error("npm error code ENOTFOUND").contains("internet connection"));
        assert!(npm_error("npm error ENOSPC: no space left").contains("free space"));
        assert!(npm_error("a\nnpm error boom\n").ends_with("a npm error boom"));
    }

    #[test]
    fn a_changed_download_is_refused() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/x", l.local_addr().unwrap());
        std::thread::spawn(move || {
            for s in l.incoming().take(2).flatten() {
                let mut s = s;
                let _ = s.read(&mut [0u8; 1024]);
                let _ = s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nhi");
            }
        });
        let f = std::env::temp_dir().join(format!("even-setup-fetch-{}", std::process::id()));
        let hi = "8f434346648f6b96df89dda901c5176b10a6d83961dd3c1ac88b59b2dc327aa4";
        assert!(fetch(&url, &f, hi, &|_| {}).is_ok());
        assert!(fetch(&url, &f, &"0".repeat(64), &|_| {}).is_err());
        let _ = std::fs::remove_file(f);
    }
}
