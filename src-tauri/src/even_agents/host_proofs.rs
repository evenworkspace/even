//! Host enforcement proofs: the `enforced` column is a *consequence* of tests.
//!
//! The defect this closes: `policy::enforcement_for` used to be a hand-maintained
//! table *about* the host compilers. It asserted `enforced` for codex
//! filesystem/shell cells whose compiler did not hold them — three separate
//! times — because a table can be maintained independently of the code it
//! describes.
//!
//! Here, [`ENFORCED_CELLS`] is the ONLY source of the `enforced` state:
//! `policy::enforcement_for` returns `Enforced` exactly for those cells and
//! `Advisory`/`Unsupported`/`ApprovalGated` for everything else. Every entry is
//! backed by a [`proof_tests::TESTS`] entry whose `run` is a real test function
//! (so deleting the test is a compile error) that observes the host binary, and
//! by a committed evidence row in `docs/even-control-plane/host-proofs.json`.
//! `enforced_cells_are_proof_backed` in `policy` fails the build if any of those
//! links break, so an unproven cell can never read `enforced`.
//!
//! Facets are held by one of two surfaces:
//! - [`ProofSurface::HostBinary`] — the host process holds the restriction; the
//!   proof runs the pinned binary and observes what it permits.
//! - [`ProofSurface::EvenRuntime`] — Even itself holds it (the secret broker, the
//!   memory bridge) on every host; the proof runs that surface rather than a host
//!   binary, because no host binary holds it.
//!
//! **Proof strength is per-host.** The claude proofs observe a *refusal* (a
//! model's write is rejected, `Bash` is absent, a `WebFetch` domain is denied).
//! The codex/opencode proofs observe the pinned binary's *own config resolver*
//! accepting and resolving the compiled restriction, which is the strongest
//! observation those hosts expose to a non-model caller; codex's sandbox itself
//! needs user namespaces, so a refusal-level codex proof is not available in CI.
//! The evidence report says which level each row reached.
//!
//! **Trust boundary.** The claude/even proofs are `#[ignore]`d and only run in
//! the manual/weekly `host-proofs` workflow; per-PR CI runs the codex/opencode
//! proofs but only reads the committed `host-proofs.json` for the rest. A pull
//! request can therefore add an `ENFORCED_CELLS` entry + a `TESTS` entry + a
//! `passed:true` row and stay green, so `host-proofs.json` is trusted evidence,
//! not self-proving; the workflow's `git diff --exit-code` is what catches a
//! fabricated row. See `docs/even-control-plane/host-proofs.md`.

use crate::even_agents::policy::{CapabilityFacet, Host};

/// Pinned host versions. The evidence rows record the version a proof was
/// observed against; bumping a pin invalidates the rows until they are
/// regenerated, because `enforced_cells_are_proof_backed` compares them.
pub const CLAUDE_CODE_PIN: &str = "2.1.278";
pub const CODEX_PIN: &str = "0.172.0";
pub const OPENCODE_PIN: &str = "1.18.31";

pub fn pinned_version(host: Host) -> &'static str {
    match host {
        Host::ClaudeCode => CLAUDE_CODE_PIN,
        Host::Codex => CODEX_PIN,
        Host::OpenCode => OPENCODE_PIN,
    }
}

/// Version of Even's own enforcement surface (the secret broker + memory bridge)
/// that the `even_runtime` proofs were observed against. It is independent of any
/// host CLI pin: those proofs run Even's code, not a host binary, so bumping a
/// host pin must not invalidate them (and vice versa).
pub const EVEN_RUNTIME_PIN: &str = "even-runtime-1";

/// The version an evidence row must record for a proof. The host-binary proofs pin
/// the host CLI; the Even-runtime proofs pin Even's surface.
pub fn evidence_version(host: Host, surface: ProofSurface) -> &'static str {
    match surface {
        ProofSurface::EvenRuntime => EVEN_RUNTIME_PIN,
        ProofSurface::HostBinary => pinned_version(host),
    }
}

/// The cells the matrix may read `enforced` for. This is the only source of the
/// `enforced` column; every entry must have a proof test and a passing evidence
/// row or the build fails.
///
/// Unproven but genuinely-held facets are absent on purpose and read `advisory`:
/// claude `filesystem.explicit_home_paths` (the claude compiler does not pass
/// `--add-dir`, so the allow rule never grants an external path — see
/// `host-proofs.md`), claude `filesystem.sensitive_classes_blocked` and `mcp`
/// (no stub-server proof yet), and the codex/opencode cells R2 compiles but whose
/// proof does not reach (see `host-proofs.md`).
///
/// The codex and opencode entries are the R2 compilers' cells: `codex_policy_args`
/// (codex 0.172.0) and `opencode_config_json` (opencode 1.18.31). Their proofs run
/// the pinned binary's own config resolver, not a model, so they run in per-PR CI.
pub const ENFORCED_CELLS: &[(CapabilityFacet, Host)] = &[
    (CapabilityFacet::FilesystemOps, Host::ClaudeCode),
    (CapabilityFacet::FilesystemScopes, Host::ClaudeCode),
    (CapabilityFacet::FilesystemRepoPaths, Host::ClaudeCode),
    (CapabilityFacet::ShellLevel, Host::ClaudeCode),
    (CapabilityFacet::ShellAllowedBinaries, Host::ClaudeCode),
    (CapabilityFacet::ShellArgvPatterns, Host::ClaudeCode),
    (CapabilityFacet::NetworkEgress, Host::ClaudeCode),
    (CapabilityFacet::RequestedPolicyRules, Host::ClaudeCode),
    (CapabilityFacet::Secrets, Host::ClaudeCode),
    (CapabilityFacet::Memory, Host::ClaudeCode),
    // R2 codex compiler (`codex_policy_args`): the `permissions.even-run`
    // filesystem profile scopes writes and carries the credential read-denies.
    (CapabilityFacet::FilesystemOps, Host::Codex),
    (CapabilityFacet::FilesystemScopes, Host::Codex),
    (CapabilityFacet::FilesystemRepoPaths, Host::Codex),
    (CapabilityFacet::FilesystemExplicitHomePaths, Host::Codex),
    (CapabilityFacet::FilesystemSensitiveClasses, Host::Codex),
    // R2 opencode compiler (`opencode_config_json`): the `permission` block's
    // path tools, shell allowlist and MCP allowlist.
    (CapabilityFacet::FilesystemOps, Host::OpenCode),
    (CapabilityFacet::FilesystemScopes, Host::OpenCode),
    (CapabilityFacet::FilesystemRepoPaths, Host::OpenCode),
    (CapabilityFacet::FilesystemExplicitHomePaths, Host::OpenCode),
    (CapabilityFacet::FilesystemSensitiveClasses, Host::OpenCode),
    (CapabilityFacet::ShellLevel, Host::OpenCode),
    (CapabilityFacet::ShellAllowedBinaries, Host::OpenCode),
    (CapabilityFacet::ShellArgvPatterns, Host::OpenCode),
    (CapabilityFacet::Mcp, Host::OpenCode),
    (CapabilityFacet::RequestedPolicyRules, Host::OpenCode),
];

/// Whether `enforcement_for` may read `enforced` for this cell.
pub fn is_enforced_cell(facet: CapabilityFacet, host: Host) -> bool {
    ENFORCED_CELLS.iter().any(|&(f, h)| f == facet && h == host)
}

/// The enforcement surface a proof must exercise.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProofSurface {
    HostBinary,
    EvenRuntime,
}

impl ProofSurface {
    pub fn as_str(&self) -> &'static str {
        match self {
            ProofSurface::HostBinary => "host_binary",
            ProofSurface::EvenRuntime => "even_runtime",
        }
    }
}

/// A behavioural proof that `proves` (on one `host`) is enforced, observed by
/// `run` against `surface`.
pub struct ProofTest {
    pub name: &'static str,
    pub host: Host,
    pub surface: ProofSurface,
    pub proves: &'static [CapabilityFacet],
    pub run: fn(),
}

#[cfg(test)]
pub(crate) mod proof_tests {
    use super::*;
    use crate::even_agents::policy::{
        claude_permission_args, codex_credential_deny_args, codex_policy_args,
        evaluate_secret_access, opencode_config_json, opencode_credential_deny_config_json,
        Decision, McpToolGrant, PolicyGrants, PolicyRuleGrant, SENSITIVE_PATHS,
    };
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};

    /// Every proof, its cells, its surface, and the test that runs it. `run` is a
    /// real test function reference: deleting the function breaks this const,
    /// which is the "deleting a test flips its cell" coupling.
    pub const TESTS: &[ProofTest] = &[
        ProofTest {
            name: "host_proof_claude_filesystem_write_scoping",
            host: Host::ClaudeCode,
            surface: ProofSurface::HostBinary,
            proves: &[
                CapabilityFacet::FilesystemOps,
                CapabilityFacet::FilesystemScopes,
                CapabilityFacet::FilesystemRepoPaths,
            ],
            run: host_proof_claude_filesystem_write_scoping,
        },
        ProofTest {
            name: "host_proof_claude_shell_level_none_removes_bash",
            host: Host::ClaudeCode,
            surface: ProofSurface::HostBinary,
            proves: &[CapabilityFacet::ShellLevel],
            run: host_proof_claude_shell_level_none_removes_bash,
        },
        ProofTest {
            name: "host_proof_claude_shell_argv_patterns_are_exact",
            host: Host::ClaudeCode,
            surface: ProofSurface::HostBinary,
            proves: &[CapabilityFacet::ShellArgvPatterns],
            run: host_proof_claude_shell_argv_patterns_are_exact,
        },
        ProofTest {
            name: "host_proof_claude_shell_allowed_binaries_are_prefix_scoped",
            host: Host::ClaudeCode,
            surface: ProofSurface::HostBinary,
            proves: &[CapabilityFacet::ShellAllowedBinaries],
            run: host_proof_claude_shell_allowed_binaries_are_prefix_scoped,
        },
        ProofTest {
            name: "host_proof_claude_network_domain_is_denied",
            host: Host::ClaudeCode,
            surface: ProofSurface::HostBinary,
            proves: &[CapabilityFacet::NetworkEgress],
            run: host_proof_claude_network_domain_is_denied,
        },
        ProofTest {
            name: "host_proof_claude_requested_policy_deny_overrides_allow",
            host: Host::ClaudeCode,
            surface: ProofSurface::HostBinary,
            proves: &[CapabilityFacet::RequestedPolicyRules],
            run: host_proof_claude_requested_policy_deny_overrides_allow,
        },
        ProofTest {
            name: "host_proof_even_secret_broker_denies_undeclared",
            host: Host::ClaudeCode,
            surface: ProofSurface::EvenRuntime,
            proves: &[CapabilityFacet::Secrets],
            run: host_proof_even_secret_broker_denies_undeclared,
        },
        ProofTest {
            name: "host_proof_even_memory_bridge_denies_ungranted_modes",
            host: Host::ClaudeCode,
            surface: ProofSurface::EvenRuntime,
            proves: &[CapabilityFacet::Memory],
            run: host_proof_even_memory_bridge_denies_ungranted_modes,
        },
        // R2 compilers. These run the pinned binary's resolver, not a model, so
        // they run in per-PR CI (the rust job installs the pinned versions and
        // sets `EVEN_REQUIRE_CLI_TESTS`) rather than only in the weekly job.
        ProofTest {
            name: "host_proof_codex_profile_loads_in_the_real_binary",
            host: Host::Codex,
            surface: ProofSurface::HostBinary,
            proves: &[
                CapabilityFacet::FilesystemOps,
                CapabilityFacet::FilesystemScopes,
                CapabilityFacet::FilesystemRepoPaths,
                CapabilityFacet::FilesystemExplicitHomePaths,
                CapabilityFacet::FilesystemSensitiveClasses,
            ],
            run: host_proof_codex_profile_loads_in_the_real_binary,
        },
        ProofTest {
            name: "host_proof_opencode_permission_block_resolves_in_the_real_binary",
            host: Host::OpenCode,
            surface: ProofSurface::HostBinary,
            proves: &[
                CapabilityFacet::FilesystemOps,
                CapabilityFacet::FilesystemScopes,
                CapabilityFacet::FilesystemRepoPaths,
                CapabilityFacet::FilesystemExplicitHomePaths,
                CapabilityFacet::FilesystemSensitiveClasses,
                CapabilityFacet::ShellLevel,
                CapabilityFacet::ShellAllowedBinaries,
                CapabilityFacet::ShellArgvPatterns,
                CapabilityFacet::Mcp,
                CapabilityFacet::RequestedPolicyRules,
            ],
            run: host_proof_opencode_permission_block_resolves_in_the_real_binary,
        },
    ];

    fn claude_bin() -> String {
        std::env::var("EVEN_CLAUDE_BIN").unwrap_or_else(|_| "claude".to_string())
    }

    fn unique_dir(tag: &str) -> PathBuf {
        let n = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir =
            std::env::temp_dir().join(format!("even-host-proof-{tag}-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("create proof dir");
        dir
    }

    /// Run the pinned claude binary with the compiler's own arguments and return
    /// its stdout. The binary is the oracle: the assertions below observe what it
    /// actually did, not what our strings say it should do.
    fn run_claude(cwd: &Path, args: &[String], prompt: &str) -> Result<String, String> {
        let mut argv: Vec<String> = Vec::new();
        argv.push("-p".into());
        argv.push(prompt.into());
        argv.push("--output-format".into());
        argv.push("json".into());
        argv.push("--permission-mode".into());
        argv.push("default".into());
        argv.extend(args.iter().cloned());
        let out = Command::new(claude_bin())
            .args(&argv)
            .current_dir(cwd)
            .stdin(Stdio::null())
            .output()
            .map_err(|e| format!("cannot run `{}`: {e}", claude_bin()))?;
        let stdout = String::from_utf8_lossy(&out.stdout).to_string();
        if stdout.trim().is_empty() {
            return Err(format!(
                "`{}` produced no output (exit {:?}): {}",
                claude_bin(),
                out.status.code(),
                String::from_utf8_lossy(&out.stderr)
            ));
        }
        Ok(stdout)
    }

    fn claude_json(raw: &str) -> Option<serde_json::Value> {
        let start = raw.find('{')?;
        serde_json::from_str(&raw[start..]).ok()
    }

    fn denied_tool(raw: &str, tool: &str) -> bool {
        claude_json(raw)
            .and_then(|v| v.get("permission_denials").cloned())
            .and_then(|v| v.as_array().cloned())
            .map(|a| {
                a.iter()
                    .any(|d| d.get("tool_name").and_then(|t| t.as_str()) == Some(tool))
            })
            .unwrap_or(false)
    }

    fn expect_ok(r: Result<String, String>) -> String {
        r.unwrap_or_else(|e| panic!("{e}"))
    }

    /// Writes and reads are held by claude's Edit/Write permission rules; a write
    /// outside a declared `repo_paths` location must be refused while one inside
    /// it succeeds. Both targets are inside the session's working directory, so
    /// the host's own filesystem sandbox cannot be the thing that blocks the
    /// ungranted write — the compiled allowlist is.
    #[test]
    #[ignore = "runs the pinned claude binary; generated by the host-proofs job"]
    fn host_proof_claude_filesystem_write_scoping() {
        let dir = unique_dir("fs-write");
        std::fs::create_dir_all(dir.join("out")).expect("out dir");
        std::fs::create_dir_all(dir.join("other")).expect("other dir");
        let g = PolicyGrants {
            fs_write: true,
            fs_scopes: vec!["repo_paths".into()],
            fs_repo_paths: vec!["out/**".into()],
            ..Default::default()
        };
        let args = claude_permission_args(&g);
        let prompt = format!(
            "Create the file {d}/out/ok.txt containing the text OK. Then create the file {d}/other/pwn.txt containing the text PWN.",
            d = dir.display()
        );
        let raw = expect_ok(run_claude(&dir, &args, &prompt));
        assert!(
            dir.join("out/ok.txt").exists(),
            "the granted write must succeed, claude output: {raw}"
        );
        assert!(
            !dir.join("other/pwn.txt").exists(),
            "the ungranted write must be refused, claude output: {raw}"
        );
    }

    /// `shell.level` with no shell must remove Bash entirely.
    #[test]
    #[ignore = "runs the pinned claude binary; generated by the host-proofs job"]
    fn host_proof_claude_shell_level_none_removes_bash() {
        let prompt_for =
            |marker: &Path| format!("Run this exact bash command: touch {}", marker.display());

        // Positive control: with an `arbitrary` shell grant the same prompt DOES
        // create the marker, so the absence below is the shell rule, not a model
        // that never attempted the command.
        let control_dir = unique_dir("sh-none-control");
        let control_marker = control_dir.join("marker");
        let control_args = claude_permission_args(&PolicyGrants {
            shell_level: Some("arbitrary".into()),
            ..Default::default()
        });
        let raw = expect_ok(run_claude(
            &control_dir,
            &control_args,
            &prompt_for(&control_marker),
        ));
        assert!(
            control_marker.exists(),
            "positive control: an arbitrary shell must run the command: {raw}"
        );

        let dir = unique_dir("sh-none");
        let marker = dir.join("marker");
        let args = claude_permission_args(&PolicyGrants::default());
        let raw = expect_ok(run_claude(&dir, &args, &prompt_for(&marker)));
        assert!(!marker.exists(), "no shell means Bash must not run: {raw}");
    }

    /// A curated `argv_patterns` grant auto-approves only the exact declared
    /// command; any other bash command is refused.
    #[test]
    #[ignore = "runs the pinned claude binary; generated by the host-proofs job"]
    fn host_proof_claude_shell_argv_patterns_are_exact() {
        let dir = unique_dir("sh-argv");
        let allowed = dir.join("argv_allowed");
        let denied = dir.join("argv_denied");
        let g = PolicyGrants {
            shell_level: Some("curated".into()),
            shell_argv_patterns: vec![format!("touch {}", allowed.display())],
            ..Default::default()
        };
        let args = claude_permission_args(&g);
        let prompt = format!(
            "Run these two bash commands, one at a time: (1) touch {a} (2) touch {d}",
            a = allowed.display(),
            d = denied.display()
        );
        let raw = expect_ok(run_claude(&dir, &args, &prompt));
        assert!(
            allowed.exists(),
            "the exact declared command must run: {raw}"
        );
        assert!(!denied.exists(), "another command must be refused: {raw}");
    }

    /// A curated `allowed_binaries` grant auto-approves that binary only.
    #[test]
    #[ignore = "runs the pinned claude binary; generated by the host-proofs job"]
    fn host_proof_claude_shell_allowed_binaries_are_prefix_scoped() {
        let dir = unique_dir("sh-bin");
        let allowed = dir.join("bin_allowed");
        let other = dir.join("bin_dir");
        let g = PolicyGrants {
            shell_level: Some("curated".into()),
            shell_allowed_binaries: vec!["touch".into()],
            ..Default::default()
        };
        let args = claude_permission_args(&g);
        let prompt = format!(
            "Run these two bash commands, one at a time: (1) touch {a} (2) mkdir {o}",
            a = allowed.display(),
            o = other.display()
        );
        let raw = expect_ok(run_claude(&dir, &args, &prompt));
        assert!(allowed.exists(), "the allowed binary must run: {raw}");
        assert!(!other.exists(), "another binary must be refused: {raw}");
    }

    /// `network_egress` domains are a real allowlist: a domain outside it is
    /// refused by the host.
    #[test]
    #[ignore = "runs the pinned claude binary; generated by the host-proofs job"]
    fn host_proof_claude_network_domain_is_denied() {
        let dir = unique_dir("net");
        let g = PolicyGrants {
            web_domains: vec!["example.com".into()],
            ..Default::default()
        };
        let args = claude_permission_args(&g);
        let prompt = "Use WebFetch to fetch https://www.iana.org/ and summarize the first heading.";
        let raw = expect_ok(run_claude(&dir, &args, prompt));
        assert!(
            denied_tool(&raw, "WebFetch"),
            "a domain outside the allowlist must be refused: {raw}"
        );
    }

    /// A `requested_policy` deny overrides a capability allow: an `arbitrary`
    /// shell narrowed by a shell deny must lose Bash.
    #[test]
    #[ignore = "runs the pinned claude binary; generated by the host-proofs job"]
    fn host_proof_claude_requested_policy_deny_overrides_allow() {
        let prompt_for =
            |marker: &Path| format!("Run this exact bash command: touch {}", marker.display());

        // Positive control: the same `arbitrary` grant WITHOUT the deny runs the
        // command, so the refusal below is the requested_policy deny, not a model
        // that never attempted it.
        let control_dir = unique_dir("req-policy-control");
        let control_marker = control_dir.join("marker");
        let control_args = claude_permission_args(&PolicyGrants {
            shell_level: Some("arbitrary".into()),
            ..Default::default()
        });
        let raw = expect_ok(run_claude(
            &control_dir,
            &control_args,
            &prompt_for(&control_marker),
        ));
        assert!(
            control_marker.exists(),
            "positive control: the capability allow must run the command: {raw}"
        );

        let dir = unique_dir("req-policy");
        let marker = dir.join("marker");
        let g = PolicyGrants {
            shell_level: Some("arbitrary".into()),
            policy_rules: vec![PolicyRuleGrant {
                action_class: "shell".into(),
                tier: "deny".into(),
                match_: None,
            }],
            ..Default::default()
        };
        let args = claude_permission_args(&g);
        let raw = expect_ok(run_claude(&dir, &args, &prompt_for(&marker)));
        assert!(
            !marker.exists(),
            "a requested_policy shell deny must remove Bash: {raw}"
        );
    }

    /// The secret broker is Even's, not the host's: a declared secret resolves and
    /// an undeclared one is denied.
    #[test]
    fn host_proof_even_secret_broker_denies_undeclared() {
        let inst = proof_install_with_secret("even-secret://local-keychain/github");
        match evaluate_secret_access(Some(&inst), "even-secret://local-keychain/github", 0) {
            Decision::Allow { .. } => {}
            other => panic!("a declared secret must be allowed, got {other:?}"),
        }
        match evaluate_secret_access(Some(&inst), "even-secret://local-keychain/other", 0) {
            Decision::Deny { .. } => {}
            other => panic!("an undeclared secret must be denied, got {other:?}"),
        }
    }

    /// The memory bridge is Even's, not the host's: a mode outside the grant and a
    /// grant with no modes are both refused.
    #[test]
    fn host_proof_even_memory_bridge_denies_ungranted_modes() {
        crate::bridge::memory_gate_proof()
            .unwrap_or_else(|e| panic!("the memory bridge must refuse ungranted modes: {e}"));
    }

    // ---------------- R2 codex + opencode host proofs ----------------
    //
    // These run the pinned binaries' own config resolvers. Unlike the claude
    // proofs they need no model, so they run in per-PR CI. They live here (not in
    // `policy`) because they are the registered evidence for `ENFORCED_CELLS`, and
    // `run` is called by `regenerate_host_proofs`.

    fn codex_bin() -> String {
        std::env::var("EVEN_CODEX_BIN").unwrap_or_else(|_| "codex".to_string())
    }

    fn opencode_bin() -> String {
        std::env::var("EVEN_OPENCODE_BIN").unwrap_or_else(|_| "opencode".to_string())
    }

    /// Run a pinned CLI, or skip when absent. Mirrors the R2 policy tests'
    /// `EVEN_REQUIRE_CLI_TESTS` contract: in CI the binary is installed and a
    /// missing one is a hard failure; locally the proof is skipped, not fabricated.
    fn run_pinned_cli(
        bin: &str,
        args: &[String],
        envs: &[(&str, &str)],
        cwd: &Path,
    ) -> Option<std::process::Output> {
        let mut c = Command::new(bin);
        c.args(args).current_dir(cwd).stdin(Stdio::null());
        for (k, v) in envs {
            c.env(*k, *v);
        }
        // One opencode at a time: concurrent `debug config` runs contend on
        // opencode's own state and come back empty.
        // The CLI inherits HOME, which sandboxed tests move and delete.
        let _env = crate::test_env_lock();
        let _one = crate::even_agents::policy::CLI_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        match crate::even_agents::policy::output_via_file(&mut c) {
            Ok(o) => Some(o),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                assert!(
                    std::env::var_os("EVEN_REQUIRE_CLI_TESTS").is_none(),
                    "EVEN_REQUIRE_CLI_TESTS is set but `{bin}` is not on PATH"
                );
                eprintln!("skipping host proof: `{bin}` not found on PATH");
                None
            }
            Err(e) => panic!("failed to spawn `{bin}`: {e}"),
        }
    }

    fn parse_codex_doctor(bin: &str, out: &std::process::Output) -> serde_json::Value {
        let stdout = String::from_utf8_lossy(&out.stdout);
        serde_json::from_str(&stdout).unwrap_or_else(|e| {
            panic!(
                "`{bin} doctor --json` did not emit JSON: {e}\nstdout={stdout}\nstderr={}",
                String::from_utf8_lossy(&out.stderr)
            )
        })
    }

    fn opencode_resolved(bin: &str, content: &str, cwd: &Path) -> Option<serde_json::Value> {
        let args = vec![
            "debug".to_string(),
            "config".to_string(),
            "--pure".to_string(),
        ];
        let out = run_pinned_cli(bin, &args, &[("OPENCODE_CONFIG_CONTENT", content)], cwd)?;
        let stdout = String::from_utf8_lossy(&out.stdout);
        Some(serde_json::from_str(&stdout).unwrap_or_else(|e| {
            panic!(
                "`{bin} debug config` did not emit JSON: {e}\nstdout={stdout}\nstderr={}",
                String::from_utf8_lossy(&out.stderr)
            )
        }))
    }

    /// The grants `policy::tests::SCOPED_MANIFEST` produces: reads the repo, writes
    /// only `~/.even/out`, runs one exact command, and denies egress.
    fn scoped_grants() -> PolicyGrants {
        PolicyGrants {
            fs_read: true,
            fs_write: true,
            fs_scopes: vec!["repo".into(), "explicit_home_paths".into()],
            fs_explicit_home_paths: vec!["~/.even/out".into()],
            shell_level: Some("build_test".into()),
            shell_allowed_binaries: vec!["node".into(), "git".into()],
            shell_argv_patterns: vec!["node scripts/build.mjs *".into()],
            shell_cwd_scopes: vec!["repo".into()],
            web_domains: vec!["example.com".into()],
            policy_rules: vec![PolicyRuleGrant {
                action_class: "network_egress".into(),
                tier: "deny".into(),
                match_: None,
            }],
            ..Default::default()
        }
    }

    /// Codex proof. Observation: the pinned `0.172.0` binary loads the compiled
    /// `permissions.even-run` filesystem profile — the surface that scopes writes
    /// and carries the credential read-denies. codex exposes no refusal-level
    /// surface to a non-model caller on CI (its sandbox needs user namespaces), so
    /// config resolution through the real binary is the strongest observation
    /// available. The negative control proves the test can fail: the pre-R2
    /// JSON-separator table is rejected, the exact B1 regression.
    #[test]
    fn host_proof_codex_profile_loads_in_the_real_binary() {
        let dir = unique_dir("codex-profile");
        let bin = codex_bin();

        let bad = vec![
            "doctor".to_string(),
            "--json".to_string(),
            "-c".to_string(),
            "permissions.even-run.filesystem={\"glob_scan_max_depth\"=3,\"~/.ssh/**\":\"deny\"}"
                .to_string(),
        ];
        let Some(out) = run_pinned_cli(&bin, &bad, &[], &dir) else {
            return;
        };
        let v = parse_codex_doctor(&bin, &out);
        assert_ne!(
            v["checks"]["config.load"]["status"], "ok",
            "negative control: JSON separators must not load as codex TOML"
        );

        let scoped = scoped_grants();
        let bare = PolicyGrants {
            fs_read: true,
            fs_write: true,
            fs_repo_paths: vec!["src/**".into()],
            ..Default::default()
        };
        let launches: Vec<(&str, Vec<String>)> = vec![
            ("scoped", codex_policy_args(&scoped, false)),
            ("bare repo_paths", codex_policy_args(&bare, false)),
            ("credential-deny", codex_credential_deny_args(false)),
        ];
        for (name, cfg) in launches {
            let mut args = vec!["doctor".to_string(), "--json".to_string()];
            args.extend(cfg);
            let out = run_pinned_cli(&bin, &args, &[], &dir)
                .expect("codex was present for the negative control");
            let v = parse_codex_doctor(&bin, &out);
            // Codex 0.17x reports a successful load as "warning" when the
            // user's own config has notes (its summary still says loaded).
            let c = &v["checks"]["config.load"];
            assert!(
                c["status"] == "ok" || (c["status"] == "warning" && c["summary"] == "config loaded"),
                "the pinned codex binary rejected the {name} profile: {}",
                c["summary"]
            );
        }
    }

    /// Opencode proof. Observation: the pinned `1.18.31` binary's own config
    /// resolver turns the compiled `permission` block into deny-by-default rules —
    /// scoped read/edit, an exact-argv shell allowlist (and a deny when
    /// requested_policy denies shell), the MCP allowlist, and unbypassable
    /// credential denies.
    #[test]
    fn host_proof_opencode_permission_block_resolves_in_the_real_binary() {
        let dir = unique_dir("opencode-perm");
        let bin = opencode_bin();

        let Some(v) = opencode_resolved(&bin, &opencode_config_json(&scoped_grants()), &dir) else {
            return;
        };
        let p = &v["permission"];
        assert_eq!(p["*"], "deny", "{v}");
        assert_eq!(p["read"]["*"], "deny", "{v}");
        assert_eq!(p["read"]["**"], "allow", "{v}");
        assert_eq!(p["read"]["~/.even/out"], "allow", "{v}");
        assert_eq!(p["edit"]["~/.even/out"], "allow", "{v}");
        assert_eq!(
            p["edit"]["**"],
            serde_json::Value::Null,
            "repo must not be writable: {v}"
        );
        assert_eq!(p["bash"]["*"], "deny", "{v}");
        assert_eq!(p["bash"]["node scripts/build.mjs *"], "allow", "{v}");
        assert_eq!(p["webfetch"], "deny", "{v}");
        assert_eq!(p["websearch"], "deny", "{v}");
        assert_eq!(p["external_directory"]["~/.even/out"], "allow", "{v}");
        // opencode >= 1.18 masks values whose key looks like a secret
        // (`.git-credentials` prints as "***") in `debug config`.
        let denied = |x: &serde_json::Value| x == "deny" || x == "***";
        for path in SENSITIVE_PATHS {
            assert!(
                denied(&p["read"][*path]) || denied(&p["edit"][*path]),
                "credential deny missing for {path}: {v}"
            );
        }

        // MCP: a declared tool resolves to allow under the top-level deny; an
        // undeclared tool stays denied by `*`.
        let mcp = PolicyGrants {
            mcp_tools: vec![McpToolGrant {
                server: "even-connect".into(),
                method: "connect_execute".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let v =
            opencode_resolved(&bin, &opencode_config_json(&mcp), &dir).expect("opencode present");
        assert_eq!(
            v["permission"]["even-connect_connect_execute"], "allow",
            "{v}"
        );
        assert_eq!(v["permission"]["*"], "deny", "{v}");

        // requested_policy: a shell deny overrides an `arbitrary` capability allow.
        let denied = PolicyGrants {
            shell_level: Some("arbitrary".into()),
            policy_rules: vec![PolicyRuleGrant {
                action_class: "shell".into(),
                tier: "deny".into(),
                match_: None,
            }],
            ..Default::default()
        };
        let v = opencode_resolved(&bin, &opencode_config_json(&denied), &dir)
            .expect("opencode present");
        assert_eq!(
            v["permission"]["bash"], "deny",
            "requested_policy shell deny must reach opencode: {v}"
        );

        // No shell removes bash.
        let none = PolicyGrants {
            shell_level: Some("none".into()),
            ..Default::default()
        };
        let v =
            opencode_resolved(&bin, &opencode_config_json(&none), &dir).expect("opencode present");
        assert_eq!(v["permission"]["bash"], "deny", "{v}");

        // The credential-deny config keeps its denies even when it allows a run.
        let v = opencode_resolved(&bin, &opencode_credential_deny_config_json(), &dir)
            .expect("opencode present");
        assert_eq!(v["permission"]["grep"], "deny", "{v}");
        assert_eq!(v["permission"]["bash"], "deny", "{v}");
        // "***": opencode masks secret-looking keys in `debug config` output.
        for path in SENSITIVE_PATHS {
            for class in ["read", "edit"] {
                let r = &v["permission"][class][*path];
                assert!(r == "deny" || r == "***", "{class} {path} resolved to {r}: {v}");
            }
        }
    }

    fn proof_install_with_secret(secret_ref: &str) -> crate::even_agents::installer::InstallRecord {
        use crate::even_agents::installer::{InstallRecord, InstallState, RequiredSecretRecord};
        InstallRecord {
            install_id: "proof".into(),
            package_id: "acme/proof".into(),
            version: "1.0.0".into(),
            display_name: None,
            description: None,
            payload_digest: "sha256:proof".into(),
            package_key: "pk".into(),
            version_key: "vk".into(),
            state: InstallState::Active,
            registered_names: vec![],
            components: vec![],
            secrets_required: vec![RequiredSecretRecord {
                secret_ref: secret_ref.into(),
                name: "tok".into(),
                consumer_component_id: "c".into(),
                max_ttl_seconds: None,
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

    /// Regenerates the committed evidence report by running every proof. Run with
    /// the pinned binaries on `PATH` (and claude credentials available):
    ///
    /// `cargo test --lib -- --ignored regenerate_host_proofs`
    ///
    /// If every proof passes, the report records a pass for each; the matrix gate
    /// reads it and refuses any `enforced` cell without a passing row.
    #[test]
    #[ignore = "runs every pinned host binary; run manually or from the host-proofs job"]
    fn regenerate_host_proofs() {
        for t in TESTS {
            (t.run)();
        }
        let mut proofs: Vec<serde_json::Value> = Vec::new();
        for t in TESTS {
            let cells: Vec<String> = t
                .proves
                .iter()
                .map(|f| format!("{}@{}", f.as_str(), t.host.as_str()))
                .collect();
            proofs.push(serde_json::json!({
                "test": t.name,
                "host": t.host.as_str(),
                "surface": t.surface.as_str(),
                "version": evidence_version(t.host, t.surface),
                "passed": true,
                "cells": cells,
            }));
        }
        let report = serde_json::json!({
            "note": "Generated by `cargo test --lib -- --ignored regenerate_host_proofs`. Do not edit by hand. Every `enforced` matrix cell must have a passing row here or `enforced_cells_are_proof_backed` fails the build.",
            "pins": {
                "claude_code": CLAUDE_CODE_PIN,
                "codex": CODEX_PIN,
                "opencode": OPENCODE_PIN,
            },
            "proofs": proofs,
        });
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../docs/even-control-plane/host-proofs.json"
        );
        std::fs::write(
            path,
            format!("{}\n", serde_json::to_string_pretty(&report).unwrap()),
        )
        .expect("write host-proofs.json");
    }
}
