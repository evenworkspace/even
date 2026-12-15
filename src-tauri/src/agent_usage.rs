//! What the coding agents used: tokens, cost and plan limits.
//!
//! Every agent already keeps its own record on this computer. This reads those
//! files (never writes to them) and keeps the counts in `~/.even/usage.db`, so
//! the second look is instant and a count outlives the agent's own clean-up.
//! Counts, model names and folders only: never a prompt or an answer. Nothing
//! is uploaded.
//!
//! Cost is what the agent itself reported, or an estimate from the public price
//! list (`reported` says which). On a subscription neither is what was paid.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Raise when PRICES changes: estimates already stored are worked out again.
const PRICE_VERSION: i64 = 1;
/// Grok's unit: 10^10 ticks to the dollar (its docs, headless mode).
const GROK_TICKS_PER_USD: f64 = 1e10;

// ---------- prices ----------

/// Dollars per million tokens: input, output, cache read, cache write (5 min).
#[derive(Clone, Copy)]
struct Rate(f64, f64, f64, f64);

struct Price {
    model: &'static str,
    base: Rate,
    /// Requests whose prompt is longer than this pay the second rate.
    long: Option<(u64, Rate)>,
}

const fn p(model: &'static str, base: Rate) -> Price {
    Price { model, base, long: None }
}
const fn pl(model: &'static str, base: Rate, over: u64, long: Rate) -> Price {
    Price { model, base, long: Some((over, long)) }
}

/// Public list prices, checked 15 Dec 2026 on platform.claude.com and
/// developers.openai.com. Google's come from models.dev.
/// A model that is not here gets no estimate, and the screen says so.
const PRICES: &[Price] = &[
    p("claude-fable-5-2", Rate(8.0, 40.0, 0.2, 10.0)),
    p("claude-fable-5-1", Rate(10.0, 50.0, 0.25, 12.5)),
    p("claude-fable-5", Rate(10.0, 50.0, 1.0, 12.5)),
    p("claude-opus-5-5", Rate(4.0, 20.0, 0.2, 5.0)),
    p("claude-opus-5", Rate(5.0, 25.0, 0.5, 6.25)),
    p("claude-opus-4-8", Rate(5.0, 25.0, 0.5, 6.25)),
    p("claude-opus-4-7", Rate(5.0, 25.0, 0.5, 6.25)),
    p("claude-opus-4-6", Rate(5.0, 25.0, 0.5, 6.25)),
    p("claude-opus-4-5", Rate(5.0, 25.0, 0.5, 6.25)),
    p("claude-opus-4-1", Rate(15.0, 75.0, 1.5, 18.75)),
    p("claude-sonnet-5-5", Rate(2.0, 10.0, 0.1, 2.5)),
    p("claude-sonnet-5", Rate(2.0, 10.0, 0.2, 2.5)),
    p("claude-sonnet-4-6", Rate(3.0, 15.0, 0.3, 3.75)),
    p("claude-sonnet-4-5", Rate(3.0, 15.0, 0.3, 3.75)),
    pl("claude-haiku-5-5", Rate(0.1, 0.5, 0.01, 0.125), 100_000, Rate(0.5, 2.5, 0.05, 0.625)),
    p("claude-haiku-4-5", Rate(1.0, 5.0, 0.1, 1.25)),
    pl("gpt-6.3-astra", Rate(8.0, 40.0, 0.4, 10.0), 272_000, Rate(16.0, 60.0, 0.8, 20.0)),
    pl("gpt-6.2-astra", Rate(8.0, 40.0, 0.4, 10.0), 272_000, Rate(16.0, 60.0, 0.8, 20.0)),
    pl("gpt-6.2-sol", Rate(2.0, 10.0, 0.1, 2.5), 272_000, Rate(4.0, 15.0, 0.2, 5.0)),
    pl("gpt-6.1-sol", Rate(2.0, 10.0, 0.1, 2.5), 272_000, Rate(4.0, 15.0, 0.2, 5.0)),
    pl("gpt-6.1-terra", Rate(1.0, 5.0, 0.05, 1.25), 272_000, Rate(2.0, 7.5, 0.1, 2.5)),
    pl("gpt-6-astra", Rate(10.0, 50.0, 1.0, 12.5), 272_000, Rate(20.0, 75.0, 2.0, 25.0)),
    pl("gpt-6-sol", Rate(2.0, 10.0, 0.2, 2.5), 272_000, Rate(4.0, 15.0, 0.4, 5.0)),
    pl("gpt-6-luna", Rate(0.1, 0.5, 0.01, 0.125), 272_000, Rate(0.2, 0.75, 0.02, 0.25)),
    pl("gpt-5.6-sol", Rate(5.0, 30.0, 0.5, 6.25), 272_000, Rate(10.0, 45.0, 1.0, 12.5)),
    pl("gpt-5.6-terra", Rate(2.0, 12.0, 0.2, 2.5), 272_000, Rate(4.0, 18.0, 0.4, 5.0)),
    pl("gpt-5.6-luna", Rate(0.2, 1.2, 0.02, 0.25), 272_000, Rate(0.4, 1.8, 0.04, 0.5)),
    pl("gpt-5.5", Rate(5.0, 30.0, 0.5, 5.0), 272_000, Rate(10.0, 45.0, 1.0, 10.0)),
    pl("gpt-5.4", Rate(2.5, 15.0, 0.25, 2.5), 272_000, Rate(5.0, 22.5, 0.5, 5.0)),
    p("gpt-5.4-mini", Rate(0.75, 4.5, 0.075, 0.75)),
    p("gpt-5.3-codex", Rate(1.75, 14.0, 0.175, 1.75)),
    p("gpt-5.2", Rate(1.75, 14.0, 0.175, 1.75)),
    p("gpt-5.2-codex", Rate(1.75, 14.0, 0.175, 1.75)),
    p("gpt-5.1", Rate(1.25, 10.0, 0.125, 1.25)),
    p("gemini-4-carbon", Rate(4.0, 20.0, 0.2, 4.0)),
    p("gemini-4-argon", Rate(4.0, 20.0, 0.2, 4.0)),
    p("gemini-4-neon", Rate(3.0, 15.0, 0.15, 3.0)),
    p("gemini-4-hydrogen", Rate(1.5, 7.5, 0.075, 1.5)),
    p("gemini-3.8-flash", Rate(0.75, 3.75, 0.075, 0.75)),
    p("gemini-3.7-flash", Rate(0.75, 3.75, 0.075, 0.75)),
    p("gemini-3.6-flash", Rate(0.75, 3.75, 0.075, 0.75)),
    p("gemini-3.5-flash", Rate(1.5, 9.0, 0.15, 1.5)),
    p("gemini-3.5-flash-lite", Rate(0.3, 2.5, 0.03, 0.3)),
    pl("gemini-3.1-pro-preview", Rate(2.0, 12.0, 0.2, 2.0), 200_000, Rate(4.0, 18.0, 0.4, 4.0)),
];

/// Exact, or the same id with a date (`-20251101`), a window (`[1m]`) or
/// Antigravity's effort (`-high`) behind it. Never a guess at a near name: a
/// wrong price is worse than none.
fn price_of(model: &str) -> Option<&'static Price> {
    let m = model.trim().to_ascii_lowercase();
    let m = m.rsplit('/').next().unwrap_or(&m);
    let m = m.split('[').next().unwrap_or(m);
    let find = |m: &str| PRICES.iter().find(|p| p.model == m);
    find(m).or_else(|| {
        let (head, tail) = m.rsplit_once('-')?;
        let date = tail.len() == 8 && tail.bytes().all(|b| b.is_ascii_digit());
        (date || ["low", "medium", "high"].contains(&tail)).then(|| find(head)).flatten()
    })
}

// ---------- one request ----------

/// One answer of an agent. `input` never includes what the cache served.
#[derive(Clone, Debug, Default, PartialEq)]
struct Use {
    /// Names the answer for good, so reading it twice counts it once.
    key: String,
    ts: i64,
    folder: String,
    model: String,
    input: u64,
    output: u64,
    cache_read: u64,
    cache_write: u64,
    /// The part of `cache_write` kept for an hour, which costs 1.6 times more.
    cache_write_1h: u64,
    /// Fast mode and US-only processing cost more.
    mult: f64,
    searches: u64,
    /// What the agent said it cost.
    cost: Option<f64>,
}

fn estimate(u: &Use) -> Option<f64> {
    let price = price_of(&u.model)?;
    let prompt = u.input + u.cache_read + u.cache_write;
    let Rate(i, o, r, w) = match price.long {
        Some((over, long)) if prompt > over => long,
        _ => price.base,
    };
    let hour = u.cache_write_1h.min(u.cache_write);
    let short = u.cache_write - hour;
    let tokens = u.input as f64 * i + u.output as f64 * o + u.cache_read as f64 * r + short as f64 * w + hour as f64 * i * 2.0;
    let mult = if u.mult > 0.0 { u.mult } else { 1.0 };
    Some(tokens / 1e6 * mult + u.searches as f64 * 0.01)
}

fn num(v: &Value, k: &str) -> u64 {
    v.get(k).and_then(|x| x.as_u64().or_else(|| x.as_f64().map(|f| f.max(0.0) as u64))).unwrap_or(0)
}
fn text(v: &Value, k: &str) -> String {
    v.get(k).and_then(|x| x.as_str()).unwrap_or("").to_string()
}
fn when(v: &Value, k: &str) -> i64 {
    v.get(k)
        .and_then(|x| x.as_str())
        .and_then(|s| time::OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339).ok())
        .map(|t| (t.unix_timestamp_nanos() / 1_000_000) as i64)
        .unwrap_or(0)
}

// ---------- plan limits ----------

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Window {
    /// five_hour | seven_day | another name the agent gave
    pub id: String,
    pub minutes: u64,
    pub used_pct: f64,
    /// Unix seconds; 0 when the agent did not say.
    pub resets_at: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Limits {
    pub agent: String,
    pub plan: String,
    /// When the agent said so, in ms.
    pub at: i64,
    pub windows: Vec<Window>,
}

fn window_id(minutes: u64) -> String {
    match minutes {
        300 => "five_hour".into(),
        10080 => "seven_day".into(),
        m => format!("{m}_minutes"),
    }
}

fn codex_limits(payload: &Value, at: i64) -> Option<Limits> {
    let r = payload.get("rate_limits").filter(|r| r.is_object())?;
    // "premium" and the like are separate meters, not the plan's.
    if r.get("limit_id").and_then(|x| x.as_str()).is_some_and(|id| id != "codex") {
        return None;
    }
    let windows: Vec<Window> = ["primary", "secondary"]
        .iter()
        .filter_map(|k| {
            let w = r.get(*k).filter(|w| w.is_object())?;
            let minutes = num(w, "window_minutes");
            Some(Window {
                id: window_id(minutes),
                minutes,
                used_pct: w.get("used_percent")?.as_f64()?,
                resets_at: w.get("resets_at").and_then(|x| x.as_i64()).unwrap_or(0),
            })
        })
        .collect();
    (!windows.is_empty()).then(|| Limits { agent: "codex".into(), plan: text(r, "plan_type"), at, windows })
}

/// Claude Code's `rate_limit_event`, which it writes to Even while it works.
fn claude_limits(ev: &Value, at: i64) -> Option<Limits> {
    let info = ev.get("rate_limit_info")?;
    let windows: Vec<Window> = info
        .get("unifiedWindows")?
        .as_object()?
        .iter()
        .filter_map(|(id, w)| {
            Some(Window {
                id: id.clone(),
                minutes: match id.as_str() {
                    "five_hour" => 300,
                    s if s.starts_with("seven_day") => 10080,
                    _ => 0,
                },
                used_pct: w.get("utilization")?.as_f64()? * 100.0,
                resets_at: w.get("resetsAt").and_then(|x| x.as_i64()).unwrap_or(0),
            })
        })
        .collect();
    (!windows.is_empty()).then(|| Limits { agent: "claude".into(), plan: String::new(), at, windows })
}

/// Called with each `rate_limit_event` line Even sees.
pub fn note_claude_limits(ev: &Value) {
    // Unit tests of the chat feed such lines through; keep them off the disk.
    if cfg!(test) {
        return;
    }
    let Some(l) = claude_limits(ev, now_ms()) else { return };
    std::thread::spawn(move || {
        if let Ok(db) = open() {
            let _ = save_limits(&db, &l);
        }
    });
}

fn save_limits(db: &Connection, l: &Limits) -> rusqlite::Result<()> {
    db.execute(
        "insert into limits(agent, at, data) values(?1, ?2, ?3)
         on conflict(agent) do update set at = excluded.at, data = excluded.data where excluded.at >= limits.at",
        params![l.agent, l.at, serde_json::to_string(l).unwrap_or_default()],
    )
    .map(|_| ())
}

fn load_limits(db: &Connection) -> Vec<Limits> {
    let Ok(mut q) = db.prepare("select data from limits order by agent") else { return vec![] };
    let Ok(rows) = q.query_map([], |r| r.get::<_, String>(0)) else { return vec![] };
    rows.flatten().filter_map(|d| serde_json::from_str(&d).ok()).collect()
}

// ---------- readers ----------

/// What a line-by-line reader carries from one line to the next. Kept with the
/// file, so reading goes on where it stopped.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Carry {
    #[serde(default)]
    session: String,
    #[serde(default)]
    folder: String,
    #[serde(default)]
    model: String,
    #[serde(default)]
    total: u64,
    #[serde(default)]
    fork: bool,
    #[serde(skip)]
    limits: Option<Limits>,
}

type LineReader = fn(&str, &mut Carry) -> Option<Use>;

fn claude_line(line: &str, c: &mut Carry) -> Option<Use> {
    // The folder the chat began in: `cwd` moves with every `cd` the agent runs.
    if c.folder.is_empty() && line.contains("\"cwd\"") {
        c.folder = serde_json::from_str::<Value>(line).map(|v| text(&v, "cwd")).unwrap_or_default();
    }
    if !line.contains("\"usage\"") {
        return None;
    }
    let v: Value = serde_json::from_str(line).ok()?;
    if v.get("type")?.as_str()? != "assistant" {
        return None;
    }
    let m = v.get("message")?;
    let u = m.get("usage")?;
    let model = text(m, "model");
    let id = text(m, "id");
    if id.is_empty() || model.starts_with('<') {
        return None;
    }
    let is = |k: &str, want: &str| u.get(k).and_then(|x| x.as_str()) == Some(want);
    Some(Use {
        // An answer is written once per part, and copied into a resumed chat:
        // same id, so it counts once.
        key: format!("{id}:{}", text(&v, "requestId")),
        ts: when(&v, "timestamp"),
        // The assistant starts outside any project (at the root): its work
        // counts where it went.
        folder: if c.folder == "/" { text(&v, "cwd") } else { c.folder.clone() },
        model,
        input: num(u, "input_tokens"),
        output: num(u, "output_tokens"),
        cache_read: num(u, "cache_read_input_tokens"),
        cache_write: num(u, "cache_creation_input_tokens"),
        cache_write_1h: u.get("cache_creation").map(|c| num(c, "ephemeral_1h_input_tokens")).unwrap_or(0),
        mult: if is("speed", "fast") { 2.0 } else { 1.0 } * if is("inference_geo", "us") { 1.1 } else { 1.0 },
        searches: u.get("server_tool_use").map(|s| num(s, "web_search_requests")).unwrap_or(0),
        cost: None,
    })
}

fn codex_line(line: &str, c: &mut Carry) -> Option<Use> {
    let wanted = ["\"token_count\"", "\"turn_context\"", "\"session_meta\""];
    if !wanted.iter().any(|w| line.contains(w)) {
        return None;
    }
    let v: Value = serde_json::from_str(line).ok()?;
    let pl = v.get("payload")?;
    match v.get("type")?.as_str()? {
        "session_meta" => {
            // A fork starts with its parent's lines, its own meta first.
            if c.session.is_empty() {
                c.session = text(pl, "id");
                c.folder = text(pl, "cwd");
                c.fork = !text(pl, "forked_from_id").is_empty();
            }
            None
        }
        "turn_context" => {
            for (to, k) in [(&mut c.model, "model"), (&mut c.folder, "cwd")] {
                let s = text(pl, k);
                if !s.is_empty() {
                    *to = s;
                }
            }
            None
        }
        "event_msg" if pl.get("type").and_then(|t| t.as_str()) == Some("token_count") => {
            let ts = when(&v, "timestamp");
            if let Some(l) = codex_limits(pl, ts) {
                c.limits = Some(l);
            }
            let info = pl.get("info").filter(|i| i.is_object())?;
            let total = num(info.get("total_token_usage")?, "total_tokens");
            // The same count is said again whenever a limit changes.
            if total == c.total {
                return None;
            }
            c.total = total;
            let u = info.get("last_token_usage")?;
            let (input, read, write) = (num(u, "input_tokens"), num(u, "cached_input_tokens"), num(u, "cache_write_input_tokens"));
            let output = num(u, "output_tokens");
            (input + output > 0).then(|| Use {
                key: if c.fork { format!("fork:{total}:{input}:{output}") } else { format!("{}:{total}:{input}:{output}", c.session) },
                ts,
                folder: c.folder.clone(),
                model: c.model.clone(),
                input: input.saturating_sub(read + write),
                output,
                cache_read: read,
                cache_write: write,
                ..Use::default()
            })
        }
        _ => None,
    }
}

fn gemini_line(line: &str, c: &mut Carry) -> Option<Use> {
    if !line.contains("\"tokens\"") {
        return None;
    }
    let v: Value = serde_json::from_str(line).ok()?;
    let t = v.get("tokens").filter(|t| t.is_object())?;
    let id = text(&v, "id");
    let read = num(t, "cached");
    (!id.is_empty()).then(|| Use {
        key: id,
        ts: when(&v, "timestamp"),
        folder: c.folder.clone(),
        model: text(&v, "model"),
        input: num(t, "input").saturating_sub(read) + num(t, "tool"),
        output: num(t, "output") + num(t, "thoughts"),
        cache_read: read,
        ..Use::default()
    })
}

fn antigravity_line(line: &str, c: &mut Carry) -> Option<Use> {
    if !line.contains("\"input_tokens\"") {
        return None;
    }
    let v: Value = serde_json::from_str(line).ok()?;
    let (input, output, read) = (num(&v, "input_tokens"), num(&v, "output_tokens"), num(&v, "cache_read_tokens"));
    (input + output + read > 0).then(|| Use {
        key: format!("{}:{}", c.session, num(&v, "step_index")),
        ts: when(&v, "created_at"),
        model: text(&v, "model"),
        input,
        output,
        cache_read: read,
        ..Use::default()
    })
}

fn qwen_line(line: &str, _: &mut Carry) -> Option<Use> {
    let v: Value = serde_json::from_str(line).ok()?;
    let (input, read) = (num(&v, "inputTokens"), num(&v, "cachedTokens"));
    let id = text(&v, "id");
    (!id.is_empty()).then(|| Use {
        key: id,
        ts: when(&v, "timestamp"),
        model: text(&v, "model"),
        input: input.saturating_sub(read),
        output: num(&v, "totalTokens").saturating_sub(input).max(num(&v, "outputTokens")),
        cache_read: read,
        ..Use::default()
    })
}

/// Grok writes one small `usage.json` per chat, with a line per turn.
fn grok_uses(v: &Value, folder: &str) -> Vec<Use> {
    let session = text(v, "sessionId");
    let mut out = Vec::new();
    for turn in v.get("turns").and_then(|t| t.as_array()).into_iter().flatten() {
        for (model, u) in turn.get("modelUsage").and_then(|m| m.as_object()).into_iter().flatten() {
            let (read, write) = (num(u, "cachedReadTokens"), num(u, "cacheCreationTokens"));
            let ticks = u.get("costUsdTicks").and_then(|x| x.as_f64());
            out.push(Use {
                key: format!("{session}:{}:{model}", num(turn, "turnNumber")),
                ts: when(turn, "endedAt"),
                folder: folder.into(),
                model: model.clone(),
                input: num(u, "inputTokens").saturating_sub(read + write),
                output: num(u, "outputTokens"),
                cache_read: read,
                cache_write: write,
                cost: ticks.map(|t| t / GROK_TICKS_PER_USD),
                ..Use::default()
            });
        }
    }
    out
}

/// OpenCode's and Kilo's `message.data`.
fn opencode_use(id: &str, data: &str) -> Option<Use> {
    let v: Value = serde_json::from_str(data).ok()?;
    let t = v.get("tokens")?;
    let at = |p: &str| t.pointer(p).and_then(|x| x.as_f64()).unwrap_or(0.0).max(0.0) as u64;
    let u = Use {
        key: id.into(),
        ts: v.pointer("/time/created").and_then(|x| x.as_i64()).unwrap_or(0),
        folder: v.pointer("/path/cwd").and_then(|x| x.as_str()).unwrap_or("").into(),
        model: text(&v, "modelID"),
        input: at("/input"),
        output: at("/output") + at("/reasoning"),
        cache_read: at("/cache/read"),
        cache_write: at("/cache/write"),
        ..Use::default()
    };
    if u.input + u.output + u.cache_read + u.cache_write == 0 {
        return None;
    }
    // A signed-in subscription is written down as 0: estimate it when the model
    // has a list price. A free model has none and stays at 0.
    let said = v.get("cost").and_then(|c| c.as_f64()).unwrap_or(0.0);
    let cost = if said > 0.0 || estimate(&u).is_none() { Some(said) } else { None };
    Some(Use { cost, ..u })
}

// ---------- store ----------

fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

fn home() -> Option<PathBuf> {
    crate::home_var().ok().map(PathBuf::from)
}

fn open() -> Result<Connection, String> {
    let dir = home().ok_or("no home folder")?.join(".even");
    let _ = std::fs::create_dir_all(&dir);
    open_at(&dir.join("usage.db"))
}

fn open_at(path: &Path) -> Result<Connection, String> {
    let e = |e: rusqlite::Error| e.to_string();
    let db = Connection::open(path).map_err(e)?;
    let _ = db.busy_timeout(std::time::Duration::from_secs(10));
    db.execute_batch(
        "pragma journal_mode = wal; pragma synchronous = normal;
         create table if not exists uses(
           agent text not null, key text not null, ts integer not null, folder text not null, model text not null,
           input integer not null, output integer not null, cache_read integer not null, cache_write integer not null,
           cache_write_1h integer not null, mult real not null, searches integer not null,
           cost real, reported integer not null, primary key(agent, key)) without rowid;
         create index if not exists uses_ts on uses(ts);
         create table if not exists files(path text primary key, size integer not null, mtime integer not null, pos integer not null, carry text not null);
         create table if not exists limits(agent text primary key, at integer not null, data text not null);
         create table if not exists meta(key text primary key, value integer not null);",
    )
    .map_err(e)?;
    reprice(&db).map_err(e)?;
    Ok(db)
}

fn meta(db: &Connection, key: &str) -> i64 {
    db.query_row("select value from meta where key = ?1", [key], |r| r.get(0)).optional().ok().flatten().unwrap_or(0)
}
fn set_meta(db: &Connection, key: &str, value: i64) -> rusqlite::Result<()> {
    db.execute("insert into meta values(?1, ?2) on conflict(key) do update set value = excluded.value", params![key, value]).map(|_| ())
}

fn reprice(db: &Connection) -> rusqlite::Result<()> {
    if meta(db, "prices") == PRICE_VERSION {
        return Ok(());
    }
    let tx = db.unchecked_transaction()?;
    let rows: Vec<(String, Use)> = {
        let mut q = tx.prepare("select agent, key, model, input, output, cache_read, cache_write, cache_write_1h, mult, searches from uses where reported = 0")?;
        let it = q.query_map([], |r| {
            Ok((
                r.get(0)?,
                Use {
                    key: r.get(1)?,
                    model: r.get(2)?,
                    input: r.get::<_, i64>(3)? as u64,
                    output: r.get::<_, i64>(4)? as u64,
                    cache_read: r.get::<_, i64>(5)? as u64,
                    cache_write: r.get::<_, i64>(6)? as u64,
                    cache_write_1h: r.get::<_, i64>(7)? as u64,
                    mult: r.get(8)?,
                    searches: r.get::<_, i64>(9)? as u64,
                    ..Use::default()
                },
            ))
        })?;
        it.collect::<rusqlite::Result<_>>()?
    };
    for (agent, u) in rows {
        tx.execute("update uses set cost = ?3 where agent = ?1 and key = ?2", params![agent, u.key, estimate(&u)])?;
    }
    set_meta(&tx, "prices", PRICE_VERSION)?;
    tx.commit()
}

/// Add an answer, or correct it: a part written early has fewer tokens than
/// the finished one, so the larger count stays.
fn add(db: &Connection, agent: &str, u: &Use) -> rusqlite::Result<()> {
    if u.ts <= 0 {
        return Ok(());
    }
    if let Some(sig) = u.key.strip_prefix("fork:") {
        // A forked chat repeats its parent's counts: skip those already here.
        let known: bool = db.query_row(
            "select exists(select 1 from uses where agent = ?1 and key like '%:' || ?2)",
            params![agent, sig],
            |r| r.get(0),
        )?;
        if known {
            return Ok(());
        }
    }
    db.prepare_cached(
        "insert into uses values(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)
         on conflict(agent, key) do update set
           input = excluded.input, output = excluded.output, cache_read = excluded.cache_read, cache_write = excluded.cache_write,
           cache_write_1h = excluded.cache_write_1h, mult = excluded.mult, searches = excluded.searches,
           cost = excluded.cost, reported = excluded.reported
         where excluded.output >= uses.output",
    )?
    .execute(params![
        agent,
        u.key,
        u.ts,
        u.folder,
        u.model,
        u.input as i64,
        u.output as i64,
        u.cache_read as i64,
        u.cache_write as i64,
        u.cache_write_1h as i64,
        if u.mult > 0.0 { u.mult } else { 1.0 },
        u.searches as i64,
        u.cost.or_else(|| estimate(u)),
        u.cost.is_some()
    ])
    .map(|_| ())
}

// ---------- reading the files ----------

fn files_under(root: &Path, keep: &dyn Fn(&Path) -> bool) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir).into_iter().flatten().flatten() {
            let Ok(t) = e.file_type() else { continue };
            let path = e.path();
            if t.is_dir() {
                stack.push(path);
            } else if t.is_file() && keep(&path) {
                out.push(path);
            }
        }
    }
    out.sort();
    out
}

fn stamp(path: &Path) -> Option<(i64, i64)> {
    let m = std::fs::metadata(path).ok()?;
    let t = m.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?;
    Some((m.len() as i64, t.as_millis() as i64))
}

struct Seen {
    size: i64,
    mtime: i64,
    pos: i64,
    carry: String,
}

fn seen(db: &Connection, path: &str) -> Option<Seen> {
    db.prepare_cached("select size, mtime, pos, carry from files where path = ?1")
        .ok()?
        .query_row([path], |r| Ok(Seen { size: r.get(0)?, mtime: r.get(1)?, pos: r.get(2)?, carry: r.get(3)? }))
        .optional()
        .ok()?
}

fn mark(db: &Connection, path: &str, (size, mtime): (i64, i64), pos: i64, carry: &str) -> rusqlite::Result<()> {
    db.execute("insert or replace into files values(?1, ?2, ?3, ?4, ?5)", params![path, size, mtime, pos, carry]).map(|_| ())
}

/// Read what a file gained since last time. One that shrank was rewritten and
/// is read from the start.
fn read_lines(db: &Connection, agent: &str, path: &Path, start: Carry, read: LineReader) -> Result<(), String> {
    let Some(now) = stamp(path) else { return Ok(()) };
    let name = path.to_string_lossy().into_owned();
    let before = seen(db, &name);
    if before.as_ref().is_some_and(|b| (b.size, b.mtime) == now) {
        return Ok(());
    }
    let (mut pos, mut carry) = match before {
        Some(b) if b.pos <= now.0 => (b.pos, serde_json::from_str(&b.carry).unwrap_or(start)),
        _ => (0, start),
    };
    let mut f = std::fs::File::open(path).map_err(|e| e.to_string())?;
    f.seek(SeekFrom::Start(pos as u64)).map_err(|e| e.to_string())?;
    let mut r = BufReader::with_capacity(1 << 20, f);
    let mut buf = Vec::new();
    let tx = db.unchecked_transaction().map_err(|e| e.to_string())?;
    loop {
        buf.clear();
        let n = r.read_until(b'\n', &mut buf).map_err(|e| e.to_string())?;
        // A line without its end is still being written: take it next time.
        if n == 0 || buf.last() != Some(&b'\n') {
            break;
        }
        pos += n as i64;
        if let Some(u) = read(&String::from_utf8_lossy(&buf), &mut carry) {
            add(&tx, agent, &u).map_err(|e| e.to_string())?;
        }
    }
    if let Some(l) = carry.limits.take() {
        save_limits(&tx, &l).map_err(|e| e.to_string())?;
    }
    mark(&tx, &name, now, pos, &serde_json::to_string(&carry).unwrap_or_default()).map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())
}

fn ext(p: &Path, want: &str) -> bool {
    p.extension().and_then(|e| e.to_str()) == Some(want)
}

fn read_opencode(db: &Connection, agent: &str, file: &Path) -> Result<(), String> {
    if !file.is_file() {
        return Ok(());
    }
    let e = |e: rusqlite::Error| e.to_string();
    let src = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(e)?;
    let _ = src.busy_timeout(std::time::Duration::from_secs(2));
    let mark_key = format!("{agent}_updated");
    // A little overlap: an answer is updated until it is finished.
    let since = meta(db, &mark_key) - 60_000;
    let mut q = src
        .prepare("select id, data, time_updated from message where time_updated > ?1 and json_extract(data, '$.role') = 'assistant'")
        .map_err(e)?;
    let mut rows = q.query([since]).map_err(e)?;
    let tx = db.unchecked_transaction().map_err(e)?;
    let mut last = since + 60_000;
    while let Some(r) = rows.next().map_err(e)? {
        let (id, data, at): (String, String, i64) = (r.get(0).map_err(e)?, r.get(1).map_err(e)?, r.get(2).map_err(e)?);
        last = last.max(at);
        if let Some(u) = opencode_use(&id, &data) {
            add(&tx, agent, &u).map_err(e)?;
        }
    }
    set_meta(&tx, &mark_key, last).map_err(e)?;
    tx.commit().map_err(e)
}

/// Copilot counts in credits, not dollars, so it has tokens and no cost.
fn read_copilot(db: &Connection, file: &Path) -> Result<(), String> {
    if !file.is_file() {
        return Ok(());
    }
    let e = |e: rusqlite::Error| e.to_string();
    let src = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX).map_err(e)?;
    let _ = src.busy_timeout(std::time::Duration::from_secs(2));
    let mut q = src
        .prepare(
            "select u.id, u.session_id, u.model, coalesce(u.input_tokens,0), coalesce(u.output_tokens,0), coalesce(u.cache_read_tokens,0),
                    coalesce(u.cache_write_tokens,0), cast(strftime('%s', u.created_at) as integer) * 1000, coalesce(s.cwd,'')
             from assistant_usage_events u left join sessions s on s.id = u.session_id where u.id > ?1",
        )
        .map_err(e)?;
    let mut rows = q.query([meta(db, "copilot_id")]).map_err(e)?;
    let tx = db.unchecked_transaction().map_err(e)?;
    let mut last = meta(db, "copilot_id");
    while let Some(r) = rows.next().map_err(e)? {
        let id: i64 = r.get(0).map_err(e)?;
        let n = |i: usize| r.get::<_, i64>(i).map(|v| v.max(0) as u64);
        let (input, read, write) = (n(3).map_err(e)?, n(5).map_err(e)?, n(6).map_err(e)?);
        let u = Use {
            key: format!("{}:{id}", r.get::<_, String>(1).map_err(e)?),
            ts: r.get::<_, Option<i64>>(7).map_err(e)?.unwrap_or(0),
            folder: r.get(8).map_err(e)?,
            // Named apart from the list: a Copilot seat is not billed by token.
            model: r.get(2).map_err(e)?,
            input: input.saturating_sub(read + write),
            output: n(4).map_err(e)?,
            cache_read: read,
            cache_write: write,
            ..Use::default()
        };
        add(&tx, "copilot", &u).map_err(e)?;
        last = last.max(id);
    }
    set_meta(&tx, "copilot_id", last).map_err(e)?;
    tx.commit().map_err(e)
}

/// Read everything that is new. One agent that cannot be read never stops the
/// others; its reason is returned.
fn scan(db: &Connection, home: &Path) -> BTreeMap<String, String> {
    let mut errors = BTreeMap::new();
    let mut note = |agent: &str, r: Result<(), String>| {
        if let Err(e) = r {
            errors.insert(agent.to_string(), e);
        }
    };
    let dir = |var: &str, default: PathBuf| std::env::var_os(var).filter(|v| !v.is_empty() && !cfg!(test)).map(PathBuf::from).unwrap_or(default);
    let share = dir("XDG_DATA_HOME", home.join(".local").join("share"));

    for f in files_under(&home.join(".claude").join("projects"), &|p| ext(p, "jsonl")) {
        note("claude", read_lines(db, "claude", &f, Carry::default(), claude_line));
    }
    // Oldest first, so a forked chat is read after the one it came from.
    for part in ["archived_sessions", "sessions"] {
        for f in files_under(&home.join(".codex").join(part), &|p| ext(p, "jsonl")) {
            note("codex", read_lines(db, "codex", &f, Carry::default(), codex_line));
        }
    }
    note("opencode", read_opencode(db, "opencode", &share.join("opencode").join("opencode.db")));
    note("kilo", read_opencode(db, "kilo", &share.join("kilo").join("kilo.db")));
    note("copilot", read_copilot(db, &dir("COPILOT_HOME", home.join(".copilot")).join("session-store.db")));

    let grok = dir("GROK_HOME", home.join(".grok")).join("sessions");
    for f in files_under(&grok, &|p| p.file_name().is_some_and(|n| n == "usage.json")) {
        note("grok", read_grok(db, &f));
    }

    let gemini = home.join(".gemini");
    for project in std::fs::read_dir(gemini.join("tmp")).into_iter().flatten().flatten().map(|e| e.path()) {
        let folder = std::fs::read_to_string(project.join(".project_root")).unwrap_or_default().trim().to_string();
        for f in files_under(&project.join("chats"), &|p| ext(p, "jsonl")) {
            note("gemini", read_lines(db, "gemini", &f, Carry { folder: folder.clone(), ..Carry::default() }, gemini_line));
        }
    }
    for chat in std::fs::read_dir(gemini.join("antigravity-cli").join("brain")).into_iter().flatten().flatten().map(|e| e.path()) {
        let session = chat.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let f = chat.join(".system_generated").join("logs").join("transcript.jsonl");
        note("antigravity", read_lines(db, "antigravity", &f, Carry { session, ..Carry::default() }, antigravity_line));
    }
    for f in files_under(&dir("QWEN_HOME", home.join(".qwen")).join("usage"), &|p| ext(p, "jsonl")) {
        note("qwen", read_lines(db, "qwen", &f, Carry::default(), qwen_line));
    }
    let _ = set_meta(db, "scanned", now_ms());
    errors
}

fn read_grok(db: &Connection, path: &Path) -> Result<(), String> {
    let Some(now) = stamp(path) else { return Ok(()) };
    let name = path.to_string_lossy().into_owned();
    if seen(db, &name).is_some_and(|b| (b.size, b.mtime) == now) {
        return Ok(());
    }
    let json = |p: &Path| -> Option<Value> { serde_json::from_str(&std::fs::read_to_string(p).ok()?).ok() };
    let v = json(path).ok_or("usage.json could not be read")?;
    let folder = json(&path.with_file_name("summary.json"))
        .and_then(|s| s.pointer("/info/cwd").and_then(|c| c.as_str()).map(String::from))
        .unwrap_or_default();
    let tx = db.unchecked_transaction().map_err(|e| e.to_string())?;
    for u in grok_uses(&v, &folder) {
        add(&tx, "grok", &u).map_err(|e| e.to_string())?;
    }
    mark(&tx, &name, now, now.0, "").map_err(|e| e.to_string())?;
    tx.commit().map_err(|e| e.to_string())
}

// ---------- what the screen shows ----------

/// One day of one model of one agent in one folder.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Row {
    pub day: String,
    pub agent: String,
    pub folder: String,
    pub model: String,
    pub requests: i64,
    pub input: i64,
    pub output: i64,
    pub cache_read: i64,
    pub cache_write: i64,
    /// Dollars the agent reported, and dollars Even estimated.
    pub reported: f64,
    pub estimated: f64,
    /// Tokens of answers that have neither.
    pub unpriced: i64,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Usage {
    pub rows: Vec<Row>,
    pub limits: Vec<Limits>,
    /// Agents whose files could not be read this time, and why.
    pub errors: BTreeMap<String, String>,
    /// When the files were last read; 0 for never.
    pub scanned_at: i64,
    /// The first day there is a record of.
    pub since: String,
}

/// Days are this computer's days. `days` = 0 is everything.
fn rows(db: &Connection, days: u32) -> rusqlite::Result<Vec<Row>> {
    let mut q = db.prepare(
        "select date(ts/1000, 'unixepoch', 'localtime') d, agent, folder, model, count(*),
                sum(input), sum(output), sum(cache_read), sum(cache_write),
                coalesce(sum(case when reported then cost end), 0.0), coalesce(sum(case when not reported then cost end), 0.0),
                sum(case when cost is null then input + output + cache_read + cache_write else 0 end)
         from uses where ?1 = 0 or ts >= cast(strftime('%s', 'now', 'localtime', 'start of day', '-' || (?1 - 1) || ' days', 'utc') as integer) * 1000
         group by 1, 2, 3, 4 order by 1, 2",
    )?;
    let it = q.query_map([days], |r| {
        Ok(Row {
            day: r.get(0)?,
            agent: r.get(1)?,
            folder: r.get(2)?,
            model: r.get(3)?,
            requests: r.get(4)?,
            input: r.get(5)?,
            output: r.get(6)?,
            cache_read: r.get(7)?,
            cache_write: r.get(8)?,
            reported: r.get(9)?,
            estimated: r.get(10)?,
            unpriced: r.get(11)?,
        })
    })?;
    it.collect()
}

fn usage(db: &Connection, days: u32, errors: BTreeMap<String, String>) -> Result<Usage, String> {
    Ok(Usage {
        rows: rows(db, days).map_err(|e| e.to_string())?,
        limits: load_limits(db),
        errors,
        scanned_at: meta(db, "scanned"),
        since: db
            .query_row("select coalesce(date(min(ts)/1000, 'unixepoch', 'localtime'), '') from uses", [], |r| r.get(0))
            .unwrap_or_default(),
    })
}

static SCANNING: Mutex<()> = Mutex::new(());

fn read_now() -> Result<BTreeMap<String, String>, String> {
    let _one = SCANNING.lock().unwrap_or_else(|e| e.into_inner());
    Ok(scan(&open()?, &home().ok_or("no home folder")?))
}

/// The counts of the last `days` days. `refresh` reads the agents' files first
/// (the first time that can take a while; after that only what is new).
pub fn agent_usage_blocking(days: u32, refresh: bool) -> Result<Usage, String> {
    let errors = if refresh { read_now()? } else { BTreeMap::new() };
    usage(&open()?, days, errors)
}

#[tauri::command]
pub async fn agent_usage(days: u32, refresh: bool) -> Result<Usage, String> {
    tauri::async_runtime::spawn_blocking(move || agent_usage_blocking(days, refresh)).await.map_err(|e| e.to_string())?
}

// ---------- before a limit is reached ----------

const WARN_AT: [f64; 2] = [95.0, 80.0];

/// The mark a window has passed, when it is still running.
fn passed(w: &Window, now_s: i64) -> Option<i64> {
    (w.resets_at > now_s).then(|| WARN_AT.iter().find(|m| w.used_pct >= **m).map(|m| *m as i64)).flatten()
}

/// What to say: once per mark and window, worst window first.
fn warnings(db: &Connection, limits: &[Limits], now_s: i64) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for l in limits {
        for w in &l.windows {
            let Some(mark) = passed(w, now_s) else { continue };
            // The end of a window moves by seconds between two reports.
            let key = format!("warned:{}:{}:{}", l.agent, w.id, w.resets_at / 600);
            if meta(db, &key) >= mark {
                continue;
            }
            let _ = set_meta(db, &key, mark);
            let label = crate::agents::agent_label(&l.agent);
            let name = match w.id.as_str() {
                "five_hour" => "5-hour",
                "seven_day" => "weekly",
                _ => "plan",
            };
            out.push((
                format!("{label}: {}% of the {name} limit used", w.used_pct.floor() as i64),
                format!("It resets {}.", in_words(w.resets_at - now_s)),
            ));
        }
    }
    out
}

fn in_words(secs: i64) -> String {
    let unit = |n: i64, one: &str| format!("in {n} {one}{}", if n == 1 { "" } else { "s" });
    match secs {
        s if s >= 2 * 86_400 => unit(s / 86_400, "day"),
        s if s >= 3_600 => unit(s / 3_600, "hour"),
        s => unit((s / 60).max(1), "minute"),
    }
}

/// Keep the counts current while Even is open: an agent deletes old chats after
/// a while, and a limit should be known before it stops the work.
pub fn start(app: tauri::AppHandle) {
    let _ = std::thread::Builder::new().name("agent-usage".into()).spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(180));
        let mut turn = 0u32;
        loop {
            if turn % 6 == 0 {
                let _ = read_now();
            }
            if let Ok(db) = open() {
                for (title, text) in warnings(&db, &load_limits(&db), now_ms() / 1000) {
                    crate::ea::notify(&app, &title, &text, "normal");
                }
            }
            turn = turn.wrapping_add(1);
            std::thread::sleep(std::time::Duration::from_secs(300));
        }
    });
}

// ---------- tests ----------

#[cfg(test)]
mod tests {
    use super::*;

    fn db() -> Connection {
        open_at(Path::new(":memory:")).unwrap()
    }
    fn all(db: &Connection) -> Vec<Row> {
        rows(db, 0).unwrap()
    }
    fn write(p: &Path, s: &str) {
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, s).unwrap();
    }

    /// A folder that goes away with the test.
    struct Tmp(PathBuf);
    impl Tmp {
        fn new() -> Tmp {
            static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("even-agent-usage-{}-{n}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            Tmp(dir)
        }
    }
    impl Drop for Tmp {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    const CLAUDE: &str = r#"{"type":"assistant","timestamp":"2026-12-11T14:23:20.318Z","cwd":"/p/a","requestId":"r1","message":{"id":"m1","model":"claude-opus-5-5","usage":{"input_tokens":1000000,"cache_creation_input_tokens":1000000,"cache_read_input_tokens":1000000,"output_tokens":1000000,"cache_creation":{"ephemeral_1h_input_tokens":1000000,"ephemeral_5m_input_tokens":0},"speed":"standard","inference_geo":"global"}}}"#;

    #[test]
    fn claude_cost_follows_the_price_list() {
        let u = claude_line(CLAUDE, &mut Carry::default()).unwrap();
        // 4 in + 20 out + 0.20 read + 8 for the one-hour write.
        assert!((estimate(&u).unwrap() - 32.2).abs() < 1e-9);
        let fast = claude_line(&CLAUDE.replace(r#""standard""#, r#""fast""#), &mut Carry::default()).unwrap();
        assert!((estimate(&fast).unwrap() - 64.4).abs() < 1e-9);
    }

    #[test]
    fn a_claude_answer_in_many_lines_and_two_files_counts_once() {
        let tmp = Tmp::new();
        let root = tmp.0.join(".claude/projects");
        let early = CLAUDE.replace(r#""output_tokens":1000000"#, r#""output_tokens":3"#);
        write(&root.join("a/1.jsonl"), &format!("{early}\n{CLAUDE}\n{CLAUDE}\n"));
        write(&root.join("a/1/subagents/2.jsonl"), &format!("{early}\n"));
        let db = db();
        assert!(scan(&db, &tmp.0).is_empty());
        let r = all(&db);
        assert_eq!((r.len(), r[0].requests, r[0].output), (1, 1, 1_000_000));
    }

    #[test]
    fn only_new_whole_lines_are_read() {
        let tmp = Tmp::new();
        let f = tmp.0.join(".claude/projects/a/1.jsonl");
        // It went into a subfolder: still the same project.
        let two = CLAUDE.replace("\"m1\"", "\"m2\"").replace("/p/a", "/p/a/src");
        write(&f, &format!("{CLAUDE}\n{}", &two[..40]));
        let db = db();
        scan(&db, &tmp.0);
        assert_eq!(all(&db)[0].requests, 1);
        write(&f, &format!("{CLAUDE}\n{two}\n"));
        scan(&db, &tmp.0);
        assert_eq!((all(&db)[0].requests, all(&db)[0].folder.as_str()), (2, "/p/a"));
        // A chat that began at the root counts where it worked.
        let root = CLAUDE.replace("\"m1\"", "\"m3\"").replace("/p/a", "/");
        write(&f.with_file_name("2.jsonl"), &format!("{root}\n{}\n", CLAUDE.replace("\"m1\"", "\"m4\"").replace("/p/a", "/p/b")));
        scan(&db, &tmp.0);
        assert_eq!(all(&db).iter().map(|r| r.folder.as_str()).collect::<Vec<_>>(), ["/", "/p/a", "/p/b"]);
        std::fs::remove_file(f.with_file_name("2.jsonl")).unwrap();
        db.execute("delete from uses where key like 'm3%' or key like 'm4%'", []).unwrap();
        // The agent's own clean-up does not take the history with it.
        std::fs::remove_file(&f).unwrap();
        scan(&db, &tmp.0);
        assert_eq!(all(&db)[0].requests, 2);
    }

    fn codex(total: u64, input: u64, cached: u64, out: u64) -> String {
        format!(
            r#"{{"timestamp":"2026-12-01T10:37:48.660Z","type":"event_msg","payload":{{"type":"token_count","info":{{"total_token_usage":{{"total_tokens":{total}}},"last_token_usage":{{"input_tokens":{input},"cached_input_tokens":{cached},"cache_write_input_tokens":0,"output_tokens":{out}}}}},"rate_limits":{{"limit_id":"codex","primary":{{"used_percent":6.0,"window_minutes":300,"resets_at":1781542721}},"secondary":{{"used_percent":1.0,"window_minutes":10080,"resets_at":1782129521}},"plan_type":"team"}}}}}}"#
        )
    }
    fn codex_head(id: &str, fork: &str) -> String {
        format!(
            "{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{id}\",\"cwd\":\"/p\",\"forked_from_id\":\"{fork}\"}}}}\n{{\"type\":\"turn_context\",\"payload\":{{\"model\":\"gpt-6-sol\",\"cwd\":\"/p\"}}}}\n"
        )
    }

    #[test]
    fn codex_repeats_and_forks_count_once() {
        let tmp = Tmp::new();
        let d = tmp.0.join(".codex/sessions/2026/12/01");
        let (a, b) = (codex(110, 100, 60, 10), codex(230, 110, 100, 10));
        write(&d.join("rollout-1.jsonl"), &format!("{}{a}\n{a}\n{b}\n", codex_head("s1", "")));
        write(&d.join("rollout-2.jsonl"), &format!("{}{a}\n{b}\n{}\n", codex_head("s2", "s1"), codex(300, 60, 50, 10)));
        let db = db();
        assert!(scan(&db, &tmp.0).is_empty());
        let r = &all(&db)[0];
        assert_eq!((r.requests, r.input, r.cache_read, r.output), (3, 60, 210, 30));
        assert_eq!((r.folder.as_str(), r.model.as_str()), ("/p", "gpt-6-sol"));
        let l = &load_limits(&db)[0];
        assert_eq!((l.plan.as_str(), l.windows[0].id.as_str(), l.windows[1].id.as_str()), ("team", "five_hour", "seven_day"));
        assert_eq!(l.windows[0].used_pct, 6.0);
    }

    #[test]
    fn claude_limits_are_percentages() {
        let v: Value = serde_json::from_str(r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed","unifiedWindows":{"five_hour":{"utilization":0.05,"resetsAt":1797303600},"seven_day":{"utilization":0.52,"resetsAt":1797580800}}}}"#).unwrap();
        let l = claude_limits(&v, 1).unwrap();
        assert_eq!(l.windows.iter().map(|w| (w.id.as_str(), w.used_pct.round() as i64)).collect::<Vec<_>>(), [("five_hour", 5), ("seven_day", 52)]);
        assert!(claude_limits(&serde_json::json!({"rate_limit_info": {"status": "allowed"}}), 1).is_none());
    }

    #[test]
    fn grok_gives_its_own_cost() {
        let v: Value = serde_json::from_str(r#"{"sessionId":"s","turns":[{"turnNumber":1,"endedAt":"2026-12-09T17:18:26Z","modelUsage":{"grok-4.7-build":{"inputTokens":455992,"outputTokens":7170,"cachedReadTokens":390656,"cacheCreationTokens":0,"costUsdTicks":1254668000}}}]}"#).unwrap();
        let u = &grok_uses(&v, "/p")[0];
        assert_eq!((u.input, u.cache_read, u.output), (65336, 390656, 7170));
        assert!((u.cost.unwrap() - 0.1254668).abs() < 1e-9);
    }

    #[test]
    fn opencode_keeps_its_cost_and_estimates_a_subscription() {
        let d = |model: &str, cost: f64| format!(r#"{{"role":"assistant","path":{{"cwd":"/p"}},"cost":{cost},"tokens":{{"input":1000000,"output":0,"reasoning":0,"cache":{{"read":0,"write":0}}}},"modelID":"{model}","time":{{"created":1797265519129}}}}"#);
        assert_eq!(opencode_use("a", &d("deepseek-v4.1-flash", 0.5)).unwrap().cost, Some(0.5));
        assert_eq!(opencode_use("a", &d("big-pickle", 0.0)).unwrap().cost, Some(0.0));
        assert_eq!(opencode_use("a", &d("gpt-6-sol", 0.0)).unwrap().cost, None);
    }

    #[test]
    fn other_agents() {
        let g = gemini_line(r#"{"id":"x","timestamp":"2026-12-11T14:34:34.920Z","type":"gemini","tokens":{"input":11142,"output":1,"cached":8142,"thoughts":227,"tool":0,"total":11370},"model":"gemini-3.5-flash-lite"}"#, &mut Carry::default()).unwrap();
        assert_eq!((g.input, g.cache_read, g.output), (3000, 8142, 228));
        let q = qwen_line(r#"{"id":"x","timestamp":"2026-12-14T16:42:40.534Z","model":"m","inputTokens":10,"outputTokens":4,"cachedTokens":3,"thoughtsTokens":0,"totalTokens":14}"#, &mut Carry::default()).unwrap();
        assert_eq!((q.input, q.cache_read, q.output), (7, 3, 4));
        let a = antigravity_line(r#"{"step_index":2,"created_at":"2026-12-14T16:34:00Z","model":"gemini-4-hydrogen-high","input_tokens":2166,"cache_read_tokens":24711,"output_tokens":154}"#, &mut Carry::default()).unwrap();
        assert!(estimate(&a).is_some());
    }

    #[test]
    fn a_price_is_never_guessed() {
        for known in ["claude-opus-4-5-20251101", "anthropic/claude-opus-5-5", "claude-opus-5-5[1m]", "gpt-6-sol"] {
            assert!(price_of(known).is_some(), "{known}");
        }
        for unknown in ["claude-opus-6", "gpt-6-sol-ultra", "gpt-5.5-pro", "", "fake"] {
            assert!(price_of(unknown).is_none(), "{unknown}");
        }
        let haiku = |input| estimate(&Use { model: "claude-haiku-5-5".into(), input, ..Use::default() }).unwrap();
        assert!((haiku(100_000) - 0.01).abs() < 1e-9 && (haiku(200_000) - 0.1).abs() < 1e-9);
    }

    #[test]
    fn a_limit_is_warned_about_once_per_mark() {
        let db = db();
        let at = |used_pct: f64, resets_at: i64| vec![Limits { agent: "claude".into(), plan: String::new(), at: 1, windows: vec![Window { id: "five_hour".into(), minutes: 300, used_pct, resets_at }] }];
        assert!(warnings(&db, &at(79.0, 9000), 0).is_empty());
        let w = warnings(&db, &at(82.0, 9000), 0);
        assert_eq!(w[0].0, "Claude Code: 82% of the 5-hour limit used");
        assert_eq!(w[0].1, "It resets in 2 hours.");
        assert!(warnings(&db, &at(85.0, 9001), 0).is_empty());
        assert_eq!(warnings(&db, &at(96.0, 9000), 0).len(), 1);
        assert!(warnings(&db, &at(99.0, 9000), 9001).is_empty(), "already reset");
    }

    #[test]
    fn a_new_price_list_changes_estimates_only() {
        let db = db();
        let base = Use { ts: 1, model: "gpt-6-sol".into(), input: 1_000_000, ..Use::default() };
        add(&db, "codex", &Use { key: "a".into(), ..base.clone() }).unwrap();
        add(&db, "opencode", &Use { key: "b".into(), cost: Some(9.0), ..base }).unwrap();
        db.execute("update uses set cost = 1 where key = 'a'", []).unwrap();
        set_meta(&db, "prices", 0).unwrap();
        reprice(&db).unwrap();
        let r = all(&db);
        assert_eq!((r[0].estimated, r[1].reported), (4.0, 9.0));
    }

    /// `cargo test real_usage -- --ignored --nocapture`: this computer's files,
    /// counted into a throwaway store.
    #[test]
    #[ignore]
    fn real_usage() {
        let tmp = Tmp::new();
        let db = open_at(&tmp.0.join("u.db")).unwrap();
        let home = PathBuf::from(std::env::var("REAL_HOME").unwrap());
        for pass in ["first", "second"] {
            let t = std::time::Instant::now();
            let errors = scan(&db, &home);
            println!("{pass}: {:?} errors {errors:?}", t.elapsed());
        }
        let mut by: BTreeMap<String, Row> = BTreeMap::new();
        let t = std::time::Instant::now();
        let rs = all(&db);
        println!("{} rows in {:?}", rs.len(), t.elapsed());
        for r in rs {
            let b = by.entry(r.agent.clone()).or_default();
            b.requests += r.requests;
            b.input += r.input;
            b.output += r.output;
            b.cache_read += r.cache_read;
            b.cache_write += r.cache_write;
            b.reported += r.reported;
            b.estimated += r.estimated;
            b.unpriced += r.unpriced;
        }
        for (a, b) in by {
            println!("{a}: {} requests, in {} out {} read {} write {}, reported ${:.2} estimated ${:.2} unpriced {}", b.requests, b.input, b.output, b.cache_read, b.cache_write, b.reported, b.estimated, b.unpriced);
        }
        println!("{:?}", load_limits(&db));
        // What the screen gets, to look at it with real numbers.
        if let Ok(out) = std::env::var("USAGE_JSON") {
            let all = usage(&db, 30, BTreeMap::new()).unwrap();
            std::fs::write(out, serde_json::to_string(&all).unwrap()).unwrap();
        }
    }
}
