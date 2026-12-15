//! One Even Connect request, made by Even itself.
//!
//! This used to run the Connect runtime's JavaScript in whatever `node` came
//! first on the PATH, with the key on its stdin. Any program can put a `node`
//! there, so the request is now built and sent here: no other program gets a
//! stored key, and no Node.js is needed for it.
//!
//! The rules are the runtime's (`buildRequest`, `applyAuth`, `fetchSafely`,
//! `mergeHooks` in even-connect.mjs, and signers.mjs). The runtime still has
//! them for keys in an agent's own environment. `the_requests_are_the_runtimes`
//! below compares the two for every tool of every built-in connector.

use std::collections::BTreeMap;
use std::io::Read;
use std::time::Duration;

use hmac::{Hmac, Mac};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256, Sha384};
use tauri::Url;
use zeroize::Zeroizing;

/// What an agent gets of one answer.
const MAX_TEXT: usize = 40_000;
/// What Even reads of one answer.
const MAX_READ: u64 = 16 * 1024 * 1024;
const CALL_WAIT: Duration = Duration::from_secs(110);
const POLL_WAIT: Duration = Duration::from_secs(60);

pub(super) type Values = BTreeMap<String, Zeroizing<String>>;

/// Where the stored values may go.
pub(super) enum Hosts {
    /// Exactly these, as `host` or `host:port`.
    Only(Vec<String>),
    /// One of Even's own signed connectors, which picks a regional host of its
    /// own service.
    Service(Vec<String>, &'static str),
}

impl Hosts {
    /// The hosts for a connector whose address was cleared.
    pub(super) fn of(m: &Value, builtin: bool, cleared: &str) -> Hosts {
        let only = vec![cleared.to_string()];
        match m["auth"]["signer"].as_str().filter(|_| builtin && m["auth"]["kind"] == "signed") {
            Some("signPusher") => Hosts::Service(only, ".pusher.com"),
            Some("signPinecone") => Hosts::Service(only, ".pinecone.io"),
            Some("signTuya") => Hosts::Service(TUYA.iter().map(|(_, h)| h.to_string()).chain(only).collect(), ""),
            _ => Hosts::Only(only),
        }
    }

    fn check(&self, u: &Url) -> Result<(), String> {
        let at = host_port(u);
        let ok = match self {
            Hosts::Only(l) => l.contains(&at),
            Hosts::Service(l, end) => l.contains(&at) || (u.scheme() == "https" && !end.is_empty() && at.ends_with(end)),
        };
        let (Hosts::Only(l) | Hosts::Service(l, _)) = self;
        if ok { Ok(()) } else { Err(format!("refused: this call would go to {at}, not {}", l.join(" or "))) }
    }
}

fn local(u: &Url) -> bool {
    matches!(u.host_str(), Some("127.0.0.1" | "localhost"))
}

fn allowed_base(base: &str) -> Option<Url> {
    Url::parse(base).ok().filter(|u| u.scheme() == "https" || (local(u) && u.scheme() == "http"))
}

fn host_port(u: &Url) -> String {
    let h = u.host_str().unwrap_or_default().to_ascii_lowercase();
    u.port().map(|p| format!("{h}:{p}")).unwrap_or(h)
}

// ---------------------------------------------------------------- JavaScript's ways of writing values

/// `String(v)`.
fn text(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => number(n),
        Value::Array(a) => a.iter().map(|x| if x.is_null() { String::new() } else { text(x) }).collect::<Vec<_>>().join(","),
        Value::Object(_) => "[object Object]".into(),
    }
}

fn number(n: &serde_json::Number) -> String {
    match n.as_f64() {
        Some(f) if !n.is_i64() && !n.is_u64() => format!("{f}"),
        _ => n.to_string(),
    }
}

/// 1.0 is 1 in JavaScript.
fn whole_numbers(v: &Value) -> Value {
    match v {
        Value::Number(n) if n.is_f64() => match n.as_f64() {
            Some(f) if f.fract() == 0.0 && f.abs() < 9e15 => json!(f as i64),
            _ => v.clone(),
        },
        Value::Array(a) => a.iter().map(whole_numbers).collect(),
        Value::Object(o) => o.iter().map(|(k, v)| (k.clone(), whole_numbers(v))).collect::<Map<_, _>>().into(),
        _ => v.clone(),
    }
}

/// `encodeURIComponent`.
fn component(s: &str) -> String {
    s.bytes()
        .map(|b| match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')' => (b as char).to_string(),
            _ => format!("%{b:02X}"),
        })
        .collect()
}

/// `url.searchParams.set(k, v)`.
fn set_query(u: &mut Url, key: &str, value: &str) {
    let mut all: Vec<(String, String)> = u.query_pairs().into_owned().collect();
    match all.iter().position(|(k, _)| k == key) {
        Some(i) => {
            all[i].1 = value.to_string();
            let mut n = 0;
            all.retain(|(k, _)| {
                n += 1;
                k != key || n == i + 1
            });
        }
        None => all.push((key.into(), value.into())),
    }
    u.query_pairs_mut().clear().extend_pairs(all);
}

fn form(body: &Map<String, Value>) -> String {
    let mut s = tauri::Url::parse("http://x/").expect("a fixed address");
    s.query_pairs_mut().extend_pairs(body.iter().map(|(k, v)| (k.as_str(), text(v))));
    s.query().unwrap_or_default().to_string()
}

// ---------------------------------------------------------------- the request

/// Where one credential goes.
struct Cred {
    secret: String,
    at: String,
    header: String,
    query: String,
    body: Option<String>,
    token: Option<String>,
    format: String,
}

impl Cred {
    fn read(c: &Value) -> Cred {
        let s = |k: &str| c[k].as_str().filter(|s| !s.is_empty()).map(String::from);
        Cred {
            secret: s("secret").unwrap_or_default(),
            at: s("in").unwrap_or_else(|| "header".into()),
            header: s("header").unwrap_or_else(|| "Authorization".into()),
            query: s("query").unwrap_or_else(|| "key".into()),
            body: s("body"),
            token: s("path_token"),
            format: s("format").unwrap_or_else(|| "{secret}".into()),
        }
    }
    fn render(&self, v: &str) -> String {
        self.format.replace("{secret}", v)
    }
}

fn creds(m: &Value) -> Vec<Cred> {
    let a = &m["auth"];
    match a["credentials"].as_array().filter(|_| matches!(a["kind"].as_str(), Some("multi" | "signed"))) {
        Some(l) => l.iter().map(Cred::read).collect(),
        None => vec![Cred::read(a)],
    }
}

struct Req {
    method: String,
    url: Url,
    /// By lower-case name, so one header is never sent twice.
    headers: BTreeMap<String, (String, String)>,
    body: Option<String>,
}

impl Req {
    fn header(&mut self, name: &str, value: impl Into<String>) {
        self.headers.insert(name.to_ascii_lowercase(), (name.into(), value.into()));
    }
}

/// Everything about one connector's call that does not depend on the tool.
pub(super) struct Call<'a> {
    pub manifest: &'a Value,
    /// Unsuffixed name to value, settings included.
    pub values: &'a Values,
    pub hosts: Hosts,
}

impl Call<'_> {
    fn value(&self, name: &str) -> Option<&str> {
        self.values.get(name).map(|v| v.as_str()).filter(|v| !v.is_empty())
    }

    fn base(&self) -> Result<String, String> {
        let m = self.manifest;
        let base = match m["base_url_secret"].as_str() {
            Some(n) => self.value(n).unwrap_or_default(),
            None => m["base_url"].as_str().unwrap_or_default(),
        };
        allowed_base(base).ok_or_else(|| format!("{} instance URL must be https", self.name()))?;
        Ok(base.strip_suffix('/').unwrap_or(base).to_string())
    }

    fn name(&self) -> &str {
        self.manifest["name"].as_str().or(self.manifest["id"].as_str()).unwrap_or("the service")
    }

    /// The stored account ids and the like, by their own names.
    fn connect_params(&self) -> BTreeMap<String, String> {
        let m = self.manifest;
        m["connect_params"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|cp| cp["name"].as_str())
            .filter_map(|n| Some((n.to_string(), self.value(&super::connect::connect_param_secret_name(m, n))?.to_string())))
            .collect()
    }

    /// Put `{token}` credentials into a path.
    fn secret_path(&self, path: &str) -> String {
        let mut path = path.to_string();
        for c in creds(self.manifest).iter().filter(|c| c.at == "path") {
            if let (Some(t), Some(v)) = (&c.token, self.value(&c.secret)) {
                path = path.replace(&format!("{{{t}}}"), &component(&c.render(v)));
            }
        }
        path
    }

    fn url(&self, path: &str) -> Result<Url, String> {
        Url::parse(&format!("{}{path}", self.base()?)).map_err(|_| "the connector's address is not a URL".into())
    }

    fn headers(&self, r: &mut Req, more: &Value) {
        for h in [&self.manifest["headers"], more] {
            for (k, v) in h.as_object().into_iter().flatten() {
                r.header(k, text(v));
            }
        }
    }

    fn basic(&self) -> String {
        use base64::Engine as _;
        let main = self.manifest["auth"]["secret"].as_str().unwrap_or_default();
        let both = Zeroizing::new(format!("{}:{}", self.value(&format!("{main}_USER")).unwrap_or_default(), self.value(main).unwrap_or_default()));
        base64::engine::general_purpose::STANDARD.encode(both.as_bytes())
    }

    /// Header and query credentials.
    fn authorize(&self, r: &mut Req) {
        let a = &self.manifest["auth"];
        if a["kind"] == "basic" {
            r.header(a["header"].as_str().unwrap_or("Authorization"), format!("Basic {}", self.basic()));
            return;
        }
        for c in creds(self.manifest) {
            let Some(v) = self.value(&c.secret) else { continue };
            match c.at.as_str() {
                "header" => r.header(&c.header, c.render(v)),
                "query" => set_query(&mut r.url, &c.query, &c.render(v)),
                _ => {}
            }
        }
    }

    fn build(&self, tool: &Value, args: &Value, now_ms: i64) -> Result<Req, String> {
        let m = self.manifest;
        let method = tool["method"].as_str().filter(|x| METHODS.contains(x)).ok_or("bad method in the connector")?.to_string();
        let mut path = tool["path"].as_str().filter(|p| p.starts_with('/')).ok_or("bad path in the connector")?.to_string();
        let stored = self.connect_params();
        let required = |k: &str| tool["required"].as_array().is_some_and(|r| r.iter().any(|x| x == k));
        let (mut query, mut body) = (Vec::<(String, String)>::new(), Map::new());
        for (key, spec) in tool["params"].as_object().into_iter().flatten() {
            let value = match args.get(key) {
                // An explicit null counts as "not given", as in the runtime.
                Some(v) => v.clone(),
                None => stored.get(key).map(|s| json!(s)).unwrap_or(Value::Null),
            };
            if value.is_null() {
                if required(key) {
                    return Err(format!("missing required param {key}"));
                }
                continue;
            }
            match spec["in"].as_str().unwrap_or(if method == "GET" { "query" } else { "body" }) {
                // A "." or ".." step would reach another of the service's
                // addresses with this key.
                "path" if text(&value).split('/').any(|s| s == "." || s == "..") => return Err(format!("{key} cannot hold . or .. as a step")),
                "path" => path = path.replace(&format!("{{{key}}}"), &text(&value).split('/').map(component).collect::<Vec<_>>().join("/")),
                "query" => query.push((key.clone(), text(&value))),
                _ => match (&value, spec["spread"] == json!(true)) {
                    (Value::Object(o), true) => body.extend(o.clone()),
                    _ => {
                        body.insert(key.clone(), value);
                    }
                },
            }
        }
        let path = self.secret_path(&path);
        static LEFT: std::sync::OnceLock<regex::Regex> = std::sync::OnceLock::new();
        if LEFT.get_or_init(|| regex::Regex::new(r"(?i)\{[a-z0-9_]+\}").unwrap()).is_match(&path) {
            return Err(format!("unresolved path params in {}", self.redact(&path)));
        }
        let mut r = Req { method, url: self.url(&path)?, headers: BTreeMap::new(), body: None };
        for (k, v) in &query {
            set_query(&mut r.url, k, v);
        }
        self.headers(&mut r, &tool["headers"]);
        self.authorize(&mut r);
        let mut raw = None;
        if m["auth"]["kind"] == "signed" {
            raw = self.sign(&mut r, &mut body, &stored, now_ms)?;
        } else {
            for c in creds(m).iter().filter(|c| c.at == "body") {
                if let (Some(b), Some(v)) = (&c.body, self.value(&c.secret)) {
                    body.insert(b.clone(), json!(c.render(v)));
                }
            }
        }
        if !body.is_empty() {
            if r.method == "GET" {
                return Err("this tool sends a body with GET, which Even does not do".into());
            }
            if tool["body"] == "form" {
                r.header("Content-Type", "application/x-www-form-urlencoded");
                r.body = Some(form(&body));
            } else {
                r.header("Content-Type", "application/json");
                r.body = Some(whole_numbers(&Value::Object(body)).to_string());
            }
        }
        if raw.is_some() {
            r.body = raw;
        }
        Ok(r)
    }

    // ------------------------------------------------------------ signers

    fn need(&self, name: &str) -> Result<&str, String> {
        self.value(name).ok_or_else(|| format!("{}: {name} required", self.name()))
    }

    /// Sign with the connector's named signer. `Some`: the exact body to send.
    fn sign(&self, r: &mut Req, body: &mut Map<String, Value>, stored: &BTreeMap<String, String>, now_ms: i64) -> Result<Option<String>, String> {
        let written = |b: &Map<String, Value>| (!b.is_empty()).then(|| whole_numbers(&Value::Object(b.clone())).to_string());
        match self.manifest["auth"]["signer"].as_str().unwrap_or_default() {
            // https://pusher.com/docs/channels/library_auth_reference/rest-api/
            "signPusher" => {
                let (key, secret) = (self.need("PUSHER_KEY")?, self.need("PUSHER_SECRET")?);
                let cluster = stored.get("cluster").map(String::as_str).unwrap_or("us2");
                set_host(&mut r.url, &format!("api-{cluster}.pusher.com"), cluster)?;
                let body = written(body);
                set_query(&mut r.url, "auth_key", key);
                set_query(&mut r.url, "auth_timestamp", &(now_ms / 1000).to_string());
                set_query(&mut r.url, "auth_version", "1.0");
                if let Some(b) = &body {
                    set_query(&mut r.url, "body_md5", &hex::encode(md5::Md5::digest(b.as_bytes())));
                }
                let mut q: Vec<(String, String)> = r.url.query_pairs().into_owned().filter(|(k, _)| k != "auth_signature").collect();
                q.sort();
                let q = q.iter().map(|(k, v)| format!("{}={}", component(k), component(v))).collect::<Vec<_>>().join("&");
                let sig = hmac_256(secret, &format!("{}\n{}\n{q}", r.method, r.url.path()));
                set_query(&mut r.url, "auth_signature", &sig);
                Ok(body)
            }
            "signTransloadit" => {
                let (key, secret) = (self.need("TRANSLOADIT_KEY")?, self.need("TRANSLOADIT_SECRET")?);
                let at = time::OffsetDateTime::from_unix_timestamp(now_ms / 1000 + 300).map_err(|e| e.to_string())?;
                let expires = format!("{:04}-{:02}-{:02}T{:02}:{:02}:{:02}Z", at.year(), u8::from(at.month()), at.day(), at.hour(), at.minute(), at.second());
                let mut params = Map::new();
                params.insert("auth".into(), json!({ "key": key, "expires": expires }));
                params.extend(std::mem::take(body));
                let params = whole_numbers(&Value::Object(params)).to_string();
                let mut mac = Hmac::<Sha384>::new_from_slice(secret.as_bytes()).map_err(|e| e.to_string())?;
                mac.update(params.as_bytes());
                body.insert("signature".into(), json!(format!("sha384:{}", hex::encode(mac.finalize().into_bytes()))));
                body.insert("params".into(), json!(params));
                Ok(None)
            }
            // v2 signing: client_id + access_token + t + METHOD \n sha256(body) \n\n path+sorted query
            "signTuya" => {
                let (id, secret) = (self.need("TUYA_CLIENT_ID")?, self.need("TUYA_CLIENT_SECRET")?);
                let region = stored.get("region").or(stored.get("base")).map(String::as_str).unwrap_or("tuyaeu");
                let host = TUYA.iter().find(|(r, h)| *r == region || *h == region || r.strip_prefix("tuya") == Some(region)).ok_or("unknown Tuya region; use tuyaeu, tuyaus, tuyacn or tuyain")?.1;
                set_host(&mut r.url, host, "tuya")?;
                let t = now_ms.to_string();
                let put = |r: &mut Req, token: &str, sign: String| {
                    for (k, v) in [("client_id", id.to_string()), ("sign", sign), ("sign_method", "HMAC-SHA256".into()), ("t", t.clone()), ("access_token", token.to_string())] {
                        r.header(k, v);
                    }
                };
                let path = "/v1.0/token?grant_type=1";
                let mut ask = Req { method: "GET".into(), url: r.url.join(path).map_err(|e| e.to_string())?, headers: BTreeMap::new(), body: None };
                put(&mut ask, "", tuya_sign(secret, id, "", &t, "GET", "", path));
                let got: Value = serde_json::from_str(&self.ask(ask)?.1).unwrap_or(Value::Null);
                let token = got["result"]["access_token"].as_str().filter(|_| got["success"] == json!(true)).ok_or_else(|| format!("tuya token error: {}", self.redact(&got["msg"].as_str().unwrap_or("no token").chars().take(200).collect::<String>())))?;
                crate::secret_guard::arm(token);
                let body = written(body);
                let mut q: Vec<(String, String)> = r.url.query_pairs().into_owned().collect();
                q.sort();
                let q = q.iter().map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>().join("&");
                let at = if q.is_empty() { r.url.path().to_string() } else { format!("{}?{q}", r.url.path()) };
                let sign = tuya_sign(secret, id, token, &t, &r.method, body.as_deref().unwrap_or(""), &at);
                put(r, token, sign);
                Ok(body)
            }
            "signUptimeRobot" => {
                body.insert("api_key".into(), json!(self.need("UPTIMEROBOT_API_KEY")?));
                body.insert("format".into(), json!("json"));
                Ok(None)
            }
            "signPinecone" => {
                r.header("Api-Key", self.need("PINECONE_API_KEY")?.to_string());
                if r.url.path().starts_with("/indexes") || r.url.path().starts_with("/collections") {
                    return Ok(None);
                }
                // Data goes to the index's own host, which the service names.
                let index = body.remove("index_name").map(|v| text(&v)).or(stored.get("index_name").cloned()).ok_or("pinecone: data-plane calls need index_name")?;
                let mut ask = Req { method: "GET".into(), url: r.url.join(&format!("/indexes/{}", component(&index))).map_err(|e| e.to_string())?, headers: BTreeMap::new(), body: None };
                ask.header("Api-Key", self.need("PINECONE_API_KEY")?.to_string());
                let (status, reply) = self.ask(ask)?;
                let got: Value = serde_json::from_str(&reply).unwrap_or(Value::Null);
                let host = got["host"].as_str().filter(|_| status == 200).ok_or_else(|| format!("pinecone: index lookup failed for {index}: HTTP {status}"))?;
                set_host(&mut r.url, host, "pinecone")?;
                Ok(None)
            }
            other => Err(format!("unknown signer \"{other}\" in connector {}", self.name())),
        }
    }

    /// A signer's own question to the service.
    fn ask(&self, r: Req) -> Result<(u16, String), String> {
        #[cfg(test)]
        if let Some(said) = tests::CANNED.with(|c| c.borrow().clone()) {
            return Ok((200, said));
        }
        self.send(r, CALL_WAIT)
    }

    // ------------------------------------------------------------ the network

    /// Send a request. A credential never follows a redirect to another host:
    /// there the request goes on as a plain GET with nothing of ours in it.
    fn send(&self, mut r: Req, wait: Duration) -> Result<(u16, String), String> {
        self.hosts.check(&r.url)?;
        let failed = |why: &str| self.redact(&format!("request to {} failed: {why}", self.name()));
        let until = std::time::Instant::now() + wait;
        for _ in 0..6 {
            let left = until.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                return Err(failed("it took too long"));
            }
            let agent = ureq::AgentBuilder::new().timeout(left).redirects(0).try_proxy_from_env(!local(&r.url)).user_agent("Even").build();
            let mut q = agent.request_url(&r.method, &r.url);
            for (k, v) in r.headers.values() {
                q = q.set(k, v);
            }
            let sent = match &r.body {
                Some(b) => q.send_bytes(b.as_bytes()),
                None if matches!(r.method.as_str(), "POST" | "PUT" | "PATCH") => q.send_bytes(&[]),
                None => q.call(),
            };
            let resp = match sent {
                Ok(x) | Err(ureq::Error::Status(_, x)) => x,
                // Not `to_string`: that quotes the address, keys and all.
                Err(ureq::Error::Transport(t)) => return Err(failed(&format!("{}{}", t.kind(), t.message().map(|m| format!(" ({m})")).unwrap_or_default()))),
            };
            let status = resp.status();
            let to = resp.header("location").filter(|_| (300..400).contains(&status)).map(String::from);
            let Some(to) = to else {
                let mut b = Vec::new();
                resp.into_reader().take(MAX_READ).read_to_end(&mut b).map_err(|e| failed(&e.kind().to_string()))?;
                return Ok((status, String::from_utf8_lossy(&b).into_owned()));
            };
            let next = r.url.join(&to).map_err(|_| failed("a redirect to nowhere"))?;
            r = follow(r, status, next)?;
        }
        Err(failed("too many redirects"))
    }

    /// No stored credential goes back, in whatever the service said.
    fn redact(&self, s: &str) -> String {
        let a = &self.manifest["auth"];
        let mut cut: Vec<Zeroizing<String>> = Vec::new();
        for v in creds(self.manifest).iter().filter_map(|c| self.value(&c.secret)) {
            cut.push(Zeroizing::new(v.to_string()));
            cut.push(Zeroizing::new(component(v)));
        }
        if a["kind"] == "basic" {
            cut.push(Zeroizing::new(self.basic()));
            cut.extend(self.value(&format!("{}_USER", a["secret"].as_str().unwrap_or_default())).map(|v| Zeroizing::new(v.to_string())));
        }
        // The longest first, so a short value inside a long one leaves no rest.
        cut.sort_by_key(|v| std::cmp::Reverse(v.len()));
        cut.iter().fold(s.to_string(), |out, v| out.replace(v.as_str(), "[redacted]"))
    }

    /// `{status, text}`.
    pub(super) fn call(&self, tool: &str, args: &Value) -> Result<Value, String> {
        let t = self.manifest["tools"].as_array().into_iter().flatten().find(|t| t["name"] == tool).ok_or_else(|| format!("unknown tool {tool}"))?;
        let r = self.build(t, args, crate::gates::now_ms())?;
        let (status, text) = self.send(r, CALL_WAIT)?;
        // Cut before it is shortened, so no half of a key is left at the end.
        let text = self.redact(&text);
        let n = text.chars().count();
        let text = if n > MAX_TEXT { format!("{}\n... [truncated {n} characters total]", text.chars().take(MAX_TEXT).collect::<String>()) } else { text };
        Ok(json!({ "status": status, "text": text }))
    }

    /// `{cursor}`: where a trigger stands now, or null.
    pub(super) fn poll(&self, trigger: &str) -> Result<Value, String> {
        let t = self.manifest["triggers"].as_array().into_iter().flatten().find(|t| t["name"] == trigger).ok_or_else(|| format!("unknown trigger {trigger}"))?;
        let path = self.secret_path(t["path"].as_str().filter(|p| p.starts_with('/')).ok_or("bad path in the connector")?);
        let mut r = Req { method: "GET".into(), url: self.url(&path)?, headers: BTreeMap::new(), body: None };
        for (k, v) in t["params"].as_object().into_iter().flatten() {
            set_query(&mut r.url, k, &text(v));
        }
        self.headers(&mut r, &Value::Null);
        self.authorize(&mut r);
        let (status, reply) = self.send(r, POLL_WAIT)?;
        let mut at = serde_json::from_str::<Value>(&reply).ok().filter(|_| (200..300).contains(&status)).unwrap_or(Value::Null);
        for part in t["cursor"]["path"].as_str().unwrap_or_default().split('.') {
            at = match part.parse::<usize>() {
                Ok(i) if at.is_array() => at[i].clone(),
                _ => at[part].clone(),
            };
        }
        let cursor = (!at.is_null()).then(|| self.redact(&text(&at)).chars().take(200).collect::<String>());
        Ok(json!({ "cursor": cursor }))
    }
}

/// The request after a redirect.
fn follow(mut r: Req, status: u16, next: Url) -> Result<Req, String> {
    let same = host_port(&next) == host_port(&r.url) && next.scheme() == r.url.scheme();
    if !same {
        if next.scheme() != "https" {
            return Err(format!("refused a redirect to {}://{}", next.scheme(), host_port(&next)));
        }
        return Ok(Req { method: "GET".into(), url: next, headers: BTreeMap::new(), body: None });
    }
    if status == 303 || (matches!(status, 301 | 302) && r.method == "POST") {
        r.method = "GET".into();
        r.body = None;
        r.headers.remove("content-type");
    }
    r.url = next;
    Ok(r)
}

const METHODS: [&str; 5] = ["GET", "POST", "PUT", "PATCH", "DELETE"];

const TUYA: [(&str, &str); 4] = [
    ("tuyaeu", "openapi.tuyaeu.com"),
    ("tuyaus", "openapi.tuyaus.com"),
    ("tuyacn", "openapi.tuyacn.com"),
    ("tuyain", "openapi.tuyain.com"),
];

/// Change the host to one the service named. `part` is what came from outside.
fn set_host(u: &mut Url, host: &str, part: &str) -> Result<(), String> {
    let plain = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.'));
    if !plain(host) || !plain(part) {
        return Err("the service named an address Even cannot use".into());
    }
    u.set_host(Some(host)).map_err(|e| e.to_string())
}

fn hmac_256(secret: &str, s: &str) -> String {
    let mut mac = Hmac::<Sha256>::new_from_slice(secret.as_bytes()).expect("any key length works");
    mac.update(s.as_bytes());
    hex::encode(mac.finalize().into_bytes())
}

fn tuya_sign(secret: &str, id: &str, token: &str, t: &str, method: &str, body: &str, at: &str) -> String {
    let sum = hex::encode(Sha256::digest(body.as_bytes()));
    hmac_256(secret, &format!("{id}{token}{t}{method}\n{sum}\n\n{at}")).to_uppercase()
}

// ---------------------------------------------------------------- custom hooks

/// Add the tools the user's agents wrote for this connector (hooks.json). Same
/// checks as the runtime's `validateHookTool`: a hook can add a path on the
/// connector's own host and nothing else. A shipped tool of that name wins.
pub(super) fn add_hooks(m: &mut Value, hooks: &Value) {
    let id = m["id"].as_str().unwrap_or_default().to_string();
    let mut reserved: Vec<String> = ["authorization", "cookie", "proxy-authorization", "x-even-token"].map(String::from).to_vec();
    reserved.extend(creds(m).iter().filter(|c| c.at == "header").map(|c| c.header.to_ascii_lowercase()));
    for t in hooks["services"][&id]["tools"].as_array().into_iter().flatten() {
        let Some(tools) = m["tools"].as_array_mut() else { return };
        if tools.iter().any(|x| x["name"] == t["name"]) || !hook_ok(t, &reserved) {
            continue;
        }
        let keep = ["name", "description", "method", "path", "params", "required", "body", "headers", "scopes"];
        tools.push(keep.iter().filter_map(|k| t.get(*k).map(|v| (k.to_string(), v.clone()))).collect::<Map<_, _>>().into());
    }
}

fn hook_ok(t: &Value, reserved: &[String]) -> bool {
    let word = |s: &str, most: usize, ok: fn(u8) -> bool| !s.is_empty() && s.len() <= most && s.bytes().all(ok);
    let name = t["name"].as_str().unwrap_or_default();
    let path = t["path"].as_str().unwrap_or_default();
    let none = Map::new();
    let params = match &t["params"] {
        Value::Null => &none,
        Value::Object(o) => o,
        _ => return false,
    };
    let headers = match &t["headers"] {
        Value::Null => &none,
        Value::Object(o) => o,
        _ => return false,
    };
    word(name, 61, |b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
        && !name.starts_with('_')
        && t["description"].as_str().is_some_and(|d| d.trim().chars().count() >= 4)
        && METHODS.contains(&t["method"].as_str().unwrap_or_default())
        && path.starts_with('/')
        && !path.contains("..")
        && !path.contains("://")
        && (t["body"].is_null() || t["body"] == "json" || t["body"] == "form")
        && params.iter().all(|(k, p)| {
            word(k, 60, |b| b.is_ascii_alphanumeric() || b == b'_') && p.is_object() && (p["in"].is_null() || matches!(p["in"].as_str(), Some("path" | "query" | "body")))
        })
        && match &t["required"] {
            Value::Null => true,
            Value::Array(l) => l.iter().all(|k| k.as_str().is_some_and(|k| params.contains_key(k))),
            _ => false,
        }
        && headers.iter().all(|(k, v)| !reserved.contains(&k.to_ascii_lowercase()) && v.as_str().is_some_and(|v| !v.contains("{secret}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::{Arc, Mutex};

    thread_local! {
        /// What the service says to a signer's question.
        pub(super) static CANNED: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
    }
    const KEY: &str = "sk-broker-test-123456";

    /// A small local service that records what it was sent.
    fn service(reply: impl Fn(&str) -> String + Send + 'static) -> (String, Arc<Mutex<Vec<String>>>) {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let at = format!("127.0.0.1:{}", l.local_addr().unwrap().port());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = seen.clone();
        std::thread::spawn(move || {
            for mut c in l.incoming().flatten() {
                let _ = c.set_read_timeout(Some(Duration::from_secs(2)));
                let (mut got, mut b) = (Vec::new(), [0u8; 8192]);
                // Headers, then as much body as they promise.
                loop {
                    let n = c.read(&mut b).unwrap_or(0);
                    got.extend_from_slice(&b[..n]);
                    let s = String::from_utf8_lossy(&got).into_owned();
                    let len = s.lines().find_map(|l| l.to_lowercase().strip_prefix("content-length: ").and_then(|n| n.trim().parse::<usize>().ok())).unwrap_or(0);
                    if n == 0 || s.split_once("\r\n\r\n").is_some_and(|(_, body)| body.len() >= len) {
                        break;
                    }
                }
                let req = String::from_utf8_lossy(&got).into_owned();
                let out = reply(&req);
                log.lock().unwrap().push(req);
                let _ = c.write_all(out.as_bytes());
            }
        });
        (at, seen)
    }
    fn ok(body: &str) -> String {
        format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
    }
    fn redirect(status: &str, to: &str) -> String {
        format!("HTTP/1.1 {status}\r\nLocation: {to}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
    }
    fn echo(base: &str) -> Value {
        json!({
            "id": "brokertest", "name": "Echo", "base_url": base,
            "auth": { "kind": "api_key", "secret": "ECHO_KEY", "header": "X-Api-Key" },
            "tools": [
                { "name": "who", "method": "GET", "path": "/me", "description": "who am i" },
                { "name": "item", "method": "GET", "path": "/items/{id}", "params": { "id": { "in": "path" } }, "required": ["id"] },
                { "name": "make", "method": "POST", "path": "/items", "params": { "title": {} } },
            ],
            "triggers": [{ "name": "new", "path": "/feed", "params": { "limit": 1 }, "cursor": { "path": "items.0.id" } }]
        })
    }
    fn values(l: &[(&str, &str)]) -> Values {
        l.iter().map(|(k, v)| (k.to_string(), Zeroizing::new(v.to_string()))).collect()
    }
    fn call(m: &Value, host: &str, tool: &str, args: Value) -> Result<Value, String> {
        Call { manifest: m, values: &values(&[("ECHO_KEY", KEY)]), hosts: Hosts::of(m, false, host) }.call(tool, &args)
    }

    #[test]
    fn the_key_reaches_the_service_and_not_the_agent() {
        let (at, seen) = service(|r| ok(&format!("echo {}", r.lines().find(|l| l.to_lowercase().starts_with("x-api-key")).unwrap_or("none"))));
        let out = call(&echo(&format!("http://{at}")), &at, "who", json!({})).unwrap();
        assert_eq!(out["status"], 200);
        assert!(seen.lock().unwrap()[0].contains(KEY), "the service got the key");
        assert!(!out.to_string().contains(KEY), "the agent did not: {out}");
        assert!(out["text"].as_str().unwrap().contains("[redacted]"));
    }

    #[test]
    fn a_basic_login_is_cut_in_the_form_it_was_sent_in() {
        let (at, seen) = service(|r| ok(r));
        let mut m = echo(&format!("http://{at}"));
        m["auth"] = json!({ "kind": "basic", "secret": "ECHO_KEY" });
        let v = values(&[("ECHO_KEY", KEY), ("ECHO_KEY_USER", "someone")]);
        let c = Call { manifest: &m, values: &v, hosts: Hosts::of(&m, false, &at) };
        let out = c.call("who", &json!({})).unwrap().to_string();
        assert!(seen.lock().unwrap()[0].contains(&c.basic()));
        assert!(!out.contains(&c.basic()) && out.contains("Basic [redacted]"), "{out}");
    }

    #[test]
    fn a_body_is_sent_once_and_long_answers_are_cut_after_the_key() {
        let long = format!("{}{KEY}", "x".repeat(MAX_TEXT - 5));
        let (at, seen) = service(move |_| ok(&long));
        let m = echo(&format!("http://{at}"));
        let out = call(&m, &at, "make", json!({ "title": "a", "other": "not declared" })).unwrap();
        let sent = seen.lock().unwrap()[0].clone();
        assert!(sent.starts_with("POST /items ") && sent.ends_with("\r\n\r\n{\"title\":\"a\"}"), "{sent}");
        let text = out["text"].as_str().unwrap();
        assert!(text.contains("[truncated") && !text.contains("sk-br"), "no half of a key is left: {}", &text[MAX_TEXT - 10..]);
    }

    #[test]
    fn any_host_but_the_cleared_one_is_refused() {
        let (at, seen) = service(|_| ok("got it"));
        for (base, host) in [(format!("http://{at}"), "api.example.com".to_string()), (format!("http://api.example.com@{at}"), "api.example.com".into()), (format!("http://{at}"), String::new())] {
            let e = call(&echo(&base), &host, "who", json!({})).unwrap_err();
            assert!(e.contains("refused"), "{e}");
        }
        assert!(call(&echo("http://api.example.com"), "api.example.com", "who", json!({})).unwrap_err().contains("https"));
        assert!(seen.lock().unwrap().is_empty());
    }

    #[test]
    fn only_evens_own_signed_connectors_pick_a_host_and_only_their_services() {
        let m = |signer: &str| json!({ "auth": { "kind": "signed", "signer": signer } });
        let go = |h: &Hosts, u: &str| h.check(&Url::parse(u).unwrap()).is_ok();
        let own = Hosts::of(&m("signPinecone"), true, "api.pinecone.io");
        assert!(go(&own, "https://x-1.svc.eu.pinecone.io/query"));
        for bad in ["https://pinecone.io.evil.example/", "https://evilpinecone.io/", "http://x.pinecone.io/"] {
            assert!(!go(&own, bad), "{bad}");
        }
        assert!(!go(&Hosts::of(&m("signPinecone"), false, "api.pinecone.io"), "https://x-1.svc.eu.pinecone.io/query"), "one the user added stays put");
        let tuya = Hosts::of(&m("signTuya"), true, "openapi.tuyaeu.com");
        assert!(go(&tuya, "https://openapi.tuyaus.com/v1.0/x") && !go(&tuya, "https://evil.example/"));
    }

    #[test]
    fn a_redirect_to_another_host_carries_no_key() {
        let start = || {
            let mut r = Req { method: "POST".into(), url: Url::parse("https://api.example.com/a").unwrap(), headers: BTreeMap::new(), body: Some("{}".into()) };
            r.header("X-Api-Key", KEY);
            r
        };
        for to in ["https://evil.example/x", "https://api.example.com:8443/x", "https://api.example.com.evil.example/"] {
            for status in [301, 302, 303, 307, 308] {
                let r = follow(start(), status, Url::parse(to).unwrap()).unwrap();
                assert!(r.headers.is_empty() && r.body.is_none() && r.method == "GET", "{status} {to}");
            }
        }
        assert!(follow(start(), 302, Url::parse("http://api.example.com/a").unwrap()).is_err(), "never down to http");
        let r = follow(start(), 307, Url::parse("https://api.example.com/b").unwrap()).unwrap();
        assert!(r.headers.len() == 1 && r.body.is_some() && r.method == "POST");
        let (other, seen) = service(|_| ok("elsewhere"));
        let to = other.clone();
        let (at, _) = service(move |_| redirect("302 Found", &format!("http://{to}/x")));
        let e = call(&echo(&format!("http://{at}")), &at, "who", json!({})).unwrap_err();
        assert!(e.contains("refused a redirect"), "{e}");
        assert!(seen.lock().unwrap().is_empty());
        // On the same host a 303 turns a POST into a GET without its body.
        let (at, seen) = service(|r| if r.starts_with("POST") { redirect("303 See Other", "/done") } else { ok("done") });
        let out = call(&echo(&format!("http://{at}")), &at, "make", json!({ "title": "a" })).unwrap();
        assert_eq!(out["text"], "done");
        let last = seen.lock().unwrap()[1].clone();
        assert!(last.starts_with("GET /done") && last.contains(KEY) && !last.contains("title"), "{last}");
    }

    #[test]
    fn a_bad_call_is_refused_without_sending() {
        let (at, seen) = service(|_| ok("x"));
        let m = echo(&format!("http://{at}"));
        for (args, why) in [(json!({}), "missing required param id"), (json!({ "id": null }), "missing"), (json!({ "id": "../admin" }), "cannot hold"), (json!({ "id": "a/.." }), "cannot hold")] {
            let e = call(&m, &at, "item", args).unwrap_err();
            assert!(e.contains(why), "{e}");
        }
        assert!(call(&m, &at, "nope", json!({})).unwrap_err().contains("unknown tool"));
        assert!(seen.lock().unwrap().is_empty());
    }

    #[test]
    fn a_failure_names_the_service_and_never_the_address() {
        let gone = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().to_string();
        let mut m = echo(&format!("http://{gone}"));
        m["auth"] = json!({ "kind": "api_key", "secret": "ECHO_KEY", "in": "query", "query": "key" });
        let e = call(&m, &gone, "who", json!({})).unwrap_err();
        assert!(e.contains("request to Echo failed") && !e.contains(KEY) && !e.contains("key="), "{e}");
    }

    #[test]
    fn a_poll_reads_where_the_trigger_stands() {
        let (at, seen) = service(|_| ok(r#"{"items":[{"id":42}]}"#));
        let m = echo(&format!("http://{at}"));
        let v = values(&[("ECHO_KEY", KEY)]);
        let c = Call { manifest: &m, values: &v, hosts: Hosts::of(&m, false, &at) };
        assert_eq!(c.poll("new").unwrap(), json!({ "cursor": "42" }));
        assert!(seen.lock().unwrap()[0].starts_with("GET /feed?limit=1 "));
        let (at, _) = service(|_| "HTTP/1.1 500 X\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".into());
        let m = echo(&format!("http://{at}"));
        let c = Call { manifest: &m, values: &v, hosts: Hosts::of(&m, false, &at) };
        assert_eq!(c.poll("new").unwrap(), json!({ "cursor": null }));
    }

    #[test]
    fn a_custom_hook_adds_a_path_and_nothing_else() {
        let good = json!({ "name": "extra", "description": "one more", "method": "GET", "path": "/extra/{id}", "params": { "id": { "in": "path" } }, "required": ["id"], "added_at": 1 });
        let with = |k: &str, v: Value| {
            let mut t = good.clone();
            t["name"] = json!(format!("bad_{k}"));
            t[k] = v;
            t
        };
        let mut shipped = good.clone();
        shipped["name"] = json!("who");
        let mut l = vec![good.clone(), shipped];
        l.extend([
            with("path", json!("/a/../b")),
            with("path", json!("https://evil.example/")),
            with("path", json!("//evil://x")),
            with("method", json!("CONNECT")),
            with("headers", json!({ "x-api-KEY": "mine" })),
            with("headers", json!({ "Cookie": "a" })),
            with("headers", json!({ "X-Other": "{secret}" })),
            with("params", json!({ "id": { "in": "header" } })),
            with("params", json!([])),
            with("required", json!(["nobody"])),
            with("description", json!("")),
            with("name", json!("Bad Name")),
        ]);
        let mut m = echo("https://api.example.com");
        let before = m["tools"].as_array().unwrap().len();
        add_hooks(&mut m, &json!({ "services": { "brokertest": { "tools": l } } }));
        let tools = m["tools"].as_array().unwrap();
        assert_eq!(tools.len(), before + 1, "{tools:#?}");
        assert_eq!(tools[before]["name"], "extra");
        assert!(tools[before].get("added_at").is_none());
        assert_eq!(tools[0]["path"], "/me", "a shipped tool wins");
    }

    /// Every tool of every built-in connector: the request Even builds is the
    /// one the JavaScript runtime builds for the same arguments.
    #[test]
    fn the_requests_are_the_runtimes() {
        let node = crate::agents::node_command();
        if !std::process::Command::new(&node).arg("--version").output().is_ok_and(|o| o.status.success()) {
            assert!(std::env::var_os("CI").is_none(), "CI must have Node.js for this test");
            return;
        }
        let now = 1_700_000_000_123i64;
        let said = json!({ "success": true, "result": { "access_token": "tok-1", "expire": 7200 }, "host": "idx-1.svc.eu.pinecone.io" });
        let sample = |p: &Value| match p["type"].as_str().unwrap_or("string") {
            "integer" => json!(7),
            "number" => json!(2.5),
            "boolean" => json!(true),
            "array" => json!(["a b", "c"]),
            "object" => json!({ "k": "v w", "n": [1, 2] }),
            _ => json!("a b/c&d=é+~'(x)*\"%"),
        };
        let manifests = connect_manifests();
        let mut jobs = Vec::new();
        for m in &manifests {
            let mut v = Map::new();
            for (i, name) in super::super::connect_broker::needed(m).into_iter().enumerate() {
                v.insert(name.clone(), json!(if name.ends_with("_CLUSTER") { "eu".into() } else if name.ends_with("_REGION") { "tuyaus".into() } else { format!("v{i} +/=&%é") }));
            }
            if let Some(n) = m["base_url_secret"].as_str() {
                v.insert(n.into(), json!("https://inst.example.com/base/"));
            }
            let mut calls = Vec::new();
            for t in m["tools"].as_array().unwrap() {
                let all: Map<String, Value> = t["params"].as_object().into_iter().flatten().map(|(k, p)| (k.clone(), sample(p))).collect();
                let need: Map<String, Value> = all.iter().filter(|(k, _)| t["required"].as_array().is_some_and(|r| r.contains(&json!(k)))).map(|(k, v)| (k.clone(), v.clone())).collect();
                calls.push(json!({ "tool": t["name"], "args": all }));
                calls.push(json!({ "tool": t["name"], "args": need }));
            }
            jobs.push(json!({ "manifest": m, "values": v, "calls": calls }));
        }
        let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../even-connect/test/plan.mjs");
        let mut p = std::process::Command::new(&node).arg(script).stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).spawn().unwrap();
        let mut stdin = p.stdin.take().unwrap();
        let input = json!({ "now": now, "said": said, "jobs": jobs }).to_string();
        let w = std::thread::spawn(move || stdin.write_all(input.as_bytes()));
        let out = p.wait_with_output().unwrap();
        w.join().unwrap().unwrap();
        let theirs: Value = serde_json::from_slice(&out.stdout).expect("the runtime's answer");
        let theirs = theirs["plans"].as_array().unwrap_or_else(|| panic!("{}", theirs["error"]));

        CANNED.with(|c| *c.borrow_mut() = Some(said.to_string()));
        let body = |b: &Value, kind: &str| match b.as_str() {
            None => Value::Null,
            Some(s) if kind.contains("json") => serde_json::from_str(s).unwrap(),
            // The order of a form's fields says nothing.
            Some(s) => {
                let mut l: Vec<&str> = s.split('&').collect();
                l.sort_unstable();
                json!(l)
            }
        };
        let (mut n, mut sent) = (0, 0);
        for j in &jobs {
            let v: Values = j["values"].as_object().unwrap().iter().map(|(k, v)| (k.clone(), Zeroizing::new(v.as_str().unwrap().to_string()))).collect();
            let m = &j["manifest"];
            let c = Call { manifest: m, values: &v, hosts: Hosts::of(m, true, "unused") };
            for call in j["calls"].as_array().unwrap() {
                let (js, at) = (&theirs[n], format!("{} {} {}", m["id"], call["tool"], call["args"]));
                n += 1;
                let t = m["tools"].as_array().unwrap().iter().find(|t| t["name"] == call["tool"]).unwrap();
                let mine = c.build(t, &call["args"], now);
                match (mine, js["error"].as_str()) {
                    (Err(_), Some(_)) => {}
                    // The runtime builds it, and `fetch` then refuses it.
                    (Err(e), None) if e.contains("with GET") => assert!(js["method"] == "GET" && !js["body"].is_null(), "{at}: {e}"),
                    (Ok(r), None) => {
                        sent += 1;
                        assert_eq!(json!(r.url.as_str()), js["url"], "{at}");
                        assert_eq!(json!(r.method), js["method"], "{at}");
                        let h: Map<String, Value> = r.headers.iter().map(|(k, (_, v))| (k.clone(), json!(v))).collect();
                        assert_eq!(Value::Object(h), js["headers"], "{at}");
                        let kind = js["headers"]["content-type"].as_str().unwrap_or_default().to_string();
                        assert_eq!(body(&json!(r.body), &kind), body(&js["body"], &kind), "{at}");
                    }
                    (mine, js) => panic!("{at}: {:?} against {js:?}", mine.map(|r| r.url.to_string())),
                }
            }
        }
        CANNED.with(|c| *c.borrow_mut() = None);
        assert_eq!(n, theirs.len());
        assert!(manifests.len() > 900 && sent * 10 > n * 9, "{sent} of {n} calls of {} connectors were compared", manifests.len());
    }
    fn connect_manifests() -> Vec<Value> {
        super::super::connect::builtin_manifests().to_vec()
    }
}
