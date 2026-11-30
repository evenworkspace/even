//! Reference Even Agents. Real, self-contained packages that exercise the whole
//! pipeline — a skill component plus capabilities over Even's control plane — and
//! install into Claude Code, Codex, or OpenCode:
//!
//! - **stack-doctor**: launch + smoke-test a self-hosted service (Docker/Stacks + browser).
//! - **pr-reviewer**: read a GitHub PR via the GitHub MCP server and post a structured review.
//! - **linear-triage**: triage a Linear backlog via the Linear MCP server (priority/labels/route).
//! - **agent-creator**: scaffold a NEW Even Agent package via Even's skill/MCP authoring tools.
//! - **gmail-inbox**: triage a mailbox via Even Connect. The injection-sensitive reference:
//!   it reads attacker-written text and can also write, so it declares the inbox as an
//!   untrusted input and blocks the crossing to every write.
//!
//! Each source of truth is the committed pair
//! `docs/even-control-plane/examples/<name>/{manifest.json, SKILL.md}`. The tests below
//! build the unsigned, self-contained `.even` envelope from that pair (computing the real
//! digests with the crate's own canonicalizer, so they can't drift), prove it parses +
//! validates + the inline content verifies, and — with `EVEN_GEN=1` — write the installable
//! `<name>.even`.
#![allow(dead_code)]

#[cfg(test)]
mod tests {
    use crate::even_agents::canonical::{canonical_digest, sha256_hex};
    use crate::even_agents::manifest::AgentManifest;
    use base64::Engine as _;

    const STACK_MANIFEST: &str =
        include_str!("../../../docs/even-control-plane/examples/stack-doctor/manifest.json");
    const STACK_SKILL: &str =
        include_str!("../../../docs/even-control-plane/examples/stack-doctor/SKILL.md");

    const PR_MANIFEST: &str =
        include_str!("../../../docs/even-control-plane/examples/pr-reviewer/manifest.json");
    const PR_SKILL: &str =
        include_str!("../../../docs/even-control-plane/examples/pr-reviewer/SKILL.md");

    const LINEAR_MANIFEST: &str =
        include_str!("../../../docs/even-control-plane/examples/linear-triage/manifest.json");
    const LINEAR_SKILL: &str =
        include_str!("../../../docs/even-control-plane/examples/linear-triage/SKILL.md");

    const CREATOR_MANIFEST: &str =
        include_str!("../../../docs/even-control-plane/examples/even-agent-creator/manifest.json");
    const CREATOR_SKILL: &str =
        include_str!("../../../docs/even-control-plane/examples/even-agent-creator/SKILL.md");

    const GMAIL_MANIFEST: &str =
        include_str!("../../../docs/even-control-plane/examples/gmail-inbox/manifest.json");
    const GMAIL_SKILL: &str =
        include_str!("../../../docs/even-control-plane/examples/gmail-inbox/SKILL.md");

    /// Build the unsigned, self-contained envelope from a committed (manifest, skill) pair.
    /// Single-skill-component packages only (both reference agents are).
    fn build_envelope(manifest_str: &str, skill_str: &str, issued_at: &str) -> serde_json::Value {
        let manifest: AgentManifest = serde_json::from_str(manifest_str).expect("manifest.json parses");
        manifest.validate().expect("manifest validates");
        let payload: serde_json::Value = serde_json::from_str(manifest_str).unwrap();

        // The component digest must equal the committed SKILL.md (catch drift).
        let skill_digest = sha256_hex(skill_str.as_bytes());
        let comp = &manifest.components[0];
        assert_eq!(
            comp.digest, skill_digest,
            "manifest component.digest must equal sha256(SKILL.md) — update manifest.json for {}",
            manifest.package_id
        );

        // Digests computed by the crate's own canonicalizer, so they match install.
        let payload_digest = canonical_digest(&payload.to_string()).unwrap();

        serde_json::json!({
            "envelope_schema_version": "1",
            "package_format": "even_agent_package",
            "payload": payload,
            "signed": {
                "statement_version": "1",
                "domain": "even-agent-envelope-v1",
                "schema_version": "1",
                "canonicalization_version": "1",
                "package_id": manifest.package_id,
                "publisher_id": manifest.publisher_id,
                "version": manifest.version,
                "payload_digest": payload_digest,
                "component_digests": [
                    { "component_id": comp.component_id, "kind": "skill", "digest": skill_digest }
                ],
                "issued_at": issued_at
            },
            "signatures": [],
            "artifact_locations": [
                {
                    "component_id": comp.component_id,
                    "uri": format!("inline:{}", comp.component_id),
                    "digest": skill_digest,
                    "content_base64": base64::engine::general_purpose::STANDARD.encode(skill_str.as_bytes())
                }
            ]
        })
    }

    /// Exactly the structural check install_package runs for an unsigned local install
    /// (manifest valid + isolation invariant + payload-digest match + component-set match),
    /// plus proof the inline content decodes to the committed SKILL.md (installs OFFLINE).
    fn assert_installable(envelope: &serde_json::Value, skill_str: &str) {
        let env = crate::even_agents::installer::validate_structure_unsigned(&envelope.to_string())
            .expect("envelope passes unsigned structural validation");
        let loc = &env.artifact_locations[0];
        let b64 = loc.content_base64.as_ref().expect("inline content present");
        let bytes = base64::engine::general_purpose::STANDARD.decode(b64.trim()).unwrap();
        assert_eq!(sha256_hex(&bytes), loc.digest);
        assert_eq!(bytes, skill_str.as_bytes());
    }

    /// Regenerate the committed, installable `.even` on demand (EVEN_GEN=1).
    fn maybe_generate(envelope: &serde_json::Value, out_rel: &str) {
        if std::env::var("EVEN_GEN").is_ok() {
            let out = format!(
                "{}/../docs/even-control-plane/examples/{}",
                env!("CARGO_MANIFEST_DIR"),
                out_rel
            );
            std::fs::write(out, serde_json::to_vec_pretty(envelope).unwrap()).expect("write .even");
        }
    }

    #[test]
    fn stack_doctor_is_valid_and_self_contained() {
        let envelope = build_envelope(STACK_MANIFEST, STACK_SKILL, "2026-06-28T00:00:00Z");
        assert_installable(&envelope, STACK_SKILL);
        maybe_generate(&envelope, "stack-doctor/stack-doctor.even");
    }

    #[test]
    fn pr_reviewer_is_valid_and_self_contained() {
        let envelope = build_envelope(PR_MANIFEST, PR_SKILL, "2026-06-29T00:00:00Z");
        assert_installable(&envelope, PR_SKILL);
        maybe_generate(&envelope, "pr-reviewer/pr-reviewer.even");
    }

    #[test]
    fn linear_triage_is_valid_and_self_contained() {
        let envelope = build_envelope(LINEAR_MANIFEST, LINEAR_SKILL, "2026-06-29T00:00:00Z");
        assert_installable(&envelope, LINEAR_SKILL);
        maybe_generate(&envelope, "linear-triage/linear-triage.even");
    }

    #[test]
    fn agent_creator_is_valid_and_self_contained() {
        let envelope = build_envelope(CREATOR_MANIFEST, CREATOR_SKILL, "2026-06-29T00:00:00Z");
        assert_installable(&envelope, CREATOR_SKILL);
        maybe_generate(&envelope, "even-agent-creator/even-agent-creator.even");
    }

    #[test]
    fn gmail_inbox_is_valid_and_self_contained() {
        let envelope = build_envelope(GMAIL_MANIFEST, GMAIL_SKILL, "2026-07-30T00:00:00Z");
        assert_installable(&envelope, GMAIL_SKILL);
        maybe_generate(&envelope, "gmail-inbox/gmail-inbox.even");
    }

    /// The inbox agent is the injection-sensitive reference: it reads attacker-written
    /// text and can also write. Pin the properties that make it safe to ship, so a later
    /// edit cannot quietly widen it.
    #[test]
    fn gmail_inbox_declares_its_injection_surface() {
        use crate::even_agents::manifest::{McpActionClass, TrustLevel, UntrustedSource};
        let m: AgentManifest = serde_json::from_str(GMAIL_MANIFEST).unwrap();

        let ui = &m.untrusted_inputs;
        assert_eq!(ui.len(), 1, "the inbox must be declared as an untrusted input");
        assert!(matches!(ui[0].source, UntrustedSource::Email));
        assert!(matches!(ui[0].trust_level, TrustLevel::Untrusted));
        assert!(
            ui[0].required_approval_tier.is_some(),
            "a human must be required on the tainted-to-write crossing"
        );

        // Every write target must be a blocked crossing from tainted mail.
        let writes: Vec<&str> = m
            .capabilities
            .mcp
            .iter()
            .filter(|g| matches!(g.action_class, McpActionClass::Write))
            .flat_map(|g| g.resource_targets.iter().map(String::as_str))
            .collect();
        assert!(!writes.is_empty(), "expected at least one declared write");
        for w in &writes {
            let crossing = format!("connect_execute:{w}");
            assert!(
                ui[0].blocked_capability_crossings.iter().any(|c| c == &crossing),
                "write target {w} is not blocked as a crossing from tainted mail"
            );
        }

        for g in &m.capabilities.mcp {
            // connect_execute is a dispatcher: an unscoped grant means every connected service.
            assert!(
                !g.resource_targets.is_empty(),
                "dispatcher grant {} must be scoped with resource_targets",
                g.method
            );
            assert!(
                !matches!(g.action_class, McpActionClass::Destructive | McpActionClass::Admin),
                "the inbox agent must hold no destructive or admin grant"
            );
            for t in &g.resource_targets {
                assert!(
                    !t.contains("trash") && !t.contains("delete"),
                    "a destructive Gmail operation leaked into a grant: {t}"
                );
            }
        }

        // Even Connect stores the connector credential (the OS keychain) and
        // injects it at execute time, so the agent must not ask the broker for anything.
        assert!(
            m.secrets_required.is_empty(),
            "a connector-backed agent holds no secret of its own"
        );
    }
}
