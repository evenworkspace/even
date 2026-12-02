import { listen } from "@tauri-apps/api/event";
import { useEffect, useState } from "react";
import {
  applyStreamEvent,
  compactForStorage,
  migrateMessage,
  nextId,
  type ChatMessage,
  type PersistedMessage,
} from "@/lib/agentChat";
import { chatReset, chatStart, chatSteer, type ChatStreamMsg } from "@/lib/agentPackages";
import {
  deleteThread,
  listThreads,
  loadThread,
  pruneThreads,
  saveThread,
  saveThreadIfAbsent,
  type StoredThread,
  type ThreadInfo,
} from "@/lib/agentThreads";

export type SendOpts = { cwd?: string; agent?: string; model?: string; resumeSession?: string; channel?: string };

// An agent can hold several chat threads, each its own conversation with its
// own CLI sessions, running side by side. A thread is addressed by its KEY: the
// original thread's key is the install id itself (so threads saved before this
// existed keep working), every other is `<install>--<thread>`. The same key
// names its file in ~/.even/agent-threads. Every function below that takes an
// `installId` accepts a thread key.
const SEP = "--";

export function threadKey(installId: string, thread?: string): string {
  return thread ? `${installId}${SEP}${thread}` : installId;
}

function splitKey(key: string): { installId: string; thread?: string } {
  const i = key.indexOf(SEP);
  return i === -1 ? { installId: key } : { installId: key.slice(0, i), thread: key.slice(i + SEP.length) };
}

export function installOf(key: string): string {
  return splitKey(key).installId;
}

/** A key for a brand-new thread of this agent (nothing is stored until it has a message). */
export function newThreadKey(installId: string): string {
  return threadKey(installId, `t${Date.now().toString(36)}${Math.random().toString(36).slice(2, 6)}`);
}

export type AgentChatState = {
  messages: ChatMessage[];
  streaming: boolean;
  /** The most recent session id seen on this thread, whichever agent produced it. */
  sessionId: string;
  /** Session id per coding agent ("claude" | "codex" | "opencode"). Each CLI has
   * its own session store, so one thread can hold a resumable session in each;
   * resuming with another agent's id would just fail. */
  sessions: Record<string, string>;
  /** The coding agent the backend actually ran last, as reported on the stream.
   * The composer may send no explicit agent (the backend resolves it from the
   * package), so this is how a follow-up knows which session store to resume. */
  lastAgent: string;
  /** Mid-run follow-ups: sent while streaming, delivered as the next turn(s). */
  queue: { text: string; opts?: SendOpts }[];
};

const store = new Map<string, AgentChatState>();
// request_id -> which install the stream belongs to AND which assistant message
// it writes into. The message is addressed BY ID: `applyStreamEvent` clears the
// `pending` flag on the first delta/tool event, so scanning for a pending
// message finds nothing from the second event on and the whole stream would be
// silently dropped (the "agent freezes mid-run" bug).
const activeStreams = new Map<string, { installId: string; assistantId: string }>();
// Two listener tiers. A streamed reply is dozens of events a second, and
// notifying every subscriber on each one re-rendered every open chat panel, the
// sidebar's agent list and the tab strip per token, for every streaming agent
// at once; that is what made the agent panel hang and stop scrolling.
// - per-install listeners (a chat panel) hear only their own thread, coalesced
//   to at most one notification per frame;
// - meta listeners (sidebar dots, tab strip, the bridge's tab report) hear only
//   streaming starts/ends and queue changes, never individual tokens.
const installSubs = new Map<string, Set<() => void>>();
const metaSubs = new Set<() => void>();
const dirty = new Set<string>();
let flushScheduled = false;
let started = false;

// Threads live in ~/.even/agent-threads (see agentThreads.ts). These are the
// localStorage keys they lived under before 0.0.33: read once, moved to disk,
// then deleted, because 5 MiB of them is what stopped every other setting in
// the app from saving.
const chatKey = (id: string) => `even.agentchat.${id}`;
const sessionKey = (id: string) => `even.agentsession.${id}`;

/** Per-agent session ids. Migrates the pre-0.0.29 single-string value (which
 * was always a Claude session) into the map. */
function parseSessions(raw: string | null | undefined): Record<string, string> {
  try {
    if (!raw) return {};
    if (!raw.startsWith("{")) return { claude: raw };
    const o = JSON.parse(raw) as Record<string, unknown>;
    const out: Record<string, string> = {};
    for (const [k, v] of Object.entries(o)) if (typeof v === "string" && v) out[k] = v;
    return out;
  } catch {
    return {};
  }
}

function legacyThread(installId: string): StoredThread | null {
  try {
    const raw = localStorage.getItem(chatKey(installId));
    const rawSessions = localStorage.getItem(sessionKey(installId));
    if (!raw && !rawSessions) return null;
    const arr = raw ? (JSON.parse(raw) as unknown) : [];
    return { v: 1, messages: Array.isArray(arr) ? arr : [], sessions: parseSessions(rawSessions) };
  } catch {
    return null;
  }
}

function dropLegacy(installId: string) {
  try {
    localStorage.removeItem(chatKey(installId));
    localStorage.removeItem(sessionKey(installId));
  } catch {
    /* ignore */
  }
}

function toMessages(arr: unknown[]): ChatMessage[] {
  return (arr as PersistedMessage[]).filter((m) => m && !m.pending).map(migrateMessage);
}

// A thread is created empty the moment a panel asks for it, then filled from
// disk. `ready` marks threads whose file has been read: nothing is written
// before that, or an empty panel could overwrite a long thread on disk.
// `generation` bumps on Clear so a read still in flight cannot bring the
// cleared thread back.
const ready = new Set<string>();
const hydrating = new Set<string>();
const generation = new Map<string, number>();

function hydrate(installId: string) {
  if (ready.has(installId) || hydrating.has(installId)) return;
  hydrating.add(installId);
  const gen = generation.get(installId) ?? 0;
  void loadThread(installId)
    // undefined = the read failed (or no Tauri): fall back to the browser copy
    // but leave it in place, since nothing was written to disk.
    .catch(() => undefined)
    .then(async (file) => {
      hydrating.delete(installId);
      if ((generation.get(installId) ?? 0) !== gen) return;
      const legacy = file ? null : legacyThread(installId);
      const source = file ?? legacy;
      const s = store.get(installId);
      if (source && s) {
        const loaded = toMessages(source.messages);
        const ids = new Set(loaded.map((m) => m.id));
        // Anything sent while the file was loading stays, after the history.
        const messages = [...loaded, ...s.messages.filter((m) => !ids.has(m.id))];
        store.set(installId, { ...s, messages, sessions: { ...source.sessions, ...s.sessions } });
        emitMeta(installId);
      }
      ready.add(installId);
      if (file === null && legacy) {
        const s2 = store.get(installId);
        const moved = await saveThreadIfAbsent(installId, {
          v: 1,
          messages: compactForStorage(s2?.messages ?? toMessages(legacy.messages)),
          sessions: s2?.sessions ?? legacy.sessions,
        }).catch(() => null);
        if (moved !== null) dropLegacy(installId);
      } else if (source && store.get(installId)!.messages.length > toMessages(source.messages).length) {
        persist(installId);
      } else if (!source && (store.get(installId)?.messages.length ?? 0) > 0) {
        persist(installId);
      }
    });
}

// Writes coalesce: a streamed turn ends, a queued follow-up starts, sessions
// update, all within a moment; one write per thread per 300 ms covers them.
const pendingSaves = new Set<string>();
let saveTimer: ReturnType<typeof setTimeout> | undefined;

function flushSaves() {
  saveTimer = undefined;
  const ids = [...pendingSaves];
  pendingSaves.clear();
  for (const id of ids) {
    const s = store.get(id);
    if (!s || !ready.has(id)) continue; // hydrate() persists once the file is read
    void saveThread(id, { v: 1, messages: compactForStorage(s.messages), sessions: s.sessions })
      .then(bumpThreads)
      .catch(() => {});
  }
}

function persist(installId: string) {
  pendingSaves.add(installId);
  if (saveTimer === undefined) saveTimer = setTimeout(flushSaves, 300);
}

if (typeof window !== "undefined") {
  window.addEventListener("pagehide", () => {
    if (saveTimer !== undefined) clearTimeout(saveTimer);
    flushSaves();
  });
}

/** Move every thread still in localStorage to disk, drop the ones of installs
 *  not in `keep` (removed, or superseded by an update) from both places. `keep`
 *  is every install id that may still open a chat. */
export function pruneStoredThreads(keep: Set<string>) {
  const legacy: string[] = [];
  try {
    for (let i = 0; i < localStorage.length; i++) {
      const m = /^even\.agent(chat|session)\.(.+)$/.exec(localStorage.key(i) ?? "");
      if (m && !legacy.includes(m[2])) legacy.push(m[2]);
    }
  } catch {
    /* ignore */
  }
  for (const id of legacy) {
    if (store.has(id)) continue; // a live thread migrates through hydrate()
    if (!keep.has(id)) {
      dropLegacy(id);
      continue;
    }
    const t = legacyThread(id);
    if (!t) continue;
    void saveThreadIfAbsent(id, { ...t, messages: compactForStorage(toMessages(t.messages)) })
      .then(() => dropLegacy(id))
      .catch(() => {});
  }
  void pruneThreads([...new Set([...keep, ...store.keys()])]).catch(() => {});
}

/** The session to resume for the agent a turn is about to run on. An unknown
 * agent (the composer left the choice to the backend and no turn has reported
 * one yet) has no session to resume; the backend replays the thread from its
 * own transcript in that case. */
function sessionFor(s: AgentChatState, agent: string | undefined): string | undefined {
  const key = agent || s.lastAgent;
  if (!key) return s.sessionId || undefined;
  return s.sessions[key] || undefined;
}

const schedule: (f: () => void) => void =
  typeof requestAnimationFrame === "function" ? (f) => void requestAnimationFrame(f) : (f) => void setTimeout(f, 16);

function flush() {
  flushScheduled = false;
  const ids = [...dirty];
  dirty.clear();
  for (const id of ids) installSubs.get(id)?.forEach((f) => f());
}

/** A thread changed: notify its panel on the next frame (bursts coalesce). */
function emit(installId: string) {
  dirty.add(installId);
  if (flushScheduled) return;
  flushScheduled = true;
  schedule(flush);
}

/** Streaming started/ended or the queue changed: notify meta listeners now,
 *  and the thread's own panel too. */
function emitMeta(installId: string) {
  emit(installId);
  metaSubs.forEach((f) => f());
}

function getOrCreate(installId: string): AgentChatState {
  let s = store.get(installId);
  if (!s) {
    s = { messages: [], streaming: false, sessionId: "", sessions: {}, lastAgent: "", queue: [] };
    store.set(installId, s);
    hydrate(installId);
  }
  return s;
}

function ensureStarted() {
  if (started) return;
  started = true;
  void listen<ChatStreamMsg>("even-agent-chat", (ev) => {
    const p = ev.payload;
    const stream = activeStreams.get(p.request_id);
    if (!stream) return;
    const { installId, assistantId } = stream;
    let s = store.get(installId);
    if (!s) return;

    // Every event carries the agent the backend resolved; remember it so a
    // follow-up resumes the right CLI's session store even when the composer
    // sent no explicit agent.
    if (p.agent && p.agent !== s.lastAgent) {
      s = { ...s, lastAgent: p.agent };
      store.set(installId, s);
    }

    if (p.kind === "session" && p.session_id) {
      const key = p.agent || s.lastAgent || "";
      const sessions = { ...s.sessions, [key]: p.session_id };
      s = { ...s, sessionId: p.session_id, sessions };
      store.set(installId, s);
      persist(installId);
      return;
    }

    const idx = s.messages.findIndex((m) => m.id === assistantId);
    if (idx === -1) {
      // The target message is gone (chat cleared mid-stream): keep consuming the
      // stream silently, but still release the streaming state on completion.
      if (p.kind === "done" || p.kind === "error") {
        activeStreams.delete(p.request_id);
        store.set(installId, { ...s, streaming: false });
        emitMeta(installId); // subscribers (sidebar dot, tab strip) must see the stream end
        maybeDispatchQueued(installId);
      }
      return;
    }
    // A tool started before a mid-turn follow-up belongs to the reply above
    // the follow-up: its input and result fill that block, instead of landing
    // as a nameless block in the continued reply (and leaving the earlier one
    // spinning).
    let target = idx;
    if ((p.kind === "tool" || p.kind === "tool_result") && p.toolId) {
      const has = (m: ChatMessage) => m.parts.some((pt) => pt.type === "tool" && pt.tool.id === p.toolId);
      if (!has(s.messages[idx])) {
        // Tool ids are unique: the nearest earlier reply holding it is the one.
        for (let i = idx - 1; i >= 0; i--) {
          if (s.messages[i].role === "assistant" && has(s.messages[i])) {
            target = i;
            break;
          }
        }
      }
    }
    const result = applyStreamEvent(s.messages[target], p);
    const messages = [...s.messages];
    messages[target] = target === idx ? result.message : { ...result.message, pending: false };
    const done = result.done || p.kind === "done" || p.kind === "error";

    store.set(installId, { ...s, messages, streaming: !done });

    if (done) {
      activeStreams.delete(p.request_id);
      persist(installId);
      emitMeta(installId);
      maybeDispatchQueued(installId);
    } else {
      emit(installId);
    }
  });
}

/** The agent + model each thread's running turn started with. A follow-up
 *  steers that turn only while the choice is unchanged; after a switch it
 *  waits and runs as the next turn, on the newly chosen agent/model. */
const turnChoice = new Map<string, { agent: string; model: string }>();
const choiceOf = (o?: SendOpts) => ({ agent: o?.agent ?? "", model: o?.model ?? "" });

export function sendMessage(installId: string, text: string, opts?: SendOpts) {
  ensureStarted();
  const s = getOrCreate(installId);
  const running = turnChoice.get(installId);
  const next = choiceOf(opts);
  const sameChoice = !running || (running.agent === next.agent && running.model === next.model);
  // Mid-turn follow-up: steer the running turn (Claude, Codex and the others
  // take it at their next step without stopping). It waits in the queue for
  // the next turn when the agent cannot be steered or the user switched the
  // agent or model since the turn started.
  if (s.streaming && sameChoice && !opts?.channel?.startsWith("routine")) {
    // Show it at once; then either it steers the running turn or it waits.
    const userId = nextId();
    store.set(installId, {
      ...s,
      messages: [...s.messages, { id: userId, role: "user" as const, parts: [{ type: "text" as const, text }] }],
    });
    persist(installId);
    emitMeta(installId);
    const { installId: agentId, thread } = splitKey(installId);
    let p: Promise<boolean>;
    try {
      p = chatSteer(agentId, text, thread);
    } catch {
      p = Promise.resolve(false);
    }
    void p
      .catch(() => false)
      .then((ok) => (ok ? steered(installId, userId) : queueShown(installId, text, opts)));
    return;
  }
  if (s.streaming) {
    // Mid-run follow-up: show the message in the thread now, deliver it as the
    // next turn the moment the current one finishes.
    const messages = [
      ...s.messages,
      { id: nextId(), role: "user" as const, parts: [{ type: "text" as const, text }] },
    ];
    store.set(installId, { ...s, messages, queue: [...s.queue, { text, opts }] });
    persist(installId);
    emitMeta(installId);
    return;
  }
  dispatch(installId, text, opts, true);
}

/** A follow-up was delivered into the running turn: show it in order, and let
 *  the agent's continued output land in a NEW reply below it (the earlier
 *  reply keeps what was said before the follow-up). */
function steered(installId: string, userId: string) {
  const s = store.get(installId);
  if (!s) return;
  let rid: string | undefined;
  let oldAssistant: string | undefined;
  for (const [r, v] of activeStreams) {
    if (v.installId === installId) {
      rid = r;
      oldAssistant = v.assistantId;
    }
  }
  // The turn ended in between: the bubble is shown and the agent has it.
  if (!s.streaming || !rid) return;
  const assistantId = nextId();
  const messages = s.messages.map((m) => (m.id === oldAssistant ? { ...m, pending: false } : m));
  // The continued reply goes right after the follow-up bubble.
  const at = messages.findIndex((m) => m.id === userId);
  const reply = { id: assistantId, role: "assistant" as const, parts: [], pending: true };
  if (at === -1) messages.push(reply);
  else messages.splice(at + 1, 0, reply);
  activeStreams.set(rid, { installId, assistantId });
  store.set(installId, { ...s, messages });
  persist(installId);
  emitMeta(installId);
}

/** Not steerable: the bubble is already shown; deliver it as the next turn. */
function queueShown(installId: string, text: string, opts?: SendOpts) {
  const s = getOrCreate(installId);
  if (!s.streaming) {
    // The turn ended while we asked: run it now (its bubble already exists).
    dispatch(installId, text, opts, false);
    return;
  }
  store.set(installId, { ...s, queue: [...s.queue, { text, opts }] });
  persist(installId);
  emitMeta(installId);
}

/** Start one agent turn. `addUserBubble` is false for queued follow-ups, whose
 * user message is already in the thread. */
function dispatch(installId: string, text: string, opts: SendOpts | undefined, addUserBubble: boolean) {
  const s = getOrCreate(installId);
  const rid = nextId();
  const assistantId = nextId();
  const messages = [
    ...s.messages,
    ...(addUserBubble
      ? [{ id: nextId(), role: "user" as const, parts: [{ type: "text" as const, text }] }]
      : []),
    { id: assistantId, role: "assistant" as const, parts: [], pending: true },
  ];
  store.set(installId, { ...s, messages, streaming: true });
  activeStreams.set(rid, { installId, assistantId });
  turnChoice.set(installId, choiceOf(opts));
  emitMeta(installId);
  persist(installId);

  const { installId: agentId, thread } = splitKey(installId);
  chatStart(agentId, text, {
    requestId: rid,
    thread,
    cwd: opts?.cwd,
    agent: opts?.agent,
    model: opts?.model,
    channel: opts?.channel,
    // Continue whatever session this thread established with the agent about to
    // run. All three CLIs resume (claude --resume, codex exec resume, opencode
    // --session); restricting this to Claude is what left codex and opencode
    // chats reading every message as a brand-new conversation.
    resumeSession: opts?.resumeSession || sessionFor(getOrCreate(installId), opts?.agent),
  }).catch((e: unknown) => {
    const s2 = store.get(installId);
    if (!s2) return;
    const msgs = s2.messages.map((m) =>
      m.id === assistantId
        ? { ...m, pending: false, error: true, errorText: `Couldn't start the agent: ${String(e)}` }
        : m
    );
    store.set(installId, { ...s2, messages: msgs, streaming: false });
    activeStreams.delete(rid);
    persist(installId);
    emitMeta(installId);
    maybeDispatchQueued(installId);
  });
}

/** If the agent is idle and follow-ups are queued, send the next one. */
function maybeDispatchQueued(installId: string) {
  const s = store.get(installId);
  if (!s || s.streaming || s.queue.length === 0) return;
  const [next, ...rest] = s.queue;
  store.set(installId, { ...s, queue: rest });
  dispatch(installId, next.text, next.opts, false);
}

/** How many follow-ups wait for the current turn to finish. */
export function queuedCount(installId: string): number {
  return store.get(installId)?.queue.length ?? 0;
}

export function clearChat(installId: string) {
  const s = getOrCreate(installId);
  store.set(installId, { ...s, messages: [], streaming: false, sessionId: "", sessions: {} });
  generation.set(installId, (generation.get(installId) ?? 0) + 1);
  pendingSaves.delete(installId);
  ready.add(installId);
  dropLegacy(installId);
  void deleteThread(installId).catch(() => {});
  // The backend replays its own transcript into a fresh turn, so clearing the
  // panel has to close that thread too — otherwise the agent still remembers a
  // conversation the user just wiped. The transcript is kept for the History tab.
  const { installId: agentId, thread } = splitKey(installId);
  void chatReset(agentId, thread).catch(() => {});
  bumpThreads();
  emitMeta(installId);
}

/** Listen for streaming starts/ends and queue changes across all threads (not
 *  for individual stream events; use useAgentChat for a thread's content). */
export function subscribe(fn: () => void): () => void {
  ensureStarted();
  metaSubs.add(fn);
  return () => void metaSubs.delete(fn);
}

/** Listen for changes to ONE thread, coalesced to at most once per frame. */
export function subscribeInstall(installId: string, fn: () => void): () => void {
  ensureStarted();
  let set = installSubs.get(installId);
  if (!set) installSubs.set(installId, (set = new Set()));
  set.add(fn);
  return () => {
    set.delete(fn);
    if (!set.size) installSubs.delete(installId);
  };
}

/** Re-render on streaming starts/ends anywhere (tab-strip activity dots). */
export function useChatMeta(): void {
  const [, force] = useState(0);
  useEffect(() => subscribe(() => force((n) => n + 1)), []);
}

export function getSnapshot(installId: string): AgentChatState {
  return getOrCreate(installId);
}

/** A thread key: is that thread streaming. A bare install id: is ANY of the
 *  agent's threads streaming (the sidebar dot and tab strip mean "busy"). */
export function isStreaming(installId: string): boolean {
  if (installId.includes(SEP)) return store.get(installId)?.streaming ?? false;
  for (const [k, s] of store) if (s.streaming && installOf(k) === installId) return true;
  return false;
}

// ---- which thread each agent's panel shows, and the list of threads ----

const ACTIVE_PREFIX = "even.agentthread.";
const active = new Map<string, string>();
const activeSubs = new Set<() => void>();

export function getActiveThread(installId: string): string {
  let k = active.get(installId);
  if (k === undefined) {
    try {
      k = localStorage.getItem(ACTIVE_PREFIX + installId) || installId;
    } catch {
      k = installId;
    }
    if (installOf(k) !== installId) k = installId;
    active.set(installId, k);
  }
  return k;
}

/** Show another thread. The thread being left keeps running: its stream keeps
 *  writing into the store and its file, the panel just stops drawing it. */
export function setActiveThread(installId: string, key: string) {
  if (installOf(key) !== installId || getActiveThread(installId) === key) return;
  active.set(installId, key);
  try {
    if (key === installId) localStorage.removeItem(ACTIVE_PREFIX + installId);
    else localStorage.setItem(ACTIVE_PREFIX + installId, key);
  } catch {
    /* ignore */
  }
  activeSubs.forEach((f) => f());
  bumpThreads();
}

export function useActiveThread(installId: string): string {
  const [, force] = useState(0);
  useEffect(() => {
    const f = () => force((n) => n + 1);
    activeSubs.add(f);
    return () => void activeSubs.delete(f);
  }, []);
  return installId ? getActiveThread(installId) : "";
}

let threadsVersion = 0;
const threadSubs = new Set<() => void>();
function bumpThreads() {
  threadsVersion++;
  threadSubs.forEach((f) => f());
}

function titleOf(messages: ChatMessage[]): string {
  const first = messages.find((m) => m.role === "user");
  const text = first
    ? first.parts
        .map((p) => (p.type === "text" ? p.text : ""))
        .join(" ")
        .split("[Attached files]")[0]
        .replace(/\s+/g, " ")
        .trim()
    : "";
  return text.length > 60 ? `${text.slice(0, 60)}…` : text;
}

/** The agent's threads, newest first: every one on disk, plus any live in
 *  memory that has not been written yet, plus the one on screen. */
export function useThreadList(installId: string): ThreadInfo[] {
  const [disk, setDisk] = useState<ThreadInfo[]>([]);
  const [version, setVersion] = useState(threadsVersion);
  useEffect(() => {
    const f = () => setVersion(threadsVersion);
    threadSubs.add(f);
    metaSubs.add(f);
    return () => {
      threadSubs.delete(f);
      metaSubs.delete(f);
    };
  }, []);
  useEffect(() => {
    if (!installId) return;
    let live = true;
    const t = setTimeout(() => {
      void listThreads(installId)
        .then((l) => live && setDisk(l))
        .catch(() => {});
    }, 150);
    return () => {
      live = false;
      clearTimeout(t);
    };
  }, [installId, version]);
  const byKey = new Map(disk.map((t) => [t.key, t]));
  for (const [k, s] of store) {
    if (installOf(k) !== installId || !s.messages.length) continue;
    const prev = byKey.get(k);
    byKey.set(k, {
      key: k,
      title: titleOf(s.messages) || prev?.title || "",
      updated_ms: s.streaming ? Date.now() : (prev?.updated_ms ?? Date.now()),
      messages: s.messages.length,
    });
  }
  const shown = installId ? getActiveThread(installId) : "";
  if (shown && !byKey.has(shown)) byKey.set(shown, { key: shown, title: "", updated_ms: Date.now(), messages: 0 });
  return [...byKey.values()].sort((a, b) => b.updated_ms - a.updated_ms);
}

/** Start a fresh thread and show it. The current one keeps running. */
export function startThread(installId: string): string {
  const key = newThreadKey(installId);
  setActiveThread(installId, key);
  return key;
}

/** Delete a thread: its messages, its file, and (for the backend) its memory.
 *  A streaming thread cannot be deleted. Shows the newest remaining thread if
 *  it was on screen. */
export function deleteChatThread(key: string, remaining: ThreadInfo[]) {
  if (store.get(key)?.streaming) return;
  clearChat(key);
  store.delete(key);
  ready.delete(key);
  const installId = installOf(key);
  if (getActiveThread(installId) === key) {
    const next = remaining.find((t) => t.key !== key)?.key ?? installId;
    setActiveThread(installId, next);
  }
  bumpThreads();
}

export function useAgentChat(installId: string): AgentChatState {
  const [, force] = useState(0);
  useEffect(() => subscribeInstall(installId, () => force((n) => n + 1)), [installId]);
  return getOrCreate(installId);
}
