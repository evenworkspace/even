# Docker integration — design

Status: **planning** (2026-06-25). Owner: Even integrations platform.

## Vision

Turn Even into a **Docker control plane + one-click PaaS launcher**. Users *and
agents* can:

1. **Run any container** — pull an image, run it with ports/env/volumes, see it
   live, read logs, exec a shell, stop/remove.
2. **Launch full stacks** — `docker compose up` a multi-container app, or one-click
   curated **templates** (Postgres, Redis, n8n, Ollama, Grafana, …).
3. **Spin up a self-hosted PaaS in one click** — **Coolify** or **CapRover** as a
   managed Docker stack, healthy and opened in Even's browser.
4. **Deploy anything by a single click** — point at a repo or image and deploy it
   to the running PaaS; get back a live URL.
5. **Let agents do all of the above automatically** — every capability is an MCP
   tool, so an agent can "spin up Coolify and deploy this repo" end-to-end.

This is a **Tier-2 integration** in the existing platform (native UI surfaces +
Rust data source + MCP tools + a skill), the same shape as GitHub. See
`integrations-design.md` for the framework.

## Why it fits the framework

- **Manifest** (catalog.json): `id: "docker"`, `auth.kind: "cli"`, `bin: "docker"`,
  check `docker info`, per-OS `installCmd`, no token (local socket).
- **Enable** wires the `even_docker_*` MCP tools + a `docker` skill onto the chosen
  agents and mounts the native surfaces (reusing `integration_enable`).
- **Surfaces** register at new mount points (`sidebar`, `docker-panel`) via the
  surface registry.

## Backend — `src-tauri/src/integrations/docker.rs`

Shell out to the **`docker` CLI** (consistent with `git.rs`/`github.rs`: zero
deps, portable across Docker Desktop / OrbStack / colima / engine). Structured
output via `--format '{{json .}}'`; detail via `docker inspect`. (We can add
[`bollard`](https://docs.rs/bollard) later if we want streaming logs/stats over
the socket — see Decisions.)

Tauri commands + bridge routes:

| Area | Commands |
|------|----------|
| Status | `docker_status()` → `{ installed, running, version, context, counts }` (distinguishes *not installed* / *daemon down* / *ready*) |
| Containers | `docker_ps(all)`, `docker_start/stop/restart/remove(id)`, `docker_inspect(id)` |
| Logs / exec | `docker_logs(id, tail)`, `docker_exec(id, cmd)` → stream into a **terminal pane** (reuse the pty) |
| Run | `docker_run(spec)` — image, name, ports[], env[], volumes[], restart, detach, cmd |
| Images | `docker_pull(image)`, `docker_images()`, `docker_image_remove(id)` |
| Compose | `docker_compose_up(path)`, `docker_compose_down(path)`, `docker_compose_ps(path)` |
| Templates | `docker_launch_template(id, overrides)` (from `templates.json`) |
| PaaS | `paas_launch(kind)`, `paas_status(kind)`, `paas_remove(kind)`, `paas_deploy(kind, source)` |
| Power (P5) | `docker_stats()`, volumes/networks list+prune, registry `docker_login` |

**Labeling:** every Even-launched container gets `--label even.managed=true` (and
`even.template=<id>` / `even.paas=<kind>`) so the UI can distinguish "ours",
group them, and clean up safely.

**Safety:** destructive ops (`remove`, `prune`, stop-all) and *all agent-initiated*
launches/deploys flow through the existing **approval-gate** (`gates.rs`); the UI
confirms destructive actions. Never auto-prune.

## Templates — one-click services (`templates.json`)

Curated catalog; each entry = a run/compose spec + ports/env defaults + logo +
"open UI" path. Click → `docker_run`/`compose_up` with defaults → appears in the
Docker panel → **Open** launches its web UI in Even's browser.

- **Databases:** Postgres, MySQL, MongoDB, Redis/Valkey.
- **Tools:** n8n, Metabase, MinIO, Adminer/pgAdmin, Grafana, Prometheus.
- **AI:** Ollama, Open WebUI, Qdrant, Weaviate.
- **PaaS:** Coolify, CapRover, Dokploy.

## PaaS launchers (the CapRover / Coolify ask)

- **Coolify** — runs as Docker containers. One-click = run its install/compose,
  wait healthy, store endpoint (`localhost:8000`), open onboarding in Even's
  browser. Coolify has a REST API (token) → `paas_deploy` creates + deploys apps.
- **CapRover** — `docker run … caprover/caprover` (UI on `:3000`). Deploy via the
  CapRover API / `caprover` CLI. `paas_deploy` does app-create + deploy
  (tarball/image).
- **Single-click deploy:** given a folder (git repo) or image, package + call the
  PaaS API to create+deploy, return the live URL. Agents automate the whole flow.

## Native UI surfaces

- **Docker sidebar section** — daemon status dot (green/red) + container count;
  lists containers (name · image · state dot · ports), row actions (start/stop/
  restart, **Logs**→terminal pane, **Open** if a port is mapped, remove). Toggle
  "show stopped". An Even-managed badge on ours.
- **Templates launcher** — a **Launch** button → grid of templates (logos) →
  configure ports/env → launch.
- **Compose control** — if the selected folder has `docker-compose.yml`: up/down +
  per-service status.
- **PaaS panel** — status of launched Coolify/CapRover + **Open dashboard** +
  **Deploy app**.
- **Logs / exec** open in a **terminal pane** (live + interactive shell).

## Agent tools (MCP) — `even-browser/even-browser.mjs` + `docker` SKILL.md

Mirror every backend command as `even_docker_*` / `even_paas_*` tools, documented
in a `docker` skill, so agents can launch containers, compose stacks, spin up
Coolify/CapRover, and deploy apps automatically. Example agent flow: *"deploy this
repo"* → `paas_status(coolify)` → (if absent) `paas_launch(coolify)` →
`paas_deploy(coolify, {repo})` → return live URL.

## Install guidance (docker absent / daemon down)

Like the `gh` flow: detect missing `docker` → dialog guides install in a rendered
terminal (CodeCopy) with browser steps redirected to Even's browser.
- **macOS:** OrbStack (`brew install orbstack`, fast — recommended) or Docker
  Desktop.
- **Linux:** docker engine convenience script, or colima.
- **Windows:** Docker Desktop.
- **Daemon down:** "start Docker / OrbStack" hint + a one-click start where possible.

## Phasing

1. **Container control (core):** status, `ps`, start/stop/restart/remove, logs→
   terminal, native Docker sidebar section, MCP tools, enable/disable via
   Integrations.
2. **Run & templates:** `docker_run` form, pull, images list/remove, one-click
   templates catalog, compose up/down for the folder.
3. **PaaS launchers:** one-click Coolify + CapRover (run, wait healthy, open UI,
   store endpoint/token), PaaS status panel.
4. **One-click deploy:** deploy repo/image to the running PaaS via its API; agent
   tools for full automation.
5. **Power features:** exec shell, live stats, volumes/networks, registry login,
   prune, inspect/edit.

## Decisions (locked 2026-06-25)

1. **Engine access: `bollard`** (async Docker API over the socket) for structured
   ops. Interactive **logs/exec** still run `docker logs -f` / `docker exec -it` in
   a **terminal pane** (the right tool for live, interactive streams); **compose**
   uses the `docker compose` CLI (compose isn't in the Engine API).
2. **Local PaaS (Coolify) — DROPPED (2026-06-25).** Nobody deploys to a *local*
   self-hosted PaaS, and the services Coolify bundles are just compose stacks Even
   can run directly. The Coolify launcher + deploy code was removed (it's in git
   history if we ever want *remote* deploy). Direction instead → **services hub**:
   - **AI describe-and-launch:** describe any service → a headless agent (it has the
     `even_docker_*` tools) picks an image/compose and launches it. Built.
   - **Big mapped catalog:** ingest Coolify's ~280 + CapRover's ~150 open-source
     compose templates into `templates.json` → hundreds of one-click services, run
     straight on local Docker. (Next.)
3. **First build: Phases 1 + 2** — container control + run/templates/compose.

## Risks

- Arbitrary container launch is powerful → gate destructive + agent ops; track
  `even.managed` containers.
- Port conflicts on launch → detect + suggest alternates.
- Cross-platform daemons (Desktop/OrbStack/colima/engine).
- PaaS installers run shell scripts → run them in a visible managed terminal with
  progress, never silently.
