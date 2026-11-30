---
name: even-memory
description: Read Even's local memory graph — what it knows about people, projects, services, and preferences, plus the raw episodic log of what has happened in the user's terminal/browser/files — through the even-memory MCP server (memory_facts, memory_search, memory_related, memory_recall, memory_digest, memory_status). Use when you need a grounded answer about the user's world that the repo won't give you: who someone is, what a project does, which service an app uses, a stated preference, or what was said or done before. Read-only: you can search and read, never mutate.
---

# even-memory

Even Memory is the user's own local memory: a fact graph plus an episodic log,
built from what happens in their terminal, browser, and files. This MCP server
exposes it — read-only.

## When to use which tool

- `memory_facts` — what Even knows about a person, project, service, or
  preference, with each fact's source and trust tier.
- `memory_search` — full-text over the raw log (a command, a URL, a decision).
- `memory_related` — what connects to an entity, and through which facts.
- `memory_recall` — semantic (meaning-based) retrieval when literal search
  finds nothing.
- `memory_digest` — a windowed "what happened in this time range" summary.
- `memory_status` — is capture on, how much is stored.

Start with `memory_facts` for a person/project/service/preference, fall back
to `memory_search` for "was this ever said/seen/done". Check `memory_status`
first if a memory tool returns empty and you're not sure capture is on.

## Trust

Facts carry a `trust_tier`: `user_stated` and `api` are strongest; `dom`
(captured from a page) and `inferred` (guessed by the pipeline) are
**unverified** — check them against the user before relying on them.

## Read-only

These tools cannot create, edit, or delete facts, and cannot accept or reject
staged (awaiting-review) facts. If memory should change — a fact is wrong,
outdated, or missing — tell the user rather than working around it.
