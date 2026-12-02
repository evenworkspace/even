//! Even Passkeys: sign in to websites in Even's browser with a passkey,
//! confirmed by Touch ID (or the login password / Apple Watch).
//!
//! Why Even answers WebAuthn itself: WebKit runs WebAuthn in an embedded
//! WKWebView only for apps holding Apple's restricted
//! `com.apple.developer.web-browser.public-key-credential` entitlement, and
//! Secure Enclave keys need a provisioning profile. Without them a site's
//! `navigator.credentials.create/get` simply fails. So, like a password
//! manager's passkey provider:
//!
//! * a page-world shim (nbrowser.rs PASSKEY_SHIM) replaces
//!   `navigator.credentials.create/get` for `publicKey` requests and posts
//!   them to a native script-message handler (passkeys.m);
//! * the handler takes the ORIGIN from WebKit's frame info (the page cannot
//!   forge it) and calls `even_passkey_request` here;
//! * we check the relying party against that origin (the same rule browsers
//!   apply), ask for Touch ID, and build a standard WebAuthn response:
//!   ES256 (P-256) keys, "none" attestation, a device-bound credential.
//!
//! Keys are stored in `~/.even/passkeys/passkeys.enc`, AES-256-GCM encrypted
//! with a key kept in the login keychain. Every use needs Touch ID or the
//! password. Passkeys saved in iCloud Keychain by Safari are not reachable
//! (that is exactly what the entitlement gates); the browser keeps its
//! "open in your system browser" handoff for those.

use base64::engine::general_purpose::URL_SAFE_NO_PAD as B64;
use base64::Engine;
use p256::ecdsa::signature::Signer;
use p256::ecdsa::{Signature, SigningKey};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};
use zeroize::Zeroizing;

// ---------------------------------------------------------------- store

#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Passkey {
    /// Credential id, base64url.
    pub id: String,
    pub rp_id: String,
    /// The site's user handle, base64url.
    pub user_handle: String,
    pub user_name: String,
    pub display_name: String,
    /// P-256 private scalar, base64url. Only ever on disk encrypted.
    pub secret: String,
    pub created_ms: u64,
    pub last_used_ms: u64,
}

/// What the UI may see: never the secret.
#[derive(Serialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct PasskeyInfo {
    pub id: String,
    pub rp_id: String,
    pub user_name: String,
    pub display_name: String,
    pub created_ms: u64,
    pub last_used_ms: u64,
}

impl From<&Passkey> for PasskeyInfo {
    fn from(p: &Passkey) -> Self {
        PasskeyInfo {
            id: p.id.clone(),
            rp_id: p.rp_id.clone(),
            user_name: p.user_name.clone(),
            display_name: p.display_name.clone(),
            created_ms: p.created_ms,
            last_used_ms: p.last_used_ms,
        }
    }
}

fn home() -> PathBuf {
    std::env::var_os("HOME").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."))
}

fn store_path() -> PathBuf {
    home().join(".even").join("passkeys").join("passkeys.enc")
}

const KEYCHAIN_SERVICE: &str = "even-passkeys";
const KEYCHAIN_ACCOUNT: &str = "store-v1";

fn store_lock() -> &'static Mutex<()> {
    static L: OnceLock<Mutex<()>> = OnceLock::new();
    L.get_or_init(|| Mutex::new(()))
}

fn key_cache() -> &'static Mutex<Option<Zeroizing<Vec<u8>>>> {
    static C: OnceLock<Mutex<Option<Zeroizing<Vec<u8>>>>> = OnceLock::new();
    C.get_or_init(|| Mutex::new(None))
}

fn key_file() -> PathBuf {
    store_path().with_file_name(".key")
}

/// The store key: login keychain, or a 0600 key file when the keychain is
/// unavailable (the dev sandbox sets EVEN_MEMORY_NO_KEYCHAIN for the same
/// reason Memory does).
fn store_key() -> Result<Zeroizing<Vec<u8>>, String> {
    use crate::even_agents::secrets::{KeychainStore, OsKeychain, SecretError};
    let mut g = key_cache().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(k) = g.as_ref() {
        return Ok(k.clone());
    }
    let no_chain = std::env::var_os("EVEN_MEMORY_NO_KEYCHAIN").is_some();
    if no_chain {
        if let Ok(s) = std::fs::read(key_file()) {
            if s.len() == 32 {
                let k = Zeroizing::new(s);
                *g = Some(k.clone());
                return Ok(k);
            }
        }
    }
    let got = if no_chain {
        Err(SecretError::NotFound("keychain disabled".into()))
    } else {
        OsKeychain.get(KEYCHAIN_SERVICE, KEYCHAIN_ACCOUNT)
    };
    let key = match got {
        Ok(k) if k.len() == 32 => k,
        Ok(_) => return Err("the passkey key in the keychain has the wrong length".into()),
        Err(SecretError::NotFound(_)) if !store_path().exists() => {
            let mut b = vec![0u8; 32];
            getrandom::getrandom(&mut b).map_err(|e| format!("getrandom: {e}"))?;
            let k = Zeroizing::new(b);
            if no_chain || OsKeychain.set(KEYCHAIN_SERVICE, KEYCHAIN_ACCOUNT, &k).is_err() {
                let p = key_file();
                if let Some(d) = p.parent() {
                    std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
                }
                std::fs::write(&p, &k[..]).map_err(|e| e.to_string())?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600));
                }
            }
            k
        }
        Err(SecretError::NotFound(_)) => {
            return Err("Your Even passkeys are encrypted but their key is missing from the keychain.".into())
        }
        Err(e) => return Err(format!("passkey key unavailable: {e}")),
    };
    *g = Some(key.clone());
    Ok(key)
}

fn seal(key: &[u8], plain: &[u8]) -> Result<Vec<u8>, String> {
    use aes_gcm::aead::{Aead, KeyInit};
    use aes_gcm::{Aes256Gcm, Nonce};
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|e| e.to_string())?;
    let mut nonce = [0u8; 12];
    getrandom::getrandom(&mut nonce).map_err(|e| e.to_string())?;
    let mut out = nonce.to_vec();
    out.extend(cipher.encrypt(Nonce::from_slice(&nonce), plain).map_err(|_| "encrypt failed")?);
    Ok(out)
}

fn open_sealed(key: &[u8], data: &[u8]) -> Result<Zeroizing<Vec<u8>>, String> {
    use aes_gcm::aead::{Aead, KeyInit};
    use aes_gcm::{Aes256Gcm, Nonce};
    if data.len() < 12 {
        return Err("passkey store is corrupt".into());
    }
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|e| e.to_string())?;
    cipher
        .decrypt(Nonce::from_slice(&data[..12]), &data[12..])
        .map(Zeroizing::new)
        .map_err(|_| "could not decrypt the passkey store".into())
}

fn load_at(path: &std::path::Path, key: &[u8]) -> Result<Vec<Passkey>, String> {
    match std::fs::read(path) {
        Ok(d) => {
            let plain = open_sealed(key, &d)?;
            serde_json::from_slice(&plain).map_err(|e| e.to_string())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(vec![]),
        Err(e) => Err(e.to_string()),
    }
}

fn save_at(path: &std::path::Path, key: &[u8], all: &[Passkey]) -> Result<(), String> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).map_err(|e| e.to_string())?;
    }
    let plain = Zeroizing::new(serde_json::to_vec(all).map_err(|e| e.to_string())?);
    let sealed = seal(key, &plain)?;
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, sealed).map_err(|e| e.to_string())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    std::fs::rename(&tmp, path).map_err(|e| e.to_string())
}

fn load() -> Result<Vec<Passkey>, String> {
    load_at(&store_path(), &store_key()?)
}

fn save(all: &[Passkey]) -> Result<(), String> {
    save_at(&store_path(), &store_key()?, all)
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

// ---------------------------------------------------------------- errors

/// A WebAuthn failure: `name` becomes the DOMException name in the page.
#[derive(Debug, PartialEq)]
pub struct WaError {
    pub name: &'static str,
    pub message: String,
}

fn wa(name: &'static str, message: impl Into<String>) -> WaError {
    WaError { name, message: message.into() }
}

// ---------------------------------------------------------------- origin + rp id

#[derive(Debug, Clone, PartialEq)]
pub struct Origin {
    pub scheme: String,
    pub host: String,
    pub serialized: String,
}

/// Parse "scheme://host[:port]" as WebKit's WKSecurityOrigin gives it.
pub fn parse_origin(s: &str) -> Option<Origin> {
    let (scheme, rest) = s.split_once("://")?;
    let host = if rest.starts_with('[') {
        rest.split_once(']').map(|(h, _)| format!("{h}]"))?
    } else {
        rest.split(':').next()?.to_string()
    };
    if host.is_empty() {
        return None;
    }
    Some(Origin {
        scheme: scheme.to_ascii_lowercase(),
        host: host.to_ascii_lowercase(),
        serialized: s.to_ascii_lowercase(),
    })
}

/// Suffixes shared by unrelated owners: a relying party id may never be one
/// of these (a site at a.github.io must not claim "github.io"). Browsers use
/// the full Public Suffix List; this covers the common multi-tenant hosts and
/// second-level country domains.
const SHARED_SUFFIXES: &[&str] = &[
    "github.io", "gitlab.io", "vercel.app", "netlify.app", "pages.dev", "workers.dev", "herokuapp.com",
    "appspot.com", "web.app", "firebaseapp.com", "blogspot.com", "azurewebsites.net", "cloudfront.net",
    "amazonaws.com", "onrender.com", "fly.dev", "railway.app", "glitch.me", "replit.app", "ngrok.io",
    "ngrok-free.app", "trycloudflare.com", "surge.sh", "co.uk", "org.uk", "ac.uk", "gov.uk", "me.uk",
    "co.ke", "or.ke", "ac.ke", "go.ke", "ne.ke", "co.za", "org.za", "com.au", "net.au", "org.au",
    "co.nz", "co.jp", "ne.jp", "or.jp", "co.in", "net.in", "org.in", "com.br", "com.cn", "com.mx",
    "com.ng", "com.tr", "co.il", "co.kr", "com.sg", "com.hk", "com.tw", "co.ug", "co.tz", "com.gh",
];

fn is_ip(host: &str) -> bool {
    host.starts_with('[') || host.parse::<std::net::Ipv4Addr>().is_ok()
}

/// The relying party id a request may use from this origin: `requested` when
/// it is the origin's host or a registrable parent of it, the host itself
/// when nothing was requested. Same rule as WebAuthn §5.1.3 step 8.
pub fn effective_rp_id(origin: &Origin, requested: Option<&str>) -> Result<String, WaError> {
    let secure = origin.scheme == "https"
        || (origin.scheme == "http" && (origin.host == "localhost" || origin.host.ends_with(".localhost")));
    if !secure {
        return Err(wa("SecurityError", "passkeys need a secure (https) page"));
    }
    let host = &origin.host;
    let rp = match requested.map(str::trim).filter(|s| !s.is_empty()) {
        None => host.clone(),
        Some(r) => r.to_ascii_lowercase(),
    };
    if is_ip(host) {
        if rp != *host {
            return Err(wa("SecurityError", "the relying party id does not match this address"));
        }
        return Ok(rp);
    }
    let matches = *host == rp || host.ends_with(&format!(".{rp}"));
    let registrable = rp == "localhost" || (rp.contains('.') && !SHARED_SUFFIXES.contains(&rp.as_str()));
    if !matches || !registrable {
        return Err(wa("SecurityError", format!("{rp} is not a valid relying party for {host}")));
    }
    Ok(rp)
}

// ---------------------------------------------------------------- CBOR (just what WebAuthn needs)

fn cbor_head(out: &mut Vec<u8>, major: u8, n: u64) {
    let m = major << 5;
    if n < 24 {
        out.push(m | n as u8);
    } else if n < 0x100 {
        out.extend([m | 24, n as u8]);
    } else if n < 0x10000 {
        out.push(m | 25);
        out.extend((n as u16).to_be_bytes());
    } else {
        out.push(m | 26);
        out.extend((n as u32).to_be_bytes());
    }
}

fn cbor_int(out: &mut Vec<u8>, v: i64) {
    if v >= 0 {
        cbor_head(out, 0, v as u64);
    } else {
        cbor_head(out, 1, (-1 - v) as u64);
    }
}

fn cbor_bytes(out: &mut Vec<u8>, b: &[u8]) {
    cbor_head(out, 2, b.len() as u64);
    out.extend_from_slice(b);
}

fn cbor_text(out: &mut Vec<u8>, s: &str) {
    cbor_head(out, 3, s.len() as u64);
    out.extend_from_slice(s.as_bytes());
}

/// COSE_Key for an ES256 public key (RFC 9053), canonical key order.
fn cose_es256(x: &[u8], y: &[u8]) -> Vec<u8> {
    let mut o = vec![];
    cbor_head(&mut o, 5, 5);
    cbor_int(&mut o, 1); // kty
    cbor_int(&mut o, 2); //   EC2
    cbor_int(&mut o, 3); // alg
    cbor_int(&mut o, -7); //   ES256
    cbor_int(&mut o, -1); // crv
    cbor_int(&mut o, 1); //   P-256
    cbor_int(&mut o, -2);
    cbor_bytes(&mut o, x);
    cbor_int(&mut o, -3);
    cbor_bytes(&mut o, y);
    o
}

fn attestation_none(auth_data: &[u8]) -> Vec<u8> {
    let mut o = vec![];
    cbor_head(&mut o, 5, 3);
    cbor_text(&mut o, "fmt");
    cbor_text(&mut o, "none");
    cbor_text(&mut o, "attStmt");
    cbor_head(&mut o, 5, 0);
    cbor_text(&mut o, "authData");
    cbor_bytes(&mut o, auth_data);
    o
}

/// SubjectPublicKeyInfo DER for an uncompressed P-256 point.
fn spki_p256(point: &[u8]) -> Vec<u8> {
    const PREFIX: [u8; 26] = [
        0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2a, 0x86, 0x48, 0xce, 0x3d, 0x02, 0x01, 0x06, 0x08, 0x2a, 0x86, 0x48,
        0xce, 0x3d, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00,
    ];
    let mut o = PREFIX.to_vec();
    o.extend_from_slice(point);
    o
}

/// Even's authenticator model id (AAGUID): stable, derived from a fixed label.
fn aaguid() -> [u8; 16] {
    let h = Sha256::digest(b"Even Passkeys v1");
    let mut a = [0u8; 16];
    a.copy_from_slice(&h[..16]);
    a
}

const FLAG_UP: u8 = 0x01;
const FLAG_UV: u8 = 0x04;
const FLAG_AT: u8 = 0x40;

fn client_data(kind: &str, challenge: &[u8], origin: &str) -> Vec<u8> {
    // Key order and spacing match what browsers emit.
    format!(
        "{{\"type\":{},\"challenge\":{},\"origin\":{},\"crossOrigin\":false}}",
        serde_json::to_string(kind).unwrap_or_default(),
        serde_json::to_string(&B64.encode(challenge)).unwrap_or_default(),
        serde_json::to_string(origin).unwrap_or_default(),
    )
    .into_bytes()
}

fn b64(v: &Value) -> Option<Vec<u8>> {
    v.as_str().and_then(|s| B64.decode(s.trim_end_matches('=')).ok())
}

fn new_signing_key() -> Result<SigningKey, String> {
    for _ in 0..8 {
        let mut b = Zeroizing::new([0u8; 32]);
        getrandom::getrandom(&mut b[..]).map_err(|e| e.to_string())?;
        if let Ok(k) = SigningKey::from_slice(&b[..]) {
            return Ok(k);
        }
    }
    Err("could not generate a key".into())
}

// ---------------------------------------------------------------- the user (Touch ID + picker)

/// How a ceremony talks to the person: Touch ID and the account picker in the
/// app; scripted in tests.
pub trait User {
    /// true = verified (Touch ID, Watch or password).
    fn verify(&self, reason: &str) -> Result<bool, WaError>;
    /// Index of the chosen account, None = cancelled.
    fn pick(&self, title: &str, labels: &[String]) -> Option<usize>;
}

// ---------------------------------------------------------------- ceremonies

/// navigator.credentials.create({publicKey}) for `origin`.
pub fn create(all: &mut Vec<Passkey>, origin: &Origin, pk: &Value, user: &dyn User) -> Result<Value, WaError> {
    let rp_id = effective_rp_id(origin, pk.pointer("/rp/id").and_then(Value::as_str))?;
    let challenge = b64(&pk["challenge"]).ok_or_else(|| wa("TypeError", "missing challenge"))?;
    let user_id = b64(&pk.pointer("/user/id").cloned().unwrap_or(Value::Null))
        .filter(|u| !u.is_empty() && u.len() <= 64)
        .ok_or_else(|| wa("TypeError", "missing or invalid user.id"))?;
    let user_name = pk.pointer("/user/name").and_then(Value::as_str).unwrap_or("").to_string();
    let display_name = pk.pointer("/user/displayName").and_then(Value::as_str).unwrap_or("").to_string();
    // ES256 only (every site lists it; an empty list means the defaults, which include it).
    let algs: Vec<i64> = pk["pubKeyCredParams"]
        .as_array()
        .map(|a| a.iter().filter_map(|p| p["alg"].as_i64()).collect())
        .unwrap_or_default();
    if !algs.is_empty() && !algs.contains(&-7) {
        return Err(wa("NotSupportedError", "this site needs a key type Even passkeys do not offer"));
    }
    let excluded: Vec<String> = pk["excludeCredentials"]
        .as_array()
        .map(|a| a.iter().filter_map(|c| b64(&c["id"])).map(|b| B64.encode(b)).collect())
        .unwrap_or_default();
    let who = if user_name.is_empty() { display_name.clone() } else { user_name.clone() };
    let reason = if who.is_empty() {
        format!("create a passkey for {rp_id}")
    } else {
        format!("create a passkey for {who} on {rp_id}")
    };
    if !user.verify(&reason)? {
        return Err(wa("NotAllowedError", "cancelled"));
    }
    if all.iter().any(|p| p.rp_id == rp_id && excluded.contains(&p.id)) {
        return Err(wa("InvalidStateError", "you already have an Even passkey for this account"));
    }
    let key = new_signing_key().map_err(|e| wa("UnknownError", e))?;
    let mut cred_id = [0u8; 16];
    getrandom::getrandom(&mut cred_id).map_err(|e| wa("UnknownError", e.to_string()))?;
    // Uncompressed SEC1 point: 0x04, then X and Y (32 bytes each).
    let point = key.verifying_key().to_sec1_point(false);
    let raw = point.as_bytes();
    if raw.len() != 65 || raw[0] != 0x04 {
        return Err(wa("UnknownError", "bad public key"));
    }
    let (x, y) = (raw[1..33].to_vec(), raw[33..65].to_vec());
    let mut auth = Sha256::digest(rp_id.as_bytes()).to_vec();
    auth.push(FLAG_UP | FLAG_UV | FLAG_AT);
    auth.extend(0u32.to_be_bytes());
    auth.extend(aaguid());
    auth.extend((cred_id.len() as u16).to_be_bytes());
    auth.extend(cred_id);
    auth.extend(cose_es256(&x, &y));
    let cdj = client_data("webauthn.create", &challenge, &origin.serialized);
    let id = B64.encode(cred_id);
    let user_handle = B64.encode(&user_id);
    // One passkey per account per site: a new one replaces the old.
    all.retain(|p| !(p.rp_id == rp_id && p.user_handle == user_handle));
    let now = now_ms();
    all.push(Passkey {
        id: id.clone(),
        rp_id,
        user_handle,
        user_name,
        display_name,
        secret: B64.encode(key.to_bytes()),
        created_ms: now,
        last_used_ms: now,
    });
    let mut ext = json!({});
    if pk.pointer("/extensions/credProps").and_then(Value::as_bool) == Some(true) {
        ext = json!({ "credProps": { "rk": true } });
    }
    Ok(json!({
        "id": id,
        "type": "public-key",
        "response": {
            "clientDataJSON": B64.encode(&cdj),
            "attestationObject": B64.encode(attestation_none(&auth)),
            "authenticatorData": B64.encode(&auth),
            "publicKey": B64.encode(spki_p256(point.as_bytes())),
            "publicKeyAlgorithm": -7,
            "transports": ["internal"],
        },
        "clientExtensionResults": ext,
    }))
}

/// The passkeys this origin could use for this request (no UI).
fn candidates<'a>(all: &'a [Passkey], rp_id: &str, pk: &Value) -> Vec<&'a Passkey> {
    let allow: Vec<String> = pk["allowCredentials"]
        .as_array()
        .map(|a| a.iter().filter_map(|c| b64(&c["id"])).map(|b| B64.encode(b)).collect())
        .unwrap_or_default();
    all.iter()
        .filter(|p| p.rp_id == rp_id && (allow.is_empty() || allow.contains(&p.id)))
        .collect()
}

/// Whether this origin has a usable passkey (drives autofill sign-in).
pub fn has(all: &[Passkey], origin: &Origin, pk: &Value) -> bool {
    effective_rp_id(origin, pk["rpId"].as_str())
        .map(|rp| !candidates(all, &rp, pk).is_empty())
        .unwrap_or(false)
}

fn label(p: &Passkey) -> String {
    match (p.display_name.trim(), p.user_name.trim()) {
        ("", "") => "Passkey".into(),
        (d, "") => d.into(),
        ("", u) => u.into(),
        (d, u) if d == u => u.into(),
        (d, u) => format!("{d} ({u})"),
    }
}

/// navigator.credentials.get({publicKey}) for `origin`.
pub fn get(all: &mut [Passkey], origin: &Origin, pk: &Value, user: &dyn User) -> Result<Value, WaError> {
    let rp_id = effective_rp_id(origin, pk["rpId"].as_str())?;
    let challenge = b64(&pk["challenge"]).ok_or_else(|| wa("TypeError", "missing challenge"))?;
    let found: Vec<String> = candidates(all, &rp_id, pk).iter().map(|p| p.id.clone()).collect();
    if found.is_empty() {
        // "NoPasskey" tells the shim to offer the system browser (iCloud passkeys).
        return Err(wa("NoPasskey", format!("no Even passkey for {rp_id}")));
    }
    let chosen = if found.len() == 1 {
        found[0].clone()
    } else {
        let mut labels: Vec<String> = vec![];
        for id in &found {
            let p = all.iter().find(|p| &p.id == id).expect("candidate");
            let mut l = label(p);
            let mut n = 2;
            while labels.contains(&l) {
                l = format!("{} ({n})", label(p));
                n += 1;
            }
            labels.push(l);
        }
        let i = user
            .pick(&format!("Sign in to {rp_id}"), &labels)
            .ok_or_else(|| wa("NotAllowedError", "cancelled"))?;
        found.get(i).cloned().ok_or_else(|| wa("NotAllowedError", "cancelled"))?
    };
    let p = all.iter_mut().find(|p| p.id == chosen).expect("chosen");
    let who = label(p);
    if !user.verify(&format!("sign in to {rp_id} as {who}"))? {
        return Err(wa("NotAllowedError", "cancelled"));
    }
    let secret = Zeroizing::new(B64.decode(&p.secret).map_err(|_| wa("UnknownError", "damaged passkey"))?);
    let key = SigningKey::from_slice(&secret).map_err(|_| wa("UnknownError", "damaged passkey"))?;
    let mut auth = Sha256::digest(rp_id.as_bytes()).to_vec();
    auth.push(FLAG_UP | FLAG_UV);
    auth.extend(0u32.to_be_bytes());
    let cdj = client_data("webauthn.get", &challenge, &origin.serialized);
    let mut signed = auth.clone();
    signed.extend(Sha256::digest(&cdj));
    let sig: Signature = key.sign(&signed);
    p.last_used_ms = now_ms();
    Ok(json!({
        "id": p.id,
        "type": "public-key",
        "response": {
            "clientDataJSON": B64.encode(&cdj),
            "authenticatorData": B64.encode(&auth),
            "signature": B64.encode(sig.to_der().as_bytes()),
            "userHandle": p.user_handle,
        },
        "clientExtensionResults": {},
    }))
}

/// One request from the page. `main_frame` false = an embedded frame, which
/// we refuse (we cannot show which site is asking).
pub fn handle(all: &mut Vec<Passkey>, req: &Value, origin: &str, main_frame: bool, user: &dyn User) -> Result<Value, WaError> {
    let origin = parse_origin(origin).ok_or_else(|| wa("SecurityError", "unknown origin"))?;
    if !main_frame {
        return Err(wa("NotAllowedError", "Even passkeys work on the page itself, not inside an embedded frame"));
    }
    let pk = &req["publicKey"];
    match req["op"].as_str() {
        Some("create") => create(all, &origin, pk, user),
        Some("get") => get(all, &origin, pk, user),
        Some("has") => Ok(json!({ "has": has(all, &origin, pk) })),
        _ => Err(wa("NotSupportedError", "unknown request")),
    }
}

// ---------------------------------------------------------------- the app side

/// One ceremony at a time: two Touch ID prompts at once confuse everyone.
fn busy() -> &'static Mutex<()> {
    static B: OnceLock<Mutex<()>> = OnceLock::new();
    B.get_or_init(|| Mutex::new(()))
}

#[cfg(target_os = "macos")]
mod native {
    use super::*;
    use std::ffi::{c_char, c_void, CStr, CString};

    extern "C" {
        fn even_passkey_reply(ctx: *mut c_void, ok: *const c_char, err: *const c_char);
        fn even_passkey_verify(reason: *const c_char) -> i32;
        fn even_passkey_pick(title: *const c_char, items: *const c_char) -> i32;
        fn even_passkeys_install(webview: *mut c_void);
    }

    pub fn install(webview: *mut c_void) {
        unsafe { even_passkeys_install(webview) }
    }

    struct MacUser;

    /// Dev-only: EVEN_PASSKEY_TEST_APPROVE=1 approves without Touch ID and
    /// picks the first account, so the ceremony can be tested end to end.
    fn auto_approve() -> bool {
        cfg!(debug_assertions) && std::env::var("EVEN_PASSKEY_TEST_APPROVE").as_deref() == Ok("1")
    }

    impl User for MacUser {
        fn verify(&self, reason: &str) -> Result<bool, WaError> {
            if auto_approve() {
                return Ok(true);
            }
            let r = CString::new(reason.replace('\0', "")).unwrap_or_default();
            match unsafe { even_passkey_verify(r.as_ptr()) } {
                1 => Ok(true),
                -1 => Err(wa("NotAllowedError", "this Mac has no Touch ID or login password to confirm a passkey")),
                _ => Ok(false),
            }
        }
        fn pick(&self, title: &str, labels: &[String]) -> Option<usize> {
            if auto_approve() {
                return Some(0);
            }
            let t = CString::new(title.replace('\0', "")).unwrap_or_default();
            let items = CString::new(labels.join("\n").replace('\0', "")).unwrap_or_default();
            let i = unsafe { even_passkey_pick(t.as_ptr(), items.as_ptr()) };
            (i >= 0).then_some(i as usize)
        }
    }

    struct Ctx(*mut c_void);
    unsafe impl Send for Ctx {}

    fn reply(ctx: Ctx, out: Result<Value, WaError>) {
        let (ok, err) = match out {
            Ok(v) => (CString::new(v.to_string()).ok(), None),
            Err(e) => (None, CString::new(format!("{}: {}", e.name, e.message).replace('\0', "")).ok()),
        };
        unsafe {
            even_passkey_reply(
                ctx.0,
                ok.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()),
                err.as_ref().map_or(std::ptr::null(), |s| s.as_ptr()),
            )
        }
    }

    fn run(json: String, origin: String, main_frame: bool) -> Result<Value, WaError> {
        let req: Value = serde_json::from_str(&json).map_err(|_| wa("TypeError", "bad request"))?;
        let quick = req["op"].as_str() == Some("has");
        let _turn = if quick {
            None
        } else {
            Some(busy().try_lock().map_err(|_| wa("NotAllowedError", "another passkey request is open"))?)
        };
        let _g = store_lock().lock().unwrap_or_else(|e| e.into_inner());
        let mut all = load().map_err(|e| wa("UnknownError", e))?;
        let before = all.len();
        let before_used: Vec<u64> = all.iter().map(|p| p.last_used_ms).collect();
        let out = handle(&mut all, &req, &origin, main_frame, &MacUser)?;
        let changed = all.len() != before || all.iter().map(|p| p.last_used_ms).ne(before_used);
        if changed {
            save(&all).map_err(|e| wa("UnknownError", e))?;
            if let Some(app) = crate::passkeys::APP.get() {
                use tauri::Emitter;
                let _ = app.emit("passkeys-changed", ());
            }
        }
        Ok(out)
    }

    /// Called by passkeys.m for every request; replies exactly once.
    #[no_mangle]
    pub extern "C" fn even_passkey_request(json: *const c_char, origin: *const c_char, main_frame: i32, ctx: *mut c_void) {
        let ctx = Ctx(ctx);
        let read = |p: *const c_char| {
            if p.is_null() {
                String::new()
            } else {
                unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned()
            }
        };
        let (json, origin) = (read(json), read(origin));
        std::thread::spawn(move || {
            let out = std::panic::catch_unwind(|| run(json, origin, main_frame != 0))
                .unwrap_or_else(|_| Err(wa("UnknownError", "passkey request failed")));
            reply(ctx, out);
        });
    }
}

pub static APP: OnceLock<tauri::AppHandle> = OnceLock::new();

/// Answer passkey requests in this browser tab (macOS; elsewhere the
/// system's own WebAuthn in the webview applies).
#[cfg(target_os = "macos")]
pub fn install<R: tauri::Runtime>(webview: &tauri::Webview<R>) {
    let _ = webview.with_webview(|pw| native::install(pw.inner()));
}
#[cfg(not(target_os = "macos"))]
pub fn install<R: tauri::Runtime>(_webview: &tauri::Webview<R>) {}

#[tauri::command]
pub fn passkeys_list() -> Result<Vec<PasskeyInfo>, String> {
    let _g = store_lock().lock().unwrap_or_else(|e| e.into_inner());
    let mut v: Vec<PasskeyInfo> = load()?.iter().map(PasskeyInfo::from).collect();
    v.sort_by(|a, b| a.rp_id.cmp(&b.rp_id).then(b.last_used_ms.cmp(&a.last_used_ms)));
    Ok(v)
}

#[tauri::command]
pub fn passkeys_delete(app: tauri::AppHandle, id: String) -> Result<(), String> {
    let _g = store_lock().lock().unwrap_or_else(|e| e.into_inner());
    let mut all = load()?;
    let n = all.len();
    all.retain(|p| p.id != id);
    if all.len() == n {
        return Err("no such passkey".into());
    }
    save(&all)?;
    use tauri::Emitter;
    let _ = app.emit("passkeys-changed", ());
    Ok(())
}

// ---------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;
    use p256::ecdsa::signature::Verifier;
    use p256::ecdsa::VerifyingKey;
    use std::cell::RefCell;

    struct Scripted {
        ok: bool,
        pick: Option<usize>,
        reasons: RefCell<Vec<String>>,
    }
    impl User for Scripted {
        fn verify(&self, reason: &str) -> Result<bool, WaError> {
            self.reasons.borrow_mut().push(reason.to_string());
            Ok(self.ok)
        }
        fn pick(&self, _t: &str, _l: &[String]) -> Option<usize> {
            self.pick
        }
    }
    fn yes() -> Scripted {
        Scripted { ok: true, pick: Some(0), reasons: RefCell::new(vec![]) }
    }

    fn o(s: &str) -> Origin {
        parse_origin(s).unwrap()
    }

    fn create_opts(user: &str) -> Value {
        json!({
            "rp": { "name": "Example", "id": "example.com" },
            "user": { "id": B64.encode(user.as_bytes()), "name": user, "displayName": user.to_uppercase() },
            "challenge": B64.encode(b"register-challenge"),
            "pubKeyCredParams": [ { "type": "public-key", "alg": -8 }, { "type": "public-key", "alg": -7 } ],
            "extensions": { "credProps": true },
        })
    }

    #[test]
    fn rp_id_rules_match_browsers() {
        let login = o("https://login.example.com");
        assert_eq!(effective_rp_id(&login, None).unwrap(), "login.example.com");
        assert_eq!(effective_rp_id(&login, Some("example.com")).unwrap(), "example.com");
        assert_eq!(effective_rp_id(&login, Some("EXAMPLE.com")).unwrap(), "example.com");
        assert!(effective_rp_id(&login, Some("other.com")).is_err());
        assert!(effective_rp_id(&login, Some("ample.com")).is_err()); // suffix, not a parent
        assert!(effective_rp_id(&login, Some("com")).is_err());
        assert!(effective_rp_id(&o("https://me.github.io"), Some("github.io")).is_err());
        assert!(effective_rp_id(&o("https://shop.co.ke"), Some("co.ke")).is_err());
        assert_eq!(effective_rp_id(&o("https://shop.co.ke"), None).unwrap(), "shop.co.ke");
        assert!(effective_rp_id(&o("http://example.com"), None).is_err());
        assert_eq!(effective_rp_id(&o("http://localhost:8080"), None).unwrap(), "localhost");
        assert_eq!(effective_rp_id(&o("https://example.com:8443"), None).unwrap(), "example.com");
    }

    #[test]
    fn create_then_sign_in_verifies_like_a_server() {
        let mut all = vec![];
        let user = yes();
        let origin = o("https://www.example.com");
        let reg = create(&mut all, &origin, &create_opts("amos"), &user).unwrap();
        assert_eq!(all.len(), 1);
        assert_eq!(reg["clientExtensionResults"]["credProps"]["rk"], true);
        // clientDataJSON as a relying party reads it.
        let cdj: Value = serde_json::from_slice(&B64.decode(reg["response"]["clientDataJSON"].as_str().unwrap()).unwrap()).unwrap();
        assert_eq!(cdj["type"], "webauthn.create");
        assert_eq!(cdj["origin"], "https://www.example.com");
        assert_eq!(cdj["challenge"], B64.encode(b"register-challenge"));
        // authData: rpIdHash, flags, counter, attested credential with our id.
        let auth = B64.decode(reg["response"]["authenticatorData"].as_str().unwrap()).unwrap();
        assert_eq!(&auth[..32], &Sha256::digest(b"example.com")[..]);
        assert_eq!(auth[32], FLAG_UP | FLAG_UV | FLAG_AT);
        let id = B64.decode(reg["id"].as_str().unwrap()).unwrap();
        assert_eq!(&auth[37..53], &aaguid());
        assert_eq!(&auth[53..55], &(id.len() as u16).to_be_bytes());
        assert_eq!(&auth[55..55 + id.len()], &id[..]);
        // The attestation object embeds the same authData.
        let att = B64.decode(reg["response"]["attestationObject"].as_str().unwrap()).unwrap();
        assert!(att.windows(auth.len()).any(|w| w == &auth[..]));
        // SPKI public key the server keeps.
        let spki = B64.decode(reg["response"]["publicKey"].as_str().unwrap()).unwrap();
        let vk = VerifyingKey::from_sec1_bytes(&spki[26..]).unwrap();

        // Sign in with the same passkey.
        let req = json!({ "challenge": B64.encode(b"login-challenge"), "rpId": "example.com" });
        let a = get(&mut all, &origin, &req, &user).unwrap();
        assert_eq!(a["id"], reg["id"]);
        assert_eq!(a["response"]["userHandle"], B64.encode(b"amos"));
        let auth = B64.decode(a["response"]["authenticatorData"].as_str().unwrap()).unwrap();
        let cdj = B64.decode(a["response"]["clientDataJSON"].as_str().unwrap()).unwrap();
        let sig = Signature::from_der(&B64.decode(a["response"]["signature"].as_str().unwrap()).unwrap()).unwrap();
        let mut signed = auth.clone();
        signed.extend(Sha256::digest(&cdj));
        vk.verify(&signed, &sig).expect("the server accepts the signature");
        assert!(user.reasons.borrow().iter().any(|r| r == "sign in to example.com as AMOS (amos)"));
    }

    #[test]
    fn another_site_cannot_use_the_passkey() {
        let mut all = vec![];
        create(&mut all, &o("https://example.com"), &create_opts("amos"), &yes()).unwrap();
        let req = json!({ "challenge": B64.encode(b"c"), "rpId": "example.com" });
        let e = get(&mut all, &o("https://evil.com"), &req, &yes()).unwrap_err();
        assert_eq!(e.name, "SecurityError");
        let req = json!({ "challenge": B64.encode(b"c") });
        let e = get(&mut all, &o("https://evil.com"), &req, &yes()).unwrap_err();
        assert_eq!(e.name, "NoPasskey");
        assert!(!has(&all, &o("https://evil.com"), &req));
        assert!(has(&all, &o("https://example.com"), &req));
    }

    #[test]
    fn cancelling_touch_id_saves_nothing_and_signs_nothing() {
        let mut all = vec![];
        let no = Scripted { ok: false, pick: Some(0), reasons: RefCell::new(vec![]) };
        assert_eq!(create(&mut all, &o("https://example.com"), &create_opts("a"), &no).unwrap_err().name, "NotAllowedError");
        assert!(all.is_empty());
        create(&mut all, &o("https://example.com"), &create_opts("a"), &yes()).unwrap();
        let req = json!({ "challenge": B64.encode(b"c") });
        assert_eq!(get(&mut all, &o("https://example.com"), &req, &no).unwrap_err().name, "NotAllowedError");
    }

    #[test]
    fn exclude_list_and_one_passkey_per_account() {
        let mut all = vec![];
        let origin = o("https://example.com");
        let r = create(&mut all, &origin, &create_opts("a"), &yes()).unwrap();
        let mut again = create_opts("a");
        again["excludeCredentials"] = json!([{ "type": "public-key", "id": r["id"] }]);
        assert_eq!(create(&mut all, &origin, &again, &yes()).unwrap_err().name, "InvalidStateError");
        // Without the exclude list, the same account gets a fresh key in place.
        create(&mut all, &origin, &create_opts("a"), &yes()).unwrap();
        assert_eq!(all.len(), 1);
        create(&mut all, &origin, &create_opts("b"), &yes()).unwrap();
        assert_eq!(all.len(), 2);
    }

    #[test]
    fn several_accounts_ask_which_one() {
        let mut all = vec![];
        let origin = o("https://example.com");
        create(&mut all, &origin, &create_opts("a"), &yes()).unwrap();
        create(&mut all, &origin, &create_opts("b"), &yes()).unwrap();
        let req = json!({ "challenge": B64.encode(b"c") });
        let second = Scripted { ok: true, pick: Some(1), reasons: RefCell::new(vec![]) };
        let r = get(&mut all, &origin, &req, &second).unwrap();
        assert_eq!(r["response"]["userHandle"], B64.encode(b"b"));
        let cancel = Scripted { ok: true, pick: None, reasons: RefCell::new(vec![]) };
        assert_eq!(get(&mut all, &origin, &req, &cancel).unwrap_err().name, "NotAllowedError");
        // allowCredentials narrows to one: no picker.
        let a_id = all.iter().find(|p| p.user_handle == B64.encode(b"a")).unwrap().id.clone();
        let req = json!({ "challenge": B64.encode(b"c"), "allowCredentials": [{ "type": "public-key", "id": a_id }] });
        let r = get(&mut all, &origin, &req, &cancel).unwrap();
        assert_eq!(r["response"]["userHandle"], B64.encode(b"a"));
    }

    #[test]
    fn unsupported_algorithms_and_frames_are_refused() {
        let mut all = vec![];
        let mut opts = create_opts("a");
        opts["pubKeyCredParams"] = json!([{ "type": "public-key", "alg": -257 }]);
        assert_eq!(create(&mut all, &o("https://example.com"), &opts, &yes()).unwrap_err().name, "NotSupportedError");
        let req = json!({ "op": "create", "publicKey": create_opts("a") });
        assert_eq!(handle(&mut all, &req, "https://example.com", false, &yes()).unwrap_err().name, "NotAllowedError");
        assert!(all.is_empty());
    }

    #[test]
    fn the_store_is_encrypted_at_rest() {
        let dir = std::env::temp_dir().join(format!("even-passkeys-test-{}", now_ms()));
        let path = dir.join("passkeys.enc");
        let key = [7u8; 32];
        let mut all = vec![];
        create(&mut all, &o("https://example.com"), &create_opts("amos"), &yes()).unwrap();
        save_at(&path, &key, &all).unwrap();
        let raw = std::fs::read(&path).unwrap();
        assert!(!raw.windows(11).any(|w| w == b"example.com"));
        let back = load_at(&path, &key).unwrap();
        assert_eq!(back[0].secret, all[0].secret);
        assert!(load_at(&path, &[8u8; 32]).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
}
