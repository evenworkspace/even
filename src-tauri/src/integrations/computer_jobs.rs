//! Commands agents run on a virtual computer, as jobs.
//!
//! A command that outlives its time limit used to be killed and its output
//! lost. Now it goes on as a job with an id: the agent is told so, and waits
//! for that id, reads what it printed so far, or stops it. The same for a
//! command started in the background. Each computer runs a limited number of
//! jobs, so a loop cannot fill it.
//!
//! The job is the host process that carries the command (ssh, adb or a shell),
//! so this works the same for every kind of computer.

use serde::Serialize;
use std::collections::HashMap;
use std::io::Read;
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock};
use std::time::{Duration, Instant};

/// Jobs one computer runs at a time.
pub const MAX_RUNNING: usize = 8;
/// A finished job is kept this long for whoever asks.
const KEEP: Duration = Duration::from_secs(6 * 3600);
const MAX_FINISHED: usize = 60;
/// Output kept per stream: the start, and a rolling end.
const HEAD: usize = 150_000;
const TAIL: usize = 50_000;

/// One stream's output: its beginning and its end, with what is missing
/// between them said.
#[derive(Default)]
struct Out {
    head: Vec<u8>,
    tail: std::collections::VecDeque<u8>,
    left_out: usize,
}

impl Out {
    fn push(&mut self, b: &[u8]) {
        let room = HEAD.saturating_sub(self.head.len()).min(b.len());
        self.head.extend_from_slice(&b[..room]);
        self.tail.extend(&b[room..]);
        let over = self.tail.len().saturating_sub(TAIL);
        self.tail.drain(..over);
        self.left_out += over;
    }

    fn text(&self) -> String {
        let tail: Vec<u8> = self.tail.iter().copied().collect();
        if self.left_out == 0 {
            return String::from_utf8_lossy(&[self.head.as_slice(), &tail].concat()).into_owned();
        }
        format!(
            "{}\n[… {} bytes left out here …]\n{}",
            String::from_utf8_lossy(&self.head),
            self.left_out,
            String::from_utf8_lossy(&tail)
        )
    }
}

/// How a command ended.
#[derive(Clone, Debug, PartialEq)]
pub enum End {
    Code(i32),
    /// Killed by this signal, so there is no exit code.
    Signal(i32),
    /// Stopped through `stop`.
    Stopped,
    /// It ended, but how is not known.
    Unknown,
}

struct State {
    end: Option<End>,
    ended: Option<Instant>,
    stopping: bool,
}

pub struct Job {
    pub id: String,
    pub computer: String,
    pub cmd: String,
    started: Instant,
    pid: u32,
    out: Mutex<Out>,
    err: Mutex<Out>,
    st: Mutex<State>,
    over: Condvar,
    /// Ends the command inside the computer (the host process alone may not).
    kill_inside: Option<Box<dyn Fn() + Send + Sync>>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Serialize, Debug, Clone)]
pub struct View {
    pub job: String,
    pub state: &'static str,
    /// The exit code; null while it runs, and when there was none.
    pub code: Option<i32>,
    /// How it ended, when that is not a plain exit code.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exit: Option<String>,
    pub stdout: String,
    pub stderr: String,
    pub seconds: u64,
    pub cmd: String,
}

impl Job {
    pub fn end(&self) -> Option<End> {
        lock(&self.st).end.clone()
    }

    pub fn stdout(&self) -> String {
        lock(&self.out).text()
    }

    pub fn stderr(&self) -> String {
        lock(&self.err).text()
    }

    /// Block until it is over, at most `for_`. True = it is over.
    pub fn wait(&self, for_: Duration) -> bool {
        let until = Instant::now() + for_;
        let mut st = lock(&self.st);
        while st.end.is_none() {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return false;
            }
            st = self.over.wait_timeout(st, left).unwrap_or_else(|e| e.into_inner()).0;
        }
        true
    }

    pub fn stop(&self) {
        {
            let mut st = lock(&self.st);
            if st.end.is_some() {
                return;
            }
            st.stopping = true;
        }
        if let Some(k) = &self.kill_inside {
            k();
        }
        kill_tree(self.pid);
        self.wait(Duration::from_secs(5));
    }

    pub fn view(&self) -> View {
        let (end, ended) = {
            let st = lock(&self.st);
            (st.end.clone(), st.ended)
        };
        let (state, code, exit) = match &end {
            None => ("running", None, None),
            Some(e) => ("finished", code_of(e), exit_words(e)),
        };
        View {
            job: self.id.clone(),
            state,
            code,
            exit,
            stdout: self.stdout(),
            stderr: self.stderr(),
            seconds: ended.unwrap_or_else(Instant::now).duration_since(self.started).as_secs(),
            cmd: self.cmd.chars().take(200).collect(),
        }
    }
}

pub fn code_of(e: &End) -> Option<i32> {
    match e {
        End::Code(c) => Some(*c),
        _ => None,
    }
}

/// What to say when there is no exit code: never a made-up number.
pub fn exit_words(e: &End) -> Option<String> {
    match e {
        End::Code(_) => None,
        End::Signal(s) => Some(format!("killed by signal {s}; it has no exit code")),
        End::Stopped => Some("stopped on request; it has no exit code".into()),
        End::Unknown => Some("the exit code was lost: it may or may not have succeeded, so check before running it again".into()),
    }
}

fn end_of(status: Option<std::process::ExitStatus>) -> End {
    let Some(s) = status else { return End::Unknown };
    if let Some(c) = s.code() {
        return End::Code(c);
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(sig) = s.signal() {
            return End::Signal(sig);
        }
    }
    End::Unknown
}

#[cfg(unix)]
fn kill_tree(pid: u32) {
    // The job leads its own process group (see `start`).
    unsafe {
        libc::kill(-(pid as i32), libc::SIGTERM);
    }
}
#[cfg(not(unix))]
fn kill_tree(pid: u32) {
    let _ = crate::proc::command("taskkill").args(["/T", "/F", "/PID", &pid.to_string()]).output();
}

pub fn new_id() -> String {
    static N: AtomicU64 = AtomicU64::new(0);
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    format!("j{:x}-{}", t & 0xff_ffff, N.fetch_add(1, Ordering::Relaxed) + 1)
}

/// Start a command. It is nobody's job yet: `keep` it if it should outlive
/// the call that started it.
pub fn start(
    id: String,
    computer: &str,
    cmd: &str,
    mut process: Command,
    kill_inside: Option<Box<dyn Fn() + Send + Sync>>,
) -> Result<Arc<Job>, String> {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        process.process_group(0);
    }
    let mut child: Child = process
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| e.to_string())?;
    let (so, se) = (child.stdout.take().ok_or("no stdout")?, child.stderr.take().ok_or("no stderr")?);
    let job = Arc::new(Job {
        id,
        computer: computer.to_string(),
        cmd: cmd.to_string(),
        started: Instant::now(),
        pid: child.id(),
        out: Mutex::default(),
        err: Mutex::default(),
        st: Mutex::new(State { end: None, ended: None, stopping: false }),
        over: Condvar::new(),
        kill_inside,
    });
    fn pump(mut r: impl Read, into: impl Fn(&[u8])) {
        let mut b = [0u8; 16_384];
        while let Ok(n) = r.read(&mut b) {
            if n == 0 {
                break;
            }
            into(&b[..n]);
        }
    }
    let (j1, j2, j3) = (job.clone(), job.clone(), job.clone());
    let t1 = std::thread::spawn(move || pump(so, |b| lock(&j1.out).push(b)));
    let t2 = std::thread::spawn(move || pump(se, |b| lock(&j2.err).push(b)));
    std::thread::spawn(move || {
        let status = child.wait().ok();
        // A child it left running can hold the pipes open: do not wait for it.
        let until = Instant::now() + Duration::from_secs(2);
        while !(t1.is_finished() && t2.is_finished()) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(20));
        }
        let mut st = lock(&j3.st);
        st.end = Some(if st.stopping { End::Stopped } else { end_of(status) });
        st.ended = Some(Instant::now());
        j3.over.notify_all();
    });
    Ok(job)
}

type Jobs = HashMap<String, Arc<Job>>;

fn jobs() -> MutexGuard<'static, Jobs> {
    static J: OnceLock<Mutex<Jobs>> = OnceLock::new();
    lock(J.get_or_init(Mutex::default))
}

fn running(all: &Jobs, computer: &str) -> Vec<Arc<Job>> {
    let mut v: Vec<Arc<Job>> = all.values().filter(|j| j.computer == computer && j.end().is_none()).cloned().collect();
    v.sort_by_key(|j| j.started);
    v
}

/// Room for one more job on this computer, or who is taking it.
pub fn room(computer: &str) -> Result<(), String> {
    let r = running(&jobs(), computer);
    if r.len() < MAX_RUNNING {
        return Ok(());
    }
    let list: Vec<String> = r.iter().map(|j| format!("{} ({})", j.id, j.cmd.chars().take(40).collect::<String>())).collect();
    Err(format!(
        "{MAX_RUNNING} jobs already run on this computer, which is the limit. Wait for one or stop one with even_computer_job: {}",
        list.join(", ")
    ))
}

/// Register a running command as a job. False = the computer is full.
pub fn keep(job: &Arc<Job>) -> bool {
    let mut all = jobs();
    let now = Instant::now();
    all.retain(|_, j| !lock(&j.st).ended.is_some_and(|t| now.duration_since(t) > KEEP));
    let mut done: Vec<(Instant, String)> = all.values().filter_map(|j| lock(&j.st).ended.map(|t| (t, j.id.clone()))).collect();
    done.sort();
    for (_, id) in done.iter().take(done.len().saturating_sub(MAX_FINISHED)) {
        all.remove(id);
    }
    if running(&all, &job.computer).len() >= MAX_RUNNING {
        return false;
    }
    all.insert(job.id.clone(), job.clone());
    true
}

pub fn get(id: &str) -> Result<Arc<Job>, String> {
    jobs().get(id).cloned().ok_or_else(|| {
        format!("no job {id}: it ended long ago, or Even restarted since (a command started in the background may still run inside the computer)")
    })
}

/// A computer's jobs, newest first (all computers' when none is named).
pub fn list(computer: Option<&str>) -> Vec<View> {
    let mut v: Vec<Arc<Job>> = jobs().values().filter(|j| computer.is_none_or(|c| c == j.computer)).cloned().collect();
    v.sort_by_key(|j| std::cmp::Reverse(j.started));
    v.iter()
        .map(|j| {
            let mut w = j.view();
            let end = |s: &str| s.chars().rev().take(300).collect::<Vec<_>>().into_iter().rev().collect::<String>();
            w.stdout = end(&w.stdout);
            w.stderr = end(&w.stderr);
            w
        })
        .collect()
}

// ---------- the computer slept ----------
//
// Closing the laptop stops every virtual computer mid-instruction. When it
// opens again their clocks are behind and their connections dead, and nothing
// told the agent. A thread that should tick every few seconds notices the gap.

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Sleep {
    /// Unix seconds.
    pub from: u64,
    pub to: u64,
}

const TICK: u64 = 5;
/// A tick this late means the machine slept (a busy one is late by less).
const GAP: u64 = 40;

fn gap(last: u64, now: u64) -> Option<Sleep> {
    (now > last + TICK + GAP).then_some(Sleep { from: last, to: now })
}

fn unix_now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn sleeps() -> MutexGuard<'static, Vec<Sleep>> {
    static S: OnceLock<Mutex<Vec<Sleep>>> = OnceLock::new();
    lock(S.get_or_init(Mutex::default))
}

pub fn watch_sleep() {
    static STARTED: OnceLock<()> = OnceLock::new();
    STARTED.get_or_init(|| {
        std::thread::spawn(|| {
            let mut last = unix_now();
            loop {
                std::thread::sleep(Duration::from_secs(TICK));
                let now = unix_now();
                if let Some(s) = gap(last, now) {
                    let mut all = sleeps();
                    all.push(s);
                    let over = all.len().saturating_sub(50);
                    all.drain(..over);
                }
                last = now;
            }
        });
    });
}

/// The sleeps a computer running since `since` went through after `seen`:
/// the total, and when the last one ended.
fn slept(all: &[Sleep], since: u64, seen: u64) -> Option<(u64, u64)> {
    let mine: Vec<&Sleep> = all.iter().filter(|s| s.from >= since && s.to > seen).collect();
    Some((mine.iter().map(|s| s.to - s.from).sum(), mine.last()?.to))
}

fn span(secs: u64) -> String {
    match secs {
        0..=90 => format!("{secs} seconds"),
        91..=5400 => format!("{} minutes", secs / 60),
        _ => format!("{:.1} hours", secs as f64 / 3600.0),
    }
}

/// Told once per sleep: what an agent should know before it goes on.
pub fn wake_note(computer: &str, started: u64) -> Option<String> {
    static SEEN: OnceLock<Mutex<HashMap<String, u64>>> = OnceLock::new();
    let mut seen = lock(SEEN.get_or_init(Mutex::default));
    let (total, woke) = slept(&sleeps(), started, seen.get(computer).copied().unwrap_or(0))?;
    seen.insert(computer.to_string(), woke);
    Some(format!(
        "This computer was asleep for {} (the machine it runs on slept) and woke {} ago. Its clock may be behind, and downloads, \
         servers and connections from before may have dropped: check them before relying on them.",
        span(total),
        span(unix_now().saturating_sub(woke))
    ))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn sh(computer: &str, cmd: &str) -> Arc<Job> {
        let mut c = Command::new("sh");
        c.args(["-c", cmd]);
        start(new_id(), computer, cmd, c, None).unwrap()
    }

    #[test]
    fn a_command_over_its_time_goes_on_and_can_be_waited_for() {
        let j = sh("c1", "echo one; sleep 0.6; echo two; exit 3");
        assert!(!j.wait(Duration::from_millis(150)), "still running");
        assert!(keep(&j));
        let v = get(&j.id).unwrap().view();
        assert_eq!((v.state, v.code, v.stdout.as_str()), ("running", None, "one\n"));
        let t = Instant::now();
        assert!(j.wait(Duration::from_secs(10)));
        assert!(t.elapsed() < Duration::from_secs(5), "wakes when it ends, not at the limit");
        let v = j.view();
        assert_eq!((v.state, v.code, v.stdout.as_str()), ("finished", Some(3), "one\ntwo\n"));
        assert!(get("j-nope").is_err());
    }

    #[test]
    fn a_lost_exit_code_is_not_a_number() {
        let j = sh("c2", "kill -9 $$");
        assert!(j.wait(Duration::from_secs(5)));
        let v = j.view();
        assert_eq!(v.code, None);
        assert!(v.exit.unwrap().contains("signal 9"));
        let j = sh("c2", "exit 1");
        assert!(j.wait(Duration::from_secs(5)));
        assert_eq!((j.view().code, j.view().exit), (Some(1), None));
        assert!(exit_words(&End::Unknown).unwrap().contains("may or may not"));
    }

    #[test]
    fn stop_ends_the_whole_tree() {
        let j = sh("c3", "sleep 30 & sleep 30; echo never");
        assert!(keep(&j));
        let t = Instant::now();
        j.stop();
        assert_eq!(j.end(), Some(End::Stopped));
        assert!(t.elapsed() < Duration::from_secs(4));
    }

    #[test]
    fn a_computer_runs_a_limited_number_of_jobs() {
        let all: Vec<_> = (0..MAX_RUNNING).map(|_| sh("full", "sleep 20")).collect();
        assert!(all.iter().all(keep));
        let e = room("full").unwrap_err();
        assert!(e.contains(&all[0].id), "{e}");
        let extra = sh("full", "sleep 20");
        assert!(!keep(&extra));
        assert!(room("another").is_ok());
        all[0].stop();
        assert!(room("full").is_ok());
        assert!(keep(&extra));
        for j in all.iter().chain([&extra]) {
            j.stop();
        }
    }

    #[test]
    fn long_output_keeps_its_start_and_its_end() {
        let mut o = Out::default();
        o.push(b"start ");
        for _ in 0..40 {
            o.push(&[b'x'; 10_000]);
        }
        o.push(b" the end");
        let t = o.text();
        assert!(t.starts_with("start ") && t.ends_with(" the end"));
        assert!(t.contains("bytes left out here"));
        assert!(t.len() < HEAD + TAIL + 100);
    }

    #[test]
    fn a_sleep_is_noticed_and_told_once() {
        assert_eq!(gap(100, 105), None);
        assert_eq!(gap(100, 130), None, "busy, not asleep");
        assert_eq!(gap(100, 1000), Some(Sleep { from: 100, to: 1000 }));
        let all = [Sleep { from: 100, to: 1000 }, Sleep { from: 2000, to: 2600 }];
        assert_eq!(slept(&all, 50, 0), Some((1500, 2600)));
        assert_eq!(slept(&all, 1500, 0), Some((600, 2600)), "started after the first one");
        assert_eq!(slept(&all, 50, 2600), None, "already told");
    }
}
