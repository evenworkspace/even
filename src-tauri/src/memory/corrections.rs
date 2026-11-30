//! Correction patterns → `agent_behavior` entities → staged skill offers (WP18,
//! journey J4).
//!
//! `memory_capture` captures one half of J4: when an agent drafts something and
//! the user rewrites it before using it, the pair is spooled as a C1 `diff`
//! event (source "agent", `meta = {agent_id, agent, before, after, signal}`).
//! This module is the other half, run from the graph pipeline over those
//! episodes:
//!
//!   1. every correction resolves the agent's **behaviour** to one
//!      `agent_behavior` entity ("opencode: drafting style") and links the
//!      episode to it, so a user can see every time they rewrote that agent;
//!   2. once [`OFFER_THRESHOLD`] corrections share an agent AND a **shape**
//!      (what the user changed: dropped the greeting, cut it shorter, …), one
//!      STAGED fact is minted whose statement is an offer a person can answer:
//!      *"You have rewritten opencode's drafts 3 times to drop the greeting.
//!      Want that in its skill?"*
//!
//! Nothing here is ever auto-applied. The offer is a `staged = 1` fact like any
//! other suggestion (design §3: "staged suggestions … it never interrupts"),
//! carrying every correction episode behind it as its receipts. No skill file is
//! written, no agent is reconfigured: accepting the offer is a separate step the
//! user takes in the Memory pane, and even that only promotes the fact.
//!
//! The shape classifier is deliberately re-derived here from `meta.before` /
//! `meta.after` rather than stamped at capture time, so `memory_reprocess` can
//! re-derive patterns from the episodes with an improved classifier.

use std::collections::HashMap;

use rusqlite::{params, OptionalExtension, Transaction};
use serde_json::Value;
use zeroize::Zeroizing;

use crate::memory::crypt;
use crate::memory::pipeline::{mint_id, resolve_entity, PipelineReport};

/// How many corrections of the same shape, on the same agent, before Even says
/// anything. Three is "a pattern, not an accident" — the smallest count a person
/// would accept as evidence, and the number the design's J4 row implies.
pub(crate) const OFFER_THRESHOLD: usize = 3;

/// Confidence stamped on an offer. Matches the `preference` decay class in
/// `pipeline::insert_fact`, so an offer ranks like any other preference.
const OFFER_CONFIDENCE: f64 = 0.6;

// ---------------------------------------------------------------------------
// the correction shape
// ---------------------------------------------------------------------------

/// What the user changed about a draft. `key` groups corrections (offers are
/// per agent AND per shape); `phrase` completes the offer sentence.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Shape {
    pub key: &'static str,
    pub phrase: &'static str,
}

const DROPPED_GREETING: Shape = Shape { key: "dropped_greeting", phrase: "to drop the greeting" };
const DROPPED_SIGNOFF: Shape = Shape { key: "dropped_signoff", phrase: "to drop the sign-off" };
const SHORTENED: Shape = Shape { key: "shortened", phrase: "to cut it shorter" };
const EXPANDED: Shape = Shape { key: "expanded", phrase: "to add detail" };
const REWORDED: Shape = Shape { key: "reworded", phrase: "to reword it" };

/// Openers that read as a greeting rather than as the message itself.
const GREETINGS: &[&str] = &[
    "hi", "hi there", "hello", "hello there", "hey", "hey there", "dear", "greetings",
    "good morning", "good afternoon", "good evening", "hope you are well", "hope this finds you",
];

/// Closings that read as a sign-off.
const SIGNOFFS: &[&str] = &[
    "best,", "best regards", "kind regards", "regards,", "cheers,", "thanks,", "thank you,",
    "sincerely,", "warmly,", "yours,", "all the best",
];

/// Ratio below which a rewrite counts as materially shorter (and, inverted, as
/// materially longer). A rewrite that only swaps words sits between the two.
const LENGTH_SHIFT: f64 = 0.7;

fn word_count(text: &str) -> usize {
    text.split_whitespace().filter(|w| !w.is_empty()).count()
}

fn starts_with_greeting(text: &str) -> bool {
    let head = text.trim_start().to_lowercase();
    GREETINGS.iter().any(|g| head.starts_with(g))
}

/// A sign-off CLOSES a draft: the closing word plus a name, at the very end.
/// Requiring it to start inside the last [`SIGNOFF_TAIL`] bytes is what keeps a
/// "thanks," that opens a sentence from reading as one.
fn has_signoff(text: &str) -> bool {
    let lower = text.trim_end().to_lowercase();
    let cutoff = lower.len().saturating_sub(SIGNOFF_TAIL);
    SIGNOFFS
        .iter()
        .filter_map(|s| lower.rfind(s))
        .any(|at| at >= cutoff)
}

/// How close to the end a closing has to start to count as a sign-off. Wide
/// enough for "Best regards,\nAmos Ndeto\nEven", narrow enough that a closing
/// word in ordinary prose does not qualify.
const SIGNOFF_TAIL: usize = 48;

/// Classify one correction. Ordered most-specific first: a rewrite that cuts a
/// greeting is about the greeting even though it is also shorter.
pub(crate) fn correction_shape(before: &str, after: &str) -> Shape {
    if starts_with_greeting(before) && !starts_with_greeting(after) {
        return DROPPED_GREETING;
    }
    if has_signoff(before) && !has_signoff(after) {
        return DROPPED_SIGNOFF;
    }
    let (wb, wa) = (word_count(before) as f64, word_count(after) as f64);
    if wb > 0.0 {
        if wa / wb <= LENGTH_SHIFT {
            return SHORTENED;
        }
        if wb / wa <= LENGTH_SHIFT {
            return EXPANDED;
        }
    }
    REWORDED
}

// ---------------------------------------------------------------------------
// naming + wording
// ---------------------------------------------------------------------------

/// The `agent_behavior` entity for an agent: one per agent, named for the
/// behaviour a correction is evidence about.
pub(crate) fn behaviour_name(agent: &str) -> String {
    format!("{agent}: drafting style")
}

/// The offer, as the user reads it on the staged-suggestion card.
pub(crate) fn offer_statement(agent: &str, count: usize, shape: Shape) -> String {
    format!(
        "You have rewritten {agent}'s drafts {count} times {}. Want that in its skill?",
        shape.phrase
    )
}

/// Predicate for an offer. The shape is part of the predicate so two patterns on
/// the same agent are two separate facts (and so neither can invalidate the
/// other through the same-subject-same-predicate contradiction rule).
fn offer_predicate(shape: Shape) -> String {
    format!("correction_pattern:{}", shape.key)
}

// ---------------------------------------------------------------------------
// the correction episode itself
// ---------------------------------------------------------------------------

/// The fields the pipeline needs off a `diff` episode's `meta`. `meta` is stored
/// plaintext (only `episodes.text` is encrypted at rest), so this is a plain
/// JSON read.
struct Correction {
    /// Human label the graph names the agent by (`meta.agent`, falling back to
    /// `meta.agent_id`): an offer has to read as "opencode's drafts".
    agent: String,
    before: String,
    after: String,
}

fn parse_correction(meta_json: &str) -> Option<Correction> {
    let meta: Value = serde_json::from_str(meta_json).ok()?;
    let str_field = |k: &str| meta.get(k).and_then(|v| v.as_str()).map(str::trim).filter(|s| !s.is_empty());
    // Only pairs produced by a correction producer qualify: a `diff` episode
    // from anywhere else must not mint behaviour entities.
    str_field("signal")?;
    let agent = str_field("agent").or_else(|| str_field("agent_id"))?.to_string();
    Some(Correction {
        agent,
        before: str_field("before").unwrap_or_default().to_string(),
        after: str_field("after").unwrap_or_default().to_string(),
    })
}

/// Process one `diff` episode: resolve its `agent_behavior` entity, link the
/// episode to it, and — at the threshold — stage a skill offer.
///
/// Runs inside the episode's own pipeline transaction, so a failure rolls the
/// episode back rather than leaving a half-linked behaviour.
pub(crate) fn process_correction(
    tx: &Transaction,
    episode_id: &str,
    episode_ts: i64,
    meta_json: &str,
    now: i64,
    key: Option<&Zeroizing<Vec<u8>>>,
    ents: &mut HashMap<String, String>,
    report: &mut PipelineReport,
    embed_rows: &mut Vec<(String, String, String)>,
) -> Result<(), String> {
    let Some(c) = parse_correction(meta_json) else { return Ok(()) };

    // (1) the behaviour this correction is evidence about
    let (entity_id, created) = resolve_entity(tx, ents, &behaviour_name(&c.agent), "agent_behavior")?;
    if created {
        report.entities_created += 1;
    }
    let linked: Option<i64> = tx
        .query_row(
            "SELECT 1 FROM edges WHERE src = ?1 AND dst = ?2 AND rel = 'seen_in' LIMIT 1",
            params![entity_id, episode_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|e| e.to_string())?;
    if linked.is_none() {
        tx.execute(
            "INSERT INTO edges(id, src, dst, rel, fact_id) VALUES (?1, ?2, ?3, 'seen_in', NULL)",
            params![mint_id("edg"), entity_id, episode_id],
        )
        .map_err(|e| e.to_string())?;
        report.edges_created += 1;
    }

    // (2) the pattern: every correction of the SAME shape on the SAME agent, up
    // to and including this one. Bounded by this episode so a re-run over the
    // same history mints the same offer at the same point (`memory_reprocess`).
    let shape = correction_shape(&c.before, &c.after);
    let sources = corrections_through(tx, &c.agent, shape, episode_id)?;
    if sources.len() < OFFER_THRESHOLD {
        return Ok(());
    }

    stage_offer(tx, &entity_id, &c.agent, shape, &sources, episode_ts, now, key, report, embed_rows)
}

/// Every correction episode for `agent` with the same `shape`, in capture
/// order, truncated after `through` (the episode being processed). Returns an
/// empty vec when `through` is not among them.
fn corrections_through(
    tx: &Transaction,
    agent: &str,
    shape: Shape,
    through: &str,
) -> Result<Vec<String>, String> {
    let mut stmt = tx
        .prepare(
            "SELECT id, meta FROM episodes
              WHERE source = 'agent' AND kind = 'diff'
                AND COALESCE(json_extract(meta, '$.agent'), json_extract(meta, '$.agent_id')) = ?1
              ORDER BY ts ASC, rowid ASC",
        )
        .map_err(|e| e.to_string())?;
    let rows = stmt
        .query_map(params![agent], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))
        .map_err(|e| e.to_string())?;

    let mut out = Vec::new();
    let mut saw_through = false;
    for row in rows {
        let (id, meta) = row.map_err(|e| e.to_string())?;
        let is_through = id == through;
        if let Some(c) = parse_correction(&meta) {
            if correction_shape(&c.before, &c.after) == shape {
                out.push(id);
            }
        }
        if is_through {
            saw_through = true;
            break;
        }
    }
    if !saw_through {
        return Ok(Vec::new());
    }
    Ok(out)
}

/// Mint (or refresh) the one staged offer for this (behaviour, shape).
///
/// Written here rather than through `pipeline::insert_fact` for two reasons: an
/// offer carries EVERY correction behind it as a source, not one episode; and it
/// must never take part in contradiction invalidation, because the count in its
/// statement changes every time the pattern grows.
#[allow(clippy::too_many_arguments)]
fn stage_offer(
    tx: &Transaction,
    entity_id: &str,
    agent: &str,
    shape: Shape,
    sources: &[String],
    t_valid: i64,
    now: i64,
    key: Option<&Zeroizing<Vec<u8>>>,
    report: &mut PipelineReport,
    embed_rows: &mut Vec<(String, String, String)>,
) -> Result<(), String> {
    let predicate = offer_predicate(shape);
    let statement = offer_statement(agent, sources.len(), shape);

    // One offer per (behaviour, shape), ever. A later correction refreshes the
    // count on the card the user has not answered yet; an offer they already
    // accepted or rejected is left alone, so Even does not re-ask.
    let existing: Option<(String, i64)> = tx
        .query_row(
            "SELECT id, staged FROM facts
              WHERE subject = ?1 AND predicate = ?2 AND t_invalid IS NULL LIMIT 1",
            params![entity_id, predicate],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()
        .map_err(|e| e.to_string())?;

    let fact_id = match existing {
        Some((id, staged)) => {
            if staged == 1 {
                let (stored, enc) = crypt::encrypt_or_plain(key, &id, &statement)?;
                tx.execute(
                    "UPDATE facts SET statement = ?1, enc = ?2, t_valid = ?3 WHERE id = ?4",
                    params![stored, enc, t_valid, id],
                )
                .map_err(|e| e.to_string())?;
                embed_rows.push(("fact".to_string(), id.clone(), statement));
            }
            id
        }
        None => {
            let id = mint_id("f");
            let (stored, enc) = crypt::encrypt_or_plain(key, &id, &statement)?;
            tx.execute(
                "INSERT INTO facts(id, subject, predicate, object, statement, t_valid, t_invalid,
                                   t_ingested, confidence, trust_tier, actor, decay_class,
                                   invalidated_by, staged, enc)
                 VALUES (?1, ?2, ?3, NULL, ?4, ?5, NULL, ?6, ?7, 'user_stated', 'harvester',
                         'preference', NULL, 1, ?8)",
                params![id, entity_id, predicate, stored, t_valid, now, OFFER_CONFIDENCE, enc],
            )
            .map_err(|e| e.to_string())?;
            report.facts_created += 1;
            embed_rows.push(("fact".to_string(), id.clone(), statement));
            id
        }
    };

    // Receipts: every correction behind the offer, so the card can show the
    // three rewrites it is derived from.
    for ep in sources {
        tx.execute(
            "INSERT OR IGNORE INTO fact_sources(fact_id, episode_id) VALUES (?1, ?2)",
            params![fact_id, ep],
        )
        .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Whether an episode is a correction pair the pipeline should process.
pub(crate) fn is_correction_episode(source: &str, kind: &str) -> bool {
    source == "agent" && kind == "diff"
}

#[cfg(test)]
mod tests {
    use super::*;

    const DRAFT: &str = "Hi Sam, thanks for reaching out. The pricing sheet is attached and the \
                         migration timeline is in the second tab. Best, Amos";

    #[test]
    fn a_dropped_greeting_is_its_own_shape() {
        let sent = "Sam, the pricing sheet is attached and the migration timeline is in the \
                    second tab. Best, Amos";
        assert_eq!(correction_shape(DRAFT, sent), DROPPED_GREETING);
        // Even when the cut also makes it shorter: the greeting is the point.
        assert_eq!(correction_shape(DRAFT, "the pricing sheet is attached."), DROPPED_GREETING);
    }

    #[test]
    fn a_dropped_signoff_is_its_own_shape() {
        let before = "The pricing sheet is attached and the timeline is in tab two. Best, Amos";
        let after = "The pricing sheet is attached and the timeline is in tab two.";
        assert_eq!(correction_shape(before, after), DROPPED_SIGNOFF);
        // A multi-line closing block still counts.
        assert_eq!(
            correction_shape(
                "The pricing sheet is attached and the timeline is in tab two.\nBest regards,\nAmos Ndeto",
                after,
            ),
            DROPPED_SIGNOFF,
        );
        // A closing WORD that opens a sentence is not a sign-off: this pair is
        // classified by what actually changed, its length.
        let chatty = "thanks, the pricing sheet is attached and the timeline is in tab two";
        assert_eq!(correction_shape(chatty, "the pricing sheet is attached and timeline in two"), SHORTENED);
    }

    #[test]
    fn length_shifts_and_rewording_are_distinguished() {
        let long = "one two three four five six seven eight nine ten";
        assert_eq!(correction_shape(long, "one two three four five six seven"), SHORTENED);
        assert_eq!(correction_shape("one two three four five six seven", long), EXPANDED);
        assert_eq!(correction_shape(long, "one two three four five six seven eight nine TEN"), REWORDED);
    }

    #[test]
    fn the_offer_reads_like_a_question_a_person_can_answer() {
        assert_eq!(
            offer_statement("opencode", 3, DROPPED_GREETING),
            "You have rewritten opencode's drafts 3 times to drop the greeting. Want that in its skill?"
        );
        assert_eq!(behaviour_name("opencode"), "opencode: drafting style");
    }

    #[test]
    fn only_producer_written_pairs_are_corrections() {
        // A `diff` episode with no signal (some other producer) is ignored.
        assert!(parse_correction(r#"{"agent":"opencode","before":"a","after":"b"}"#).is_none());
        assert!(parse_correction("{}").is_none());
        assert!(parse_correction("not json").is_none());
        // agent_id is the fallback label when no display name was resolved.
        let c = parse_correction(r#"{"agent_id":"abc123","signal":"chat_rewrite","before":"a","after":"b"}"#).unwrap();
        assert_eq!(c.agent, "abc123");
    }
}
