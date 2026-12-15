//! Which part of a host name belongs to one owner.
//!
//! Saved logins, codes, cards and details are used on "the same site". That
//! only means something with the Public Suffix List: `shop.co.ke` and
//! `bank.co.ke` are different owners, and so are `alice.github.io` and
//! `bob.github.io`. The list (its private section included) is compiled in
//! through the `psl` crate.

use psl::{Psl, Type};

/// Shared hosting the list does not carry (or has dropped): each name under
/// one of these is a different owner.
const ALSO_SHARED: &[&str] = &[
    "github.io", "gitlab.io", "vercel.app", "netlify.app", "pages.dev", "workers.dev", "herokuapp.com", "web.app",
    "firebaseapp.com", "appspot.com", "azurewebsites.net", "cloudfront.net", "blogspot.com", "onrender.com", "fly.dev",
    "glitch.me", "repl.co", "ngrok.io", "ngrok-free.app", "myshopify.com", "wixsite.com", "squarespace.com", "webflow.io",
    "framer.app", "framer.website", "surge.sh", "now.sh", "s3.amazonaws.com", "amazonaws.com", "trycloudflare.com", "loca.lt",
    "railway.app", "replit.app",
];

fn clean(host: &str) -> String {
    host.trim().trim_matches('.').to_ascii_lowercase()
}

fn is_ip(h: &str) -> bool {
    h.starts_with('[') || h.parse::<std::net::IpAddr>().is_ok()
}

/// (the suffix, shared by a hosting company rather than a registry).
fn suffix(h: &str) -> Option<(String, bool)> {
    if is_ip(h) || h.is_empty() {
        return None;
    }
    let listed = psl::List.suffix(h.as_bytes()).filter(|s| s.is_known()).and_then(|s| {
        Some((std::str::from_utf8(s.as_bytes()).ok()?.to_string(), s.typ() == Some(Type::Private)))
    });
    let extra = ALSO_SHARED
        .iter()
        .filter(|s| h == **s || h.strip_suffix(**s).is_some_and(|r| r.ends_with('.')))
        .max_by_key(|s| s.len())
        .map(|s| (s.to_string(), true));
    match (listed, extra) {
        (Some(a), Some(b)) => Some(if b.0.len() >= a.0.len() { b } else { a }),
        (a, b) => a.or(b),
    }
}

/// Is `host` itself a suffix many owners share ("co.ke", "github.io", "com")?
/// As a saved site it must never match the names under it.
pub(crate) fn is_public_suffix(host: &str) -> bool {
    let h = clean(host);
    suffix(&h).is_some_and(|(s, _)| s == h)
}

/// The registrable domain: "mail.google.com" -> "google.com",
/// "a.shop.co.ke" -> "shop.co.ke", "x.alice.github.io" -> "alice.github.io".
/// An address, a bare name or a suffix is its own site.
pub(crate) fn reg_domain(host: &str) -> String {
    let h = clean(host);
    if is_ip(&h) {
        return h;
    }
    let labels: Vec<&str> = h.split('.').collect();
    let under = match suffix(&h) {
        Some((s, _)) if s == h => return h,
        Some((s, _)) => s.split('.').count(),
        None => 1,
    };
    labels[labels.len().saturating_sub(under + 1)..].join(".")
}

/// Is `host` under (or exactly) a hosting company's shared domain?
pub(crate) fn on_shared_hosting(host: &str) -> bool {
    suffix(&clean(host)).is_some_and(|(_, private)| private)
}

/// Two hosts of one owner. A shared suffix is only ever itself.
pub(crate) fn same_owner(a: &str, b: &str) -> bool {
    let (a, b) = (clean(a), clean(b));
    !a.is_empty() && (a == b || (!is_public_suffix(&a) && !is_public_suffix(&b) && reg_domain(&a) == reg_domain(&b)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registrable_domains_follow_the_public_suffix_list() {
        for (host, site) in [
            ("mail.google.com", "google.com"),
            ("www.shop.co.ke", "shop.co.ke"),
            ("a.b.shop.co.uk", "shop.co.uk"),
            ("shop.com.ng", "shop.com.ng"),
            ("x.pay.go.ke", "pay.go.ke"),
            ("alice.github.io", "alice.github.io"),
            ("x.alice.github.io", "alice.github.io"),
            ("a.myshopify.com", "a.myshopify.com"),
            ("a.blogspot.com", "a.blogspot.com"),
            ("b.squarespace.com", "b.squarespace.com"),
            ("b.s3.amazonaws.com", "b.s3.amazonaws.com"),
            ("co.ke", "co.ke"),
            ("github.io", "github.io"),
            ("localhost", "localhost"),
            ("api.box.internal", "box.internal"),
            ("127.0.0.1", "127.0.0.1"),
            ("10.1.2.3", "10.1.2.3"),
            ("[::1]", "[::1]"),
            ("Shop.Example.COM.", "example.com"),
        ] {
            assert_eq!(reg_domain(host), site, "{host}");
        }
    }

    #[test]
    fn suffixes_are_recognised() {
        for s in ["co.ke", "com", "uk", "co.uk", "com.ng", "github.io", "GITHUB.io", "vercel.app", "blogspot.com", "surge.sh"] {
            assert!(is_public_suffix(s), "{s}");
        }
        for s in ["shop.co.ke", "google.com", "alice.github.io", "localhost", "127.0.0.1", "", "box.internal"] {
            assert!(!is_public_suffix(s), "{s}");
        }
        assert!(on_shared_hosting("alice.github.io") && !on_shared_hosting("shop.co.ke"));
    }

    #[test]
    fn owners_under_one_suffix_are_different() {
        assert!(same_owner("accounts.google.com", "mail.google.com"));
        assert!(!same_owner("shop.co.ke", "bank.co.ke"));
        assert!(!same_owner("co.ke", "bank.co.ke"), "an old saved value like this matches nothing under it");
        assert!(!same_owner("alice.github.io", "bob.github.io"));
        assert!(!same_owner("", ""));
    }
}
