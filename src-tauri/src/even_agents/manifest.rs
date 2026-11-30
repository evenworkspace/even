//! Even Agents — package manifest model (S1, design-complete).
//!
//! Typed Rust mirror of docs/even-control-plane/schema/even-agent.schema.json
//! (hardened per the Codex S1 review). This is the PUBLISHER-DECLARED PAYLOAD only:
//! it carries no self-asserted trust (no `verified`/`official`/computed risk/audit
//! scope) — those live in registry/org metadata. Signing is an external envelope
//! over the canonical payload + component digests (see EVEN-AGENTS-SPEC.md / S1-DESIGN.md).
//!
//! S1 scope: the typed model + a parse/validate command, so the contract is fixed
//! and exercised before later slices (registry, broker, policy engine, audit) build
//! on it. Capabilities/secrets/inputs/policy are typed so the policy engine can gate.
#![allow(dead_code)]

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

// ---------- foundational ----------

/// Content digest, "sha256:<64hex>" | "sha512:<128hex>". Validated by `valid_digest`.
pub type Digest = String;

pub fn valid_digest(d: &str) -> bool {
    if let Some(h) = d.strip_prefix("sha256:") {
        h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit())
    } else if let Some(h) = d.strip_prefix("sha512:") {
        h.len() == 128 && h.bytes().all(|b| b.is_ascii_hexdigit())
    } else {
        false
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Tier { Allow, Audit, Approve, Elevated, Deny }

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DataClass { Public, Internal, Secret, Pii, SourceCode }

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComponentKind { Mcp, Skill, Stack, Cli, Hook }

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactKind { OciImage, Npm, Pypi, Binary, GitRev, Tarball, File }

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FsOp { Read, Write, Create, Delete, Execute, Watch }

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FsScope { Package, Runtime, Worktree, Repo, RepoPaths, Temp, ExplicitHomePaths }

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SensitiveClass { SecretFile, SshKey, Dotfile, VcsMetadata, BuildArtifact }

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShellLevel { None, Curated, BuildTest, PackageManager, Arbitrary }

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnvPolicy { Clean, BrokeredOnly, HostAllowed }

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GitLocalOp { Status, Diff, Branch, Checkout, Commit, Tag, Rebase, Reset }

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScmRemoteOp {
    ReadMetadata, ReadCode, Comment, Label, CreateBranch, OpenPr, UpdatePr,
    MergePr, PushBranch, PushProtected, Release, Admin,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpActionClass { Read, Write, Destructive, Admin }

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BrowserAction {
    View, Navigate, Click, Type, FormSubmit, Download, Upload, AuthSession, Devtools,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SecretAction { Resolve, Materialize, Renew, Rotate, Revoke }

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderClass { CliOauth, Keychain, EnterpriseVault, SsoRemote }

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MaterializationFormat { Env, File, Stdin, Token }

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComponentRuntimeAction { InstallPinned, Verify, Register, Start, Stop, UpdatePinned }

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PackageLifecycleAction { Install, Update, Remove, RevokeBlock }

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionClass {
    Filesystem, Shell, GitLocal, ScmRemote, Mcp, Browser, NetworkEgress, Secrets,
    ComponentRuntime, PackageLifecycle,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TrustLevel { Untrusted, SemiTrusted }

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cadence { None, OnUse, Scheduled }

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Revocation { PerRun, Manual, OrgEmergency }

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RedactionPolicy { Always, LogsOnly }

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProcessSandbox { None, OsSandbox, Container }

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NetworkProfile { Default, Allowlist, Deny }

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Persistence { Ephemeral, Workspace }

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Cleanup { OnExit, Manual }

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnforcementMode { Advisory, Enforced }

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EgressEnforcement { Advisory, ManagedProxy, LocalFilter }

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RiskLevel { Low, Medium, High, Critical }

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UntrustedSource { Slack, Linear, GithubIssue, GithubPr, Web, File, Email, Other }

// ---------- manifest ----------

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AgentManifest {
    pub schema_version: String,
    pub canonicalization_version: String,
    pub package_id: String,
    pub publisher_id: String,
    pub version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub persona: Option<Persona>,
    pub compatibility: Compatibility,
    pub components: Vec<Component>,
    pub capabilities: Capabilities,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secrets_required: Vec<SecretRequired>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub untrusted_inputs: Vec<UntrustedInput>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub requested_policy: Option<RequestedPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub isolation: Option<Isolation>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub custom_audit_events: Vec<CustomAuditEvent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declared_risk: Option<RiskLevel>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Persona {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playbook_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playbook_digest: Option<Digest>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Compatibility {
    #[serde(default)]
    pub claude_code: bool,
    #[serde(default)]
    pub codex: bool,
    #[serde(default)]
    pub opencode: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Component {
    pub component_id: String,
    pub kind: ComponentKind,
    #[serde(rename = "ref")]
    pub reference: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    pub digest: Digest,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size_bytes: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_type: Option<String>,
    pub artifact_kind: ArtifactKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_uri: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_uri: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub attestation_digest: Option<Digest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sbom: Option<Sbom>,
    /// Required when kind == mcp: how to launch the MCP, cross-OS. Part of the signed
    /// payload, so the launch spec is integrity-covered.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mcp: Option<McpLaunchSpec>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Sbom {
    #[serde(rename = "ref")]
    pub reference: String,
    pub digest: Digest,
}

// ---------- MCP launch spec (inline in mcp components; signed) ----------

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct McpLaunchSpec {
    pub schema_version: String,
    pub transport: McpTransport,
    pub targets: Vec<McpLaunchTarget>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env: BTreeMap<String, String>,
    /// Logical env var -> secret_ref; resolved by the S3 broker at launch. Never inline values.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub env_secret_refs: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpTransport {
    Stdio,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct McpLaunchTarget {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub os: Vec<TargetOs>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub arch: Vec<TargetArch>,
    pub entrypoint: McpEntrypoint,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<McpCwd>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetOs {
    Windows,
    Macos,
    Linux,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TargetArch {
    X64,
    Arm64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum McpEntrypoint {
    ArtifactBinary { path: String },
    NpmBin { bin: String },
    PypiConsoleScript { script: String },
    SystemBinary { name: String },
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum McpCwd {
    Package,
    Worktree,
    Temp,
}

/// Declared read access to the user's local Even Memory graph (WP8b, C5).
/// Absent → NO memory access at all. Each axis is optional and default-deny:
/// an empty vector means "no restriction on that axis"; a present vector is an
/// allowlist. `since_days` limits how far back a read may look.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MemoryCap {
    /// Query modes this package may run: `facts` | `hops` | `semantic` |
    /// `grep` | `digest`. Empty = any mode.
    #[serde(default)]
    pub modes: Vec<String>,
    /// Entity types this package may read (`person`, `project`, `service`,
    /// ...). Empty = any type. Forced into facts/hops queries.
    #[serde(default)]
    pub entity_types: Vec<String>,
    /// Trust tiers this package may read: `user_stated` | `api` | `dom` |
    /// `inferred`. Empty = any tier. Forced into facts queries.
    #[serde(default)]
    pub trust_tiers: Vec<String>,
    /// How many days of history a read may reach back to (clamps `as_of` /
    /// time-range params). None = unlimited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since_days: Option<u32>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Capabilities {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub filesystem: Option<FilesystemCap>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell: Option<ShellCap>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory: Option<MemoryCap>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_local: Option<GitLocalCap>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scm_remote: Option<ScmRemoteCap>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mcp: Vec<McpGrant>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser: Option<BrowserCap>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub network_egress: Vec<NetworkEgressGrant>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secrets: Vec<SecretGrant>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub component_runtime: Vec<ComponentRuntimeGrant>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub package_lifecycle: Option<PackageLifecycleCap>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FilesystemCap {
    #[serde(default)]
    pub ops: Vec<FsOp>,
    #[serde(default)]
    pub scopes: Vec<FsScope>,
    #[serde(default)]
    pub repo_paths: Vec<String>,
    #[serde(default)]
    pub explicit_home_paths: Vec<String>,
    #[serde(default)]
    pub sensitive_classes_blocked: Vec<SensitiveClass>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ShellCap {
    pub level: ShellLevel,
    #[serde(default)]
    pub allowed_binaries: Vec<String>,
    #[serde(default)]
    pub argv_patterns: Vec<String>,
    #[serde(default)]
    pub cwd_scopes: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env_policy: Option<EnvPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_requires_egress: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GitLocalCap {
    #[serde(default)]
    pub ops: Vec<GitLocalOp>,
    #[serde(default)]
    pub repos: Vec<String>,
    #[serde(default)]
    pub branches: Vec<String>,
    #[serde(default)]
    pub paths: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ScmRemoteCap {
    #[serde(default)]
    pub ops: Vec<ScmRemoteOp>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
    #[serde(default)]
    pub orgs: Vec<String>,
    #[serde(default)]
    pub repos: Vec<String>,
    #[serde(default)]
    pub protected_branches: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct McpGrant {
    pub component_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_id: Option<String>,
    pub method: String,
    pub action_class: McpActionClass,
    #[serde(default)]
    pub resource_targets: Vec<String>,
    #[serde(default)]
    pub data_classes: Vec<DataClass>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BrowserCap {
    #[serde(default)]
    pub actions: Vec<BrowserAction>,
    #[serde(default)]
    pub origins: Vec<String>,
    #[serde(default)]
    pub paths: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub download_scope: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct NetworkEgressGrant {
    pub consumer_component_id: String,
    pub protocol: String,
    pub host: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub port: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub purpose: Option<String>,
    #[serde(default)]
    pub data_classes: Vec<DataClass>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enforcement: Option<EgressEnforcement>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SecretGrant {
    pub secret_ref: String,
    #[serde(default)]
    pub actions: Vec<SecretAction>,
    #[serde(default)]
    pub provider_classes: Vec<ProviderClass>,
    pub consumer_component_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub materialization_format: Option<MaterializationFormat>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ttl: Option<u64>,
    #[serde(default)]
    pub external_scopes: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ComponentRuntimeGrant {
    pub component_id: String,
    #[serde(default)]
    pub actions: Vec<ComponentRuntimeAction>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<Digest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub namespace: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PackageLifecycleCap {
    #[serde(default)]
    pub actions: Vec<PackageLifecycleAction>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SecretRequired {
    pub secret_ref: String,
    pub name: String,
    pub consumer_component_id: String,
    pub allowed_providers: Vec<ProviderClass>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resource_scope: Option<String>,
    #[serde(default)]
    pub required_external_scopes: Vec<String>,
    pub materialization: Materialization,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_ttl_seconds: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub renewal: Option<Cadence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rotation_policy: Option<Cadence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revocation: Option<Revocation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub redaction_policy: Option<RedactionPolicy>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Materialization {
    pub format: MaterializationFormat,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct UntrustedInput {
    pub untrusted_input_ref: String,
    pub source: UntrustedSource,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selector: Option<String>,
    pub trust_level: TrustLevel,
    #[serde(default)]
    pub taint_labels: Vec<String>,
    #[serde(default)]
    pub allowed_transforms: Vec<String>,
    #[serde(default)]
    pub blocked_capability_crossings: Vec<String>,
    /// Ops that actually RETURN untrusted content, e.g.
    /// `connect_execute:discord:channel_messages`. When non-empty, only these
    /// arm the taint. Empty keeps the legacy behaviour (any op on a service
    /// named in a blocked crossing arms it), so existing packages are unchanged.
    #[serde(default)]
    pub taint_sources: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required_approval_tier: Option<Tier>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct RequestedPolicy {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_tier: Option<Tier>,
    #[serde(default)]
    pub rules: Vec<PolicyRule>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct PolicyRule {
    pub action_class: ActionClass,
    pub tier: Tier,
    #[serde(rename = "match", default, skip_serializing_if = "Option::is_none")]
    pub match_: Option<PolicyMatch>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct PolicyMatch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub component_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub repo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domain: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret_ref: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_class: Option<DataClass>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub taint: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Isolation {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<WorktreeIso>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime_namespace: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_namespace: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub browser_profile_isolation: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub process_sandbox: Option<ProcessSandbox>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub container_image_digest: Option<Digest>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network_profile: Option<NetworkProfile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub persistence: Option<Persistence>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cleanup: Option<Cleanup>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enforcement_mode: Option<EnforcementMode>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorktreeIso {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub branch_prefix: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CustomAuditEvent {
    pub namespace: String,
    pub event_type: String,
    pub schema_ref: String,
}

// ---------- validation ----------

impl AgentManifest {
    /// Structural invariants beyond serde shape. Returns Err(message) on the first failure.
    pub fn validate(&self) -> Result<(), String> {
        if self.schema_version != "1" {
            return Err(format!("unsupported schema_version: {}", self.schema_version));
        }
        if self.canonicalization_version != "1" {
            return Err(format!(
                "unsupported canonicalization_version: {}",
                self.canonicalization_version
            ));
        }
        if self.package_id.is_empty() || self.publisher_id.is_empty() || self.version.is_empty() {
            return Err("package_id, publisher_id, and version are required".into());
        }

        let mut ids: HashSet<&str> = HashSet::new();
        for c in &self.components {
            if c.component_id.is_empty() {
                return Err("component.component_id must be non-empty".into());
            }
            if !ids.insert(c.component_id.as_str()) {
                return Err(format!("duplicate component_id: {}", c.component_id));
            }
            if !valid_digest(&c.digest) {
                return Err(format!(
                    "component {} has invalid digest (need sha256:/sha512:): {}",
                    c.component_id, c.digest
                ));
            }
            if matches!(c.kind, ComponentKind::Mcp) && c.mcp.is_none() {
                return Err(format!(
                    "mcp component '{}' is missing its launch spec (mcp)",
                    c.component_id
                ));
            }
        }

        let has = |id: &str| ids.contains(id);

        for s in &self.secrets_required {
            if s.allowed_providers.is_empty() {
                return Err(format!("secret_required {} needs >=1 allowed_provider", s.secret_ref));
            }
            if !has(&s.consumer_component_id) {
                return Err(format!(
                    "secret_required {} consumer_component_id '{}' is not a declared component",
                    s.secret_ref, s.consumer_component_id
                ));
            }
            if let Some(ttl) = s.max_ttl_seconds {
                if ttl == 0 {
                    return Err(format!("secret_required {} max_ttl_seconds must be >= 1", s.secret_ref));
                }
            }
        }

        for g in &self.capabilities.secrets {
            if !has(&g.consumer_component_id) {
                return Err(format!(
                    "capabilities.secrets[{}] consumer_component_id '{}' is not a declared component",
                    g.secret_ref, g.consumer_component_id
                ));
            }
        }
        for g in &self.capabilities.mcp {
            if !has(&g.component_id) {
                return Err(format!(
                    "capabilities.mcp method '{}' references undeclared component_id '{}'",
                    g.method, g.component_id
                ));
            }
        }
        for g in &self.capabilities.network_egress {
            if !has(&g.consumer_component_id) {
                return Err(format!(
                    "capabilities.network_egress host '{}' references undeclared component_id '{}'",
                    g.host, g.consumer_component_id
                ));
            }
        }

        // A `filesystem` cap that declares filesystem ops but captures NO
        // location is a footgun, not a request. `fs_is_blanket` (policy.rs)
        // reads "all three location lists empty" as the legacy snapshot and
        // hands the agent bare Read/Glob/Grep/LS/Edit/Write over the whole
        // filesystem, so declaring no location would out-grant declaring one.
        // Reject the shape at load time instead of compiling it to blanket
        // tools. (A cap with no ops grants nothing and is still allowed; a
        // `repo_paths`/`explicit_home_paths` list is a location even without
        // the matching scope alias, and a declared-but-unaliased list is a
        // deny per GST-12, never a blanket.)
        if let Some(fs) = &self.capabilities.filesystem {
            if !fs.ops.is_empty()
                && fs.scopes.is_empty()
                && fs.repo_paths.is_empty()
                && fs.explicit_home_paths.is_empty()
            {
                return Err(
                    "capabilities.filesystem declares ops but no location: add at least one of \
                     `scopes`, `repo_paths`, or `explicit_home_paths` (an empty filesystem \
                     declaration must not compile to blanket filesystem access)"
                        .into(),
                );
            }
        }

        // `taint_sources` NARROWS which reads arm the taint, so a typo in it
        // silently disarms the guard for an author who thought they had one.
        // Every entry must resolve to a target this manifest actually grants,
        // which turns "channel_message" (missing s) into a load-time error
        // instead of an agent that never taints.
        let declared: HashSet<&str> = self
            .capabilities
            .mcp
            .iter()
            .flat_map(|g| g.resource_targets.iter().map(String::as_str))
            .collect();
        for ui in &self.untrusted_inputs {
            for src in &ui.taint_sources {
                let Some(target) = src.strip_prefix("connect_execute:") else {
                    return Err(format!(
                        "untrusted_input {} taint_source '{}' must be of the form \
                         connect_execute:<service>:<operation>",
                        ui.untrusted_input_ref, src
                    ));
                };
                if !declared.contains(target) {
                    return Err(format!(
                        "untrusted_input {} taint_source '{}' is not a granted resource_target; \
                         it would silently never arm the taint",
                        ui.untrusted_input_ref, src
                    ));
                }
            }
        }
        Ok(())
    }
}

/// Parse + validate an Even Agent manifest (JSON form). YAML loading lands with the
/// installer (S2). Returns the typed manifest or a human-readable error.
#[tauri::command]
pub fn even_agent_parse_manifest(json: String) -> Result<AgentManifest, String> {
    let m: AgentManifest =
        serde_json::from_str(&json).map_err(|e| format!("manifest parse error: {e}"))?;
    m.validate()?;
    Ok(m)
}
