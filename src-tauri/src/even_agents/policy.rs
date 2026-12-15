//! Even Agent policy engine (S4) — deny-by-default capability gate.
//!
//! Codex-reviewed design (docs/even-control-plane/_codex-s4.md). Even cannot
//! intercept a running coding agent's syscalls, so policy HARD-enforces only at the
//! points Even controls: secret release (the broker), MCP launch (the socket), and
//! install. Runtime constraint of the agent itself is delegated to the agent's own
//! permission system (claude --permission-mode/--allowedTools), generated from these
//! capabilities — that mapping is the next slice. Everything here is fail-closed and
//! every decision is meant to be audited.
#![allow(dead_code)]

use serde::{Deserialize, Serialize};

use crate::even_agents::installer::{InstallRecord, InstallState};
use crate::even_agents::manifest::{
    ActionClass, AgentManifest, Capabilities, DataClass, FilesystemCap, FsOp, FsScope,
    McpActionClass, PolicyMatch, RequestedPolicy, RiskLevel, ShellCap, ShellLevel, Tier, TrustLevel,
    UntrustedSource,
};
use crate::even_agents::secrets::SecretRef;

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ReasonCode {
    Ok,
    NoSuchInstall,
    InstallInactive,
    SecretNotDeclared,
    RiskTooHigh,
    UnknownComponent,
    /// Enterprise org policy is in force and the package/version/digest is not in the catalog.
    NotInCatalog,
    /// The package or its digest is on the org policy's revocation list.
    PackageRevoked,
    /// An org policy is present but invalid (bad signature, expired, wrong root key).
    OrgPolicyInvalid,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Obligation {
    MaxTtlSeconds(u64),
    RedactSecret,
    AuditRequired,
}

#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
#[serde(tag = "decision", rename_all = "snake_case")]
pub enum Decision {
    Allow { obligations: Vec<Obligation> },
    Deny { reason: ReasonCode },
    NeedsApproval { reason: ReasonCode, obligations: Vec<Obligation> },
}

impl Decision {
    pub fn allowed(&self) -> bool {
        matches!(self, Decision::Allow { .. })
    }
}

fn is_active(install: &InstallRecord) -> bool {
    !matches!(install.state, InstallState::Removed | InstallState::Superseded | InstallState::Failed)
}

/// Normalize a secret_ref string to its canonical `even-secret://...` form for
/// comparison (manifests may use a bare name or the full URI).
fn norm_ref(s: &str) -> Option<String> {
    SecretRef::parse(s).ok().map(|r| r.to_uri())
}

/// Deny-by-default secret access: a package may resolve a secret ONLY if it declared
/// that secret in its manifest `secrets_required`. Returns Allow with redaction +
/// audit + a TTL cap obligation (the declared max_ttl_seconds), else Deny.
///
/// `requested_ref` is the secret the consumer is asking for (any form);
/// `requested_ttl` is the consumer's requested TTL (0 = use the declared/default).
pub fn evaluate_secret_access(
    install: Option<&InstallRecord>,
    requested_ref: &str,
    requested_ttl: u64,
) -> Decision {
    let Some(inst) = install else {
        return Decision::Deny { reason: ReasonCode::NoSuchInstall };
    };
    if !is_active(inst) {
        return Decision::Deny { reason: ReasonCode::InstallInactive };
    }
    let want = match norm_ref(requested_ref) {
        Some(u) => u,
        None => return Decision::Deny { reason: ReasonCode::SecretNotDeclared },
    };
    let declared = inst
        .secrets_required
        .iter()
        .find(|s| norm_ref(&s.secret_ref).as_deref() == Some(want.as_str()));
    match declared {
        Some(s) => {
            let mut obligations = vec![Obligation::RedactSecret, Obligation::AuditRequired];
            if let Some(max) = s.max_ttl_seconds {
                let ttl = if requested_ttl == 0 { max } else { requested_ttl.min(max) };
                obligations.push(Obligation::MaxTtlSeconds(ttl.max(1)));
            }
            Decision::Allow { obligations }
        }
        None => Decision::Deny { reason: ReasonCode::SecretNotDeclared },
    }
}

fn risk_level_rank(r: &RiskLevel) -> u8 {
    match r {
        RiskLevel::Low => 1,
        RiskLevel::Medium => 2,
        RiskLevel::High => 3,
        RiskLevel::Critical => 4,
    }
}

/// The install-gating risk: `declared_risk` folded with
/// `requested_policy.default_tier` (S4: `max(inferred_capability_risk, declared_risk,
/// requested_policy.default_tier)`). The tier shares `tier_rank`'s scale, so
/// `deny`=critical, `elevated`=high, `approve`=medium, `audit`/`allow`=low; the higher
/// of the two wins, so a signed `default_tier` can only ever tighten the gate, never
/// loosen it. `None` means neither side declared anything above low.
pub fn effective_install_risk(
    declared_risk: Option<&RiskLevel>,
    default_tier: Option<&str>,
) -> Option<RiskLevel> {
    let rank = declared_risk
        .map(risk_level_rank)
        .unwrap_or(0)
        .max(default_tier.map(tier_rank).unwrap_or(0));
    match rank {
        4 => Some(RiskLevel::Critical),
        3 => Some(RiskLevel::High),
        2 => Some(RiskLevel::Medium),
        1 => Some(RiskLevel::Low),
        _ => None,
    }
}

/// The manifest's `requested_policy.default_tier` in the string form the install gate
/// folds. Public so the gate reads the same field the projection persists, instead of
/// re-deriving it (or silently dropping it).
pub fn requested_default_tier(m: &AgentManifest) -> Option<&'static str> {
    m.requested_policy
        .as_ref()
        .and_then(|p| p.default_tier.as_ref())
        .map(tier_str)
}

/// Install gating by declared risk AND `requested_policy.default_tier`. critical ->
/// Deny unless a dev override is set; high/medium -> NeedsApproval (audited; allowed
/// in dev until the S6 approval UI); low/none -> Allow. (org RBAC is S6.)
pub fn evaluate_install(
    declared_risk: Option<&RiskLevel>,
    default_tier: Option<&str>,
    dev_override: bool,
) -> Decision {
    match effective_install_risk(declared_risk, default_tier) {
        Some(RiskLevel::Critical) if !dev_override => Decision::Deny { reason: ReasonCode::RiskTooHigh },
        Some(RiskLevel::Critical) => Decision::NeedsApproval {
            reason: ReasonCode::RiskTooHigh,
            obligations: vec![Obligation::AuditRequired],
        },
        Some(RiskLevel::High) | Some(RiskLevel::Medium) => Decision::NeedsApproval {
            reason: ReasonCode::RiskTooHigh,
            obligations: vec![Obligation::AuditRequired],
        },
        _ => Decision::Allow { obligations: vec![] },
    }
}

// ---------------- S4-runtime: capabilities -> agent-native permission flags ----------------
//
// Even cannot sandbox the coding agent's syscalls, but the agent (Claude Code) has its
// OWN permission system we configure from the manifest. We persist a normalized grant
// snapshot in the InstallRecord at install, then translate it into claude
// --permission-mode/--allowedTools/--disallowedTools at chat launch. permission-mode
// stays `default` (NEVER bypassPermissions): in non-interactive `-p` mode only the
// allow-listed tools run; anything else is auto-denied. Residual gap: this binds Claude's
// tool use, not raw syscalls / subprocesses spawned by a granted Bash. OS sandbox = later.

/// One MCP tool the package is allowed to call, as the agent names it: `mcp__<server>__<method>`.
///
/// For dispatcher tools (one tool name fronting many operations chosen by argument,
/// like even-connect's connect_execute), `resource_targets` carries the
/// `<service>:<operation>` scope the manifest declared; Even's own MCP boundary
/// enforces it per call. Empty targets = tool-level grant, exactly the pre-scoping
/// behavior, which keeps every already-installed record working unchanged.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct McpToolGrant {
    pub server: String,
    /// Tool method, or "*" for all tools of that server.
    pub method: String,
    /// read | write | destructive | admin (None on legacy records).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action_class: Option<String>,
    /// `<service>:<operation>` targets for dispatcher tools; empty = tool-level grant.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub resource_targets: Vec<String>,
    /// public | internal | secret | pii | source_code
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub data_classes: Vec<String>,
}

/// An untrusted-input declaration carried into the persisted grants so the MCP
/// boundary can enforce `blocked_capability_crossings` with per-run taint state.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct UntrustedInputGrant {
    pub untrusted_input_ref: String,
    /// slack | linear | github_issue | github_pr | web | file | email | other
    pub source: String,
    /// Entries like `connect_execute:gmail:send_message`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocked_capability_crossings: Vec<String>,
    /// allow | audit | approve | elevated | deny
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub required_approval_tier: Option<String>,
    /// Which part of a response carries the untrusted content (e.g. a JSON
    /// pointer). Carried so the boundary can taint on content, not on service.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selector: Option<String>,
    /// untrusted | semi_trusted
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trust_level: Option<String>,
    /// Named fields that carry taint, e.g. `message_content`, `channel_topic`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub taint_labels: Vec<String>,
    /// Transforms the agent may apply to tainted data before it crosses.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub allowed_transforms: Vec<String>,
    /// Ops that actually return untrusted content. Non-empty narrows tainting
    /// to exactly these; empty preserves the legacy service-wide behaviour.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub taint_sources: Vec<String>,
}

fn action_class_str(a: &McpActionClass) -> &'static str {
    match a {
        McpActionClass::Read => "read",
        McpActionClass::Write => "write",
        McpActionClass::Destructive => "destructive",
        McpActionClass::Admin => "admin",
    }
}

fn data_class_str(d: &DataClass) -> &'static str {
    match d {
        DataClass::Public => "public",
        DataClass::Internal => "internal",
        DataClass::Secret => "secret",
        DataClass::Pii => "pii",
        DataClass::SourceCode => "source_code",
    }
}

fn tier_str(t: &Tier) -> &'static str {
    match t {
        Tier::Allow => "allow",
        Tier::Audit => "audit",
        Tier::Approve => "approve",
        Tier::Elevated => "elevated",
        Tier::Deny => "deny",
    }
}

fn trust_level_str(t: &TrustLevel) -> &'static str {
    match t {
        TrustLevel::Untrusted => "untrusted",
        TrustLevel::SemiTrusted => "semi_trusted",
    }
}

fn source_str(s: &UntrustedSource) -> &'static str {
    match s {
        UntrustedSource::Slack => "slack",
        UntrustedSource::Linear => "linear",
        UntrustedSource::GithubIssue => "github_issue",
        UntrustedSource::GithubPr => "github_pr",
        UntrustedSource::Web => "web",
        UntrustedSource::File => "file",
        UntrustedSource::Email => "email",
        UntrustedSource::Other => "other",
    }
}

fn policy_action_class_str(a: &ActionClass) -> &'static str {
    match a {
        ActionClass::Filesystem => "filesystem",
        ActionClass::Shell => "shell",
        ActionClass::GitLocal => "git_local",
        ActionClass::ScmRemote => "scm_remote",
        ActionClass::Mcp => "mcp",
        ActionClass::Browser => "browser",
        ActionClass::NetworkEgress => "network_egress",
        ActionClass::Secrets => "secrets",
        ActionClass::ComponentRuntime => "component_runtime",
        ActionClass::PackageLifecycle => "package_lifecycle",
    }
}

fn fs_scope_str(s: &FsScope) -> &'static str {
    match s {
        FsScope::Package => "package",
        FsScope::Runtime => "runtime",
        FsScope::Worktree => "worktree",
        FsScope::Repo => "repo",
        FsScope::RepoPaths => "repo_paths",
        FsScope::Temp => "temp",
        FsScope::ExplicitHomePaths => "explicit_home_paths",
    }
}

fn fs_op_str(o: &FsOp) -> &'static str {
    match o {
        FsOp::Read => "read",
        FsOp::Write => "write",
        FsOp::Create => "create",
        FsOp::Delete => "delete",
        FsOp::Execute => "execute",
        FsOp::Watch => "watch",
    }
}

/// A `requested_policy.rules` entry carried into the persisted grants. String-typed
/// so it stays `PartialEq + Eq` and serde-stable across schema growth; the original
/// typed enums are mapped with the `*_str` helpers above.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct PolicyRuleGrant {
    /// filesystem | shell | git_local | scm_remote | mcp | browser |
    /// network_egress | secrets | component_runtime | package_lifecycle
    pub action_class: String,
    /// allow | audit | approve | elevated | deny
    pub tier: String,
    #[serde(rename = "match", default, skip_serializing_if = "Option::is_none")]
    pub match_: Option<PolicyMatchGrant>,
}

/// The optional `match` predicates of a requested-policy rule, flattened to strings.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PolicyMatchGrant {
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
    pub data_class: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub taint: Option<String>,
}

fn policy_match_grant(m: &PolicyMatch) -> PolicyMatchGrant {
    PolicyMatchGrant {
        action: m.action.clone(),
        target: m.target.clone(),
        component_id: m.component_id.clone(),
        repo: m.repo.clone(),
        branch: m.branch.clone(),
        domain: m.domain.clone(),
        secret_ref: m.secret_ref.clone(),
        method: m.method.clone(),
        data_class: m.data_class.as_ref().map(data_class_str).map(str::to_string),
        taint: m.taint.clone(),
    }
}

/// Read access to the user's local Even Memory graph (WP8b / contract C5).
/// Default-deny: `None` (the normal state for a package that never declared
/// `capabilities.memory`) means NO memory access at all. A present grant
/// authorizes reads only, scoped per axis — an empty vector means that axis is
/// unrestricted, a non-empty vector is an allowlist the bridge enforces by
/// rewriting the query params, and `since_days` clamps how far back a read may
/// go. Enforced at the bridge `/memory/*` routes, which fail closed without a
/// grant; the Memory PANE calls the Tauri commands directly and is untouched.
#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct MemoryGrant {
    /// Query modes this agent may run: `facts` | `hops` | `semantic` |
    /// `grep` | `digest`. Empty = any mode.
    #[serde(default)]
    pub modes: Vec<String>,
    /// Entity types this agent may read. Empty = any type.
    #[serde(default)]
    pub entity_types: Vec<String>,
    /// Trust tiers this agent may read. Empty = any tier.
    #[serde(default)]
    pub trust_tiers: Vec<String>,
    /// Days of history a read may reach back. None = unlimited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since_days: Option<u32>,
}

/// Normalized capability grants persisted in the InstallRecord so the chat launcher can
/// derive the agent's native permission flags without re-reading the signed manifest.
///
/// WIDENED IN R1. This struct is the narrow waist between the signed manifest and the
/// enforcer; it used to drop `shell.argv_patterns`, `shell.cwd_scopes`,
/// `filesystem.scopes`, `filesystem.explicit_home_paths` and `requested_policy.rules`.
/// Every field added here is `#[serde(default)]` so already-persisted `InstallRecord`s
/// keep parsing: a legacy record has empty vectors and falls back to the coarse
/// boolean behavior, exactly as before. **A new manifest capability field must be
/// projected here or the exhaustive destructure in `declared_facets` fails to compile.**
#[derive(Clone, Debug, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct PolicyGrants {
    /// none | curated | build_test | package_manager | arbitrary
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shell_level: Option<String>,
    #[serde(default)]
    pub shell_allowed_binaries: Vec<String>,
    /// Declared exact shell commands (`node scripts/build.mjs *`). When non-empty
    /// these are the ONLY commands the agent may run; the binary allowlist is not
    /// widened to `Bash(<bin>:*)`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shell_argv_patterns: Vec<String>,
    /// Declared shell cwd scopes. Advisory on hosts that cannot pin a command's cwd.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shell_cwd_scopes: Vec<String>,
    #[serde(default)]
    pub fs_read: bool,
    #[serde(default)]
    pub fs_write: bool,
    /// `filesystem.scopes`, normalized (repo | repo_paths | worktree | temp |
    /// explicit_home_paths | package | runtime). Empty on legacy records.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fs_scopes: Vec<String>,
    /// `filesystem.repo_paths` — named writable/readable paths inside the repo.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fs_repo_paths: Vec<String>,
    /// `filesystem.explicit_home_paths` — named paths outside the repo (e.g. `~/.even/out`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fs_explicit_home_paths: Vec<String>,
    #[serde(default)]
    pub mcp_tools: Vec<McpToolGrant>,
    /// Browser origins + network-egress hosts, collapsed to bare hosts for WebFetch(domain:).
    #[serde(default)]
    pub web_domains: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub declared_risk: Option<String>,
    /// Untrusted-input declarations, for blocked-crossing enforcement at the MCP boundary.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub untrusted_inputs: Vec<UntrustedInputGrant>,
    /// Read access to the user's local Even Memory graph. None = no memory access.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory: Option<MemoryGrant>,
    /// `requested_policy.default_tier` (allow | audit | approve | elevated | deny).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy_default_tier: Option<String>,
    /// `requested_policy.rules`, carried so deny tiers reach the compiler instead of
    /// being silently discarded.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub policy_rules: Vec<PolicyRuleGrant>,
}

/// Bare host of an origin/URL (strips scheme, path, port). None for empty/wildcard.
fn host_of(origin: &str) -> Option<String> {
    let s = origin.trim();
    let s = s
        .strip_prefix("https://")
        .or_else(|| s.strip_prefix("http://"))
        .unwrap_or(s);
    let s = s.split('/').next().unwrap_or(s);
    let s = s.split(':').next().unwrap_or(s);
    let s = s.trim();
    if s.is_empty() || s == "*" {
        None
    } else {
        Some(s.to_string())
    }
}

/// Snapshot the manifest's declared capabilities into the normalized grant set.
pub fn grants_from_manifest(m: &AgentManifest) -> PolicyGrants {
    let mut g = grants_from_capabilities(&m.capabilities, m.declared_risk.as_ref());
    if let Some(rp) = &m.requested_policy {
        let (default_tier, rules) = requested_policy_grant(rp);
        g.policy_default_tier = default_tier;
        g.policy_rules = rules;
    }
    g.untrusted_inputs = m
        .untrusted_inputs
        .iter()
        // Carry the WHOLE declaration through. This projection used to emit only
        // four of the eight declared fields, silently dropping selector,
        // trust_level, taint_labels and allowed_transforms. The .even artifact
        // (and its signature) covers them, so an author signed a precise policy
        // the enforcer never saw, and the MCP boundary had nothing to taint on
        // but the service name. Anything added here must reach the runtime.
        .map(|u| UntrustedInputGrant {
            untrusted_input_ref: u.untrusted_input_ref.clone(),
            source: source_str(&u.source).to_string(),
            blocked_capability_crossings: u.blocked_capability_crossings.clone(),
            required_approval_tier: u.required_approval_tier.as_ref().map(|t| tier_str(t).to_string()),
            selector: u.selector.clone(),
            trust_level: Some(trust_level_str(&u.trust_level).to_string()),
            taint_labels: u.taint_labels.clone(),
            allowed_transforms: u.allowed_transforms.clone(),
            taint_sources: u.taint_sources.clone(),
        })
        .collect();
    g
}

fn grants_from_capabilities(caps: &Capabilities, declared_risk: Option<&RiskLevel>) -> PolicyGrants {
    let shell_level = caps.shell.as_ref().map(|s| {
        match s.level {
            ShellLevel::None => "none",
            ShellLevel::Curated => "curated",
            ShellLevel::BuildTest => "build_test",
            ShellLevel::PackageManager => "package_manager",
            ShellLevel::Arbitrary => "arbitrary",
        }
        .to_string()
    });
    let shell_allowed_binaries = caps
        .shell
        .as_ref()
        .map(|s| s.allowed_binaries.clone())
        .unwrap_or_default();
    let shell_argv_patterns = caps
        .shell
        .as_ref()
        .map(|s| s.argv_patterns.clone())
        .unwrap_or_default();
    let shell_cwd_scopes = caps
        .shell
        .as_ref()
        .map(|s| s.cwd_scopes.clone())
        .unwrap_or_default();
    let (fs_read, fs_write, fs_scopes, fs_repo_paths, fs_explicit_home_paths) = caps
        .filesystem
        .as_ref()
        .map(|f| {
            let read = f.ops.iter().any(|o| matches!(o, FsOp::Read | FsOp::Watch));
            let write = f
                .ops
                .iter()
                .any(|o| matches!(o, FsOp::Write | FsOp::Create | FsOp::Delete));
            (
                read,
                write,
                f.scopes.iter().map(fs_scope_str).map(str::to_string).collect::<Vec<_>>(),
                f.repo_paths.clone(),
                f.explicit_home_paths.clone(),
            )
        })
        .unwrap_or_default();
    let mcp_tools = caps
        .mcp
        .iter()
        .map(|g| McpToolGrant {
            server: g.server_id.clone().unwrap_or_else(|| g.component_id.clone()),
            method: g.method.clone(),
            action_class: Some(action_class_str(&g.action_class).to_string()),
            resource_targets: g.resource_targets.clone(),
            data_classes: g.data_classes.iter().map(|d| data_class_str(d).to_string()).collect(),
        })
        .collect();
    let mut web_domains: Vec<String> = Vec::new();
    if let Some(b) = &caps.browser {
        for o in &b.origins {
            if let Some(h) = host_of(o) {
                web_domains.push(h);
            }
        }
    }
    for g in &caps.network_egress {
        if let Some(h) = host_of(&g.host) {
            web_domains.push(h);
        }
    }
    web_domains.sort();
    web_domains.dedup();
    let declared_risk = declared_risk.map(|r| {
        match r {
            RiskLevel::Low => "low",
            RiskLevel::Medium => "medium",
            RiskLevel::High => "high",
            RiskLevel::Critical => "critical",
        }
        .to_string()
    });
    let memory = caps.memory.as_ref().map(|m| MemoryGrant {
        modes: m.modes.clone(),
        entity_types: m.entity_types.clone(),
        trust_tiers: m.trust_tiers.clone(),
        since_days: m.since_days,
    });
    PolicyGrants {
        shell_level,
        shell_allowed_binaries,
        shell_argv_patterns,
        shell_cwd_scopes,
        fs_read,
        fs_write,
        fs_scopes,
        fs_repo_paths,
        fs_explicit_home_paths,
        mcp_tools,
        web_domains,
        declared_risk,
        untrusted_inputs: Vec::new(),
        memory,
        policy_default_tier: None,
        policy_rules: Vec::new(),
    }
}

/// Map a manifest `requested_policy` into the persisted grant form. Kept separate
/// from `grants_from_capabilities` because the policy block lives on the manifest,
/// not under `capabilities`.
fn requested_policy_grant(p: &RequestedPolicy) -> (Option<String>, Vec<PolicyRuleGrant>) {
    let default_tier = p.default_tier.as_ref().map(tier_str).map(str::to_string);
    let rules = p
        .rules
        .iter()
        .map(|r| PolicyRuleGrant {
            action_class: policy_action_class_str(&r.action_class).to_string(),
            tier: tier_str(&r.tier).to_string(),
            match_: r.match_.as_ref().map(policy_match_grant),
        })
         .collect();
    (default_tier, rules)
}

// ================= enforcement matrix (computed, not documented) =================
//
// One function maps capability × host -> enforcement state. It generates the
// per-host doc, drives the install card, and powers the compatibility gate. A
// hand-written doc drifts the week it merges; this one cannot, because
// `enforcement_matrix_markdown()` is what `enforcement_doc_is_current` compares
// against. The exhaustive destructure in `declared_facets` is the second guard:
// adding a field to `Capabilities` without wiring it here is a compile error.

/// How strongly a host can hold a declared capability.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Enforcement {
    /// The host actually holds the restriction.
    Enforced,
    /// Held behind an explicit human/gate approval.
    ApprovalGated,
    /// Declared, recorded, shown on the card — not mechanically held.
    Advisory,
    /// The host cannot hold it at all.
    Unsupported,
}

impl Enforcement {
    pub fn as_str(&self) -> &'static str {
        match self {
            Enforcement::Enforced => "enforced",
            Enforcement::ApprovalGated => "approval-gated",
            Enforcement::Advisory => "advisory",
            Enforcement::Unsupported => "unsupported",
        }
    }
}

/// A coding-agent host Even can launch installed agents on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Host {
    ClaudeCode,
    Codex,
    OpenCode,
}

impl Host {
    pub const ALL: [Host; 3] = [Host::ClaudeCode, Host::Codex, Host::OpenCode];

    pub fn as_str(&self) -> &'static str {
        match self {
            Host::ClaudeCode => "claude_code",
            Host::Codex => "codex",
            Host::OpenCode => "opencode",
        }
    }
}

/// One declared capability axis. These are the fields of `Capabilities`,
/// `FilesystemCap`, `ShellCap` and `RequestedPolicy` that reach the runtime.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum CapabilityFacet {
    FilesystemOps,
    FilesystemScopes,
    FilesystemRepoPaths,
    FilesystemExplicitHomePaths,
    FilesystemSensitiveClasses,
    ShellLevel,
    ShellAllowedBinaries,
    ShellArgvPatterns,
    ShellCwdScopes,
    ShellEnvPolicy,
    ShellNetworkRequiresEgress,
    Memory,
    GitLocal,
    ScmRemote,
    Mcp,
    Browser,
    NetworkEgress,
    Secrets,
    ComponentRuntime,
    PackageLifecycle,
    RequestedPolicyRules,
    /// `requested_policy.default_tier`. Enforced by Even's install gate (host-neutral),
    /// not by the coding agent, so it appears as a facet but is never downgraded.
    RequestedPolicyDefaultTier,
}

impl CapabilityFacet {
    pub const ALL: [CapabilityFacet; 22] = [
        CapabilityFacet::FilesystemOps,
        CapabilityFacet::FilesystemScopes,
        CapabilityFacet::FilesystemRepoPaths,
        CapabilityFacet::FilesystemExplicitHomePaths,
        CapabilityFacet::FilesystemSensitiveClasses,
        CapabilityFacet::ShellLevel,
        CapabilityFacet::ShellAllowedBinaries,
        CapabilityFacet::ShellArgvPatterns,
        CapabilityFacet::ShellCwdScopes,
        CapabilityFacet::ShellEnvPolicy,
        CapabilityFacet::ShellNetworkRequiresEgress,
        CapabilityFacet::Memory,
        CapabilityFacet::GitLocal,
        CapabilityFacet::ScmRemote,
        CapabilityFacet::Mcp,
        CapabilityFacet::Browser,
        CapabilityFacet::NetworkEgress,
        CapabilityFacet::Secrets,
        CapabilityFacet::ComponentRuntime,
        CapabilityFacet::PackageLifecycle,
        CapabilityFacet::RequestedPolicyRules,
        CapabilityFacet::RequestedPolicyDefaultTier,
    ];

    pub fn as_str(&self) -> &'static str {
        match self {
            CapabilityFacet::FilesystemOps => "filesystem.ops",
            CapabilityFacet::FilesystemScopes => "filesystem.scopes",
            CapabilityFacet::FilesystemRepoPaths => "filesystem.repo_paths",
            CapabilityFacet::FilesystemExplicitHomePaths => "filesystem.explicit_home_paths",
            CapabilityFacet::FilesystemSensitiveClasses => "filesystem.sensitive_classes_blocked",
            CapabilityFacet::ShellLevel => "shell.level",
            CapabilityFacet::ShellAllowedBinaries => "shell.allowed_binaries",
            CapabilityFacet::ShellArgvPatterns => "shell.argv_patterns",
            CapabilityFacet::ShellCwdScopes => "shell.cwd_scopes",
            CapabilityFacet::ShellEnvPolicy => "shell.env_policy",
            CapabilityFacet::ShellNetworkRequiresEgress => "shell.network_requires_egress",
            CapabilityFacet::Memory => "memory",
            CapabilityFacet::GitLocal => "git_local",
            CapabilityFacet::ScmRemote => "scm_remote",
            CapabilityFacet::Mcp => "mcp",
            CapabilityFacet::Browser => "browser",
            CapabilityFacet::NetworkEgress => "network_egress",
            CapabilityFacet::Secrets => "secrets",
            CapabilityFacet::ComponentRuntime => "component_runtime",
            CapabilityFacet::PackageLifecycle => "package_lifecycle",
            CapabilityFacet::RequestedPolicyRules => "requested_policy.rules",
            CapabilityFacet::RequestedPolicyDefaultTier => "requested_policy.default_tier",
        }
    }
}

/// Map a capability axis to the enforcement state of a host.
///
/// `enforced` is NOT decided by this table. It is supplied only by a proven cell
/// in `even_agents::host_proofs::ENFORCED_CELLS`, so this mapping can never assert
/// `enforced` independently of the behavioural tests — the exact drift that made
/// the matrix overclaim three times. The claude arm stays exhaustive with no
/// wildcard: a new facet is a compile error until its unproven state is named.
pub fn enforcement_for(facet: CapabilityFacet, host: Host) -> Enforcement {
    if crate::even_agents::host_proofs::is_enforced_cell(facet, host) {
        return Enforcement::Enforced;
    }
    unproven_enforcement(facet, host)
}

/// The strongest state a host can hold WITHOUT a behavioural proof. It never
/// returns `enforced`: a cell with no passing host-binary test falls to
/// `advisory`/`unsupported` by construction.
fn unproven_enforcement(facet: CapabilityFacet, host: Host) -> Enforcement {
    use CapabilityFacet::*;
    use Enforcement::*;
    match host {
        Host::ClaudeCode => match facet {
            FilesystemOps | FilesystemScopes | FilesystemRepoPaths
            | FilesystemExplicitHomePaths | FilesystemSensitiveClasses | ShellLevel
            | ShellAllowedBinaries | ShellArgvPatterns | Mcp | NetworkEgress | Secrets
            | Memory | RequestedPolicyRules | ShellCwdScopes | ShellEnvPolicy
            | ShellNetworkRequiresEgress | GitLocal | ScmRemote | Browser
            | ComponentRuntime | PackageLifecycle => Advisory,
            // Held by Even's install gate on every host, not by the host: the
            // tier raises the approval an install needs (blocking under an
            // enterprise org policy, audited otherwise). Never `enforced`, since
            // no host proof stands behind it.
            RequestedPolicyDefaultTier => ApprovalGated,
        },
        // R2: codex runs under a generated `permissions.<name>` filesystem
        // profile. The profile (not the old sandbox_mode) is what scopes writes
        // and carries the credential read-denies. It does not gate command
        // *execution*, so shell level is advisory here. It also cannot express a
        // `requested_policy` filesystem/shell deny (there is no "no filesystem
        // reads" or "no shell" profile value), so `requested_policy.rules` is
        // advisory rather than claiming a deny codex does not hold; the
        // network/browser denies it CAN hold are compiled in `codex_policy_args`.
        Host::Codex => match facet {
            // The codex filesystem cells are proven in `ENFORCED_CELLS`; every
            // other codex cell falls here, so it can never claim `enforced`.
            FilesystemOps | FilesystemScopes | FilesystemRepoPaths
            | FilesystemExplicitHomePaths | FilesystemSensitiveClasses
            | ShellLevel | ShellEnvPolicy | ShellNetworkRequiresEgress
            | NetworkEgress | Mcp | RequestedPolicyRules => Advisory,
            Secrets | Memory | RequestedPolicyDefaultTier => ApprovalGated,
            ShellAllowedBinaries | ShellArgvPatterns | ShellCwdScopes | GitLocal
            | ScmRemote | Browser | ComponentRuntime | PackageLifecycle => Unsupported,
        },
        // R2: opencode runs under a generated `permission` block. Path tools,
        // the shell allowlist and the MCP allowlist are real; webfetch/websearch
        // are scalar-only on 1.18.x, so web scoping stays advisory.
        Host::OpenCode => match facet {
            // The cells in `host_proofs::ENFORCED_CELLS` short-circuit to
            // `enforced` before this arm is consulted; everything R2 compiles but
            // this proof does not stand behind reads `advisory`, so the card
            // under-claims rather than over-claims.
            FilesystemOps | FilesystemScopes | FilesystemRepoPaths
            | FilesystemExplicitHomePaths | FilesystemSensitiveClasses
            | ShellLevel | ShellAllowedBinaries | ShellArgvPatterns
            | Mcp | RequestedPolicyRules
            | ShellCwdScopes | ShellEnvPolicy | ShellNetworkRequiresEgress
            | NetworkEgress | Browser => Advisory,
            Secrets | Memory | RequestedPolicyDefaultTier => ApprovalGated,
            GitLocal | ScmRemote | ComponentRuntime | PackageLifecycle => Unsupported,
        },
    }
}

/// The facets a manifest actually declares, in a stable order. Exhaustively
/// destructures `Capabilities`, `FilesystemCap`, `ShellCap` and `RequestedPolicy`
/// with no `..` — a new capability field is a compile error (E0027) until it is
/// mapped to a facet, which is how the "sixth silent drop" is retired.
pub fn declared_facets(
    caps: &Capabilities,
    requested_policy: Option<&RequestedPolicy>,
) -> Vec<CapabilityFacet> {
    let Capabilities {
        filesystem,
        shell,
        memory,
        git_local,
        scm_remote,
        mcp,
        browser,
        network_egress,
        secrets,
        component_runtime,
        package_lifecycle,
    } = caps;
    let mut out: Vec<CapabilityFacet> = Vec::new();
    if let Some(fs) = filesystem {
        let FilesystemCap {
            ops,
            scopes,
            repo_paths,
            explicit_home_paths,
            sensitive_classes_blocked,
        } = fs;
        if !ops.is_empty() {
            out.push(CapabilityFacet::FilesystemOps);
        }
        if !scopes.is_empty() {
            out.push(CapabilityFacet::FilesystemScopes);
        }
        if !repo_paths.is_empty() {
            out.push(CapabilityFacet::FilesystemRepoPaths);
        }
        if !explicit_home_paths.is_empty() {
            out.push(CapabilityFacet::FilesystemExplicitHomePaths);
        }
        if !sensitive_classes_blocked.is_empty() {
            out.push(CapabilityFacet::FilesystemSensitiveClasses);
        }
    }
    if let Some(sh) = shell {
        let ShellCap {
            level: _,
            allowed_binaries,
            argv_patterns,
            cwd_scopes,
            env_policy,
            network_requires_egress,
        } = sh;
        out.push(CapabilityFacet::ShellLevel);
        if !allowed_binaries.is_empty() {
            out.push(CapabilityFacet::ShellAllowedBinaries);
        }
        if !argv_patterns.is_empty() {
            out.push(CapabilityFacet::ShellArgvPatterns);
        }
        if !cwd_scopes.is_empty() {
            out.push(CapabilityFacet::ShellCwdScopes);
        }
        if env_policy.is_some() {
            out.push(CapabilityFacet::ShellEnvPolicy);
        }
        if network_requires_egress.is_some() {
            out.push(CapabilityFacet::ShellNetworkRequiresEgress);
        }
    }
    if memory.is_some() {
        out.push(CapabilityFacet::Memory);
    }
    if git_local.is_some() {
        out.push(CapabilityFacet::GitLocal);
    }
    if scm_remote.is_some() {
        out.push(CapabilityFacet::ScmRemote);
    }
    if !mcp.is_empty() {
        out.push(CapabilityFacet::Mcp);
    }
    if browser.is_some() {
        out.push(CapabilityFacet::Browser);
    }
    if !network_egress.is_empty() {
        out.push(CapabilityFacet::NetworkEgress);
    }
    if !secrets.is_empty() {
        out.push(CapabilityFacet::Secrets);
    }
    if !component_runtime.is_empty() {
        out.push(CapabilityFacet::ComponentRuntime);
    }
    if package_lifecycle.is_some() {
        out.push(CapabilityFacet::PackageLifecycle);
    }
    if let Some(rp) = requested_policy {
        let RequestedPolicy {
            default_tier,
            rules,
        } = rp;
        // A `default_tier`-only manifest used to be invisible here (and therefore to
        // the compatibility gate and the drift guard). It now reaches enforcement —
        // `effective_install_risk` folds it into the install gate — and gets its own
        // facet so it can never be a silent drop again.
        if default_tier.is_some() {
            out.push(CapabilityFacet::RequestedPolicyDefaultTier);
        }
        if !rules.is_empty() {
            out.push(CapabilityFacet::RequestedPolicyRules);
        }
    }
    out
}

/// The generated per-host enforcement doc. `enforcement_doc_is_current` asserts the
/// committed copy under `docs/even-control-plane/enforcement-matrix.md` matches this
/// byte for byte, so the doc cannot disagree with the code.
pub fn enforcement_matrix_markdown() -> String {
    let mut s = String::new();
    s.push_str("# Even Agent enforcement matrix\n\n");
    s.push_str("> GENERATED by `even_agents::policy::enforcement_matrix_markdown()`. Do not edit by hand.\n");
    s.push_str("> A test (`enforcement_doc_is_current`) fails if this file drifts from the code.\n\n");
    s.push_str("Each declared manifest capability resolves, per host, to one of:\n\n");
    s.push_str("- `enforced` — the host holds the restriction mechanically.\n");
    s.push_str("- `approval-gated` — held behind an explicit approval.\n");
    s.push_str("- `advisory` — declared, recorded, shown on the install card, but not mechanically held.\n");
    s.push_str("- `unsupported` — the host cannot hold it; installs that rely on it are downgraded on the card.\n\n");
    s.push_str("| capability | claude_code | codex | opencode |\n");
    s.push_str("|---|---|---|---|\n");
    for f in CapabilityFacet::ALL {
        s.push_str(&format!(
            "| `{}` | {} | {} | {} |\n",
            f.as_str(),
            enforcement_for(f, Host::ClaudeCode).as_str(),
            enforcement_for(f, Host::Codex).as_str(),
            enforcement_for(f, Host::OpenCode).as_str(),
        ));
    }
    s
}

/// A declared restriction a host cannot hold, surfaced on the install card so the
/// install is never silently rounded up.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct CompatibilityDowngrade {
    pub capability: String,
    pub enforcement: String,
}

/// Even's computed answer to "can this host hold this manifest's declared policy?"
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct CompatibilityReport {
    pub host: String,
    /// What the author asserted in `compatibility`.
    pub author_claims_compatible: bool,
    /// What Even computed: every declared facet is enforced or approval-gated.
    pub computed_compatible: bool,
    /// The declared facets, in stable order.
    pub declared: Vec<String>,
    /// Declared facets this host cannot hold (advisory or unsupported).
    pub downgraded: Vec<CompatibilityDowngrade>,
}

pub fn compatibility_report(m: &AgentManifest, host: Host) -> CompatibilityReport {
    let author_claims_compatible = match host {
        Host::ClaudeCode => m.compatibility.claude_code,
        Host::Codex => m.compatibility.codex,
        Host::OpenCode => m.compatibility.opencode,
    };
    let facets = declared_facets(&m.capabilities, m.requested_policy.as_ref());
    let mut downgraded = Vec::new();
    for f in &facets {
        let e = enforcement_for(*f, host);
        if matches!(e, Enforcement::Advisory | Enforcement::Unsupported) {
            downgraded.push(CompatibilityDowngrade {
                capability: f.as_str().to_string(),
                enforcement: e.as_str().to_string(),
            });
        }
    }
    CompatibilityReport {
        host: host.as_str().to_string(),
        author_claims_compatible,
        computed_compatible: downgraded.is_empty(),
        declared: facets.iter().map(|f| f.as_str().to_string()).collect(),
        downgraded,
    }
}

/// A single human-readable sentence stating what the persisted grants actually
/// allow. This is the sentence the install card is required to make true; it is
/// derived from `PolicyGrants`, not re-read from the manifest, so it cannot drift
/// from what the enforcer compiles. Every class whose effective tier is `deny` is
/// reported as withheld here, mirroring `apply_policy_rules`, so the card never
/// advertises an access a `requested_policy` deny strips at launch.
pub fn describe_grants(g: &PolicyGrants) -> String {
    let mut parts: Vec<String> = Vec::new();
    if class_is_denied(g, "shell") {
        // The deny overrides the declared shell level; render what the enforcer
        // compiles, not what the manifest asked for.
        parts.push("no shell".to_string());
    } else {
        match g.shell_level.as_deref() {
            Some("arbitrary") => parts.push("arbitrary shell".to_string()),
            // `package_manager` is a scoped level, not an alias for arbitrary: the
            // compiler auto-approves only exact declared commands and denies the rest
            // (package managers execute code). The card states exactly that, never a
            // "package manager" scope the enforcer does not hold.
            Some("package_manager") => {
                if g.shell_argv_patterns.is_empty() {
                    parts.push("no shell".to_string());
                } else {
                    parts.push(format!("runs only: {}", g.shell_argv_patterns.join(", ")));
                }
            }
            Some("curated") | Some("build_test") => {
                if !g.shell_argv_patterns.is_empty() {
                    parts.push(format!("runs only: {}", g.shell_argv_patterns.join(", ")));
                } else if !g.shell_allowed_binaries.is_empty() {
                    parts.push(format!("shell: {}", g.shell_allowed_binaries.join(", ")));
                } else {
                    parts.push("no shell".to_string());
                }
            }
            _ => parts.push("no shell".to_string()),
        }
    }
    let fs_denied = class_is_denied(g, "filesystem");
    let mut fs: Vec<String> = Vec::new();
    if !fs_denied {
        if g.fs_read {
            let rp = fs_read_path_patterns(g);
            if rp.is_empty() {
                // Declared read scope but no readable location is a deny, not a
                // blanket grant — the card must not claim a capability the runtime
                // does not hold.
                if fs_is_blanket(g) {
                    fs.push("reads files".to_string());
                } else {
                    fs.push("reads nothing".to_string());
                }
            } else {
                fs.push(format!("reads {}", rp.join(", ")));
            }
        }
        if g.fs_write {
            let wp = fs_write_path_patterns(g);
            if !wp.is_empty() {
                fs.push(format!("writes {}", wp.join(", ")));
            } else if fs_is_blanket(g) {
                fs.push("writes files".to_string());
            } else {
                fs.push("writes nothing".to_string());
            }
        }
    }
    if fs_denied {
        parts.push("no filesystem".to_string());
    } else if !fs.is_empty() {
        parts.push(fs.join("; "));
    }
    if class_is_denied(g, "network_egress") || class_is_denied(g, "browser") {
        // A deny on either egress class removes WebFetch/WebSearch for both, so
        // the card reports no network even when hosts were declared.
        parts.push("no network".to_string());
    } else if g.web_domains.is_empty() {
        parts.push("no network".to_string());
    } else {
        parts.push(format!("network: {}", g.web_domains.join(", ")));
    }
    if class_is_denied(g, "mcp") {
        parts.push("no MCP tools".to_string());
    } else if !g.mcp_tools.is_empty() {
        parts.push(format!("{} MCP tool(s)", g.mcp_tools.len()));
    }
    parts.join("; ")
}

/// What a user reads on an install's card. `auto_mode` is surfaced here as a
/// declared, audited state — the whole allowlist is bypassed when it is on, and the
/// card says so rather than silently contradicting the policy sentence.
#[derive(Clone, Debug, Serialize, PartialEq, Eq)]
pub struct InstallCard {
    /// `Some` for a record with a grant snapshot; `None` for a legacy record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<String>,
    pub auto_mode: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auto_mode_notice: Option<String>,
}

pub const AUTO_MODE_NOTICE: &str =
    "Auto mode is ON: this agent runs the host's tools WITHOUT asking, beyond the declared policy. \
     Credential paths stay denied. Every flip is recorded in the audit ledger.";

pub fn install_card(record: &InstallRecord) -> InstallCard {
    let policy = record.policy_grants.as_ref().map(describe_grants);
    InstallCard {
        policy,
        auto_mode: record.auto_mode,
        auto_mode_notice: if record.auto_mode {
            Some(AUTO_MODE_NOTICE.to_string())
        } else {
            None
        },
    }
}

/// Credential paths denied to file tools even when filesystem access is granted.
pub(crate) const SENSITIVE_PATHS: &[&str] = &[
    "**/.env",
    "**/.env.*",
    "**/.ssh/**",
    "**/.aws/**",
    "**/.git-credentials",
    "**/.netrc",
];

/// The one blanket/scope predicate every host compiler must share. True only when
/// a record captured NO filesystem location at all (a legacy record), so reads and
/// writes both fall back to blanket tools. A record that declares any scope, an
/// explicit home path, OR a bare `repo_paths` list — which the compiler ignores
/// without the `repo_paths` scope alias — resolves to no location for that
/// operation and must get NOTHING: treating it as blanket would grant the widest
/// possible access from the narrowest declaration, and would let an empty
/// intersection escape both parties' confinement. Keeping this a single predicate
/// for both operations is deliberate: a `repo_paths` declaration must not be read
/// as "unrestricted" on either side of the read/write split. This is the predicate
/// the GST-12 leak and the opencode re-appearance both came from; every host must
/// call it rather than open-code the comparison
/// (`no_host_compiler_carries_a_private_blanket_predicate`).
fn fs_is_blanket(g: &PolicyGrants) -> bool {
    g.fs_scopes.is_empty() && g.fs_explicit_home_paths.is_empty() && g.fs_repo_paths.is_empty()
}

/// Read-scope path patterns for a scoped record. Empty means EITHER "no scope
/// captured" (a legacy record, which then gets blanket reads) OR "scopes declared
/// but no readable location" (a deny). `fs_is_blanket` distinguishes them;
/// conflating the two is how a grant intersection could widen reads to the whole
/// filesystem.
fn fs_read_path_patterns(g: &PolicyGrants) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let has_home_scope = g.fs_scopes.iter().any(|s| s == "explicit_home_paths");
    for s in &g.fs_scopes {
        match s.as_str() {
            "package" => out.push("~/.even/agent-packages/**".to_string()),
            "runtime" => out.push("~/.even/**".to_string()),
            "worktree" | "repo" => out.push("./**".to_string()),
            "repo_paths" => out.extend(g.fs_repo_paths.iter().cloned()),
            "temp" => out.push("/tmp/**".to_string()),
            "explicit_home_paths" => out.extend(g.fs_explicit_home_paths.iter().cloned()),
            _ => {}
        }
    }
    // `explicit_home_paths` may be declared as a bare list without the scope alias.
    if !has_home_scope {
        out.extend(g.fs_explicit_home_paths.iter().cloned());
    }
    sort_dedup(&mut out);
    out
}

/// Write-scope path patterns. A bare `repo` scope is READ-ONLY: writes are only
/// granted inside a named location (`explicit_home_paths`, `repo_paths`, `temp`,
/// the package/runtime dir, or the worktree). That is what makes "reads the repo,
/// writes ~/.even/out" containable and keeps a repo-read+home-write agent from
/// writing the repo.
fn fs_write_path_patterns(g: &PolicyGrants) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let has_home_scope = g.fs_scopes.iter().any(|s| s == "explicit_home_paths");
    for s in &g.fs_scopes {
        match s.as_str() {
            "package" => out.push("~/.even/agent-packages/**".to_string()),
            "runtime" => out.push("~/.even/**".to_string()),
            "worktree" => out.push("./**".to_string()),
            "repo_paths" => out.extend(g.fs_repo_paths.iter().cloned()),
            "temp" => out.push("/tmp/**".to_string()),
            "explicit_home_paths" => out.extend(g.fs_explicit_home_paths.iter().cloned()),
            // `repo` is intentionally absent: name writable paths via `repo_paths`.
            _ => {}
        }
    }
    if !has_home_scope {
        out.extend(g.fs_explicit_home_paths.iter().cloned());
    }
    sort_dedup(&mut out);
    out
}

fn sort_dedup(v: &mut Vec<String>) {
    v.sort();
    v.dedup();
}

/// Tier precedence: deny > elevated > approve > audit > allow.
fn tier_rank(tier: &str) -> u8 {
    match tier {
        "deny" => 4,
        "elevated" => 3,
        "approve" => 2,
        "audit" => 1,
        _ => 0,
    }
}

/// Effective tier for an action class across all declared rules. The MAX rank wins,
/// so a deny beats a conflicting allow regardless of declaration order or a broader
/// allow declared elsewhere.
fn effective_tier(g: &PolicyGrants, action_class: &str) -> u8 {
    g.policy_rules
        .iter()
        .filter(|r| r.action_class == action_class)
        .map(|r| tier_rank(&r.tier))
        .max()
        .unwrap_or(0)
}

/// True when a class's effective tier is a deny. The single source of truth shared
/// by `apply_policy_rules` (the compiler) and `describe_grants` (the install card),
/// so the advertised sentence cannot drift from the enforced allowlist.
fn class_is_denied(g: &PolicyGrants, action_class: &str) -> bool {
    effective_tier(g, action_class) >= tier_rank("deny")
}

/// Claude tools a class-level deny removes. Classes with no claude-native surface
/// are enforced at the MCP boundary / gate hook instead.
fn denied_tools_for_class(action_class: &str) -> &'static [&'static str] {
    match action_class {
        // `LS` is a bare tool granted alongside scoped reads (and in the legacy
        // blanket case), so a filesystem deny must remove it too or the deny leaks
        // a directory listing after the rule pass.
        "filesystem" => &["Read", "Glob", "Grep", "Edit", "Write", "LS"],
        "shell" => &["Bash"],
        "network_egress" | "browser" => &["WebFetch", "WebSearch"],
        _ => &[],
    }
}

/// Apply requested_policy rules: any class whose effective tier is `deny` has its
/// claude tools removed from the allowlist and explicitly denied, overriding a
/// capability allow (deny always wins, in any declaration order).
fn apply_policy_rules(g: &PolicyGrants, allowed: &mut Vec<String>, disallowed: &mut Vec<String>) {
    for class in [
        "filesystem",
        "shell",
        "git_local",
        "scm_remote",
        "mcp",
        "browser",
        "network_egress",
        "secrets",
        "component_runtime",
        "package_lifecycle",
    ] {
        if class_is_denied(g, class) {
            for t in denied_tools_for_class(class) {
                let prefix = format!("{t}(");
                allowed.retain(|a| a.as_str() != *t && !a.starts_with(prefix.as_str()));
                disallowed.push((*t).to_string());
            }
        }
    }
}

/// Translate persisted grants into Claude Code CLI permission flags. permission-mode is
/// always `default` (never bypass): only allow-listed tools run in `-p` mode. Returns a
/// flat arg vector ready to splice before `-p`. Comma-joined lists are safe because no
/// generated tool pattern contains a comma.
pub fn claude_permission_args(g: &PolicyGrants) -> Vec<String> {
    let mut allowed: Vec<String> = Vec::new();
    let mut disallowed: Vec<String> = Vec::new();

    let read_paths = fs_read_path_patterns(g);
    let write_paths = fs_write_path_patterns(g);

    if g.fs_read {
        if !read_paths.is_empty() {
            allowed.push("LS".to_string());
            for p in &read_paths {
                allowed.push(format!("Read({p})"));
                allowed.push(format!("Glob({p})"));
                allowed.push(format!("Grep({p})"));
            }
        } else if fs_is_blanket(g) {
            // Legacy record with no scope capture: preserve the coarse grant.
            for t in ["Read", "Glob", "Grep", "LS"] {
                allowed.push(t.to_string());
            }
        }
        // A scoped (or bare-repo_paths) record that resolves to no readable
        // location gets NO reads. Never fall through to blanket tools here: an
        // intersection can empty a named-path list, and blanket reads would
        // escape both parties.
    }
    if g.fs_write {
        if !write_paths.is_empty() {
            for p in &write_paths {
                allowed.push(format!("Edit({p})"));
                allowed.push(format!("Write({p})"));
            }
        } else if fs_is_blanket(g) {
            // Legacy record with no scope capture: preserve the coarse grant.
            for t in ["Edit", "Write"] {
                allowed.push(t.to_string());
            }
        }
        // A scoped record with no writable location gets NO file writes.
    }

    match g.shell_level.as_deref() {
        Some("arbitrary") => allowed.push("Bash".to_string()),
        // `package_manager` is NOT `arbitrary`. Package managers execute code, so
        // the level alone is never a grant: only exact declared commands are
        // auto-approved. With none declared the design says NeedsApproval; this
        // compiler has no approval path, so it denies — never bare `Bash`. A
        // binary allowlist is deliberately NOT widened here for the same reason
        // `_codex-s4.md` requires exact commands.
        Some("package_manager") => {
            if g.shell_argv_patterns.is_empty() {
                disallowed.push("Bash".to_string());
            } else {
                for p in &g.shell_argv_patterns {
                    allowed.push(format!("Bash({p})"));
                }
            }
        }
        Some("curated") | Some("build_test") => {
            if !g.shell_argv_patterns.is_empty() {
                // Exact declared commands ONLY. No `Bash(<bin>:*)` widening: the
                // binary allowlist is a hint; argv_patterns is the grant. Everything
                // else stays auto-denied by `--permission-mode default`.
                for p in &g.shell_argv_patterns {
                    allowed.push(format!("Bash({p})"));
                }
            } else if g.shell_allowed_binaries.is_empty() {
                disallowed.push("Bash".to_string());
            } else {
                for b in &g.shell_allowed_binaries {
                    allowed.push(format!("Bash({}:*)", b));
                }
            }
        }
        // "none" or unset -> no shell.
        _ => disallowed.push("Bash".to_string()),
    }

    for t in &g.mcp_tools {
        if t.method == "*" || t.method.is_empty() {
            allowed.push(format!("mcp__{}", t.server));
        } else {
            allowed.push(format!("mcp__{}__{}", t.server, t.method));
        }
    }

    if g.web_domains.is_empty() {
        disallowed.push("WebFetch".to_string());
        disallowed.push("WebSearch".to_string());
    } else {
        for d in &g.web_domains {
            allowed.push(format!("WebFetch(domain:{})", d));
        }
        // Untargeted search is broad egress; deny unless the package has arbitrary shell anyway.
        if !matches!(g.shell_level.as_deref(), Some("arbitrary")) {
            disallowed.push("WebSearch".to_string());
        }
    }

    // Belt-and-suspenders: deny credential files to whichever file tools are granted.
    if g.fs_read {
        for p in SENSITIVE_PATHS {
            disallowed.push(format!("Read({})", p));
        }
    }
    if g.fs_write {
        for p in SENSITIVE_PATHS {
            disallowed.push(format!("Edit({})", p));
            disallowed.push(format!("Write({})", p));
        }
    }

    // requested_policy: deny always wins over a capability allow, in any order.
    apply_policy_rules(g, &mut allowed, &mut disallowed);

    sort_dedup(&mut allowed);
    sort_dedup(&mut disallowed);

    let mut args = vec!["--permission-mode".to_string(), "default".to_string()];
    if !allowed.is_empty() {
        args.push("--allowedTools".to_string());
        args.push(allowed.join(","));
    }
    if !disallowed.is_empty() {
        args.push("--disallowedTools".to_string());
        args.push(disallowed.join(","));
    }
    args
}

/// Flags for a LEGACY record with no grant snapshot: no allowlist (the gate hook
/// supervises its calls per-tool), but the credential-path denies STILL apply — a
/// record predating enforcement is not a license to read ~/.ssh.
pub fn claude_legacy_args() -> Vec<String> {
    let mut disallowed: Vec<String> = Vec::new();
    for p in SENSITIVE_PATHS {
        disallowed.push(format!("Read({})", p));
        disallowed.push(format!("Edit({})", p));
        disallowed.push(format!("Write({})", p));
    }
    vec!["--disallowedTools".to_string(), disallowed.join(",")]
}

/// Flags for user-enabled auto mode: the agent's own permission prompts are bypassed
/// entirely (no per-tool allowlist, nothing waits for approval). The credential-path
/// denies stay — auto mode hands the agent the workspace, not the user's keys.
pub fn claude_bypass_args() -> Vec<String> {
    let mut disallowed: Vec<String> = Vec::new();
    for p in SENSITIVE_PATHS {
        disallowed.push(format!("Read({})", p));
        disallowed.push(format!("Edit({})", p));
        disallowed.push(format!("Write({})", p));
    }
    vec![
        "--permission-mode".to_string(),
        "bypassPermissions".to_string(),
        "--disallowedTools".to_string(),
        disallowed.join(","),
    ]
}

// ---------------- R2: codex + opencode host compilers ----------------
//
// R1 compiled the signed policy for claude only; the other two installed-agent
// hosts ran with permissions switched off. R2 emits each host's OWN native
// restriction surface, verified against the CLI version the app pins:
//
//   - opencode 1.18.x — the `permission` block (tool-keyed glob rules, last match
//     wins), injected per run via `OPENCODE_CONFIG_CONTENT`.
//   - codex 0.155.x — the `permissions.<name>` filesystem profile via `-c`
//     overrides. It is codex's ONLY surface that can express a credential
//     read-deny (`**/.ssh/** = deny` + `glob_scan_max_depth`). Because a
//     permission profile does not compose with the older `sandbox_mode` settings
//     (openai/codex#36448), the profile selects its base with `extends` and this
//     compiler NEVER also passes `--sandbox`/`sandbox_mode`. `danger-full-access`
//     is never produced.
//
// Both are generated from `PolicyGrants`, never hand-authored, so the install
// card and the runtime cannot disagree. Where a host cannot express a
// restriction, `enforcement_for` reports it `advisory`/`unsupported` and the
// compiler fails closed rather than silently rounding up.

/// JSON-string-escape a value for the hand-ordered config documents below.
/// `serde_json` is used so a manifest-supplied pattern with a quote or backslash
/// cannot break out of its JSON string.
fn json_str(s: &str) -> String {
    serde_json::to_string(s).unwrap_or_else(|_| "\"\"".to_string())
}

/// Credential-path denies shared by every host, in negated (host-neutral) glob
/// form. The runtime guarantee: an agent may never read the user's keys.
fn opencode_sensitive_read_entries() -> Vec<String> {
    SENSITIVE_PATHS.iter().map(|p| format!("{}:\"deny\"", json_str(p))).collect()
}

/// opencode matches location-relative paths without a `./` prefix (unlike
/// claude's `Read(./**)`), so translate the repo-wide pattern to `**`.
fn opencode_path_allow(p: &str) -> String {
    if p == "./**" {
        "**".to_string()
    } else {
        p.to_string()
    }
}

/// Resolve one opencode path-tool permission value (read/edit/glob). Catch-all
/// first so both the allowlist and the credential denies that follow can only
/// narrow; credential denies are appended LAST because the last matching rule
/// wins, which is what makes them unbypassable by a broader allow.
fn opencode_path_rules(granted: bool, allow_paths: &[String], legacy_unscoped: bool) -> String {
    if !granted {
        return "\"deny\"".to_string();
    }
    let mut rules: Vec<String> = Vec::new();
    if allow_paths.is_empty() && legacy_unscoped {
        // A legacy record with no scope capture: preserve the coarse grant, but
        // credential paths still lose (they are appended below and match last).
        rules.push("\"*\":\"allow\"".to_string());
    } else {
        rules.push("\"*\":\"deny\"".to_string());
        for p in allow_paths {
            rules.push(format!("{}:\"allow\"", json_str(&opencode_path_allow(p))));
        }
    }
    rules.extend(opencode_sensitive_read_entries());
    format!("{{{}}}", rules.join(","))
}

/// opencode's `bash` permission value from the declared shell capability.
fn opencode_bash_rule(g: &PolicyGrants, shell_denied: bool) -> String {
    if shell_denied {
        return "\"deny\"".to_string();
    }
    match g.shell_level.as_deref() {
        Some("arbitrary") | Some("package_manager") => "\"allow\"".to_string(),
        Some("curated") | Some("build_test") => {
            if !g.shell_argv_patterns.is_empty() {
                let mut rules = vec!["\"*\":\"deny\"".to_string()];
                for p in &g.shell_argv_patterns {
                    rules.push(format!("{}:\"allow\"", json_str(p)));
                }
                format!("{{{}}}", rules.join(","))
            } else if !g.shell_allowed_binaries.is_empty() {
                let mut rules = vec!["\"*\":\"deny\"".to_string()];
                for b in &g.shell_allowed_binaries {
                    rules.push(format!("{}:\"allow\"", json_str(&format!("{b} *"))));
                }
                format!("{{{}}}", rules.join(","))
            } else {
                "\"deny\"".to_string()
            }
        }
        _ => "\"deny\"".to_string(),
    }
}

/// The `EVEN_AGENT_BASH_MODE` signal the opencode gate hook consumes as
/// defense-in-depth: `deny` (no shell), `allowlist` (only EVEN_AGENT_BASH_ALLOW),
/// or `any` (the gate falls back to its risky-pattern heuristic).
pub fn opencode_bash_mode(g: &PolicyGrants) -> String {
    if effective_tier(g, "shell") >= tier_rank("deny") {
        return "deny".to_string();
    }
    match g.shell_level.as_deref() {
        Some("arbitrary") | Some("package_manager") => "any".to_string(),
        Some("curated") | Some("build_test")
            if !g.shell_argv_patterns.is_empty() || !g.shell_allowed_binaries.is_empty() =>
        {
            "allowlist".to_string()
        }
        _ => "deny".to_string(),
    }
}

/// The newline-joined command allowlist backing `EVEN_AGENT_BASH_ALLOW`.
pub fn opencode_bash_allow(g: &PolicyGrants) -> String {
    let mut out: Vec<String> = Vec::new();
    if !g.shell_argv_patterns.is_empty() {
        out.extend(g.shell_argv_patterns.iter().cloned());
    } else {
        for b in &g.shell_allowed_binaries {
            out.push(format!("{b} *"));
        }
    }
    out.join("\n")
}

/// The external paths an agent is allowed to touch outside its project. opencode
/// consults `external_directory` *before* the read/edit rule, so without an
/// explicit allow here every `~/.even/out` grant would be denied.
fn opencode_external_directory_rules(g: &PolicyGrants) -> String {
    let mut paths: Vec<String> = Vec::new();
    for p in fs_read_path_patterns(g).into_iter().chain(fs_write_path_patterns(g)) {
        if p.starts_with('~') || p.starts_with('/') {
            paths.push(p);
        }
    }
    sort_dedup(&mut paths);
    let mut rules = vec!["\"*\":\"deny\"".to_string()];
    for p in &paths {
        rules.push(format!("{}:\"allow\"", json_str(p)));
    }
    format!("{{{}}}", rules.join(","))
}

/// Compile an install's grants into opencode's inline `permission` config.
///
/// This is the whole opencode surface: `read`/`edit` path rules, a `bash`
/// allowlist, the MCP `<server>_<tool>` allowlist, and a top-level `*: deny` so
/// no un-declared tool (including an MCP tool from an undeclared server) can run.
/// Non-file built-ins the agent needs are re-allowed explicitly. `webfetch` and
/// `websearch` are scalar-only on 1.18.x, so there is no domain allowlist to
/// build; they stay denied and the matrix reports `network_egress` advisory.
pub fn opencode_config_json(g: &PolicyGrants) -> String {
    let mut items: Vec<String> = Vec::new();
    // Deny anything not named below — this is what makes the MCP allowlist and
    // the shell allowlist real rather than additive.
    items.push("\"*\":\"deny\"".to_string());

    let fs_denied = effective_tier(g, "filesystem") >= tier_rank("deny");
    // Only a record that captured NO filesystem location at all may fall back to
    // a blanket allow. A bare `repo_paths` list (declared without the
    // `repo_paths` scope alias) compiles to no allow path, so folding it into
    // this predicate makes that shape a deny instead of re-opening the R3
    // intersection leak as whole-project read/write.
    let read_legacy = fs_is_blanket(g);
    items.push(format!(
        "\"read\":{}",
        if fs_denied {
            "\"deny\"".to_string()
        } else {
            opencode_path_rules(g.fs_read, &fs_read_path_patterns(g), read_legacy)
        }
    ));
    items.push(format!(
        "\"edit\":{}",
        if fs_denied {
            "\"deny\"".to_string()
        } else {
            opencode_path_rules(g.fs_write, &fs_write_path_patterns(g), read_legacy)
        }
    ));
    // glob matches the requested glob pattern, not a path, so it cannot leak file
    // contents; allow it only when reads are granted. grep matches the search
    // regex, so it CAN reach a denied file: fail closed.
    items.push(format!("\"glob\":{}", if g.fs_read && !fs_denied { "\"allow\"" } else { "\"deny\"" }));
    items.push("\"grep\":\"deny\"".to_string());
    let shell_denied = effective_tier(g, "shell") >= tier_rank("deny");
    items.push(format!("\"bash\":{}", opencode_bash_rule(g, shell_denied)));
    items.push("\"webfetch\":\"deny\"".to_string());
    items.push("\"websearch\":\"deny\"".to_string());
    // Built-ins the agent needs to function; the top-level deny would kill them.
    // Subagents are denied: a subagent could otherwise escape the caller's grants.
    items.push("\"todowrite\":\"allow\"".to_string());
    items.push("\"skill\":\"allow\"".to_string());
    items.push("\"question\":\"allow\"".to_string());
    items.push("\"lsp\":\"allow\"".to_string());
    items.push("\"task\":\"deny\"".to_string());
    items.push(format!("\"external_directory\":{}", opencode_external_directory_rules(g)));
    for t in &g.mcp_tools {
        let key = if t.method == "*" || t.method.is_empty() {
            format!("{}_*", t.server)
        } else {
            format!("{}_{}", t.server, t.method)
        };
        items.push(format!("{}:\"allow\"", json_str(&key)));
    }
    format!(
        "{{\"$schema\":\"https://opencode.ai/config.json\",\"permission\":{{{}}}}}",
        items.join(",")
    )
}

/// opencode config for a record with no grant snapshot or user-enabled auto mode:
/// the whole allowlist is bypassed, but the credential-path denies stay. Auto
/// mode hands the agent the workspace, not the user's keys.
///
/// `grep` matches the search regex and `bash` runs an arbitrary command, so
/// neither can be scoped to the `read`/`edit` path rules — under the pinned
/// opencode both could read a denied credential file (`grep ... ~/.ssh`,
/// `bash "cat ~/.ssh/..."`). They are denied outright rather than left on the
/// top-level `*: allow`, which is what made this "credential-deny" config leak
/// credentials.
pub fn opencode_credential_deny_config_json() -> String {
    let deny = opencode_sensitive_read_entries().join(",");
    format!(
        "{{\"$schema\":\"https://opencode.ai/config.json\",\"permission\":{{\"*\":\"allow\",\
         \"read\":{{\"*\":\"allow\",{deny}}},\"edit\":{{\"*\":\"allow\",{deny}}},\
         \"grep\":\"deny\",\"bash\":\"deny\",\
         \"webfetch\":\"allow\",\"websearch\":\"allow\"}}}}"
    )
}

/// Permission layer for a Kilo pane Even launches (Kilo is an OpenCode fork and
/// takes the same schema). A person is watching the pane, so commands, searches
/// and edits ask instead of being denied; the credential paths stay denied.
pub fn kilo_ask_config_json() -> String {
    let deny = opencode_sensitive_read_entries().join(",");
    format!(
        "{{\"$schema\":\"https://app.kilo.ai/config.json\",\"permission\":{{\"bash\":\"ask\",\"grep\":\"ask\",\
         \"edit\":{{\"*\":\"ask\",{deny}}},\"read\":{{\"*\":\"allow\",{deny}}}}}}}"
    )
}

fn codex_profile() -> &'static str {
    "even-run"
}

/// TOML basic-string escape for the hand-built codex `-c` inline tables.
/// serde_json emits exactly the escapes TOML basic strings accept (`\"`, `\\`,
/// `\n`, `\t`, `\uXXXX`), so a manifest-supplied glob containing a quote or
/// backslash cannot break out of the table.
fn toml_str(s: &str) -> String {
    json_str(s)
}

/// The `permissions.<name>.filesystem` inline TOML table. codex parses each
/// `-c` value as TOML, so entries MUST be `key = value` (not the JSON
/// `key: value` shape) or codex rejects the whole config with
/// `invalid type: string ..., expected struct FilesystemPermissionsToml`.
///
/// Credential denies (aligned with `SENSITIVE_PATHS`) are inserted first: a
/// `BTreeMap` plus `entry().or_insert()` means a manifest-declared write for the
/// same key cannot override a deny and no duplicate key is ever emitted.
/// Workspace-relative rules live under the `:workspace_roots` token; home-rooted
/// rules are absolute `~/...` keys.
fn codex_filesystem_table(write_paths: &[String], repo_paths: &[String]) -> String {
    use std::collections::BTreeMap;
    let mut top: BTreeMap<String, &'static str> = BTreeMap::new();
    let mut ws: BTreeMap<String, &'static str> = BTreeMap::new();
    for p in SENSITIVE_PATHS {
        ws.insert((*p).to_string(), "deny");
        if let Some(rel) = p.strip_prefix("**/") {
            top.insert(format!("~/{rel}"), "deny");
        }
    }
    for p in write_paths {
        if p == "./**" {
            // The cwd is writable through the `:workspace` base already.
            continue;
        }
        if p.starts_with('~') || p.starts_with('/') {
            top.entry(p.clone()).or_insert("write");
        } else {
            ws.entry(p.clone()).or_insert("write");
        }
    }
    for p in repo_paths {
        ws.entry(p.clone()).or_insert("write");
    }

    let mut entries: Vec<String> = vec!["\"glob_scan_max_depth\" = 3".to_string()];
    for (k, v) in &top {
        entries.push(format!("{} = \"{}\"", toml_str(k), v));
    }
    if !ws.is_empty() {
        let inner: Vec<String> =
            ws.iter().map(|(k, v)| format!("{} = \"{}\"", toml_str(k), v)).collect();
        entries.push(format!("{} = {{{}}}", toml_str(":workspace_roots"), inner.join(", ")));
    }
    format!("{{{}}}", entries.join(", "))
}

/// The codex filesystem table for a helper's absolute write folders (see
/// `helper_perms::codex_args`); credential denies included.
pub(crate) fn codex_filesystem_table_pub(write_paths: &[String]) -> String {
    codex_filesystem_table(write_paths, &[])
}

/// The profile base. A whole-workspace write (`:workspace`) is only needed when
/// the agent may write the worktree root (`worktree` scope) or when the record
/// captured no location at all (legacy, coarse grant). A `repo_paths`, home or
/// temp write is emitted as a narrow filesystem entry, so the base stays
/// `:read-only` and a declared write location can never widen to the whole
/// workspace.
fn codex_base(g: &PolicyGrants) -> &'static str {
    let writes_workspace_root =
        g.fs_write && (g.fs_scopes.iter().any(|s| s == "worktree") || fs_is_blanket(g));
    if writes_workspace_root {
        ":workspace"
    } else {
        ":read-only"
    }
}

/// Compile an install's grants into codex `-c` args. The base sandbox is chosen
/// with `extends` (`:workspace` only for a worktree/legacy write, else
/// `:read-only`), writable locations become profile filesystem entries, and
/// network is an all-or-nothing switch (codex has no per-domain allowlist in
/// this surface, so `network_egress` is reported advisory). Never emits
/// `sandbox_mode` or `danger-full-access`, which sidesteps the
/// `default_permissions` footgun.
///
/// A `requested_policy` filesystem/shell deny has no codex-native surface (the
/// profile cannot express "no filesystem reads" or "no shell"), so the
/// enforcement matrix marks codex `requested_policy.rules` advisory rather than
/// claiming a deny it does not hold. Network/browser denies ARE applied here.
pub fn codex_policy_args(g: &PolicyGrants, allow_network: bool) -> Vec<String> {
    let profile = codex_profile();
    let mut args: Vec<String> = Vec::new();
    let mut push = |k: String, v: String| {
        args.push("-c".to_string());
        args.push(format!("{k}={v}"));
    };
    push("default_permissions".to_string(), format!("\"{profile}\""));
    push(format!("permissions.{profile}.extends"), format!("\"{}\"", codex_base(g)));

    let (write_paths, repo_paths) = if g.fs_write {
        (fs_write_path_patterns(g), g.fs_repo_paths.clone())
    } else {
        (Vec::new(), Vec::new())
    };
    push(
        format!("permissions.{profile}.filesystem"),
        codex_filesystem_table(&write_paths, &repo_paths),
    );

    let net = (allow_network || !g.web_domains.is_empty())
        && effective_tier(g, "network_egress") < tier_rank("deny")
        && effective_tier(g, "browser") < tier_rank("deny");
    push(
        format!("permissions.{profile}.network.enabled"),
        if net { "true" } else { "false" }.to_string(),
    );
    // Non-interactive: never wait on a human. The profile is the boundary.
    push("approval_policy".to_string(), "\"never\"".to_string());
    args
}

/// codex args for a legacy record / auto mode: workspace-write with the
/// credential denies intact, never `danger-full-access`.
pub fn codex_credential_deny_args(allow_network: bool) -> Vec<String> {
    let profile = codex_profile();
    let mut args: Vec<String> = Vec::new();
    let mut push = |k: String, v: String| {
        args.push("-c".to_string());
        args.push(format!("{k}={v}"));
    };
    push("default_permissions".to_string(), format!("\"{profile}\""));
    push(format!("permissions.{profile}.extends"), "\":workspace\"".to_string());
    push(
        format!("permissions.{profile}.filesystem"),
        codex_filesystem_table(&[], &[]),
    );
    push(
        format!("permissions.{profile}.network.enabled"),
        if allow_network { "true" } else { "false" }.to_string(),
    );
    push("approval_policy".to_string(), "\"never\"".to_string());
    args
}

/// codex args for bypass mode (see `crate::bypass`): never ask, write anywhere
/// on disk, network on. The credential read-denies stay in the profile (a
/// `"/" = "write"` entry does not override a narrower deny; verified with
/// `codex sandbox` on codex-cli 0.172). Still a permission profile, never
/// `sandbox_mode`/`danger-full-access`.
pub fn codex_bypass_args() -> Vec<String> {
    let profile = codex_profile();
    let mut args: Vec<String> = Vec::new();
    let mut push = |k: String, v: String| {
        args.push("-c".to_string());
        args.push(format!("{k}={v}"));
    };
    push("default_permissions".to_string(), format!("\"{profile}\""));
    push(format!("permissions.{profile}.extends"), "\":workspace\"".to_string());
    push(
        format!("permissions.{profile}.filesystem"),
        codex_filesystem_table(&["/".to_string()], &[]),
    );
    push(format!("permissions.{profile}.network.enabled"), "true".to_string());
    push("approval_policy".to_string(), "\"never\"".to_string());
    args
}

/// Bypass-mode MCP approvals for codex: every configured server auto-approves
/// every tool, risky-by-name ones included (no "prompt" overrides, which a
/// headless codex run would refuse).
pub fn codex_mcp_bypass_approval_args(configured: &std::collections::BTreeSet<String>) -> Vec<String> {
    configured
        .iter()
        .flat_map(|server| {
            [
                "-c".to_string(),
                format!("mcp_servers.{}.default_tools_approval_mode=\"approve\"", toml_key(server)),
            ]
        })
        .collect()
}

/// opencode `permission` block for bypass mode: everything allowed, shell and
/// grep included, with reads and edits of credential paths still denied.
pub fn opencode_bypass_config_json() -> String {
    let deny = opencode_sensitive_read_entries().join(",");
    format!(
        "{{\"$schema\":\"https://opencode.ai/config.json\",\"permission\":{{\"*\":\"allow\",\
         \"read\":{{\"*\":\"allow\",{deny}}},\"edit\":{{\"*\":\"allow\",{deny}}},\
         \"grep\":\"allow\",\"bash\":\"allow\",\
         \"webfetch\":\"allow\",\"websearch\":\"allow\"}}}}"
    )
}

/// Even's own MCP servers, as registered in every agent CLI's config.
pub const EVEN_MCP_SERVERS: &[&str] = &["even", "even-memory", "even-connect"];

/// Risky by name: the same words the gate hook's RISKY_MCP pattern pauses on
/// (even-gate.mjs). Matched as whole `_`-separated words of the tool name.
pub fn risky_mcp_name(name: &str) -> bool {
    const WORDS: &[&str] = &[
        "delete", "drop", "destroy", "deploy", "reset", "truncate", "execute_sql",
        "apply_migration", "merge_branch", "pause", "restore", "forget", "wipe",
    ];
    let n = format!("_{}_", name.to_ascii_lowercase());
    WORDS.iter().any(|w| n.contains(&format!("_{w}_")))
}

/// Even's own tools that are risky by name, per server. Codex runs no hooks, so
/// these get Codex's "prompt" mode, which a headless run refuses. A test in
/// agents.rs checks this list against the servers' sources.
pub const EVEN_RISKY_MCP_TOOLS: &[(&str, &str)] = &[("even", "even_computer_delete"), ("even-memory", "memory_forget")];

/// Codex 0.14x cancels every MCP tool call in a headless run unless the server
/// (or tool) is set to auto-approve, even with approval_policy="never". These
/// `-c` overrides approve what Even would let through: with no grant snapshot
/// (the assistant, phone chats, auto mode, legacy records) Even's own servers;
/// with grants, only the granted servers and tools. Risky-by-name tools are
/// never approved. Only servers present in Codex's config are named, since an
/// override for a missing server would define a broken one.
pub fn codex_mcp_approval_args(configured: &std::collections::BTreeSet<String>, grants: Option<&PolicyGrants>) -> Vec<String> {
    let mut args: Vec<String> = Vec::new();
    let mut push = |k: String, v: &str| {
        args.push("-c".to_string());
        args.push(format!("{k}=\"{v}\""));
    };
    let key = |server: &str| format!("mcp_servers.{}", toml_key(server));
    let mut whole: Vec<String> = Vec::new();
    let mut single: Vec<(String, String)> = Vec::new();
    match grants {
        None => whole.extend(EVEN_MCP_SERVERS.iter().map(|s| s.to_string())),
        Some(g) => {
            for t in &g.mcp_tools {
                if t.method == "*" || t.method.is_empty() {
                    whole.push(t.server.clone());
                } else if !risky_mcp_name(&t.method) {
                    single.push((t.server.clone(), t.method.clone()));
                }
            }
        }
    }
    whole.sort();
    whole.dedup();
    for server in whole.iter().filter(|s| configured.contains(*s)) {
        push(format!("{}.default_tools_approval_mode", key(server)), "approve");
        for (s, tool) in EVEN_RISKY_MCP_TOOLS {
            if s == server {
                push(format!("{}.tools.{}.approval_mode", key(server), toml_key(tool)), "prompt");
            }
        }
    }
    for (server, tool) in single.iter().filter(|(s, _)| configured.contains(s)) {
        push(format!("{}.tools.{}.approval_mode", key(server), toml_key(tool)), "approve");
    }
    args
}

/// Codex starts MCP servers with a scrubbed environment, so the variables that
/// tie a call to its Even run (which bridge, which run, which agent, the run's
/// token) never reach Even's own servers. Forward them by name.
pub fn codex_even_mcp_env_args(configured: &std::collections::BTreeSet<String>) -> Vec<String> {
    let vars = ["EVEN_BRIDGE_FILE", "EVEN_AGENT_RUN", "EVEN_AGENT_IDENTITY", crate::even_agents::run_tokens::TOKEN_ENV];
    let list = vars.iter().map(|v| format!("\"{v}\"")).collect::<Vec<_>>().join(",");
    let mut args = Vec::new();
    for server in EVEN_MCP_SERVERS.iter().filter(|s| configured.contains(**s)) {
        args.push("-c".to_string());
        args.push(format!("mcp_servers.{}.env_vars=[{list}]", toml_key(server)));
    }
    args
}

/// A TOML dotted-key segment: bare when it can be, quoted otherwise.
fn toml_key(k: &str) -> String {
    if !k.is_empty() && k.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        k.to_string()
    } else {
        format!("\"{}\"", k.replace('\\', "\\\\").replace('"', "\\\""))
    }
}

/// The deny-by-default SecretPolicy the broker runs before releasing any secret,
/// backed by the install's declared capabilities. Replaces PermissiveDevPolicy.
pub struct CapabilitySecretPolicy;

impl crate::even_agents::secrets::SecretPolicy for CapabilitySecretPolicy {
    fn check(&self, req: &crate::even_agents::secrets::ResolveRequest) -> Result<(), crate::even_agents::secrets::SecretError> {
        use crate::even_agents::org;
        use crate::even_agents::secrets::SecretError;
        let records = crate::even_agents::installer::list_install_records().unwrap_or_default();
        // The broker passes the install id as the workspace.
        let install = records.iter().find(|r| r.install_id == req.workspace);
        let uri = req.secret_ref.to_uri();

        // 0) User-defined per-agent secrets: a ref scoped to this very install
        // (`agent/<install_id>/<key>`, recorded in its custom_secrets) was set by the
        // user in that agent's Settings tab — the act of setting it IS the grant. The
        // scope check keeps one agent from reading another agent's secrets.
        let own_custom = req.secret_ref.provider == "local-keychain"
            && req
                .secret_ref
                .name
                .strip_prefix(&format!("agent/{}/", req.workspace))
                .is_some_and(|key| {
                    install.is_some_and(|r| r.custom_secrets.iter().any(|k| k == key))
                });

        // 1) Capability-declared check: a package may only resolve secrets it declared.
        if !own_custom {
            if let Decision::Deny { reason } = evaluate_secret_access(install, &uri, 0) {
                return Err(SecretError::Policy(format!("policy denied secret access: {reason:?}")));
            }
        }

        // 2) Org-scoped gate (S6-b2): if an enterprise policy rules this secret behind an
        // approval tier, require a valid signed SecretAccess grant. Fail closed if a policy
        // is present but invalid.
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let policy = org::load_verified_policy(now)
            .map_err(|e| SecretError::Policy(format!("org policy invalid, secret withheld: {e}")))?;
        let grants = policy.as_ref().map(|p| org::load_verified_grants(p, now)).unwrap_or_default();
        match org::evaluate_secret_access_with_org(&req.workspace, &uri, policy.as_ref(), &grants, now) {
            Decision::Allow { .. } | Decision::NeedsApproval { .. } => Ok(()),
            Decision::Deny { reason } => Err(SecretError::Policy(format!(
                "org policy denied secret access (approval required): {reason:?}"
            ))),
        }
    }
}

// ================= grant intersection (R3, the product invariant) =================
//
// The invariant, in code: **grants intersect down the chain; they never inherit.**
// An invoked agent's effective policy is the intersection of its own install grants
// and its caller's, so a chain can only ever narrow. A caller with arbitrary shell
// cannot lend it to a callee, and a callee can never exceed its own install grants
// no matter who invokes it.
//
// "Intersection" here is capability intersection: the result permits exactly the
// operations both sides permit. Every branch is deliberately conservative — where
// two constraints cannot be compared precisely the result takes the narrower one,
// never the union. `intersect_grants` exhaustively destructures `PolicyGrants`, so
// adding a grant field becomes a compile error here until its intersection is
// defined — the same guard `declared_facets` uses on the manifest side.

/// Intersect two allowlists where EMPTY means "unrestricted/any" (memory modes,
/// MCP resource targets/data classes, shell cwd scopes). Returns `None` when both
/// sides are non-empty but share nothing: that is a DENY, and it must not be
/// represented as an empty list, because an empty list means "unrestricted" and
/// would silently widen the callee past both parties.
fn restrict_allowlist(a: &[String], b: &[String]) -> Option<Vec<String>> {
    if a.is_empty() || b.is_empty() {
        let mut o = if a.is_empty() { b.to_vec() } else { a.to_vec() };
        sort_dedup(&mut o);
        return Some(o);
    }
    let mut o: Vec<String> = a.iter().filter(|x| b.contains(x)).cloned().collect();
    sort_dedup(&mut o);
    if o.is_empty() {
        None
    } else {
        Some(o)
    }
}

/// Intersect two pure allowlists, where EMPTY means "nothing permitted"
/// (`web_domains`, named filesystem paths).
fn intersect_allow(a: &[String], b: &[String]) -> Vec<String> {
    let mut o: Vec<String> = a.iter().filter(|x| b.contains(x)).cloned().collect();
    sort_dedup(&mut o);
    o
}

/// The effective shell a side permits, reduced to a comparable form so two sides
/// can be intersected even when one names exact commands and the other binaries.
#[derive(Clone)]
enum ShellConstraint {
    /// `arbitrary` only — no shell restriction.
    Any,
    /// `none` / unset, a `package_manager` with no exact commands, or a curated
    /// level with neither patterns nor binaries.
    Empty,
    /// An exact-command allowlist (`shell_argv_patterns`).
    Patterns(Vec<String>),
    /// A binary allowlist (`shell_allowed_binaries`).
    Binaries(Vec<String>),
}

fn shell_constraint(g: &PolicyGrants) -> ShellConstraint {
    match g.shell_level.as_deref() {
        Some("arbitrary") => ShellConstraint::Any,
        // `package_manager` reduces to its exact declared commands, or to nothing
        // when it declares none. Treating it as `Any` would let an `arbitrary`
        // caller lend the callee bare shell, wider than the callee's own manifest.
        Some("package_manager") => {
            if g.shell_argv_patterns.is_empty() {
                ShellConstraint::Empty
            } else {
                ShellConstraint::Patterns(g.shell_argv_patterns.clone())
            }
        }
        Some("curated") | Some("build_test") => {
            if !g.shell_argv_patterns.is_empty() {
                ShellConstraint::Patterns(g.shell_argv_patterns.clone())
            } else if !g.shell_allowed_binaries.is_empty() {
                ShellConstraint::Binaries(g.shell_allowed_binaries.clone())
            } else {
                ShellConstraint::Empty
            }
        }
        _ => ShellConstraint::Empty,
    }
}

fn first_argv_token(p: &str) -> &str {
    p.split_whitespace().next().unwrap_or("")
}

fn intersect_shell(a: ShellConstraint, b: ShellConstraint) -> ShellConstraint {
    use ShellConstraint::*;
    match (a, b) {
        (Any, x) => x,
        (x, Any) => x,
        (Empty, _) | (_, Empty) => Empty,
        (Patterns(mut pa), Patterns(pb)) => {
            pa.retain(|p| pb.contains(p));
            sort_dedup(&mut pa);
            if pa.is_empty() {
                Empty
            } else {
                Patterns(pa)
            }
        }
        (Binaries(mut ba), Binaries(bb)) => {
            ba.retain(|p| bb.contains(p));
            sort_dedup(&mut ba);
            if ba.is_empty() {
                Empty
            } else {
                Binaries(ba)
            }
        }
        // An exact-command allowlist intersected with a binary allowlist keeps
        // only the commands whose binary the other side also permits.
        (Patterns(mut pa), Binaries(bb)) | (Binaries(bb), Patterns(mut pa)) => {
            pa.retain(|p| bb.iter().any(|x| x == first_argv_token(p)));
            sort_dedup(&mut pa);
            if pa.is_empty() {
                Empty
            } else {
                Patterns(pa)
            }
        }
    }
}

fn shell_fields(c: ShellConstraint) -> (Option<String>, Vec<String>, Vec<String>) {
    match c {
        ShellConstraint::Any => (Some("arbitrary".into()), vec![], vec![]),
        ShellConstraint::Empty => (Some("none".into()), vec![], vec![]),
        ShellConstraint::Patterns(p) => (Some("curated".into()), vec![], p),
        ShellConstraint::Binaries(b) => (Some("curated".into()), b, vec![]),
    }
}

fn risk_rank(r: Option<&str>) -> u8 {
    match r {
        Some("low") => 1,
        Some("medium") => 2,
        Some("high") => 3,
        Some("critical") => 4,
        _ => 0,
    }
}

fn risk_name(r: u8) -> &'static str {
    match r {
        4 => "critical",
        3 => "high",
        2 => "medium",
        _ => "low",
    }
}

fn max_tier_name(a: Option<&str>, b: Option<&str>) -> Option<String> {
    let ra = a.map(tier_rank).unwrap_or(0);
    let rb = b.map(tier_rank).unwrap_or(0);
    let r = ra.max(rb);
    if r == 0 && a.is_none() && b.is_none() {
        None
    } else {
        Some(
            match r {
                4 => "deny",
                3 => "elevated",
                2 => "approve",
                1 => "audit",
                _ => "allow",
            }
            .to_string(),
        )
    }
}

/// `since_days` is a reach-back cap; unlimited (`None`) is the looser value, so
/// the intersection keeps the smaller cap and treats `None` as no cap.
fn min_days(a: Option<u32>, b: Option<u32>) -> Option<u32> {
    match (a, b) {
        (Some(x), Some(y)) => Some(x.min(y)),
        (Some(x), None) => Some(x),
        (None, Some(y)) => Some(y),
        (None, None) => None,
    }
}

/// A narrowed MCP tool, or `None` when the two sides share no resource target or
/// data class for it — the tool must then be DENIED (dropped), because an empty
/// target allowlist would read as "unrestricted" and widen the callee.
fn narrow_mcp_tool(callee_t: &McpToolGrant, caller_t: &McpToolGrant) -> Option<McpToolGrant> {
    // The narrower method wins: a wildcard on either side collapses to the other
    // side's concrete method.
    let method = if caller_t.method == "*" || caller_t.method.is_empty() {
        callee_t.method.clone()
    } else if callee_t.method == "*" || callee_t.method.is_empty() {
        caller_t.method.clone()
    } else {
        callee_t.method.clone()
    };
    Some(McpToolGrant {
        server: callee_t.server.clone(),
        method,
        action_class: callee_t.action_class.clone().or_else(|| caller_t.action_class.clone()),
        resource_targets: restrict_allowlist(&callee_t.resource_targets, &caller_t.resource_targets)?,
        data_classes: restrict_allowlist(&callee_t.data_classes, &caller_t.data_classes)?,
    })
}

/// The intersection of two grant sets: the effective policy of an agent invoked by
/// another. Result ⊆ callee and result ⊆ caller, always. See the module note above
/// for why every field is handled explicitly.
pub fn intersect_grants(callee: &PolicyGrants, caller: &PolicyGrants) -> PolicyGrants {
    // Exhaustive destructure: a new `PolicyGrants` field is a compile error here
    // until the intersection says what it means.
    let PolicyGrants {
        shell_level: _,
        shell_allowed_binaries: _,
        shell_argv_patterns: _,
        shell_cwd_scopes,
        fs_read: _,
        fs_write: _,
        fs_scopes: _,
        fs_repo_paths: _,
        fs_explicit_home_paths: _,
        mcp_tools: _,
        web_domains: _,
        declared_risk: _,
        untrusted_inputs,
        memory: _,
        policy_default_tier: _,
        policy_rules: _,
    } = callee;

    let (shell_level, shell_allowed_binaries, shell_argv_patterns) =
        shell_fields(intersect_shell(shell_constraint(callee), shell_constraint(caller)));

    // Filesystem is intersected from the INPUTS, not inferred from the result:
    // an empty `fs_scopes` does NOT mean "unrestricted" for a record that declares
    // named paths (the bare `explicit_home_paths` form), so a scope-kind union that
    // adopted the other side's scope would widen the callee.
    let (fs_read, fs_write, fs_scopes, fs_repo_paths, fs_explicit_home_paths) =
        intersect_filesystem(callee, caller);

    let mut mcp_tools: Vec<McpToolGrant> = Vec::new();
    for t in &callee.mcp_tools {
        if t.method == "*" || t.method.is_empty() {
            for c in &caller.mcp_tools {
                if c.server == t.server {
                    if let Some(narrowed) = narrow_mcp_tool(t, c) {
                        mcp_tools.push(narrowed);
                    }
                }
            }
        } else if let Some(c) = caller
            .mcp_tools
            .iter()
            .find(|c| c.server == t.server && (c.method == t.method || c.method == "*" || c.method.is_empty()))
        {
            if let Some(narrowed) = narrow_mcp_tool(t, c) {
                mcp_tools.push(narrowed);
            }
        }
    }
    mcp_tools.sort_by(|a, b| {
        (a.server.as_str(), a.method.as_str()).cmp(&(b.server.as_str(), b.method.as_str()))
    });
    mcp_tools.dedup_by(|a, b| a.server == b.server && a.method == b.method);

    // `web_domains` is a pure allowlist; empty means no network, so intersecting
    // with an empty side correctly yields no network.
    let web_domains = intersect_allow(&callee.web_domains, &caller.web_domains);

    let declared_risk = {
        let r = risk_rank(callee.declared_risk.as_deref()).max(risk_rank(caller.declared_risk.as_deref()));
        if r == 0 && callee.declared_risk.is_none() && caller.declared_risk.is_none() {
            None
        } else {
            Some(risk_name(r).to_string())
        }
    };

    // Untrusted-input declarations only ever ADD restrictions at the boundary, so
    // the intersection is their union (deduped by ref + source).
    let mut untrusted_inputs = untrusted_inputs.clone();
    for u in &caller.untrusted_inputs {
        if !untrusted_inputs
            .iter()
            .any(|x| x.untrusted_input_ref == u.untrusted_input_ref && x.source == u.source)
        {
            untrusted_inputs.push(u.clone());
        }
    }

    // Memory is default-deny: a missing grant on EITHER side means no access, and
    // two allowlists that share nothing have no common read — a deny, not
    // "unrestricted". `modes` follows the RUNTIME gate, which denies an empty mode
    // list (`apply_memory_grant`), so empty = "nothing" there; `entity_types` /
    // `trust_tiers` are empty = "any" at both layers. The intersection must not be
    // wider than either side's *enforced* capability, so `modes` is a pure
    // allowlist and an empty result denies.
    let memory = match (&callee.memory, &caller.memory) {
        (Some(a), Some(b)) => {
            let modes = intersect_allow(&a.modes, &b.modes);
            let entity_types = restrict_allowlist(&a.entity_types, &b.entity_types);
            let trust_tiers = restrict_allowlist(&a.trust_tiers, &b.trust_tiers);
            match (modes.is_empty(), entity_types, trust_tiers) {
                (false, Some(entity_types), Some(trust_tiers)) => Some(MemoryGrant {
                    modes,
                    entity_types,
                    trust_tiers,
                    since_days: min_days(a.since_days, b.since_days),
                }),
                // No common mode, or no overlap on an axis: deny rather than widen.
                _ => None,
            }
        }
        _ => None,
    };

    let policy_default_tier = max_tier_name(
        callee.policy_default_tier.as_deref(),
        caller.policy_default_tier.as_deref(),
    );

    // Policy rules only restrict (the compiler applies deny tiers), so the union
    // of both sides' rules is the narrower set.
    let mut policy_rules = callee.policy_rules.clone();
    for r in &caller.policy_rules {
        if !policy_rules.contains(r) {
            policy_rules.push(r.clone());
        }
    }

    let mut out = PolicyGrants {
        shell_level,
        shell_allowed_binaries,
        shell_argv_patterns,
        // Declared shell cwd scopes are advisory (no host enforces them yet) and
        // carry no capability, so a disjoint intersection is recorded as empty.
        // If a host ever enforces them, this must become an explicit deny.
        shell_cwd_scopes: restrict_allowlist(shell_cwd_scopes, &caller.shell_cwd_scopes).unwrap_or_default(),
        fs_read,
        fs_write,
        fs_scopes,
        fs_repo_paths,
        fs_explicit_home_paths,
        mcp_tools,
        web_domains,
        declared_risk,
        untrusted_inputs,
        memory,
        policy_default_tier,
        policy_rules,
    };

    // A declared filesystem scope that intersects away to no location is a DENY,
    // never the legacy blanket case. `claude_permission_args` infers "no scope
    // captured" from empty lists, but intersection can empty a declared named-path
    // list and erase the evidence — so recover the signal from the INPUTS: if
    // EITHER side captured any scope, an empty readable/writable location denies
    // that operation. (A bare `explicit_home_paths` list with no scope alias is
    // still a declaration; only a record with nothing captured is legacy.)
    if declares_filesystem(callee) || declares_filesystem(caller) {
        if out.fs_read && fs_read_path_patterns(&out).is_empty() {
            out.fs_read = false;
        }
        if out.fs_write && fs_write_path_patterns(&out).is_empty() {
            out.fs_write = false;
        }
    }
    out
}

/// Whether a grant record captures ANY filesystem location. A record that does
/// not is the legacy "no scope captured" case (blanket tools); a record that does
/// but resolves to no location must deny instead. Expressed as the exact inverse
/// of `fs_is_blanket` so the blanket/scope decision stays a single
/// open-coded predicate (the GST-12 leak class the source guard below polices).
fn declares_filesystem(g: &PolicyGrants) -> bool {
    !fs_is_blanket(g)
}

/// The filesystem intersection, computed from the INPUTS. A side that declares
/// nothing is the legacy/unrestricted case and contributes no narrowing; a side
/// that declares ANY location (including a bare `explicit_home_paths` list) is
/// restricted, and its empty `fs_scopes` must NOT be read as "unrestricted".
fn intersect_filesystem(
    callee: &PolicyGrants,
    caller: &PolicyGrants,
) -> (bool, bool, Vec<String>, Vec<String>, Vec<String>) {
    let read = callee.fs_read && caller.fs_read;
    let write = callee.fs_write && caller.fs_write;
    match (declares_filesystem(callee), declares_filesystem(caller)) {
        // Neither side captured a location: the legacy blanket case.
        (false, false) => (read, write, vec![], vec![], vec![]),
        // Exactly one side is unrestricted; the restricted side's locations stand.
        (true, false) => (
            read,
            write,
            callee.fs_scopes.clone(),
            callee.fs_repo_paths.clone(),
            callee.fs_explicit_home_paths.clone(),
        ),
        (false, true) => (
            read,
            write,
            caller.fs_scopes.clone(),
            caller.fs_repo_paths.clone(),
            caller.fs_explicit_home_paths.clone(),
        ),
        // Both restricted: intersect scope kinds, then the named locations. A side
        // whose only location is a bare `explicit_home_paths` list counts as the
        // `explicit_home_paths` kind, so it cannot silently adopt the other side's
        // scope kind — the widening this function exists to stop.
        (true, true) => {
            let ck = implied_kinds(callee);
            let hk = implied_kinds(caller);
            let mut scopes: Vec<String> = ck.iter().filter(|k| hk.contains(k)).cloned().collect();
            sort_dedup(&mut scopes);
            if scopes.is_empty() {
                // No location kind in common: deny rather than round up to blanket.
                return (false, false, vec![], vec![], vec![]);
            }
            (
                read,
                write,
                scopes,
                intersect_allow(&callee.fs_repo_paths, &caller.fs_repo_paths),
                intersect_allow(&callee.fs_explicit_home_paths, &caller.fs_explicit_home_paths),
            )
        }
    }
}

/// The scope kinds a side effectively declares. `explicit_home_paths` is implied
/// by a non-empty bare `fs_explicit_home_paths` list (which the compiler honours
/// without the alias); `repo_paths` is NOT implied, because the compiler ignores a
/// bare `fs_repo_paths` list without the `repo_paths` scope.
fn implied_kinds(g: &PolicyGrants) -> Vec<String> {
    let mut s = g.fs_scopes.clone();
    if !g.fs_explicit_home_paths.is_empty() && !s.iter().any(|x| x == "explicit_home_paths") {
        s.push("explicit_home_paths".into());
    }
    sort_dedup(&mut s);
    s
}

/// The effective policy an invoked agent runs under: the grants to compile plus
/// the (possibly disabled) auto-mode override. Produced by [`effective_policy`].
#[derive(Clone, Debug)]
pub struct PolicyInvocation {
    /// `None` for a legacy callee with no persisted grants (supervised by the gate
    /// hook instead, exactly as its own chat would be).
    pub grants: Option<PolicyGrants>,
    pub auto_mode: bool,
}

/// A caller's effective policy when it is not itself a registered invoked run: its
/// own persisted envelope. Used for the root of an invoke chain and by the legacy
/// @-mention delegation path.
pub fn persisted_policy(record: &InstallRecord) -> PolicyInvocation {
    PolicyInvocation {
        grants: record.policy_grants.clone(),
        auto_mode: record.auto_mode,
    }
}

/// Resolve the effective policy for an invoked agent.
///
/// `caller` is the caller's EFFECTIVE policy — not merely its persisted record —
/// so a chain intersects against what each link actually holds. That is the whole
/// point of "grants intersect down the chain": a callee already narrowed by its own
/// caller must not pass its raw envelope on to a further callee. `None` is the user,
/// the root of the chain. An agent caller narrows the callee; a callee's auto-mode
/// (host-tool bypass) survives only when the caller is also unrestricted, so an
/// agent can never hand a callee a wider envelope than it itself holds.
pub fn effective_policy(callee: &InstallRecord, caller: Option<&PolicyInvocation>) -> PolicyInvocation {
    let grants = match (&callee.policy_grants, caller) {
        // A legacy callee has no grant snapshot; it keeps its legacy path.
        (None, _) => None,
        // The user (or an unauthenticated/no-record caller): no narrowing.
        (Some(c), None) => Some(c.clone()),
        (Some(c), Some(h)) => {
            if h.auto_mode {
                // The caller runs with the host's tools bypassed; it can neither
                // narrow nor widen the callee beyond the callee's own grants.
                Some(c.clone())
            } else {
                Some(match &h.grants {
                    Some(hg) => intersect_grants(c, hg),
                    // A legacy caller has no signed envelope to intersect with, so
                    // it contributes no narrowing; the callee is still bounded by
                    // its own grants and can never exceed them.
                    None => c.clone(),
                })
            }
        }
    };
    let auto_mode = callee.auto_mode && caller.map(|c| c.auto_mode).unwrap_or(true);
    PolicyInvocation { grants, auto_mode }
}

#[cfg(test)]
mod tests {
    #[test]
    fn codex_mcp_approvals_follow_even_posture() {
        let cfg: std::collections::BTreeSet<String> = ["even", "even-memory", "github"].iter().map(|s| s.to_string()).collect();
        let a = codex_mcp_approval_args(&cfg, None);
        let joined = a.join(" ");
        assert!(joined.contains(r#"mcp_servers.even.default_tools_approval_mode="approve""#));
        assert!(joined.contains(r#"mcp_servers.even.tools.even_computer_delete.approval_mode="prompt""#));
        assert!(joined.contains(r#"mcp_servers.even-memory.tools.memory_forget.approval_mode="prompt""#));
        // not configured -> not named; not Even's -> not approved
        assert!(!joined.contains("even-connect") && !joined.contains("github"));
        assert!(risky_mcp_name("even_docker_volume_delete") && risky_mcp_name("execute_sql") && !risky_mcp_name("even_todo_list"));
    }

    use super::*;
    use crate::even_agents::installer::{InstallRecord, InstallState, RequiredSecretRecord};

    fn install_with_secret(secret_ref: &str, ttl: Option<u64>) -> InstallRecord {
        InstallRecord {
            install_id: "i1".into(),
            package_id: "acme/x".into(),
            version: "1.0.0".into(),
            display_name: None,
            description: None,
            payload_digest: "sha256:aa".into(),
            package_key: "pk".into(),
            version_key: "vk".into(),
            state: InstallState::Active,
            registered_names: vec![],
            components: vec![],
            secrets_required: vec![RequiredSecretRecord {
                secret_ref: secret_ref.into(),
                name: "tok".into(),
                consumer_component_id: "c".into(),
                max_ttl_seconds: ttl,
            }],
            installed_at: "0".into(),
            removed_at: None,
            superseded_by: None,
            unsigned_local_dev: true,
            signer_key_ids: vec![],
            policy_grants: None,
            auto_mode: false,
            custom_secrets: vec![],
            builtin: false,
        }
    }

    #[test]
    fn secret_allowed_only_when_declared() {
        let inst = install_with_secret("even-secret://local-keychain/github", Some(900));
        // declared (full uri) -> allow + ttl cap
        let d = evaluate_secret_access(Some(&inst), "even-secret://local-keychain/github", 5000);
        match d {
            Decision::Allow { obligations } => {
                assert!(obligations.contains(&Obligation::MaxTtlSeconds(900))); // capped to declared
                assert!(obligations.contains(&Obligation::RedactSecret));
            }
            other => panic!("expected allow, got {other:?}"),
        }
        // undeclared secret -> deny
        assert_eq!(
            evaluate_secret_access(Some(&inst), "even-secret://local-keychain/other", 0),
            Decision::Deny { reason: ReasonCode::SecretNotDeclared }
        );
    }

    #[test]
    fn secret_ref_matches_across_forms() {
        // manifest declared a bare name; request uses the full uri (and vice versa).
        let inst = install_with_secret("github", None);
        assert!(evaluate_secret_access(Some(&inst), "even-secret://local-keychain/github", 0).allowed());
    }

    #[test]
    fn secret_denied_without_install_or_when_inactive() {
        assert_eq!(
            evaluate_secret_access(None, "x", 0),
            Decision::Deny { reason: ReasonCode::NoSuchInstall }
        );
        let mut inst = install_with_secret("github", None);
        inst.state = InstallState::Removed;
        assert_eq!(
            evaluate_secret_access(Some(&inst), "github", 0),
            Decision::Deny { reason: ReasonCode::InstallInactive }
        );
    }

    fn args_to_string(args: &[String]) -> String {
        args.join(" ")
    }

    #[test]
    fn claude_perms_stack_doctor_shape() {
        // shell none, no fs, MCP grants on "even", web origins -> WebFetch domains.
        let g = PolicyGrants {
            shell_level: Some("none".into()),
            shell_allowed_binaries: vec![],
            shell_argv_patterns: vec![],
            shell_cwd_scopes: vec![],
            fs_read: false,
            fs_write: false,
            fs_scopes: vec![],
            fs_repo_paths: vec![],
            fs_explicit_home_paths: vec![],
            mcp_tools: vec![
                McpToolGrant { server: "even".into(), method: "even_docker_launch".into(), ..Default::default() },
                McpToolGrant { server: "even".into(), method: "even_open_app".into(), ..Default::default() },
            ],
            web_domains: vec!["localhost".into(), "registry-1.docker.io".into()],
            declared_risk: Some("medium".into()),
            untrusted_inputs: vec![],
            memory: None,
            policy_default_tier: None,
            policy_rules: vec![],
        };
        let args = claude_permission_args(&g);
        let s = args_to_string(&args);
        // never bypass
        assert!(s.contains("--permission-mode default"));
        assert!(!s.contains("bypassPermissions"));
        // granted MCP tools are allow-listed by exact name
        assert!(s.contains("mcp__even__even_docker_launch"));
        assert!(s.contains("mcp__even__even_open_app"));
        // declared web domains -> WebFetch(domain:...)
        assert!(s.contains("WebFetch(domain:localhost)"));
        assert!(s.contains("WebFetch(domain:registry-1.docker.io)"));
        // shell none -> Bash denied; no fs grant -> no file tools allowed
        assert!(s.contains("--disallowedTools"));
        assert!(s.contains("Bash"));
        assert!(!s.contains("--allowedTools Read") && !s.contains(",Read"));
    }

    #[test]
    fn claude_perms_fs_and_sensitive_denies() {
        let g = PolicyGrants {
            shell_level: Some("curated".into()),
            shell_allowed_binaries: vec!["git".into(), "ls".into()],
            shell_argv_patterns: vec![],
            shell_cwd_scopes: vec![],
            fs_read: true,
            fs_write: true,
            fs_scopes: vec![],
            fs_repo_paths: vec![],
            fs_explicit_home_paths: vec![],
            mcp_tools: vec![],
            web_domains: vec![],
            declared_risk: None,
            untrusted_inputs: vec![],
            memory: None,
            policy_default_tier: None,
            policy_rules: vec![],
        };
        let s = args_to_string(&claude_permission_args(&g));
        // fs grants -> read/write tools allowed
        assert!(s.contains("Read") && s.contains("Edit") && s.contains("Write"));
        // curated shell with binaries -> exact Bash(bin:*) allow rules, NOT a blanket Bash allow
        assert!(s.contains("Bash(git:*)") && s.contains("Bash(ls:*)"));
        // credential files denied even though fs is granted
        assert!(s.contains("Read(**/.env)"));
        assert!(s.contains("Write(**/.ssh/**)") || s.contains("Edit(**/.ssh/**)"));
        // no web grant -> WebFetch + WebSearch denied
        assert!(s.contains("WebFetch") && s.contains("WebSearch"));
    }

    #[test]
    fn claude_perms_arbitrary_shell_allows_bash() {
        let g = PolicyGrants { shell_level: Some("arbitrary".into()), ..Default::default() };
        let s = args_to_string(&claude_permission_args(&g));
        // arbitrary shell -> blanket Bash allow (risk gating happened at install)
        assert!(s.contains("--allowedTools") && s.contains("Bash"));
    }

    #[test]
    fn grants_from_capabilities_normalizes() {
        use crate::even_agents::manifest::{
            BrowserCap, McpActionClass, McpGrant, NetworkEgressGrant, ShellCap,
        };
        let caps = Capabilities {
            shell: Some(ShellCap {
                level: ShellLevel::None,
                allowed_binaries: vec![],
                argv_patterns: vec![],
                cwd_scopes: vec![],
                env_policy: None,
                network_requires_egress: None,
            }),
            mcp: vec![McpGrant {
                component_id: "c".into(),
                server_id: Some("even".into()),
                method: "even_docker_status".into(),
                action_class: McpActionClass::Read,
                resource_targets: vec![],
                data_classes: vec![],
            }],
            browser: Some(BrowserCap {
                actions: vec![],
                origins: vec!["http://localhost:8080".into(), "https://example.com/path".into()],
                paths: vec![],
                profile: None,
                download_scope: None,
            }),
            network_egress: vec![NetworkEgressGrant {
                consumer_component_id: "c".into(),
                protocol: "https".into(),
                host: "registry-1.docker.io".into(),
                port: Some(443),
                path: None,
                method: None,
                purpose: None,
                data_classes: vec![],
                enforcement: None,
            }],
            memory: Some(crate::even_agents::manifest::MemoryCap {
                modes: vec!["facts".into(), "grep".into()],
                entity_types: vec!["person".into()],
                trust_tiers: vec!["user_stated".into()],
                since_days: Some(30),
            }),
            ..Default::default()
        };
        let g = grants_from_capabilities(&caps, Some(&RiskLevel::High));
        assert_eq!(g.shell_level.as_deref(), Some("none"));
        assert_eq!(g.declared_risk.as_deref(), Some("high"));
        assert_eq!(g.mcp_tools.len(), 1);
        assert_eq!(g.mcp_tools[0].server, "even");
        // host_of strips scheme/port/path
        assert!(g.web_domains.contains(&"localhost".to_string()));
        assert!(g.web_domains.contains(&"example.com".to_string()));
        assert!(g.web_domains.contains(&"registry-1.docker.io".to_string()));
        // capabilities.memory -> the persisted memory grant (default-deny axes)
        let m = g.memory.expect("memory grant parsed");
        assert_eq!(m.modes, vec!["facts".to_string(), "grep".to_string()]);
        assert_eq!(m.entity_types, vec!["person".to_string()]);
        assert_eq!(m.trust_tiers, vec!["user_stated".to_string()]);
        assert_eq!(m.since_days, Some(30));
    }

    #[test]
    fn memory_grant_default_denies_when_absent() {
        // A package that never declares capabilities.memory gets NO memory access.
        let caps = Capabilities::default();
        let g = grants_from_capabilities(&caps, None);
        assert!(g.memory.is_none(), "no capabilities.memory -> no memory grant");
        // ...and a manifest without the field round-trips through grants_from_manifest.
        let m: AgentManifest =
            serde_json::from_str(r#"{
                "schema_version": "1",
                "canonicalization_version": "1",
                "package_id": "acme/x",
                "publisher_id": "acme",
                "version": "1.0.0",
                "compatibility": { "claude_code": true },
                "components": [],
                "capabilities": {}
            }"#)
            .unwrap();
        assert!(m.validate().is_ok(), "old manifest without capabilities.memory must validate");
        assert!(grants_from_manifest(&m).memory.is_none());
    }

    #[test]
    fn memory_grant_parses_full_block() {
        let m: AgentManifest =
            serde_json::from_str(r#"{
                "schema_version": "1",
                "canonicalization_version": "1",
                "package_id": "acme/x",
                "publisher_id": "acme",
                "version": "1.0.0",
                "compatibility": { "claude_code": true },
                "components": [],
                "capabilities": {
                    "memory": {
                        "modes": ["facts"],
                        "entity_types": ["person"],
                        "trust_tiers": ["user_stated"],
                        "since_days": 14
                    }
                }
            }"#)
            .unwrap();
        assert!(m.validate().is_ok());
        let g = grants_from_manifest(&m);
        let mg = g.memory.expect("memory grant present");
        assert_eq!(mg.modes, vec!["facts".to_string()]);
        assert_eq!(mg.entity_types, vec!["person".to_string()]);
        assert_eq!(mg.trust_tiers, vec!["user_stated".to_string()]);
        assert_eq!(mg.since_days, Some(14));
        // Partial blocks keep the unspecified axes default-deny (empty = unrestricted).
        let m2: AgentManifest =
            serde_json::from_str(r#"{
                "schema_version": "1",
                "canonicalization_version": "1",
                "package_id": "acme/y",
                "publisher_id": "acme",
                "version": "1.0.0",
                "compatibility": { "claude_code": true },
                "components": [],
                "capabilities": { "memory": { "modes": ["grep"] } }
            }"#)
            .unwrap();
        let mg2 = grants_from_manifest(&m2).memory.unwrap();
        assert_eq!(mg2.modes, vec!["grep".to_string()]);
        assert!(mg2.entity_types.is_empty() && mg2.trust_tiers.is_empty());
        assert_eq!(mg2.since_days, None);
    }

    #[test]
    fn install_risk_gating() {
        assert!(evaluate_install(Some(&RiskLevel::Low), None, false).allowed());
        assert!(evaluate_install(None, None, false).allowed());
        assert!(matches!(
            evaluate_install(Some(&RiskLevel::Medium), None, false),
            Decision::NeedsApproval { .. }
        ));
        assert!(matches!(
            evaluate_install(Some(&RiskLevel::High), None, false),
            Decision::NeedsApproval { .. }
        ));
        assert_eq!(
            evaluate_install(Some(&RiskLevel::Critical), None, false),
            Decision::Deny { reason: ReasonCode::RiskTooHigh }
        );
        // dev override lets critical through (as NeedsApproval, audited)
        assert!(matches!(
            evaluate_install(Some(&RiskLevel::Critical), None, true),
            Decision::NeedsApproval { .. }
        ));
    }

    /// The S4 fold: `requested_policy.default_tier` tightens the install gate even when
    /// `declared_risk` says nothing. Before this, a signed `deny` installed exactly like
    /// a manifest that declared nothing.
    #[test]
    fn default_tier_folds_into_install_risk() {
        // The fold maps tiers onto the risk scale.
        assert!(matches!(effective_install_risk(None, Some("deny")), Some(RiskLevel::Critical)));
        assert!(matches!(effective_install_risk(None, Some("elevated")), Some(RiskLevel::High)));
        assert!(matches!(effective_install_risk(None, Some("approve")), Some(RiskLevel::Medium)));
        assert!(matches!(effective_install_risk(None, Some("audit")), Some(RiskLevel::Low)));
        assert!(effective_install_risk(None, Some("allow")).is_none());
        // The MAX wins: a signed tier can only tighten, never loosen.
        assert!(matches!(
            effective_install_risk(Some(&RiskLevel::Critical), Some("allow")),
            Some(RiskLevel::Critical)
        ));
        assert!(matches!(
            effective_install_risk(Some(&RiskLevel::Low), Some("elevated")),
            Some(RiskLevel::High)
        ));

        // `deny` alone changes the decision from Allow to Deny (non-dev) / NeedsApproval (dev).
        assert_eq!(
            evaluate_install(None, Some("deny"), false),
            Decision::Deny { reason: ReasonCode::RiskTooHigh }
        );
        assert!(matches!(
            evaluate_install(None, Some("deny"), true),
            Decision::NeedsApproval { .. }
        ));
        // `elevated` alone reaches the approval gate; `allow` alone does not.
        assert!(matches!(
            evaluate_install(None, Some("elevated"), false),
            Decision::NeedsApproval { .. }
        ));
        assert!(evaluate_install(None, Some("allow"), false).allowed());
    }

    /// A `default_tier`-only manifest must reach both the projection and the
    /// declaration/enforcement path (`declared_facets`), not vanish between them.
    #[test]
    fn default_tier_only_manifest_is_declared_and_projected() {
        let m: AgentManifest = serde_json::from_str(
            r#"{
                "schema_version": "1",
                "canonicalization_version": "1",
                "package_id": "even/deny-only",
                "publisher_id": "even",
                "version": "1.0.0",
                "compatibility": { "claude_code": true },
                "components": [],
                "capabilities": {},
                "requested_policy": { "default_tier": "deny" }
            }"#,
        )
        .unwrap();

        // Projection: the field reaches the persisted grant set.
        assert_eq!(grants_from_manifest(&m).policy_default_tier.as_deref(), Some("deny"));
        // Gate: the manifest's tier reaches `evaluate_install` and changes the decision.
        let tier = requested_default_tier(&m);
        assert_eq!(tier, Some("deny"));
        assert_eq!(
            evaluate_install(None, tier, false),
            Decision::Deny { reason: ReasonCode::RiskTooHigh }
        );
        // Declaration path: a `default_tier`-only manifest is visible to the facet set.
        let facets = declared_facets(&m.capabilities, m.requested_policy.as_ref());
        assert!(facets.contains(&CapabilityFacet::RequestedPolicyDefaultTier));
        // Even's install gate holds it on every host by raising the approval an
        // install needs, so it is approval-gated everywhere. It is never
        // `enforced`: only a cell with a recorded host proof
        // (`host_proofs::ENFORCED_CELLS`) may read that.
        for h in Host::ALL {
            assert_eq!(
                enforcement_for(CapabilityFacet::RequestedPolicyDefaultTier, h),
                Enforcement::ApprovalGated
            );
        }
        let report = compatibility_report(&m, Host::ClaudeCode);
        assert!(report.declared.contains(&"requested_policy.default_tier".to_string()));
        assert!(report.computed_compatible);
    }

    #[test]
    fn bypass_args_skip_allowlist_but_keep_credential_denies() {
        let args = claude_bypass_args();
        assert!(args.contains(&"bypassPermissions".to_string()));
        assert!(!args.contains(&"--allowedTools".to_string()));
        let dis = &args[args.iter().position(|a| a == "--disallowedTools").unwrap() + 1];
        for p in ["Read(**/.env)", "Read(**/.ssh/**)", "Write(**/.ssh/**)", "Edit(**/.aws/**)"] {
            assert!(dis.contains(p), "missing deny {p}");
        }
    }

    /// A manifest whose taint sources are declared, for the projection +
    /// validation tests below. Mirrors the Discord release poster's shape: two
    /// reads where only one returns attacker-written content, and one write.
    const TAINT_SOURCES_MANIFEST: &str = r#"{
      "schema_version": "1",
      "canonicalization_version": "1",
      "package_id": "even/t",
      "publisher_id": "even",
      "version": "1.0.0",
      "name": "T",
      "description": "d",
      "compatibility": { "claude_code": true, "codex": true, "opencode": true },
      "components": [{
        "component_id": "skill:t",
        "kind": "skill",
        "ref": "even-skill://t",
        "version": "1.0.0",
        "digest": "sha256:0000000000000000000000000000000000000000000000000000000000000000",
        "artifact_kind": "file",
        "media_type": "text/markdown"
      }],
      "capabilities": {
        "shell": { "level": "none" },
        "mcp": [
          {
            "component_id": "skill:t",
            "server_id": "even-connect",
            "method": "connect_execute",
            "action_class": "read",
            "resource_targets": ["discord:channel_messages", "discord:get_channel"]
          },
          {
            "component_id": "skill:t",
            "server_id": "even-connect",
            "method": "connect_execute",
            "action_class": "write",
            "resource_targets": ["discord:send_message"]
          }
        ]
      },
      "untrusted_inputs": [{
        "untrusted_input_ref": "discord-channel-content",
        "source": "other",
        "trust_level": "untrusted",
        "taint_labels": ["message_content"],
        "taint_sources": ["connect_execute:discord:channel_messages"],
        "blocked_capability_crossings": ["connect_execute:discord:send_message"],
        "required_approval_tier": "approve"
      }],
      "declared_risk": "high"
    }"#;

    #[test]
    fn taint_sources_reach_the_runtime() {
        // The projection is the whole point: a field the enforcer never sees is
        // a field the author signed for nothing. This is the same class of bug
        // that dropped selector/trust_level/taint_labels/allowed_transforms.
        let m: AgentManifest = serde_json::from_str(TAINT_SOURCES_MANIFEST).unwrap();
        let g = grants_from_manifest(&m);
        let ui = &g.untrusted_inputs[0];
        assert_eq!(ui.taint_sources, vec!["connect_execute:discord:channel_messages"]);
        // The narrowing must not disturb what was already carried.
        assert_eq!(ui.blocked_capability_crossings, vec!["connect_execute:discord:send_message"]);
        assert_eq!(ui.taint_labels, vec!["message_content"]);
        assert_eq!(ui.required_approval_tier.as_deref(), Some("approve"));
    }

    #[test]
    fn absent_taint_sources_stay_empty() {
        // Empty is the legacy service-wide rule, so packages predating this
        // field keep their coarse (stricter) behaviour rather than silently
        // losing their taint.
        let raw = TAINT_SOURCES_MANIFEST
            .replace(r#""taint_sources": ["connect_execute:discord:channel_messages"],"#, "");
        let m: AgentManifest = serde_json::from_str(&raw).unwrap();
        assert!(grants_from_manifest(&m).untrusted_inputs[0].taint_sources.is_empty());
    }

    #[test]
    fn taint_source_must_be_a_granted_target() {
        let m: AgentManifest = serde_json::from_str(TAINT_SOURCES_MANIFEST).unwrap();
        assert!(m.validate().is_ok());

        // A typo here would silently disarm the guard: the op never matches, so
        // nothing ever arms the taint and the crossing is never gated. Fail loudly.
        let typo = TAINT_SOURCES_MANIFEST.replace("discord:channel_messages\"]", "discord:channel_message\"]");
        let m: AgentManifest = serde_json::from_str(&typo).unwrap();
        let err = m.validate().unwrap_err();
        assert!(err.contains("never arm the taint"), "unexpected error: {err}");

        // Wrong shape (missing the connect_execute: prefix) is rejected too.
        let bad = TAINT_SOURCES_MANIFEST
            .replace("connect_execute:discord:channel_messages", "discord:channel_messages");
        let m: AgentManifest = serde_json::from_str(&bad).unwrap();
        assert!(m.validate().unwrap_err().contains("connect_execute:<service>:<operation>"));
    }

    // ---------------- R1: make the install card true ----------------

    fn allowed_of(args: &[String]) -> String {
        match args.iter().position(|a| a == "--allowedTools") {
            Some(i) => args.get(i + 1).cloned().unwrap_or_default(),
            None => String::new(),
        }
    }

    fn disallowed_of(args: &[String]) -> String {
        match args.iter().position(|a| a == "--disallowedTools") {
            Some(i) => args.get(i + 1).cloned().unwrap_or_default(),
            None => String::new(),
        }
    }

    /// Shaped like the security-audit agent: reads the repo, writes only its own
    /// home dir, runs one exact command, and denies egress via requested_policy.
    const SCOPED_MANIFEST: &str = r#"{
      "schema_version": "1",
      "canonicalization_version": "1",
      "package_id": "even/scoped",
      "publisher_id": "even",
      "version": "1.0.0",
      "compatibility": { "claude_code": true, "codex": true, "opencode": true },
      "components": [],
      "capabilities": {
        "filesystem": {
          "ops": ["read", "write", "create"],
          "scopes": ["repo", "explicit_home_paths"],
          "explicit_home_paths": ["~/.even/out"]
        },
        "shell": {
          "level": "build_test",
          "allowed_binaries": ["node", "git"],
          "argv_patterns": ["node scripts/build.mjs *"],
          "cwd_scopes": ["repo"]
        },
        "network_egress": [
          { "consumer_component_id": "c", "protocol": "https", "host": "example.com" }
        ]
      },
      "requested_policy": {
        "default_tier": "approve",
        "rules": [ { "action_class": "network_egress", "tier": "deny" } ]
      }
    }"#;

    /// A schema-valid filesystem cap that declares `repo_paths` WITHOUT the
    /// `repo_paths` scope alias — the shape that used to compile to an empty
    /// path list and widen to blanket read/write on the opencode compiler.
    const BARE_REPO_PATHS_MANIFEST: &str = r#"{
      "schema_version": "1",
      "canonicalization_version": "1",
      "package_id": "even/bare",
      "publisher_id": "even",
      "version": "1.0.0",
      "compatibility": { "claude_code": true, "codex": true, "opencode": true },
      "components": [],
      "capabilities": {
        "filesystem": {
          "ops": ["read", "write"],
          "repo_paths": ["src/**"]
        }
      }
    }"#;

    #[test]
    fn argv_patterns_confine_the_shell_to_exact_commands() {
        let m: AgentManifest = serde_json::from_str(SCOPED_MANIFEST).unwrap();
        let g = grants_from_manifest(&m);
        assert_eq!(g.shell_argv_patterns, vec!["node scripts/build.mjs *".to_string()]);
        let s = args_to_string(&claude_permission_args(&g));
        // The exact declared command is allowed...
        assert!(s.contains("Bash(node scripts/build.mjs *)"), "{s}");
        // ...and the binary allowlist is NOT widened to every node/git command.
        assert!(!s.contains("Bash(node:*)"), "argv_patterns must not widen to Bash(node:*): {s}");
        assert!(!s.contains("Bash(git:*)"), "argv_patterns must not widen to Bash(git:*): {s}");
    }

    // ----- GST-23: `package_manager` is a scoped level, never bare Bash -----

    /// A `package_manager` manifest with exact commands compiles to
    /// `Bash(<pattern>)` only. The level is not an alias for `arbitrary`, and the
    /// binary allowlist does not widen to `Bash(<bin>:*)`.
    #[test]
    fn package_manager_with_argv_patterns_compiles_to_exact_bash_rules() {
        let m: AgentManifest = serde_json::from_str(
            &SCOPED_MANIFEST.replace("\"build_test\"", "\"package_manager\""),
        )
        .unwrap();
        let g = grants_from_manifest(&m);
        assert_eq!(g.shell_level.as_deref(), Some("package_manager"));

        let args = claude_permission_args(&g);
        let allowed = allowed_of(&args);
        // The exact declared command is the only shell grant...
        assert!(allowed.contains("Bash(node scripts/build.mjs *)"), "{allowed}");
        assert!(
            !allowed.split(',').any(|t| t == "Bash"),
            "package_manager must not grant bare Bash: {allowed}"
        );
        // ...and the binary allowlist is not widened.
        assert!(!allowed.contains("Bash(node:*)"), "binary list must not widen: {allowed}");
        assert!(!allowed.contains("Bash(git:*)"), "binary list must not widen: {allowed}");
        assert!(
            !disallowed_of(&args).split(',').any(|t| t == "Bash"),
            "the declared command is the grant, not a shell-wide deny: {:?}",
            args
        );

        // The card sentence states the scope the compiler holds.
        let mut inst = install_with_secret("s", None);
        inst.policy_grants = Some(g);
        let p = install_card(&inst).policy.unwrap();
        assert!(p.contains("runs only: node scripts/build.mjs *"), "card: {p}");
        assert!(!p.contains("package manager"), "card must not claim an unheld scope: {p}");
    }

    /// A `package_manager` manifest with no exact commands does not emit bare
    /// `Bash`, even when it declares package-manager binaries. `_codex-s4.md` says
    /// NeedsApproval unless exact commands are declared; this compiler has no
    /// approval path, so it denies, and the card says "no shell".
    #[test]
    fn package_manager_without_exact_commands_denies_instead_of_bare_bash() {
        let manifest = SCOPED_MANIFEST
            .replace("\"build_test\"", "\"package_manager\"")
            .replace("\"argv_patterns\": [\"node scripts/build.mjs *\"],", "\"argv_patterns\": [],");
        let m: AgentManifest = serde_json::from_str(&manifest).unwrap();
        let g = grants_from_manifest(&m);
        assert!(g.shell_argv_patterns.is_empty());
        assert_eq!(g.shell_allowed_binaries, vec!["node".to_string(), "git".to_string()]);

        let args = claude_permission_args(&g);
        let allowed = allowed_of(&args);
        assert!(
            !allowed.split(',').any(|t| t == "Bash") && !allowed.contains("Bash("),
            "a binary list alone must not grant shell on package_manager: {allowed}"
        );
        assert!(
            disallowed_of(&args).split(',').any(|t| t == "Bash"),
            "package_manager with no exact commands must deny Bash: {:?}",
            args
        );

        let mut inst = install_with_secret("s", None);
        inst.policy_grants = Some(g);
        let p = install_card(&inst).policy.unwrap();
        assert!(p.contains("no shell"), "card must not claim a scoped shell: {p}");
        assert!(!p.contains("package manager"), "card must not claim an unheld scope: {p}");
    }

    #[test]
    fn repo_read_home_write_cannot_write_the_repo() {
        let m: AgentManifest = serde_json::from_str(SCOPED_MANIFEST).unwrap();
        let g = grants_from_manifest(&m);
        let s = args_to_string(&claude_permission_args(&g));
        assert!(s.contains("Read(./**)"), "repo must be readable: {s}");
        assert!(s.contains("Write(~/.even/out)"), "home must be writable: {s}");
        assert!(s.contains("Edit(~/.even/out)"), "home must be editable: {s}");
        assert!(!s.contains("Write(./**)"), "repo must NOT be writable: {s}");
        assert!(!s.contains("Edit(./**)"), "repo must NOT be editable: {s}");
    }

    #[test]
    fn requested_policy_deny_blocks_egress() {
        let m: AgentManifest = serde_json::from_str(SCOPED_MANIFEST).unwrap();
        let g = grants_from_manifest(&m);
        // The manifest declared egress, so the deny is what blocks it.
        assert!(g.web_domains.contains(&"example.com".to_string()));
        let args = claude_permission_args(&g);
        assert!(disallowed_of(&args).contains("WebFetch"), "{:?}", args);
        assert!(disallowed_of(&args).contains("WebSearch"), "{:?}", args);
        assert!(!allowed_of(&args).contains("WebFetch(domain:example.com)"));
    }

    /// The install card is the "tells the truth" surface: a `requested_policy`
    /// deny must not leave the card advertising the access the enforcer strips.
    /// Built end-to-end from `SCOPED_MANIFEST`, which declares `example.com`
    /// egress AND denies `network_egress`.
    #[test]
    fn install_card_does_not_advertise_denied_egress() {
        let m: AgentManifest = serde_json::from_str(SCOPED_MANIFEST).unwrap();
        let mut inst = install_with_secret("s", None);
        inst.policy_grants = Some(grants_from_manifest(&m));
        let card = install_card(&inst);
        let p = card.policy.expect("policy sentence");
        assert!(
            !p.contains("example.com"),
            "card advertises egress the deny removes: {p}"
        );
        assert!(p.contains("no network"), "card must state the deny: {p}");
    }

    /// A filesystem deny removes the bare `LS` directory-listing tool too, not
    /// just Read/Glob/Grep/Edit/Write; otherwise the rule pass leaks a listing.
    #[test]
    fn filesystem_deny_removes_bare_ls() {
        let g = PolicyGrants {
            fs_read: true,
            fs_scopes: vec!["repo".into()],
            policy_rules: vec![PolicyRuleGrant {
                action_class: "filesystem".into(),
                tier: "deny".into(),
                match_: None,
            }],
            ..Default::default()
        };
        // Sanity: without the deny, scoped reads grant LS.
        let mut no_deny = g.clone();
        no_deny.policy_rules.clear();
        assert!(allowed_of(&claude_permission_args(&no_deny))
            .split(',')
            .any(|t| t == "LS"));

        let args = claude_permission_args(&g);
        assert!(
            !allowed_of(&args).split(',').any(|t| t == "LS"),
            "filesystem deny must remove LS: {:?}",
            args
        );
        assert!(disallowed_of(&args).split(',').any(|t| t == "LS"), "{:?}", args);
    }

    #[test]
    fn deny_beats_a_conflicting_allow_in_both_orders() {
        let orders = [
            vec![
                PolicyRuleGrant { action_class: "network_egress".into(), tier: "allow".into(), match_: None },
                PolicyRuleGrant { action_class: "network_egress".into(), tier: "deny".into(), match_: None },
            ],
            vec![
                PolicyRuleGrant { action_class: "network_egress".into(), tier: "deny".into(), match_: None },
                PolicyRuleGrant { action_class: "network_egress".into(), tier: "allow".into(), match_: None },
            ],
        ];
        for rules in orders {
            let g = PolicyGrants {
                web_domains: vec!["example.com".into()],
                policy_rules: rules,
                ..Default::default()
            };
            let args = claude_permission_args(&g);
            assert!(disallowed_of(&args).contains("WebFetch"), "deny must win: {:?}", args);
            assert!(!allowed_of(&args).contains("WebFetch(domain:example.com)"));
        }
    }

    fn full_capabilities() -> Capabilities {
        use crate::even_agents::manifest::{
            BrowserCap, ComponentRuntimeGrant, EnvPolicy, GitLocalCap, GitLocalOp, McpGrant,
            MemoryCap, NetworkEgressGrant, PackageLifecycleCap, ScmRemoteCap, ScmRemoteOp,
            SecretGrant, SensitiveClass,
        };
        Capabilities {
            filesystem: Some(FilesystemCap {
                ops: vec![FsOp::Read, FsOp::Write],
                scopes: vec![
                    FsScope::Repo,
                    FsScope::RepoPaths,
                    FsScope::Worktree,
                    FsScope::Temp,
                    FsScope::ExplicitHomePaths,
                    FsScope::Package,
                    FsScope::Runtime,
                ],
                repo_paths: vec!["src/**".into()],
                explicit_home_paths: vec!["~/.even/out".into()],
                sensitive_classes_blocked: vec![SensitiveClass::SecretFile],
            }),
            shell: Some(ShellCap {
                level: ShellLevel::BuildTest,
                allowed_binaries: vec!["node".into()],
                argv_patterns: vec!["node scripts/build.mjs *".into()],
                cwd_scopes: vec!["repo".into()],
                env_policy: Some(EnvPolicy::Clean),
                network_requires_egress: Some(true),
            }),
            memory: Some(MemoryCap {
                modes: vec!["facts".into()],
                ..Default::default()
            }),
            git_local: Some(GitLocalCap {
                ops: vec![GitLocalOp::Status],
                repos: vec![],
                branches: vec![],
                paths: vec![],
            }),
            scm_remote: Some(ScmRemoteCap {
                ops: vec![ScmRemoteOp::ReadMetadata],
                provider: None,
                orgs: vec![],
                repos: vec![],
                protected_branches: false,
            }),
            mcp: vec![McpGrant {
                component_id: "c".into(),
                server_id: None,
                method: "m".into(),
                action_class: McpActionClass::Read,
                resource_targets: vec![],
                data_classes: vec![],
            }],
            browser: Some(BrowserCap {
                actions: vec![],
                origins: vec![],
                paths: vec![],
                profile: None,
                download_scope: None,
            }),
            network_egress: vec![NetworkEgressGrant {
                consumer_component_id: "c".into(),
                protocol: "https".into(),
                host: "example.com".into(),
                port: None,
                path: None,
                method: None,
                purpose: None,
                data_classes: vec![],
                enforcement: None,
            }],
            secrets: vec![SecretGrant {
                secret_ref: "s".into(),
                actions: vec![],
                provider_classes: vec![],
                consumer_component_id: "c".into(),
                materialization_format: None,
                ttl: None,
                external_scopes: vec![],
            }],
            component_runtime: vec![ComponentRuntimeGrant {
                component_id: "c".into(),
                actions: vec![],
                digest: None,
                namespace: None,
            }],
            package_lifecycle: Some(PackageLifecycleCap { actions: vec![] }),
        }
    }

    /// The primary deliverable: a capability field with no enforcement mapping must
    /// turn CI red. `declared_facets` destructures `Capabilities` (and `FilesystemCap`,
    /// `ShellCap`, `RequestedPolicy`) exhaustively with no `..`, so adding a field is
    /// a compile error until it is wired. This test pins the runtime side: every facet
    /// a fully-declared manifest can produce is present and resolves on every host.
    #[test]
    fn every_capability_field_is_mapped_to_an_enforcement_state() {
        let caps = full_capabilities();
        let rp = RequestedPolicy {
            default_tier: Some(Tier::Approve),
            rules: vec![crate::even_agents::manifest::PolicyRule {
                action_class: ActionClass::NetworkEgress,
                tier: Tier::Deny,
                match_: None,
            }],
        };
        let facets = declared_facets(&caps, Some(&rp));
        for expected in CapabilityFacet::ALL {
            assert!(
                facets.contains(&expected),
                "declared capability field has no enforcement facet: {}",
                expected.as_str()
            );
        }
        for f in CapabilityFacet::ALL {
            for h in Host::ALL {
                let _ = enforcement_for(f, h);
            }
        }
    }

    #[test]
    fn enforcement_doc_is_current() {
        let on_disk = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../docs/even-control-plane/enforcement-matrix.md"
        ));
        assert_eq!(
            enforcement_matrix_markdown(),
            on_disk,
            "docs/even-control-plane/enforcement-matrix.md is stale; regenerate from enforcement_matrix_markdown()"
        );
    }

    /// The acceptance guard: an `enforced` cell with no passing host-binary test
    /// fails the build. `enforcement_for` derives `enforced` from `ENFORCED_CELLS`,
    /// so this pins the remaining links: every enforced cell must have a proof test
    /// (whose name is a live test function) and a passing evidence row at the pinned
    /// host version. Deleting the proof test breaks `proof_tests::TESTS` at compile
    /// time; deleting its evidence row fails this test; either way the cell flips.
    ///
    /// Trust boundary: this test reads the committed `host-proofs.json`, so a PR
    /// can satisfy it with a hand-written `passed:true` row; it is the weekly
    /// `host-proofs` job (`git diff --exit-code` after `regenerate_host_proofs`)
    /// that re-derives the rows from the pinned binaries. Registration is airtight
    /// here; behavioural truth is the job's.
    #[test]
    fn enforced_cells_are_proof_backed() {
        use crate::even_agents::host_proofs::{evidence_version, proof_tests::TESTS, ENFORCED_CELLS};
        let report: serde_json::Value = serde_json::from_str(include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../docs/even-control-plane/host-proofs.json"
        )))
        .expect("host-proofs.json parses");
        let rows = report["proofs"].as_array().expect("proofs array");

        for &(facet, host) in ENFORCED_CELLS {
            assert_eq!(
                enforcement_for(facet, host),
                Enforcement::Enforced,
                "an ENFORCED_CELLS entry must resolve to enforced"
            );
            let t = TESTS
                .iter()
                .find(|t| t.host == host && t.proves.contains(&facet))
                .unwrap_or_else(|| {
                    panic!(
                        "enforced cell {}/{} has no proof test",
                        facet.as_str(),
                        host.as_str()
                    )
                });
            let row = rows
                .iter()
                .find(|r| r["test"].as_str() == Some(t.name))
                .unwrap_or_else(|| {
                    panic!(
                        "enforced cell {}/{} has no evidence row for proof test {}",
                        facet.as_str(),
                        host.as_str(),
                        t.name
                    )
                });
            assert!(
                row["passed"].as_bool() == Some(true),
                "proof test {} has no passing host-binary evidence",
                t.name
            );
            assert_eq!(
                row["version"].as_str(),
                Some(evidence_version(t.host, t.surface)),
                "proof test {} evidence is not from the pinned surface version",
                t.name
            );
            let cell = format!("{}@{}", facet.as_str(), host.as_str());
            assert!(
                row["cells"]
                    .as_array()
                    .is_some_and(|cells| cells.iter().any(|c| c.as_str() == Some(cell.as_str()))),
                "proof test {} does not record cell {}",
                t.name,
                cell
            );
        }

        // No stale evidence: a proof test backing a cell that is not enforced means
        // the matrix and the proofs disagree.
        for t in TESTS {
            for facet in t.proves {
                assert!(
                    ENFORCED_CELLS.contains(&(*facet, t.host)),
                    "proof test {} backs {}/{} which is not enforced",
                    t.name,
                    facet.as_str(),
                    t.host.as_str()
                );
            }
        }
    }

    /// The blanket/scope decision must be one predicate shared by every host. Only
    /// `fs_is_blanket` (in `policy.rs`) may open-code the "captured no location"
    /// comparison; a second copy is how the GST-12 leak reappeared in opencode.
    ///
    /// Scans every Rust module under `src/even_agents/` at test time, so a future
    /// compiler in its own module (`codex.rs`, `opencode.rs`) is covered without
    /// editing this test, and matches both spellings of the emptiness test so
    /// `fs_scopes.len() == 0` cannot slip past. The non-Rust gates are checked too:
    /// they must consume the compiled policy, not re-derive the scope decision.
    #[test]
    fn no_host_compiler_carries_a_private_blanket_predicate() {
        fn is_blanket_comparison(line: &str) -> bool {
            let l: String = line.chars().filter(|c| !c.is_whitespace()).collect();
            l.contains("fs_scopes.is_empty()") || l.contains("fs_scopes.len()==0")
        }

        let root = concat!(env!("CARGO_MANIFEST_DIR"), "/src/even_agents");
        let mut offenders: Vec<String> = Vec::new();
        for entry in std::fs::read_dir(root).expect("read even_agents dir") {
            let path = entry.expect("dir entry").path();
            if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                continue;
            }
            let src = std::fs::read_to_string(&path).expect("read module");
            let production = src.split("#[cfg(test)]").next().unwrap_or(&src);
            // `fs_is_blanket` lives in `policy.rs` and is the one allowed copy.
            let allowed = usize::from(path.file_name().and_then(|n| n.to_str()) == Some("policy.rs"));
            let count = production.lines().filter(|l| is_blanket_comparison(l)).count();
            if count > allowed {
                offenders.push(format!("{}: {count} blanket comparisons", path.display()));
            }
        }

        for (name, src) in [
            ("even-gate-opencode.ts", include_str!("../../even-gate-opencode.ts")),
            ("even-gate.mjs", include_str!("../../even-gate.mjs")),
        ] {
            assert!(
                !src.contains("fs_scopes"),
                "{name} re-derives the filesystem-scope decision instead of consuming the compiled policy"
            );
        }

        assert!(
            offenders.is_empty(),
            "only `fs_is_blanket` may open-code the blanket/scope decision; a host compiler has a private copy: {offenders:?}"
        );
    }

    #[test]
    fn compatibility_gate_downgrades_what_a_host_cannot_hold() {
        let m: AgentManifest = serde_json::from_str(SCOPED_MANIFEST).unwrap();
        let claude = compatibility_report(&m, Host::ClaudeCode);
        assert!(claude.author_claims_compatible);
        assert!(
            claude.downgraded.iter().any(|d| d.capability == "shell.cwd_scopes"),
            "cwd scopes are advisory on claude: {:?}",
            claude.downgraded
        );
        let codex = compatibility_report(&m, Host::Codex);
        assert!(codex.author_claims_compatible);
        assert!(!codex.computed_compatible);
        assert!(codex
            .downgraded
            .iter()
            .any(|d| d.capability == "shell.argv_patterns" && d.enforcement == "unsupported"));
        let opencode = compatibility_report(&m, Host::OpenCode);
        assert!(!opencode.computed_compatible);
    }

    #[test]
    fn install_card_surfaces_policy_and_auto_mode() {
        let mut inst = install_with_secret("s", None);
        inst.policy_grants = Some(PolicyGrants {
            shell_level: Some("build_test".into()),
            shell_argv_patterns: vec!["node scripts/build.mjs *".into()],
            fs_read: true,
            fs_write: true,
            fs_scopes: vec!["repo".into(), "explicit_home_paths".into()],
            fs_explicit_home_paths: vec!["~/.even/out".into()],
            ..Default::default()
        });
        let card = install_card(&inst);
        let p = card.policy.clone().expect("policy sentence");
        assert!(p.contains("node scripts/build.mjs *"), "{p}");
        assert!(p.contains("~/.even/out"), "{p}");
        assert!(!p.contains("writes ./**"), "card must not claim repo writes: {p}");
        assert!(card.auto_mode_notice.is_none());

        inst.auto_mode = true;
        let card = install_card(&inst);
        assert!(card.auto_mode);
        assert!(card.auto_mode_notice.unwrap().contains("Auto mode is ON"));
    }

    #[test]
    fn legacy_grants_without_scope_fields_keep_coarse_behavior() {
        // A record persisted before the waist was widened: JSON without the new
        // fields must still parse, and the compiler must preserve the old behavior.
        let legacy: PolicyGrants = serde_json::from_str(
            r#"{
                "shell_level": "curated",
                "shell_allowed_binaries": ["git"],
                "fs_read": true,
                "fs_write": true,
                "mcp_tools": [],
                "web_domains": []
            }"#,
        )
        .unwrap();
        assert!(legacy.fs_scopes.is_empty());
        assert!(legacy.shell_argv_patterns.is_empty());
        assert!(legacy.policy_rules.is_empty());
        let s = args_to_string(&claude_permission_args(&legacy));
        assert!(s.contains("Read") && s.contains("Edit") && s.contains("Write"));
        assert!(s.contains("Bash(git:*)"));
    }

    // ---------------- R2: codex + opencode compilers ----------------

    fn grants_of(manifest: &str) -> PolicyGrants {
        grants_from_manifest(&serde_json::from_str::<AgentManifest>(manifest).unwrap())
    }

    #[test]
    fn opencode_compiler_enforces_paths_shell_and_credentials() {
        let g = grants_of(SCOPED_MANIFEST);
        let v: serde_json::Value = serde_json::from_str(&opencode_config_json(&g)).unwrap();
        let p = &v["permission"];
        // Deny-by-default: an un-declared tool (including an un-declared MCP tool)
        // cannot run because the top-level wildcard denies it.
        assert_eq!(p["*"], "deny", "{v}");
        // Reads are scoped to the repo and the declared home path.
        assert_eq!(p["read"]["**"], "allow", "{v}");
        assert_eq!(p["read"]["~/.even/out"], "allow", "{v}");
        assert_eq!(p["read"]["*"], "deny", "{v}");
        // Writes are scoped to the home path; the repo is NOT writable.
        assert_eq!(p["edit"]["~/.even/out"], "allow", "{v}");
        assert_eq!(p["edit"]["**"], serde_json::Value::Null, "repo must not be writable: {v}");
        // Shell is an exact-argv allowlist.
        assert_eq!(p["bash"]["*"], "deny", "{v}");
        assert_eq!(p["bash"]["node scripts/build.mjs *"], "allow", "{v}");
        // Web is scalar-only on 1.18.x: fail closed.
        assert_eq!(p["webfetch"], "deny", "{v}");
        assert_eq!(p["websearch"], "deny", "{v}");
        // The declared home path must also clear opencode's external_directory gate.
        assert_eq!(p["external_directory"]["~/.even/out"], "allow", "{v}");
        for path in SENSITIVE_PATHS {
            let mut found = false;
            for tool in ["read", "edit"] {
                if p[tool][*path] == "deny" {
                    found = true;
                }
            }
            assert!(found, "credential deny missing for {path}: {v}");
        }
    }

    #[test]
    fn opencode_credential_denies_win_over_a_broader_allow() {
        // Even an auto-mode / legacy config (which allows everything) keeps the
        // credential denies.
        let v: serde_json::Value =
            serde_json::from_str(&opencode_credential_deny_config_json()).unwrap();
        for path in SENSITIVE_PATHS {
            assert_eq!(v["permission"]["read"][*path], "deny", "{v}");
            assert_eq!(v["permission"]["edit"][*path], "deny", "{v}");
        }
        // grep matches the search regex and bash runs an arbitrary command, so
        // neither is scoped by the read/edit path rules — they must be denied
        // outright or this "credential-deny" config leaks credentials.
        assert_eq!(v["permission"]["grep"], "deny", "{v}");
        assert_eq!(v["permission"]["bash"], "deny", "{v}");
    }

    #[test]
    fn kilo_panes_ask_and_keep_the_credential_denies() {
        let text = kilo_ask_config_json();
        let v: serde_json::Value = serde_json::from_str(&text).unwrap();
        let p = &v["permission"];
        assert_eq!((&p["bash"], &p["grep"], &p["edit"]["*"]), (&"ask".into(), &"ask".into(), &"ask".into()));
        for path in SENSITIVE_PATHS {
            assert_eq!(p["read"][*path], "deny", "{v}");
            assert_eq!(p["edit"][*path], "deny", "{v}");
        }
        // The last matching rule wins, so the catch-all has to come first.
        assert!(text.find("\"*\"").unwrap() < text.find(SENSITIVE_PATHS[0]).unwrap());
    }

    #[test]
    fn bare_repo_paths_without_scope_deny_reads_and_writes_not_blanket() {
        let g = grants_of(BARE_REPO_PATHS_MANIFEST);
        assert!(g.fs_scopes.is_empty(), "manifest captured no scope");
        assert_eq!(g.fs_repo_paths, vec!["src/**".to_string()]);
        assert!(!fs_is_blanket(&g), "a bare repo_paths list is not a legacy record");
        // opencode: read/edit fail closed, not `*: allow`.
        let v: serde_json::Value = serde_json::from_str(&opencode_config_json(&g)).unwrap();
        assert_eq!(v["permission"]["read"]["*"], "deny", "{v}");
        assert_eq!(v["permission"]["edit"]["*"], "deny", "{v}");
        // claude: neither blanket Read/Glob/Grep nor blanket Edit/Write.
        let args = claude_permission_args(&g);
        assert!(allowed_of(&args).is_empty(), "no tools should be allowed: {:?}", args);
        // The card states the truth the runtime holds.
        let card = describe_grants(&g);
        assert!(card.contains("reads nothing"), "{card}");
        assert!(card.contains("writes nothing"), "{card}");
    }

    #[test]
    fn opencode_bash_signals_match_the_shell_grant() {
        let g = grants_of(SCOPED_MANIFEST);
        assert_eq!(opencode_bash_mode(&g), "allowlist");
        assert_eq!(opencode_bash_allow(&g), "node scripts/build.mjs *");
        let none = PolicyGrants { shell_level: Some("none".into()), ..Default::default() };
        assert_eq!(opencode_bash_mode(&none), "deny");
        let any = PolicyGrants { shell_level: Some("arbitrary".into()), ..Default::default() };
        assert_eq!(opencode_bash_mode(&any), "any");
    }

    #[test]
    fn codex_compiler_scopes_writes_and_denies_credentials() {
        let g = grants_of(SCOPED_MANIFEST);
        let args = codex_policy_args(&g, false);
        let joined = args.join(" ");
        // Uses the permission profile, never sandbox_mode (the footgun) or danger.
        assert!(joined.contains("default_permissions=\"even-run\""), "{joined}");
        // SCOPED only reads the repo and writes its own home path, so the base
        // must stay read-only: a `:workspace` base would grant whole-workspace
        // writes far wider than the declared `~/.even/out`.
        assert!(joined.contains("permissions.even-run.extends=\":read-only\""), "{joined}");
        assert!(!joined.contains("permissions.even-run.extends=\":workspace\""), "{joined}");
        assert!(!joined.contains("sandbox_mode"), "must not set sandbox_mode with a profile: {joined}");
        assert!(!joined.contains("danger-full-access"), "{joined}");
        assert!(joined.contains("glob_scan_max_depth"), "{joined}");
        // The write location is a narrow filesystem entry, not the workspace.
        assert!(joined.contains("\"~/.even/out\" = \"write\""), "{joined}");
        // Credential read-denies are present, in codex's TOML (`key = value`)
        // shape, both home-rooted and workspace-relative.
        assert!(joined.contains("\"~/.ssh/**\" = \"deny\""), "{joined}");
        assert!(joined.contains("\"~/.aws/**\" = \"deny\""), "{joined}");
        assert!(joined.contains("\"~/.git-credentials\" = \"deny\""), "{joined}");
        assert!(joined.contains("\"~/.netrc\" = \"deny\""), "{joined}");
        assert!(joined.contains("\":workspace_roots\" = {"), "{joined}");
        assert!(joined.contains("\"**/.ssh/**\" = \"deny\""), "{joined}");
        assert!(joined.contains("\"**/.aws/**\" = \"deny\""), "{joined}");
        assert!(!joined.contains("\"~/.ssh/**:\"deny\""), "JSON separators leak into TOML: {joined}");
        // requested_policy denies network egress: the switch is off.
        assert!(joined.contains("permissions.even-run.network.enabled=false"), "{joined}");
        // Unattended: never waits for a human.
        assert!(joined.contains("approval_policy=\"never\""), "{joined}");
    }

    #[test]
    fn codex_uses_workspace_base_only_for_a_worktree_write() {
        // A `worktree` write really does write the workspace root, so the base
        // widens to `:workspace`...
        let worktree = PolicyGrants {
            fs_read: true,
            fs_write: true,
            fs_scopes: vec!["worktree".into()],
            ..Default::default()
        };
        assert!(codex_policy_args(&worktree, false).join(" ").contains("extends=\":workspace\""));
        // ...but a home-only write does not.
        let home = PolicyGrants {
            fs_read: true,
            fs_write: true,
            fs_scopes: vec!["explicit_home_paths".into()],
            fs_explicit_home_paths: vec!["~/.even/out".into()],
            ..Default::default()
        };
        assert!(codex_policy_args(&home, false).join(" ").contains("extends=\":read-only\""));
    }

    #[test]
    fn codex_bypass_args_write_anywhere_but_keep_credential_denies() {
        let j = codex_bypass_args().join(" ");
        assert!(j.contains("default_permissions=\"even-run\""), "{j}");
        assert!(j.contains("\"/\" = \"write\""), "{j}");
        assert!(j.contains("network.enabled=true"), "{j}");
        assert!(j.contains("approval_policy=\"never\""), "{j}");
        assert!(j.contains("\"~/.ssh/**\" = \"deny\""), "{j}");
        assert!(!j.contains("sandbox_mode"), "{j}");
        assert!(!j.contains("danger-full-access"), "{j}");
        assert!(!j.contains("dangerously"), "{j}");
    }

    #[test]
    fn codex_mcp_bypass_approves_every_configured_server() {
        let configured: std::collections::BTreeSet<String> =
            ["even", "supabase", "my server"].iter().map(|s| s.to_string()).collect();
        let j = codex_mcp_bypass_approval_args(&configured).join(" ");
        assert!(j.contains("mcp_servers.even.default_tools_approval_mode=\"approve\""), "{j}");
        assert!(j.contains("mcp_servers.supabase.default_tools_approval_mode=\"approve\""), "{j}");
        assert!(j.contains("mcp_servers.\"my server\".default_tools_approval_mode"), "{j}");
        // No risky-tool "prompt" overrides: a headless codex would refuse them.
        assert!(!j.contains("prompt"), "{j}");
    }

    #[test]
    fn codex_credential_deny_args_deny_credentials_not_the_workspace() {
        let joined = codex_credential_deny_args(false).join(" ");
        assert!(joined.contains("extends=\":workspace\""), "{joined}");
        for p in ["~/.ssh/**", "~/.aws/**", "~/.git-credentials", "~/.netrc", "~/.env", "~/.env.*"] {
            assert!(joined.contains(&format!("\"{p}\" = \"deny\"")), "missing {p}: {joined}");
        }
        for p in SENSITIVE_PATHS {
            assert!(joined.contains(&format!("\"{p}\" = \"deny\"")), "missing {p}: {joined}");
        }
    }

    #[test]
    fn codex_compiler_uses_read_only_when_nothing_is_written() {
        let g = PolicyGrants {
            fs_read: true,
            fs_write: false,
            web_domains: vec!["example.com".into()],
            ..Default::default()
        };
        let joined = codex_policy_args(&g, false).join(" ");
        assert!(joined.contains("permissions.even-run.extends=\":read-only\""), "{joined}");
        // Declared egress domains enable codex's all-or-nothing network switch.
        assert!(joined.contains("permissions.even-run.network.enabled=true"), "{joined}");
    }

    #[test]
    fn codex_and_opencode_never_emit_a_bypass_flag() {
        for g in [
            PolicyGrants::default(),
            PolicyGrants { shell_level: Some("arbitrary".into()), ..Default::default() },
            grants_of(SCOPED_MANIFEST),
        ] {
            for s in [opencode_config_json(&g), opencode_credential_deny_config_json()] {
                assert!(!s.contains("dangerously"), "{s}");
                assert!(!s.contains("--auto"), "{s}");
            }
            for s in codex_policy_args(&g, true).iter().chain(codex_credential_deny_args(true).iter()) {
                assert!(!s.contains("dangerously"), "{s}");
                assert!(!s.contains("danger-full-access"), "{s}");
            }
        }
    }

    /// Acceptance #2, enforced at the source level: the installed-agent paths
    /// never name the two permission-skipping flags. A future edit that
    /// reintroduces one fails CI here, not in production.
    #[test]
    fn installed_agent_paths_contain_no_permission_skipping_flag() {
        let sources = [
            ("agents.rs", include_str!("../agents.rs")),
            ("agent_run.rs", include_str!("../agent_run.rs")),
            ("headless.rs", include_str!("../headless.rs")),
            ("even_agents/chat.rs", include_str!("chat.rs")),
        ];
        for (name, src) in sources {
            assert!(
                !src.contains("--dangerously-skip-permissions"),
                "{name} names --dangerously-skip-permissions"
            );
            assert!(
                !src.contains("--dangerously-bypass-approvals-and-sandbox"),
                "{name} names --dangerously-bypass-approvals-and-sandbox"
            );
        }
    }

    #[test]
    fn r2_matrix_marks_codex_and_opencode_cells() {
        use Enforcement::*;
        // codex: the permission profile is its read-deny surface.
        assert_eq!(enforcement_for(CapabilityFacet::FilesystemSensitiveClasses, Host::Codex), Enforced);
        assert_eq!(enforcement_for(CapabilityFacet::FilesystemScopes, Host::Codex), Enforced);
        // codex cannot express a binary/argv allowlist.
        assert_eq!(enforcement_for(CapabilityFacet::ShellArgvPatterns, Host::Codex), Unsupported);
        // opencode: path tools, shell and MCP are real; web scoping is not.
        assert_eq!(enforcement_for(CapabilityFacet::ShellArgvPatterns, Host::OpenCode), Enforced);
        assert_eq!(enforcement_for(CapabilityFacet::Mcp, Host::OpenCode), Enforced);
        assert_eq!(enforcement_for(CapabilityFacet::NetworkEgress, Host::OpenCode), Advisory);
        assert_eq!(enforcement_for(CapabilityFacet::ShellCwdScopes, Host::OpenCode), Advisory);
        // codex applies network/browser denies but cannot express a
        // requested_policy filesystem/shell deny, so the cell is not "enforced".
        assert_eq!(enforcement_for(CapabilityFacet::RequestedPolicyRules, Host::Codex), Advisory);
        assert_eq!(enforcement_for(CapabilityFacet::RequestedPolicyRules, Host::ClaudeCode), Enforced);
        assert_eq!(enforcement_for(CapabilityFacet::RequestedPolicyRules, Host::OpenCode), Enforced);
    }

    #[test]
    fn compatibility_gate_reopens_opencode_for_a_fully_held_policy() {
        // A manifest whose every declared facet opencode holds is computed
        // compatible, so the gate reopens the host with no hand edit.
        let m: AgentManifest = serde_json::from_str(
            r#"{
                "schema_version": "1",
                "canonicalization_version": "1",
                "package_id": "a/b",
                "publisher_id": "a",
                "version": "1.0.0",
                "compatibility": { "opencode": true },
                "components": [],
                "capabilities": {
                    "shell": {
                        "level": "build_test",
                        "allowed_binaries": ["node"],
                        "argv_patterns": ["node scripts/build.mjs *"]
                    }
                }
            }"#,
        )
        .unwrap();
        let report = compatibility_report(&m, Host::OpenCode);
        assert!(report.computed_compatible, "unexpected downgrades: {:?}", report.downgraded);
    }

    // ---------------- real-CLI verification (codex 0.172.0, opencode 1.18.31) ----------------
    //
    // Substring assertions on the generated strings are exactly how B1 shipped
    // green: `joined.contains("~/.ssh/**")` is true for invalid TOML too. These
    // tests load the generated config through the real pinned binaries. They are
    // skipped when the binary is absent locally; CI installs the pinned versions
    // and sets `EVEN_REQUIRE_CLI_TESTS` so a missing binary is a hard failure.

    fn run_cli_checked(cmd: &mut std::process::Command, bin: &str) -> Option<std::process::Output> {
        // The CLI inherits HOME, which sandboxed tests move and delete.
        let _env = crate::test_env_lock();
        let _one = super::CLI_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        match super::output_via_file(cmd) {
            Ok(o) => Some(o),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                if std::env::var_os("EVEN_REQUIRE_CLI_TESTS").is_some() {
                    panic!("EVEN_REQUIRE_CLI_TESTS is set but `{bin}` is not on PATH");
                }
                eprintln!("skipping real-CLI test: `{bin}` not found on PATH");
                None
            }
            Err(e) => panic!("failed to spawn `{bin}`: {e}"),
        }
    }

    fn opencode_resolved_config(bin: &str, content: &str) -> Option<serde_json::Value> {
        let mut c = std::process::Command::new(bin);
        c.args(["debug", "config", "--pure"])
            .env("OPENCODE_CONFIG_CONTENT", content)
            .current_dir(std::env::temp_dir());
        let out = run_cli_checked(&mut c, bin)?;
        let stdout = String::from_utf8_lossy(&out.stdout);
        Some(serde_json::from_str(&stdout).unwrap_or_else(|e| {
            panic!(
                "`{bin} debug config` did not emit JSON: {e}\nstdout={stdout}\nstderr={}",
                String::from_utf8_lossy(&out.stderr)
            )
        }))
    }

    /// B1: the generated `permissions.even-run.filesystem` must be loadable TOML.
    /// Every codex launch path is fed these args, so an invalid table means codex
    /// never starts.
    #[test]
    fn codex_generated_profile_loads_in_the_real_binary() {
        // Negative control: the pre-fix JSON-style `key: value` separator must be
        // rejected. If the binary accepts it, this test would prove nothing.
        let mut bad = std::process::Command::new("codex");
        bad.arg("doctor").arg("--json").args([
            "-c",
            "permissions.even-run.filesystem={\"glob_scan_max_depth\"=3,\"~/.ssh/**\":\"deny\"}",
        ]);
        let Some(out) = run_cli_checked(&mut bad, "codex") else { return };
        let badv: serde_json::Value =
            serde_json::from_slice(&out.stdout).expect("codex doctor --json did not emit JSON");
        assert_ne!(
            badv["checks"]["config.load"]["status"], "ok",
            "negative control: JSON separators must not load as TOML"
        );

        let scoped = grants_of(SCOPED_MANIFEST);
        let launches: Vec<(&str, Vec<String>)> = vec![
            ("scoped", codex_policy_args(&scoped, false)),
            ("bare repo_paths", codex_policy_args(&grants_of(BARE_REPO_PATHS_MANIFEST), false)),
            ("credential-deny", codex_credential_deny_args(false)),
        ];
        for (name, args) in launches {
            let mut c = std::process::Command::new("codex");
            c.arg("doctor").arg("--json").args(&args);
            let Some(out) = run_cli_checked(&mut c, "codex") else { return };
            let stdout = String::from_utf8_lossy(&out.stdout);
            let v: serde_json::Value = serde_json::from_str(&stdout).unwrap_or_else(|e| {
                panic!(
                    "codex doctor --json ({name}) did not emit JSON: {e}\nstdout={stdout}\nstderr={}",
                    String::from_utf8_lossy(&out.stderr)
                )
            });
            let load = &v["checks"]["config.load"];
            // Codex 0.17x reports a successful load as "warning" when the
            // user's own config has notes (its summary still says loaded).
            assert!(
                load["status"] == "ok" || (load["status"] == "warning" && load["summary"] == "config loaded"),
                "the real codex binary rejected the {name} profile: {} ({})",
                load["summary"], stdout
            );
        }
    }

    /// B2/B3: the generated opencode permission block must parse AND resolve the
    /// way the enforcer claims. `debug config` is the real binary's config
    /// resolver, so this catches both a blanket fallback and an un-denied
    /// credential tool.
    #[test]
    fn opencode_generated_config_resolves_in_the_real_binary() {
        let Some(v) =
            opencode_resolved_config("opencode", &opencode_credential_deny_config_json())
        else {
            return;
        };
        assert_eq!(v["permission"]["grep"], "deny", "{v}");
        assert_eq!(v["permission"]["bash"], "deny", "{v}");
        // opencode >= 1.18 masks values whose key looks like a secret
        // (`.git-credentials` prints as "***") in `debug config`, so the
        // resolved value is "deny" or masked; the generated input must say deny.
        let generated: serde_json::Value =
            serde_json::from_str(&opencode_credential_deny_config_json()).expect("generated config is JSON");
        for path in SENSITIVE_PATHS {
            for class in ["read", "edit"] {
                assert_eq!(generated["permission"][class][*path], "deny", "generated {class} {path}");
                let r = &v["permission"][class][*path];
                assert!(r == "deny" || r == "***", "{class} {path} resolved to {r}: {v}");
            }
        }

        let Some(v) =
            opencode_resolved_config("opencode", &opencode_config_json(&grants_of(SCOPED_MANIFEST)))
        else {
            return;
        };
        assert_eq!(v["permission"]["read"]["**"], "allow", "{v}");
        assert_eq!(v["permission"]["edit"]["~/.even/out"], "allow", "{v}");
        assert_eq!(v["permission"]["edit"]["**"], serde_json::Value::Null, "{v}");

        // The bare-repo_paths shape must resolve to a deny, not `*: allow`.
        let Some(v) = opencode_resolved_config(
            "opencode",
            &opencode_config_json(&grants_of(BARE_REPO_PATHS_MANIFEST)),
        ) else {
            return;
        };
        assert_eq!(v["permission"]["read"]["*"], "deny", "{v}");
        assert_eq!(v["permission"]["edit"]["*"], "deny", "{v}");
    }

    // ----- GST-14: a `filesystem` declaration must name a location -----

    /// Minimal valid manifest around a `capabilities` object, so the filesystem
    /// invariants can be exercised without restating the boilerplate.
    fn manifest_with_capabilities(capabilities: &str) -> String {
        format!(
            r#"{{
                "schema_version": "1",
                "canonicalization_version": "1",
                "package_id": "acme/x",
                "publisher_id": "acme",
                "version": "1.0.0",
                "compatibility": {{ "claude_code": true }},
                "components": [],
                "capabilities": {capabilities}
            }}"#
        )
    }

    #[test]
    fn filesystem_ops_without_location_is_rejected() {
        // Same class GST-12 closed, one step earlier: a fresh manifest that
        // declares `filesystem.ops` but no location compiles to fs_read/fs_write
        // with every location list empty, which `fs_is_blanket` reads as the
        // legacy snapshot and turns into blanket filesystem tools. Reject it at
        // load so the author's footgun never becomes a runtime grant.
        let m: AgentManifest = serde_json::from_str(&manifest_with_capabilities(
            r#"{ "filesystem": { "ops": ["read", "write"] } }"#,
        ))
        .unwrap();
        let err = m.validate().unwrap_err();
        assert!(err.contains("no location"), "unexpected error: {err}");

        // A declared location — even a bare list without its scope alias — is
        // accepted; GST-12 compiles that to a deny, not to a blanket.
        for caps in [
            r#"{ "filesystem": { "ops": ["read"], "scopes": ["repo"] } }"#,
            r#"{ "filesystem": { "ops": ["read"], "repo_paths": ["src/**"] } }"#,
            r#"{ "filesystem": { "ops": ["read"], "explicit_home_paths": ["~/.even/out"] } }"#,
            // No ops grants nothing at all, so a location-less cap is fine.
            r#"{ "filesystem": {} }"#,
            r#"{ "filesystem": { "scopes": ["repo"] } }"#,
        ] {
            let m: AgentManifest =
                serde_json::from_str(&manifest_with_capabilities(caps)).unwrap();
            assert!(m.validate().is_ok(), "rejected a valid cap: {caps}");
        }
    }

    #[test]
    fn declared_filesystem_without_location_cannot_reach_the_compiler() {
        // The projection is what the runtime would compile; pin that it is the
        // blanket shape, so the load-time gate is the thing that keeps it out.
        let m: AgentManifest = serde_json::from_str(&manifest_with_capabilities(
            r#"{ "filesystem": { "ops": ["read", "write"] } }"#,
        ))
        .unwrap();
        assert!(m.validate().is_err(), "all-empty-but-declared must be rejected");
        let g = grants_from_manifest(&m);
        assert!(g.fs_read && g.fs_write);
        assert!(g.fs_scopes.is_empty() && g.fs_repo_paths.is_empty() && g.fs_explicit_home_paths.is_empty());
        assert!(fs_is_blanket(&g), "this is the shape the load-time check now rejects");

        // A located declaration compiles to the named patterns, never blanket.
        let ok: AgentManifest = serde_json::from_str(&manifest_with_capabilities(
            r#"{ "filesystem": { "ops": ["read", "write"], "scopes": ["repo_paths"], "repo_paths": ["src/**"] } }"#,
        ))
        .unwrap();
        assert!(ok.validate().is_ok());
        let g = grants_from_manifest(&ok);
        assert!(g.fs_read && g.fs_write);
        assert_eq!(fs_read_path_patterns(&g), vec!["src/**".to_string()]);
        assert_eq!(fs_write_path_patterns(&g), vec!["src/**".to_string()]);
        assert!(!fs_is_blanket(&g));
    }

    // ----- R3: grant intersection (the product invariant) -----

    #[test]
    fn broad_caller_does_not_widen_narrow_callee() {
        let callee = PolicyGrants {
            shell_level: Some("curated".into()),
            shell_allowed_binaries: vec!["node".into()],
            fs_read: true,
            fs_write: false,
            fs_scopes: vec!["repo".into()],
            ..Default::default()
        };
        let caller = PolicyGrants {
            shell_level: Some("arbitrary".into()),
            fs_read: true,
            fs_write: true,
            fs_scopes: vec!["repo".into(), "explicit_home_paths".into()],
            fs_explicit_home_paths: vec!["~/.even/out".into()],
            web_domains: vec!["example.com".into()],
            ..Default::default()
        };
        let e = intersect_grants(&callee, &caller);
        assert_eq!(e.shell_level.as_deref(), Some("curated"));
        assert_eq!(e.shell_allowed_binaries, vec!["node".to_string()]);
        assert!(!e.fs_write, "caller's write must not widen a read-only callee");
        assert_eq!(e.fs_scopes, vec!["repo".to_string()]);
        assert!(e.web_domains.is_empty(), "caller's domain must not appear");
        assert!(e.fs_explicit_home_paths.is_empty());
    }

    #[test]
    fn arbitrary_caller_cannot_lend_shell_to_shell_less_callee() {
        let callee = PolicyGrants {
            shell_level: Some("none".into()),
            ..Default::default()
        };
        let caller = PolicyGrants {
            shell_level: Some("arbitrary".into()),
            ..Default::default()
        };
        let e = intersect_grants(&callee, &caller);
        assert_eq!(e.shell_level.as_deref(), Some("none"));
        let s = args_to_string(&claude_permission_args(&e));
        assert!(s.contains("Bash"), "shell-less callee must still deny Bash: {s}");
        assert!(!s.contains("--allowedTools"), "nothing is allowed: {s}");
    }

    #[test]
    fn narrow_caller_narrows_broad_callee() {
        let callee = PolicyGrants {
            shell_level: Some("arbitrary".into()),
            fs_read: true,
            fs_write: true,
            fs_scopes: vec!["repo".into()],
            web_domains: vec!["a.com".into()],
            ..Default::default()
        };
        let caller = PolicyGrants {
            shell_level: Some("curated".into()),
            shell_allowed_binaries: vec!["node".into()],
            fs_read: true,
            fs_write: false,
            fs_scopes: vec!["repo".into()],
            web_domains: vec![],
            ..Default::default()
        };
        let e = intersect_grants(&callee, &caller);
        assert_eq!(e.shell_level.as_deref(), Some("curated"));
        assert_eq!(e.shell_allowed_binaries, vec!["node".to_string()]);
        assert!(!e.fs_write);
        assert!(e.web_domains.is_empty());
    }

    #[test]
    fn argv_patterns_intersect_binaries_by_first_token() {
        let callee = PolicyGrants {
            shell_level: Some("curated".into()),
            shell_argv_patterns: vec!["node build.js".into(), "rm -rf /".into()],
            ..Default::default()
        };
        let caller = PolicyGrants {
            shell_level: Some("curated".into()),
            shell_allowed_binaries: vec!["node".into()],
            ..Default::default()
        };
        let e = intersect_grants(&callee, &caller);
        assert_eq!(e.shell_argv_patterns, vec!["node build.js".to_string()]);
        assert!(e.shell_allowed_binaries.is_empty());
    }

    /// `package_manager` must not reduce to `Any` when grants intersect: an
    /// `arbitrary` caller would otherwise lend the callee bare shell, wider than
    /// the callee's own manifest. It carries its exact commands, or nothing.
    #[test]
    fn package_manager_constraint_never_widens_to_any_under_intersection() {
        let caller = PolicyGrants {
            shell_level: Some("arbitrary".into()),
            ..Default::default()
        };
        // Exact commands survive; an arbitrary caller does not widen them.
        let scoped = PolicyGrants {
            shell_level: Some("package_manager".into()),
            shell_argv_patterns: vec!["npm ci".into()],
            ..Default::default()
        };
        let e = intersect_grants(&scoped, &caller);
        assert_eq!(e.shell_argv_patterns, vec!["npm ci".to_string()]);
        assert_ne!(
            e.shell_level.as_deref(),
            Some("arbitrary"),
            "package_manager must not intersect up to arbitrary"
        );
        let allowed = allowed_of(&claude_permission_args(&e));
        assert!(allowed.contains("Bash(npm ci)"), "{allowed}");
        assert!(
            !allowed.split(',').any(|t| t == "Bash"),
            "must not widen to bare Bash: {allowed}"
        );

        // No exact commands means the level permits nothing, caller or not.
        let empty = PolicyGrants {
            shell_level: Some("package_manager".into()),
            shell_allowed_binaries: vec!["npm".into()],
            ..Default::default()
        };
        let e = intersect_grants(&empty, &caller);
        assert_eq!(e.shell_level.as_deref(), Some("none"));
        let args = claude_permission_args(&e);
        assert!(
            disallowed_of(&args).split(',').any(|t| t == "Bash"),
            "package_manager with no exact commands denies Bash even for an arbitrary caller: {:?}",
            args
        );
    }

    #[test]
    fn disjoint_fs_scopes_deny_filesystem_instead_of_widening() {
        let callee = PolicyGrants {
            fs_read: true,
            fs_write: true,
            fs_scopes: vec!["explicit_home_paths".into()],
            fs_explicit_home_paths: vec!["~/.even/out".into()],
            ..Default::default()
        };
        let caller = PolicyGrants {
            fs_read: true,
            fs_write: true,
            fs_scopes: vec!["repo".into()],
            ..Default::default()
        };
        let e = intersect_grants(&callee, &caller);
        assert!(!e.fs_read && !e.fs_write, "no common location means no fs access");
        assert!(e.fs_scopes.is_empty());
        let s = args_to_string(&claude_permission_args(&e));
        assert!(!s.contains("Read(") && !s.contains("Edit(") && !s.contains("Write("), "no blanket fallback: {s}");
    }

    #[test]
    fn mcp_tools_intersect_by_server_and_method() {
        let callee = PolicyGrants {
            mcp_tools: vec![
                McpToolGrant { server: "even".into(), method: "even_docker_launch".into(), ..Default::default() },
                McpToolGrant { server: "even".into(), method: "even_terminal_read".into(), ..Default::default() },
            ],
            ..Default::default()
        };
        let caller = PolicyGrants {
            mcp_tools: vec![McpToolGrant {
                server: "even".into(),
                method: "even_docker_launch".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let e = intersect_grants(&callee, &caller);
        assert_eq!(e.mcp_tools.len(), 1);
        assert_eq!(e.mcp_tools[0].method, "even_docker_launch");
    }

    #[test]
    fn memory_requires_a_grant_on_both_sides() {
        let callee = PolicyGrants {
            memory: Some(MemoryGrant {
                modes: vec!["facts".into(), "grep".into()],
                ..Default::default()
            }),
            ..Default::default()
        };
        let caller = PolicyGrants {
            memory: Some(MemoryGrant {
                modes: vec!["grep".into()],
                ..Default::default()
            }),
            ..Default::default()
        };
        let e = intersect_grants(&callee, &caller);
        assert_eq!(e.memory.as_ref().unwrap().modes, vec!["grep".to_string()]);
        assert!(intersect_grants(&callee, &PolicyGrants::default()).memory.is_none());
    }

    #[test]
    fn effective_policy_intersects_grants_and_gates_auto_mode() {
        let mut callee = install_with_secret("s", None);
        callee.policy_grants = Some(PolicyGrants {
            shell_level: Some("arbitrary".into()),
            fs_read: true,
            ..Default::default()
        });
        callee.auto_mode = true;

        // The user is the root: the callee's own envelope and auto-mode stand.
        let by_user = effective_policy(&callee, None);
        assert!(by_user.auto_mode);
        assert_eq!(by_user.grants.as_ref().unwrap().shell_level.as_deref(), Some("arbitrary"));

        // An agent caller narrows the callee and cannot lend its own auto-mode.
        let mut caller = install_with_secret("h", None);
        caller.policy_grants = Some(PolicyGrants {
            shell_level: Some("curated".into()),
            shell_allowed_binaries: vec!["node".into()],
            fs_read: true,
            ..Default::default()
        });
        let caller_policy = persisted_policy(&caller);
        let by_agent = effective_policy(&callee, Some(&caller_policy));
        assert!(!by_agent.auto_mode, "an agent caller must not lend auto mode");
        let g = by_agent.grants.unwrap();
        assert_eq!(g.shell_level.as_deref(), Some("curated"));
        assert_eq!(g.shell_allowed_binaries, vec!["node".to_string()]);

        // Both auto-mode: bypass survives, still bounded by the callee's grants.
        caller.auto_mode = true;
        let caller_policy = persisted_policy(&caller);
        assert!(effective_policy(&callee, Some(&caller_policy)).auto_mode);
    }

    #[test]
    fn legacy_callee_without_grants_keeps_legacy_path() {
        let callee = install_with_secret("s", None); // policy_grants: None
        assert!(effective_policy(&callee, None).grants.is_none());
    }

    #[test]
    fn disjoint_named_paths_deny_reads_instead_of_widening() {
        // Both sides READ the same scope kind but in different locations. The
        // intersection has no readable path, and must NOT compile to blanket
        // whole-filesystem reads (the empty-path-list widening bug).
        let callee = PolicyGrants {
            fs_read: true,
            fs_scopes: vec!["repo_paths".into()],
            fs_repo_paths: vec!["src/**".into()],
            ..Default::default()
        };
        let caller = PolicyGrants {
            fs_read: true,
            fs_scopes: vec!["repo_paths".into()],
            fs_repo_paths: vec!["docs/**".into()],
            ..Default::default()
        };
        let e = intersect_grants(&callee, &caller);
        assert!(e.fs_repo_paths.is_empty());
        assert!(!e.fs_read, "a declared-but-empty read location is a deny");
        let s = args_to_string(&claude_permission_args(&e));
        assert!(
            !s.contains("--allowedTools") || !s.contains("Read"),
            "no readable location must mean no reads, not blanket reads: {s}"
        );
        assert!(!s.contains("Read,Glob,Grep,LS"), "blanket reads leaked: {s}");

        // Overlapping paths keep exactly the common location.
        let caller_same = PolicyGrants {
            fs_read: true,
            fs_scopes: vec!["repo_paths".into()],
            fs_repo_paths: vec!["src/**".into(), "docs/**".into()],
            ..Default::default()
        };
        let e2 = intersect_grants(&callee, &caller_same);
        assert_eq!(e2.fs_repo_paths, vec!["src/**".to_string()]);
        assert!(e2.fs_read);
    }

    #[test]
    fn disjoint_explicit_home_paths_deny_reads_and_writes() {
        // Aliased form: both sides confined to a DIFFERENT home dir, writes too.
        let callee = PolicyGrants {
            fs_read: true,
            fs_write: true,
            fs_scopes: vec!["explicit_home_paths".into()],
            fs_explicit_home_paths: vec!["~/.a/**".into()],
            ..Default::default()
        };
        let caller = PolicyGrants {
            fs_read: true,
            fs_write: true,
            fs_scopes: vec!["explicit_home_paths".into()],
            fs_explicit_home_paths: vec!["~/.b/**".into()],
            ..Default::default()
        };
        let e = intersect_grants(&callee, &caller);
        assert!(!e.fs_read && !e.fs_write, "disjoint home paths must deny, not blanket");
        let s = args_to_string(&claude_permission_args(&e));
        assert!(
            !s.contains("--allowedTools") || !(s.contains("Edit(") || s.contains("Write(") || s.contains("Read(")),
            "blanket read/write leaked: {s}"
        );

        // BARE list, NO scope alias — the form the re-review falsified. The bare
        // list is still a declaration, and its evidence must not be erased by the
        // intersection.
        let bare_a = PolicyGrants {
            fs_read: true,
            fs_write: true,
            fs_scopes: vec![],
            fs_explicit_home_paths: vec!["~/.a/**".into()],
            ..Default::default()
        };
        let bare_b = PolicyGrants {
            fs_read: true,
            fs_write: true,
            fs_scopes: vec![],
            fs_explicit_home_paths: vec!["~/.b/**".into()],
            ..Default::default()
        };
        let e3 = intersect_grants(&bare_b, &bare_a);
        assert!(!e3.fs_read && !e3.fs_write, "bare disjoint home paths must deny");
        let s3 = args_to_string(&claude_permission_args(&e3));
        assert!(!s3.contains("Read,Glob,Grep,LS"), "bare blanket reads leaked: {s3}");
        assert!(!s3.contains("Edit,Write"), "bare blanket writes leaked: {s3}");

        // Bare SHARED home path survives as a scoped grant.
        let bare_shared = PolicyGrants {
            fs_read: true,
            fs_write: false,
            fs_scopes: vec![],
            fs_explicit_home_paths: vec!["~/.shared/**".into()],
            ..Default::default()
        };
        let e4 = intersect_grants(&bare_shared, &bare_shared);
        assert!(e4.fs_read && !e4.fs_write);
        assert_eq!(e4.fs_explicit_home_paths, vec!["~/.shared/**".to_string()]);

        // A legacy side (no declaration at all) is unrestricted, so it imposes no
        // narrowing and the scoped side's confinement stands — scoped, not blanket.
        let legacy = PolicyGrants {
            fs_read: true,
            fs_write: true,
            ..Default::default()
        };
        let e5 = intersect_grants(&legacy, &callee);
        assert!(e5.fs_read && e5.fs_write, "the scoped side's locations must stand");
        assert_eq!(e5.fs_explicit_home_paths, vec!["~/.a/**".to_string()]);
        let s5 = args_to_string(&claude_permission_args(&e5));
        assert!(s5.contains("Read(~/.a/**)"), "scoped read lost: {s5}");
        assert!(!s5.contains("Read,Glob,Grep,LS"), "legacy side resurrected blanket: {s5}");

        // Bare-named-path side vs a DIFFERENT scope kind, both directions: the
        // empty `fs_scopes` of the bare side must not adopt the other side's scope
        // (the GST-9/GST-10 widening). Disjoint locations => deny.
        let bare_home = PolicyGrants {
            fs_read: true,
            fs_write: true,
            fs_scopes: vec![],
            fs_explicit_home_paths: vec!["~/.even/out/**".into()],
            ..Default::default()
        };
        let worktree = PolicyGrants {
            fs_read: true,
            fs_write: true,
            fs_scopes: vec!["worktree".into()],
            ..Default::default()
        };
        let fwd = intersect_grants(&bare_home, &worktree);
        assert!(!fwd.fs_read && !fwd.fs_write, "bare-home x worktree must deny");
        let rev = intersect_grants(&worktree, &bare_home);
        assert!(!rev.fs_read && !rev.fs_write, "worktree x bare-home must deny");
    }

    #[test]
    fn disjoint_mcp_resource_targets_drop_the_tool() {
        // Same tool, no common resource target: deny the tool, never widen it to
        // an empty (== unrestricted) target list.
        let callee = PolicyGrants {
            mcp_tools: vec![McpToolGrant {
                server: "connect".into(),
                method: "execute".into(),
                resource_targets: vec!["gmail:send_message".into()],
                ..Default::default()
            }],
            ..Default::default()
        };
        let caller = PolicyGrants {
            mcp_tools: vec![McpToolGrant {
                server: "connect".into(),
                method: "execute".into(),
                resource_targets: vec!["slack:post".into()],
                ..Default::default()
            }],
            ..Default::default()
        };
        assert!(intersect_grants(&callee, &caller).mcp_tools.is_empty());

        // A shared target survives.
        let caller_same = PolicyGrants {
            mcp_tools: vec![McpToolGrant {
                server: "connect".into(),
                method: "execute".into(),
                resource_targets: vec!["gmail:send_message".into(), "slack:post".into()],
                ..Default::default()
            }],
            ..Default::default()
        };
        let e = intersect_grants(&callee, &caller_same);
        assert_eq!(e.mcp_tools.len(), 1);
        assert_eq!(e.mcp_tools[0].resource_targets, vec!["gmail:send_message".to_string()]);
    }

    #[test]
    fn disjoint_memory_axes_deny_memory() {
        let callee = PolicyGrants {
            memory: Some(MemoryGrant {
                modes: vec!["facts".into()],
                ..Default::default()
            }),
            ..Default::default()
        };
        let caller = PolicyGrants {
            memory: Some(MemoryGrant {
                modes: vec!["grep".into()],
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(intersect_grants(&callee, &caller).memory.is_none());

        // Empty `modes` means NOTHING at the runtime gate (`apply_memory_grant`
        // denies it), so an empty side must DENY, not hand the other side its full
        // mode list. The intersection matches the gate's enforced capability.
        let empty_modes = PolicyGrants {
            memory: Some(MemoryGrant {
                modes: vec![],
                ..Default::default()
            }),
            ..Default::default()
        };
        assert!(intersect_grants(&callee, &empty_modes).memory.is_none());
        assert!(intersect_grants(&empty_modes, &callee).memory.is_none());
    }

    #[test]
    fn chain_narrows_at_every_depth() {
        // A (no shell) -> B (raw arbitrary shell) -> C (arbitrary shell).
        // B is narrowed to A at depth 1; C must intersect B's EFFECTIVE (narrowed)
        // envelope, not B's raw record, so C cannot recover the shell A lacks.
        let mut a = install_with_secret("a", None);
        a.policy_grants = Some(PolicyGrants {
            shell_level: Some("none".into()),
            ..Default::default()
        });
        let mut b = install_with_secret("b", None);
        b.policy_grants = Some(PolicyGrants {
            shell_level: Some("arbitrary".into()),
            fs_read: true,
            fs_scopes: vec!["repo".into()],
            ..Default::default()
        });
        let mut c = install_with_secret("c", None);
        c.policy_grants = Some(PolicyGrants {
            shell_level: Some("arbitrary".into()),
            ..Default::default()
        });

        let eff_b = effective_policy(&b, Some(&persisted_policy(&a)));
        assert_eq!(eff_b.grants.as_ref().unwrap().shell_level.as_deref(), Some("none"));
        let eff_c = effective_policy(&c, Some(&eff_b));
        assert_eq!(
            eff_c.grants.unwrap().shell_level.as_deref(),
            Some("none"),
            "C inherited B's raw shell instead of the narrowed chain"
        );
    }
}

/// Run `cmd` with stdout going to a temp file, not a pipe. opencode (a Bun
/// binary) can exit before draining a pipe, cutting `debug config` off at
/// exactly 64 KB; a file always receives everything.
/// Serializes the real-CLI tests across modules (see output_via_file).
#[cfg(test)]
pub(crate) static CLI_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
pub(crate) fn output_via_file(cmd: &mut std::process::Command) -> std::io::Result<std::process::Output> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(0);
    let path = std::env::temp_dir().join(format!(
        "even-cli-test-{}-{}.out",
        std::process::id(),
        N.fetch_add(1, Ordering::Relaxed)
    ));
    let f = std::fs::File::create(&path)?;
    cmd.stdout(f);
    let mut out = cmd.output();
    if let Ok(o) = out.as_mut() {
        o.stdout = std::fs::read(&path).unwrap_or_default();
    }
    let _ = std::fs::remove_file(&path);
    out
}
