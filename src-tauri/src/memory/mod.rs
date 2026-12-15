//! Even Memory (v2): the memory of the user's executive assistant.
//!
//! Replaces the old capture-everything graph. The design is "remember little,
//! remember right, recall well" (docs/even-ea-design.md section 4):
//!
//! * **facts**: short sentences about the user, their people, companies,
//!   preferences, commitments and procedures. Each has a source and a status.
//! * **episodes**: the EA conversation log, searchable, so "what did we decide
//!   about X" works.
//! * **journal**: the EA's own working notes (open loops, promises, baselines).
//!
//! Poisoning defense is mechanical: a fact claimed as `source=user` must quote
//! words that really appear in one of the user's recent messages, and must be
//! about those words. Anything else (`observed`, `assistant`, or an ungrounded
//! claim) is stored `pending` and is never recalled until the user confirms it.
//!
//! Storage is one SQLCipher file at `~/.even/memory/even-memory.db`, keyed by a
//! 32-byte random key held in the OS keychain.

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use zeroize::Zeroizing;

#[cfg(test)]
mod eval;
pub mod tidy;

pub const KINDS: &[&str] = &[
    "profile",
    "preference",
    "person",
    "company",
    "project",
    "commitment",
    "procedure",
    "note",
];
const SOURCES: &[&str] = &["user", "assistant", "observed"];
/// How many of the user's latest messages a `source=user` quote may come from.
const GROUNDING_WINDOW: usize = 30;
const JOURNAL_CAP: usize = 12_000;
const FACT_MAX: usize = 600;

// ---------------------------------------------------------------------------
// types
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Fact {
    pub id: String,
    pub text: String,
    pub kind: String,
    pub subject: String,
    pub scope: String,
    pub source: String,
    pub status: String,
    pub quote: String,
    pub created_ms: i64,
    pub updated_ms: i64,
    pub last_used_ms: i64,
    pub uses: i64,
    pub pinned: bool,
    /// When it happens or is due (unix ms); 0 = timeless.
    pub due_ms: i64,
    /// A past event the assistant has already asked about.
    pub followed_up: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Episode {
    pub id: i64,
    pub ts_ms: i64,
    pub channel: String,
    pub role: String,
    pub text: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct NewFact {
    pub text: String,
    pub kind: String,
    pub subject: String,
    pub scope: String,
    pub source: String,
    pub quote: String,
    pub pinned: bool,
    /// Id of an existing fact this one supersedes (it is retired).
    pub replaces: Option<String>,
    /// When it happens or is due: "YYYY-MM-DD HH:MM" local, a date, or ISO with offset.
    pub due: String,
    pub due_ms: Option<i64>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Remembered {
    pub id: String,
    pub status: String,
    /// added | updated | exists | pending
    pub action: String,
    pub note: String,
}

#[derive(Clone, Debug, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct Recall {
    pub pinned: Vec<Fact>,
    pub facts: Vec<Fact>,
    pub episodes: Vec<Episode>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Stats {
    pub active: i64,
    pub pending: i64,
    pub retired: i64,
    pub past: i64,
    pub episodes: i64,
    pub journal_chars: i64,
    pub path: String,
    pub encrypted: bool,
}

// ---------------------------------------------------------------------------
// paths, key, open
// ---------------------------------------------------------------------------

fn home() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

pub fn dir() -> PathBuf {
    home().join(".even").join("memory")
}

pub fn db_path() -> PathBuf {
    dir().join("even-memory.db")
}

const KEYCHAIN_SERVICE: &str = "even-memory";
const KEYCHAIN_ACCOUNT: &str = "store-v2";

fn key_cache() -> &'static Mutex<Option<Zeroizing<Vec<u8>>>> {
    static C: OnceLock<Mutex<Option<Zeroizing<Vec<u8>>>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(None))
}

/// Key file used only when the OS keychain is unavailable (a headless Linux
/// server without a Secret Service, a sandboxed test HOME). 0600, next to the
/// database. Weaker than the keychain and said so in the Memory view.
fn key_file() -> PathBuf {
    dir().join(".key")
}

fn write_key_file(k: &[u8]) -> Result<(), String> {
    std::fs::create_dir_all(dir()).map_err(|e| e.to_string())?;
    let p = key_file();
    std::fs::write(&p, hex(k).as_bytes()).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

fn read_key_file() -> Option<Zeroizing<Vec<u8>>> {
    let s = std::fs::read_to_string(key_file()).ok()?;
    let s = s.trim();
    if s.len() != 64 {
        return None;
    }
    let mut out = Vec::with_capacity(32);
    for i in (0..64).step_by(2) {
        out.push(u8::from_str_radix(&s[i..i + 2], 16).ok()?);
    }
    Some(Zeroizing::new(out))
}

fn hex(k: &[u8]) -> Zeroizing<String> {
    let mut s = String::with_capacity(k.len() * 2);
    for b in k {
        s.push_str(&format!("{b:02x}"));
    }
    Zeroizing::new(s)
}

/// The data key: keychain first, then the fallback key file, else a fresh key
/// (stored in the keychain, or the key file when the keychain refuses).
fn data_key() -> Result<Zeroizing<Vec<u8>>, String> {
    use crate::even_agents::secrets::{KeychainStore, OsKeychain, SecretError};
    let mut g = key_cache().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(k) = g.as_ref() {
        return Ok(k.clone());
    }
    if let Some(k) = read_key_file() {
        *g = Some(k.clone());
        return Ok(k);
    }
    let from_chain = if crate::dev_switch::get("EVEN_MEMORY_NO_KEYCHAIN").is_some() {
        Err(SecretError::Backend("keychain disabled".into()))
    } else {
        OsKeychain.get(KEYCHAIN_SERVICE, KEYCHAIN_ACCOUNT)
    };
    let key = match from_chain {
        Ok(k) if k.len() == 32 => k,
        Ok(_) => return Err("memory key in the keychain has the wrong length".into()),
        Err(SecretError::NotFound(_)) if !db_path().exists() => {
            let mut b = vec![0u8; 32];
            getrandom::getrandom(&mut b).map_err(|e| format!("getrandom: {e}"))?;
            let k = Zeroizing::new(b);
            if OsKeychain.set(KEYCHAIN_SERVICE, KEYCHAIN_ACCOUNT, &k).is_err() {
                write_key_file(&k)?;
            }
            k
        }
        Err(SecretError::NotFound(_)) => {
            return Err(format!(
                "Even Memory is encrypted but its key is missing from the keychain \
                 (service {KEYCHAIN_SERVICE}, account {KEYCHAIN_ACCOUNT}). Wipe memory to start over."
            ))
        }
        Err(_) if !db_path().exists() => {
            // No keychain on this machine: use the key file.
            let mut b = vec![0u8; 32];
            getrandom::getrandom(&mut b).map_err(|e| format!("getrandom: {e}"))?;
            let k = Zeroizing::new(b);
            write_key_file(&k)?;
            k
        }
        Err(e) => return Err(format!("memory key unavailable: {e}")),
    };
    *g = Some(key.clone());
    Ok(key)
}

/// Open the user's memory (encrypted, migrated).
pub fn open() -> Result<Connection, String> {
    let key = data_key()?;
    open_at(&db_path(), Some(&key))
}

/// Open a memory database at `path`. `key` None = plaintext (tests only).
pub fn open_at(path: &Path, key: Option<&[u8]>) -> Result<Connection, String> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).map_err(|e| format!("create {}: {e}", d.display()))?;
    }
    let conn = Connection::open(path).map_err(|e| e.to_string())?;
    if let Some(k) = key {
        let h = hex(k);
        conn.execute_batch(&format!("PRAGMA key = \"x'{}'\";", h.as_str()))
            .map_err(|e| e.to_string())?;
    }
    conn.busy_timeout(std::time::Duration::from_millis(5000))
        .map_err(|e| e.to_string())?;
    conn.query_row("SELECT count(*) FROM sqlite_master", [], |r| r.get::<_, i64>(0))
        .map_err(|e| format!("cannot open Even Memory (wrong key or corrupt file): {e}"))?;
    conn.pragma_update(None, "journal_mode", "WAL").map_err(|e| e.to_string())?;
    migrate(&conn)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    Ok(conn)
}

fn migrate(conn: &Connection) -> Result<(), String> {
    migrate_base(conn)?;
    // v2: dated facts (events, deadlines) and their follow-up.
    let cols: Vec<String> = conn
        .prepare("PRAGMA table_info(facts)")
        .and_then(|mut st| st.query_map([], |r| r.get::<_, String>(1))?.collect())
        .map_err(|e| e.to_string())?;
    if !cols.iter().any(|c| c == "due_ms") {
        conn.execute_batch(
            "ALTER TABLE facts ADD COLUMN due_ms INTEGER NOT NULL DEFAULT 0;
             ALTER TABLE facts ADD COLUMN followed_up INTEGER NOT NULL DEFAULT 0;
             CREATE INDEX IF NOT EXISTS facts_due ON facts(status, due_ms);",
        )
        .map_err(|e| e.to_string())?;
    }
    // v3: the nightly tidy (journal summary + archive, pass backups, flags).
    tidy::migrate(conn)?;
    Ok(())
}

fn migrate_base(conn: &Connection) -> Result<(), String> {
    conn.execute_batch(
        r#"
CREATE TABLE IF NOT EXISTS facts(
  id TEXT PRIMARY KEY,
  text TEXT NOT NULL,
  kind TEXT NOT NULL,
  subject TEXT NOT NULL DEFAULT '',
  scope TEXT NOT NULL DEFAULT '',
  source TEXT NOT NULL,
  status TEXT NOT NULL,
  quote TEXT NOT NULL DEFAULT '',
  created_ms INTEGER NOT NULL,
  updated_ms INTEGER NOT NULL,
  last_used_ms INTEGER NOT NULL DEFAULT 0,
  uses INTEGER NOT NULL DEFAULT 0,
  pinned INTEGER NOT NULL DEFAULT 0,
  replaced_by TEXT
);
CREATE INDEX IF NOT EXISTS facts_status ON facts(status, kind);
CREATE VIRTUAL TABLE IF NOT EXISTS facts_fts USING fts5(
  text, subject, content='facts', content_rowid='rowid', tokenize='porter unicode61'
);
CREATE TRIGGER IF NOT EXISTS facts_ai AFTER INSERT ON facts BEGIN
  INSERT INTO facts_fts(rowid, text, subject) VALUES (new.rowid, new.text, new.subject);
END;
CREATE TRIGGER IF NOT EXISTS facts_ad AFTER DELETE ON facts BEGIN
  INSERT INTO facts_fts(facts_fts, rowid, text, subject) VALUES ('delete', old.rowid, old.text, old.subject);
END;
CREATE TRIGGER IF NOT EXISTS facts_au AFTER UPDATE OF text, subject ON facts BEGIN
  INSERT INTO facts_fts(facts_fts, rowid, text, subject) VALUES ('delete', old.rowid, old.text, old.subject);
  INSERT INTO facts_fts(rowid, text, subject) VALUES (new.rowid, new.text, new.subject);
END;

CREATE TABLE IF NOT EXISTS episodes(
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  ts_ms INTEGER NOT NULL,
  channel TEXT NOT NULL,
  role TEXT NOT NULL,
  text TEXT NOT NULL
);
CREATE VIRTUAL TABLE IF NOT EXISTS episodes_fts USING fts5(
  text, content='episodes', content_rowid='id', tokenize='porter unicode61'
);
CREATE TRIGGER IF NOT EXISTS episodes_ai AFTER INSERT ON episodes BEGIN
  INSERT INTO episodes_fts(rowid, text) VALUES (new.id, new.text);
END;
CREATE TRIGGER IF NOT EXISTS episodes_ad AFTER DELETE ON episodes BEGIN
  INSERT INTO episodes_fts(episodes_fts, rowid, text) VALUES ('delete', old.id, old.text);
END;

CREATE TABLE IF NOT EXISTS journal(
  id INTEGER PRIMARY KEY CHECK (id = 1),
  text TEXT NOT NULL,
  updated_ms INTEGER NOT NULL
);
"#,
    )
    .map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// text helpers
// ---------------------------------------------------------------------------

pub(crate) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

fn new_id() -> String {
    let mut b = [0u8; 8];
    let _ = getrandom::getrandom(&mut b);
    let mut s = String::from("f_");
    for x in b {
        s.push_str(&format!("{x:02x}"));
    }
    s
}

const STOP: &[&str] = &[
    "a", "an", "the", "and", "or", "but", "if", "of", "to", "in", "on", "at", "for", "with", "by",
    "from", "as", "is", "are", "was", "were", "be", "been", "being", "it", "its", "this", "that",
    "these", "those", "i", "me", "my", "mine", "we", "our", "us", "you", "your", "he", "she",
    "him", "her", "his", "they", "them", "their", "what", "which", "who", "whom", "when",
    "where", "why", "how", "do", "does", "did", "done", "have", "has", "had", "will", "would",
    "should", "can", "could", "may", "might", "must", "shall", "about", "into", "over", "than",
    "then", "so", "not", "no", "yes", "just", "also", "very", "too", "all", "any", "some",
    "there", "here", "up", "out", "again", "user", "users", "s", "t", "am", "pm", "please",
    "know", "remember", "tell", "said", "says", "say", "like", "want", "wants", "get", "got",
    "now", "always", "never", "one", "thing", "things", "ok", "okay",
];

fn is_stop(w: &str) -> bool {
    STOP.contains(&w)
}

/// Crude, deterministic stemmer for overlap checks (FTS5 does its own porter).
fn stem(w: &str) -> String {
    let w = w.to_lowercase();
    for suf in ["ings", "ing", "edly", "ed", "ies", "es", "s", "ly"] {
        if w.len() > suf.len() + 3 && w.ends_with(suf) {
            let base = &w[..w.len() - suf.len()];
            return if suf == "ies" { format!("{base}y") } else { base.to_string() };
        }
    }
    w
}

fn words(s: &str) -> Vec<String> {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| w.to_lowercase())
        .collect()
}

/// Content stems of a text: lowercase words minus stopwords, stemmed.
fn stems(s: &str) -> HashSet<String> {
    words(s)
        .into_iter()
        .filter(|w| !is_stop(w) && (w.len() > 1 || w.chars().all(|c| c.is_ascii_digit())))
        .map(|w| stem(&w))
        .collect()
}

fn norm(s: &str) -> String {
    words(s).join(" ")
}

/// Synonym groups for query expansion. Lexical recall over short sentences is
/// strong when the vocabulary gap is bridged for the everyday words people use
/// interchangeably about their own lives and work.
const SYNONYMS: &[&[&str]] = &[
    &["wife", "husband", "spouse", "partner"],
    &["kid", "kids", "child", "children", "son", "daughter"],
    &["boss", "manager", "supervisor"],
    &["email", "emails", "mail", "inbox", "gmail"],
    &["meeting", "meetings", "call", "calls", "sync", "standup"],
    &["invoice", "invoices", "bill", "billing", "payment", "payments", "pay", "paid"],
    &["company", "companies", "business", "startup", "firm", "org", "organization"],
    &["birthday", "born", "birth"],
    &["phone", "number", "mobile", "cell"],
    &["address", "live", "lives", "home", "house"],
    &["flight", "flights", "fly", "flies", "flying", "travel", "trip", "airline", "airlines", "airways"],
    &["doctor", "dentist", "clinic", "appointment"],
    &["coffee", "drink", "tea"],
    &["food", "eat", "diet", "vegetarian", "vegan", "allergic", "allergy"],
    &["favorite", "favourite", "prefer", "prefers", "preference", "like", "likes"],
    &["hate", "hates", "dislike", "dislikes", "avoid"],
    &["morning", "mornings", "early", "wake"],
    &["night", "evening", "late"],
    &["deadline", "due", "launch", "ship", "release"],
    &["customer", "customers", "client", "clients", "account"],
    &["cofounder", "co-founder", "founder", "partner"],
    &["accountant", "bookkeeper", "finance", "accounting", "tax", "taxes", "vat", "itax", "kra", "irs"],
    &["lawyer", "legal", "attorney", "contract", "contracts"],
    &["investor", "investors", "funding", "raise", "vc", "fundraising"],
    &["hire", "hiring", "recruit", "recruiting", "candidate"],
    &["marketing", "growth", "ads", "campaign", "seo"],
    &["password", "login", "credentials", "account"],
    &["gym", "workout", "exercise", "training", "fitness"],
    &["car", "vehicle", "drive"],
    &["bank", "banking", "account"],
    &["timezone", "time", "zone", "tz"],
    &["write", "writing", "tone", "style", "voice"],
    &["short", "brief", "concise"],
    &["long", "detailed", "thorough"],
];

fn expand(stem_or_word: &str) -> Vec<String> {
    let mut out = vec![stem_or_word.to_string()];
    for g in SYNONYMS {
        if g.iter().any(|w| *w == stem_or_word || stem(w) == stem_or_word) {
            for w in *g {
                let w = w.replace('-', "");
                if !out.contains(&w) {
                    out.push(w);
                }
            }
        }
    }
    out
}

/// An FTS5 MATCH expression: OR of every content word (and its synonyms),
/// each quoted so user text can never inject FTS syntax.
fn fts_query(q: &str) -> Option<String> {
    let mut terms: Vec<String> = Vec::new();
    let ws = words(q);
    // Adjacent pairs joined ("work out" -> "workout", "e mail" -> "email"):
    // people write compounds both ways, and only the joined form is a word.
    let joined: Vec<String> = ws.windows(2).map(|p| format!("{}{}", p[0], p[1])).collect();
    for w in ws.into_iter().chain(joined.into_iter().filter(|j| SYNONYMS.iter().any(|g| g.contains(&j.as_str())))) {
        if is_stop(&w) {
            continue;
        }
        for t in expand(&w).into_iter().chain(std::iter::once(stem(&w))) {
            let t: String = t.chars().filter(|c| c.is_alphanumeric()).collect();
            if !t.is_empty() && !terms.contains(&t) {
                terms.push(t);
            }
        }
    }
    if terms.is_empty() {
        None
    } else {
        Some(terms.iter().map(|t| format!("\"{t}\"")).collect::<Vec<_>>().join(" OR "))
    }
}

fn row_fact(r: &rusqlite::Row) -> rusqlite::Result<Fact> {
    Ok(Fact {
        id: r.get("id")?,
        text: r.get("text")?,
        kind: r.get("kind")?,
        subject: r.get("subject")?,
        scope: r.get("scope")?,
        source: r.get("source")?,
        status: r.get("status")?,
        quote: r.get("quote")?,
        created_ms: r.get("created_ms")?,
        updated_ms: r.get("updated_ms")?,
        last_used_ms: r.get("last_used_ms")?,
        uses: r.get("uses")?,
        pinned: r.get::<_, i64>("pinned")? != 0,
        due_ms: r.get("due_ms")?,
        followed_up: r.get::<_, i64>("followed_up")? != 0,
    })
}

const FACT_COLS: &str =
    "id, text, kind, subject, scope, source, status, quote, created_ms, updated_ms, last_used_ms, uses, pinned, due_ms, followed_up";

pub fn get(conn: &Connection, id: &str) -> Result<Option<Fact>, String> {
    conn.query_row(&format!("SELECT {FACT_COLS} FROM facts WHERE id=?1"), [id], row_fact)
        .optional()
        .map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// episodes + grounding
// ---------------------------------------------------------------------------

pub fn log_episode(conn: &Connection, channel: &str, role: &str, text: &str) -> Result<(), String> {
    let t = text.trim();
    if t.is_empty() {
        return Ok(());
    }
    let t: String = t.chars().take(8000).collect();
    conn.execute(
        "INSERT INTO episodes(ts_ms, channel, role, text) VALUES (?1, ?2, ?3, ?4)",
        params![now_ms(), channel, role, t],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

fn recent_user_messages(conn: &Connection, n: usize) -> Result<Vec<String>, String> {
    let mut st = conn
        .prepare(
            "SELECT text FROM episodes WHERE role='user' AND channel NOT IN ('routine', 'system', 'agent') \
             ORDER BY id DESC LIMIT ?1",
        )
        .map_err(|e| e.to_string())?;
    let rows = st
        .query_map([n as i64], |r| r.get::<_, String>(0))
        .map_err(|e| e.to_string())?;
    Ok(rows.filter_map(Result::ok).collect())
}

/// Why a `source=user` claim is (not) grounded. Ok(()) = grounded.
pub(crate) fn grounding(conn: &Connection, text: &str, subject: &str, quote: &str) -> Result<(), String> {
    let q = norm(quote);
    let qstems = stems(quote);
    if q.len() < 3 || qstems.is_empty() {
        return Err("no quote of the user's own words was given".into());
    }
    let msgs = recent_user_messages(conn, GROUNDING_WINDOW)?;
    if !msgs.iter().any(|m| norm(m).contains(&q)) {
        return Err("the quote does not appear in the user's recent messages".into());
    }
    let mut fstems = stems(text);
    for s in stems(subject) {
        fstems.remove(&s);
    }
    if fstems.is_empty() {
        return Ok(());
    }
    // Every fact word may be bridged by a synonym of a quote word.
    let mut qexp: HashSet<String> = HashSet::new();
    for s in &qstems {
        for e in expand(s) {
            qexp.insert(stem(&e));
        }
        qexp.insert(s.clone());
    }
    let hit = fstems.iter().filter(|s| qexp.contains(*s)).count();
    if (hit as f64) / (fstems.len() as f64) < 0.5 {
        return Err("the fact says more than the quoted words support".into());
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// writing
// ---------------------------------------------------------------------------

fn jaccard(a: &HashSet<String>, b: &HashSet<String>) -> f64 {
    if a.is_empty() && b.is_empty() {
        return 1.0;
    }
    let i = a.intersection(b).count() as f64;
    let u = a.union(b).count() as f64;
    if u == 0.0 {
        0.0
    } else {
        i / u
    }
}

/// A near-duplicate of `text` (same kind and scope, not retired), if any.
fn find_duplicate(conn: &Connection, text: &str, kind: &str, scope: &str) -> Result<Option<Fact>, String> {
    let Some(q) = fts_query(text) else { return Ok(None) };
    let mut st = conn
        .prepare(&format!(
            "SELECT {} FROM facts_fts JOIN facts f ON f.rowid = facts_fts.rowid \
             WHERE facts_fts MATCH ?1 AND f.status != 'retired' AND f.kind = ?2 AND f.scope = ?3 \
             ORDER BY bm25(facts_fts) LIMIT 10",
            FACT_COLS.split(", ").map(|c| format!("f.{c}")).collect::<Vec<_>>().join(", ")
        ))
        .map_err(|e| e.to_string())?;
    let rows: Vec<Fact> = st
        .query_map(params![q, kind, scope], row_fact)
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok)
        .collect();
    let mine = stems(text);
    let nt = norm(text);
    Ok(rows
        .into_iter()
        .find(|f| norm(&f.text) == nt || jaccard(&mine, &stems(&f.text)) >= 0.75))
}

/// Remember a fact. `from_ui` = the user typed it into the Memory view, which
/// is grounded by definition.
pub fn remember(conn: &Connection, nf: &NewFact, from_ui: bool) -> Result<Remembered, String> {
    let text = nf.text.trim();
    if text.is_empty() {
        return Err("empty fact".into());
    }
    if text.chars().count() > FACT_MAX {
        return Err(format!("a fact is one short sentence (max {FACT_MAX} characters)"));
    }
    let kind = if nf.kind.is_empty() { "note" } else { nf.kind.as_str() };
    if !KINDS.contains(&kind) {
        return Err(format!("unknown kind '{kind}' (use one of: {})", KINDS.join(", ")));
    }
    let source = if from_ui {
        "user"
    } else if nf.source.is_empty() {
        "assistant"
    } else {
        nf.source.as_str()
    };
    if !SOURCES.contains(&source) {
        return Err(format!("unknown source '{source}' (use user, assistant or observed)"));
    }
    let scope = nf.scope.trim();
    let subject = nf.subject.trim();
    let due_ms = match nf.due_ms {
        Some(ms) => ms.max(0),
        None if !nf.due.trim().is_empty() => parse_due(&nf.due, local_offset_secs())
            .ok_or_else(|| format!("could not read the date '{}' (use YYYY-MM-DD HH:MM)", nf.due))?,
        None => 0,
    };

    // Decide the status: grounded user claims are active; everything else waits.
    let (status, note) = if from_ui {
        ("active", String::new())
    } else if source == "user" {
        match grounding(conn, text, subject, &nf.quote) {
            Ok(()) => ("active", String::new()),
            Err(why) => (
                "pending",
                format!("Stored as pending ({why}). Ask the user to confirm it."),
            ),
        }
    } else {
        (
            "pending",
            "Stored as pending: facts not stated by the user wait for their confirmation.".to_string(),
        )
    };

    let now = now_ms();
    if let Some(old) = find_duplicate(conn, text, kind, scope)? {
        // Re-stating something already known: refresh it, never grow the table.
        if old.status == "active" || status == "active" {
            conn.execute(
                "UPDATE facts SET text=?2, subject=CASE WHEN ?3 != '' THEN ?3 ELSE subject END, \
                 status=?4, updated_ms=?5, pinned=MAX(pinned, ?6), \
                 quote=CASE WHEN ?7 != '' THEN ?7 ELSE quote END, \
                 source=CASE WHEN ?4='active' AND status!='active' THEN ?8 ELSE source END, \
                 due_ms=CASE WHEN ?9 > 0 THEN ?9 ELSE due_ms END \
                 WHERE id=?1",
                params![
                    old.id,
                    if status == "active" { text } else { old.text.as_str() },
                    subject,
                    if old.status == "active" { "active" } else { status },
                    now,
                    nf.pinned as i64,
                    if status == "active" { nf.quote.as_str() } else { "" },
                    source,
                    due_ms
                ],
            )
            .map_err(|e| e.to_string())?;
            let action = if old.status == "active" && status != "active" { "exists" } else { "updated" };
            return Ok(Remembered {
                id: old.id,
                status: if old.status == "active" { "active".into() } else { status.into() },
                action: action.into(),
                note: if action == "exists" {
                    "Already known; nothing changed.".into()
                } else {
                    String::new()
                },
            });
        }
        return Ok(Remembered {
            id: old.id,
            status: old.status,
            action: "exists".into(),
            note: "Already waiting for the user's confirmation.".into(),
        });
    }

    let id = new_id();
    conn.execute(
        "INSERT INTO facts(id, text, kind, subject, scope, source, status, quote, created_ms, updated_ms, pinned, due_ms) \
         VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?9,?10,?11)",
        params![id, text, kind, subject, scope, source, status, nf.quote.trim(), now, nf.pinned as i64, due_ms],
    )
    .map_err(|e| e.to_string())?;
    if status == "active" {
        if let Some(old) = nf.replaces.as_deref().filter(|s| !s.is_empty()) {
            conn.execute(
                "UPDATE facts SET status='retired', replaced_by=?2, updated_ms=?3 WHERE id=?1",
                params![old, id, now],
            )
            .map_err(|e| e.to_string())?;
        }
    }
    Ok(Remembered {
        id,
        status: status.into(),
        action: if status == "active" { "added".into() } else { "pending".into() },
        note,
    })
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct FactPatch {
    pub text: Option<String>,
    pub kind: Option<String>,
    pub subject: Option<String>,
    pub scope: Option<String>,
    pub pinned: Option<bool>,
    /// New date ("YYYY-MM-DD HH:MM"); empty string clears it.
    pub due: Option<String>,
    pub followed_up: Option<bool>,
}

pub fn update(conn: &Connection, id: &str, p: &FactPatch) -> Result<Fact, String> {
    let f = get(conn, id)?.ok_or("no such fact")?;
    let text = p.text.clone().unwrap_or(f.text);
    let kind = p.kind.clone().unwrap_or(f.kind);
    if !KINDS.contains(&kind.as_str()) {
        return Err(format!("unknown kind '{kind}'"));
    }
    let due_ms = match p.due.as_deref() {
        None => f.due_ms,
        Some(d) if d.trim().is_empty() => 0,
        Some(d) => parse_due(d, local_offset_secs()).ok_or_else(|| format!("could not read the date '{d}'"))?,
    };
    // Moving a past event to a future date brings it back.
    let status = if f.status == "past" && due_ms > now_ms() { "active".to_string() } else { f.status.clone() };
    conn.execute(
        "UPDATE facts SET text=?2, kind=?3, subject=?4, scope=?5, pinned=?6, updated_ms=?7, due_ms=?8, \
         followed_up=?9, status=?10 WHERE id=?1",
        params![
            id,
            text.trim(),
            kind,
            p.subject.clone().unwrap_or(f.subject),
            p.scope.clone().unwrap_or(f.scope),
            p.pinned.unwrap_or(f.pinned) as i64,
            now_ms(),
            due_ms,
            p.followed_up.unwrap_or(f.followed_up) as i64,
            status
        ],
    )
    .map_err(|e| e.to_string())?;
    get(conn, id)?.ok_or_else(|| "fact vanished".into())
}

/// Confirm (pending -> active, it becomes the user's) or reject (deleted).
pub fn confirm(conn: &Connection, id: &str, accept: bool) -> Result<(), String> {
    if accept {
        conn.execute(
            "UPDATE facts SET status='active', source='user', updated_ms=?2 WHERE id=?1 AND status='pending'",
            params![id, now_ms()],
        )
        .map_err(|e| e.to_string())?;
    } else {
        conn.execute("DELETE FROM facts WHERE id=?1 AND status='pending'", [id])
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Forget = delete for good (the user's right). Retired facts are history.
pub fn forget(conn: &Connection, id: &str) -> Result<bool, String> {
    let n = conn.execute("DELETE FROM facts WHERE id=?1", [id]).map_err(|e| e.to_string())?;
    Ok(n > 0)
}

// ---------------------------------------------------------------------------
// reading
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ListQuery {
    pub status: Option<String>,
    pub kind: Option<String>,
    pub scope: Option<String>,
    pub query: Option<String>,
    pub limit: Option<usize>,
}

pub fn list(conn: &Connection, q: &ListQuery) -> Result<Vec<Fact>, String> {
    sweep_past(conn)?;
    let limit = q.limit.unwrap_or(500).min(5000) as i64;
    if let Some(text) = q.query.as_deref().filter(|s| !s.trim().is_empty()) {
        let Some(m) = fts_query(text) else { return Ok(vec![]) };
        let cols = FACT_COLS.split(", ").map(|c| format!("f.{c}")).collect::<Vec<_>>().join(", ");
        let mut st = conn
            .prepare(&format!(
                "SELECT {cols} FROM facts_fts JOIN facts f ON f.rowid=facts_fts.rowid WHERE facts_fts MATCH ?1 \
                 ORDER BY bm25(facts_fts) LIMIT ?2"
            ))
            .map_err(|e| e.to_string())?;
        let rows: Vec<Fact> = st
            .query_map(params![m, limit], row_fact)
            .map_err(|e| e.to_string())?
            .filter_map(Result::ok)
            .filter(|f| q.status.as_deref().map_or(f.status != "retired", |s| f.status == s))
            .filter(|f| q.kind.as_deref().map_or(true, |k| f.kind == k))
            .filter(|f| q.scope.as_deref().map_or(true, |s| f.scope == s))
            .collect();
        return Ok(rows);
    }
    let mut st = conn
        .prepare(&format!(
            "SELECT {FACT_COLS} FROM facts WHERE \
             (?1 IS NULL AND status != 'retired' OR status = ?1) AND (?2 IS NULL OR kind = ?2) \
             AND (?3 IS NULL OR scope = ?3) ORDER BY pinned DESC, updated_ms DESC LIMIT ?4"
        ))
        .map_err(|e| e.to_string())?;
    let rows = st
        .query_map(params![q.status, q.kind, q.scope, limit], row_fact)
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok)
        .collect();
    Ok(rows)
}

fn kind_weight(kind: &str) -> f64 {
    match kind {
        "profile" | "commitment" => 0.6,
        "preference" | "person" | "company" => 0.4,
        "procedure" | "project" => 0.3,
        _ => 0.0,
    }
}

/// Recall what matters for `query`. `scope`: the company the conversation is
/// about, if known; facts from another company are pushed down, never mixed in
/// at the top by accident.
pub fn recall(conn: &Connection, query: &str, k: usize, scope: Option<&str>) -> Result<Recall, String> {
    sweep_past(conn)?;
    let now = now_ms();
    let scope = scope.unwrap_or("").trim();
    // 1. Always-on: pinned and profile facts (small).
    let mut st = conn
        .prepare(&format!(
            "SELECT {FACT_COLS} FROM facts WHERE status='active' AND (pinned=1 OR kind='profile') \
             AND (scope='' OR scope=?1) ORDER BY pinned DESC, updated_ms DESC LIMIT 16"
        ))
        .map_err(|e| e.to_string())?;
    let pinned: Vec<Fact> = st
        .query_map([scope], row_fact)
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok)
        .collect();
    let pinned_ids: HashSet<String> = pinned.iter().map(|f| f.id.clone()).collect();

    // 2. Ranked facts.
    let mut facts: Vec<(f64, Fact)> = Vec::new();
    if let Some(m) = fts_query(query) {
        let cols = FACT_COLS.split(", ").map(|c| format!("f.{c}")).collect::<Vec<_>>().join(", ");
        let mut st = conn
            .prepare(&format!(
                "SELECT {cols}, bm25(facts_fts, 1.0, 0.6) AS r FROM facts_fts \
                 JOIN facts f ON f.rowid = facts_fts.rowid \
                 WHERE facts_fts MATCH ?1 AND f.status='active' ORDER BY r LIMIT 60"
            ))
            .map_err(|e| e.to_string())?;
        let qst = stems(query);
        let rows = st
            .query_map([m], |r| Ok((row_fact(r)?, r.get::<_, f64>("r")?)))
            .map_err(|e| e.to_string())?;
        for (f, r) in rows.filter_map(Result::ok) {
            if pinned_ids.contains(&f.id) {
                continue;
            }
            let fst = stems(&format!("{} {}", f.text, f.subject));
            let direct = qst.iter().filter(|s| fst.contains(*s)).count() as f64;
            let age_days = ((now - f.updated_ms).max(0) as f64) / 86_400_000.0;
            let mut score = -r + 0.35 * direct + kind_weight(&f.kind)
                + 0.15 * ((1 + f.uses) as f64).ln()
                + if age_days < 30.0 { 0.2 } else { 0.0 };
            if !scope.is_empty() {
                if f.scope == scope {
                    score += 1.0;
                } else if !f.scope.is_empty() {
                    score -= 2.0;
                }
            }
            facts.push((score, f));
        }
    }
    facts.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    let facts: Vec<Fact> = facts.into_iter().take(k).map(|(_, f)| f).collect();

    // 3. Past conversation.
    let mut episodes = Vec::new();
    if let Some(m) = fts_query(query) {
        let mut st = conn
            .prepare(
                "SELECT e.id, e.ts_ms, e.channel, e.role, e.text FROM episodes_fts \
                 JOIN episodes e ON e.id = episodes_fts.rowid \
                 WHERE episodes_fts MATCH ?1 AND e.ts_ms < ?2 ORDER BY bm25(episodes_fts) LIMIT 4",
            )
            .map_err(|e| e.to_string())?;
        let rows = st
            .query_map(params![m, now - 120_000], |r| {
                Ok(Episode {
                    id: r.get(0)?,
                    ts_ms: r.get(1)?,
                    channel: r.get(2)?,
                    role: r.get(3)?,
                    text: {
                        let t: String = r.get(4)?;
                        t.chars().take(320).collect()
                    },
                })
            })
            .map_err(|e| e.to_string())?;
        episodes = rows.filter_map(Result::ok).collect();
    }

    for f in pinned.iter().chain(facts.iter()) {
        let _ = conn.execute(
            "UPDATE facts SET uses = uses + 1, last_used_ms = ?2 WHERE id = ?1",
            params![f.id, now],
        );
    }
    Ok(Recall { pinned, facts, episodes })
}

pub fn episodes_recent(conn: &Connection, limit: usize) -> Result<Vec<Episode>, String> {
    let mut st = conn
        .prepare("SELECT id, ts_ms, channel, role, text FROM episodes ORDER BY id DESC LIMIT ?1")
        .map_err(|e| e.to_string())?;
    let rows = st
        .query_map([limit as i64], |r| {
            Ok(Episode { id: r.get(0)?, ts_ms: r.get(1)?, channel: r.get(2)?, role: r.get(3)?, text: r.get(4)? })
        })
        .map_err(|e| e.to_string())?;
    Ok(rows.filter_map(Result::ok).collect())
}

// ---------------------------------------------------------------------------
// journal
// ---------------------------------------------------------------------------

pub fn journal_get(conn: &Connection) -> Result<String, String> {
    Ok(conn
        .query_row("SELECT text FROM journal WHERE id=1", [], |r| r.get::<_, String>(0))
        .optional()
        .map_err(|e| e.to_string())?
        .unwrap_or_default())
}

pub fn journal_set(conn: &Connection, text: &str) -> Result<(), String> {
    let mut t = text.to_string();
    if t.chars().count() > JOURNAL_CAP {
        // Keep the newest end: drop whole lines from the top.
        let chars: Vec<char> = t.chars().collect();
        let cut: String = chars[chars.len() - JOURNAL_CAP..].iter().collect();
        t = match cut.find('\n') {
            Some(i) => cut[i + 1..].to_string(),
            None => cut,
        };
    }
    conn.execute(
        "INSERT INTO journal(id, text, updated_ms) VALUES (1, ?1, ?2) \
         ON CONFLICT(id) DO UPDATE SET text=excluded.text, updated_ms=excluded.updated_ms",
        params![t, now_ms()],
    )
    .map_err(|e| e.to_string())?;
    Ok(())
}

pub fn journal_append(conn: &Connection, line: &str) -> Result<String, String> {
    let mut j = journal_get(conn)?;
    if !j.is_empty() && !j.ends_with('\n') {
        j.push('\n');
    }
    j.push_str(line.trim());
    j.push('\n');
    journal_set(conn, &j)?;
    journal_get(conn)
}

pub fn stats(conn: &Connection) -> Result<Stats, String> {
    let c = |sql: &str| conn.query_row(sql, [], |r| r.get::<_, i64>(0)).unwrap_or(0);
    Ok(Stats {
        active: c("SELECT count(*) FROM facts WHERE status='active'"),
        pending: c("SELECT count(*) FROM facts WHERE status='pending'"),
        retired: c("SELECT count(*) FROM facts WHERE status='retired'"),
        past: c("SELECT count(*) FROM facts WHERE status='past'"),
        episodes: c("SELECT count(*) FROM episodes"),
        journal_chars: c("SELECT coalesce(length(text),0) FROM journal WHERE id=1"),
        path: db_path().display().to_string(),
        encrypted: true,
    })
}

/// Text block for an agent prompt: what the EA knows that bears on `query`.
pub fn context_block(conn: &Connection, query: &str, scope: Option<&str>) -> Result<String, String> {
    let r = recall(conn, query, 10, scope)?;
    let mut s = String::new();
    let line = |f: &Fact| {
        let mut l = format!("- [{}] {}", f.id, f.text);
        if !f.scope.is_empty() {
            l.push_str(&format!(" (company: {})", f.scope));
        }
        l
    };
    if !r.pinned.is_empty() {
        s.push_str("About the user (always true unless they say otherwise):\n");
        for f in &r.pinned {
            s.push_str(&line(f));
            s.push('\n');
        }
    }
    if !r.facts.is_empty() {
        s.push_str("Memories that may bear on this message:\n");
        for f in &r.facts {
            s.push_str(&line(f));
            s.push('\n');
        }
    }
    let off = local_offset_secs();
    let soon = upcoming(conn, 7 * 86_400_000)?;
    if !soon.is_empty() {
        s.push_str("Coming up (offer a reminder if none is set):\n");
        for f in &soon {
            s.push_str(&format!("- {} {}\n", fmt_local(f.due_ms, off), line(f).trim_start_matches("- ")));
        }
    }
    let ask = past_to_follow_up(conn, 3 * 86_400_000)?;
    if !ask.is_empty() {
        s.push_str(
            "Recently past, not yet followed up (ask how it went when it fits, remember the outcome, \
             then memory_update followedUp=true):\n",
        );
        for f in &ask {
            s.push_str(&format!("- {} {}\n", fmt_local(f.due_ms, off), line(f).trim_start_matches("- ")));
        }
    }
    if !r.episodes.is_empty() {
        s.push_str("Earlier in your conversations:\n");
        for e in &r.episodes {
            let when = fmt_day(e.ts_ms);
            s.push_str(&format!("- {when}, {}: {}\n", e.role, e.text.replace('\n', " ")));
        }
    }
    Ok(s)
}

/// How long after its date an event stays current (a late-running meeting,
/// a deadline at the end of the day) before it becomes history.
const PAST_GRACE_MS: i64 = 12 * 3_600_000;

/// Move dated facts whose time has passed into history. They stay searchable
/// (status `past`) but leave current context.
pub fn sweep_past(conn: &Connection) -> Result<usize, String> {
    conn.execute(
        "UPDATE facts SET status='past', updated_ms=?1 WHERE status='active' AND due_ms > 0 AND due_ms < ?2",
        params![now_ms(), now_ms() - PAST_GRACE_MS],
    )
    .map_err(|e| e.to_string())
}

/// Dated facts still ahead (or within the grace window), soonest first.
pub fn upcoming(conn: &Connection, within_ms: i64) -> Result<Vec<Fact>, String> {
    let now = now_ms();
    let mut st = conn
        .prepare(&format!(
            "SELECT {FACT_COLS} FROM facts WHERE status='active' AND due_ms > 0 AND due_ms <= ?1 \
             ORDER BY due_ms LIMIT 20"
        ))
        .map_err(|e| e.to_string())?;
    let rows = st.query_map([now + within_ms], row_fact).map_err(|e| e.to_string())?;
    Ok(rows.filter_map(Result::ok).collect())
}

/// Events that ended within `within_ms` and nobody asked about yet.
pub fn past_to_follow_up(conn: &Connection, within_ms: i64) -> Result<Vec<Fact>, String> {
    let now = now_ms();
    let mut st = conn
        .prepare(&format!(
            "SELECT {FACT_COLS} FROM facts WHERE status='past' AND followed_up=0 AND due_ms >= ?1 \
             AND kind IN ('commitment', 'note', 'project', 'person', 'company') ORDER BY due_ms LIMIT 10"
        ))
        .map_err(|e| e.to_string())?;
    let rows = st.query_map([now - within_ms], row_fact).map_err(|e| e.to_string())?;
    Ok(rows.filter_map(Result::ok).collect())
}

pub(crate) fn local_offset_secs() -> i64 {
    crate::ea::local_offset_secs()
}

/// "Wed 2026-12-02 12:00" in local time.
pub(crate) fn fmt_local(ms: i64, off_secs: i64) -> String {
    let l = ms + off_secs * 1000;
    let days = l.div_euclid(86_400_000);
    let mins = l.div_euclid(60_000).rem_euclid(1440);
    let wd = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"][days.rem_euclid(7) as usize];
    format!("{wd} {} {:02}:{:02}", fmt_day(l), mins / 60, mins % 60)
}

/// Days since 1970-01-01 for a civil date (inverse of `civil`).
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Parse a due date: "YYYY-MM-DD", "YYYY-MM-DD HH:MM[:SS]", "YYYY-MM-DDTHH:MM",
/// optionally ending in "Z" or "+HH:MM"/"-HH:MM". Without an offset it is local
/// time. A date alone means the end of that day.
pub fn parse_due(s: &str, local_off_secs: i64) -> Option<i64> {
    let s = s.trim();
    let (date, rest) = (s.get(..10)?, s.get(10..).unwrap_or(""));
    let mut it = date.split('-');
    let y: i64 = it.next()?.parse().ok()?;
    let mo: u32 = it.next()?.parse().ok()?;
    let d: u32 = it.next()?.parse().ok()?;
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) {
        return None;
    }
    let rest = rest.trim_start_matches(['T', ' ']);
    let (time, tz) = match rest.find(['Z', '+']).or_else(|| rest.get(1..).and_then(|r| r.find('-').map(|i| i + 1))) {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    let (h, mi, sec) = if time.is_empty() {
        (23, 59, 0)
    } else {
        let mut t = time.split(':');
        let h: i64 = t.next()?.trim().parse().ok()?;
        let mi: i64 = t.next().unwrap_or("0").trim().parse().ok()?;
        let sec: i64 = t.next().map(|x| x.trim().split('.').next().unwrap_or("0").parse().unwrap_or(0)).unwrap_or(0);
        if h > 23 || mi > 59 {
            return None;
        }
        (h, mi, sec)
    };
    let off = if tz.is_empty() {
        local_off_secs
    } else if tz == "Z" {
        0
    } else {
        let sign = if tz.starts_with('-') { -1 } else { 1 };
        let mut t = tz[1..].split(':');
        let oh: i64 = t.next()?.parse().ok()?;
        let om: i64 = t.next().unwrap_or("0").parse().ok()?;
        sign * (oh * 3600 + om * 60)
    };
    let days = days_from_civil(y, mo, d);
    Some((days * 86_400 + h * 3600 + mi * 60 + sec - off) * 1000)
}

pub(crate) fn fmt_day(ms: i64) -> String {
    let days = ms.div_euclid(86_400_000);
    let (y, m, d) = civil(days);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Days since 1970-01-01 to a civil date (Howard Hinnant's algorithm).
fn civil(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

// ---------------------------------------------------------------------------
// Tauri commands (the Memory view; the user is the caller)
// ---------------------------------------------------------------------------

#[tauri::command(async)]
pub fn memory_list(query: Option<ListQuery>) -> Result<Vec<Fact>, String> {
    list(&open()?, &query.unwrap_or_default())
}

#[tauri::command(async)]
pub fn memory_add(fact: NewFact) -> Result<Remembered, String> {
    remember(&open()?, &fact, true)
}

#[tauri::command(async)]
pub fn memory_update(id: String, patch: FactPatch) -> Result<Fact, String> {
    update(&open()?, &id, &patch)
}

#[tauri::command(async)]
pub fn memory_confirm(id: String, accept: bool) -> Result<(), String> {
    confirm(&open()?, &id, accept)
}

#[tauri::command(async)]
pub fn memory_forget(id: String) -> Result<bool, String> {
    forget(&open()?, &id)
}

#[tauri::command(async)]
pub fn memory_recall(query: String, scope: Option<String>) -> Result<Recall, String> {
    recall(&open()?, &query, 10, scope.as_deref())
}

#[tauri::command(async)]
pub fn memory_journal_get() -> Result<String, String> {
    journal_get(&open()?)
}

#[tauri::command]
pub fn memory_journal_set(text: String) -> Result<(), String> {
    journal_set(&open()?, &text)
}

#[tauri::command(async)]
pub fn memory_episodes(limit: Option<usize>) -> Result<Vec<Episode>, String> {
    episodes_recent(&open()?, limit.unwrap_or(100).min(2000))
}

#[tauri::command(async)]
pub fn memory_stats() -> Result<Stats, String> {
    stats(&open()?)
}

/// Erase everything: facts, conversation log and journal. The key stays.
#[tauri::command]
pub fn memory_wipe() -> Result<(), String> {
    let c = open()?;
    tidy::wipe(&c)?;
    c.execute_batch("DELETE FROM facts; DELETE FROM episodes; DELETE FROM journal; VACUUM;")
        .map_err(|e| e.to_string())
}
