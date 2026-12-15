//! One turn at a time per chat thread, whatever runs it.
//!
//! Claude keeps one live process per thread (`live_session`), which takes a
//! message mid-turn. Codex, OpenCode and Grok start a process per turn, so a
//! second `even_agent_chat_start` for a thread with a turn running (a reloaded
//! window that lost its "streaming" state, the phone and the desktop at once,
//! a routine firing as a message lands) used to start a second process on the
//! same session, and both acted. The gate holds such a turn until the running
//! one ends, then starts it.
//!
//! Waiting turns are ordered: the user's messages go ahead of background runs
//! (routines, mission heartbeats, agent updates), which keep their order.
//!
//! Claude threads use the gate only for background runs that arrive while the
//! live process is busy (a user message still joins the running turn): they
//! wait in `held` and start once the process is idle, so a routine never folds
//! itself into someone's reply. `pump` starts them; it runs when a Claude turn
//! ends and every few seconds as a backstop.

use std::collections::{HashMap, VecDeque};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;

pub type Job = Box<dyn FnOnce() + Send>;

pub struct Item {
    pub request_id: String,
    /// A routine, heartbeat or agent update (not the user).
    pub background: bool,
    pub job: Job,
}

/// Background channels: everything that is not the user talking.
pub fn is_background(channel: &str) -> bool {
    matches!(channel, "routine" | "agent")
}

#[derive(Default)]
pub struct Queues {
    /// Thread key -> the request whose turn runs now (per-turn engines).
    running: HashMap<String, String>,
    /// Thread key -> turns waiting for it.
    waiting: HashMap<String, VecDeque<Item>>,
    /// Thread key -> background turns waiting for an idle Claude process.
    held: HashMap<String, VecDeque<Item>>,
}

fn insert(q: &mut VecDeque<Item>, item: Item) {
    if item.background {
        q.push_back(item);
    } else {
        // Ahead of every background run, behind earlier user messages.
        let at = q.iter().position(|i| i.background).unwrap_or(q.len());
        q.insert(at, item);
    }
}

impl Queues {
    /// A turn for `key`. Some(item) = nothing runs: start it now (it is marked
    /// running). None = it waits.
    pub fn admit(&mut self, key: &str, item: Item) -> Option<Item> {
        if self.running.contains_key(key) {
            insert(self.waiting.entry(key.to_string()).or_default(), item);
            return None;
        }
        self.running.insert(key.to_string(), item.request_id.clone());
        Some(item)
    }

    /// The running turn ended: the next one to start (marked running), if any.
    pub fn next(&mut self, key: &str) -> Option<Item> {
        let next = self.waiting.get_mut(key).and_then(|q| q.pop_front());
        if self.waiting.get(key).is_some_and(|q| q.is_empty()) {
            self.waiting.remove(key);
        }
        match &next {
            Some(i) => {
                self.running.insert(key.to_string(), i.request_id.clone());
            }
            None => {
                self.running.remove(key);
            }
        }
        next
    }

    pub fn hold(&mut self, key: &str, item: Item) {
        insert(self.held.entry(key.to_string()).or_default(), item);
    }

    /// The next held turn, once the Claude process is idle.
    pub fn unhold(&mut self, key: &str, idle: bool) -> Option<Item> {
        if !idle {
            return None;
        }
        let q = self.held.get_mut(key)?;
        let next = q.pop_front();
        if q.is_empty() {
            self.held.remove(key);
        }
        next
    }

    /// Drop what waits on `key`: everything (the thread was cleared), or only
    /// the background runs (the user stopped the reply; their own messages
    /// still go).
    pub fn cancel(&mut self, key: &str, only_background: bool) -> Vec<Item> {
        self.cancel_if(key, |i| i.background || !only_background)
    }

    /// Drop the turns waiting on `key` that `pick` chooses.
    pub fn cancel_if(&mut self, key: &str, pick: impl Fn(&Item) -> bool) -> Vec<Item> {
        let mut out = Vec::new();
        for map in [&mut self.waiting, &mut self.held] {
            let Some(q) = map.get_mut(key) else { continue };
            let (drop, keep): (Vec<Item>, Vec<Item>) = q.drain(..).partition(|i| pick(i));
            out.extend(drop);
            if keep.is_empty() {
                map.remove(key);
            } else {
                *q = keep.into();
            }
        }
        out
    }

    pub fn held_keys(&self) -> Vec<String> {
        self.held.keys().cloned().collect()
    }

    /// Request ids waiting on `key`, in the order they will run.
    pub fn waiting_ids(&self, key: &str) -> Vec<String> {
        let w = self.waiting.get(key).into_iter().flatten();
        let h = self.held.get(key).into_iter().flatten();
        w.chain(h).map(|i| i.request_id.clone()).collect()
    }
}

fn gate() -> std::sync::MutexGuard<'static, Queues> {
    static G: OnceLock<Mutex<Queues>> = OnceLock::new();
    G.get_or_init(|| Mutex::new(Queues::default())).lock().unwrap_or_else(|e| e.into_inner())
}

/// Run a per-turn engine's turn now, or after the thread's running one.
/// The chain runs on one thread: each turn starts when the previous returns.
/// Returns false when it was queued.
pub fn submit(key: &str, request_id: &str, background: bool, job: Job) -> bool {
    let first = gate().admit(key, Item { request_id: request_id.to_string(), background, job });
    let Some(first) = first else {
        return false;
    };
    let key = key.to_string();
    std::thread::spawn(move || {
        let mut item = first;
        loop {
            (item.job)();
            let Some(next) = gate().next(&key) else { break };
            super::inflight::running(&next.request_id);
            item = next;
        }
    });
    true
}

/// Hold a Claude background turn until the thread's process is idle.
pub fn hold(key: &str, request_id: &str, job: Job) {
    gate().hold(key, Item { request_id: request_id.to_string(), background: true, job });
    ensure_pump();
}

/// Start the next held Claude turn if its process is idle.
pub fn pump(key: &str) {
    let idle = !super::live_session::busy(key);
    let next = gate().unhold(key, idle);
    if let Some(item) = next {
        super::inflight::running(&item.request_id);
        (item.job)();
    }
}

/// A Claude turn on `key` ended: start what was held, off the caller's
/// thread (the session's lock is held while it reports).
pub fn claude_turn_ended(key: &str) {
    let key = key.to_string();
    std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(150));
        pump(&key);
    });
}

fn ensure_pump() {
    static STARTED: OnceLock<()> = OnceLock::new();
    STARTED.get_or_init(|| {
        std::thread::spawn(|| loop {
            std::thread::sleep(Duration::from_secs(5));
            let keys = gate().held_keys();
            for k in keys {
                pump(&k);
            }
        });
    });
}

/// Drop what waits on the thread (see `Queues::cancel`). Returns the request ids.
pub fn cancel(key: &str, only_background: bool) -> Vec<String> {
    gate().cancel(key, only_background).into_iter().map(|i| i.request_id).collect()
}

/// A stop: with the ids the user saw, drop the background runs and those ids
/// (a message sent since then still goes); without, drop everything.
pub fn cancel_ids(key: &str, ids: Option<&[String]>) -> Vec<String> {
    let items = gate().cancel_if(key, |i| i.background || ids.is_none_or(|ids| ids.contains(&i.request_id)));
    items.into_iter().map(|i| i.request_id).collect()
}

/// What waits on the thread now (request ids, in run order).
pub fn waiting(key: &str) -> Vec<String> {
    gate().waiting_ids(key)
}

/// A per-turn engine's turn is running for this thread.
pub fn busy(key: &str) -> bool {
    gate().running.contains_key(key)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn item(rid: &str, background: bool, log: &Arc<Mutex<Vec<String>>>) -> Item {
        let (l, r) = (log.clone(), rid.to_string());
        Item { request_id: rid.into(), background, job: Box::new(move || l.lock().unwrap().push(r)) }
    }

    #[test]
    fn a_second_turn_waits_for_the_first() {
        let log = Arc::default();
        let mut q = Queues::default();
        assert!(q.admit("k", item("a", false, &log)).is_some());
        assert!(q.admit("k", item("b", false, &log)).is_none(), "no second turn beside the first");
        // Another thread is independent.
        assert!(q.admit("other", item("x", false, &log)).is_some());
        assert_eq!(q.next("k").map(|i| i.request_id), Some("b".into()));
        assert!(q.next("k").is_none());
        assert!(q.admit("k", item("c", false, &log)).is_some(), "free again");
    }

    #[test]
    fn user_messages_go_ahead_of_background_runs() {
        let log = Arc::default();
        let mut q = Queues::default();
        q.admit("k", item("running", false, &log)).unwrap();
        q.admit("k", item("routine1", true, &log));
        q.admit("k", item("user1", false, &log));
        q.admit("k", item("routine2", true, &log));
        q.admit("k", item("user2", false, &log));
        assert_eq!(q.waiting_ids("k"), vec!["user1", "user2", "routine1", "routine2"]);
        let order: Vec<String> = std::iter::from_fn(|| q.next("k").map(|i| i.request_id)).collect();
        assert_eq!(order, vec!["user1", "user2", "routine1", "routine2"]);
    }

    #[test]
    fn held_claude_turns_wait_for_an_idle_process() {
        let log = Arc::default();
        let mut q = Queues::default();
        q.hold("k", item("routine", true, &log));
        assert!(q.unhold("k", false).is_none(), "busy: still held");
        assert_eq!(q.unhold("k", true).map(|i| i.request_id), Some("routine".into()));
        assert!(q.unhold("k", true).is_none());
        assert!(q.held_keys().is_empty());
    }

    #[test]
    fn cancel_drops_everything_waiting() {
        let log = Arc::default();
        let mut q = Queues::default();
        q.admit("k", item("a", false, &log)).unwrap();
        q.admit("k", item("b", true, &log));
        q.hold("k", item("c", true, &log));
        q.admit("k", item("u", false, &log));
        let ids: Vec<String> = q.cancel("k", true).into_iter().map(|i| i.request_id).collect();
        assert_eq!(ids, vec!["b", "c"], "a stop drops background runs");
        assert_eq!(q.waiting_ids("k"), vec!["u"], "the user's message still goes");
        let ids: Vec<String> = q.cancel("k", false).into_iter().map(|i| i.request_id).collect();
        assert_eq!(ids, vec!["u"], "a clear drops everything");
        assert!(q.next("k").is_none());
    }

    #[test]
    fn submit_runs_queued_turns_in_order_on_one_chain() {
        let log: Arc<Mutex<Vec<String>>> = Arc::default();
        let (started, release) = (Arc::new(std::sync::Barrier::new(2)), Arc::new(std::sync::Barrier::new(2)));
        let (s2, r2, l1) = (started.clone(), release.clone(), log.clone());
        assert!(submit(
            "chain|",
            "first",
            false,
            Box::new(move || {
                s2.wait();
                r2.wait();
                l1.lock().unwrap().push("first".into());
            })
        ));
        started.wait();
        let (l2, l3) = (log.clone(), log.clone());
        assert!(!submit("chain|", "bg", true, Box::new(move || l2.lock().unwrap().push("bg".into()))));
        assert!(!submit("chain|", "user", false, Box::new(move || l3.lock().unwrap().push("user".into()))));
        release.wait();
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while log.lock().unwrap().len() < 3 && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(*log.lock().unwrap(), vec!["first", "user", "bg"]);
        assert!(waiting("chain|").is_empty());
    }
}
