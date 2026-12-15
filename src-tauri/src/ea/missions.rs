//! Missions: long goals the assistant runs end to end with a team of agents.
//!
//! Flow: the EA drafts a plan and team (status `planning`) and shows the user.
//! On a yes it sets the mission `active`, which creates its heartbeat routine
//! ("advance mission X" every N minutes). Each heartbeat runs the next
//! unblocked step, delegates to team members, logs results, and reports only
//! progress worth reporting or a decision the user must make. `paused`,
//! `blocked` and `done` stop the heartbeat.
//!
//! A mission has exactly one heartbeat. Updates run one at a time
//! (`MISSION_LOCK`), and any extra heartbeat routine for a mission (left by
//! two updates racing before this lock existed) is removed, on update and
//! once at launch (`dedupe_heartbeats`).

use super::{now_ms, read_json, short_id, store_lock, write_json};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

const FILE: &str = "missions.json";
const STATUSES: &[&str] = &["planning", "active", "blocked", "paused", "done"];
const STEP_STATUSES: &[&str] = &["todo", "doing", "blocked", "done", "skipped"];
const LOG_CAP: usize = 300;

/// Serializes mission read-modify-write (`update` creates routines while it
/// holds a mission, so it cannot use the shared store lock).
fn mission_lock() -> std::sync::MutexGuard<'static, ()> {
    static L: std::sync::Mutex<()> = std::sync::Mutex::new(());
    L.lock().unwrap_or_else(|e| e.into_inner())
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Step {
    pub id: String,
    pub title: String,
    /// Team role (or "you" for the user, "assistant" for the EA itself).
    pub owner: String,
    pub status: String,
    pub notes: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Member {
    pub role: String,
    /// What does the work: an installed agent's name, "claude", "codex", ...
    pub agent: String,
    pub install_id: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct LogLine {
    pub ts: i64,
    pub text: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Mission {
    pub id: String,
    pub title: String,
    pub goal: String,
    pub company: String,
    pub status: String,
    pub plan: Vec<Step>,
    pub team: Vec<Member>,
    pub log: Vec<LogLine>,
    /// Minutes between heartbeats while active.
    pub cadence_minutes: u32,
    pub routine_id: String,
    pub created_ms: i64,
    pub updated_ms: i64,
    /// Measurable targets: the numbers this mission should move.
    pub targets: Vec<Target>,
}

/// A number the mission should move: "signups: 500 users by 2027-01-31".
#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Target {
    pub id: String,
    pub metric: String,
    pub target: f64,
    pub unit: String,
    /// Local date "YYYY-MM-DD", or empty for none.
    pub deadline: String,
    /// Where the number started. Unset = 0, or the first reading when the
    /// goal is to bring the number down.
    pub start: Option<f64>,
    pub current: Option<f64>,
    pub updated_ms: i64,
    pub history: Vec<Measurement>,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Measurement {
    pub ts: i64,
    pub value: f64,
    pub note: String,
}

const TARGETS_MAX: usize = 20;
const HISTORY_CAP: usize = 500;

#[derive(Default, Serialize, Deserialize)]
struct Store {
    #[serde(default)]
    missions: Vec<Mission>,
}

pub fn list() -> Vec<Mission> {
    read_json::<Store>(FILE).missions
}

pub fn get(id: &str) -> Option<Mission> {
    list().into_iter().find(|m| m.id == id)
}

fn parse_plan(v: &Value) -> Result<Option<Vec<Step>>, String> {
    let Some(a) = v.get("plan").and_then(|x| x.as_array()) else { return Ok(None) };
    let mut out = Vec::new();
    for (i, s) in a.iter().enumerate() {
        let mut st: Step = match s {
            Value::String(t) => Step { title: t.clone(), ..Default::default() },
            other => serde_json::from_value(other.clone()).map_err(|e| format!("bad plan step: {e}"))?,
        };
        if st.title.trim().is_empty() {
            return Err("every plan step needs a title".into());
        }
        if st.id.is_empty() {
            st.id = format!("s{}", i + 1);
        }
        if st.status.is_empty() {
            st.status = "todo".into();
        }
        if !STEP_STATUSES.contains(&st.status.as_str()) {
            return Err(format!("step status is one of {}", STEP_STATUSES.join(", ")));
        }
        out.push(st);
    }
    Ok(Some(out))
}

fn parse_team(v: &Value) -> Result<Option<Vec<Member>>, String> {
    let Some(a) = v.get("team").and_then(|x| x.as_array()) else { return Ok(None) };
    a.iter()
        .map(|m| serde_json::from_value(m.clone()).map_err(|e| format!("bad team member: {e}")))
        .collect::<Result<Vec<Member>, String>>()
        .map(Some)
}

pub fn create(v: &Value) -> Result<Mission, String> {
    let title = v.get("title").and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
    let goal = v.get("goal").and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
    if title.is_empty() || goal.is_empty() {
        return Err("a mission needs a title and a goal".into());
    }
    let now = now_ms();
    let m = Mission {
        id: short_id("m_"),
        title,
        goal,
        company: v.get("company").and_then(|x| x.as_str()).unwrap_or("").to_string(),
        status: "planning".into(),
        plan: parse_plan(v)?.unwrap_or_default(),
        team: parse_team(v)?.unwrap_or_default(),
        log: vec![LogLine { ts: now, text: "Mission drafted.".into() }],
        cadence_minutes: v
            .get("cadenceMinutes")
            .and_then(|x| x.as_u64())
            .map(|n| n.clamp(15, 24 * 60) as u32)
            .unwrap_or(120),
        routine_id: String::new(),
        created_ms: now,
        updated_ms: now,
        targets: Vec::new(),
    };
    let mut m = m;
    if let Some(a) = v.get("targets") {
        apply_targets(&mut m, a, now)?;
    }
    let _g = store_lock();
    let mut s: Store = read_json(FILE);
    s.missions.push(m.clone());
    write_json(FILE, &s)?;
    Ok(m)
}

fn heartbeat_task(m: &Mission) -> String {
    format!(
        "Advance mission {id} \"{title}\". Read it with ea_mission_get, pick the next unblocked step, do it or \
         delegate it to the right team member (even_agent_invoke for a one-shot result, even_launch_agent for \
         work that needs a worktree), then update the plan and log what happened (ea_mission_update, \
         ea_mission_log). If the mission has targets, measure them and record each reading (ea_mission_measure). Put deliverables in the company folder. Anything that speaks or pays for the user \
         needs their yes. Only ea_notify the user for a decision they must make or a milestone worth hearing. \
         When every step is done, set the mission to done and tell the user.",
        id = m.id,
        title = m.title
    )
}

/// The heartbeat routines to delete for a mission: every one but the one it
/// keeps (its `routine_id` if that still exists, else the oldest). Returns
/// (keep, extras).
fn heartbeat_extras(m: &Mission, all: &[super::routines::Routine]) -> (Option<String>, Vec<String>) {
    let mut mine: Vec<&super::routines::Routine> = all.iter().filter(|r| r.mission == m.id).collect();
    if mine.is_empty() {
        return (None, Vec::new());
    }
    mine.sort_by_key(|r| (r.id != m.routine_id, r.created_ms));
    let keep = mine[0].id.clone();
    (Some(keep), mine[1..].iter().map(|r| r.id.clone()).collect())
}

/// Keep the heartbeat routine in step with the mission's status.
fn sync_heartbeat(m: &mut Mission) -> Result<(), String> {
    let (keep, extras) = heartbeat_extras(m, &super::routines::list());
    for id in &extras {
        let _ = super::routines::remove(id);
    }
    if let Some(k) = keep {
        m.routine_id = k;
    }
    let active = m.status == "active";
    if active && m.routine_id.is_empty() {
        let r = super::routines::add(&json!({
            "name": format!("Mission: {}", m.title),
            "task": heartbeat_task(m),
            "schedule": { "kind": "interval", "minutes": m.cadence_minutes.max(15) },
            "company": m.company,
            "mission": m.id,
        }))?;
        m.routine_id = r.id;
    } else if !m.routine_id.is_empty() {
        let exists = super::routines::list().iter().any(|r| r.id == m.routine_id);
        if exists {
            super::routines::update(&m.routine_id, &json!({ "enabled": active }))?;
        } else if active {
            m.routine_id.clear();
            return sync_heartbeat(m);
        }
    }
    Ok(())
}

pub fn update(id: &str, v: &Value) -> Result<Mission, String> {
    let _m = mission_lock();
    let mut m = {
        let s: Store = read_json(FILE);
        s.missions.into_iter().find(|m| m.id == id).ok_or("no such mission")?
    };
    let before = m.status.clone();
    if let Some(x) = v.get("title").and_then(|x| x.as_str()) {
        m.title = x.trim().to_string();
    }
    if let Some(x) = v.get("goal").and_then(|x| x.as_str()) {
        m.goal = x.trim().to_string();
    }
    if let Some(x) = v.get("company").and_then(|x| x.as_str()) {
        m.company = x.to_string();
    }
    if let Some(x) = v.get("status").and_then(|x| x.as_str()) {
        if !STATUSES.contains(&x) {
            return Err(format!("status is one of {}", STATUSES.join(", ")));
        }
        m.status = x.to_string();
    }
    if let Some(n) = v.get("cadenceMinutes").and_then(|x| x.as_u64()) {
        m.cadence_minutes = n.clamp(15, 24 * 60) as u32;
    }
    if let Some(p) = parse_plan(v)? {
        m.plan = p;
    }
    if let Some(t) = parse_team(v)? {
        m.team = t;
    }
    let now = now_ms();
    if let Some(a) = v.get("removeTargets").and_then(|x| x.as_array()) {
        for k in a {
            let k = k.as_str().unwrap_or("");
            let i = find_target(&m.targets, k).ok_or(format!("no target '{k}'"))?;
            let t = m.targets.remove(i);
            m.log.push(LogLine { ts: now, text: format!("Target removed: {}", t.metric) });
        }
    }
    if let Some(a) = v.get("targets") {
        apply_targets(&mut m, a, now)?;
    }
    if let Some(a) = v.get("measurements").and_then(|x| x.as_array()) {
        for x in a {
            apply_measure(&mut m, x, now)?;
        }
    }
    // Step updates: [{id, status?, notes?, owner?}]
    if let Some(a) = v.get("steps").and_then(|x| x.as_array()) {
        for u in a {
            let sid = u.get("id").and_then(|x| x.as_str()).ok_or("each step update needs an id")?;
            let st = m.plan.iter_mut().find(|s| s.id == sid).ok_or(format!("no step '{sid}'"))?;
            if let Some(x) = u.get("status").and_then(|x| x.as_str()) {
                if !STEP_STATUSES.contains(&x) {
                    return Err(format!("step status is one of {}", STEP_STATUSES.join(", ")));
                }
                st.status = x.to_string();
            }
            if let Some(x) = u.get("notes").and_then(|x| x.as_str()) {
                st.notes = x.to_string();
            }
            if let Some(x) = u.get("owner").and_then(|x| x.as_str()) {
                st.owner = x.to_string();
            }
        }
    }
    if before != m.status {
        m.log.push(LogLine { ts: now_ms(), text: format!("Status: {before} -> {}", m.status) });
    }
    sync_heartbeat(&mut m)?;
    m.updated_ms = now_ms();
    let _g = store_lock();
    let mut s: Store = read_json(FILE);
    if let Some(slot) = s.missions.iter_mut().find(|x| x.id == id) {
        *slot = m.clone();
    }
    write_json(FILE, &s)?;
    Ok(m)
}

/// Delete a mission and its heartbeat routine.
pub fn remove(id: &str) -> Result<(), String> {
    let _m = mission_lock();
    for r in super::routines::list().into_iter().filter(|r| r.mission == id) {
        let _ = super::routines::remove(&r.id);
    }
    let _g = store_lock();
    let mut s: Store = read_json(FILE);
    let n = s.missions.len();
    s.missions.retain(|m| m.id != id);
    if s.missions.len() == n {
        return Err("no such mission".into());
    }
    write_json(FILE, &s)
}

/// Launch-time migration: give every mission exactly one heartbeat routine
/// (duplicates came from concurrent updates and ran the mission twice).
/// Returns how many routines were removed.
pub fn dedupe_heartbeats() -> usize {
    let _m = mission_lock();
    let routines = super::routines::list();
    let mut removed = 0;
    let mut fixed = Vec::new();
    for m in list() {
        let (keep, extras) = heartbeat_extras(&m, &routines);
        for id in &extras {
            if super::routines::remove(id).is_ok() {
                removed += 1;
            }
        }
        if let Some(k) = keep.filter(|k| *k != m.routine_id) {
            fixed.push((m.id.clone(), k));
        }
    }
    if !fixed.is_empty() {
        let _g = store_lock();
        let mut s: Store = read_json(FILE);
        for (mid, rid) in fixed {
            if let Some(m) = s.missions.iter_mut().find(|m| m.id == mid) {
                m.routine_id = rid;
            }
        }
        let _ = write_json(FILE, &s);
    }
    if removed > 0 {
        eprintln!("even: removed {removed} duplicate mission heartbeat routine(s)");
    }
    removed
}

pub fn log(id: &str, text: &str) -> Result<Mission, String> {
    let _g = store_lock();
    let mut s: Store = read_json(FILE);
    let m = s.missions.iter_mut().find(|m| m.id == id).ok_or("no such mission")?;
    m.log.push(LogLine { ts: now_ms(), text: text.trim().chars().take(2000).collect() });
    if m.log.len() > LOG_CAP {
        let drop = m.log.len() - LOG_CAP;
        m.log.drain(0..drop);
    }
    m.updated_ms = now_ms();
    let out = m.clone();
    write_json(FILE, &s)?;
    Ok(out)
}

// ---------------------------------------------------------------------------
// targets
// ---------------------------------------------------------------------------

fn find_target(ts: &[Target], key: &str) -> Option<usize> {
    let k = key.trim();
    ts.iter()
        .position(|t| t.id == k)
        .or_else(|| ts.iter().position(|t| t.metric.eq_ignore_ascii_case(k)))
}

fn num(v: Option<&Value>) -> Result<Option<f64>, String> {
    match v {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => n.as_f64().filter(|x| x.is_finite()).map(Some).ok_or("not a number".into()),
        Some(Value::String(s)) => s
            .trim()
            .replace(',', "")
            .parse::<f64>()
            .ok()
            .filter(|x| x.is_finite())
            .map(Some)
            .ok_or(format!("'{s}' is not a number")),
        Some(other) => Err(format!("{other} is not a number")),
    }
}

fn valid_deadline(d: &str) -> Result<String, String> {
    let d = d.trim();
    if d.is_empty() {
        return Ok(String::new());
    }
    let d = d.get(..10).unwrap_or(d);
    super::runs::local_day_start(d, 0).ok_or("deadline is a date, YYYY-MM-DD")?;
    Ok(d.to_string())
}

/// Add or change targets from `[{id?, metric, target, unit, deadline, start, current}]`.
/// An entry naming an existing target (by id or metric) changes only the
/// fields it gives; a `current` value is recorded as a measurement.
pub(crate) fn apply_targets(m: &mut Mission, a: &Value, now: i64) -> Result<(), String> {
    let a = a.as_array().ok_or("targets is a list")?;
    for x in a {
        let o = x.as_object().ok_or("each target is {metric, target, unit, deadline}")?;
        let s = |k: &str| o.get(k).and_then(|v| v.as_str()).map(|v| v.trim().to_string());
        let key = s("id").filter(|k| !k.is_empty()).or_else(|| s("metric")).unwrap_or_default();
        let idx = find_target(&m.targets, &key);
        let mut t = match idx {
            Some(i) => m.targets[i].clone(),
            None => {
                let metric = s("metric").unwrap_or_default();
                if metric.is_empty() {
                    return Err("a target needs a metric (what is measured)".into());
                }
                let n = m
                    .targets
                    .iter()
                    .filter_map(|t| t.id.strip_prefix('t').and_then(|x| x.parse::<u32>().ok()))
                    .max()
                    .unwrap_or(0);
                Target { id: format!("t{}", n + 1), metric, ..Default::default() }
            }
        };
        if let Some(x) = s("metric").filter(|x| !x.is_empty()) {
            t.metric = x.chars().take(80).collect();
        }
        match num(o.get("target"))? {
            Some(v) => t.target = v,
            None if idx.is_none() => return Err(format!("target '{}' needs a target value", t.metric)),
            None => {}
        }
        if let Some(x) = s("unit") {
            t.unit = x.chars().take(30).collect();
        }
        if let Some(x) = s("deadline") {
            t.deadline = valid_deadline(&x)?;
        }
        if o.contains_key("start") {
            t.start = num(o.get("start"))?;
        }
        let current = num(o.get("current"))?;
        let fresh = idx.is_none();
        match idx {
            Some(i) => m.targets[i] = t.clone(),
            None => {
                if m.targets.len() >= TARGETS_MAX {
                    return Err(format!("a mission holds at most {TARGETS_MAX} targets"));
                }
                m.log.push(LogLine { ts: now, text: format!("Target set: {}", target_line(&t, now, 0)) });
                m.targets.push(t.clone());
            }
        }
        if let Some(v) = current {
            let note = if fresh { "starting value" } else { "" };
            apply_measure(m, &json!({ "target": t.id, "value": v, "note": note }), now)?;
        }
    }
    Ok(())
}

/// Record one reading: `{target (id or metric), value, note?}`.
pub(crate) fn apply_measure(m: &mut Mission, x: &Value, now: i64) -> Result<Target, String> {
    let key = x
        .get("target")
        .or_else(|| x.get("metric"))
        .and_then(|v| v.as_str())
        .ok_or("which target? give its id or metric")?;
    let i = find_target(&m.targets, key).ok_or(format!("no target '{key}' on this mission"))?;
    let value = num(x.get("value"))?.ok_or("missing 'value'")?;
    let note: String = x.get("note").and_then(|v| v.as_str()).unwrap_or("").trim().chars().take(300).collect();
    let t = &mut m.targets[i];
    t.history.push(Measurement { ts: now, value, note: note.clone() });
    if t.history.len() > HISTORY_CAP {
        let drop = t.history.len() - HISTORY_CAP;
        t.history.drain(0..drop);
    }
    t.current = Some(value);
    t.updated_ms = now;
    let t = t.clone();
    let mut line = format!("{}: {} (target {})", t.metric, with_unit(value, &t.unit), with_unit(t.target, &t.unit));
    if !note.is_empty() {
        line.push_str(&format!(". {note}"));
    }
    m.log.push(LogLine { ts: now, text: line });
    if m.log.len() > LOG_CAP {
        let drop = m.log.len() - LOG_CAP;
        m.log.drain(0..drop);
    }
    Ok(t)
}

/// Record a reading on a mission's target and save it.
pub fn measure(id: &str, x: &Value) -> Result<(Mission, Target), String> {
    let _g = store_lock();
    let mut s: Store = read_json(FILE);
    let m = s.missions.iter_mut().find(|m| m.id == id).ok_or("no such mission")?;
    let now = now_ms();
    let t = apply_measure(m, x, now)?;
    m.updated_ms = now;
    let out = m.clone();
    write_json(FILE, &s)?;
    Ok((out, t))
}

pub(crate) fn fmt_num(v: f64) -> String {
    if v.fract() == 0.0 && v.abs() < 1e15 {
        format!("{}", v as i64)
    } else {
        let s = format!("{v:.2}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

fn with_unit(v: f64, unit: &str) -> String {
    match unit {
        "" => fmt_num(v),
        "%" => format!("{}%", fmt_num(v)),
        "$" | "€" | "£" => format!("{unit}{}", fmt_num(v)),
        u => format!("{} {u}", fmt_num(v)),
    }
}

/// A word unit is said once ("120 of 500 users"); symbols stay on both.
fn current_text(v: f64, unit: &str) -> String {
    match unit {
        "" | "%" | "$" | "€" | "£" => with_unit(v, unit),
        _ => fmt_num(v),
    }
}

/// Where the number started: the given start, else 0 for a number to raise,
/// else the first reading (for a number to bring down).
pub fn baseline(t: &Target) -> f64 {
    if let Some(s) = t.start {
        return s;
    }
    match t.history.first() {
        Some(f) if f.value > t.target => f.value,
        _ => 0.0,
    }
}

/// Progress toward the target, 0.0 to 1.0. None before any reading.
pub fn progress(t: &Target) -> Option<f64> {
    let cur = t.current?;
    let base = baseline(t);
    if (t.target - base).abs() < f64::EPSILON {
        let reached = if t.target >= base { cur >= t.target } else { cur <= t.target };
        return Some(if reached { 1.0 } else { 0.0 });
    }
    Some(((cur - base) / (t.target - base)).clamp(0.0, 1.0))
}

/// "Signups: 120 of 500 users (24%), due 2027-01-31 (53 days left)".
pub(crate) fn target_line(t: &Target, now: i64, off_secs: i64) -> String {
    let mut s = match t.current {
        Some(c) => format!("{}: {} of {}", t.metric, current_text(c, &t.unit), with_unit(t.target, &t.unit)),
        None => format!("{}: target {}, not measured yet", t.metric, with_unit(t.target, &t.unit)),
    };
    if let Some(p) = progress(t) {
        s.push_str(&format!(" ({}%)", (p * 100.0).round() as i64));
    }
    if !t.deadline.is_empty() {
        s.push_str(&format!(", due {}", t.deadline));
        if let Some(d0) = super::runs::local_day_start(&t.deadline, off_secs) {
            let today = (now + off_secs * 1000).div_euclid(86_400_000) * 86_400_000 - off_secs * 1000;
            let days = (d0 - today).div_euclid(86_400_000);
            s.push_str(&match days {
                d if d < 0 => format!(" ({} days overdue)", -d),
                0 => " (today)".to_string(),
                1 => " (1 day left)".to_string(),
                d => format!(" ({d} days left)"),
            });
        }
    }
    if t.updated_ms > 0 {
        s.push_str(&format!(", last measured {}", crate::memory::fmt_day(t.updated_ms + off_secs * 1000)));
    }
    s
}

/// The targets block of a mission heartbeat's prompt. Empty when the mission
/// has no targets.
pub fn targets_block(mission_id: &str) -> String {
    let Some(m) = get(mission_id) else { return String::new() };
    targets_block_for(&m, now_ms(), super::local_offset_secs())
}

pub(crate) fn targets_block_for(m: &Mission, now: i64, off_secs: i64) -> String {
    if m.targets.is_empty() {
        return String::new();
    }
    let mut s = format!(
        "Targets for {}. Focus this run on moving these numbers. Measure them when you can and record \
         each new reading with ea_mission_measure (id={}).\n",
        m.title, m.id
    );
    for t in &m.targets {
        s.push_str(&format!("- [{}] {}\n", t.id, target_line(t, now, off_secs)));
    }
    s
}

/// One line per mission for the assistant's per-turn context.
pub fn targets_summary(m: &Mission) -> String {
    m.targets
        .iter()
        .map(|t| match t.current {
            Some(c) => format!("{} {}/{}", t.metric, fmt_num(c), with_unit(t.target, &t.unit)),
            None => format!("{} ?/{}", t.metric, with_unit(t.target, &t.unit)),
        })
        .collect::<Vec<_>>()
        .join(", ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ea::routines::Routine;

    fn mission() -> Mission {
        Mission { id: "m_1".into(), title: "Launch".into(), goal: "Ship".into(), ..Default::default() }
    }

    #[test]
    fn old_missions_load_without_targets() {
        let m: Mission = serde_json::from_str(r#"{"id":"m_1","title":"T","goal":"G","status":"active"}"#).unwrap();
        assert!(m.targets.is_empty());
    }

    #[test]
    fn set_measure_and_progress() {
        let mut m = mission();
        apply_targets(
            &mut m,
            &json!([{ "metric": "Signups", "target": 500, "unit": "users", "deadline": "2027-01-31" }]),
            1_000,
        )
        .unwrap();
        assert_eq!(m.targets[0].id, "t1");
        assert_eq!(progress(&m.targets[0]), None);
        let t = apply_measure(&mut m, &json!({ "target": "signups", "value": 125, "note": "from the dashboard" }), 2_000).unwrap();
        assert_eq!(t.current, Some(125.0));
        assert_eq!(progress(&t), Some(0.25));
        assert!(m.log.last().unwrap().text.contains("Signups: 125 users (target 500 users)"));
        // Update by metric changes only what is given; current is a reading.
        apply_targets(&mut m, &json!([{ "metric": "signups", "current": "250" }]), 3_000).unwrap();
        assert_eq!(m.targets.len(), 1);
        assert_eq!(m.targets[0].target, 500.0);
        assert_eq!(m.targets[0].history.len(), 2);
        assert_eq!(progress(&m.targets[0]), Some(0.5));
    }

    #[test]
    fn lowering_goals_use_the_first_reading() {
        let mut m = mission();
        apply_targets(&mut m, &json!([{ "metric": "Churn", "target": 2, "unit": "%", "current": 5 }]), 1).unwrap();
        assert_eq!(baseline(&m.targets[0]), 5.0);
        assert_eq!(progress(&m.targets[0]), Some(0.0));
        apply_measure(&mut m, &json!({ "target": "t1", "value": 3.5 }), 2).unwrap();
        assert_eq!(progress(&m.targets[0]), Some(0.5));
        apply_measure(&mut m, &json!({ "target": "t1", "value": 1 }), 3).unwrap();
        assert_eq!(progress(&m.targets[0]), Some(1.0));
    }

    #[test]
    fn bad_targets_are_refused() {
        let mut m = mission();
        assert!(apply_targets(&mut m, &json!([{ "target": 5 }]), 1).is_err(), "needs a metric");
        assert!(apply_targets(&mut m, &json!([{ "metric": "x" }]), 1).is_err(), "needs a value");
        assert!(apply_targets(&mut m, &json!([{ "metric": "x", "target": 1, "deadline": "soon" }]), 1).is_err());
        assert!(apply_targets(&mut m, &json!([{ "metric": "x", "target": "lots" }]), 1).is_err());
        assert!(apply_measure(&mut m, &json!({ "target": "nope", "value": 1 }), 1).is_err());
        assert!(m.targets.is_empty());
    }

    #[test]
    fn heartbeat_block_names_targets_and_days_left() {
        let mut m = mission();
        // 2026-12-09 12:00 UTC.
        let now = super::super::runs::local_day_start("2026-12-09", 0).unwrap() + 12 * 3_600_000;
        apply_targets(
            &mut m,
            &json!([
                { "metric": "Signups", "target": 500, "unit": "users", "deadline": "2026-12-19", "current": 100 },
                { "metric": "Revenue", "target": 2000.5, "unit": "$" }
            ]),
            now,
        )
        .unwrap();
        let b = targets_block_for(&m, now, 0);
        assert!(b.contains("ea_mission_measure (id=m_1)"), "{b}");
        assert!(b.contains("[t1] Signups: 100 of 500 users (20%), due 2026-12-19 (10 days left), last measured 2026-12-09"), "{b}");
        assert!(b.contains("[t2] Revenue: target $2000.5, not measured yet"), "{b}");
        assert_eq!(targets_summary(&m), "Signups 100/500 users, Revenue ?/$2000.5");
        assert!(targets_block_for(&mission(), now, 0).is_empty());
    }

    #[test]
    fn number_formatting() {
        assert_eq!(fmt_num(3.0), "3");
        assert_eq!(fmt_num(2.5), "2.5");
        assert_eq!(fmt_num(1.239), "1.24");
        assert_eq!(with_unit(40.0, "%"), "40%");
    }

    fn hb(id: &str, mission: &str, created: i64) -> Routine {
        serde_json::from_value(json!({
            "id": id, "name": "Mission: x", "task": "t",
            "schedule": { "kind": "interval", "minutes": 120 },
            "mission": mission, "createdMs": created,
        }))
        .unwrap()
    }

    fn mission_ref(id: &str, routine_id: &str) -> Mission {
        Mission { id: id.into(), routine_id: routine_id.into(), status: "active".into(), ..Default::default() }
    }

    #[test]
    fn the_referenced_heartbeat_is_kept_and_extras_go() {
        let all = vec![hb("r_old", "m_1", 1), hb("r_ref", "m_1", 2), hb("r_new", "m_1", 3), hb("r_other", "m_2", 1)];
        let (keep, extras) = heartbeat_extras(&mission_ref("m_1", "r_ref"), &all);
        assert_eq!(keep.as_deref(), Some("r_ref"));
        assert_eq!(extras, vec!["r_old".to_string(), "r_new".to_string()]);
    }

    #[test]
    fn with_a_dangling_reference_the_oldest_heartbeat_is_kept() {
        let all = vec![hb("r_b", "m_1", 5), hb("r_a", "m_1", 2)];
        let (keep, extras) = heartbeat_extras(&mission_ref("m_1", "r_gone"), &all);
        assert_eq!(keep.as_deref(), Some("r_a"));
        assert_eq!(extras, vec!["r_b".to_string()]);
    }

    #[test]
    fn a_mission_without_heartbeats_has_nothing_to_dedupe() {
        let (keep, extras) = heartbeat_extras(&mission_ref("m_9", ""), &[hb("r_x", "m_1", 1)]);
        assert!(keep.is_none() && extras.is_empty());
    }
}
