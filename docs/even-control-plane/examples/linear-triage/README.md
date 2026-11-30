# Linear Triage — a reference Even Agent

A real, self-contained Even Agent package that triages a Linear backlog: a
**skill** that drives the **Linear MCP server** (`list_issues`, `get_issue`,
`update_issue`, `create_comment`, …) plus Even's **browser**, declaring exactly
the **capabilities** that grant that access and nothing more. It works under
**Claude Code, Codex, and OpenCode**.

**Use case:** "Triage the backlog." The agent reads untriaged issues, learns the
team's real labels/states/members, sets priority + labels + team/assignee +
state, and leaves a short triage note per issue — triage-only, secrets brokered,
policy-gated.

## Scoped by capability (the point)
The manifest grants the Linear **read** methods plus only two **writes**
(`update_issue`, `create_comment`). It deliberately does **not** grant any delete
or issue-close capability, so the agent routes work but can never destroy or
"finish" it. `shell` is `none`; egress is limited to `api.linear.app`; the
browser is limited to `https://linear.app`. At chat launch these become the coding
agent's own allow/deny tool rules (S4), and every brokered secret release + policy
decision is recorded in the tamper-evident ledger (S5).

> Linear is reached through a Linear MCP server (`server_id: "linear"`) registered
> in Even (Even Agents → MCP), the same way `pr-reviewer` uses the `github`
> server. The grants name the exact methods the skill may call.

## Files
- `manifest.json` — the signed payload (package id, the skill component, and the
  capability grants: Linear MCP methods, browser on `linear.app`, `api.linear.app`
  egress).
- `SKILL.md` — the agent's playbook (the component shipped to the coding agent).
- `linear-triage.even` — the built, **self-contained** package (the skill is
  inlined as base64, so it installs offline). Generated from the two files above
  by the crate's own canonicalizer.

## Install & try
1. Register a Linear MCP server in Even (Even Agents → MCP).
2. In Even: **Even Agents → + Package → Browse**, pick `linear-triage.even`.
3. Choose the coding agents to install into (Claude Code / Codex / OpenCode) and
   Install. (It's unsigned local dev for now, so tick "allow unsigned".)
4. Click the agent's row to open its panel, then **Chat**:
   *"Triage the new issues in the Web team."*

## Regenerate
After editing `manifest.json` or `SKILL.md`:

```
cd src-tauri && EVEN_GEN=1 cargo test even_agents::reference
```

This rebuilds `linear-triage.even` with correct digests and fails if the manifest
digest and `SKILL.md` drift apart.
