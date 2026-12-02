//! Companies the user runs. Each can have its own browser Space (logins), a
//! project folder, email addresses and domains, and a memory scope (its id).
//! `match_message` attributes an email or link to a company deterministically:
//! exact address, then domain, then the company's name in the subject.

use super::{now_ms, read_json, slug, store_lock, write_json};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

const FILE: &str = "companies.json";

#[derive(Clone, Debug, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct Company {
    pub id: String,
    pub name: String,
    pub description: String,
    pub domains: Vec<String>,
    pub emails: Vec<String>,
    /// Name of the browser Space that holds this company's logins.
    pub space: String,
    /// Project folder.
    pub folder: String,
    pub created_ms: i64,
}

#[derive(Default, Serialize, Deserialize)]
struct Store {
    #[serde(default)]
    companies: Vec<Company>,
}

pub fn list() -> Vec<Company> {
    read_json::<Store>(FILE).companies
}

fn strs(v: &Value, k: &str) -> Option<Vec<String>> {
    v.get(k).and_then(|x| x.as_array()).map(|a| {
        a.iter()
            .filter_map(|s| s.as_str())
            .map(|s| s.trim().trim_start_matches('@').to_lowercase())
            .filter(|s| !s.is_empty())
            .collect()
    })
}

fn expand_home(p: &str) -> String {
    if let Some(rest) = p.strip_prefix("~/") {
        return super::home().join(rest).display().to_string();
    }
    p.to_string()
}

pub fn add(v: &Value) -> Result<Company, String> {
    let name = v.get("name").and_then(|x| x.as_str()).unwrap_or("").trim().to_string();
    if name.is_empty() {
        return Err("a company needs a name".into());
    }
    let id = v
        .get("id")
        .and_then(|x| x.as_str())
        .map(slug)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| slug(&name));
    // Every company gets a folder; ~/Companies/<Name> unless one was given.
    let folder = v
        .get("folder")
        .and_then(|x| x.as_str())
        .filter(|s| !s.trim().is_empty())
        .map(expand_home)
        .unwrap_or_else(|| super::home().join("Companies").join(name.replace(['/', '\\'], "-")).display().to_string());
    if !folder.is_empty() && v.get("createFolder").and_then(|x| x.as_bool()).unwrap_or(true) {
        std::fs::create_dir_all(&folder).map_err(|e| format!("could not create {folder}: {e}"))?;
    }
    let c = Company {
        id: id.clone(),
        description: v.get("description").and_then(|x| x.as_str()).unwrap_or("").to_string(),
        domains: strs(v, "domains").unwrap_or_default(),
        emails: strs(v, "emails").unwrap_or_default(),
        space: v
            .get("space")
            .and_then(|x| x.as_str())
            .map(|s| s.to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| name.clone()),
        folder,
        name,
        created_ms: now_ms(),
    };
    let _g = store_lock();
    let mut s: Store = read_json(FILE);
    if s.companies.iter().any(|x| x.id == id) {
        return Err(format!("a company with id '{id}' already exists; update it instead"));
    }
    s.companies.push(c.clone());
    write_json(FILE, &s)?;
    Ok(c)
}

pub fn update(id: &str, v: &Value) -> Result<Company, String> {
    let _g = store_lock();
    let mut s: Store = read_json(FILE);
    let c = s.companies.iter_mut().find(|c| c.id == id).ok_or("no such company")?;
    if let Some(x) = v.get("name").and_then(|x| x.as_str()) {
        c.name = x.trim().to_string();
    }
    if let Some(x) = v.get("description").and_then(|x| x.as_str()) {
        c.description = x.to_string();
    }
    if let Some(x) = strs(v, "domains") {
        c.domains = x;
    }
    if let Some(x) = strs(v, "emails") {
        c.emails = x;
    }
    if let Some(x) = v.get("space").and_then(|x| x.as_str()) {
        c.space = x.to_string();
    }
    if let Some(x) = v.get("folder").and_then(|x| x.as_str()) {
        c.folder = expand_home(x);
        if !c.folder.is_empty() {
            std::fs::create_dir_all(&c.folder).map_err(|e| format!("could not create {}: {e}", c.folder))?;
        }
    }
    let out = c.clone();
    write_json(FILE, &s)?;
    Ok(out)
}

pub fn remove(id: &str) -> Result<(), String> {
    let _g = store_lock();
    let mut s: Store = read_json(FILE);
    let n = s.companies.len();
    s.companies.retain(|c| c.id != id);
    if s.companies.len() == n {
        return Err("no such company".into());
    }
    write_json(FILE, &s)
}

fn addresses(v: &Value) -> Vec<String> {
    let mut out = Vec::new();
    for k in ["from", "to", "cc", "replyTo"] {
        let raw = match v.get(k) {
            Some(Value::String(s)) => vec![s.clone()],
            Some(Value::Array(a)) => a.iter().filter_map(|x| x.as_str().map(String::from)).collect(),
            _ => vec![],
        };
        for r in raw {
            for part in r.split([',', ';']) {
                // "Name <a@b.com>" or a bare address.
                let p = part.trim();
                let addr = match (p.rfind('<'), p.rfind('>')) {
                    (Some(a), Some(b)) if b > a => &p[a + 1..b],
                    _ => p,
                };
                let addr = addr.trim().to_lowercase();
                if addr.contains('@') {
                    out.push(addr);
                }
            }
        }
    }
    out
}

fn host_of(url: &str) -> Option<String> {
    let rest = url.split("://").nth(1).unwrap_or(url);
    let host = rest.split(['/', '?', '#']).next()?.split('@').last()?.split(':').next()?;
    (!host.is_empty()).then(|| host.to_lowercase())
}

fn domain_matches(host: &str, domain: &str) -> bool {
    host == domain || host.ends_with(&format!(".{domain}"))
}

/// Which company an email or link belongs to: `{company, name, reason}` or null.
pub fn match_message(v: &Value) -> Value {
    match_in(&list(), v)
}

pub(crate) fn match_in(comps: &[Company], v: &Value) -> Value {
    let addrs = addresses(v);
    // 1. An exact company address (the user's own mailbox at that company).
    for c in comps {
        if let Some(a) = addrs.iter().find(|a| c.emails.iter().any(|e| e == *a)) {
            return json!({ "company": c.id, "name": c.name, "reason": format!("address {a}") });
        }
    }
    // 2. A company domain on any address, or the link's host.
    let mut hosts: Vec<String> = addrs.iter().filter_map(|a| a.split('@').nth(1).map(String::from)).collect();
    if let Some(u) = v.get("url").and_then(|x| x.as_str()) {
        if let Some(h) = host_of(u) {
            hosts.push(h);
        }
    }
    for c in comps {
        for h in &hosts {
            if let Some(d) = c.domains.iter().find(|d| domain_matches(h, d)) {
                return json!({ "company": c.id, "name": c.name, "reason": format!("domain {d}") });
            }
        }
    }
    // 3. The company's name in the subject or text.
    let text = format!(
        "{} {}",
        v.get("subject").and_then(|x| x.as_str()).unwrap_or(""),
        v.get("text").and_then(|x| x.as_str()).unwrap_or("")
    )
    .to_lowercase();
    let words: Vec<&str> = text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    for c in comps {
        let name = c.name.to_lowercase();
        let nw: Vec<&str> = name.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
        if !nw.is_empty() && words.windows(nw.len()).any(|w| w == nw.as_slice()) {
            return json!({ "company": c.id, "name": c.name, "reason": "named in the message" });
        }
    }
    Value::Null
}

/// The company a chat message is about, if it names exactly one.
///
/// Case-sensitive: in chat, a company called "Even" must not claim every
/// sentence that says "even if". Domains still match in any case.
pub fn detect_scope(message: &str, comps: &[Company]) -> Option<String> {
    let words: Vec<&str> = message.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    let lower = message.to_lowercase();
    let hits: Vec<&Company> = comps
        .iter()
        .filter(|c| {
            let nw: Vec<&str> = c.name.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
            (!nw.is_empty() && words.windows(nw.len()).any(|w| w == nw.as_slice()))
                || c.domains.iter().any(|d| lower.contains(d.as_str()))
        })
        .collect();
    (hits.len() == 1).then(|| hits[0].id.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn comps() -> Vec<Company> {
        vec![
            Company {
                id: "even".into(),
                name: "Even".into(),
                domains: vec!["even.dev".into()],
                emails: vec!["amos@even.dev".into()],
                ..Default::default()
            },
            Company {
                id: "tidewell".into(),
                name: "Tidewell".into(),
                domains: vec!["tidewell.example".into(), "tidewell-water.example".into()],
                ..Default::default()
            },
        ]
    }

    #[test]
    fn exact_address_wins() {
        let m = match_in(&comps(), &json!({ "from": "Sara <sara@client.com>", "to": "amos@even.dev" }));
        assert_eq!(m["company"], "even");
    }

    #[test]
    fn domain_and_subdomain() {
        let m = match_in(&comps(), &json!({ "from": "ops@swap.tidewell-water.example" }));
        assert_eq!(m["company"], "tidewell");
        let m = match_in(&comps(), &json!({ "url": "https://dash.even.dev/x" }));
        assert_eq!(m["company"], "even");
        // A look-alike domain does not match.
        let m = match_in(&comps(), &json!({ "from": "x@noteven.dev" }));
        assert!(m.is_null());
    }

    #[test]
    fn name_in_subject() {
        let m = match_in(&comps(), &json!({ "from": "x@gmail.com", "subject": "Tidewell kiosk invoice" }));
        assert_eq!(m["company"], "tidewell");
        assert!(match_in(&comps(), &json!({ "subject": "eventually" })).is_null());
    }
}
