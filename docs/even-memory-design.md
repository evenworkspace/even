# Even Memory: design doc

*2026-08-03. Feature name: **Even Memory** (single name, no engine codename). Research basis: `docs/even-context-research.md`. Status: design, build in progress.*

## One-liner

Even doesn't just run your agents. It remembers your work. Everything you do in Even (browser, terminals, agents, folders, todos) condenses locally into a graph you own, can read, edit, and hand to any agent you choose.

## Positioning

**Your memory. Not the model's.** ChatGPT memory personalizes ChatGPT, lives in OpenAI's cloud, and dies if you leave. Even Memory personalizes every agent you run, lives on your machine, and exports to plain files. The loop nobody else holds: work is recorded → recording becomes understanding → understanding makes every agent act like you → their actions get recorded too.

## The eight journeys (acceptance criteria)

The build is done when all eight work end to end. Each journey pins the subsystems it requires.

| # | Journey | Requires |
|---|---------|----------|
| J1 | **The receipt**: "have I hit this error before?" answers with the past terminal session + the page open at the time + what was said to the agent | terminal capture, browser capture, agent transcript capture, cross-surface linking by time+entity, raw-log retrieval |
| J2 | **Catch me up**: pull-based digest after time away | episodic timeline, commitments, agent action log, todo linkage, digest query mode |
| J3 | **Agent arrives briefed**: any fresh agent queries facts, preferences, prior failures before acting | retrieval API + MCP server, capability tokens, semantic fact store |
| J4 | **Agent learns from correction**: diff between agent output and what user actually shipped becomes a skill/fine-tune suggestion | agent behavior capture, correction detection, staged suggestions, skill integration |
| J5 | **Commitment caught, unblocking detected**: promise in chat + trigger seen in terminal | commitment extraction, cross-surface trigger watching, staged suggestions (never auto-send) |
| J6 | **Memory browser**: every fact visible, sourced, editable, deletable; export to files | provenance on every fact, cascade delete, plain-file export, capture-mode visibility |
| J7 | **Research week compounds**: 30 tabs + benchmarks + agent chats become retrievable reasoning | browser distillation, dwell/attention signals, episodic→semantic derivation with source pointers |
| J8 | **Poisoning attempt fails visibly**: hidden instructions in a page never become facts; attempt shows in audit | zero-capability harvester, write-time instruction filter, trust tiers, audit log |

## Product principles (each one is a scar from someone else's failure)

1. **Opt-in allowlist by default.** Nothing recorded except what the user enabled. Ambient default-on capture is the Recall landmine. (Two modes, see Consent.)
2. **Local always. Cloud never required.** Distillation, storage, retrieval all on-device. Cloud models may be *offered* for escalation, per user policy, never needed.
3. **Pull, not push.** No unsolicited "here's what I noticed." ChatGPT Pulse died of this. Proactivity lives only in a staged-suggestions view the user visits, plus explicitly scheduled digests.
4. **The auditable fact list is the primary surface.** Silent inferred synthesis replacing the visible list is what users revolt against (CHI 2026). Inference exists, but every inference is a visible, sourced, deletable row.
5. **The harvester can't act.** The component that reads untrusted content has no tools, no network, no direct graph writes. Proposes only. (CaMeL pattern; breaks the lethal trifecta by construction.)
6. **Invalidate, never overwrite.** Facts are bi-temporal. "True then, not now" is representable. History survives; contradictions resolve.
7. **Yours forever.** One-click export of the full graph to plain files (markdown + JSONL). The Rewind acquisition burned users who trusted local-first; exportability is the counter-promise.
8. **Ride API rails where they exist.** If a Connect connector covers a domain, the API is authoritative and DOM capture for that domain is off. Smaller attack surface, cleaner data, the Plaid-shaped legal pole (Amazon v. Perplexity is litigating the other pole right now).

## Architecture

```
┌─ CAPTURE (consent-gated, per source) ─────────────────────────┐
│ browser DOM+events │ terminals │ agent transcripts │ folders │ todos │ Connect APIs │
└──────────────┬────────────────────────────────────────────────┘
               ▼  dedupe (content hash), never-capture filters
        EPISODIC LOG  (raw text events, rolling retention)
               ▼  idle-time only (sleep-time consolidation)
┌─ GRAPH PIPELINE ──────────────────────────────────────────────┐
│ tier-1 extractor (≈300M, CPU, resident)                       │
│   └─ escalation → tier-2 (3-4B, llama.cpp, on demand)         │
│ instruction filter → trust scoring → validation → STAGING     │
└──────────────┬────────────────────────────────────────────────┘
               ▼  auto-commit (high trust) / user review (sensitive)
        GRAPH STORE  (SQLite: facts+edges bi-temporal, sqlite-vec embeddings)
               ▼
┌─ RETRIEVAL (capability-token scoped) ─────────────────────────┐
│ fact lookup │ multi-hop │ semantic search │ raw-log grep │ digest │
│ surfaces: internal agent API · MCP server `even-memory` · Memory pane │
└───────────────────────────────────────────────────────────────┘
```

### 1. Capture layer

Sources, each an independent toggle:

- **Browser**: readable-text extraction of the DOM on settle (not pixels, not screenshots), navigation events, input events from the trusted-input layer (never password/secret fields), dwell time as an attention signal. Content-hash dedupe: only novel text enters the pipeline. Re-views update attention metadata only.
- **Terminals**: command + output capture (plumbing exists in the recorder/replay path). Secrets scrubbed at capture via the same patterns as the permissions audit layer.
- **Agents**: transcripts, tool calls, grants used, diffs produced. Plus **correction capture**: when a user edits or reverts agent output, store the pair (J4's raw material).
- **Folders**: file create/modify/delete events in workspace folders (names + diffs summary, not full contents unless the folder is allowlisted for content).
- **Todos**: already structured; free.
- **Connect**: structured API pulls for connected services; authoritative over DOM per principle 8.

**Never-capture (enforced in both modes, not overridable):** incognito/private windows, logged-out states, password/secret input fields, OS-level "don't capture" signals (Signal's DRM flag pattern), and a categorical domain blocklist (banking, health, government ID) shipped as data and user-extendable. Sensitive-pattern scrubbing (cards, SSNs, keys) runs at capture time as defense-in-depth; Recall proved a single classifier leaks, so patterns + structural rules + domain rules stack.

### 2. Episodic log

Append-only, per-source JSONL in SQLite, compressed. Every event: `{ts, source, session_id, url|path|agent_id, content_hash, text, attention}`. This layer IS J1's receipts and J7's evidence. Retention: user slider (30/90/365 days), per source. Deleting an episode cascades to facts derived solely from it.

Size budget: 3-10MB/day deduped text → 1-3GB/year worst case at max retention. Embeddings int8-quantized, ~100-300MB/year, same retention as their episodes.

### 3. Even Memory pipeline (sleep-time consolidation)

Runs only when: machine idle (reuse tab-lifecycle idle detection) OR plugged in + user-scheduled window. Never per-keystroke. On Windows without an NPU runtime: plugged-in batch only.

- **Tier 1, always resident (~300-600MB RAM)**: GLiNER2-class specialist encoder. Entities, relations, commitment candidates, instruction-shaped-text detection. ~150ms/call on CPU; a day's novel text costs minutes.
- **Tier 2, OPTIONAL and pluggable (decided 2026-08-03)**: the pipeline is fully functional on tier-1 alone (facts templated from extracted structure instead of fluently summarized); tier-2 adds fluent fact statements, ambiguous-passage resolution, and contradiction assessment. Three levels: (1) baseline = tier-1 + embedder only, runs on any machine; (2) enhanced = 3-4B instruct (Qwen3-4B class) on the llama.cpp runtime with constrained JSON decoding, auto-enabled when `detect_hardware()`/`recommend()` says the machine can hold it, loaded/unloaded around the chat model, never resident concurrently with it on <24GB machines; (3) pluggable = any OpenAI-compatible endpoint the user designates (including cloud, per the "offered, never required" principle; safe because tier-2 runs quarantined with schema-validated output). Retrieval needs no model at all, so graph *consumers* are model-agnostic via MCP regardless of hardware. This also removes the hard dependency on capable Windows hardware.
- **Schema-grounded extraction** (not freeform): detect object → detect fields → extract values → validate against schema. The 97% vs 80% F1 gap justifies the rigidity.
- **Write path**: extracted candidates → instruction filter (imperative-shaped content is quarantined, never stored as fact) → trust scoring (source tier × corroboration) → validation → staging. High-trust auto-commits; sensitive classes (facts about third parties, credential-adjacent, single-source low-trust, anything commitment/action-suggesting) wait for user review in the staged view.
- The pipeline agent has **no tools, no network egress, no direct commit rights on sensitive classes**. It is the quarantined half of the CaMeL split. (J8.)

### 4. Graph store

SQLite as source of truth. No graph-DB dependency (Kuzu is orphaned). Multi-hop via recursive CTEs; sqlite-vec for embeddings; FTS5 over the episodic log.

**Fact (semantic) shape:**

```json
{
  "id": "f_...",
  "subject": "e_person_sarah",  "predicate": "committed_to", "object": "e_doc_deck",
  "statement": "Amos promised Sarah the updated deck after the beta ships",
  "t_valid": "2026-07-20", "t_invalid": null, "t_ingested": "2026-07-20T14:02Z",
  "confidence": 0.86, "trust_tier": "user_stated | api | dom | inferred",
  "sources": ["ep_..."], "actor": "user | agent:<id> | harvester",
  "decay_class": "commitment | preference | identity | ephemeral"
}
```

- **Bi-temporal**: `t_valid`/`t_invalid` separate from `t_ingested`. Contradiction = new fact + invalidation edge on the old one. Point-in-time queries ("what did I know last month") come free.
- **Entity types v1**: Person, Service/Org, Project, Preference, Commitment, Event, Artifact (file/doc/repo/PR), ErrorSignature (J1's workhorse), AgentBehavior. Entity resolution by blocking + similarity with a merge log (merges are reversible).
- **Decay classes**: commitments expire on completion; preferences persist until contradicted; ephemeral mentions fade unless reinforced (retrieval reinforces). Production memory failures are forgetting failures; decay is a first-class policy, not garbage collection.
- **Provenance mandatory**: a fact without sources is unrepresentable in the schema.

### 5. Retrieval

Modes, all through one internal API:

1. **Fact lookup** (subject/predicate filters, point-in-time param)
2. **Multi-hop** (recursive CTE traversal, depth-capped)
3. **Semantic** (vector over episodes + facts)
4. **Raw grep** (FTS5 over episodic log; first-class, not fallback: J1 receipts)
5. **Digest** (windowed timeline composition: J2)

Surfaces:
- **Internal agent API**: every Even agent's context assembly calls it at session start (J3's "arrives briefed") with a budget (default ≤2K tokens of facts, relevance-ranked).
- **MCP server `even-memory`**: same API for external agents (Claude Code, opencode), same token scoping. This is the distribution wedge.
- **Memory pane**: the human surface (below).

**Access control**: per-agent capability tokens, default-deny, minted by Even's broker (the grant-aware permission gate extended with a `memory` capability class). Scopes: entity types + trust tiers + time range + retrieval modes. Read grants are visible as escalation cards like any other grant. Every query is audit-logged (agent, scope, what was returned). No agent session gets graph-read + tool-exec + network simultaneously without an explicit user grant chain.

### 6. UI

- **Memory pane** (sidebar section): searchable fact list in plain language, each row showing statement + source chip ("from the tab you had open June 3") + edit/delete. Delete cascades. Filters by entity/type/source/agent. This is J6 and it is the demo.
- **Capture controls**: mode switch, per-source toggles, per-site allowlist manager, retention sliders, pause-until-tomorrow, wipe-all. Biometric re-auth (Touch ID / Hello) to change controls or open the pane, per the Recall-rebuild pattern.
- **Staged suggestions**: the only proactive surface. Cards: detected commitments (J5), correction patterns → skill offers (J4), low-trust facts awaiting review, quarantined instruction attempts (J8, shown as security events). User visits it; it never interrupts.
- **Audit log**: per-write and per-read, filterable by agent.
- **Export**: full graph → folder of markdown (facts, human-readable, wiki-linked) + JSONL (lossless). Also the GDPR answer: per-contact view/delete for third parties in the graph.
- **3D graph view** (decided 2026-08-03): a WebGL 3D visualization of the graph inside the Memory pane, built to beat existing graph views on three axes only we can serve: a bi-temporal time scrubber (replay the graph growing; invalidated facts fade, never vanish), provenance-encoded edges (source surface + trust tier visible as color/texture), and live mode (facts land animated during capture). Entity-type shapes, search-to-fly, click-through to fact + source episodes, n-hop focus+context. Spec in build plan WP14.

### 7. Consent modes

- **Mode 1 (default): "Record what I choose."** Allowlist only. Empty at install; onboarding suggests the user's top workspaces/sites with one-tap enable. Coding sources (terminal, agents, folders) are offered on by default *prompt* at first run, still explicit.
- **Mode 2 (opt-in): "Record everything except."** Denylist + the categorical never-capture rules. Presented with an honest interstitial about what it means; switching back down never loses control granularity.
- Both modes: never-capture rules are hard, capture indicator is visible in the status bar whenever any source is live, incognito is honest (no capture, and says so).

## What "encrypt at rest" actually covers (be precise, in the UI and in release notes)

Even Memory encrypts **the whole database file** with SQLCipher (AES-256-CBC per page, per-page HMAC). The key is 32 bytes of OS entropy held only in the OS keychain (service `even-memory`), never written to disk. Turning `encrypt_at_rest` on converts the existing `graph.db` in place; from then on the key is what opens the file at all.

This replaced an earlier column-level scheme that encrypted three text columns. That scheme protected far less than its name implied, because `episodes_fts` kept a plaintext mirror of every episode beside the encrypted `episodes.text`, and the columns matched by value (entity names, fact triples, origins) had to stay plaintext to keep working. A deterministic blind index was considered as the repair and **rejected**: an HMAC over normalized terms answers only exact-term equality, so grep would have degraded from real FTS5 to exact-token lookup. Weakening a required retrieval mode is not an acceptable price for coverage. Whole-file encryption gives both, because FTS5 runs inside the encrypted file.

What an attacker holding `graph.db` but **not** the OS keychain gets: **nothing readable.** No episode text, no fact statements, no entity names, no origins or paths, no timestamps, no embeddings, no schema, not even the FTS index — every page is ciphertext, and SQLCipher encrypts the file header too. The tooling says so plainly: `sqlite3 graph.db` reports `file is not a database`.

What is still exposed to someone holding the file:

- **Its size**, which bounds how much memory exists and grows as it is used. Row counts are not directly visible, but file size is a coarse proxy.
- **The 16-byte salt** in the file header, which is not secret by design.
- **File metadata**: path, mtime, and the fact that Even Memory is in use at all.
- **The `-wal` and `-shm` sidecars during a live session.** Their page contents are encrypted the same way, but their presence and size reveal that a session is active and roughly how much has just been written.
- **Anything outside the database.** The capture spool (`~/.even/memory/spool/*.jsonl`) is plaintext JSONL until it is ingested, `settings.json` is a plaintext projection of the capture policy, and an export the user has run is plaintext markdown by design. Encryption at rest covers the graph, not the pipeline into it and not the exports out of it.

Two consequences worth stating in the UI:

- **Losing the key loses the database**, not just three columns. Every open fails closed with a message naming where the key lives, rather than opening something empty and letting the user conclude their memory vanished.
- **Turning the setting off does not decrypt the file.** There is no in-place reverse conversion; the write is refused, and the way back is export, wipe (which destroys the key and starts a fresh unencrypted database), then re-import.

## Security model (summary; full checklist in research doc §3)

Threats ranked: (1) memory poisoning via harvested content, (2) local process reading the store, (3) over-broad agent access, (4) exfiltration by a poisoned agent.

- Poisoning: quarantined harvester, instruction filter, trust tiers, corroboration gates, staged sensitive writes, per-write audit. (J8)
- At rest: SQLCipher; DB key wrapped in Keychain/Secure Enclave (macOS) / TPM+Hello (Windows); unwrapped per session behind biometric; never persisted raw.
- Access: capability tokens as above; MCP local/STDIO scoping is Even's own layer (the MCP OAuth spec explicitly doesn't cover it).
- Legal: Connect/API-first (no session spoofing), per-contact view/delete for GDPR third-party controller duty, EU AI Act Art. 50 transparency copy in the Memory pane.

## Resource budget (hard targets)

| Resource | Target |
|---|---|
| Resident RAM (tier-1 + index mmap) | ≤700MB |
| Peak RAM during consolidation | tier-2 loaded only when chat model isn't; ≤6GB transient |
| Disk, permanent (graph) | ≤100MB |
| Disk, episodic at default 90d | ≤1GB |
| Daily compute | ≤10 min CPU/GPU, idle-time only |
| Battery draw when not idle/plugged | zero (pipeline paused) |
| Retrieval latency (agent API) | ≤50ms facts, ≤300ms semantic (Zep's bar: zero LLM calls at query time) |

## The fine-tune flywheel (defensibility, phase 3+)

1. Ship with off-the-shelf tier-1 + tier-2.
2. Log every tier-2 escalation (input → accepted output) and every user correction in the Memory pane as labeled examples, locally.
3. Generate synthetic training data from the schema (frontier model, offline, no user data leaves the machine; user data used only for local eval).
4. Fine-tune the tier-1/2B extractor on schema + synthetic + (opt-in, local) corrections. NuExtract's 10%→91% jump is the precedent. Result: a purpose-built Even extractor, smaller, faster, and tuned to *our* schema and narrative: an asset competitors can't copy from a paper.
5. Per-user LoRA on corrections is the eventual endgame (the extractor learns *your* entities); strictly local, strictly optional.

Why this is defensible overall: (a) the loop (capture→understand→act→capture) requires owning browser + terminal + agents + permissions in one product; each competitor holds at most one; (b) the data only exists because Even causes it to exist; (c) trust posture (local, auditable, exportable) can't be matched by ad-funded incumbents without breaking their business model; (d) the fine-tuned extractor compounds.

## Rollout (decided 2026-08-03: v1 ships the full feature set, including sync)

All capabilities ship in v1. The phases below are internal build milestones (dependency order for engineering), not shipping gates; only the final milestone is released.

- **M0: text-only spine.** Terminal + agent + todo capture → episodic log → tier-1 extraction → graph → internal agent API. Proves J3 partially, J1 for terminal.
- **M1: memory browser + browser capture (Mode 1).** Allowlist UI, Memory pane, staged suggestions, SQLCipher + biometric, audit log. Proves J1, J3, J6, J7, J8.
- **M2: sense-making depth.** Commitments + trigger watching (J5), digests (J2), correction capture → skill offers (J4), Connect-authoritative routing, MCP `even-memory` server, export, Mode 2.
- **M3: sync + hardening.** Encrypted multi-machine sync, per-agent scoped views hardening, full journey QA. Release.

Each milestone gates on its journeys as live QA scripts: a journey that can't be demoed blocks the milestone.

## Decisions (resolved 2026-08-03)

1. **Recorder convergence: converge.** One capture path; the replay recorder and Even Memory are two consumers of the same episodic stream.
2. **Attention signals: dwell + scroll depth + revisit count in v1.**
3. **Digest surface: both** a staged-suggestions card (user-scheduled) and an on-demand query.
4. **Tier-1 packaging: ONNX Runtime embedded in-app** (tier-1 must be resident and cheap; the llama.cpp runtime serves tier-2 only).
5. **Sync: in v1.** End-to-end encrypted, user-keyed (key derived from a passphrase + device keychain; server is zero-knowledge blob storage). Merge model: facts are append + invalidate with stable ids and bi-temporal stamps, so sync is a CRDT-flavored set union + invalidation-wins reconciliation; episodic logs sync as per-device append-only streams (no merge conflicts by construction). Backend: reuse existing Supabase infra as the dumb encrypted blob store.
6. **Name**: "Even Memory", one name everywhere (feature, MCP server `even-memory`, marketing). "The graph" stays as the plain technical term for what agents query. "Engram" was retired 2026-08-03 (10+ shipping agent-memory products already use it: engram-mcp.com, engram.so, engrammemory.ai, engram.tools, openengram.ai, ...); a two-layer "Even Graph" scheme was considered and dropped 2026-08-03 in favor of one name.
