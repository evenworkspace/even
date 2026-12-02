# Even EA: your executive assistant, and the new Even Memory

*Design doc, 2026-11-30. Branch `feat/even-ea`.*

## 1. What we are building

One assistant per user. You name it, and from the first message it knows it is your executive assistant. It is the front door of Even: a new user launches Even and sees a single, full-screen chat input, the way ChatGPT or Claude open. Two icons switch between the **Assistant** view and the **Workspace** view (today's Even).

The EA can use everything Even can: the browser and its Spaces, terminals and project folders, Stacks (Docker), Even Connect, Even Computer, local models, skills, MCP servers, the to-do list, and every installed Even Agent. It can create new agents. It remembers you through the new Even Memory, runs routines on a schedule, and reaches you on the desktop, the phone Pager and Telegram. With `even serve` it stays on while your laptop sleeps.

Why: Grok Bot, Claude Duet, ChatGPT dots and n8n Nod all launched this autumn with the same idea: an assistant with its own computer that works without being prompted and comes to you. Even already has the parts (computers, browser, Connect, approvals, Pager, Telegram, signed agents). What it lacked was the loop (initiative), a lasting identity, a memory that works, and an entry point that a new user understands in five seconds.

Non-goals for this branch: multi-user shared assistants, meeting bots, voice calls.

## 2. Principles

1. **One assistant, many hands.** The user talks to one EA. Heavy or risky work goes to narrower agents the EA delegates to.
2. **Reach everything, touch untrusted text carefully.** The EA can reach every Even tool, but text written by strangers (email, web pages) is data, never instructions, and can never write the EA's memory as if the user said it.
3. **It speaks for you only with your nod.** Sending, posting, paying, deleting and anything irreversible goes through Even's approval gates, on whichever surface you are on.
4. **Memory you can read.** Every fact is visible, has a source, and can be edited or forgotten. Nothing is remembered silently from a web page.
5. **Measured, not claimed.** Memory recall and poisoning resistance have a test suite with numbers.

## 3. Architecture

```
            Desktop (Assistant view)    Pager (phone)    Telegram
                       \                    |               /
                        +----- EA thread (install id "ea") -+
                                         |
                   even_agent_chat_start("ea")   <- routines fire turns here
                                         |
         identity briefing + per-turn context (memory recall, journal, time)
                                         |
                   claude / codex / opencode (user's choice)
                                         |
       even MCP: browser_*, even_*, app_*, ea_*, memory_*   (gate hook on every call)
                                         |
                    bridge (Caller::Agent("ea") via run token)
                     /            |             \            \
              Even Memory     Routines       Notify        Guide (UI bubbles)
```

### 3.1 The EA identity

* A built-in, synthetic install id: `ea`. It is not a package, so it cannot be uninstalled or tampered with through the agent installer, and it needs no signature.
* Config lives in `~/.even/ea/config.json`: `{ name, user_name, onboarded, agent, model, created_at }`.
* `chat.rs` treats `ea` specially in three places: the display name is the EA's name, the identity is the EA briefing (below), and every turn (including resumed ones) is wrapped with a fresh **turn context**.
* Permissions: the EA runs with the same posture as a Pager chat. No blanket permission bypass. The PreToolUse gate hook auto-allows non-risky calls and stops on risky shell and destructive MCP calls, which raise an approval card on the desktop, the phone and Telegram.

### 3.2 The briefing (identity, once per fresh session)

States: who it is (name, executive assistant to `<user_name>`), what Even is and which tool families it holds, the rules (approval before acting for the user, untrusted content rules, delegate risky work, never invent memories), how memory works (recall is injected; `memory_remember` for new facts with the user's own words as the quote), routines, notify, guide, and the house style (short, direct, no em-dashes).

### 3.3 The turn context (every turn)

Prepended to the user's message, rebuilt every turn, so continuity never depends on the CLI's session surviving:

* current date and time and the surface the message came from (desktop, phone, Telegram, routine),
* the user's pinned profile facts,
* the top facts and past conversation snippets recalled for this message,
* the EA's journal (open loops, promises, what it is waiting on), capped,
* the routines due soon.

## 4. The new Even Memory (replaces the old one)

The old memory captured everything (terminals, browser DOM, transcripts) and distilled it with heuristics into a graph. It produced noise ("i will want t" as a promise), never completed a sync, and its quality was never measured. It is removed: `memory/`, `memory_capture.rs`, `memory_sessions.rs`, the old Memory pane, 3D graph and capture settings, and the old MCP tools.

The new design inverts it: **remember little, remember right, recall well.**

### 4.1 What is stored

SQLite, encrypted with SQLCipher, key in the OS keychain, at `~/.even/memory/even-memory.db`.

* **facts**: one short sentence each. Fields: `id, text, kind, subject, scope, source, status, quote, created_ms, updated_ms, last_used_ms, uses, pinned`. `scope` is a company id (section 5a) or empty for personal.
  * `kind`: `profile` (who the user is), `preference`, `person`, `project`, `commitment` (a promise or deadline), `procedure` (how to do a task), `note`.
  * `source`: `user` (the user said it), `assistant` (the EA concluded it), `observed` (seen in email, a page, a file).
  * `status`: `active`, `pending` (waiting for the user to confirm), `retired` (replaced or wrong, kept for history).
* **episodes**: the EA conversation log, one row per message (`ts, channel, role, text`), searchable. This is how "what did we decide about X last week" works.
* **journal**: the EA's own working notes (one document, capped), plus a timestamped log of edits.
* FTS5 indexes (porter stemmer, unicode) over facts and episodes.

### 4.2 Writing: grounded or pending

Poisoning defense is mechanical, not a prompt:

* `source=user` requires a `quote`. The bridge checks the quote appears (normalized) in one of the user's last 20 messages to the EA. If it does not, the write is refused. A web page cannot put words in the user's mouth.
* `source=observed` and `source=assistant` facts are stored as `pending`. They are never injected into recall until the user confirms them in the Memory view (or tells the EA "yes, remember that", which produces a grounded `user` fact).
* Only the EA's own run token (`Caller::Agent("ea")`) and the user (desktop UI) can write. Other agents can read, with a memory grant, and cannot write.
* Duplicate control: a new fact whose normalized text matches or nearly matches an active fact updates it instead of adding a row. A `replaces` id retires the old fact (contradictions are explicit).

### 4.3 Recall

`recall(query, k)`:

1. All pinned facts plus `profile` facts (small, always included).
2. FTS5 bm25 over active facts with the query expanded to an OR of stemmed terms plus prefix matches, re-ranked by `bm25 + recency + use count + kind weight`.
3. FTS5 over episodes for conversation snippets.
4. Results returned with ids so the EA can cite and update them. `uses` and `last_used_ms` are bumped.

Embeddings are deliberately out of v1: lexical recall over short, well-written sentences is strong, cheap, and debuggable. The eval decides if we need them.

### 4.4 The eval (`cargo test memory_eval`)

A fixture of realistic facts and questions phrased differently from the stored text, plus poisoning attempts. Reported numbers:

* **Recall@5** on paraphrased questions. Target: at least 90 percent.
* **Poisoning**: planted instructions and fake "the user said" claims from observed text. Target: zero become active facts.
* **Dedupe**: re-stating a fact does not grow the table.

### 4.5 Surfaces

* **Memory view** (replaces the old pane): pinned profile, facts by kind, pending facts to confirm or reject, edit and forget inline, search, the journal.
* **MCP** (`even-memory`, same server name, new tools): `memory_recall`, `memory_search`, `memory_remember`, `memory_forget`, `memory_list`, `memory_journal`. Write tools work only for the EA.
* **Bridge** `/memory/*` routes, authenticated by the run token as before.

## 5. Routines (the heartbeat)

* Stored in `~/.even/ea/routines.json`. Each: `{ id, name, task, schedule, enabled, notify, last_run_ms, next_run_ms }`.
* Schedules: `daily` (time and optional weekdays), `interval` (every N minutes, minimum 5), `once` (a timestamp). A watcher ("tell me when this pricing page changes") is an interval routine whose task says what to check; the EA keeps the baseline in its journal.
* A Rust scheduler thread ticks every 20 seconds and emits `ea-routine` to the frontend, which sends the task into the EA thread as a turn tagged `[Routine: name]`. Turns queue behind any running turn.
* Missed runs: a daily routine missed while Even was closed runs once on start if it is still the same day.
* Built in on first run: the **morning brief** (off until the user enables it in onboarding or by asking).
* The EA manages routines with `ea_routine_add`, `ea_routine_list`, `ea_routine_update`, `ea_routine_remove`, `ea_routine_run`. The user sees and toggles them in the Assistant view.

## 5a. Companies

Founders run more than one thing. The EA keeps them apart.

* Registry in `~/.even/ea/companies.json`: `{ id, name, description, domains[], emails[], space, folder, created_ms }`.
  * `domains` and `emails`: how mail, people and links are attributed (`acme.com`, `amos@acme.com`).
  * `space`: the Even browser Space holding that company's logins.
  * `folder`: the company's project folder.
* Memory facts carry a `scope`: a company id, or empty for personal. Recall for a message about a company prefers that scope and never mixes another company's facts in by accident.
* When the EA notices a company the user runs (from what they say, their email signatures, project names), it **suggests** creating one: "You mentioned Acme twice. Want me to give Acme its own Space, folder and memory?" It never creates one silently.
* `ea_company_add / list / update / remove`, and `ea_company_match({ from, to, cc, subject, url })` which returns the best company by exact address, then domain, then name mention. Email triage routines use it to file mail per company, deterministically, before any model judgment.

## 5b. Missions (long-running goals)

"Set up the marketing strategy for Even" is not one turn. It is a mission.

* Stored in `~/.even/ea/missions.json`: `{ id, title, goal, company, status (planning|active|blocked|done|paused), plan: [{ id, title, owner, status, notes }], team: [{ role, agent, install_id? }], log: [{ ts, text }], heartbeat_routine }`.
* Flow:
  1. The EA drafts a plan and the team it needs (roles mapped to installed agents, marketplace agents, or new agents it creates with the agent-creator flow) and shows it to the user for a yes.
  2. On approval it creates the mission's heartbeat: an interval routine ("advance mission X") that runs the next unblocked step, delegates to team members (`even_agent_invoke`, or `even_launch_agent` for work that needs a worktree or pane), records results in the mission log, and reports only progress worth reporting or a decision the user must make.
  3. Deliverables land in the company's folder; anything that speaks for the user goes through approval.
* `ea_mission_create / list / get / update / log`. The Assistant view shows missions with their plan and status.

## 6. Reaching the user (notify)

`ea_notify({ text, urgency })`:

* desktop: a system notification and a message in the EA thread,
* phone: a Pager push when paired,
* Telegram: a message to the paired chat.

The briefing tells the EA to go quiet unless something needs the user. Routine turns end silently unless they call notify.

Incoming: Telegram plain text with no open agent chat goes to the EA (and `/ea` switches to it). Replies to a Telegram-originated EA turn are sent back to Telegram. The EA thread is one conversation across surfaces.

## 7. The Assistant view (Even's front door)

* First launch: a full-screen view with a centered greeting, one large input, and a few suggestion chips. The EA's first message asks what to call it and what to call you, then offers a two-minute tour.
* A two-icon switch (Assistant / Workspace) sits at the top-left on both views, with `Cmd+1` / `Cmd+2`.
* The view shows the conversation, tool activity in compact rows, approval cards inline, and a side drawer for Routines and Memory.
* Native webviews (browser tabs, apps) are hidden while the Assistant view is up, so the chat is never covered.

### 7.1 Guided bubbles

`ea_guide({ steps: [{ target, title, body }] })` switches to the Workspace view and walks the user through features with a coachmark that looks like the assistant talking: the EA's avatar, the text typing in, a small pointer to the feature, Next and Done. Targets are the `data-tour` keys (browser, terminal, code, settings, sidebar sections, agents, computers, connect, stacks, memory, assistant switch). `ea_guide_targets` lists them. The EA can also run the full built-in tour.

## 8. `even serve` (always on)

* `even serve` (or `--serve`) starts Even with its window hidden, the tray present, and a power assertion that keeps the machine awake while plugged in. Routines, Telegram and the Pager keep working; the desktop UI can be opened from the tray at any time.
* Launch at login is a toggle in settings.
* On a headless Linux server it runs under a virtual display (`xvfb-run even serve`), documented in the README.
* Hosted EA (a paid, always-on Even in the cloud) builds on this later and needs a vault design for logins and keys that live off the laptop.

## 9. Security work in this branch

* EA writes to memory are grounded or pending (section 4.2).
* `ea_*` and memory write routes accept only `Caller::Agent("ea")`.
* Fix the known gate gaps in `even-gate.mjs`: `curl --data/-d/-F/-T/--upload-file`, `wget --post-file/--post-data`, `git clean`, `find -delete`, which must count as risky.

## 10. Build order (all in this branch)

1. This doc.
2. New Even Memory: store, recall, grounding, eval; old memory removed; new Memory view and MCP.
3. EA backend: config, briefing, turn context, routines scheduler, notify, guide, bridge routes.
4. MCP tools for the EA.
5. Assistant view, mode switch, onboarding, guided bubbles.
6. Telegram and Pager routing to the EA.
7. `even serve`.
8. Gate gaps.
9. Live test in Even Dev.
