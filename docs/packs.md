# Role packs

Role packs are Even's first-party curated bundles: one click installs everything an agent
needs to work a specific role. A pack combines four kinds of things:

- **Skills**: SKILL.md files installed to the agents you pick, through the same install
  path the skills marketplace uses.
- **A role briefing**: the pack's `agent_briefing` is generated into a real SKILL.md
  (`<pack-id>-pack-briefing`) and installed like any other skill, so agents actually load
  the role's tone and rules.
- **Recommended connectors**: Even Connect service ids. Installing the pack surfaces them
  as a "Recommended for <pack>" group at the top of the Even Connect catalog. Nothing is
  connected for you; each service still connects individually with its own key.
- **Stacks**: Docker template ids from Even's one-click template library, offered as
  launch buttons in the pack view. Nothing starts until you press Launch.

Packs ship inside the app bundle and work fully offline: no network fetch, no safety
review (they are first-party and reviewed in this repo), no marketplace account.

## The format

A pack is a directory under `packs/` with a `pack.json`:

```json
{
  "id": "founder",
  "name": "Founder",
  "tagline": "Run the business. Your agents run the tooling.",
  "description": "Two to four sentences on who this is for and what the agents do.",
  "icon": "rocket",
  "version": "1.0.0",
  "skills": ["skills/browser-qa"],
  "connectors": ["stripe", "google-sheets", "posthog", "calendly", "buttondown"],
  "stack_templates": ["n8n"],
  "agent_briefing": "You are working with a non-technical founder. ...",
  "suggested_agents": ["claude"]
}
```

Field rules:

- `id`: a slug (`[a-z0-9-]`, max 64 chars) that must equal the directory name.
- `name`, `tagline`, `description`, `icon`, `version`, `agent_briefing`: required,
  non-empty strings.
- `icon`: a name the UI maps to its icon set. Current names: `rocket`, `cloud-server`,
  `headset`, `database`, `chip`. Unknown names fall back to a generic package mark
  (add new mappings in `SkillsMarketplace.tsx`).
- `skills`: paths relative to the pack directory, each containing a `SKILL.md`. Copy the
  skill INTO the pack directory; packs are self-contained and must not reference files
  outside themselves. The skill's installed name is the path's last segment.
- `connectors`: ids from the Even Connect catalog (`even-connect/connectors/<id>.json`).
- `stack_templates`: ids from the built-in Docker template library
  (`src-tauri/src/integrations/templates.json`).
- `agent_briefing`: guidance appended for agents working this role. Written into the
  generated briefing skill verbatim, followed by a toolkit summary (the pack's
  connectors, stacks, and skills) so agents know what is at their disposal.
- `suggested_agents`: agent ids (`claude`, `codex`, `opencode`) the pack is tuned for.
  Informational; the user picks the actual agents at install time.

House rule: no em-dashes anywhere in pack copy or bundled skill content. The bundler
fails the build on one.

## Build pipeline

`scripts/gen-packs-bundle.mjs` reads every `packs/<id>/pack.json`, inlines each
referenced skill's SKILL.md as `{ name, content }`, validates everything, and writes
`packs/packs.bundle.json`. That bundle is embedded into the app via `include_str!` in
`src-tauri/src/market.rs`, which is what makes packs offline-capable.

After adding or editing a pack:

```
node scripts/gen-packs-bundle.mjs   # regenerate + validate
npm test                            # bundle contract tests (src/lib/packs.test.ts)
cargo test --lib pack_tests         # Rust-side twins (run in src-tauri/)
```

The generator fails closed on: an id that does not match its directory, a missing or
empty required field, an unknown connector or template id, a skill path without a
SKILL.md or escaping the pack directory, a duplicate pack id, and em-dashes. The same
structural checks run again in Rust (`validate_pack`) when the catalog loads, mirroring
the fail-closed pattern of `even_agents/manifest.rs`.

## Install flow

`pack_install(id, agents)` (Tauri command, surfaced by the marketplace's Packs tab):

1. Each bundled skill installs via the existing skill mechanics
   (`~/.even/skills/<name>` + registration + symlink into each chosen agent).
2. The briefing skill is generated and installed the same way.
3. Connector ids are verified against the live Connect catalog; installed packs are
   what `pack_recommended_connectors` reports, which the Even Connect browse dialog
   turns into pinned "Recommended for <pack>" groups.
4. Stack template ids are verified against the Docker template library; the pack view
   offers Launch buttons that call the normal `docker_launch_template`.

The command returns a per-step report (`ok` + detail per step) that the UI renders.
Installs are idempotent: skills overwrite in place, the install record
(`~/.even/packs.json`) is rewritten, and re-running Install is always safe.
`pack_uninstall` removes exactly the skills the install recorded and drops the record;
connected services and running containers are the user's and are left alone.

## Curation criteria

Packs are product curation, not filler. Before adding one:

- **A real role, not a theme.** Someone should read the pack name and think "that's my
  job". Founder, DevOps, Support, Data, AI Engineer are roles; "Productivity" is not.
- **Every connector earns its place.** Four to six connectors an agent in this role
  would use in week one, all with useful agent-facing APIs. Check the connector's tools
  actually cover the role's core verbs. Do not pad the list.
- **Stacks the role would run locally.** Only include templates that give the role real
  local capability (n8n for automations, Grafana for dashboards, Ollama + Qdrant for
  local AI). One to three, not a data center.
- **The briefing changes agent behavior.** Write rules an agent can act on: tone, what
  to verify, what to always include, what never to do. "Be helpful" is not a briefing.
  Read it back and ask: would an agent following this behave differently from default?
- **Skills only when they close a loop.** Bundle a skill when the role needs a workflow
  the briefing alone cannot carry (founder gets browser-qa so agents verify UI work).
  Copy it into the pack; never reference a path outside the pack dir.
- **Overlap is fine, drift is not.** Two packs may share a connector (google-sheets
  serves founders and data folks); a pack should never recommend something the role
  would not recognize.

Native integrations (GitHub, Docker, local LLMs) are part of Even itself and are not
listed as connectors; mention them in the description or briefing instead, as the
DevOps pack does with GitHub.
