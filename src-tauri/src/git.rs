//! Git awareness: status (branch, ahead/behind, changed files) + a file's
//! content at HEAD (for the diff view). Plain `git` subprocess calls, like the
//! agent worktree helpers.

use serde::Serialize;

fn git(repo: &str, args: &[&str]) -> Result<String, String> {
    let out = crate::proc::command("git")
        .arg("-C")
        .arg(repo)
        .args(args)
        .output()
        .map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

fn repo_root(cwd: &str) -> Option<String> {
    git(cwd, &["rev-parse", "--show-toplevel"])
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

#[derive(Serialize)]
pub struct GitFile {
    /// Path relative to the repo root.
    path: String,
    /// Two-letter porcelain status (e.g. " M", "M ", "??", "A ").
    status: String,
    /// True if there's a staged (index) change.
    staged: bool,
}

#[derive(Serialize, Default)]
pub struct GitStatus {
    is_repo: bool,
    /// Repo root (absolute); join with a file `path` to get an absolute path.
    root: String,
    branch: String,
    /// Commits ahead of upstream (≈ unpushed) and behind it.
    ahead: i64,
    behind: i64,
    files: Vec<GitFile>,
}

// Every command in this module is `async` and runs its git subprocess off the
// main thread (crate::offmain): sync commands execute inside the webview IPC
// handler on the main thread, so a slow repo or a network push would freeze
// the whole UI (git_status is polled by the git panel/badges; push can take
// tens of seconds).

/// Current branch name for a directory ("" when not a repo; "HEAD" when
/// detached). rev-parse only — cheap enough for the terminal tab titles'
/// slow poll, and correct inside worktrees and subdirectories.
#[tauri::command]
pub async fn git_branch(cwd: String) -> String {
    crate::offmain::run(move || {
        git(&cwd, &["rev-parse", "--abbrev-ref", "HEAD"])
            .map(|s| s.trim().to_string())
            .unwrap_or_default()
    })
    .await
    .unwrap_or_default()
}

/// Working-tree status for a directory. `is_repo:false` if it's not a git repo.
#[tauri::command]
pub async fn git_status(cwd: String) -> GitStatus {
    crate::offmain::run(move || git_status_impl(&cwd)).await.unwrap_or_default()
}

fn git_status_impl(cwd: &str) -> GitStatus {
    let Some(root) = repo_root(&cwd) else {
        return GitStatus::default();
    };
    let out = match git(&cwd, &["status", "--porcelain=v1", "-b", "--untracked-files=all"]) {
        Ok(s) => s,
        Err(_) => return GitStatus::default(),
    };
    let mut st = GitStatus {
        is_repo: true,
        root,
        ..Default::default()
    };
    for line in out.lines() {
        if let Some(rest) = line.strip_prefix("## ") {
            // e.g. "main...origin/main [ahead 1, behind 2]" or "main"
            st.branch = rest.split("...").next().unwrap_or(rest).trim().to_string();
            if let (Some(a), Some(b)) = (rest.find('['), rest.find(']')) {
                for part in rest[a + 1..b].split(',') {
                    let p = part.trim();
                    if let Some(n) = p.strip_prefix("ahead ") {
                        st.ahead = n.trim().parse().unwrap_or(0);
                    } else if let Some(n) = p.strip_prefix("behind ") {
                        st.behind = n.trim().parse().unwrap_or(0);
                    }
                }
            }
        } else if line.len() >= 4 {
            let x = &line[0..1];
            let y = &line[1..2];
            st.files.push(GitFile {
                path: line[3..].to_string(),
                status: format!("{x}{y}"),
                staged: x != " " && x != "?",
            });
        }
    }
    st
}

/// A file's content at HEAD (the "original" side of a diff). Err for a new file
/// (not in HEAD) — the caller treats that as an empty original.
#[tauri::command]
pub async fn git_file_head(cwd: String, path: String) -> Result<String, String> {
    crate::offmain::run(move || {
        let root = repo_root(&cwd).ok_or("not a git repo")?;
        let rel = path
            .strip_prefix(&root)
            .map(|s| s.trim_start_matches('/').to_string())
            .unwrap_or(path);
        git(&root, &["show", &format!("HEAD:{rel}")])
    })
    .await?
}

#[derive(Serialize)]
pub struct Commit {
    hash: String,
    subject: String,
}

/// Commit list: `unpushed` = commits not on the upstream (`@{u}..HEAD`); else
/// the last 30 commits. Empty if no upstream / no commits.
#[tauri::command]
pub async fn git_log(cwd: String, unpushed: bool) -> Vec<Commit> {
    crate::offmain::run(move || git_log_impl(&cwd, unpushed)).await.unwrap_or_default()
}

fn git_log_impl(cwd: &str, unpushed: bool) -> Vec<Commit> {
    let args: &[&str] = if unpushed {
        &["log", "@{u}..HEAD", "--pretty=format:%h%x1f%s"]
    } else {
        &["log", "-30", "--pretty=format:%h%x1f%s"]
    };
    let out = match git(&cwd, args) {
        Ok(s) => s,
        Err(_) => return vec![],
    };
    out.lines()
        .filter_map(|l| {
            let mut p = l.splitn(2, '\u{1f}');
            Some(Commit {
                hash: p.next()?.to_string(),
                subject: p.next().unwrap_or("").to_string(),
            })
        })
        .collect()
}

/// Stage / unstage a path (relative to the repo root).
#[tauri::command]
pub async fn git_stage(cwd: String, path: String) -> Result<(), String> {
    crate::offmain::run(move || git(&cwd, &["add", "--", &path]).map(|_| ())).await?
}

#[tauri::command]
pub async fn git_unstage(cwd: String, path: String) -> Result<(), String> {
    crate::offmain::run(move || git(&cwd, &["restore", "--staged", "--", &path]).map(|_| ())).await?
}

/// Commit the staged changes.
#[tauri::command]
pub async fn git_commit(cwd: String, message: String) -> Result<String, String> {
    crate::offmain::run(move || git(&cwd, &["commit", "-m", &message])).await?
}

/// Push the current branch (setting upstream the first time).
#[tauri::command]
pub async fn git_push(cwd: String) -> Result<String, String> {
    crate::offmain::run(move || match git(&cwd, &["push"]) {
        Ok(s) => Ok(s),
        Err(e) if e.contains("upstream") => git(&cwd, &["push", "-u", "origin", "HEAD"]),
        Err(e) => Err(e),
    })
    .await?
}

#[derive(Serialize)]
pub struct Branch {
    name: String,
    current: bool,
}

/// Local branches, most-recently-committed first, with the current one flagged.
#[tauri::command]
pub async fn git_branches(cwd: String) -> Vec<Branch> {
    crate::offmain::run(move || git_branches_impl(&cwd)).await.unwrap_or_default()
}

fn git_branches_impl(cwd: &str) -> Vec<Branch> {
    // %(HEAD) is "*" for the checked-out branch, " " otherwise.
    let out = match git(
        cwd,
        &[
            "for-each-ref",
            "--sort=-committerdate",
            "--format=%(HEAD)%1f%(refname:short)",
            "refs/heads",
        ],
    ) {
        Ok(s) => s,
        Err(_) => return vec![],
    };
    out.lines()
        .filter_map(|l| {
            let mut p = l.splitn(2, '\u{1f}');
            let head = p.next()?;
            let name = p.next()?.trim().to_string();
            if name.is_empty() {
                return None;
            }
            Some(Branch {
                name,
                current: head.trim() == "*",
            })
        })
        .collect()
}

/// Switch to an existing local branch. git refuses (and we surface the error)
/// when the working tree has changes that the switch would overwrite, so this
/// never clobbers uncommitted work.
#[tauri::command]
pub async fn git_checkout(cwd: String, branch: String) -> Result<String, String> {
    crate::offmain::run(move || git(&cwd, &["checkout", &branch])).await?
}

/// Create a fresh git worktree for `cwd`'s repo, OUTSIDE the repo, at
/// `~/.even/worktrees/<repo-basename>/<name>` on a new branch `even/<name>`
/// branched from the current HEAD. If the path or the branch already exists, a
/// numeric suffix is appended (`<name>-2`, `<name>-3`, …). Returns the new
/// worktree's absolute path. Errs if `cwd` isn't a git repo — the caller falls
/// back to a plain same-cwd split.
#[tauri::command]
pub async fn create_worktree(cwd: String, name: String) -> Result<String, String> {
    crate::offmain::run(move || create_worktree_impl(&cwd, &name)).await?
}

fn create_worktree_impl(cwd: &str, name: &str) -> Result<String, String> {
    let root = repo_root(cwd).ok_or("not a git repo")?;
    let home = crate::home_var().map_err(|e| e.to_string())?;
    let repo_base = std::path::Path::new(&root)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "repo".into());
    let dir = format!("{home}/.even/worktrees/{repo_base}");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;

    // Find a free <path>/<branch> pair: a worktree dir that doesn't exist yet AND
    // a branch name git doesn't already know (rev-parse errs on an unknown ref).
    let mut n = 1u32;
    let (path, branch) = loop {
        let suffix = if n == 1 { String::new() } else { format!("-{n}") };
        let leaf = format!("{name}{suffix}");
        let cand_path = format!("{dir}/{leaf}");
        let cand_branch = format!("even/{leaf}");
        let path_free = !std::path::Path::new(&cand_path).exists();
        let branch_free = git(
            &root,
            &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{cand_branch}")],
        )
        .is_err();
        if path_free && branch_free {
            break (cand_path, cand_branch);
        }
        n += 1;
        if n > 9999 {
            return Err("could not find a free worktree name".into());
        }
    };

    // `worktree add <path> -b <branch>` branches from the current HEAD.
    git(&root, &["worktree", "add", &path, "-b", &branch])?;
    Ok(path)
}

/// Where a pane should go to work on `branch` without touching any other pane.
///
/// Panes in one project share a working tree, so a plain `git checkout` in one
/// of them switched every terminal of the project at once. Instead a pane moves
/// to the working tree that HAS the branch checked out: an existing worktree
/// (or the main checkout) when one does, otherwise a new worktree under
/// `~/.even/worktrees/<repo>/<branch>`. `create` makes the branch off the
/// pane's current HEAD when it does not exist yet; a branch that only exists on
/// `origin` is checked out tracking it.
#[derive(serde::Serialize)]
pub struct BranchTree {
    path: String,
    created: bool,
}

#[tauri::command]
pub async fn worktree_for_branch(
    cwd: String,
    branch: String,
    create: bool,
    repo: Option<String>,
) -> Result<BranchTree, String> {
    crate::offmain::run(move || {
        // The sidebar asks on behalf of the focused pane: only act when that pane
        // is in the same repository (any of its worktrees).
        if let Some(repo) = repo.as_deref() {
            if common_dir(cwd.as_str()) != common_dir(repo) || common_dir(repo).is_none() {
                return Err(NOT_SAME_REPO.to_string());
            }
        }
        worktree_for_branch_impl(&cwd, &branch, create)
    })
    .await?
}

/// Returned when the pane is not in the repository the caller named.
const NOT_SAME_REPO: &str = "NOT_SAME_REPO";

/// The shared .git directory, identical for a repo and all its worktrees.
fn common_dir(cwd: &str) -> Option<String> {
    git(cwd, &["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .ok()
        .map(|s| s.trim().trim_end_matches('/').to_string())
        .filter(|s| !s.is_empty())
}

/// `git worktree list --porcelain` -> (path, branch short name) pairs.
fn parse_worktree_branches(porcelain: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut path: Option<String> = None;
    for line in porcelain.lines() {
        if let Some(p) = line.strip_prefix("worktree ") {
            path = Some(p.to_string());
        } else if let Some(b) = line.strip_prefix("branch refs/heads/") {
            if let Some(p) = &path {
                out.push((p.clone(), b.to_string()));
            }
        } else if line.is_empty() {
            path = None;
        }
    }
    out
}

/// A filesystem-safe directory name for a branch (`feat/login` -> `feat-login`).
fn branch_dir_name(branch: &str) -> String {
    let s: String = branch
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' { c } else { '-' })
        .collect();
    let s = s.trim_matches(|c| c == '-' || c == '.').to_string();
    if s.is_empty() { "branch".into() } else { s }
}

fn worktree_for_branch_impl(cwd: &str, branch: &str, create: bool) -> Result<BranchTree, String> {
    let home = crate::home_var().map_err(|e| e.to_string())?;
    worktree_for_branch_in(cwd, branch, create, &format!("{home}/.even/worktrees"))
}

/// `worktree_for_branch` with the worktrees directory passed in (tests use a
/// temp dir instead of ~/.even/worktrees).
fn worktree_for_branch_in(cwd: &str, branch: &str, create: bool, worktrees: &str) -> Result<BranchTree, String> {
    let branch = branch.trim();
    if branch.is_empty() || branch.starts_with('-') {
        return Err("invalid branch name".into());
    }
    git(cwd, &["check-ref-format", "--branch", branch]).map_err(|_| format!("invalid branch name: {branch}"))?;
    let root = repo_root(cwd).ok_or("not a git repo")?;

    let list = git(&root, &["worktree", "list", "--porcelain"])?;
    if let Some((path, _)) = parse_worktree_branches(&list).into_iter().find(|(_, b)| b == branch) {
        return Ok(BranchTree { path, created: false });
    }

    // Name the folder after the MAIN repo, even when the pane sits in a worktree.
    let common = git(&root, &["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .map(|s| s.trim().to_string())
        .unwrap_or_default();
    let main_root = std::path::Path::new(&common)
        .parent()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|| root.clone());
    let repo_base = std::path::Path::new(&main_root)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "repo".into());
    let dir = format!("{worktrees}/{repo_base}");
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let base = branch_dir_name(branch);
    let mut path = format!("{dir}/{base}");
    let mut n = 2;
    while std::path::Path::new(&path).exists() {
        path = format!("{dir}/{base}-{n}");
        n += 1;
    }

    let local = git(&root, &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{branch}")]).is_ok();
    let remote = format!("origin/{branch}");
    if local {
        git(&root, &["worktree", "add", &path, branch])?;
    } else if git(&root, &["rev-parse", "--verify", "--quiet", &format!("refs/remotes/{remote}")]).is_ok() {
        git(&root, &["worktree", "add", "--track", "-b", branch, &path, &remote])?;
    } else if create {
        // Branch off the pane's own HEAD, not the main checkout's.
        let head = git(cwd, &["rev-parse", "HEAD"])?.trim().to_string();
        git(&root, &["worktree", "add", "-b", branch, &path, &head])?;
    } else {
        return Err(format!("no branch named {branch}"));
    }
    // Resolved, the way `git worktree list` reports it later, so the same tree
    // always compares equal (on macOS /var is /private/var).
    let path = std::fs::canonicalize(&path).map(|p| p.to_string_lossy().into_owned()).unwrap_or(path);
    Ok(BranchTree { path, created: true })
}

/// Remove a worktree previously created by `create_worktree` (best-effort
/// cleanup when its pane is closed). Resolves the main repo from the worktree's
/// shared git dir so the removal runs from a stable working tree, then forces
/// the removal and prunes stale entries. The branch is left in place so any
/// committed work survives. Never errors (best-effort).
#[tauri::command]
pub async fn remove_worktree(path: String) -> Result<(), String> {
    crate::offmain::run(move || remove_worktree_impl(path)).await?
}

fn remove_worktree_impl(path: String) -> Result<(), String> {
    // The shared git dir is `<main>/.git`; its parent is the main worktree.
    let repo = git(&path, &["rev-parse", "--path-format=absolute", "--git-common-dir"])
        .ok()
        .and_then(|d| {
            std::path::Path::new(d.trim())
                .parent()
                .map(|p| p.to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| path.clone());
    let _ = git(&repo, &["worktree", "remove", "--force", &path]);
    let _ = git(&repo, &["worktree", "prune"]);
    Ok(())
}

#[derive(Serialize)]
pub struct WorktreeInfo {
    /// Absolute path to the worktree's working directory.
    path: String,
    /// Branch checked out there (short name, e.g. "even/foo"); empty if detached.
    branch: String,
    /// Short HEAD sha (7 chars).
    head: String,
    /// True for the repo's primary (main) worktree — never removable.
    is_main: bool,
    /// True when this worktree is the one that contains `cwd` (the active pane).
    is_current: bool,
}

fn push_worktree(list: &mut Vec<WorktreeInfo>, current: &Option<String>, path: String, head: String, branch: String) {
    // The first record git emits is always the main worktree.
    let is_main = list.is_empty();
    let is_current = current.as_deref() == Some(path.as_str());
    list.push(WorktreeInfo { path, branch, head, is_main, is_current });
}

/// List every worktree of `cwd`'s repo (main + linked), parsed from
/// `git worktree list --porcelain`. `is_current` marks the worktree that
/// contains `cwd`. Err if `cwd` isn't a git repo.
#[tauri::command]
pub async fn list_worktrees(cwd: String) -> Result<Vec<WorktreeInfo>, String> {
    crate::offmain::run(move || list_worktrees_impl(&cwd)).await?
}

fn list_worktrees_impl(cwd: &str) -> Result<Vec<WorktreeInfo>, String> {
    repo_root(cwd).ok_or("not a git repo")?;
    // Absolute toplevel of the worktree holding `cwd` → marks the current row.
    let current = git(&cwd, &["rev-parse", "--show-toplevel"])
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let out = git(&cwd, &["worktree", "list", "--porcelain"])?;

    // Records are separated by a blank line; "worktree <path>" starts each one.
    let mut list: Vec<WorktreeInfo> = Vec::new();
    let mut path: Option<String> = None;
    let mut head = String::new();
    let mut branch = String::new();
    for line in out.lines() {
        if let Some(p) = line.strip_prefix("worktree ") {
            if let Some(prev) = path.take() {
                push_worktree(&mut list, &current, prev, std::mem::take(&mut head), std::mem::take(&mut branch));
            }
            path = Some(p.trim().to_string());
        } else if let Some(h) = line.strip_prefix("HEAD ") {
            head = h.trim().chars().take(7).collect();
        } else if let Some(b) = line.strip_prefix("branch ") {
            branch = b.trim().trim_start_matches("refs/heads/").to_string();
        }
        // "detached"/"bare"/"locked"/blank lines are ignored — a detached HEAD
        // simply keeps an empty branch.
    }
    if let Some(prev) = path.take() {
        push_worktree(&mut list, &current, prev, head, branch);
    }
    Ok(list)
}

/// Force-delete a local branch (`git branch -D <branch>`). Used by the worktree
/// manager to optionally drop a removed worktree's `even/<name>` branch. `cwd`
/// must be a working tree other than the one on that branch (git refuses to
/// delete a branch that's checked out in a worktree). Errors surface.
#[tauri::command]
pub async fn delete_branch(cwd: String, branch: String) -> Result<(), String> {
    crate::offmain::run(move || git(&cwd, &["branch", "-D", &branch]).map(|_| ())).await?
}

/// Prune stale worktree admin entries (`git worktree prune`) for `cwd`'s repo.
#[tauri::command]
pub async fn prune_worktrees(cwd: String) -> Result<(), String> {
    crate::offmain::run(move || git(&cwd, &["worktree", "prune"]).map(|_| ())).await?
}

#[cfg(test)]
mod branch_tree_tests {
    use super::*;

    #[test]
    fn worktree_branches_parse_from_porcelain() {
        let p = "worktree /r\nHEAD abc\nbranch refs/heads/main\n\nworktree /w/feat\nHEAD def\nbranch refs/heads/feat/x\n\nworktree /w/det\nHEAD 123\ndetached\n";
        assert_eq!(
            parse_worktree_branches(p),
            vec![("/r".to_string(), "main".to_string()), ("/w/feat".to_string(), "feat/x".to_string())]
        );
    }

    #[test]
    fn a_branch_switch_moves_one_pane_and_leaves_the_shared_checkout_alone() {
        let tmp = std::env::temp_dir().join(format!("even-branch-tree-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let repo = tmp.join("proj");
        std::fs::create_dir_all(&repo).unwrap();
        let r = repo.to_string_lossy().into_owned();
        let wts = tmp.join("wts").to_string_lossy().into_owned();
        let sh = |args: &[&str]| git(&r, args).unwrap();
        sh(&["init", "-q", "-b", "main"]);
        sh(&["-c", "user.email=t@t", "-c", "user.name=t", "commit", "-q", "--allow-empty", "-m", "init"]);
        sh(&["branch", "feat-one"]);
        let root = repo_root(&r).unwrap();

        // The branch the main checkout has: go there, nothing created.
        let main = worktree_for_branch_in(&r, "main", false, &wts).unwrap();
        assert_eq!((main.path.as_str(), main.created), (root.as_str(), false));

        // Another existing branch: a new worktree; the main checkout keeps main.
        let one = worktree_for_branch_in(&r, "feat-one", false, &wts).unwrap();
        assert!(one.created && one.path.ends_with("/proj/feat-one"), "{}", one.path);
        assert_eq!(git(&r, &["branch", "--show-current"]).unwrap().trim(), "main");
        assert_eq!(git(&one.path, &["branch", "--show-current"]).unwrap().trim(), "feat-one");

        // Asking again (from either tree) reuses it.
        let again = worktree_for_branch_in(&one.path, "feat-one", false, &wts).unwrap();
        assert_eq!((again.path.as_str(), again.created), (one.path.as_str(), false));

        // A new branch is created off the asking pane's HEAD only when asked to.
        assert!(worktree_for_branch_in(&r, "feat/two", false, &wts).is_err());
        let two = worktree_for_branch_in(&one.path, "feat/two", true, &wts).unwrap();
        assert!(two.created && two.path.ends_with("/proj/feat-two"), "{}", two.path);
        assert_eq!(git(&two.path, &["branch", "--show-current"]).unwrap().trim(), "feat/two");
        assert!(worktree_for_branch_in(&r, "-x", true, &wts).is_err());

        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn branch_dirs_are_filesystem_safe() {
        assert_eq!(branch_dir_name("feat/login"), "feat-login");
        assert_eq!(branch_dir_name("../evil"), "evil");
        assert_eq!(branch_dir_name("///"), "branch");
    }
}
