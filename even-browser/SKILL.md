---
name: even
description: Control the whole Even app from the terminal. Use to read or drive the web page open in Even's browser pane (navigate, read the DOM, click, type, fill forms) or an Even app (browser_*/app_* tools); to see and control the workspace — terminal panes, run commands, launch sub-agents (even_workspace + even_* tools); to read and manage the per-folder to-do list, planning work and checking items off (even_todo_*); to manage the agent toolset — author or edit skills and register MCP servers, installing them on chosen agents (even_skill_*/even_mcp_*); and to manage integrations — enable/disable per-service bundles like GitHub or Slack and switch the GitHub account (even_integration_*). Reach for the skill tools whenever you've worked out HOW to do a complex, repeatable task and want to make it reusable.
---

# even

Even embeds real webviews and runs coding agents. This skill (the `even` MCP
server) lets any agent running in an Even terminal **drive the whole app** through
Even's localhost control bridge: the browser and apps, the workspace and its
agents, and the skills/MCP catalog those agents draw on.

> Note: the server is registered as **`even`**. It began as browser-only control,
> so its script is still `even-browser.mjs` — the name is historical, the scope is
> the whole app.

## Browser & apps

There are two kinds of webview target, controlled the same way but addressed
differently:

- **The browser** — Even's browser pane has one *active tab*, but every tab is
  its own live webview that stays alive while hidden. The `browser_*` tools act on
  the active tab by default; pass a `tabId` (from `browser_list_tabs` or returned
  by `browser_open_tab`) to drive a **specific** tab instead — including a
  background tab, or one in a different workspace. So you can open a tab and keep
  working on it even after the user switches away.
- **Apps** — an Even app is a webapp loaded via a link, rendered in its **own**
  webview, separate from the browser. Each app has an `id`, and the `app_*` tools
  act on the app you name (`appId`). You can drive an app even when its column
  isn't open — Even creates its webview in the background on first use. This is
  what lets you drive several apps — and the browser — independently.

`even_workspace` shows you everything open right now (folder, terminal panes,
apps, agents) so you know what you can act on.

## Setup (once)

Even auto-registers this built-in MCP + skill on every detected agent, so you
normally don't set anything up. To register it by hand (zero-dependency Node):

- Claude Code: `claude mcp add even -- node ~/.even/even-browser/even-browser.mjs`
- Codex: add to `~/.codex/config.toml`:
  ```toml
  [mcp_servers.even]
  command = "node"
  args = ["~/.even/even-browser/even-browser.mjs"]
  ```
- opencode: `opencode mcp add even -- node ~/.even/even-browser/even-browser.mjs`
  (or add to `~/.config/opencode/opencode.json`):
  ```json
  { "mcp": { "even": { "type": "local",
    "command": ["node", "~/.even/even-browser/even-browser.mjs"], "enabled": true } } }
  ```

Discovery is automatic: Even injects `EVEN_BROWSER_URL` / `EVEN_BROWSER_TOKEN`
into every pane, and also writes `~/.even/bridge.json`. No config needed beyond
registering the server. The Even app must be running.

## Tools

### Browser (the active tab, or any tab by `tabId`)

Every tool below acts on the **active** tab by default. Pass an optional `tabId`
(from `browser_list_tabs`, or the one `browser_open_tab` returns) to act on a
**specific** tab instead — even one that's hidden or in another workspace.

- **browser_list_tabs** — `{}` → `{ workspaces: [{ id, name, active }], tabs: [{ id,
  url, title, active, ws }] }` — every workspace (Space) and every open tab across
  all of them. A tab's `id` is the handle you pass as `tabId`; `active` marks what
  the user is viewing; a tab's `ws` is its workspace id.
- **browser_info** — `{ tabId? }` → that tab's `url` and `title`.
- **browser_navigate** — `{ url, tabId? }` → point the tab at a URL. **Replaces** what
  it is showing.
- **browser_open_tab** — `{ url, workspace? }` → open the URL in a **new** tab (and
  reveal the browser), leaving the current tab untouched. **Returns the new tab's
  `tabId`** — keep it and pass it to the tools below to keep driving that tab even
  after the user switches away. Pass `workspace` (a Space id or name from
  browser_list_tabs) to open the tab in THAT Space's cookie store; it stays in the
  background if that Space isn't the one in view. Use this instead of
  browser_navigate when the open page is something the user may still need (see
  the rule below).
- **browser_eval** — `{ js, tabId? }` → evaluate a JS **expression** in the tab and
  get its value back as JSON. This is the workhorse: read the DOM or drive the
  page. For multiple statements, wrap them: `(()=>{ ...; return x })()`.
- **browser_click** — `{ selector? | x?/y?, button?, clickCount?, modifiers?, tabId? }` →
  click with **trusted native events** (real NSEvents, `isTrusted: true`): works on
  Radix-style menus, canvas editors, and everything a synthetic `.click()` can't
  open. A selector clicks its center; `x`/`y` are viewport CSS px (same space as
  `getBoundingClientRect`) for canvas/WebGL content with no DOM nodes.
- **browser_hover** — `{ selector? | x?/y?, tabId? }` → trusted mouse-move, so
  `:hover`-revealed controls actually appear; hover, then click the revealed control.
- **browser_drag** — `{ fromSelector|fromX/fromY, toSelector|toX/toY, steps?, tabId? }` →
  trusted drag gesture (mousedown → interpolated moves → mouseup) for canvas layer
  positioning, timeline resizing, sliders, drag-and-drop.
- **browser_press_key** — `{ key, modifiers?, tabId? }` → trusted key press to the
  focused element: a character or a named key (Enter, Escape, Backspace, Delete,
  arrows, Home/End, PageUp/Down, F1-F12), e.g. `{ key: "z", modifiers: ["Meta"] }`.
- **browser_upload** — `{ selector, path, tabId? }` → attach a local file (≤16 MB)
  to an `<input type=file>` or drop it on a drag-drop upload zone.
- **browser_type** — `{ selector, text, submit?, tabId? }` → type into an
  `<input>`/`<textarea>` (React-safe), optionally pressing Enter / submitting after.
- **browser_reload**: `{ tabId? }` → load the page again as a new document.
- **browser_screenshot** — `{ tabId? }` → a PNG image of the tab. Needs the tab to be
  the **visible** one — a hidden/background tab can't be captured. Use to *see* the
  page when the DOM alone is not enough.

**Filling saved cards, codes, passwords and details** (`even_card_fill`,
`even_totp_fill`, `even_login_fill`, `even_identity_fill`). Even puts the values
into the page after the user approves; you get only names and last four digits.
- Fill BEFORE running `browser_eval` on that site. After a page script Even
  refuses to fill a card, code or password there, and in other open tabs of the
  same site, until you `browser_reload` them.
- After a fill the tab is locked until its page changes or you reload it.
  `browser_info`, `browser_click`, `browser_type` and `browser_press_key` work
  with simple selectors (`#id`, `.class`, `button`). `browser_eval`,
  screenshots, uploads, drags and copy do not.
- Even does not press Pay and cannot control what a site charges. If the total
  on the page differs from the amount the user approved, ask the user again.
- `even_card_fill` says which fields are still `empty`. Set an empty expiry
  yourself (`even_card_list` has it); ask the user for an empty security code.
- A site that checks the card without charging it: pass amount `0`.
- No card form found, but the user can see one: call `even_card_fill` again with
  `guided: true`. The user clicks each box on the page and Even fills it. You
  cannot use the tab until they finish.

Without a `tabId` the bridge targets whichever tab is **active** in Even's browser
pane; Even mounts the pane at startup so there is always an active tab
(about:blank if unused).

**Workspaces (Spaces) have separate logins.** Each workspace is an isolated
cookie/login store: the same site (e.g. Supabase) can be signed into a DIFFERENT
account per workspace. When a task depends on a specific login, run
`browser_list_tabs` first, work out which workspace holds it (its name, or where
the site's tabs live), and pin your work there: drive that workspace's existing
tabs by `tabId`, or open new ones with `browser_open_tab { url, workspace }`.
Never assume the currently-viewed workspace is the right one — the user may
switch Spaces at any moment, and that must not redirect your work.

**Driving a tab in the background.** Tabs stay alive while hidden, so you can open
one, capture its `tabId`, and keep reading/clicking/typing on it via `tabId` even
after the user switches to another tab or workspace. One caveat: a hidden tab is
throttled by macOS — `requestAnimationFrame`, animation loops, and timers slow or
pause, and a page that pauses itself when `document.hidden` may not progress on its
own. Discrete actions (read/click/type/navigate/fill) work; pages that need to be
*visible* to make progress (or that you need to screenshot) require the tab in
view. Just opened a tab and `tabId` errors with "not open yet"? It's still
loading — poll `browser_info { tabId }` until it succeeds.

**Navigate vs. new tab — don't clobber the user's page.** The active tab may be
something the user is actively using. Before sending the browser somewhere, decide:

- If you only need to *read or drive the page that's already open*, act on it in
  place (`browser_eval`, `browser_click`, …).
- If you need to open a *different* link, **check `browser_info` first**. If the
  active tab is a real page (anything that isn't `about:blank` / the new-tab page),
  open your link with **`browser_open_tab`** so you add a tab beside theirs instead
  of replacing it. Only use **`browser_navigate`** when the active tab is blank, or
  when the user explicitly asked you to replace what's open.

### Apps (a specific app by id)

Each tool takes an `appId` (from `app_list` / `even_workspace`). They mirror the
browser tools but target that app's own webview, so you can drive multiple apps
independently — and independently of the browser. You **don't** need to open an
app's column first: the drive tools (info/nav/eval/click/type) create its webview
in the background on first use, so you can control an app the user has never
opened. (Only `app_screenshot` needs the column visible.)

- **app_list** — `{}` → `[{ id, name, url, active }]`. Every app Even knows about.
- **app_info** — `{ appId }` → that app's current `url` and `title`.
- **app_navigate** — `{ appId, url }` → send the app's webview to a URL (most apps
  navigate internally; use this for deep-linking into a route).
- **app_eval** — `{ appId, js }` → evaluate a JS **expression** inside the app and
  get its value back as JSON. The workhorse: read the app's DOM or drive it. Works
  even when the app's column is hidden — or never opened (created in the background
  on first use; give it a moment to load, then retry if not ready).
- **app_click** — `{ appId, selector? | x?/y?, button?, clickCount?, modifiers? }` →
  click with trusted native events, same semantics as `browser_click`.
- **app_hover / app_drag / app_press_key / app_upload** — trusted-input twins of
  the `browser_*` tools above, addressed by `appId`.
- **app_type** — `{ appId, selector, text, submit? }` → type into an input/textarea
  (React-safe), optionally submitting after.
- **app_screenshot** — `{ appId }` → a PNG of the app (needs its column visible;
  open it with `even_open_app` first).

### Workspace, panes & sub-agents

- **even_workspace** — `{}` → a **compact, bounded** view of what's open: selected
  folder, columns, terminal panes (cwd / focused / which are agents), **apps**,
  browser tabs, and running agents. The default is deliberately small (a busy
  machine's raw snapshot can exceed 700k chars) and `counts` always report the
  true totals; pass `mode: "full"` for the raw snapshot, `sections: [...]` to
  narrow it, or `paneId` to target one pane. Call this first to understand what
  you can act on.
- **even_open_app** — `{ appId }` → open an app in its column (creates/shows its
  webview). Do this before driving an app you haven't opened yet.
- **even_focus_pane** — `{ paneId }` → focus a terminal pane and reveal the terminal.
- **even_terminal_read** — `{ paneId? }` → a pane's recent output (omit `paneId` to
  list panes). Use to watch what another pane / agent is doing.
- **even_run_in_pane** — `{ paneId, text }` → type a line into a pane's shell and run
  it. Drive another pane's terminal.
- **even_launch_agent** — `{ agentId, task, cwd? }` → launch another coding agent
  (an id from `even_agents_list` with `capabilities.launch` true) into a new pane, in its own git worktree, briefed
  with the project's memory. **Returns the new pane id** and waits a few seconds
  to confirm the agent actually started: if its pane dies before the agent runs,
  you get an explicit `ERROR:` naming the pane (not a silent success). Use the
  returned pane id with `even_terminal_read` to watch the sub-agent.
- **even_agent_catalog** — `{}` → the installed Even Agents you can invoke:
  `[{ install_id, slug, name, description }]`. Use a `name`/`slug` to find a
  specialist instead of guessing.
- **even_agent_invoke** — `{ install_id, prompt, timeout? }` → run an installed
  Even Agent on one self-contained task and get its **final result as data**
  (`result.text`), not scraped pane output. The callee runs under its own install
  grants **intersected with yours**, so a chain can only ever narrow: you cannot
  lend a capability the callee does not itself hold, and the callee can never
  exceed its own grants. Blocks until the callee finishes. On failure it returns
  `{ ok:false, error_code, error }` — branch on `error_code`
  (`callee_not_installed` | `callee_denied_by_policy` | `callee_failed_to_start` |
  `timeout` | `callee_failed` | `self_invoke` | `depth_exceeded` | `busy`), never
  parse the message. Prefer this to screen-scraping a pane, the board, or a result
  file.

### To-do list

The per-folder task list Even shows in its sidebar — shared with the user. By
default these target the folder the user has selected (`even_workspace`'s
`selectedFolder`), so you read and update the **same** list they see; pass an
explicit `folder` path to target another. Use them to plan a piece of work up
front, then check items off as you complete them.

- **even_todo_list** — `{ folder?, search?, open?, id? }` (long lists shorten the notes, `notesCut`; `id` reads one in full) → `[{ id, title, notes, status, done,
  createdAt, updatedAt }]`.
- **even_todo_add** — `{ title, notes?, status?, folder? }` → add an item. `title`
  is a short one-line summary; `notes` is optional detail; `status` defaults to
  `pending`.
- **even_todo_update** — `{ id, title?, notes?, status?, done?, folder? }` → change
  an item. Pass only the fields you're changing.
- **even_todo_remove** — `{ id, folder? }` → delete an item.

**Status** is a lifecycle shown as a coloured pill: `pending` → `in_progress` →
`review` → `done` → `closed`. As you work a task, reflect progress — set it to
`in_progress` when you start and `done` when finished (`done: true` is shorthand
for status `done`).

`notes` is rendered as **Markdown** in Even — write descriptions/checklists with
headings, **bold**, lists, `code`, links, and GitHub task lists (`- [ ]`) so they
read well in the card.

### View control (show the user)

Drive what the user sees. Your own file reads/edits go through your normal tools;
these just surface things in Even's UI.

- **even_open_code** — `{ path }` → open a file in Even's code panel (the view
  auto-refreshes, so edits you make appear live). Use to show your work or point
  the user at a file.
- **even_focus_section** — `{ section }` → reveal + expand a left-sidebar section:
  `agents` (Even agents, the installed specialists), `mcps`, `skills`, `todo`, `files`, `apps`,
  `sessions`, `pinned`. Handy after changing skills/MCPs or filling the to-do list —
  focus that section to draw the user's eye to what changed.
- **even_command** — `{ search? }` lists Even's own commands (the ones in its command
  palette), `{ id }` runs one: settings, panels, the assistant or the workspace, panes,
  browser tabs, zoom, layouts, themes, Spaces, apps, models, the user's saved agent
  starts. Use this first; it is one step and does not depend on what is on screen.
- **even_ui_snapshot / even_ui_click / even_ui_type / even_ui_key** — anything without a
  command: list what is on screen, then click (`right` for an item's menu, `double`),
  fill a field or a picker, or press a key in an open menu. The Vault, approvals and
  phone pairing are the user's alone: they are not listed and cannot be clicked.

## Recipes (base block)

Read visible text:
```
browser_eval { js: "document.body.innerText.slice(0, 4000)" }
```

Find and click a button by text:
```
browser_eval { js: "(()=>{ const b=[...document.querySelectorAll('button')].find(x=>x.innerText.trim()==='Send'); if(!b) return 'not found'; b.click(); return 'clicked' })()" }
```

`browser_click` reliably triggers element handlers (buttons, toggles, JS actions),
and because it sends trusted native events it also opens dropdowns/menus that
ignore synthetic clicks. To *go to a URL*, prefer `browser_navigate` — clicking a
link does not always trigger a top-level navigation in the embedded webview. After
a click that should navigate, confirm with `browser_info`.

Drive a canvas editor (no DOM nodes: use coordinates from a screenshot or the
app's own state):
```
browser_click { x: 420, y: 310 }                          // select a layer
browser_drag { fromX: 420, fromY: 310, toX: 560, toY: 240 } // move it
browser_press_key { key: "Delete" }                       // delete it
```

Type into a normal input (React-safe: set value via the native setter, then fire input):
```
browser_eval { js: "(()=>{ const el=document.querySelector('input[name=q]'); const set=Object.getOwnPropertyDescriptor(window.HTMLInputElement.prototype,'value').set; set.call(el,'hello'); el.dispatchEvent(new Event('input',{bubbles:true})); return el.value })()" }
```

Read structured data:
```
browser_eval { js: "[...document.querySelectorAll('a')].slice(0,20).map(a=>({t:a.innerText.trim(),href:a.href}))" }
```

Wait for an element (poll from the agent side: call browser_eval until it returns
truthy), since browser_eval is a single synchronous expression.

## Controlling apps

An Even app is just a webapp loaded via a link, but it lives in its **own**
webview — not in the browser tab. So you control it with the `app_*` tools and an
`appId`, never the `browser_*` tools. The flow:

1. **Find it.** `app_list` (or `even_workspace`) → pick the app's `id`.
2. **Drive it.** `app_eval` / `app_click` / `app_type` / `app_info` — same recipes
   as the browser ones above, just pass `appId`. You don't need to open the app's
   column: on first use Even creates its webview in the background, so the first
   call may need a moment to load — retry if the page isn't ready. `app_eval` works
   whether the column is hidden or never opened.
3. **Only for screenshots / to show the user.** `app_screenshot` needs the column
   visible — `even_open_app { appId }` first. Opening the column adopts the
   background webview (no reload), so the work you did headlessly is preserved.

Read the visible text of an app:
```
app_eval { appId: "app1abc23", js: "document.body.innerText.slice(0, 4000)" }
```

Click a button inside an app by its text:
```
app_eval { appId: "app1abc23", js: "(()=>{ const b=[...document.querySelectorAll('button')].find(x=>x.innerText.trim()==='Save'); if(!b) return 'not found'; b.click(); return 'clicked' })()" }
```

Type into an app field and submit:
```
app_type { appId: "app1abc23", selector: "textarea", text: "hello", submit: true }
```

Everything in the **Recipes** block above applies to apps too — substitute the
`app_*` tool and add `appId`. App-specific helper skills (e.g. an Intercom helper)
layer on top of this one and document their selectors there.

## Skills & MCP — make a solution reusable

Even wires **skills** (markdown recipes) and **MCP servers** (tool providers) into
its coding agents (Claude, Codex, opencode). These tools let you manage that catalog — the
same one Even's Skills and MCPs panels show — so you can give agents new
capabilities and, crucially, **capture a hard-won solution as a skill** that's
installed on the chosen agents and reused on every future run.

### When to author a skill

When you've just worked out *how* to do a complex, repeatable task — a multi-step
flow, a tricky integration, a sequence of commands/selectors that took effort to
get right — don't let that knowledge evaporate. Write it down as a skill:

1. `even_skill_list` — check it doesn't already exist (refine it with
   `even_skill_edit` if it does).
2. `even_agents_list` — see which agents you can install onto (`claude`, `codex`, `cursor`, ...).
3. `even_skill_create { name, content, agents? }` — `content` is the full
   `SKILL.md`: YAML frontmatter with a `name:` and a `description:` that states
   **when** to use the skill (this is what an agent matches on), then the
   step-by-step instructions. Omit `agents` to install on every detected agent, or
   pass specific ids to scope it.

Write the `description:` for *retrieval*: name the trigger conditions and keywords a
future agent would have in mind. Keep the body concrete — exact commands,
selectors, gotchas — the way this very document does.

### Skill tools

- **even_skill_list** — `{}` → `[{ name, description, source, builtin, connected }]`
  (`connected` maps agent id → installed?).
- **even_skill_read** — `{ name }` → that skill's full `SKILL.md`.
- **even_skill_create** — `{ name, content?, agents? }` → author a new skill and
  install it. Name: letters/numbers/`-`/`_`, must be unique.
- **even_skill_edit** — `{ name, content }` → replace an existing skill's `SKILL.md`
  (connected agents pick it up immediately). Built-ins (`even`, `termem`) are
  read-only.
- **even_skill_connect** / **even_skill_disconnect** — `{ name, agent }` →
  install / uninstall a skill on one agent.
- **even_skill_remove** — `{ name }` → delete a user skill everywhere.

### MCP tools

Use these to give agents a capability you've found they need (e.g. a CLI's MCP
server).

- **even_mcp_list** — `{}` → `[{ name, command, args, env, builtin, connected }]`. `env` values are masked (`[redacted]`); the keys are real, so you can see which variables a server needs without being able to read the secrets in them.
- **even_mcp_add** — `{ name, command, args?, env?, agents? }` → register a stdio MCP
  server and install it (omit `agents` for all detected).
- **even_mcp_connect** / **even_mcp_disconnect** — `{ name, agent }`.
- **even_mcp_remove** — `{ name }` → delete a user MCP everywhere.

### even_agents_list

`{}` → `[{ id, label, present }]` — the coding agents on this machine. Use the
`id`s as the `agents` argument when creating/installing a skill or MCP.

## Integrations

Integrations are per-service bundles (auth + MCP server(s) + skills, sometimes a
native UI) that give Even superpowers — GitHub, Slack, Brave Search, and more.
You can manage them for the user.

**How capabilities arrive:** when an integration is enabled, its own MCP tools
become available to you directly — that's how its powers show up. There's no
central list to edit; enabling GitHub gives you the GitHub MCP's tools, enabling
Slack gives you Slack's, and so on. So to "use" an integration, enable it, then
call its tools.

- **even_integration_list** — `{}` → `[{ id, name, summary, enabled, configured,
  agents }]`. `enabled` = wired into the agents; `configured` = its auth/CLI is
  ready. Check before enabling/disabling, or to tell the user what's connected.
- **even_integration_enable** — `{ id, agents? }` → connect the integration's MCP
  + skills to the chosen agents (omit `agents` for all). CLI-auth ones (e.g.
  GitHub via `gh`) need no secret; token-auth ones must be set up in the UI.
- **even_integration_disable** — `{ id }` → disconnect it (keeps its auth).

### Helping with GitHub accounts

GitHub authenticates through the `gh` CLI. You can read and switch the active
account to help the user:

- **even_github_accounts** — `{}` → `{ installed, accounts: [{ login, active }] }`.
  If `installed` is false, tell the user to install `gh`; if `accounts` is empty,
  tell them to run `gh auth login` (it opens in Even's browser).
- **even_github_switch_account** — `{ login }` → switch the active gh account, then
  `even_integration_enable { id: "github" }` so the agents' MCP picks up the new
  account's token.

## Docker

Launch services for the user **and operate them**. Requires the Docker
integration enabled and the daemon running — **always call `even_docker_status`
first**:
- if `enabled` is false → the Docker integration is off. Turn it on with
  `even_integration_enable { id: "docker" }` (or ask the user to enable it in
  Even → Integrations), then continue.
- if `running` is false → tell the user to start Docker / OrbStack.

Even-launched containers are tagged `even.managed`.

Lifecycle:
- **even_docker_status** — `{}` → `{ installed, running, enabled, version, containers_running, containers_total }`.
- **even_docker_list** — `{ all? }` → `[{ id, name, image, state, status, ports, managed, project, template }]`.
- **even_docker_run** — `{ spec: { image, name?, ports?, env?, volumes?, restart?, cmd? } }` → container id.
- **even_docker_pull** — `{ image }`.
- **even_docker_start / stop / restart** — `{ id }`.
- **even_docker_remove** — `{ id, volumes?, images? }` (destructive — confirm; `volumes`/`images` also delete the container's data + source image).
- **even_docker_images** — `{}`; **even_docker_image_remove** — `{ id }`.
- **even_docker_volumes** — `{}`; **even_docker_volume_remove** — `{ name }`.
- **even_docker_templates** — `{ search?, id? }` → the one-click library, short `{ total, templates: [{ id, name, category, blurb }] }`; with `id`, that one in full (`image`, `ports`, `env`, `agent` = how to operate it).
- **even_docker_launch** — `{ id, name? }` → launch a template; returns the container id.
- **even_docker_compose_up / compose_down** — `{ path }` for a docker-compose.yml.
- **even_docker_add_template** — `{ template }` → add (or replace by id) a one-click
  service. `template` = `{ id, name, category, blurb, ui?, agent?, and EITHER
  image+ports+env+volumes+cmd OR compose (a full docker-compose YAML string) }`.

**Operate an installed service** (the whole point):
1. `even_docker_list` → find the container (note its `id` and `template`).
2. `even_docker_inspect { id }` → image, **published ports**, **mounts (volume → path)**, env, and the **`agent` hint**: how to operate THAT service (web UI, REST API, CLI inside it, default credentials, where its data lives).
3. Do the task via the best path from the hint:
   - **Web UI** — open its url (from `inspect`/`ui`) with the browser tools and click/type like a user.
   - **API** — call its HTTP API (curl from a terminal, or via `even_docker_exec`).
   - **Inside the container** — `even_docker_exec { id, cmd }` to run its CLI, query/seed its DB, edit config, add data.
   - `even_docker_logs { id }` to verify/debug; `even_docker_cp` for files in/out.
   Prefer the API/UI when the data model is fragile (e.g. ActualBudget uses a CRDT — don't edit its raw SQLite). Confirm before anything destructive.

**Converting Coolify / CapRover services into the library.** Their templates use
platform magic vars that don't run on plain Docker. To add one: fetch its compose,
**resolve** the magic vars — `$SERVICE_PASSWORD_X` → a fixed/generated password,
`$SERVICE_FQDN_X` / `$SERVICE_URL_X` → `http://localhost:<port>`, CapRover `$$cap_*$$`
→ concrete values — pick host ports that don't clash, then `even_docker_add_template`
with the resolved single-container fields or a self-contained `compose` string. It
appears in the user's launcher immediately.

Typical flows:
- *"spin up Postgres"* → `even_docker_status` → `even_docker_launch { id: "postgres" }`.
- *"add data in ActualBudget"* → `even_docker_list` → `even_docker_inspect` (read the `agent` hint) → open its UI in the browser and add it, or use its API.
For anything not in the library, pick a well-known official image (or a compose file)
and launch with `even_docker_run` / `even_docker_compose_up`. Tell the user the
published port / UI url so they can open it in Even's browser.

## Even LLMs (local models + delegation)

Run AI models locally on the user's machine (via a managed llama.cpp server,
OpenAI-compatible) and **delegate subtasks to them**. Everything runs on the
host: no cloud, no API cost. Requires the `llms` integration enabled. **Always
call `even_llm_status` first**:
- if `enabled` is false, the integration is off. Turn it on with
  `even_integration_enable { id: "llms" }` (or ask the user to enable Even LLMs
  in Even, Integrations), then continue.
- the inference engine downloads automatically the first time you run a model.

Tools:
- **even_llm_status** `{}` to `{ enabled, engine_downloaded, models_installed, running:[{id,port}] }`.
- **even_llm_hardware** `{}` to `{ ram_total_mb, cpu_model, cpu_physical_cores, gpus, gpu_budget_mb, backends }`.
- **even_llm_recommended** `{}` to the catalog scored for this machine: each entry has `downloaded`, `tools`, `use`, and `recommendation:{ runnable, quant, ctx, ngl, threads, tag, note }`. Pick one whose `runnable` is not `no` (prefer `tag:"fast"`); for tool use pick `tools:true` (Qwen2.5, Llama 3.x).
- **even_llm_models** `{}` to downloaded models; **even_llm_download** `{ id }` to fetch one (GGUF, can be several GB); **even_llm_remove** `{ id }` (destructive, confirm).
- **even_llm_run** `{ id }` to start a server with optimal flags (downloads engine/model if needed), returns `{ id, port, base_url }`. Idempotent.
- **even_llm_stop** `{ id }`; **even_llm_endpoint** `{ id }` to `{ base_url, api_key, model }` (to point a CLI like Goose/aider at the local model).
- **even_llm_chat** `{ id, messages, tools?, temperature?, max_tokens? }` to the assistant message `{ role, content, tool_calls? }`.

**Delegate a subtask to a local model:**
1. `even_llm_status`. If disabled, enable `llms`.
2. `even_llm_recommended`, pick a runnable model (for tools, one with `tools:true`).
3. `even_llm_run { id }` (downloads on first use), then
4. `even_llm_chat { id, messages, tools? }`. If it returns `tool_calls`, you execute them and continue, or just use the `content`.

Good targets for delegation: bulk classification, JSON/regex extraction, first
drafts, summarizing local files, and offline or privacy-sensitive work. Stop the
server with `even_llm_stop` when done to free memory.


## Even Computer (virtual machines)

Even Computer runs real virtual machines (QEMU with the host hypervisor) that
show in Even's **Computer** pane like a desktop the user can use, and that you
drive yourself. Requires the `computers` integration (**call
`even_computer_status` first**; if `enabled:false`, `even_integration_enable("computers")`;
if `qemu_installed:false`, have the user run `install_hint`).

- **even_computer_list** `{}`: computers with `{ id, name, running, phase, step, user, password }`. `phase` is `stopped | booting | provisioning | ready`. Every tool takes the `id` or the exact name.
- **even_computer_templates** `{}`: what you can create (`kali` = Kali Linux), with an `agent` hint.
- **even_computer_create** `{ template?, name?, cpus?, memory_mb?, disk_gb?, desktop?, open? }`: creates and boots. First boot provisions (installs XFCE when `desktop:true`, then reboots into it, ~5-10 min).
- **even_computer_wait** `{ id, until: "ssh" | "ready" }`: block until a shell works, or until setup is done.
- **even_computer_start / stop / restart / delete** `{ id }`. Delete is destructive: confirm with the user.
- **even_computer_open** `{ id }`: show its live screen in the Computer pane.
- **even_computer_exec** `{ id, cmd, timeout?, gui?, background? }`: shell inside the guest over SSH, as the user with passwordless sudo. The fast path for real work. `gui:true` + `background:true` launches GUI apps on screen.
- **even_computer_screenshot** `{ id }` then **even_computer_click** `{ id, x, y, button?, double? }`, **even_computer_mouse** `{ id, action: move|down|up|drag|scroll, ... }`, **even_computer_type** `{ id, text }`, **even_computer_key** `{ id, keys: "ctrl+alt+t" }`: operate the GUI like a person. Coordinates are pixels in the latest screenshot.
- **even_computer_copy** `{ id, src, dest, to_guest }`: scp files in or out (Android: adb push/pull, `.apk` installs; iOS: `.app` installs, media goes to Photos).
- **even_computer_ui_tree** `{ id }`: phones only. iOS accessibility elements (frames in points; x3 for pixels) or Android uiautomator XML (bounds in pixels). Prefer it to pixel-guessing.
- **even_computer_get_windows** `{ path? }`: the Windows 11 installer, once, before `even_computer_create {template:"windows"}`. Picks up a Windows ISO in ~/Downloads automatically; otherwise drives Microsoft's download page in Even's browser.

Templates: `kali`, `ubuntu` (Linux desktops, SSH exec), `windows` (Windows 11, unattended install ~20-30 min, PowerShell exec, `gui:true` launches apps on the desktop), `android` (Google's emulator + AOSP image, `exec` = `adb shell`), `ios` (Apple's iOS Simulator on a Mac with Xcode; `exec` runs on the Mac with `$UDID`). Phones have no mouse pointer: use click (tap), long_press, drag (swipe), scroll, type, key (home/back/enter).

Typical flow: `even_computer_list` (reuse a running one) or `even_computer_create {template:"kali"}`, then
`even_computer_wait {until:"ssh"}`, `even_computer_exec` for installs and commands, and
screenshot + click/type/key for anything visual. Networking is NAT: the guest reaches the
internet and sees the host as `10.0.2.2`. Use offensive tools only against targets the user
is authorized to test.

## Integrations

Capabilities are gated by Even integrations the user enables (Docker, GitHub, …).
- **even_integrations** — `{}` → `[{ id, name, enabled, configured }]`.
- **even_integration_enable** — `{ id, agents?, auth? }` → turn one on (e.g. `docker`, `github`).
- **even_integration_disable** — `{ id }` (confirm first).

If a capability you need is disabled, enable it (Docker just turns on; GitHub needs
`gh` already authenticated, token-auth ones need `auth`) or ask the user. The
GitHub tools (`even_github_*`) likewise need the github integration enabled.
