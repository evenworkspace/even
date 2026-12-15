//! The Even Agent marketplace client.
//!
//! Browse and install SIGNED agent packages published by the Even team. Two things
//! make this different from the community skills marketplace in `market.rs`:
//!
//! 1. **Trust is cryptographic, not procedural.** A skill install is gated by a
//!    headless safety review plus user approval because a SKILL.md is just text from
//!    a stranger. An agent install is gated by `verify_package` against the root
//!    embedded in this binary — `allow_unsigned: false` and `InstallSource::Registry`
//!    mean an unsigned or foreign-signed package cannot install at all, no prompt,
//!    no override. A compromised marketplace can therefore break listings but never
//!    ship an installable package.
//!
//! 2. **Every URL is an even.dev URL.** The Cloudflare Worker fronting even.dev
//!    proxies the database, so the link a user copies (and the link this client
//!    fetches) never names the backend. That keeps shared links stable if the
//!    backend ever moves.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::even_agents::installer::{
    install_package, InstallOptions, InstallRecord, InstallSource,
};

/// Public site origin. Everything the marketplace touches goes through here.
const SITE: &str = "https://even.dev";

/// The browse/detail read model. Mirrors the `agents` table's public columns; the
/// envelope itself is fetched separately (it is large and only needed to install).
#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct MarketAgent {
    pub package_id: String,
    pub slug: String,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub version: String,
    #[serde(default)]
    pub publisher_handle: String,
    #[serde(default)]
    pub verified: bool,
    #[serde(default)]
    pub declared_risk: Option<String>,
    #[serde(default)]
    pub capabilities: Value,
    #[serde(default)]
    pub components: Value,
    #[serde(default)]
    pub compatibility: Value,
    /// Flattened "<server>:<method>" / resource targets, for "tools it calls".
    #[serde(default)]
    pub mcp_tools: Vec<String>,
    #[serde(default)]
    pub installs: i64,
    #[serde(default)]
    pub published_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub untrusted_inputs: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_policy: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub payload_digest: Option<String>,
}

impl MarketAgent {
    /// The URL a user copies to install this agent by hand. Also what the
    /// `even://agent/install` deep link carries.
    pub fn install_url(&self) -> String {
        format!("{SITE}/agents/{}.even", self.slug)
    }
    pub fn page_url(&self) -> String {
        format!("{SITE}/agents/{}", self.slug)
    }
}

/// A slug as it may appear in a URL path. Validated before interpolation so a
/// hostile slug cannot reach beyond its route.
fn valid_slug(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.chars().next().is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

fn get_text(url: &str) -> Result<String, String> {
    match ureq::get(url).timeout(std::time::Duration::from_secs(30)).call() {
        Ok(r) => r.into_string().map_err(|e| format!("read {url}: {e}")),
        Err(ureq::Error::Status(code, r)) => {
            let body = r.into_string().unwrap_or_default();
            Err(format!("{url} returned {code}: {}", body.chars().take(300).collect::<String>()))
        }
        Err(e) => Err(format!("{url}: {e}")),
    }
}

/// Every published agent, most-installed first.
#[tauri::command(async)]
pub fn agent_market_list() -> Result<Vec<MarketAgent>, String> {
    let body = get_text(&format!("{SITE}/api/agents"))?;
    serde_json::from_str(&body).map_err(|e| format!("agent list: {e}"))
}

/// One agent, with the extra detail columns (untrusted inputs, requested policy).
#[tauri::command(async)]
pub fn agent_market_get(slug: String) -> Result<MarketAgent, String> {
    if !valid_slug(&slug) {
        return Err(format!("invalid agent slug: {slug}"));
    }
    let body = get_text(&format!("{SITE}/api/agents/{slug}"))?;
    serde_json::from_str(&body).map_err(|e| format!("agent detail: {e}"))
}

/// Fetch the signed envelope for an agent. Public because the install dialog shows
/// the same "load from URL" path for a pasted link, and both must land on identical
/// bytes and identical verification.
#[tauri::command(async)]
pub fn agent_market_envelope(slug: String) -> Result<String, String> {
    if !valid_slug(&slug) {
        return Err(format!("invalid agent slug: {slug}"));
    }
    get_text(&format!("{SITE}/agents/{slug}.even"))
}

/// Install a marketplace agent.
///
/// `allow_unsigned: false` + `InstallSource::Registry` is the whole security story:
/// `resolve_trust` verifies the ed25519 chain against `embedded_roots()` and there is
/// no escape hatch on this path — the unsigned-dev fallback is refused for anything
/// that did not come from a local file. So this cannot install a package that is
/// unsigned, signed by a foreign root, revoked, expired, or tampered with in transit.
#[tauri::command(async)]
pub fn agent_market_install(
    slug: String,
    agents: Vec<String>,
    now_unix: i64,
) -> Result<InstallRecord, String> {
    let envelope = agent_market_envelope(slug.clone())?;
    let opts = InstallOptions {
        agents,
        enterprise_mode: false,
        allow_unsigned: false,
        unsigned_reason: None,
        source: InstallSource::Registry,
        roots_extra: Vec::new(),
        revocation: None,
        now_unix,
    };
    let record = install_package(&envelope, &opts)?;
    // Best-effort: a failed counter must never fail an install that already
    // succeeded on disk.
    let _ = bump_installs(&record.package_id);
    Ok(record)
}

fn bump_installs(package_id: &str) -> Result<(), String> {
    ureq::post(&format!("{SITE}/api/agents/installs"))
        .set("content-type", "application/json")
        .timeout(std::time::Duration::from_secs(10))
        .send_string(&serde_json::json!({ "package_id": package_id }).to_string())
        .map(|_| ())
        .map_err(|e| e.to_string())
}

// ---------- publishing (Even team only) ----------

#[derive(Serialize, Deserialize, Debug)]
pub struct PublishResult {
    #[serde(default)]
    pub ok: bool,
    #[serde(default)]
    pub package_id: String,
    #[serde(default)]
    pub slug: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub verified: bool,
    #[serde(default)]
    pub install_url: String,
    #[serde(default)]
    pub page_url: String,
}

/// Sign a `.even` envelope as Even and publish it to the marketplace.
///
/// Fails on any machine without Even's root private key in its keychain, which is
/// what "only the Even team can publish" means in practice — the check is possession
/// of a key, not a role flag that a client could lie about.
///
/// Verifies the freshly signed envelope against this build's embedded root BEFORE
/// uploading, so a signing or provisioning mistake is caught here rather than
/// becoming a published listing nobody can install.
#[tauri::command(async)]
pub fn agent_market_publish(envelope_json: String, now_unix: i64) -> Result<PublishResult, String> {
    use crate::even_agents::trust::{publish_token, sign_envelope, TrustKeys};
    use crate::even_agents::verify::{embedded_roots, verify_package, VerifyContext};

    let keys = TrustKeys::load_or_create(&crate::even_agents::secrets::OsKeychain)
        .map_err(|e| format!("Even signing keys unavailable (publishing is Even-team only): {e}"))?;
    let signed = sign_envelope(&keys, &envelope_json, now_unix, true)?;

    let ctx = VerifyContext {
        roots: embedded_roots(),
        revocation: None,
        enterprise_mode: false,
        require_tlog: false,
        now_unix,
    };
    verify_package(&signed, &ctx).map_err(|e| {
        format!("refusing to publish: the signed package does not verify against this build's embedded root ({e})")
    })?;

    let token = publish_token(&keys, &signed, now_unix);
    let url = format!("{SITE}/api/agents/publish");
    let resp = ureq::post(&url)
        .set("content-type", "application/json")
        .set("x-even-publish-ts", &now_unix.to_string())
        .set("x-even-publish-sig", &token)
        .timeout(std::time::Duration::from_secs(60))
        .send_string(&signed);

    match resp {
        Ok(r) => {
            let body = r.into_string().map_err(|e| format!("publish response: {e}"))?;
            serde_json::from_str(&body).map_err(|e| format!("publish response {body}: {e}"))
        }
        Err(ureq::Error::Status(code, r)) => {
            let body = r.into_string().unwrap_or_default();
            Err(format!("publish failed ({code}): {}", body.chars().take(400).collect::<String>()))
        }
        Err(e) => Err(format!("publish failed: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Sign and publish real packages. `#[ignore]`: it uses Even's real signing keys
    /// and writes to the live marketplace.
    ///
    ///   EVEN_PUBLISH_URL=https://even.dev/api/agents/publish \
    ///   EVEN_PUBLISH_IN=a.even,b.even \
    ///     cargo test --lib agent_market::tests::publish_packages -- --ignored --nocapture
    ///
    /// The endpoint is a parameter so the same path can be aimed at even.dev or, while
    /// the site Worker is being rolled out, straight at the function behind it.
    #[test]
    #[ignore]
    fn publish_packages() {
        use crate::even_agents::trust::{publish_token, sign_envelope, TrustKeys};
        use crate::even_agents::verify::{embedded_roots, verify_package, VerifyContext};

        let endpoint = std::env::var("EVEN_PUBLISH_URL").expect("set EVEN_PUBLISH_URL");
        let inputs = std::env::var("EVEN_PUBLISH_IN").expect("set EVEN_PUBLISH_IN");
        let keys = TrustKeys::load_or_create(&crate::even_agents::secrets::OsKeychain).unwrap();
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;

        for path in inputs.split(',').map(str::trim).filter(|s| !s.is_empty()) {
            let raw = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("read {path}: {e}"));
            let signed = sign_envelope(&keys, &raw, now, true).unwrap();
            let ctx = VerifyContext {
                roots: embedded_roots(),
                revocation: None,
                enterprise_mode: false,
                require_tlog: false,
                now_unix: now,
            };
            verify_package(&signed, &ctx).unwrap_or_else(|e| panic!("{path}: {e}"));

            let token = publish_token(&keys, &signed, now);
            let resp = ureq::post(&endpoint)
                .set("content-type", "application/json")
                .set("x-even-publish-ts", &now.to_string())
                .set("x-even-publish-sig", &token)
                .timeout(std::time::Duration::from_secs(60))
                .send_string(&signed);
            match resp {
                Ok(r) => println!("PUBLISHED {path}\n  {}", r.into_string().unwrap_or_default()),
                Err(ureq::Error::Status(code, r)) => {
                    panic!("{path} -> {code}: {}", r.into_string().unwrap_or_default())
                }
                Err(e) => panic!("{path}: {e}"),
            }
        }
    }

    /// End-to-end trust check against the LIVE marketplace: fetch what even.dev
    /// actually serves and verify it with the shipping verifier and the embedded root.
    /// `#[ignore]` because it needs the network.
    ///
    ///   cargo test --lib agent_market::tests::live -- --ignored --nocapture
    ///
    /// This is the claim the whole feature rests on, so it is checked against the real
    /// bytes on the wire rather than against a package we just signed in memory.
    #[test]
    #[ignore]
    fn live_marketplace_packages_verify_against_the_embedded_root() {
        use crate::even_agents::verify::{embedded_roots, verify_package, VerifyContext};

        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let ctx = || VerifyContext {
            roots: embedded_roots(),
            revocation: None,
            enterprise_mode: false,
            require_tlog: false,
            now_unix: now,
        };

        let list = agent_market_list().expect("list agents");
        assert!(!list.is_empty(), "marketplace should not be empty");
        println!("{} agents listed", list.len());

        for a in &list {
            assert!(a.install_url().starts_with("https://even.dev/"), "user-facing URL must be even.dev");
            let envelope = agent_market_envelope(a.slug.clone()).expect("fetch envelope");
            let v = verify_package(&envelope, &ctx())
                .unwrap_or_else(|e| panic!("{} does not verify: {e}", a.slug));
            assert_eq!(v.package_id, a.package_id);
            assert_eq!(v.version, a.version);
            assert!(!v.review_key_ids.is_empty(), "{} lacks the Even review co-signature", a.slug);

            // Enterprise mode (publisher + review + a revocation list) must also pass,
            // or the package is unusable in exactly the environments that care most.
            let ent = VerifyContext {
                revocation: Some(crate::even_agents::verify::RevocationList::default()),
                enterprise_mode: true,
                ..ctx()
            };
            verify_package(&envelope, &ent)
                .unwrap_or_else(|e| panic!("{} fails enterprise verification: {e}", a.slug));

            // A single altered byte anywhere in the payload must break it, which is
            // what makes serving these over plain HTTPS from a CDN safe.
            let tampered = envelope.replacen("\"version\"", "\"versionX\"", 1);
            assert!(
                verify_package(&tampered, &ctx()).is_err(),
                "{} verified after tampering",
                a.slug
            );

            println!(
                "  {:<22} v{:<8} verified (publisher={} review={}) tamper-rejected",
                v.package_id,
                v.version,
                v.signer_key_ids.len(),
                v.review_key_ids.len()
            );
        }
    }

    #[test]
    fn slugs_are_restricted_to_safe_path_segments() {
        assert!(valid_slug("yc-brain"));
        assert!(valid_slug("theme-studio"));
        assert!(valid_slug("a1"));
        // Anything that could escape the route or reach PostgREST syntax.
        assert!(!valid_slug(""));
        assert!(!valid_slug("../etc/passwd"));
        assert!(!valid_slug("yc brain"));
        assert!(!valid_slug("YC-Brain"));
        assert!(!valid_slug("-leading-dash"));
        assert!(!valid_slug("slug?select=*"));
        assert!(!valid_slug(&"a".repeat(65)));
    }

    #[test]
    fn urls_are_even_dev_and_never_name_the_backend() {
        let a = MarketAgent {
            package_id: "even/yc-brain".into(),
            slug: "yc-brain".into(),
            name: "YC Brain".into(),
            description: String::new(),
            version: "1.0.0".into(),
            publisher_handle: "even".into(),
            verified: true,
            declared_risk: None,
            capabilities: Value::Null,
            components: Value::Null,
            compatibility: Value::Null,
            mcp_tools: vec![],
            installs: 0,
            published_at: None,
            untrusted_inputs: None,
            requested_policy: None,
            payload_digest: None,
        };
        assert_eq!(a.install_url(), "https://even.dev/agents/yc-brain.even");
        assert_eq!(a.page_url(), "https://even.dev/agents/yc-brain");
        assert!(!a.install_url().contains("supabase"));
    }
}
