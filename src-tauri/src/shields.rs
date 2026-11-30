//! Shields: the page-level half of the ad blocker (Brave parity). adblock.rs
//! turns network rules + plain element hiding into native WKContentRuleLists;
//! this module owns everything a content blocker can't express:
//!
//! - scriptlets (`domains##+js(name, args...)`): parsed into a host-keyed map,
//!   run by Even's own uBO-compatible implementations (shields_scriptlets.js);
//! - procedural cosmetics (`:has-text()`, `:upward()`, `:remove()`, `:style()`,
//!   ...): parsed into small tasks the same injected script runs;
//! - navigation cleanup: tracking-param stripping (Brave's query filter +
//!   simple `$removeparam` rules) and debouncing of tracking redirectors.
//!
//! Nothing here runs per frame in Rust. On each MAIN-FRAME navigation the
//! native nav proxy (cookie_ports.m -> adblock.m) asks `decide` for the target
//! URL; we answer with an optional clean URL to load instead and a small
//! per-host script (only the scriptlets that host's rules call), which the
//! native side installs as the webview's document-start user script.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, OnceLock, RwLock};

use base64::Engine as _;
use serde::{Deserialize, Serialize};

// ---------- scriptlet library ----------

const LIB_SRC: &str = include_str!("shields_scriptlets.js");

struct Lib {
    core: String,
    procedural: String,
    /// canonical scriptlet name -> its JS section
    fns: HashMap<String, String>,
    /// every name and alias -> canonical name
    alias: HashMap<String, String>,
}

/// Split shields_scriptlets.js on its `//@ name alias...` markers.
fn lib() -> &'static Lib {
    static LIB: OnceLock<Lib> = OnceLock::new();
    LIB.get_or_init(|| {
        let mut sections: Vec<(Vec<String>, String)> = Vec::new();
        for line in LIB_SRC.lines() {
            if let Some(hdr) = line.strip_prefix("//@ ") {
                sections.push((hdr.split_whitespace().map(String::from).collect(), String::new()));
            } else if let Some((_, body)) = sections.last_mut() {
                body.push_str(line);
                body.push('\n');
            }
        }
        let mut lib = Lib { core: String::new(), procedural: String::new(), fns: HashMap::new(), alias: HashMap::new() };
        for (names, body) in sections {
            match names[0].as_str() {
                "_core" => lib.core = body,
                "_procedural" => lib.procedural = body,
                _ => {
                    // One section may define several scriptlets (set-cookie +
                    // trusted-set-cookie); each name maps to the section's
                    // first name so the section is injected once.
                    for n in &names {
                        lib.alias.insert(n.clone(), names[0].clone());
                    }
                    lib.fns.insert(names[0].clone(), body);
                }
            }
        }
        lib
    })
}

/// Normalize a scriptlet name as lists write it (`aopr`, `set.js`, ...) to the
/// library section that implements it. `None` if Even has no implementation.
pub(crate) fn section_for(name: &str) -> Option<&'static str> {
    let n = name.strip_suffix(".js").unwrap_or(name);
    lib().alias.get(n).map(|s| s.as_str())
}

/// The name a scriptlet call registers under on `S` (aliases resolved to the
/// canonical uBO name, which is what the JS keys on).
pub(crate) fn canonical_call_name(name: &str) -> Option<String> {
    let n = name.strip_suffix(".js").unwrap_or(name);
    // Names the JS registers directly (section heads and the extra functions a
    // section defines, e.g. trusted-set-cookie inside the set-cookie section).
    const OWN: &[&str] = &[
        "trusted-set-cookie", "trusted-replace-node-text", "set-session-storage-item",
        "trusted-set-local-storage-item", "trusted-set-session-storage-item",
    ];
    if OWN.contains(&n) {
        return Some(n.to_string());
    }
    // Aliases that are separate entry points in uBO but share one function.
    let mapped = match n {
        "trusted-rpnt" | "replace-node-text" | "rpnt" => "trusted-replace-node-text",
        "set-cookie-reload" => "set-cookie",
        "trusted-set-cookie-reload" => "trusted-set-cookie",
        "trusted-set-constant" | "trusted-set" | "set" => "set-constant",
        "noeval-silent" | "silent-noeval" => "noeval",
        _ => return section_for(n).map(String::from),
    };
    Some(mapped.to_string())
}

/// Parse a `+js(name, arg, ...)` body into [name, args...]. Commas escaped as
/// `\,` stay in the argument; matching surrounding quotes are dropped.
/// `+js()` (used by exceptions to mean "all scriptlets") yields an empty vec.
pub(crate) fn parse_scriptlet(body: &str) -> Option<Vec<String>> {
    let inner = body.strip_prefix("+js(")?.strip_suffix(')')?;
    if inner.trim().is_empty() {
        return Some(Vec::new());
    }
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut chars = inner.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\\' if chars.peek() == Some(&',') => {
                cur.push(',');
                chars.next();
            }
            ',' => out.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    out.push(cur);
    let out: Vec<String> = out
        .into_iter()
        .map(|a| {
            let a = a.trim();
            for q in ['\'', '"', '`'] {
                if a.len() >= 2 && a.starts_with(q) && a.ends_with(q) {
                    return a[1..a.len() - 1].to_string();
                }
            }
            a.to_string()
        })
        .collect();
    if out[0].is_empty() {
        return None;
    }
    Some(out)
}

// ---------- procedural cosmetics ----------

/// How a cosmetic selector should be handled.
#[derive(Debug, PartialEq)]
pub(crate) enum Cosmetic {
    /// Plain CSS (incl. native `:has()`): a WKContentRuleList css-display-none.
    Plain,
    /// A procedural task (JSON) for the injected script.
    Task(String),
    /// Uses something Even can't run: skip the rule.
    Unsupported,
}

/// Operators the injected script implements, and uBO-only ones it doesn't.
const PROC_OPS: &[&str] = &["has-text", "upward", "remove", "style", "remove-attr", "remove-class"];
const PROC_UNSUPPORTED: &[&str] = &[
    "xpath", "matches-css", "matches-css-before", "matches-css-after", "min-text-length",
    "watch-attr", "others", "matches-path", "matches-attr", "matches-media", "matches-prop",
    "if", "if-not", "-abp-properties", "shadow", "nth-ancestor",
];

/// Find the index of the `)` closing the `(` at `open`. Only nesting and
/// backslash escapes count: quotes are not tracked, since text arguments like
/// `:has-text(Don't)` carry bare apostrophes.
fn close_paren(s: &[u8], open: usize) -> Option<usize> {
    let mut depth = 0i32;
    let mut i = open;
    while i < s.len() {
        match s[i] {
            b'\\' => i += 1,
            b'(' => depth += 1,
            b')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

fn unquote(s: &str) -> &str {
    let s = s.trim();
    for q in ['\'', '"'] {
        if s.len() >= 2 && s.starts_with(q) && s.ends_with(q) {
            return &s[1..s.len() - 1];
        }
    }
    s
}

/// `prop: v; prop2: v2` -> each declaration `!important`. `None` for anything
/// that could load or escape (url(), comments, braces, backslashes).
fn safe_style(css: &str) -> Option<String> {
    let lc = css.to_ascii_lowercase();
    if ["url(", "/*", "{", "}", "\\", "expression", "@import", "<"].iter().any(|b| lc.contains(b)) {
        return None;
    }
    let decls: Vec<String> = css
        .split(';')
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .map(|d| if d.ends_with("!important") { d.to_string() } else { format!("{d} !important") })
        .collect();
    (!decls.is_empty()).then(|| decls.join("; "))
}

/// Classify (and for procedural ones, compile) a cosmetic selector.
pub(crate) fn parse_procedural(selector: &str) -> Cosmetic {
    let sel = selector
        .replace(":-abp-contains(", ":has-text(")
        .replace(":contains(", ":has-text(")
        .replace(":-abp-has(", ":has(");
    let b = sel.as_bytes();
    let mut base: Option<String> = None;
    let mut ops: Vec<serde_json::Value> = Vec::new();
    let mut action: Option<serde_json::Value> = None;
    let mut cur = String::new();
    let mut i = 0;
    let mut bracket = 0i32;
    while i < b.len() {
        let c = b[i];
        match c {
            b'[' => bracket += 1,
            b']' => bracket -= 1,
            _ => {}
        }
        if c == b':' && bracket == 0 {
            // `:name(` ?
            let name_end = sel[i + 1..]
                .find(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '-'))
                .map(|n| i + 1 + n)
                .unwrap_or(b.len());
            let name = &sel[i + 1..name_end];
            if name_end < b.len() && b[name_end] == b'(' {
                let Some(close) = close_paren(b, name_end) else {
                    return Cosmetic::Unsupported;
                };
                let arg = &sel[name_end + 1..close];
                if action.is_some() {
                    return Cosmetic::Unsupported; // anything after an action
                }
                if PROC_UNSUPPORTED.contains(&name) {
                    return Cosmetic::Unsupported;
                }
                if PROC_OPS.contains(&name) {
                    match name {
                        "has-text" | "upward" => {
                            let css = std::mem::take(&mut cur);
                            if base.is_none() {
                                base = Some(css);
                            } else if !css.trim().is_empty() {
                                if css.trim_start().starts_with(['+', '~']) {
                                    return Cosmetic::Unsupported;
                                }
                                ops.push(serde_json::json!(["spath", css]));
                            }
                            let a = if name == "upward" { unquote(arg) } else { arg };
                            ops.push(serde_json::json!([name, a]));
                        }
                        "remove" => action = Some(serde_json::json!("remove")),
                        "style" => match safe_style(arg) {
                            Some(css) => action = Some(serde_json::json!(["style", css])),
                            None => return Cosmetic::Unsupported,
                        },
                        _ => action = Some(serde_json::json!([name, unquote(arg)])),
                    }
                    i = close + 1;
                    continue;
                }
                // Native pseudo-class (:has, :not, :is, :nth-child...): keep as
                // CSS, unless a procedural operator hides inside it.
                let inner = arg.replace(":-abp-contains(", ":has-text(");
                if PROC_OPS.iter().chain(PROC_UNSUPPORTED).any(|op| inner.contains(&format!(":{op}("))) {
                    return Cosmetic::Unsupported;
                }
                cur.push_str(&sel[i..=close]);
                i = close + 1;
                continue;
            }
        }
        if action.is_some() && !c.is_ascii_whitespace() {
            return Cosmetic::Unsupported;
        }
        let ch = sel[i..].chars().next().unwrap_or(' ');
        cur.push(ch);
        i += ch.len_utf8();
    }
    if ops.is_empty() && action.is_none() {
        return Cosmetic::Plain;
    }
    let base = match base {
        Some(b) => b,
        None => std::mem::take(&mut cur),
    };
    if !cur.trim().is_empty() {
        if cur.trim_start().starts_with(['+', '~']) {
            return Cosmetic::Unsupported;
        }
        ops.push(serde_json::json!(["spath", cur]));
    }
    let base = base.trim();
    if base.is_empty() {
        return Cosmetic::Unsupported; // would scan every element
    }
    let action = action.unwrap_or_else(|| serde_json::json!("hide"));
    Cosmetic::Task(serde_json::json!([base, ops, action]).to_string())
}

// ---------- host-keyed rules ----------

/// A rule scoped by uBO cosmetic domain syntax. `inc` empty = generic.
/// Domains are lowercase hostnames, or entities like `google.*`.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub(crate) struct HostRule {
    pub inc: Vec<String>,
    pub exc: Vec<String>,
    pub body: String,
}

/// A `$removeparam` rule (navigation-only). `host` None = every site; `param`
/// is a name, a `prefix*`, or `/regex/`; "" on an exception means all params.
#[derive(Serialize, Deserialize, Clone, Debug)]
pub(crate) struct ParamRule {
    pub host: Option<String>,
    pub param: String,
    pub exception: bool,
}

/// Everything the list conversion collects for the page side, cached as
/// `~/.even/adblock/shields.json`.
#[derive(Serialize, Deserialize, Default)]
pub(crate) struct ShieldsData {
    /// body: JSON array [canonical-name, args...]
    pub scriptlets: Vec<HostRule>,
    /// body: "" = every scriptlet, a canonical name = every call of it, or a
    /// full call JSON = that exact call
    pub scriptlet_exc: Vec<HostRule>,
    /// body: procedural task JSON
    pub procedural: Vec<HostRule>,
    pub removeparam: Vec<ParamRule>,
}

/// uBO cosmetic domains (`a.com,~b.a.com,google.*`) -> (include, exclude).
/// `None` when the rule can't be scoped safely (a regex exclusion, or every
/// inclusion was a regex, which would otherwise widen it to all sites).
pub(crate) fn split_domains(spec: &str) -> Option<(Vec<String>, Vec<String>)> {
    let mut inc = Vec::new();
    let mut exc = Vec::new();
    let mut dropped_inc = false;
    for d in spec.split(',') {
        let d = d.trim().to_ascii_lowercase();
        if d.is_empty() {
            continue;
        }
        let (neg, d) = match d.strip_prefix('~') {
            Some(r) => (true, r.to_string()),
            None => (false, d),
        };
        if d.starts_with('/') {
            if neg {
                return None;
            }
            dropped_inc = true;
            continue;
        }
        if neg {
            exc.push(d);
        } else {
            inc.push(d);
        }
    }
    if dropped_inc && inc.is_empty() {
        return None;
    }
    Some((inc, exc))
}

/// `rest` looks like a public suffix (com, de, co.uk, com.br) for entity matching.
fn tld_like(rest: &str) -> bool {
    let labels: Vec<&str> = rest.split('.').collect();
    match labels.as_slice() {
        [one] => !one.is_empty(),
        [a, b] => !a.is_empty() && a.len() <= 3 && !b.is_empty() && b.len() <= 3,
        _ => false,
    }
}

/// uBO domain match: `d` matches the host and its subdomains; `name.*`
/// matches that name under any public suffix.
pub(crate) fn domain_matches(d: &str, host: &str) -> bool {
    if let Some(base) = d.strip_suffix(".*") {
        let mut start = 0;
        loop {
            let s = &host[start..];
            if let Some(rest) = s.strip_prefix(base).and_then(|r| r.strip_prefix('.')) {
                if tld_like(rest) {
                    return true;
                }
            }
            match s.find('.') {
                Some(p) => start += p + 1,
                None => return false,
            }
        }
    }
    host == d || (host.len() > d.len() && host.ends_with(d) && host.as_bytes()[host.len() - d.len() - 1] == b'.')
}

fn rule_matches(r: &HostRule, host: &str) -> bool {
    (r.inc.is_empty() || r.inc.iter().any(|d| domain_matches(d, host)))
        && !r.exc.iter().any(|d| domain_matches(d, host))
}

/// Index of host rules by each included domain, for per-navigation lookup.
#[derive(Default)]
struct HostMap {
    by: HashMap<String, Vec<u32>>,
    generic: Vec<u32>,
}

/// Keys a host can be indexed under: every suffix (a.b.com, b.com, com) and
/// every entity form (a.*, a.b.*, b.*).
fn host_keys(host: &str) -> Vec<String> {
    let mut keys = Vec::new();
    let mut start = 0;
    loop {
        let s = &host[start..];
        keys.push(s.to_string());
        for (p, _) in s.match_indices('.') {
            keys.push(format!("{}.*", &s[..p]));
        }
        match s.find('.') {
            Some(p) => start += p + 1,
            None => break,
        }
    }
    keys
}

impl HostMap {
    fn build(rules: &[HostRule]) -> Self {
        let mut m = HostMap::default();
        for (i, r) in rules.iter().enumerate() {
            if r.inc.is_empty() {
                m.generic.push(i as u32);
            }
            for d in &r.inc {
                m.by.entry(d.clone()).or_default().push(i as u32);
            }
        }
        m
    }

    /// Indices of rules that apply to `host`, in list order, deduped.
    fn lookup(&self, rules: &[HostRule], host: &str) -> Vec<usize> {
        let mut ids: Vec<u32> = self.generic.clone();
        for k in host_keys(host) {
            if let Some(v) = self.by.get(&k) {
                ids.extend_from_slice(v);
            }
        }
        ids.sort_unstable();
        ids.dedup();
        ids.into_iter().map(|i| i as usize).filter(|&i| rule_matches(&rules[i], host)).collect()
    }
}

// ---------- navigation cleanup: query filter + debounce ----------

/// Brave's query filter (component cemdlagocoimleflkfkjoihojfainiho), built in
/// so stripping works before the first list fetch, plus `utm_*`.
const DEFAULT_PARAMS: &[&str] = &[
    "__hsfp", "__hssc", "__hstc", "__s", "_bhlid", "_branch_match_id", "_branch_referrer", "_gl",
    "_hsenc", "_openstat", "at_recipient_id", "at_recipient_list", "bbeml", "bsft_clkid", "bsft_uid",
    "dclid", "et_rid", "fb_action_ids", "fb_comment_id", "fbclid", "gclid", "guce_referrer",
    "guce_referrer_sig", "hsCtaTracking", "irclickid", "mc_eid", "ml_subscriber",
    "ml_subscriber_hash", "msclkid", "mtm_cid", "oft_c", "oft_ck", "oft_d", "oft_id", "oft_ids",
    "oft_k", "oft_lk", "oft_sk", "oly_anon_id", "oly_enc_id", "pk_cid", "rb_clickid", "s_cid",
    "sc_customer", "sc_eh", "sc_uid", "sfmc_activityid", "sfmc_id", "sms_click", "sms_source",
    "sms_uph", "srsltid", "ss_email_id", "syclid", "ttclid", "twclid", "unicorn_click_id",
    "vero_conv", "vero_id", "vgo_ee", "wbraid", "wickedid", "yclid", "ymclid", "ysclid", "utm_*",
];

#[derive(Deserialize, Clone)]
pub(crate) struct QueryRule {
    pub include: Vec<String>,
    #[serde(default)]
    pub exclude: Vec<String>,
    pub params: Vec<String>,
}

fn default_query_rules() -> Vec<QueryRule> {
    let site = |hosts: &[&str], params: &[&str]| QueryRule {
        include: hosts.iter().map(|h| h.to_string()).collect(),
        exclude: Vec::new(),
        params: params.iter().map(|p| p.to_string()).collect(),
    };
    vec![
        site(&["*://*/*"], DEFAULT_PARAMS),
        site(&["*://*.instagram.com/*"], &["igsh", "igshid", "stkn"]),
        site(&["*://*.twitter.com/*", "*://*.x.com/*"], &["ref_src", "ref_url"]),
        site(&["*://*.youtube.com/*", "*://youtu.be/*"], &["si"]),
    ]
}

/// Brave debounce.json entry (brave/adblock-lists brave-lists/debounce.json).
#[derive(Deserialize, Clone)]
pub(crate) struct DebounceRule {
    pub include: Vec<String>,
    #[serde(default)]
    pub exclude: Vec<String>,
    pub action: String,
    pub param: String,
    #[serde(default)]
    pub prepend_scheme: Option<String>,
    #[serde(default)]
    pub redirect_url_template: Option<String>,
}

/// `*` glob over a whole string (no other metacharacters).
fn glob(p: &str, t: &str) -> bool {
    let (p, t) = (p.as_bytes(), t.as_bytes());
    let (mut pi, mut ti) = (0, 0);
    let (mut star, mut mark) = (usize::MAX, 0);
    while ti < t.len() {
        if pi < p.len() && p[pi] != b'*' && p[pi] == t[ti] {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == b'*' {
            star = pi;
            mark = ti;
            pi += 1;
        } else if star != usize::MAX {
            pi = star + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

/// WebExtension-style match pattern (`*://*.host/path*`) against a URL.
pub(crate) fn match_pattern(pattern: &str, u: &tauri::Url) -> bool {
    let Some((scheme, rest)) = pattern.split_once("://") else {
        return false;
    };
    if !(scheme == "*" && matches!(u.scheme(), "http" | "https") || scheme == u.scheme()) {
        return false;
    }
    let (hp, pp) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/*"),
    };
    let host = u.host_str().unwrap_or("");
    let host_ok = if hp == "*" {
        true
    } else if let Some(base) = hp.strip_prefix("*.") {
        domain_matches(base, host)
    } else {
        hp == host
    };
    if !host_ok {
        return false;
    }
    let mut path = u.path().to_string();
    if let Some(q) = u.query() {
        path.push('?');
        path.push_str(q);
    }
    glob(pp, &path)
}

/// Rough registrable domain (eTLD+1) for same-site checks: last two labels,
/// or three under a short second-level (co.uk, com.au).
pub(crate) fn site_of(host: &str) -> &str {
    if host.parse::<std::net::IpAddr>().is_ok() || host.starts_with('[') {
        return host;
    }
    let dots: Vec<usize> = host.match_indices('.').map(|(i, _)| i).collect();
    let n = dots.len();
    if n < 2 {
        return host;
    }
    let last = &host[dots[n - 1] + 1..];
    let second = &host[dots[n - 2] + 1..dots[n - 1]];
    if n >= 3 && last.len() == 2 && second.len() <= 3 {
        return &host[dots[n - 3] + 1..];
    }
    &host[dots[n - 2] + 1..]
}

/// Percent-decode; `plus` also maps `+` to a space (query-string form).
fn pct_decode(s: &str, plus: bool) -> String {
    let hex = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push(h * 16 + l);
                i += 3;
                continue;
            }
        }
        out.push(if plus && b[i] == b'+' { b' ' } else { b[i] });
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

enum ParamMatch {
    Exact(String),
    Prefix(String),
    Re(regex::Regex),
}

impl ParamMatch {
    fn new(p: &str) -> Option<Self> {
        if p.len() > 2 && p.starts_with('/') && p.ends_with('/') {
            return regex::Regex::new(&p[1..p.len() - 1]).ok().map(ParamMatch::Re);
        }
        if let Some(pre) = p.strip_suffix('*') {
            return (!pre.is_empty()).then(|| ParamMatch::Prefix(pre.to_string()));
        }
        (!p.is_empty()).then(|| ParamMatch::Exact(p.to_string()))
    }
    fn hit(&self, name: &str, raw: &str) -> bool {
        match self {
            ParamMatch::Exact(s) => s == name,
            ParamMatch::Prefix(s) => name.starts_with(s.as_str()),
            // uBO tests $removeparam regexes against the whole `name=value`.
            ParamMatch::Re(r) => r.is_match(raw),
        }
    }
}

struct CompiledParam {
    host: Option<String>,
    m: Option<ParamMatch>, // None on an exception = every param
    exception: bool,
}

struct CompiledDebounce {
    rule: DebounceRule,
    re: Option<regex::Regex>,
}

// ---------- the index ----------

pub(crate) struct Index {
    data: ShieldsData,
    sc: HostMap,
    exc: HostMap,
    pr: HostMap,
    params: Vec<CompiledParam>,
    query: Vec<QueryRule>,
    debounce: Vec<CompiledDebounce>,
}

impl Index {
    pub(crate) fn new(data: ShieldsData, query: Vec<QueryRule>, debounce: Vec<DebounceRule>) -> Self {
        let params = data
            .removeparam
            .iter()
            .filter_map(|p| {
                let m = ParamMatch::new(&p.param);
                if m.is_none() && !(p.exception && p.param.is_empty()) {
                    return None;
                }
                Some(CompiledParam { host: p.host.clone(), m, exception: p.exception })
            })
            .collect();
        let debounce = debounce
            .into_iter()
            .filter_map(|rule| {
                let re = if rule.action.starts_with("regex-path") {
                    Some(regex::Regex::new(&rule.param).ok()?)
                } else {
                    None
                };
                Some(CompiledDebounce { rule, re })
            })
            .collect();
        let mut q = default_query_rules();
        q.extend(query);
        Index {
            sc: HostMap::build(&data.scriptlets),
            exc: HostMap::build(&data.scriptlet_exc),
            pr: HostMap::build(&data.procedural),
            data,
            params,
            query: q,
            debounce,
        }
    }

    /// The document-start script for `host`, or None when nothing applies.
    pub(crate) fn script_for(&self, host: &str) -> Option<String> {
        let lib = lib();
        let mut off: HashSet<String> = HashSet::new();
        for i in self.exc.lookup(&self.data.scriptlet_exc, host) {
            off.insert(self.data.scriptlet_exc[i].body.clone());
        }
        let mut calls: Vec<&str> = Vec::new();
        let mut sections: Vec<&str> = Vec::new();
        if !off.contains("") {
            let mut seen = HashSet::new();
            for i in self.sc.lookup(&self.data.scriptlets, host) {
                let body = self.data.scriptlets[i].body.as_str();
                let Ok(v) = serde_json::from_str::<Vec<String>>(body) else { continue };
                let Some(sec) = section_for(&v[0]) else { continue };
                if off.contains(&v[0]) || off.contains(body) || !seen.insert(body) {
                    continue;
                }
                if !sections.contains(&sec) {
                    sections.push(sec);
                }
                calls.push(body);
            }
        }
        let mut tasks: Vec<&str> = Vec::new();
        let mut seen = HashSet::new();
        for i in self.pr.lookup(&self.data.procedural, host) {
            let body = self.data.procedural[i].body.as_str();
            if seen.insert(body) {
                tasks.push(body);
            }
        }
        if calls.is_empty() && tasks.is_empty() {
            return None;
        }
        let mut s = String::with_capacity(8 * 1024);
        s.push_str(SCRIPT_MARK);
        s.push_str("(function(){if(location.hostname!==");
        s.push_str(&serde_json::to_string(host).unwrap_or_default());
        s.push_str(")return;\n");
        s.push_str(&lib.core);
        for sec in &sections {
            if let Some(code) = lib.fns.get(*sec) {
                s.push_str(code);
            }
        }
        s.push_str("var C=[");
        s.push_str(&calls.join(","));
        s.push_str("];for(var i=0;i<C.length;i++){var f=S[C[i][0]];if(f)try{f.apply(null,C[i].slice(1))}catch(e){}}\n");
        if !tasks.is_empty() {
            s.push_str(&lib.procedural);
            s.push_str("try{procedural([");
            s.push_str(&tasks.join(","));
            s.push_str("])}catch(e){}\n");
        }
        s.push_str("})();");
        Some(s)
    }

    /// One debounce hop: the destination a tracking redirector would send to.
    fn debounce_once(&self, u: &tauri::Url) -> Option<tauri::Url> {
        for d in &self.debounce {
            let r = &d.rule;
            if !r.include.iter().any(|p| match_pattern(p, u)) || r.exclude.iter().any(|p| match_pattern(p, u)) {
                continue;
            }
            let mut dest = if let Some(re) = &d.re {
                let caps = re.captures(u.path())?;
                if let Some(t) = &r.redirect_url_template {
                    let mut out = t.clone();
                    for gi in (1..caps.len()).rev() {
                        out = out.replace(&format!("${gi}"), caps.get(gi).map(|m| m.as_str()).unwrap_or(""));
                    }
                    out
                } else {
                    let joined = (1..caps.len()).filter_map(|gi| caps.get(gi)).map(|m| m.as_str()).collect::<String>();
                    // Destinations embedded in a path are usually escaped
                    // (`https:%2F%2Fsite%2Fpage`).
                    if joined.contains("://") { joined } else { pct_decode(&joined, false) }
                }
            } else {
                let v = u.query_pairs().find(|(k, _)| k == r.param.as_str()).map(|(_, v)| v.into_owned())?;
                if r.action.contains("base64") {
                    let e = base64::engine::general_purpose::STANDARD
                        .decode(v.as_bytes())
                        .or_else(|_| base64::engine::general_purpose::URL_SAFE.decode(v.as_bytes()))
                        .or_else(|_| base64::engine::general_purpose::STANDARD_NO_PAD.decode(v.as_bytes()))
                        .or_else(|_| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(v.as_bytes()))
                        .ok()?;
                    String::from_utf8(e).ok()?
                } else {
                    v
                }
            };
            if let Some(scheme) = &r.prepend_scheme {
                if !dest.contains("://") {
                    dest = format!("{scheme}://{dest}");
                }
            }
            let next = tauri::Url::parse(&dest).ok()?;
            if !matches!(next.scheme(), "http" | "https") {
                return None;
            }
            // Same-site "redirects" are the site's own routing: leave them.
            if site_of(next.host_str().unwrap_or("")) == site_of(u.host_str().unwrap_or("")) {
                return None;
            }
            return Some(next);
        }
        None
    }

    /// Drop tracking params from the query, keeping every other param byte for
    /// byte (re-encoding through a form serializer can break sites).
    fn strip_params(&self, u: &mut tauri::Url) {
        let Some(q) = u.query() else { return };
        let host = u.host_str().unwrap_or("").to_string();
        let lists: Vec<&QueryRule> = self
            .query
            .iter()
            .filter(|r| r.include.iter().any(|p| match_pattern(p, u)) && !r.exclude.iter().any(|p| match_pattern(p, u)))
            .collect();
        let host_ok = |h: &Option<String>| h.as_deref().map(|h| domain_matches(h, &host)).unwrap_or(true);
        let kept: Vec<&str> = q
            .split('&')
            .filter(|seg| {
                if seg.is_empty() {
                    return false;
                }
                let raw_name = seg.split('=').next().unwrap_or("");
                let name = pct_decode(raw_name, true);
                let from_query = lists.iter().any(|r| {
                    r.params.iter().any(|p| match p.strip_suffix('*') {
                        Some(pre) => name.starts_with(pre),
                        None => *p == name,
                    })
                });
                let excepted = self.params.iter().any(|p| {
                    p.exception && host_ok(&p.host) && p.m.as_ref().map(|m| m.hit(&name, seg)).unwrap_or(true)
                });
                if excepted {
                    return true;
                }
                let from_rules = self
                    .params
                    .iter()
                    .any(|p| !p.exception && host_ok(&p.host) && p.m.as_ref().map(|m| m.hit(&name, seg)).unwrap_or(false));
                !(from_query || from_rules)
            })
            .collect();
        let joined = kept.join("&");
        if joined.len() != q.len() {
            u.set_query(if joined.is_empty() { None } else { Some(&joined) });
        }
    }

    /// The URL a main-frame navigation should load instead, if any: debounced
    /// (up to 3 hops) and stripped. Same-site navigations keep their params
    /// (Brave's rule: sites use them internally).
    pub(crate) fn clean_url(&self, url: &str, initiator: Option<&str>) -> Option<String> {
        let mut u = tauri::Url::parse(url).ok()?;
        if !matches!(u.scheme(), "http" | "https") {
            return None;
        }
        let orig = u.to_string();
        for _ in 0..3 {
            match self.debounce_once(&u) {
                Some(n) => u = n,
                None => break,
            }
        }
        let init_site = initiator
            .and_then(|i| tauri::Url::parse(i).ok())
            .and_then(|i| i.host_str().map(|h| site_of(h).to_string()));
        let same_site = init_site.as_deref() == Some(site_of(u.host_str().unwrap_or("")));
        if !same_site {
            self.strip_params(&mut u);
        }
        let out = u.to_string();
        (out != orig).then_some(out)
    }
}

/// Every Shields user script starts with this, so the native side can find
/// and replace its own script among wry's.
pub(crate) const SCRIPT_MARK: &str = "/*even-shields*/";

static INDEX: RwLock<Option<Arc<Index>>> = RwLock::new(None);

/// (Re)load the index from the cache dir (after a list update, or at launch).
/// Missing files just mean fewer rules: the built-in query filter still works.
pub(crate) fn load(dir: &std::path::Path) {
    let data: ShieldsData = std::fs::read_to_string(dir.join("shields.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let query: Vec<QueryRule> = std::fs::read_to_string(dir.join("query-filter.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let debounce: Vec<DebounceRule> = std::fs::read_to_string(dir.join("debounce.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    let idx = Index::new(data, query, debounce);
    *INDEX.write().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(idx));
}

fn index() -> Option<Arc<Index>> {
    INDEX.read().unwrap_or_else(|e| e.into_inner()).clone()
}

/// What the native nav hook should do for one main-frame navigation.
#[derive(Serialize, Default, Debug)]
pub(crate) struct Decision {
    /// Load this URL instead (navigation is cancelled).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub redirect: Option<String>,
    /// Document-start script for the target host ("" = remove ours).
    pub script: String,
    /// Shields are off for this site: detach the rule lists from the webview.
    pub off: bool,
}

pub(crate) fn decide(url: &str, initiator: Option<&str>, can_rewrite: bool) -> Decision {
    let mut d = Decision::default();
    if !crate::adblock::enabled() {
        return d;
    }
    let Ok(u) = tauri::Url::parse(url) else { return d };
    let Some(host) = u.host_str() else { return d };
    let init_host = initiator.and_then(|i| tauri::Url::parse(i).ok()).and_then(|i| i.host_str().map(String::from));
    if crate::adblock::site_off(host) {
        d.off = true;
        return d;
    }
    let Some(idx) = index() else { return d };
    // A link out of a shields-off site keeps its URL as written.
    let from_off_site = init_host.as_deref().map(crate::adblock::site_off).unwrap_or(false);
    if can_rewrite && !from_off_site {
        if let Some(clean) = idx.clean_url(url, initiator) {
            d.redirect = Some(clean);
            return d;
        }
    }
    d.script = idx.script_for(host).unwrap_or_default();
    d
}

#[cfg(target_os = "macos")]
mod ffi {
    use std::ffi::{CStr, CString};
    use std::os::raw::{c_char, c_int};

    /// Called from adblock.m on every main-frame navigation decision. Returns a
    /// JSON `Decision` the caller frees with `even_shields_free`.
    /// # Safety
    /// `url` / `initiator` are NUL-terminated UTF-8 C strings (initiator may be null).
    #[no_mangle]
    pub extern "C" fn even_shields_decide(url: *const c_char, initiator: *const c_char, can_rewrite: c_int) -> *mut c_char {
        if url.is_null() {
            return std::ptr::null_mut();
        }
        let url = unsafe { CStr::from_ptr(url) }.to_string_lossy().into_owned();
        let init = (!initiator.is_null()).then(|| unsafe { CStr::from_ptr(initiator) }.to_string_lossy().into_owned());
        let d = super::decide(&url, init.as_deref(), can_rewrite != 0);
        let json = serde_json::to_string(&d).unwrap_or_else(|_| "{}".into());
        CString::new(json).map(|c| c.into_raw()).unwrap_or(std::ptr::null_mut())
    }

    /// # Safety
    /// `p` came from `even_shields_decide`.
    #[no_mangle]
    pub extern "C" fn even_shields_free(p: *mut c_char) {
        if !p.is_null() {
            drop(unsafe { CString::from_raw(p) });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hr(inc: &[&str], exc: &[&str], body: &str) -> HostRule {
        HostRule {
            inc: inc.iter().map(|s| s.to_string()).collect(),
            exc: exc.iter().map(|s| s.to_string()).collect(),
            body: body.into(),
        }
    }

    #[test]
    fn library_sections_resolve() {
        for n in ["set-constant", "set", "aopr", "acs", "nostif", "nowoif", "rmnt", "aeld", "no-fetch-if",
                  "json-prune", "trusted-set-cookie", "set-local-storage-item", "trusted-click-element",
                  "nano-sib", "ra.js", "rc", "nowebrtc", "noeval-if", "href-sanitizer"] {
            assert!(section_for(n).is_some(), "{n}");
            assert!(canonical_call_name(n).is_some(), "{n}");
        }
        assert!(section_for("trusted-replace-argument").is_none());
        assert_eq!(canonical_call_name("aopr").as_deref(), Some("abort-on-property-read"));
        assert_eq!(canonical_call_name("rpnt").as_deref(), Some("trusted-replace-node-text"));
        assert!(!lib().core.is_empty() && !lib().procedural.is_empty());
        // every canonical call name must be registered in the JS
        for n in lib().alias.keys() {
            let c = canonical_call_name(n).unwrap();
            assert!(LIB_SRC.contains(&format!("S['{c}']")), "{n} -> {c} not registered");
        }
    }

    #[test]
    fn scriptlet_args() {
        assert_eq!(
            parse_scriptlet("+js(set-constant, ads.enabled, false)").unwrap(),
            vec!["set-constant", "ads.enabled", "false"]
        );
        assert_eq!(
            parse_scriptlet(r"+js(rmnt, script, /a\,b/)").unwrap(),
            vec!["rmnt", "script", "/a,b/"]
        );
        assert_eq!(parse_scriptlet("+js(aopr, 'x y')").unwrap(), vec!["aopr", "x y"]);
        assert_eq!(parse_scriptlet("+js()").unwrap(), Vec::<String>::new());
        assert!(parse_scriptlet("+js(x").is_none());
    }

    #[test]
    fn domain_matching() {
        assert!(domain_matches("example.com", "example.com"));
        assert!(domain_matches("example.com", "www.example.com"));
        assert!(!domain_matches("example.com", "badexample.com"));
        assert!(domain_matches("google.*", "www.google.co.uk"));
        assert!(domain_matches("google.*", "google.de"));
        assert!(!domain_matches("google.*", "google.evil.com"));
        assert_eq!(split_domains("a.com,~b.a.com").unwrap(), (vec!["a.com".into()], vec!["b.a.com".into()]));
        assert!(split_domains("/re/").is_none());
        assert!(split_domains("~/re/").is_none());
    }

    #[test]
    fn host_lookup_and_exceptions() {
        let data = ShieldsData {
            scriptlets: vec![
                hr(&["example.com"], &["sub.example.com"], r#"["set-constant","a","false"]"#),
                hr(&["google.*"], &[], r#"["abort-on-property-read","b"]"#),
                hr(&["other.com"], &[], r#"["abort-on-property-read","c"]"#),
                hr(&["example.com"], &[], r#"["no-such-scriptlet","d"]"#),
            ],
            scriptlet_exc: vec![hr(&["news.example.com"], &[], "set-constant")],
            ..Default::default()
        };
        let idx = Index::new(data, vec![], vec![]);
        let s = idx.script_for("www.example.com").unwrap();
        assert!(s.starts_with(SCRIPT_MARK));
        assert!(s.contains(r#"["set-constant","a","false"]"#));
        assert!(!s.contains("no-such-scriptlet"));
        assert!(!s.contains("\"c\""));
        assert!(s.contains("S['set-constant']"));
        assert!(!s.contains("S['abort-on-property-read']"), "unused scriptlets stay out");
        assert!(idx.script_for("sub.example.com").is_none(), "~exclusion");
        assert!(idx.script_for("news.example.com").is_none(), "#@#+js exception");
        assert!(idx.script_for("www.google.com").unwrap().contains("\"b\""));
        assert!(idx.script_for("unrelated.org").is_none());
    }

    #[test]
    fn procedural_parse() {
        assert_eq!(parse_procedural(".ad"), Cosmetic::Plain);
        assert_eq!(parse_procedural("div:has(> .ad)"), Cosmetic::Plain);
        assert_eq!(parse_procedural("div:not(.x)"), Cosmetic::Plain);
        let Cosmetic::Task(t) = parse_procedural("div.card:has-text(Sponsored)") else { panic!() };
        assert_eq!(t, r#"["div.card",[["has-text","Sponsored"]],"hide"]"#);
        let Cosmetic::Task(t) = parse_procedural("span:has-text(/^Ad$/):upward(2)") else { panic!() };
        assert_eq!(t, r#"["span",[["has-text","/^Ad$/"],["upward","2"]],"hide"]"#);
        let Cosmetic::Task(t) = parse_procedural(".x:upward(.box) > .y:remove()") else { panic!() };
        assert_eq!(t, r#"[".x",[["upward",".box"],["spath"," > .y"]],"remove"]"#);
        let Cosmetic::Task(t) = parse_procedural("body:style(overflow: auto)") else { panic!() };
        assert_eq!(t, r#"["body",[],["style","overflow: auto !important"]]"#);
        let Cosmetic::Task(t) = parse_procedural("div:-abp-contains(Ad)") else { panic!() };
        assert!(t.contains("has-text"));
        assert_eq!(parse_procedural("div:has(span:has-text(Ad))"), Cosmetic::Unsupported);
        assert_eq!(parse_procedural("div:matches-css(display: block)"), Cosmetic::Unsupported);
        assert_eq!(parse_procedural("body:style(background: url(x))"), Cosmetic::Unsupported);
        assert_eq!(parse_procedural(":has-text(Ad)"), Cosmetic::Unsupported);
        assert_eq!(parse_procedural("a[title=\":has-text(\"]"), Cosmetic::Plain);
    }

    #[test]
    fn param_stripping() {
        let data = ShieldsData {
            removeparam: vec![
                ParamRule { host: None, param: "gad_source".into(), exception: false },
                ParamRule { host: Some("reddit.com".into()), param: "ref".into(), exception: false },
                ParamRule { host: Some("keep.com".into()), param: "fbclid".into(), exception: true },
            ],
            ..Default::default()
        };
        let idx = Index::new(data, vec![], vec![]);
        assert_eq!(
            idx.clean_url("https://a.com/p?id=1&fbclid=X&utm_source=n&gad_source=1#frag", None).as_deref(),
            Some("https://a.com/p?id=1#frag")
        );
        assert_eq!(idx.clean_url("https://a.com/p?gclid=1", None).as_deref(), Some("https://a.com/p"));
        assert_eq!(
            idx.clean_url("https://www.reddit.com/r/x?ref=share&q=a%20b", None).as_deref(),
            Some("https://www.reddit.com/r/x?q=a%20b")
        );
        assert_eq!(idx.clean_url("https://www.instagram.com/p/x?igshid=1", None).as_deref(), Some("https://www.instagram.com/p/x"));
        // untouched URLs, exceptions, same-site navigations
        assert!(idx.clean_url("https://a.com/p?id=1&ref=x", None).is_none());
        assert!(idx.clean_url("https://keep.com/?fbclid=1", None).is_none());
        assert!(idx.clean_url("https://a.com/?gclid=1", Some("https://shop.a.com/")).is_none());
        // idempotent: a cleaned URL is not rewritten again (no nav loops)
        let once = idx.clean_url("https://b.com/?fbclid=1&x=2", None).unwrap();
        assert!(idx.clean_url(&once, None).is_none());
    }

    #[test]
    fn debounce() {
        let rules: Vec<DebounceRule> = serde_json::from_str(
            r#"[
              {"include":["*://cc.zdnet.com/v1/otc/*"],"exclude":[],"action":"redirect","param":"url"},
              {"include":["*://x.example/b/*"],"exclude":[],"action":"base64,redirect","param":"u"},
              {"include":["*://*.awstrack.me/L0/*"],"exclude":[],"action":"regex-path","param":"^/L0/([^/]+)/.*$"},
              {"include":["*://y2u.be/*"],"exclude":[],"action":"regex-path-template","param":"^/([^/]+)$","redirect_url_template":"https://www.youtube.com/watch?v=$1"}
            ]"#,
        )
        .unwrap();
        let idx = Index::new(ShieldsData::default(), vec![], rules);
        assert_eq!(
            idx.clean_url("https://cc.zdnet.com/v1/otc/abc?url=https%3A%2F%2Fshop.com%2Fp%3Fgclid%3D9%26id%3D2", None).as_deref(),
            Some("https://shop.com/p?id=2")
        );
        let b64 = base64::engine::general_purpose::STANDARD.encode("https://dest.org/x");
        assert_eq!(
            idx.clean_url(&format!("https://x.example/b/1?u={b64}"), None).as_deref(),
            Some("https://dest.org/x")
        );
        assert_eq!(
            idx.clean_url("https://abc.awstrack.me/L0/https:%2F%2Fnews.org%2Fa/1/xyz", None).as_deref(),
            Some("https://news.org/a")
        );
        assert_eq!(idx.clean_url("https://y2u.be/abc123", None).as_deref(), Some("https://www.youtube.com/watch?v=abc123"));
        // a param that does not hold a URL is left alone
        assert!(idx.clean_url("https://cc.zdnet.com/v1/otc/abc?url=nope", None).is_none());
    }

    #[test]
    fn match_patterns_and_sites() {
        let u = tauri::Url::parse("https://www.tkqlhce.com/click-123?x=1").unwrap();
        assert!(match_pattern("*://www.tkqlhce.com/click-*", &u));
        assert!(!match_pattern("*://www.tkqlhce.com/click-", &u));
        assert!(match_pattern("*://*.tkqlhce.com/*", &u));
        assert!(match_pattern("*://*/*", &u));
        assert_eq!(site_of("a.b.example.co.uk"), "example.co.uk");
        assert_eq!(site_of("www.example.com"), "example.com");
        assert_eq!(site_of("localhost"), "localhost");
        assert_eq!(site_of("10.0.0.1"), "10.0.0.1");
    }

    #[test]
    #[ignore] // EVEN_SHIELDS_SCRIPT_OUT=<file> cargo test --lib -- --ignored emit_test_script
    fn emit_test_script() {
        let lines = [
            "example.com##+js(set-constant, cfg.ads, false)",
            "example.com##+js(aopr, adblockDetector)",
            "example.com##+js(nostif, nostifRan)",
            "example.com##+js(json-prune, ads)",
            "example.com##+js(rmnt, script, BADSCRIPT)",
            "example.com##+js(no-fetch-if, ads.js)",
            "example.com##+js(nowoif)",
            "example.com##+js(acs, document.write, adInline)",
            "example.com##+js(aeld, click, popunder)",
            "example.com##+js(ra, onclick, #ra)",
            "example.com##+js(set-local-storage-item, consent, accepted)",
            "example.com##+js(trusted-click-element, #accept)",
            "example.com##+js(no-xhr-if, tracker)",
        ];
        let mut data = ShieldsData::default();
        for l in lines {
            let (d, body) = l.split_once("##").unwrap();
            let mut call = parse_scriptlet(body).unwrap();
            call[0] = canonical_call_name(&call[0]).unwrap();
            data.scriptlets.push(hr(&[d], &[], &serde_json::to_string(&call).unwrap()));
        }
        for sel in ["div.card:has-text(Sponsored)", "span.lbl:has-text(/^Promo$/):upward(2)", "#rm:remove()", "body:style(overflow: auto)"] {
            let Cosmetic::Task(t) = parse_procedural(sel) else { panic!("{sel}") };
            data.procedural.push(hr(&["example.com"], &[], &t));
        }
        let s = Index::new(data, vec![], vec![]).script_for("example.com").unwrap();
        std::fs::write(std::env::var("EVEN_SHIELDS_SCRIPT_OUT").unwrap(), s).unwrap();
    }
}
