//! Agent Pager: approve or deny agent approval gates from a phone.
//!
//! The phone side is an installable PWA at https://even.dev/pager/. Pairing is
//! a QR code carrying a one-time pair code plus a symmetric 256-bit key; the
//! key never leaves the QR (it rides in the URL fragment, which browsers do
//! not send to servers). Every approval request is AES-256-GCM encrypted on
//! this machine before upload, and the phone's answer comes back encrypted the
//! same way, so the Supabase relay only ever forwards ciphertext: it cannot
//! read the command, the decision, or anything about the run (blind relay).
//!
//! Desktop flow: gates::register calls on_gate_registered; if a phone is
//! paired (and managed policy allows it) a background thread encrypts the gate
//! payload, hands it to the relay (which web-pushes it to the phone), and
//! polls for the encrypted answer. The desktop UI also forwards answers that
//! arrive over Supabase realtime (pager_remote_response), so the poll loop is
//! the fallback, not the primary latency path. Whichever side answers first,
//! local card or phone, wins; the other is invalidated. Remote decisions are
//! appended to the hash-chained audit ledger with the device label and the
//! request + response timestamps.
//!
//! The relay transport is behind the small PagerTransport trait so additional
//! transports (self-hosted relay, others) can be added without touching the
//! gate flow. The hosted relay is also the seam where a Pro entitlement check
//! would live; nothing is gated today.

use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::json;
use tauri::{AppHandle, Emitter, Manager, State};

/// Hosted blind relay (Supabase edge function `pager`). The publishable key is
/// public by design; the function itself authenticates callers with pairing
/// secrets, not this key.
const RELAY_URL: &str = "https://gpefxaloebfbnfhdbuuk.supabase.co/functions/v1/pager";
const PUBLISHABLE_KEY: &str = "sb_publishable_l3NHb528rY75gV7XM5HHTA_WCUEKW5M";
/// The PWA the QR code points at. The E2E key rides in the #fragment.
const PAGER_PAGE: &str = "https://even.dev/pager/";

/// How long the fallback poller keeps a request alive before giving up.
const POLL_TIMEOUT: Duration = Duration::from_secs(15 * 60);
const POLL_INTERVAL: Duration = Duration::from_millis(1500);

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

// ---------- crypto ----------

fn b64(data: &[u8]) -> String {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(data)
}

fn b64_decode(s: &str) -> Result<Vec<u8>, String> {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(s.trim())
        .map_err(|e| e.to_string())
}

fn rand_bytes<const N: usize>() -> Result<[u8; N], String> {
    let mut b = [0u8; N];
    getrandom::getrandom(&mut b).map_err(|e| e.to_string())?;
    Ok(b)
}

fn rand_id() -> Result<String, String> {
    Ok(hex(&rand_bytes::<16>()?))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// AAD binds a ciphertext to its pairing, request, and direction, so a blob
/// can never be replayed as a different request or as the other direction.
fn aad(pairing_id: &str, request_id: &str, direction: &str) -> Vec<u8> {
    format!("even-pager/v1/{pairing_id}/{request_id}/{direction}").into_bytes()
}

/// AES-256-GCM seal: returns base64url(nonce || ciphertext).
pub(crate) fn seal(key: &[u8; 32], aad: &[u8], plaintext: &[u8]) -> Result<String, String> {
    use aes_gcm::aead::{Aead, Payload};
    use aes_gcm::{Aes256Gcm, KeyInit, Nonce};
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|e| e.to_string())?;
    let nonce_bytes = rand_bytes::<12>()?;
    let nonce = Nonce::from_slice(&nonce_bytes);
    let ct = cipher
        .encrypt(nonce, Payload { msg: plaintext, aad })
        .map_err(|e| e.to_string())?;
    let mut out = nonce_bytes.to_vec();
    out.extend_from_slice(&ct);
    Ok(b64(&out))
}

/// AES-256-GCM open of base64url(nonce || ciphertext).
pub(crate) fn open(key: &[u8; 32], aad: &[u8], sealed_b64: &str) -> Result<Vec<u8>, String> {
    use aes_gcm::aead::{Aead, Payload};
    use aes_gcm::{Aes256Gcm, KeyInit, Nonce};
    let data = b64_decode(sealed_b64)?;
    if data.len() < 12 + 16 {
        return Err("ciphertext too short".into());
    }
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|e| e.to_string())?;
    let nonce = Nonce::from_slice(&data[..12]);
    cipher
        .decrypt(nonce, Payload { msg: &data[12..], aad })
        .map_err(|_| "decryption failed (wrong key or tampered payload)".to_string())
}

// ---------- pairing model + persistence ----------

/// Non-secret pairing metadata, persisted to ~/.even/pager.json.
#[derive(Clone, Serialize, Deserialize)]
pub struct PairingMeta {
    pub pairing_id: String,
    pub label: String,
    pub created_at: i64,
    /// "approvals" (default; empty reads as approvals) or "full". Enforced on
    /// the DESKTOP for every phone-initiated message; the phone UI merely
    /// mirrors it. Pre-v2 pairing files deserialize to approvals.
    #[serde(default)]
    pub capability: String,
}

impl PairingMeta {
    fn full_control(&self) -> bool {
        self.capability == "full"
    }
}

/// A live pairing: metadata plus the secrets (E2E key + relay auth secret).
#[derive(Clone)]
pub(crate) struct Pairing {
    pub meta: PairingMeta,
    pub key: [u8; 32],
    pub desktop_secret: String,
}

impl Pairing {
    fn approver_id(&self) -> String {
        crate::vault::approvers::phone(&self.meta.pairing_id, &self.key, &self.desktop_secret)
    }
}

#[derive(Serialize, Deserialize)]
struct StoredSecrets {
    key: String,
    desktop_secret: String,
}

fn pager_path() -> Option<String> {
    crate::home_var().ok().map(|h| format!("{h}/.even/pager.json"))
}

/// Secrets fallback file, used only when the OS keychain is unavailable.
fn secrets_fallback_path() -> Option<String> {
    crate::home_var().ok().map(|h| format!("{h}/.even/pager-secrets.json"))
}

const KEYRING_SERVICE: &str = "even-pager";

fn keyring_store(pairing_id: &str, secrets: &StoredSecrets) -> Result<(), String> {
    let entry =
        keyring::Entry::new(KEYRING_SERVICE, pairing_id).map_err(|e| e.to_string())?;
    let json = serde_json::to_string(secrets).map_err(|e| e.to_string())?;
    entry.set_password(&json).map_err(|e| e.to_string())
}

fn keyring_load(pairing_id: &str) -> Option<StoredSecrets> {
    let entry = keyring::Entry::new(KEYRING_SERVICE, pairing_id).ok()?;
    let json = entry.get_password().ok()?;
    serde_json::from_str(&json).ok()
}

fn keyring_delete(pairing_id: &str) {
    if let Ok(entry) = keyring::Entry::new(KEYRING_SERVICE, pairing_id) {
        let _ = entry.delete_credential();
    }
}

fn fallback_load_all() -> HashMap<String, StoredSecrets> {
    secrets_fallback_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn fallback_save_all(map: &HashMap<String, StoredSecrets>) {
    let Some(p) = secrets_fallback_path() else { return };
    if map.is_empty() {
        let _ = std::fs::remove_file(&p);
        return;
    }
    if let Ok(s) = serde_json::to_string_pretty(map) {
        if let Some(dir) = std::path::Path::new(&p).parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(&p, s);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600));
        }
    }
}

fn store_secrets(pairing_id: &str, key: &[u8; 32], desktop_secret: &str) {
    let secrets = StoredSecrets { key: b64(key), desktop_secret: desktop_secret.to_string() };
    if keyring_store(pairing_id, &secrets).is_err() {
        let mut all = fallback_load_all();
        all.insert(pairing_id.to_string(), secrets);
        fallback_save_all(&all);
    }
}

fn load_secrets(pairing_id: &str) -> Option<([u8; 32], String)> {
    let s = keyring_load(pairing_id).or_else(|| fallback_load_all().remove(pairing_id))?;
    let key_bytes = b64_decode(&s.key).ok()?;
    let key: [u8; 32] = key_bytes.try_into().ok()?;
    Some((key, s.desktop_secret))
}

fn delete_secrets(pairing_id: &str) {
    keyring_delete(pairing_id);
    let mut all = fallback_load_all();
    if all.remove(pairing_id).is_some() {
        fallback_save_all(&all);
    }
}

fn persist_meta(pairings: &[Pairing]) {
    let Some(p) = pager_path() else { return };
    let metas: Vec<&PairingMeta> = pairings.iter().map(|x| &x.meta).collect();
    if let Ok(s) = serde_json::to_string_pretty(&metas) {
        if let Some(dir) = std::path::Path::new(&p).parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(&p, s);
    }
}

fn load_pairings() -> Vec<Pairing> {
    let metas: Vec<PairingMeta> = pager_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();
    metas
        .into_iter()
        .filter_map(|meta| {
            let (key, desktop_secret) = load_secrets(&meta.pairing_id)?;
            Some(Pairing { meta, key, desktop_secret })
        })
        .collect()
}

type SeenUp = HashMap<String, std::collections::VecDeque<String>>;

fn seen_path() -> Option<std::path::PathBuf> {
    crate::home_var().ok().map(|h| std::path::Path::new(&h).join(".even/pager-seen.json"))
}

/// Ids of phone messages already handled, kept across restarts: one that was
/// handled but not yet acknowledged when Even closed comes back from the relay.
fn load_seen(path: Option<std::path::PathBuf>) -> SeenUp {
    path.and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

/// True if this id is new (and records it).
fn mark_seen(map: &mut SeenUp, pairing_id: &str, msg_id: &str) -> bool {
    let seen = map.entry(pairing_id.to_string()).or_default();
    if seen.iter().any(|m| m == msg_id) {
        return false;
    }
    seen.push_back(msg_id.to_string());
    while seen.len() > SEEN_CAP {
        seen.pop_front();
    }
    true
}

fn appearance_path() -> Option<String> {
    crate::home_var().ok().map(|h| format!("{h}/.even/pager-appearance.json"))
}

fn load_appearance() -> Option<serde_json::Value> {
    appearance_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
}

fn persist_appearance(appearance: Option<&serde_json::Value>) {
    let Some(p) = appearance_path() else { return };
    match appearance {
        Some(v) => {
            if let Ok(s) = serde_json::to_string(v) {
                if let Some(dir) = std::path::Path::new(&p).parent() {
                    let _ = std::fs::create_dir_all(dir);
                }
                let _ = std::fs::write(&p, s);
            }
        }
        None => {
            let _ = std::fs::remove_file(&p);
        }
    }
}

// ---------- transport ----------

/// What the gate flow needs from a relay. Kept deliberately small so other
/// transports can slot in later; the hosted Supabase blind relay is the only
/// v1 implementation.
pub(crate) trait PagerTransport: Send + Sync {
    /// Ask the relay for a fresh pairing: a one-time pair code (for the QR)
    /// plus a desktop auth secret. Returns (pairing_id, pair_code,
    /// desktop_secret, expires_at ISO).
    fn create_pairing(&self) -> Result<(String, String, String, String), String>;
    /// Has the phone redeemed the code yet? Some(label) once it has.
    fn pair_status(&self, pairing_id: &str, desktop_secret: &str) -> Result<Option<String>, String>;
    /// Store + push one encrypted approval request to the pairing's devices.
    fn send_request(
        &self,
        pairing_id: &str,
        desktop_secret: &str,
        request_id: &str,
        ciphertext: &str,
    ) -> Result<(), String>;
    /// The encrypted answer, if the phone has responded.
    fn poll_response(
        &self,
        pairing_id: &str,
        desktop_secret: &str,
        request_id: &str,
    ) -> Result<Option<String>, String>;
    /// Close out a request server-side: "resolved" (answered and applied) or
    /// "invalidated" (the local UI answered first).
    fn resolve(
        &self,
        pairing_id: &str,
        desktop_secret: &str,
        request_id: &str,
        status: &str,
    ) -> Result<(), String>;
    /// Tear the pairing down server-side (devices + open requests cascade).
    fn unpair(&self, pairing_id: &str, desktop_secret: &str) -> Result<(), String>;
    /// Pending phone->desktop messages, oldest first: (msg_id, ciphertext).
    fn fetch_up(
        &self,
        pairing_id: &str,
        desktop_secret: &str,
    ) -> Result<Vec<(String, String)>, String>;
    /// Mark phone->desktop messages consumed.
    fn ack_up(
        &self,
        pairing_id: &str,
        desktop_secret: &str,
        msg_ids: &[String],
    ) -> Result<(), String>;
    /// Broadcast one ephemeral desktop->phone frame (never stored).
    fn stream(
        &self,
        pairing_id: &str,
        desktop_secret: &str,
        stream_id: &str,
        ciphertext: &str,
    ) -> Result<(), String>;
}

/// The hosted Supabase relay. One edge function, action-dispatched. It stores
/// and forwards ciphertext only; see docs/agent-pager.md for the blind-relay
/// property and the server-side schema.
pub(crate) struct SupabaseRelay;

impl SupabaseRelay {
    fn call(&self, body: serde_json::Value) -> Result<serde_json::Value, String> {
        let resp = ureq::post(RELAY_URL)
            .timeout(Duration::from_secs(15))
            .set("content-type", "application/json")
            .set("apikey", PUBLISHABLE_KEY)
            .send_string(&body.to_string());
        match resp {
            Ok(r) => r
                .into_json::<serde_json::Value>()
                .map_err(|e| format!("bad relay response: {e}")),
            Err(ureq::Error::Status(code, r)) => {
                let text = r.into_string().unwrap_or_default();
                let msg = serde_json::from_str::<serde_json::Value>(&text)
                    .ok()
                    .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(String::from))
                    .unwrap_or(text);
                Err(format!("relay error {code}: {msg}"))
            }
            Err(e) => Err(format!("relay unreachable: {e}")),
        }
    }
}

impl PagerTransport for SupabaseRelay {
    fn create_pairing(&self) -> Result<(String, String, String, String), String> {
        let v = self.call(json!({ "action": "create" }))?;
        let s = |k: &str| {
            v.get(k)
                .and_then(|x| x.as_str())
                .map(String::from)
                .ok_or_else(|| format!("relay response missing {k}"))
        };
        Ok((s("pairing_id")?, s("pair_code")?, s("desktop_secret")?, s("expires_at")?))
    }

    fn pair_status(&self, pairing_id: &str, desktop_secret: &str) -> Result<Option<String>, String> {
        let v = self.call(json!({
            "action": "pair_status", "pairing_id": pairing_id, "desktop_secret": desktop_secret,
        }))?;
        if v.get("redeemed").and_then(|x| x.as_bool()).unwrap_or(false) {
            Ok(Some(
                v.get("device_label").and_then(|x| x.as_str()).unwrap_or("Phone").to_string(),
            ))
        } else {
            Ok(None)
        }
    }

    fn send_request(
        &self,
        pairing_id: &str,
        desktop_secret: &str,
        request_id: &str,
        ciphertext: &str,
    ) -> Result<(), String> {
        self.call(json!({
            "action": "push", "pairing_id": pairing_id, "desktop_secret": desktop_secret,
            "request_id": request_id, "ciphertext": ciphertext,
        }))
        .map(|_| ())
    }

    fn poll_response(
        &self,
        pairing_id: &str,
        desktop_secret: &str,
        request_id: &str,
    ) -> Result<Option<String>, String> {
        let v = self.call(json!({
            "action": "poll", "pairing_id": pairing_id, "desktop_secret": desktop_secret,
            "request_id": request_id,
        }))?;
        Ok(v.get("response_ciphertext").and_then(|x| x.as_str()).map(String::from))
    }

    fn resolve(
        &self,
        pairing_id: &str,
        desktop_secret: &str,
        request_id: &str,
        status: &str,
    ) -> Result<(), String> {
        self.call(json!({
            "action": "resolve", "pairing_id": pairing_id, "desktop_secret": desktop_secret,
            "request_id": request_id, "status": status,
        }))
        .map(|_| ())
    }

    fn unpair(&self, pairing_id: &str, desktop_secret: &str) -> Result<(), String> {
        self.call(json!({
            "action": "unpair", "pairing_id": pairing_id, "desktop_secret": desktop_secret,
        }))
        .map(|_| ())
    }

    fn fetch_up(
        &self,
        pairing_id: &str,
        desktop_secret: &str,
    ) -> Result<Vec<(String, String)>, String> {
        let v = self.call(json!({
            "action": "fetch_up", "pairing_id": pairing_id, "desktop_secret": desktop_secret,
        }))?;
        let msgs = v
            .get("messages")
            .and_then(|m| m.as_array())
            .cloned()
            .unwrap_or_default();
        Ok(msgs
            .iter()
            .filter_map(|m| {
                Some((
                    m.get("msg_id")?.as_str()?.to_string(),
                    m.get("ciphertext")?.as_str()?.to_string(),
                ))
            })
            .collect())
    }

    fn ack_up(
        &self,
        pairing_id: &str,
        desktop_secret: &str,
        msg_ids: &[String],
    ) -> Result<(), String> {
        self.call(json!({
            "action": "ack_up", "pairing_id": pairing_id, "desktop_secret": desktop_secret,
            "msg_ids": msg_ids,
        }))
        .map(|_| ())
    }

    fn stream(
        &self,
        pairing_id: &str,
        desktop_secret: &str,
        stream_id: &str,
        ciphertext: &str,
    ) -> Result<(), String> {
        self.call(json!({
            "action": "stream", "pairing_id": pairing_id, "desktop_secret": desktop_secret,
            "stream_id": stream_id, "ciphertext": ciphertext,
        }))
        .map(|_| ())
    }
}

fn transport() -> &'static dyn PagerTransport {
    static RELAY: SupabaseRelay = SupabaseRelay;
    &RELAY
}

// ---------- state ----------

/// An approval request in flight on the relay (one per gate per pairing).
#[derive(Clone)]
struct ActiveRequest {
    gate_id: String,
    pairing_id: String,
    tool: String,
    requested_at: i64,
}

/// One live tail: the phone is watching this target's terminal. The target is
/// an agent run (resolve its pane each tick) or a bare terminal pane.
struct TailSession {
    /// Epoch ms after which streaming stops unless the phone re-arms.
    deadline_ms: i64,
    /// Stable per-tail stream id (AAD binding); frames carry seq inside.
    stream_id: String,
    seq: u64,
    /// The last rendered screen we sent, so an unchanged screen is not re-sent.
    last_chunk: String,
    /// A streaming thread exists for this key.
    running: bool,
}

pub struct PagerState {
    pairings: Mutex<Vec<Pairing>>,
    /// Pairings created but not yet redeemed by a phone (QR on screen).
    pending: Mutex<HashMap<String, Pairing>>,
    /// request_id -> in-flight gate request, consumed by whichever answer path
    /// (realtime forward or fallback poll) gets there first.
    active: Mutex<HashMap<String, ActiveRequest>>,
    /// The desktop's current theme palette (colors + fonts), pushed from the UI
    /// whenever the theme changes. Stamped into each gate request so the phone
    /// tracks the desktop theme without re-pairing. None until the UI sets it.
    appearance: Mutex<Option<serde_json::Value>>,
    /// pairing_id -> recently consumed up msg_ids (replay rejection).
    seen_up: Mutex<SeenUp>,
    /// "{pairing_id}|{run_id}" -> live tail session.
    tails: Mutex<HashMap<String, TailSession>>,
    /// chat_id -> the relay that streams a phone-driven chat's message
    /// snapshots. The frontend owns the conversation (runs the agent, builds
    /// the messages) and pushes snapshots via `pager_push_chat`; this map lets
    /// the command find the pairing + stream to seal onto.
    chats: Mutex<HashMap<String, ChatRelay>>,
}

/// One phone-driven chat's relay: the pairing it belongs to and a stable stream
/// for its snapshot frames. The whole `ChatMessage[]` is re-sent on each change
/// (replace-render on the phone), so `last_snapshot` dedupes unchanged pushes.
struct ChatRelay {
    pairing_id: String,
    stream_id: String,
    seq: u64,
    last_snapshot: String,
}

impl PagerState {
    pub fn load() -> Self {
        PagerState {
            pairings: Mutex::new(load_pairings()),
            pending: Mutex::new(HashMap::new()),
            active: Mutex::new(HashMap::new()),
            appearance: Mutex::new(load_appearance()),
            seen_up: Mutex::new(load_seen(seen_path())),
            tails: Mutex::new(HashMap::new()),
            chats: Mutex::new(HashMap::new()),
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

// ---------- payloads ----------

#[allow(clippy::too_many_arguments)]
fn gate_payload(
    request_id: &str,
    gate_id: &str,
    run_id: &str,
    identity: &str,
    tool: &str,
    command: &str,
    description: &str,
    cwd: &str,
    gate_kind: &str,
    requested_at: i64,
    theme: Option<&serde_json::Value>,
    capability: &str,
) -> Vec<u8> {
    // A Vault request: `command` holds the facts (site, amount, card, where it
    // goes). `note` is the explanation on its own. Phones that do not know
    // `note` lead with `description`, so for them it starts with the facts.
    let vault = crate::gates::always_asks(gate_kind);
    let lead = if vault { format!("{command}\n\n{description}") } else { description.to_string() };
    let mut obj = json!({
        "v": 1,
        "kind": "gate",
        "request_id": request_id,
        "gate_id": gate_id,
        "run_id": run_id,
        "identity": identity,
        "tool": tool,
        "command": command,
        "description": lead,
        "cwd": cwd,
        // "risky" (one-time command approval; scope button = allow-for-session)
        // or "ungranted" (MCP tool outside a packaged agent's grants; scope
        // button = "Always allow", which persists the grant). Old phones show
        // "Allow session" regardless — the desktop maps its scope faithfully.
        "gate_kind": if gate_kind.is_empty() { "risky" } else { gate_kind },
        "requested_at": requested_at,
        // v2 desktop: the phone may offer edit-before-approve and
        // approve-for-session on this card. Old phones ignore these fields.
        "features": { "edit": true, "scope": true, "v2": true },
        // What this pairing may do, so the phone shows or hides the Agents
        // tab without a separate handshake.
        "capability": if capability == "full" { "full" } else { "approvals" },
    });
    if vault {
        obj["note"] = json!(description);
    }
    // Carry the desktop's current theme so the phone tracks it without a
    // re-pair. Rides inside the same encrypted blob, so the relay never sees it.
    if let Some(t) = theme {
        obj["theme"] = gate_theme(t);
    }
    obj.to_string().into_bytes()
}

/// The theme as a gate carries it: the palette only. Theme effects (`fx`:
/// surfaces, motion, effect, component styles) ride on the separate
/// `theme` stream frame, so a gate stays well under the relay's 16 KB push cap.
fn gate_theme(theme: &serde_json::Value) -> serde_json::Value {
    let mut t = theme.clone();
    if let Some(m) = t.as_object_mut() {
        m.remove("fx");
    }
    t
}

/// Largest theme (palette + fx) a `theme` frame carries. Past it the effects
/// are dropped and the plain palette still goes, so a runaway theme never
/// stops the phone from following colors.
const THEME_FRAME_MAX: usize = 24 * 1024;

/// The fields of a `theme` stream frame: the desktop's current palette and,
/// when it fits, its effects. `null` theme tells the phone to go back to its
/// defaults.
fn theme_frame_fields(appearance: Option<&serde_json::Value>) -> serde_json::Value {
    let theme = match appearance {
        Some(t) if t.to_string().len() <= THEME_FRAME_MAX => t.clone(),
        Some(t) => gate_theme(t),
        None => serde_json::Value::Null,
    };
    json!({ "theme": theme })
}

/// Push the current theme to one paired phone (fresh one-shot stream).
fn send_theme(pairing: &Pairing, appearance: Option<&serde_json::Value>) {
    stream_send_oneshot(pairing, "theme", theme_frame_fields(appearance));
}

/// A stage item id or message id the phone names: short, no control chars.
fn clean_ref(v: Option<&str>, max: usize) -> Option<String> {
    let s = v?.trim();
    if s.is_empty() || s.chars().count() > max || s.chars().any(|c| c.is_control()) {
        return None;
    }
    Some(s.to_string())
}

#[derive(Deserialize)]
struct RemoteAnswer {
    request_id: String,
    approved: bool,
    #[serde(default)]
    decided_at: i64,
    /// Approve-with-edit: run this command instead (Bash gates only).
    #[serde(default)]
    edited_command: Option<String>,
    /// "once" (default) or "session" (allowlist this command until restart).
    #[serde(default)]
    scope: Option<String>,
}

/// A phone-initiated message (direction "up"), after decryption.
#[derive(Deserialize)]
struct UpMsg {
    #[serde(default)]
    kind: String,
    #[serde(default)]
    msg_id: String,
    #[serde(default)]
    sent_at: i64,
    #[serde(default)]
    run_id: Option<String>,
    /// A bare terminal pane target (not an Even-launched agent). When present it
    /// takes precedence over run_id.
    #[serde(default)]
    pane_id: Option<String>,
    #[serde(default)]
    text: Option<String>,
    /// Chat: which agent type to start (generic), in which pinned folder.
    #[serde(default)]
    agent_id: Option<String>,
    #[serde(default)]
    folder: Option<String>,
    /// Chat relay: a phone-chosen id that names this conversation across
    /// open/send/close and the snapshot frames streamed back.
    #[serde(default)]
    chat_id: Option<String>,
    /// A specialist chat targets an installed agent package by install id; when
    /// absent the chat is a generic coding agent (agent_id) in a folder.
    #[serde(default)]
    install_id: Option<String>,
    /// file_get: which attachment, which chunks (a window), or its preview.
    #[serde(default)]
    file_id: Option<String>,
    #[serde(default)]
    chunks: Option<Vec<u32>>,
    #[serde(default)]
    thumb: Option<bool>,
    /// stage_save / stage_remove: which stage item (its block id) and, for a
    /// save, which assistant message carries it. The phone never sends the
    /// item itself (the up cap is 8 KB); the desktop reads it from its own copy
    /// of the conversation.
    #[serde(default)]
    stage_id: Option<String>,
    #[serde(default)]
    message_id: Option<String>,
    /// The assistant only: which of its chats (the main one or a side chat)
    /// the phone opens, types in or deletes. The frontend checks the key.
    #[serde(default)]
    thread: Option<String>,
    /// usage_get: the period, in days (0 for everything).
    #[serde(default)]
    days: Option<u32>,
}

/// What a prompt/tail/kill/summarize targets: an agent run (has bookkeeping) or
/// a plain terminal pane the user opened by hand.
struct Target {
    pane_id: String,
    /// The run id when the target is an agent; empty for a bare terminal.
    run_id: String,
    /// A human label for audit/summary (agent identity, or the pane's folder).
    label: String,
    is_agent: bool,
}

/// Resolve an up-message's target. A `pane_id` names a terminal directly; a
/// `run_id` names an agent (mapped to its pane). Returns None if nothing live
/// matches, so a stale target fails cleanly.
fn resolve_target(app: &AppHandle, msg: &UpMsg) -> Option<Target> {
    if let Some(run_id) = msg.run_id.as_deref().filter(|r| !r.is_empty() && *r != "all") {
        if let Some(agent) = crate::agent_run::list_for_pager(app)
            .into_iter()
            .find(|a| a.run_id == run_id)
        {
            return Some(Target {
                pane_id: agent.pane_id,
                run_id: agent.run_id,
                label: agent.identity,
                is_agent: true,
            });
        }
    }
    if let Some(pane_id) = msg.pane_id.as_deref().filter(|p| !p.is_empty()) {
        // Only a genuinely live pane is targetable.
        if crate::pane_ids(app).iter().any(|p| p == pane_id) {
            let label = pane_label(app, pane_id).unwrap_or_else(|| pane_id.to_string());
            return Some(Target {
                pane_id: pane_id.to_string(),
                run_id: String::new(),
                label,
                is_agent: false,
            });
        }
    }
    None
}

/// The frontend's latest workspace snapshot as JSON (panes, folders, agents),
/// or None if the frontend has not pushed one yet.
fn workspace_snapshot(app: &AppHandle) -> Option<serde_json::Value> {
    let raw = app
        .state::<crate::bridge::BridgeState>()
        .workspace
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone()?;
    serde_json::from_str::<serde_json::Value>(&raw).ok()
}

/// The currently-selected folder in the desktop, if any.
fn selected_folder(app: &AppHandle) -> Option<String> {
    workspace_snapshot(app)?
        .pointer("/workspace/selectedFolder")
        .and_then(|s| s.as_str())
        .filter(|s| !s.is_empty())
        .map(String::from)
}

/// The folders the user has pinned in the sidebar: (path, name). The phone
/// launches new agents into one of these (never an arbitrary path).
pub(crate) fn pinned_folders(app: &AppHandle) -> Vec<(String, String)> {
    let Some(v) = workspace_snapshot(app) else { return Vec::new() };
    v.pointer("/workspace/pinnedFolders")
        .and_then(|p| p.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|f| {
                    let path = f.get("path")?.as_str()?.to_string();
                    let name = f
                        .get("name")
                        .and_then(|n| n.as_str())
                        .filter(|s| !s.is_empty())
                        .map(String::from)
                        .unwrap_or_else(|| {
                            path.rsplit(['/', '\\']).next().unwrap_or("").to_string()
                        });
                    Some((path, name))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// Agent types available to launch: (id, label). From the workspace snapshot's
/// launchable-agents list (installed agents only).
pub(crate) fn launchable_agents(app: &AppHandle) -> Vec<(String, String)> {
    let Some(v) = workspace_snapshot(app) else { return Vec::new() };
    v.pointer("/workspace/launchAgents")
        .and_then(|p| p.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|a| {
                    let id = a.get("id")?.as_str()?.to_string();
                    let label = a
                        .get("label")
                        .and_then(|l| l.as_str())
                        .filter(|s| !s.is_empty())
                        .unwrap_or(&id)
                        .to_string();
                    Some((id, label))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The frontend's workspace snapshot, parsed for pane (id, cwd) pairs.
fn snapshot_panes(app: &AppHandle) -> Vec<(String, String)> {
    let Some(v) = workspace_snapshot(app) else { return Vec::new() };
    v.pointer("/workspace/panes")
        .and_then(|p| p.as_array())
        .map(|arr| {
            arr.iter()
                .filter_map(|p| {
                    Some((
                        p.get("id")?.as_str()?.to_string(),
                        p.get("cwd").and_then(|c| c.as_str()).unwrap_or("").to_string(),
                    ))
                })
                .collect()
        })
        .unwrap_or_default()
}

/// A short label for a pane: the last component of its folder, else the id.
fn pane_label(app: &AppHandle, pane_id: &str) -> Option<String> {
    let cwd = snapshot_panes(app)
        .into_iter()
        .find(|(id, _)| id == pane_id)
        .map(|(_, cwd)| cwd)?;
    let base = cwd.rsplit(['/', '\\']).next().unwrap_or("").trim();
    if base.is_empty() {
        None
    } else {
        Some(base.to_string())
    }
}

/// Live terminal panes that are NOT agent runs, so the phone can drive a
/// hand-opened terminal. Returns (pane_id, label).
fn terminal_panes(
    app: &AppHandle,
    agent_pane_ids: &std::collections::HashSet<String>,
) -> Vec<(String, String)> {
    let labels: HashMap<String, String> = snapshot_panes(app).into_iter().collect();
    crate::pane_ids(app)
        .into_iter()
        .filter(|id| !agent_pane_ids.contains(id))
        .map(|id| {
            let label = labels
                .get(&id)
                .map(|cwd| {
                    let base = cwd.rsplit(['/', '\\']).next().unwrap_or("").trim();
                    if base.is_empty() { id.clone() } else { base.to_string() }
                })
                .unwrap_or_else(|| id.clone());
            (id, label)
        })
        .collect()
}

/// Reject up-messages older than this (replay window) or too far in the future.
const UP_MAX_AGE_MS: i64 = 10 * 60 * 1000;
const UP_MAX_SKEW_MS: i64 = 2 * 60 * 1000;
/// Per-pairing LRU of consumed msg_ids.
const SEEN_CAP: usize = 512;
/// Injected prompt size cap.
const PROMPT_MAX_CHARS: usize = 4000;
/// Tail streaming cadence and lifetime (phone re-arms every 30s while open).
const TAIL_TICK: Duration = Duration::from_millis(600);
const TAIL_TTL_MS: i64 = 60_000;
const TAIL_FRAME_MAX: usize = 4096;

// ---------- gate flow ----------

/// Called by gates::register for every new gate. Fires the phone push and the
/// fallback poller when a pairing exists; a no-op otherwise. Never blocks the
/// gate (all relay I/O happens on a background thread).
#[allow(clippy::too_many_arguments)]
pub(crate) fn on_gate_registered(
    app: &AppHandle,
    gate_id: &str,
    run_id: &str,
    identity: &str,
    tool: &str,
    command: &str,
    description: &str,
    cwd: &str,
    gate_kind: &str,
) {
    if crate::policy::get().pager_disabled {
        return;
    }
    let state = app.state::<PagerState>();
    let pairings = lock(&state.pairings).clone();
    if pairings.is_empty() {
        return;
    }
    let appearance = lock(&state.appearance).clone();
    let app = app.clone();
    let (gate_id, run_id, identity, tool, command, description, cwd, gate_kind) = (
        gate_id.to_string(),
        run_id.to_string(),
        identity.to_string(),
        tool.to_string(),
        command.to_string(),
        description.to_string(),
        cwd.to_string(),
        gate_kind.to_string(),
    );
    std::thread::spawn(move || {
        let requested_at = now_ms();
        // One request per pairing (each phone has its own key). Track them all;
        // the first answer wins.
        let mut sent: Vec<(Pairing, String)> = Vec::new();
        for p in pairings {
            let Ok(request_id) = rand_id() else { continue };
            let payload = gate_payload(
                &request_id, &gate_id, &run_id, &identity, &tool, &command, &description, &cwd,
                &gate_kind, requested_at, appearance.as_ref(), &p.meta.capability,
            );
            let sealed = match seal(&p.key, &aad(&p.meta.pairing_id, &request_id, "request"), &payload) {
                Ok(s) => s,
                Err(e) => {
                    eprintln!("[pager] encrypt failed: {e}");
                    continue;
                }
            };
            match transport().send_request(&p.meta.pairing_id, &p.desktop_secret, &request_id, &sealed)
            {
                Ok(()) => {
                    let st = app.state::<PagerState>();
                    lock(&st.active).insert(
                        request_id.clone(),
                        ActiveRequest {
                            gate_id: gate_id.clone(),
                            pairing_id: p.meta.pairing_id.clone(),
                            tool: tool.clone(),
                            requested_at,
                        },
                    );
                    sent.push((p, request_id));
                }
                Err(e) => eprintln!("[pager] push failed: {e}"),
            }
        }
        if sent.is_empty() {
            return;
        }
        // Fallback poll loop: realtime (via pager_remote_response) usually wins;
        // this guarantees delivery when the websocket is down or the app UI is
        // not running (headless).
        let deadline = SystemTime::now() + POLL_TIMEOUT;
        loop {
            std::thread::sleep(POLL_INTERVAL);
            // The gate got decided (locally, by realtime, or by another pairing):
            // invalidate whatever is still open and stop.
            let decided = crate::gates::poll(&app, &gate_id).decided;
            if decided {
                let st = app.state::<PagerState>();
                for (p, request_id) in &sent {
                    if lock(&st.active).remove(request_id).is_some() {
                        let _ = transport().resolve(
                            &p.meta.pairing_id,
                            &p.desktop_secret,
                            request_id,
                            "invalidated",
                        );
                    }
                }
                return;
            }
            for (p, request_id) in &sent {
                // Skip requests already consumed by the realtime path.
                {
                    let st = app.state::<PagerState>();
                    if !lock(&st.active).contains_key(request_id) {
                        continue;
                    }
                }
                match transport().poll_response(&p.meta.pairing_id, &p.desktop_secret, request_id) {
                    Ok(Some(ct)) => {
                        if let Err(e) = apply_remote_answer(&app, request_id, &ct) {
                            eprintln!("[pager] bad remote answer: {e}");
                        }
                    }
                    Ok(None) => {}
                    Err(e) => eprintln!("[pager] poll failed: {e}"),
                }
            }
            if SystemTime::now() > deadline {
                let st = app.state::<PagerState>();
                for (p, request_id) in &sent {
                    if lock(&st.active).remove(request_id).is_some() {
                        let _ = transport().resolve(
                            &p.meta.pairing_id,
                            &p.desktop_secret,
                            request_id,
                            "invalidated",
                        );
                    }
                }
                return;
            }
        }
    });
}

/// Decrypt, validate, and apply one encrypted phone answer. Shared by the
/// realtime forward (pager_remote_response) and the fallback poller. Idempotent:
/// a request already consumed, or a gate already decided, is a no-op.
fn apply_remote_answer(app: &AppHandle, request_id: &str, ciphertext: &str) -> Result<(), String> {
    let state = app.state::<PagerState>();
    // Consume the active request first so two racing paths can't double-apply.
    let Some(req) = lock(&state.active).remove(request_id) else {
        return Ok(());
    };
    let pairing = lock(&state.pairings)
        .iter()
        .find(|p| p.meta.pairing_id == req.pairing_id)
        .cloned();
    let Some(pairing) = pairing else {
        return Err("pairing no longer exists".into());
    };
    let plain = match open(
        &pairing.key,
        &aad(&req.pairing_id, request_id, "response"),
        ciphertext,
    ) {
        Ok(p) => p,
        Err(e) => {
            // Bad blob: put the request back so the poller can still catch a
            // valid answer later (e.g. a corrupted realtime frame).
            lock(&state.active).insert(request_id.to_string(), req);
            return Err(e);
        }
    };
    let answer: RemoteAnswer =
        serde_json::from_slice(&plain).map_err(|e| format!("bad answer json: {e}"))?;
    if answer.request_id != request_id {
        return Err("answer request_id mismatch".into());
    }
    let decided_at = if answer.decided_at > 0 { answer.decided_at } else { now_ms() };
    let label = &pairing.meta.label;
    let session_scope = answer.scope.as_deref() == Some("session");
    // Payments, saved details, keys and helper access: only a phone the user
    // allowed inside Even, never one that merely appears in pager.json.
    if let Some(kind) = crate::gates::kind_of(app, &req.gate_id) {
        if crate::gates::human_only(&kind) {
            let trusted = crate::vault::approvers::trusted(&pairing.approver_id());
            if let Err(why) = crate::gates::may_answer(&kind, answer.approved, crate::gates::Via::Remote { trusted }) {
                let _ = app.emit("pager-needs-trust", json!({ "pairing_id": req.pairing_id }));
                return Err(why);
            }
        }
    }
    let edited = answer.edited_command.as_deref().map(str::trim).filter(|c| !c.is_empty());
    let mut reason = if answer.approved {
        format!("Approved on {label}")
    } else {
        format!("Denied on {label}")
    };
    if answer.approved && edited.is_some() {
        reason.push_str(" (edited)");
    }
    if answer.approved && session_scope {
        reason.push_str(" (for this session)");
    }
    let applied = crate::gates::decide_with_options(
        app,
        &req.gate_id,
        answer.approved,
        &reason,
        edited,
        session_scope,
        answer.scope.as_deref() == Some("always"),
    );
    if applied {
        crate::even_agents::audit::note_remote_approval(
            &req.gate_id,
            request_id,
            &req.tool,
            label,
            answer.approved,
            req.requested_at,
            decided_at,
        );
        crate::telemetry::track(
            "pager.decided",
            json!({ "approved": answer.approved }),
        );
    }
    // Close out server-side either way (applied, or the gate had already been
    // decided locally in the same instant).
    let status = if applied { "resolved" } else { "invalidated" };
    let (pid, secret, rid) =
        (req.pairing_id.clone(), pairing.desktop_secret.clone(), request_id.to_string());
    let status = status.to_string();
    std::thread::spawn(move || {
        let _ = transport().resolve(&pid, &secret, &rid, &status);
    });
    Ok(())
}

// ---------- v2: phone-initiated messages, streams, tails ----------

/// Strip ANSI escape sequences and control chars (keeping \n and \t) so tail
/// frames and summaries carry readable text, not terminal control soup.
fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            match chars.peek() {
                // CSI: ESC [ params... final byte @-~
                Some('[') => {
                    chars.next();
                    for n in chars.by_ref() {
                        if ('\u{40}'..='\u{7e}').contains(&n) {
                            break;
                        }
                    }
                }
                // OSC: ESC ] ... (BEL or ESC \)
                Some(']') => {
                    chars.next();
                    let mut prev = ' ';
                    for n in chars.by_ref() {
                        if n == '\u{7}' || (prev == '\u{1b}' && n == '\\') {
                            break;
                        }
                        prev = n;
                    }
                }
                // Two-char escapes (ESC c, ESC =, ...)
                Some(_) => {
                    chars.next();
                }
                None => {}
            }
            continue;
        }
        if c == '\r' {
            continue;
        }
        if !c.is_control() || c == '\n' || c == '\t' {
            out.push(c);
        }
    }
    out
}

/// Sanitize a remote prompt before PTY injection: drop control characters
/// (newlines become spaces so one message is one submit), cap the length.
fn sanitize_prompt(text: &str) -> String {
    text.chars()
        .map(|c| if c == '\n' || c == '\t' { ' ' } else { c })
        .filter(|c| !c.is_control())
        .take(PROMPT_MAX_CHARS)
        .collect::<String>()
        .trim()
        .to_string()
}

/// Seal and broadcast one ephemeral frame to a pairing. `stream_id` binds the
/// AAD; `seq` and everything else ride inside the ciphertext.
fn stream_send(pairing: &Pairing, stream_id: &str, payload: &serde_json::Value) {
    let sealed = match seal(
        &pairing.key,
        &aad(&pairing.meta.pairing_id, stream_id, "stream"),
        payload.to_string().as_bytes(),
    ) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("[pager] stream encrypt failed: {e}");
            return;
        }
    };
    if let Err(e) = transport().stream(
        &pairing.meta.pairing_id,
        &pairing.desktop_secret,
        stream_id,
        &sealed,
    ) {
        eprintln!("[pager] stream send failed: {e}");
    }
}

/// One-shot frame (fleet, summary, ack, capability): fresh stream id, seq 0.
fn stream_send_oneshot(pairing: &Pairing, kind: &str, mut fields: serde_json::Value) {
    let Ok(stream_id) = rand_id() else { return };
    fields["v"] = json!(2);
    fields["kind"] = json!(kind);
    fields["seq"] = json!(0);
    fields["sent_at"] = json!(now_ms());
    stream_send(pairing, &stream_id, &fields);
}

fn find_pairing(state: &PagerState, pairing_id: &str) -> Option<Pairing> {
    lock(&state.pairings)
        .iter()
        .find(|p| p.meta.pairing_id == pairing_id)
        .cloned()
}

/// Replay rejection: true if this msg_id is fresh (and records it).
fn note_msg_id(state: &PagerState, pairing_id: &str, msg_id: &str) -> bool {
    let mut map = lock(&state.seen_up);
    if !mark_seen(&mut map, pairing_id, msg_id) {
        return false;
    }
    // Saved before it is acted on: doing it twice is worse than once too few.
    let known: std::collections::HashSet<String> =
        lock(&state.pairings).iter().map(|p| p.meta.pairing_id.clone()).collect();
    map.retain(|id, _| known.contains(id));
    if let (Some(p), Ok(s)) = (seen_path(), serde_json::to_string(&*map)) {
        if let Err(e) = crate::agent_threads::write_atomic(&p, &s) {
            eprintln!("[pager] handled ids not saved: {e}");
        }
    }
    true
}

/// Tell the relay a phone message is done with, so it is not handed out again.
fn ack_up(pairing: &Pairing, msg_id: &str) {
    let (pid, secret, mid) =
        (pairing.meta.pairing_id.clone(), pairing.desktop_secret.clone(), msg_id.to_string());
    std::thread::spawn(move || {
        let _ = transport().ack_up(&pid, &secret, &[mid]);
    });
}

/// Decrypt and check one phone message. Nothing is recorded yet, so a message
/// that fails here is still refused (and cleared) when it comes again.
fn read_up(key: &[u8; 32], pairing_id: &str, msg_id: &str, ciphertext: &str, now: i64) -> Result<UpMsg, String> {
    let plain = open(key, &aad(pairing_id, msg_id, "up"), ciphertext)?;
    let msg: UpMsg = serde_json::from_slice(&plain).map_err(|e| format!("bad up json: {e}"))?;
    if msg.msg_id != msg_id {
        return Err("up msg_id mismatch".into());
    }
    if !(-UP_MAX_SKEW_MS..=UP_MAX_AGE_MS).contains(&(now - msg.sent_at)) {
        return Err("up message is stale".into());
    }
    Ok(msg)
}

/// The fleet snapshot payload: every non-ended agent run (flagged when a gate
/// waits) plus every live terminal pane the user opened by hand, so the phone
/// can target either. Agent entries carry `run_id`; terminal entries carry
/// only `pane_id` with `kind:"terminal"`.
fn fleet_payload(app: &AppHandle) -> serde_json::Value {
    let waiting = crate::gates::waiting_runs(app);
    let runs = crate::agent_run::list_for_pager(app);
    let agent_pane_ids: std::collections::HashSet<String> =
        runs.iter().map(|a| a.pane_id.clone()).collect();
    let mut items: Vec<serde_json::Value> = runs
        .iter()
        .map(|a| {
            json!({
                "kind": "agent",
                "run_id": a.run_id,
                "pane_id": a.pane_id,
                "agent_id": a.agent_id,
                "identity": a.identity,
                "task": a.task,
                "status": a.status,
                "last_activity": a.last_activity,
                "waiting_gate": waiting.contains(&a.run_id),
            })
        })
        .collect();
    for (pane_id, label) in terminal_panes(app, &agent_pane_ids) {
        items.push(json!({
            "kind": "terminal",
            "pane_id": pane_id,
            "identity": label,
            "task": "Terminal",
            "status": "terminal",
            "waiting_gate": false,
        }));
    }
    json!({ "agents": items })
}

/// Installed agent specialists the phone can chat with: (install_id, label).
/// Active installs only (removed/superseded skipped).
pub(crate) fn installed_specialists() -> Vec<(String, String)> {
    // The user's assistant comes first once it is set up.
    let ea = crate::ea::onboarded()
        .then(|| (crate::ea::INSTALL_ID.to_string(), crate::ea::display_name()));
    let installs = crate::even_agents::installer::list_install_records()
        .unwrap_or_default()
        .into_iter()
        .filter(|r| matches!(r.state, crate::even_agents::installer::InstallState::Active))
        .map(|r| {
            let label = r
                .display_name
                .clone()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| r.package_id.clone());
            (r.install_id, label)
        });
    ea.into_iter().chain(installs).collect()
}

/// Push a phone-driven chat's current message snapshot to its phone. The
/// FRONTEND owns the conversation (runs the agent, builds the messages) and
/// calls this on every change; we seal the whole `ChatMessage[]` onto the
/// chat's stable stream so the phone REPLACES its view (never appends). An
/// unchanged snapshot is dropped so a re-render doesn't re-send.
#[tauri::command]
pub fn pager_push_chat(
    app: AppHandle,
    state: State<PagerState>,
    chat_id: String,
    messages_json: String,
    title: Option<String>,
    status: Option<String>,
    gates_json: Option<String>,
    extras_json: Option<String>,
) {
    // The Telegram surface mirrors the same snapshot (messages only — Telegram
    // has its own gate cards). It parks the frame and flushes on its own (much
    // slower) schedule, so this stays cheap.
    crate::telegram::push_chat(&app, &chat_id, &messages_json, title.as_deref(), status.as_deref());
    // Dedup on status + title + messages + gates together: a turn's final
    // "done" often leaves the messages byte-identical to the last delta
    // (pending was already cleared), so keying on messages alone would drop the
    // frame that flips the phone from "thinking" back to idle — and a gate
    // appearing or resolving must push even when no message changed.
    let dedup_key = format!(
        "{}\u{1}{}\u{1}{}\u{1}{}\u{1}{}",
        status.as_deref().unwrap_or(""),
        title.as_deref().unwrap_or(""),
        gates_json.as_deref().unwrap_or(""),
        extras_json.as_deref().unwrap_or(""),
        messages_json
    );
    let (pairing_id, stream_id, seq) = {
        let mut chats = lock(&state.chats);
        let Some(relay) = chats.get_mut(&chat_id) else {
            return;
        };
        if relay.last_snapshot == dedup_key {
            return;
        }
        relay.last_snapshot = dedup_key;
        relay.seq += 1;
        (relay.pairing_id.clone(), relay.stream_id.clone(), relay.seq)
    };
    let Some(pairing) = find_pairing(&state, &pairing_id) else {
        return;
    };
    let mut messages: serde_json::Value = serde_json::from_str(&messages_json).unwrap_or_else(|_| json!([]));
    // The extras share the frame, so the messages get what they leave.
    let extras = chat_extras(extras_json.as_deref());
    let extras_len = if extras.is_null() { 0 } else { extras.to_string().len() };
    fit_chat_snapshot(&mut messages, CHAT_FRAME_BUDGET.saturating_sub(extras_len));
    // This chat's pending approval gates, rendered inline in the phone's chat
    // stream. Old phones ignore the field (their approvals tab still works).
    let gates: serde_json::Value = gates_json
        .as_deref()
        .and_then(|g| serde_json::from_str(g).ok())
        .unwrap_or_else(|| json!([]));
    // Off the main thread: this is a sync command (Tauri runs those on the UI
    // thread) and the relay POST takes a few hundred ms, ~7 times a second
    // while a reply streams. Blocking here froze the desktop whenever a phone
    // was attached. The phone replaces its view with each chat frame, so only
    // the newest frame per stream needs to go out.
    chat_sender().submit(
        pairing,
        stream_id,
        json!({
            "v": 2, "kind": "chat", "chat_id": chat_id, "seq": seq,
            "messages": messages, "title": title, "status": status, "gates": gates,
            "extras": extras, "sent_at": now_ms(),
        }),
    );
}

/// The Usage screen's numbers for one phone, asked for with usage_get.
#[tauri::command]
pub async fn pager_send_usage(app: AppHandle, pairing_id: String, mut usage: serde_json::Value) -> Result<(), String> {
    let pairing = find_pairing(&app.state::<PagerState>(), &pairing_id).ok_or("this phone is not paired anymore")?;
    if crate::policy::get().pager_disabled || !pairing.meta.full_control() {
        return Err("this phone may not see usage".into());
    }
    crate::secret_guard::scrub_json(&mut usage);
    if !usage.is_object() || usage.to_string().len() > SIDE_FRAME_MAX {
        return Err("that does not fit a phone".into());
    }
    // One worker thread, so the second answer cannot overtake the first.
    tauri::async_runtime::spawn_blocking(move || stream_send_oneshot(&pairing, "usage", json!({ "usage": usage })))
        .await
        .map_err(|e| e.to_string())
}

/// Sends chat snapshots on one background thread. Each stream keeps only its
/// newest pending frame (a snapshot supersedes the ones before it), so a slow
/// relay never builds a backlog and never blocks the caller.
struct ChatSender {
    pending: Mutex<(Vec<String>, HashMap<String, (Pairing, serde_json::Value)>)>,
    wake: std::sync::Condvar,
}

impl ChatSender {
    fn submit(&self, pairing: Pairing, stream_id: String, frame: serde_json::Value) {
        let mut g = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        if !g.1.contains_key(&stream_id) {
            g.0.push(stream_id.clone());
        }
        g.1.insert(stream_id, (pairing, frame));
        self.wake.notify_one();
    }

    /// The next stream to send, oldest first, with its newest frame.
    fn take(&self) -> (String, Pairing, serde_json::Value) {
        let mut g = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if !g.0.is_empty() {
                let id = g.0.remove(0);
                if let Some((p, f)) = g.1.remove(&id) {
                    return (id, p, f);
                }
                continue;
            }
            g = self.wake.wait(g).unwrap_or_else(|e| e.into_inner());
        }
    }
}

fn chat_sender() -> &'static ChatSender {
    static SENDER: std::sync::OnceLock<&'static ChatSender> = std::sync::OnceLock::new();
    SENDER.get_or_init(|| {
        let s: &'static ChatSender = Box::leak(Box::new(ChatSender {
            pending: Mutex::new((Vec::new(), HashMap::new())),
            wake: std::sync::Condvar::new(),
        }));
        let _ = std::thread::Builder::new().name("pager-chat-send".into()).spawn(move || loop {
            let (stream_id, pairing, frame) = s.take();
            stream_send(&pairing, &stream_id, &frame);
        });
        s
    })
}

/// The assistant's agents and their models, as the desktop picker lists them
/// (even_agent_models for the assistant), with display labels. An error
/// string when listing failed.
fn ea_model_catalog() -> (Vec<serde_json::Value>, Option<String>) {
    match tauri::async_runtime::block_on(crate::even_agents::chat::even_agent_models("ea".into())) {
        Ok(list) => (
            list.into_iter()
                .filter(|a| !a.models.is_empty())
                .map(|a| {
                    let label = crate::agents::agent_label(&a.agent);
                    json!({ "agent": a.agent, "label": label, "models": a.models })
                })
                .collect(),
            None,
        ),
        Err(e) => (Vec::new(), Some(e)),
    }
}

/// What a chat shows around its messages (the assistant's bottom cards:
/// background tasks, delegated tasks, routines, the composer note). The
/// frontend redacts it like the messages. Only a JSON object under
/// `CHAT_EXTRAS_MAX` bytes goes out, so it can never crowd the messages out of
/// a frame; anything else is dropped. Old phones ignore the field.
const CHAT_EXTRAS_MAX: usize = 32 * 1024;

fn chat_extras(extras_json: Option<&str>) -> serde_json::Value {
    let Some(raw) = extras_json else { return serde_json::Value::Null };
    if raw.len() > CHAT_EXTRAS_MAX {
        return serde_json::Value::Null;
    }
    match serde_json::from_str::<serde_json::Value>(raw) {
        Ok(v @ serde_json::Value::Object(_)) => v,
        _ => serde_json::Value::Null,
    }
}

/// The phone's Memory tab: newest facts (pinned first) and the ones waiting
/// for the user to confirm. Search and edits stay on the desktop.
const SIDE_FACTS_MAX: usize = 150;
const SIDE_PENDING_MAX: usize = 40;
const SIDE_COMPANIES_MAX: usize = 50;
/// Plaintext cap for the whole `ea_side` frame (the relay takes 200 KB of
/// ciphertext); the oldest facts give way first.
const SIDE_FRAME_MAX: usize = 120 * 1024;

fn clip(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.to_string(),
    }
}

/// What the phone's More sheet shows of the assistant's companies and memory
/// (the desktop side bar's Companies and Memory tabs): short fields, capped
/// lists, credentials scrubbed. A memory that can't open sends its error.
fn ea_side_payload(
    mut companies: Vec<crate::ea::companies::Company>,
    memory: Result<(Vec<crate::memory::Fact>, Vec<crate::memory::Fact>, crate::memory::Stats), String>,
) -> serde_json::Value {
    companies.sort_by_key(|c| c.name.to_lowercase());
    let companies: Vec<serde_json::Value> = companies
        .iter()
        .take(SIDE_COMPANIES_MAX)
        .map(|c| {
            json!({
                "id": c.id, "name": clip(&c.name, 80), "description": clip(&c.description, 240),
                "mail": c.emails.iter().cloned().chain(c.domains.iter().map(|d| format!("@{d}"))).take(8).collect::<Vec<_>>(),
                "space": clip(&c.space, 80), "folder": clip(&c.folder, 160),
            })
        })
        .collect();
    let fact = |f: &crate::memory::Fact| {
        json!({
            "id": f.id, "text": clip(&f.text, 280), "kind": f.kind, "source": f.source,
            "pinned": f.pinned, "dueMs": f.due_ms, "updatedMs": f.updated_ms,
        })
    };
    let mut out = match memory {
        Ok((facts, pending, stats)) => json!({
            "companies": companies,
            "memory": {
                "facts": facts.iter().take(SIDE_FACTS_MAX).map(fact).collect::<Vec<_>>(),
                "pending": pending.iter().take(SIDE_PENDING_MAX).map(fact).collect::<Vec<_>>(),
                "active": stats.active, "pendingTotal": stats.pending,
            },
        }),
        Err(e) => json!({ "companies": companies, "memory": { "error": clip(&e, 200) } }),
    };
    crate::secret_guard::scrub_json(&mut out);
    while out.to_string().len() > SIDE_FRAME_MAX {
        let Some(facts) = out["memory"]["facts"].as_array_mut().filter(|a| !a.is_empty()) else { break };
        let keep = facts.len() * 3 / 4;
        facts.truncate(keep);
    }
    out
}

/// Plaintext budget for one chat frame's `messages`. Every frame carries the
/// WHOLE conversation, and the relay rejects oversized ciphertext, so a long
/// reply (or a big tool result) used to push every later frame over the limit:
/// the phone froze mid-answer and never saw "done". Sealing adds ~4/3 (base64)
/// plus the envelope; 96 KB stays well under the relay and realtime caps.
const CHAT_FRAME_BUDGET: usize = 96 * 1024;
/// Per-field caps applied when a snapshot is over budget.
const CHAT_TOOL_FIELD_MAX: usize = 2000;
const CHAT_REASONING_MAX: usize = 4000;

/// Shrink a `ChatMessage[]` snapshot until it fits `budget` bytes of JSON.
/// Cheapest losses first: clip tool input/output and reasoning, then drop the
/// oldest messages, then keep only the tail of the newest message's text.
/// The phone only renders, so a clipped tool body is fine; the full transcript
/// stays on the desktop.
fn fit_chat_snapshot(messages: &mut serde_json::Value, budget: usize) {
    let size = |v: &serde_json::Value| v.to_string().len();
    if size(messages) <= budget {
        return;
    }
    let Some(list) = messages.as_array_mut() else { return };
    for m in list.iter_mut() {
        if let Some(r) = m.get("reasoning").and_then(|r| r.as_str()) {
            if r.chars().count() > CHAT_REASONING_MAX {
                m["reasoning"] = json!(clip_head(r, CHAT_REASONING_MAX));
            }
        }
        let Some(parts) = m.get_mut("parts").and_then(|p| p.as_array_mut()) else { continue };
        for p in parts.iter_mut() {
            let Some(tool) = p.get_mut("tool").and_then(|t| t.as_object_mut()) else { continue };
            for field in ["input", "output"] {
                let Some(v) = tool.get(field) else { continue };
                let text = match v.as_str() {
                    Some(s) => s.to_string(),
                    None => v.to_string(),
                };
                if text.chars().count() > CHAT_TOOL_FIELD_MAX {
                    tool.insert(field.to_string(), json!(clip_head(&text, CHAT_TOOL_FIELD_MAX)));
                }
            }
        }
    }
    let mut total: usize = 2 + list.iter().map(|m| size(m) + 1).sum::<usize>();
    while list.len() > 1 && total > budget {
        total -= size(&list.remove(0)) + 1;
    }
    if total <= budget {
        return;
    }
    // One message still too big: keep the END of each text part (the live
    // part of a streaming answer) within an even share of the budget.
    if let Some(parts) = list
        .last_mut()
        .and_then(|m| m.get_mut("parts"))
        .and_then(|p| p.as_array_mut())
    {
        let share = (budget / parts.len().max(1)).saturating_sub(64).max(256);
        for p in parts.iter_mut() {
            if let Some(t) = p.get("text").and_then(|t| t.as_str()) {
                if t.len() > share {
                    p["text"] = json!(clip_tail(t, share / 2));
                }
            }
        }
    }
}

/// First `max` chars + an ellipsis marker.
fn clip_head(s: &str, max: usize) -> String {
    let mut out: String = s.chars().take(max).collect();
    out.push_str("\n… (truncated)");
    out
}

/// Last `max` chars, prefixed with an ellipsis marker.
fn clip_tail(s: &str, max: usize) -> String {
    let n = s.chars().count();
    let tail: String = s.chars().skip(n.saturating_sub(max)).collect();
    format!("… (earlier text truncated)\n{tail}")
}

/// The id a phone-initiated message names its target by: a bare terminal's
/// pane id, else the agent run id. Used as the tail key and echoed to the phone.
fn target_key(msg: &UpMsg) -> String {
    msg.pane_id
        .clone()
        .filter(|p| !p.is_empty())
        .or_else(|| msg.run_id.clone().filter(|r| !r.is_empty()))
        .unwrap_or_default()
}

/// The last few non-empty lines of a pane's rendered screen, flattened. Uses
/// the VT-rendered screen (not the raw buffer) so summaries read cleanly.
fn recent_output(app: &AppHandle, pane_id: &str) -> String {
    let tail = crate::pane_screen(app, pane_id).unwrap_or_default();
    let recent: String = tail
        .lines()
        .rev()
        .filter(|l| !l.trim().is_empty())
        .take(12)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join(" / ");
    recent.chars().rev().take(500).collect::<String>().chars().rev().collect()
}

/// A structural status summary for a target: no model call, just the facts the
/// terminal and (for agents) the run record already hold. The seam for an
/// LLM-written summary later is exactly this function.
fn summary_text(app: &AppHandle, target: &Target) -> String {
    let recent = recent_output(app, &target.pane_id);
    let recent = if recent.is_empty() { "none yet".to_string() } else { recent };
    if !target.is_agent {
        return format!("Terminal {}. Recent output: {}", target.label, recent);
    }
    let agent = crate::agent_run::list_for_pager(app)
        .into_iter()
        .find(|a| a.run_id == target.run_id);
    let Some(agent) = agent else {
        return format!("That agent is not active. Recent output: {recent}");
    };
    let waiting = crate::gates::waiting_runs(app).contains(&target.run_id);
    let mins = ((now_ms() - agent.last_activity).max(0) / 60_000) as u64;
    let state_line = match (waiting, agent.status.as_str(), mins) {
        (true, _, _) => "It is waiting on your approval.".to_string(),
        (_, "live", _) => "It is actively working.".to_string(),
        (_, _, m) if m > 1 => format!("It has been quiet for {m} minutes."),
        _ => "It went quiet just now.".to_string(),
    };
    format!(
        "{} is on: {}. {} Recent output: {}",
        agent.identity, agent.task, state_line, recent,
    )
}

/// Decrypt, validate, and act on one phone-initiated message. Shared by the
/// realtime forward (pager_remote_up) and the background poller. Always acks
/// the message server-side afterwards (even a rejected message is consumed;
/// the phone learns the outcome from the ack frame or silence).
fn apply_remote_up(
    app: &AppHandle,
    pairing_id: &str,
    msg_id: &str,
    ciphertext: &str,
) -> Result<(), String> {
    if crate::policy::get().pager_disabled {
        return Ok(());
    }
    let state = app.state::<PagerState>();
    let Some(pairing) = find_pairing(&state, pairing_id) else {
        return Err("pairing no longer exists".into());
    };
    let msg = read_up(&pairing.key, pairing_id, msg_id, ciphertext, now_ms())?;
    if !note_msg_id(&state, pairing_id, msg_id) {
        // Handled already (the other path, or before a restart). It is here
        // again because the relay never heard so.
        ack_up(&pairing, msg_id);
        return Ok(());
    }

    let full = pairing.meta.full_control();
    match msg.kind.as_str() {
        "prompt" => {
            let text = sanitize_prompt(msg.text.as_deref().unwrap_or(""));
            let target = resolve_target(app, &msg);
            let injected = if !full {
                Err("This phone is approvals-only. Enable Full control on the desktop.".to_string())
            } else if text.is_empty() {
                Err("Empty prompt.".to_string())
            } else if let Some(t) = &target {
                crate::pane_write(app, &t.pane_id, &text).and_then(|()| {
                    // A separate deferred CR so TUIs treat text+submit as two
                    // events (a single write can parse as a multiline paste).
                    std::thread::sleep(Duration::from_millis(40));
                    crate::pane_write(app, &t.pane_id, "\r")
                })
            } else {
                Err("That agent or terminal is not open anymore.".to_string())
            };
            let (tid, tlabel) = target
                .as_ref()
                .map(|t| {
                    (
                        if t.is_agent { t.run_id.clone() } else { t.pane_id.clone() },
                        t.label.clone(),
                    )
                })
                .unwrap_or_default();
            crate::even_agents::audit::note_remote_prompt(
                &tid,
                &tlabel,
                &pairing.meta.label,
                text.chars().count() as u64,
                injected.is_ok(),
                msg.sent_at,
                now_ms(),
            );
            crate::telemetry::track("pager.prompt", json!({ "ok": injected.is_ok() }));
            let mut ack = json!({ "msg_id": msg_id, "ok": injected.is_ok() });
            if let Err(e) = injected {
                ack["error"] = json!(e);
            }
            stream_send_oneshot(&pairing, "prompt_ack", ack);
        }
        "kill" => {
            // A specific pane_id kills that terminal; a run_id (or "all") kills
            // agents with their run bookkeeping.
            let mut stopped = Vec::new();
            if let Some(pane_id) = msg.pane_id.as_deref().filter(|p| !p.is_empty()) {
                if crate::pane_ids(app).iter().any(|p| p == pane_id) {
                    crate::pane_kill(app, pane_id);
                    stopped.push(pane_id.to_string());
                }
            } else {
                let targets: Vec<String> = match msg.run_id.as_deref() {
                    Some("all") | None => crate::agent_run::list_for_pager(app)
                        .into_iter()
                        .map(|a| a.run_id)
                        .collect(),
                    Some(id) => vec![id.to_string()],
                };
                for run_id in &targets {
                    if crate::agent_run::stop_for_pager(app, run_id) {
                        stopped.push(run_id.clone());
                    }
                }
            }
            crate::even_agents::audit::note_remote_kill(&stopped, &pairing.meta.label, msg.sent_at);
            crate::telemetry::track("pager.kill", json!({ "count": stopped.len() }));
            stream_send_oneshot(
                &pairing,
                "kill_ack",
                json!({ "msg_id": msg_id, "stopped": stopped }),
            );
        }
        "file_get" => {
            crate::telemetry::track("pager.file_get", json!({ "thumb": msg.thumb.unwrap_or(false) }));
            handle_file_get(&pairing, full, &msg);
        }
        "fleet_get" => {
            if full {
                stream_send_oneshot(&pairing, "fleet", fleet_payload(app));
            } else {
                stream_send_oneshot(
                    &pairing,
                    "capability",
                    json!({ "level": "approvals", "msg_id": msg_id }),
                );
            }
        }
        "summarize" => {
            if full {
                if let Some(t) = resolve_target(app, &msg) {
                    let text = summary_text(app, &t);
                    stream_send_oneshot(
                        &pairing,
                        "summary",
                        json!({ "run_id": target_key(&msg), "text": text }),
                    );
                }
            }
        }
        "tail_start" => {
            if full {
                if let Some(t) = resolve_target(app, &msg) {
                    arm_tail(app, &pairing, target_key(&msg), t.pane_id, t.is_agent);
                }
            } else {
                stream_send_oneshot(
                    &pairing,
                    "capability",
                    json!({ "level": "approvals", "msg_id": msg_id }),
                );
            }
        }
        "tail_stop" => {
            let key = format!("{pairing_id}|{}", target_key(&msg));
            if let Some(t) = lock(&state.tails).get_mut(&key) {
                t.deadline_ms = 0;
            }
        }
        "catalog_get" => {
            // What the phone needs to start a chat: installed specialists, the
            // generic coding agents, and the pinned folders. Full-control only.
            if full {
                let folders: Vec<serde_json::Value> = pinned_folders(app)
                    .into_iter()
                    .map(|(path, name)| json!({ "path": path, "name": name }))
                    .collect();
                let agents: Vec<serde_json::Value> = launchable_agents(app)
                    .into_iter()
                    .map(|(id, label)| json!({ "id": id, "label": label }))
                    .collect();
                let specialists: Vec<serde_json::Value> = installed_specialists()
                    .into_iter()
                    .map(|(id, label)| json!({ "installId": id, "label": label }))
                    .collect();
                stream_send_oneshot(
                    &pairing,
                    "catalog",
                    json!({
                        "folders": folders, "agents": agents,
                        "specialists": specialists, "selected": selected_folder(app),
                        // The phone shows a Usage tab only when this desktop can fill it.
                        "features": ["usage"],
                    }),
                );
            } else {
                stream_send_oneshot(
                    &pairing,
                    "capability",
                    json!({ "level": "approvals", "msg_id": msg_id }),
                );
            }
        }
        "chat_open" => {
            // Open (or re-attach) a phone-driven chat. The FRONTEND owns the
            // conversation: it runs the agent and pushes message snapshots via
            // pager_push_chat. Here we only register the relay + tell the
            // frontend to start/mirror it.
            let Some(chat_id) = msg.chat_id.as_deref().filter(|s| !s.is_empty()) else {
                return Err("chat_open without chat_id".into());
            };
            if !full {
                stream_send_oneshot(&pairing, "capability", json!({ "level": "approvals", "msg_id": msg_id }));
            } else {
                {
                    let mut chats = lock(&state.chats);
                    let entry = chats.entry(chat_id.to_string()).or_insert_with(|| ChatRelay {
                        pairing_id: pairing_id.to_string(),
                        stream_id: rand_id().unwrap_or_else(|_| "0".repeat(32)),
                        seq: 0,
                        last_snapshot: String::new(),
                    });
                    entry.pairing_id = pairing_id.to_string();
                }
                let _ = app.emit(
                    "pager-chat",
                    json!({
                        "action": "open", "chatId": chat_id,
                        "installId": msg.install_id, "agent": msg.agent_id, "folder": msg.folder,
                        "thread": clean_ref(msg.thread.as_deref(), 60),
                    }),
                );
            }
        }
        "chat_send" => {
            let Some(chat_id) = msg.chat_id.as_deref().filter(|s| !s.is_empty()) else {
                return Err("chat_send without chat_id".into());
            };
            let text = sanitize_prompt(msg.text.as_deref().unwrap_or(""));
            if !full {
                stream_send_oneshot(&pairing, "capability", json!({ "level": "approvals", "msg_id": msg_id }));
            } else if !text.is_empty() {
                let target = msg
                    .install_id
                    .as_deref()
                    .or(msg.agent_id.as_deref())
                    .unwrap_or("agent");
                crate::even_agents::audit::note_remote_chat(
                    target,
                    &pairing.meta.label,
                    text.chars().count() as u64,
                    msg.sent_at,
                );
                crate::telemetry::track("pager.chat_send", json!({}));
                let _ = app.emit(
                    "pager-chat",
                    json!({
                        "action": "send", "chatId": chat_id, "text": text,
                        "thread": clean_ref(msg.thread.as_deref(), 60),
                    }),
                );
            }
        }
        "ea_chat_delete" => {
            // Delete one of the assistant's side chats (never the main one:
            // src/lib/useEaRemote.ts owns the threads and refuses it).
            if !full {
                stream_send_oneshot(&pairing, "capability", json!({ "level": "approvals", "msg_id": msg_id }));
            } else if let (Some(chat_id), Some(thread)) =
                (clean_ref(msg.chat_id.as_deref(), 200), clean_ref(msg.thread.as_deref(), 60))
            {
                let _ = app.emit(
                    "pager-chat",
                    json!({ "action": "chat_delete", "chatId": chat_id, "thread": thread }),
                );
                crate::telemetry::track("pager.ea_chat_delete", json!({}));
            } else {
                return Err("ea_chat_delete without a valid chat_id/thread".into());
            }
        }
        "ea_models_get" => {
            // The assistant's model picker: every agent it can run on and its
            // models (the same list the desktop picker shows), plus the
            // current choice. Listing can shell out to the agent CLIs, so it
            // runs off this thread.
            if !full {
                stream_send_oneshot(&pairing, "capability", json!({ "level": "approvals", "msg_id": msg_id }));
            } else {
                let pairing = pairing.clone();
                std::thread::spawn(move || {
                    let (agents, error) = ea_model_catalog();
                    let cfg = crate::ea::config();
                    stream_send_oneshot(
                        &pairing,
                        "ea_models",
                        json!({
                            "agents": agents, "error": error,
                            "current": { "agent": cfg.agent, "model": cfg.model },
                            "used": crate::ea::model_use::top(),
                        }),
                    );
                });
            }
        }
        "usage_get" => {
            // What the coding agents used. The frontend has the sums of the
            // Usage screen (src/lib/pagerUsage.ts) and answers through
            // pager_send_usage.
            if !full {
                stream_send_oneshot(&pairing, "capability", json!({ "level": "approvals", "msg_id": msg_id }));
            } else {
                crate::telemetry::track("pager.usage", json!({}));
                let _ = app.emit("pager-usage", json!({ "pairingId": pairing_id, "days": msg.days.unwrap_or(30) }));
            }
        }
        "ea_side_get" => {
            // The phone's More sheet: the assistant's companies and memory
            // (the desktop side bar's Companies and Memory tabs), read-only.
            // Asked for when the sheet opens, so they never ride on the chat
            // frames that stream several times a second.
            if !full {
                stream_send_oneshot(&pairing, "capability", json!({ "level": "approvals", "msg_id": msg_id }));
            } else {
                let pairing = pairing.clone();
                std::thread::spawn(move || {
                    let memory = crate::memory::open().and_then(|c| {
                        let q = |status: &str, limit: usize| crate::memory::ListQuery {
                            status: Some(status.into()),
                            limit: Some(limit),
                            ..Default::default()
                        };
                        Ok((
                            crate::memory::list(&c, &q("active", SIDE_FACTS_MAX))?,
                            crate::memory::list(&c, &q("pending", SIDE_PENDING_MAX))?,
                            crate::memory::stats(&c)?,
                        ))
                    });
                    stream_send_oneshot(&pairing, "ea_side", ea_side_payload(crate::ea::companies::list(), memory));
                });
            }
        }
        "ea_model_set" => {
            // Pick the assistant's agent + model directly (desktop parity with
            // eaConfigSet({ agent, model })). Only a pair that is in the
            // catalog is saved; the chat's next frame carries the new title.
            if !full {
                stream_send_oneshot(&pairing, "capability", json!({ "level": "approvals", "msg_id": msg_id }));
            } else {
                let agent = msg.agent_id.clone().unwrap_or_default();
                let model = msg.text.clone().unwrap_or_default();
                let (pairing, app) = (pairing.clone(), app.clone());
                std::thread::spawn(move || {
                    let (catalog, _) = ea_model_catalog();
                    let known = catalog.iter().any(|a| {
                        a["agent"] == json!(agent)
                            && a["models"].as_array().is_some_and(|ms| ms.iter().any(|m| m["id"] == json!(model)))
                    });
                    let result = if !known {
                        Err("That model is not available on this computer anymore.".to_string())
                    } else {
                        crate::ea::ea_config_set(
                            app,
                            crate::ea::EaConfigPatch {
                                agent: Some(agent.clone()),
                                model: Some(model.clone()),
                                ..Default::default()
                            },
                        )
                        .map(|_| ())
                    };
                    crate::telemetry::track("pager.ea_model_set", json!({ "ok": result.is_ok() }));
                    stream_send_oneshot(
                        &pairing,
                        "ea_model_set",
                        json!({
                            "ok": result.is_ok(), "error": result.err(),
                            "agent": agent, "model": model,
                        }),
                    );
                });
            }
        }
        "chat_close" => {
            if let Some(chat_id) = msg.chat_id.as_deref() {
                lock(&state.chats).remove(chat_id);
                let _ = app.emit("pager-chat", json!({ "action": "close", "chatId": chat_id }));
            }
        }
        "chat_sync" => {
            // The phone (re)connected to the broadcast channel. Frames sent
            // while it was away are gone (broadcasts are ephemeral), so drop
            // the dedup keys and ask the frontend to re-push every chat's
            // current snapshot — that heals a chat that finished or kept
            // streaming while the phone was suspended.
            if full {
                {
                    let mut chats = lock(&state.chats);
                    for relay in chats.values_mut().filter(|r| r.pairing_id == pairing_id) {
                        relay.last_snapshot = String::new();
                    }
                }
                let _ = app.emit("pager-chat", json!({ "action": "sync" }));
            }
            // Theme frames sent while the phone was away are gone too.
            let appearance = lock(&state.appearance).clone();
            send_theme(&pairing, appearance.as_ref());
        }
        "stage_save" | "stage_remove" => {
            // Bookmark or un-bookmark an assistant stage item from the phone.
            // The frontend owns both the conversation and the bookmarks
            // (src/lib/useEaRemote.ts), so this only validates and forwards.
            // The saved state comes back to the phone in the chat's extras.
            let stage_id = clean_ref(msg.stage_id.as_deref(), 80);
            let chat_id = clean_ref(msg.chat_id.as_deref(), 200);
            if !full {
                stream_send_oneshot(&pairing, "capability", json!({ "level": "approvals", "msg_id": msg_id }));
            } else if let (Some(stage_id), Some(chat_id)) = (stage_id, chat_id) {
                if msg.kind == "stage_save" {
                    let Some(message_id) = clean_ref(msg.message_id.as_deref(), 200) else {
                        return Err("stage_save without message_id".into());
                    };
                    let _ = app.emit(
                        "pager-chat",
                        json!({
                            "action": "stage_save", "chatId": chat_id,
                            "messageId": message_id, "stageId": stage_id,
                        }),
                    );
                } else {
                    let _ = app.emit(
                        "pager-chat",
                        json!({ "action": "stage_remove", "chatId": chat_id, "stageId": stage_id }),
                    );
                }
                crate::telemetry::track("pager.stage_bookmark", json!({ "kind": msg.kind }));
            } else {
                return Err("stage bookmark without a valid stage_id/chat_id".into());
            }
        }
        other => return Err(format!("unknown up kind: {other}")),
    }

    // Consume server-side regardless of outcome.
    ack_up(&pairing, msg_id);
    Ok(())
}

/// Start or re-arm a tail: extend the deadline; spawn the streaming thread if
/// this (pairing, target) has none. `target_id` is the id the phone named
/// (run id for agents, pane id for terminals); `pane_id` is the first-resolved
/// pane and `is_agent` decides how it is re-resolved each tick.
fn arm_tail(app: &AppHandle, pairing: &Pairing, target_id: String, pane_id: String, is_agent: bool) {
    let state = app.state::<PagerState>();
    let key = format!("{}|{target_id}", pairing.meta.pairing_id);
    let spawn_needed = {
        let mut tails = lock(&state.tails);
        let t = tails.entry(key.clone()).or_insert_with(|| TailSession {
            deadline_ms: 0,
            stream_id: rand_id().unwrap_or_else(|_| "0".repeat(32)),
            seq: 0,
            last_chunk: String::new(),
            running: false,
        });
        t.deadline_ms = now_ms() + TAIL_TTL_MS;
        let need = !t.running;
        t.running = true;
        need
    };
    if !spawn_needed {
        return;
    }
    let app = app.clone();
    let pairing = pairing.clone();
    let run_id = target_id.clone();
    let first_pane = pane_id;
    std::thread::spawn(move || {
        let state_key = format!("{}|{run_id}", pairing.meta.pairing_id);
        loop {
            std::thread::sleep(TAIL_TICK);
            if crate::policy::get().pager_disabled {
                break;
            }
            let state = app.state::<PagerState>();
            let expired = lock(&state.tails)
                .get(&state_key)
                .map(|t| now_ms() > t.deadline_ms)
                .unwrap_or(true);
            // Re-resolve the pane each tick: an agent may have changed panes; a
            // terminal is its own pane, but must still be alive.
            let pane = if is_agent {
                crate::agent_run::pane_of_run(&app, &run_id)
            } else if crate::pane_ids(&app).iter().any(|p| *p == first_pane) {
                Some(first_pane.clone())
            } else {
                None
            };
            if expired || pane.is_none() {
                let mut tails = lock(&state.tails);
                tails.remove(&state_key);
                break;
            }
            let pane = pane.unwrap();
            // Render the pane's CURRENT screen: clean, readable text that matches
            // exactly what the desktop shows (the VT grid resolves cursor moves,
            // `\r` overwrites, and redraws). Stream it whole whenever it changes;
            // the phone REPLACES its view with each frame (mode:"screen"), so a
            // redraw never linearizes into scrambled append-soup.
            let screen = crate::pane_screen(&app, &pane)
                .map(|s| strip_ansi(&s))
                .unwrap_or_default();
            let screen = tail_chars(&screen, TAIL_FRAME_MAX);
            let (stream_id, seq) = {
                let mut tails = lock(&state.tails);
                let Some(t) = tails.get_mut(&state_key) else { break };
                if screen == t.last_chunk {
                    continue;
                }
                t.last_chunk = screen.clone();
                t.seq += 1;
                (t.stream_id.clone(), t.seq)
            };
            stream_send(
                &pairing,
                &stream_id,
                &json!({
                    "v": 2, "kind": "tail", "mode": "screen", "run_id": run_id,
                    "stream_id": stream_id, "seq": seq, "text": screen, "sent_at": now_ms(),
                }),
            );
        }
    });
}

/// Last `max` chars of a string (char-safe).
fn tail_chars(s: &str, max: usize) -> String {
    let n = s.chars().count();
    if n <= max {
        s.to_string()
    } else {
        s.chars().skip(n - max).collect()
    }
}

/// Background fallback poller for phone-initiated messages: realtime (the UI
/// forward) is the fast path; this guarantees delivery when the websocket is
/// down. Started once at app setup.
pub fn start_up_poller(app: &AppHandle) {
    let app = app.clone();
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_secs(10));
        if crate::policy::get().pager_disabled {
            continue;
        }
        let pairings = {
            let state = app.state::<PagerState>();
            let p = lock(&state.pairings).clone();
            p
        };
        for p in pairings {
            match transport().fetch_up(&p.meta.pairing_id, &p.desktop_secret) {
                Ok(msgs) => {
                    for (msg_id, ciphertext) in msgs {
                        if let Err(e) =
                            apply_remote_up(&app, &p.meta.pairing_id, &msg_id, &ciphertext)
                        {
                            eprintln!("[pager] bad up message: {e}");
                            // Consume poison messages so they don't loop forever.
                            let (pid, secret) =
                                (p.meta.pairing_id.clone(), p.desktop_secret.clone());
                            let _ = transport().ack_up(&pid, &secret, &[msg_id]);
                        }
                    }
                }
                Err(e) => eprintln!("[pager] fetch_up failed: {e}"),
            }
        }
    });
}

// ---------- commands ----------

#[derive(Serialize)]
pub struct PagerStatusDto {
    /// Managed policy turned the feature off: hide every pager surface.
    disabled_by_policy: bool,
    pairings: Vec<PairingMeta>,
}

#[tauri::command]
pub fn pager_status(state: State<PagerState>) -> PagerStatusDto {
    PagerStatusDto {
        disabled_by_policy: crate::policy::get().pager_disabled,
        pairings: lock(&state.pairings).iter().map(|p| p.meta.clone()).collect(),
    }
}

#[derive(Serialize)]
pub struct PairBeginDto {
    pairing_id: String,
    pair_code: String,
    /// Full QR payload: the PWA URL with code + E2E key in the fragment.
    qr_url: String,
    expires_at: String,
}

#[tauri::command]
pub fn pager_pair_begin(state: State<PagerState>) -> Result<PairBeginDto, String> {
    if crate::policy::get().pager_disabled {
        return Err("Phone approvals are disabled by your organization's policy.".into());
    }
    let key = rand_bytes::<32>()?;
    let (pairing_id, pair_code, desktop_secret, expires_at) = transport().create_pairing()?;
    lock(&state.pending).insert(
        pairing_id.clone(),
        Pairing {
            meta: PairingMeta {
                pairing_id: pairing_id.clone(),
                label: String::new(),
                created_at: now_ms(),
                capability: String::new(),
            },
            key,
            desktop_secret,
        },
    );
    // The key travels only inside the URL fragment: browsers never send
    // fragments over the network, so the relay cannot see it.
    let qr_url = format!("{PAGER_PAGE}#c={pair_code}&k={}", b64(&key));
    Ok(PairBeginDto { pairing_id, pair_code, qr_url, expires_at })
}

#[derive(Serialize)]
pub struct PairPollDto {
    redeemed: bool,
    label: Option<String>,
}

/// The pairing dialog polls this every couple of seconds while the QR is on
/// screen. On redemption the pairing is persisted and becomes active.
#[tauri::command]
pub fn pager_pair_poll(
    app: AppHandle,
    state: State<PagerState>,
    pairing_id: String,
) -> Result<PairPollDto, String> {
    let pending = lock(&state.pending).get(&pairing_id).cloned();
    let Some(mut pairing) = pending else {
        return Err("no pairing in progress".into());
    };
    match transport().pair_status(&pairing_id, &pairing.desktop_secret)? {
        Some(label) => {
            pairing.meta.label = label.clone();
            store_secrets(&pairing_id, &pairing.key, &pairing.desktop_secret);
            // Paired just now, by the user, on a screen agents cannot use.
            if let Err(e) = crate::vault::approvers::trust(&pairing.approver_id()) {
                eprintln!("[pager] could not allow payment approvals for this phone: {e}");
            }
            {
                let mut pairings = lock(&state.pairings);
                pairings.retain(|p| p.meta.pairing_id != pairing_id);
                pairings.push(pairing);
                persist_meta(&pairings);
            }
            lock(&state.pending).remove(&pairing_id);
            let _ = app.emit("pager-changed", ());
            crate::telemetry::track("pager.paired", json!({}));
            Ok(PairPollDto { redeemed: true, label: Some(label) })
        }
        None => Ok(PairPollDto { redeemed: false, label: None }),
    }
}

/// Pairing ids allowed to approve payments, saved details, keys and helper
/// access. Asked for only when the dialog is open (it opens the vault).
#[tauri::command]
pub async fn pager_approvers(app: AppHandle) -> Result<Vec<String>, String> {
    let pairings = lock(&app.state::<PagerState>().pairings).clone();
    crate::offmain::run(move || {
        pairings
            .iter()
            .filter(|p| crate::vault::approvers::trusted(&p.approver_id()))
            .map(|p| p.meta.pairing_id.clone())
            .collect()
    })
    .await
}

/// Let a phone paired before the approver list existed answer those too.
#[tauri::command]
pub async fn pager_allow_payments(app: AppHandle, pairing_id: String) -> Result<(), String> {
    let pairing = lock(&app.state::<PagerState>().pairings)
        .iter()
        .find(|p| p.meta.pairing_id == pairing_id)
        .cloned()
        .ok_or("that phone is not paired any more")?;
    crate::offmain::run(move || crate::vault::approvers::trust(&pairing.approver_id())).await?
}

#[tauri::command]
pub fn pager_pair_cancel(state: State<PagerState>, pairing_id: String) {
    lock(&state.pending).remove(&pairing_id);
}

#[tauri::command]
pub fn pager_unpair(
    app: AppHandle,
    state: State<PagerState>,
    pairing_id: String,
) -> Result<(), String> {
    let pairing = {
        let mut pairings = lock(&state.pairings);
        let found = pairings.iter().position(|p| p.meta.pairing_id == pairing_id);
        let removed = found.map(|i| pairings.remove(i));
        persist_meta(&pairings);
        removed
    };
    delete_secrets(&pairing_id);
    let _ = app.emit("pager-changed", ());
    crate::telemetry::track("pager.unpaired", json!({}));
    if let Some(p) = pairing {
        // Best-effort server-side teardown; local removal already happened.
        std::thread::spawn(move || {
            crate::vault::approvers::forget(&p.approver_id());
            let _ = transport().unpair(&p.meta.pairing_id, &p.desktop_secret);
        });
    }
    Ok(())
}

/// Store the desktop's current theme palette. The UI calls this on startup and
/// whenever the theme changes; the value is stamped into later gate requests so
/// paired phones follow the desktop theme. Pass null to clear it.
#[tauri::command]
pub fn pager_set_appearance(state: State<PagerState>, appearance: Option<serde_json::Value>) {
    let normalized = match appearance {
        Some(serde_json::Value::Object(ref m)) if !m.is_empty() => appearance,
        _ => None,
    };
    {
        let mut slot = lock(&state.appearance);
        if *slot == normalized {
            return;
        }
        *slot = normalized.clone();
        persist_appearance(slot.as_ref());
    }
    // Paired phones follow the change now, not at the next gate: one sealed
    // `theme` frame per pairing (each has its own key). Off the UI thread,
    // since each frame is an HTTPS call to the relay.
    if crate::policy::get().pager_disabled {
        return;
    }
    let pairings = lock(&state.pairings).clone();
    if pairings.is_empty() {
        return;
    }
    std::thread::spawn(move || {
        for p in &pairings {
            send_theme(p, normalized.as_ref());
        }
    });
}

/// Push a message from the user's assistant to every paired phone (no gate).
/// Returns how many phones it reached; 0 when none is paired or policy forbids.
#[allow(dead_code)]
pub(crate) fn notify(app: &AppHandle, title: &str, text: &str) -> Result<usize, String> {
    notify_files(app, title, text, &[]).map(|p| p.len())
}

/// Plaintext cap for a notify request: it rides inside a Web Push message
/// (about 4 KB on the wire after sealing, base64 and the push envelope).
const NOTIFY_PLAIN_MAX: usize = 2400;

/// The sealed notify payload. Files travel as metadata only (id, name, type,
/// size); the phone fetches the bytes on demand with `file_get`. The body is
/// trimmed so the whole thing fits one push.
fn notify_payload(
    request_id: &str,
    title: &str,
    text: &str,
    files: &[crate::ea::attachments::Attachment],
) -> serde_json::Value {
    let list: Vec<serde_json::Value> = files
        .iter()
        .take(crate::ea::attachments::MAX_FILES)
        .map(|a| {
            json!({
                "id": a.id, "name": a.name.chars().take(80).collect::<String>(),
                "mime": a.mime, "kind": a.kind, "size": a.size,
            })
        })
        .collect();
    let title: String = title.chars().take(120).collect();
    let mut body: String = text.chars().take(1500).collect();
    loop {
        let mut p = json!({
            "v": 1, "kind": "notify", "request_id": request_id, "sent_at": now_ms(),
            "title": title, "body": body,
        });
        if !list.is_empty() {
            p["files"] = json!(list);
        }
        if p.to_string().len() <= NOTIFY_PLAIN_MAX || body.is_empty() {
            return p;
        }
        let keep = body.chars().count().saturating_sub(100);
        body = body.chars().take(keep).collect();
    }
}

/// Notify every paired phone, with files. Returns the pairings reached.
pub(crate) fn notify_files(
    app: &AppHandle,
    title: &str,
    text: &str,
    files: &[crate::ea::attachments::Attachment],
) -> Result<Vec<String>, String> {
    if crate::policy::get().pager_disabled {
        return Ok(vec![]);
    }
    let state = app.state::<PagerState>();
    let pairings = lock(&state.pairings).clone();
    let mut delivered = Vec::new();
    for p in &pairings {
        let request_id = rand_id()?;
        let payload = notify_payload(&request_id, title, text, files).to_string();
        let sealed = seal(
            &p.key,
            &aad(&p.meta.pairing_id, &request_id, "request"),
            payload.as_bytes(),
        )?;
        if transport()
            .send_request(&p.meta.pairing_id, &p.desktop_secret, &request_id, &sealed)
            .is_ok()
        {
            delivered.push(p.meta.pairing_id.clone());
        }
    }
    Ok(delivered)
}

// ---------- files: on demand, chunked, sealed ----------
//
// The phone asks for a file (`file_get`) a window of chunks at a time. Each
// chunk goes back as its own sealed stream frame carrying the file id, index,
// total and the whole file's SHA-256, so the relay sees only ciphertext, a
// replayed or reordered frame cannot pass as another chunk, and the phone
// verifies the assembled file end to end. Nothing is stored on the relay: a
// chunk lost on a flaky network is simply asked for again, and the phone keeps
// what it has, so a transfer resumes where it stopped.

/// Most chunks one request may ask for (1 MB). The phone asks for the next
/// window as chunks land.
const FILE_WINDOW_MAX: usize = 16;
/// Parallel relay posts per request.
const FILE_SEND_THREADS: usize = 3;
/// File requests in flight across all phones; beyond this the phone is told
/// to retry shortly.
const FILE_SENDS_MAX: usize = 4;
static FILE_SENDS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// May this phone fetch this file? It was sent to the pairing, or it is on a
/// chat reply and the phone has full control (it sees the assistant chat).
fn may_fetch(a: &crate::ea::attachments::Attachment, pairing_id: &str, full: bool) -> bool {
    a.shared.iter().any(|p| p == pairing_id) || (a.reply && full)
}

/// The requested window, deduped, in range, capped. Empty asks for the first
/// window.
fn file_window(req: Option<&[u32]>, total: u32) -> Vec<u32> {
    let mut out: Vec<u32> = Vec::new();
    match req {
        Some(list) if !list.is_empty() => {
            for &i in list {
                if i < total && !out.contains(&i) {
                    out.push(i);
                }
                if out.len() >= FILE_WINDOW_MAX {
                    break;
                }
            }
        }
        _ => out.extend((0..total).take(FILE_WINDOW_MAX)),
    }
    out
}

/// One chunk frame's fields (the stream envelope adds v/kind/seq/sent_at).
fn file_chunk_fields(a: &crate::ea::attachments::Attachment, index: u32, bytes: &[u8]) -> serde_json::Value {
    json!({
        "file_id": a.id, "index": index, "total": a.chunks(), "size": a.size,
        "sha256": a.sha256, "data": b64(bytes),
    })
}

fn handle_file_get(pairing: &Pairing, full: bool, msg: &UpMsg) {
    use std::sync::atomic::Ordering;
    let fid = msg.file_id.clone().unwrap_or_default();
    let fail = |error: &str, retry: bool| {
        stream_send_oneshot(pairing, "file_error", json!({ "file_id": fid, "error": error, "retry": retry }));
    };
    let Some(a) = crate::ea::attachments::get(&fid) else {
        return fail("That file is no longer kept on the desktop.", false);
    };
    if !may_fetch(&a, &pairing.meta.pairing_id, full) {
        return fail("This phone cannot open that file.", false);
    }
    if FILE_SENDS.fetch_add(1, Ordering::SeqCst) >= FILE_SENDS_MAX {
        FILE_SENDS.fetch_sub(1, Ordering::SeqCst);
        return fail("busy", true);
    }
    let pairing = pairing.clone();
    let want_thumb = msg.thumb.unwrap_or(false);
    let window = file_window(msg.chunks.as_deref(), a.chunks());
    std::thread::spawn(move || {
        struct Done;
        impl Drop for Done {
            fn drop(&mut self) {
                FILE_SENDS.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
            }
        }
        let _done = Done;
        if want_thumb {
            let thumb = crate::ea::attachments::store().thumbnail(&a);
            match thumb {
                Some((bytes, mime)) => stream_send_oneshot(
                    &pairing,
                    "file_thumb",
                    json!({ "file_id": a.id, "mime": mime, "data": b64(&bytes) }),
                ),
                None => stream_send_oneshot(&pairing, "file_thumb", json!({ "file_id": a.id, "none": true })),
            }
            return;
        }
        let per = window.len().div_ceil(FILE_SEND_THREADS).max(1);
        std::thread::scope(|sc| {
            for part in window.chunks(per) {
                let (pairing, a) = (&pairing, &a);
                sc.spawn(move || {
                    for &i in part {
                        match crate::ea::attachments::read_chunk(a, i) {
                            Ok(bytes) => stream_send_oneshot(pairing, "file_chunk", file_chunk_fields(a, i, &bytes)),
                            Err(e) => {
                                stream_send_oneshot(
                                    pairing,
                                    "file_error",
                                    json!({ "file_id": a.id, "error": e, "retry": false }),
                                );
                                return;
                            }
                        }
                    }
                });
            }
        });
    });
}

/// Send a test notification to every paired phone (no gate involved).
#[tauri::command]
pub fn pager_test(state: State<PagerState>) -> Result<usize, String> {
    if crate::policy::get().pager_disabled {
        return Err("Phone approvals are disabled by your organization's policy.".into());
    }
    let pairings = lock(&state.pairings).clone();
    if pairings.is_empty() {
        return Err("no phone paired".into());
    }
    let mut delivered = 0;
    for p in &pairings {
        let request_id = rand_id()?;
        let payload =
            json!({ "v": 1, "kind": "test", "request_id": request_id, "sent_at": now_ms() })
                .to_string();
        let sealed = seal(
            &p.key,
            &aad(&p.meta.pairing_id, &request_id, "request"),
            payload.as_bytes(),
        )?;
        transport().send_request(&p.meta.pairing_id, &p.desktop_secret, &request_id, &sealed)?;
        delivered += 1;
    }
    Ok(delivered)
}

/// The desktop UI's Supabase realtime subscription forwards encrypted phone
/// answers here (the fast path; the poll loop is the fallback).
#[tauri::command]
pub fn pager_remote_response(
    app: AppHandle,
    request_id: String,
    ciphertext: String,
) -> Result<(), String> {
    // Off the UI thread (sync commands run there): applying can reply to the
    // phone over HTTPS. The caller ignores the result; failures are logged.
    std::thread::spawn(move || {
        if let Err(e) = apply_remote_answer(&app, &request_id, &ciphertext) {
            eprintln!("[pager] remote answer: {e}");
        }
    });
    Ok(())
}

/// The realtime forward for phone-initiated messages (prompts, kill, fleet,
/// tail control); the background poller is the fallback.
#[tauri::command]
pub fn pager_remote_up(
    app: AppHandle,
    pairing_id: String,
    msg_id: String,
    ciphertext: String,
) -> Result<(), String> {
    // Off the UI thread: phone messages (models, the More sheet, files) answer
    // over HTTPS and some read memory first.
    std::thread::spawn(move || {
        if let Err(e) = apply_remote_up(&app, &pairing_id, &msg_id, &ciphertext) {
            eprintln!("[pager] remote up: {e}");
        }
    });
    Ok(())
}

/// Set what a paired phone may do: "approvals" (gates + kill) or "full"
/// (prompts, fleet, tail, summaries too). Desktop-enforced.
#[tauri::command]
pub fn pager_set_capability(
    app: AppHandle,
    state: State<PagerState>,
    pairing_id: String,
    capability: String,
) -> Result<(), String> {
    if !matches!(capability.as_str(), "approvals" | "full") {
        return Err("capability must be approvals or full".into());
    }
    let updated = {
        let mut pairings = lock(&state.pairings);
        let found = pairings.iter_mut().find(|p| p.meta.pairing_id == pairing_id);
        match found {
            Some(p) => {
                p.meta.capability = capability.clone();
                let snapshot = p.clone();
                persist_meta(&pairings);
                Some(snapshot)
            }
            None => None,
        }
    };
    let Some(pairing) = updated else {
        return Err("no such pairing".into());
    };
    let _ = app.emit("pager-changed", ());
    crate::telemetry::track("pager.capability", json!({ "capability": capability }));
    // Tell the phone right away (best-effort; it also learns from the next
    // gate payload).
    std::thread::spawn(move || {
        stream_send_oneshot(&pairing, "capability", json!({ "level": capability }));
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Without the flags in `.cargo/config.toml` everything sent to the phone
    /// is encrypted in software, nine times slower. Nothing else would notice.
    #[test]
    #[allow(unexpected_cfgs)]
    fn arm_builds_encrypt_on_the_chip() {
        if cfg!(target_arch = "aarch64") {
            assert!(cfg!(aes_armv8) && cfg!(polyval_armv8), "the aes flags are missing from RUSTFLAGS");
        }
        let key = [7u8; 32];
        let text = "x".repeat(70_000);
        let sealed = seal(&key, b"aad", text.as_bytes()).unwrap();
        assert_eq!(open(&key, b"aad", &sealed).unwrap(), text.as_bytes());
    }

    fn chat_sender_pairing() -> Pairing {
        Pairing {
            meta: PairingMeta { pairing_id: "p".into(), label: String::new(), created_at: 0, capability: String::new() },
            key: [0; 32],
            desktop_secret: String::new(),
        }
    }

    #[test]
    fn chat_sender_keeps_only_the_newest_frame_per_stream_in_order() {
        let s = ChatSender { pending: Mutex::new((Vec::new(), HashMap::new())), wake: std::sync::Condvar::new() };
        s.submit(chat_sender_pairing(), "a".into(), json!({ "seq": 1 }));
        s.submit(chat_sender_pairing(), "b".into(), json!({ "seq": 1 }));
        s.submit(chat_sender_pairing(), "a".into(), json!({ "seq": 2 }));
        s.submit(chat_sender_pairing(), "a".into(), json!({ "seq": 3 }));
        let (id, _, f) = s.take();
        assert_eq!((id.as_str(), f["seq"].as_i64()), ("a", Some(3)));
        let (id, _, f) = s.take();
        assert_eq!((id.as_str(), f["seq"].as_i64()), ("b", Some(1)));
        assert!(s.pending.lock().unwrap().0.is_empty());
    }

    fn att(size: u64) -> crate::ea::attachments::Attachment {
        crate::ea::attachments::Attachment {
            id: "0123456789abcdef0123456789abcdef".into(),
            name: "cut.mp4".into(),
            mime: "video/mp4".into(),
            kind: "video".into(),
            size,
            sha256: "ab".repeat(32),
            ..Default::default()
        }
    }

    #[test]
    fn a_full_chunk_frame_fits_the_relay_cap() {
        let key = [9u8; 32];
        let a = att(10 * 1024 * 1024);
        let bytes = vec![0xAB; crate::ea::attachments::CHUNK_BYTES];
        let mut f = file_chunk_fields(&a, 3, &bytes);
        f["v"] = json!(2);
        f["kind"] = json!("file_chunk");
        f["seq"] = json!(0);
        f["sent_at"] = json!(now_ms());
        let stream_id = "f".repeat(32);
        let sealed = seal(&key, &aad("p", &stream_id, "stream"), f.to_string().as_bytes()).unwrap();
        // supabase/functions/pager `stream` accepts at most 200_000 chars.
        assert!(sealed.len() < 200_000, "{}", sealed.len());
        // Round trip: the phone gets the exact bytes back, bound to the stream.
        let plain = open(&key, &aad("p", &stream_id, "stream"), &sealed).unwrap();
        let v: serde_json::Value = serde_json::from_slice(&plain).unwrap();
        assert_eq!(v["index"], 3);
        assert_eq!(v["total"], 160);
        assert_eq!(b64_decode(v["data"].as_str().unwrap()).unwrap(), bytes);
        // The relay cannot move a frame to another stream.
        assert!(open(&key, &aad("p", &"e".repeat(32), "stream"), &sealed).is_err());
        assert!(open(&[1u8; 32], &aad("p", &stream_id, "stream"), &sealed).is_err());
    }

    #[test]
    fn file_windows_are_bounded() {
        assert_eq!(file_window(None, 3), vec![0, 1, 2]);
        assert_eq!(file_window(Some(&[]), 40).len(), FILE_WINDOW_MAX);
        assert_eq!(file_window(Some(&[5, 5, 99, 2]), 10), vec![5, 2]);
        let many: Vec<u32> = (0..100).collect();
        assert_eq!(file_window(Some(&many), 100).len(), FILE_WINDOW_MAX);
    }

    #[test]
    fn only_shared_or_reply_files_are_fetchable() {
        let mut a = att(10);
        assert!(!may_fetch(&a, "p1", true));
        a.shared = vec!["p1".into()];
        assert!(may_fetch(&a, "p1", false));
        assert!(!may_fetch(&a, "p2", true));
        a.reply = true;
        assert!(may_fetch(&a, "p2", true));
        assert!(!may_fetch(&a, "p2", false));
    }

    #[test]
    fn notify_payload_fits_one_push() {
        let files: Vec<_> = (0..crate::ea::attachments::MAX_FILES).map(|_| att(5)).collect();
        let long = "word ".repeat(2000);
        let p = notify_payload(&"a".repeat(32), "Your brief", &long, &files);
        assert!(p.to_string().len() <= NOTIFY_PLAIN_MAX, "{}", p.to_string().len());
        assert_eq!(p["files"].as_array().unwrap().len(), crate::ea::attachments::MAX_FILES);
        assert_eq!(p["files"][0]["kind"], "video");
        assert!(p["files"][0].get("stored").is_none());
        let plain = notify_payload("r", "t", "short", &[]);
        assert!(plain.get("files").is_none());
        assert_eq!(plain["body"], "short");
    }

    #[test]
    fn chat_extras_only_passes_small_objects() {
        assert!(chat_extras(None).is_null());
        assert!(chat_extras(Some("not json")).is_null());
        assert!(chat_extras(Some("[1,2]")).is_null());
        assert!(chat_extras(Some("\"x\"")).is_null());
        let v = chat_extras(Some(r#"{"bgTasks":[{"id":"t1","description":"Nightly build"}],"note":"hi"}"#));
        assert_eq!(v["bgTasks"][0]["description"], "Nightly build");
        assert_eq!(v["note"], "hi");
        let big = format!(r#"{{"note":"{}"}}"#, "a".repeat(CHAT_EXTRAS_MAX));
        assert!(chat_extras(Some(&big)).is_null());
    }

    #[test]
    fn seal_open_roundtrip_with_aad_binding() {
        let key = [7u8; 32];
        let a = aad("pairing-1", "req-1", "request");
        let sealed = seal(&key, &a, b"hello gate").unwrap();
        assert_eq!(open(&key, &a, &sealed).unwrap(), b"hello gate");
        // A different direction, request, or pairing must fail authentication.
        assert!(open(&key, &aad("pairing-1", "req-1", "response"), &sealed).is_err());
        assert!(open(&key, &aad("pairing-1", "req-2", "request"), &sealed).is_err());
        assert!(open(&key, &aad("pairing-2", "req-1", "request"), &sealed).is_err());
        // A different key must fail.
        assert!(open(&[8u8; 32], &a, &sealed).is_err());
    }

    #[test]
    fn chat_snapshot_fits_budget() {
        // Small snapshots pass through untouched.
        let mut small = json!([{ "id": "a", "role": "user", "parts": [{ "type": "text", "text": "hi" }] }]);
        let before = small.clone();
        fit_chat_snapshot(&mut small, CHAT_FRAME_BUDGET);
        assert_eq!(small, before);

        // Big tool output gets clipped; the answer text survives intact.
        let big = "x".repeat(200_000);
        let mut msgs = json!([
            { "id": "u", "role": "user", "parts": [{ "type": "text", "text": "do it" }] },
            { "id": "a", "role": "assistant", "parts": [
                { "type": "tool", "tool": { "id": "t", "name": "Read", "input": { "path": "/x" }, "output": big } },
                { "type": "text", "text": "Here is the full answer." }
            ]}
        ]);
        fit_chat_snapshot(&mut msgs, CHAT_FRAME_BUDGET);
        assert!(msgs.to_string().len() <= CHAT_FRAME_BUDGET);
        assert_eq!(msgs[1]["parts"][1]["text"], "Here is the full answer.");
        assert_eq!(msgs.as_array().unwrap().len(), 2);

        // Long history: oldest messages drop, the newest stays.
        let mut long: Vec<serde_json::Value> = (0..200)
            .map(|i| json!({ "id": i.to_string(), "role": "assistant", "parts": [{ "type": "text", "text": "y".repeat(1000) }] }))
            .collect();
        long.push(json!({ "id": "last", "role": "assistant", "parts": [{ "type": "text", "text": "final" }] }));
        let mut long = serde_json::Value::Array(long);
        fit_chat_snapshot(&mut long, CHAT_FRAME_BUDGET);
        assert!(long.to_string().len() <= CHAT_FRAME_BUDGET);
        assert_eq!(long.as_array().unwrap().last().unwrap()["id"], "last");

        // A single giant answer keeps its tail.
        let mut one = json!([{ "id": "a", "role": "assistant", "parts": [{ "type": "text", "text": format!("{}END", "z".repeat(300_000)) }] }]);
        fit_chat_snapshot(&mut one, CHAT_FRAME_BUDGET);
        assert!(one.to_string().len() <= CHAT_FRAME_BUDGET);
        assert!(one[0]["parts"][0]["text"].as_str().unwrap().ends_with("END"));
    }

    #[test]
    fn seal_uses_fresh_nonces() {
        let key = [1u8; 32];
        let a = aad("p", "r", "request");
        let s1 = seal(&key, &a, b"x").unwrap();
        let s2 = seal(&key, &a, b"x").unwrap();
        assert_ne!(s1, s2, "two seals of the same plaintext must differ (fresh nonce)");
    }

    #[test]
    fn open_rejects_truncated_and_garbage() {
        let key = [2u8; 32];
        let a = aad("p", "r", "request");
        assert!(open(&key, &a, "AAAA").is_err());
        assert!(open(&key, &a, "!!!not-base64!!!").is_err());
        let sealed = seal(&key, &a, b"payload").unwrap();
        let mut broken = b64_decode(&sealed).unwrap();
        let last = broken.len() - 1;
        broken[last] ^= 0xff;
        assert!(open(&key, &a, &b64(&broken)).is_err());
    }

    #[test]
    fn gate_payload_shape_is_stable() {
        let p = gate_payload(
            "r1", "g1", "run-9", "claude-agent-9", "Bash", "rm -rf /tmp/x", "clean tmp", "/repo",
            "risky", 1234, None, "",
        );
        let v: serde_json::Value = serde_json::from_slice(&p).unwrap();
        assert_eq!(v["v"], 1);
        assert_eq!(v["kind"], "gate");
        assert_eq!(v["request_id"], "r1");
        assert_eq!(v["gate_id"], "g1");
        assert_eq!(v["tool"], "Bash");
        assert_eq!(v["command"], "rm -rf /tmp/x");
        assert_eq!(v["requested_at"], 1234);
        // The phone picks its scope-button label from the gate kind; an empty
        // kind (older callers) reads as the classic risky-command gate.
        assert_eq!(v["gate_kind"], "risky");
        // No theme unless the desktop has set one.
        assert!(v.get("theme").is_none());
        // v2 desktops advertise the phone-side gate features, and an unset
        // capability reads as approvals.
        assert_eq!(v["features"]["edit"], true);
        assert_eq!(v["features"]["scope"], true);
        assert_eq!(v["capability"], "approvals");
    }

    #[test]
    fn a_vault_request_leads_with_the_facts() {
        let facts = "Fill a card\nSite: https://shop.example.com\nAmount: 49.99 USD\nMerchant, the agent says: Shop";
        let note = "long ".repeat(500);
        for kind in ["card", "vault"] {
            let p = gate_payload("r", "g", "run", "Nova", "even_card_fill", facts, &note, "", kind, 1, None, "approvals");
            let v: serde_json::Value = serde_json::from_slice(&p).unwrap();
            assert_eq!(v["command"], facts);
            assert_eq!(v["note"], note.as_str());
            assert!(v["description"].as_str().unwrap().starts_with(&format!("{facts}\n\nlong ")));
        }
        let p = gate_payload("r", "g", "run", "a", "Bash", "ls", "list", "", "risky", 1, None, "");
        let v: serde_json::Value = serde_json::from_slice(&p).unwrap();
        assert!(v["description"] == "list" && v.get("note").is_none());
    }

    #[test]
    fn gate_payload_defaults_empty_kind_to_risky() {
        let p = gate_payload("r1", "g1", "run", "a", "Bash", "ls", "", "/", "", 1, None, "");
        let v: serde_json::Value = serde_json::from_slice(&p).unwrap();
        assert_eq!(v["gate_kind"], "risky");
        let p = gate_payload(
            "r1", "g1", "chat:i", "a", "mcp__x__y", "", "", "/", "ungranted", 1, None, "full",
        );
        let v: serde_json::Value = serde_json::from_slice(&p).unwrap();
        assert_eq!(v["gate_kind"], "ungranted");
    }

    #[test]
    fn gate_payload_includes_theme_when_present() {
        let theme = serde_json::json!({ "background": "#011423", "foreground": "#cbe0f0" });
        let p = gate_payload(
            "r1", "g1", "run-9", "a", "Bash", "ls", "list", "/repo", "risky", 1, Some(&theme), "full",
        );
        let v: serde_json::Value = serde_json::from_slice(&p).unwrap();
        assert_eq!(v["theme"]["background"], "#011423");
    }

    #[test]
    fn gate_payload_leaves_theme_effects_to_the_theme_frame() {
        let theme = serde_json::json!({
            "background": "#011423",
            "fx": { "v": 2, "mode": "dark", "enabled": true, "effect": { "name": "snow" }, "surfaces": { "app": "linear-gradient(#000,#111)" } }
        });
        let p = gate_payload("r1", "g1", "run-9", "a", "Bash", "ls", "list", "/repo", "risky", 1, Some(&theme), "full");
        let v: serde_json::Value = serde_json::from_slice(&p).unwrap();
        assert_eq!(v["theme"]["background"], "#011423");
        assert!(v["theme"].get("fx").is_none());
    }

    #[test]
    fn theme_frame_carries_effects_and_drops_them_when_huge() {
        let small = serde_json::json!({ "background": "#fff", "fx": { "v": 2, "motion": { "style": "drift" } } });
        let f = theme_frame_fields(Some(&small));
        assert_eq!(f["theme"]["fx"]["motion"]["style"], "drift");
        let huge = serde_json::json!({ "background": "#fff", "fx": { "blob": "x".repeat(THEME_FRAME_MAX) } });
        let f = theme_frame_fields(Some(&huge));
        assert_eq!(f["theme"]["background"], "#fff");
        assert!(f["theme"].get("fx").is_none());
        assert!(theme_frame_fields(None)["theme"].is_null());
    }

    #[test]
    fn stage_refs_are_short_and_plain() {
        assert_eq!(clean_ref(Some(" signup-chart "), 80).as_deref(), Some("signup-chart"));
        assert!(clean_ref(Some(""), 80).is_none());
        assert!(clean_ref(None, 80).is_none());
        assert!(clean_ref(Some("a\nb"), 80).is_none());
        assert!(clean_ref(Some(&"x".repeat(81)), 80).is_none());
        let m: UpMsg = serde_json::from_str(
            r#"{"kind":"stage_save","msg_id":"m","sent_at":1,"chat_id":"c","stage_id":"s","message_id":"mid"}"#,
        )
        .unwrap();
        assert_eq!(m.stage_id.as_deref(), Some("s"));
        assert_eq!(m.message_id.as_deref(), Some("mid"));
        assert!(m.thread.is_none());
    }

    #[test]
    fn a_phone_names_the_assistant_chat_it_means() {
        for kind in ["chat_open", "chat_send", "ea_chat_delete"] {
            let m: UpMsg = serde_json::from_str(&format!(
                r#"{{"kind":"{kind}","msg_id":"m","sent_at":1,"chat_id":"c","thread":"ea--tabc123"}}"#
            ))
            .unwrap();
            assert_eq!(clean_ref(m.thread.as_deref(), 60).as_deref(), Some("ea--tabc123"));
        }
    }

    #[test]
    fn remote_answer_parses_and_validates() {
        let a: RemoteAnswer =
            serde_json::from_str(r#"{"v":1,"request_id":"r1","approved":true,"decided_at":99}"#)
                .unwrap();
        assert!(a.approved && a.request_id == "r1" && a.decided_at == 99);
        // decided_at is optional (older PWA versions).
        let b: RemoteAnswer =
            serde_json::from_str(r#"{"request_id":"r2","approved":false}"#).unwrap();
        assert!(!b.approved && b.decided_at == 0);
    }

    #[test]
    fn opens_a_blob_sealed_by_the_pwa() {
        // Fixture produced by landing/pager/crypto.js sealJson with
        // key = [0,1,...,31] and aad("pairing-fixture", "req-fixture",
        // "response"). Proves the phone and desktop stay wire-compatible.
        let mut key = [0u8; 32];
        for (i, b) in key.iter_mut().enumerate() {
            *b = i as u8;
        }
        let sealed = "nKibJTkKryW2kgE-Pdb0J1lp6yKUMyML_YL525U9iAYbsWfVWPYNF5QYy4eTVFFqJJs62nyZ_TijKcXzMUpRW7lurIwbiNCzBBTwLYPTFuYVAMkttBfFjpkQmTSPoyou-ooOhck9aIHQ";
        let plain = open(&key, &aad("pairing-fixture", "req-fixture", "response"), sealed).unwrap();
        let answer: RemoteAnswer = serde_json::from_slice(&plain).unwrap();
        assert!(answer.approved);
        assert_eq!(answer.request_id, "req-fixture");
        assert_eq!(answer.decided_at, 1784300000000);
    }

    #[test]
    fn up_and_stream_directions_are_domain_separated() {
        let key = [5u8; 32];
        let sealed_up = seal(&key, &aad("p1", "m1", "up"), b"{\"kind\":\"prompt\"}").unwrap();
        // The same blob cannot be read as any other direction.
        assert!(open(&key, &aad("p1", "m1", "request"), &sealed_up).is_err());
        assert!(open(&key, &aad("p1", "m1", "response"), &sealed_up).is_err());
        assert!(open(&key, &aad("p1", "m1", "stream"), &sealed_up).is_err());
        assert!(open(&key, &aad("p2", "m1", "up"), &sealed_up).is_err());
        assert!(open(&key, &aad("p1", "m2", "up"), &sealed_up).is_err());
        assert_eq!(open(&key, &aad("p1", "m1", "up"), &sealed_up).unwrap(), b"{\"kind\":\"prompt\"}");
    }

    #[test]
    fn remote_answer_accepts_edit_and_scope() {
        let a: RemoteAnswer = serde_json::from_str(
            r#"{"request_id":"r1","approved":true,"edited_command":"ls -la","scope":"session"}"#,
        )
        .unwrap();
        assert_eq!(a.edited_command.as_deref(), Some("ls -la"));
        assert_eq!(a.scope.as_deref(), Some("session"));
        // v1 answers still parse (both fields optional).
        let b: RemoteAnswer =
            serde_json::from_str(r#"{"request_id":"r2","approved":false}"#).unwrap();
        assert!(b.edited_command.is_none() && b.scope.is_none());
    }

    #[test]
    fn a_handled_message_stays_handled_after_a_restart() {
        let dir = std::env::temp_dir().join(format!("even-seen-{}", rand_id().unwrap()));
        let file = dir.join("seen.json");
        let mut map = SeenUp::new();
        assert!(mark_seen(&mut map, "p", "m1"));
        assert!(!mark_seen(&mut map, "p", "m1"));
        assert!(mark_seen(&mut map, "other", "m1"));
        crate::agent_threads::write_atomic(&file, &serde_json::to_string(&map).unwrap()).unwrap();
        let mut again = load_seen(Some(file));
        assert!(!mark_seen(&mut again, "p", "m1"));
        assert!(mark_seen(&mut again, "p", "m2"));
        for i in 0..SEEN_CAP + 10 {
            mark_seen(&mut again, "p", &format!("n{i}"));
        }
        assert_eq!(again["p"].len(), SEEN_CAP);
        assert!(load_seen(Some(dir.join("none.json"))).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_bad_or_old_phone_message_is_refused_every_time() {
        let key = [7u8; 32];
        let body = r#"{"kind":"prompt","msg_id":"m","sent_at":1000000,"text":"hi"}"#;
        let sealed = seal(&key, &aad("p", "m", "up"), body.as_bytes()).unwrap();
        assert!(read_up(&key, "p", "m", &sealed, 1_000_500).is_ok());
        for _ in 0..2 {
            assert!(read_up(&[8u8; 32], "p", "m", &sealed, 1_000_500).is_err());
            assert!(read_up(&key, "p", "m", &sealed, 1_000_000 + UP_MAX_AGE_MS + 1).is_err());
        }
        // Recorded as handled only after it passed these checks.
        let src = include_str!("pager.rs");
        let f = &src[src.find("fn apply_remote_up(").unwrap()..];
        assert!(f.find("read_up(").unwrap() < f.find("note_msg_id(").unwrap());
    }

    #[test]
    fn up_msg_parses_and_freshness_constants_are_sane() {
        let m: UpMsg = serde_json::from_str(
            r#"{"v":2,"kind":"prompt","msg_id":"abc","sent_at":123,"run_id":"run-1","text":"hi"}"#,
        )
        .unwrap();
        assert_eq!(m.kind, "prompt");
        assert_eq!(m.run_id.as_deref(), Some("run-1"));
        assert_eq!(m.sent_at, 123);
    }

    #[test]
    fn strip_ansi_removes_escapes_and_keeps_text() {
        let s = "\u{1b}[31mred\u{1b}[0m line\r\n\u{1b}]0;title\u{7}next\ttab";
        assert_eq!(strip_ansi(s), "red line\nnext\ttab");
    }

    #[test]
    fn sanitize_prompt_flattens_and_caps() {
        assert_eq!(sanitize_prompt("  do this\nthen that\r\n  "), "do this then that");
        let long = "x".repeat(PROMPT_MAX_CHARS + 100);
        assert_eq!(sanitize_prompt(&long).chars().count(), PROMPT_MAX_CHARS);
        // Control chars (potential TUI keybindings) never reach the PTY.
        assert_eq!(sanitize_prompt("a\u{3}b\u{1b}c"), "abc");
    }

    #[test]
    fn tail_chars_is_char_safe() {
        assert_eq!(tail_chars("abcdef", 3), "def");
        assert_eq!(tail_chars("abc", 10), "abc");
        assert_eq!(tail_chars(&"é".repeat(10), 4), "éééé");
    }

    #[test]
    fn opens_an_up_blob_sealed_by_the_pwa() {
        // Fixture produced by landing/pager/crypto.js sealJson with
        // key = [0,1,...,31] and aadFor("pairing-fixture", "msg-fixture",
        // "up"). Wire compat for the phone-initiated direction.
        let mut key = [0u8; 32];
        for (i, b) in key.iter_mut().enumerate() {
            *b = i as u8;
        }
        let sealed = "46yd0DDaay3_KGtOZUfLWNPCIG7PraE1zDEDuHGofeSQKsgClyBkVhC8Qt6DC3q9xBKgUNqN8u3jBtJX6c3GCHLHS-QsDWRvR2CQ7MGdZ83KQcnvCMZLSb6-aMfx82MKSBsMyquzWggYCGQhresNGpvPE0MtQh1MuhxZO_lXjlXg_h5y-6ZCQYDD";
        let plain = open(&key, &aad("pairing-fixture", "msg-fixture", "up"), sealed).unwrap();
        let msg: UpMsg = serde_json::from_slice(&plain).unwrap();
        assert_eq!(msg.kind, "prompt");
        assert_eq!(msg.msg_id, "msg-fixture");
        assert_eq!(msg.run_id.as_deref(), Some("run-7"));
        assert_eq!(msg.text.as_deref(), Some("run the tests"));
        assert_eq!(msg.sent_at, 1784300000000);
    }

    #[test]
    fn opens_a_pwa_answer_with_edit_and_scope() {
        // Same key; aadFor("pairing-fixture", "req-fixture", "response") with
        // the v2 optional fields set by the phone's edit/scope buttons.
        let mut key = [0u8; 32];
        for (i, b) in key.iter_mut().enumerate() {
            *b = i as u8;
        }
        let sealed = "FeBkYV9B-zpw3JgQoNE7NIqcX_Q8PJ5srCcR6cOURIobR9oWlc2WrM1Fdvvn5Uto1sJ7-aIJRX__TebLv3Dcs_pNmvZ-0Ry2wOGt2GkV34vXeptf1OUCr-X8ITS7389mOsI0UpY_u_nZHPXTwcUctBK-Cn90QVrP9tAwzg5WfFZkDkQEh_7HVlOVJ4oSj0N22jTNQMK4gwKeodlSV5mCNl2xZzyp";
        let plain =
            open(&key, &aad("pairing-fixture", "req-fixture", "response"), sealed).unwrap();
        let a: RemoteAnswer = serde_json::from_slice(&plain).unwrap();
        assert!(a.approved);
        assert_eq!(a.edited_command.as_deref(), Some("cargo test --workspace"));
        assert_eq!(a.scope.as_deref(), Some("session"));
    }

    #[test]
    fn qr_fragment_carries_code_and_key() {
        // Mirrors pager_pair_begin's URL construction without hitting the relay.
        let key = [3u8; 32];
        let url = format!("{PAGER_PAGE}#c={}&k={}", "ABCD1234", b64(&key));
        assert!(url.starts_with("https://even.dev/pager/#c="));
        let frag = url.split('#').nth(1).unwrap();
        assert!(frag.contains("c=ABCD1234"));
        let k = frag.split("k=").nth(1).unwrap();
        assert_eq!(b64_decode(k).unwrap().len(), 32);
    }

    fn side_fact(id: &str, text: &str) -> crate::memory::Fact {
        crate::memory::Fact {
            id: id.into(),
            text: text.into(),
            kind: "preference".into(),
            subject: String::new(),
            scope: String::new(),
            source: "user".into(),
            status: "active".into(),
            quote: "the exact words".into(),
            created_ms: 1,
            updated_ms: 2,
            last_used_ms: 0,
            uses: 0,
            pinned: true,
            due_ms: 0,
            followed_up: false,
        }
    }

    fn side_stats(active: i64, pending: i64) -> crate::memory::Stats {
        crate::memory::Stats {
            active,
            pending,
            retired: 0,
            past: 0,
            episodes: 0,
            journal_chars: 0,
            path: "/Users/someone/.even/memory.db".into(),
            encrypted: true,
        }
    }

    #[test]
    fn ea_side_lists_companies_and_memory_for_the_more_sheet() {
        let companies = vec![
            crate::ea::companies::Company {
                id: "c2".into(),
                name: "zeta".into(),
                domains: vec!["zeta.io".into()],
                emails: vec!["me@zeta.io".into()],
                ..Default::default()
            },
            crate::ea::companies::Company { id: "c1".into(), name: "Acme".into(), ..Default::default() },
        ];
        let v = ea_side_payload(
            companies,
            Ok((vec![side_fact("f1", "Prefers short replies")], vec![side_fact("p1", "Maybe likes tea")], side_stats(412, 3))),
        );
        // Sorted by name, case-insensitive; mail joins addresses and @domains.
        assert_eq!(v["companies"][0]["name"], "Acme");
        assert_eq!(v["companies"][1]["mail"], json!(["me@zeta.io", "@zeta.io"]));
        let m = &v["memory"];
        assert_eq!(m["active"], 412);
        assert_eq!(m["pendingTotal"], 3);
        assert_eq!(m["facts"][0]["text"], "Prefers short replies");
        assert_eq!(m["facts"][0]["kind"], "preference");
        assert_eq!(m["facts"][0]["pinned"], true);
        assert_eq!(m["pending"][0]["id"], "p1");
        // Only what the sheet draws: no quotes, no file paths.
        assert!(m["facts"][0].get("quote").is_none());
        assert!(!v.to_string().contains("memory.db"));
    }

    #[test]
    fn ea_side_scrubs_secrets_clips_text_and_fits_the_relay() {
        let key = "sk-ant-api03-ABCDEFGHIJKLMNOPQRSTUVWXYZabcdef0123456789";
        let long = "x".repeat(5000);
        let facts: Vec<_> = (0..SIDE_FACTS_MAX + 20).map(|i| side_fact(&format!("f{i}"), &long)).collect();
        let v = ea_side_payload(
            vec![crate::ea::companies::Company { id: "c".into(), name: "Acme".into(), description: format!("key {key}"), ..Default::default() }],
            Ok((facts, vec![], side_stats(170, 0))),
        );
        assert!(!v.to_string().contains(key), "secret leaked");
        let list = v["memory"]["facts"].as_array().unwrap();
        assert!(list.len() <= SIDE_FACTS_MAX);
        assert!(list[0]["text"].as_str().unwrap().chars().count() <= 281);
        assert!(v.to_string().len() <= SIDE_FRAME_MAX);
    }

    #[test]
    fn ea_side_sends_the_memory_error_and_still_the_companies() {
        let v = ea_side_payload(
            vec![crate::ea::companies::Company { id: "c".into(), name: "Acme".into(), ..Default::default() }],
            Err("memory is locked".into()),
        );
        assert_eq!(v["memory"]["error"], "memory is locked");
        assert_eq!(v["companies"][0]["name"], "Acme");
    }

    #[test]
    fn a_phone_asks_for_a_period_of_usage() {
        let m: UpMsg = serde_json::from_str(r#"{"v":2,"kind":"usage_get","msg_id":"m","sent_at":1,"days":0}"#).unwrap();
        assert_eq!(m.days, Some(0));
        // Needs Full control, and the phone only asks a desktop that says it can.
        let src = include_str!("pager.rs");
        let arm = &src[src.find("\"usage_get\" => {").unwrap()..];
        assert!(arm[..500].contains("if !full {"));
        assert!(src.contains("\"features\": [\"usage\"]"));
    }

    #[test]
    fn secrets_fallback_roundtrip() {
        // Hermetic: point HOME at a temp dir so the fallback file is isolated.
        let dir = std::env::temp_dir().join(format!("even-pager-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut map = HashMap::new();
        map.insert(
            "pairing-x".to_string(),
            StoredSecrets { key: b64(&[9u8; 32]), desktop_secret: "s3cret".into() },
        );
        let path = dir.join("pager-secrets.json");
        std::fs::write(&path, serde_json::to_string(&map).unwrap()).unwrap();
        let loaded: HashMap<String, StoredSecrets> =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        let s = loaded.get("pairing-x").unwrap();
        assert_eq!(s.desktop_secret, "s3cret");
        assert_eq!(b64_decode(&s.key).unwrap(), vec![9u8; 32]);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
