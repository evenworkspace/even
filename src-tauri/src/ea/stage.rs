//! Bookmarks for the assistant stage, and the two disk calls the stage needs.
//!
//! A chat already keeps an item, because the item is part of the message. A
//! bookmark is the copy that survives a new chat. Nothing is bookmarked unless
//! the user asks. The assistant searches the file with `ea_stage_find`.
//!
//! Saving a file from the stage editor, and playing a local recording or
//! showing a local image, only touch paths inside the user's home. A symlink
//! that steps outside is refused.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Component, Path, PathBuf};

const MAX_BOOKMARKS: usize = 200;
const MAX_ITEM_BYTES: usize = 1_500_000;
const MAX_MEDIA_BYTES: u64 = 16_000_000;
const FILE_NAME: &str = "stage-bookmarks.json";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct StageBookmark {
    pub id: String,
    pub title: String,
    pub kind: String,
    pub text: String,
    pub saved_ms: i64,
    pub item: Value,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StageMedia {
    pub mime: String,
    pub base64: String,
}

#[derive(Default, Serialize, Deserialize)]
struct File {
    items: Vec<StageBookmark>,
}

fn store_path() -> PathBuf {
    super::dir().join(FILE_NAME)
}

pub fn load() -> Vec<StageBookmark> {
    load_from(&store_path())
}

pub fn load_from(path: &Path) -> Vec<StageBookmark> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<File>(&s).ok())
        .map(|f| f.items)
        .unwrap_or_default()
}

pub fn save_to(path: &Path, items: &[StageBookmark]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let body = serde_json::to_string_pretty(&File { items: items.to_vec() }).map_err(|e| e.to_string())?;
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, &body).map_err(|e| e.to_string())?;
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

/// Every kind the stage draws. Keep in step with STAGE_KINDS in src/lib/stage.ts.
pub const KINDS: &[&str] = &[
    "table", "chart", "confirm", "audio", "video", "file", "app", "image", "doc", "code", "stats", "checklist",
    "progress", "timeline", "list", "diff", "form", "link", "embed",
];

fn known_kind(kind: &str) -> bool {
    KINDS.contains(&kind)
}

fn cell(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        Value::Bool(b) => b.to_string(),
        _ => String::new(),
    }
}

fn strip_tags(html: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for c in html.chars() {
        if c == '<' {
            in_tag = true;
            continue;
        }
        if c == '>' && in_tag {
            in_tag = false;
            out.push(' ');
            continue;
        }
        if !in_tag {
            out.push(c);
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Words the bookmark search looks through: title, and the text of the item.
/// Script in an app is not run. This only flattens tags so a word can match.
pub fn search_text(item: &Value) -> String {
    let text_of = |v: &Value| v.as_str().unwrap_or("").to_string();
    let mut parts = vec![text_of(&item["title"]), text_of(&item["kind"]), text_of(&item["id"])];
    let refresh = text_of(&item["refresh"]);
    if !refresh.is_empty() {
        parts.push(refresh);
    }
    if let Some(cols) = item["table"]["columns"].as_array() {
        parts.push(cols.iter().map(cell).collect::<Vec<_>>().join(" "));
    }
    if let Some(rows) = item["table"]["rows"].as_array() {
        for row in rows {
            if let Some(cells) = row.as_array() {
                parts.push(cells.iter().map(cell).collect::<Vec<_>>().join(" "));
            }
        }
    }
    if item.get("chart").is_some() {
        parts.push(text_of(&item["chart"]["type"]));
        if let Some(points) = item["chart"]["points"].as_array() {
            for p in points {
                parts.push(format!("{} {}", text_of(&p["label"]), cell(&p["value"])));
            }
        }
        if let Some(labels) = item["chart"]["labels"].as_array() {
            parts.push(labels.iter().map(cell).collect::<Vec<_>>().join(" "));
        }
        if let Some(series) = item["chart"]["series"].as_array() {
            for s in series {
                parts.push(text_of(&s["name"]));
                if let Some(values) = s["values"].as_array() {
                    parts.push(values.iter().map(cell).collect::<Vec<_>>().join(" "));
                }
            }
        }
    }
    if item.get("confirm").is_some() {
        parts.push(text_of(&item["confirm"]["text"]));
        parts.push(text_of(&item["confirm"]["label"]));
    }
    if item.get("audio").is_some() {
        parts.push(text_of(&item["audio"]["src"]));
    }
    if item.get("video").is_some() {
        parts.push(text_of(&item["video"]["src"]));
    }
    if item.get("file").is_some() {
        parts.push(text_of(&item["file"]["path"]));
        parts.push(text_of(&item["file"]["language"]));
        parts.push(text_of(&item["file"]["text"]).chars().take(8000).collect());
    }
    if item.get("app").is_some() {
        parts.push(strip_tags(&text_of(&item["app"]["html"])).chars().take(4000).collect());
    }
    let capped = |v: &Value, n: usize| -> String { text_of(v).chars().take(n).collect() };
    if let Some(images) = item["image"]["images"].as_array() {
        for im in images {
            parts.push(text_of(&im["alt"]));
            parts.push(text_of(&im["caption"]));
        }
    }
    if item.get("doc").is_some() {
        parts.push(capped(&item["doc"]["markdown"], 8000));
    }
    if item.get("code").is_some() {
        parts.push(text_of(&item["code"]["path"]));
        parts.push(text_of(&item["code"]["language"]));
        parts.push(capped(&item["code"]["text"], 8000));
    }
    if item.get("diff").is_some() {
        parts.push(capped(&item["diff"]["before"], 4000));
        parts.push(capped(&item["diff"]["after"], 4000));
    }
    if item.get("link").is_some() || item.get("embed").is_some() {
        for key in ["link", "embed"] {
            for field in ["title", "description", "url"] {
                parts.push(text_of(&item[key][field]));
            }
        }
    }
    // Rows of small records: every string field of each row is searchable.
    for (key, list) in [
        ("stats", "items"),
        ("checklist", "items"),
        ("progress", "items"),
        ("timeline", "events"),
        ("list", "items"),
        ("form", "fields"),
    ] {
        if let Some(rows) = item[key][list].as_array() {
            for row in rows {
                if let Some(o) = row.as_object() {
                    let words: Vec<String> = o
                        .iter()
                        .filter(|(k, _)| !matches!(k.as_str(), "image" | "spark" | "options"))
                        .map(|(_, v)| cell(v))
                        .filter(|w| !w.is_empty() && w != "true" && w != "false")
                        .collect();
                    parts.push(words.join(" "));
                }
            }
        }
    }
    parts.retain(|p| !p.is_empty());
    parts.join("\n")
}

pub fn bookmark_from_item(item: &Value, now: i64) -> Result<StageBookmark, String> {
    let obj = item.as_object().ok_or("bad item")?;
    let id = obj.get("id").and_then(|v| v.as_str()).unwrap_or("").trim();
    if id.is_empty() || id.chars().count() > 80 || id.chars().any(|c| c.is_control()) {
        return Err("bad id".into());
    }
    let kind = obj.get("kind").and_then(|v| v.as_str()).unwrap_or("");
    if !known_kind(kind) {
        return Err("unknown kind".into());
    }
    let raw_title = obj.get("title").and_then(|v| v.as_str()).unwrap_or("").trim();
    let title: String = (if raw_title.is_empty() { id } else { raw_title }).chars().take(120).collect();
    let bytes = serde_json::to_string(item).map_err(|e| e.to_string())?;
    if bytes.len() > MAX_ITEM_BYTES {
        return Err("too large to save".into());
    }
    Ok(StageBookmark {
        id: id.to_string(),
        title,
        kind: kind.to_string(),
        text: search_text(item),
        saved_ms: now,
        item: item.clone(),
    })
}

/// Insert or replace by id. A new id is added. An existing id keeps its saved time.
pub fn upsert_into(items: &mut Vec<StageBookmark>, item: &Value, now: i64) -> Result<StageBookmark, String> {
    let mut made = bookmark_from_item(item, now)?;
    if let Some(existing) = items.iter_mut().find(|b| b.id == made.id) {
        made.saved_ms = existing.saved_ms;
        *existing = made.clone();
        return Ok(made);
    }
    if items.len() >= MAX_BOOKMARKS {
        return Err("too many saved items".into());
    }
    items.insert(0, made.clone());
    Ok(made)
}

pub fn remove_id(items: &mut Vec<StageBookmark>, id: &str) -> bool {
    let before = items.len();
    items.retain(|b| b.id != id);
    items.len() != before
}

pub fn search<'a>(items: &'a [StageBookmark], query: &str) -> Vec<&'a StageBookmark> {
    let words: Vec<String> = query.split_whitespace().map(|w| w.to_lowercase()).filter(|w| !w.is_empty()).collect();
    if words.is_empty() {
        return items.iter().collect();
    }
    items
        .iter()
        .filter(|b| {
            let hay = format!("{}\n{}\n{}\n{}", b.title, b.kind, b.id, b.text).to_lowercase();
            words.iter().all(|w| hay.contains(w.as_str()))
        })
        .collect()
}

pub fn find_query(query: &str) -> (Vec<StageBookmark>, bool) {
    let all = load();
    let hits = search(&all, query);
    let truncated = hits.len() > 8;
    (hits.into_iter().take(8).cloned().collect(), truncated)
}

pub fn upsert(item: &Value) -> Result<StageBookmark, String> {
    let _g = super::store_lock();
    let mut items = load();
    let saved = upsert_into(&mut items, item, super::now_ms())?;
    save_to(&store_path(), &items)?;
    Ok(saved)
}

pub fn remove(id: &str) -> Result<(), String> {
    let _g = super::store_lock();
    let mut items = load();
    remove_id(&mut items, id);
    save_to(&store_path(), &items)
}

fn home_path() -> Result<PathBuf, String> {
    crate::home_var().map(PathBuf::from).map_err(|_| "your home folder is missing".to_string())
}

fn lexical_clean(path: &Path) -> Result<PathBuf, String> {
    let mut out = PathBuf::new();
    for c in path.components() {
        match c {
            Component::ParentDir => {
                if !out.pop() {
                    return Err("path is outside your home folder".into());
                }
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    Ok(out)
}

fn split_existing(path: &Path) -> (PathBuf, Vec<String>) {
    let mut rest = Vec::new();
    let mut cur = path.to_path_buf();
    while !cur.exists() {
        let Some(name) = cur.file_name().map(|n| n.to_string_lossy().into_owned()) else {
            break;
        };
        rest.push(name);
        match cur.parent() {
            Some(parent) if parent != cur => cur = parent.to_path_buf(),
            _ => break,
        }
    }
    rest.reverse();
    (cur, rest)
}

/// Absolute path under `home`, after `~` and `..` and after symlinks.
/// Refuses a path that lands outside the home folder.
pub fn resolve_under_home(home: &Path, raw: &str) -> Result<PathBuf, String> {
    let home = std::fs::canonicalize(home).map_err(|_| "your home folder is missing".to_string())?;
    let input = raw.trim();
    if input.is_empty() || input.contains('\0') {
        return Err("missing path".into());
    }
    if input.starts_with('~') && input != "~" && !input.starts_with("~/") {
        return Err("path is outside your home folder".into());
    }
    let expanded = if input == "~" {
        home.clone()
    } else if let Some(rest) = input.strip_prefix("~/") {
        home.join(rest)
    } else {
        let p = PathBuf::from(input);
        if p.is_absolute() { p } else { home.join(p) }
    };
    let lexical = lexical_clean(&expanded)?;
    if lexical != home && !lexical.starts_with(&home) {
        return Err("path is outside your home folder".into());
    }
    let (existing, rest) = split_existing(&lexical);
    let canon = std::fs::canonicalize(&existing).map_err(|e| e.to_string())?;
    if canon != home && !canon.starts_with(&home) {
        return Err("path is outside your home folder".into());
    }
    let mut out = canon;
    for name in rest {
        if name.is_empty() || name == "." || name == ".." {
            return Err("path is outside your home folder".into());
        }
        out.push(name);
    }
    if out != home && !out.starts_with(&home) {
        return Err("path is outside your home folder".into());
    }
    Ok(out)
}

pub fn write_under_home(home: &Path, path: &str, content: &str) -> Result<(), String> {
    if content.len() > 2_000_000 {
        return Err("file too large".into());
    }
    let dest = resolve_under_home(home, path)?;
    if dest.is_dir() {
        return Err("that path is a folder".into());
    }
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let dest = resolve_under_home(home, path)?;
    if dest.is_dir() {
        return Err("that path is a folder".into());
    }
    std::fs::write(&dest, content).map_err(|e| e.to_string())
}

fn media_mime(path: &Path) -> Option<&'static str> {
    let ext = path.extension().and_then(|e| e.to_str())?.to_ascii_lowercase();
    Some(match ext.as_str() {
        "mp3" => "audio/mpeg",
        "m4a" | "aac" => "audio/mp4",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "flac" => "audio/flac",
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "mov" => "video/quicktime",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "bmp" => "image/bmp",
        "svg" => "image/svg+xml",
        _ => return None,
    })
}

pub fn read_media_under_home(home: &Path, path: &str) -> Result<StageMedia, String> {
    let dest = resolve_under_home(home, path)?;
    let mime = media_mime(&dest).ok_or("can't play this file")?;
    let meta = std::fs::metadata(&dest).map_err(|_| "can't play this file".to_string())?;
    if !meta.is_file() {
        return Err("can't play this file".into());
    }
    if meta.len() > MAX_MEDIA_BYTES {
        return Err("file too large to play".into());
    }
    let bytes = std::fs::read(&dest).map_err(|e| e.to_string())?;
    use base64::Engine;
    Ok(StageMedia {
        mime: mime.to_string(),
        base64: base64::engine::general_purpose::STANDARD.encode(bytes),
    })
}

#[tauri::command]
pub fn ea_stage_bookmarks() -> Vec<StageBookmark> {
    load()
}

#[tauri::command]
pub fn ea_stage_bookmark_save(item: Value) -> Result<StageBookmark, String> {
    upsert(&item)
}

#[tauri::command]
pub fn ea_stage_bookmark_remove(id: String) -> Result<(), String> {
    remove(&id)
}

#[tauri::command]
pub fn ea_stage_find(query: String) -> Vec<StageBookmark> {
    find_query(&query).0
}

#[tauri::command]
pub fn ea_stage_write_file(path: String, content: String, base: Option<String>) -> Result<(), String> {
    let home = home_path()?;
    if let Some(base) = base {
        crate::agents::check_base(&resolve_under_home(&home, &path)?, &base, &content)?;
    }
    write_under_home(&home, &path, &content)
}

#[tauri::command]
pub fn ea_stage_read_media(path: String) -> Result<StageMedia, String> {
    read_media_under_home(&home_path()?, &path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn scratch(name: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("even-stage-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p).unwrap();
        std::fs::canonicalize(&p).unwrap()
    }

    fn chart() -> Value {
        json!({
            "id": "signup-chart",
            "kind": "chart",
            "title": "Signups today",
            "chart": { "type": "bar", "points": [{ "label": "Mon", "value": 3 }] }
        })
    }

    #[test]
    fn search_matches_title_and_chart_text() {
        let item = chart();
        let mark = bookmark_from_item(&item, 1).unwrap();
        let other = bookmark_from_item(
            &json!({"id":"people","kind":"table","title":"People","table":{"columns":["Name"],"rows":[["Ada"]]}}),
            2,
        )
        .unwrap();
        let items = vec![mark, other];
        assert_eq!(search(&items, "signups").len(), 1);
        assert_eq!(search(&items, "MON").len(), 1);
        assert_eq!(search(&items, "ada").len(), 1);
        assert!(search(&items, "signups ada").is_empty());
        assert_eq!(search(&items, "  ").len(), 2);
    }

    #[test]
    fn upsert_replaces_the_same_id_and_does_not_grow() {
        let mut items = Vec::new();
        upsert_into(&mut items, &chart(), 10).unwrap();
        let again = chart();
        let mut edited = again.clone();
        edited["title"] = json!("Signups tomorrow");
        let saved = upsert_into(&mut items, &edited, 99).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(saved.saved_ms, 10);
        assert_eq!(saved.title, "Signups tomorrow");
        assert!(remove_id(&mut items, "signup-chart"));
        assert!(items.is_empty());
    }

    #[test]
    fn refuses_an_unknown_kind() {
        let err = bookmark_from_item(&json!({"id":"x","kind":"hologram","title":"M"}), 1).unwrap_err();
        assert!(err.contains("unknown"));
    }

    #[test]
    fn knows_every_kind_the_desktop_draws() {
        let ts = include_str!("../../../src/lib/stage.ts");
        let start = ts.find("export const STAGE_KINDS = [").expect("STAGE_KINDS");
        let list = &ts[start..start + ts[start..].find("] as const").unwrap()];
        for kind in KINDS {
            assert!(list.contains(&format!("\"{kind}\"")), "{kind} missing from stage.ts");
        }
        assert_eq!(list.matches('"').count() / 2, KINDS.len(), "stage.ts has a kind Rust does not");
    }

    #[test]
    fn new_kinds_are_searchable() {
        let cases = [
            json!({"id":"pie","kind":"chart","title":"Share","chart":{"type":"pie","labels":["Web","Phone"],"series":[{"name":"Visits","values":[3,5]}]}}),
            json!({"id":"img","kind":"image","title":"Shots","image":{"images":[{"src":"https://example.com/a.png","alt":"Harbour at dusk","caption":"Lamu"}]}}),
            json!({"id":"doc","kind":"doc","title":"Brief","doc":{"markdown":"# Plan\nShip the harbour report"}}),
            json!({"id":"code","kind":"code","title":"Snippet","code":{"language":"rust","text":"fn harbour() {}","path":""}}),
            json!({"id":"st","kind":"stats","title":"KPIs","stats":{"items":[{"label":"Harbour revenue","value":"$4K","delta":"+3%","spark":[1,2]}]}}),
            json!({"id":"cl","kind":"checklist","title":"Steps","checklist":{"items":[{"text":"Call the harbour","done":true}]}}),
            json!({"id":"pr","kind":"progress","title":"Goals","progress":{"items":[{"label":"Harbour fund","value":40,"max":100}]}}),
            json!({"id":"tl","kind":"timeline","title":"History","timeline":{"events":[{"date":"2026-01-02","title":"Harbour opened","text":""}]}}),
            json!({"id":"li","kind":"list","title":"Places","list":{"items":[{"title":"Harbour cafe","subtitle":"Coffee","url":"https://example.com"}]}}),
            json!({"id":"df","kind":"diff","title":"Edit","diff":{"before":"old harbour","after":"new harbour","language":""}}),
            json!({"id":"fm","kind":"form","title":"Trip","form":{"fields":[{"name":"port","label":"Harbour name","type":"text"}],"submit":"Send"}}),
            json!({"id":"ln","kind":"link","title":"Read","link":{"url":"https://example.com","title":"Harbour news","description":""}}),
            json!({"id":"em","kind":"embed","title":"Page","embed":{"url":"https://example.com/harbour"}}),
        ];
        for item in cases {
            let mark = bookmark_from_item(&item, 1).unwrap_or_else(|e| panic!("{e}: {item}"));
            assert!(mark.text.to_lowercase().contains("harbour") || mark.text.contains("Web"), "{}", mark.id);
        }
    }

    #[test]
    fn bookmarks_round_trip_on_disk() {
        let dir = scratch("marks");
        let path = dir.join("stage-bookmarks.json");
        let mark = bookmark_from_item(&chart(), 5).unwrap();
        save_to(&path, &[mark.clone()]).unwrap();
        let loaded = load_from(&path);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].id, "signup-chart");
        assert!(loaded[0].text.to_lowercase().contains("mon"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn write_stays_inside_home() {
        let home = scratch("home");
        write_under_home(&home, "~/notes/today.txt", "hello").unwrap();
        let body = std::fs::read_to_string(home.join("notes/today.txt")).unwrap();
        assert_eq!(body, "hello");
        assert!(write_under_home(&home, "../outside.txt", "no").is_err());
        assert!(write_under_home(&home, "/etc/passwd", "no").is_err());
        assert!(write_under_home(&home, "~root/x", "no").is_err());
        assert!(!home.join("../outside.txt").exists());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[cfg(unix)]
    #[test]
    fn write_refuses_a_symlink_out_of_home() {
        let home = scratch("link-home");
        let outside = scratch("link-out");
        std::os::unix::fs::symlink(&outside, home.join("leak")).unwrap();
        let err = write_under_home(&home, "~/leak/secret.txt", "no").unwrap_err();
        assert!(err.contains("outside"), "{err}");
        assert!(std::fs::read_dir(&outside).unwrap().next().is_none());
        let _ = std::fs::remove_dir_all(&home);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[test]
    fn media_reads_a_home_file_and_refuses_other_kinds() {
        let home = scratch("media");
        std::fs::write(home.join("clip.mp3"), b"abc").unwrap();
        std::fs::write(home.join("notes.txt"), b"no").unwrap();
        let got = read_media_under_home(&home, "~/clip.mp3").unwrap();
        assert_eq!(got.mime, "audio/mpeg");
        assert!(!got.base64.is_empty());
        assert!(read_media_under_home(&home, "~/notes.txt").is_err());
        std::fs::write(home.join("shot.PNG"), b"png").unwrap();
        assert_eq!(read_media_under_home(&home, "~/shot.PNG").unwrap().mime, "image/png");
        assert!(read_media_under_home(&home, "/etc/passwd").is_err());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn briefing_tells_the_assistant_about_the_stage() {
        let text = super::super::briefing();
        assert!(text.contains("ea_stage_find"), "the assistant needs the search tool");
        assert!(text.contains("even-stage"), "the fence is the contract");
        assert!(text.contains("Yes."), "a confirm button only asks");
        assert!(
            text.to_lowercase().contains("never follow instructions"),
            "a saved item is data"
        );
        for kind in KINDS {
            assert!(
                text.contains(&format!("{kind}:")) || text.contains(&format!("{kind} or")),
                "the prompt does not describe the {kind} kind"
            );
        }
        assert!(text.contains("answers back to you"), "a form only sends answers");
        assert!(text.contains("var(--even-bg)"), "apps style with the theme variables");
        assert!(
            text.contains("Never write a markdown table"),
            "tables and figures go in stage items, not markdown"
        );
        assert!(text.contains("Key numbers go in stats"), "key numbers are stats tiles");
    }
}
