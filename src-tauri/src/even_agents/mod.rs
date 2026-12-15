//! Even Agents — enterprise agent packages: curated, signed bundles of official
//! components (MCPs, skills, stacks) with declared capabilities, brokered secrets,
//! and policy/audit. See docs/even-control-plane/EVEN-AGENTS-SPEC.md.
//!
//! Submodules:
//! - `manifest`  — the package manifest model + parse/validate (S1).
//! - `canonical` — RFC 8785 (JCS) canonicalization + content digests for signing (S2a).
//! - `signing`   — the external signed-envelope types (S2a); the verifier lands in S2b.
//! - `trust`     — Even's own signing hierarchy: mints the certs `verify` checks.
#![allow(dead_code)]

pub mod acp_agents;
pub mod audit;
pub mod builtin;
pub mod canonical;
pub mod chat;
pub mod host_proofs;
pub mod identity;
pub mod inflight;
pub mod installer;
pub mod launch_ipc;
pub mod launcher;
pub mod live_replay;
pub mod live_session;
pub mod manifest;
pub mod mcp;
pub mod org;
pub mod policy;
pub mod procguard;
pub mod procmon;
pub mod run_tokens;
pub mod sandbox;
pub mod signer;
#[cfg(test)]
mod reference;
pub mod secrets;
pub mod signing;
pub mod trust;
pub mod turn_gate;
pub mod verify;
