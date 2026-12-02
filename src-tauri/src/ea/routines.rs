//! Routines: the assistant's heartbeat.
//!
//! A routine is a task the EA runs on a schedule: a morning brief, a watcher
//! ("tell me when this page changes", an interval routine whose task says what
//! to check), a mission check-in. The scheduler thread emits `ea-routine`; the
//! frontend sends the task into the EA thread as a `[Routine: ...]` turn on the
//! `routine` channel, queued behind any running turn.

use super::{local_offset_secs, now_ms, read_json, short_id, store_lock, write_json};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter};

const FILE: &str = "routines.json";
const TICK_SECS: u64 = 20;
const MIN_INTERVAL_MIN: u32 = 5;
const DAY_MS: i64 = 86_400_000;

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
        save(&s)?;
    }
    Ok(())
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

fn emit_fire(app: &AppHandle, r: &Routine) {
    let _ = app.emit(
        "ea-routine",
        json!({
            "id": r.id,
            "name": r.name,
            "task": r.task,
            "company": r.company,
            "mission": r.mission,
        }),
    );
}

pub fn fire_now(app: &AppHandle, id: &str) -> Result<Routine, String> {
    let r = {
        let _g = store_lock();
        let mut s = load();
        let r = s.routines.iter_mut().find(|r| r.id == id).ok_or("no such routine")?;
        let now = now_ms();
        r.last_run_ms = now;
        r.runs += 1;
        r.next_run_ms = if r.enabled {
            next_after(&r.schedule, now, now, local_offset_secs()).unwrap_or(0)
        } else {
            r.next_run_ms
        };
        let out = r.clone();
        save(&s)?;
        out
    };
    emit_fire(app, &r);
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

/// One scheduler tick: fire what is due, reschedule, skip what is stale.
pub(crate) fn tick(now: i64, off_secs: i64) -> Result<Vec<Routine>, String> {
    let _g = store_lock();
    let mut s = load();
    let mut fired = Vec::new();
    let mut changed = false;
    for r in s.routines.iter_mut() {
        if !r.enabled {
            continue;
        }
        if r.next_run_ms == 0 {
            if let Some(n) = next_after(&r.schedule, now, r.last_run_ms, off_secs) {
                r.next_run_ms = n;
                changed = true;
            }
            continue;
        }
        if r.next_run_ms > now {
            continue;
        }
        let late = now - r.next_run_ms;
        if late <= grace_ms(&r.schedule) {
            r.last_run_ms = now;
            r.runs += 1;
            fired.push(r.clone());
        }
        r.next_run_ms = next_after(&r.schedule, now, now, off_secs).unwrap_or(0);
        if matches!(r.schedule, Schedule::Once { .. }) {
            r.enabled = false;
        }
        changed = true;
    }
    if changed {
        save(&s)?;
    }
    Ok(fired)
}

pub fn start_scheduler(app: AppHandle) {
    std::thread::Builder::new()
        .name("ea-routines".into())
        .spawn(move || loop {
            std::thread::sleep(std::time::Duration::from_secs(TICK_SECS));
            if !super::onboarded() {
                continue;
            }
            super::watches::tick(&app);
            match tick(now_ms(), local_offset_secs()) {
                Ok(fired) => {
                    for r in &fired {
                        emit_fire(&app, r);
                    }
                    if !fired.is_empty() {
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
}
