//! Which installed coding agents have a newer version, and updating them.
//!
//! The installed version comes from `<cli> --version`, the newest one from
//! where that CLI is published (the registry's `latest`). Asking sends nothing
//! about the user: it is a plain download of a public version number. Nothing
//! is updated unless the user asks for it.

use crate::agents::{agent_spec, agent_specs, AgentSpec};
use serde::Serialize;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

#[derive(Clone, Debug, Serialize)]
pub struct AgentVersion {
    id: String,
    installed: Option<String>,
    latest: Option<String>,
    outdated: bool,
    /// The command that updates it.
    update: String,
}

/// The first version number in a text: digits with at least two dots.
fn version_in(text: &str) -> Option<String> {
    static RE: OnceLock<regex::Regex> = OnceLock::new();
    let re = RE.get_or_init(|| regex::Regex::new(r"\d+\.\d+\.\d+(?:-[0-9A-Za-z.]+)?").unwrap());
    re.find(text).map(|m| m.as_str().trim_end_matches('.').to_string())
}

fn parts(v: &str) -> Vec<u64> {
    v.split('-').next().unwrap_or("").split('.').filter_map(|p| p.parse().ok()).collect()
}

/// Amp publishes a build many times a day, numbered by its time in seconds:
/// only one that is weeks behind is worth telling.
const ROLLING: u64 = 14 * 24 * 3600;

fn is_outdated(id: &str, installed: &str, latest: &str) -> bool {
    let (a, b) = (parts(installed), parts(latest));
    if id == "amp" && a.len() == 3 && b.len() == 3 && a[..2] == b[..2] {
        return b[2] > a[2].saturating_add(ROLLING);
    }
    !a.is_empty() && b > a
}

fn installed_version(id: &str) -> Option<String> {
    let mut c = crate::agents::installed_command(id)?;
    c.arg("--version");
    let o = crate::agents::output_with_timeout(c, 20)?;
    version_in(&String::from_utf8_lossy(&o.stdout)).or_else(|| version_in(&String::from_utf8_lossy(&o.stderr)))
}

fn latest_url(spec: &AgentSpec) -> String {
    if let Some(pkg) = spec.latest.strip_prefix("npm:") {
        return format!("https://registry.npmjs.org/{pkg}/latest");
    }
    let os = if cfg!(target_os = "macos") { "darwin" } else { std::env::consts::OS };
    let arch = if cfg!(target_arch = "aarch64") { "arm64" } else { "amd64" };
    spec.latest.replace("{os}", os).replace("{arch}", arch)
}

/// The newest version named in what was downloaded.
fn latest_in(body: &str) -> Option<String> {
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(body) {
        return version_in(v["version"].as_str()?);
    }
    version_in(body)
}

/// How an installed agent got here, from where its program really is.
#[derive(Debug, PartialEq)]
enum Source {
    /// Even put it in its own folder.
    Even,
    /// npm's global folder, by its prefix.
    Npm(PathBuf),
    /// Homebrew: the name, and whether it is a cask.
    Brew(String, bool),
    /// pnpm, bun and the like: only the agent itself knows.
    OtherPackages,
    /// Its maker's installer.
    Maker,
}

fn source_in(real: &Path, package: &str) -> Source {
    let names: Vec<String> = real.components().map(|c| c.as_os_str().to_string_lossy().into_owned()).collect();
    for (folder, cask) in [("Caskroom", true), ("Cellar", false)] {
        if let Some(name) = names.iter().position(|n| n == folder).and_then(|i| names.get(i + 1)) {
            return Source::Brew(name.clone(), cask);
        }
    }
    if let Some(i) = names.iter().position(|n| n == "node_modules") {
        if i > 1 && names[i - 1] == "lib" && !names.iter().any(|n| n.starts_with(".pnpm")) {
            return Source::Npm(real.components().take(i - 1).collect());
        }
        return Source::OtherPackages;
    }
    // Windows keeps npm's start scripts beside the packages.
    match real.parent() {
        Some(dir) if !package.is_empty() && dir.join("node_modules").join(package).is_dir() => Source::Npm(dir.into()),
        _ => Source::Maker,
    }
}

fn source(spec: &AgentSpec) -> Source {
    let Some(program) = crate::agents::installed_program(&spec.id) else { return Source::Maker };
    if crate::agent_setup::is_ours(&program) {
        return Source::Even;
    }
    source_in(&std::fs::canonicalize(&program).unwrap_or(program), spec.latest.strip_prefix("npm:").unwrap_or(""))
}

fn download(url: &str) -> Option<String> {
    let http = ureq::AgentBuilder::new().timeout(Duration::from_secs(12)).try_proxy_from_env(true).user_agent("Even").build();
    http.get(url).call().ok()?.into_string().ok()
}

fn latest_version(spec: &AgentSpec, from: &Source) -> Option<String> {
    // Homebrew can be a day behind: an update it does not have yet is not one.
    if let Source::Brew(name, cask) = from {
        let kind = if *cask { "cask" } else { "formula" };
        if let Some(v) = download(&format!("https://formulae.brew.sh/api/{kind}/{name}.json")).and_then(|b| brew_latest(&b)) {
            return Some(v);
        }
    }
    if spec.latest.is_empty() {
        return None;
    }
    latest_in(&download(&latest_url(spec))?)
}

fn brew_latest(body: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(body).ok()?;
    version_in(v["version"].as_str().or_else(|| v["versions"]["stable"].as_str())?)
}

fn look(spec: &AgentSpec) -> AgentVersion {
    let installed = installed_version(&spec.id);
    let latest = latest_version(spec, &source(spec));
    let outdated = matches!((&installed, &latest), (Some(i), Some(l)) if is_outdated(&spec.id, i, l));
    let update = with_version(&spec.update, latest.as_deref());
    AgentVersion { id: spec.id.clone(), installed, latest, outdated, update }
}

/// A registry command with the newest version filled in, or without that word
/// when it is not known.
fn with_version(command: &str, latest: Option<&str>) -> String {
    match latest {
        Some(v) => command.replace("{version}", v),
        None => command.replace("--version {version}", "").replace("{version}", "").split_whitespace().collect::<Vec<_>>().join(" "),
    }
}

type Kept = Option<(Instant, Vec<AgentVersion>)>;

fn kept() -> std::sync::MutexGuard<'static, Kept> {
    static K: OnceLock<Mutex<Kept>> = OnceLock::new();
    K.get_or_init(Mutex::default).lock().unwrap_or_else(|e| e.into_inner())
}

const FRESH: Duration = Duration::from_secs(6 * 3600);

/// Every installed agent's version. Asked for at most every six hours, unless
/// `force`.
#[tauri::command]
pub async fn agent_updates(force: bool) -> Result<Vec<AgentVersion>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if let Some((at, list)) = kept().as_ref().filter(|_| !force) {
            if at.elapsed() < FRESH {
                return list.clone();
            }
        }
        let list: Vec<AgentVersion> = std::thread::scope(|s| {
            let asked: Vec<_> =
                agent_specs().iter().filter(|a| crate::agents::agent_installed(&a.id)).map(|a| s.spawn(move || look(a))).collect();
            asked.into_iter().filter_map(|t| t.join().ok()).collect()
        });
        *kept() = Some((Instant::now(), list.clone()));
        list
    })
    .await
    .map_err(|e| e.to_string())
}

fn remember(now: &AgentVersion) {
    if let Some((_, list)) = kept().as_mut() {
        list.iter_mut().filter(|a| a.id == now.id).for_each(|a| *a = now.clone());
    }
}

/// One way to bring an agent up to date.
#[derive(Debug, PartialEq)]
enum Way {
    /// Its own update command.
    Own,
    Npm(PathBuf),
    Brew(String, bool),
    /// Its maker's install script.
    Installer,
}

/// What to try, in order. An agent's own updater knows best, but it can be
/// broken in the very version that needs the update: then the newest version is
/// put in place the way the agent was installed, so there is never a second copy.
fn ways(spec: &AgentSpec, from: Source, unix: bool) -> Vec<Way> {
    let own = !spec.update.starts_with("npm ");
    let mut out = if own && from != Source::Even { vec![Way::Own] } else { vec![] };
    match from {
        Source::Even => out.push(Way::Npm(crate::agent_setup::npm_dir())),
        Source::Npm(prefix) if spec.latest.starts_with("npm:") => out.push(Way::Npm(prefix)),
        Source::Brew(name, cask) => out.push(Way::Brew(name, cask)),
        Source::Maker if unix && !spec.installer.is_empty() => out.push(Way::Installer),
        _ => {}
    }
    if out.is_empty() {
        out.push(Way::Own);
    }
    out
}

fn run(mut c: std::process::Command, args: &[String], what: &str) -> Result<(), String> {
    c.args(args);
    let o = crate::agents::output_with_timeout(c, 900).ok_or_else(|| format!("`{what}` did not finish."))?;
    let said = format!("{}\n{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    // Some fail and still say all went well: the version decides, and this is
    // only the reason that is shown.
    let tail = last_words(&said);
    if o.status.success() && !tail.to_lowercase().contains("failed") {
        return Ok(());
    }
    Err(format!("`{what}` failed: {tail}"))
}

fn try_way(spec: &AgentSpec, way: &Way, latest: Option<&str>) -> Result<(), String> {
    let words = |s: &str| with_version(s, latest).split_whitespace().map(String::from).collect::<Vec<_>>();
    match way {
        Way::Own => {
            let update = words(&spec.update);
            let program = update.first().cloned().unwrap_or_default();
            let c = if program == spec.bin { crate::agents::installed_command(&spec.id) } else { crate::agents::tool_command(&program) }
                .ok_or_else(|| format!("{program} was not found."))?;
            run(c, &update[1..], &update.join(" "))
        }
        Way::Npm(prefix) => crate::agent_setup::npm_install_in(spec, prefix),
        Way::Brew(name, cask) => {
            let c = crate::agents::tool_command("brew").ok_or("Homebrew was not found.")?;
            let mut args = vec!["upgrade".to_string()];
            if *cask {
                args.push("--cask".into());
            }
            args.push(name.clone());
            run(c, &args, &format!("brew {}", args.join(" ")))
        }
        Way::Installer => {
            let line = words(&spec.installer);
            let url = line.first().ok_or("unknown agent")?;
            let script = download(url).filter(|s| s.starts_with("#!")).ok_or("Even couldn't reach the download server. Check your internet connection and try again.")?;
            let file = std::env::temp_dir().join(format!("even-install-{}-{}.sh", spec.id, std::process::id()));
            std::fs::write(&file, script).map_err(|e| e.to_string())?;
            let mut args = vec![file.to_string_lossy().into_owned()];
            args.extend_from_slice(&line[1..]);
            let done = crate::agents::tool_command("bash").ok_or("bash was not found.".to_string()).and_then(|c| run(c, &args, url));
            let _ = std::fs::remove_file(&file);
            done
        }
    }
}

/// Cursor's installer takes over the `agent` command, whoever had it (Grok).
struct AgentName(Option<(PathBuf, PathBuf)>);

impl AgentName {
    fn keep(spec: &AgentSpec) -> AgentName {
        let link = crate::home_var().ok().map(|h| PathBuf::from(h).join(".local/bin/agent"));
        AgentName(link.filter(|_| spec.id == "cursor").and_then(|l| Self::of(&l)))
    }
    fn of(link: &Path) -> Option<(PathBuf, PathBuf)> {
        let to = std::fs::read_link(link).ok()?;
        (!to.to_string_lossy().contains("cursor")).then(|| (link.into(), to))
    }
}

impl Drop for AgentName {
    fn drop(&mut self) {
        #[cfg(unix)]
        if let Some((link, to)) = self.0.take() {
            if std::fs::read_link(&link).ok().as_ref() != Some(&to) {
                let _ = std::fs::remove_file(&link);
                let _ = std::os::unix::fs::symlink(to, link);
            }
        }
    }
}

/// Whether an update can stop here: the agent starts, and is the newest. When
/// the newest is not known, what the command said has to do.
fn settled(now: &AgentVersion, done: &Result<(), String>) -> bool {
    now.installed.is_some() && !now.outdated && (now.latest.is_some() || done.is_ok())
}

/// Bring an agent up to date and return its version now. What counts is the
/// version afterwards, not what the updater said.
fn update_now(spec: &AgentSpec) -> Result<AgentVersion, String> {
    let _name = AgentName::keep(spec);
    let before = look(spec);
    let mut now = before.clone();
    let mut why = String::new();
    for way in ways(spec, source(spec), cfg!(unix)) {
        let done = try_way(spec, &way, before.latest.as_deref());
        now = look(spec);
        remember(&now);
        if settled(&now, &done) {
            return Ok(now);
        }
        why = done.err().unwrap_or_else(|| "The update ran, but the version did not change.".into());
        eprintln!("[agents] {} update by {way:?}: {why}", spec.id);
    }
    // Newer than it was, though not the newest: that is an update too.
    if matches!((&before.installed, &now.installed), (Some(a), Some(b)) if parts(b) > parts(a)) {
        return Ok(now);
    }
    Err(why)
}

/// Update an agent. Several share npm's global folder: one at a time.
#[tauri::command]
pub async fn agent_update(id: String) -> Result<AgentVersion, String> {
    tauri::async_runtime::spawn_blocking(move || {
        static ONE: Mutex<()> = Mutex::new(());
        let _one = ONE.lock().unwrap_or_else(|e| e.into_inner());
        let spec = agent_spec(&id).filter(|s| !s.update.is_empty()).ok_or("unknown agent")?;
        let now = update_now(spec)?;
        if spec.id == "opencode" {
            crate::agent_setup::ready_opencode();
        }
        Ok(now)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The end of a command's output, without colours.
fn last_words(text: &str) -> String {
    let plain = regex::Regex::new(r"\x1b\[[0-9;?]*[A-Za-z]").unwrap().replace_all(text, "").replace('\r', "\n");
    // Some draw their name in block letters: only lines with words say something.
    let words = |l: &str| l.chars().filter(|c| c.is_alphanumeric()).count() * 2 > l.chars().filter(|c| !c.is_whitespace()).count();
    let lines: Vec<&str> = plain.lines().map(str::trim).filter(|l| words(l)).collect();
    lines[lines.len().saturating_sub(3)..].join(" ").chars().take(400).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_are_found_and_compared() {
        assert_eq!(version_in("codex-cli 0.172.0").as_deref(), Some("0.172.0"));
        assert_eq!(version_in("GitHub Copilot CLI 1.0.125.").as_deref(), Some("1.0.125"));
        assert_eq!(version_in("2025.09.18-7ae6800").as_deref(), Some("2025.09.18-7ae6800"));
        assert_eq!(latest_in(r#"{"name":"9.9.9","version":"1.5.30"}"#).as_deref(), Some("1.5.30"));
        assert_eq!(latest_in("URL=\"https://downloads.cursor.com/lab/2026.12.10-bbb5732/x\"").as_deref(), Some("2026.12.10-bbb5732"));
        assert!(is_outdated("codex", "0.172.0", "0.177.4"));
        assert!(is_outdated("cursor", "2025.09.18-7ae6800", "2026.12.10-bbb5732"));
        assert!(!is_outdated("claude", "2.1.346", "2.1.346"));
        assert!(!is_outdated("claude", "2.1.346", "2.1.99"), "numbers, not text");
        assert!(!is_outdated("amp", "0.0.1797105643-g1", "0.0.1797264054-g2"), "two days of builds");
        assert!(is_outdated("amp", "0.0.1790000000-g1", "0.0.1797264054-g2"));
    }

    #[test]
    fn the_reason_is_words_and_not_a_drawn_logo() {
        let said = "\x1b[0m\n\u{2588}\u{2580}\u{2580}\u{2588} \u{2588}\u{2580}\u{2580}\u{2588}\n\u{2580}\u{2580}\u{2580}\u{2580}\n\u{25cf}  Using method: brew\n\u{2502}\n\u{2514}  Done\n";
        assert_eq!(last_words(said), "\u{25cf}  Using method: brew \u{2514}  Done");
        assert_eq!(last_words("\u{2588}\u{2580}\n---\n"), "");
    }

    #[test]
    fn an_agent_is_updated_the_way_it_was_installed() {
        let src = |p: &str| source_in(Path::new(p), "@x/y");
        assert_eq!(src("/opt/homebrew/Caskroom/codex/0.177.4/bin/codex"), Source::Brew("codex".into(), true));
        assert_eq!(src("/opt/homebrew/Cellar/opencode/1.2.3/bin/opencode"), Source::Brew("opencode".into(), false));
        assert_eq!(src("/opt/homebrew/lib/node_modules/@github/copilot/npm-loader.js"), Source::Npm("/opt/homebrew".into()));
        assert_eq!(src("/Users/a/.nvm/versions/node/v22.1.0/lib/node_modules/@x/y/cli.js"), Source::Npm("/Users/a/.nvm/versions/node/v22.1.0".into()));
        assert_eq!(src("/Users/a/Library/pnpm/global/5/node_modules/.pnpm/y@1/node_modules/y/cli.js"), Source::OtherPackages);
        assert_eq!(src("/Users/a/.opencode/bin/opencode"), Source::Maker);

        let spec = |id: &str| agent_spec(id).unwrap();
        assert_eq!(ways(spec("cursor"), Source::Maker, true), [Way::Own, Way::Installer]);
        assert_eq!(ways(spec("cursor"), Source::Maker, false), [Way::Own]);
        assert_eq!(ways(spec("kilo"), Source::Npm("/p".into()), true), [Way::Own, Way::Npm("/p".into())]);
        // Not whichever npm comes first: the one the agent is in.
        assert_eq!(ways(spec("gemini"), Source::Npm("/p".into()), true), [Way::Npm("/p".into())]);
        assert_eq!(ways(spec("codex"), Source::Brew("codex".into(), true), true), [Way::Own, Way::Brew("codex".into(), true)]);
        assert_eq!(ways(spec("codex"), Source::Even, true).len(), 1);
        assert_eq!(ways(spec("qwen"), Source::Maker, true), [Way::Own]);
    }

    #[test]
    fn the_version_decides_and_not_what_the_updater_said() {
        let v = |installed: Option<&str>, latest: Option<&str>, outdated| AgentVersion {
            id: "opencode".into(),
            installed: installed.map(String::from),
            latest: latest.map(String::from),
            outdated,
            update: String::new(),
        };
        assert!(!settled(&v(Some("1.18.35"), Some("1.19.6"), true), &Ok(())), "said yes, did nothing");
        assert!(settled(&v(Some("1.19.6"), Some("1.19.6"), false), &Err("noise".into())));
        assert!(!settled(&v(None, Some("1.19.6"), false), &Ok(())), "it does not start anymore");
        assert!(!settled(&v(Some("1.18.35"), None, false), &Err("offline".into())));
    }

    #[test]
    fn the_newest_version_is_named() {
        assert_eq!(with_version("opencode upgrade {version}", Some("1.19.6")), "opencode upgrade 1.19.6");
        assert_eq!(with_version("opencode upgrade {version}", None), "opencode upgrade");
        assert_eq!(with_version("https://opencode.ai/install --version {version} --no-modify-path", None), "https://opencode.ai/install --no-modify-path");
        assert_eq!(brew_latest(r#"{"version":"0.177.4"}"#).as_deref(), Some("0.177.4"));
        assert_eq!(brew_latest(r#"{"versions":{"stable":"2.5.1"}}"#).as_deref(), Some("2.5.1"));
    }

    #[cfg(unix)]
    #[test]
    fn the_agent_command_stays_with_whoever_had_it() {
        let dir = std::env::temp_dir().join(format!("even-agent-name-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let link = dir.join("agent");
        let _ = std::fs::remove_file(&link);
        std::os::unix::fs::symlink("/g/grok", &link).unwrap();
        let kept = AgentName(AgentName::of(&link));
        std::fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink("/c/cursor-agent", &link).unwrap();
        drop(kept);
        assert_eq!(std::fs::read_link(&link).unwrap(), Path::new("/g/grok"));
        std::fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink("/c/cursor-agent", &link).unwrap();
        assert!(AgentName::of(&link).is_none(), "Cursor's own stays Cursor's");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// EVEN_UPDATE=cursor,opencode cargo test update_live -- --ignored --nocapture
    #[test]
    #[ignore]
    fn update_live() {
        for id in std::env::var("EVEN_UPDATE").unwrap_or_default().split(',').filter(|s| !s.is_empty()) {
            let spec = agent_spec(id).unwrap();
            println!("{id}: {:?} {:?}", source(spec), ways(spec, source(spec), cfg!(unix)));
            println!("  before {:?}", look(spec));
            println!("  after  {:?}", tauri::async_runtime::block_on(agent_update(id.into())));
        }
    }

    #[test]
    fn every_agent_says_where_its_updates_are() {
        for a in agent_specs() {
            assert!(a.latest.starts_with("npm:") || a.latest.starts_with("https://"), "{}", a.id);
            assert!(!a.update.is_empty(), "{}", a.id);
            assert!(!latest_url(a).contains('{'), "{}", a.id);
        }
    }

    #[test]
    #[ignore]
    fn updates_live() {
        for a in tauri::async_runtime::block_on(agent_updates(true)).unwrap() {
            println!("{a:?}");
        }
    }
}
