# PR Reviewer — a reference Even Agent

A real, self-contained Even Agent package that exercises the platform against a
remote SCM: a **skill** that drives the **GitHub MCP server** (`get_pull_request`,
`get_pull_request_files`, `create_pull_request_review`, …) plus Even's GitHub
account control plane (`even_github_accounts` / `even_github_switch_account`) and
the **browser**, declaring exactly the **capabilities** that grant that access and
nothing more. It works under **Claude Code, Codex, and OpenCode**.

**Use case:** "Review this PR." The agent resolves the PR and active GitHub
account, reads the diff, status, and prior comments, assesses correctness /
security / tests, and posts **one structured review** — review-only, secrets
brokered, policy-gated.

## Scoped by capability (the point)
The manifest grants the GitHub **read** methods plus only two **writes**
(`create_pull_request_review`, `add_issue_comment`). It deliberately does **not**
grant `merge_pull_request`, branch pushes, or admin — so even if asked, the agent
cannot merge or close the PR. `shell` is `none`; egress is limited to
`api.github.com`; the browser is limited to `https://github.com`. At chat launch
these become the coding agent's own allow/deny tool rules (S4), and every brokered
secret release + policy decision is recorded in the tamper-evident ledger (S5).

## Files
- `manifest.json` — the signed payload (package id, the skill component, and the
  capability grants: GitHub MCP methods, `scm_remote` read/comment ops, browser on
  `github.com`, `api.github.com` egress).
- `SKILL.md` — the agent's playbook (the component shipped to the coding agent).
- `pr-reviewer.even` — the built, **self-contained** package (the skill is inlined
  as base64, so it installs offline). Generated from the two files above by the
  crate's own canonicalizer.

## Install & try
1. In Even: **Even Agents → + Package → Browse**, pick `pr-reviewer.even`.
2. Choose the coding agents to install into (Claude Code / Codex / OpenCode) and
   Install. (It's unsigned local dev for now, so tick "allow unsigned".)
3. Click the agent's row to open its panel, then **Chat**:
   *"Review github.com/owner/repo/pull/123."*

## Regenerate
After editing `manifest.json` or `SKILL.md`:

```
cd src-tauri && EVEN_GEN=1 cargo test even_agents::reference
```

This rebuilds `pr-reviewer.even` with correct digests and fails if the manifest
digest and `SKILL.md` drift apart.
