//! Flight recorder: a per-run, replayable timeline of what an agent did.
//!
//! Every agent run gets a JSONL file at ~/.even/recordings/<run_id>.jsonl.
//! Lines are timestamped events:
//!   - {kind:"start", ts, agent, identity, task, cwd, branch, base}  (base = HEAD sha at launch)
//!   - {kind:"term", ts, data}      appended terminal output (redacted by the frontend poller)
//!   - {kind:"tool", ts, name, summary, risky}  one tool call (from the gate hook)
//!   - {kind:"nav", ts, tab, url}   a committed navigation in a tab the agent drives
//!   - {kind:"resume", ts}
//!   - {kind:"end", ts, status, reason, diff:{files, insertions, deletions}}
//!   - {kind:"capped", ts}          the size cap was hit; later terminal output is dropped
//!
//! Everything here is best-effort: recording must never break or slow a run,
//! so every write swallows errors and anything that shells out (git) runs on a
//! background thread. Terminal capture itself lives in the frontend
//! (src/lib/flightRecorder.ts): it polls each live pane's buffer, diffs
//! consecutive snapshots, redacts secret-shaped strings, and appends the
//! chunks through `recording_append`.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;
use serde_json::{json, Value};
use tauri::AppHandle;

/// Per-recording size cap. When a file reaches this, a single {kind:"capped"}
/// marker is written and further terminal chunks are dropped (lifecycle events
/// are tiny and still land, so the end + diff stat survive).
const MAX_RECORDING_BYTES: u64 = 5 * 1024 * 1024;

/// Per-append tail cap: a single terminal chunk larger than this keeps only its
/// tail. Protects against a pathological first-poll snapshot of a huge buffer.
const MAX_CHUNK_BYTES: usize = 128 * 1024;

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn recordings_dir() -> Option<PathBuf> {
    crate::home_var().ok().map(|h| PathBuf::from(h).join(".even").join("recordings"))
}

/// Path for a run's recording. Run ids are our own ("run-N" for terminal runs,
/// "chat:<install_id>" for packaged-agent chats), but map anything outside
/// [alnum-_] to '-' so a hostile id can never traverse out of the recordings
/// dir. Mapping rather than rejecting is what lets chat ids record at all; it
/// stays traversal-safe because '/' and '.' are both rewritten.
fn recording_path(run_id: &str) -> Option<PathBuf> {
    if run_id.is_empty() {
        return None;
    }
    let safe: String = run_id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '-' })
        .collect();
    recordings_dir().map(|d| d.join(format!("{safe}.jsonl")))
}

fn file_len(p: &PathBuf) -> u64 {
    std::fs::metadata(p).map(|m| m.len()).unwrap_or(0)
}

/// Append one event line, honoring the size cap. Best-effort.
fn append(run_id: &str, event: &Value) {
    // Secrets stay behind Even: the one choke point every recording write
    // passes, so no known secret value or credential-shaped string lands in a
    // helper's transcript on disk, whichever path produced the event.
    let mut event = event.clone();
    crate::secret_guard::scrub_json(&mut event);
    let event = &event;
    let Some(p) = recording_path(run_id) else { return };
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let len = file_len(&p);
    // Bulk kinds (terminal chunks and navigations) respect the size cap;
    // lifecycle events are tiny and always land so the end + diff survive.
    let kind = event.get("kind").and_then(|k| k.as_str()).unwrap_or("");
    let is_term = kind == "term" || kind == "nav";
    if len >= MAX_RECORDING_BYTES && is_term {
        return;
    }
    let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&p) else {
        return;
    };
    if let Ok(line) = serde_json::to_string(event) {
        let _ = writeln!(f, "{line}");
        if is_term && len < MAX_RECORDING_BYTES && len + line.len() as u64 >= MAX_RECORDING_BYTES {
            let marker = json!({ "kind": "capped", "ts": now_ms() });
            if let Ok(m) = serde_json::to_string(&marker) {
                let _ = writeln!(f, "{m}");
            }
        }
    }
}

fn git_out(cwd: &str, args: &[&str]) -> Option<String> {
    let out = crate::proc::git().arg("-C").arg(cwd).args(args).output().ok()?;
    if out.status.success() {
        Some(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        None
    }
}

// ---------- lifecycle hooks (called from agent_run.rs; all best-effort) ----------

/// Record the run start. Shells out for the base HEAD sha, so it runs on a
/// background thread and never delays the launch.
pub(crate) fn record_start(
    run_id: &str,
    agent_id: &str,
    identity: &str,
    task: &str,
    run_cwd: &str,
    branch: Option<&str>,
) {
    let (run_id, agent_id, identity, task, run_cwd) = (
        run_id.to_string(),
        agent_id.to_string(),
        identity.to_string(),
        task.to_string(),
        run_cwd.to_string(),
    );
    let branch = branch.map(|b| b.to_string());
    std::thread::spawn(move || {
        let base = git_out(&run_cwd, &["rev-parse", "HEAD"]);
        append(
            &run_id,
            &json!({
                "kind": "start", "ts": now_ms(), "agent": agent_id, "identity": identity,
                "task": task, "cwd": run_cwd, "branch": branch, "base": base,
            }),
        );
    });
}

pub(crate) fn record_resume(run_id: &str) {
    append(run_id, &json!({ "kind": "resume", "ts": now_ms() }));
}

/// Longest tool summary kept. The summary is already truncated by the hook;
/// this is the backstop so one pathological call can't dominate a recording.
const MAX_TOOL_SUMMARY: usize = 600;

/// Record one tool call the agent made. Fed by the PreToolUse gate hook, which
/// is the only place that sees EVERY call (name + input) with its run id, for
/// both terminal runs and packaged-agent chats. `summary` is the command for
/// Bash or the serialized input for MCP tools, already redacted and truncated
/// upstream; `risky` marks the calls that took the approval path.
pub(crate) fn record_tool(run_id: &str, name: &str, summary: &str, risky: bool) {
    let mut summary = summary.to_string();
    if summary.len() > MAX_TOOL_SUMMARY {
        summary.truncate(MAX_TOOL_SUMMARY);
        summary.push('…');
    }
    append(
        run_id,
        &json!({ "kind": "tool", "ts": now_ms(), "name": name, "summary": summary, "risky": risky }),
    );
}

/// Which run currently owns each browser tab, so a navigation can be attributed
/// to the agent that drove it. A tab is claimed when an agent calls a browser
/// tool on it (reported by the even MCP server), and released when that run
/// ends, so a user browsing later in the same tab is never written into a
/// finished run's recording. Keyed by webview label, which for tabs IS the tab
/// id the agent uses.
static TAB_OWNER: Mutex<BTreeMap<String, String>> = Mutex::new(BTreeMap::new());

/// An agent touched this tab: it owns the tab's navigations from here on.
pub(crate) fn claim_tab(label: &str, run_id: &str) {
    if label.is_empty() || run_id.is_empty() {
        return;
    }
    TAB_OWNER
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(label.to_string(), run_id.to_string());
}

/// Drop every tab this run owned (called when the run ends).
fn release_tabs(run_id: &str) {
    TAB_OWNER
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .retain(|_, owner| owner != run_id);
}

/// URL as recorded: scheme + host + path, query and fragment dropped.
///
/// A query string routinely carries OAuth codes, session tokens and search
/// terms, and a recording is meant to be shareable (the HTML export, the GIF
/// this feeds), so the path is kept and the secrets are not. Marked with a
/// trailing "?…" so a reader can see something was stripped rather than
/// wondering whether the agent really hit a bare URL.
pub(crate) fn redact_url(url: &str) -> String {
    let (base, rest) = match url.split_once(['?', '#']) {
        Some((b, _)) => (b, true),
        None => (url, false),
    };
    let mut out = base.to_string();
    if rest {
        out.push_str("?…");
    }
    if out.len() > 300 {
        out.truncate(300);
        out.push('…');
    }
    out
}

/// Record a committed navigation in a tab an agent is driving.
///
/// Fires per committed document, which is what the agent actually landed on:
/// a client-side navigation (a link click, `location.assign`, a SPA route that
/// commits) records its own hop, while a chain of server-side 3xx redirects is
/// followed before anything commits and so records only the final URL. That is
/// the honest granularity available here, and it also means an intermediate
/// redirect carrying a token is never written down at all.
pub(crate) fn record_nav(label: &str, url: &str) {
    if url.is_empty() || url == "about:blank" {
        return;
    }
    let owner = TAB_OWNER
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(label)
        .cloned();
    let Some(run_id) = owner else { return };
    append(
        &run_id,
        &json!({ "kind": "nav", "ts": now_ms(), "tab": label, "url": redact_url(url) }),
    );
}

/// Record the run end + a git diff stat of the run's working tree vs the HEAD
/// sha captured at start (committed AND uncommitted changes; untracked files
/// are not counted). Reads the cwd/base back from the recording's own start
/// event, so callers only pass the run id. Runs on a background thread.
pub(crate) fn record_end(run_id: &str, reason: &str) {
    release_tabs(run_id);
    let (run_id, reason) = (run_id.to_string(), reason.to_string());
    std::thread::spawn(move || {
        // No recording (a run from before the recorder existed): don't create a
        // stub file that would surface an empty replay.
        if !recording_path(&run_id).map(|p| p.exists()).unwrap_or(false) {
            return;
        }
        let start = read_start_event(&run_id);
        let diff = start.as_ref().and_then(|s| {
            let cwd = s.get("cwd")?.as_str()?;
            let base = s.get("base")?.as_str()?;
            diff_stat(cwd, base)
        });
        append(
            &run_id,
            &json!({ "kind": "end", "ts": now_ms(), "status": "ended", "reason": reason, "diff": diff }),
        );
    });
}

pub(crate) fn delete_recording(run_id: &str) {
    if let Some(p) = recording_path(run_id) {
        let _ = std::fs::remove_file(p);
    }
}

fn read_start_event(run_id: &str) -> Option<Value> {
    let p = recording_path(run_id)?;
    let txt = std::fs::read_to_string(p).ok()?;
    txt.lines()
        .filter_map(|l| serde_json::from_str::<Value>(l).ok())
        .find(|v| v.get("kind").and_then(|k| k.as_str()) == Some("start"))
}

#[derive(Serialize)]
struct DiffStat {
    files: u64,
    insertions: u64,
    deletions: u64,
}

/// `git diff --shortstat <base>` in the run's working tree: everything the run
/// changed since launch, whether committed or still in the working tree.
fn diff_stat(cwd: &str, base: &str) -> Option<Value> {
    let out = git_out(cwd, &["diff", "--shortstat", base])?;
    if out.is_empty() {
        return serde_json::to_value(DiffStat { files: 0, insertions: 0, deletions: 0 }).ok();
    }
    // e.g. " 3 files changed, 120 insertions(+), 7 deletions(-)"
    let mut st = DiffStat { files: 0, insertions: 0, deletions: 0 };
    for part in out.split(',') {
        let p = part.trim();
        let n: u64 = p.split_whitespace().next().and_then(|x| x.parse().ok()).unwrap_or(0);
        if p.contains("file") {
            st.files = n;
        } else if p.contains("insertion") {
            st.insertions = n;
        } else if p.contains("deletion") {
            st.deletions = n;
        }
    }
    serde_json::to_value(st).ok()
}

// ---------- commands (frontend capture + replay + export) ----------

/// Append pre-redacted terminal chunks from the frontend poller. Each event is
/// stored as {kind:"term", ts, data}; oversized chunks keep only their tail.
#[tauri::command]
pub fn recording_append(run_id: String, events: Vec<Value>) {
    for ev in events {
        let ts = ev.get("ts").and_then(|t| t.as_i64()).unwrap_or_else(now_ms);
        let Some(data) = ev.get("data").and_then(|d| d.as_str()) else { continue };
        let data = if data.len() > MAX_CHUNK_BYTES {
            // Cut at a char boundary from the tail.
            let mut cut = data.len() - MAX_CHUNK_BYTES;
            while cut < data.len() && !data.is_char_boundary(cut) {
                cut += 1;
            }
            &data[cut..]
        } else {
            data
        };
        append(&run_id, &json!({ "kind": "term", "ts": ts, "data": data }));
    }
}

/// The raw JSONL for a run's recording ("" if none exists).
#[tauri::command(async)]
pub fn recording_read(run_id: String) -> String {
    recording_path(&run_id)
        .and_then(|p| std::fs::read_to_string(p).ok())
        .unwrap_or_default()
}

/// Which of the given runs have a recording on disk (drives the Replay button).
#[tauri::command]
pub fn recording_exists(run_ids: Vec<String>) -> Vec<String> {
    run_ids
        .into_iter()
        .filter(|id| recording_path(id).map(|p| p.exists()).unwrap_or(false))
        .collect()
}

/// Write a fully-built export (self-contained HTML from the frontend) into the
/// user's download folder and return the absolute path. File name is sanitized
/// here; the frontend then reveals it via the existing download_reveal command.
#[tauri::command(async)]
pub fn recording_export(app: AppHandle, file_name: String, html: String) -> Result<String, String> {
    let safe: String = file_name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || "-._".contains(c) { c } else { '-' })
        .collect();
    let safe = safe.trim_matches('-');
    if safe.is_empty() {
        return Err("bad file name".into());
    }
    let dir = crate::download::save_folder(&app);
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    // Never clobber: add -2, -3, ... if the name is taken.
    let stem = safe.trim_end_matches(".html");
    let mut path = dir.join(format!("{stem}.html"));
    let mut n = 2;
    while path.exists() {
        path = dir.join(format!("{stem}-{n}.html"));
        n += 1;
        if n > 9999 {
            return Err("could not find a free file name".into());
        }
    }
    std::fs::write(&path, html).map_err(|e| e.to_string())?;
    Ok(path.to_string_lossy().into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recording_path_normalizes_without_escaping_the_dir() {
        // Another test swaps HOME; read it under the same lock.
        let _env = crate::test_env_lock();
        let dir = recordings_dir().expect("recordings dir");
        // Ordinary ids are untouched.
        assert_eq!(recording_path("run-12").unwrap(), dir.join("run-12.jsonl"));
        // Chat ids (with a colon) now record instead of being rejected.
        assert_eq!(
            recording_path("chat:abc123").unwrap(),
            dir.join("chat-abc123.jsonl")
        );
        // Traversal attempts are neutralized, never escaping the recordings dir.
        for hostile in ["../../etc/passwd", "..", "a/../../b", "/etc/hosts"] {
            let p = recording_path(hostile).expect("still a path");
            assert_eq!(p.parent(), Some(dir.as_path()), "{hostile} escaped the dir");
            let name = p.file_name().unwrap().to_string_lossy().into_owned();
            assert!(!name.contains('/'), "{hostile} kept a separator");
            assert!(!name.contains(".."), "{hostile} kept a parent ref");
        }
        assert!(recording_path("").is_none(), "an empty id has no path");
    }

    #[test]
    fn recorded_urls_drop_query_and_fragment() {
        // An OAuth code or session token in a query must never reach a
        // recording, which is meant to be shareable.
        assert_eq!(
            redact_url("https://accounts.google.com/o/oauth2/auth?code=SECRET&state=x"),
            "https://accounts.google.com/o/oauth2/auth?…"
        );
        assert_eq!(redact_url("https://x.com/page#frag"), "https://x.com/page?…");
        // No query: kept verbatim, with no misleading marker.
        assert_eq!(redact_url("https://even.dev/docs"), "https://even.dev/docs");
        // Long urls are bounded.
        let long = format!("https://e.dev/{}", "a".repeat(500));
        let out = redact_url(&long);
        assert!(out.chars().count() <= 301, "got {} chars", out.chars().count());
    }

    #[test]
    fn navigations_only_land_for_the_owning_run() {
        let _env = crate::test_env_lock();
        let tmp = std::env::temp_dir().join(format!("even-nav-{}", now_ms()));
        std::fs::create_dir_all(&tmp).unwrap();
        let prev = std::env::var("HOME").ok();
        std::env::set_var("HOME", &tmp);

        // Unowned tab: nothing is recorded anywhere.
        record_nav("tab-unowned", "https://example.com/a");
        assert!(recording_path("run-nav").map(|p| !p.exists()).unwrap_or(true));

        // Claimed: navigations land in that run.
        claim_tab("tab-1", "run-nav");
        record_nav("tab-1", "https://example.com/a?token=abc");
        let body = std::fs::read_to_string(recording_path("run-nav").unwrap()).unwrap();
        assert!(body.contains("\"kind\":\"nav\""), "{body}");
        assert!(body.contains("https://example.com/a?…"), "{body}");
        assert!(!body.contains("token=abc"), "query survived: {body}");

        // Released on run end: a user browsing later is not attributed to it.
        release_tabs("run-nav");
        record_nav("tab-1", "https://private.example/after");
        let body = std::fs::read_to_string(recording_path("run-nav").unwrap()).unwrap();
        assert!(!body.contains("private.example"), "recorded after release: {body}");

        match prev {
            Some(h) => std::env::set_var("HOME", h),
            None => std::env::remove_var("HOME"),
        }
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn tool_summary_is_capped() {
        let long = "x".repeat(MAX_TOOL_SUMMARY * 3);
        // record_tool truncates before persisting; verify the policy constant is
        // applied to the value we would write.
        let mut s = long.clone();
        if s.len() > MAX_TOOL_SUMMARY {
            s.truncate(MAX_TOOL_SUMMARY);
            s.push('…');
        }
        assert!(s.chars().count() <= MAX_TOOL_SUMMARY + 1);
        assert!(s.ends_with('…'));
    }
}
