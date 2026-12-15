//! Deep folder search for the "Pin a folder" finder.
//!
//! Builds a cached index of directories under $HOME (pruning noise like
//! node_modules / hidden / build dirs, depth- and time-bounded), then fuzzy-ranks
//! it against a query. The frontend also passes `extra` known folders (pins +
//! recent projects) so those are always searchable and rank well. No crates: a
//! plain std walk + an fzf-style subsequence scorer.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::Serialize;
use tauri::State;

/// Cached (built_at, dir paths). One older than the TTL is still served while a
/// fresh one is built behind it, so only the very first search ever waits.
#[derive(Default)]
pub(crate) struct DirIndex {
    ready: Mutex<Option<(Instant, Arc<Vec<String>>)>>,
    /// Held for the length of a scan (up to BUILD_BUDGET), never while reading.
    building: Mutex<()>,
}

#[derive(Serialize)]
pub struct DirHit {
    path: String,
    /// Last path segment.
    name: String,
    /// Parent dir for display (home collapsed to `~`).
    parent: String,
}

/// Directory names we never descend into or surface — pure noise for a folder
/// finder, and where most of a home dir's file count hides.
const SKIP: &[&str] = &[
    "node_modules", "target", "dist", "build", ".next", ".nuxt", "out", "vendor",
    "__pycache__", "venv", "Pods", "DerivedData", "Caches", "Library", "go",
    ".Trash", "tmp", "site-packages",
    // Windows: AppData hides hundreds of thousands of cache files (npm, cargo,
    // electron, browsers) and is never a project root. Without skipping it the
    // 1.5s index budget is spent walking caches and the user's real folders
    // never get indexed, so the finder looks empty on Windows.
    "AppData", "$Recycle.Bin", "OneDriveTemp",
];

const TTL: Duration = Duration::from_secs(15);
const MAX_DEPTH: usize = 8;
const MAX_COUNT: usize = 40_000;
const BUILD_BUDGET: Duration = Duration::from_millis(1500);

fn home() -> String {
    crate::home_var().unwrap_or_else(|_| "/".to_string())
}

/// Skip hidden dirs (config/cache noise) and the explicit noise list.
fn skip(name: &str) -> bool {
    name.starts_with('.') || SKIP.contains(&name)
}

/// Iterative DFS over $HOME collecting directory paths, bounded by depth, count,
/// and a wall-clock budget so it never stalls the UI on a huge tree.
fn build_index(root: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut stack: Vec<(PathBuf, usize)> = vec![(PathBuf::from(root), 0)];
    let deadline = Instant::now() + BUILD_BUDGET;
    while let Some((dir, depth)) = stack.pop() {
        if out.len() >= MAX_COUNT || Instant::now() > deadline {
            break;
        }
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.flatten() {
            // file_type() does NOT follow symlinks, so symlinked dirs read as
            // symlinks (is_dir false) and are skipped — no loops.
            if !entry.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if skip(&name) {
                continue;
            }
            let p = entry.path();
            out.push(p.to_string_lossy().into_owned());
            if depth + 1 < MAX_DEPTH {
                stack.push((p, depth + 1));
            }
        }
    }
    out
}

impl DirIndex {
    fn cached(&self) -> Option<(Instant, Arc<Vec<String>>)> {
        self.ready.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Rescan unless a fresh index is there already (or appears while waiting).
    fn refresh(&self, scan: impl FnOnce() -> Vec<String>) {
        let _one = self.building.lock().unwrap_or_else(|e| e.into_inner());
        if self.cached().is_some_and(|(t, _)| t.elapsed() <= TTL) {
            return;
        }
        let built = Arc::new(scan());
        *self.ready.lock().unwrap_or_else(|e| e.into_inner()) = Some((Instant::now(), built));
    }

    /// The folders to search now. Waits for a scan only when there is none yet.
    fn dirs(&self, scan: impl FnOnce() -> Vec<String>) -> Arc<Vec<String>> {
        if self.cached().is_none() {
            self.refresh(scan);
        }
        self.cached().map(|(_, d)| d).unwrap_or_default()
    }
}

/// fzf-style subsequence score: every query char must appear in order; reward
/// matches that are consecutive, at a word boundary, or at the start; penalize a
/// late first match and long text. `None` if not all chars match. Inputs lowercased.
fn fuzzy(q: &str, t: &str) -> Option<i32> {
    let (qb, tb) = (q.as_bytes(), t.as_bytes());
    if qb.is_empty() {
        return Some(0);
    }
    let mut score = 0i32;
    let mut qi = 0usize;
    let mut prev_match = false;
    let mut prev_sep = true; // start counts as a boundary
    let mut first: Option<usize> = None;
    for (i, &c) in tb.iter().enumerate() {
        let m = qi < qb.len() && c == qb[qi];
        if m {
            if first.is_none() {
                first = Some(i);
            }
            score += 2;
            if prev_match {
                score += 6;
            }
            if prev_sep {
                score += 8;
            }
            qi += 1;
        }
        prev_match = m;
        prev_sep = matches!(c, b'/' | b'\\' | b'_' | b'-' | b'.' | b' ');
    }
    if qi != qb.len() {
        return None;
    }
    score -= first.unwrap_or(0).min(20) as i32; // leading-gap penalty
    score -= (tb.len() as i32) / 8; // prefer shorter
    Some(score)
}

/// Score a candidate path: best of (basename match, full ~path match), with
/// exact/prefix bonuses and a shallow-path preference.
fn score_candidate(q: &str, path: &str, home: &str) -> Option<i32> {
    // Path-based so it works with both `/` (unix) and `\` (Windows) separators.
    let name = Path::new(path)
        .file_name()
        .map(|s| s.to_string_lossy().to_lowercase())
        .unwrap_or_else(|| path.to_lowercase());
    let rel = path
        .strip_prefix(home)
        .map(|r| format!("~{r}"))
        .unwrap_or_else(|| path.to_string())
        .to_lowercase();

    let name_s = fuzzy(q, &name);
    let path_s = fuzzy(q, &rel).map(|s| s - 6); // path matches weighted below name
    let mut best = match (name_s, path_s) {
        (Some(a), Some(b)) => a.max(b),
        (Some(a), None) => a,
        (None, Some(b)) => b,
        (None, None) => return None,
    };
    if name == q {
        best += 40;
    } else if name.starts_with(q) {
        best += 18;
    }
    best -= path.matches(|c| c == '/' || c == '\\').count() as i32; // shallower wins ties
    Some(best)
}

fn hit(path: &str, home: &str) -> DirHit {
    let p = Path::new(path);
    let name = p
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string());
    let parent = p
        .parent()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let parent_disp = parent
        .strip_prefix(home)
        .map(|r| format!("~{r}"))
        .unwrap_or(parent);
    DirHit { path: path.to_string(), name, parent: parent_disp }
}

/// Warm the index (called when the finder opens) so the first keystroke is instant.
/// `async`: a plain command runs on the window's own thread, and this scan froze
/// the whole app for as long as it took.
#[tauri::command(async)]
pub fn dir_index_warm(state: State<DirIndex>) {
    state.refresh(|| build_index(&home()));
}

/// Rank folders against `query`. `extra` = known folders (pins + recent projects)
/// that are always considered. Empty query → just the known folders.
#[tauri::command(async)]
pub fn dir_search(state: State<DirIndex>, query: String, extra: Vec<String>) -> Vec<DirHit> {
    let home = home();
    let q = query.trim().to_lowercase();

    if q.is_empty() {
        let mut seen = HashSet::new();
        return extra
            .into_iter()
            .filter(|p| seen.insert(p.clone()))
            .take(40)
            .map(|p| hit(&p, &home))
            .collect();
    }

    let index = state.dirs(|| build_index(&home));
    let mut seen = HashSet::new();
    let mut scored: Vec<(i32, String)> = extra
        .into_iter()
        .chain(index.iter().cloned())
        .filter(|p| seen.insert(p.clone()))
        .filter_map(|p| score_candidate(&q, &p, &home).map(|s| (s, p)))
        .collect();
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.len().cmp(&b.1.len())));
    scored.into_iter().take(60).map(|(_, p)| hit(&p, &home)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_search_never_waits_for_a_rescan() {
        let ix = DirIndex::default();
        assert_eq!(*ix.dirs(|| vec!["/a".into()]), ["/a"]);
        // Old enough to rescan: still answered from what is there.
        ix.ready.lock().unwrap().as_mut().unwrap().0 = Instant::now() - TTL * 2;
        let scanning = ix.building.lock().unwrap();
        assert_eq!(*ix.dirs(|| panic!("must not scan")), ["/a"]);
        drop(scanning);
        ix.refresh(|| vec!["/a".into(), "/b".into()]);
        assert_eq!(ix.dirs(|| panic!("must not scan")).len(), 2);
        ix.refresh(|| panic!("fresh: nothing to do"));
    }
}
