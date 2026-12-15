//! Even Agent secret broker (S3) — the auth core.
//!
//! Design reviewed with Codex (docs/even-control-plane/_codex-s3.md). Decisions:
//! - PER-SECRET OS keychain entries (macOS Keychain / Windows Credential Manager /
//!   Linux Secret Service) via the cross-OS `keyring` crate, behind a swappable
//!   `KeychainStore` seam — NOT one master key + shared vault (blast radius,
//!   coarse rotation, artificial ACL boundaries). Tests use an in-memory store.
//! - Secret values live in `Zeroizing` buffers; never `Debug`/`Serialize`/`Clone`
//!   into plaintext, never logged, never put in the model/chat/general shell.
//! - `SecretRef` is parsed from the FINALIZED manifest string form
//!   `even-secret://<provider>/<name>[#<version>]` (no manifest format change).
//!   provider/name are a REQUEST; the broker derives the real storage key.
//! - A `SecretPolicy` hook runs BEFORE provider release (permissive in dev now;
//!   S4 replaces it with deny-by-default), and every op emits an `AuditEvent`
//!   (ref + scope only, never the value) to an `AuditSink` (S5 ledger later).
//! - The broker OWNS child launch: `Materialized::apply_to_child` sets the secret
//!   as an env var on the consuming MCP/tool child ONLY, never the agent pane.
//! Cross-OS: PathBuf + std::env::split_paths + keyring; no Unix-only syscalls.
#![allow(dead_code)]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};

use serde::Serialize;
use zeroize::Zeroizing;

// ---------------- errors ----------------

#[derive(Debug)]
pub enum SecretError {
    Parse(String),
    NotFound(String),
    Backend(String),
    Policy(String),
    Cli(String),
    Expired,
    Unavailable(String),
    UnknownProvider(String),
    /// The audit ledger could not durably record this release, so the secret is
    /// withheld (S5 fail-closed: no secret without a tamper-evident audit record).
    AuditUnavailable(String),
}

impl std::fmt::Display for SecretError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SecretError::Parse(s) => write!(f, "secret_ref parse: {s}"),
            SecretError::NotFound(s) => write!(f, "secret not found: {s}"),
            SecretError::Backend(s) => write!(f, "keychain backend: {s}"),
            SecretError::Policy(s) => write!(f, "policy denied: {s}"),
            SecretError::Cli(s) => write!(f, "cli broker: {s}"),
            SecretError::Expired => write!(f, "credential handle expired"),
            SecretError::Unavailable(s) => write!(f, "unavailable: {s}"),
            SecretError::UnknownProvider(s) => write!(f, "unknown secret provider: {s}"),
            SecretError::AuditUnavailable(s) => write!(f, "audit unavailable, secret withheld: {s}"),
        }
    }
}
impl std::error::Error for SecretError {}
impl From<SecretError> for String {
    fn from(e: SecretError) -> String {
        e.to_string()
    }
}

// ---------------- secret ref ----------------

/// A request for a secret. `provider`/`name` come from the manifest and are a
/// REQUEST, not authority — the broker derives the real storage key and the
/// policy engine decides release.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SecretRef {
    pub provider: String,
    pub name: String,
    pub version: Option<String>,
}

fn valid_provider(p: &str) -> bool {
    !p.is_empty()
        && p.len() <= 64
        && p.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}
fn valid_segment(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 256
        && s.chars().all(|c| !c.is_control() && c != '\\')
}

impl SecretRef {
    /// Parse `even-secret://<provider>/<name>[#<version>]`. A bare string (no
    /// scheme) is treated as a name under the default `local-keychain` provider.
    pub fn parse(s: &str) -> Result<SecretRef, SecretError> {
        let s = s.trim();
        if s.is_empty() {
            return Err(SecretError::Parse("empty secret_ref".into()));
        }
        if let Some(rest) = s.strip_prefix("even-secret://") {
            let (path, version) = match rest.split_once('#') {
                Some((p, v)) => (p, Some(v.to_string())),
                None => (rest, None),
            };
            let (provider, name) = path
                .split_once('/')
                .ok_or_else(|| SecretError::Parse("missing name after provider".into()))?;
            if !valid_provider(provider) {
                return Err(SecretError::Parse(format!("bad provider '{provider}'")));
            }
            if !valid_segment(name) {
                return Err(SecretError::Parse("bad secret name".into()));
            }
            if let Some(v) = &version {
                if !valid_segment(v) {
                    return Err(SecretError::Parse("bad version".into()));
                }
            }
            Ok(SecretRef { provider: provider.to_string(), name: name.to_string(), version })
        } else {
            if !valid_segment(s) {
                return Err(SecretError::Parse("bad secret name".into()));
            }
            Ok(SecretRef { provider: "local-keychain".into(), name: s.to_string(), version: None })
        }
    }

    pub fn to_uri(&self) -> String {
        match &self.version {
            Some(v) => format!("even-secret://{}/{}#{}", self.provider, self.name, v),
            None => format!("even-secret://{}/{}", self.provider, self.name),
        }
    }

    /// The per-secret OS keychain entry key: one entry per (provider, name, version).
    fn keychain_key(&self) -> (String, String) {
        let service = format!("even-agent-secret.{}", self.provider);
        let account = match &self.version {
            Some(v) => format!("{}@{}", self.name, v),
            None => self.name.clone(),
        };
        (service, account)
    }
}

// ---------------- requests / handles / materialized ----------------

/// Who/what is asking and why. subject/package/workspace/purpose feed POLICY and
/// AUDIT; they are NOT part of the storage key (which is per-secret).
#[derive(Clone, Debug)]
pub struct ResolveRequest {
    pub secret_ref: SecretRef,
    pub subject: String,
    pub package: String,
    pub workspace: String,
    pub purpose: String,
}

/// A resolved-but-not-materialized credential. Never contains the raw secret.
#[derive(Clone, Debug)]
pub struct CredentialHandle {
    pub id: String,
    pub provider: String,
    pub secret_ref: SecretRef,
    pub subject: String,
    pub package: String,
    pub workspace: String,
    pub purpose: String,
    pub expires_at_unix: i64,
}

#[derive(Clone, Debug)]
pub enum MaterializeFormat {
    Env { name: String },
    Stdin,
    Token,
}

pub struct MaterializeRequest {
    pub handle: CredentialHandle,
    pub consumer: String,
    pub ttl_seconds: i64,
    pub format: MaterializeFormat,
    pub now_unix: i64,
}

enum Delivery {
    Env { name: String, value: Zeroizing<Vec<u8>> },
    Stdin { value: Zeroizing<Vec<u8>> },
    Token { value: Zeroizing<Vec<u8>> },
}

/// A short-lived materialized secret. The value lives in a zeroizing buffer and
/// is never serialized, cloned, or printed. Only the broker-owned launcher reads
/// it — via `apply_to_child` (env) or `secret_bytes` (stdin/token).
pub struct Materialized {
    pub lease_id: String,
    pub expires_at_unix: i64,
    delivery: Delivery,
}

impl std::fmt::Debug for Materialized {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let fmt = match &self.delivery {
            Delivery::Env { name, .. } => format!("env:{name}"),
            Delivery::Stdin { .. } => "stdin".into(),
            Delivery::Token { .. } => "token".into(),
        };
        f.debug_struct("Materialized")
            .field("lease_id", &self.lease_id)
            .field("expires_at_unix", &self.expires_at_unix)
            .field("format", &fmt)
            .field("value", &"<redacted>")
            .finish()
    }
}

impl Materialized {
    /// Inject the secret into a SPECIFIC child process (env format only). Set on
    /// the consuming MCP/tool child Command, NEVER the agent pane. The launcher
    /// is responsible for `env_clear` + minimal inherited env around this.
    pub fn apply_to_child(&self, cmd: &mut Command) -> Result<(), SecretError> {
        match &self.delivery {
            Delivery::Env { name, value } => {
                let s = std::str::from_utf8(value)
                    .map_err(|_| SecretError::Unavailable("secret is not valid UTF-8 for env".into()))?;
                cmd.env(name, s);
                Ok(())
            }
            _ => Err(SecretError::Unavailable("materialized format is not env".into())),
        }
    }

    /// Raw bytes for stdin/token consumers (broker-owned launcher only).
    pub fn secret_bytes(&self) -> &[u8] {
        match &self.delivery {
            Delivery::Env { value, .. } | Delivery::Stdin { value } | Delivery::Token { value } => value,
        }
    }

    pub fn is_expired(&self, now_unix: i64) -> bool {
        now_unix >= self.expires_at_unix
    }
}

fn rand_hex(n: usize) -> String {
    let mut b = vec![0u8; n];
    let _ = getrandom::getrandom(&mut b);
    hex::encode(b)
}

/// TTL clamp: never exceed the provider max; 0/negative requests fall to default.
fn clamp_ttl(requested: i64, provider_max: i64, default: i64) -> i64 {
    let want = if requested <= 0 { default } else { requested };
    want.min(provider_max).max(1)
}

fn build_delivery(format: &MaterializeFormat, value: Zeroizing<Vec<u8>>) -> Delivery {
    match format {
        MaterializeFormat::Env { name } => Delivery::Env { name: name.clone(), value },
        MaterializeFormat::Stdin => Delivery::Stdin { value },
        MaterializeFormat::Token => Delivery::Token { value },
    }
}

// ---------------- keychain store seam ----------------

pub trait KeychainStore: Send + Sync {
    fn set(&self, service: &str, account: &str, secret: &[u8]) -> Result<(), SecretError>;
    fn get(&self, service: &str, account: &str) -> Result<Zeroizing<Vec<u8>>, SecretError>;
    fn delete(&self, service: &str, account: &str) -> Result<(), SecretError>;
    fn exists(&self, service: &str, account: &str) -> bool {
        self.get(service, account).is_ok()
    }
}

/// Real OS keychain via the cross-OS `keyring` crate (macOS Keychain / Windows
/// Credential Manager / Linux Secret Service). Per-secret entries.
pub struct OsKeychain;

impl KeychainStore for OsKeychain {
    fn set(&self, service: &str, account: &str, secret: &[u8]) -> Result<(), SecretError> {
        let e = keyring::Entry::new(service, account).map_err(|e| SecretError::Backend(e.to_string()))?;
        e.set_secret(secret).map_err(|e| SecretError::Backend(e.to_string()))
    }
    fn get(&self, service: &str, account: &str) -> Result<Zeroizing<Vec<u8>>, SecretError> {
        let e = keyring::Entry::new(service, account).map_err(|e| SecretError::Backend(e.to_string()))?;
        match e.get_secret() {
            Ok(b) => Ok(Zeroizing::new(b)),
            Err(keyring::Error::NoEntry) => Err(SecretError::NotFound(format!("{service}/{account}"))),
            Err(e) => Err(SecretError::Backend(e.to_string())),
        }
    }
    fn delete(&self, service: &str, account: &str) -> Result<(), SecretError> {
        let e = keyring::Entry::new(service, account).map_err(|e| SecretError::Backend(e.to_string()))?;
        match e.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()), // idempotent
            Err(e) => Err(SecretError::Backend(e.to_string())),
        }
    }
}

/// In-memory store for hermetic tests (never touches the real OS keychain).
#[derive(Default)]
pub struct MemKeychain {
    map: Mutex<HashMap<(String, String), Vec<u8>>>,
}
impl KeychainStore for MemKeychain {
    fn set(&self, service: &str, account: &str, secret: &[u8]) -> Result<(), SecretError> {
        self.map.lock().unwrap().insert((service.into(), account.into()), secret.to_vec());
        Ok(())
    }
    fn get(&self, service: &str, account: &str) -> Result<Zeroizing<Vec<u8>>, SecretError> {
        self.map
            .lock()
            .unwrap()
            .get(&(service.into(), account.into()))
            .map(|v| Zeroizing::new(v.clone()))
            .ok_or_else(|| SecretError::NotFound(format!("{service}/{account}")))
    }
    fn delete(&self, service: &str, account: &str) -> Result<(), SecretError> {
        self.map.lock().unwrap().remove(&(service.into(), account.into()));
        Ok(())
    }
}

// ---------------- provider trait ----------------

pub trait SecretProvider: Send + Sync {
    fn id(&self) -> &str;
    fn resolve(&self, req: &ResolveRequest, now_unix: i64) -> Result<CredentialHandle, SecretError>;
    fn materialize(&self, req: &MaterializeRequest) -> Result<Materialized, SecretError>;
    fn revoke(&self, handle: &CredentialHandle) -> Result<(), SecretError>;
    fn rotate(&self, secret_ref: &SecretRef) -> Result<(), SecretError>;
}

// ---------------- local keychain provider ----------------

pub struct LocalKeychainProvider<S: KeychainStore> {
    store: S,
    max_ttl: i64,
    default_ttl: i64,
}

impl<S: KeychainStore> LocalKeychainProvider<S> {
    pub fn new(store: S) -> Self {
        Self { store, max_ttl: 3600, default_ttl: 900 }
    }
    /// Store (or replace) a pasted secret. Caller passes the raw bytes; they are
    /// written straight to the OS keychain and never logged.
    pub fn store(&self, secret_ref: &SecretRef, value: &[u8]) -> Result<(), SecretError> {
        let (svc, acc) = secret_ref.keychain_key();
        self.store.set(&svc, &acc, value)
    }
    pub fn delete(&self, secret_ref: &SecretRef) -> Result<(), SecretError> {
        let (svc, acc) = secret_ref.keychain_key();
        self.store.delete(&svc, &acc)
    }
    pub fn exists(&self, secret_ref: &SecretRef) -> bool {
        let (svc, acc) = secret_ref.keychain_key();
        self.store.exists(&svc, &acc)
    }
}

impl<S: KeychainStore> SecretProvider for LocalKeychainProvider<S> {
    fn id(&self) -> &str {
        "local-keychain"
    }
    fn resolve(&self, req: &ResolveRequest, now_unix: i64) -> Result<CredentialHandle, SecretError> {
        let (svc, acc) = req.secret_ref.keychain_key();
        if !self.store.exists(&svc, &acc) {
            return Err(SecretError::NotFound(req.secret_ref.to_uri()));
        }
        Ok(CredentialHandle {
            id: rand_hex(16),
            provider: self.id().into(),
            secret_ref: req.secret_ref.clone(),
            subject: req.subject.clone(),
            package: req.package.clone(),
            workspace: req.workspace.clone(),
            purpose: req.purpose.clone(),
            expires_at_unix: now_unix + self.max_ttl,
        })
    }
    fn materialize(&self, req: &MaterializeRequest) -> Result<Materialized, SecretError> {
        if req.now_unix >= req.handle.expires_at_unix {
            return Err(SecretError::Expired);
        }
        let (svc, acc) = req.handle.secret_ref.keychain_key();
        let value = self.store.get(&svc, &acc)?;
        let ttl = clamp_ttl(req.ttl_seconds, self.max_ttl, self.default_ttl);
        Ok(Materialized {
            lease_id: rand_hex(12),
            expires_at_unix: req.now_unix + ttl,
            delivery: build_delivery(&req.format, value),
        })
    }
    fn revoke(&self, _handle: &CredentialHandle) -> Result<(), SecretError> {
        // Leases are ephemeral (no persistent lease store yet); nothing to revoke
        // beyond letting the materialized buffer drop. Deleting the secret is a
        // separate explicit operation (`delete`).
        Ok(())
    }
    fn rotate(&self, _secret_ref: &SecretRef) -> Result<(), SecretError> {
        Err(SecretError::Unavailable(
            "rotate is not supported for pasted local-keychain secrets; re-store the value".into(),
        ))
    }
}

// ---------------- CLI / OAuth broker provider ----------------

/// An allowlisted runtime token command (e.g. `gh auth token`). Stores nothing;
/// runs a fixed absolute program with fixed args, no shell.
#[derive(Clone)]
pub struct CliCommandSpec {
    pub name: String,
    pub program: String,
    pub args: Vec<String>,
    pub max_ttl: i64,
    pub default_ttl: i64,
}

pub struct CliBrokerProvider {
    commands: HashMap<String, CliCommandSpec>,
}

impl CliBrokerProvider {
    pub fn new(specs: Vec<CliCommandSpec>) -> Self {
        Self { commands: specs.into_iter().map(|s| (s.name.clone(), s)).collect() }
    }
    /// Default allowlist: GitHub via `gh auth token` (nothing stored).
    pub fn default_allowlist() -> Self {
        Self::new(vec![CliCommandSpec {
            name: "github".into(),
            program: "gh".into(),
            args: vec!["auth".into(), "token".into()],
            max_ttl: 1800,
            default_ttl: 600,
        }])
    }
    fn spec(&self, name: &str) -> Result<&CliCommandSpec, SecretError> {
        self.commands
            .get(name)
            .ok_or_else(|| SecretError::NotFound(format!("cli:{name} not in allowlist")))
    }
}

/// Resolve a program to an absolute path (no shell). Cross-OS: searches PATH and
/// appends `.exe` on Windows. Absolute inputs are used as-is if they exist.
fn resolve_program(program: &str) -> Option<PathBuf> {
    let p = Path::new(program);
    if p.is_absolute() {
        return p.is_file().then(|| p.to_path_buf());
    }
    let path = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path) {
        let cand = dir.join(program);
        if cand.is_file() {
            return Some(cand);
        }
        #[cfg(windows)]
        {
            let exe = dir.join(format!("{program}.exe"));
            if exe.is_file() {
                return Some(exe);
            }
        }
    }
    None
}

impl SecretProvider for CliBrokerProvider {
    fn id(&self) -> &str {
        "cli"
    }
    fn resolve(&self, req: &ResolveRequest, now_unix: i64) -> Result<CredentialHandle, SecretError> {
        let spec = self.spec(&req.secret_ref.name)?;
        Ok(CredentialHandle {
            id: rand_hex(16),
            provider: self.id().into(),
            secret_ref: req.secret_ref.clone(),
            subject: req.subject.clone(),
            package: req.package.clone(),
            workspace: req.workspace.clone(),
            purpose: req.purpose.clone(),
            expires_at_unix: now_unix + spec.max_ttl,
        })
    }
    fn materialize(&self, req: &MaterializeRequest) -> Result<Materialized, SecretError> {
        let spec = self.spec(&req.handle.secret_ref.name)?;
        let program = resolve_program(&spec.program)
            .ok_or_else(|| SecretError::Cli(format!("program '{}' not found on PATH", spec.program)))?;
        // No shell; fixed args; bounded output; no inherited secret env.
        let out = crate::proc::command(&program)
            .args(&spec.args)
            .output()
            .map_err(|e| SecretError::Cli(format!("run {}: {e}", spec.program)))?;
        if !out.status.success() {
            return Err(SecretError::Cli(format!("{} exited non-zero", spec.program)));
        }
        let mut bytes = out.stdout;
        bytes.truncate(8192); // bound
        // Trim trailing whitespace/newline that CLIs append.
        while matches!(bytes.last(), Some(b'\n' | b'\r' | b' ' | b'\t')) {
            bytes.pop();
        }
        if bytes.is_empty() {
            return Err(SecretError::Cli(format!("{} produced no token", spec.program)));
        }
        let ttl = clamp_ttl(req.ttl_seconds, spec.max_ttl, spec.default_ttl);
        Ok(Materialized {
            lease_id: rand_hex(12),
            expires_at_unix: req.now_unix + ttl,
            delivery: build_delivery(&req.format, Zeroizing::new(bytes)),
        })
    }
    fn revoke(&self, _handle: &CredentialHandle) -> Result<(), SecretError> {
        Ok(()) // nothing stored
    }
    fn rotate(&self, _secret_ref: &SecretRef) -> Result<(), SecretError> {
        Err(SecretError::Unavailable("rotate is managed by the external CLI/OAuth provider".into()))
    }
}

// ---------------- policy hook (S4 replaces with deny-by-default) ----------------

pub trait SecretPolicy: Send + Sync {
    fn check(&self, req: &ResolveRequest) -> Result<(), SecretError>;
}

/// Dev default: allow + rely on audit. S4 replaces this with a deny-by-default
/// engine bound to package signatures and capability grants.
pub struct PermissiveDevPolicy;
impl SecretPolicy for PermissiveDevPolicy {
    fn check(&self, _req: &ResolveRequest) -> Result<(), SecretError> {
        Ok(())
    }
}

// ---------------- audit (S5 ledger later) ----------------

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum AuditAction {
    Resolve,
    Materialize,
    Revoke,
    Rotate,
    Store,
    Delete,
}

#[derive(Clone, Debug, Serialize)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum AuditDecision {
    Allowed,
    Denied { reason: String },
    Error { reason: String },
}

#[derive(Clone, Debug, Serialize)]
pub struct AuditEvent {
    pub ts_unix: i64,
    pub actor: String,
    pub package: String,
    pub workspace: String,
    pub secret_ref: String,
    pub consumer: Option<String>,
    pub purpose: String,
    pub action: AuditAction,
    pub decision: AuditDecision,
}

pub trait AuditSink: Send + Sync {
    fn record(&self, event: AuditEvent);
    /// Durable, FALLIBLE record for security-critical paths (secret release / MCP
    /// launch). Default is best-effort (delegates to `record`) so in-memory/test sinks
    /// stay fail-open; the file-backed ledger overrides this to FAIL CLOSED — if the
    /// tamper-evident append fails, the secret is withheld.
    fn record_required(&self, event: AuditEvent) -> Result<(), SecretError> {
        self.record(event);
        Ok(())
    }
}

/// In-memory sink (the S5 tamper-evident ledger replaces this). Holds the most
/// recent events for inspection; never stores secret values.
#[derive(Default)]
pub struct MemAuditSink {
    events: Mutex<Vec<AuditEvent>>,
}
impl MemAuditSink {
    pub fn events(&self) -> Vec<AuditEvent> {
        self.events.lock().unwrap().clone()
    }
}
impl AuditSink for MemAuditSink {
    fn record(&self, event: AuditEvent) {
        let mut v = self.events.lock().unwrap();
        v.push(event);
        let len = v.len();
        if len > 2000 {
            v.drain(0..len - 2000);
        }
    }
}

// ---------------- broker ----------------

pub struct SecretBroker {
    providers: HashMap<String, Box<dyn SecretProvider>>,
    policy: Box<dyn SecretPolicy>,
    audit: Box<dyn AuditSink>,
}

impl SecretBroker {
    pub fn new(
        providers: Vec<Box<dyn SecretProvider>>,
        policy: Box<dyn SecretPolicy>,
        audit: Box<dyn AuditSink>,
    ) -> Self {
        Self {
            providers: providers.into_iter().map(|p| (p.id().to_string(), p)).collect(),
            policy,
            audit,
        }
    }

    fn provider(&self, id: &str) -> Result<&dyn SecretProvider, SecretError> {
        self.providers
            .get(id)
            .map(|b| b.as_ref())
            .ok_or_else(|| SecretError::UnknownProvider(id.to_string()))
    }

    fn emit(&self, req: &ResolveRequest, consumer: Option<&str>, action: AuditAction, decision: AuditDecision, now: i64) {
        self.audit.record(AuditEvent {
            ts_unix: now,
            actor: req.subject.clone(),
            package: req.package.clone(),
            workspace: req.workspace.clone(),
            secret_ref: req.secret_ref.to_uri(),
            consumer: consumer.map(|s| s.to_string()),
            purpose: req.purpose.clone(),
            action,
            decision,
        });
    }

    /// Resolve a secret. Policy runs BEFORE the provider; every outcome is audited.
    pub fn resolve(&self, req: ResolveRequest, now_unix: i64) -> Result<CredentialHandle, SecretError> {
        if let Err(e) = self.policy.check(&req) {
            self.emit(&req, None, AuditAction::Resolve, AuditDecision::Denied { reason: e.to_string() }, now_unix);
            return Err(e);
        }
        let provider = match self.provider(&req.secret_ref.provider) {
            Ok(p) => p,
            Err(e) => {
                self.emit(&req, None, AuditAction::Resolve, AuditDecision::Error { reason: e.to_string() }, now_unix);
                return Err(e);
            }
        };
        match provider.resolve(&req, now_unix) {
            Ok(h) => {
                self.emit(&req, None, AuditAction::Resolve, AuditDecision::Allowed, now_unix);
                Ok(h)
            }
            Err(e) => {
                self.emit(&req, None, AuditAction::Resolve, AuditDecision::Error { reason: e.to_string() }, now_unix);
                Err(e)
            }
        }
    }

    /// Materialize a resolved handle into a short-lived secret for one consumer.
    pub fn materialize(&self, req: MaterializeRequest) -> Result<Materialized, SecretError> {
        let h = &req.handle;
        let rr = ResolveRequest {
            secret_ref: h.secret_ref.clone(),
            subject: h.subject.clone(),
            package: h.package.clone(),
            workspace: h.workspace.clone(),
            purpose: h.purpose.clone(),
        };
        let provider = match self.provider(&h.provider) {
            Ok(p) => p,
            Err(e) => {
                self.emit(&rr, Some(&req.consumer), AuditAction::Materialize, AuditDecision::Error { reason: e.to_string() }, req.now_unix);
                return Err(e);
            }
        };
        let consumer = req.consumer.clone();
        let now = req.now_unix;
        match provider.materialize(&req) {
            Ok(m) => {
                // FAIL CLOSED: durably record the release BEFORE handing out the secret.
                // If the tamper-evident append fails, withhold the secret (m drops here,
                // and Materialized zeroizes its buffer on drop).
                let ev = AuditEvent {
                    ts_unix: now,
                    actor: rr.subject.clone(),
                    package: rr.package.clone(),
                    workspace: rr.workspace.clone(),
                    secret_ref: rr.secret_ref.to_uri(),
                    consumer: Some(consumer.clone()),
                    purpose: rr.purpose.clone(),
                    action: AuditAction::Materialize,
                    decision: AuditDecision::Allowed,
                };
                self.audit.record_required(ev)?;
                Ok(m)
            }
            Err(e) => {
                self.emit(&rr, Some(&consumer), AuditAction::Materialize, AuditDecision::Error { reason: e.to_string() }, now);
                Err(e)
            }
        }
    }

    pub fn audit_sink(&self) -> &dyn AuditSink {
        self.audit.as_ref()
    }
}

// ---------------- process-wide broker singleton ----------------

static BROKER: OnceLock<SecretBroker> = OnceLock::new();

/// The process-wide secret broker (local keychain + CLI/OAuth providers).
pub fn broker() -> &'static SecretBroker {
    BROKER.get_or_init(|| {
        SecretBroker::new(
            vec![
                Box::new(LocalKeychainProvider::new(OsKeychain)),
                Box::new(CliBrokerProvider::default_allowlist()),
            ],
            // Deny-by-default (S4): a package may only resolve secrets it DECLARED in
            // its manifest secrets_required. PermissiveDevPolicy remains for unit tests
            // that construct their own broker, but the process-wide broker is gated.
            Box::new(crate::even_agents::policy::CapabilitySecretPolicy),
            // S5: every secret op is recorded to the tamper-evident hash-chained ledger,
            // and materialize() FAILS CLOSED if the durable append fails.
            Box::new(crate::even_agents::audit::FileLedgerSink),
        )
    })
}

/// The live local-keychain provider (for set/delete commands).
fn local_provider() -> LocalKeychainProvider<OsKeychain> {
    LocalKeychainProvider::new(OsKeychain)
}

/// Read a local-keychain secret VALUE in-process, for a caller that is about to
/// hand it straight to something that can only take a literal (today: writing an
/// MCP `Authorization` header into an agent's own config file, which is why the
/// value must be re-derived at write time rather than stored by Even).
///
/// NOT a Tauri command and never will be: no secret value crosses the IPC
/// boundary outward. The release is recorded on the audit ledger like any other
/// materialize. The returned buffer zeroizes on drop — do not persist it beyond
/// the write it was requested for.
pub fn local_secret_read(secret_ref: &str) -> Result<Zeroizing<String>, String> {
    let sref = SecretRef::parse(secret_ref)?;
    if sref.provider != "local-keychain" {
        return Err(format!(
            "provider '{}' cannot be read here; only local-keychain secrets can",
            sref.provider
        ));
    }
    let (svc, acc) = sref.keychain_key();
    let bytes = OsKeychain.get(&svc, &acc)?;
    let s = std::str::from_utf8(&bytes)
        .map_err(|_| SecretError::Unavailable("secret is not valid UTF-8".into()))?
        .to_string();
    broker().audit.record(AuditEvent {
        ts_unix: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0),
        actor: "even".into(),
        package: String::new(),
        workspace: String::new(),
        secret_ref: sref.to_uri(),
        consumer: Some("agent-config-write".into()),
        purpose: "mcp_header".into(),
        action: AuditAction::Materialize,
        decision: AuditDecision::Allowed,
    });
    Ok(Zeroizing::new(s))
}

// ---------------- Tauri commands (no secret VALUES cross the boundary out) ----------------

/// Store a pasted secret into the OS keychain under a `secret_ref`. The value is
/// written straight to the keychain and never logged. Only the local-keychain
/// provider supports storing.
#[tauri::command]
pub fn even_secret_set(
    provider: Option<String>,
    name: String,
    version: Option<String>,
    value: String,
    now_unix: i64,
) -> Result<(), String> {
    let provider = provider.unwrap_or_else(|| "local-keychain".into());
    if provider != "local-keychain" {
        return Err(format!("provider '{provider}' does not support storing values"));
    }
    if !valid_provider(&provider) || !valid_segment(&name) {
        return Err("invalid provider or name".into());
    }
    if let Some(v) = &version {
        if !valid_segment(v) {
            return Err("invalid version".into());
        }
    }
    let sref = SecretRef { provider, name, version };
    let secret = Zeroizing::new(value.into_bytes());
    local_provider().store(&sref, &secret)?;
    broker().audit.record(AuditEvent {
        ts_unix: now_unix,
        actor: "user".into(),
        package: String::new(),
        workspace: String::new(),
        secret_ref: sref.to_uri(),
        consumer: None,
        purpose: "store".into(),
        action: AuditAction::Store,
        decision: AuditDecision::Allowed,
    });
    Ok(())
}

/// Store a pasted secret by its `secret_ref` (e.g. the manifest's
/// even-secret://local-keychain/<name>). Convenience over even_secret_set for the
/// per-agent secrets panel, which works in terms of refs. local-keychain only.
#[tauri::command]
pub fn even_secret_set_ref(secret_ref: String, value: String, now_unix: i64) -> Result<(), String> {
    let sref = SecretRef::parse(&secret_ref)?;
    if sref.provider != "local-keychain" {
        return Err(format!("provider '{}' does not support storing a value here", sref.provider));
    }
    let secret = Zeroizing::new(value.into_bytes());
    local_provider().store(&sref, &secret)?;
    broker().audit.record(AuditEvent {
        ts_unix: now_unix,
        actor: "user".into(),
        package: String::new(),
        workspace: String::new(),
        secret_ref: sref.to_uri(),
        consumer: None,
        purpose: "store".into(),
        action: AuditAction::Store,
        decision: AuditDecision::Allowed,
    });
    Ok(())
}

/// Whether a secret_ref currently resolves (exists). Returns a boolean only —
/// never the value.
#[tauri::command(async)]
pub fn even_secret_status(secret_ref: String) -> Result<bool, String> {
    let sref = SecretRef::parse(&secret_ref)?;
    match sref.provider.as_str() {
        "local-keychain" => Ok(local_provider().exists(&sref)),
        "cli" => Ok(CliBrokerProvider::default_allowlist().spec(&sref.name).is_ok()),
        other => Err(format!("unknown provider '{other}'")),
    }
}

/// Delete a stored secret (local-keychain). Idempotent.
#[tauri::command]
pub fn even_secret_delete(secret_ref: String, now_unix: i64) -> Result<(), String> {
    let sref = SecretRef::parse(&secret_ref)?;
    if sref.provider != "local-keychain" {
        return Err(format!("provider '{}' does not support delete", sref.provider));
    }
    local_provider().delete(&sref)?;
    broker().audit.record(AuditEvent {
        ts_unix: now_unix,
        actor: "user".into(),
        package: String::new(),
        workspace: String::new(),
        secret_ref: sref.to_uri(),
        consumer: None,
        purpose: "delete".into(),
        action: AuditAction::Delete,
        decision: AuditDecision::Allowed,
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    impl AuditSink for Arc<MemAuditSink> {
        fn record(&self, event: AuditEvent) {
            (**self).record(event);
        }
    }

    fn rr(uri: &str) -> ResolveRequest {
        ResolveRequest {
            secret_ref: SecretRef::parse(uri).unwrap(),
            subject: "user".into(),
            package: "acme/x".into(),
            workspace: "ws1".into(),
            purpose: "test".into(),
        }
    }

    #[test]
    fn secret_ref_parses_uri_and_bare() {
        let a = SecretRef::parse("even-secret://local-keychain/github/pat#v2").unwrap();
        assert_eq!(a.provider, "local-keychain");
        assert_eq!(a.name, "github/pat");
        assert_eq!(a.version.as_deref(), Some("v2"));
        assert_eq!(a.to_uri(), "even-secret://local-keychain/github/pat#v2");

        let b = SecretRef::parse("MY_TOKEN").unwrap();
        assert_eq!(b.provider, "local-keychain");
        assert_eq!(b.name, "MY_TOKEN");
        assert!(b.version.is_none());
    }

    #[test]
    fn secret_ref_rejects_bad() {
        assert!(SecretRef::parse("").is_err());
        assert!(SecretRef::parse("even-secret://Bad Provider/x").is_err());
        assert!(SecretRef::parse("even-secret://ok/").is_err());
        assert!(SecretRef::parse("even-secret://ok").is_err()); // no name
    }

    #[test]
    fn keychain_key_is_per_secret() {
        let a = SecretRef::parse("even-secret://local-keychain/github/pat").unwrap();
        let b = SecretRef::parse("even-secret://local-keychain/github/pat#v2").unwrap();
        assert_ne!(a.keychain_key(), b.keychain_key());
        assert_eq!(a.keychain_key().0, "even-agent-secret.local-keychain");
    }

    #[test]
    fn clamp_ttl_bounds() {
        assert_eq!(clamp_ttl(0, 3600, 900), 900); // default when unset
        assert_eq!(clamp_ttl(10_000, 3600, 900), 3600); // capped at max
        assert_eq!(clamp_ttl(120, 3600, 900), 120); // honored when in range
        assert_eq!(clamp_ttl(-5, 3600, 900), 900);
    }

    #[test]
    fn local_provider_store_resolve_materialize() {
        let p = LocalKeychainProvider::new(MemKeychain::default());
        let sref = SecretRef::parse("even-secret://local-keychain/github/pat").unwrap();
        // not found before store
        let req = rr("even-secret://local-keychain/github/pat");
        assert!(p.resolve(&req, 1000).is_err());
        p.store(&sref, b"ghp_supersecret").unwrap();
        let handle = p.resolve(&req, 1000).unwrap();
        assert_eq!(handle.provider, "local-keychain");
        let m = p
            .materialize(&MaterializeRequest {
                handle,
                consumer: "github-mcp".into(),
                ttl_seconds: 300,
                format: MaterializeFormat::Env { name: "GITHUB_TOKEN".into() },
                now_unix: 1000,
            })
            .unwrap();
        assert_eq!(m.secret_bytes(), b"ghp_supersecret");
        assert_eq!(m.expires_at_unix, 1300);
        // delete -> gone
        p.delete(&sref).unwrap();
        assert!(!p.exists(&sref));
    }

    #[test]
    fn materialize_debug_redacts_value() {
        let p = LocalKeychainProvider::new(MemKeychain::default());
        let sref = SecretRef::parse("TOK").unwrap();
        p.store(&sref, b"ghp_supersecret").unwrap();
        let h = p.resolve(&rr("TOK"), 1000).unwrap();
        let m = p
            .materialize(&MaterializeRequest {
                handle: h,
                consumer: "c".into(),
                ttl_seconds: 60,
                format: MaterializeFormat::Token,
                now_unix: 1000,
            })
            .unwrap();
        let dbg = format!("{m:?}");
        assert!(!dbg.contains("supersecret"), "Debug leaked the secret: {dbg}");
        assert!(dbg.contains("<redacted>"));
    }

    #[test]
    fn expired_handle_refuses_materialize() {
        let p = LocalKeychainProvider::new(MemKeychain::default());
        let sref = SecretRef::parse("TOK").unwrap();
        p.store(&sref, b"x").unwrap();
        let h = p.resolve(&rr("TOK"), 1000).unwrap(); // expires at 1000+3600
        let err = p.materialize(&MaterializeRequest {
            handle: h,
            consumer: "c".into(),
            ttl_seconds: 60,
            format: MaterializeFormat::Token,
            now_unix: 99_999,
        });
        assert!(matches!(err, Err(SecretError::Expired)));
    }

    #[test]
    fn broker_policy_denies_and_audits() {
        struct DenyAll;
        impl SecretPolicy for DenyAll {
            fn check(&self, _req: &ResolveRequest) -> Result<(), SecretError> {
                Err(SecretError::Policy("blocked".into()))
            }
        }
        let broker = SecretBroker::new(
            vec![Box::new(LocalKeychainProvider::new(MemKeychain::default()))],
            Box::new(DenyAll),
            Box::new(MemAuditSink::default()),
        );
        let res = broker.resolve(rr("even-secret://local-keychain/x"), 1000);
        assert!(matches!(res, Err(SecretError::Policy(_))));
    }

    #[test]
    fn broker_resolve_audits_allowed() {
        // A shared sink so the test can read events after the broker owns its Box.
        let sink = Arc::new(MemAuditSink::default());
        let p = LocalKeychainProvider::new(MemKeychain::default());
        p.store(&SecretRef::parse("even-secret://local-keychain/x").unwrap(), b"v").unwrap();
        let broker = SecretBroker::new(
            vec![Box::new(p)],
            Box::new(PermissiveDevPolicy),
            Box::new(sink.clone()),
        );
        broker.resolve(rr("even-secret://local-keychain/x"), 1234).unwrap();
        let events = sink.events();
        assert_eq!(events.len(), 1);
        assert!(matches!(events[0].action, AuditAction::Resolve));
        assert!(matches!(events[0].decision, AuditDecision::Allowed));
        assert_eq!(events[0].ts_unix, 1234);
        // audit records the ref, not a value
        assert_eq!(events[0].secret_ref, "even-secret://local-keychain/x");
    }

    #[test]
    fn materialize_fails_closed_when_audit_unavailable() {
        // S5 fail-closed: if the tamper-evident audit cannot record the release, the
        // broker must withhold the secret.
        struct FailAudit;
        impl AuditSink for FailAudit {
            fn record(&self, _e: AuditEvent) {}
            fn record_required(&self, _e: AuditEvent) -> Result<(), SecretError> {
                Err(SecretError::AuditUnavailable("ledger down".into()))
            }
        }
        let p = LocalKeychainProvider::new(MemKeychain::default());
        p.store(&SecretRef::parse("even-secret://local-keychain/x").unwrap(), b"v").unwrap();
        let broker = SecretBroker::new(vec![Box::new(p)], Box::new(PermissiveDevPolicy), Box::new(FailAudit));
        let handle = broker.resolve(rr("even-secret://local-keychain/x"), 1000).unwrap();
        let res = broker.materialize(MaterializeRequest {
            handle,
            consumer: "c".into(),
            ttl_seconds: 0,
            format: MaterializeFormat::Token,
            now_unix: 1000,
        });
        assert!(matches!(res, Err(SecretError::AuditUnavailable(_))), "must fail closed, got {res:?}");
    }

    #[test]
    fn cli_provider_allowlist_miss() {
        let cli = CliBrokerProvider::default_allowlist();
        let req = rr("even-secret://cli/not-allowed");
        assert!(cli.resolve(&req, 1000).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn cli_provider_runs_allowlisted_command() {
        let cli = CliBrokerProvider::new(vec![CliCommandSpec {
            name: "echotok".into(),
            program: "/bin/echo".into(),
            args: vec!["tok-12345".into()],
            max_ttl: 600,
            default_ttl: 300,
        }]);
        let req = rr("even-secret://cli/echotok");
        let h = cli.resolve(&req, 1000).unwrap();
        let m = cli
            .materialize(&MaterializeRequest {
                handle: h,
                consumer: "c".into(),
                ttl_seconds: 9999,
                format: MaterializeFormat::Token,
                now_unix: 1000,
            })
            .unwrap();
        assert_eq!(m.secret_bytes(), b"tok-12345"); // trailing newline trimmed
        assert_eq!(m.expires_at_unix, 1600); // ttl clamped to max_ttl 600
    }
}
