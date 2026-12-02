//! Missions: long goals the assistant runs end to end with a team of agents.
//!
//! Flow: the EA drafts a plan and team (status `planning`) and shows the user.
//! On a yes it sets the mission `active`, which creates its heartbeat routine
//! ("advance mission X" every N minutes). Each heartbeat runs the next
//! unblocked step, delegates to team members, logs results, and reports only
//! progress worth reporting or a decision the user must make. `paused`,
//! `blocked` and `done` stop the heartbeat.

use super::{now_ms, read_json, short_id, store_lock, write_json};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

const FILE: &str = "missions.json";
const STATUSES: &[&str] = &["planning", "active", "blocked", "paused", "done"];
const STEP_STATUSES: &[&str] = &["todo", "doing", "blocked", "done", "skipped"];
const LOG_CAP: usize = 300;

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
}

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
    };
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
         ea_mission_log). Put deliverables in the company folder. Anything that speaks or pays for the user \
         needs their yes. Only ea_notify the user for a decision they must make or a milestone worth hearing. \
         When every step is done, set the mission to done and tell the user.",
        id = m.id,
        title = m.title
    )
}

/// Keep the heartbeat routine in step with the mission's status.
fn sync_heartbeat(m: &mut Mission) -> Result<(), String> {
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
    let routine = get(id).map(|m| m.routine_id).unwrap_or_default();
    if !routine.is_empty() {
        let _ = super::routines::remove(&routine);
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
