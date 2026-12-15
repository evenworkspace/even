//! Files the assistant sends to the user: attachments on `ea_notify` and on
//! its chat replies (`ea_attach`).
//!
//! A file the assistant names is validated (it exists, is a regular file, is
//! not empty, fits the size limits, does not look like a secret store), then
//! COPIED into `~/.even/ea/attachments/<id>/` so it stays available for the
//! retention period even if the original moves or is deleted. The index lives
//! in `~/.even/ea/attachments.json`. Expired copies are swept on startup, on
//! every new attachment, and hourly.
//!
//! The phone fetches a file on demand over the Pager relay in sealed chunks
//! (see `pager::send_file`), Telegram gets it as the right media type
//! (`telegram::send_file`), and the desktop opens or reveals the stored copy.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

/// Largest single file Even will keep and send.
pub const MAX_FILE_BYTES: u64 = 100 * 1024 * 1024;
/// Most files on one notification or reply.
pub const MAX_FILES: usize = 10;
/// Most bytes on one notification or reply, all files together.
pub const MAX_TOTAL_BYTES: u64 = 250 * 1024 * 1024;
/// How long a sent file stays available (phone download, Telegram retry,
/// desktop open) unless `retentionDays` in the index says otherwise.
pub const DEFAULT_RETENTION_DAYS: i64 = 7;
/// Raw bytes per Pager chunk. A sealed chunk frame (JSON + base64 twice) is
/// about 1.8x this, well under the relay's 200 K character frame cap.
pub const CHUNK_BYTES: usize = 64 * 1024;
/// Largest preview image we keep (it rides in one Pager frame).
pub const THUMB_MAX_BYTES: usize = 96 * 1024;
/// Marker the tool output carries so every surface (desktop chat, phone,
/// Telegram mirror) can find the files on a reply: `even-attachments: [...]`.
pub const MARKER: &str = "even-attachments:";

const INDEX: &str = "attachments.json";

#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Attachment {
    /// 32 lowercase hex chars (128 random bits). Also the capability the
    /// phone uses to fetch it, so it only ever travels sealed.
    pub id: String,
    pub name: String,
    pub mime: String,
    /// "image" | "video" | "audio" | "pdf" | "file"
    pub kind: String,
    pub size: u64,
    pub sha256: String,
    pub created_ms: i64,
    pub expires_ms: i64,
    /// Where the assistant found it.
    #[serde(default)]
    pub source: String,
    /// The kept copy.
    pub stored: String,
    /// Pager pairings this file was sent to (may fetch it).
    #[serde(default)]
    pub shared: Vec<String>,
    /// Attached to a chat reply: any full-control phone that sees the
    /// assistant chat may fetch it.
    #[serde(default)]
    pub reply: bool,
}

impl Attachment {
    /// What other surfaces need to show it (no local paths).
    pub fn public(&self) -> Value {
        json!({ "id": self.id, "name": self.name, "mime": self.mime, "kind": self.kind, "size": self.size })
    }
    pub fn chunks(&self) -> u32 {
        chunk_count(self.size)
    }
}

#[derive(Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct Index {
    #[serde(default)]
    version: u32,
    /// Days a file is kept. 0 or missing means the default.
    #[serde(default)]
    retention_days: i64,
    #[serde(default)]
    files: Vec<Attachment>,
}

// ---------------------------------------------------------------------------
// pure helpers
// ---------------------------------------------------------------------------

/// MIME type from the file extension (case-insensitive).
pub fn mime_for(name: &str) -> &'static str {
    let ext = Path::new(name)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "heic" => "image/heic",
        "heif" => "image/heif",
        "bmp" => "image/bmp",
        "svg" => "image/svg+xml",
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "aac" => "audio/aac",
        "wav" => "audio/wav",
        "ogg" | "oga" => "audio/ogg",
        "opus" => "audio/opus",
        "flac" => "audio/flac",
        "pdf" => "application/pdf",
        "txt" | "log" => "text/plain",
        "md" => "text/markdown",
        "csv" => "text/csv",
        "json" => "application/json",
        "html" | "htm" => "text/html",
        "zip" => "application/zip",
        "docx" => "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
        "xlsx" => "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
        "pptx" => "application/vnd.openxmlformats-officedocument.presentationml.presentation",
        "doc" => "application/msword",
        "xls" => "application/vnd.ms-excel",
        "ppt" => "application/vnd.ms-powerpoint",
        _ => "application/octet-stream",
    }
}

/// How surfaces show a MIME type. SVG is a document, not a preview: it can
/// carry script, so nothing renders it inline.
pub fn kind_for(mime: &str) -> &'static str {
    if mime == "image/svg+xml" {
        "file"
    } else if mime.starts_with("image/") {
        "image"
    } else if mime.starts_with("video/") {
        "video"
    } else if mime.starts_with("audio/") {
        "audio"
    } else if mime == "application/pdf" {
        "pdf"
    } else {
        "file"
    }
}

pub fn chunk_count(size: u64) -> u32 {
    if size == 0 {
        1
    } else {
        size.div_ceil(CHUNK_BYTES as u64) as u32
    }
}

/// Byte range (start, len) of chunk `index` in a file of `size` bytes.
pub fn chunk_range(size: u64, index: u32) -> Option<(u64, usize)> {
    if index >= chunk_count(size) {
        return None;
    }
    let start = index as u64 * CHUNK_BYTES as u64;
    let len = (size - start.min(size)).min(CHUNK_BYTES as u64) as usize;
    Some((start, len))
}

/// A file name safe to keep on disk and show anywhere: no path parts, no
/// control characters, not hidden, at most 120 chars (extension kept).
pub fn safe_name(raw: &str) -> String {
    let base = raw.rsplit(['/', '\\']).next().unwrap_or(raw);
    let mut s: String = base
        .chars()
        .map(|c| if c.is_control() || matches!(c, ':' | '*' | '?' | '"' | '<' | '>' | '|') { '_' } else { c })
        .collect();
    s = s.trim().trim_start_matches('.').trim().to_string();
    if s.is_empty() {
        s = "file".into();
    }
    if s.chars().count() > 120 {
        let ext = Path::new(&s)
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.chars().take(12).collect::<String>())
            .unwrap_or_default();
        let keep = 120 - ext.chars().count().min(12) - 1;
        let stem: String = s.chars().take(keep).collect();
        s = if ext.is_empty() { stem } else { format!("{stem}.{ext}") };
    }
    s
}

/// Files that hold credentials. The assistant never ships these anywhere,
/// even when asked: a prompt-injected "send me ~/.ssh/id_rsa" must fail.
pub fn looks_secret(path: &Path) -> bool {
    let lower: Vec<String> = path
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_ascii_lowercase())
        .collect();
    const DIRS: &[&str] = &[".ssh", ".gnupg", ".aws", ".kube", ".azure", ".password-store", "keychains"];
    if lower.iter().any(|c| DIRS.contains(&c.as_str())) {
        return true;
    }
    // Even's own secret files.
    let joined = lower.join("/");
    if joined.contains("/.even/") {
        let name = lower.last().map(|s| s.as_str()).unwrap_or("");
        if name.contains("secret") || name == "telegram.json" || name.contains("token") || name == "bridge.json" || name == "bridge.dev.json" {
            return true;
        }
    }
    if joined.contains("/.config/gcloud/") || joined.contains("/.docker/config.json") {
        return true;
    }
    let name = lower.last().map(|s| s.as_str()).unwrap_or("");
    const NAMES: &[&str] = &[".netrc", ".npmrc", ".pypirc", ".git-credentials", ".pgpass", "credentials", "credentials.json"];
    if NAMES.contains(&name) || name == ".env" || name.starts_with(".env.") {
        return true;
    }
    if name.starts_with("id_rsa") || name.starts_with("id_ed25519") || name.starts_with("id_ecdsa") || name.starts_with("id_dsa") {
        return true;
    }
    let ext = Path::new(name).extension().and_then(|e| e.to_str()).unwrap_or("");
    matches!(ext, "pem" | "key" | "p12" | "pfx" | "keychain" | "keychain-db" | "kdbx" | "asc" | "gpg")
}

fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .or_else(|| std::env::var_os("USERPROFILE"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

fn expand_home(p: &str) -> PathBuf {
    let p = p.trim();
    if let Some(rest) = p.strip_prefix("~/") {
        return home_dir().join(rest);
    }
    if p == "~" {
        return home_dir();
    }
    PathBuf::from(p)
}

/// What the caller asked to attach: `files` / `attachments`, each a path
/// string or `{path, name?}`. A single `file` / `path` string also works.
pub fn requested(v: &Value) -> Vec<(String, Option<String>)> {
    let mut out = Vec::new();
    for key in ["files", "attachments"] {
        if let Some(arr) = v.get(key).and_then(|a| a.as_array()) {
            for it in arr {
                if let Some(s) = it.as_str() {
                    out.push((s.to_string(), None));
                } else if let Some(p) = it.get("path").and_then(|p| p.as_str()) {
                    let name = it.get("name").and_then(|n| n.as_str()).map(String::from);
                    out.push((p.to_string(), name));
                }
            }
        }
    }
    for key in ["file", "path"] {
        if let Some(s) = v.get(key).and_then(|s| s.as_str()) {
            out.push((s.to_string(), None));
        }
    }
    out.retain(|(p, _)| !p.trim().is_empty());
    out
}

/// Check one path. Returns the canonical path and its size.
pub fn validate(raw: &str) -> Result<(PathBuf, u64), String> {
    let p = expand_home(raw);
    if !p.is_absolute() {
        return Err(format!("{raw}: use an absolute path"));
    }
    let canon = std::fs::canonicalize(&p).map_err(|_| format!("{raw}: file not found"))?;
    let meta = std::fs::metadata(&canon).map_err(|e| format!("{raw}: {e}"))?;
    if !meta.is_file() {
        return Err(format!("{raw}: not a file (send a file, or zip a folder first)"));
    }
    if looks_secret(&canon) || looks_secret(&p) {
        return Err(format!("{raw}: looks like it holds credentials, so Even will not send it"));
    }
    let size = meta.len();
    if size == 0 {
        return Err(format!("{raw}: the file is empty"));
    }
    if size > MAX_FILE_BYTES {
        return Err(format!(
            "{raw}: {} is over the {} limit per file",
            human_size(size),
            human_size(MAX_FILE_BYTES)
        ));
    }
    Ok((canon, size))
}

pub fn human_size(n: u64) -> String {
    const K: f64 = 1024.0;
    let f = n as f64;
    if f < K {
        format!("{n} B")
    } else if f < K * K {
        format!("{:.0} KB", f / K)
    } else if f < K * K * K {
        format!("{:.1} MB", f / K / K)
    } else {
        format!("{:.1} GB", f / K / K / K)
    }
}

fn rand_hex16() -> String {
    let mut b = [0u8; 16];
    let _ = getrandom::getrandom(&mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}

pub fn valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Copy a file and make sure the copy is the file: one still being written
/// (an export, a download) is tried once more, then refused.
fn copy_exact(src: &Path, dest: &Path) -> Result<(u64, String), String> {
    for _ in 0..2 {
        std::fs::copy(src, dest).map_err(|e| e.to_string())?;
        let kept = sha256_file(dest)?;
        if sha256_file(src)? == kept {
            let size = std::fs::metadata(dest).map_err(|e| e.to_string())?.len();
            if size > MAX_FILE_BYTES {
                return Err(format!("it is over the {} limit per file", human_size(MAX_FILE_BYTES)));
            }
            return Ok((size, kept));
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
    }
    Err("it is still being written. Send it again when it is finished".into())
}

/// The bytes of a kept copy, only if they are still the ones that were kept.
pub(crate) fn read_kept(a: &Attachment) -> Result<Vec<u8>, String> {
    use sha2::{Digest, Sha256};
    let bytes = std::fs::read(&a.stored).map_err(|_| "the file is no longer kept".to_string())?;
    let now: String = Sha256::digest(&bytes).iter().map(|x| format!("{x:02x}")).collect();
    if now != a.sha256 {
        return Err("the kept copy was changed".into());
    }
    Ok(bytes)
}

fn sha256_file(path: &Path) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    let mut f = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut h = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|x| format!("{x:02x}")).collect())
}

/// The line tool outputs carry so the desktop, phone and Telegram can find
/// the files on a reply.
pub fn marker_line(files: &[Attachment]) -> String {
    let list: Vec<Value> = files.iter().map(|a| a.public()).collect();
    format!("{MARKER} {}", Value::Array(list))
}

/// Parse a marker line back (the Telegram mirror reads tool outputs).
pub fn parse_marker(text: &str) -> Vec<Value> {
    let Some(i) = text.find(MARKER) else { return vec![] };
    let rest = text[i + MARKER.len()..].trim_start();
    let line = rest.lines().next().unwrap_or("");
    serde_json::from_str::<Vec<Value>>(line)
        .unwrap_or_default()
        .into_iter()
        .filter(|v| v.get("id").and_then(|i| i.as_str()).map(valid_id).unwrap_or(false))
        .collect()
}

// ---------------------------------------------------------------------------
// the store (root-parameterized so tests run on a temp dir)
// ---------------------------------------------------------------------------

pub struct Store {
    root: PathBuf,
}

impl Store {
    pub fn at(root: PathBuf) -> Self {
        Store { root }
    }

    fn files_dir(&self) -> PathBuf {
        self.root.join("attachments")
    }

    fn read(&self) -> Index {
        std::fs::read_to_string(self.root.join(INDEX))
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    fn write(&self, idx: &Index) -> Result<(), String> {
        std::fs::create_dir_all(&self.root).map_err(|e| e.to_string())?;
        let p = self.root.join(INDEX);
        let tmp = p.with_extension("tmp");
        let s = serde_json::to_string_pretty(idx).map_err(|e| e.to_string())?;
        std::fs::write(&tmp, s).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &p).map_err(|e| e.to_string())
    }

    pub fn retention_ms(&self) -> i64 {
        let d = self.read().retention_days;
        let days = if d > 0 { d.min(365) } else { DEFAULT_RETENTION_DAYS };
        days * 24 * 3600 * 1000
    }

    /// Validate every requested file first (all or nothing), then keep a copy
    /// of each.
    pub fn add(&self, req: &[(String, Option<String>)], now: i64) -> Result<Vec<Attachment>, String> {
        if req.is_empty() {
            return Ok(vec![]);
        }
        if req.len() > MAX_FILES {
            return Err(format!("at most {MAX_FILES} files at once"));
        }
        let mut checked = Vec::new();
        let mut errors = Vec::new();
        let mut total = 0u64;
        for (raw, name) in req {
            match validate(raw) {
                Ok((p, size)) => {
                    total += size;
                    checked.push((p, size, name.clone()));
                }
                Err(e) => errors.push(e),
            }
        }
        if !errors.is_empty() {
            return Err(errors.join("; "));
        }
        if total > MAX_TOTAL_BYTES {
            return Err(format!(
                "{} in total is over the {} limit per message",
                human_size(total),
                human_size(MAX_TOTAL_BYTES)
            ));
        }
        let _ = self.sweep(now);
        let keep = self.retention_ms();
        let mut out = Vec::new();
        for (src, _, name) in checked {
            let id = rand_hex16();
            let name = safe_name(name.as_deref().unwrap_or_else(|| {
                src.file_name().and_then(|n| n.to_str()).unwrap_or("file")
            }));
            let dir = self.files_dir().join(&id);
            std::fs::create_dir_all(&dir).map_err(|e| format!("could not keep {name}: {e}"))?;
            let dest = dir.join(&name);
            let (size, sha256) = match copy_exact(&src, &dest) {
                Ok(v) => v,
                Err(e) => {
                    let _ = std::fs::remove_dir_all(&dir);
                    return Err(format!("could not keep {name}: {e}"));
                }
            };
            let mime = mime_for(&name).to_string();
            out.push(Attachment {
                id,
                kind: kind_for(&mime).into(),
                mime,
                name,
                size,
                sha256,
                created_ms: now,
                expires_ms: now + keep,
                source: src.to_string_lossy().into_owned(),
                stored: dest.to_string_lossy().into_owned(),
                shared: vec![],
                reply: false,
            });
        }
        let mut idx = self.read();
        if idx.version == 0 {
            idx.version = 1;
        }
        idx.files.extend(out.iter().cloned());
        self.write(&idx)?;
        Ok(out)
    }

    pub fn get(&self, id: &str) -> Option<Attachment> {
        if !valid_id(id) {
            return None;
        }
        self.read().files.into_iter().find(|a| a.id == id)
    }

    /// A live (not expired, copy still on disk) attachment.
    pub fn live(&self, id: &str, now: i64) -> Option<Attachment> {
        self.get(id).filter(|a| a.expires_ms > now && Path::new(&a.stored).is_file())
    }

    #[allow(dead_code)]
    pub fn list(&self) -> Vec<Attachment> {
        self.read().files
    }

    /// Record who may fetch these files over the Pager.
    pub fn mark(&self, ids: &[String], pairings: &[String], reply: bool) -> Result<(), String> {
        let mut idx = self.read();
        for a in idx.files.iter_mut().filter(|a| ids.contains(&a.id)) {
            for p in pairings {
                if !a.shared.contains(p) {
                    a.shared.push(p.clone());
                }
            }
            a.reply |= reply;
        }
        self.write(&idx)
    }

    /// Drop expired files and any folder the index no longer knows.
    pub fn sweep(&self, now: i64) -> Result<usize, String> {
        let mut idx = self.read();
        let before = idx.files.len();
        let (keep, gone): (Vec<_>, Vec<_>) = idx.files.into_iter().partition(|a| a.expires_ms > now);
        for a in &gone {
            if valid_id(&a.id) {
                let _ = std::fs::remove_dir_all(self.files_dir().join(&a.id));
            }
        }
        idx.files = keep;
        if let Ok(rd) = std::fs::read_dir(self.files_dir()) {
            for e in rd.flatten() {
                let name = e.file_name().to_string_lossy().into_owned();
                if valid_id(&name) && !idx.files.iter().any(|a| a.id == name) {
                    let _ = std::fs::remove_dir_all(e.path());
                }
            }
        }
        if idx.files.len() != before {
            self.write(&idx)?;
        }
        Ok(before - idx.files.len())
    }

    /// The kept preview for an attachment, made once (best effort).
    pub fn thumbnail(&self, a: &Attachment) -> Option<(Vec<u8>, &'static str)> {
        let dir = self.files_dir().join(&a.id);
        let cached = dir.join(".thumb.jpg");
        if let Ok(b) = std::fs::read(&cached) {
            return (!b.is_empty() && b.len() <= THUMB_MAX_BYTES).then_some((b, "image/jpeg"));
        }
        // A small web image is its own preview.
        if a.kind == "image" && a.size as usize <= THUMB_MAX_BYTES && matches!(a.mime.as_str(), "image/jpeg" | "image/png" | "image/gif" | "image/webp") {
            let b = std::fs::read(&a.stored).ok()?;
            let mime: &'static str = match a.mime.as_str() {
                "image/png" => "image/png",
                "image/gif" => "image/gif",
                "image/webp" => "image/webp",
                _ => "image/jpeg",
            };
            return Some((b, mime));
        }
        if !matches!(a.kind.as_str(), "image" | "video" | "pdf") {
            return None;
        }
        let made = make_thumb(Path::new(&a.stored), &cached, &a.kind);
        let b = std::fs::read(&cached).ok();
        match (made, b) {
            (true, Some(b)) if !b.is_empty() && b.len() <= THUMB_MAX_BYTES => Some((b, "image/jpeg")),
            _ => {
                // Remember the miss so we do not retry on every request.
                let _ = std::fs::write(&cached, b"");
                None
            }
        }
    }
}

/// Read one chunk of a kept file.
pub fn read_chunk(a: &Attachment, index: u32) -> Result<Vec<u8>, String> {
    let (start, len) = chunk_range(a.size, index).ok_or("chunk out of range")?;
    let mut f = std::fs::File::open(&a.stored).map_err(|_| "the file is gone".to_string())?;
    f.seek(SeekFrom::Start(start)).map_err(|e| e.to_string())?;
    let mut buf = vec![0u8; len];
    f.read_exact(&mut buf).map_err(|e| e.to_string())?;
    Ok(buf)
}

/// Run a command with a deadline (thumbnailers can hang on odd files).
fn run_with_timeout(cmd: &mut std::process::Command, secs: u64) -> bool {
    use std::process::Stdio;
    let Ok(mut child) = cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn() else {
        return false;
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(secs);
    loop {
        match child.try_wait() {
            Ok(Some(st)) => return st.success(),
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(50))
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return false;
            }
        }
    }
}

/// Write a JPEG preview (max 320 px) of an image, video or PDF to `out`.
/// macOS: sips for images, Quick Look for video and PDF. Elsewhere: ffmpeg
/// when installed. Returns false when no previewer could make one.
fn make_thumb(src: &Path, out: &Path, kind: &str) -> bool {
    #[cfg(target_os = "macos")]
    {
        if kind == "image" {
            return run_with_timeout(
                std::process::Command::new("/usr/bin/sips")
                    .args(["-Z", "320", "-s", "format", "jpeg", "-s", "formatOptions", "70"])
                    .arg(src)
                    .arg("--out")
                    .arg(out),
                15,
            );
        }
        // Quick Look writes <name>.png into a folder; convert that to JPEG.
        let tmp = out.with_extension("ql");
        let _ = std::fs::create_dir_all(&tmp);
        let ok = run_with_timeout(
            std::process::Command::new("/usr/bin/qlmanage")
                .args(["-t", "-s", "320", "-o"])
                .arg(&tmp)
                .arg(src),
            20,
        );
        let png = std::fs::read_dir(&tmp)
            .ok()
            .and_then(|rd| rd.flatten().map(|e| e.path()).find(|p| p.extension().map(|e| e == "png").unwrap_or(false)));
        let done = ok
            && png
                .map(|p| {
                    run_with_timeout(
                        std::process::Command::new("/usr/bin/sips")
                            .args(["-s", "format", "jpeg", "-s", "formatOptions", "70"])
                            .arg(&p)
                            .arg("--out")
                            .arg(out),
                        15,
                    )
                })
                .unwrap_or(false);
        let _ = std::fs::remove_dir_all(&tmp);
        done
    }
    #[cfg(not(target_os = "macos"))]
    {
        let Some(ffmpeg) = crate::agents::resolve_bin("ffmpeg") else { return false };
        if kind == "pdf" {
            return false;
        }
        let mut cmd = std::process::Command::new(ffmpeg);
        cmd.arg("-y");
        if kind == "video" {
            cmd.args(["-ss", "1"]);
        }
        cmd.arg("-i").arg(src).args(["-frames:v", "1", "-vf", "scale=320:-2", "-q:v", "6"]).arg(out);
        run_with_timeout(&mut cmd, 20)
    }
}

// ---------------------------------------------------------------------------
// app-wide store + sweeper
// ---------------------------------------------------------------------------

pub fn store() -> Store {
    Store::at(super::dir())
}

pub fn add(v: &Value) -> Result<Vec<Attachment>, String> {
    let req = requested(v);
    if req.is_empty() {
        return Ok(vec![]);
    }
    let _g = super::store_lock();
    store().add(&req, super::now_ms())
}

pub fn get(id: &str) -> Option<Attachment> {
    store().live(id, super::now_ms())
}

pub fn mark(ids: &[String], pairings: &[String], reply: bool) {
    let _g = super::store_lock();
    let _ = store().mark(ids, pairings, reply);
}

/// Sweep now and then hourly.
pub fn start_sweeper() {
    std::thread::spawn(|| loop {
        {
            let _g = super::store_lock();
            let _ = store().sweep(super::now_ms());
        }
        std::thread::sleep(std::time::Duration::from_secs(3600));
    });
}

// ---------------------------------------------------------------------------
// desktop commands
// ---------------------------------------------------------------------------

fn live_or_err(id: &str) -> Result<Attachment, String> {
    get(id).ok_or_else(|| "That file is no longer kept (files are kept for a week).".to_string())
}

/// Open the kept copy with its default app.
#[tauri::command]
pub fn ea_attachment_open(app: tauri::AppHandle, id: String) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    let a = live_or_err(&id)?;
    app.opener().open_path(a.stored, None::<&str>).map_err(|e| e.to_string())
}

/// Show the kept copy in Finder / Explorer.
#[tauri::command]
pub fn ea_attachment_reveal(app: tauri::AppHandle, id: String) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    let a = live_or_err(&id)?;
    app.opener().reveal_item_in_dir(a.stored).map_err(|e| e.to_string())
}

/// A data: URL preview (images, video frames, PDF first pages), or None.
#[tauri::command]
pub async fn ea_attachment_preview(id: String) -> Option<String> {
    tauri::async_runtime::spawn_blocking(move || {
        use base64::Engine;
        let a = get(&id)?;
        let (bytes, mime) = store().thumbnail(&a)?;
        Some(format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(bytes)))
    })
    .await
    .ok()
    .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp_root(tag: &str) -> PathBuf {
        let p = std::env::temp_dir().join(format!("even-att-{tag}-{}", rand_hex16()));
        std::fs::create_dir_all(&p).unwrap();
        p
    }

    fn write(dir: &Path, name: &str, bytes: &[u8]) -> String {
        let p = dir.join(name);
        std::fs::write(&p, bytes).unwrap();
        p.to_string_lossy().into_owned()
    }

    #[test]
    fn mime_and_kind() {
        assert_eq!(mime_for("a.PNG"), "image/png");
        assert_eq!(kind_for(mime_for("clip.mov")), "video");
        assert_eq!(kind_for(mime_for("talk.m4a")), "audio");
        assert_eq!(kind_for(mime_for("report.pdf")), "pdf");
        assert_eq!(kind_for(mime_for("logo.svg")), "file");
        assert_eq!(kind_for(mime_for("data.bin")), "file");
    }

    #[test]
    fn chunk_math() {
        let c = CHUNK_BYTES as u64;
        assert_eq!(chunk_count(1), 1);
        assert_eq!(chunk_count(c), 1);
        assert_eq!(chunk_count(c + 1), 2);
        assert_eq!(chunk_range(c + 1, 0), Some((0, CHUNK_BYTES)));
        assert_eq!(chunk_range(c + 1, 1), Some((c, 1)));
        assert_eq!(chunk_range(c + 1, 2), None);
        assert_eq!(chunk_count(MAX_FILE_BYTES), 1600);
    }

    #[test]
    fn names_are_made_safe() {
        assert_eq!(safe_name("../../etc/passwd"), "passwd");
        assert_eq!(safe_name("C:\\Users\\x\\a.pdf"), "a.pdf");
        assert_eq!(safe_name(".hidden"), "hidden");
        assert_eq!(safe_name("a\u{0}b?.txt"), "a_b_.txt");
        assert_eq!(safe_name("  "), "file");
        let long = format!("{}.mp4", "x".repeat(300));
        let s = safe_name(&long);
        assert!(s.chars().count() <= 120 && s.ends_with(".mp4"));
    }

    #[test]
    fn secret_files_are_refused() {
        for p in [
            "/Users/someone/.ssh/id_rsa",
            "/Users/someone/project/.env",
            "/Users/someone/project/.env.local",
            "/Users/someone/certs/server.pem",
            "/Users/someone/.aws/credentials",
            "/Users/someone/.even/pager-secrets.json",
            "/Users/someone/.even/telegram.json",
            "/Users/someone/Library/Keychains/login.keychain-db",
        ] {
            assert!(looks_secret(Path::new(p)), "{p}");
        }
        for p in ["/Users/someone/Movies/cut.mp4", "/Users/someone/.even/ea/scratch/brief.pdf", "/tmp/env.txt"] {
            assert!(!looks_secret(Path::new(p)), "{p}");
        }
    }

    #[test]
    fn requested_accepts_strings_and_objects() {
        let v = json!({ "files": ["/a.pdf", { "path": "/b.mp4", "name": "Cut.mp4" }, ""], "file": "/c.png" });
        let r = requested(&v);
        assert_eq!(
            r,
            vec![
                ("/a.pdf".to_string(), None),
                ("/b.mp4".to_string(), Some("Cut.mp4".to_string())),
                ("/c.png".to_string(), None)
            ]
        );
    }

    #[test]
    fn validation_limits() {
        let root = tmp_root("val");
        let ok = write(&root, "ok.txt", b"hello");
        assert!(validate(&ok).is_ok());
        let empty = write(&root, "empty.txt", b"");
        assert!(validate(&empty).unwrap_err().contains("empty"));
        assert!(validate(&root.join("missing.pdf").to_string_lossy()).unwrap_err().contains("not found"));
        assert!(validate("relative/file.txt").unwrap_err().contains("absolute"));
        assert!(validate(&root.to_string_lossy()).unwrap_err().contains("not a file"));
        // Over the per-file limit, without writing 100 MB: a sparse file.
        let big = root.join("big.mp4");
        let f = std::fs::File::create(&big).unwrap();
        f.set_len(MAX_FILE_BYTES + 1).unwrap();
        assert!(validate(&big.to_string_lossy()).unwrap_err().contains("limit"));
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn add_copies_hashes_and_sweeps() {
        let root = tmp_root("add");
        let src = tmp_root("src");
        let a = write(&src, "clip.mp4", &vec![7u8; CHUNK_BYTES + 10]);
        let b = write(&src, "note.txt", b"plain");
        let store = Store::at(root.clone());
        let got = store.add(&[(a.clone(), None), (b, Some("Notes.txt".into()))], 1_000).unwrap();
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].kind, "video");
        assert_eq!(got[0].chunks(), 2);
        assert_eq!(got[1].name, "Notes.txt");
        assert!(valid_id(&got[0].id));
        assert_eq!(got[0].expires_ms, 1_000 + DEFAULT_RETENTION_DAYS * 86_400_000);
        // The copy survives the original.
        std::fs::remove_file(&a).unwrap();
        let kept = store.live(&got[0].id, 2_000).unwrap();
        assert_eq!(read_chunk(&kept, 1).unwrap(), vec![7u8; 10]);
        assert!(read_chunk(&kept, 2).is_err());
        // sha256 of the copy.
        use sha2::{Digest, Sha256};
        let h: String = Sha256::digest(vec![7u8; CHUNK_BYTES + 10]).iter().map(|x| format!("{x:02x}")).collect();
        assert_eq!(kept.sha256, h);
        // A copy someone changed is not sent as if it were the file.
        assert_eq!(read_kept(&kept).unwrap().len(), CHUNK_BYTES + 10);
        std::fs::write(&kept.stored, b"other").unwrap();
        assert!(read_kept(&kept).is_err());
        // Sharing.
        store.mark(&[got[0].id.clone()], &["p1".into()], false).unwrap();
        assert_eq!(store.get(&got[0].id).unwrap().shared, vec!["p1".to_string()]);
        // Expiry drops the index entry and the folder.
        let later = got[0].expires_ms + 1;
        assert!(store.live(&got[0].id, later).is_none());
        assert_eq!(store.sweep(later).unwrap(), 2);
        assert!(store.list().is_empty());
        assert!(!root.join("attachments").join(&got[0].id).exists());
        let _ = std::fs::remove_dir_all(root);
        let _ = std::fs::remove_dir_all(src);
    }

    #[test]
    fn add_is_all_or_nothing() {
        let root = tmp_root("aon");
        let src = tmp_root("aon-src");
        let good = write(&src, "a.pdf", b"%PDF-1.4");
        let store = Store::at(root.clone());
        let err = store.add(&[(good.clone(), None), ("/nope/missing.pdf".into(), None)], 0).unwrap_err();
        assert!(err.contains("not found"));
        assert!(store.list().is_empty());
        let many: Vec<_> = (0..=MAX_FILES).map(|_| (good.clone(), None)).collect();
        assert!(store.add(&many, 0).unwrap_err().contains("at most"));
        let _ = std::fs::remove_dir_all(root);
        let _ = std::fs::remove_dir_all(src);
    }

    #[test]
    fn retention_is_configurable() {
        let root = tmp_root("ret");
        std::fs::write(root.join(INDEX), r#"{"retentionDays": 2, "files": []}"#).unwrap();
        assert_eq!(Store::at(root.clone()).retention_ms(), 2 * 86_400_000);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn marker_round_trip() {
        let a = Attachment {
            id: "0123456789abcdef0123456789abcdef".into(),
            name: "cut.mp4".into(),
            mime: "video/mp4".into(),
            kind: "video".into(),
            size: 42,
            ..Default::default()
        };
        let text = format!("Attached cut.mp4.\n{}", marker_line(&[a]));
        let got = parse_marker(&text);
        assert_eq!(got.len(), 1);
        assert_eq!(got[0]["name"], "cut.mp4");
        assert!(got[0].get("stored").is_none());
        assert!(parse_marker("even-attachments: [{\"id\":\"../x\"}]").is_empty());
        assert!(parse_marker("nothing here").is_empty());
    }

    #[test]
    fn small_web_images_are_their_own_preview() {
        let root = tmp_root("thumb");
        let src = tmp_root("thumb-src");
        let p = write(&src, "dot.png", &[0x89, b'P', b'N', b'G', 1, 2, 3]);
        let store = Store::at(root.clone());
        let a = store.add(&[(p, None)], 0).unwrap().remove(0);
        let (bytes, mime) = store.thumbnail(&a).unwrap();
        assert_eq!(mime, "image/png");
        assert_eq!(bytes.len(), 7);
        let _ = std::fs::remove_dir_all(root);
        let _ = std::fs::remove_dir_all(src);
    }
}
