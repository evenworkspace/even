//! GitHub integration — native CI/PR data source (Tier-2 surface).
//!
//! Pull model: the frontend polls `github_status(repo_cwd)`; we resolve the
//! repo's owner/name + current branch from git, then query the GitHub REST API
//! (Actions runs + open PR for the branch) using the integration's stored token.
//! `git.rs` stays pure-local; all GitHub/remote awareness lives here.

use serde::Serialize;
use serde_json::{json, Value};

const API: &str = "https://api.github.com";

#[derive(Serialize, Default)]
pub struct GithubStatus {
    available: bool,
    reason: Option<String>,
    repo: Option<String>,   // owner/name
    branch: Option<String>,
    ci: Option<Value>,      // { name, status, conclusion, html_url, head_sha, run_started_at, steps_done, steps_total, steps:[{job,name,status,conclusion,number}] }
    pr: Option<Value>,      // { number, title, draft, html_url }
    runs: Vec<Value>,       // recent Actions runs for the branch (newest first); [{id,name,title,status,conclusion,event,created_at,html_url}]
    cd: Option<Value>,      // { deployment:{environment,state,created_at,target_url}, release:{tag,name,published_at,prerelease,html_url} }
    ahead: Option<i64>,     // local commits not pushed to the upstream (None = no upstream)
    behind: Option<i64>,    // upstream commits not pulled
    dirty: i64,             // uncommitted working-tree changes (staged + unstaged + untracked)
}

fn run_git(repo: &str, args: &[&str]) -> Option<String> {
    let out = crate::proc::git().arg("-C").arg(repo).args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

/// Parse owner/name from a GitHub remote URL (ssh or https forms).
fn parse_github(url: &str) -> Option<(String, String)> {
    let s = url.trim();
    let rest = s
        .strip_prefix("git@github.com:")
        .or_else(|| s.strip_prefix("https://github.com/"))
        .or_else(|| s.strip_prefix("http://github.com/"))
        .or_else(|| s.strip_prefix("ssh://git@github.com/"))?;
    let rest = rest.strip_suffix(".git").unwrap_or(rest);
    let mut parts = rest.splitn(2, '/');
    let owner = parts.next()?.trim().to_string();
    let name = parts.next()?.trim().trim_end_matches('/').to_string();
    if owner.is_empty() || name.is_empty() {
        None
    } else {
        Some((owner, name))
    }
}

/// "owner/name" when this folder's `origin` is on GitHub: where Even offers to
/// connect the account.
#[tauri::command(async)]
pub fn github_repo(repo_cwd: String) -> Option<String> {
    let url = run_git(&repo_cwd, &["remote", "get-url", "origin"])?;
    parse_github(&url).map(|(owner, name)| format!("{owner}/{name}"))
}

/// The active gh account's token (`gh auth token`), for CLI-auth GitHub.
fn gh_token() -> Option<String> {
    let mut c = crate::agents::tool_command("gh")?;
    c.args(["auth", "token"]);
    let out = c.output().ok()?;
    if !out.status.success() {
        return None;
    }
    let t = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if t.is_empty() {
        None
    } else {
        Some(t)
    }
}

#[derive(Serialize)]
pub struct GhAccount {
    login: String,
    active: bool,
}

#[derive(Serialize)]
pub struct GhAuth {
    installed: bool,
    accounts: Vec<GhAccount>,
}

/// Parse `gh auth status` into the logged-in accounts (and which is active).
fn parse_gh_accounts(text: &str) -> Vec<GhAccount> {
    let mut accts: Vec<GhAccount> = Vec::new();
    let mut current: Option<String> = None;
    for line in text.lines() {
        let l = line.trim();
        if let Some(idx) = l.find("account ") {
            // "✓ Logged in to github.com account NAME (keyring)"
            let name = l[idx + "account ".len()..]
                .split_whitespace()
                .next()
                .unwrap_or("")
                .to_string();
            if !name.is_empty() {
                current = Some(name.clone());
                accts.push(GhAccount { login: name, active: false });
            }
        } else if l.contains("Active account: true") {
            if let Some(name) = current.clone() {
                if let Some(a) = accts.iter_mut().rev().find(|a| a.login == name) {
                    a.active = true;
                }
            }
        }
    }
    accts
}

/// gh install + logged-in accounts, for the integration UI.
#[tauri::command]
pub async fn github_accounts() -> GhAuth {
    // Shells out to `gh auth status` — off the main thread.
    crate::offmain::run(github_accounts_blocking).await.unwrap_or(GhAuth {
        installed: false,
        accounts: vec![],
    })
}

pub(crate) fn github_accounts_blocking() -> GhAuth {
    if !crate::agents::tool_present("gh") {
        return GhAuth { installed: false, accounts: vec![] };
    }
    let mut c = match crate::agents::tool_command("gh") {
        Some(c) => c,
        None => return GhAuth { installed: false, accounts: vec![] },
    };
    c.args(["auth", "status"]);
    let accounts = match c.output() {
        Ok(out) => parse_gh_accounts(&format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )),
        Err(_) => vec![],
    };
    GhAuth { installed: true, accounts }
}

/// Switch the active gh account. Re-enable the integration afterward so the new
/// account's token reaches the agent MCP (the CI poller picks it up live).
#[tauri::command]
pub async fn github_switch(login: String) -> Result<(), String> {
    crate::offmain::run(move || github_switch_blocking(login)).await?
}

pub(crate) fn github_switch_blocking(login: String) -> Result<(), String> {
    let mut c = crate::agents::tool_command("gh").ok_or("`gh` is not installed")?;
    c.args(["auth", "switch", "--user", &login]);
    let out = c.output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&out.stderr).trim().to_string())
    }
}

fn gh_api(token: &str, path: &str) -> Result<Value, String> {
    match ureq::get(&format!("{API}{path}"))
        .set("Authorization", &format!("Bearer {token}"))
        .set("Accept", "application/vnd.github+json")
        .set("X-GitHub-Api-Version", "2022-11-28")
        .set("User-Agent", "even-app")
        .call()
    {
        Ok(r) => {
            let body = r.into_string().map_err(|e| e.to_string())?;
            serde_json::from_str(&body).map_err(|e| e.to_string())
        }
        Err(ureq::Error::Status(code, _)) => Err(format!("github api {code}")),
        Err(e) => Err(format!("github unreachable: {e}")),
    }
}

/// Flatten the steps across all jobs of a run, in order, into a list for the
/// vertical step view — plus completed/total counts for the summary. Each entry
/// is `{ job, name, status, conclusion, number }` so the frontend can render a
/// leading icon (spinner / check / x / pending) per step.
fn jobs_steps(jobs: &Value) -> (i64, i64, Vec<Value>) {
    let mut done = 0;
    let mut total = 0;
    let mut out: Vec<Value> = Vec::new();
    if let Some(arr) = jobs.get("jobs").and_then(|j| j.as_array()) {
        for job in arr {
            let job_name = job.get("name").and_then(|x| x.as_str()).unwrap_or("");
            if let Some(steps) = job.get("steps").and_then(|s| s.as_array()) {
                for st in steps {
                    total += 1;
                    if st.get("status").and_then(|x| x.as_str()) == Some("completed") {
                        done += 1;
                    }
                    // Cap the payload — a runaway matrix could otherwise return
                    // hundreds of steps; 60 covers any normal workflow.
                    if out.len() < 60 {
                        out.push(json!({
                            "job": job_name,
                            "name": st.get("name"),
                            "status": st.get("status"),
                            "conclusion": st.get("conclusion"),
                            "number": st.get("number"),
                        }));
                    }
                }
            }
        }
    }
    (done, total, out)
}

/// The CI + PR status for the current branch of `repo_cwd`. `available:false`
/// (with a reason) when GitHub isn't enabled, there's no GitHub remote, or the
/// folder isn't a repo. The frontend polls this and renders the GitHub surface.
/// Blocking implementation (git subprocesses + several GitHub HTTP calls).
pub(crate) fn github_status_impl(repo_cwd: String) -> GithubStatus {
    // Token from the stored secret (token-kind) or the active gh account
    // (cli-kind), so the CI poller follows `gh auth switch` live.
    let token = match crate::integrations::integration_secret("github", "GITHUB_PERSONAL_ACCESS_TOKEN")
        .filter(|t| !t.is_empty())
        .or_else(gh_token)
    {
        Some(t) => t,
        None => {
            return GithubStatus {
                available: false,
                reason: Some("GitHub is not connected. Connect it in Settings, Integrations.".into()),
                ..Default::default()
            }
        }
    };
    let (owner, name) = match run_git(&repo_cwd, &["remote", "get-url", "origin"]).and_then(|u| parse_github(&u)) {
        Some(x) => x,
        None => {
            return GithubStatus {
                available: false,
                reason: Some("no GitHub remote".into()),
                ..Default::default()
            }
        }
    };
    let branch = run_git(&repo_cwd, &["rev-parse", "--abbrev-ref", "HEAD"]).unwrap_or_default();
    let repo = format!("{owner}/{name}");

    // Recent Actions runs for this branch (newest first). One call serves both
    // the detailed CI row (first run, with live steps) and the "Recent runs" list
    // (lightweight summaries of all of them).
    let run_arr: Vec<Value> = gh_api(
        &token,
        &format!("/repos/{owner}/{name}/actions/runs?branch={branch}&per_page=8&exclude_pull_requests=true"),
    )
    .ok()
    .and_then(|v| v.get("workflow_runs").and_then(|w| w.as_array()).cloned())
    .unwrap_or_default();

    let ci = run_arr.first().and_then(|run| {
        let id = run.get("id")?.as_i64()?;
        // Per-step detail (one extra call; cheap at our poll cadence) — drives the
        // vertical step list as well as the done/total summary counts.
        let (done, total, steps) = gh_api(&token, &format!("/repos/{owner}/{name}/actions/runs/{id}/jobs"))
            .ok()
            .map(|j| jobs_steps(&j))
            .unwrap_or((0, 0, Vec::new()));
        Some(json!({
            "name": run.get("name").and_then(|x| x.as_str()).or_else(|| run.get("display_title").and_then(|x| x.as_str())),
            "status": run.get("status"),
            "conclusion": run.get("conclusion"),
            "html_url": run.get("html_url"),
            "head_sha": run.get("head_sha"),
            "run_started_at": run.get("run_started_at"),
            "steps_done": done,
            "steps_total": total,
            "steps": steps,
        }))
    });

    let runs: Vec<Value> = run_arr
        .iter()
        .map(|r| {
            json!({
                "id": r.get("id"),
                "name": r.get("name").and_then(|x| x.as_str()).filter(|s| !s.is_empty())
                    .or_else(|| r.get("display_title").and_then(|x| x.as_str())),
                "title": r.get("display_title"),
                "status": r.get("status"),
                "conclusion": r.get("conclusion"),
                "event": r.get("event"),
                "created_at": r.get("created_at"),
                "html_url": r.get("html_url"),
            })
        })
        .collect();

    let pr = (|| {
        let prs = gh_api(
            &token,
            &format!("/repos/{owner}/{name}/pulls?head={owner}:{branch}&state=open&per_page=1"),
        )
        .ok()?;
        let pr = prs.as_array()?.first()?.clone();
        Some(json!({
            "number": pr.get("number"),
            "title": pr.get("title"),
            "draft": pr.get("draft"),
            "html_url": pr.get("html_url"),
        }))
    })();

    // CD: the latest GitHub Deployment (+ its current status/environment) and the
    // latest published Release. Either may be absent — a repo can deploy via GH
    // environments, ship via tags/releases, both, or neither.
    let cd = (|| {
        // The latest *published* release: GitHub floats drafts to the top of
        // /releases and /releases/latest excludes prereleases (all of Even's are
        // betas), so neither shortcut works — filter out drafts and take the max
        // published_at (ISO strings sort chronologically). Prereleases are kept
        // (badged "pre").
        let release = gh_api(&token, &format!("/repos/{owner}/{name}/releases?per_page=30"))
            .ok()
            .and_then(|v| {
                v.as_array().and_then(|arr| {
                    arr.iter()
                        .filter(|r| !r.get("draft").and_then(|d| d.as_bool()).unwrap_or(false))
                        .filter(|r| r.get("published_at").and_then(|p| p.as_str()).is_some())
                        .max_by(|a, b| {
                            let pa = a.get("published_at").and_then(|p| p.as_str()).unwrap_or("");
                            let pb = b.get("published_at").and_then(|p| p.as_str()).unwrap_or("");
                            pa.cmp(pb)
                        })
                        .cloned()
                })
            })
            .map(|r| {
                json!({
                    "tag": r.get("tag_name"),
                    "name": r.get("name"),
                    "published_at": r.get("published_at"),
                    "prerelease": r.get("prerelease"),
                    "html_url": r.get("html_url"),
                })
            });
        let deployment = gh_api(&token, &format!("/repos/{owner}/{name}/deployments?per_page=1"))
            .ok()
            .and_then(|v| v.as_array().and_then(|a| a.first()).cloned())
            .and_then(|dep| {
                let id = dep.get("id")?.as_i64()?;
                let status = gh_api(
                    &token,
                    &format!("/repos/{owner}/{name}/deployments/{id}/statuses?per_page=1"),
                )
                .ok()
                .and_then(|v| v.as_array().and_then(|a| a.first()).cloned());
                Some(json!({
                    "environment": dep.get("environment"),
                    "state": status.as_ref().and_then(|s| s.get("state")).cloned(),
                    "created_at": status
                        .as_ref()
                        .and_then(|s| s.get("created_at"))
                        .or_else(|| dep.get("created_at"))
                        .cloned(),
                    "target_url": status.as_ref().and_then(|s| s.get("target_url")).cloned(),
                }))
            });
        if release.is_none() && deployment.is_none() {
            return None;
        }
        Some(json!({ "release": release, "deployment": deployment }))
    })();

    // Local git state: commits committed-but-not-pushed (ahead), upstream commits
    // not pulled (behind), and uncommitted working-tree changes (dirty). ahead/
    // behind are None when the branch has no upstream tracking ref.
    let ahead = run_git(&repo_cwd, &["rev-list", "--count", "@{upstream}..HEAD"]).and_then(|s| s.parse().ok());
    let behind = run_git(&repo_cwd, &["rev-list", "--count", "HEAD..@{upstream}"]).and_then(|s| s.parse().ok());
    let dirty = run_git(&repo_cwd, &["status", "--porcelain"])
        .map(|s| s.lines().filter(|l| !l.trim().is_empty()).count() as i64)
        .unwrap_or(0);

    GithubStatus {
        available: true,
        reason: None,
        repo: Some(repo),
        branch: Some(branch),
        ci,
        pr,
        runs,
        cd,
        ahead,
        behind,
        dirty,
    }
}

/// The CI/PR/CD status, fetched OFF the main thread — it does blocking git +
/// HTTP, and it's polled by the top bar, the git panel, and every agent badge,
/// so running it on the main thread froze the UI. spawn_blocking offloads it to
/// the blocking pool so the async workers (and the UI) stay free.
#[tauri::command]
pub async fn github_status(repo_cwd: String) -> GithubStatus {
    tauri::async_runtime::spawn_blocking(move || github_status_impl(repo_cwd))
        .await
        .unwrap_or_default()
}
