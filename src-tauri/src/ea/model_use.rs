//! Which models the user really uses, for the "Most used" part of the model
//! pickers (desktop and phone). One count per message the user sends; routines
//! and agents talking to each other do not count. A count fades over time (half
//! after 30 days), so a new favourite passes an old one.
//! Kept in `~/.even/ea/model-use.json`.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const HALF_LIFE_MS: f64 = 30.0 * 86_400_000.0;
const KEEP: usize = 60;
const SHOWN_MAX: usize = 20;

static FILE: Mutex<()> = Mutex::new(());

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Use {
    pub agent: String,
    /// Empty: the agent picks ("Auto").
    pub model: String,
    score: f64,
    at: i64,
}

impl Use {
    fn now(&self, now: i64) -> f64 {
        self.score * 0.5_f64.powf((now - self.at).max(0) as f64 / HALF_LIFE_MS)
    }
}

fn path() -> Result<PathBuf, String> {
    Ok(Path::new(&crate::home_var().map_err(|e| e.to_string())?).join(".even/ea/model-use.json"))
}

fn read(p: &Path) -> Vec<Use> {
    std::fs::read_to_string(p).ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default()
}

fn rank(list: &mut [Use], now: i64) {
    list.sort_by(|a, b| b.now(now).total_cmp(&a.now(now)));
}

fn add(list: &mut Vec<Use>, agent: &str, model: &str, now: i64) {
    match list.iter_mut().find(|u| u.agent == agent && u.model == model) {
        Some(u) => {
            u.score = u.now(now) + 1.0;
            u.at = now;
        }
        None => list.push(Use { agent: agent.into(), model: model.into(), score: 1.0, at: now }),
    }
    rank(list, now);
    list.truncate(KEEP);
}

/// The user sent a message to this agent on this model.
pub(crate) fn note(agent: &str, model: Option<&str>) {
    let Ok(p) = path() else { return };
    let _one = FILE.lock().unwrap_or_else(|e| e.into_inner());
    let mut list = read(&p);
    add(&mut list, agent, model.unwrap_or("").trim(), super::now_ms());
    if let Ok(s) = serde_json::to_string(&list) {
        if let Err(e) = crate::agent_threads::write_atomic(&p, &s) {
            eprintln!("even: model use not saved: {e}");
        }
    }
}

/// Most used first. The pickers leave out what is no longer installed.
pub(crate) fn top() -> Vec<Use> {
    let Ok(p) = path() else { return Vec::new() };
    let mut list = read(&p);
    rank(&mut list, super::now_ms());
    list.truncate(SHOWN_MAX);
    list
}

#[tauri::command]
pub async fn ea_model_use() -> Vec<Use> {
    top()
}

#[cfg(test)]
mod tests {
    use super::*;
    const DAY: i64 = 86_400_000;

    fn names(l: &[Use]) -> Vec<&str> {
        l.iter().map(|u| u.model.as_str()).collect()
    }

    #[test]
    fn most_used_comes_first() {
        let mut l = Vec::new();
        for m in ["a", "b", "b", "", "b", "a"] {
            add(&mut l, "claude", m, DAY);
        }
        add(&mut l, "codex", "a", DAY);
        assert_eq!(l.len(), 4);
        assert_eq!(names(&l)[..2], ["b", "a"]);
        assert_eq!(l[0].score, 3.0);
    }

    #[test]
    fn an_old_favourite_gives_way_to_a_new_one() {
        let mut l = Vec::new();
        for _ in 0..8 {
            add(&mut l, "claude", "old", 0);
        }
        for _ in 0..3 {
            add(&mut l, "claude", "new", 60 * DAY);
        }
        assert_eq!(names(&l), ["new", "old"]);
    }

    #[test]
    fn the_list_stays_small() {
        let mut l = Vec::new();
        for i in 0..200 {
            add(&mut l, "opencode", &format!("m{i}"), i);
        }
        assert_eq!(l.len(), KEEP);
    }
}
