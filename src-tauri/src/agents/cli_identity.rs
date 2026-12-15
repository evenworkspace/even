//! Tells an agent's CLI apart from an unrelated program with the same command
//! name. `copilot` is also the AWS Copilot CLI, `kilo` and `amp` are also text
//! editors, `kimi` is also Moonshot's older Python CLI, `agy` is also the
//! Antigravity editor's launcher, and `qwen` is a name people give their own
//! wrapper scripts. Cursor also installs a plain `agent` command, which is
//! Grok's on many machines, so Even only ever looks for `cursor-agent`.
//!
//! The check reads the file. It never runs the program: an unknown program that
//! happens to be called `qwen` could do anything.

use super::*;

/// What to look for in the resolved path, then in the file itself.
struct Identity {
    accept: &'static [&'static str],
    /// Path pieces that belong to a different product.
    reject_path: &'static [&'static str],
    /// The CLI is a standalone executable, so any script is something else.
    native_only: bool,
}

/// None when the command name is the agent's alone.
fn identity(a: Agent) -> Option<Identity> {
    let accept: &[&str] = match a {
        Agent::Antigravity => {
            return Some(Identity {
                accept: &[],
                reject_path: &[".app/", "/.antigravity/", "/Antigravity/bin/"],
                native_only: true,
            })
        }
        // Homebrew's GitHub cask and AWS's formula are both named copilot-cli;
        // only the cask lives under Caskroom.
        Agent::Copilot => &["@github/copilot", "/Caskroom/copilot-cli", "GitHub.Copilot", "github/copilot-cli"],
        Agent::Kilo => &["@kilocode/cli", "kilocode", "Kilo-Org"],
        Agent::Amp => &["/.amp/", "@ampcode/cli", "@sourcegraph/amp", "ampcode"],
        Agent::Kimi => {
            return Some(Identity {
                accept: &["kimi-code"],
                reject_path: &["/kimi-cli/"],
                native_only: false,
            })
        }
        Agent::Qwen => &["qwen-code"],
        Agent::Claude | Agent::Codex | Agent::Opencode | Agent::Grok | Agent::Gemini | Agent::Cursor => return None,
    };
    Some(Identity { accept, reject_path: &[], native_only: false })
}

pub(super) fn needs_check(a: Agent) -> bool {
    identity(a).is_some()
}

/// Whether the program at `path` is really `a`'s CLI.
pub(super) fn is_agent_bin(a: Agent, path: &Path) -> bool {
    let Some(id) = identity(a) else { return true };
    let real = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let shown = real.to_string_lossy().replace('\\', "/");
    if id.reject_path.iter().any(|s| shown.contains(s)) {
        return false;
    }
    if id.native_only {
        return is_native(&real);
    }
    id.accept.iter().any(|s| shown.contains(s)) || file_mentions_cached(&real, id.accept)
}

/// Mach-O, ELF or PE, by magic number.
fn is_native(path: &Path) -> bool {
    use std::io::Read;
    let mut b = [0u8; 4];
    let Ok(mut f) = fs::File::open(path) else { return false };
    if f.read_exact(&mut b).is_err() {
        return false;
    }
    matches!(
        b,
        [0xcf, 0xfa, 0xed, 0xfe] | [0xca, 0xfe, 0xba, 0xbe] | [0x7f, b'E', b'L', b'F'] | [b'M', b'Z', _, _]
    )
}

/// Search the file for any of `needles`. Standalone builds run to hundreds of
/// MB, so it streams, and the answer is kept until the file changes.
fn file_mentions_cached(path: &Path, needles: &[&str]) -> bool {
    type Stamp = (u64, Option<std::time::SystemTime>);
    static CACHE: OnceLock<Mutex<BTreeMap<PathBuf, (Stamp, bool)>>> = OnceLock::new();
    let Ok(md) = fs::metadata(path) else { return false };
    let stamp: Stamp = (md.len(), md.modified().ok());
    let cache = CACHE.get_or_init(Default::default);
    if let Some((s, hit)) = cache.lock().unwrap_or_else(|e| e.into_inner()).get(path) {
        if *s == stamp {
            return *hit;
        }
    }
    let hit = file_mentions(path, needles).unwrap_or(false);
    cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(path.to_path_buf(), (stamp, hit));
    hit
}

fn file_mentions(path: &Path, needles: &[&str]) -> std::io::Result<bool> {
    use std::io::Read;
    const CHUNK: usize = 1 << 20;
    let finders: Vec<_> = needles.iter().map(|n| memchr::memmem::Finder::new(n.as_bytes())).collect();
    // Carry the tail of each chunk over so a match across two is still seen.
    let overlap = needles.iter().map(|n| n.len()).max().unwrap_or(1).saturating_sub(1);
    let mut f = fs::File::open(path)?;
    let mut buf = vec![0u8; overlap + CHUNK];
    let mut kept = 0;
    loop {
        let n = f.read(&mut buf[kept..])?;
        if n == 0 {
            return Ok(false);
        }
        let end = kept + n;
        // npm's Windows shims spell the package path with backslashes.
        for b in &mut buf[kept..end] {
            if *b == b'\\' {
                *b = b'/';
            }
        }
        if finders.iter().any(|x| x.find(&buf[..end]).is_some()) {
            return Ok(true);
        }
        let keep = overlap.min(end);
        buf.copy_within(end - keep..end, 0);
        kept = keep;
    }
}

/// The first of `candidates` (in PATH order) that is really `a`'s CLI, and
/// whether a different program with the same name comes before it.
pub(super) fn pick(a: Agent, candidates: &[PathBuf]) -> Option<(PathBuf, bool)> {
    candidates
        .iter()
        .position(|c| is_agent_bin(a, c))
        .map(|i| (candidates[i].clone(), i > 0))
}

/// What to type in a shell to start the agent: its plain command name, or the
/// full path when that name would start something else.
pub(super) fn program(a: Agent, candidates: &[PathBuf]) -> String {
    match pick(a, candidates) {
        Some((path, true)) => termem::resume::shell_quote(&path.to_string_lossy()),
        _ => a.bin(),
    }
}
