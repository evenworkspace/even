# Even Integrations — Design

Status: draft / proposed · Owner: Even · Last updated: 2026-06-25

Integrations give Even superpowers per external service. Enabling an integration
(GitHub, Linear, Slack, Gmail, …) introduces that service's features into Even:
agent tools, ready-made recipes, and — for flagship ones — native UI (a CI panel,
an inbox, an issues list). This is the unifying layer over machinery Even already
has (MCP-server management, the skills marketplace) plus one new piece: a way for
an integration to contribute native UI + a backend data source.

The original "CI tracking" ask is the first **native surface** of the first
integration (GitHub). The framework is its home.

---

## 1. What an integration is

An integration is a **bundle of four parts**, scoped to one service:

| Part | What it gives | Reuses today |
| --- | --- | --- |
| **Auth** | a connection to the service (token / OAuth) | new (small) |
| **MCP server(s)** | agent tools for the service (PRs, issues, send mail…) | `agents.rs` `mcp_add`/`mcp_connect` |
| **Skills** | recipes ("open a PR", "triage CI failure") | skills marketplace / `skill_connect` |
| **Native surfaces** | human UI: panel / sidebar section / top-bar badge + a backend poller | **new framework piece** |

Not every integration uses all four. That gives two depths:

- **Tier 1 — MCP-only (lightweight).** Enabling it just connects the service's MCP
  server (+ optional skills + auth) to the chosen agents. Works on top of what we
  already have; near-zero new framework. Most services start here (Linear, Slack,
  Gmail, …).
- **Tier 2 — Native (rich).** Adds first-class UI + a backend data source/poller.
  GitHub → CI/PR panel + badge. Linear → issues panel. Slack → messages pane.
  Only flagship integrations graduate to this; it's the new framework.

The Integrations tab gives every service Tier 1 for free; a handful become Tier 2.

---

## 2. Data model

### 2.1 Integration manifest (catalog entry)

A static descriptor for an installable integration. Lives in a catalog (see §6);
ships built-in for the flagship ones.

```jsonc
{
  "id": "github",                       // stable slug
  "name": "GitHub",
  "icon": "github",                     // icon key or URL
  "summary": "PRs, issues, and CI for your repos.",
  "categories": ["dev", "ci"],
  "auth": {
    "kind": "oauth" | "token" | "cli",  // cli = reuse an installed CLI's auth (gh)
    "scopes": ["repo", "workflow"],     // oauth
    "tokenHelp": "Create a fine-grained PAT with repo + actions:read"
  },
  "mcp": [                              // MCP server(s) this integration installs
    { "name": "github", "command": "npx", "args": ["-y", "@modelcontextprotocol/server-github"],
      "envFromAuth": { "GITHUB_TOKEN": "token" } }
  ],
  "skills": ["open-pr", "triage-ci"],   // marketplace slugs to install
  "surfaces": ["ci", "pr"],             // native surface ids (Tier 2); [] for Tier 1
  "verified": true
}
```

### 2.2 Installed-integration state (per machine)

Persisted to `~/.even/integrations.json` (mirrors `~/.even/registry.json` for
skills/MCP). Auth secrets live in a sibling, 0600.

```jsonc
// ~/.even/integrations.json
{
  "installed": [
    {
      "id": "github",
      "enabled": true,
      "agents": ["claude", "codex"],    // which agents got the MCP/skills
      "surfaces": ["ci", "pr"],
      "connectedAt": 1782400000000
    }
  ]
}
// ~/.even/integrations.secrets.json  (0600, never committed, never sent to a frontend)
{ "github": { "token": "…" } }
```

---

## 3. Lifecycle

```
Discover → Enable → Authenticate → Connect MCP → Install skills → Mount surfaces
                                                                       ↕
                                                                    Disable
```

1. **Discover** — browse the catalog in the Integrations tab (built-in + remote).
2. **Enable** — pick which agents get the MCP/skills.
3. **Authenticate** — token paste, OAuth (PKCE / device flow), or reuse a CLI's
   auth (`cli` kind, e.g. GitHub via the already-authenticated `gh`).
4. **Connect MCP** — reuse `mcp_add` + `mcp_connect` with the auth injected into
   `env` (so the agent's MCP gets `GITHUB_TOKEN`, etc.). Already built.
5. **Install skills** — `skill_connect` the manifest's skills to the chosen agents
   (or fetch from the marketplace first). Already built.
6. **Mount surfaces** — Tier 2 only: register the integration's UI contributions
   and start its backend poller (§5).
7. **Disable** — disconnect MCP/skills, stop poller, unmount surfaces, keep auth
   (or wipe on "remove").

Enable/disable are **idempotent** and reuse the existing connect/disconnect paths,
so an integration is mostly a declarative wrapper over actions Even already does.

---

## 4. Auth

- **Storage:** `~/.even/integrations.secrets.json` (0600), Rust-only. Never exposed
  to a webview/frontend; injected into MCP `env` at connect time and used by the
  integration's backend poller.
- **Kinds:**
  - `token` — user pastes a PAT; we validate with a cheap call.
  - `oauth` — PKCE or device-code flow; Even opens the browser (or uses its own
    in-app browser), captures the code via a localhost redirect (the bridge already
    runs a localhost server we can extend) or device-code polling, exchanges for a
    token, stores it. Refresh handled per provider.
  - `cli` — reuse an installed CLI's existing auth. GitHub's first cut uses this:
    the user is already `gh auth`'d, so we shell `gh` for the poller and pass a
    `gh auth token` into the MCP env. Zero new auth UI to start.
- **Scope to app vs agent:** auth is app-level (one connection per service per
  machine); the same token is injected into each chosen agent's MCP config.

---

## 5. Native surface contribution API (the new piece)

A Tier-2 integration contributes **UI** + a **backend data source**. Two registries,
one per side, keyed by surface id.

### 5.1 Frontend: a UI contribution registry

A typed registry mapping `surfaceId → React component + mount point`. Integrations
register their surfaces; the app renders whatever's registered for an enabled
integration.

```ts
// src/integrations/registry.ts
type MountPoint = "git-panel" | "sidebar-section" | "topbar-badge" | "app-pane";
type Surface = {
  id: string;                         // e.g. "github.ci"
  integration: string;                // "github"
  mount: MountPoint;
  title: string;
  // Rendered with live data the backend poller pushes via events.
  Component: React.FC<{ repoCwd?: string }>;
};
export const SURFACES: Surface[] = [ /* github CI, github PR, linear issues, … */ ];
```

Mount points map to spots that already exist: `git-panel` (a section inside
`GitPanel.tsx`), `sidebar-section` (a `CollapsibleSection` in `LeftSidebar.tsx`,
like Skills/MCPs), `topbar-badge` (`TopBar.tsx`), `app-pane` (a full pane, like an
app webview). The app iterates enabled integrations and renders their surfaces at
the declared mount points.

### 5.2 Backend: a data-source/poller trait

Each Tier-2 integration has a Rust poller, modeled on the existing agent watchdog
(`agent_run::spawn_watchdog`). It refreshes the integration's data for the active
context (selected repo / branch) on an interval — fast while something is active
(a CI run in progress), backing off when idle — and emits a Tauri event the
surface listens to.

```rust
// src-tauri/src/integrations/mod.rs
trait DataSource {
    fn id(&self) -> &str;
    // Called by the scheduler; returns whether to poll fast (active) or slow.
    fn poll(&self, app: &AppHandle, ctx: &Ctx) -> Cadence;
}
// ctx carries the selected repo/branch/owner; events go out as
// "integration:<id>:update" with a JSON payload the surface renders.
```

So a surface = (a React component at a mount point) + (a Rust poller emitting
`integration:<id>:update`). The framework wires the two by id.

---

## 6. Catalog / registry

- **Built-in catalog**: the flagship manifests ship embedded (like the built-in
  `even` MCP) so they work offline and are always current with the app.
- **Remote catalog**: reuse the Supabase backend that hosts the skills marketplace.
  Add an `integrations` table (same shape as the manifest) so new integrations can
  ship without an app release, and so community/3rd-party integrations are
  possible later. The Integrations tab merges built-in + remote, same pattern as
  `skills_list`/`mcp_list` merging built-ins + registry.
- **Smithery / MCP registries**: Tier-1 integrations can be sourced from an MCP
  registry (Smithery). An integration manifest can reference a Smithery server id;
  enabling it pulls the MCP definition from Smithery and connects it. This folds
  the deferred "Sources" idea into Integrations.

### Hosted servers in a registry entry

A registry entry (`~/.even/registry.json`, the `mcps` array) is no longer
command-only. **`url` is the field that carries a hosted server**: an entry with
a `url` is an HTTP (streamable) server and carries `headers` alongside it; an
entry with a `command` is a local stdio process and carries `args`/`env`. The two
shapes are mutually exclusive and discriminated by which key is present, so every
entry written before HTTP transport existed still loads unchanged.

```jsonc
// stdio (unchanged)
{ "name": "my-server", "command": "node", "args": ["server.mjs"], "env": {} }
// hosted
{ "name": "sentry", "url": "https://mcp.sentry.dev/mcp",
  "headers": { "Authorization": "Bearer even-secret://local-keychain/mcp/sentry/header/authorization" } }
```

`url` must be `https`, except for loopback hosts, which may be plain `http`.

A header value is either a literal or an `even-secret://…` ref. **A registry
entry never holds a token**: the value lives in the OS keychain and the ref is
resolved only when an agent config is written. The readable part of the header
(the `Bearer ` scheme word) stays in the entry so each agent can re-assemble the
value the way its own config format wants it.

This is the shape of Even's own MCP registry. Integration manifests (`McpRef` in
`integrations/mod.rs`) are still command-only; sourcing a hosted server from a
catalog entry means extending that struct the same way.

---

## 7. Backend (Rust) architecture

```
src-tauri/src/integrations/
  mod.rs        registry + enable/disable + manifest types + DataSource trait + scheduler
  store.rs      ~/.even/integrations.json + integrations.secrets.json (0600)
  auth.rs       token/oauth/cli auth flows
  github.rs     first DataSource: gh-backed CI + PR pollers
```

- **Commands** (registered in `lib.rs`, like the market/agents commands):
  `integrations_catalog()`, `integration_enable(id, agents, auth)`,
  `integration_disable(id)`, `integration_status()`, plus auth helpers
  (`integration_auth_start/finish`).
- **Enable** reuses `agents::mcp_add/mcp_connect` and `agents::skill_connect` —
  the integration layer is a declarative orchestrator over those.
- **Scheduler**: one background loop (like `spawn_watchdog`) drives every enabled
  Tier-2 `DataSource::poll`, passing the current `Ctx` (selected repo/branch from
  the workspace snapshot the bridge already tracks).
- **github.rs** (first): resolve `owner/repo` from `git remote get-url origin`;
  use `gh run list/view --json` for CI, `gh pr status --json` for PRs; emit
  `integration:github:update`.

`git.rs` stays pure-local; GitHub-API/remote awareness lives in `integrations/github.rs`.

---

## 8. Frontend architecture

```
src/integrations/
  registry.ts        SURFACES[] + helpers (surfaces for an enabled integration at a mount)
  IntegrationsTab.tsx  browse catalog, enable/disable, auth UI (a new LeftSidebar section / tab)
  github/
    CiSurface.tsx    the CI panel (live run progress, per-branch + per-agent-worktree)
    PrSurface.tsx    PR status
```

- **Integrations tab**: a new sidebar section (next to Skills/MCPs) or a dedicated
  tab — browse, enable, manage auth. Reuses the `AgentChecks` "install on which
  agents" control from the skills/MCP dialogs.
- **Surface rendering**: mount points (`GitPanel`, `LeftSidebar`, `TopBar`) ask the
  registry for surfaces of enabled integrations and render them, each subscribing
  to `integration:<id>:update` events.
- A `useIntegrations()` hook mirrors `useAgentItems()` (catalog + status + enable/
  disable + refresh on an `integrations-changed` event).

---

## 9. Worked example — GitHub (integration #1, delivers CI tracking)

Enabling GitHub:
1. **Auth** (`cli`): reuse the already-authenticated `gh` (validate with
   `gh auth status`); pass `gh auth token` into the MCP env. (OAuth/token added later.)
2. **MCP**: connect a GitHub MCP server to the chosen agents → agents get PR/issue/
   Actions tools.
3. **Skills**: install `open-pr`, `triage-ci`.
4. **Native surfaces**:
   - **CI** (`github.ci`, mounts in `git-panel`): the CI tracker — current branch's
     latest run, live per-job/step progress (`gh run view --json jobs`), elapsed,
     link, desktop notification on pass/fail.
   - **PR** (`github.pr`): the branch's PR state + checks (`gh pr status --json`).
   - **Per-agent-worktree CI**: each launched agent is on `even/agent-N`; show its
     branch's PR + CI on the agent row in `LeftSidebar` and in the Review view —
     "agent X → pushed → PR #12 → CI 3/5."

Note: CI only runs on release tags today (`release.yml`). For per-commit CI to
track, add a push/PR workflow (tests/build) — decision flagged in §12.

---

## 10. Other integrations (sketches)

- **Linear** — MCP (issues/projects) + native issues panel (sidebar section); auth
  via API key.
- **Slack** — MCP (post/read) + a messages pane (app-pane); OAuth.
- **Gmail / Google** — MCP (read/send/search) + an inbox surface; OAuth. (Even
  already reaches Gmail/Calendar/Drive via MCP in some setups — this formalizes it.)

Each starts Tier 1 (MCP + skills + auth) and optionally graduates to a native surface.

---

## 11. Build sequence

1. **Framework skeleton**: `integrations/` module + store + manifest types +
   `integrations_catalog/enable/disable/status` commands; `useIntegrations()` +
   a basic Integrations tab that does Tier-1 enable (MCP + skills + auth) on top of
   existing `mcp_connect`/`skill_connect`. Ship a couple of Tier-1 integrations to
   prove it.
2. **Native-surface API**: the frontend registry + the backend `DataSource` trait +
   scheduler + the `integration:<id>:update` event contract.
3. **GitHub Tier-2**: `github.rs` poller + CI/PR surfaces (this is the CI tracker).
4. **Per-agent-worktree CI/PR** in the sidebar + Review view.
5. **Remote catalog** (Supabase `integrations` table) + Smithery-sourced Tier-1.
6. **More integrations**: Linear, Slack, Gmail.

(Per the chosen path: design the framework first — this doc — then build, starting
with the skeleton + GitHub.)

---

## 12. Open decisions

- **Auth for GitHub v1**: reuse `gh` (`cli` kind) to start, or go straight to a PAT/
  OAuth flow? (Recommend `cli` first — zero new UI, you're already `gh`-authed.)
- **Per-commit CI**: add a push/PR-triggered workflow so the CI tracker has
  per-commit status, or track release builds only at first?
- **Mount points**: Integrations as a new sidebar **section** vs a dedicated **tab**.
- **Catalog hosting**: built-in only at first, or stand up the Supabase
  `integrations` table immediately so integrations ship without app releases?
- **Surface sandboxing**: native surfaces are in-app React (trusted, built-in) for
  now; 3rd-party native surfaces (untrusted) are out of scope for v1 — 3rd parties
  stay Tier-1 (MCP) until a sandbox model exists.
