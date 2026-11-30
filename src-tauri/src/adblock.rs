//! Ad blocker engine: turn EasyList/EasyPrivacy, uBlock Origin's and Brave's
//! public lists (Adblock Plus / uBO syntax) into `WKContentRuleList` JSON that
//! WebKit blocks natively, the same content-blocker mechanism Safari ad
//! blockers use. WKWebView can't be asked to intercept subresource requests
//! from Rust, but it CAN compile + run a rule list itself, at the network level,
//! before requests are made (plus simple cosmetic hiding).
//!
//! The list set mirrors Brave Shields' defaults (its list_catalog.json): the
//! "Default Adblock" + "Default Privacy" sources, Brave's unbreak/specific/iOS
//! lists, the cookie-notice blocker, and Brave's first-party list. Rules a
//! content blocker can't express (scriptlets, procedural cosmetics,
//! `$removeparam`) are collected for shields.rs, which runs them per page.
//!
//! This module only does the conversion + fetch + cache (all pure + testable);
//! compiling and attaching the rules to webviews is the native `adblock.m` side.
//!
//! The converter is deliberately CONSERVATIVE: WebKit compiles a list atomically,
//! so one bad rule fails the whole list. We only emit rules we're confident WebKit
//! accepts and skip anything uncertain (regex filters, exotic options), better
//! to block 85% reliably than 95% with a compile failure.

use std::collections::{HashMap, HashSet};
use std::io::Read;
use std::path::PathBuf;
use std::sync::RwLock;
use std::time::Duration;

use serde::Serialize;

use crate::shields::{self, Cosmetic, HostRule, ParamRule, ShieldsData};

/// How a list's network rules are guarded (Brave's `first_party_protections`).
#[derive(Clone, Copy, PartialEq, Debug)]
enum Kind {
    /// General lists: only THIRD-PARTY requests are ever blocked.
    Standard,
    /// Brave's first-party list: written to block a site's own ad/tracking
    /// resources, so it skips the first-party guard (the document guard stays).
    FirstParty,
}

const UBO: &str = "https://raw.githubusercontent.com/uBlockOrigin/uAssets/master/filters";
const BRAVE: &str = "https://raw.githubusercontent.com/brave/adblock-lists/master";

/// Canonical filter lists (raw ABP / uBO text). `{ubo}` / `{brave}` expand to
/// the repos above.
const SOURCES: &[(&str, &str, Kind)] = &[
    ("easylist", "https://easylist.to/easylist/easylist.txt", Kind::Standard),
    ("easyprivacy", "https://easylist.to/easylist/easyprivacy.txt", Kind::Standard),
    // Brave Default Adblock Filters = uBO's filters (filters.txt `!#include`s
    // the per-year files, fetched one by one) + Brave's own lists.
    ("ublock-filters", "{ubo}/filters.txt", Kind::Standard),
    ("ublock-filters-2020", "{ubo}/filters-2020.txt", Kind::Standard),
    ("ublock-filters-2021", "{ubo}/filters-2021.txt", Kind::Standard),
    ("ublock-filters-2022", "{ubo}/filters-2022.txt", Kind::Standard),
    ("ublock-filters-2023", "{ubo}/filters-2023.txt", Kind::Standard),
    ("ublock-filters-2024", "{ubo}/filters-2024.txt", Kind::Standard),
    ("ublock-filters-2025", "{ubo}/filters-2025.txt", Kind::Standard),
    ("ublock-filters-2026", "{ubo}/filters-2026.txt", Kind::Standard),
    ("ublock-quick-fixes", "{ubo}/quick-fixes.txt", Kind::Standard),
    ("ublock-unbreak", "{ubo}/unbreak.txt", Kind::Standard),
    ("brave-unbreak", "{brave}/brave-unbreak.txt", Kind::Standard),
    ("brave-specific", "{brave}/brave-lists/brave-specific.txt", Kind::Standard),
    ("brave-social", "{brave}/brave-lists/brave-social.txt", Kind::Standard),
    // WebKit-specific fixes Brave ships for its iOS (WKWebView) browser.
    ("brave-ios-specific", "{brave}/brave-lists/brave-ios-specific.txt", Kind::Standard),
    // Brave Default Privacy Filters (easyprivacy above + uBO privacy).
    ("ublock-privacy", "{ubo}/privacy.txt", Kind::Standard),
    // Cookie notice blocker.
    ("fanboy-cookiemonster", "https://secure.fanboy.co.nz/fanboy-cookiemonster_ubo.txt", Kind::Standard),
    ("ublock-cookies", "{ubo}/annoyances-cookies.txt", Kind::Standard),
    ("brave-cookie-specific", "{brave}/brave-lists/brave-cookie-specific.txt", Kind::Standard),
    // Brave First Party Adblock Filters.
    ("brave-firstparty", "{brave}/brave-lists/brave-firstparty.txt", Kind::FirstParty),
];

/// Navigation-cleanup data (Brave's JSON formats), cached next to the chunks.
const DATA_SOURCES: &[(&str, &str)] = &[
    ("debounce.json", "{brave}/brave-lists/debounce.json"),
    ("query-filter.json", "{brave}/brave-lists/query-filter.json"),
];

fn expand(url: &str) -> String {
    url.replace("{ubo}", UBO).replace("{brave}", BRAVE)
}

/// WebKit caps rules per compiled list; keep chunks well under it for headroom.
/// Every network chunk also carries all exception rules (see ensure_lists).
const CHUNK: usize = 30_000;
/// Refresh lists at most this often.
const MAX_AGE: Duration = Duration::from_secs(7 * 24 * 60 * 60);

const UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 \
                  (KHTML, like Gecko) Version/17.4 Safari/605.1.15";

// ---------- WKContentRuleList JSON shape ----------

#[derive(Serialize)]
struct Trigger {
    #[serde(rename = "url-filter")]
    url_filter: String,
    #[serde(rename = "url-filter-is-case-sensitive")]
    case_sensitive: bool,
    #[serde(rename = "resource-type", skip_serializing_if = "Option::is_none")]
    resource_type: Option<Vec<String>>,
    #[serde(rename = "load-type", skip_serializing_if = "Option::is_none")]
    load_type: Option<Vec<String>>,
    #[serde(rename = "if-domain", skip_serializing_if = "Option::is_none")]
    if_domain: Option<Vec<String>>,
    #[serde(rename = "unless-domain", skip_serializing_if = "Option::is_none")]
    unless_domain: Option<Vec<String>>,
}

#[derive(Serialize)]
struct Action {
    #[serde(rename = "type")]
    kind: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    selector: Option<String>,
}

#[derive(Serialize)]
struct Rule {
    trigger: Trigger,
    action: Action,
}

// ---------- conversion ----------

/// One domain as WebKit accepts it in if-domain / unless-domain: lowercase
/// ASCII (IDNs punycoded). `None` for entities (`google.*`) and regexes.
fn webkit_domain(d: &str) -> Option<String> {
    if d.is_empty() || d.contains('*') || d.starts_with('/') {
        return None;
    }
    if d.is_ascii() {
        let ok = d.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'.' | b'-' | b'_'));
        return ok.then(|| d.to_ascii_lowercase());
    }
    let u = tauri::Url::parse(&format!("http://{d}/")).ok()?;
    u.host_str().filter(|h| h.is_ascii()).map(String::from)
}

/// Domain lists -> WebKit (if-domain, unless-domain), each `*`-prefixed so it
/// matches subdomains (WebKit semantics). `None` when WebKit can't express the
/// rule safely: it forbids both kinds in one trigger, an exclusion it can't
/// encode would widen the rule, and dropping every inclusion would make the
/// rule global.
fn webkit_domains(inc: &[String], exc: &[String]) -> Option<(Vec<String>, Vec<String>)> {
    let i: Vec<String> = inc.iter().filter_map(|d| webkit_domain(d)).map(|d| format!("*{d}")).collect();
    if !inc.is_empty() && i.is_empty() {
        return None;
    }
    let mut e = Vec::new();
    for d in exc {
        e.push(format!("*{}", webkit_domain(d)?));
    }
    if !i.is_empty() && !e.is_empty() {
        return None;
    }
    Some((i, e))
}

/// ABP `$domain=a.com|~b.com` -> raw (include, exclude).
fn parse_domains(spec: &str) -> Option<(Vec<String>, Vec<String>)> {
    shields::split_domains(&spec.replace('|', ","))
}

/// Translate an ABP url pattern to a WebKit `url-filter` regex. `None` if it
/// shouldn't be converted (regex filter, or it would be too broad to be safe).
fn to_url_filter(pattern: &str) -> Option<String> {
    if pattern.starts_with('/') {
        return None; // /regex/ filter — WebKit's regex dialect differs; skip
    }
    let mut p = pattern;
    let mut out = String::new();
    let mut anchor_end = false;
    if let Some(rest) = p.strip_prefix("||") {
        p = rest;
        out.push_str("^[a-z][a-z0-9+.-]*://([^/?#]+\\.)?"); // domain anchor (any scheme + optional subdomains)
    } else if let Some(rest) = p.strip_prefix('|') {
        p = rest;
        out.push('^');
    }
    if let Some(rest) = p.strip_suffix('|') {
        p = rest;
        anchor_end = true;
    }
    for ch in p.chars() {
        match ch {
            '*' => out.push_str(".*"),
            // ABP separator: any char that isn't part of a domain/path token.
            '^' => out.push_str("[^a-zA-Z0-9._%-]"),
            '.' | '?' | '+' | '$' | '{' | '}' | '(' | ')' | '[' | ']' | '\\' | '/' | '|' => {
                out.push('\\');
                out.push(ch);
            }
            c if c.is_ascii() => out.push(c),
            _ => return None, // non-ascii in a url pattern — skip to be safe
        }
    }
    if anchor_end {
        out.push('$');
    }
    // Reject patterns too broad to block safely.
    let bare = out.trim_start_matches('^');
    if bare.is_empty() || bare == ".*" || out.len() < 3 {
        return None;
    }
    Some(out)
}

/// What one filter line turns into.
enum Parsed {
    /// A WKContentRuleList network rule (block, or ignore-previous-rules).
    Net { rule: Rule, important: bool, exception: bool },
    /// `$removeparam`, applied to navigations by shields.rs.
    Param(ParamRule),
    /// `domains##selector` (plain CSS, incl. native `:has()`).
    Hide { domains: String, selector: String },
    /// `domains#@#selector`.
    HideException { domains: String, selector: String },
    /// `domains##+js(...)`, call[0] already the canonical scriptlet name.
    Scriptlet { domains: String, call: Vec<String> },
    /// `domains#@#+js(...)`: "" = all scriptlets, a name, or an exact call.
    ScriptletException { domains: String, body: String },
    /// `domains##selector:has-text(...)` and friends.
    Procedural { domains: String, task: String },
}

/// Cosmetic separators, longest first so `#@?#` isn't read as `#@#`.
const SEPARATORS: &[&str] = &["#@$?#", "#@?#", "#@$#", "#@%#", "#$?#", "#?#", "#$#", "#%#", "#@#", "##"];

/// Split `domains<sep>body` for cosmetic rules. `None` for network rules
/// (a `#` inside a URL pattern is not a separator: the domains part must look
/// like a comma-separated hostname list).
fn split_cosmetic(line: &str) -> Option<(&str, &'static str, &str)> {
    let mut from = 0;
    while let Some(p) = line[from..].find('#').map(|p| p + from) {
        if let Some(sep) = SEPARATORS.iter().find(|s| line[p..].starts_with(**s)) {
            let domains = &line[..p];
            let plausible = domains.starts_with('/')
                || domains.chars().all(|c| !c.is_ascii() || c.is_ascii_alphanumeric() || ".-_*~,".contains(c));
            return plausible.then(|| (domains, *sep, &line[p + sep.len()..]));
        }
        from = p + 1;
    }
    None
}

/// Selectors the procedural parser passes as plain but WebKit must not get.
const BAD_CSS: &[&str] = &[":-abp-", "+js(", ":style(", ":remove("];

/// Classify one (already preprocessed) filter line, or `None` to skip it.
fn parse_line(line: &str) -> Option<Parsed> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('!') || line.starts_with('[') {
        return None;
    }
    if let Some((domains, sep, body)) = split_cosmetic(line) {
        let body = body.trim();
        let domains = domains.to_string();
        return match sep {
            "##" | "#?#" => {
                if body.starts_with("+js(") {
                    let mut call = shields::parse_scriptlet(body)?;
                    if call.is_empty() {
                        return None;
                    }
                    call[0] = shields::canonical_call_name(&call[0])?;
                    return Some(Parsed::Scriptlet { domains, call });
                }
                if body.is_empty() || body.starts_with('^') {
                    return None; // uBO HTML filtering: needs the response body
                }
                match shields::parse_procedural(body) {
                    Cosmetic::Plain if !BAD_CSS.iter().any(|b| body.contains(b)) => {
                        Some(Parsed::Hide { domains, selector: body.to_string() })
                    }
                    Cosmetic::Task(task) => Some(Parsed::Procedural { domains, task }),
                    _ => None,
                }
            }
            "#@#" | "#@?#" => {
                if body.starts_with("+js(") {
                    let mut call = shields::parse_scriptlet(body)?;
                    let body = match call.len() {
                        0 => String::new(),
                        1 => shields::canonical_call_name(&call[0])?,
                        _ => {
                            call[0] = shields::canonical_call_name(&call[0])?;
                            serde_json::to_string(&call).ok()?
                        }
                    };
                    return Some(Parsed::ScriptletException { domains, body });
                }
                Some(Parsed::HideException { domains, selector: body.to_string() })
            }
            // ABP snippets, AdGuard CSS injection / scriptlets: not supported.
            _ => None,
        };
    }
    convert_network(line)
}

/// Convert one filter line to a WebKit rule, or `None` to skip it. (Single
/// lines, no cross-rule context: used by tests and audits.)
#[cfg(test)]
fn convert_line(line: &str) -> Option<Rule> {
    match parse_line(line)? {
        Parsed::Net { rule, .. } => Some(rule),
        Parsed::Hide { domains, selector } => {
            let (inc, exc) = shields::split_domains(&domains)?;
            elemhide_rule(&inc, &exc, &selector)
        }
        _ => None,
    }
}

/// Convert raw list text line by line (tests and audits).
#[cfg(test)]
fn convert_text(text: &str) -> Vec<Rule> {
    active_lines(text).into_iter().filter_map(convert_line).collect()
}

fn elemhide_rule(inc: &[String], exc: &[String], selector: &str) -> Option<Rule> {
    if selector.is_empty() {
        return None;
    }
    let (inc, exc) = webkit_domains(inc, exc)?;
    Some(Rule {
        trigger: Trigger {
            url_filter: ".*".into(),
            case_sensitive: false,
            resource_type: None,
            load_type: None,
            if_domain: (!inc.is_empty()).then_some(inc),
            unless_domain: (!exc.is_empty()).then_some(exc),
        },
        action: Action { kind: "css-display-none".into(), selector: Some(selector.to_string()) },
    })
}

/// `||host^` (optionally with a trailing `*` or `/`) -> host, for
/// `$removeparam` rules. Anything with a path targets subresources: `None`.
fn removeparam_host(pattern: &str) -> Option<Option<String>> {
    if pattern.is_empty() || pattern == "*" {
        return Some(None);
    }
    let rest = pattern.strip_prefix("||")?;
    let end = rest.find(['^', '/', '*', '?', '|', '$', ':']).unwrap_or(rest.len());
    let (host, tail) = rest.split_at(end);
    if !matches!(tail, "" | "^" | "^*" | "/" | "/*" | "*") || host.ends_with('.') {
        return None;
    }
    Some(Some(webkit_domain(host)?))
}

fn convert_network(line: &str) -> Option<Parsed> {
    let (is_exception, body) = match line.strip_prefix("@@") {
        Some(b) => (true, b),
        None => (false, line),
    };
    if body.starts_with('/') {
        return None; // /regex/ filter
    }
    let (pattern, opts) = match body.split_once('$') {
        Some((p, o)) => (p, Some(o)),
        None => (body, None),
    };
    let mut rtypes: Vec<String> = Vec::new();
    let mut load_type: Option<Vec<String>> = None;
    let mut if_domain: Option<Vec<String>> = None;
    let mut unless_domain: Option<Vec<String>> = None;
    let mut important = false;
    let mut doc = false;
    let mut scoped = false;
    let mut removeparam: Option<String> = None;

    if let Some(o) = opts {
        for raw in o.split(',') {
            let opt = raw.trim();
            let (neg, name) = match opt.strip_prefix('~') {
                Some(n) => (true, n),
                None => (false, opt),
            };
            let rtype = match name {
                "script" => Some("script"),
                "image" => Some("image"),
                "stylesheet" | "css" => Some("style-sheet"),
                "font" => Some("font"),
                "media" => Some("media"),
                "xmlhttprequest" | "xhr" => Some("raw"),
                "subdocument" | "frame" => Some("document"),
                "ping" | "beacon" => Some("ping"),
                "popup" => Some("popup"),
                _ => None,
            };
            if let Some(t) = rtype {
                if neg {
                    return None; // "every type but X" isn't expressible: skip
                }
                rtypes.push(t.into());
                continue;
            }
            match name {
                "third-party" | "3p" => {
                    load_type = Some(vec![if neg { "first-party" } else { "third-party" }.into()])
                }
                "first-party" | "1p" => {
                    load_type = Some(vec![if neg { "third-party" } else { "first-party" }.into()])
                }
                "doc" | "document" => doc = true,
                "important" => important = true,
                // Modifiers we can safely ignore (keep the rule).
                "match-case" => {}
                n if !n.is_empty() && n.chars().all(|c| c == '_') => {} // uBO no-op option
                "removeparam" => removeparam = Some(String::new()),
                s if s.starts_with("removeparam=") => removeparam = Some(s["removeparam=".len()..].to_string()),
                s if s.starts_with("domain=") || s.starts_with("from=") => {
                    let spec = s.split_once('=').map(|(_, v)| v).unwrap_or("");
                    let (inc, exc) = parse_domains(spec)?;
                    let (inc, exc) = webkit_domains(&inc, &exc)?;
                    scoped = true;
                    if_domain = (!inc.is_empty()).then_some(inc);
                    unless_domain = (!exc.is_empty()).then_some(exc);
                }
                // Anything else (object, websocket, csp, redirect, redirect-rule,
                // denyallow, to, header, elemhide, generichide, all, ...) → skip
                // the rule rather than risk wrong/over-broad blocking or a
                // compile failure.
                _ => return None,
            }
        }
    }
    if let Some(param) = removeparam {
        // Navigation-only: a rule scoped by the initiating site, or by a
        // subresource type, has no meaning for a top-level navigation.
        if scoped || !rtypes.is_empty() || param.starts_with('~') || (param.is_empty() && !is_exception) {
            return None;
        }
        let host = removeparam_host(pattern)?;
        return Some(Parsed::Param(ParamRule { host, param, exception: is_exception }));
    }
    if doc {
        return None; // never block a top-level document
    }
    let url_filter = if pattern.is_empty() || pattern == "*" {
        // `*$script,domain=x`: everything of a type, but only on listed sites.
        if_domain.as_ref()?;
        ".*".to_string()
    } else {
        to_url_filter(pattern)?
    };
    Some(Parsed::Net {
        rule: Rule {
            trigger: Trigger {
                url_filter,
                case_sensitive: false,
                resource_type: (!rtypes.is_empty()).then_some(rtypes),
                load_type,
                if_domain,
                unless_domain,
            },
            action: Action {
                kind: if is_exception { "ignore-previous-rules" } else { "block" }.into(),
                selector: None,
            },
        },
        important,
        exception: is_exception,
    })
}

// ---------- uBO preprocessor (`!#if` / `!#else` / `!#endif`) ----------

/// Environment tokens true for Even: a uBO-compatible WebKit engine.
fn pp_true(cond: &str) -> bool {
    cond.split("||").any(|alt| {
        alt.split("&&").all(|t| {
            let t = t.trim().trim_matches(|c| c == '(' || c == ')').trim();
            let (neg, t) = match t.strip_prefix('!') {
                Some(r) => (true, r.trim()),
                None => (false, t),
            };
            matches!(t, "ext_ublock" | "env_safari" | "cap_user_stylesheet") != neg
        })
    })
}

/// The lines a uBO-aware engine would see, with inactive `!#if` blocks dropped.
fn active_lines(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut stack: Vec<(bool, bool)> = Vec::new(); // (branch taken, parent active)
    let mut active = true;
    for line in text.lines() {
        let t = line.trim();
        if let Some(c) = t.strip_prefix("!#if ") {
            let taken = pp_true(c);
            stack.push((taken, active));
            active = active && taken;
        } else if t == "!#else" {
            if let Some(top) = stack.last_mut() {
                top.0 = !top.0;
                active = top.1 && top.0;
            }
        } else if t == "!#endif" {
            if let Some(top) = stack.pop() {
                active = top.1;
            }
        } else if active && !t.is_empty() && !t.starts_with('!') {
            out.push(t);
        }
    }
    out
}

/// `rule$opts,badfilter` -> the rule text it cancels.
fn badfilter_target(line: &str) -> Option<String> {
    let (p, o) = line.split_once('$')?;
    let opts: Vec<&str> = o.split(',').filter(|x| x.trim() != "badfilter").collect();
    if opts.len() == o.split(',').count() {
        return None;
    }
    Some(if opts.is_empty() { p.to_string() } else { format!("{p}${}", opts.join(",")) })
}

/// Everything collected from all lists, before chunking.
#[derive(Default)]
struct Build {
    block: Vec<Rule>,
    block_fp: Vec<Rule>,
    important: Vec<Rule>,
    exceptions: Vec<Rule>,
    hide: Vec<(String, String)>,
    hide_exc: HashMap<String, Vec<String>>,
    shields: ShieldsData,
    /// (scriptlet rules seen, scriptlet rules Even can run)
    scriptlets: (usize, usize),
}

impl Build {
    fn from_lists(texts: &[(String, Kind)]) -> Build {
        let lists: Vec<(Vec<&str>, Kind)> = texts.iter().map(|(t, k)| (active_lines(t), *k)).collect();
        let bad: HashSet<String> =
            lists.iter().flat_map(|(ls, _)| ls.iter().filter_map(|l| badfilter_target(l))).collect();
        let mut b = Build::default();
        let mut seen: HashSet<&str> = HashSet::new();
        for (lines, kind) in &lists {
            for &line in lines {
                if bad.contains(line) || !seen.insert(line) {
                    continue;
                }
                let is_js = line.contains("##+js(");
                if is_js {
                    b.scriptlets.0 += 1;
                }
                let Some(p) = parse_line(line) else { continue };
                b.add(p, *kind);
                if is_js {
                    b.scriptlets.1 += 1;
                }
            }
        }
        b
    }

    fn add(&mut self, p: Parsed, kind: Kind) {
        match p {
            Parsed::Net { rule, exception: true, .. } => self.exceptions.push(rule),
            Parsed::Net { rule, important: true, .. } if kind == Kind::Standard => self.important.push(rule),
            Parsed::Net { rule, .. } => match kind {
                Kind::Standard => self.block.push(rule),
                Kind::FirstParty => self.block_fp.push(rule),
            },
            Parsed::Param(r) => self.shields.removeparam.push(r),
            Parsed::Hide { domains, selector } => self.hide.push((domains, selector)),
            Parsed::HideException { domains, selector } => {
                let list = self.hide_exc.entry(selector).or_default();
                match shields::split_domains(&domains) {
                    Some((inc, _)) if !inc.is_empty() => list.extend(inc),
                    Some(_) => list.push(String::new()),
                    None => {}
                }
            }
            Parsed::Scriptlet { domains, call } => {
                if let (Some((inc, exc)), Ok(body)) = (shields::split_domains(&domains), serde_json::to_string(&call)) {
                    self.shields.scriptlets.push(HostRule { inc, exc, body });
                }
            }
            Parsed::ScriptletException { domains, body } => {
                // A generic exception would switch scriptlets off everywhere.
                if let Some((inc, exc)) = shields::split_domains(&domains).filter(|(i, _)| !i.is_empty()) {
                    self.shields.scriptlet_exc.push(HostRule { inc, exc, body });
                }
            }
            Parsed::Procedural { domains, task } => {
                // Site-specific only: a generic procedural rule would run its
                // observer on every page.
                if let Some((inc, exc)) = shields::split_domains(&domains).filter(|(i, _)| !i.is_empty()) {
                    self.shields.procedural.push(HostRule { inc, exc, body: task });
                }
            }
        }
    }

    /// Element-hiding rules with `#@#` exceptions folded in: a generic rule gets
    /// the excepted sites as unless-domain, a site-scoped one loses them.
    fn cosmetic_rules(&self) -> Vec<Rule> {
        let mut out = Vec::new();
        for (domains, sel) in &self.hide {
            let Some((mut inc, mut exc)) = shields::split_domains(domains) else { continue };
            if let Some(ex) = self.hide_exc.get(sel) {
                if ex.iter().any(|d| d.is_empty()) {
                    continue; // excepted everywhere
                }
                if inc.is_empty() {
                    exc.extend(ex.iter().cloned());
                } else {
                    inc.retain(|d| !ex.iter().any(|e| shields::domain_matches(e, d)));
                    if inc.is_empty() {
                        continue;
                    }
                }
            }
            if let Some(r) = elemhide_rule(&inc, &exc, sel) {
                out.push(r);
            }
        }
        out
    }
}

/// Un-blocks a FIRST-PARTY document load — the page you navigate to always
/// opens, but a THIRD-PARTY document (a redirect/popup ad to another domain)
/// stays blockable. (Was un-blocking every document, which let redirect ads
/// through.)
fn doc_guard() -> Rule {
    Rule {
        trigger: Trigger {
            url_filter: ".*".into(),
            case_sensitive: false,
            resource_type: Some(vec!["document".into()]),
            load_type: Some(vec!["first-party".into()]),
            if_domain: None,
            unless_domain: None,
        },
        action: Action { kind: "ignore-previous-rules".into(), selector: None },
    }
}

/// Never block a FIRST-PARTY load — the page's own resources (its scripts, CSS,
/// images) always load, so a JS-rendered page still renders. A false-positive
/// block rule hitting the page's own script was blanking pages; only third-party
/// requests (ads/trackers) are ever blocked by the general lists. (Brave's
/// first-party list skips this guard: see Kind::FirstParty.)
fn first_party_guard() -> Rule {
    Rule {
        trigger: Trigger {
            url_filter: ".*".into(),
            case_sensitive: false,
            resource_type: None,
            load_type: Some(vec!["first-party".into()]),
            if_domain: None,
            unless_domain: None,
        },
        action: Action { kind: "ignore-previous-rules".into(), selector: None },
    }
}

/// Shields off for these sites: appended last to EVERY list, so it overrides
/// both blocking and element hiding on pages of those sites (`if-domain`
/// matches the page's domain, including subdomains).
fn allow_rule(sites: &[String]) -> Rule {
    Rule {
        trigger: Trigger {
            url_filter: ".*".into(),
            case_sensitive: false,
            resource_type: None,
            load_type: None,
            if_domain: Some(sites.iter().map(|s| format!("*{s}")).collect()),
            unless_domain: None,
        },
        action: Action { kind: "ignore-previous-rules".into(), selector: None },
    }
}

// ---------- fetch + cache + chunk ----------

pub(crate) fn dir() -> Option<PathBuf> {
    let home = crate::home_var().ok()?;
    let d = PathBuf::from(home).join(".even").join("adblock");
    let _ = std::fs::create_dir_all(&d);
    Some(d)
}

fn get(url: &str) -> Option<String> {
    let resp = ureq::builder()
        .timeout(Duration::from_secs(20))
        .redirects(5)
        .build()
        .get(url)
        .set("User-Agent", UA)
        .call()
        .ok()?;
    let mut buf = Vec::new();
    resp.into_reader().take(16 * 1024 * 1024).read_to_end(&mut buf).ok()?;
    String::from_utf8(buf).ok()
}

/// A converted chunk before the per-site allowlist is applied.
#[derive(Serialize, serde::Deserialize)]
struct BaseChunk {
    file: String,
    hash: u64,
}

/// True if a complete conversion (base.json) is present and fresh enough to
/// skip a refetch.
fn fresh(dir: &std::path::Path) -> bool {
    let Ok(meta) = std::fs::metadata(dir.join("base.json")) else {
        return false;
    };
    meta.modified()
        .ok()
        .and_then(|m| m.elapsed().ok())
        .map(|age| age < MAX_AGE)
        .unwrap_or(false)
}

/// Fetch every list + convert. Returns the base chunks' JSON (network chunks
/// first) and the page-side data.
fn convert_all(texts: &[(String, Kind)]) -> (Vec<String>, Build) {
    let b = Build::from_lists(texts);
    // Network chunks:
    //  - each carries ALL exception rules after its block rules, because
    //    `ignore-previous-rules` only reaches earlier rules of its own list;
    //  - `$important` rules come after the exceptions (uBO: they win);
    //  - the general lists end with the first-party + document guards, so the
    //    page and its OWN resources always load while THIRD-PARTY requests,
    //    including redirect/popup ad navigations, stay blockable. Brave's
    //    first-party list keeps only the document guard.
    // Cosmetic chunks get NO guards: `ignore-previous-rules` is per-list, so
    // keeping them in their own lists means the network guards don't reset
    // (disable) the element-hiding. They only hide elements, never block a
    // load, so they can't blank a page.
    let doc = doc_guard();
    let fp = first_party_guard();
    let mut out = Vec::new();
    let mut emit = |refs: Vec<&Rule>| {
        if let Ok(json) = serde_json::to_string(&refs) {
            out.push(json);
        }
    };
    for chunk in b.block.chunks(CHUNK) {
        let mut refs: Vec<&Rule> = chunk.iter().collect();
        refs.extend(b.exceptions.iter());
        refs.extend(b.important.iter());
        refs.push(&doc);
        refs.push(&fp);
        emit(refs);
    }
    for chunk in b.block_fp.chunks(CHUNK) {
        let mut refs: Vec<&Rule> = chunk.iter().collect();
        refs.extend(b.exceptions.iter());
        refs.push(&doc);
        emit(refs);
    }
    let cosmetic = b.cosmetic_rules();
    for chunk in cosmetic.chunks(CHUNK) {
        emit(chunk.iter().collect());
    }
    (out, b)
}

/// Fetch (if stale) + convert + chunk the lists to `~/.even/adblock/base-N.json`
/// (+ shields.json for the page side), then materialize the final chunks with
/// the per-site allowlist. Returns the chunk count. The native side compiles
/// each chunk by identifier and attaches it to webviews.
pub(crate) fn ensure_lists(force: bool) -> Result<usize, String> {
    let dir = dir().ok_or("no home dir")?;
    if !force && fresh(&dir) {
        shields::load(&dir);
        return materialize(&dir);
    }

    let mut texts: Vec<(String, Kind)> = Vec::new();
    for (_name, url, kind) in SOURCES {
        if let Some(text) = get(&expand(url)) {
            texts.push((text, *kind));
        }
    }
    if texts.is_empty() {
        return Err("could not fetch any filter list".into());
    }
    for (file, url) in DATA_SOURCES {
        if let Some(text) = get(&expand(url)) {
            if serde_json::from_str::<serde_json::Value>(&text).is_ok() {
                let _ = std::fs::write(dir.join(file), text);
            }
        }
    }

    let (chunks, built) = convert_all(&texts);
    let mut base = Vec::new();
    for (n, json) in chunks.iter().enumerate() {
        let file = format!("base-{n}.json");
        std::fs::write(dir.join(&file), json).map_err(|e| e.to_string())?;
        base.push(BaseChunk { file, hash: fnv1a(json.as_bytes()) });
    }
    // Drop base chunks left over from a longer previous conversion.
    for n in chunks.len().. {
        if std::fs::remove_file(dir.join(format!("base-{n}.json"))).is_err() {
            break;
        }
    }
    std::fs::write(
        dir.join("shields.json"),
        serde_json::to_string(&built.shields).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    std::fs::write(dir.join("base.json"), serde_json::to_string(&base).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    shields::load(&dir);
    materialize(&dir)
}

/// Write the final chunks (`even-adblock-N-<hash>.json`) = base chunk + the
/// shields-off allowlist rule, and the manifest the native side compiles.
/// Identifiers change only when a chunk's content does, so WebKit's compiled
/// cache is reused across launches. Removes chunk files no longer listed.
fn materialize(dir: &std::path::Path) -> Result<usize, String> {
    let base: Vec<BaseChunk> = std::fs::read_to_string(dir.join("base.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .ok_or("no converted lists")?;
    let sites = allowlist();
    let extra = if sites.is_empty() {
        None
    } else {
        Some(serde_json::to_string(&allow_rule(&sites)).map_err(|e| e.to_string())?)
    };
    let salt = fnv1a(extra.as_deref().unwrap_or("").as_bytes());
    let mut ids: Vec<String> = Vec::new();
    for (n, b) in base.iter().enumerate() {
        let id = format!("even-adblock-{n}-{:x}", fnv1a(format!("{:x}{:x}", b.hash, salt).as_bytes()));
        let path = dir.join(format!("{id}.json"));
        if !path.exists() {
            let json = std::fs::read_to_string(dir.join(&b.file)).map_err(|e| e.to_string())?;
            let json = match &extra {
                Some(r) => splice_rule(&json, r),
                None => json,
            };
            std::fs::write(&path, json).map_err(|e| e.to_string())?;
        }
        ids.push(id);
    }
    std::fs::write(
        dir.join("manifest.json"),
        serde_json::to_string(&ids).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let name = e.file_name().to_string_lossy().into_owned();
            let id = name.strip_suffix(".json").filter(|n| n.starts_with("even-adblock-"));
            if let Some(id) = id {
                if !ids.iter().any(|i| i == id) {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
    }
    Ok(ids.len())
}

/// Append one rule (JSON object) to a JSON array of rules.
fn splice_rule(list: &str, rule: &str) -> String {
    let t = list.trim_end();
    let Some(body) = t.strip_suffix(']') else {
        return list.to_string();
    };
    if body.trim_end().ends_with('[') {
        format!("{body}{rule}]")
    } else {
        format!("{body},{rule}]")
    }
}

/// Force a re-fetch + reconvert of the filter lists (the UI's "update" action),
/// then recompile. Returns the number of compiled chunks. Runs off the async
/// runtime (blocking network + parse).
#[tauri::command]
pub async fn adblock_update() -> Result<usize, String> {
    tauri::async_runtime::spawn_blocking(|| {
        let n = ensure_lists(true)?;
        compile_all();
        Ok(n)
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Small content hash for cache-busting chunk identifiers (not security-sensitive).
fn fnv1a(bytes: &[u8]) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325;
    for &b in bytes {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

// ---------- per-site allowlist ("shields off for this site") ----------

static ALLOW: RwLock<Vec<String>> = RwLock::new(Vec::new());

fn allowlist_path() -> Option<PathBuf> {
    dir().map(|d| d.join("allowlist.json"))
}

fn allowlist() -> Vec<String> {
    ALLOW.read().unwrap_or_else(|e| e.into_inner()).clone()
}

fn load_allowlist() {
    let list: Vec<String> = allowlist_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    *ALLOW.write().unwrap_or_else(|e| e.into_inner()) = list;
}

/// True if Shields are off for `host` (the site or one of its parents is
/// allowlisted).
pub(crate) fn site_off(host: &str) -> bool {
    let h = host.to_ascii_lowercase();
    ALLOW.read().unwrap_or_else(|e| e.into_inner()).iter().any(|a| shields::domain_matches(a, &h))
}

/// The allowlist key for a page URL (or bare host): its host, punycoded, minus
/// a leading `www.` so the toggle covers the whole site.
fn site_key(url: &str) -> Option<String> {
    let host = match tauri::Url::parse(url) {
        Ok(u) if matches!(u.scheme(), "http" | "https") => u.host_str()?.to_string(),
        Ok(_) => return None,
        Err(_) => url.trim().to_string(),
    };
    let host = webkit_domain(&host.to_ascii_lowercase())?;
    let host = host.strip_prefix("www.").unwrap_or(&host).to_string();
    (host.contains('.') || host == "localhost").then_some(host)
}

// ---------- native bridge (compile + attach) ----------

use std::sync::atomic::{AtomicBool, Ordering};

// ON by default. The first-party guard keeps the page + its own resources
// loading (only THIRD-PARTY requests — incl. redirect/popup ad navigations —
// are blocked), and cosmetic rules live in their own guardless lists so they
// hide ads without ever blanking a page. Opt out via the toolbar shield.
static ENABLED: AtomicBool = AtomicBool::new(true);

/// The global Shields switch (also gates scriptlets + URL cleanup in shields.rs).
pub(crate) fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

#[cfg(target_os = "macos")]
mod ffi {
    use std::os::raw::{c_char, c_int};
    extern "C" {
        pub fn even_adblock_compile(dir: *const c_char, ids: *const *const c_char, n: c_int);
        pub fn even_adblock_attach(wv: *mut std::ffi::c_void);
        pub fn even_adblock_set_enabled(enabled: c_int);
    }
}

fn enabled_path() -> Option<PathBuf> {
    dir().map(|d| d.join("enabled"))
}

/// Load the persisted on/off setting (default ON) into the atomic.
fn load_enabled() -> bool {
    let on = enabled_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .map(|s| s.trim() != "0")
        .unwrap_or(true);
    ENABLED.store(on, Ordering::Relaxed);
    on
}

fn set_native_enabled(on: bool) {
    #[cfg(target_os = "macos")]
    unsafe {
        ffi::even_adblock_set_enabled(if on { 1 } else { 0 })
    };
    #[cfg(not(target_os = "macos"))]
    let _ = on;
}

/// Compile every chunk in the manifest natively (cached by WebKit) and attach to
/// open webviews. The native side dispatches to the main thread, so this is safe
/// to call from a worker thread.
pub(crate) fn compile_all() {
    #[cfg(target_os = "macos")]
    {
        let Some(d) = dir() else {
            return;
        };
        let Ok(s) = std::fs::read_to_string(d.join("manifest.json")) else {
            return;
        };
        let Ok(ids) = serde_json::from_str::<Vec<String>>(&s) else {
            return;
        };
        if ids.is_empty() {
            return;
        }
        let Ok(dir_c) = std::ffi::CString::new(d.to_string_lossy().as_bytes()) else {
            return;
        };
        let id_cs: Vec<std::ffi::CString> =
            ids.iter().filter_map(|i| std::ffi::CString::new(i.as_str()).ok()).collect();
        let ptrs: Vec<*const std::os::raw::c_char> = id_cs.iter().map(|c| c.as_ptr()).collect();
        unsafe { ffi::even_adblock_compile(dir_c.as_ptr(), ptrs.as_ptr(), ptrs.len() as i32) };
    }
}

/// Attach the ad-block rule lists to a freshly-created tab or app webview.
/// (Scriptlets + URL cleanup ride on the navigation-delegate proxy that
/// `bridge::install_cookie_ports_fix` installs on the same webviews.)
pub(crate) fn attach<R: tauri::Runtime>(webview: &tauri::Webview<R>) {
    #[cfg(target_os = "macos")]
    {
        let _ = webview.with_webview(|pw| unsafe { ffi::even_adblock_attach(pw.inner()) });
    }
    #[cfg(not(target_os = "macos"))]
    let _ = webview;
}

/// On startup: load the settings, ensure lists are present (fetch if stale), and
/// compile + attach. Runs off-thread so the network fetch never blocks launch.
pub(crate) fn spawn_init() {
    std::thread::spawn(|| {
        let on = load_enabled();
        set_native_enabled(on);
        load_allowlist();
        // Page-side rules from the last conversion work while a refetch runs.
        if let Some(d) = dir() {
            shields::load(&d);
        }
        let _ = ensure_lists(false);
        compile_all();
    });
}

#[derive(serde::Serialize)]
pub struct AdblockStatus {
    enabled: bool,
    chunks: usize,
}

/// Toggle blocking on/off (persisted). Applies live to open tabs.
#[tauri::command]
pub fn adblock_set_enabled(enabled: bool) {
    ENABLED.store(enabled, Ordering::Relaxed);
    if let Some(p) = enabled_path() {
        let _ = std::fs::write(p, if enabled { "1" } else { "0" });
    }
    set_native_enabled(enabled);
}

#[derive(serde::Serialize)]
pub struct SiteStatus {
    /// The site key the toggle applies to (None: not a web page).
    host: Option<String>,
    /// Shields are off for this site.
    off: bool,
}

/// Per-site Shields state for a page URL (the toolbar shield's menu).
#[tauri::command]
pub fn adblock_site_status(url: String) -> SiteStatus {
    let host = site_key(&url);
    let off = host.as_deref().map(site_off).unwrap_or(false);
    SiteStatus { host, off }
}

/// Turn Shields on/off for one site (persisted in ~/.even/adblock/allowlist.json).
/// Scriptlets and URL cleanup follow immediately (next navigation); the native
/// side also detaches the rule lists from that site's tabs on their next load,
/// and the recompiled lists carry an `ignore-previous-rules` + `if-domain` rule
/// for the site. The caller reloads the tab.
#[tauri::command]
pub async fn adblock_site_set(url: String, enabled: bool) -> Result<SiteStatus, String> {
    let host = site_key(&url).ok_or("not a website")?;
    {
        let mut list = ALLOW.write().unwrap_or_else(|e| e.into_inner());
        list.retain(|h| h != &host);
        if !enabled {
            list.push(host.clone());
            list.sort();
        }
        if let Some(p) = allowlist_path() {
            std::fs::write(p, serde_json::to_string(&*list).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?;
        }
    }
    tauri::async_runtime::spawn_blocking(|| {
        if let Some(d) = dir() {
            if materialize(&d).is_ok() {
                compile_all();
            }
        }
    });
    Ok(SiteStatus { off: site_off(&host), host: Some(host) })
}

#[tauri::command]
pub fn adblock_status() -> AdblockStatus {
    let chunks = dir()
        .and_then(|d| std::fs::read_to_string(d.join("manifest.json")).ok())
        .and_then(|s| serde_json::from_str::<Vec<String>>(&s).ok())
        .map(|v| v.len())
        .unwrap_or(0);
    AdblockStatus { enabled: ENABLED.load(Ordering::Relaxed), chunks }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn url_filter_of(line: &str) -> Option<String> {
        let rule = convert_line(line)?;
        Some(rule.trigger.url_filter)
    }

    #[test]
    fn skips_comments_and_headers() {
        assert!(convert_line("! a comment").is_none());
        assert!(convert_line("[Adblock Plus 2.0]").is_none());
        assert!(convert_line("").is_none());
    }

    #[test]
    fn domain_anchor() {
        let f = url_filter_of("||doubleclick.net^").unwrap();
        assert!(f.starts_with('^'));
        assert!(f.contains("doubleclick\\.net"));
        // separator becomes a non-token char class, not a literal ^
        assert!(f.contains("[^a-zA-Z0-9._%-]"));
    }

    #[test]
    fn third_party_and_type() {
        let r = convert_line("||ads.example.com^$third-party,script").unwrap();
        assert_eq!(r.action.kind, "block");
        assert_eq!(r.trigger.load_type.as_deref(), Some(&["third-party".to_string()][..]));
        assert_eq!(r.trigger.resource_type.as_deref(), Some(&["script".to_string()][..]));
    }

    #[test]
    fn exception_rule() {
        let r = convert_line("@@||example.com/ads.js").unwrap();
        assert_eq!(r.action.kind, "ignore-previous-rules");
    }

    #[test]
    fn elemhide_with_domain() {
        let r = convert_line("example.com##.ad-banner").unwrap();
        assert_eq!(r.action.kind, "css-display-none");
        assert_eq!(r.action.selector.as_deref(), Some(".ad-banner"));
        assert_eq!(r.trigger.if_domain.as_deref(), Some(&["*example.com".to_string()][..]));
    }

    #[test]
    fn generic_elemhide() {
        let r = convert_line("##.sponsored").unwrap();
        assert_eq!(r.action.kind, "css-display-none");
        assert!(r.trigger.if_domain.is_none());
    }

    #[test]
    fn skips_procedural_and_regex() {
        assert!(convert_line("/banner\\d+/").is_none());
        assert!(convert_line("example.com##.box:has-text(Ad)").is_none());
        assert!(convert_line("@@||x.com^$generichide").is_none());
        assert!(convert_line("example.com##^script:has-text(ad)").is_none());
        assert!(convert_line("example.com#$#abort-on-property-read x").is_none());
    }

    #[test]
    fn native_has_and_extended_syntax_go_to_webkit() {
        let r = convert_line("example.com##.box:has(> .ad)").unwrap();
        assert_eq!(r.action.selector.as_deref(), Some(".box:has(> .ad)"));
        let r = convert_line("example.com#?#.ad").unwrap();
        assert_eq!(r.action.kind, "css-display-none");
    }

    #[test]
    fn cosmetic_domains_are_comma_separated() {
        let r = convert_line("a.com,b.com##.ad").unwrap();
        assert_eq!(r.trigger.if_domain.unwrap(), vec!["*a.com".to_string(), "*b.com".to_string()]);
        // entity-only domains can't be expressed in WebKit: skip, never widen
        assert!(convert_line("google.*##.ad").is_none());
        // a mixed list keeps the expressible part
        let r = convert_line("google.*,a.com##.ad").unwrap();
        assert_eq!(r.trigger.if_domain.unwrap(), vec!["*a.com".to_string()]);
        // IDN -> punycode
        let r = convert_line("b\u{fc}cher.de##.ad").unwrap();
        assert_eq!(r.trigger.if_domain.unwrap(), vec!["*xn--bcher-kva.de".to_string()]);
    }

    #[test]
    fn ubo_options() {
        let r = convert_line("||t.example^$3p,xhr").unwrap();
        assert_eq!(r.trigger.load_type.unwrap(), vec!["third-party".to_string()]);
        assert_eq!(r.trigger.resource_type.unwrap(), vec!["raw".to_string()]);
        let r = convert_line("||t.example/ads.js$1p").unwrap();
        assert_eq!(r.trigger.load_type.unwrap(), vec!["first-party".to_string()]);
        // negated types used to be read as positive: now skipped
        assert!(convert_line("||x.com^$~script").is_none());
        assert!(convert_line("||x.com^$redirect=noop.js").is_none());
        assert!(convert_line("||x.com^$doc").is_none());
        // a whole-type rule is fine only when scoped to sites
        let r = convert_line("*$script,3p,domain=site.com").unwrap();
        assert_eq!(r.trigger.url_filter, ".*");
        assert!(convert_line("*$script,3p").is_none());
    }

    #[test]
    fn line_routing() {
        assert!(matches!(parse_line("example.com##+js(aopr, ads)"), Some(Parsed::Scriptlet { .. })));
        assert!(parse_line("example.com##+js(trusted-replace-argument, x)").is_none());
        assert!(matches!(parse_line("example.com#@#+js()"), Some(Parsed::ScriptletException { .. })));
        assert!(matches!(parse_line("example.com##div:has-text(Ad)"), Some(Parsed::Procedural { .. })));
        assert!(matches!(parse_line("$removeparam=gclid"), Some(Parsed::Param(_))));
        assert!(matches!(parse_line("||reddit.com^$doc,removeparam=ref"), Some(Parsed::Param(_))));
        assert!(parse_line("||x.com/gtag/js?id=$removeparam=gtm").is_none());
        assert!(parse_line("||x.com^$xhr,removeparam=a").is_none());
        // a '#' inside a URL pattern is not a cosmetic separator
        assert!(matches!(parse_line("||x.com/a##b"), Some(Parsed::Net { .. })));
    }

    #[test]
    fn preprocessor() {
        let text = "a\n!#if env_firefox\nb\n!#else\nc\n!#endif\n!#if !ext_ubol\nd\n!#if cap_html_filtering\ne\n!#endif\n!#endif\nf";
        assert_eq!(active_lines(text), vec!["a", "c", "d", "f"]);
    }

    #[test]
    fn build_folds_exceptions_and_badfilter() {
        let list = "||ads.example^\n||ads.example^$badfilter\n||t.example^\n@@||t.example/ok^\n\
                    ##.ad\nsite.com#@#.ad\na.com,b.com##.x\nb.com#@#.x\nall.com##.gone\n#@#.gone\n\
                    ||fp.example/track.js$1p";
        let lists = vec![(list.to_string(), Kind::Standard), ("||own.example/ad.js".to_string(), Kind::FirstParty)];
        let b = Build::from_lists(&lists);
        assert_eq!(b.block.len(), 2, "badfilter removed ||ads.example^");
        assert_eq!(b.exceptions.len(), 1);
        assert_eq!(b.block_fp.len(), 1);
        let c = b.cosmetic_rules();
        assert_eq!(c.len(), 2);
        assert_eq!(c[0].trigger.unless_domain.as_deref().unwrap(), &["*site.com".to_string()]);
        assert_eq!(c[1].trigger.if_domain.as_deref().unwrap(), &["*a.com".to_string()]);
        let (chunks, _) = convert_all(&lists);
        assert_eq!(chunks.len(), 3);
        // general chunk: blocks, then exceptions, then both guards last
        assert!(chunks[0].contains("first-party"));
        assert!(chunks[0].find("t\\\\.example").unwrap() < chunks[0].find("ignore-previous-rules").unwrap());
        // first-party chunk: document guard only, no blanket first-party guard
        let fp: serde_json::Value = serde_json::from_str(&chunks[1]).unwrap();
        let last = &fp.as_array().unwrap().last().unwrap()["trigger"];
        assert_eq!(last["resource-type"][0], "document");
    }

    #[test]
    fn allowlist_rule_splices_into_every_list() {
        let rule = serde_json::to_string(&allow_rule(&["example.com".into()])).unwrap();
        let out = splice_rule("[{\"a\":1}]", &rule);
        let v: serde_json::Value = serde_json::from_str(&out).unwrap();
        assert_eq!(v.as_array().unwrap().len(), 2);
        assert_eq!(v[1]["trigger"]["if-domain"][0], "*example.com");
        assert_eq!(v[1]["action"]["type"], "ignore-previous-rules");
        assert_eq!(splice_rule("[]", &rule), format!("[{rule}]"));
    }

    #[test]
    fn site_keys() {
        assert_eq!(site_key("https://www.example.com/a?b").as_deref(), Some("example.com"));
        assert_eq!(site_key("https://news.example.co.uk/").as_deref(), Some("news.example.co.uk"));
        assert_eq!(site_key("about:blank"), None);
        assert_eq!(site_key("http://localhost:3000/").as_deref(), Some("localhost"));
    }

    #[test]
    fn unknown_option_skips_rule() {
        // websocket isn't safely mappable → skip rather than risk a compile failure
        assert!(convert_line("||x.com^$websocket").is_none());
    }

    #[test]
    #[ignore] // network; run with: cargo test --lib -- --ignored live_convert --nocapture
    fn live_convert() {
        let mut total_lines = 0;
        let mut total_rules = 0;
        let mut sample_blocks = 0;
        let mut sample_css = 0;
        for (name, url, _) in SOURCES {
            let text = get(&expand(url)).expect("fetch list");
            let lines = text.lines().count();
            let rules = convert_text(&text);
            for r in &rules {
                if r.action.kind == "block" {
                    sample_blocks += 1;
                } else if r.action.kind == "css-display-none" {
                    sample_css += 1;
                }
            }
            // every produced rule must serialize to valid JSON
            let json = serde_json::to_string(&rules).unwrap();
            assert!(json.starts_with('['));
            println!("{name}: {lines} lines -> {} rules", rules.len());
            total_lines += lines;
            total_rules += rules.len();
        }
        println!(
            "TOTAL: {total_lines} lines -> {total_rules} rules ({} block, {} css) in {} chunks",
            sample_blocks,
            sample_css,
            total_rules.div_ceil(CHUNK)
        );
        assert!(total_rules > 5000, "suspiciously few rules converted");
    }

    #[test]
    #[ignore] // network; cargo test --lib -- --ignored audit_broad --nocapture
    fn audit_broad() {
        // Find block rules that could blank the MAIN document of a normal site:
        // action=block, no resource-type (so it applies to the document), no
        // if-domain, no load-type. Print the shortest url-filters — broad/generic
        // ones (the dangerous kind) sort to the top.
        let mut doc_blockers: Vec<String> = Vec::new();
        for (_n, url, _) in SOURCES {
            let text = get(&expand(url)).expect("fetch");
            for r in convert_text(&text) {
                if r.action.kind == "block"
                    && r.trigger.resource_type.is_none()
                    && r.trigger.if_domain.is_none()
                    && r.trigger.load_type.is_none()
                {
                    doc_blockers.push(r.trigger.url_filter);
                }
            }
        }
        doc_blockers.sort_by_key(|s| s.len());
        println!("document-blocking rules (no type/domain/load-type): {}", doc_blockers.len());
        for f in doc_blockers.iter().take(25) {
            println!("  {f}");
        }
    }

    #[test]
    #[ignore] // network; EVEN_ADBLOCK_OUT=<dir> cargo test --lib -- --ignored live_build --nocapture
    fn live_build() {
        let texts: Vec<(String, Kind)> = SOURCES
            .iter()
            .map(|(name, url, kind)| {
                let t = get(&expand(url)).unwrap_or_else(|| panic!("fetch {name}"));
                (t, *kind)
            })
            .collect();
        let t0 = std::time::Instant::now();
        let (chunks, b) = convert_all(&texts);
        println!("converted in {:?}", t0.elapsed());
        println!(
            "block {} / first-party {} / important {} / exceptions {} / cosmetic {}",
            b.block.len(), b.block_fp.len(), b.important.len(), b.exceptions.len(), b.cosmetic_rules().len()
        );
        println!(
            "scriptlet rules {} kept {} ({:.1}%), exceptions {}, procedural {}, removeparam {}",
            b.scriptlets.0, b.scriptlets.1, b.scriptlets.1 as f64 * 100.0 / b.scriptlets.0.max(1) as f64,
            b.shields.scriptlet_exc.len(), b.shields.procedural.len(), b.shields.removeparam.len()
        );
        let shields_json = serde_json::to_string(&b.shields).unwrap();
        println!("shields.json {} KB", shields_json.len() / 1024);
        for (i, c) in chunks.iter().enumerate() {
            println!("chunk {i}: {} KB", c.len() / 1024);
        }
        if let Ok(out) = std::env::var("EVEN_ADBLOCK_OUT") {
            let d = std::path::Path::new(&out);
            std::fs::create_dir_all(d).unwrap();
            for (i, c) in chunks.iter().enumerate() {
                std::fs::write(d.join(format!("chunk-{i}.json")), c).unwrap();
            }
            std::fs::write(d.join("shields.json"), &shields_json).unwrap();
        }
    }

    #[test]
    #[ignore] // EVEN_SCRIPTLET_LIST=<list.txt> cargo test --lib -- --ignored scriptlet_coverage --nocapture
    fn scriptlet_coverage() {
        let path = std::env::var("EVEN_SCRIPTLET_LIST").expect("EVEN_SCRIPTLET_LIST");
        let text = std::fs::read_to_string(path).unwrap();
        let (mut total, mut covered) = (0usize, 0usize);
        let mut missing: HashMap<String, usize> = HashMap::new();
        for line in text.lines() {
            let Some((_, "##", body)) = split_cosmetic(line.trim()) else { continue };
            let Some(call) = shields::parse_scriptlet(body.trim()) else { continue };
            if call.is_empty() {
                continue;
            }
            total += 1;
            if shields::canonical_call_name(&call[0]).is_some() {
                covered += 1;
            } else {
                *missing.entry(call[0].clone()).or_default() += 1;
            }
        }
        let mut m: Vec<_> = missing.into_iter().collect();
        m.sort_by(|a, b| b.1.cmp(&a.1));
        println!("scriptlet rules {total}, covered {covered} ({:.1}%)", covered as f64 * 100.0 / total as f64);
        println!("top missing: {:?}", &m[..m.len().min(12)]);
    }

    #[test]
    fn json_shape_is_valid() {
        let r = convert_line("||doubleclick.net^$third-party").unwrap();
        let s = serde_json::to_string(&r).unwrap();
        assert!(s.contains("\"url-filter\""));
        assert!(s.contains("\"load-type\""));
        assert!(s.contains("\"type\":\"block\""));
    }
}
