//! What each running chat turn has streamed so far, kept in memory.
//!
//! The UI builds a reply from stream events and saves the thread when the turn
//! ends. A window that reloads mid-answer loses the stream's beginning, and an
//! answer that finished while it was reloading reached nobody. Every event
//! goes through [`send`], which numbers it, adds it to its request's record and
//! emits it, all under one lock, so a reloaded window can ask for the records
//! ([`snapshot`]), rebuild the reply, and go on from the next number without a
//! gap or a repeat.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

use super::chat::StreamMsg;

/// A finished turn is kept this long: the time a window needs to come back.
const KEEP_DONE: Duration = Duration::from_secs(180);
/// A tool result longer than this is clipped in the record (the live event is
/// sent whole; the saved thread clips harder than this anyway).
const MAX_TOOL_CHARS: usize = 60_000;
/// Records kept at most; the oldest finished ones go first.
const MAX_RUNS: usize = 64;

#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LiveRun {
    pub request_id: String,
    pub install_id: String,
    pub thread: Option<String>,
    /// A turn the agent began on its own (a background task's report).
    pub adopted: bool,
    pub done: bool,
    /// The number of the last event in `events`.
    pub seq: u64,
    pub events: Vec<StreamMsg>,
}

struct Record {
    run: LiveRun,
    ended: Option<Instant>,
    order: u64,
}

#[derive(Default)]
pub struct Book {
    seq: u64,
    order: u64,
    runs: HashMap<String, Record>,
}

impl Book {
    fn open(&mut self, request_id: &str, install_id: &str, thread: Option<&str>, adopted: bool, now: Instant) {
        self.prune(now);
        self.order += 1;
        let order = self.order;
        self.runs.entry(request_id.to_string()).or_insert_with(|| Record {
            run: LiveRun {
                request_id: request_id.to_string(),
                install_id: install_id.to_string(),
                thread: thread.map(String::from),
                adopted,
                done: false,
                seq: 0,
                events: Vec::new(),
            },
            ended: None,
            order,
        });
    }

    fn prune(&mut self, now: Instant) {
        self.runs.retain(|_, r| !r.ended.is_some_and(|t| now.duration_since(t) > KEEP_DONE));
        while self.runs.len() >= MAX_RUNS {
            let Some(old) = self
                .runs
                .iter()
                .filter(|(_, r)| r.ended.is_some())
                .min_by_key(|(_, r)| r.order)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            self.runs.remove(&old);
        }
    }

    /// Number the event and add it to its request's record.
    fn add(&mut self, msg: &mut StreamMsg, now: Instant) {
        self.seq += 1;
        msg.seq = Some(self.seq);
        msg.at = Some(crate::gates::now_ms());
        if msg.kind == "adopt" {
            let (rid, install, thread) = (msg.request_id.clone(), msg.install_id.clone().unwrap_or_default(), msg.thread.clone());
            self.open(&rid, &install, thread.as_deref(), true, now);
        }
        let Some(r) = self.runs.get_mut(&msg.request_id) else { return };
        if r.run.done {
            return;
        }
        r.run.seq = self.seq;
        match msg.kind.as_str() {
            "adopt" => return,
            // Consecutive text is one piece.
            "delta" | "reasoning" => {
                if let Some(last) = r.run.events.last_mut().filter(|l| l.kind == msg.kind) {
                    if let (Some(a), Some(b)) = (last.text.as_mut(), msg.text.as_ref()) {
                        a.push_str(b);
                        last.seq = msg.seq;
                        return;
                    }
                }
            }
            "done" | "error" => {
                r.run.done = true;
                r.ended = Some(now);
            }
            _ => {}
        }
        let mut kept = msg.clone();
        if let Some(out) = kept.tool_output.as_mut().filter(|o| o.len() > MAX_TOOL_CHARS) {
            let cut = (0..=MAX_TOOL_CHARS).rev().find(|i| out.is_char_boundary(*i)).unwrap_or(0);
            let total = out.len();
            out.truncate(cut);
            out.push_str(&format!("\n[… clipped from {total} bytes]"));
        }
        r.run.events.push(kept);
    }

    /// The user's follow-up joined the running turn: what comes next belongs
    /// to a new reply under it, and the earlier part is already saved.
    fn split(&mut self, install_id: &str, thread: Option<&str>) {
        for r in self.runs.values_mut() {
            if !r.run.done && r.run.install_id == install_id && r.run.thread.as_deref() == thread {
                r.run.events.clear();
            }
        }
    }

    fn forget(&mut self, install_id: &str, thread: Option<&str>) {
        self.runs.retain(|_, r| !(r.run.install_id == install_id && r.run.thread.as_deref() == thread));
    }

    fn list(&mut self, now: Instant) -> Vec<LiveRun> {
        self.prune(now);
        let mut all: Vec<&Record> = self.runs.values().collect();
        all.sort_by_key(|r| r.order);
        all.into_iter().map(|r| r.run.clone()).collect()
    }
}

fn book() -> MutexGuard<'static, Book> {
    static B: OnceLock<Mutex<Book>> = OnceLock::new();
    B.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner())
}

/// A request starts: its events are recorded from here on.
pub fn open(request_id: &str, install_id: &str, thread: Option<&str>) {
    book().open(request_id, install_id, thread, false, Instant::now());
}

/// Emit one stream event (see the module note).
pub fn send(app: &tauri::AppHandle, mut msg: StreamMsg) {
    use tauri::Emitter;
    let mut b = book();
    b.add(&mut msg, Instant::now());
    let _ = app.emit("even-agent-chat", msg);
}

pub fn split(install_id: &str, thread: Option<&str>) {
    book().split(install_id, thread);
}

/// The thread was cleared: nothing of it comes back.
pub fn forget(install_id: &str, thread: Option<&str>) {
    book().forget(install_id, thread);
}

pub fn snapshot() -> Vec<LiveRun> {
    book().list(Instant::now())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(rid: &str, kind: &str, text: &str) -> StreamMsg {
        StreamMsg { request_id: rid.into(), kind: kind.into(), text: (!text.is_empty()).then(|| text.to_string()), ..Default::default() }
    }

    fn add(b: &mut Book, mut m: StreamMsg) -> u64 {
        b.add(&mut m, Instant::now());
        m.seq.unwrap()
    }

    #[test]
    fn a_running_turn_can_be_rebuilt_from_its_record() {
        let mut b = Book::default();
        b.open("r1", "ea", None, false, Instant::now());
        add(&mut b, ev("r1", "delta", "Hel"));
        add(&mut b, ev("r1", "delta", "lo"));
        let last = add(&mut b, ev("r1", "reasoning", "hm"));
        let l = b.list(Instant::now());
        assert_eq!(l.len(), 1);
        assert!(!l[0].done);
        assert_eq!(l[0].seq, last, "the window goes on after this number");
        assert_eq!(l[0].events.len(), 2, "text pieces are merged");
        assert_eq!(l[0].events[0].text.as_deref(), Some("Hello"));
    }

    #[test]
    fn an_answer_that_ended_during_the_reload_is_kept_then_dropped() {
        let mut b = Book::default();
        let t0 = Instant::now();
        b.open("r1", "ea", Some("side"), false, t0);
        add(&mut b, ev("r1", "delta", "done now"));
        add(&mut b, ev("r1", "done", ""));
        let l = b.list(t0 + Duration::from_secs(5));
        assert!(l[0].done);
        assert_eq!(l[0].thread.as_deref(), Some("side"));
        assert!(b.list(t0 + KEEP_DONE + Duration::from_secs(5)).is_empty());
    }

    #[test]
    fn a_steer_starts_the_record_over_and_a_clear_forgets_it() {
        let mut b = Book::default();
        b.open("r1", "ea", None, false, Instant::now());
        b.open("x", "ea", Some("other"), false, Instant::now());
        add(&mut b, ev("r1", "delta", "before"));
        add(&mut b, ev("x", "delta", "theirs"));
        b.split("ea", None);
        add(&mut b, ev("r1", "delta", "after"));
        let l = b.list(Instant::now());
        assert_eq!(l[0].events[0].text.as_deref(), Some("after"));
        assert_eq!(l[1].events[0].text.as_deref(), Some("theirs"));
        b.forget("ea", None);
        assert_eq!(b.list(Instant::now()).len(), 1);
    }

    #[test]
    fn events_of_unknown_requests_are_numbered_but_not_kept() {
        let mut b = Book::default();
        assert_eq!(add(&mut b, ev("live:ea|:bg", "bg_tasks", "")), 1);
        assert_eq!(add(&mut b, ev("live:ea|:bg", "bg_tasks", "")), 2);
        assert!(b.list(Instant::now()).is_empty());
        // A turn the agent began on its own opens its own record.
        add(&mut b, StreamMsg { install_id: Some("ea".into()), ..ev("live:ea|:1", "adopt", "") });
        assert!(b.list(Instant::now())[0].adopted);
    }
}
