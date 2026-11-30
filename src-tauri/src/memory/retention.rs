//! Retention sweeps + the deletion cascade, contract C2.
//!
//! Each source keeps its episodes for a per-source retention window (default
//! 90 days). Settings keys:
//!   - `retention_days`            — global default (JSON number)
//!   - `retention_days.<source>`   — per-source override
//!
//! The sweep deletes expired episodes for every source, then runs the C2
//! cascade: removing an episode drops its `fact_sources` rows, any fact left
//! with zero sources is deleted too, and `embeddings`/`edges` rows owned by
//! the deleted episodes and facts go with them. The `episodes_fts` mirror
//! rows go with their episodes. The ledger entry for the cascade ("audit records the
//! cascade" in C2) lands in WP8, which owns the audit wiring.
//!
//! Every statement in the cascade is scoped to the episodes being retired.
//! There is no global "delete the orphans" sweep here, because with sync on
//! there is no way to tell an orphan from a row that is still in flight — see
//! [`delete_episodes`].

use rusqlite::{params, Connection};

use crate::memory::db;

const MS_PER_DAY: i64 = 86_400_000;

/// Outcome of one retention sweep.
#[derive(Debug, Default)]
pub(crate) struct SweepReport {
    pub episodes_deleted: u64,
    pub fact_sources_deleted: u64,
    pub facts_deleted: u64,
}

/// Outcome of deleting a set of episodes through the C2 cascade.
#[derive(Debug, Default)]
pub(crate) struct CascadeReport {
    pub episodes_deleted: u64,
    pub fact_sources_deleted: u64,
    pub facts_deleted: u64,
}

/// Retention window (days) for a source: the per-source override wins, else
/// the global `retention_days` setting, else [`db::DEFAULT_RETENTION_DAYS`].
pub(crate) fn retention_days(conn: &Connection, source: &str) -> Result<i64, String> {
    let global = read_setting_i64(conn, "retention_days")?
        .unwrap_or(db::DEFAULT_RETENTION_DAYS);
    let per_source = read_setting_i64(conn, &format!("retention_days.{source}"))?;
    Ok(per_source.unwrap_or(global).max(1))
}

fn read_setting_i64(conn: &Connection, key: &str) -> Result<Option<i64>, String> {
    let mut stmt = conn
        .prepare("SELECT value FROM settings WHERE key = ?1")
        .map_err(|e| e.to_string())?;
    let mut rows = stmt
        .query_map(params![key], |r| r.get::<_, rusqlite::types::Value>(0))
        .map_err(|e| e.to_string())?;
    if let Some(row) = rows.next() {
        let raw = row.map_err(|e| e.to_string())?;
        // The `value JSON` column has NUMERIC affinity, so bare numbers are
        // stored as INTEGER/REAL while objects and strings stay TEXT. Handle
        // both shapes (see the test module for why a plain String read breaks).
        return Ok(match raw {
            rusqlite::types::Value::Integer(i) => Some(i.max(1)),
            rusqlite::types::Value::Real(f) => Some((f as i64).max(1)),
            rusqlite::types::Value::Text(s) => {
                serde_json::from_str::<serde_json::Value>(&s).ok().and_then(|v| {
                    v.as_i64().or_else(|| v.as_f64().map(|f| f as i64))
                }).map(|n| n.max(1))
            }
            _ => None,
        });
    }
    Ok(None)
}

/// Sweep every source's expired episodes and cascade. Idempotent — running it
/// twice deletes nothing the second time.
pub(crate) fn sweep_retention(conn: &Connection) -> Result<SweepReport, String> {
    let mut report = SweepReport::default();
    let sources: Vec<String> = conn
        .prepare("SELECT DISTINCT source FROM episodes")
        .map_err(|e| e.to_string())?
        .query_map([], |r| r.get::<_, String>(0))
        .map_err(|e| e.to_string())?
        .collect::<Result<_, _>>()
        .map_err(|e| e.to_string())?;

    let now = crate::memory::now_ms();
    for source in sources {
        let cutoff = now.saturating_sub(retention_days(conn, &source)? * MS_PER_DAY);
        let mut stmt = conn
            .prepare("SELECT id FROM episodes WHERE source = ?1 AND ts < ?2")
            .map_err(|e| e.to_string())?;
        let ids: Vec<String> = stmt
            .query_map(params![source, cutoff], |r| r.get::<_, String>(0))
            .map_err(|e| e.to_string())?
            .collect::<Result<_, _>>()
            .map_err(|e| e.to_string())?;
        if ids.is_empty() {
            continue;
        }
        let cascade = delete_episodes(conn, &ids)?;
        report.episodes_deleted += cascade.episodes_deleted;
        report.fact_sources_deleted += cascade.fact_sources_deleted;
        report.facts_deleted += cascade.facts_deleted;
    }
    Ok(report)
}

/// Delete a set of episodes and cascade per C2: mirror rows in `episodes_fts`
/// go, `fact_sources` rows **for those episodes** go, and any fact that this
/// cascade left with zero sources is deleted.
///
/// ## Why every statement here is scoped to `ids`
///
/// This used to sweep globally — `DELETE FROM fact_sources WHERE episode_id NOT
/// IN (SELECT id FROM episodes)`, then `DELETE FROM facts WHERE id NOT IN
/// (SELECT fact_id FROM fact_sources)` — which reads as "clean up orphans" but
/// actually means "delete anything whose episode is not here YET".
///
/// With sync (WP11) that is silent data loss. The graph and the episodic log
/// are separate streams with separate cursors, a pull is bounded by
/// `PULL_BLOB_LIMIT`, and push deliberately skips episodes it cannot decrypt or
/// cannot fit in a blob while still shipping their facts. So a freshly pulled
/// fact routinely holds a receipt for an episode that has not arrived and may
/// never arrive. The global sweep runs every few seconds, could not tell
/// "expired" from "not here yet", deleted the receipt and then the fact, and
/// reported nothing.
///
/// The rule now: a receipt is only ever removed by the sweep that retires the
/// episode it names, and a fact is only ever deleted if this cascade took its
/// last receipt. An episode that is simply ABSENT keeps its receipts, so
/// nothing waiting on sync can be reaped.
pub(crate) fn delete_episodes(conn: &Connection, ids: &[String]) -> Result<CascadeReport, String> {
    if ids.is_empty() {
        return Ok(CascadeReport::default());
    }
    let mut report = CascadeReport::default();
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;

    // Every fact that cites one of the episodes being retired. Only these can
    // possibly lose their last receipt below, so only these are ever candidates
    // for deletion. Collected BEFORE the receipts go.
    let mut candidates: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    {
        let mut stmt = tx
            .prepare("SELECT fact_id FROM fact_sources WHERE episode_id = ?1")
            .map_err(|e| e.to_string())?;
        for id in ids {
            let rows = stmt
                .query_map(params![id], |r| r.get::<_, String>(0))
                .map_err(|e| e.to_string())?;
            for row in rows {
                candidates.insert(row.map_err(|e| e.to_string())?);
            }
        }
    }

    {
        let mut del_fts = tx
            .prepare("DELETE FROM episodes_fts WHERE id = ?1")
            .map_err(|e| e.to_string())?;
        let mut del_ep = tx
            .prepare("DELETE FROM episodes WHERE id = ?1")
            .map_err(|e| e.to_string())?;
        let mut del_src = tx
            .prepare("DELETE FROM fact_sources WHERE episode_id = ?1")
            .map_err(|e| e.to_string())?;
        let mut del_emb = tx
            .prepare("DELETE FROM embeddings WHERE owner_kind = 'episode' AND owner_id = ?1")
            .map_err(|e| e.to_string())?;
        for id in ids {
            del_fts.execute(params![id]).map_err(|e| e.to_string())?;
            del_ep.execute(params![id]).map_err(|e| e.to_string())?;
            report.fact_sources_deleted +=
                del_src.execute(params![id]).map_err(|e| e.to_string())? as u64;
            del_emb.execute(params![id]).map_err(|e| e.to_string())?;
        }
    }
    report.episodes_deleted = ids.len() as u64;

    // A candidate that still has a receipt keeps its fact. The rest lost their
    // last source to THIS cascade, which is exactly what C2 says to delete.
    {
        let mut still_sourced = tx
            .prepare("SELECT 1 FROM fact_sources WHERE fact_id = ?1 LIMIT 1")
            .map_err(|e| e.to_string())?;
        let mut del_fact = tx
            .prepare("DELETE FROM facts WHERE id = ?1")
            .map_err(|e| e.to_string())?;
        let mut del_edges = tx
            .prepare("DELETE FROM edges WHERE fact_id = ?1")
            .map_err(|e| e.to_string())?;
        let mut del_emb = tx
            .prepare("DELETE FROM embeddings WHERE owner_kind = 'fact' AND owner_id = ?1")
            .map_err(|e| e.to_string())?;
        for fact_id in &candidates {
            let sourced = still_sourced
                .exists(params![fact_id])
                .map_err(|e| e.to_string())?;
            if sourced {
                continue;
            }
            report.facts_deleted +=
                del_fact.execute(params![fact_id]).map_err(|e| e.to_string())? as u64;
            del_edges.execute(params![fact_id]).map_err(|e| e.to_string())?;
            del_emb.execute(params![fact_id]).map_err(|e| e.to_string())?;
        }
    }
    tx.commit().map_err(|e| e.to_string())?;
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_env_lock;
    use crate::memory::db;
    use crate::memory::now_ms;
    use rusqlite::params;

    fn sandbox() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("even-memory-retention-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("HOME", &dir);
        dir
    }

    fn insert_episode(conn: &Connection, id: &str, source: &str, ts: i64) {
        // origin/hash derive from `id` so the (source, origin, hash) dedupe
        // index never collides across the episodes a test inserts.
        let hash = format!("{id}{id}{id}{id}{id}{id}{id}{id}{id}{id}");
        conn.execute(
            "INSERT INTO episodes(id, ts, source, session, origin, kind, hash, text, attention, meta)
             VALUES (?1, ?2, ?3, 's', ?1, 'output', ?4, 't', '{}', '{}')",
            params![id, ts, source, hash],
        )
        .unwrap();
        conn.execute("INSERT INTO episodes_fts(id, body) VALUES (?1, 't')", params![id])
            .unwrap();
    }

    fn insert_fact(conn: &Connection, fact_id: &str, episode_ids: &[&str]) {
        conn.execute(
            "INSERT INTO facts(id, subject, predicate, statement, t_ingested, confidence, trust_tier, actor, decay_class)
             VALUES (?1, 's', 'p', 'st', 1, 0.9, 'api', 'user', 'ephemeral')",
            params![fact_id],
        )
        .unwrap();
        for ep in episode_ids {
            conn.execute(
                "INSERT INTO fact_sources(fact_id, episode_id) VALUES (?1, ?2)",
                params![fact_id, ep],
            )
            .unwrap();
        }
    }

    const DAY: i64 = MS_PER_DAY;

    #[test]
    fn deletes_expired_episodes_and_cascades_to_orphaned_facts() {
        let _env = test_env_lock();
        let _dir = sandbox();
        let conn = db::open().unwrap();
        let now = now_ms();
        insert_episode(&conn, "old_term", "terminal", now - 100 * DAY);
        insert_episode(&conn, "recent_term", "terminal", now - 10 * DAY);
        insert_episode(&conn, "old_browser", "browser", now - 100 * DAY);

        // f_orphan is only sourced from the deleted old episode → cascades away.
        insert_fact(&conn, "f_orphan", &["old_term"]);
        // f_shared is also sourced from a surviving episode → survives.
        insert_fact(&conn, "f_shared", &["old_term", "recent_term"]);

        // Leaves that must follow their owners through the cascade.
        for (owner, kind) in [
            ("old_term", "episode"),
            ("recent_term", "episode"),
            ("f_orphan", "fact"),
            ("f_shared", "fact"),
        ] {
            conn.execute(
                "INSERT INTO embeddings(owner_id, owner_kind, model, dim, vec) VALUES (?1, ?2, 'm', 4, x'00')",
                params![owner, kind],
            )
            .unwrap();
        }
        conn.execute("INSERT INTO edges(id, src, dst, rel, fact_id) VALUES ('edge_orphan', 'a', 'b', 'rel', 'f_orphan')", [])
            .unwrap();
        conn.execute("INSERT INTO edges(id, src, dst, rel, fact_id) VALUES ('edge_shared', 'a', 'b', 'rel', 'f_shared')", [])
            .unwrap();
        conn.execute("INSERT INTO edges(id, src, dst, rel, fact_id) VALUES ('edge_free', 'a', 'b', 'rel', NULL)", [])
            .unwrap();

        let report = sweep_retention(&conn).unwrap();
        assert_eq!(report.episodes_deleted, 2);
        assert_eq!(report.fact_sources_deleted, 2);
        assert_eq!(report.facts_deleted, 1);

        assert_eq!(episode_ids(&conn), vec!["recent_term"]);
        let facts: i64 = conn.query_row("SELECT COUNT(*) FROM facts", [], |r| r.get(0)).unwrap();
        assert_eq!(facts, 1, "only the shared-source fact survives");
        let sources: i64 =
            conn.query_row("SELECT COUNT(*) FROM fact_sources WHERE fact_id='f_shared'", [], |r| r.get(0))
                .unwrap();
        assert_eq!(sources, 1);
        // FTS mirror is cleaned for the deleted episodes.
        let fts: i64 = conn
            .query_row("SELECT COUNT(*) FROM episodes_fts WHERE id IN ('old_term','old_browser')", [], |r| r.get(0))
            .unwrap();
        assert_eq!(fts, 0);
        // Embeddings for the deleted episode and fact are gone; survivors keep theirs.
        let emb: Vec<String> = {
            let mut stmt = conn.prepare("SELECT owner_id FROM embeddings ORDER BY owner_id").unwrap();
            stmt.query_map([], |r| r.get::<_, String>(0)).unwrap().collect::<Result<_, _>>().unwrap()
        };
        assert_eq!(emb, vec!["f_shared", "recent_term"]);
        // Edges pinned to the deleted fact are gone; the shared and unpinned ones stay.
        let edges: Vec<String> = {
            let mut stmt = conn.prepare("SELECT id FROM edges ORDER BY id").unwrap();
            stmt.query_map([], |r| r.get::<_, String>(0)).unwrap().collect::<Result<_, _>>().unwrap()
        };
        assert_eq!(edges, vec!["edge_free", "edge_shared"]);

        // Sweeping again is a no-op.
        let again = sweep_retention(&conn).unwrap();
        assert_eq!(again.episodes_deleted, 0);
        assert_eq!(again.facts_deleted, 0);
    }

    /// The sync seam. A pulled fact arrives on the graph stream carrying a
    /// receipt for an episode that is on a DIFFERENT stream with its own
    /// cursor, so the episode routinely is not here yet — and with push
    /// skipping oversize and undecryptable episodes while still shipping their
    /// facts, it may never be. The sweep must not read "absent" as "expired".
    #[test]
    fn a_pulled_fact_whose_episode_has_not_arrived_survives_the_sweep() {
        let _env = test_env_lock();
        let _dir = sandbox();
        let conn = db::open().unwrap();
        let now = now_ms();

        // What a pull leaves behind when only the graph stream has landed.
        insert_fact(&conn, "f_pulled", &[]);
        conn.execute(
            "INSERT INTO fact_sources(fact_id, episode_id) VALUES ('f_pulled', 'ep_still_in_flight')",
            [],
        )
        .unwrap();

        // Something genuinely expired, so the sweep really runs its cascade.
        insert_episode(&conn, "old_term", "terminal", now - 100 * DAY);
        insert_fact(&conn, "f_expired", &["old_term"]);

        let report = sweep_retention(&conn).unwrap();
        assert_eq!(report.episodes_deleted, 1);
        assert_eq!(report.facts_deleted, 1, "only the genuinely orphaned fact goes");

        let alive: i64 = conn
            .query_row("SELECT COUNT(*) FROM facts WHERE id='f_pulled'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(alive, 1, "a fact waiting on its episode must not be reaped");
        let receipt: i64 = conn
            .query_row("SELECT COUNT(*) FROM fact_sources WHERE fact_id='f_pulled'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(receipt, 1, "its receipt must survive too, or the next sweep reaps it");
        let expired: i64 = conn
            .query_row("SELECT COUNT(*) FROM facts WHERE id='f_expired'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(expired, 0, "C2 still deletes a fact whose last source expired");

        // And it is still there after the sweep runs again, which is what the
        // every-5-seconds schedule actually does.
        sweep_retention(&conn).unwrap();
        let alive: i64 = conn
            .query_row("SELECT COUNT(*) FROM facts WHERE id='f_pulled'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(alive, 1);
    }

    /// A fact with no receipts at all was never something this cascade retired,
    /// so it is not this sweep's business. Ownership of such rows belongs to
    /// whoever created them.
    #[test]
    fn the_sweep_only_deletes_facts_it_took_the_last_source_from() {
        let _env = test_env_lock();
        let _dir = sandbox();
        let conn = db::open().unwrap();
        let now = now_ms();
        insert_fact(&conn, "f_sourceless", &[]);
        insert_episode(&conn, "old_term", "terminal", now - 100 * DAY);

        let report = sweep_retention(&conn).unwrap();
        assert_eq!(report.episodes_deleted, 1);
        assert_eq!(report.facts_deleted, 0);
        let alive: i64 = conn
            .query_row("SELECT COUNT(*) FROM facts WHERE id='f_sourceless'", [], |r| r.get(0))
            .unwrap();
        assert_eq!(alive, 1);
    }

    #[test]
    fn per_source_retention_override_wins_over_global() {
        let _env = test_env_lock();
        let _dir = sandbox();
        let conn = db::open().unwrap();
        let now = now_ms();

        conn.execute("INSERT INTO settings(key, value) VALUES ('retention_days.terminal', '30')", [])
            .unwrap();

        insert_episode(&conn, "term_45d", "terminal", now - 45 * DAY);
        insert_episode(&conn, "browser_45d", "browser", now - 45 * DAY);

        let report = sweep_retention(&conn).unwrap();
        // terminal uses the 30d override → deleted; browser keeps the 90d default.
        assert_eq!(report.episodes_deleted, 1);
        assert_eq!(episode_ids(&conn), vec!["browser_45d"]);
    }

    #[test]
    fn retention_days_reads_settings_and_defaults() {
        let _env = test_env_lock();
        let _dir = sandbox();
        let conn = db::open().unwrap();
        assert_eq!(retention_days(&conn, "terminal").unwrap(), db::DEFAULT_RETENTION_DAYS);
        conn.execute("INSERT INTO settings(key, value) VALUES ('retention_days', '45')", [])
            .unwrap();
        assert_eq!(retention_days(&conn, "browser").unwrap(), 45);
        conn.execute("INSERT INTO settings(key, value) VALUES ('retention_days.browser', '10')", [])
            .unwrap();
        assert_eq!(retention_days(&conn, "browser").unwrap(), 10);
        assert_eq!(retention_days(&conn, "terminal").unwrap(), 45, "override is per source");
    }

    fn episode_ids(conn: &Connection) -> Vec<String> {
        let mut stmt = conn
            .prepare("SELECT id FROM episodes ORDER BY id")
            .unwrap();
        stmt.query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap()
    }
}
