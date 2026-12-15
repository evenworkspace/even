//! Routines: the assistant's heartbeat.
//!
//! A routine is a task the EA runs on a schedule: a morning brief, a watcher
//! ("tell me when this page changes", an interval routine whose task says what
//! to check), a mission check-in. The scheduler thread emits `ea-routine`; the
//! frontend runs it in the background, in its own thread of the assistant
//! (`ea--rt_…`, minted here and recorded with the run): its own agent
//! process with the assistant's identity, tools and policy, so it never
//! queues behind the conversation or folds into it. The main thread keeps a
//! marker for it; at most a few run at once (the rest wait for a slot).
//!
//! One run per routine at a time. A fire marks the routine running
//! (`runningSinceMs`) until its turn ends (the chat reports it, or the result
//! is recorded); a fire that comes while it runs is skipped with a logged
//! reason instead of piling up behind it, and so is a second heartbeat of the
//! same mission. Missed fires (Even closed, the Mac asleep) collapse into one
//! catch-up run. Only one Even instance on the machine runs the scheduler (a
//! heartbeat lock in `scheduler.lock`), so Even Dev beside Even never fires
//! the same routine twice.

use super::{local_offset_secs, now_ms, read_json, short_id, store_lock, write_json};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter};

const FILE: &str = "routines.json";
const TICK_SECS: u64 = 20;
const MIN_INTERVAL_MIN: u32 = 5;
const DAY_MS: i64 = 86_400_000;
/// A run that has not reported its end after this long is treated as gone
/// (its turn was lost), so the routine can fire again.
pub const RUN_STALE_MS: i64 = 3 * 3_600_000;
/// The scheduler lock is another instance's while its heartbeat is this fresh.
const LOCK_STALE_MS: i64 = 4 * TICK_SECS as i64 * 1000;
const LOCK_FILE: &str = "scheduler.lock";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Schedule {
    /// Every day (or only on `days`, 0 = Sunday .. 6 = Saturday) at local `time` "HH:MM".
    Daily {
        time: String,
        #[serde(default)]
        days: Vec<u8>,
    },
    /// Every `minutes` minutes.
    Interval { minutes: u32 },
    /// Once, at `at_ms` (unix ms).
    Once {
        #[serde(rename = "atMs", alias = "at_ms")]
        at_ms: i64,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Routine {
    pub id: String,
    pub name: String,
    pub task: String,
    pub schedule: Schedule,
    #[serde(default = "yes")]
    pub enabled: bool,
    /// Company scope the routine works in, if any.
    #[serde(default)]
    pub company: String,
    /// Mission this routine advances (its heartbeat), if any.
    #[serde(default)]
    pub mission: String,
    #[serde(default)]
    pub created_ms: i64,
    #[serde(default)]
    pub last_run_ms: i64,
    #[serde(default)]
    pub next_run_ms: i64,
    #[serde(default)]
    pub runs: u32,
    #[serde(default)]
    pub last_result: String,
    /// Built-in routine (the morning brief): editable, never auto-recreated.
    #[serde(default)]
    pub builtin: bool,
    /// When the run in flight started (0 = none). Set on fire, cleared when
    /// its turn ends.
    #[serde(default)]
    pub running_since_ms: i64,
    /// The last fire that was skipped, and why.
    #[serde(default)]
    pub last_skip_ms: i64,
    #[serde(default)]
    pub last_skip_reason: String,
    /// What to go through on every run, in order. The assistant ticks items
    /// off as it works; each run starts with everything unticked.
    #[serde(default)]
    pub checklist: Vec<CheckItem>,
}

impl Routine {
    /// A run is in flight (and not stale).
    pub fn is_running(&self, now: i64) -> bool {
        self.running_since_ms > 0 && now - self.running_since_ms < RUN_STALE_MS
    }
}

/// One checklist line of a routine.
#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct CheckItem {
    pub id: String,
    pub text: String,
    /// Done in the current (or last) run.
    pub done: bool,
    /// What the assistant found, in a few words.
    pub note: String,
    pub done_ms: i64,
}

const CHECKLIST_MAX: usize = 50;
const CHECK_TEXT_MAX: usize = 300;

// ---- checklist ------------------------------------------------------------

fn next_item_id(items: &[CheckItem]) -> String {
    let n = items
        .iter()
        .filter_map(|c| c.id.strip_prefix('c').and_then(|x| x.parse::<u32>().ok()))
        .max()
        .unwrap_or(0);
    format!("c{}", n + 1)
}

fn clean_text(t: &str) -> Result<String, String> {
    let t: String = t.split_whitespace().collect::<Vec<_>>().join(" ");
    if t.is_empty() {
        return Err("a checklist item needs some text".into());
    }
    Ok(t.chars().take(CHECK_TEXT_MAX).collect())
}

/// A whole checklist from JSON: strings, or {id?, text}. An item whose id is
/// already on the list keeps its id and its state for this run.
fn parse_checklist(a: &Value, old: &[CheckItem]) -> Result<Vec<CheckItem>, String> {
    let a = a.as_array().ok_or("checklist is a list of items")?;
    let mut out: Vec<CheckItem> = Vec::new();
    for x in a {
        let (id, text) = match x {
            Value::String(t) => (String::new(), t.clone()),
            Value::Object(o) => (
                o.get("id").and_then(|v| v.as_str()).unwrap_or("").to_string(),
                o.get("text").and_then(|v| v.as_str()).unwrap_or("").to_string(),
            ),
            _ => return Err("each checklist item is a string or {id, text}".into()),
        };
        let text = clean_text(&text)?;
        let mut item = old
            .iter()
            .find(|c| !id.is_empty() && c.id == id && !out.iter().any(|o| o.id == id))
            .cloned()
            .unwrap_or_default();
        if item.id.is_empty() {
            let mut all = old.to_vec();
            all.extend(out.iter().cloned());
            item.id = next_item_id(&all);
        }
        item.text = text;
        out.push(item);
    }
    if out.len() > CHECKLIST_MAX {
        return Err(format!("a checklist holds at most {CHECKLIST_MAX} items"));
    }
    Ok(out)
}

/// Find an item by id ("c2"), by number on the list ("2"), or by its text.
fn find_item(items: &[CheckItem], key: &Value) -> Option<usize> {
    if let Some(n) = key.as_u64() {
        return (n >= 1 && (n as usize) <= items.len()).then(|| n as usize - 1);
    }
    let k = key.as_str()?.trim();
    if let Some(i) = items.iter().position(|c| c.id == k) {
        return Some(i);
    }
    if let Ok(n) = k.parse::<usize>() {
        return (n >= 1 && n <= items.len()).then(|| n - 1);
    }
    let kl = k.to_lowercase();
    items.iter().position(|c| c.text.to_lowercase() == kl)
}

/// Edit a checklist in place: `items` replaces it, then `remove` [ids],
/// `edit` [{id, text}], `add` [text or {text, after}], `move` [{id, to}]
/// (1-based position) apply in that order.
pub(crate) fn apply_checklist_edit(items: &mut Vec<CheckItem>, v: &Value) -> Result<(), String> {
    if let Some(a) = v.get("items").or_else(|| v.get("checklist")) {
        *items = parse_checklist(a, items)?;
    }
    if let Some(a) = v.get("remove").and_then(|x| x.as_array()) {
        for k in a {
            let i = find_item(items, k).ok_or(format!("no checklist item {k}"))?;
            items.remove(i);
        }
    }
    if let Some(a) = v.get("edit").and_then(|x| x.as_array()) {
        for e in a {
            let k = e.get("id").or_else(|| e.get("item")).ok_or("each edit needs an id")?;
            let i = find_item(items, k).ok_or(format!("no checklist item {k}"))?;
            let t = e.get("text").and_then(|x| x.as_str()).ok_or("each edit needs the new text")?;
            items[i].text = clean_text(t)?;
        }
    }
    if let Some(a) = v.get("add").and_then(|x| x.as_array()) {
        for e in a {
            let (text, after) = match e {
                Value::String(t) => (t.clone(), None),
                Value::Object(o) => (
                    o.get("text").and_then(|x| x.as_str()).unwrap_or("").to_string(),
                    o.get("after").cloned(),
                ),
                _ => return Err("add takes text or {text, after}".into()),
            };
            let item = CheckItem { id: next_item_id(items), text: clean_text(&text)?, ..Default::default() };
            match after.and_then(|k| find_item(items, &k)) {
                Some(i) => items.insert(i + 1, item),
                None => items.push(item),
            }
        }
    }
    if let Some(a) = v.get("move").and_then(|x| x.as_array()) {
        for e in a {
            let k = e.get("id").or_else(|| e.get("item")).ok_or("each move needs an id")?;
            let i = find_item(items, k).ok_or(format!("no checklist item {k}"))?;
            let to = e.get("to").and_then(|x| x.as_u64()).ok_or("each move needs 'to' (a position from 1)")?;
            let it = items.remove(i);
            let to = (to.max(1) as usize - 1).min(items.len());
            items.insert(to, it);
        }
    }
    if items.len() > CHECKLIST_MAX {
        return Err(format!("a checklist holds at most {CHECKLIST_MAX} items"));
    }
    Ok(())
}

/// Tick items for the current run: `items` [{item, done (default true), note}].
pub(crate) fn apply_checks(items: &mut [CheckItem], v: &Value, now: i64) -> Result<usize, String> {
    let a = v.get("items").and_then(|x| x.as_array()).ok_or("missing 'items': [{item, done, note}]")?;
    let mut n = 0;
    for u in a {
        let k = u.get("item").or_else(|| u.get("id")).ok_or("each tick needs an item (id, number or text)")?;
        let i = find_item(items, k).ok_or(format!("no checklist item {k}"))?;
        let done = u.get("done").and_then(|x| x.as_bool()).unwrap_or(true);
        let it = &mut items[i];
        it.done = done;
        it.done_ms = if done { now } else { 0 };
        if let Some(note) = u.get("note").and_then(|x| x.as_str()) {
            it.note = note.trim().chars().take(CHECK_TEXT_MAX).collect();
        }
        n += 1;
    }
    Ok(n)
}

fn reset_checks(items: &mut [CheckItem]) {
    for c in items {
        c.done = false;
        c.note.clear();
        c.done_ms = 0;
    }
}

pub fn edit_checklist(id: &str, v: &Value) -> Result<Routine, String> {
    let _g = store_lock();
    let mut s = load();
    let r = s.routines.iter_mut().find(|r| r.id == id).ok_or("no such routine")?;
    let mut items = r.checklist.clone();
    apply_checklist_edit(&mut items, v)?;
    r.checklist = items;
    let out = r.clone();
    save(&s)?;
    Ok(out)
}

pub fn check(id: &str, v: &Value) -> Result<Routine, String> {
    let _g = store_lock();
    let mut s = load();
    let r = s.routines.iter_mut().find(|r| r.id == id).ok_or("no such routine")?;
    apply_checks(&mut r.checklist, v, now_ms())?;
    let out = r.clone();
    save(&s)?;
    Ok(out)
}

/// The checklist as it stands, for the run record.
pub fn checklist_results(id: &str) -> Option<Vec<super::runs::CheckResult>> {
    let r = list().into_iter().find(|r| r.id == id)?;
    if r.checklist.is_empty() {
        return None;
    }
    Some(
        r.checklist
            .iter()
            .map(|c| super::runs::CheckResult { text: c.text.clone(), done: c.done, note: c.note.clone() })
            .collect(),
    )
}

/// The checklist block of a run prompt.
pub(crate) fn checklist_block(r: &Routine) -> String {
    if r.checklist.is_empty() {
        return String::new();
    }
    let mut s = format!(
        "Checklist for this run. Go through it in order and tick each item as you finish it \
         (ea_routine_check id={} items=[{{item, note}}]); if an item should change, edit the list \
         (ea_routine_checklist).\n",
        r.id
    );
    for (i, c) in r.checklist.iter().enumerate() {
        s.push_str(&format!("{}. [{}] {}\n", i + 1, c.id, c.text));
    }
    s
}

/// What the assistant receives when the routine runs: its task, the
/// checklist, and for a mission heartbeat the mission's targets.
pub fn run_prompt(r: &Routine) -> String {
    let mut s = format!("[Routine: {}] {}", r.name.replace([']', '\n'], " "), r.task);
    let check = checklist_block(r);
    let targets = if r.mission.is_empty() { String::new() } else { super::missions::targets_block(&r.mission) };
    if !check.is_empty() || !targets.is_empty() {
        s.push_str("\n\n");
        s.push_str(&targets);
        if !targets.is_empty() && !check.is_empty() {
            s.push('\n');
        }
        s.push_str(&check);
    }
    s.trim_end().to_string()
}

fn yes() -> bool {
    true
}

#[derive(Default, Serialize, Deserialize)]
struct Store {
    #[serde(default)]
    routines: Vec<Routine>,
    #[serde(default)]
    seeded: bool,
}

fn load() -> Store {
    read_json(FILE)
}

fn save(s: &Store) -> Result<(), String> {
    write_json(FILE, s)
}

pub fn list() -> Vec<Routine> {
    load().routines
}

fn parse_hhmm(t: &str) -> Option<(i64, i64)> {
    let (h, m) = t.trim().split_once(':')?;
    let h: i64 = h.trim().parse().ok()?;
    let m: i64 = m.trim().parse().ok()?;
    (h < 24 && m < 60).then_some((h, m))
}

/// The next time `schedule` fires strictly after `after_ms`, for a local
/// offset of `off_secs`. None = never again.
pub fn next_after(schedule: &Schedule, after_ms: i64, last_run_ms: i64, off_secs: i64) -> Option<i64> {
    match schedule {
        Schedule::Daily { time, days } => {
            let (h, m) = parse_hhmm(time)?;
            let off = off_secs * 1000;
            let local = after_ms + off;
            let day0 = local.div_euclid(DAY_MS);
            for d in 0..9 {
                let day = day0 + d;
                // 1970-01-01 was a Thursday (4).
                let wd = ((day + 4).rem_euclid(7)) as u8;
                if !days.is_empty() && !days.contains(&wd) {
                    continue;
                }
                let t = day * DAY_MS + h * 3_600_000 + m * 60_000 - off;
                if t > after_ms {
                    return Some(t);
                }
            }
            None
        }
        Schedule::Interval { minutes } => {
            let step = (*minutes).max(MIN_INTERVAL_MIN) as i64 * 60_000;
            let base = if last_run_ms > 0 { last_run_ms } else { after_ms };
            let mut t = base + step;
            while t <= after_ms {
                t += step;
            }
            Some(t)
        }
        Schedule::Once { at_ms } => (*at_ms > after_ms).then_some(*at_ms),
    }
}

fn parse_schedule(v: &Value) -> Result<Schedule, String> {
    let s = v.get("schedule").ok_or("missing 'schedule'")?;
    let sch: Schedule = serde_json::from_value(s.clone()).map_err(|e| {
        format!(
            "bad schedule ({e}). Use {{\"kind\":\"daily\",\"time\":\"07:30\",\"days\":[1,2,3,4,5]}}, \
             {{\"kind\":\"interval\",\"minutes\":60}} or {{\"kind\":\"once\",\"atMs\":<unix ms>}}"
        )
    })?;
    match &sch {
        Schedule::Daily { time, days } => {
            parse_hhmm(time).ok_or("daily time must be HH:MM (24h, local)")?;
            if days.iter().any(|d| *d > 6) {
                return Err("days are 0 (Sunday) to 6 (Saturday)".into());
            }
        }
        Schedule::Interval { minutes } if *minutes < MIN_INTERVAL_MIN => {
            return Err(format!("interval must be at least {MIN_INTERVAL_MIN} minutes"));
        }
        _ => {}
    }
    Ok(sch)
}

pub fn add(v: &Value) -> Result<Routine, String> {
    let name = v.get("name").and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
    let task = v.get("task").and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
    if name.is_empty() || task.is_empty() {
        return Err("a routine needs a name and a task".into());
    }
    let schedule = parse_schedule(v)?;
    let now = now_ms();
    let r = Routine {
        id: short_id("r_"),
        name,
        task,
        next_run_ms: next_after(&schedule, now, 0, local_offset_secs()).unwrap_or(0),
        schedule,
        enabled: v.get("enabled").and_then(|x| x.as_bool()).unwrap_or(true),
        company: v.get("company").and_then(|x| x.as_str()).unwrap_or("").to_string(),
        mission: v.get("mission").and_then(|x| x.as_str()).unwrap_or("").to_string(),
        created_ms: now,
        last_run_ms: 0,
        runs: 0,
        last_result: String::new(),
        builtin: false,
        running_since_ms: 0,
        last_skip_ms: 0,
        last_skip_reason: String::new(),
        checklist: match v.get("checklist") {
            Some(a) => parse_checklist(a, &[])?,
            None => Vec::new(),
        },
    };
    let _g = store_lock();
    let mut s = load();
    if s.routines.len() >= 200 {
        return Err("too many routines (200); remove some first".into());
    }
    s.routines.push(r.clone());
    save(&s)?;
    Ok(r)
}

pub fn update(id: &str, v: &Value) -> Result<Routine, String> {
    let _g = store_lock();
    let mut s = load();
    let r = s.routines.iter_mut().find(|r| r.id == id).ok_or("no such routine")?;
    if let Some(x) = v.get("name").and_then(|x| x.as_str()) {
        r.name = x.trim().to_string();
    }
    if let Some(x) = v.get("task").and_then(|x| x.as_str()) {
        r.task = x.trim().to_string();
    }
    if let Some(x) = v.get("company").and_then(|x| x.as_str()) {
        r.company = x.to_string();
    }
    if let Some(x) = v.get("enabled").and_then(|x| x.as_bool()) {
        r.enabled = x;
    }
    if v.get("schedule").is_some() {
        r.schedule = parse_schedule(v)?;
    }
    if let Some(a) = v.get("checklist") {
        r.checklist = parse_checklist(a, &r.checklist)?;
    }
    r.next_run_ms = next_after(&r.schedule, now_ms(), r.last_run_ms, local_offset_secs()).unwrap_or(0);
    let out = r.clone();
    save(&s)?;
    Ok(out)
}

pub fn remove(id: &str) -> Result<(), String> {
    let _g = store_lock();
    let mut s = load();
    let n = s.routines.len();
    s.routines.retain(|r| r.id != id);
    if s.routines.len() == n {
        return Err("no such routine".into());
    }
    save(&s)
}

pub fn record_result(id: &str, summary: &str) -> Result<(), String> {
    let _g = store_lock();
    let mut s = load();
    if let Some(r) = s.routines.iter_mut().find(|r| r.id == id) {
        r.last_result = summary.chars().take(400).collect();
        r.running_since_ms = 0;
        save(&s)?;
    }
    Ok(())
}

/// The routine's run ended (its chat turn finished, failed or was stopped):
/// it may fire again. True when it was marked running.
pub fn finished(id: &str) -> bool {
    let _g = store_lock();
    let mut s = load();
    let Some(r) = s.routines.iter_mut().find(|r| r.id == id && r.running_since_ms > 0) else { return false };
    r.running_since_ms = 0;
    save(&s).is_ok()
}

/// Mark a routine's run as in flight again (a run resumed after a restart).
pub fn mark_running(id: &str) {
    let _g = store_lock();
    let mut s = load();
    if let Some(r) = s.routines.iter_mut().find(|r| r.id == id) {
        r.running_since_ms = now_ms();
        let _ = save(&s);
    }
}

/// At launch: runs marked in flight that nothing will resume are over (their
/// turn died with the previous Even). `keep` are the routines whose run is
/// being resumed.
pub fn clear_running_except(keep: &std::collections::HashSet<String>) -> usize {
    let _g = store_lock();
    let mut s = load();
    let mut n = 0;
    for r in s.routines.iter_mut() {
        if r.running_since_ms > 0 && !keep.contains(&r.id) {
            r.running_since_ms = 0;
            n += 1;
        }
    }
    if n > 0 {
        let _ = save(&s);
    }
    n
}

/// Seed the built-in routines once (disabled until the user turns them on).
pub fn seed_defaults() -> Result<(), String> {
    let _g = store_lock();
    let mut s = load();
    if s.seeded {
        return Ok(());
    }
    let schedule = Schedule::Daily { time: "07:30".into(), days: vec![1, 2, 3, 4, 5] };
    s.routines.push(Routine {
        id: short_id("r_"),
        name: "Morning brief".into(),
        task: "Write my morning brief: today's calendar and what to prepare for each meeting, emails and \
               messages that need me (unanswered questions first), commitments due today or overdue, \
               progress on active missions, and anything you are watching that changed. Keep it short, \
               grouped by company if I run several. Send it to me with ea_notify."
            .into(),
        next_run_ms: next_after(&schedule, now_ms(), 0, local_offset_secs()).unwrap_or(0),
        schedule,
        enabled: false,
        company: String::new(),
        mission: String::new(),
        created_ms: now_ms(),
        last_run_ms: 0,
        runs: 0,
        last_result: String::new(),
        builtin: true,
        running_since_ms: 0,
        last_skip_ms: 0,
        last_skip_reason: String::new(),
        checklist: Vec::new(),
    });
    s.seeded = true;
    save(&s)
}

pub fn due_soon(within_ms: i64) -> Vec<String> {
    let now = now_ms();
    let off = local_offset_secs() * 1000;
    let mut v: Vec<(i64, String)> = list()
        .into_iter()
        .filter(|r| r.enabled && r.next_run_ms > 0 && r.next_run_ms - now <= within_ms)
        .map(|r| {
            let local = (r.next_run_ms + off).div_euclid(60_000).rem_euclid(1440);
            (r.next_run_ms, format!("{} at {:02}:{:02}", r.name, local / 60, local % 60))
        })
        .collect();
    v.sort();
    v.into_iter().map(|(_, s)| s).collect()
}

/// A fresh thread id for a routine run (the frontend's `ea--<id>` thread).
pub fn run_thread_id() -> String {
    short_id("rt_")
}

/// Start the run record for a routine that is firing now, in `thread`.
fn start_record(r: &Routine, trigger: &str, thread: &str) -> String {
    let (engine, model) = super::runs::ea_engine();
    super::runs::start_run(super::runs::NewRun {
        kind: if r.mission.is_empty() { "routine" } else { "mission" }.into(),
        name: r.name.clone(),
        ref_id: r.id.clone(),
        mission: r.mission.clone(),
        trigger: trigger.into(),
        engine,
        model,
        thread: format!("{}--{thread}", super::INSTALL_ID),
        detail: String::new(),
    })
    .unwrap_or_else(|e| {
        eprintln!("even: run record start failed: {e}");
        String::new()
    })
}

/// Hand a firing routine to the frontend. `prompt` is the task plus the checklist
/// and mission targets. `runId` is how the result is filed; `thread` is the
/// background thread it runs in.
fn emit_fire(app: &AppHandle, r: &Routine, run_id: &str, thread: &str) {
    let _ = app.emit(
        "ea-routine",
        json!({
            "id": r.id,
            "name": r.name,
            "task": r.task,
            "prompt": run_prompt(r),
            "runId": run_id,
            "thread": thread,
            "company": r.company,
            "mission": r.mission,
        }),
    );
}

/// Run a routine now. `trigger` is "manual" or "user".
pub fn fire_now(app: &AppHandle, id: &str, trigger: &str) -> Result<Routine, String> {
    let r = {
        let _g = store_lock();
        let mut s = load();
        let now = now_ms();
        let idx = s.routines.iter().position(|r| r.id == id).ok_or("no such routine")?;
        if let Some(why) = busy_reason(&s.routines, idx, now) {
            return Err(format!("{} is already running ({why}). It runs once at a time.", s.routines[idx].name));
        }
        let r = &mut s.routines[idx];
        r.last_run_ms = now;
        r.runs += 1;
        r.running_since_ms = now;
        reset_checks(&mut r.checklist);
        r.next_run_ms = if r.enabled {
            next_after(&r.schedule, now, now, local_offset_secs()).unwrap_or(0)
        } else {
            r.next_run_ms
        };
        let out = r.clone();
        save(&s)?;
        out
    };
    let thread = run_thread_id();
    let run_id = start_record(&r, trigger, &thread);
    emit_fire(app, &r, &run_id, &thread);
    let _ = app.emit("ea-routines-changed", ());
    Ok(r)
}

/// How late a due run may still fire. A daily brief missed overnight while
/// Even was closed is stale by lunchtime; a watcher just runs now.
fn grace_ms(s: &Schedule) -> i64 {
    match s {
        Schedule::Daily { .. } => 3 * 3_600_000,
        Schedule::Interval { .. } => i64::MAX,
        Schedule::Once { .. } => 12 * 3_600_000,
    }
}

/// Why the routine at `idx` must not start now: its own run is in flight,
/// or another routine of the same mission is running. None = free to run.
fn busy_reason(all: &[Routine], idx: usize, now: i64) -> Option<String> {
    let r = &all[idx];
    if r.is_running(now) {
        let mins = (now - r.running_since_ms) / 60_000;
        return Some(format!("the run started {mins} min ago is still going"));
    }
    if !r.mission.is_empty() {
        if let Some(o) = all.iter().enumerate().find(|(i, o)| *i != idx && o.mission == r.mission && o.is_running(now)) {
            return Some(format!("this mission's heartbeat \"{}\" is still running", o.1.name));
        }
    }
    None
}

/// One scheduler tick: fire what is due, reschedule, skip what is stale or
/// still running. However many fires were missed, a routine fires once.
/// What one scheduler tick did.
#[derive(Default)]
pub(crate) struct Tick {
    pub fired: Vec<Routine>,
    /// Due, but too late to still be useful (Even was closed at the time).
    pub skipped: Vec<(Routine, i64)>,
}

/// "Missed the 10:00 run: Even was not running then."
fn missed_reason(due_ms: i64, off_secs: i64) -> String {
    let local = (due_ms + off_secs * 1000).div_euclid(60_000).rem_euclid(1440);
    format!(
        "Missed the {} {:02}:{:02} run: Even was not running then.",
        crate::memory::fmt_day(due_ms + off_secs * 1000),
        local / 60,
        local % 60
    )
}

pub(crate) fn tick(now: i64, off_secs: i64) -> Result<Tick, String> {
    let _g = store_lock();
    let mut s = load();
    let (fired, skipped, changed) = plan_tick(&mut s.routines, now, off_secs);
    if changed {
        save(&s)?;
    }
    Ok(Tick { fired, skipped })
}

/// The tick's decisions on the routines in memory: (fired, changed).
fn plan_tick(all: &mut [Routine], now: i64, off_secs: i64) -> (Vec<Routine>, Vec<(Routine, i64)>, bool) {
    let mut fired = Vec::new();
    let mut skipped: Vec<(Routine, i64)> = Vec::new();
    let mut changed = false;
    for i in 0..all.len() {
        let r = &all[i];
        if !r.enabled {
            continue;
        }
        if r.next_run_ms == 0 {
            if let Some(n) = next_after(&r.schedule, now, r.last_run_ms, off_secs) {
                all[i].next_run_ms = n;
                changed = true;
            }
            continue;
        }
        if r.next_run_ms > now {
            continue;
        }
        let late = now - r.next_run_ms;
        if late <= grace_ms(&r.schedule) {
            if let Some(why) = busy_reason(all, i, now) {
                let r = &mut all[i];
                eprintln!("even: routine \"{}\" ({}) skipped: {why}", r.name, r.id);
                r.last_skip_ms = now;
                r.last_skip_reason = why;
            } else {
                let r = &mut all[i];
                r.last_run_ms = now;
                r.runs += 1;
                r.running_since_ms = now;
                reset_checks(&mut r.checklist);
                fired.push(r.clone());
            }
        } else {
            skipped.push((all[i].clone(), all[i].next_run_ms));
        }
        let r = &mut all[i];
        r.next_run_ms = next_after(&r.schedule, now, now, off_secs).unwrap_or(0);
        if matches!(r.schedule, Schedule::Once { .. }) {
            r.enabled = false;
        }
        changed = true;
    }
    (fired, skipped, changed)
}

#[derive(Serialize, Deserialize, Default)]
struct SchedulerLock {
    #[serde(default)]
    pid: u32,
    #[serde(default)]
    beat_ms: i64,
}

/// Only one Even instance on the machine runs the routines (Even and Even Dev
/// share `~/.even/ea`). The holder renews its heartbeat every tick; another
/// instance takes over once that heartbeat is stale.
fn claim_scheduler(pid: u32, now: i64) -> bool {
    let _g = store_lock();
    let cur: SchedulerLock = read_json(LOCK_FILE);
    if !may_claim(&cur, pid, now) {
        return false;
    }
    write_json(LOCK_FILE, &SchedulerLock { pid, beat_ms: now }).is_ok()
}

/// The lock is free, ours, or its holder stopped beating (a clock that jumped
/// back past the beat counts as stale too).
fn may_claim(cur: &SchedulerLock, pid: u32, now: i64) -> bool {
    cur.pid == 0 || cur.pid == pid || now - cur.beat_ms >= LOCK_STALE_MS || cur.beat_ms > now + LOCK_STALE_MS
}

pub fn start_scheduler(app: AppHandle) {
    std::thread::Builder::new()
        .name("ea-routines".into())
        .spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_secs(TICK_SECS));
            if !super::onboarded() {
                continue;
            }
            if !claim_scheduler(std::process::id(), now_ms()) {
                continue;
            }
            super::watches::tick(&app);
            match tick(now_ms(), local_offset_secs()) {
                Ok(t) => {
                    for (r, due) in &t.skipped {
                        let _ = super::runs::record_skipped(
                            super::runs::NewRun {
                                kind: if r.mission.is_empty() { "routine" } else { "mission" }.into(),
                                name: r.name.clone(),
                                ref_id: r.id.clone(),
                                mission: r.mission.clone(),
                                trigger: "schedule".into(),
                                thread: super::INSTALL_ID.into(),
                                ..Default::default()
                            },
                            &missed_reason(*due, local_offset_secs()),
                        );
                    }
                    for r in &t.fired {
                        let thread = run_thread_id();
                        let run_id = start_record(r, "schedule", &thread);
                        emit_fire(&app, r, &run_id, &thread);
                    }
                    if !t.fired.is_empty() || !t.skipped.is_empty() {
                        let _ = app.emit("ea-routines-changed", ());
                    }
                }
                Err(e) => eprintln!("even: routines tick failed: {e}"),
            }
        })
        .ok();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn items(texts: &[&str]) -> Vec<CheckItem> {
        parse_checklist(&serde_json::json!(texts), &[]).unwrap()
    }

    // 2026-11-30 is a Monday. 06:00 UTC that day:
    const MON_0600_UTC: i64 = 1_796_018_400_000;

    #[test]
    fn monday_is_monday() {
        let day = MON_0600_UTC.div_euclid(DAY_MS);
        assert_eq!((day + 4).rem_euclid(7), 1);
    }

    #[test]
    fn daily_fires_at_local_time() {
        // Nairobi is UTC+3: 07:30 local = 04:30 UTC; after 06:00 UTC Monday the
        // next run is Tuesday 04:30 UTC.
        let s = Schedule::Daily { time: "07:30".into(), days: vec![] };
        let n = next_after(&s, MON_0600_UTC, 0, 3 * 3600).unwrap();
        assert_eq!(n, MON_0600_UTC - 90 * 60_000 + DAY_MS);
        // UTC: 07:30 is still ahead today.
        let n = next_after(&s, MON_0600_UTC, 0, 0).unwrap();
        assert_eq!(n, MON_0600_UTC + 90 * 60_000);
    }

    #[test]
    fn weekdays_skip_the_weekend() {
        let s = Schedule::Daily { time: "07:30".into(), days: vec![1, 2, 3, 4, 5] };
        // Friday 2026-12-04 10:00 UTC -> next is Monday 2026-12-07 07:30 UTC.
        let fri = MON_0600_UTC + 4 * DAY_MS + 4 * 3_600_000;
        let n = next_after(&s, fri, 0, 0).unwrap();
        assert_eq!(n, MON_0600_UTC + 7 * DAY_MS + 90 * 60_000);
    }

    #[test]
    fn interval_steps_from_the_last_run() {
        let s = Schedule::Interval { minutes: 60 };
        assert_eq!(next_after(&s, 1_000_000, 0, 0), Some(1_000_000 + 3_600_000));
        // Several missed steps collapse into the next future one.
        assert_eq!(next_after(&s, 10_000_000, 1_000_000, 0), Some(1_000_000 + 3 * 3_600_000));
    }

    #[test]
    fn once_is_once() {
        let s = Schedule::Once { at_ms: 5_000 };
        assert_eq!(next_after(&s, 1_000, 0, 0), Some(5_000));
        assert_eq!(next_after(&s, 6_000, 0, 0), None);
    }

    #[test]
    fn schedule_json_shapes() {
        let v = serde_json::json!({ "schedule": { "kind": "daily", "time": "7:05", "days": [1] } });
        assert!(matches!(parse_schedule(&v).unwrap(), Schedule::Daily { .. }));
        let v = serde_json::json!({ "schedule": { "kind": "interval", "minutes": 2 } });
        assert!(parse_schedule(&v).is_err());
        let v = serde_json::json!({ "schedule": { "kind": "once", "atMs": 123 } });
        assert!(matches!(parse_schedule(&v).unwrap(), Schedule::Once { at_ms: 123 }));
    }

    fn routine(id: &str, schedule: Schedule, next: i64) -> Routine {
        Routine {
            id: id.into(),
            name: id.into(),
            task: "t".into(),
            schedule,
            enabled: true,
            company: String::new(),
            mission: String::new(),
            created_ms: 0,
            last_run_ms: 0,
            next_run_ms: next,
            runs: 0,
            last_result: String::new(),
            builtin: false,
            running_since_ms: 0,
            last_skip_ms: 0,
            last_skip_reason: String::new(),
            checklist: Vec::new(),
        }
    }

    const MIN: i64 = 60_000;

    #[test]
    fn a_due_routine_fires_once_and_is_marked_running() {
        let mut all = vec![routine("r1", Schedule::Interval { minutes: 15 }, 1_000 * MIN)];
        let (fired, _, changed) = plan_tick(&mut all, 1_000 * MIN, 0);
        assert!(changed);
        assert_eq!(fired.len(), 1);
        assert_eq!(all[0].running_since_ms, 1_000 * MIN);
        assert_eq!(all[0].next_run_ms, 1_015 * MIN);
    }

    #[test]
    fn a_fire_while_the_last_run_is_going_is_skipped_not_queued() {
        let mut all = vec![routine("r1", Schedule::Interval { minutes: 15 }, 1_000 * MIN)];
        plan_tick(&mut all, 1_000 * MIN, 0);
        // 15 and 30 minutes later the first run is still going: both skipped.
        for t in [1_015, 1_030] {
            let (fired, _, _) = plan_tick(&mut all, t * MIN, 0);
            assert!(fired.is_empty(), "fired while running at {t}");
            assert_eq!(all[0].last_skip_ms, t * MIN);
            assert!(all[0].last_skip_reason.contains("still going"), "{}", all[0].last_skip_reason);
        }
        assert_eq!(all[0].runs, 1);
        // Once its turn ends it fires on the next due tick.
        all[0].running_since_ms = 0;
        let (fired, _, _) = plan_tick(&mut all, 1_045 * MIN, 0);
        assert_eq!(fired.len(), 1);
        assert_eq!(all[0].runs, 2);
    }

    #[test]
    fn a_stale_run_no_longer_blocks_the_routine() {
        let mut all = vec![routine("r1", Schedule::Interval { minutes: 15 }, 1_000 * MIN)];
        all[0].running_since_ms = 1_000 * MIN - RUN_STALE_MS - 1;
        let (fired, _, _) = plan_tick(&mut all, 1_000 * MIN, 0);
        assert_eq!(fired.len(), 1);
    }

    #[test]
    fn catch_up_after_sleep_runs_a_missed_routine_once() {
        // Asleep for five hours: twenty 15-minute fires were missed.
        let mut all = vec![routine("r1", Schedule::Interval { minutes: 15 }, 1_000 * MIN)];
        all[0].last_run_ms = 985 * MIN;
        let wake = 1_300 * MIN;
        let (fired, _, _) = plan_tick(&mut all, wake, 0);
        assert_eq!(fired.len(), 1);
        assert!(all[0].next_run_ms > wake);
        all[0].running_since_ms = 0;
        let (fired, _, _) = plan_tick(&mut all, wake + TICK_SECS as i64 * 1000, 0);
        assert!(fired.is_empty(), "a second catch-up run");
        assert_eq!(all[0].runs, 1);
    }

    #[test]
    fn two_heartbeats_of_one_mission_never_run_together() {
        let mut a = routine("ra", Schedule::Interval { minutes: 15 }, 1_000 * MIN);
        let mut b = routine("rb", Schedule::Interval { minutes: 15 }, 1_000 * MIN);
        a.mission = "m_1".into();
        b.mission = "m_1".into();
        let mut all = vec![a, b];
        let (fired, _, _) = plan_tick(&mut all, 1_000 * MIN, 0);
        assert_eq!(fired.len(), 1, "one heartbeat per mission per tick");
        assert!(all[1].last_skip_reason.contains("mission"), "{}", all[1].last_skip_reason);
    }

    #[test]
    fn busy_reason_names_the_running_run() {
        let mut all = vec![routine("r1", Schedule::Interval { minutes: 15 }, 0)];
        assert!(busy_reason(&all, 0, 1_000 * MIN).is_none());
        all[0].running_since_ms = 990 * MIN;
        assert!(busy_reason(&all, 0, 1_000 * MIN).unwrap().contains("10 min ago"));
    }

    #[test]
    fn only_one_instance_holds_the_scheduler() {
        let held = SchedulerLock { pid: 10, beat_ms: 1_000_000 };
        assert!(may_claim(&SchedulerLock::default(), 20, 1_000_000));
        assert!(may_claim(&held, 10, 1_000_000 + 5_000), "the holder renews");
        assert!(!may_claim(&held, 20, 1_000_000 + 5_000), "another instance waits");
        assert!(may_claim(&held, 20, 1_000_000 + LOCK_STALE_MS), "a dead holder is replaced");
        assert!(may_claim(&held, 20, 1_000_000 - 2 * LOCK_STALE_MS), "a clock jump back frees it");
    }

    #[test]
    fn old_routine_files_load_without_the_new_fields() {
        let v = serde_json::json!({
            "id": "r_x", "name": "n", "task": "t",
            "schedule": { "kind": "interval", "minutes": 30 },
        });
        let r: Routine = serde_json::from_value(v).unwrap();
        assert_eq!(r.running_since_ms, 0);
        assert!(r.last_skip_reason.is_empty());
    }

    #[test]
    fn run_threads_are_routine_threads() {
        let t = run_thread_id();
        assert!(t.starts_with("rt_") && t.len() <= 64, "{t}");
        assert!(t.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_'));
        assert!(crate::ea::is_routine_thread(Some(&t)));
        assert!(!crate::ea::is_routine_thread(None), "the main conversation");
        assert!(!crate::ea::is_routine_thread(Some("t1abc")), "a user's own thread");
    }

    #[test]
    fn checklist_parse_keeps_ids_and_state() {
        let mut old = items(&["Check analytics", "Draft posts"]);
        assert_eq!(old.iter().map(|c| c.id.as_str()).collect::<Vec<_>>(), ["c1", "c2"]);
        old[1].done = true;
        let v = serde_json::json!([{ "id": "c2", "text": "Draft three posts" }, "  Schedule   them "]);
        let new = parse_checklist(&v, &old).unwrap();
        assert_eq!(new[0].id, "c2");
        assert!(new[0].done, "a kept item keeps its tick for this run");
        assert_eq!(new[0].text, "Draft three posts");
        assert_eq!(new[1].id, "c3", "ids are never reused");
        assert_eq!(new[1].text, "Schedule them");
        assert!(parse_checklist(&serde_json::json!(["", "x"]), &[]).is_err());
        assert!(parse_checklist(&serde_json::json!("x"), &[]).is_err());
    }

    #[test]
    fn checklist_edits() {
        let mut c = items(&["A", "B", "C"]);
        apply_checklist_edit(
            &mut c,
            &serde_json::json!({
                "remove": ["c2"],
                "edit": [{ "id": "c3", "text": "C, reworded" }],
                "add": ["D", { "text": "A2", "after": "c1" }],
                "move": [{ "id": "D", "to": 1 }]
            }),
        )
        .unwrap();
        let texts: Vec<_> = c.iter().map(|x| x.text.as_str()).collect();
        assert_eq!(texts, ["D", "A", "A2", "C, reworded"]);
        let ids: Vec<_> = c.iter().map(|x| x.id.as_str()).collect();
        assert_eq!(ids, ["c4", "c1", "c5", "c3"]);
        assert!(apply_checklist_edit(&mut c, &serde_json::json!({ "remove": ["c99"] })).is_err());
        apply_checklist_edit(&mut c, &serde_json::json!({ "items": ["Only"] })).unwrap();
        assert_eq!(c.len(), 1);
        assert_eq!(c[0].id, "c6");
    }

    #[test]
    fn ticking_and_reset() {
        let mut c = items(&["Check analytics", "Draft posts", "Schedule"]);
        let n = apply_checks(
            &mut c,
            &serde_json::json!({ "items": [
                { "item": "c1", "note": "up 4%" },
                { "item": 2 },
                { "item": "schedule", "done": false }
            ] }),
            99,
        )
        .unwrap();
        assert_eq!(n, 3);
        assert!(c[0].done && c[1].done && !c[2].done);
        assert_eq!((c[0].note.as_str(), c[0].done_ms), ("up 4%", 99));
        assert!(apply_checks(&mut c, &serde_json::json!({ "items": [{ "item": "nope" }] }), 1).is_err());
        reset_checks(&mut c);
        assert!(c.iter().all(|x| !x.done && x.note.is_empty() && x.done_ms == 0));
    }

    #[test]
    fn run_prompt_carries_the_checklist() {
        let r = Routine {
            id: "r_1".into(),
            name: "Content [plan]".into(),
            task: "Plan today's posts.".into(),
            schedule: Schedule::Daily { time: "10:00".into(), days: vec![] },
            enabled: true,
            company: String::new(),
            mission: String::new(),
            created_ms: 0,
            last_run_ms: 0,
            next_run_ms: 0,
            runs: 0,
            last_result: String::new(),
            builtin: false,
            running_since_ms: 0,
            last_skip_ms: 0,
            last_skip_reason: String::new(),
            checklist: items(&["Check analytics", "Draft posts"]),
        };
        let p = run_prompt(&r);
        assert!(p.starts_with("[Routine: Content [plan ] Plan today's posts.\n\nChecklist for this run."), "{p}");
        assert!(p.contains("ea_routine_check id=r_1"));
        assert!(p.contains("1. [c1] Check analytics\n2. [c2] Draft posts"));
        let bare = Routine { checklist: vec![], ..r };
        assert_eq!(run_prompt(&bare), "[Routine: Content [plan ] Plan today's posts.");
    }

    #[test]
    fn old_routines_load_without_a_checklist() {
        let r: Routine = serde_json::from_str(
            r#"{"id":"r_1","name":"n","task":"t","schedule":{"kind":"interval","minutes":60}}"#,
        )
        .unwrap();
        assert!(r.checklist.is_empty());
        assert!(r.enabled);
    }

    #[test]
    fn stale_runs_are_reported_as_missed() {
        let s = missed_reason(MON_0600_UTC + 4 * 3_600_000, 0);
        assert_eq!(s, "Missed the 2026-11-30 10:00 run: Even was not running then.");
    }
}
