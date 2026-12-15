//! Process-spawn helper. On Windows, a console subprocess flashes a console
//! window that steals focus from the in-app terminal; CREATE_NO_WINDOW hides
//! it. No-op on unix.
use std::ffi::OsStr;
use std::process::Command;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// A `Command` that won't pop a console window on Windows.
pub fn command(program: impl AsRef<OsStr>) -> Command {
    #[allow(unused_mut)]
    let mut c = Command::new(program);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(CREATE_NO_WINDOW);
    }
    c
}

/// `git`. On a Mac without Apple's developer tools `/usr/bin/git` is a stand-in
/// that opens an "install developer tools" window every time it runs, so it is
/// not run there: the command fails to start, as when git isn't installed.
pub fn git() -> Command {
    #[cfg(target_os = "macos")]
    if !mac_git_works() {
        return command("/var/empty/git-is-not-installed");
    }
    command("git")
}

#[cfg(target_os = "macos")]
fn mac_git_works() -> bool {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    // Yes is kept; no is asked again, since the tools can be installed any time.
    static KNOWN: Mutex<Option<(bool, Instant)>> = Mutex::new(None);
    let mut known = KNOWN.lock().unwrap_or_else(|e| e.into_inner());
    if let Some((works, at)) = *known {
        if works || at.elapsed() < Duration::from_secs(20) {
            return works;
        }
    }
    let first = std::env::var_os("PATH")
        .and_then(|p| std::env::split_paths(&p).map(|d| d.join("git")).find(|g| g.is_file()));
    // Asking where the tools are never opens the window.
    let works = match first {
        Some(g) if g != std::path::Path::new("/usr/bin/git") => true,
        _ => command("/usr/bin/xcode-select")
            .arg("-p")
            .output()
            .is_ok_and(|o| o.status.success() && std::path::Path::new(String::from_utf8_lossy(&o.stdout).trim()).is_dir()),
    };
    *known = Some((works, Instant::now()));
    works
}
