//! The run record: a durable, searchable history of everything the assistant
//! ran on its own. One row per run of a routine, a mission heartbeat, a helper
//! agent (even_agent_invoke, an @-mention delegation, an agent launched into a
//! pane) or a background task of the assistant's own chat.
//!
//! Stored in `~/.even/ea/runs.db` (SQLite, plaintext like the other EA stores,
//! file mode 0600). Rows older than 90 days are pruned; nothing else is ever
//! deleted. Callers only need two functions:
//!
//! ```ignore
//! let id = runs::start_run(NewRun { kind: "routine".into(), name, trigger: "schedule".into(), .. })?;
//! runs::finish_run(&id, Finish { status: "ok".into(), summary, ..Default::default() })?;
//! ```
//!
//! `finish_run` may be called on a run in any state (a run swept to
//! `cancelled` after a restart can still be finished by whoever resumes it).

use super::{local_offset_secs, now_ms, short_id};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use tauri::{AppHandle, Emitter};

const FILE: &str = "runs.db";
/// How long runs are kept.
pub const RETENTION_MS: i64 = 90 * 86_400_000;
/// A hard ceiling on rows, whatever their age (a 5-minute watcher for 90 days
/// is ~26k runs on its own).
const MAX_ROWS: i64 = 50_000;
/// A routine or mission run with no result after this long never reported back.
const ROUTINE_STALE_MS: i64 = 6 * 3_600_000;
/// Helpers and background tasks can run for hours; give them a day.
const WORK_STALE_MS: i64 = 24 * 3_600_000;
const SUMMARY_CAP: usize = 600;
const ERROR_CAP: usize = 1_000;

pub const KINDS: &[&str] = &["routine", "mission", "helper", "task"];
pub const TRIGGERS: &[&str] = &["schedule", "manual", "user", "assistant"];
pub const STATUSES: &[&str] = &["running", "ok", "failed", "skipped", "cancelled"];

/// One checklist line as it stood when a routine run ended.
#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct CheckResult {
    pub text: String,
    pub done: bool,
    pub note: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct Run {
    pub id: String,
    /// routine | mission (a mission heartbeat) | helper (another agent doing
    /// work for the assistant) | task (a background task of the assistant's chat).
    pub kind: String,
    pub name: String,
    /// What ran: the routine id, the helper's install or pane run id, the
    /// background task id.
    pub ref_id: String,
    /// The mission this run advanced, if any.
    pub mission: String,
    /// schedule | manual (the user pressed Run now) | user (the user asked the
    /// assistant) | assistant (the assistant started it on its own).
    pub trigger: String,
    pub started_ms: i64,
    /// 0 while running.
    pub ended_ms: i64,
    /// running | ok | failed | skipped | cancelled
    pub status: String,
    /// The coding agent that did the work (claude, codex, ...); empty = default.
    pub engine: String,
    pub model: String,
    pub summary: String,
    pub error: String,
    /// The chat thread the run's messages live in ("ea" for the assistant).
    pub thread: String,
    /// The chat messages of the run (the routine turn, then its replies).
    pub message_ids: Vec<String>,
    /// For routines with a checklist: each item as it ended.
    pub checklist: Vec<CheckResult>,
    /// Anything else worth keeping (the pane a helper ran in, the task type).
    pub detail: String,
    /// How much of the time it stood still until a person answered an approval.
    pub waited_ms: i64,
}

impl Run {
    /// How long it worked: start to end, without the waiting.
    pub fn took_ms(&self) -> i64 {
        (self.ended_ms - self.started_ms - self.waited_ms).max(0)
    }
}

/// What a caller knows when a run starts.
#[derive(Clone, Debug, Default)]
pub struct NewRun {
    pub kind: String,
    pub name: String,
    pub ref_id: String,
    pub mission: String,
    pub trigger: String,
    pub engine: String,
    pub model: String,
    pub thread: String,
    pub detail: String,
}

/// How a run ended. Empty fields leave what is stored alone.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Finish {
    pub status: String,
    pub summary: String,
    pub error: String,
    pub message_ids: Vec<String>,
    pub checklist: Option<Vec<CheckResult>>,
    pub engine: String,
    pub model: String,
}

impl Finish {
    pub fn ok(summary: &str) -> Self {
        Finish { status: "ok".into(), summary: summary.to_string(), ..Default::default() }
    }
    pub fn failed(error: &str) -> Self {
        Finish { status: "failed".into(), error: error.to_string(), ..Default::default() }
    }
}

/// A search over the record. Every field is optional.
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Query {
    /// Words to find in the name, summary, error or ids (all must match).
    pub text: String,
    pub kind: String,
    pub status: String,
    pub ref_id: String,
    pub mission: String,
    pub since_ms: i64,
    pub until_ms: i64,
    /// "today", "yesterday" or a local date "YYYY-MM-DD": runs started that day.
    pub day: String,
    /// Default 50, at most 500.
    pub limit: u32,
}

// ---------------------------------------------------------------------------
// storage
// ---------------------------------------------------------------------------

fn path() -> PathBuf {
    super::dir().join(FILE)
}

pub(crate) fn open_at(p: &Path) -> Result<Connection, String> {
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    let conn = Connection::open(p).map_err(|e| e.to_string())?;
    conn.busy_timeout(std::time::Duration::from_millis(5000)).map_err(|e| e.to_string())?;
    let _ = conn.pragma_update(None, "journal_mode", "WAL");
    migrate(&conn)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o600));
    }
    Ok(conn)
}

fn open() -> Result<Connection, String> {
    open_at(&path())
}

/// Schema migrations, keyed on `user_version`. Additive only.
pub(crate) fn migrate(conn: &Connection) -> Result<(), String> {
    let v: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0)).map_err(|e| e.to_string())?;
    if v < 1 {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS runs (
                id TEXT PRIMARY KEY,
                kind TEXT NOT NULL,
                name TEXT NOT NULL DEFAULT '',
                ref_id TEXT NOT NULL DEFAULT '',
                mission TEXT NOT NULL DEFAULT '',
                cause TEXT NOT NULL DEFAULT '',
                started_ms INTEGER NOT NULL,
                ended_ms INTEGER NOT NULL DEFAULT 0,
                status TEXT NOT NULL,
                engine TEXT NOT NULL DEFAULT '',
                model TEXT NOT NULL DEFAULT '',
                summary TEXT NOT NULL DEFAULT '',
                error TEXT NOT NULL DEFAULT '',
                thread TEXT NOT NULL DEFAULT '',
                message_ids TEXT NOT NULL DEFAULT '[]',
                checklist TEXT NOT NULL DEFAULT '[]',
                detail TEXT NOT NULL DEFAULT ''
            );
            CREATE INDEX IF NOT EXISTS runs_started ON runs(started_ms DESC);
            CREATE INDEX IF NOT EXISTS runs_ref ON runs(kind, ref_id);
            CREATE INDEX IF NOT EXISTS runs_mission ON runs(mission);
            CREATE INDEX IF NOT EXISTS runs_status ON runs(status);
            PRAGMA user_version = 1;",
        )
        .map_err(|e| e.to_string())?;
    }
    if v < 2 {
        let has: i64 = conn
            .query_row("SELECT COUNT(*) FROM pragma_table_info('runs') WHERE name='waited_ms'", [], |r| r.get(0))
            .map_err(|e| e.to_string())?;
        if has == 0 {
            conn.execute_batch("ALTER TABLE runs ADD COLUMN waited_ms INTEGER NOT NULL DEFAULT 0;").map_err(|e| e.to_string())?;
        }
        conn.execute_batch("PRAGMA user_version = 2;").map_err(|e| e.to_string())?;
    }
    Ok(())
}

const COLS: &str = "id, kind, name, ref_id, mission, cause, started_ms, ended_ms, status, engine, model, \
                    summary, error, thread, message_ids, checklist, detail, waited_ms";

fn row_to_run(r: &rusqlite::Row) -> rusqlite::Result<Run> {
    let ids: String = r.get(14)?;
    let check: String = r.get(15)?;
    Ok(Run {
        id: r.get(0)?,
        kind: r.get(1)?,
        name: r.get(2)?,
        ref_id: r.get(3)?,
        mission: r.get(4)?,
        trigger: r.get(5)?,
        started_ms: r.get(6)?,
        ended_ms: r.get(7)?,
        status: r.get(8)?,
        engine: r.get(9)?,
        model: r.get(10)?,
        summary: r.get(11)?,
        error: r.get(12)?,
        thread: r.get(13)?,
        message_ids: serde_json::from_str(&ids).unwrap_or_default(),
        checklist: serde_json::from_str(&check).unwrap_or_default(),
        detail: r.get(16)?,
        waited_ms: r.get(17)?,
    })
}

fn clip(s: &str, n: usize) -> String {
    let t = s.trim();
    if t.chars().count() <= n {
        return t.to_string();
    }
    let mut out: String = t.chars().take(n.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn norm(v: &str, allowed: &[&str], fallback: &str) -> String {
    let v = v.trim().to_lowercase();
    if allowed.contains(&v.as_str()) {
        v
    } else {
        fallback.to_string()
    }
}

pub(crate) fn insert(conn: &Connection, n: &NewRun, status: &str, started: i64, ended: i64, error: &str) -> Result<Run, String> {
    let run = Run {
        id: short_id("run_"),
        kind: norm(&n.kind, KINDS, "routine"),
        name: clip(&n.name, 200),
        ref_id: n.ref_id.clone(),
        mission: n.mission.clone(),
        trigger: norm(&n.trigger, TRIGGERS, "assistant"),
        started_ms: started,
        ended_ms: ended,
        status: norm(status, STATUSES, "running"),
        engine: n.engine.clone(),
        model: n.model.clone(),
        summary: String::new(),
        error: clip(error, ERROR_CAP),
        thread: n.thread.clone(),
        message_ids: vec![],
        checklist: vec![],
        detail: clip(&n.detail, 400),
        waited_ms: 0,
    };
    conn.execute(
        &format!("INSERT INTO runs ({COLS}) VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,'[]','[]',?15,0)"),
        params![
            run.id, run.kind, run.name, run.ref_id, run.mission, run.trigger, run.started_ms, run.ended_ms,
            run.status, run.engine, run.model, run.summary, run.error, run.thread, run.detail
        ],
    )
    .map_err(|e| e.to_string())?;
    Ok(run)
}

pub(crate) fn get_in(conn: &Connection, id: &str) -> Result<Option<Run>, String> {
    conn.query_row(&format!("SELECT {COLS} FROM runs WHERE id = ?1"), [id], row_to_run)
        .optional()
        .map_err(|e| e.to_string())
}

/// What a run is closed with when no result came.
const NO_RESULT: &str = "No result came back for this run.";
const EVEN_CLOSED: &str = "Even closed before this run finished.";
const GAVE_UP: [&str; 2] = [NO_RESULT, EVEN_CLOSED];

pub(crate) fn finish_in(conn: &Connection, id: &str, f: &Finish, now: i64) -> Result<Run, String> {
    let mut run = get_in(conn, id)?.ok_or("no such run")?;
    // A run ends once. What is reported again (a repeated event, a window that
    // reloaded) must not move its end or replace what it said. The exception is
    // a run Even had given up on: then its own word is better.
    if run.status != "running" && !(run.status == "cancelled" && GAVE_UP.contains(&run.error.as_str())) {
        return Ok(run);
    }
    if run.status != "running" {
        run.error = String::new();
    }
    run.status = norm(&f.status, &STATUSES[1..], "ok");
    run.ended_ms = now.max(run.started_ms);
    run.waited_ms = match run.kind.as_str() {
        "routine" | "mission" => crate::gates::waited_ms("", &run.thread, run.started_ms, run.ended_ms),
        "helper" => crate::gates::waited_ms(&run.ref_id, "", run.started_ms, run.ended_ms),
        _ => 0, // a background task has no one to ask
    };
    if !f.summary.trim().is_empty() {
        run.summary = clip(&f.summary, SUMMARY_CAP);
    }
    if !f.error.trim().is_empty() {
        run.error = clip(&f.error, ERROR_CAP);
    }
    if !f.message_ids.is_empty() {
        for m in &f.message_ids {
            if !m.is_empty() && !run.message_ids.contains(m) {
                run.message_ids.push(m.clone());
            }
        }
        run.message_ids.truncate(50);
    }
    if let Some(c) = &f.checklist {
        run.checklist = c
            .iter()
            .take(100)
            .map(|x| CheckResult { text: clip(&x.text, 300), done: x.done, note: clip(&x.note, 300) })
            .collect();
    }
    if !f.engine.is_empty() {
        run.engine = f.engine.clone();
    }
    if !f.model.is_empty() {
        run.model = f.model.clone();
    }
    conn.execute(
        "UPDATE runs SET status=?2, ended_ms=?3, summary=?4, error=?5, message_ids=?6, checklist=?7, engine=?8, model=?9, waited_ms=?10 WHERE id=?1",
        params![
            run.id,
            run.status,
            run.ended_ms,
            run.summary,
            run.error,
            serde_json::to_string(&run.message_ids).unwrap_or_else(|_| "[]".into()),
            serde_json::to_string(&run.checklist).unwrap_or_else(|_| "[]".into()),
            run.engine,
            run.model,
            run.waited_ms
        ],
    )
    .map_err(|e| e.to_string())?;
    Ok(run)
}

/// Days since 1970-01-01 for a civil date (Howard Hinnant's algorithm).
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Local midnight (unix ms) of a "YYYY-MM-DD" date.
pub(crate) fn local_day_start(date: &str, off_secs: i64) -> Option<i64> {
    let mut it = date.trim().splitn(3, '-');
    let y: i64 = it.next()?.parse().ok()?;
    let m: u32 = it.next()?.parse().ok()?;
    let d: u32 = it.next()?.parse().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    Some(days_from_civil(y, m, d) * 86_400_000 - off_secs * 1000)
}

/// The [start, end) window for a `day` filter.
pub(crate) fn day_window(day: &str, now: i64, off_secs: i64) -> Option<(i64, i64)> {
    let off = off_secs * 1000;
    let today = (now + off).div_euclid(86_400_000) * 86_400_000 - off;
    let start = match day.trim().to_lowercase().as_str() {
        "" => return None,
        "today" => today,
        "yesterday" => today - 86_400_000,
        other => local_day_start(other, off_secs)?,
    };
    Some((start, start + 86_400_000))
}

pub(crate) fn search_in(conn: &Connection, q: &Query, now: i64, off_secs: i64) -> Result<Vec<Run>, String> {
    let mut sql = format!("SELECT {COLS} FROM runs WHERE 1=1");
    let mut args: Vec<rusqlite::types::Value> = Vec::new();
    let mut push = |sql: &mut String, clause: &str, v: rusqlite::types::Value| {
        args.push(v);
        sql.push_str(&clause.replace('?', &format!("?{}", args.len())));
    };
    if !q.kind.trim().is_empty() {
        push(&mut sql, " AND kind = ?", q.kind.trim().to_lowercase().into());
    }
    if !q.status.trim().is_empty() {
        push(&mut sql, " AND status = ?", q.status.trim().to_lowercase().into());
    }
    if !q.ref_id.trim().is_empty() {
        push(&mut sql, " AND ref_id = ?", q.ref_id.trim().to_string().into());
    }
    if !q.mission.trim().is_empty() {
        push(&mut sql, " AND mission = ?", q.mission.trim().to_string().into());
    }
    let (mut since, mut until) = (q.since_ms, q.until_ms);
    if !q.day.trim().is_empty() {
        let (a, b) = day_window(&q.day, now, off_secs).ok_or("day is today, yesterday or YYYY-MM-DD")?;
        since = since.max(a);
        until = if until > 0 { until.min(b) } else { b };
    }
    if since > 0 {
        push(&mut sql, " AND started_ms >= ?", since.into());
    }
    if until > 0 {
        push(&mut sql, " AND started_ms < ?", until.into());
    }
    for w in q.text.split_whitespace().take(8) {
        let like = format!("%{}%", w.to_lowercase().replace('\\', "\\\\").replace('%', "\\%").replace('_', "\\_"));
        args.push(like.into());
        let n = args.len();
        sql.push_str(&format!(
            " AND (lower(name) LIKE ?{n} ESCAPE '\\' OR lower(summary) LIKE ?{n} ESCAPE '\\' \
             OR lower(error) LIKE ?{n} ESCAPE '\\' OR lower(ref_id) LIKE ?{n} ESCAPE '\\' \
             OR lower(mission) LIKE ?{n} ESCAPE '\\' OR id LIKE ?{n} ESCAPE '\\')"
        ));
    }
    let limit = if q.limit == 0 { 50 } else { q.limit.min(500) };
    sql.push_str(&format!(" ORDER BY started_ms DESC LIMIT {limit}"));
    let mut st = conn.prepare(&sql).map_err(|e| e.to_string())?;
    let rows = st
        .query_map(rusqlite::params_from_iter(args.iter()), row_to_run)
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<Vec<_>, _>>().map_err(|e| e.to_string())
}

/// Retention and clean-up: drop runs past `RETENTION_MS` (and beyond the row
/// ceiling), and close runs that never reported back. Returns rows touched.
pub(crate) fn maintain(conn: &Connection, now: i64) -> Result<usize, String> {
    let mut n = conn
        .execute(
            "UPDATE runs SET status='cancelled', ended_ms=?1, \
             error=CASE WHEN error='' THEN ?4 ELSE error END \
             WHERE status='running' AND ((kind IN ('routine','mission') AND started_ms < ?2) OR started_ms < ?3)",
            params![now, now - ROUTINE_STALE_MS, now - WORK_STALE_MS, NO_RESULT],
        )
        .map_err(|e| e.to_string())?;
    n += conn
        .execute("DELETE FROM runs WHERE started_ms < ?1 AND status != 'running'", [now - RETENTION_MS])
        .map_err(|e| e.to_string())?;
    n += conn
        .execute(
            "DELETE FROM runs WHERE id IN (SELECT id FROM runs ORDER BY started_ms DESC LIMIT -1 OFFSET ?1)",
            [MAX_ROWS],
        )
        .map_err(|e| e.to_string())?;
    Ok(n)
}

/// After a restart: a routine or mission turn that was mid-run can no longer
/// report its result (the turn was lost with the process).
pub(crate) fn close_interrupted(conn: &Connection, now: i64) -> Result<usize, String> {
    conn.execute(
        "UPDATE runs SET status='cancelled', ended_ms=?1, error=?2 \
         WHERE status='running' AND kind IN ('routine','mission')",
        params![now, EVEN_CLOSED],
    )
    .map_err(|e| e.to_string())
}

/// One-time import when the record is first created: each routine's last
/// run and the recently finished delegated tasks, so history does not start
/// empty. Read-only on the old stores.
pub(crate) fn import_legacy(
    conn: &Connection,
    routines: &[super::routines::Routine],
    finished: &[super::watches::Finished],
) -> Result<usize, String> {
    let mut n = 0;
    for r in routines.iter().filter(|r| r.last_run_ms > 0) {
        let failed = r.last_result.starts_with("Error:") || r.last_result.starts_with("Failed");
        let run = insert(
            conn,
            &NewRun {
                kind: if r.mission.is_empty() { "routine" } else { "mission" }.into(),
                name: r.name.clone(),
                ref_id: r.id.clone(),
                mission: r.mission.clone(),
                trigger: "schedule".into(),
                thread: super::INSTALL_ID.into(),
                detail: "Imported from before the run record.".into(),
                ..Default::default()
            },
            "running",
            r.last_run_ms,
            0,
            "",
        )?;
        let f = if failed { Finish::failed(&r.last_result) } else { Finish::ok(&r.last_result) };
        finish_in(conn, &run.id, &f, r.last_run_ms)?;
        n += 1;
    }
    for t in finished {
        let run = insert(
            conn,
            &NewRun {
                kind: "helper".into(),
                name: t.task.clone(),
                ref_id: t.run_id.clone(),
                trigger: "assistant".into(),
                detail: format!("pane {}", t.pane_id),
                ..Default::default()
            },
            "running",
            t.started_ms,
            0,
            "",
        )?;
        let how = if t.state == "ended" { "Its pane closed." } else { "Went quiet (done or waiting for input)." };
        finish_in(conn, &run.id, &Finish::ok(how), t.finished_ms)?;
        n += 1;
    }
    Ok(n)
}

// ---------------------------------------------------------------------------
// public API
// ---------------------------------------------------------------------------

static APP: OnceLock<AppHandle> = OnceLock::new();

fn changed() {
    if let Some(app) = APP.get() {
        let _ = app.emit("ea-runs-changed", ());
    }
}

/// Open the record at startup: create it (importing the last runs the old
/// stores knew of), close runs a previous process left mid-way, prune, and
/// keep pruning hourly.
pub fn init(app: &AppHandle) {
    let _ = APP.set(app.clone());
    let fresh = !path().exists();
    match open() {
        Ok(conn) => {
            if fresh {
                let (_, finished) = super::watches::tasks();
                if let Err(e) = import_legacy(&conn, &super::routines::list(), &finished) {
                    eprintln!("even: run record import failed: {e}");
                }
            }
            let now = now_ms();
            let _ = close_interrupted(&conn, now);
            let _ = maintain(&conn, now);
        }
        Err(e) => eprintln!("even: run record unavailable: {e}"),
    }
    std::thread::Builder::new()
        .name("ea-runs".into())
        .spawn(|| loop {
            std::thread::sleep(std::time::Duration::from_secs(3600));
            if let Ok(conn) = open() {
                if maintain(&conn, now_ms()).map(|n| n > 0).unwrap_or(false) {
                    changed();
                }
            }
        })
        .ok();
}

/// Record that a run started. Returns its id, for `finish_run`.
pub fn start_run(n: NewRun) -> Result<String, String> {
    let conn = open()?;
    let r = insert(&conn, &n, "running", now_ms(), 0, "")?;
    changed();
    Ok(r.id)
}

/// Record how a run ended (status ok, failed, skipped or cancelled).
pub fn finish_run(id: &str, f: Finish) -> Result<Run, String> {
    let conn = open()?;
    let r = finish_in(&conn, id, &f, now_ms())?;
    changed();
    Ok(r)
}

/// A run that was due but did not happen (missed while Even was closed, or
/// dropped as a duplicate): recorded already finished, as `skipped`.
pub fn record_skipped(n: NewRun, reason: &str) -> Result<String, String> {
    let conn = open()?;
    let now = now_ms();
    let r = insert(&conn, &n, "skipped", now, now, reason)?;
    changed();
    Ok(r.id)
}

/// Start a run unless one with this kind and ref is already running (for
/// events that can repeat, like a background task list). Returns its id.
pub fn start_once(n: NewRun) -> Result<String, String> {
    let conn = open()?;
    let existing: Option<String> = conn
        .query_row(
            "SELECT id FROM runs WHERE kind=?1 AND ref_id=?2 AND status='running' ORDER BY started_ms DESC LIMIT 1",
            params![n.kind, n.ref_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    if let Some(id) = existing {
        return Ok(id);
    }
    let r = insert(&conn, &n, "running", now_ms(), 0, "")?;
    changed();
    Ok(r.id)
}

/// Did a run of this ref end in the last day, with none running now?
fn ended_lately(kind: &str, ref_id: &str, thread: &str) -> bool {
    open().is_ok_and(|c| ended_lately_in(&c, kind, ref_id, thread, now_ms()))
}

fn ended_lately_in(conn: &Connection, kind: &str, ref_id: &str, thread: &str, now: i64) -> bool {
    conn.query_row(
        "SELECT status FROM runs WHERE kind=?1 AND ref_id=?2 AND thread=?3 AND started_ms > ?4 \
         ORDER BY status='running' DESC LIMIT 1",
        params![kind, ref_id, thread, now - WORK_STALE_MS],
        |r| r.get::<_, String>(0),
    )
    .is_ok_and(|s| s != "running")
}

/// Finish the newest running run of this kind and ref, if there is one.
pub fn finish_by_ref(kind: &str, ref_id: &str, f: Finish) -> Result<Option<Run>, String> {
    let conn = open()?;
    let id: Option<String> = conn
        .query_row(
            "SELECT id FROM runs WHERE kind=?1 AND ref_id=?2 AND status='running' ORDER BY started_ms DESC LIMIT 1",
            params![kind, ref_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let Some(id) = id else { return Ok(None) };
    let r = finish_in(&conn, &id, &f, now_ms())?;
    changed();
    Ok(Some(r))
}

pub fn get(id: &str) -> Result<Option<Run>, String> {
    get_in(&open()?, id)
}

pub fn search(q: &Query) -> Result<Vec<Run>, String> {
    search_in(&open()?, q, now_ms(), local_offset_secs())
}

/// A helper agent the assistant started (even_agent_invoke, an @-mention
/// delegation). Returns the run id, or "" when the caller is not the
/// assistant (other agents' delegations are not the assistant's runs).
pub fn helper_started(host: Option<&str>, name: &str, install_id: &str, engine: &str, how: &str) -> String {
    if host != Some(super::INSTALL_ID) {
        return String::new();
    }
    start_run(NewRun {
        kind: "helper".into(),
        name: name.to_string(),
        ref_id: install_id.to_string(),
        trigger: "assistant".into(),
        engine: engine.to_string(),
        detail: how.to_string(),
        ..Default::default()
    })
    .unwrap_or_default()
}

/// Close a helper run with its reply (Ok) or what went wrong (Err).
pub fn helper_finished(id: &str, outcome: Result<&str, &str>) {
    if id.is_empty() {
        return;
    }
    let f = match outcome {
        Ok(text) => Finish::ok(&first_line(text)),
        Err(e) => Finish::failed(e),
    };
    let _ = finish_run(id, f);
}

/// The first non-empty line of a reply, without markdown markers.
pub fn first_line(text: &str) -> String {
    let line = text
        .lines()
        .map(|l| l.trim().trim_start_matches(['#', '-', '*', '>', ' ']).trim())
        .find(|l| !l.is_empty())
        .unwrap_or("");
    clip(&line.replace(['*', '`'], ""), 300)
}

/// The assistant's own background tasks (Bash run_in_background, background
/// sub-agents, Monitor): a run when one appears, finished when it ends.
pub(crate) fn note_bg_event(out: &crate::even_agents::live_session::Out, thread: Option<&str>) {
    let thread = match thread {
        Some(t) => format!("{}--{t}", super::INSTALL_ID),
        None => super::INSTALL_ID.to_string(),
    };
    use crate::even_agents::live_session::Out;
    match out {
        Out::Tasks(list) => {
            for t in list {
                let _ = start_once(NewRun {
                    kind: "task".into(),
                    name: if t.description.trim().is_empty() { t.kind.clone() } else { t.description.clone() },
                    ref_id: t.id.clone(),
                    trigger: "assistant".into(),
                    engine: "claude".into(),
                    thread: thread.clone(),
                    detail: t.kind.clone(),
                    ..Default::default()
                });
            }
        }
        Out::TaskEnded(e) => {
            let status = task_status(&e.status);
            let mut f = Finish { status: status.into(), ..Default::default() };
            if status == "failed" {
                f.error = e.summary.clone();
            } else {
                f.summary = e.summary.clone();
            }
            // Told twice (the CLI repeats an ending when a chat resumes): it is
            // in the record already.
            if ended_lately("task", &e.id, &thread) {
                return;
            }
            if let Ok(None) = finish_by_ref("task", &e.id, f.clone()) {
                // Ended before we saw it start (or after a restart): record it whole.
                if let Ok(id) = start_once(NewRun {
                    kind: "task".into(),
                    name: if e.description.trim().is_empty() { "Background task".into() } else { e.description.clone() },
                    ref_id: e.id.clone(),
                    trigger: "assistant".into(),
                    engine: "claude".into(),
                    thread: thread.clone(),
                    ..Default::default()
                }) {
                    let _ = finish_run(&id, f);
                }
            }
        }
        _ => {}
    }
}

/// The CLI's word for how a background task ended, as a run status.
pub(crate) fn task_status(cli: &str) -> &'static str {
    match cli.trim().to_lowercase().as_str() {
        "completed" | "complete" | "done" | "success" | "succeeded" => "ok",
        "stopped" | "killed" | "cancelled" | "canceled" | "aborted" => "cancelled",
        _ => "failed",
    }
}

/// The engine and model the assistant runs on now, for a run it starts.
pub fn ea_engine() -> (String, String) {
    let c = super::config();
    (c.agent, c.model)
}

/// Most finished routine runs the main conversation is told about per turn.
const NOTES_MAX: usize = 5;
const NOTE_SUMMARY_MAX: usize = 160;

/// Routine and mission runs that ended after `since` (oldest first, at most
/// `NOTES_MAX`, plus how many more there were).
pub(crate) fn ended_since_in(conn: &Connection, since: i64) -> Result<(Vec<Run>, usize), String> {
    let mut st = conn
        .prepare(&format!(
            "SELECT {COLS} FROM runs WHERE kind IN ('routine','mission') AND status IN ('ok','failed','cancelled') \
             AND ended_ms > ?1 ORDER BY ended_ms ASC"
        ))
        .map_err(|e| e.to_string())?;
    let all = st
        .query_map([since], row_to_run)
        .map_err(|e| e.to_string())?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    let more = all.len().saturating_sub(NOTES_MAX);
    // The newest ones are the ones worth a line.
    Ok((all.into_iter().skip(more).collect(), more))
}

/// The block the main conversation gets about routine runs that ended since
/// its last turn: one line each, "" when there were none.
pub(crate) fn notes_block(runs: &[Run], more: usize, off_secs: i64) -> String {
    if runs.is_empty() {
        return String::new();
    }
    let mut s = String::from(
        "Routine runs that finished in the background since your last turn (already done; their details are in ea_run_get, \
         and they told the user themselves if they needed to, so do not repeat them unless asked or relevant):\n",
    );
    for r in runs {
        let l = (r.ended_ms + off_secs * 1000).div_euclid(60_000).rem_euclid(1440);
        let line = if r.status == "ok" { r.summary.clone() } else { format!("{}: {}", r.status, if r.error.is_empty() { &r.summary } else { &r.error }) };
        let line: String = first_line(&line).chars().take(NOTE_SUMMARY_MAX).collect();
        s.push_str(&format!("- {} ({:02}:{:02}, {}): {}\n", r.name, l / 60, l % 60, r.id, if line.is_empty() { "done" } else { &line }));
    }
    if more > 0 {
        s.push_str(&format!("- and {more} earlier (ea_runs_search)\n"));
    }
    s
}

/// `notes_block` for runs that ended after `since`.
pub fn notes_since(since: i64, off_secs: i64) -> String {
    let Ok(conn) = open() else { return String::new() };
    match ended_since_in(&conn, since) {
        Ok((runs, more)) => notes_block(&runs, more, off_secs),
        Err(_) => String::new(),
    }
}

/// A short human line for a run, for the assistant's tools and the phone.
pub fn describe(r: &Run, off_secs: i64) -> String {
    let t = |ms: i64| {
        let l = (ms + off_secs * 1000).div_euclid(60_000);
        let day = crate::memory::fmt_day(ms + off_secs * 1000);
        format!("{day} {:02}:{:02}", l.rem_euclid(1440) / 60, l.rem_euclid(60))
    };
    let mut s = format!("[{}] {} {} \"{}\" started {} ({})", r.id, r.status, r.kind, r.name, t(r.started_ms), r.trigger);
    if r.ended_ms > 0 {
        let secs = r.took_ms() / 1000;
        s.push_str(&format!(", took {}", if secs >= 60 { format!("{}m {}s", secs / 60, secs % 60) } else { format!("{secs}s") }));
    }
    if !r.engine.is_empty() {
        s.push_str(&format!(", on {}{}", r.engine, if r.model.is_empty() { String::new() } else { format!(" {}", r.model) }));
    }
    if !r.summary.is_empty() {
        s.push_str(&format!("\n    {}", r.summary));
    }
    if !r.error.is_empty() {
        s.push_str(&format!("\n    error: {}", r.error));
    }
    if !r.checklist.is_empty() {
        let done = r.checklist.iter().filter(|c| c.done).count();
        s.push_str(&format!("\n    checklist {done}/{}", r.checklist.len()));
    }
    s
}

/// For the `/ea/runs/*` routes: JSON in, JSON out.
pub(crate) fn route_search(v: &Value) -> Result<Value, String> {
    let q: Query = serde_json::from_value(v.clone()).map_err(|e| format!("bad query: {e}"))?;
    let runs = search(&q)?;
    let off = local_offset_secs();
    let text = runs.iter().map(|r| describe(r, off)).collect::<Vec<_>>();
    Ok(serde_json::json!({ "runs": runs, "lines": text }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mem() -> Connection {
        let c = Connection::open_in_memory().unwrap();
        migrate(&c).unwrap();
        c
    }

    fn new(kind: &str, name: &str, r: &str) -> NewRun {
        NewRun { kind: kind.into(), name: name.into(), ref_id: r.into(), trigger: "schedule".into(), ..Default::default() }
    }

    #[test]
    fn a_run_ends_once() {
        let c = mem();
        let n = NewRun { kind: "task".into(), ref_id: "b1".into(), thread: "ea".into(), ..Default::default() };
        let id = insert(&c, &n, "running", 1_000, 0, "").unwrap().id;
        assert!(!ended_lately_in(&c, "task", "b1", "ea", 5_000));
        finish_in(&c, &id, &Finish::ok("built"), 5_000).unwrap();
        let again = finish_in(&c, &id, &Finish::failed("late noise"), 9_000).unwrap();
        assert_eq!((again.status.as_str(), again.ended_ms, again.summary.as_str(), again.error.as_str()), ("ok", 5_000, "built", ""));
        assert!(ended_lately_in(&c, "task", "b1", "ea", 9_000));
        assert!(!ended_lately_in(&c, "task", "b1", "ea--other", 9_000));
    }

    #[test]
    fn a_result_that_comes_after_even_gave_up_still_counts() {
        let c = mem();
        let n = NewRun { kind: "routine".into(), ref_id: "r".into(), ..Default::default() };
        let id = insert(&c, &n, "running", 1_000, 0, "").unwrap().id;
        close_interrupted(&c, 2_000).unwrap();
        let r = finish_in(&c, &id, &Finish::ok("done"), 3_000).unwrap();
        assert_eq!((r.status.as_str(), r.ended_ms, r.error.as_str()), ("ok", 3_000, ""));
    }

    #[test]
    fn an_older_record_gets_the_new_column() {
        let c = mem();
        c.execute_batch("ALTER TABLE runs DROP COLUMN waited_ms; PRAGMA user_version = 1;").unwrap();
        migrate(&c).unwrap();
        migrate(&c).unwrap();
        let n = NewRun { kind: "task".into(), ..Default::default() };
        assert_eq!(insert(&c, &n, "running", 1, 0, "").unwrap().waited_ms, 0);
    }

    #[test]
    fn the_main_conversation_hears_finished_routine_runs_once() {
        let c = mem();
        let a = insert(&c, &new("routine", "Night analytics", "r_a"), "running", 1_000, 0, "").unwrap();
        let b = insert(&c, &new("mission", "Launch heartbeat", "r_b"), "running", 2_000, 0, "").unwrap();
        let _still = insert(&c, &new("routine", "Inbox sweep", "r_c"), "running", 3_000, 0, "").unwrap();
        let _task = insert(&c, &new("task", "npm test", "t_1"), "running", 3_000, 0, "").unwrap();
        finish_in(&c, &a.id, &Finish::ok("**Signups up 4%** today\nmore"), 10_000).unwrap();
        finish_in(&c, &b.id, &Finish::failed("Stripe was down"), 11_000).unwrap();
        let (runs, more) = ended_since_in(&c, 5_000).unwrap();
        assert_eq!(runs.iter().map(|r| r.name.as_str()).collect::<Vec<_>>(), ["Night analytics", "Launch heartbeat"]);
        assert_eq!(more, 0);
        let block = notes_block(&runs, more, 0);
        assert!(block.contains("- Night analytics (00:00, run_"), "{block}");
        assert!(block.contains("Signups up 4% today"), "{block}");
        assert!(!block.contains("more"), "first line only: {block}");
        assert!(block.contains("Launch heartbeat") && block.contains("failed: Stripe was down"), "{block}");
        // Told once: nothing ended after the last turn, nothing to say.
        let (runs, _) = ended_since_in(&c, 11_000).unwrap();
        assert!(runs.is_empty());
        assert_eq!(notes_block(&runs, 0, 0), "");
    }

    #[test]
    fn many_finished_runs_keep_the_newest_lines() {
        let c = mem();
        for i in 0..8 {
            let r = insert(&c, &new("routine", &format!("R{i}"), "r"), "running", i, 0, "").unwrap();
            finish_in(&c, &r.id, &Finish::ok("ok"), 100 + i).unwrap();
        }
        let (runs, more) = ended_since_in(&c, 0).unwrap();
        assert_eq!(runs.len(), NOTES_MAX);
        assert_eq!(more, 3);
        assert_eq!(runs[0].name, "R3");
        assert!(notes_block(&runs, more, 0).contains("and 3 earlier"));
    }

    #[test]
    fn start_finish_roundtrip() {
        let c = mem();
        let r = insert(&c, &new("routine", "Content plan", "r_1"), "running", 1_000, 0, "").unwrap();
        assert_eq!(r.status, "running");
        let f = Finish {
            status: "ok".into(),
            summary: "Drafted three posts.".into(),
            message_ids: vec!["m1".into(), "m2".into(), "m1".into()],
            checklist: Some(vec![CheckResult { text: "Check analytics".into(), done: true, note: String::new() }]),
            engine: "claude".into(),
            ..Default::default()
        };
        let done = finish_in(&c, &r.id, &f, 61_000).unwrap();
        assert_eq!(done.status, "ok");
        assert_eq!(done.ended_ms, 61_000);
        assert_eq!(done.message_ids, vec!["m1", "m2"]);
        assert_eq!(done.engine, "claude");
        let back = get_in(&c, &r.id).unwrap().unwrap();
        assert_eq!(back, done);
        assert_eq!(back.checklist.len(), 1);
    }

    #[test]
    fn values_are_normalised() {
        let c = mem();
        let mut n = new("weird", "x", "");
        n.trigger = "nope".into();
        let r = insert(&c, &n, "running", 1, 0, "").unwrap();
        assert_eq!(r.kind, "routine");
        assert_eq!(r.trigger, "assistant");
        // Finishing can never leave a run "running".
        let f = finish_in(&c, &r.id, &Finish { status: "running".into(), ..Default::default() }, 2).unwrap();
        assert_eq!(f.status, "ok");
        let r = insert(&c, &n, "running", 1, 0, "").unwrap();
        let f = finish_in(&c, &r.id, &Finish { status: "Failed".into(), error: "boom".into(), ..Default::default() }, 3).unwrap();
        assert_eq!((f.status.as_str(), f.error.as_str()), ("failed", "boom"));
    }

    #[test]
    fn search_filters_and_text() {
        let c = mem();
        let a = insert(&c, &new("routine", "Content plan", "r_1"), "running", 10_000, 0, "").unwrap();
        finish_in(&c, &a.id, &Finish::ok("Posted the 10:00 plan"), 20_000).unwrap();
        let b = insert(&c, &new("mission", "Mission: Launch", "r_2"), "running", 30_000, 0, "").unwrap();
        finish_in(&c, &b.id, &Finish::failed("timeout"), 40_000).unwrap();
        insert(&c, &new("helper", "Researcher", "inst_9"), "running", 50_000, 0, "").unwrap();

        let all = search_in(&c, &Query::default(), 60_000, 0).unwrap();
        assert_eq!(all.len(), 3);
        assert_eq!(all[0].name, "Researcher", "newest first");
        let q = Query { text: "content PLAN".into(), ..Default::default() };
        assert_eq!(search_in(&c, &q, 60_000, 0).unwrap().len(), 1);
        let q = Query { text: "timeout".into(), ..Default::default() };
        assert_eq!(search_in(&c, &q, 60_000, 0).unwrap()[0].kind, "mission");
        let q = Query { status: "failed".into(), ..Default::default() };
        assert_eq!(search_in(&c, &q, 60_000, 0).unwrap().len(), 1);
        let q = Query { kind: "helper".into(), ..Default::default() };
        assert_eq!(search_in(&c, &q, 60_000, 0).unwrap()[0].ref_id, "inst_9");
        let q = Query { since_ms: 25_000, until_ms: 45_000, ..Default::default() };
        assert_eq!(search_in(&c, &q, 60_000, 0).unwrap().len(), 1);
        // LIKE wildcards in the query are literal.
        let q = Query { text: "%".into(), ..Default::default() };
        assert!(search_in(&c, &q, 60_000, 0).unwrap().is_empty());
        let q = Query { limit: 1, ..Default::default() };
        assert_eq!(search_in(&c, &q, 60_000, 0).unwrap().len(), 1);
    }

    #[test]
    fn day_filter_uses_local_time() {
        // 2026-12-09 10:00 local in UTC+3 = 07:00 UTC.
        let off = 3 * 3600;
        let start = local_day_start("2026-12-09", off).unwrap();
        let ten = start + 10 * 3_600_000;
        assert_eq!(crate::memory::fmt_day(ten + off * 1000), "2026-12-09");
        let c = mem();
        insert(&c, &new("routine", "Content plan", "r_1"), "running", ten, 0, "").unwrap();
        insert(&c, &new("routine", "Content plan", "r_1"), "running", ten - 86_400_000, 0, "").unwrap();
        let q = Query { text: "content".into(), day: "today".into(), ..Default::default() };
        let now = ten + 3_600_000;
        let hits = search_in(&c, &q, now, off).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].started_ms, ten);
        let q = Query { day: "yesterday".into(), ..Default::default() };
        assert_eq!(search_in(&c, &q, now, off).unwrap()[0].started_ms, ten - 86_400_000);
        let q = Query { day: "2026-12-08".into(), ..Default::default() };
        assert_eq!(search_in(&c, &q, now, off).unwrap().len(), 1);
        let q = Query { day: "not a day".into(), ..Default::default() };
        assert!(search_in(&c, &q, now, off).is_err());
    }

    #[test]
    fn retention_and_stale_runs() {
        let c = mem();
        let now = 200 * 86_400_000;
        let old = insert(&c, &new("routine", "Old", "r"), "running", now - 100 * 86_400_000, 0, "").unwrap();
        finish_in(&c, &old.id, &Finish::ok("fine"), now - 100 * 86_400_000).unwrap();
        let recent = insert(&c, &new("routine", "Recent", "r"), "running", now - 86_400_000, 0, "").unwrap();
        finish_in(&c, &recent.id, &Finish::ok("fine"), now - 86_400_000).unwrap();
        let stuck = insert(&c, &new("routine", "Stuck", "r"), "running", now - 7 * 3_600_000, 0, "").unwrap();
        let helper = insert(&c, &new("helper", "Long helper", "h"), "running", now - 7 * 3_600_000, 0, "").unwrap();
        maintain(&c, now).unwrap();
        assert!(get_in(&c, &old.id).unwrap().is_none(), "past retention is pruned");
        assert!(get_in(&c, &recent.id).unwrap().is_some());
        let s = get_in(&c, &stuck.id).unwrap().unwrap();
        assert_eq!(s.status, "cancelled");
        assert!(!s.error.is_empty());
        assert_eq!(get_in(&c, &helper.id).unwrap().unwrap().status, "running", "helpers get a day");
    }

    #[test]
    fn restart_closes_routine_runs_only() {
        let c = mem();
        let r = insert(&c, &new("mission", "Heartbeat", "r"), "running", 1, 0, "").unwrap();
        let t = insert(&c, &new("task", "Build", "t1"), "running", 1, 0, "").unwrap();
        close_interrupted(&c, 5).unwrap();
        assert_eq!(get_in(&c, &r.id).unwrap().unwrap().status, "cancelled");
        assert_eq!(get_in(&c, &t.id).unwrap().unwrap().status, "running");
        // Whoever resumes it can still finish it.
        let f = finish_in(&c, &r.id, &Finish::ok("resumed and done"), 9).unwrap();
        assert_eq!(f.status, "ok");
    }

    #[test]
    fn legacy_import() {
        let c = mem();
        let routine = |id: &str, last: i64, result: &str, mission: &str| super::super::routines::Routine {
            id: id.into(),
            name: format!("R {id}"),
            task: "t".into(),
            schedule: super::super::routines::Schedule::Interval { minutes: 60 },
            enabled: true,
            company: String::new(),
            mission: mission.into(),
            created_ms: 0,
            last_run_ms: last,
            next_run_ms: 0,
            runs: 1,
            last_result: result.into(),
            builtin: false,
            running_since_ms: 0,
            last_skip_ms: 0,
            last_skip_reason: String::new(),
            checklist: vec![],
        };
        let rs = vec![routine("a", 0, "", ""), routine("b", 5_000, "All good", ""), routine("c", 6_000, "Error: no network", "m_1")];
        let fin = vec![super::super::watches::Finished {
            thread: "ea".into(),
            run_id: "run9".into(),
            pane_id: "p1".into(),
            task: "Fix the build".into(),
            state: "idle".into(),
            started_ms: 1_000,
            finished_ms: 2_000,
        }];
        assert_eq!(import_legacy(&c, &rs, &fin).unwrap(), 3);
        let all = search_in(&c, &Query::default(), 10_000, 0).unwrap();
        let c_run = all.iter().find(|r| r.ref_id == "c").unwrap();
        assert_eq!((c_run.kind.as_str(), c_run.status.as_str(), c_run.mission.as_str()), ("mission", "failed", "m_1"));
        assert_eq!(all.iter().find(|r| r.ref_id == "b").unwrap().summary, "All good");
        assert_eq!(all.iter().find(|r| r.kind == "helper").unwrap().ended_ms, 2_000);
    }

    #[test]
    fn migrate_is_idempotent_and_file_backed() {
        let dir = std::env::temp_dir().join(format!("even-runs-test-{}", short_id("")));
        let p = dir.join("runs.db");
        {
            let c = open_at(&p).unwrap();
            insert(&c, &new("task", "x", "t"), "running", 1, 0, "").unwrap();
        }
        let c = open_at(&p).unwrap();
        migrate(&c).unwrap();
        assert_eq!(search_in(&c, &Query::default(), 2, 0).unwrap().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn first_line_strips_markdown() {
        assert_eq!(first_line("\n\n## **Done**: drafted\nmore"), "Done: drafted");
        assert_eq!(first_line(""), "");
        assert_eq!(helper_started(Some("other"), "x", "y", "claude", "invoke"), "");
        assert_eq!(helper_started(None, "x", "y", "claude", "invoke"), "");
    }

    #[test]
    fn task_status_words() {
        assert_eq!(task_status("completed"), "ok");
        assert_eq!(task_status("Stopped"), "cancelled");
        assert_eq!(task_status("failed"), "failed");
        assert_eq!(task_status("weird"), "failed");
    }

    #[test]
    fn describe_reads_well() {
        let r = Run {
            id: "run_1".into(),
            kind: "routine".into(),
            name: "Content plan".into(),
            trigger: "schedule".into(),
            status: "ok".into(),
            started_ms: 0,
            ended_ms: 75_000,
            engine: "claude".into(),
            summary: "Posted".into(),
            ..Default::default()
        };
        let s = describe(&r, 0);
        assert!(s.contains("ok routine \"Content plan\" started 1970-01-01 00:00 (schedule), took 1m 15s, on claude"));
        assert!(s.contains("Posted"));
    }
}
