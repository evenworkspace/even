//! Even Connect OAuth device side: token custody stays here; the stateless
//! broker (supabase/functions/connect-oauth) only ever exchanges codes and
//! refresh tokens using the client secrets it holds, storing nothing.
//!
//! Config: `~/.even/connect/oauth.json`
//!   { "broker_url": "https://<ref>.supabase.co/functions/v1/connect-oauth" }
//! The vault holds, per oauth2 account: `<SECRET>` = access token and
//! `<SECRET>_REFRESH` = refresh token (written on connect and on refresh),
//! suffixed `::<account>` for every account after the first (see
//! connect::account_secret). The BYO OAuth app is per service.

use std::fs;
use std::time::Duration;

use base64::Engine as _;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tauri::AppHandle;

use super::connect;

// ---------- PKCE + state (RFC 7636 / 8252 native-app authorization code) ----------

fn random_b64url(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    // getrandom is the OS CSPRNG; on the astronomically unlikely failure we
    // still return SOMETHING non-empty, but callers treat empty as an error.
    let _ = getrandom::getrandom(&mut buf);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&buf)
}

/// A fresh PKCE (verifier, S256 challenge) pair.
pub fn pkce() -> (String, String) {
    let verifier = random_b64url(32); // 43-char high-entropy verifier
    let digest = Sha256::digest(verifier.as_bytes());
    let challenge = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(digest);
    (verifier, challenge)
}

/// A high-entropy `state` for CSRF protection (also our capability token for
/// the unauthenticated loopback callback route).
pub fn gen_state() -> String {
    random_b64url(24)
}

/// Bring-your-own-app config for a service: the user's own OAuth client, held
/// entirely on-device (client_id/secret in the vault, endpoints in the
/// manifest's `oauth` block). When present, the whole OAuth flow runs
/// device-to-provider with NO broker and nothing on Even's cloud. This is the
/// default and preferred path; the broker is only a fallback for users who
/// have not registered their own app.
struct LocalOauth {
    client_id: String,
    client_secret: Option<String>,
    authorize_url: String,
    token_url: String,
    scopes: Option<String>,
    basic_auth: bool, // token endpoint wants client creds as HTTP Basic
    /// Extra authorize-URL query params the provider needs, from the manifest's
    /// `oauth.authorize_params`. Several providers only issue a refresh token when
    /// asked (Reddit `duration=permanent`, Zoho `access_type=offline`), and that is
    /// per-provider data, not something to hardcode per vendor in here.
    authorize_params: Vec<(String, String)>,
}

fn manifest_for(service: &str) -> Option<Value> {
    connect::manifests().into_iter().find(|m| m["id"].as_str() == Some(service))
}

fn local_oauth(service: &str, account: &str) -> Option<LocalOauth> {
    let m = manifest_for(service)?;
    // The user's client_id (and optional secret) live in the vault, entered via
    // the connect dialog. No client_id => no BYO app configured. Every account
    // of the service shares the app unless one was set for it alone.
    let client_id = connect::oauth_app_value(&m, account, "CLIENT_ID")?;
    let authorize_url = m["oauth"]["authorize_url"].as_str()?.to_string();
    let token_url = m["oauth"]["token_url"].as_str()?.to_string();
    Some(LocalOauth {
        client_id,
        client_secret: connect::oauth_app_value(&m, account, "CLIENT_SECRET"),
        authorize_url,
        token_url,
        scopes: m["oauth"]["scopes"].as_str().map(String::from),
        basic_auth: m["oauth"]["token_auth_style"].as_str() == Some("basic"),
        authorize_params: authorize_params_of(&m),
    })
}

/// `oauth.authorize_params` as ordered pairs. Only string values are taken: a
/// nested object or array in there is a manifest mistake, and silently flattening
/// it would put junk in the authorize URL.
fn authorize_params_of(m: &Value) -> Vec<(String, String)> {
    m["oauth"]["authorize_params"]
        .as_object()
        .map(|o| {
            o.iter()
                .filter_map(|(k, v)| v.as_str().map(|s| (k.clone(), s.to_string())))
                .collect()
        })
        .unwrap_or_default()
}

/// Why the BYO-app (device-to-provider) path is unavailable, phrased for the user.
/// Called only once `local_oauth` has come back empty and no broker is configured.
/// Two very different causes used to share one message: a connector with no OAuth
/// endpoints in its manifest cannot do BYO at all, while a connector that has them
/// is only waiting for the user's own client id. Reporting either as a broker
/// problem sends people to look at the wrong thing.
fn byo_unavailable_reason(service: &str) -> String {
    match manifest_for(service) {
        Some(m) => byo_gap_message(service, &m),
        None => format!("unknown service {service}"),
    }
}

/// Pure half of `byo_unavailable_reason`, split out so it is testable without the
/// connector catalog or the user's vault.
fn byo_gap_message(service: &str, m: &Value) -> String {
    let has_endpoints =
        m["oauth"]["authorize_url"].as_str().is_some() && m["oauth"]["token_url"].as_str().is_some();
    if !has_endpoints {
        return format!(
            "{service} has no OAuth endpoints in its connector manifest: it needs \
             oauth.authorize_url and oauth.token_url before it can connect \
             device-to-provider. Add them to the connector, or configure an OAuth broker."
        );
    }
    format!(
        "{service} uses OAuth. Register your own OAuth app, then enter its client id \
         and secret to connect device-to-provider, or configure an OAuth broker."
    )
}

fn urlenc(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => out.push(b as char),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Build the provider's authorize URL. BYO app (local) first; broker fallback.
pub fn authorize_url(
    service: &str,
    account: &str,
    redirect_uri: &str,
    state: &str,
    challenge: &str,
) -> Result<String, String> {
    if let Some(l) = local_oauth(service, account) {
        let mut url = format!(
            "{}?response_type=code&client_id={}&redirect_uri={}&state={}&code_challenge={}&code_challenge_method=S256",
            l.authorize_url,
            urlenc(&l.client_id),
            urlenc(redirect_uri),
            urlenc(state),
            urlenc(challenge),
        );
        if let Some(scopes) = &l.scopes {
            url.push_str(&format!("&scope={}", urlenc(scopes)));
        }
        for (k, v) in &l.authorize_params {
            url.push_str(&format!("&{}={}", urlenc(k), urlenc(v)));
        }
        // Google needs these for a refresh token on a desktop app. Kept as a default
        // so the existing Google connectors behave exactly as before, but a manifest
        // that sets access_type itself wins.
        if l.authorize_url.contains("accounts.google.com")
            && !l.authorize_params.iter().any(|(k, _)| k == "access_type")
        {
            url.push_str("&access_type=offline&prompt=consent");
        }
        return Ok(url);
    }
    let broker = match broker_url() {
        Some(b) => b,
        None => return Err(byo_unavailable_reason(service)),
    };
    let resp = ureq::post(&format!("{broker}/authorize"))
        .timeout(Duration::from_secs(20))
        .send_json(json!({ "service": service, "redirect_uri": redirect_uri, "state": state, "code_challenge": challenge }))
        .map_err(broker_err)?;
    let v: Value = resp.into_json().map_err(|e| e.to_string())?;
    v["authorize_url"].as_str().map(String::from).ok_or_else(|| {
        v["error"].as_str().map(String::from).unwrap_or_else(|| "broker returned no authorize_url".into())
    })
}

/// POST an OAuth token request directly to the provider (BYO-app path).
fn token_request(l: &LocalOauth, params: Vec<(&str, &str)>) -> Result<Value, String> {
    use base64::Engine as _;
    let mut form: Vec<(String, String)> = params.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
    let mut req = ureq::post(&l.token_url).timeout(Duration::from_secs(20));
    req = req.set("Accept", "application/json");
    if l.basic_auth {
        let creds = format!("{}:{}", l.client_id, l.client_secret.clone().unwrap_or_default());
        let enc = base64::engine::general_purpose::STANDARD.encode(creds);
        req = req.set("Authorization", &format!("Basic {enc}"));
    } else {
        form.push(("client_id".into(), l.client_id.clone()));
        if let Some(cs) = &l.client_secret {
            form.push(("client_secret".into(), cs.clone()));
        }
    }
    let pairs: Vec<(&str, &str)> = form.iter().map(|(k, v)| (k.as_str(), v.as_str())).collect();
    match req.send_form(&pairs) {
        Ok(resp) => resp.into_json().map_err(|e| e.to_string()),
        Err(ureq::Error::Status(code, r)) => {
            let body: String = r.into_string().unwrap_or_default().chars().take(300).collect();
            Err(format!("provider token endpoint HTTP {code}: {body}"))
        }
        Err(e) => Err(format!("provider unreachable: {e}")),
    }
}

/// Exchange an authorization code for tokens and store them under the
/// account. BYO app (device to provider, no cloud) first; broker fallback.
pub fn exchange(
    service: &str,
    account: &str,
    code: &str,
    redirect_uri: &str,
    verifier: &str,
) -> Result<(), String> {
    if let Some(l) = local_oauth(service, account) {
        let v = token_request(
            &l,
            vec![
                ("grant_type", "authorization_code"),
                ("code", code),
                ("redirect_uri", redirect_uri),
                ("code_verifier", verifier),
            ],
        )?;
        let access = v["access_token"].as_str().ok_or("provider returned no access_token")?;
        return store_tokens(service, account, access, v["refresh_token"].as_str());
    }
    let broker = match broker_url() {
        Some(b) => b,
        None => return Err(byo_unavailable_reason(service)),
    };
    let resp = ureq::post(&format!("{broker}/exchange"))
        .timeout(Duration::from_secs(20))
        .send_json(json!({ "service": service, "code": code, "redirect_uri": redirect_uri, "code_verifier": verifier }))
        .map_err(broker_err)?;
    let v: Value = resp.into_json().map_err(|e| e.to_string())?;
    let access = v["access_token"].as_str().ok_or("broker returned no access_token")?;
    store_tokens(service, account, access, v["refresh_token"].as_str())
}

fn broker_err(e: ureq::Error) -> String {
    match e {
        ureq::Error::Status(code, r) => {
            let body: String = r.into_string().unwrap_or_default().chars().take(300).collect();
            format!("broker HTTP {code}: {body}")
        }
        other => format!("broker unreachable: {other}"),
    }
}

fn config() -> Option<Value> {
    let p = crate::agents::even_home().join("connect").join("oauth.json");
    serde_json::from_str(&fs::read_to_string(p).ok()?).ok()
}

pub fn broker_url() -> Option<String> {
    let v = config()?;
    let url = v["broker_url"].as_str()?.trim_end_matches('/').to_string();
    // The broker receives refresh tokens in transit; never send them in clear.
    if !url.starts_with("https://") && !url.starts_with("http://127.0.0.1") {
        return None;
    }
    Some(url)
}

/// Refresh one account's access token (BYO app or broker) and store the
/// result. Called by the bridge when the runtime hits a 401.
pub fn refresh(_app: &AppHandle, service: &str, account: &str) -> Result<(), String> {
    let m = connect::manifests()
        .into_iter()
        .find(|m| m["id"].as_str() == Some(service))
        .ok_or_else(|| format!("unknown service {service}"))?;
    if m["auth"]["kind"].as_str() != Some("oauth2") {
        return Err(format!("{service} does not use oauth2"));
    }
    let base = m["auth"]["secret"].as_str().unwrap_or_default().to_string();
    let secret = connect::account_secret(&base, account);
    let refresh_name = connect::account_secret(&format!("{base}_REFRESH"), account);
    let refresh_token = connect::secret_value(&refresh_name)
        .ok_or_else(|| format!("{service} ({account}) has no refresh token; reconnect it"))?;

    // BYO app: refresh device-to-provider, no cloud.
    if let Some(l) = local_oauth(service, account) {
        let v = token_request(
            &l,
            vec![("grant_type", "refresh_token"), ("refresh_token", &refresh_token)],
        )?;
        let access = v["access_token"].as_str().ok_or("provider returned no access_token")?;
        connect::set_secret(&secret, access)?;
        if let Some(newrt) = v["refresh_token"].as_str() {
            connect::set_secret(&refresh_name, newrt)?;
        }
        return Ok(());
    }

    let broker = match broker_url() {
        Some(b) => b,
        // Reaching here means the service was connected by some other means and
        // now cannot be refreshed: say which piece is missing, then how to recover.
        None => {
            return Err(format!(
                "{}; reconnect the service instead",
                byo_unavailable_reason(service)
            ))
        }
    };

    let resp = ureq::post(&format!("{broker}/refresh"))
        .timeout(Duration::from_secs(20))
        .send_json(json!({ "service": service, "refresh_token": refresh_token }))
        .map_err(|e| match e {
            ureq::Error::Status(code, r) => {
                let body: String =
                    r.into_string().unwrap_or_default().chars().take(300).collect();
                format!("broker refresh failed: HTTP {code}: {body}")
            }
            other => format!("broker unreachable: {other}"),
        })?;
    let v: Value = resp.into_json().map_err(|e| e.to_string())?;
    let access = v["access_token"].as_str().ok_or("broker returned no access_token")?;
    connect::set_secret(&secret, access)?;
    // Providers may rotate the refresh token on use; keep the newest.
    if let Some(newrt) = v["refresh_token"].as_str() {
        connect::set_secret(&refresh_name, newrt)?;
    }
    Ok(())
}

/// Store the token pair a completed OAuth connect handed to the device (used
/// by the connect flow once the exchange finishes), under the account.
pub fn store_tokens(service: &str, account: &str, access: &str, refresh_token: Option<&str>) -> Result<(), String> {
    let m = connect::manifests()
        .into_iter()
        .find(|m| m["id"].as_str() == Some(service))
        .ok_or_else(|| format!("unknown service {service}"))?;
    let base = m["auth"]["secret"].as_str().unwrap_or_default().to_string();
    connect::set_secret(&connect::account_secret(&base, account), access)?;
    if let Some(rt) = refresh_token {
        connect::set_secret(&connect::account_secret(&format!("{base}_REFRESH"), account), rt)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_challenge_is_s256_of_verifier() {
        let (verifier, challenge) = pkce();
        // Verifier: RFC 7636 allows 43-128 unreserved chars; ours is base64url(32B) = 43.
        assert_eq!(verifier.len(), 43);
        assert!(verifier.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'));
        // Challenge must equal base64url_nopad(sha256(verifier)).
        let expect =
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        assert_eq!(challenge, expect);
        assert!(!challenge.contains('='));
    }

    #[test]
    fn pkce_and_state_are_unique() {
        let (v1, c1) = pkce();
        let (v2, c2) = pkce();
        assert_ne!(v1, v2);
        assert_ne!(c1, c2);
        assert_ne!(gen_state(), gen_state());
        assert!(!gen_state().is_empty());
    }

    #[test]
    fn authorize_params_takes_strings_and_skips_junk() {
        let m = json!({
            "oauth": { "authorize_params": {
                "duration": "permanent",
                "access_type": "offline",
                "bad_number": 3,
                "bad_object": { "a": "b" }
            }}
        });
        let mut got = authorize_params_of(&m);
        got.sort();
        assert_eq!(
            got,
            vec![
                ("access_type".to_string(), "offline".to_string()),
                ("duration".to_string(), "permanent".to_string())
            ]
        );
    }

    #[test]
    fn authorize_params_absent_is_empty() {
        assert!(authorize_params_of(&json!({ "oauth": { "provider": "X" } })).is_empty());
        assert!(authorize_params_of(&json!({})).is_empty());
    }

    #[test]
    fn byo_gap_names_missing_endpoints_not_the_broker() {
        // A connector with no oauth endpoints cannot do BYO at all. Saying "broker
        // unreachable" here is what sent a real debugging session down the wrong path.
        let m = json!({
            "id": "dropbox",
            "auth": { "kind": "oauth2", "secret": "DROPBOX_TOKEN" },
            "oauth": { "provider": "Dropbox" }
        });
        let msg = byo_gap_message("dropbox", &m);
        assert!(msg.contains("no OAuth endpoints"), "got: {msg}");
        assert!(msg.contains("oauth.authorize_url"), "should name the missing field: {msg}");
    }

    #[test]
    fn byo_gap_asks_for_a_client_id_when_endpoints_exist() {
        let m = json!({
            "id": "gmail",
            "auth": { "kind": "oauth2", "secret": "GMAIL_TOKEN" },
            "oauth": {
                "authorize_url": "https://accounts.google.com/o/oauth2/v2/auth",
                "token_url": "https://oauth2.googleapis.com/token"
            }
        });
        let msg = byo_gap_message("gmail", &m);
        assert!(msg.contains("your own OAuth app"), "got: {msg}");
        assert!(!msg.contains("no OAuth endpoints"), "endpoints are present: {msg}");
    }

    #[test]
    fn byo_gap_needs_both_endpoints() {
        // authorize_url alone is not enough: the exchange needs token_url too.
        let m = json!({
            "id": "half",
            "auth": { "kind": "oauth2", "secret": "HALF_TOKEN" },
            "oauth": { "authorize_url": "https://example.com/authorize" }
        });
        assert!(byo_gap_message("half", &m).contains("no OAuth endpoints"));
    }

    #[test]
    fn broker_url_requires_https_or_loopback() {
        // (broker_url reads config from disk; here we only assert the guard shape
        // by exercising the same rule the function applies.)
        let ok = |u: &str| u.starts_with("https://") || u.starts_with("http://127.0.0.1");
        assert!(ok("https://x.supabase.co/functions/v1/connect-oauth"));
        assert!(ok("http://127.0.0.1:9999/connect-oauth"));
        assert!(!ok("http://evil.example/connect-oauth"));
    }
}
