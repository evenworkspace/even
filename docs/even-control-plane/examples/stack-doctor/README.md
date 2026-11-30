# Stack Doctor — a reference Even Agent

A real, self-contained Even Agent package that exercises the whole platform:
a **skill** that orchestrates Even's **Docker/Stacks** and **browser** control
plane (the `even_docker_*` / `browser_*` / `even_open_app` MCP tools), declaring
the **capabilities** that grant that access. It works under **Claude Code, Codex,
and OpenCode**.

**Use case:** "Launch `<service>` and smoke-test it." The agent finds a template,
brings the stack up, waits for healthy, opens the UI in the Even browser,
verifies it rendered, and reports health + the teardown command — read-only,
secrets brokered, policy-gated.

## Files
- `manifest.json` — the signed payload (package id, the skill component, and the
  capability grants: Docker/Stacks MCP methods, browser on `localhost`, image-pull
  egress).
- `SKILL.md` — the agent's playbook (the component shipped to the coding agent).
- `stack-doctor.even` — the built, **self-contained** package (the skill is inlined
  as base64, so it installs offline). Generated from the two files above by the
  crate's own canonicalizer.

## Install & try
1. In Even: **Even Agents → + Package → Browse**, pick `stack-doctor.even`.
2. Choose the coding agents to install into (Claude Code / Codex / OpenCode) and
   Install. (It's unsigned local dev for now, so tick "allow unsigned".)
3. Click the agent's row to open its panel, then **Chat**:
   *"Launch uptime-kuma and smoke-test it."*

## Regenerate
After editing `manifest.json` or `SKILL.md`:

```
cd src-tauri && EVEN_GEN=1 cargo test even_agents::reference
```

This rebuilds `stack-doctor.even` with correct digests and fails if the manifest
digest and `SKILL.md` drift apart.
