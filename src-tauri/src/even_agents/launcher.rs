//! Even Agent MCP launcher (S2c-3b-3) — the secure spawn path for packaged MCPs.
//!
//! Design reviewed with Codex (docs/even-control-plane/_codex-s2c3b3.md). Even does
//! NOT spawn MCP servers: it registers {command,args,env} into the coding agent's
//! config (`claude mcp add-json` / `codex mcp add` / opencode) and the AGENT spawns
//! the MCP. So secret VALUES must never be written into that env (they'd be
//! plaintext on disk). Instead EVERY packaged MCP is registered with a LAUNCHER
//! WRAPPER (`~/.even/bin/even-mcp-launch <install_id> <component_id>`) as its
//! command; the wrapper resolves the pinned artifact + (later) brokered secrets at
//! spawn, `env_clear`s, applies an allowlisted env, and execs the real MCP.
//!
//! This module is the secure foundation: the on-disk `LaunchSpec`, ArtifactBinary
//! materialization (sha256 re-verify + executable bit), entrypoint gating that
//! FAILS CLOSED on the not-yet-supported kinds, and the `env_clear` command
//! builder. Install wiring, the wrapper subcommand, and the peer-credentialed
//! secret socket land in the following sub-slices. Cross-OS (PathBuf; cfg(unix)
//! for the executable bit; no Unix-only assumptions in the data model).
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::{Deserialize, Serialize};

use crate::even_agents::canonical::sha256_hex;
use crate::even_agents::manifest::{Component, ComponentKind, McpEntrypoint};
use crate::even_agents::mcp::select_target;
use crate::even_agents::secrets::{
    MaterializeFormat, MaterializeRequest, ResolveRequest, SecretBroker, SecretRef,
};

/// The launcher helper Even drops on disk and registers as the MCP command.
pub const WRAPPER_BIN: &str = "even-mcp-launch";

/// Entrypoint kinds the secure launcher supports today. SystemBinary is policy-gated
/// (S4); NpmBin/PypiConsoleScript need signed offline artifacts (deferred).
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum LaunchKind {
    ArtifactBinary,
}

/// The recorded, deterministic launch description for one installed MCP component.
/// Written under the install dir; read by the wrapper at spawn. Contains NO secret
/// values — only logical env names mapped to secret_refs the broker resolves later.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct LaunchSpec {
    pub install_id: String,
    pub component_id: String,
    pub kind: LaunchKind,
    /// Absolute path to the pinned, materialized artifact.
    pub command: String,
    pub args: Vec<String>,
    /// Non-secret static env only.
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    /// logical_env_var -> secret_ref; resolved+materialized by the broker at spawn
    /// (the peer-credentialed socket path, next sub-slice). Never values.
    #[serde(default)]
    pub env_secret_refs: BTreeMap<String, String>,
    /// sha256 of the pinned artifact, re-verified at launch.
    pub artifact_digest: String,
}

/// `~/.even/bin/even-mcp-launch` — the wrapper command registered for every
/// packaged MCP. (`.exe` is appended by the OS loader on Windows when present.)
pub fn wrapper_path() -> Result<PathBuf, String> {
    let home = crate::home_var().map_err(|e| format!("HOME: {e}"))?;
    Ok(PathBuf::from(home).join(".even").join("bin").join(WRAPPER_BIN))
}

/// Classify an MCP entrypoint, FAILING CLOSED on anything the secure launcher does
/// not yet support. ArtifactBinary is first-class; the rest are deferred with a
/// clear reason (Codex: SystemBinary -> policy/S4; npm/pypi -> signed offline pkg).
pub fn classify_entrypoint(e: &McpEntrypoint) -> Result<LaunchKind, String> {
    match e {
        McpEntrypoint::ArtifactBinary { .. } => Ok(LaunchKind::ArtifactBinary),
        McpEntrypoint::SystemBinary { name } => Err(format!(
            "MCP entrypoint SystemBinary '{name}' is policy-gated; deferred until the policy engine (S4)"
        )),
        McpEntrypoint::NpmBin { bin } => Err(format!(
            "MCP entrypoint NpmBin '{bin}' needs a signed, offline npm artifact; deferred"
        )),
        McpEntrypoint::PypiConsoleScript { script } => Err(format!(
            "MCP entrypoint PyPI '{script}' needs a signed, offline wheel; deferred"
        )),
    }
}

/// Set the executable bit on Unix (no-op on Windows). Used after materializing a
/// pinned binary so the agent can exec it.
fn set_executable(path: &Path) -> Result<(), String> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(path).map_err(|e| e.to_string())?.permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(path, perms).map_err(|e| e.to_string())?;
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
    Ok(())
}

/// Materialize a pinned MCP binary from its (already digest-verified) CAS blob into
/// the component dir, RE-verifying sha256 == the manifest digest, then mark it
/// executable. Returns the absolute path.
pub fn materialize_artifact_binary(
    comp_dir: &Path,
    rel_path: &str,
    blob: &[u8],
    expected_digest: &str,
) -> Result<PathBuf, String> {
    let actual = sha256_hex(blob);
    if actual != expected_digest {
        return Err(format!("artifact digest mismatch: {actual} != {expected_digest}"));
    }
    // Keep the artifact inside comp_dir (no path traversal).
    let rel = Path::new(rel_path);
    if rel.is_absolute() || rel.components().any(|c| matches!(c, std::path::Component::ParentDir)) {
        return Err(format!("unsafe artifact path: {rel_path}"));
    }
    let dest = comp_dir.join(rel);
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
    }
    std::fs::write(&dest, blob).map_err(|e| format!("write artifact: {e}"))?;
    set_executable(&dest)?;
    Ok(dest)
}

/// Build the deterministic LaunchSpec for an MCP component, materializing its
/// ArtifactBinary into `comp_dir`. Fails closed on unsupported entrypoint kinds and
/// (for this slice) on any declared secret refs, which require the broker socket
/// wrapper that lands next.
pub fn build_launch_spec(
    install_id: &str,
    component: &Component,
    comp_dir: &Path,
    os: crate::even_agents::manifest::TargetOs,
    arch: crate::even_agents::manifest::TargetArch,
    blob: &[u8],
) -> Result<LaunchSpec, String> {
    if !matches!(component.kind, ComponentKind::Mcp) {
        return Err(format!("component '{}' is not an MCP", component.component_id));
    }
    let spec = component
        .mcp
        .as_ref()
        .ok_or_else(|| format!("MCP component '{}' has no launch spec", component.component_id))?;
    let target = select_target(spec, os, arch)?;
    let kind = classify_entrypoint(&target.entrypoint)?;
    // env_secret_refs are now supported: recorded here, and resolved at spawn by the
    // wrapper via the peer-credentialed launch socket (broker-materialized, audited).
    let command = match &target.entrypoint {
        McpEntrypoint::ArtifactBinary { path } => {
            materialize_artifact_binary(comp_dir, path, blob, &component.digest)?
                .to_string_lossy()
                .into_owned()
        }
        // classify_entrypoint already rejected the others.
        _ => return Err("unreachable: non-artifact entrypoint passed gating".into()),
    };
    Ok(LaunchSpec {
        install_id: install_id.to_string(),
        component_id: component.component_id.clone(),
        kind,
        command,
        args: target.args.clone(),
        env: spec.env.clone(),
        env_secret_refs: spec.env_secret_refs.clone(),
        artifact_digest: component.digest.clone(),
    })
}

fn launch_spec_file(launch_dir: &Path, component_id: &str) -> PathBuf {
    let safe: String = component_id
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' })
        .collect();
    launch_dir.join(format!("{safe}.json"))
}

/// Persist a LaunchSpec under the install's launch dir.
pub fn write_launch_spec(launch_dir: &Path, spec: &LaunchSpec) -> Result<(), String> {
    std::fs::create_dir_all(launch_dir).map_err(|e| format!("mkdir {}: {e}", launch_dir.display()))?;
    let p = launch_spec_file(launch_dir, &spec.component_id);
    let bytes = serde_json::to_vec_pretty(spec).map_err(|e| e.to_string())?;
    let tmp = p.with_extension("tmp");
    std::fs::write(&tmp, bytes).map_err(|e| format!("write launch spec: {e}"))?;
    std::fs::rename(&tmp, &p).map_err(|e| format!("commit launch spec: {e}"))
}

/// Read a LaunchSpec (the wrapper does this at spawn).
pub fn read_launch_spec(launch_dir: &Path, component_id: &str) -> Result<LaunchSpec, String> {
    let p = launch_spec_file(launch_dir, component_id);
    let bytes = std::fs::read(&p).map_err(|e| format!("read launch spec {}: {e}", p.display()))?;
    serde_json::from_slice(&bytes).map_err(|e| format!("parse launch spec: {e}"))
}

/// Build the child Command the wrapper execs: `env_clear` then an allowlisted env
/// (PATH + HOME), the spec's static env, and the broker-materialized secret env.
/// Secrets only ever live in this child's environment, never in the agent config.
pub fn build_launch_command(spec: &LaunchSpec, secret_env: &BTreeMap<String, String>) -> Command {
    let mut c = crate::proc::command(&spec.command);
    c.args(&spec.args);
    c.env_clear();
    // Minimal inherited env the MCP itself needs to run.
    for key in ["PATH", "HOME", "USERPROFILE", "SystemRoot", "TMPDIR", "TEMP", "TMP"] {
        if let Some(v) = std::env::var_os(key) {
            c.env(key, v);
        }
    }
    for (k, v) in &spec.env {
        c.env(k, v);
    }
    for (k, v) in secret_env {
        c.env(k, v);
    }
    c
}

/// Resolve every `env_secret_ref` in a LaunchSpec to a materialized env value via
/// the S3 broker (purpose = mcp_launch), returning the env map the wrapper applies.
/// Policy + audit run inside the broker; values are short-lived. This is the SERVER
/// side of the launch socket — the peer-credentialed transport is built next.
pub fn resolve_launch_secret_env(
    broker: &SecretBroker,
    spec: &LaunchSpec,
    subject: &str,
    package: &str,
    workspace: &str,
    now_unix: i64,
) -> Result<BTreeMap<String, String>, String> {
    let mut out = BTreeMap::new();
    for (logical_env, ref_str) in &spec.env_secret_refs {
        let secret_ref = SecretRef::parse(ref_str)?;
        let handle = broker.resolve(
            ResolveRequest {
                secret_ref,
                subject: subject.to_string(),
                package: package.to_string(),
                workspace: workspace.to_string(),
                purpose: "mcp_launch".to_string(),
            },
            now_unix,
        )?;
        let mat = broker.materialize(MaterializeRequest {
            handle,
            consumer: spec.component_id.clone(),
            ttl_seconds: 0, // provider default
            format: MaterializeFormat::Env { name: logical_env.clone() },
            now_unix,
        })?;
        let value = std::str::from_utf8(mat.secret_bytes())
            .map_err(|_| format!("secret for {logical_env} is not valid UTF-8"))?
            .to_string();
        out.insert(logical_env.clone(), value);
    }
    Ok(out)
}

/// Re-verify a materialized artifact still matches its pinned digest (defends
/// against on-disk tampering between install and launch).
fn reverify_artifact(path: &str, expected_digest: &str) -> Result<(), String> {
    let blob = std::fs::read(path).map_err(|e| format!("read artifact {path}: {e}"))?;
    let actual = sha256_hex(&blob);
    if actual != expected_digest {
        return Err(format!("artifact digest changed since install ({actual} != {expected_digest})"));
    }
    Ok(())
}

/// Run the launcher for a registered (install, component) pair: read its LaunchSpec,
/// re-verify the artifact, build the env_clear command, and exec the MCP.
fn run_wrapper(install_id: &str, component_id: &str) -> Result<i32, String> {
    let launch_dir = crate::even_agents::installer::root()?
        .join("runs")
        .join(install_id)
        .join("launch");
    let spec = read_launch_spec(&launch_dir, component_id)?;
    reverify_artifact(&spec.command, &spec.artifact_digest)?;
    // Fetch brokered secrets from the running Even app over the peer-credentialed
    // launch socket (only if this MCP declares any). Fails closed if Even is not
    // reachable, so the MCP never starts without its secrets.
    let secret_env = if spec.env_secret_refs.is_empty() {
        BTreeMap::new()
    } else {
        crate::even_agents::launch_ipc::client_request_env(install_id, component_id)?
    };
    let cmd = build_launch_command(&spec, &secret_env);
    exec_or_spawn(cmd)
}

/// Replace this process with the MCP (Unix) or spawn+wait (Windows). On Unix this
/// only returns on failure; on success the agent's stdio passes straight through.
#[cfg(unix)]
fn exec_or_spawn(mut cmd: Command) -> Result<i32, String> {
    use std::os::unix::process::CommandExt;
    Err(format!("exec failed: {}", cmd.exec()))
}

#[cfg(not(unix))]
fn exec_or_spawn(mut cmd: Command) -> Result<i32, String> {
    let status = cmd.status().map_err(|e| format!("spawn failed: {e}"))?;
    Ok(status.code().unwrap_or(1))
}

/// If this process was invoked as the even-mcp-launch wrapper (argv0 basename),
/// act as the MCP launcher and return the process exit code; otherwise return None
/// (normal app mode). On Unix the success path execs and never returns.
pub fn maybe_run_as_wrapper() -> Option<i32> {
    let mut args = std::env::args();
    let arg0 = args.next()?;
    let base = Path::new(&arg0).file_stem().and_then(|s| s.to_str()).unwrap_or("");
    if base != WRAPPER_BIN {
        return None;
    }
    let (install_id, component_id) = match (args.next(), args.next()) {
        (Some(i), Some(c)) => (i, c),
        _ => {
            eprintln!("even-mcp-launch: usage: even-mcp-launch <install_id> <component_id>");
            return Some(2);
        }
    };
    match run_wrapper(&install_id, &component_id) {
        Ok(code) => Some(code),
        Err(e) => {
            eprintln!("even-mcp-launch: {e}");
            Some(1)
        }
    }
}

/// Drop (or refresh) the even-mcp-launch helper at ~/.even/bin so the coding agent
/// can spawn it. Idempotent; re-copies when missing or when the app binary is newer.
/// Best-effort: callers log and continue on error.
pub fn ensure_wrapper_installed() -> Result<(), String> {
    let dest = wrapper_path()?;
    let cur = std::env::current_exe().map_err(|e| format!("current_exe: {e}"))?;
    let parent = dest.parent().ok_or("wrapper path has no parent")?;
    std::fs::create_dir_all(parent).map_err(|e| format!("mkdir {}: {e}", parent.display()))?;
    // macOS kills a copy of a signed app's binary run from outside its bundle, so
    // there the helper is a link. (The launch socket compares resolved paths.)
    #[cfg(target_os = "macos")]
    {
        if std::fs::read_link(&dest).ok().as_deref() == Some(cur.as_path()) {
            return Ok(());
        }
        let tmp = dest.with_extension(format!("{}.tmp", std::process::id()));
        let _ = std::fs::remove_file(&tmp);
        std::os::unix::fs::symlink(&cur, &tmp).map_err(|e| format!("link wrapper: {e}"))?;
        std::fs::rename(&tmp, &dest).map_err(|e| format!("replace wrapper: {e}"))?;
    }
    #[cfg(not(target_os = "macos"))]
    {
        let need_copy = match (std::fs::metadata(&dest), std::fs::metadata(&cur)) {
            (Ok(d), Ok(c)) => match (d.modified(), c.modified()) {
                (Ok(dm), Ok(cm)) => cm > dm, // refresh when the app binary is newer
                _ => true,
            },
            _ => true, // dest missing
        };
        if need_copy {
            std::fs::copy(&cur, &dest).map_err(|e| format!("copy wrapper: {e}"))?;
            set_executable(&dest)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::even_agents::manifest::{
        ArtifactKind, McpLaunchSpec, McpLaunchTarget, McpTransport, TargetArch, TargetOs,
    };

    fn artifact_component(digest: &str) -> Component {
        Component {
            component_id: "acme-mcp".into(),
            kind: ComponentKind::Mcp,
            reference: "acme/mcp".into(),
            version: Some("1.0.0".into()),
            digest: digest.into(),
            size_bytes: None,
            media_type: None,
            artifact_kind: ArtifactKind::Binary,
            source_uri: None,
            resolved_uri: None,
            attestation_digest: None,
            sbom: None,
            mcp: Some(McpLaunchSpec {
                schema_version: "1".into(),
                transport: McpTransport::Stdio,
                targets: vec![McpLaunchTarget {
                    os: vec![],   // any
                    arch: vec![], // any
                    entrypoint: McpEntrypoint::ArtifactBinary { path: "bin/server".into() },
                    args: vec!["--stdio".into()],
                    cwd: None,
                }],
                env: BTreeMap::new(),
                env_secret_refs: BTreeMap::new(),
            }),
        }
    }

    #[test]
    fn classify_gates_unsupported_kinds() {
        assert_eq!(
            classify_entrypoint(&McpEntrypoint::ArtifactBinary { path: "x".into() }).unwrap(),
            LaunchKind::ArtifactBinary
        );
        assert!(classify_entrypoint(&McpEntrypoint::SystemBinary { name: "npx".into() }).is_err());
        assert!(classify_entrypoint(&McpEntrypoint::NpmBin { bin: "x".into() }).is_err());
        assert!(classify_entrypoint(&McpEntrypoint::PypiConsoleScript { script: "x".into() }).is_err());
    }

    #[test]
    fn materialize_verifies_digest_and_sets_exec() {
        let dir = std::env::temp_dir().join(format!("even-launch-{}", sha256_hex(b"u1")));
        let _ = std::fs::remove_dir_all(&dir);
        let blob = b"#!/bin/sh\necho hi\n";
        let digest = sha256_hex(blob);
        let dest = materialize_artifact_binary(&dir, "bin/server", blob, &digest).unwrap();
        assert!(dest.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&dest).unwrap().permissions().mode();
            assert!(mode & 0o111 != 0, "expected executable bit, got {mode:o}");
        }
        // wrong digest fails closed
        assert!(materialize_artifact_binary(&dir, "bin/server", b"tampered", &digest).is_err());
        // path traversal refused
        assert!(materialize_artifact_binary(&dir, "../escape", blob, &sha256_hex(blob)).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn build_spec_for_artifact_binary() {
        let dir = std::env::temp_dir().join(format!("even-launch-{}", sha256_hex(b"u2")));
        let _ = std::fs::remove_dir_all(&dir);
        let blob = b"binary-bytes";
        let digest = sha256_hex(blob);
        let c = artifact_component(&digest);
        let spec = build_launch_spec("inst1", &c, &dir, TargetOs::Macos, TargetArch::Arm64, blob).unwrap();
        assert_eq!(spec.kind, LaunchKind::ArtifactBinary);
        assert!(spec.command.ends_with("bin/server"));
        assert_eq!(spec.args, vec!["--stdio".to_string()]);
        assert_eq!(spec.artifact_digest, digest);
        // roundtrip on disk
        write_launch_spec(&dir, &spec).unwrap();
        let back = read_launch_spec(&dir, "acme-mcp").unwrap();
        assert_eq!(back, spec);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn build_spec_records_secret_refs() {
        // env_secret_refs are now supported (resolved at spawn via the launch
        // socket): the spec is built and carries them for the wrapper to resolve.
        let dir = std::env::temp_dir().join(format!("even-launch-{}", sha256_hex(b"u3")));
        let _ = std::fs::remove_dir_all(&dir);
        let blob = b"x";
        let mut c = artifact_component(&sha256_hex(blob));
        c.mcp
            .as_mut()
            .unwrap()
            .env_secret_refs
            .insert("GITHUB_TOKEN".into(), "even-secret://local-keychain/github".into());
        let spec = build_launch_spec("i", &c, &dir, TargetOs::Linux, TargetArch::X64, blob).unwrap();
        assert_eq!(
            spec.env_secret_refs.get("GITHUB_TOKEN").map(String::as_str),
            Some("even-secret://local-keychain/github")
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn build_command_clears_env_and_applies_secrets() {
        let spec = LaunchSpec {
            install_id: "i".into(),
            component_id: "c".into(),
            kind: LaunchKind::ArtifactBinary,
            command: "/bin/echo".into(),
            args: vec!["hi".into()],
            env: BTreeMap::from([("STATIC".into(), "1".into())]),
            env_secret_refs: BTreeMap::new(),
            artifact_digest: "sha256:aa".into(),
        };
        let mut secret_env = BTreeMap::new();
        secret_env.insert("GITHUB_TOKEN".to_string(), "ghp_x".to_string());
        let cmd = build_launch_command(&spec, &secret_env);
        let envs: std::collections::HashMap<String, Option<String>> = cmd
            .get_envs()
            .map(|(k, v)| (k.to_string_lossy().into_owned(), v.map(|x| x.to_string_lossy().into_owned())))
            .collect();
        assert_eq!(envs.get("STATIC"), Some(&Some("1".to_string())));
        assert_eq!(envs.get("GITHUB_TOKEN"), Some(&Some("ghp_x".to_string())));
    }

    #[test]
    fn reverify_detects_tamper() {
        let dir = std::env::temp_dir().join(format!("even-launch-{}", sha256_hex(b"rv")));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("art");
        std::fs::write(&p, b"good-bytes").unwrap();
        let good = sha256_hex(b"good-bytes");
        assert!(reverify_artifact(p.to_str().unwrap(), &good).is_ok());
        assert!(reverify_artifact(p.to_str().unwrap(), "sha256:deadbeef").is_err());
        assert!(reverify_artifact(dir.join("missing").to_str().unwrap(), &good).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn not_wrapper_mode_under_test_runner() {
        // The test binary's argv0 basename is not "even-mcp-launch", so the app
        // never mistakes a normal launch for the wrapper.
        assert!(maybe_run_as_wrapper().is_none());
    }

    #[test]
    fn resolve_launch_secret_env_materializes_via_broker() {
        use crate::even_agents::secrets::{
            LocalKeychainProvider, MemAuditSink, MemKeychain, PermissiveDevPolicy, SecretBroker,
        };
        let store = MemKeychain::default();
        let prov = LocalKeychainProvider::new(store);
        prov.store(&SecretRef::parse("even-secret://local-keychain/gh").unwrap(), b"ghp_tok")
            .unwrap();
        let broker = SecretBroker::new(
            vec![Box::new(prov)],
            Box::new(PermissiveDevPolicy),
            Box::new(MemAuditSink::default()),
        );
        let mut spec = LaunchSpec {
            install_id: "i".into(),
            component_id: "gh-mcp".into(),
            kind: LaunchKind::ArtifactBinary,
            command: "/bin/echo".into(),
            args: vec![],
            env: BTreeMap::new(),
            env_secret_refs: BTreeMap::new(),
            artifact_digest: "sha256:aa".into(),
        };
        spec.env_secret_refs
            .insert("GITHUB_TOKEN".into(), "even-secret://local-keychain/gh".into());
        let env = resolve_launch_secret_env(&broker, &spec, "user", "acme/x", "ws", 1000).unwrap();
        assert_eq!(env.get("GITHUB_TOKEN"), Some(&"ghp_tok".to_string()));

        // Missing secret fails closed.
        spec.env_secret_refs
            .insert("MISSING".into(), "even-secret://local-keychain/nope".into());
        assert!(resolve_launch_secret_env(&broker, &spec, "user", "acme/x", "ws", 1000).is_err());
    }
}
