//! Permanent favicon resolver.
//!
//! Favicon services (e.g. Google s2) silently return a blank globe for sites they
//! haven't indexed, so favicons "fail" for plenty of real sites. The only thing
//! that ALWAYS works is what a real browser does: fetch the site itself, read its
//! declared `<link rel="icon">` / apple-touch-icon, fall back to `/favicon.ico`,
//! and use the actual bytes. The backend can do this without the CORS limits the
//! webview has. We return a `data:` URL (so the UI never makes a second request)
//! and cache it on disk under `~/.even/favicons`, so it's instant + permanent.

use std::io::Read;
use std::path::PathBuf;
use std::time::Duration;

const UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 \
                  (KHTML, like Gecko) Chrome/124.0 Safari/537.36";
const PAGE_CAP: u64 = 512 * 1024; // only need the <head>
const ICON_CAP: u64 = 512 * 1024;

fn parsed(url: &str) -> Option<(String, String)> {
    // Returns (origin "scheme://host[:port]", host) for an http(s) URL.
    let url = if url.contains("://") { url.to_string() } else { format!("https://{url}") };
    let rest = url.splitn(2, "://").nth(1)?;
    let scheme = url.split("://").next()?;
    if scheme != "http" && scheme != "https" {
        return None;
    }
    let authority = rest.split(['/', '?', '#']).next()?;
    let host = authority.split('@').next_back()?; // strip any userinfo
    if host.is_empty() {
        return None;
    }
    Some((format!("{scheme}://{authority}"), host.to_string()))
}

// ---------- tiny HTML attr scan ----------

/// Case-insensitive attribute value from a single tag string (quoted or bare).
fn attr(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let mut from = 0;
    while let Some(rel) = lower[from..].find(name) {
        let at = from + rel;
        let before_ok = at == 0 || lower.as_bytes()[at - 1].is_ascii_whitespace();
        let mut j = at + name.len();
        while j < tag.len() && tag.as_bytes()[j].is_ascii_whitespace() {
            j += 1;
        }
        if before_ok && j < tag.len() && tag.as_bytes()[j] == b'=' {
            j += 1;
            while j < tag.len() && tag.as_bytes()[j].is_ascii_whitespace() {
                j += 1;
            }
            if j >= tag.len() {
                return None;
            }
            let q = tag.as_bytes()[j];
            if q == b'"' || q == b'\'' {
                let inner = &tag[j + 1..];
                let end = inner.find(q as char)?;
                return Some(inner[..end].to_string());
            }
            let inner = &tag[j..];
            let end = inner.find(|c: char| c.is_whitespace() || c == '>').unwrap_or(inner.len());
            return Some(inner[..end].to_string());
        }
        from = at + name.len();
    }
    None
}

/// Declared icon hrefs from a page's HTML, best-first: a plain `rel="icon"` wins
/// over apple-touch / fluid icons; mask-icons (monochrome pinned-tab glyphs) are
/// skipped. Stable within a priority so the site's own order breaks ties.
fn icon_hrefs(html: &str) -> Vec<String> {
    let lower = html.to_ascii_lowercase();
    let mut scored: Vec<(u8, usize, String)> = Vec::new();
    let mut i = 0;
    let mut order = 0usize;
    while let Some(off) = lower[i..].find("<link") {
        let start = i + off;
        let end = lower[start..].find('>').map(|e| start + e + 1).unwrap_or(html.len());
        let tag = &html[start..end];
        if let Some(rel) = attr(tag, "rel") {
            let rl = rel.to_ascii_lowercase();
            if rl.contains("icon") && !rl.contains("mask-icon") {
                if let Some(href) = attr(tag, "href") {
                    let href = href.trim();
                    if !href.is_empty() {
                        let pri = if rl.contains("apple-touch") {
                            2
                        } else if rl.contains("fluid") {
                            3
                        } else {
                            1
                        };
                        scored.push((pri, order, href.to_string()));
                        order += 1;
                    }
                }
            }
        }
        i = end;
    }
    scored.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.cmp(&b.1)));
    scored.into_iter().map(|(_, _, h)| h).collect()
}

/// Resolve a possibly-relative href against the page url + origin.
fn resolve(page_url: &str, origin: &str, href: &str) -> Option<String> {
    let h = href.trim();
    if h.starts_with("//") {
        let scheme = origin.split("://").next()?;
        Some(format!("{scheme}:{h}"))
    } else if h.starts_with("http://") || h.starts_with("https://") {
        Some(h.to_string())
    } else if h.starts_with('/') {
        Some(format!("{origin}{h}"))
    } else if let Some(data) = h.strip_prefix("data:") {
        Some(format!("data:{data}")) // inline icon — pass through
    } else {
        // Relative to the page's directory WITHIN the origin (the only slashes in
        // a bare origin are in "://", so compute the dir from the path part).
        let after = page_url.strip_prefix(origin).unwrap_or("");
        let path = after.split(['?', '#']).next().unwrap_or("");
        let dir = match path.rfind('/') {
            Some(idx) => &path[..idx],
            None => "",
        };
        Some(format!("{origin}{dir}/{h}"))
    }
}

// ---------- http + image ----------

fn get(url: &str, cap: u64) -> Option<(String, Vec<u8>)> {
    let resp = ureq::builder()
        .timeout(Duration::from_secs(6))
        .redirects(5)
        .build()
        .get(url)
        .set("User-Agent", UA)
        .set("Accept", "*/*")
        .call()
        .ok()?;
    let ct = resp.header("Content-Type").unwrap_or("").to_string();
    let mut buf = Vec::new();
    resp.into_reader().take(cap).read_to_end(&mut buf).ok()?;
    Some((ct, buf))
}

fn looks_like_image(ct: &str, b: &[u8]) -> bool {
    // A real favicon is never this tiny — guards against empty / placeholder
    // bodies that still come back with an image content-type.
    if b.len() < 64 {
        return false;
    }
    if ct.to_ascii_lowercase().contains("image/") {
        return true;
    }
    b.starts_with(&[0x89, b'P', b'N', b'G'])              // png
        || b.starts_with(&[0x00, 0x00, 0x01, 0x00])       // ico
        || b.starts_with(&[0x47, 0x49, 0x46])             // gif
        || b.starts_with(&[0xFF, 0xD8, 0xFF])             // jpeg
        || b.starts_with(b"RIFF")                          // webp
        || {
            let head = String::from_utf8_lossy(&b[..b.len().min(256)]).to_ascii_lowercase();
            head.contains("<svg")
        }
}

fn mime(ct: &str, b: &[u8]) -> &'static str {
    let c = ct.to_ascii_lowercase();
    if c.contains("png") || b.starts_with(&[0x89, b'P', b'N', b'G']) {
        "image/png"
    } else if c.contains("svg") || String::from_utf8_lossy(&b[..b.len().min(256)]).contains("<svg") {
        "image/svg+xml"
    } else if c.contains("jpeg") || c.contains("jpg") || b.starts_with(&[0xFF, 0xD8, 0xFF]) {
        "image/jpeg"
    } else if c.contains("gif") {
        "image/gif"
    } else if c.contains("webp") {
        "image/webp"
    } else {
        "image/x-icon"
    }
}

fn b64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let b0 = c[0];
        let b1 = *c.get(1).unwrap_or(&0);
        let b2 = *c.get(2).unwrap_or(&0);
        out.push(T[(b0 >> 2) as usize] as char);
        out.push(T[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
        out.push(if c.len() > 1 { T[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char } else { '=' });
        out.push(if c.len() > 2 { T[(b2 & 0x3f) as usize] as char } else { '=' });
    }
    out
}

fn data_url(ct: &str, b: &[u8]) -> String {
    format!("data:{};base64,{}", mime(ct, b), b64(b))
}

// ---------- disk cache ----------

fn cache_path(host: &str) -> Option<PathBuf> {
    let home = crate::home_var().ok()?;
    let dir = PathBuf::from(home).join(".even").join("favicons");
    let _ = std::fs::create_dir_all(&dir);
    let safe: String = host.chars().map(|c| if c.is_ascii_alphanumeric() || c == '.' || c == '-' { c } else { '_' }).collect();
    Some(dir.join(safe))
}

/// `Some(None)` = cached "this site has no favicon"; `None` = not cached yet.
fn read_cache(host: &str) -> Option<Option<String>> {
    let p = cache_path(host)?;
    let s = std::fs::read_to_string(&p).ok()?;
    if s == "none" {
        Some(None)
    } else if s.starts_with("data:") && is_valid_data_icon(&s) {
        Some(Some(s))
    } else {
        // Unknown / poisoned entry (e.g. an old empty placeholder) → re-resolve.
        None
    }
}

fn write_cache(host: &str, val: &Option<String>) {
    if let Some(p) = cache_path(host) {
        let _ = std::fs::write(&p, val.as_deref().unwrap_or("none"));
    }
}

fn resolve_favicon(url: &str) -> Option<String> {
    let (origin, _host) = parsed(url)?;

    // Candidates, best-first: the page's declared icons, then conventional paths.
    let mut candidates: Vec<String> = Vec::new();
    if let Some((ct, body)) = get(url, PAGE_CAP) {
        if ct.to_ascii_lowercase().contains("html") || body.first() == Some(&b'<') {
            let html = String::from_utf8_lossy(&body);
            for href in icon_hrefs(&html) {
                if let Some(abs) = resolve(url, &origin, &href) {
                    candidates.push(abs);
                }
            }
        }
    }
    candidates.push(format!("{origin}/favicon.ico"));
    candidates.push(format!("{origin}/apple-touch-icon.png"));

    let mut seen = std::collections::HashSet::new();
    for c in candidates {
        if !seen.insert(c.clone()) {
            continue;
        }
        if c.starts_with("data:") {
            // Inline icon — accept only a real image data URI, not the empty
            // `data:;base64,=` placeholder SPAs ship and fill in later via JS.
            if is_valid_data_icon(&c) {
                return Some(c);
            }
            continue;
        }
        if let Some((ct, bytes)) = get(&c, ICON_CAP) {
            if looks_like_image(&ct, &bytes) {
                return Some(data_url(&ct, &bytes));
            }
        }
    }
    None
}

/// A `data:` href is a usable icon only if it's an image type with real payload.
fn is_valid_data_icon(s: &str) -> bool {
    s.to_ascii_lowercase().starts_with("data:image/")
        && s.split_once(',').map(|(_, p)| p.trim().len() >= 32).unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    #[ignore] // network; run with: cargo test --lib -- --ignored live_resolve --nocapture
    fn live_resolve() {
        for url in ["https://news.ycombinator.com", "https://github.com", "https://stripe.com"] {
            let r = resolve_favicon(url);
            let head = r.as_deref().map(|s| &s[..s.len().min(48)]).unwrap_or("NONE");
            println!("{url} -> {head}");
            assert!(r.is_some(), "no favicon resolved for {url}");
        }
    }
}

/// Resolve a URL's favicon to a `data:` URL (cached on disk). `None` if the site
/// has no usable favicon. Runs off the async runtime so the blocking fetch never
/// stalls the UI.
#[tauri::command]
pub async fn favicon(url: String) -> Option<String> {
    tauri::async_runtime::spawn_blocking(move || {
        let Some((_, host)) = parsed(&url) else {
            return None;
        };
        if let Some(cached) = read_cache(&host) {
            return cached;
        }
        let res = resolve_favicon(&url);
        write_cache(&host, &res);
        res
    })
    .await
    .ok()
    .flatten()
}
