//! WP13a: session-file importer — index OTHER coding agents' transcripts into
//! Even Memory's C1 spool.
//!
//! Claude Code, Codex and opencode all leave their session transcripts on disk.
//! This module discovers those files, reads only the bytes that are new since
//! the last pass, pulls the human-readable turns out of them, and hands each
//! turn to `memory_capture::spool_append`. Reusing the capture path means
//! redaction, the 128KB cap, hashing, dedupe and the consent gate all apply for
//! free; this module never writes to the spool itself.
//!
//! On-disk layouts (verified on macOS, 2026-08-03):
//!
//! * Claude Code — `~/.claude/projects/<slugified-cwd>/<session-uuid>.jsonl`.
//!   One JSON object per line; turn lines are `{"type":"user"|"assistant",
//!   "message":{"role":..,"content": string | [block,..]},"timestamp":..}`.
//!   Blocks carry `{"type":"text","text":..}` alongside `thinking`, `tool_use`
//!   and `tool_result` blocks (only `text` is a human-readable turn).
//! * Codex — `~/.codex/sessions/<YYYY>/<MM>/<DD>/rollout-<ts>-<uuid>.jsonl`.
//!   Lines are `{"timestamp":..,"type":..,"payload":{..}}`. The readable turns
//!   are `type:"event_msg"` with `payload.type` of `user_message` /
//!   `agent_message` (both carry a plain `message` string). The parallel
//!   `response_item` lines hold the raw model transcript — same turns, but
//!   wrapped in `<environment_context>` and system preamble — so they are
//!   deliberately skipped.
//! * opencode — NOT verifiable on this machine: the current build stores
//!   messages in SQLite (`~/.local/share/opencode/opencode.db`, tables
//!   `message`/`part`), and only `storage/session_diff` + `storage/migration`
//!   survive on disk. The reader below targets the legacy JSON-file layout
//!   (`<storage>/session/message/<sessionID>/<messageID>.json`, one message per
//!   file, text in `parts[]` or a flat `text`/`content` string) and is written
//!   tolerantly. A SQLite reader is out of scope for a session-FILE importer.
//!
//! Cursors live in `~/.even/memory/session_cursors.json` (byte offset + mtime
//! per file, written 0600 via temp-file + rename).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::memory_capture;

/// The new capture source toggle this importer is gated on. Same mechanism as
/// the existing sources (`~/.even/memory/settings.json` `{"sources":{..}}`),
/// same fail-closed default: absent key means OFF.
const SOURCE_TOGGLE: &str = "sessions";

/// C1 `source` the imported turns are spooled under. The C1 vocabulary is
/// fixed, and another agent's chat turn IS an agent event.
const SPOOL_SOURCE: &str = "agent";

/// Files whose new bytes exceed this are read in full anyway (the cap that
/// matters is the per-event 128KB in `spool_append`); this only bounds how much
/// a single truncation-reset re-read can pull into memory at once.
const MAX_CHUNK_BYTES: u64 = 8 * 1024 * 1024;

const TOOL_CLAUDE: &str = "claude";
const TOOL_CODEX: &str = "codex";
const TOOL_OPENCODE: &str = "opencode";

// ---------------------------------------------------------------------------
// Public shapes
// ---------------------------------------------------------------------------

/// One discovered transcript file.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionFile {
    /// `claude` | `codex` | `opencode`.
    pub tool: String,
    pub path: PathBuf,
    /// Project the session belongs to, when the layout encodes it (Claude Code
    /// puts the slugified cwd in the directory name). `None` when it does not.
    pub project: Option<String>,
    /// Last-modified time in epoch milliseconds; 0 when unreadable.
    pub mtime: i64,
}

/// What one `import_new` pass did.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ImportReport {
    /// Transcript files discovered and stat'ed this pass.
    pub files_scanned: usize,
    /// Files that yielded at least one spooled turn.
    pub files_imported: usize,
    /// Turns actually written to the spool.
    pub turns_imported: usize,
    /// Lines (or whole documents, for opencode) that produced no turn: bad
    /// JSON, and structurally fine lines that carry no human-readable text.
    pub lines_skipped: usize,
}

// ---------------------------------------------------------------------------
// Paths
// ---------------------------------------------------------------------------

fn home() -> Option<PathBuf> {
    Some(PathBuf::from(crate::home_os()?))
}

/// `~/.even/memory` — resolved locally rather than reaching into
/// `memory_capture`'s private helper, so this module owns its own paths.
fn memory_dir() -> Option<PathBuf> {
    Some(home()?.join(".even").join("memory"))
}

fn cursors_path() -> Option<PathBuf> {
    Some(memory_dir()?.join("session_cursors.json"))
}

/// opencode's data root: `$XDG_DATA_HOME/opencode` when set, else
/// `~/.local/share/opencode`.
fn opencode_root() -> Option<PathBuf> {
    match std::env::var_os("XDG_DATA_HOME").filter(|v| !v.is_empty()) {
        Some(x) => Some(PathBuf::from(x).join("opencode")),
        None => Some(home()?.join(".local").join("share").join("opencode")),
    }
}

// ---------------------------------------------------------------------------
// Discovery
// ---------------------------------------------------------------------------

/// Every transcript file the three tools have left on this machine, sorted by
/// (tool, path) for a stable order. A missing tool directory contributes
/// nothing: discovery never fails, it just finds less.
pub fn discover_sessions() -> Vec<SessionFile> {
    let mut out: Vec<SessionFile> = Vec::new();
    discover_claude(&mut out);
    discover_codex(&mut out);
    discover_opencode(&mut out);
    out.sort_by(|a, b| a.tool.cmp(&b.tool).then_with(|| a.path.cmp(&b.path)));
    out
}

/// `~/.claude/projects/<slugified-cwd>/<session-uuid>.jsonl`. The directory
/// name IS the project key (a slugified absolute cwd), kept verbatim: the
/// slug is lossy (path separators and literal dashes both become `-`), so
/// reversing it would invent paths that do not exist.
fn discover_claude(out: &mut Vec<SessionFile>) {
    let Some(root) = home().map(|h| h.join(".claude").join("projects")) else { return };
    let Ok(dirs) = std::fs::read_dir(&root) else { return };
    for dir in dirs.flatten() {
        let dir_path = dir.path();
        if !dir_path.is_dir() {
            continue;
        }
        let project = dir_path.file_name().map(|n| n.to_string_lossy().to_string());
        let Ok(files) = std::fs::read_dir(&dir_path) else { continue };
        for file in files.flatten() {
            let path = file.path();
            if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                continue;
            }
            out.push(SessionFile {
                tool: TOOL_CLAUDE.to_string(),
                mtime: mtime_ms(&path),
                path,
                project: project.clone(),
            });
        }
    }
}

/// `~/.codex/sessions/<YYYY>/<MM>/<DD>/rollout-*.jsonl`. The date directories
/// carry no project, and the session's cwd lives inside the file's first line
/// (`session_meta`), so `project` is resolved lazily at import time.
fn discover_codex(out: &mut Vec<SessionFile>) {
    let Some(root) = home().map(|h| h.join(".codex").join("sessions")) else { return };
    walk(&root, 4, "jsonl", &mut |path| {
        out.push(SessionFile {
            tool: TOOL_CODEX.to_string(),
            mtime: mtime_ms(&path),
            path,
            project: None,
        });
    });
}

/// Legacy opencode message files. Both roots seen in the wild are probed:
/// `<data>/storage/session/message/<sessionID>/<messageID>.json` and the
/// flatter `<data>/storage/message/<sessionID>/<messageID>.json`. Current
/// opencode builds keep messages in SQLite instead, so on such a machine this
/// simply finds nothing.
fn discover_opencode(out: &mut Vec<SessionFile>) {
    let Some(root) = opencode_root() else { return };
    let storage = root.join("storage");
    for base in [storage.join("session").join("message"), storage.join("message")] {
        walk(&base, 3, "json", &mut |path| {
            out.push(SessionFile {
                tool: TOOL_OPENCODE.to_string(),
                mtime: mtime_ms(&path),
                path,
                project: None,
            });
        });
    }
}

/// Depth-bounded directory walk collecting files with `ext`. Unreadable
/// directories are skipped, never fatal.
fn walk(dir: &Path, depth: usize, ext: &str, sink: &mut impl FnMut(PathBuf)) {
    if depth == 0 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        let path = entry.path();
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false);
        if is_dir {
            walk(&path, depth - 1, ext, sink);
        } else if path.extension().and_then(|e| e.to_str()) == Some(ext) {
            sink(path);
        }
    }
}

fn mtime_ms(path: &Path) -> i64 {
    std::fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// Cursors
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Cursor {
    /// Bytes of the file already imported.
    #[serde(default)]
    offset: u64,
    /// mtime (epoch ms) the offset was taken at.
    #[serde(default)]
    mtime: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct CursorStore {
    #[serde(default)]
    files: BTreeMap<String, Cursor>,
}

/// Load the cursor file. Absent or malformed both mean "no cursors": the next
/// pass then re-reads from byte 0, which over-imports but never loses turns.
fn load_cursors() -> CursorStore {
    let Some(path) = cursors_path() else { return CursorStore::default() };
    std::fs::read_to_string(&path)
        .ok()
        .and_then(|raw| serde_json::from_str(&raw).ok())
        .unwrap_or_default()
}

/// Persist cursors atomically at 0600: write a sibling temp file, chmod it,
/// then rename over the real path so a crash mid-write cannot leave a
/// half-written cursor file behind.
fn save_cursors(store: &CursorStore) -> Result<(), String> {
    let path = cursors_path().ok_or_else(|| "no home directory".to_string())?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let body = serde_json::to_string(store).map_err(|e| e.to_string())?;
    let tmp = path.with_extension(format!("json.tmp-{}", std::process::id()));
    std::fs::write(&tmp, body).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    if let Err(e) = std::fs::rename(&tmp, &path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e.to_string());
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Turn extraction
// ---------------------------------------------------------------------------

/// How a tool's file is chunked: newline-delimited JSON, or one JSON document
/// per file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Format {
    Jsonl,
    JsonDoc,
}

fn format_of(tool: &str) -> Format {
    match tool {
        TOOL_OPENCODE => Format::JsonDoc,
        _ => Format::Jsonl,
    }
}

/// One human-readable turn lifted out of a transcript.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Turn {
    role: String,
    text: String,
    /// The transcript's own timestamp, kept in meta. The C1 `ts` stays the
    /// capture time (that is what retention prunes on), so an old backfill is
    /// not deleted the moment it lands.
    ts_src: Option<String>,
}

/// Parse one transcript record. `None` means "no turn here" — a mode/system
/// line, a tool-only turn, or malformed JSON — and the caller counts it as
/// skipped.
fn parse_record(tool: &str, raw: &str) -> Option<Turn> {
    let value: Value = serde_json::from_str(raw.trim()).ok()?;
    match tool {
        TOOL_CLAUDE => claude_turn(&value),
        TOOL_CODEX => codex_turn(&value),
        TOOL_OPENCODE => opencode_turn(&value),
        _ => None,
    }
}

fn claude_turn(v: &Value) -> Option<Turn> {
    let kind = v.get("type")?.as_str()?;
    if kind != "user" && kind != "assistant" {
        return None;
    }
    let message = v.get("message")?;
    let role = message.get("role").and_then(Value::as_str).unwrap_or(kind).to_string();
    let text = match message.get("content")? {
        Value::String(s) => s.clone(),
        Value::Array(blocks) => blocks
            .iter()
            .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
            .filter_map(|b| b.get("text").and_then(Value::as_str))
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    };
    non_empty_turn(role, text, v.get("timestamp"))
}

fn codex_turn(v: &Value) -> Option<Turn> {
    if v.get("type")?.as_str()? != "event_msg" {
        return None;
    }
    let payload = v.get("payload")?;
    let role = match payload.get("type")?.as_str()? {
        "user_message" => "user",
        "agent_message" => "assistant",
        _ => return None,
    };
    let text = payload.get("message")?.as_str()?.to_string();
    non_empty_turn(role.to_string(), text, v.get("timestamp"))
}

fn opencode_turn(v: &Value) -> Option<Turn> {
    let role = v
        .get("role")
        .and_then(Value::as_str)
        .or_else(|| v.get("metadata").and_then(|m| m.get("role")).and_then(Value::as_str))
        .unwrap_or("unknown")
        .to_string();
    let mut texts: Vec<String> = Vec::new();
    if let Some(parts) = v.get("parts").and_then(Value::as_array) {
        for part in parts {
            if part.get("type").and_then(Value::as_str) == Some("text") {
                if let Some(t) = part.get("text").and_then(Value::as_str) {
                    texts.push(t.to_string());
                }
            }
        }
    }
    if texts.is_empty() {
        if let Some(t) = v.get("text").or_else(|| v.get("content")).and_then(Value::as_str) {
            texts.push(t.to_string());
        }
    }
    let ts = v.get("time").and_then(|t| t.get("created")).or_else(|| v.get("timestamp"));
    non_empty_turn(role, texts.join("\n"), ts)
}

fn non_empty_turn(role: String, text: String, ts: Option<&Value>) -> Option<Turn> {
    let text = text.trim().to_string();
    if text.is_empty() {
        return None;
    }
    let ts_src = ts.map(|t| match t {
        Value::String(s) => s.clone(),
        other => other.to_string(),
    });
    Some(Turn { role, text, ts_src })
}

// ---------------------------------------------------------------------------
// Import
// ---------------------------------------------------------------------------

/// Stable per-session id derived from the path: `<tool>:<16 hex of sha256>`.
/// For opencode the hash is taken over the PARENT directory, which is the
/// opencode session id, so every message file of one session groups together.
fn session_id(tool: &str, path: &Path) -> String {
    let keyed = if tool == TOOL_OPENCODE {
        path.parent().unwrap_or(path)
    } else {
        path
    };
    let digest = sha256_hex(keyed.to_string_lossy().as_bytes());
    format!("{tool}:{}", &digest[..16])
}

fn sha256_hex(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    let mut h = Sha256::new();
    h.update(data);
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// Codex writes the session's cwd into the `session_meta` first line. Read just
/// that line (cheap) for the files actually being imported, so their origin
/// carries a real project instead of "unknown".
fn probe_codex_project(path: &Path) -> Option<String> {
    use std::io::{BufRead, BufReader};
    let file = std::fs::File::open(path).ok()?;
    let mut first = String::new();
    BufReader::new(file).read_line(&mut first).ok()?;
    let v: Value = serde_json::from_str(first.trim()).ok()?;
    if v.get("type")?.as_str()? != "session_meta" {
        return None;
    }
    v.get("payload")?.get("cwd")?.as_str().map(str::to_string)
}

/// Read the bytes of `path` from `start` to EOF.
fn read_from(path: &Path, start: u64) -> std::io::Result<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};
    let mut file = std::fs::File::open(path)?;
    if start > 0 {
        file.seek(SeekFrom::Start(start))?;
    }
    let mut buf = Vec::new();
    file.take(MAX_CHUNK_BYTES).read_to_end(&mut buf)?;
    Ok(buf)
}

/// Import the turns that appeared since the last pass, for at most
/// `limit_files` files.
///
/// Gated on BOTH the new `sessions` toggle and the `agent` source: the turns
/// are spooled as `agent` events, so with `agent` off `spool_append` would drop
/// every line while the cursors advanced past them — permanent loss. Either
/// toggle off is a complete no-op: no reads, no cursor file, a zeroed report.
pub fn import_new(limit_files: usize) -> Result<ImportReport, String> {
    let mut report = ImportReport::default();
    if !memory_capture::source_enabled(SOURCE_TOGGLE) || !memory_capture::source_enabled(SPOOL_SOURCE) {
        return Ok(report);
    }

    let discovered = discover_sessions();
    report.files_scanned = discovered.len();
    if limit_files == 0 || discovered.is_empty() {
        return Ok(report);
    }

    let mut store = load_cursors();

    // Only files with something new are candidates, newest first: a large
    // backlog drains across successive passes instead of the limit pinning us
    // to the same 50 files forever.
    let mut pending: Vec<(SessionFile, u64)> = Vec::new();
    for file in discovered {
        let Ok(meta) = std::fs::metadata(&file.path) else { continue };
        let len = meta.len();
        let cursor = store.files.get(key_of(&file.path));
        let unchanged = cursor.map(|c| c.offset == len && c.mtime == file.mtime).unwrap_or(false);
        if unchanged || (cursor.is_none() && len == 0) {
            continue;
        }
        pending.push((file, len));
    }
    pending.sort_by(|a, b| b.0.mtime.cmp(&a.0.mtime).then_with(|| a.0.path.cmp(&b.0.path)));
    pending.truncate(limit_files);
    if pending.is_empty() {
        return Ok(report);
    }

    for (file, len) in pending {
        let key = key_of(&file.path).to_string();
        let previous = store.files.get(&key).cloned().unwrap_or_default();
        // A file shorter than its stored offset was truncated or rotated:
        // re-read it from the top rather than seeking past the end.
        let start = if len < previous.offset { 0 } else { previous.offset };

        let Ok(bytes) = read_from(&file.path, start) else { continue };
        let (consumed, turns, skipped) = decode(&file, &bytes, start);
        report.lines_skipped += skipped;

        let mut imported = 0usize;
        if !turns.is_empty() {
            let session = session_id(&file.tool, &file.path);
            let project = resolve_project(&file);
            let origin = format!("{}:{}", file.tool, project.as_deref().unwrap_or("unknown"));
            for turn in turns {
                if spool_turn(&file.tool, &session, &origin, project.as_deref(), &turn) {
                    imported += 1;
                }
            }
        }
        report.turns_imported += imported;
        if imported > 0 {
            report.files_imported += 1;
        }

        store.files.insert(key, Cursor { offset: start + consumed, mtime: file.mtime });
    }

    save_cursors(&store)?;
    Ok(report)
}

fn key_of(path: &Path) -> &str {
    path.to_str().unwrap_or_default()
}

/// Split a chunk of new bytes into turns and report how many bytes were
/// actually consumed (so the cursor never lands mid-record).
///
/// For JSONL only whole lines are consumed: a chunk cut mid-append leaves the
/// partial tail for the next pass. For a whole-document file the chunk only
/// makes sense in full, and only from byte 0.
fn decode(file: &SessionFile, bytes: &[u8], start: u64) -> (u64, Vec<Turn>, usize) {
    let mut turns = Vec::new();
    let mut skipped = 0usize;
    match format_of(&file.tool) {
        Format::Jsonl => {
            let end = match bytes.iter().rposition(|b| *b == b'\n') {
                Some(i) => i + 1,
                None => return (0, turns, 0),
            };
            let text = String::from_utf8_lossy(&bytes[..end]);
            for line in text.lines() {
                if line.trim().is_empty() {
                    continue;
                }
                match parse_record(&file.tool, line) {
                    Some(turn) => turns.push(turn),
                    None => skipped += 1,
                }
            }
            (end as u64, turns, skipped)
        }
        Format::JsonDoc => {
            if start > 0 {
                // A rewritten document must be re-read whole; the caller only
                // reaches here with start > 0 when the file grew in place.
                return (0, turns, 0);
            }
            let text = String::from_utf8_lossy(bytes);
            match parse_record(&file.tool, &text) {
                Some(turn) => turns.push(turn),
                None => skipped += 1,
            }
            (bytes.len() as u64, turns, skipped)
        }
    }
}

/// The project for a file's origin: the layout's own value when it has one,
/// else Codex's `session_meta.cwd`.
fn resolve_project(file: &SessionFile) -> Option<String> {
    if file.project.is_some() {
        return file.project.clone();
    }
    if file.tool == TOOL_CODEX {
        return probe_codex_project(&file.path);
    }
    None
}

fn spool_turn(tool: &str, session: &str, origin: &str, project: Option<&str>, turn: &Turn) -> bool {
    let mut event = memory_capture::event(SPOOL_SOURCE, session, origin, "chat_turn", &turn.text);
    event.meta = json!({
        "tool": tool,
        "role": turn.role,
        "project": project,
        "ts_src": turn.ts_src,
    });
    memory_capture::spool_append(event)
}

// ---------------------------------------------------------------------------
// Command + background loop
// ---------------------------------------------------------------------------

/// Import other agents' session transcripts on demand. Defaults to the same
/// 50-file bound the background pass uses.
#[tauri::command]
pub fn memory_import_sessions(limit_files: Option<usize>) -> Result<ImportReport, String> {
    import_new(limit_files.unwrap_or(50))
}

/// Background importer: every 10 minutes, when the `sessions` toggle is on,
/// pull the newest 50 files' worth of new turns. Same shape as
/// `memory_capture::start` — a plain thread that parks on a sleep and re-reads
/// the settings gate each tick, so flipping the toggle takes effect without a
/// restart.
pub fn start(_app: tauri::AppHandle) {
    std::thread::spawn(move || loop {
        if memory_capture::source_enabled(SOURCE_TOGGLE) {
            let _ = import_new(50);
        }
        std::thread::sleep(std::time::Duration::from_secs(600));
    });
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    /// A fresh HOME per test. `XDG_DATA_HOME` is cleared so opencode resolves
    /// under the sandbox (`~/.local/share/opencode`) instead of the real one.
    fn sandbox(name: &str) -> PathBuf {
        let dir = std::env::temp_dir()
            .join(format!("even-memory-sessions-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("HOME", &dir);
        std::env::remove_var("XDG_DATA_HOME");
        dir
    }

    /// Write the capture settings file with exactly `sources` enabled.
    fn enable_sources(sources: &[&str]) {
        let dir = memory_dir().unwrap();
        std::fs::create_dir_all(&dir).unwrap();
        let body: Vec<String> = sources.iter().map(|s| format!("\"{s}\":true")).collect();
        std::fs::write(
            dir.join("settings.json"),
            format!("{{\"sources\":{{{}}}}}", body.join(",")),
        )
        .unwrap();
        crate::memory_capture::reset_settings_cache();
    }

    fn spool_lines() -> Vec<Value> {
        let path = memory_dir().unwrap().join("spool").join(format!("{SPOOL_SOURCE}.jsonl"));
        std::fs::read_to_string(path)
            .map(|raw| raw.lines().filter_map(|l| serde_json::from_str(l).ok()).collect())
            .unwrap_or_default()
    }

    fn write(path: PathBuf, body: &str) -> PathBuf {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, body).unwrap();
        path
    }

    /// A Claude Code transcript: `~/.claude/projects/<project>/<name>.jsonl`.
    fn write_claude(home: &Path, project: &str, name: &str, body: &str) -> PathBuf {
        write(home.join(".claude").join("projects").join(project).join(format!("{name}.jsonl")), body)
    }

    /// A Codex rollout: `~/.codex/sessions/<Y>/<M>/<D>/<name>.jsonl`.
    fn write_codex(home: &Path, name: &str, body: &str) -> PathBuf {
        write(
            home.join(".codex").join("sessions").join("2026").join("08").join("03").join(format!("{name}.jsonl")),
            body,
        )
    }

    /// A legacy opencode message file:
    /// `~/.local/share/opencode/storage/session/message/<ses>/<msg>.json`.
    fn write_opencode(home: &Path, session: &str, msg: &str, body: &str) -> PathBuf {
        write(
            home.join(".local").join("share").join("opencode").join("storage").join("session")
                .join("message").join(session).join(format!("{msg}.json")),
            body,
        )
    }

    const CLAUDE_USER: &str = r#"{"type":"user","message":{"role":"user","content":"fix the parser"},"timestamp":"2026-08-03T10:18:25.025Z","sessionId":"s1"}"#;
    const CLAUDE_ASSISTANT: &str = r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"thinking","thinking":"hmm"},{"type":"text","text":"parser fixed"},{"type":"tool_use","name":"Edit","input":{}}]},"timestamp":"2026-08-03T10:18:40.000Z"}"#;
    const CLAUDE_NON_TURN: &str = r#"{"type":"mode","mode":"normal","sessionId":"s1"}"#;
    const CODEX_USER: &str = r#"{"timestamp":"2026-07-29T21:43:52.171Z","type":"event_msg","payload":{"type":"user_message","message":"ship the importer"}}"#;
    const CODEX_ASSISTANT: &str = r#"{"timestamp":"2026-07-29T21:44:02.000Z","type":"event_msg","payload":{"type":"agent_message","message":"on it","phase":"final_answer"}}"#;
    /// The raw-transcript twin of the user turn: same content, wrapped in the
    /// system preamble. Must NOT produce a second turn.
    const CODEX_RESPONSE_ITEM: &str = r#"{"timestamp":"2026-07-29T21:43:52.163Z","type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"<environment_context>\n  <cwd>/tmp/x</cwd>\n</environment_context>"}]}}"#;
    const CODEX_META: &str = r#"{"timestamp":"2026-07-29T21:43:46.134Z","type":"session_meta","payload":{"session_id":"019f","cwd":"/Users/dev/work/thing","cli_version":"0.144.1"}}"#;

    fn claude_session_body() -> String {
        format!("{CLAUDE_NON_TURN}\n{CLAUDE_USER}\n{CLAUDE_ASSISTANT}\n")
    }

    #[test]
    fn discovery_finds_each_tools_transcripts() {
        let _env = crate::test_env_lock();
        let home = sandbox("discovery");

        write_claude(&home, "-Users-dev-work-even", "sess-a", &claude_session_body());
        write_claude(&home, "-Users-dev-work-other", "sess-b", &claude_session_body());
        // Not a transcript: wrong extension, must be ignored.
        write(home.join(".claude").join("projects").join("-Users-dev-work-even").join("notes.txt"), "x");
        write_codex(&home, "rollout-2026-08-03T00-00-00-abc", &format!("{CODEX_META}\n{CODEX_USER}\n"));
        write_opencode(&home, "ses_1", "msg_1", r#"{"role":"user","parts":[{"type":"text","text":"hi"}]}"#);

        let found = discover_sessions();
        assert_eq!(found.len(), 4, "two claude + one codex + one opencode: {found:#?}");

        let claude: Vec<&SessionFile> = found.iter().filter(|f| f.tool == TOOL_CLAUDE).collect();
        assert_eq!(claude.len(), 2);
        // Claude's project is the directory name (the slugified cwd), verbatim.
        assert_eq!(claude[0].project.as_deref(), Some("-Users-dev-work-even"));
        assert!(claude[0].mtime > 0, "mtime is populated");
        // Codex date directories carry no project; it comes from session_meta.
        assert!(found.iter().any(|f| f.tool == TOOL_CODEX && f.project.is_none()));
        assert!(found.iter().any(|f| f.tool == TOOL_OPENCODE));
    }

    #[test]
    fn discovery_on_a_bare_home_is_empty_not_an_error() {
        let _env = crate::test_env_lock();
        let _home = sandbox("bare");
        assert!(discover_sessions().is_empty());
    }

    #[test]
    fn import_spools_c1_turns_with_tool_meta() {
        let _env = crate::test_env_lock();
        let home = sandbox("shape");
        enable_sources(&["sessions", "agent"]);
        write_codex(
            &home,
            "rollout-2026-08-03T00-00-00-abc",
            &format!("{CODEX_META}\n{CODEX_RESPONSE_ITEM}\n{CODEX_USER}\n{CODEX_ASSISTANT}\n"),
        );

        let report = import_new(50).unwrap();
        // Only the two event_msg turns; session_meta and the response_item twin
        // are skipped, not imported twice.
        assert_eq!(report.turns_imported, 2, "{report:?}");
        assert_eq!(report.files_imported, 1);
        assert_eq!(report.lines_skipped, 2);

        let lines = spool_lines();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0]["source"], SPOOL_SOURCE);
        assert_eq!(lines[0]["kind"], "chat_turn");
        assert_eq!(lines[0]["text"], "ship the importer");
        assert_eq!(lines[0]["meta"]["tool"], TOOL_CODEX);
        assert_eq!(lines[0]["meta"]["role"], "user");
        // Codex's project comes from the session_meta cwd on the first line.
        assert_eq!(lines[0]["meta"]["project"], "/Users/dev/work/thing");
        assert_eq!(lines[0]["origin"], "codex:/Users/dev/work/thing");
        assert_eq!(lines[1]["meta"]["role"], "assistant");
        assert_eq!(lines[1]["text"], "on it");
        // Both turns of one file share one stable session id.
        assert_eq!(lines[0]["session"], lines[1]["session"]);
        assert!(lines[0]["session"].as_str().unwrap().starts_with("codex:"));
    }

    #[test]
    fn claude_text_blocks_and_string_content_both_import() {
        let _env = crate::test_env_lock();
        let home = sandbox("claude-turns");
        enable_sources(&["sessions", "agent"]);
        write_claude(&home, "-Users-dev-work-even", "sess-a", &claude_session_body());

        let report = import_new(50).unwrap();
        assert_eq!(report.turns_imported, 2, "{report:?}");
        let lines = spool_lines();
        assert_eq!(lines[0]["text"], "fix the parser");
        // Only the text block survives: thinking and tool_use are not turns.
        assert_eq!(lines[1]["text"], "parser fixed");
        assert_eq!(lines[1]["meta"]["project"], "-Users-dev-work-even");
        assert_eq!(lines[1]["origin"], "claude:-Users-dev-work-even");
    }

    #[test]
    fn opencode_message_files_import_once_per_session() {
        let _env = crate::test_env_lock();
        let home = sandbox("opencode");
        enable_sources(&["sessions", "agent"]);
        write_opencode(&home, "ses_1", "msg_1", r#"{"role":"user","parts":[{"type":"text","text":"hello"},{"type":"tool","tool":"bash"}]}"#);
        write_opencode(&home, "ses_1", "msg_2", r#"{"role":"assistant","parts":[{"type":"text","text":"hi back"}]}"#);

        let report = import_new(50).unwrap();
        assert_eq!(report.turns_imported, 2, "{report:?}");
        let lines = spool_lines();
        assert_eq!(lines.len(), 2);
        // One file per message, but the session id is derived from the parent
        // directory so a session's messages group together.
        assert_eq!(lines[0]["session"], lines[1]["session"]);
        assert_eq!(lines[0]["meta"]["tool"], TOOL_OPENCODE);

        // Whole-document files are cursored too: a second pass re-reads nothing.
        assert_eq!(import_new(50).unwrap().turns_imported, 0);
        assert_eq!(spool_lines().len(), 2);
    }

    #[test]
    fn reimport_of_unchanged_files_imports_nothing() {
        let _env = crate::test_env_lock();
        let home = sandbox("reimport");
        enable_sources(&["sessions", "agent"]);
        let path = write_claude(&home, "-Users-dev-work-even", "sess-a", &claude_session_body());

        let first = import_new(50).unwrap();
        assert_eq!(first.turns_imported, 2);
        assert_eq!(first.files_scanned, 1);
        assert_eq!(first.files_imported, 1);

        let second = import_new(50).unwrap();
        assert_eq!(second.turns_imported, 0, "no new bytes, no new turns");
        assert_eq!(second.files_imported, 0);
        assert_eq!(second.files_scanned, 1, "the file is still discovered");
        assert_eq!(spool_lines().len(), 2, "the spool did not grow");

        // Appending only imports the appended turn.
        let mut body = std::fs::read_to_string(&path).unwrap();
        body.push_str(&format!("{CLAUDE_USER}\n"));
        std::fs::write(&path, body).unwrap();
        assert_eq!(import_new(50).unwrap().turns_imported, 1);
        assert_eq!(spool_lines().len(), 3);
    }

    #[test]
    fn a_truncated_file_resets_its_cursor() {
        let _env = crate::test_env_lock();
        let home = sandbox("truncate");
        enable_sources(&["sessions", "agent"]);
        let path = write_claude(&home, "-Users-dev-work-even", "sess-a", &claude_session_body());

        assert_eq!(import_new(50).unwrap().turns_imported, 2);
        let long_offset = load_cursors().files.get(key_of(&path)).unwrap().offset;
        assert!(long_offset > 0);

        // Rotated: the file is now SHORTER than the stored offset. Seeking to
        // it would read past EOF forever, so the cursor must reset to 0.
        let short = format!("{CLAUDE_USER}\n");
        assert!((short.len() as u64) < long_offset, "the rewrite must be shorter");
        std::fs::write(&path, &short).unwrap();

        let report = import_new(50).unwrap();
        assert_eq!(report.turns_imported, 1, "the whole rotated file is re-read: {report:?}");
        assert_eq!(spool_lines().len(), 3);
        assert_eq!(load_cursors().files.get(key_of(&path)).unwrap().offset, short.len() as u64);
    }

    #[test]
    fn malformed_lines_are_skipped_and_counted() {
        let _env = crate::test_env_lock();
        let home = sandbox("malformed");
        enable_sources(&["sessions", "agent"]);
        write_claude(
            &home,
            "-Users-dev-work-even",
            "sess-a",
            &format!("{{not json\n\n{CLAUDE_USER}\ntruncated {{\"type\":\n{CLAUDE_NON_TURN}\n"),
        );

        let report = import_new(50).unwrap();
        assert_eq!(report.turns_imported, 1, "the one good turn still lands");
        // Two malformed lines + one structurally fine non-turn line. Blank
        // lines are not counted.
        assert_eq!(report.lines_skipped, 3, "{report:?}");
        assert_eq!(spool_lines().len(), 1);
    }

    #[test]
    fn a_partial_trailing_line_waits_for_its_newline() {
        let _env = crate::test_env_lock();
        let home = sandbox("partial");
        enable_sources(&["sessions", "agent"]);
        // The writer is mid-append: the last line has no terminator yet.
        let partial = format!("{CLAUDE_USER}\n{{\"type\":\"user\",\"message\":{{\"role\":\"user\",\"con");
        let path = write_claude(&home, "-Users-dev-work-even", "sess-a", &partial);

        assert_eq!(import_new(50).unwrap().turns_imported, 1);
        // Nothing was skipped: the tail was left unread, not thrown away.
        assert_eq!(load_cursors().files.get(key_of(&path)).unwrap().offset, (CLAUDE_USER.len() + 1) as u64);

        std::fs::write(&path, format!("{CLAUDE_USER}\n{CLAUDE_ASSISTANT}\n")).unwrap();
        assert_eq!(import_new(50).unwrap().turns_imported, 1, "the completed line imports next pass");
        let lines = spool_lines();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[1]["text"], "parser fixed");
    }

    #[test]
    fn limit_files_bounds_the_work_and_the_backlog_drains() {
        let _env = crate::test_env_lock();
        let home = sandbox("limit");
        enable_sources(&["sessions", "agent"]);
        for i in 0..3 {
            write_claude(&home, "-Users-dev-work-even", &format!("sess-{i}"), &format!("{CLAUDE_USER}\n"));
        }

        let first = import_new(2).unwrap();
        assert_eq!(first.files_scanned, 3, "all three are discovered");
        assert_eq!(first.files_imported, 2, "only two are read");
        assert_eq!(first.turns_imported, 2);

        let second = import_new(2).unwrap();
        assert_eq!(second.files_imported, 1, "the third drains on the next pass");
        assert_eq!(spool_lines().len(), 3);
        assert_eq!(import_new(2).unwrap().turns_imported, 0);
    }

    #[test]
    fn the_toggle_off_is_a_complete_no_op() {
        let _env = crate::test_env_lock();
        let home = sandbox("toggle");
        write_claude(&home, "-Users-dev-work-even", "sess-a", &claude_session_body());

        // (a) No settings file at all.
        assert_eq!(import_new(50).unwrap(), ImportReport::default());

        // (b) Every other source on, "sessions" off.
        enable_sources(&["terminal", "agent", "todo", "browser"]);
        assert_eq!(import_new(50).unwrap(), ImportReport::default());

        // (c) "sessions" on but the "agent" spool source off: still nothing, and
        // critically no cursor is advanced past turns spool_append would drop.
        enable_sources(&["sessions"]);
        assert_eq!(import_new(50).unwrap(), ImportReport::default());

        assert!(!std::fs::exists(cursors_path().unwrap()).unwrap_or(false), "no cursor file written");
        assert!(spool_lines().is_empty(), "nothing spooled");

        // And with both on it does import, so the no-ops above were the gate.
        enable_sources(&["sessions", "agent"]);
        assert_eq!(import_new(50).unwrap().turns_imported, 2);
    }

    #[test]
    fn cursors_are_written_0600_and_atomically() {
        let _env = crate::test_env_lock();
        let home = sandbox("perms");
        enable_sources(&["sessions", "agent"]);
        write_claude(&home, "-Users-dev-work-even", "sess-a", &claude_session_body());
        import_new(50).unwrap();

        let path = cursors_path().unwrap();
        assert!(std::fs::exists(&path).unwrap_or(false));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "cursors hold local file paths: owner-only");
        }
        // No temp file left behind by the rename.
        let leftovers: Vec<_> = std::fs::read_dir(memory_dir().unwrap())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".tmp-"))
            .collect();
        assert!(leftovers.is_empty(), "temp file was renamed, not left: {leftovers:?}");
    }

    #[test]
    fn a_corrupt_cursor_file_fails_open() {
        let _env = crate::test_env_lock();
        let home = sandbox("corrupt-cursor");
        enable_sources(&["sessions", "agent"]);
        write_claude(&home, "-Users-dev-work-even", "sess-a", &claude_session_body());
        std::fs::write(cursors_path().unwrap(), "{ not json").unwrap();

        // Unreadable cursors mean "start over": over-import rather than lose
        // turns, and the file is rewritten valid.
        assert_eq!(import_new(50).unwrap().turns_imported, 2);
        assert!(load_cursors().files.len() == 1);
    }
}
