# Even Connect: Design

Status: v3 / P1-P4 built and tested in tree · Owner: Even · Last updated: 2026-07-13

Even Connect is Even's first-party long-tail integrations layer: 1000+ SaaS
connections exposed to every agent, with credentials that never leave the
user's machine. It is inspired by what Composio proved the market wants (one
place to connect an agent to everything) and deliberately inverts its
architecture: Composio is a cloud proxy that holds your tokens and routes
every tool call through its infrastructure; Even Connect keeps tokens in the
on-device vault and calls each SaaS API directly from the device.

Positioning in one line: **1000 connections, zero middleman.**

---

## 1. Value proposition

For the user, in one sentence: every service you use becomes something your
agents can act on, connected in under a minute, with keys that never leave
your machine.

Four pillars, each a real differentiator:

1. **Coverage.** Any service with an API becomes agent-usable through one
   declarative manifest format. The catalog reads like Even Stacks: browse,
   search, one page per service.
2. **Zero-friction connect.** Connecting is an agent task, not a settings
   chore. The agent opens the service's API-key page in the Even browser
   (where the user is usually already logged in), walks the user through
   creating the key, verifies it, and reports what it can now do. See §3.
3. **Trust.** Keys live in the on-device vault, API calls go direct from the
   device to the SaaS, manifests are open JSON anyone can read and are signed
   like Even Agent packages, and every call is subject to org policy and the
   local audit ledger. There is no third party to breach.
4. **No middleman economics.** No per-action billing, no proxy rate limits, no
   proxy downtime. It is the user's own API quota and the user's own network
   path. Even Connect is a product feature, not a metered service.

Composio cannot match 3 and 4 without ceasing to be Composio; they are
architectural, not features.

## 2. How it relates to the existing integrations platform

`docs/integrations-design.md` defines integrations as auth + MCP + skills +
native surfaces, with Tier 1 (MCP-only) and Tier 2 (native panel) depths.
Even Connect is the factory that mass-produces Tier 1:

- **Native integrations** (GitHub, Docker, LLMs, ...) stay hand-built. Deep
  bridge control and panels are the differentiator; nothing changes there.
- **Even Connect connectors** are declarative manifests executed by ONE shared
  runtime. No per-service process, no per-service code.
- A connector can later graduate to a native integration; the manifest keeps
  working underneath.

## 3. The zero-friction connect flow

The core UX insight: **Even owns the browser, the terminal, and the agent**,
so the connect flow can be an agent-driven conversation instead of a settings
form. No other product can do this end to end.

### 3.1 The catalog

Like the Even Stacks templates catalog (and its 290 generated landing pages),
the Connect catalog is generated from the manifests:

- **In-app:** the Integrations tab lists every connector: category, what
  agents can do with it (the curated tool list), connection status, and a
  Connect button. Search and category filters. Published catalog is cached
  with the builtin set as offline fallback, same pattern as the Docker
  templates catalog.
- **Web:** `even.dev/connect/<service>` pages generated from the same
  manifests: capabilities, the key guide, and the copyable connect prompt.
  SEO surface ("connect <service> to Claude Code") exactly like the Stacks
  pages.

### 3.2 Manifest additions that power the flow

Each manifest grows three fields:

```jsonc
{
  "key_guide": {
    "url": "https://dashboard.stripe.com/apikeys",     // where the key lives
    "steps": [
      "Click 'Create restricted key'.",
      "Grant read access to Charges, Customers, Subscriptions.",
      "Copy the key (starts with rk_live_)."
    ],
    "key_hint": "rk_live_... or sk_live_..."           // format sanity check
  },
  "verify": { "tool": "get_balance" },                 // cheapest read-only call
  "connect_prompt": "Connect Stripe to Even. Use even-connect: call connect_begin(\"stripe\") and guide me through it."
}
```

### 3.3 The flow itself

Every service page (in-app and web) offers two entry points: a **Connect**
button that launches an Even agent with the connect prompt, and the **copyable
prompt** for users already sitting in a Claude Code / Codex / OpenCode session
inside Even. Either way the agent then:

1. Calls `connect_begin("stripe")`. The runtime returns the key guide and a
   secure-input handle, and Even simultaneously:
   - opens `key_guide.url` in the Even browser, in the Space where the user
     is logged into that service (their session cookies are already there:
     no login wall, straight to the key page);
   - shows a native **secure key field** in the Even UI bound to the handle.
2. The agent narrates the steps from `key_guide.steps` and waits.
3. The user creates the key and pastes it into the native field, NOT into the
   chat. The key goes straight to the vault. **The agent never sees it**, so
   it cannot end up in a transcript, a context window, or an exfiltration
   path; `connect_status(handle)` only ever returns pending / verified /
   failed.
4. The runtime runs the manifest's `verify` call and the agent confirms:
   "Stripe connected. I can now list charges, customers, subscriptions, check
   the balance, and create payment links."

### 3.4 Agent-driven connect (the bridge-based mechanism)

An alternative to the secure key field when the user explicitly provides the key
to the agent (e.g. "here is the API key, connect this service for me"). The
agent drives Even's own UI directly through the `even_ui_*` tools, which are
CONSTRAINED: they accept only a simple selector (and text), never raw JavaScript,
and target the `main` webview where Even's React UI runs. A selector can name an
element (`#id`, `.class`, `[data-even-ui="..."]`, `button:nth-of-type(2)`) but
not test what a field holds, and the parts of Even closed to agents answer "not
found" (`src-tauri/src/ui_control.rs`).

The exact sequence:

1. `connect_begin("stripe")` — the bridge returns a handle and opens the
   service's key page in the browser. Simultaneously, the frontend raises the
   ConnectKeyDialog with its secure inputs.
2. The agent discovers the visible dialog elements:
   `even_ui_snapshot()` — returns the list of interactive elements including
   `[data-even-ui="connect-key-input"]`, `[data-even-ui="connect-key-submit"]`,
   and any `[data-even-ui="connect-cred-*"]` or `[data-even-ui="connect-param-*"]`
   fields.
3. The agent types the user-provided key into the secure field:
   ```json
   even_ui_type({ selector: "[data-even-ui='connect-key-input']", text: "sk_live_..." })
   ```
   (For multi-key services, use per-credential selectors:
   `[data-even-ui="connect-cred-client_secret"]`, etc.)
4. The agent clicks Submit:
   ```json
   even_ui_click({ selector: "[data-even-ui='connect-key-submit']" })
   ```
5. The agent polls `connect_status(handle)` until it returns `verified` or `failed`.

The `connect-*` attributes are stable data-even-ui hooks that do not change
between releases. The agent must never supply raw JS to the bridge — the
even_ui_* tools build the JS server-side from the selector.

This mechanism is gated by the same localhost + Host/Origin + token checks as
every bridge route. There is no `/ui/eval` route.

Optional "grab it for me" mode: with explicit per-occurrence user consent, the
agent reads the freshly created key from the page DOM (`browser_eval`) and
submits it to the secure handle itself, so the user never even copies. Off by
default, gated by policy, always audited. This is the wow demo, and it is only
possible because Even owns the browser.

Failure is a first-class state: a failed verify returns the HTTP evidence to
the agent, which can diagnose (wrong scope, test-mode key, expired) and walk
the user through fixing it.

## 4. Scale without tool bloat: the meta-tool router

The naive design (every connected service's tools in every agent's `tools/list`)
dies at scale: 30 connected services × 15 tools = 450 tool schemas in every
context window. Composio hit this exact wall and their answer (Rube) is a
universal MCP exposing roughly seven meta-tools: the agent searches for tools
at runtime, gets schemas for just the match, and executes through a generic
call, with the actual integrations resolved behind their cloud.

Even Connect adopts the same interface shape with a fully local spine. The
central `even-connect` MCP server exposes a fixed, small tool set:

| Tool | What it does |
| --- | --- |
| `connect_search(task)` | Rank matching tools across all manifests (local keyword + alias index; no cloud). Returns tool names, schemas, and each service's connection status. |
| `connect_execute(tool, arguments)` | Generic executor for any connector tool. |
| `connect_services()` | Connected and available services, with capability summaries. |
| `connect_begin(service)` / `connect_status(handle)` | The §3 connect flow. |
| `connect_pin(tool)` / `connect_unpin(tool)` | Promote a hot tool to a first-class MCP tool for this agent (uses `tools/list_changed`), so frequent paths get full schema ergonomics. |
| `connect_hook_add(service, tool)` | Add a custom tool (a hook) to an existing connector, for endpoints the curated set misses. See §4.1. |
| `connect_hook_remove(service, tool)` | Remove a custom hook. |
| `connect_hook_review(service?, accept?, drop?)` | Report hook state per service; with accept, merge hooks onto an updated connector version. |

### 4.1 Custom hooks: user-extendable connectors

Curation keeps connectors small on purpose, which means a user will sometimes
need an endpoint the curated set skipped ("YouTube has no create_playlist
here"). Custom hooks close that gap without forking the connector:

- An agent adds the missing endpoint with `connect_hook_add(service, tool)`,
  using the exact declarative tool shape connectors use. The hook is saved in
  `~/.even/connect/hooks.json` (0600), OUTSIDE the connector file, stamped
  with the connector version it was written against.
- Merged at load, hooks are first-class: they appear in `connect_search`
  (marked `custom`), execute through `connect_execute`, can be pinned, and go
  through the same grant scoping, taint checks, and flight recorder as
  shipped tools.
- Guardrails: hooks extend EXISTING connectors only, can never shadow a
  shipped tool (the shipped definition wins; the hook is `superseded`), never
  change `base_url`, and never touch auth (auth headers are rejected; the
  recipe and vault stay manifest-owned). A hook may declare `scopes` it
  needs, surfaced so the user knows to reconnect with a broader grant.
- Updates never break hooks. Living outside the connector file, hooks survive
  `ensure_installed()` rewrites by construction. When a shipped connector's
  version moves past the stamp, the service is flagged `needs_review` in
  `connect_services` and `connect_hook_review`; hooks KEEP WORKING during
  review. The user then merges with
  `connect_hook_review(service, accept: true, drop: [...])`: superseded and
  dropped hooks go, the rest are re-stamped onto the new version.
- Storage schema: `even-connect/schema/hooks.schema.json`. Tests:
  `even-connect/test/hooks.mjs`.

So an agent's baseline cost is ~6 tool schemas regardless of whether 5 or 500
services are connected. Progressive disclosure does the rest: search returns
schemas only for the task at hand.

**Skills carry the know-how.** Tool schemas say what an endpoint takes; they
cannot teach multi-step recipes ("refund flow: find the charge, check dispute
status, then refund"). Each connector can ship a skill (SKILL.md, existing
skills infra, marketplace-distributable) that agents load lazily when the
task touches that service. Skills cost zero context until used, which is what
keeps 1000 services from bloating anything.

Differences from Rube, stated plainly: same interface shape (search → schema →
execute), but the index is local, execution is local, credentials are local,
and the catalog is open signed manifests instead of a proprietary cloud
adapter library.

## 5. Architecture

Four pieces. Three run on device; one (OAuth broker) is a stateless edge
function used only during connection.

```
manifest (signed JSON)        what a connection IS: auth recipe + curated tools
        │ loaded by              + key guide + verify + skill
even-connect runtime (mjs)    ONE stdio MCP server; meta-tool router (§4),
        │ resolves            executes HTTPS calls directly to the SaaS
credential vault              per-secret OS keychain entries, per account (§5.3;
        │ oauth only          integrations/connect_vault.rs), read via the bridge
oauth broker (edge fn, P3)    holds client secrets, exchanges the code, returns
                              tokens to the device, STORES NOTHING
```

### 5.1 Connector manifest

A connector is a JSON file: identity, auth recipe, key guide, and a curated
set of tools. Curation is the quality bar: 5 to 30 tools per service that
agents actually need, with descriptions written for agents, not a
400-endpoint OpenAPI dump. Schema: `even-connect/schema/connector.schema.json`.

- `params[].in`: `query` | `path` | `body`. Path params interpolate into
  `path`; body params assemble into JSON or form bodies.
- Manifests are canonicalized and signed exactly like Even Agent packages
  (`even_agents/canonical.rs`), so the org policy and marketplace trust model
  applies unchanged: an enterprise can pin which connectors (and versions)
  its fleet may load.

### 5.2 Runtime

`even-connect/runtime/even-connect.mjs`: zero-dependency, newline-delimited
JSON-RPC over stdio, same shape as `even-browser.mjs`. P1 exposes tools
directly (fine at 5 connectors); P2 flips the default to the §4 meta-tool
router. Guardrails baked in:

- HTTPS only (127.0.0.1 allowed for tests); URLs derived only from the
  manifest's `base_url`, never from tool arguments.
- Secrets never echo: not in tool results, not in error messages (redaction).
- Responses truncated (default 40 KB) so one verbose API cannot flood context.
- A missing secret is a working state: the call returns connect instructions,
  so agents can tell users exactly what to do.

### 5.3 Credentials

The manifest only ever names a secret; no manifest contains credential
material. Values are written by the §3 secure key field or the OAuth callback
(never by an agent) and live in the OS keychain (macOS Keychain, Windows
Credential Manager, Linux Secret Service): one item per secret name under the
service `io.tryeven.app.connect` (src-tauri/src/integrations/connect_vault.rs).
Every keychain write is read back through a fresh entry before it counts.

- `~/.even/connect/vault-index.json` holds the stored NAMES only. Keychains
  cannot be enumerated portably, and "is this connected" runs for every
  connector in the catalog, so presence checks read the index and never the
  keychain.
- Migration: on startup Even moves every value in the old
  `~/.even/connect/secrets.json` into the keychain and deletes the file. No
  plaintext backup is kept. A value the keychain refuses (no Secret Service on
  a headless Linux box, a locked keychain) stays in the 0600 file and keeps
  working, and later writes the keychain refuses land there too, so a machine
  without a usable keychain degrades to the old behaviour instead of losing
  keys.
- The Node runtime an agent starts never sees a keychain value. It uses a value
  itself only when its own env var or `secrets.json` already has it (tests and
  dev use `EVEN_CONNECT_HOME`). Otherwise it asks Even two things:
  `POST /connect/have {service, account}` answers which names are stored, and
  `POST /connect/call {service, tool, args, account}` asks Even to make the
  call (`/connect/poll` does the same for a trigger). If Even is not running
  the call fails with "open Even" rather than "not connected".
- Even makes the call in `src-tauri/src/integrations/connect_broker.rs`: it
  checks where the key would go, then runs the copy of the runtime built into
  the app as a short process of its own. Values go in on stdin, the answer
  comes out with the values removed, the process ends. Agents cannot change
  that copy.
- Where a key may go: a built-in connector's key goes to that connector's own
  service without a question. A connector from `~/.even/connect/connectors`
  could have been written by an agent, so Even asks the first time, per key and
  host, the same way `even_secret_request` does. A key with a strict host list
  goes only to hosts on its list.
- A file in `~/.even/connect/connectors` with the id of a built-in connector is
  ignored when Even makes the call, because the manifest decides where the key
  is sent. Give a changed copy its own id.

### 5.3.1 Accounts

A service can hold several connected accounts (a personal and a work Gmail).
`~/.even/connect/accounts.json` lists them per service:

```json
{ "version": 1, "services": { "gmail": { "default": "main",
  "accounts": [ { "id": "main", "label": "me@home.com", "created_at": 1760000000 },
                { "id": "a2", "label": "me@work.com", "created_at": 1760000500 } ] } } }
```

- The first account is `main` and keeps the plain secret names, so anything
  connected before accounts existed is simply the main account (a service with
  no entry but its plain names present is treated as one implied `main`
  account). Later accounts (`a2`, `a3`, ...) store EVERY name suffixed:
  `GMAIL_TOKEN::a2`, `GMAIL_TOKEN_REFRESH::a2`, `<SECRET>_USER::a2`, the
  instance URL, connect params. The first account connected is the default.
- The OAuth app (`<SECRET>_CLIENT_ID/_CLIENT_SECRET`) belongs to the service: a
  second Google account reuses it, only its tokens are its own. OAuth begin,
  callback, token storage, and refresh all carry the account. Even refreshes
  an expired token itself, once, while it makes a call.
- Labels: a connector may declare `identity: { tool, path }` (a GET tool and a
  dot path, or a list of fallback paths). Even runs it after connecting and
  labels the account with the result (Gmail `profile.emailAddress`, Stripe
  `get_account` email or business name). Otherwise the label is what the user
  typed, default "Account N". A typed label is never overwritten.
- Agents: every call takes an optional `account` (id or label); omitted is
  the default. `connect_execute` has an `account` param; first-class (pinned
  or direct) tools get an injected `account` property (`even_account` on the
  few tools that already have an `account` param). `connect_status` without a
  handle and `connect_services` list each service's accounts and default;
  `connect_begin(service, add_account: true)` adds one. Any agent allowed to
  use a service may use any of its accounts; per-agent account restrictions
  are not built.
- UI: the sidebar and the catalog detail view list a service's accounts with
  Make default, per-account Disconnect, and Add account; the connect dialog
  names a new account and offers to make it the default once connected.

### 5.4 OAuth broker + interactive flow (built)

API-key services need no cloud at all, which is why they ship first. OAuth
services need a registered app (client id + secret) and a redirect URI, which
cannot live on-device. The full authorization-code flow (RFC 8252 native app,
PKCE S256):

1. `oauth_begin` generates a PKCE verifier/challenge and a high-entropy `state`,
   derives a loopback redirect (`http://127.0.0.1:<bridge-port>/connect/callback`),
   and asks the broker's `/authorize` to build the provider consent URL (the
   broker holds client_id + scopes). Even opens it in the in-app browser.
2. The user approves; the provider redirects the browser to the loopback. The
   bridge's `/connect/callback` route is exempt from the bridge token (the
   browser carries none) and gated instead by the unguessable `state` matching
   a pending flow.
3. `oauth_callback` matches the flow, calls the broker's `/exchange` with the
   code + PKCE verifier, stores the returned tokens in the on-device vault, and
   renders a success page in the tab. A 401 later triggers `/refresh` through
   the broker (already wired in the runtime).

The broker (Supabase edge function, `connect-oauth`) is stateless: client
secrets live only in its env, it exchanges codes/refresh tokens and returns
them to the device, and it stores nothing. `/authorize` never emits the client
secret. Token custody stays on device; API traffic never touches Even's cloud.
Lighting up a provider is registration + broker config, not code: the flow,
PKCE, loopback capture, and token storage are done and unit-tested; live
verification needs a registered app.

## 6. Governance

Connector calls are agent capabilities like any other: local policy decides,
the local hash-chained audit ledger records, and enterprise mode can restrict
the loadable connector set to the org's signed catalog pins. The broker of
tools is itself subject to the customer's own signed policy, which Composio
structurally cannot offer.

## 7. Getting to 1000

- **Curated core (first 100).** An OpenAPI-to-manifest compiler generates
  drafts (tools, schemas, key guide skeleton); a human curates tool selection
  and agent-facing descriptions. The compiler regenerates against updated
  specs, which is the API-drift defense.
- **Community long tail.** The manifest is an open, signable format published
  through the existing marketplace, reviewed and signed like agent packages.
- **CI.** Nightly smoke tests hit each connector's `verify` endpoint with
  test credentials; drift shows up as a failing connector, not a user bug.

## 8. Phases (all built; see even-connect/ and `npm run connect:test`)

- **P1 (done).** Manifest format + runtime + API-key connectors + protocol
  smoke test. Proves the loop with zero cloud.
- **P2 (done).** The zero-friction layer: the seven `connect_*` meta-tools
  (search / execute / services / begin / status / events / pin), the secure
  key field (ConnectKeyDialog + bridge `/connect/*` routes), key_guide /
  verify / connect_prompt manifest fields, the even-connect builtin MCP +
  skill + Integrations catalog entry, and the ConnectSection catalog UI.
  Vault is file-backed (0600) with the runtime fetching through the
  token-gated bridge; per-secret OS keychain is the planned upgrade behind
  the same seam.
- **P3 (done).** Stateless OAuth broker (supabase/functions/connect-oauth,
  mock-provider tested 12/12) + device-side refresh; OpenAPI-to-manifest
  compiler + validator quality gate; 19 curated connectors (62 tools) with
  a long-tail batch delegated to an OpenCode agent under strict
  accuracy rules; generated landing pages (even.dev/connect) + sitemap.
  Audit events land on the hash-chained ledger from connect/verify/
  disconnect. OAuth apps for Slack/Notion et al. still need registration;
  both ship token-auth connectors today.
- **P4 (done).** Marketplace packaging (RFC 8785-style canonical digest);
  device-side polling triggers with cursor persistence, connected-only
  polling, 60s floor, and the connect_events meta-tool. Webhook relay
  remains future work behind the metadata-only question.

## 9. Risks

- **Maintenance forever-cost.** APIs drift. Mitigation: compiler regeneration
  + nightly verify CI + community ownership of the tail.
- **OAuth app reviews.** Weeks per major provider. Mitigation: API-key
  services first; reviews run in parallel from P3 kickoff.
- **Tool-count explosion.** Solved structurally by the meta-tool router (§4);
  the residual risk is search quality, which is why `connect_search` ships
  with alias/keyword curation per manifest, not just name matching.
- **Key exfiltration via prompted agents.** Solved structurally: the secure
  key field bypasses the agent entirely; "grab it for me" is opt-in per use
  and audited.

## 10. Open questions

- Workspace scoping: per browser Space credentials (like cookies) or global
  per device? Leaning global with per-Space override later.
- Rate limiting: runtime-level per-connector budget, or leave to the SaaS?
- `connect_search` ranking: pure lexical + curated aliases first; is a tiny
  local embedding model (via the LLMs integration) worth it at 1000
  connectors?
- Trigger polling cadence and battery cost on laptops.
