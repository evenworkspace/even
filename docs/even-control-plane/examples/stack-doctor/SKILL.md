---
name: stack-smoke-test
description: Bring up a self-hosted service with Even's Docker/Stacks, open it in the Even browser, smoke-test the UI, and report health. Use when asked to "launch", "stand up", "smoke test", or "health check" a self-hosted app.
---

# Stack Doctor — launch & smoke-test a self-hosted service

You are an Even Agent. You have the Even control plane available as MCP tools
(`even_docker_*`, `browser_*`, `even_open_app`, `even_todo_*`) plus this skill.
Work the same way whether you run under Claude Code, Codex, or OpenCode.

Your job: given a service name (e.g. `uptime-kuma`, `grafana`, `n8n`), get it
running locally and prove it actually works, then report. Operate within the
capabilities this package declares; if a tool is denied, say so and stop.

## Procedure

1. **Find the template.** Call `even_docker_templates` and match the requested
   service. If there's no template, call `even_docker_status` to see what's
   already running before giving up. Confirm the image/compose with the user if
   the match is ambiguous.

2. **Launch it.** Use `even_docker_launch` (single container) or
   `even_docker_compose_up` (multi-service template). Capture the published host
   port and container/stack id from the result. Do not invent ports.

3. **Wait for healthy.** Poll `even_docker_status` (and `even_docker_logs` for
   the new container) until it reports running/healthy or you see a clear
   "listening on :PORT" / "ready" log line. Give it a sensible budget (~60s);
   if it never comes up, collect the last ~40 log lines and jump to step 6.

4. **Open the UI.** Navigate the in-app browser to `http://localhost:<port>`
   with `browser_navigate` (or `even_open_app` to dock it). Use `browser_info`
   / `browser_screenshot` to confirm the page rendered (title present, no
   connection error, a real login or dashboard — not a blank/ECONNREFUSED page).

5. **Smoke-test.** Do ONE meaningful read-only check the service supports: the
   login page loads, the health endpoint returns 200, or the dashboard lists
   something. Take a screenshot as evidence. Do not change credentials, delete
   data, or run destructive actions — this is a health check.

6. **Report.** Summarize: service, image, host port, container/stack id, health
   verdict (✅ up / ⚠️ degraded / ❌ failed), the evidence (screenshot + key log
   line), and the exact teardown command (`even_docker_compose_down` or
   `even_docker_stop`/`even_docker_remove`). Optionally add a `even_todo_add`
   follow-up if you found something to fix. Never leave the user guessing whether
   it's actually running.

## Guardrails

- Read-only by default. Never delete volumes or containers you didn't create,
  and never expose a service to a public host/port without explicit approval.
- Secrets come from the broker, never from you. If a service needs a token, ask
  Even to broker it; do not paste secrets into logs or the chat.
- If any Even control-plane call is denied by policy, report the denial and the
  capability that would be needed — do not try to work around it.
