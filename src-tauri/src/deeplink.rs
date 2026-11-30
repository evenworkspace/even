//! `even://` deep links.
//!
//! Today there is exactly one: `even://agent/install?src=<url>`, the "Open in Even"
//! button on an agent's page. It opens the normal install dialog with the package
//! preloaded — it never installs anything on its own, because a link a web page can
//! trigger must not be able to change the machine without the user seeing what it is.
//!
//! `src` is restricted to https on Even's own host. Installing a foreign package is
//! already impossible (it would fail signature verification), but without this check
//! any page on the web could make Even issue an arbitrary GET from the user's machine
//! and network. Pasting a URL by hand into the dialog stays unrestricted: that is a
//! deliberate human act, not something a page can trigger.

use std::sync::Mutex;

use serde::Serialize;

/// Hosts a deep link may point at. Subdomains are matched too, so a future
/// `cdn.even.dev` needs no code change, while `even.dev.evil.com` does not match
/// (the check is a suffix on a dot boundary, not a substring).
const ALLOWED_HOSTS: &[&str] = &["even.dev"];

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct InstallRequest {
    /// The validated https URL of the `.even` package.
    pub src: String,
}

fn host_allowed(host: &str) -> bool {
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    ALLOWED_HOSTS
        .iter()
        .any(|a| h == *a || h.ends_with(&format!(".{a}")))
}

/// Percent-decode a query value. Small and dependency-free: query values here are
/// URLs, so only `%XX` and `+` matter.
fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'%' if i + 2 < b.len() => {
                match u8::from_str_radix(&s[i + 1..i + 3], 16) {
                    Ok(v) => {
                        out.push(v);
                        i += 3;
                    }
                    Err(_) => {
                        out.push(b[i]);
                        i += 1;
                    }
                }
            }
            b'+' => {
                out.push(b' ');
                i += 1;
            }
            c => {
                out.push(c);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Parse `even://agent/install?src=<url>`.
///
/// Deliberately strict: an unrecognized action is an error rather than a no-op, so a
/// typo in a link surfaces instead of silently doing nothing.
pub fn parse(url: &str) -> Result<InstallRequest, String> {
    let rest = url
        .strip_prefix("even://")
        .ok_or_else(|| format!("not an even:// link: {url}"))?;
    let (path, query) = match rest.split_once('?') {
        Some((p, q)) => (p, q),
        None => (rest, ""),
    };
    // Accept `agent/install` and `agent/install/` alike; hosts differ on whether the
    // authority keeps a trailing slash.
    let action = path.trim_end_matches('/');
    if action != "agent/install" {
        return Err(format!("unknown even:// action: {action}"));
    }

    let src = query
        .split('&')
        .filter_map(|kv| kv.split_once('='))
        .find(|(k, _)| *k == "src")
        .map(|(_, v)| percent_decode(v))
        .ok_or("even://agent/install needs a src parameter")?;

    // Scheme first: rejecting file:// and http:// is the point.
    let after = src
        .strip_prefix("https://")
        .ok_or_else(|| format!("install source must be https, got: {src}"))?;
    let host = after
        .split(['/', '?', '#'])
        .next()
        .unwrap_or("")
        // Strip any userinfo, so https://even.dev@evil.com/ cannot masquerade.
        .rsplit('@')
        .next()
        .unwrap_or("")
        .split(':')
        .next()
        .unwrap_or("");
    if !host_allowed(host) {
        return Err(format!(
            "install links are limited to {} (got {host}); paste the URL into the install dialog to use another host",
            ALLOWED_HOSTS.join(", ")
        ));
    }
    Ok(InstallRequest { src })
}

/// A link that arrived before the UI was listening — e.g. the click that launched
/// Even. Held until the frontend collects it, so a cold start is not dropped.
#[derive(Default)]
pub struct PendingDeepLink(pub Mutex<Option<InstallRequest>>);

/// Take (and clear) the pending deep link. The frontend calls this once on mount.
#[tauri::command]
pub fn even_deep_link_take(
    state: tauri::State<PendingDeepLink>,
) -> Result<Option<InstallRequest>, String> {
    Ok(state.0.lock().unwrap_or_else(|e| e.into_inner()).take())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_a_normal_install_link() {
        let r = parse("even://agent/install?src=https%3A%2F%2Feven.dev%2Fagents%2Fyc-brain.even").unwrap();
        assert_eq!(r.src, "https://even.dev/agents/yc-brain.even");
        // Unencoded and trailing-slash forms behave the same.
        assert_eq!(
            parse("even://agent/install/?src=https://even.dev/agents/theme-studio.even").unwrap().src,
            "https://even.dev/agents/theme-studio.even"
        );
    }

    #[test]
    fn rejects_non_https_sources() {
        // A page-triggerable link must not be able to make Even read local files.
        assert!(parse("even://agent/install?src=file:///etc/passwd").is_err());
        assert!(parse("even://agent/install?src=http://even.dev/agents/x.even").is_err());
    }

    #[test]
    fn rejects_foreign_and_lookalike_hosts() {
        assert!(parse("even://agent/install?src=https://evil.com/x.even").is_err());
        // Suffix match must be on a dot boundary, not a substring.
        assert!(parse("even://agent/install?src=https://even.dev.evil.com/x.even").is_err());
        assert!(parse("even://agent/install?src=https://noteven.dev/x.even").is_err());
        // Userinfo must not be mistakable for the host.
        assert!(parse("even://agent/install?src=https://even.dev@evil.com/x.even").is_err());
        // A real subdomain is fine.
        assert!(parse("even://agent/install?src=https://cdn.even.dev/x.even").is_ok());
    }

    #[test]
    fn rejects_unknown_actions_loudly() {
        assert!(parse("even://agent/uninstall?src=https://even.dev/x.even").is_err());
        assert!(parse("even://something-else").is_err());
        assert!(parse("https://even.dev/agents/x.even").is_err());
        // Missing src is an error, not an empty install.
        assert!(parse("even://agent/install").is_err());
    }

    #[test]
    fn percent_decoding_handles_the_shapes_urls_actually_use() {
        assert_eq!(percent_decode("a%2Fb"), "a/b");
        assert_eq!(percent_decode("a%3A%2F%2Fb"), "a://b");
        assert_eq!(percent_decode("plain"), "plain");
        // A malformed escape is passed through rather than panicking.
        assert_eq!(percent_decode("100%zz"), "100%zz");
        assert_eq!(percent_decode("trailing%"), "trailing%");
    }
}
