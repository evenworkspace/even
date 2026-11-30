# Security Policy

## Reporting a vulnerability

Please report security issues privately. Do not open a public issue for a
suspected vulnerability.

- Email: security@eventerm.com
- Or use GitHub's private vulnerability reporting (Security tab -> "Report a
  vulnerability") on this repository.

Include: affected version, platform (macOS / Windows / Linux), a description,
and reproduction steps or a proof of concept if you have one. We aim to
acknowledge reports within 3 business days and to keep you updated on the fix.

Please give us a reasonable window to release a fix before public disclosure.
We credit reporters who wish to be named.

## Supported versions

Even is pre-1.0 (beta). Security fixes land on the latest release; there are no
long-term support branches yet. Update to the newest version to stay covered.

## How Even is built and shipped

- **Releases are signed.** Update artifacts are minisign-signed and verified
  against a public key embedded in the app before an update is applied. macOS
  builds are Developer ID signed and notarized. Windows Authenticode signing is
  in progress.
- **Dependencies are scanned.** Every push runs `cargo audit` and `npm audit`
  in CI; a CycloneDX SBOM is generated and attached to each release.
- **Tests run in CI.** The security-relevant core (package signing / verification,
  the hash-chained audit ledger, JSON canonicalization, the installer, and the
  brokered-secret launch IPC) is covered by unit tests that run on every push.

## Security-relevant design notes

- **Agent secret handling.** Coding agents never read live browser session
  tokens. Secrets reach an agent's tools only through the on-device secret
  broker: a skill must *declare* a secret, access is approval-gated and
  TTL-bounded, and every access is written to a hash-chained audit ledger.
  Saved website logins are injected into pages by the native layer, so the
  plaintext never enters an agent's context. See `docs/agent-authentication.md`.
- **Local control bridge.** Even runs a localhost-only HTTP server (bound to
  `127.0.0.1`, random ephemeral port) that lets agents drive the in-app browser.
  It is gated by a per-launch token generated from the OS CSPRNG and is not
  reachable off the machine.
- **Package trust.** Marketplace/agent packages are verified against a signed
  envelope (Ed25519) with per-component content digests before install;
  unsigned packages are refused in enterprise mode.
