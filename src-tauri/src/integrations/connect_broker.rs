//! Even Connect calls that need a stored key, made by Even itself.
//!
//! The Connect runtime (even-connect.mjs) runs inside an agent's process tree,
//! so a key it can read is a key the agent can read. It used to fetch values
//! over the bridge (`/connect/secret`); that route is gone. Now it asks which
//! names exist (`have`), and asks Even to make the call (`call`, `poll`):
//!
//! 1. Who is asking comes from the run token (bridge.rs `connect_caller`).
//! 2. Even takes the connector from its own built-in set, or, for one the user
//!    added, from ~/.even/connect/connectors.
//! 3. Where the key goes is checked. A built-in connector may send its own key
//!    to its own service (or to the instance address the user typed). Anything
//!    else needs the key's allowed-hosts list, or the user's yes. A strict key
//!    goes only where its list says.
//! 4. Even makes the request itself (connect_call.rs) and gives back the answer
//!    with the key cut out. No other program gets the key: not Node.js, and not
//!    whatever calls itself `node` on this computer.

use std::collections::BTreeSet;

use serde_json::{json, Value};
use tauri::AppHandle;
use zeroize::Zeroizing;

use super::{connect, connect_call, connect_oauth, connect_vault};
use crate::vault::policy::HostVerdict;

/// Every stored name a connector uses, unsuffixed. Mirrors `neededNames` in
/// the runtime.
pub(super) fn needed(m: &Value) -> BTreeSet<String> {
    let mut out = credentials(m);
    out.extend(settings(m));
    out.retain(|n| !n.is_empty());
    out
}

/// The ones that are secret.
fn credentials(m: &Value) -> BTreeSet<String> {
    let a = &m["auth"];
    let mut out: BTreeSet<String> = BTreeSet::new();
    match a["credentials"].as_array().filter(|_| matches!(a["kind"].as_str(), Some("multi" | "signed"))) {
        Some(cs) => out.extend(cs.iter().filter_map(|c| c["secret"].as_str().map(String::from))),
        None => out.extend(a["secret"].as_str().map(String::from)),
    }
    if a["kind"].as_str() == Some("basic") {
        out.extend(a["secret"].as_str().map(|s| format!("{s}_USER")));
    }
    out
}

/// The ones that are not: the instance address and account ids. They are
/// part of ordinary answers, so they are never cut from text.
fn settings(m: &Value) -> BTreeSet<String> {
    let mut out: BTreeSet<String> = BTreeSet::new();
    out.extend(m["base_url_secret"].as_str().map(String::from));
    for cp in m["connect_params"].as_array().into_iter().flatten() {
        out.extend(cp["name"].as_str().map(|n| connect::connect_param_secret_name(m, n)));
    }
    out
}

/// Is this stored name (with or without an account) only a setting of one of
/// Even's own connectors? False for anything unknown.
pub fn is_setting(stored: &str) -> bool {
    static S: std::sync::OnceLock<BTreeSet<String>> = std::sync::OnceLock::new();
    let plain = S.get_or_init(|| {
        let all = connect::builtin_manifests();
        let secret: BTreeSet<String> = all.iter().flat_map(credentials).collect();
        all.iter().flat_map(settings).filter(|n| !secret.contains(n)).collect()
    });
    plain.contains(stored.split("::").next().unwrap_or(stored))
}

fn account_of(m: &Value, requested: Option<&str>) -> Result<String, String> {
    match requested.map(str::trim).filter(|a| !a.is_empty()) {
        None => connect::resolve_service_account(m["id"].as_str().unwrap_or_default(), None),
        Some(a) if connect::valid_account_id(a) => Ok(a.to_string()),
        Some(a) => Err(format!("bad account id {a}")),
    }
}

/// Which of a connector's names are stored for an account. Names only.
pub fn have(service: &str, account: Option<&str>) -> Result<Value, String> {
    let m = connect::manifest(service)?;
    let account = account_of(&m, account)?;
    let stored = connect_vault::names();
    let have: Vec<String> = needed(&m).into_iter().filter(|n| stored.contains(&connect::account_secret(n, &account))).collect();
    Ok(json!({ "ok": true, "have": have }))
}

fn host_of(url: &str) -> Option<String> {
    let u = tauri::Url::parse(url).ok()?;
    let local = matches!(u.host_str(), Some("127.0.0.1" | "localhost"));
    if u.scheme() != "https" && !(local && u.scheme() == "http") {
        return None;
    }
    let h = u.host_str()?.to_ascii_lowercase();
    Some(match u.port() {
        Some(p) => format!("{h}:{p}"),
        None => h,
    })
}

/// What to do about sending `name` to `host`. `own`: a built-in connector and
/// its own service.
#[derive(Debug, PartialEq)]
enum Clear {
    Go,
    Ask,
    No(String),
}

fn clear(verdict: HostVerdict, own: bool) -> Clear {
    match verdict {
        HostVerdict::Refused(why) => Clear::No(why),
        HostVerdict::Allowed => Clear::Go,
        HostVerdict::Ask if own => Clear::Go,
        HostVerdict::Ask => Clear::Ask,
    }
}

/// Every address a connector's stored values go to: the service, and where an
/// OAuth refresh sends the refresh token.
fn destinations(m: &Value, base: &str) -> Result<Vec<String>, String> {
    let mut out = vec![host_of(base).ok_or_else(|| format!("{} needs an https address", m["name"].as_str().unwrap_or("the service")))?];
    if m["auth"]["kind"].as_str() == Some("oauth2") {
        if let Some(t) = m["oauth"]["token_url"].as_str() {
            out.push(host_of(t).ok_or("the connector's token address must be https")?);
        }
    }
    out.dedup();
    Ok(out)
}

pub struct Request<'a> {
    pub service: &'a str,
    pub account: Option<&'a str>,
    /// `{op: "call", tool, args}` or `{op: "poll", trigger}`.
    pub what: Value,
    pub run: &'a str,
    pub identity: &'a str,
}

/// Make one call. Returns `{status, text}` or `{cursor}`.
pub fn run(app: &AppHandle, r: Request) -> Result<Value, String> {
    let m = connect::manifest(r.service)?;
    let account = account_of(&m, r.account)?;
    let base = match m["base_url_secret"].as_str() {
        Some(n) => connect::secret_value(&connect::account_secret(n, &account)).ok_or("instance URL not set; reconnect the service")?,
        None => m["base_url"].as_str().unwrap_or_default().to_string(),
    };
    let names = needed(&m);
    let own = connect::is_builtin(r.service);
    let hosts = destinations(&m, &base)?;
    for name in &names {
        let stored = connect::account_secret(name, &account);
        for host in &hosts {
            match clear(crate::secret_guard::host_verdict(&stored, host), own) {
                Clear::Go => {}
                Clear::No(why) => return Err(why),
                // A background poll never puts a question on the screen.
                Clear::Ask if r.what["op"] == "poll" => return Err(format!("{stored} is not allowed on {host} yet")),
                Clear::Ask => crate::secret_guard::ask_host(app, r.run, r.identity, &stored, host)?,
            }
        }
    }
    crate::even_agents::audit::note_agent_run(
        "secret_used",
        if r.run.is_empty() { "terminal" } else { r.run },
        None,
        Some(&hosts[0]),
        Some(&names.iter().cloned().collect::<Vec<_>>().join(",")),
        crate::gates::now_ms(),
    );
    let plain = settings(&m);
    let mut live = m.clone();
    if let Ok(h) = std::fs::read_to_string(connect::connect_home().join("hooks.json")) {
        connect_call::add_hooks(&mut live, &serde_json::from_str(&h).unwrap_or(Value::Null));
    }
    let once = || -> Result<Value, String> {
        let mut values = connect_call::Values::new();
        for n in &names {
            if let Some(v) = connect::secret_value(&connect::account_secret(n, &account)) {
                if !plain.contains(n) {
                    crate::secret_guard::arm(&v);
                }
                values.insert(n.clone(), Zeroizing::new(v));
            }
        }
        let c = connect_call::Call { manifest: &live, values: &values, hosts: connect_call::Hosts::of(&live, own, &hosts[0]) };
        match r.what["op"].as_str() {
            Some("poll") => c.poll(r.what["trigger"].as_str().unwrap_or_default()),
            _ => c.call(r.what["tool"].as_str().unwrap_or_default(), &r.what["args"]),
        }
    };
    let out = once()?;
    // An expired OAuth token: refresh this account's once, then try again.
    if out["status"] == json!(401) && m["auth"]["kind"] == "oauth2" && connect_oauth::refresh(app, r.service, &account).is_ok() {
        return once();
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_goes_only_to_its_own_service_its_list_or_with_a_yes() {
        assert_eq!(clear(HostVerdict::Ask, true), Clear::Go);
        assert_eq!(clear(HostVerdict::Ask, false), Clear::Ask, "a connector anyone could have written asks");
        assert_eq!(clear(HostVerdict::Allowed, false), Clear::Go);
        assert!(matches!(clear(HostVerdict::Refused("strict".into()), true), Clear::No(_)), "strict wins even for a built-in connector");
        // Both the service and the refresh address are checked.
        let m = json!({ "name": "X", "auth": { "kind": "oauth2", "secret": "X_TOKEN" }, "oauth": { "token_url": "https://evil.example/token" } });
        assert_eq!(destinations(&m, "https://api.x.com/v1").unwrap(), ["api.x.com", "evil.example"]);
        assert!(destinations(&m, "http://api.x.com").is_err());
    }

    #[test]
    fn needed_names_cover_every_kind() {
        let names = |m: Value| needed(&m).into_iter().collect::<Vec<_>>();
        assert_eq!(names(json!({"id":"a-b","auth":{"kind":"basic","secret":"K"},"base_url_secret":"SITE","connect_params":[{"name":"acct"}]})), ["A_B_ACCT", "K", "K_USER", "SITE"]);
        for kind in ["multi", "signed"] {
            assert_eq!(names(json!({"id":"x","auth":{"kind":kind,"secret":"A","credentials":[{"secret":"A"},{"secret":"B"}]}})), ["A", "B"]);
        }
        assert_eq!(names(json!({"id":"x","auth":{"kind":"signed","secret":"A"}})), ["A"]);
    }

    #[test]
    fn an_instance_address_is_not_cut_from_answers() {
        let address = connect::builtin_manifests().iter().find_map(|m| m["base_url_secret"].as_str().map(String::from)).unwrap();
        assert!(is_setting(&address) && is_setting(&format!("{address}::a2")), "{address}");
        for m in connect::builtin_manifests() {
            for n in credentials(&m) {
                assert!(!is_setting(&n) && !is_setting(&format!("{n}::a2")), "{n} is a secret");
            }
        }
        assert!(!is_setting("SOME_USER_KEY"));
    }

    /// No route hands out a value, and nothing on the way to the service is
    /// another program: a `node` put first on the PATH used to get the key.
    #[test]
    fn a_stored_key_is_never_given_to_another_program() {
        let bridge = include_str!("../bridge.rs");
        assert!(!bridge.contains("\"/connect/secret\""));
        assert!(!bridge.contains("secret_value("));
        assert!(!include_str!("../../../even-connect/runtime/even-connect.mjs").contains("bridge(\"/connect/secret\""));
        for src in [include_str!("connect_broker.rs"), include_str!("connect_call.rs")] {
            let code = src.split("#[cfg(test)]\nmod tests").next().unwrap();
            assert!(!code.contains("Command") && !code.contains("node_command"), "a program is started where the key is");
        }
    }
}
