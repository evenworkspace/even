//! The shared memory MCP (`termem`): recall, search and the board, for every
//! coding agent.
//!
//! The termem engine is compiled into Even, so Even serves its MCP itself
//! (`<even> shared-memory`, stdio) and nothing is downloaded. Up to 0.0.38 Even
//! installed `@termem/cli` from npm for this, which needed Node.js and a second
//! copy of the engine; `retire_managed_cli` removes that copy once no agent
//! points at it. A termem the user installed themselves is never touched.
//!
//! The MCP keeps the name `termem`: agents' saved permissions name its tools.

use std::path::{Path, PathBuf};

use super::McpDef;

/// `even shared-memory`: argv[1] that turns this binary into the MCP server.
pub(crate) const SERVE_ARG: &str = "shared-memory";

/// Serve over stdio until the agent closes the pipe. Runs before any app setup.
pub(crate) fn serve() -> i32 {
    match termem::mcp::serve() {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("even shared-memory: {e}");
            1
        }
    }
}

/// A path to this binary that stays valid across launches. An AppImage runs from
/// a mount that disappears on exit, and macOS may run a fresh download from a
/// random folder, so agents get a link Even refreshes on every launch. It must be
/// a link: macOS kills a copy of a signed app's binary outside its bundle.
#[cfg(unix)]
fn link_path() -> PathBuf {
    super::even_dir().join("bin").join("even-shared-memory")
}

fn own_binary() -> Option<PathBuf> {
    #[cfg(target_os = "linux")]
    if let Some(p) = std::env::var_os("APPIMAGE").map(PathBuf::from).filter(|p| p.is_file()) {
        return Some(p);
    }
    std::env::current_exe().ok()
}

#[cfg(unix)]
fn point_link(link: &Path, target: &Path) -> std::io::Result<()> {
    if std::fs::read_link(link).ok().as_deref() == Some(target) {
        return Ok(());
    }
    if let Some(dir) = link.parent() {
        std::fs::create_dir_all(dir)?;
    }
    // Swapped in whole, so an agent starting right now never finds it missing.
    let tmp = link.with_extension(format!("{}.tmp", std::process::id()));
    let _ = std::fs::remove_file(&tmp);
    std::os::unix::fs::symlink(target, &tmp)?;
    std::fs::rename(&tmp, link)
}

/// Point the link at the running build. Not called by the dev app, which must not
/// take over the agents of the installed one.
pub(super) fn refresh_link() -> Result<(), String> {
    #[cfg(unix)]
    {
        let exe = own_binary().ok_or("could not locate Even's own binary")?;
        point_link(&link_path(), &exe).map_err(|e| e.to_string())?;
    }
    Ok(())
}

fn command() -> String {
    #[cfg(unix)]
    if link_path().exists() {
        return link_path().to_string_lossy().into_owned();
    }
    own_binary().map(|p| p.to_string_lossy().into_owned()).unwrap_or_else(|| "even".into())
}

pub(super) fn mcp_def() -> McpDef {
    McpDef::Stdio { command: command(), args: vec![SERVE_ARG.to_string()], env: Default::default() }
}

/// The engine's own skill text, minus the parts about installing or running the
/// separate `termem` program.
pub(super) fn skill_text() -> String {
    let src = termem::wrappers::for_agent("claude").unwrap_or_default().replace("\r\n", "\n");
    let mut out = String::new();
    let mut skipping = false;
    for line in src.lines() {
        if line.starts_with("compatibility:") {
            skipping = true;
            continue;
        }
        // The value runs on over indented lines.
        if skipping && line.starts_with(' ') {
            continue;
        }
        skipping = false;
        if line.starts_with("## Resuming, not just recalling") {
            break;
        }
        out.push_str(line);
        out.push('\n');
    }
    out.push_str(
        "## Resuming, not just recalling\n\n\
         When the user wants to re-open a past session rather than hear about it, point them to\n\
         Sessions in Even's sidebar, which reopens it in the right tool and folder. Prefer a\n\
         summarised handoff (recall, then a fresh session primed with it) over replaying a long\n\
         transcript: it is cheaper and cleaner.\n",
    );
    out
}

/// Remove the npm copy Even used to install under `~/.even/npm`, unless one of
/// `in_use` (the commands agents have registered) still runs it.
pub(super) fn retire_managed_cli(prefix: &Path, in_use: &[String]) -> bool {
    if in_use.iter().any(|c| Path::new(c).starts_with(prefix)) {
        return false;
    }
    let mut removed = false;
    for pkg in ["lib/node_modules/@termem", "node_modules/@termem"] {
        removed |= std::fs::remove_dir_all(prefix.join(pkg)).is_ok();
    }
    for shim in ["bin/termem", "termem", "termem.cmd", "termem.ps1"] {
        removed |= std::fs::remove_file(prefix.join(shim)).is_ok();
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skill_has_the_workflow_but_no_separate_program() {
        let s = skill_text();
        assert!(s.starts_with("---\nname: termem\n"), "{s}");
        assert!(s.contains("\n---\n\n# termem"), "frontmatter must stay closed");
        assert!(s.contains("## Scope & safety") && s.contains("save_summary"));
        for gone in ["compatibility:", "cargo install", "claude mcp add", "termem resume"] {
            assert!(!s.contains(gone), "still mentions {gone}");
        }
        assert_eq!(s.matches("## Resuming").count(), 1);
    }

    #[test]
    fn agents_are_given_even_itself() {
        let McpDef::Stdio { command, args, .. } = mcp_def() else { panic!("stdio expected") };
        assert_eq!(args, [SERVE_ARG]);
        assert!(Path::new(&command).is_absolute(), "{command}");
    }

    #[cfg(unix)]
    #[test]
    fn link_follows_the_app_and_replaces_a_stale_one() {
        let d = std::env::temp_dir().join(format!("even-smem-link-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let link = d.join("bin/even-shared-memory");
        point_link(&link, Path::new("/old/gone")).unwrap();
        point_link(&link, Path::new("/new/app")).unwrap();
        point_link(&link, Path::new("/new/app")).unwrap();
        assert_eq!(std::fs::read_link(&link).unwrap(), Path::new("/new/app"));
        assert_eq!(std::fs::read_dir(d.join("bin")).unwrap().count(), 1, "no temp left behind");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn old_npm_copy_goes_only_when_unused_and_alone() {
        let p = std::env::temp_dir().join(format!("even-smem-npm-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        for f in ["lib/node_modules/@termem/cli/bin/termem.js", "lib/node_modules/other/x.js", "bin/termem"] {
            let f = p.join(f);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(f, "x").unwrap();
        }
        let used = p.join("bin/termem").to_string_lossy().into_owned();
        assert!(!retire_managed_cli(&p, &[used]));
        assert!(p.join("bin/termem").exists());
        assert!(retire_managed_cli(&p, &["/Users/x/.cargo/bin/termem".into()]));
        assert!(!p.join("bin/termem").exists() && !p.join("lib/node_modules/@termem").exists());
        assert!(p.join("lib/node_modules/other/x.js").exists());
        assert!(!retire_managed_cli(&p, &[]), "nothing left to remove");
        let _ = std::fs::remove_dir_all(&p);
    }
}
