//! WP7 retrieval for Even Memory: the `memory_query` five modes + the
//! fact-management commands (contract C3).
//!
//! Retrieval modes, all behind one internal API (design §5):
//!
//!   1. [`facts`]    — fact lookup with point-in-time bi-temporal filtering.
//!   2. [`hops`]     — multi-hop traversal over `edges`, recursive CTE.
//!   3. [`grep`]     — FTS5 over the episodic log (first-class, not fallback).
//!   4. [`semantic`] — brute-force cosine over the `embeddings` table.
//!   5. [`digest`]   — windowed "catch me up" composer (counts + highlights).
//!
//! The caller owns access control + audit (WP8); these functions read the DB
//! directly. Every write command goes through [`crate::memory::write_lock`].
//!
//! Performance note: `semantic` is a brute-force scan over the whole
//! `embeddings` table at v1 scale (design budget: ≤300ms at 10k facts). The
//! real sqlite-vec `vec_index` is deferred; when it lands, this function's
//! body swaps to `vec0` queries while the return shape stays unchanged.

use std::collections::HashMap;
use std::cmp::Ordering;

use rusqlite::OptionalExtension;
use rusqlite::params;
use rusqlite::types::Value as SqlValue;
use serde::Serialize;
use serde_json::{json, Value};

use crate::memory::db;
use crate::memory::{crypt, encrypt_at_rest_enabled};

/// Hard cap on hops depth (design: depth-capped traversal).
pub(crate) const MAX_HOPS_DEPTH: u32 = 4;

/// Cap every retrieval list so a runaway limit can't balloon a response.
const MAX_LIMIT: usize = 500;

// ---------------------------------------------------------------------------
// facts
// ---------------------------------------------------------------------------

/// Retrieval options for the `facts` mode.
#[derive(Debug, Clone, Default)]
pub(crate) struct FactQuery {
    /// Match `facts.subject` exactly, or to an entity whose id/name/alias is
    /// this string.
    pub subject: Option<String>,
    /// Match `facts.predicate`.
    pub predicate: Option<String>,
    /// Match facts whose subject OR object resolves to this entity name.
    pub entity: Option<String>,
    /// Restrict to facts touching an entity of one of these types.
    pub entity_types: Vec<String>,
    /// Restrict to facts with one of these trust tiers.
    pub trust_tiers: Vec<String>,
    /// `Some(true)` = only staged; `Some(false)` = only unstaged; `None` = both.
    pub staged: Option<bool>,
    /// Restrict to facts with one of these decay classes.
    pub decay_classes: Vec<String>,
    /// Point-in-time: include facts valid at this ms (`t_valid <= as_of` and
    /// not yet invalidated). `None` uses the invalidated filter below.
    pub as_of: Option<i64>,
    /// Lower bound on ingestion time. Grants use this to bound how far back an
    /// agent may read; `as_of` alone is an upper bound and left history open.
    pub since: Option<i64>,
    /// When `as_of` is `None`, include invalidated facts too. Default excludes
    /// them.
    pub include_invalidated: bool,
    pub limit: usize,
}

/// One fact row as returned to callers, carrying its source episode ids so
/// callers can show receipts (C2: provenance mandatory).
#[derive(Debug, Clone, Serialize)]
pub(crate) struct FactRow {
    pub id: String,
    pub subject: String,
    pub predicate: String,
    pub object: Option<String>,
    pub statement: String,
    pub t_valid: Option<i64>,
    pub t_invalid: Option<i64>,
    pub t_ingested: i64,
    pub confidence: f64,
    pub trust_tier: String,
    pub actor: String,
    pub decay_class: String,
    pub invalidated_by: Option<String>,
    pub staged: bool,
    pub sources: Vec<String>,
    /// Provenance for each source episode, so callers can show receipts
    /// ("terminal, 2h ago" / "example.com, Jun 3") without a second query.
    pub source_details: Vec<FactSourceRow>,
}

#[derive(Debug, Clone, Serialize)]
pub(crate) struct FactSourceRow {
    pub episode_id: String,
    pub source: String,
    pub origin: String,
    pub ts: i64,
}

/// Fact lookup. Filters compose with AND; results are relevance-ordered
/// (`confidence DESC, t_ingested DESC`) and truncated to `limit`.
pub(crate) fn facts(conn: &rusqlite::Connection, q: &FactQuery) -> Result<Vec<FactRow>, String> {
    let mut clauses: Vec<String> = Vec::new();
    let mut vals: Vec<SqlValue> = Vec::new();

    if let Some(subject) = trimmed(q.subject.as_deref()) {
        let ids = entity_ids_for_name(conn, subject)?;
        let p_sub = push_ph(&mut vals, SqlValue::Text(subject.to_string()));
        let mut c = format!("(f.subject = {p_sub}");
        if !ids.is_empty() {
            c.push_str(&format!(" OR f.subject IN ({})", in_ph(&mut vals, ids.len())));
            for id in ids {
                vals.push(SqlValue::Text(id));
            }
        }
        c.push(')');
        clauses.push(c);
    }
    if let Some(predicate) = trimmed(q.predicate.as_deref()) {
        clauses.push(format!("f.predicate = {}", next_ph(&vals)));
        vals.push(SqlValue::Text(predicate.to_string()));
    }
    if let Some(entity) = trimmed(q.entity.as_deref()) {
        let ids = entity_ids_for_name(conn, entity)?;
        let p1 = push_ph(&mut vals, SqlValue::Text(entity.to_string()));
        let p2 = push_ph(&mut vals, SqlValue::Text(entity.to_string()));
        let mut c = format!("(f.subject = {p1} OR f.object = {p2}");
        if !ids.is_empty() {
            c.push_str(&format!(" OR f.subject IN ({}) OR f.object IN ({})", in_ph(&mut vals, ids.len()), in_ph(&mut vals, ids.len())));
            for id in ids {
                vals.push(SqlValue::Text(id.clone()));
                vals.push(SqlValue::Text(id));
            }
        }
        c.push(')');
        clauses.push(c);
    }
    if !q.entity_types.is_empty() {
        let c = format!(
            "EXISTS (SELECT 1 FROM entities e WHERE (e.id = f.subject OR e.id = f.object) AND e.type IN ({}))",
            in_ph(&mut vals, q.entity_types.len())
        );
        for t in &q.entity_types {
            vals.push(SqlValue::Text(t.clone()));
        }
        clauses.push(c);
    }
    if !q.trust_tiers.is_empty() {
        clauses.push(format!("f.trust_tier IN ({})", in_ph(&mut vals, q.trust_tiers.len())));
        for t in &q.trust_tiers {
            vals.push(SqlValue::Text(t.clone()));
        }
    }
    if let Some(s) = q.staged {
        clauses.push(if s { "f.staged = 1".into() } else { "f.staged = 0".into() });
    }
    if !q.decay_classes.is_empty() {
        clauses.push(format!("f.decay_class IN ({})", in_ph(&mut vals, q.decay_classes.len())));
        for d in &q.decay_classes {
            vals.push(SqlValue::Text(d.clone()));
        }
    }
    // Bi-temporal validity. Point-in-time subsumes the invalidated filter;
    // a fact with no t_valid is treated as valid from the beginning of time.
    match q.as_of {
        Some(as_of) => {
            let pv = push_ph(&mut vals, SqlValue::Integer(as_of));
            let pi = push_ph(&mut vals, SqlValue::Integer(as_of));
            clauses.push(format!(
                "((f.t_valid IS NULL OR f.t_valid <= {pv}) AND (f.t_invalid IS NULL OR f.t_invalid > {pi}))"
            ));
        }
        None if !q.include_invalidated => clauses.push("f.t_invalid IS NULL".into()),
        None => {}
    }

    if let Some(since) = q.since {
        let ps = push_ph(&mut vals, SqlValue::Integer(since));
        clauses.push(format!("f.t_ingested >= {ps}"));
    }

    let limit = q.limit.clamp(1, MAX_LIMIT) as i64;
    let mut sql = String::from(
        "SELECT f.id, f.subject, f.predicate, f.object, f.statement, f.t_valid, f.t_invalid,
                f.t_ingested, f.confidence, f.trust_tier, f.actor, f.decay_class,
                f.invalidated_by, f.staged, f.enc
         FROM facts f",
    );
    if clauses.is_empty() {
        sql.push_str(" WHERE 1=1");
    } else {
        sql.push_str(&format!(" WHERE 1=1 AND {}", clauses.join(" AND ")));
    }
    sql.push_str(" ORDER BY f.confidence DESC, f.t_ingested DESC");
    sql.push_str(&format!(" LIMIT {}", next_ph(&vals)));
    vals.push(SqlValue::Integer(limit));

    let mut stmt = conn.prepare(&sql).map_err(|e| format!("facts: {e}"))?;
    let rows = stmt
        .query_map(params_from(vals), row_to_fact)
        .map_err(|e| format!("facts: {e}"))?;
    let mut out = Vec::new();
    let mut tally = crypt::DecryptTally::default();
    for row in rows {
        let (mut f, enc) = row.map_err(|e| format!("facts: {e}"))?;
        // WP10: decrypt the statement at rest, keyed off the row's own `enc`
        // flag. Failures are isolated per row — one fact encrypted under a lost
        // key becomes a placeholder instead of aborting the whole lookup.
        f.statement = tally.open(&f.id, &f.statement, enc);
        f.sources = fact_sources(conn, &f.id)?;
        f.source_details = fact_source_details(conn, &f.id)?;
        out.push(f);
    }
    tally.report("facts");
    Ok(out)
}

/// Map a fact row plus its `enc` flag. The flag is returned alongside rather
/// than stored on [`FactRow`] so it never leaks into the serialized shape the
/// UI and MCP callers see — it is a storage detail, not part of a fact.
fn row_to_fact(r: &rusqlite::Row) -> rusqlite::Result<(FactRow, bool)> {
    Ok((
        FactRow {
            id: r.get(0)?,
            subject: r.get(1)?,
            predicate: r.get(2)?,
            object: r.get(3)?,
            statement: r.get(4)?,
            t_valid: r.get(5)?,
            t_invalid: r.get(6)?,
            t_ingested: r.get(7)?,
            confidence: r.get(8)?,
            trust_tier: r.get(9)?,
            actor: r.get(10)?,
            decay_class: r.get(11)?,
            invalidated_by: r.get(12)?,
            staged: r.get::<_, i64>(13)? != 0,
            sources: Vec::new(),
            source_details: Vec::new(),
        },
        r.get::<_, i64>(14)? != 0,
    ))
}

fn fact_sources(conn: &rusqlite::Connection, fact_id: &str) -> Result<Vec<String>, String> {
    let mut stmt = conn
        .prepare("SELECT episode_id FROM fact_sources WHERE fact_id = ?1 ORDER BY rowid")
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![fact_id], |r| r.get::<_, String>(0))
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
}

/// Provenance rows for a fact. LEFT JOIN so a fact whose episode has aged out
/// of retention still lists the id it came from instead of vanishing.
fn fact_source_details(
    conn: &rusqlite::Connection,
    fact_id: &str,
) -> Result<Vec<FactSourceRow>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT fs.episode_id, COALESCE(e.source, ''), COALESCE(e.origin, ''), COALESCE(e.ts, 0)
               FROM fact_sources fs LEFT JOIN episodes e ON e.id = fs.episode_id
              WHERE fs.fact_id = ?1 ORDER BY fs.rowid",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![fact_id], |r| {
            Ok(FactSourceRow {
                episode_id: r.get(0)?,
                source: r.get(1)?,
                origin: r.get(2)?,
                ts: r.get(3)?,
            })
        })
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// hops
// ---------------------------------------------------------------------------

/// A resolved entity reference (id + display name + type).
#[derive(Debug, Clone, Serialize)]
pub(crate) struct EntityRef {
    pub id: String,
    pub name: String,
    pub entity_type: String,
}

/// The edge that carried a hop, plus the fact it is pinned to (when any).
#[derive(Debug, Clone, Serialize)]
pub(crate) struct HopEdge {
    pub id: String,
    pub src: String,
    pub dst: String,
    pub rel: String,
    pub fact_id: Option<String>,
}

/// One node reached by the traversal: the connected entity/episode, the hop
/// depth, the edge used to get here, and the fact backing that edge.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct HopNode {
    pub id: String,
    pub depth: u32,
    pub entity: Option<EntityRef>,
    pub via: Option<HopEdge>,
    pub fact: Option<FactRow>,
}

/// Result of a hops traversal.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct HopsResult {
    pub start: Option<EntityRef>,
    pub nodes: Vec<HopNode>,
}

/// Multi-hop traversal over `edges` via a recursive CTE. Starts from the entity
/// whose id/name/alias is `start_entity`, walks both directions of every edge,
/// depth-capped at [`MAX_HOPS_DEPTH`], cycle-safe (a node already on the path
/// is never revisited). Returns the reachable entities + the connecting facts.
pub(crate) fn hops(
    conn: &rusqlite::Connection,
    start_entity: &str,
    depth: u32,
    limit: usize,
) -> Result<HopsResult, String> {
    let depth = depth.clamp(1, MAX_HOPS_DEPTH);
    let limit = limit.clamp(1, MAX_LIMIT);
    let start = match resolve_entity(conn, start_entity)? {
        Some(e) => e,
        None => return Ok(HopsResult { start: None, nodes: vec![] }),
    };
    let start_id = start.id.clone();

    let sql = r#"
        WITH RECURSIVE walk(node, depth, path, edge_id, src, dst, rel, fact_id) AS (
            SELECT ?1, 0, ?1, NULL, NULL, NULL, NULL, NULL
            UNION ALL
            SELECT (CASE WHEN e.src = w.node THEN e.dst ELSE e.src END),
                   w.depth + 1,
                   w.path || '|' || (CASE WHEN e.src = w.node THEN e.dst ELSE e.src END),
                   e.id, e.src, e.dst, e.rel, e.fact_id
            FROM edges e
            JOIN walk w ON (e.src = w.node OR e.dst = w.node)
            WHERE w.depth < ?2
              AND (CASE WHEN e.src = w.node THEN e.dst ELSE e.src END) <> w.node
              AND instr('|' || w.path || '|',
                        '|' || (CASE WHEN e.src = w.node THEN e.dst ELSE e.src END) || '|') = 0
        )
        SELECT node, depth, edge_id, src, dst, rel, fact_id
        FROM walk WHERE node <> ?1
    "#;
    let mut stmt = conn.prepare(sql).map_err(|e| format!("hops: {e}"))?;
    let rows = stmt
        .query_map(params![start_id, depth as i64], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)? as u32,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, Option<String>>(3)?,
                r.get::<_, Option<String>>(4)?,
                r.get::<_, Option<String>>(5)?,
                r.get::<_, Option<String>>(6)?,
            ))
        })
        .map_err(|e| format!("hops: {e}"))?;

    // Keep the SHORTEST path per node (the CTE may reach a node via several
    // paths at different depths), then sort by depth.
    struct RawHop {
        node: String,
        depth: u32,
        edge_id: Option<String>,
        src: Option<String>,
        dst: Option<String>,
        rel: Option<String>,
        fact_id: Option<String>,
    }
    let mut best: HashMap<String, RawHop> = HashMap::new();
    for row in rows {
        let (node, depth, edge_id, src, dst, rel, fact_id) = row.map_err(|e| format!("hops: {e}"))?;
        match best.get(&node) {
            Some(existing) if existing.depth <= depth => continue,
            _ => {
                best.insert(
                    node.clone(),
                    RawHop { node, depth, edge_id, src, dst, rel, fact_id },
                );
            }
        }
    }
    let mut hops: Vec<RawHop> = best.into_values().collect();
    hops.sort_by_key(|h| h.depth);
    hops.truncate(limit);

    let ids: Vec<&str> = hops.iter().map(|h| h.node.as_str()).collect();
    let entities = entities_by_id(conn, &ids)?;
    let fact_ids: Vec<&str> = hops.iter().filter_map(|h| h.fact_id.as_deref()).collect();
    let facts_by_id = facts_by_ids(conn, &fact_ids)?;

    let nodes = hops
        .into_iter()
        .map(|h| HopNode {
            id: h.node.clone(),
            depth: h.depth,
            entity: entities.get(&h.node).cloned(),
            via: h.edge_id.as_ref().map(|_| HopEdge {
                id: h.edge_id.clone().unwrap_or_default(),
                src: h.src.clone().unwrap_or_default(),
                dst: h.dst.clone().unwrap_or_default(),
                rel: h.rel.clone().unwrap_or_default(),
                fact_id: h.fact_id.clone(),
            }),
            fact: h.fact_id.as_ref().and_then(|fid| facts_by_id.get(fid).cloned()),
        })
        .collect();

    Ok(HopsResult { start: Some(start), nodes })
}

// ---------------------------------------------------------------------------
// grep (FTS5 over the episodic log)
// ---------------------------------------------------------------------------

/// One raw-log hit.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct GrepHit {
    pub episode_id: String,
    pub ts: i64,
    pub source: String,
    pub origin: String,
    pub kind: String,
    pub snippet: Option<String>,
    pub text_len: usize,
}

/// Raw-log grep: FTS5 phrase search over `episodes_fts`, returning episode
/// snippets joined back to `episodes` for ts/source/origin. The user query is
/// sanitised into quoted phrases so FTS syntax errors are impossible (a query
/// like `foo AND "bar` cannot error — every token becomes a literal phrase).
pub(crate) fn grep(
    conn: &rusqlite::Connection,
    query: &str,
    limit: usize,
) -> Result<Vec<GrepHit>, String> {
    let limit = limit.clamp(1, MAX_LIMIT) as i64;
    let fts = sanitize_fts_query(query);
    if fts.is_empty() {
        return Ok(vec![]);
    }
    let mut stmt = conn
        .prepare(
            "SELECT e.id, e.ts, e.source, e.origin, e.kind, e.text,
                    snippet(episodes_fts, 1, '[', ']', '…', 32), e.enc
             FROM episodes_fts
             JOIN episodes e ON e.id = episodes_fts.id
             WHERE episodes_fts MATCH ?1
             ORDER BY bm25(episodes_fts), e.ts DESC
             LIMIT ?2",
        )
        .map_err(|e| format!("grep: {e}"))?;
    // The FTS mirror is a PLAINTEXT index (see `crypt` docs): the snippet comes
    // from it. `text_len` is computed from the decrypted at-rest text so the
    // reported length matches what the user actually wrote.
    let rows = stmt
        .query_map(params![fts, limit], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, Option<String>>(6)?,
                r.get::<_, i64>(7)? != 0,
            ))
        })
        .map_err(|e| format!("grep: {e}"))?;
    let mut hits = Vec::new();
    let mut tally = crypt::DecryptTally::default();
    for row in rows {
        let (episode_id, ts, source, origin, kind, text, snippet, enc) =
            row.map_err(|e| format!("grep: {e}"))?;
        let text_len = tally.open(&episode_id, &text, enc).len();
        hits.push(GrepHit { episode_id, ts, source, origin, kind, text_len, snippet });
    }
    tally.report("grep");
    Ok(hits)
}

/// Turn arbitrary user text into an FTS5 query that can never raise a syntax
/// error: split on whitespace and quote every token as a literal phrase
/// (internal double quotes doubled), joined with a space = implicit AND.
fn sanitize_fts_query(query: &str) -> String {
    query
        .split_whitespace()
        .map(|t| format!("\"{}\"", t.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(" ")
}

// ---------------------------------------------------------------------------
// semantic (cosine over embeddings)
// ---------------------------------------------------------------------------

/// One semantic hit: the owner (episode or fact), its score and a short
/// excerpt the caller can show.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct SemanticHit {
    pub owner_id: String,
    pub owner_kind: String,
    pub score: f64,
    pub excerpt: Option<String>,
}

/// Semantic search over the `embeddings` table. The query vector is produced
/// by the injected closure (tests fake it; production calls `llms_embed`).
///
/// v1 implementation is a brute-force cosine scan — fine at the design budget
/// (10k facts, ≤300ms) and documented as the seam where sqlite-vec replaces
/// it. Returns `Ok(vec![])` when there are no embeddings to compare.
pub(crate) fn semantic(
    conn: &rusqlite::Connection,
    embed_query: &str,
    limit: usize,
    embed: &dyn Fn(&str) -> Result<Vec<f32>, String>,
) -> Result<Vec<SemanticHit>, String> {
    let qvec = embed(embed_query)?;
    if qvec.is_empty() {
        return Ok(vec![]);
    }
    let qdim = qvec.len() as i64;
    let qn = normalized(&qvec);

    let mut stmt = conn
        .prepare("SELECT owner_id, owner_kind, dim, vec FROM embeddings")
        .map_err(|e| format!("semantic: {e}"))?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, Vec<u8>>(3)?,
            ))
        })
        .map_err(|e| format!("semantic: {e}"))?;

    let mut scored: Vec<(f32, String, String)> = Vec::new();
    for row in rows {
        let (owner_id, owner_kind, dim, blob) = row.map_err(|e| format!("semantic: {e}"))?;
        if dim != qdim {
            continue;
        }
        let Some(vec) = decode_vec(&blob) else { continue };
        let s = cosine_from_normalized(&qn, &vec);
        if s > 0.0 {
            scored.push((s, owner_id, owner_kind));
        }
    }
    if scored.is_empty() {
        return Ok(vec![]);
    }
    scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(Ordering::Equal));
    scored.truncate(limit.clamp(1, MAX_LIMIT));

    let mut hits = Vec::with_capacity(scored.len());
    let mut tally = crypt::DecryptTally::default();
    for (score, owner_id, owner_kind) in scored {
        let excerpt = match owner_kind.as_str() {
            "fact" => conn
                .query_row("SELECT statement, enc FROM facts WHERE id = ?1", params![owner_id], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? != 0))
                })
                .ok()
                .map(|(s, enc)| tally.open(&owner_id, &s, enc)),
            _ => conn
                .query_row("SELECT text, enc FROM episodes WHERE id = ?1", params![owner_id], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)? != 0))
                })
                .ok()
                .map(|(t, enc)| tally.open(&owner_id, &t, enc)),
        };
        hits.push(SemanticHit { owner_id, owner_kind, score: f64::from(score), excerpt });
    }
    tally.report("semantic");
    Ok(hits)
}

// ---------------------------------------------------------------------------
// digest (windowed "catch me up" composer)
// ---------------------------------------------------------------------------

/// Per-decay-class count of new facts in the window.
#[derive(Debug, Clone, Serialize)]
pub(crate) struct DecayCount {
    pub decay_class: String,
    pub count: i64,
}

/// Agent activity in the window, per origin (agent id).
#[derive(Debug, Clone, Serialize)]
pub(crate) struct AgentActivity {
    pub origin: String,
    pub episodes: i64,
}

/// Top entities by mention count in the window (facts whose subject or object
/// is the entity).
#[derive(Debug, Clone, Serialize)]
pub(crate) struct EntityCount {
    pub entity_id: String,
    pub name: String,
    pub mentions: i64,
}

/// Structured digest — counts + highlight candidates, NOT prose. The caller's
/// model writes the "catch me up" summary from these numbers.
#[derive(Debug, Clone, Default, Serialize)]
pub(crate) struct Digest {
    pub since_ts: i64,
    pub until_ts: i64,
    /// Episodes recorded in the window (all sources).
    pub episodes: i64,
    /// Todo-change episodes (`source = 'todo'`).
    pub todo_changes: i64,
    /// Agent episodes (`source = 'agent'`).
    pub agent_episodes: i64,
    pub agent_activity: Vec<AgentActivity>,
    /// New facts in the window, total + by decay class.
    pub new_facts: i64,
    pub new_facts_by_decay: Vec<DecayCount>,
    /// Open (not invalidated) commitments whose t_valid falls in the window.
    pub open_commitments: i64,
    pub open_commitment_statements: Vec<String>,
    pub top_entities: Vec<EntityCount>,
    /// Highest-confidence new fact statements, for the caller's prose.
    pub new_fact_samples: Vec<String>,
}

/// J2 "catch me up": counts + highlights across `[since_ts, until_ts]`.
pub(crate) fn digest(
    conn: &rusqlite::Connection,
    since_ts: i64,
    until_ts: i64,
) -> Result<Digest, String> {
    let (s, u) = if since_ts <= until_ts { (since_ts, until_ts) } else { (until_ts, since_ts) };
    let mut d = Digest { since_ts: s, until_ts: u, ..Digest::default() };

    d.episodes = scalar_i64(conn, "SELECT COUNT(*) FROM episodes WHERE ts BETWEEN ?1 AND ?2", s, u)?;
    d.todo_changes = scalar_i64(
        conn,
        "SELECT COUNT(*) FROM episodes WHERE source = 'todo' AND ts BETWEEN ?1 AND ?2",
        s,
        u,
    )?;
    d.agent_episodes = scalar_i64(
        conn,
        "SELECT COUNT(*) FROM episodes WHERE source = 'agent' AND ts BETWEEN ?1 AND ?2",
        s,
        u,
    )?;

    let mut stmt = conn
        .prepare(
            "SELECT origin, COUNT(*) FROM episodes
             WHERE source = 'agent' AND ts BETWEEN ?1 AND ?2
             GROUP BY origin ORDER BY COUNT(*) DESC LIMIT 10",
        )
        .map_err(|e| format!("digest: {e}"))?;
    let rows = stmt
        .query_map(params![s, u], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
        .map_err(|e| format!("digest: {e}"))?;
    for row in rows {
        let (origin, count) = row.map_err(|e| format!("digest: {e}"))?;
        d.agent_activity.push(AgentActivity { origin, episodes: count });
    }

    let mut stmt = conn
        .prepare(
            "SELECT decay_class, COUNT(*) FROM facts
             WHERE t_ingested BETWEEN ?1 AND ?2
             GROUP BY decay_class ORDER BY COUNT(*) DESC",
        )
        .map_err(|e| format!("digest: {e}"))?;
    let rows = stmt
        .query_map(params![s, u], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
        .map_err(|e| format!("digest: {e}"))?;
    for row in rows {
        let (decay_class, count) = row.map_err(|e| format!("digest: {e}"))?;
        d.new_facts += count;
        d.new_facts_by_decay.push(DecayCount { decay_class, count });
    }

    d.open_commitments = scalar_i64(
        conn,
        "SELECT COUNT(*) FROM facts
         WHERE decay_class = 'commitment' AND t_invalid IS NULL AND t_ingested BETWEEN ?1 AND ?2",
        s,
        u,
    )?;
    d.open_commitment_statements = string_list_decrypted(
        conn,
        "SELECT id, statement, enc FROM facts
         WHERE decay_class = 'commitment' AND t_invalid IS NULL AND t_ingested BETWEEN ?1 AND ?2
         ORDER BY confidence DESC LIMIT 10",
        s,
        u,
    )?;

    let mut stmt = conn
        .prepare(
            "SELECT e.id, e.name, COUNT(*) AS mentions
             FROM entities e
             JOIN facts f ON (f.subject = e.id OR f.object = e.id)
             WHERE f.t_ingested BETWEEN ?1 AND ?2
             GROUP BY e.id ORDER BY mentions DESC LIMIT 10",
        )
        .map_err(|e| format!("digest: {e}"))?;
    let rows = stmt
        .query_map(params![s, u], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?))
        })
        .map_err(|e| format!("digest: {e}"))?;
    for row in rows {
        let (id, name, mentions) = row.map_err(|e| format!("digest: {e}"))?;
        d.top_entities.push(EntityCount { entity_id: id, name, mentions });
    }

    d.new_fact_samples = string_list_decrypted(
        conn,
        "SELECT id, statement, enc FROM facts
         WHERE t_ingested BETWEEN ?1 AND ?2
         ORDER BY confidence DESC LIMIT 5",
        s,
        u,
    )?;
    Ok(d)
}

// ---------------------------------------------------------------------------
// fact management (writes; callers hold write_lock)
// ---------------------------------------------------------------------------

/// Delete a fact + its `fact_sources`, edges pinned to it, and its embedding
/// row, in ONE transaction. Returns false when no such fact exists.
///
/// Also writes a tombstone in the same transaction. Without one, "never seen"
/// and "deleted on purpose" are indistinguishable to `sync::merge_fact`, whose
/// unknown-id branch inserts anything it does not recognise — so a deleted fact
/// walked back in from any blob still carrying it. The tombstone is the id and
/// a timestamp, nothing else, and it is kept forever: an expiring tombstone is
/// just a resurrection on a delay.
///
/// This covers rejecting a staged fact too, which deletes through here.
pub(crate) fn delete_fact(conn: &rusqlite::Connection, id: &str) -> Result<bool, String> {
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
    tx.execute("DELETE FROM fact_sources WHERE fact_id = ?1", params![id])
        .map_err(|e| e.to_string())?;
    tx.execute("DELETE FROM edges WHERE fact_id = ?1", params![id])
        .map_err(|e| e.to_string())?;
    tx.execute("DELETE FROM embeddings WHERE owner_id = ?1 AND owner_kind = 'fact'", params![id])
        .map_err(|e| e.to_string())?;
    // Read what the fact SAID before deleting it: the tombstone has to record
    // the claim, not just the row. The pipeline mints a fresh id on every
    // re-derivation, so an id-only tombstone let a rejected fact come straight
    // back on the next distillation pass.
    let content: Option<(String, String, Option<String>, String)> = tx
        .query_row(
            "SELECT subject, predicate, object, statement FROM facts WHERE id = ?1",
            params![id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    let gone = tx.execute("DELETE FROM facts WHERE id = ?1", params![id]).map_err(|e| e.to_string())?;
    if gone > 0 {
        let key = content.as_ref().map(|(s, p, o, st)| {
            super::db::fact_content_key(s, p, o.as_deref(), st)
        });
        tx.execute(
            "INSERT OR IGNORE INTO deleted_facts(id, ts, content_key) VALUES (?1, ?2, ?3)",
            params![id, crate::memory::now_ms(), key],
        )
        .map_err(|e| format!("tombstone {id}: {e}"))?;
    }
    tx.commit().map_err(|e| e.to_string())?;
    Ok(gone > 0)
}

/// Update a fact's `statement` and/or `staged` flag. Returns false when the
/// fact does not exist. A statement update does NOT re-embed (WP7 scope);
/// embeddings for an edited statement are refreshed by the pipeline WPs.
pub(crate) fn update_fact(
    conn: &rusqlite::Connection,
    id: &str,
    statement: Option<&str>,
    staged: Option<bool>,
) -> Result<bool, String> {
    // WP10: resolve the write-time encryption decision once. `key` is `Some`
    // exactly when `encrypt` is on (write_key fails closed otherwise).
    let encrypt = encrypt_at_rest_enabled(conn)?;
    let key = crypt::column_write_key(encrypt)?;
    let tx = conn.unchecked_transaction().map_err(|e| e.to_string())?;
    let mut sets: Vec<&str> = Vec::new();
    let mut vals: Vec<SqlValue> = Vec::new();
    if let Some(s) = statement {
        let s = s.trim();
        if s.is_empty() {
            return Err("statement must be non-empty".into());
        }
        let (cell, enc) = crypt::encrypt_or_plain(key.as_ref(), id, s)?;
        sets.push("statement = ?");
        vals.push(SqlValue::Text(cell));
        // The flag moves with the value, in the same UPDATE: a row must never
        // be left claiming an encryption state its payload does not have.
        sets.push("enc = ?");
        vals.push(SqlValue::Integer(i64::from(enc)));
    }
    if let Some(st) = staged {
        sets.push("staged = ?");
        vals.push(SqlValue::Integer(if st { 1 } else { 0 }));
    }
    if sets.is_empty() {
        return Ok(false);
    }
    let sql = format!(
        "UPDATE facts SET {} WHERE id = ?{}",
        sets.join(", "),
        vals.len() + 1
    );
    vals.push(SqlValue::Text(id.to_string()));
    let n = tx
        .execute(&sql, params_from(vals))
        .map_err(|e| format!("memory_fact_update: {e}"))?;
    tx.commit().map_err(|e| e.to_string())?;
    Ok(n > 0)
}

// ---------------------------------------------------------------------------
// Tauri commands
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
pub(crate) struct EpisodeRow {
    pub id: String,
    pub ts: i64,
    pub source: String,
    pub origin: String,
    pub kind: String,
    pub snippet: String,
}

/// The most recent captured episodes, newest first. This is the raw record,
/// before any distillation: without it the UI can only show facts, so a user
/// whose capture is working but whose pipeline has not minted a fact yet sees
/// an empty pane and reasonably concludes nothing was recorded.
pub(crate) fn recent_episodes(
    conn: &rusqlite::Connection,
    limit: usize,
) -> Result<Vec<EpisodeRow>, String> {
    let limit = limit.clamp(1, MAX_LIMIT) as i64;
    let mut stmt = conn
        .prepare(
            "SELECT id, ts, source, origin, kind, text, enc
               FROM episodes ORDER BY ts DESC LIMIT ?1",
        )
        .map_err(|e| format!("recent: {e}"))?;
    let rows = stmt
        .query_map(params![limit], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, i64>(6).unwrap_or(0),
            ))
        })
        .map_err(|e| format!("recent: {e}"))?;
    let mut out = Vec::new();
    let mut tally = crypt::DecryptTally::default();
    for row in rows {
        let (id, ts, source, origin, kind, text, enc) = row.map_err(|e| e.to_string())?;
        let text = tally.open(&id, &text, enc != 0);
        let snippet: String = text.chars().take(240).collect();
        out.push(EpisodeRow { id, ts, source, origin, kind, snippet });
    }
    tally.report("recent");
    Ok(out)
}

/// `memory_query(mode, params_json)`: dispatch the five retrieval modes.
///  - `facts`:   {subject?, predicate?, entity?, entity_types[], trust_tiers[],
///                staged?, decay_classes[], as_of?, include_invalidated?, limit?}
///  - `hops`:    {start_entity, depth?, limit?}
///  - `grep`:    {query, limit?}
///  - `semantic`: {query, limit?}
///  - `digest`:  {since_ts, until_ts}
#[tauri::command]

pub fn memory_query(mode: String, params_json: String) -> Result<Value, String> {
    let conn = db::open()?;
    let p: Value =
        serde_json::from_str(&params_json).map_err(|e| format!("params_json: {e}"))?;
    match mode.as_str() {
        "facts" => {
            let q = parse_fact_query(&p)?;
            Ok(json!({ "mode": "facts", "facts": facts(&conn, &q)? }))
        }
        "hops" => {
            let start_entity = str_param(&p, "start_entity")?;
            let depth = int_param(&p, "depth").unwrap_or(2) as u32;
            let limit = int_param(&p, "limit").unwrap_or(25) as usize;
            let r = hops(&conn, &start_entity, depth, limit)?;
            Ok(json!({ "mode": "hops", "start": r.start, "nodes": r.nodes }))
        }
        "grep" => {
            let query = str_param(&p, "query")?;
            let limit = int_param(&p, "limit").unwrap_or(20) as usize;
            Ok(json!({ "mode": "grep", "query": query, "hits": grep(&conn, &query, limit)? }))
        }
        "semantic" => {
            let query = str_param(&p, "query")?;
            let limit = int_param(&p, "limit").unwrap_or(10) as usize;
            let embed = production_embedder(&conn)?;
            let hits = semantic(&conn, &query, limit, &embed)?;
            Ok(json!({ "mode": "semantic", "hits": hits }))
        }
        "digest" => {
            let since_ts = int_param(&p, "since_ts")?;
            let until_ts = int_param(&p, "until_ts")?;
            let d = digest(&conn, since_ts, until_ts)?;
            Ok(json!({ "mode": "digest", "digest": d }))
        }
        "recent" => {
            let limit = int_param(&p, "limit").unwrap_or(50) as usize;
            Ok(json!({ "mode": "recent", "episodes": recent_episodes(&conn, limit)? }))
        }
        other => Err(format!("unknown memory_query mode: {other}")),
    }
}

#[tauri::command]
pub fn memory_fact_update(
    id: String,
    statement: Option<String>,
    staged: Option<bool>,
) -> Result<Value, String> {
    let _g = crate::memory::write_lock().lock().unwrap_or_else(|e| e.into_inner());
    let conn = db::open()?;
    let ok = update_fact(&conn, &id, statement.as_deref(), staged)?;
    if !ok {
        return Err(format!("fact {id} not found"));
    }
    Ok(json!({ "ok": true, "id": id }))
}

#[tauri::command]
pub fn memory_fact_delete(id: String) -> Result<Value, String> {
    let _g = crate::memory::write_lock().lock().unwrap_or_else(|e| e.into_inner());
    let conn = db::open()?;
    if !delete_fact(&conn, &id)? {
        return Err(format!("fact {id} not found"));
    }
    Ok(json!({ "ok": true, "deleted": id }))
}

/// List staged (awaiting-review) facts, newest first.
#[tauri::command]
pub fn memory_staged_list(limit: Option<u32>) -> Result<Value, String> {
    memory_staged_list_scoped(limit, "{}")
}

/// Staged facts, honouring a caller's grant scoping. The bridge passes the
/// grant-rewritten params here so a narrow grant cannot read every staged fact;
/// Even's own UI calls `memory_staged_list` with no restriction.
pub fn memory_staged_list_scoped(limit: Option<u32>, params_json: &str) -> Result<Value, String> {
    let conn = db::open()?;
    let p: Value = serde_json::from_str(params_json).unwrap_or_else(|_| json!({}));
    let mut q = parse_fact_query(&p)?;
    q.staged = Some(true);
    q.include_invalidated = false;
    q.limit = limit.unwrap_or(50) as usize;
    Ok(json!({ "staged": facts(&conn, &q)? }))
}

/// Decide a staged fact: accept ⇒ `staged = 0`; reject ⇒ delete like
/// `memory_fact_delete`.
#[tauri::command]
pub fn memory_staged_decide(id: String, accept: bool) -> Result<Value, String> {
    let _g = crate::memory::write_lock().lock().unwrap_or_else(|e| e.into_inner());
    let conn = db::open()?;
    if accept {
        if !update_fact(&conn, &id, None, Some(false))? {
            return Err(format!("fact {id} not found"));
        }
    } else if !delete_fact(&conn, &id)? {
        return Err(format!("fact {id} not found"));
    }
    Ok(json!({ "ok": true, "id": id, "accepted": accept }))
}

// ---------------------------------------------------------------------------
// helpers
// ---------------------------------------------------------------------------

fn trimmed(s: Option<&str>) -> Option<&str> {
    s.map(str::trim).filter(|s| !s.is_empty())
}

fn next_ph(vals: &[SqlValue]) -> String {
    format!("?{}", vals.len() + 1)
}

/// Push a value and return the placeholder that will bind it (1-indexed).
fn push_ph(vals: &mut Vec<SqlValue>, v: SqlValue) -> String {
    let ph = format!("?{}", vals.len() + 1);
    vals.push(v);
    ph
}

/// Placeholders for `n` values pushed next; the caller must then push exactly
/// `n` values.
fn in_ph(vals: &mut Vec<SqlValue>, n: usize) -> String {
    let start = vals.len() + 1;
    (start..start + n)
        .map(|i| format!("?{i}"))
        .collect::<Vec<_>>()
        .join(",")
}

fn params_from(vals: Vec<SqlValue>) -> impl rusqlite::Params {
    rusqlite::params_from_iter(vals)
}

/// Resolve an entity by exact name or alias (case-insensitive), returning its
/// id + display name + type.
fn resolve_entity(conn: &rusqlite::Connection, name: &str) -> Result<Option<EntityRef>, String> {
    let name = name.trim();
    if name.is_empty() {
        return Ok(None);
    }
    conn.query_row(
        "SELECT id, name, type FROM entities
         WHERE lower(name) = lower(?1) OR id = ?1
         UNION
         SELECT e.id, e.name, e.type FROM entities e, json_each(e.aliases)
         WHERE lower(json_each.value) = lower(?1)
         LIMIT 1",
        params![name],
        |r| Ok(EntityRef { id: r.get(0)?, name: r.get(1)?, entity_type: r.get(2)? }),
    )
    .map(Some)
    .or_else(|e| match e {
        rusqlite::Error::QueryReturnedNoRows => Ok(None),
        other => Err(other.to_string()),
    })
}

/// Entity ids matching a name/alias exactly (case-insensitive).
fn entity_ids_for_name(conn: &rusqlite::Connection, name: &str) -> Result<Vec<String>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT id FROM entities WHERE lower(name) = lower(?1)
             UNION
             SELECT e.id FROM entities e, json_each(e.aliases) WHERE lower(json_each.value) = lower(?1)",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![name], |r| r.get::<_, String>(0))
        .map_err(|e| e.to_string())?;
    rows.collect::<Result<_, _>>().map_err(|e| e.to_string())
}

fn entities_by_id(
    conn: &rusqlite::Connection,
    ids: &[&str],
) -> Result<HashMap<String, EntityRef>, String> {
    let mut out = HashMap::new();
    if ids.is_empty() {
        return Ok(out);
    }
    let mut vals: Vec<SqlValue> = Vec::new();
    let mut phs: Vec<String> = Vec::new();
    for id in ids {
        phs.push(next_ph(&vals));
        vals.push(SqlValue::Text(id.to_string()));
    }
    let sql = format!(
        "SELECT id, name, type FROM entities WHERE id IN ({})",
        phs.join(",")
    );
    let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params_from(vals), |r| {
            Ok(EntityRef { id: r.get(0)?, name: r.get(1)?, entity_type: r.get(2)? })
        })
        .map_err(|e| e.to_string())?;
    for row in rows {
        let e = row.map_err(|e| e.to_string())?;
        out.insert(e.id.clone(), e);
    }
    Ok(out)
}

fn facts_by_ids(
    conn: &rusqlite::Connection,
    ids: &[&str],
) -> Result<HashMap<String, FactRow>, String> {
    let mut out = HashMap::new();
    if ids.is_empty() {
        return Ok(out);
    }
    let mut vals: Vec<SqlValue> = Vec::new();
    let mut phs: Vec<String> = Vec::new();
    for id in ids {
        phs.push(next_ph(&vals));
        vals.push(SqlValue::Text(id.to_string()));
    }
    let sql = format!(
        "SELECT id, subject, predicate, object, statement, t_valid, t_invalid,
                t_ingested, confidence, trust_tier, actor, decay_class, invalidated_by, staged, enc
         FROM facts WHERE id IN ({})",
        phs.join(",")
    );
    let mut stmt = conn.prepare(&sql).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params_from(vals), row_to_fact)
        .map_err(|e| e.to_string())?;
    let mut tally = crypt::DecryptTally::default();
    for row in rows {
        let (mut f, enc) = row.map_err(|e| e.to_string())?;
        // WP10: decrypt the statement at rest, isolating per-row failures.
        f.statement = tally.open(&f.id, &f.statement, enc);
        f.sources = fact_sources(conn, &f.id)?;
        f.source_details = fact_source_details(conn, &f.id)?;
        out.insert(f.id.clone(), f);
    }
    tally.report("facts_by_ids");
    Ok(out)
}

fn decode_vec(blob: &[u8]) -> Option<Vec<f32>> {
    if blob.len() % 4 != 0 {
        return None;
    }
    Some(
        blob.chunks_exact(4)
            .map(|c| f32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect(),
    )
}

fn normalized(v: &[f32]) -> Vec<f32> {
    let norm: f32 = v.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm == 0.0 {
        vec![]
    } else {
        v.iter().map(|x| x / norm).collect()
    }
}

/// Cosine between a pre-normalized query vector and a raw stored vector.
fn cosine_from_normalized(qn: &[f32], v: &[f32]) -> f32 {
    if qn.is_empty() || qn.len() != v.len() {
        return 0.0;
    }
    let mut dot = 0.0;
    let mut nv = 0.0;
    for (a, b) in qn.iter().zip(v.iter()) {
        dot += a * b;
        nv += b * b;
    }
    if nv == 0.0 {
        0.0
    } else {
        dot / nv.sqrt()
    }
}

fn scalar_i64(
    conn: &rusqlite::Connection,
    sql: &str,
    s: i64,
    u: i64,
) -> Result<i64, String> {
    conn.query_row(sql, params![s, u], |r| r.get(0)).map_err(|e| e.to_string())
}

/// Run `sql` (which must SELECT `id, <text column>, enc` and bind `[s, u]`) and
/// return the decrypted values (WP10). A cell that cannot be opened becomes the
/// placeholder rather than failing the digest — one poisoned statement must not
/// blank the whole "catch me up".
fn string_list_decrypted(
    conn: &rusqlite::Connection,
    sql: &str,
    s: i64,
    u: i64,
) -> Result<Vec<String>, String> {
    let mut stmt = conn.prepare(sql).map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![s, u], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)? != 0))
        })
        .map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    let mut tally = crypt::DecryptTally::default();
    for row in rows {
        let (id, val, enc) = row.map_err(|e| e.to_string())?;
        out.push(tally.open(&id, &val, enc));
    }
    tally.report("digest");
    Ok(out)
}

fn str_param(p: &Value, key: &str) -> Result<String, String> {
    p.get(key)
        .and_then(|v| v.as_str())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| format!("missing or empty '{key}' param"))
}

fn int_param(p: &Value, key: &str) -> Result<i64, String> {
    p.get(key)
        .and_then(|v| v.as_i64())
        .ok_or_else(|| format!("missing or non-integer '{key}' param"))
}

fn str_list_param(p: &Value, key: &str) -> Vec<String> {
    p.get(key)
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(|x| x.as_str().map(String::from)).collect())
        .unwrap_or_default()
}

fn parse_fact_query(p: &Value) -> Result<FactQuery, String> {
    Ok(FactQuery {
        subject: p.get("subject").and_then(|v| v.as_str()).map(String::from),
        predicate: p.get("predicate").and_then(|v| v.as_str()).map(String::from),
        entity: p.get("entity").and_then(|v| v.as_str()).map(String::from),
        entity_types: str_list_param(p, "entity_types"),
        trust_tiers: str_list_param(p, "trust_tiers"),
        staged: p.get("staged").and_then(|v| v.as_bool()),
        decay_classes: str_list_param(p, "decay_classes"),
        as_of: p.get("as_of").and_then(|v| v.as_i64()),
        since: p.get("since").and_then(|v| v.as_i64()),
        include_invalidated: p.get("include_invalidated").and_then(|v| v.as_bool()).unwrap_or(false),
        limit: p.get("limit").and_then(|v| v.as_u64()).unwrap_or(25) as usize,
    })
}

/// Production embedder for the `semantic` mode: uses the `embed.model`
/// setting, else the currently-running embedding model. Errors when neither
/// is available.
fn production_embedder(
    conn: &rusqlite::Connection,
) -> Result<Box<dyn Fn(&str) -> Result<Vec<f32>, String>>, String> {
    let model = crate::memory::pipeline::read_setting(conn, "embed.model")
        .and_then(|v| v.as_str().map(String::from))
        .filter(|s| !s.trim().is_empty())
        .or_else(crate::integrations::llms::running_embedding_model_id)
        .ok_or_else(|| "no embedding model configured or running".to_string())?;
    Ok(Box::new(move |query: &str| {
        let mut v = tauri::async_runtime::block_on(crate::integrations::llms::llms_embed(
            model.clone(),
            vec![query.to_string()],
        ))?;
        if v.is_empty() || v[0].is_empty() {
            return Err("embedding model returned an empty vector".into());
        }
        Ok(v.remove(0))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_env_lock;

    fn sandbox() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("even-memory-query-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("HOME", &dir);
        dir
    }

    fn insert_episode(conn: &rusqlite::Connection, id: &str, ts: i64, source: &str, origin: &str, kind: &str, text: &str) {
        let hash = format!("{id}{id}{id}{id}{id}{id}{id}{id}{id}{id}");
        conn.execute(
            "INSERT INTO episodes(id, ts, source, session, origin, kind, hash, text, attention, meta)
             VALUES (?1, ?2, ?3, 's', ?4, ?5, ?6, ?7, '{}', '{}')",
            params![id, ts, source, origin, kind, hash, text],
        )
        .unwrap();
        conn.execute("INSERT INTO episodes_fts(id, body) VALUES (?1, ?2)", params![id, text])
            .unwrap();
    }

    fn insert_entity(conn: &rusqlite::Connection, id: &str, etype: &str, name: &str) {
        conn.execute(
            "INSERT INTO entities(id, type, name, aliases) VALUES (?1, ?2, ?3, ?4)",
            params![id, etype, name, json!([name]).to_string()],
        )
        .unwrap();
    }

    #[allow(clippy::too_many_arguments)]
    fn insert_fact(
        conn: &rusqlite::Connection,
        id: &str,
        subject: &str,
        predicate: &str,
        object: Option<&str>,
        statement: &str,
        t_valid: Option<i64>,
        t_invalid: Option<i64>,
        t_ingested: i64,
        confidence: f64,
        trust_tier: &str,
        decay_class: &str,
        staged: i64,
    ) {
        conn.execute(
            "INSERT INTO facts(id, subject, predicate, object, statement, t_valid, t_invalid,
                               t_ingested, confidence, trust_tier, actor, decay_class, staged)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 'harvester', ?11, ?12)",
            params![id, subject, predicate, object, statement, t_valid, t_invalid, t_ingested,
                    confidence, trust_tier, decay_class, staged],
        )
        .unwrap();
    }

    fn source(conn: &rusqlite::Connection, fact_id: &str, episode_id: &str) {
        conn.execute(
            "INSERT INTO fact_sources(fact_id, episode_id) VALUES (?1, ?2)",
            params![fact_id, episode_id],
        )
        .unwrap();
    }

    fn blob(v: &[f32]) -> Vec<u8> {
        v.iter().flat_map(|f| f.to_le_bytes()).collect()
    }

    fn embed_row(conn: &rusqlite::Connection, owner_id: &str, owner_kind: &str, v: &[f32]) {
        conn.execute(
            "INSERT INTO embeddings(owner_id, owner_kind, model, dim, vec) VALUES (?1, ?2, 'test', ?3, ?4)",
            params![owner_id, owner_kind, v.len() as i64, blob(v)],
        )
        .unwrap();
    }

    fn fact_ids(rows: &[FactRow]) -> Vec<String> {
        rows.iter().map(|f| f.id.clone()).collect()
    }

    // ---------- facts: point-in-time + staged + filters ----------

    #[test]
    fn as_of_point_in_time() {
        let _env = test_env_lock();
        let _dir = sandbox();
        let conn = db::open().unwrap();
        insert_fact(&conn, "f_invalidated_later", "s", "p", None, "old", Some(100), Some(200), 50, 0.9, "user_stated", "ephemeral", 0);
        insert_fact(&conn, "f_still_valid", "s", "p", None, "current", Some(100), None, 50, 0.9, "user_stated", "ephemeral", 0);
        source(&conn, "f_invalidated_later", "e1");
        source(&conn, "f_still_valid", "e1");

        // A fact invalidated at 200 is still visible as-of 150.
        let q = FactQuery { as_of: Some(150), limit: 10, ..FactQuery::default() };
        let got = facts(&conn, &q).unwrap();
        assert!(fact_ids(&got).contains(&"f_invalidated_later".to_string()), "must be visible as-of before invalidation");
        assert!(fact_ids(&got).contains(&"f_still_valid".to_string()));

        // As-of 250 the invalidated one is gone.
        let q = FactQuery { as_of: Some(250), limit: 10, ..FactQuery::default() };
        let got = facts(&conn, &q).unwrap();
        assert!(!fact_ids(&got).contains(&"f_invalidated_later".to_string()));
        assert!(fact_ids(&got).contains(&"f_still_valid".to_string()));

        // Default (no as_of): invalidated facts are excluded.
        let got = facts(&conn, &FactQuery { limit: 10, ..FactQuery::default() }).unwrap();
        assert_eq!(fact_ids(&got), vec!["f_still_valid"]);

        // include_invalidated lifts that default.
        let got = facts(&conn, &FactQuery { include_invalidated: true, limit: 10, ..FactQuery::default() }).unwrap();
        assert_eq!(fact_ids(&got).len(), 2);
    }

    #[test]
    fn staged_filtering() {
        let _env = test_env_lock();
        let _dir = sandbox();
        let conn = db::open().unwrap();
        insert_fact(&conn, "f_staged", "s", "p", None, "st", Some(1), None, 1, 0.9, "dom", "ephemeral", 1);
        insert_fact(&conn, "f_committed", "s", "p", None, "st", Some(1), None, 1, 0.9, "user_stated", "ephemeral", 0);

        let staged = facts(&conn, &FactQuery { staged: Some(true), limit: 10, ..FactQuery::default() }).unwrap();
        assert_eq!(fact_ids(&staged), vec!["f_staged"]);
        let unstaged = facts(&conn, &FactQuery { staged: Some(false), limit: 10, ..FactQuery::default() }).unwrap();
        assert_eq!(fact_ids(&unstaged), vec!["f_committed"]);
        let both = facts(&conn, &FactQuery { limit: 10, ..FactQuery::default() }).unwrap();
        assert_eq!(fact_ids(&both).len(), 2);
    }

    #[test]
    fn facts_carry_source_episodes_and_obey_filters() {
        let _env = test_env_lock();
        let _dir = sandbox();
        let conn = db::open().unwrap();
        insert_entity(&conn, "ent_redis", "service", "redis");
        insert_fact(&conn, "f1", "ent_redis", "used_for", None, "redis for caching", None, None, 10, 0.9, "user_stated", "ephemeral", 0);
        source(&conn, "f1", "e_a");
        source(&conn, "f1", "e_b");
        insert_fact(&conn, "f2", "s", "likes", Some("ent_redis"), "likes redis", None, None, 20, 0.4, "dom", "preference", 0);

        // Receipts: both source episodes come back.
        let got = facts(&conn, &FactQuery { subject: Some("ent_redis".into()), limit: 10, ..FactQuery::default() }).unwrap();
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].sources, vec!["e_a", "e_b"]);

        // Entity-name filter matches subject OR object.
        let got = facts(&conn, &FactQuery { entity: Some("redis".into()), limit: 10, ..FactQuery::default() }).unwrap();
        assert_eq!(fact_ids(&got).len(), 2, "subject and object both reference redis");

        // Entity-type filter keeps facts TOUCHING a 'service' entity, whether it
        // is the subject (f1) or the object (f2).
        let got = facts(&conn, &FactQuery { entity_types: vec!["service".into()], limit: 10, ..FactQuery::default() }).unwrap();
        let mut ids = fact_ids(&got);
        ids.sort();
        assert_eq!(ids, vec!["f1", "f2"]);

        // Predicate filter.
        let got = facts(&conn, &FactQuery { predicate: Some("likes".into()), limit: 10, ..FactQuery::default() }).unwrap();
        assert_eq!(fact_ids(&got), vec!["f2"]);
    }

    // ---------- hops ----------

    #[test]
    fn hops_depth_cap_and_cycle_safety() {
        let _env = test_env_lock();
        let _dir = sandbox();
        let conn = db::open().unwrap();
        for (id, name) in [("ent_a", "a"), ("ent_b", "b"), ("ent_c", "c"), ("ent_d", "d")] {
            insert_entity(&conn, id, "artifact", name);
        }
        conn.execute(
            "INSERT INTO edges(id, src, dst, rel, fact_id) VALUES
             ('e1', 'ent_a', 'ent_b', 'rel', NULL),
             ('e2', 'ent_b', 'ent_c', 'rel', NULL),
             ('e3', 'ent_c', 'ent_d', 'rel', NULL),
             ('e4', 'ent_c', 'ent_a', 'rel', NULL)",
            [],
        )
        .unwrap();

        // depth 1: direct neighbours only. Edges are UNDIRECTED for traversal,
        // so ent_c counts (e4 is c->a) as well as ent_b (e1 is a->b).
        let r = hops(&conn, "a", 1, 100).unwrap();
        let mut ids: Vec<String> = r.nodes.iter().map(|n| n.id.clone()).collect();
        ids.sort();
        assert_eq!(ids, vec!["ent_b", "ent_c"]);
        assert!(r.nodes.iter().all(|n| n.depth == 1));
        assert!(!ids.contains(&"ent_d".to_string()), "depth 1 must not reach d");

        // depth 4 from a: b, c, d reachable; the a->b->c->a cycle is pruned
        // (a is already on the path), so it cannot loop forever.
        let r = hops(&conn, "a", 4, 100).unwrap();
        let mut ids: Vec<String> = r.nodes.iter().map(|n| n.id.clone()).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids, vec!["ent_b", "ent_c", "ent_d"]);
        assert!(r.nodes.iter().all(|n| n.depth <= 4));

        // entity names resolve case-insensitively.
        let r = hops(&conn, "A", 4, 100).unwrap();
        let mut ids: Vec<String> = r.nodes.iter().map(|n| n.id.clone()).collect();
        ids.sort();
        ids.dedup();
        assert_eq!(ids, vec!["ent_b", "ent_c", "ent_d"]);

        // Unknown start: empty, not an error.
        let r = hops(&conn, "no_such_entity", 4, 100).unwrap();
        assert!(r.start.is_none());
        assert!(r.nodes.is_empty());

        // depth is clamped to the max.
        let r = hops(&conn, "a", 99, 100).unwrap();
        assert!(r.nodes.iter().all(|n| n.depth <= 4));
    }

    #[test]
    fn hops_carry_the_connecting_fact() {
        let _env = test_env_lock();
        let _dir = sandbox();
        let conn = db::open().unwrap();
        insert_entity(&conn, "ent_a", "artifact", "a");
        insert_entity(&conn, "ent_b", "artifact", "b");
        insert_fact(&conn, "f_link", "ent_a", "links", Some("ent_b"), "a links to b", None, None, 1, 0.9, "user_stated", "ephemeral", 0);
        source(&conn, "f_link", "e1");
        conn.execute(
            "INSERT INTO edges(id, src, dst, rel, fact_id) VALUES ('e1', 'ent_a', 'ent_b', 'links', 'f_link')",
            [],
        )
        .unwrap();

        let r = hops(&conn, "a", 2, 10).unwrap();
        assert_eq!(r.nodes.len(), 1);
        let n = &r.nodes[0];
        assert_eq!(n.id, "ent_b");
        assert_eq!(n.via.as_ref().unwrap().fact_id.as_deref(), Some("f_link"));
        assert_eq!(n.fact.as_ref().unwrap().id, "f_link");
        assert_eq!(n.entity.as_ref().unwrap().name, "b");
    }

    // ---------- grep ----------

    #[test]
    fn grep_fts_hostile_input() {
        let _env = test_env_lock();
        let _dir = sandbox();
        let conn = db::open().unwrap();
        insert_episode(&conn, "e_hello", 10, "terminal", "o", "output", "hello world");
        insert_episode(&conn, "e_foo", 20, "terminal", "o", "output", "foo AND \"bar");
        insert_episode(&conn, "e_other", 30, "terminal", "o", "output", "near x target");

        // Plain phrase search.
        let hits = grep(&conn, "hello", 10).unwrap();
        assert!(hits.iter().any(|h| h.episode_id == "e_hello"));
        assert_eq!(hits[0].ts, 10);
        assert_eq!(hits[0].source, "terminal");

        // FTS-hostile input: an unbalanced quote and bare operators must not
        // error; every token is treated as a literal phrase.
        let hits = grep(&conn, "foo AND \"bar", 10).unwrap();
        assert!(hits.iter().any(|h| h.episode_id == "e_foo"), "phrase must match verbatim text: {hits:?}");
        assert!(!hits.iter().any(|h| h.episode_id == "e_hello"), "AND/quote must be literal, not operators");

        // A lone unbalanced quote must not error either.
        let hits = grep(&conn, "\"unbalanced", 10).unwrap();
        assert!(hits.is_empty() || !hits.iter().any(|h| h.episode_id == "e_hello"));

        // NEAR is literal: "NEAR x" matches the episode containing those words.
        let hits = grep(&conn, "NEAR x", 10).unwrap();
        assert!(hits.iter().any(|h| h.episode_id == "e_other"));

        // Empty query returns nothing, not an error.
        assert!(grep(&conn, "   ", 10).unwrap().is_empty());
    }

    #[test]
    fn sanitize_fts_query_cannot_raise_syntax_errors() {
        for hostile in ["foo AND \"bar", "a OR b NOT c", "NEAR( a , b )", "\"\"", "*:(", "hello) world", "a b ( c )"] {
            let q = sanitize_fts_query(hostile);
            assert!(!q.is_empty(), "empty sanitization for {hostile:?}");
            assert!(q.contains('"'));
        }
        assert_eq!(sanitize_fts_query("plain words"), "\"plain\" \"words\"");
    }

    // ---------- semantic ----------

    #[test]
    fn semantic_orders_by_cosine_with_fake_embedder() {
        let _env = test_env_lock();
        let _dir = sandbox();
        let conn = db::open().unwrap();
        insert_episode(&conn, "e_x", 1, "terminal", "o", "output", "about apples");
        insert_episode(&conn, "e_y", 2, "terminal", "o", "output", "about bananas");
        embed_row(&conn, "e_x", "episode", &[1.0, 0.0, 0.0]);
        embed_row(&conn, "e_y", "episode", &[0.0, 1.0, 0.0]);

        // Fake embedder: a query vector close to e_x's embedding.
        let embed = |_: &str| -> Result<Vec<f32>, String> { Ok(vec![0.9, 0.1, 0.0]) };
        let hits = semantic(&conn, "apples", 10, &embed).unwrap();
        assert_eq!(hits.len(), 2);
        assert_eq!(hits[0].owner_id, "e_x", "closest vector must rank first");
        assert_eq!(hits[0].owner_kind, "episode");
        assert!(hits[0].score > hits[1].score);
        assert_eq!(hits[0].excerpt.as_deref(), Some("about apples"));

        // limit truncates.
        let hits = semantic(&conn, "apples", 1, &embed).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].owner_id, "e_x");

        // Embedder failure propagates as an Err.
        let boom = |_: &str| -> Result<Vec<f32>, String> { Err("model not running".into()) };
        assert!(semantic(&conn, "x", 10, &boom).is_err());
    }

    #[test]
    fn semantic_skips_gracefully_when_no_embeddings() {
        let _env = test_env_lock();
        let _dir = sandbox();
        let conn = db::open().unwrap();
        let embed = |_: &str| -> Result<Vec<f32>, String> { Ok(vec![1.0, 0.0]) };
        assert!(semantic(&conn, "anything", 10, &embed).unwrap().is_empty());
    }

    // ---------- digest ----------

    #[test]
    fn digest_counts_and_highlights() {
        let _env = test_env_lock();
        let _dir = sandbox();
        let conn = db::open().unwrap();
        // Episodes in the window [1000, 2000].
        insert_episode(&conn, "e_agent1", 1500, "agent", "claude", "chat_turn", "agent said hi");
        insert_episode(&conn, "e_agent2", 1600, "agent", "codex", "chat_turn", "agent ran a command");
        insert_episode(&conn, "e_todo", 1400, "todo", "/folder", "todo", "checked off a todo");
        insert_episode(&conn, "e_term", 1200, "terminal", "o", "output", "built the app");
        insert_episode(&conn, "e_outside", 500, "terminal", "o", "output", "too old");

        // Facts in the window.
        insert_entity(&conn, "ent_redis", "service", "redis");
        insert_fact(&conn, "f_commit", "ent_user", "committed_to", None, "will ship by Friday", Some(1500), None, 1500, 0.8, "user_stated", "commitment", 1);
        insert_fact(&conn, "f_pref", "ent_redis", "preferred", None, "prefers redis", Some(1300), None, 1300, 0.6, "user_stated", "preference", 0);
        insert_fact(&conn, "f_eph", "ent_redis", "used", None, "used redis today", Some(1400), None, 1400, 0.5, "dom", "ephemeral", 1);
        // A commitment invalidated in the window is NOT open.
        insert_fact(&conn, "f_commit_done", "ent_user", "committed_to", None, "finished the old thing", Some(1100), Some(1500), 1100, 0.7, "user_stated", "commitment", 1);
        // Fact outside the window is not counted.
        insert_fact(&conn, "f_old", "s", "p", None, "old fact", Some(400), None, 400, 0.9, "api", "ephemeral", 0);

        let d = digest(&conn, 1000, 2000).unwrap();
        assert_eq!(d.since_ts, 1000);
        assert_eq!(d.until_ts, 2000);
        assert_eq!(d.episodes, 4, "only in-window episodes count");
        assert_eq!(d.todo_changes, 1);
        assert_eq!(d.agent_episodes, 2);
        let origins: Vec<String> = d.agent_activity.iter().map(|a| a.origin.clone()).collect();
        assert!(origins.contains(&"claude".to_string()) && origins.contains(&"codex".to_string()));

        assert_eq!(d.new_facts, 4, "four facts ingested in the window");
        let decay_total: i64 = d.new_facts_by_decay.iter().map(|c| c.count).sum();
        assert_eq!(decay_total, 4);
        assert_eq!(d.open_commitments, 1, "only the non-invalidated commitment is open");
        assert_eq!(d.open_commitment_statements.len(), 1);
        assert!(d.open_commitment_statements[0].contains("Friday"));

        // redis referenced by 2 facts in the window (pref + eph).
        let redis = d.top_entities.iter().find(|e| e.entity_id == "ent_redis").unwrap();
        assert_eq!(redis.mentions, 2);
        assert_eq!(d.new_fact_samples.len(), 4);
        // Reversed window is normalised.
        let d2 = digest(&conn, 2000, 1000).unwrap();
        assert_eq!(d2.since_ts, 1000);
        assert_eq!(d2.until_ts, 2000);
        assert_eq!(d2.new_facts, 4);
    }

    // ---------- fact management ----------

    #[test]
    fn fact_delete_cascade_completeness() {
        let _env = test_env_lock();
        let _dir = sandbox();
        let conn = db::open().unwrap();
        insert_episode(&conn, "e1", 1, "terminal", "o", "output", "text");
        insert_fact(&conn, "f_del", "s", "p", None, "to delete", None, None, 1, 0.9, "user_stated", "ephemeral", 0);
        source(&conn, "f_del", "e1");
        conn.execute(
            "INSERT INTO edges(id, src, dst, rel, fact_id) VALUES ('edg', 'ent_a', 'ent_b', 'links', 'f_del')",
            [],
        )
        .unwrap();
        embed_row(&conn, "f_del", "fact", &[1.0, 0.0]);

        assert!(delete_fact(&conn, "f_del").unwrap());
        assert_eq!(count(&conn, "facts"), 0);
        assert_eq!(count(&conn, "fact_sources"), 0);
        assert_eq!(count(&conn, "edges"), 0);
        assert_eq!(count(&conn, "embeddings"), 0);

        // Deleting a missing fact returns false (not an error).
        assert!(!delete_fact(&conn, "f_del").unwrap());
    }

    #[test]
    fn fact_update_changes_statement_and_staging() {
        let _env = test_env_lock();
        let _dir = sandbox();
        let conn = db::open().unwrap();
        insert_fact(&conn, "f1", "s", "p", None, "old statement", None, None, 1, 0.9, "user_stated", "ephemeral", 1);

        assert!(update_fact(&conn, "f1", Some("new statement"), Some(false)).unwrap());
        let (statement, staged): (String, i64) = conn
            .query_row("SELECT statement, staged FROM facts WHERE id = 'f1'", [], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap();
        assert_eq!(statement, "new statement");
        assert_eq!(staged, 0);

        // Blank statement is rejected.
        assert!(update_fact(&conn, "f1", Some("   "), None).is_err());
        // No fields → not found semantics (false, no change).
        assert!(!update_fact(&conn, "f1", None, None).unwrap());
    }

    #[test]
    fn staged_list_and_decide() {
        let _env = test_env_lock();
        let _dir = sandbox();
        insert_fact(&db::open().unwrap(), "f_staged", "s", "p", None, "awaiting", None, None, 1, 0.9, "dom", "ephemeral", 1);
        insert_fact(&db::open().unwrap(), "f_committed", "s", "p", None, "committed", None, None, 1, 0.9, "user_stated", "ephemeral", 0);

        let listed = memory_staged_list(None).unwrap();
        assert_eq!(listed["staged"].as_array().unwrap().len(), 1);
        assert_eq!(listed["staged"][0]["id"], "f_staged");

        // Accept → staged flips to 0.
        let conn = db::open().unwrap();
        assert!(update_fact(&conn, "f_staged", None, Some(false)).unwrap());
        assert!(memory_staged_list(None).unwrap()["staged"].as_array().unwrap().is_empty());

        // Reject → deletes.
        memory_staged_decide("f_committed".into(), false).unwrap();
        assert!(memory_fact_delete("f_committed".into()).is_err(), "already deleted");
        assert!(memory_staged_decide("f_committed".into(), false).is_err(), "missing fact errors");
    }

    #[test]
    fn memory_query_dispatches_modes() {
        let _env = test_env_lock();
        let _dir = sandbox();
        let conn = db::open().unwrap();
        insert_episode(&conn, "e1", 100, "terminal", "o", "output", "hello world");
        insert_fact(&conn, "f1", "s", "p", None, "a fact", None, None, 100, 0.9, "user_stated", "ephemeral", 0);
        source(&conn, "f1", "e1");

        let out = memory_query("facts".into(), json!({"limit": 5}).to_string()).unwrap();
        assert_eq!(out["facts"].as_array().unwrap().len(), 1);
        assert_eq!(out["facts"][0]["sources"][0], "e1");

        let out = memory_query("grep".into(), json!({"query": "hello"}).to_string()).unwrap();
        assert_eq!(out["hits"].as_array().unwrap().len(), 1);

        let out = memory_query("digest".into(), json!({"since_ts": 0, "until_ts": 9999}).to_string()).unwrap();
        assert_eq!(out["digest"]["episodes"], 1);
        assert_eq!(out["digest"]["new_facts"], 1);

        let out = memory_query("hops".into(), json!({"start_entity": "nope", "depth": 2}).to_string()).unwrap();
        assert!(out["start"].is_null());
        assert!(out["nodes"].as_array().unwrap().is_empty());

        // Unknown mode errors.
        assert!(memory_query("bogus".into(), json!({}).to_string()).is_err());
        // Missing required params error.
        assert!(memory_query("grep".into(), json!({}).to_string()).is_err());
        assert!(memory_query("digest".into(), json!({"since_ts": 0}).to_string()).is_err());
    }

    #[test]
    fn facts_read_mixed_plaintext_and_encrypted_rows() {
        let _env = test_env_lock();
        let _dir = sandbox();
        let key = crate::memory::crypt::install_test_key();
        let conn = db::open().unwrap();
        // One PRE-encryption plaintext fact and one ciphertext fact (encrypted
        // with the same test key) side by side.
        insert_fact(&conn, "f_plain", "s", "p", None, "old plaintext", None, None, 1, 0.5, "api", "ephemeral", 0);
        let enc = crate::memory::crypt::encrypt_field(&key, "f_enc", "new encrypted").unwrap();
        conn.execute(
            "INSERT INTO facts(id, subject, predicate, statement, t_ingested, confidence, trust_tier, actor, decay_class, enc)
             VALUES ('f_enc', 's', 'p', ?1, 2, 0.9, 'user_stated', 'harvester', 'ephemeral', 1)",
            rusqlite::params![enc],
        )
        .unwrap();

        let got = facts(&conn, &FactQuery { limit: 10, ..FactQuery::default() }).unwrap();
        let by_id: HashMap<String, String> = got.iter().map(|f| (f.id.clone(), f.statement.clone())).collect();
        assert_eq!(by_id.get("f_plain").map(String::as_str), Some("old plaintext"), "plaintext row passes through the sniff");
        assert_eq!(by_id.get("f_enc").map(String::as_str), Some("new encrypted"), "ciphertext row decrypts transparently");
        crate::memory::crypt::clear_test_key();
    }

    #[test]
    fn digest_decrypts_statement_highlights() {
        let _env = test_env_lock();
        let _dir = sandbox();
        let key = crate::memory::crypt::install_test_key();
        let conn = db::open().unwrap();
        let enc = crate::memory::crypt::encrypt_field(&key, "f_commit", "will ship by Friday").unwrap();
        conn.execute(
            "INSERT INTO facts(id, subject, predicate, statement, t_valid, t_ingested, confidence, trust_tier, actor, decay_class, staged, enc)
             VALUES ('f_commit', 'u', 'committed_to', ?1, 1500, 1500, 0.8, 'user_stated', 'harvester', 'commitment', 1, 1)",
            rusqlite::params![enc],
        )
        .unwrap();

        let d = digest(&conn, 1000, 2000).unwrap();
        assert_eq!(d.open_commitments, 1);
        assert!(d.open_commitment_statements[0].contains("Friday"), "digest must decrypt commitment statements");
        assert!(d.new_fact_samples[0].contains("Friday"));
        crate::memory::crypt::clear_test_key();
    }

    /// One fact encrypted under a key this machine no longer has must not take
    /// down the whole lookup: it becomes a clearly-marked placeholder and every
    /// other fact still comes back.
    #[test]
    fn one_undecryptable_fact_does_not_abort_the_lookup() {
        let _env = test_env_lock();
        let _dir = sandbox();
        // Encrypt under a key that is then discarded...
        let lost = crate::memory::crypt::install_test_key();
        let poisoned = crate::memory::crypt::encrypt_field(&lost, "f_bad", "written under a lost key").unwrap();
        crate::memory::crypt::clear_test_key();
        // ...and read under a different one.
        let live = crate::memory::crypt::install_test_key();

        let conn = db::open().unwrap();
        conn.execute(
            "INSERT INTO facts(id, subject, predicate, statement, t_ingested, confidence, trust_tier, actor, decay_class, enc)
             VALUES ('f_bad', 's', 'p', ?1, 1, 0.9, 'api', 'harvester', 'ephemeral', 1)",
            rusqlite::params![poisoned],
        )
        .unwrap();
        let good = crate::memory::crypt::encrypt_field(&live, "f_good", "readable statement").unwrap();
        conn.execute(
            "INSERT INTO facts(id, subject, predicate, statement, t_ingested, confidence, trust_tier, actor, decay_class, enc)
             VALUES ('f_good', 's', 'p', ?1, 2, 0.5, 'api', 'harvester', 'ephemeral', 1)",
            rusqlite::params![good],
        )
        .unwrap();

        let got = facts(&conn, &FactQuery { limit: 10, ..FactQuery::default() }).unwrap();
        assert_eq!(got.len(), 2, "the bad row must not abort the call");
        let by_id: HashMap<String, String> =
            got.iter().map(|f| (f.id.clone(), f.statement.clone())).collect();
        assert_eq!(
            by_id.get("f_bad").map(String::as_str),
            Some(crate::memory::crypt::UNREADABLE_PLACEHOLDER),
            "an unreadable cell becomes the placeholder"
        );
        assert_eq!(by_id.get("f_good").map(String::as_str), Some("readable statement"));
        // Ciphertext must never reach the caller.
        assert!(
            !by_id["f_bad"].contains("enc:v1:"),
            "the placeholder must not leak the stored ciphertext"
        );
        crate::memory::crypt::clear_test_key();
    }

    /// End-to-end version of the prefix-spoof defect: a genuine plaintext fact
    /// and episode whose text begins `enc:v1:` (trivially producible — dump the
    /// DB in a captured pane) must read back verbatim, not be mistaken for
    /// ciphertext and turned into a placeholder.
    #[test]
    fn plaintext_beginning_with_the_marker_reads_back_verbatim() {
        let _env = test_env_lock();
        let _dir = sandbox();
        let _key = crate::memory::crypt::install_test_key();
        let conn = db::open().unwrap();

        let spoof = "enc:v1:c2VsZWN0IHRleHQgZnJvbSBlcGlzb2Rlcw==";
        insert_fact(&conn, "f_spoof", "s", "p", None, spoof, None, None, 1, 0.9, "user_stated", "ephemeral", 0);
        insert_episode(&conn, "e_spoof", 100, "terminal", "o", "output", spoof);

        let got = facts(&conn, &FactQuery { limit: 10, ..FactQuery::default() }).unwrap();
        assert_eq!(got[0].statement, spoof, "plaintext starting with the marker must survive intact");

        // ...and through grep, which reports the decrypted text length.
        let hits = grep(&conn, "enc:v1:c2VsZWN0IHRleHQgZnJvbSBlcGlzb2Rlcw==", 10).unwrap();
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].text_len, spoof.len(), "text_len must reflect the real plaintext");
        crate::memory::crypt::clear_test_key();
    }

    /// Encryption on, key gone (wiped, or the DB copied to another machine):
    /// the public `memory_query` surface — what the Memory pane and every MCP
    /// caller sees — must show the placeholder, never raw ciphertext.
    #[test]
    fn no_key_never_leaks_ciphertext_through_the_public_query_surface() {
        let _env = test_env_lock();
        let _dir = sandbox();
        let key = crate::memory::crypt::install_test_key();
        let conn = db::open().unwrap();

        let stmt_cell = crate::memory::crypt::encrypt_field(&key, "f_x", "the private statement").unwrap();
        conn.execute(
            "INSERT INTO facts(id, subject, predicate, statement, t_ingested, confidence, trust_tier, actor, decay_class, enc)
             VALUES ('f_x', 's', 'p', ?1, 1, 0.9, 'api', 'harvester', 'ephemeral', 1)",
            rusqlite::params![stmt_cell],
        )
        .unwrap();
        // The key goes away (memory_wipe destroys it; a copied DB never had it).
        crate::memory::crypt::clear_test_key();

        let out = memory_query("facts".into(), json!({"limit": 5}).to_string()).unwrap();
        let statement = out["facts"][0]["statement"].as_str().unwrap();
        assert_eq!(statement, crate::memory::crypt::UNREADABLE_PLACEHOLDER);
        let whole = out.to_string();
        assert!(!whole.contains("enc:v1:"), "no ciphertext may reach a caller: {whole}");
    }

    fn count(conn: &rusqlite::Connection, table: &str) -> i64 {
        conn.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0)).unwrap()
    }
}

