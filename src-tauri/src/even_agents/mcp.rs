//! Even Agent MCP launch resolution (S2c-3b-1) — cross-OS target selection.
//!
//! Picks the launch target matching the host OS/arch and resolves the entrypoint to a
//! command + args. The secure launcher WRAPPER (which materializes secrets from the S3
//! broker and execs the pinned artifact) lands after S3; this module only resolves the
//! spec into a concrete command. Cross-OS (no Unix-only assumptions).
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::path::Path;

use crate::even_agents::manifest::{
    Component, McpEntrypoint, McpLaunchSpec, McpLaunchTarget, TargetArch, TargetOs,
};

#[derive(Clone, Debug)]
pub struct ResolvedMcpLaunch {
    pub command: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    /// Logical env var -> secret_ref; the launcher resolves these via the S3 broker.
    pub env_secret_refs: BTreeMap<String, String>,
}

/// The host OS as a manifest TargetOs (None if unsupported).
pub fn host_os() -> Option<TargetOs> {
    match std::env::consts::OS {
        "macos" => Some(TargetOs::Macos),
        "linux" => Some(TargetOs::Linux),
        "windows" => Some(TargetOs::Windows),
        _ => None,
    }
}

/// The host architecture as a manifest TargetArch (None if unsupported).
pub fn host_arch() -> Option<TargetArch> {
    match std::env::consts::ARCH {
        "x86_64" => Some(TargetArch::X64),
        "aarch64" => Some(TargetArch::Arm64),
        _ => None,
    }
}

fn target_matches(os_list: &[TargetOs], arch_list: &[TargetArch], os: TargetOs, arch: TargetArch) -> bool {
    (os_list.is_empty() || os_list.contains(&os)) && (arch_list.is_empty() || arch_list.contains(&arch))
}

/// Pick the launch target matching the host OS/arch (shared by the resolver and the
/// installer's launcher so both agree on which entrypoint runs).
pub fn select_target<'a>(
    spec: &'a McpLaunchSpec,
    os: TargetOs,
    arch: TargetArch,
) -> Result<&'a McpLaunchTarget, String> {
    spec.targets
        .iter()
        .find(|t| target_matches(&t.os, &t.arch, os, arch))
        .ok_or_else(|| "no mcp target for this OS/arch".to_string())
}

/// Resolve a component's MCP launch spec for the given OS/arch: pick the matching target
/// and resolve its entrypoint to a command + args + env (+ secret refs). `artifact_root`
/// is where the component's pinned artifact is materialized.
pub fn resolve_mcp_launch(
    component: &Component,
    artifact_root: &Path,
    os: TargetOs,
    arch: TargetArch,
) -> Result<ResolvedMcpLaunch, String> {
    let spec: &McpLaunchSpec = component
        .mcp
        .as_ref()
        .ok_or_else(|| format!("component '{}' has no mcp launch spec", component.component_id))?;
    let target = spec
        .targets
        .iter()
        .find(|t| target_matches(&t.os, &t.arch, os, arch))
        .ok_or_else(|| format!("component '{}' has no mcp target for this OS/arch", component.component_id))?;

    let command = match &target.entrypoint {
        McpEntrypoint::ArtifactBinary { path } => artifact_root.join(path).to_string_lossy().into_owned(),
        McpEntrypoint::NpmBin { bin } => artifact_root
            .join("node_modules")
            .join(".bin")
            .join(bin)
            .to_string_lossy()
            .into_owned(),
        McpEntrypoint::PypiConsoleScript { script } => {
            artifact_root.join("bin").join(script).to_string_lossy().into_owned()
        }
        // Absolute-path resolution + policy gating is the launcher/policy's job (S3+).
        McpEntrypoint::SystemBinary { name } => name.clone(),
    };

    Ok(ResolvedMcpLaunch {
        command,
        args: target.args.clone(),
        env: spec.env.clone(),
        env_secret_refs: spec.env_secret_refs.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::even_agents::manifest::{ArtifactKind, ComponentKind, McpLaunchTarget, McpTransport};
    use std::path::PathBuf;

    fn mcp_component() -> Component {
        Component {
            component_id: "github-mcp".into(),
            kind: ComponentKind::Mcp,
            reference: "@acme/github-mcp".into(),
            version: Some("1.2.3".into()),
            digest: "sha256:aa".into(),
            size_bytes: None,
            media_type: None,
            artifact_kind: ArtifactKind::Npm,
            source_uri: None,
            resolved_uri: None,
            attestation_digest: None,
            sbom: None,
            mcp: Some(McpLaunchSpec {
                schema_version: "1".into(),
                transport: McpTransport::Stdio,
                targets: vec![McpLaunchTarget {
                    os: vec![TargetOs::Macos, TargetOs::Linux],
                    arch: vec![TargetArch::Arm64],
                    entrypoint: McpEntrypoint::NpmBin { bin: "github-mcp".into() },
                    args: vec!["--stdio".into()],
                    cwd: None,
                }],
                env: BTreeMap::new(),
                env_secret_refs: BTreeMap::new(),
            }),
        }
    }

    #[test]
    fn selects_matching_target() {
        let c = mcp_component();
        let r = resolve_mcp_launch(&c, &PathBuf::from("/pkg"), TargetOs::Macos, TargetArch::Arm64).unwrap();
        assert!(r.command.contains("github-mcp"));
        assert_eq!(r.args, vec!["--stdio".to_string()]);
    }

    #[test]
    fn errors_when_no_target_for_host() {
        let c = mcp_component();
        let err = resolve_mcp_launch(&c, &PathBuf::from("/pkg"), TargetOs::Windows, TargetArch::X64).unwrap_err();
        assert!(err.contains("no mcp target"));
    }

    #[test]
    fn empty_os_arch_matches_any() {
        let mut c = mcp_component();
        if let Some(spec) = c.mcp.as_mut() {
            spec.targets[0].os.clear();
            spec.targets[0].arch.clear();
        }
        assert!(resolve_mcp_launch(&c, &PathBuf::from("/pkg"), TargetOs::Windows, TargetArch::X64).is_ok());
    }
}
