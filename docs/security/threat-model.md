# Even — security architecture & threat model

This document describes Even's trust boundaries, the assets it protects, the
threats considered, and the controls in place. It is written for security
reviewers and enterprise procurement. Even is a local-first desktop application
(Tauri v2, Rust backend + a WebView UI); it has no hosted backend that stores
customer code or prompts.

## What Even is

A terminal-first desktop workspace: real terminals, an in-app browser, a code
editor, and coding agents (Claude Code / Codex / OpenCode) that run locally in
per-agent git worktrees. Everything runs on the user's machine. The only
outbound network calls Even itself makes are: the auto-updater (release feed),
the skills marketplace (browse/install), favicon resolution, anonymous
telemetry (opt-out / policy-disablable), and the optional GitHub/Docker/LLM
integrations the user enables.

## Trust boundaries

1. **The user's machine** — trusted host. Even runs with the user's own
   privileges; it does not escalate.
2. **The WebView UI ↔ Rust backend** — Tauri IPC. The UI is first-party code
   Even ships; commands are the API surface.
3. **The localhost control bridge** — a loopback HTTP server that lets local
   coding agents drive the in-app browser. Crosses from "processes on this
   machine" to "Even's browser". See the dedicated section below.
4. **Coding agents** — third-party CLIs the user installs (Claude Code, etc.).
   They run as the user, in a worktree, and read untrusted content (web pages,
   repos, tool output), so they are treated as a prompt-injection risk surface.
5. **External services** — the release feed, marketplace, and any integrations.
   Reached over TLS (OS trust store; honors corporate proxies).

## Assets

- Source code and files on disk (the user's own).
- Saved website logins imported into a workspace (encrypted at rest).
- Secrets brokered to agents' tools (API tokens).
- The auto-update channel (must only apply authentic updates).
- The user's browser sessions inside the in-app browser.

## Threats considered & controls

### T1 — A malicious web page reaches the localhost control bridge
The bridge binds `127.0.0.1` on a random ephemeral port and is gated by a
per-launch bearer token generated from the OS CSPRNG. **Controls:** a page in
any browser cannot read the token (it is injected into terminal env / written to
a 0600 file, never exposed to page JS). In addition, every request is rejected
unless its `Host` header is loopback and it carries no cross-origin `Origin` —
which defeats the DNS-rebinding class of attack (the exact gap behind the MCP
SDK GHSA-w48q-cv73-mx4w, Playwright MCP CVE-2025-9611, and Docker Desktop
CVE-2025-9074). Legitimate callers are non-browser agents that hit `127.0.0.1`
with no `Origin`.

### T2 — Prompt injection tricks an agent into exfiltrating credentials
Agents read untrusted content, so a page/issue/doc could try to make an agent
grab a session token and send it away. **Controls:** Even exposes **no**
capability to read live browser session tokens or cookies to an agent. Secrets
reach an agent's tools only through the secret broker: a skill must *declare*
the secret, access is approval-gated and TTL-bounded, secrets are redacted in
logs, and every access is written to a hash-chained audit ledger. Saved website
logins are injected into page forms by the native layer, so the plaintext never
enters an agent's context. See `docs/agent-authentication.md`.

### T3 — A tampered or spoofed update is applied
**Controls:** update artifacts are minisign-signed and verified against a public
key embedded in the app before install; the feed is fetched over TLS. macOS
builds are Developer ID signed + notarized. Releases carry Sigstore build
provenance (SLSA Build L2). A managed `pinned_version` policy lets IT hold the
fleet on a known-good build.

### T4 — A malicious marketplace package
**Controls:** packages are verified against a signed envelope (Ed25519) with
per-component content digests before install; the install flow runs an automated
safety review and always requires explicit user approval. Unsigned packages are
refused in enterprise mode. IT can disable the marketplace fleet-wide by policy.

### T5 — Credentials/secrets at rest
**Controls:** imported saved passwords are encrypted at rest (AES-256-GCM) under
a key held in the OS keychain (macOS Keychain / Windows Credential Manager /
Linux Secret Service). Brokered secrets live in per-secret OS keychain entries
and are zeroized in memory after use.

### T6 — Corporate network interception breaks trust or leaks
**Controls:** Even's HTTP stack trusts the OS certificate store, so a corporate
TLS-inspection CA is honored (no bundled-root bypass), and it honors the
system/`HTTPS_PROXY` proxy. It does not disable certificate validation.

### T7 — Supply-chain compromise of a dependency
**Controls:** `cargo audit` + `npm audit` run in CI; Dependabot opens update PRs
for Cargo/npm/actions; a CycloneDX SBOM is published per release; releases are
signed and carry build provenance. The security-relevant core (signing,
verification, the audit ledger, canonicalization, the installer, the brokered-
secret launch IPC) is covered by unit tests that run on every push.

## Out of scope / residual risk

- A compromised host, a malicious OS, or a user who installs a hostile agent CLI
  are out of scope — Even runs with the user's privileges and trusts the tools
  the user chooses to install.
- Agents are powerful by design; the controls above bound *credential* exposure
  and provide auditability, but an approved agent acting on approved inputs can
  still make changes the user asked for.

## Reporting

Security issues: see `SECURITY.md`. Vulnerability response targets:
`docs/security/vulnerability-response.md`.
