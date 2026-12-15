//! Watches: the assistant hears back when work it handed to a pane agent is done.
//!
//! When the assistant launches an agent into a pane (even_launch_agent), a
//! watch is created for that run. Pane agents are interactive: they rarely
//! exit, they go quiet. So a watch fires when the run, having been busy, stays
//! idle for a while (or ends). The assistant then gets an `[Agent update]` turn
//! and reads the pane itself to decide what is next.

use super::{now_ms, read_json, store_lock, write_json};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tauri::{AppHandle, Emitter};

const FILE: &str = "watches.json";
/// Quiet this long after having been busy = probably done or waiting for input.
const SETTLE_MS: i64 = 45_000;
/// Give up on a watch that never saw its run (a launch that never registered).
const STALE_MS: i64 = 6 * 3_600_000;

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Watch {
    pub run_id: String,
    pub pane_id: String,
    pub task: String,
    /// What the assistant wants to do when it fires (its own note).
    pub note: String,
    /// The assistant's thread that launched it ("": the main one).
    pub thread: String,
    pub created_ms: i64,
    pub seen_busy: bool,
    pub idle_since: i64,
}

/// A delegated task that finished (shown in the Assistant's task strip).
#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Finished {
    pub run_id: String,
    pub pane_id: String,
    pub task: String,
    /// The assistant's thread that gets the news ("": the main one).
    pub thread: String,
    /// "idle" (went quiet) or "ended" (its pane closed).
    pub state: String,
    pub started_ms: i64,
    pub finished_ms: i64,
}

#[derive(Default, Serialize, Deserialize)]
struct Store {
    #[serde(default)]
    watches: Vec<Watch>,
    #[serde(default)]
    finished: Vec<Finished>,
}

const FINISHED_KEEP: usize = 20;
const FINISHED_MAX_AGE_MS: i64 = 24 * 3_600_000;

/// Running and recently finished delegated tasks, for the task strip.
pub fn tasks() -> (Vec<Watch>, Vec<Finished>) {
    let s: Store = read_json(FILE);
    let now = now_ms();
    let fin = s
        .finished
        .into_iter()
        .filter(|f| now - f.finished_ms < FINISHED_MAX_AGE_MS)
        .collect();
    (s.watches, fin)
}

/// Dismiss a finished task from the strip.
pub fn dismiss(run_id: &str) -> Result<(), String> {
    let _g = store_lock();
    let mut s: Store = read_json(FILE);
    s.finished.retain(|f| f.run_id != run_id);
    write_json(FILE, &s)
}

pub fn add(run_id: &str, pane_id: &str, task: &str, note: &str, thread: &str) -> Result<Watch, String> {
    if run_id.trim().is_empty() {
        return Err("missing runId".into());
    }
    let w = Watch {
        run_id: run_id.to_string(),
        pane_id: pane_id.to_string(),
        task: task.chars().take(300).collect(),
        note: note.chars().take(500).collect(),
        thread: thread.to_string(),
        created_ms: now_ms(),
        ..Default::default()
    };
    let _g = store_lock();
    let mut s: Store = read_json(FILE);
    s.watches.retain(|x| x.run_id != run_id);
    s.watches.push(w.clone());
    write_json(FILE, &s)?;
    let _ = super::runs::start_once(super::runs::NewRun {
        kind: "helper".into(),
        name: if w.task.is_empty() { "Agent in a pane".into() } else { w.task.clone() },
        ref_id: w.run_id.clone(),
        trigger: "assistant".into(),
        detail: if w.pane_id.is_empty() { "launched into a pane".into() } else { format!("pane {}", w.pane_id) },
        ..Default::default()
    });
    Ok(w)
}

pub fn list() -> Vec<Watch> {
    read_json::<Store>(FILE).watches
}

/// One pass: fire the watches whose run settled or ended.
pub(crate) fn tick(app: &AppHandle) {
    let fleet = crate::agent_run::list_for_pager(app);
    let now = now_ms();
    let mut fired: Vec<(Watch, &'static str)> = Vec::new();
    let mut stale: Vec<String> = Vec::new();
    {
        let _g = store_lock();
        let mut s: Store = read_json(FILE);
        if s.watches.is_empty() {
            return;
        }
        let mut keep = Vec::new();
        for mut w in s.watches.drain(..) {
            match fleet.iter().find(|r| r.run_id == w.run_id) {
                // Not in the live fleet: it ended (or never registered).
                None => {
                    if w.seen_busy || now - w.created_ms > 60_000 {
                        fired.push((w, "ended"));
                    } else {
                        keep.push(w);
                    }
                }
                Some(r) if r.status == "live" => {
                    w.seen_busy = true;
                    w.idle_since = 0;
                    if w.pane_id.is_empty() {
                        w.pane_id = r.pane_id.clone();
                    }
                    keep.push(w);
                }
                Some(r) => {
                    if w.pane_id.is_empty() {
                        w.pane_id = r.pane_id.clone();
                    }
                    if w.seen_busy {
                        if w.idle_since == 0 {
                            w.idle_since = now;
                        }
                        if now - w.idle_since >= SETTLE_MS {
                            fired.push((w, "idle"));
                            continue;
                        }
                    } else if now - w.created_ms > STALE_MS {
                        stale.push(w.run_id.clone());
                        continue;
                    }
                    keep.push(w);
                }
            }
        }
        s.watches = keep;
        for (w, how) in &fired {
            s.finished.retain(|f| f.run_id != w.run_id);
            s.finished.insert(
                0,
                Finished {
                    run_id: w.run_id.clone(),
                    pane_id: w.pane_id.clone(),
                    task: w.task.clone(),
                    thread: w.thread.clone(),
                    state: how.to_string(),
                    started_ms: w.created_ms,
                    finished_ms: now,
                },
            );
        }
        s.finished.truncate(FINISHED_KEEP);
        let _ = write_json(FILE, &s);
    }
    for id in &stale {
        let _ = super::runs::finish_by_ref(
            "helper",
            id,
            super::runs::Finish {
                status: "cancelled".into(),
                error: "The agent never started working.".into(),
                ..Default::default()
            },
        );
    }
    for (w, how) in &fired {
        let summary = if *how == "ended" { "Its pane closed." } else { "Went quiet (done or waiting for input)." };
        let _ = super::runs::finish_by_ref("helper", &w.run_id, super::runs::Finish::ok(summary));
    }
    if !fired.is_empty() {
        let _ = app.emit("ea-tasks-changed", ());
    }
    for (w, how) in fired {
        let _ = app.emit(
            "ea-agent-update",
            json!({
                "runId": w.run_id,
                "paneId": w.pane_id,
                "task": w.task,
                "note": w.note,
                "thread": w.thread,
                "state": how,
            }),
        );
    }
}
