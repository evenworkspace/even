---
name: even-connect
description: Reach 1000+ SaaS services (Stripe, Cloudflare, Airtable, Resend, Todoist, ...) as agent tools through Even Connect. Use when a task touches an external service: reading or changing its data, sending email, managing DNS, creating tasks, checking payments. Also use to CONNECT a new service when one is not set up yet: the connect flow opens the service's API-key page in Even's browser and collects the key through a secure native field.
---

# Even Connect

One MCP server (`even-connect`) exposes every connected service through a
fixed set of meta-tools, so your context never fills with hundreds of schemas.

## Finding and calling tools

1. `connect_search(task)`: describe the task in plain words ("send an email",
   "purge the CDN cache", "list overdue tasks"). You get the best-matching
   tools with input schemas and whether their service is connected.
2. `connect_execute(tool, arguments)`: run one, e.g.
   `connect_execute(tool: "stripe_list_charges", arguments: {limit: 5})`.
3. `connect_services()`: the catalog with connection status and tool lists,
   40 at a time, when you want the overview instead of a task match. Narrow it
   with `query` or `connected: true`, page with `offset`.

Pin tools you call repeatedly with `connect_pin(tool)`: they become
first-class tools on this server (full schema, no search step). Unpin with
`connect_pin(tool, pinned: false)`.

## Connecting a service

If a tool reports its service is not connected, or the user asks to connect
one:

1. Call `connect_begin(service)`. Even opens the service's API-key page in
   the in-app browser (the user is usually already logged in there) and shows
   a native secure key field.
2. Walk the user through the steps `connect_begin` returns (create key,
   scopes to grant). The user pastes the key into the SECURE FIELD, never
   into the chat. Do not ask for the key in chat and do not echo keys.
3. Poll `connect_status(handle)` until `verified` (or `failed`, which carries
   the reason: wrong scope, test-mode key, expired).

## Several accounts of one service

A service can have more than one connected account (a personal and a work
Gmail, two Stripe accounts). Every call uses the service's DEFAULT account
unless you pass `account` (an account id or its label):
`connect_execute(tool: "gmail_list_messages", arguments: {...}, account: "work@acme.com")`.
Pinned tools take the same optional `account` argument (`even_account` on the
few tools that already have an `account` parameter of their own).

- `connect_status()` (no handle) lists every connected account with its id,
  label, and which one is the default; `connect_status(service: "gmail")`
  narrows it to one service.
- `connect_begin(service, add_account: true)` connects another account.
- If the user names an account ("my work inbox"), match it to a label from
  `connect_status`; if it is ambiguous, ask which account to use.

Credentials live in the OS keychain and are read through the Even app. If a
call fails saying Even is not reachable, ask the user to open Even, then retry.

## Custom hooks: adding tools a connector is missing

When a connected service's API has an endpoint the connector does not cover
(the user asks for "create a playlist" and `connect_search` finds nothing on
that service), you can add it yourself as a custom hook:

1. Check the service's API docs for the endpoint (method, path, params).
2. `connect_hook_add(service, tool)` with the same shape as a connector tool:
   `{ name, description, method, path, params: { name: { type, in, description } },
   required, body, scopes }`. Write the description for future agents; that is
   how the tool is found. Declare `scopes` if the endpoint needs OAuth scopes
   beyond what the connection was made with.
3. The hook is saved locally with the connector version it was written
   against, is callable immediately (`connect_execute("<service>_<name>")`),
   shows up in search, and survives connector updates.

Rules: hooks extend EXISTING services only, cannot shadow shipped tools,
cannot change the base URL, and cannot set auth headers (auth always comes
from the connector manifest and the vault).

After a connector update, `connect_services` flags the service with
`hooks_need_review`. Run `connect_hook_review()` to see the state: hooks keep
working during review; a hook whose name the connector now ships is
`superseded` (the shipped tool wins). Ask the user, then merge with
`connect_hook_review(service, accept: true, drop: [...])`: superseded hooks
are dropped, the rest are re-stamped onto the new version. Remove a single
hook any time with `connect_hook_remove(service, tool)`.

## Sharp edges

- Tool names are `<service>_<tool>`, e.g. `cloudflare_purge_cache`.
- Responses are truncated at ~40 KB; ask for fewer records (most list tools
  take a `limit`) instead of retrying the same call.
- A 401 on an OAuth service triggers one automatic token refresh; if it still
  fails, reconnect with `connect_begin`.
- Do not invent tool names: always take them from `connect_search` or
  `connect_services`.
