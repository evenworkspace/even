import { listen } from "@tauri-apps/api/event";
import { startTransition, useEffect, useState } from "react";
import {
  applyStreamEvent,
  compactForStorage,
  migrateMessage,
  nextId,
  withAttachments,
  partsText,
  type ChatMessage,
  type ChatNotice,
  type PersistedMessage,
} from "@/lib/agentChat";
import {
  chatBgTasks,
  chatCancel,
  chatCompact,
  chatInterrupted,
  chatLive,
  chatNotify,
  chatReset,
  chatStart,
  chatSteer,
  chatStop,
  type BgTask,
  type BgTaskEnd,
  type ChatStreamMsg,
  type InterruptedRun,
  type LiveRun,
} from "@/lib/agentPackages";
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
import { EA_ID } from "@/lib/eaId";
import { plainError } from "@/lib/plainError";

export type SendOpts = {
  cwd?: string;
  agent?: string;
  model?: string;
  resumeSession?: string;
  channel?: string;
  /** File paths to attach: listed for the agent, images also sent inline. */
  attachments?: string[];
  /** The routine this turn runs (the assistant): one run per routine at a time. */
  routineId?: string;
  /** The interrupted run this turn picks up after a restart. */
  inflight?: string[];
};

/** A turn from the user (not a routine, heartbeat or agent update). */
export function isUserTurn(opts?: SendOpts): boolean {
  const ch = opts?.channel ?? "";
  return !(ch.startsWith("routine") || ch === "agent");
}

type Queued = { text: string; opts?: SendOpts };

// ---- a copy of another window's store ----

/** The window that owns the threads, seen from one that only shows them (the
 *  assistant in its own window; see chatMirror.ts). What the user does goes
 *  there; nothing here starts a turn, reads the stream or writes a file. */
export type RemoteChat = {
  send: (key: string, text: string, opts?: SendOpts) => void;
  clear: (key: string) => void;
  cancelQueued: (key: string) => void;
  /** The user pressed Stop while these replies were running. */
  stop: (key: string, requestIds: string[]) => void;
  /** Send, or drop, what a stop put on hold. */
  resolveHeld: (key: string, send: boolean) => void;
  compact: (key: string) => void;
  /** Read a thread's file, so it is sent over. */
  load: (key: string) => void;
  /** This window shows another thread now. */
  show: (key: string) => void;
  remove: (key: string) => void;
  rename: (key: string, title: string) => void;
  /** The threads on this window's screen while it has focus. */
  watching: (keys: string[]) => void;
};
let remote: RemoteChat | null = null;

/** Make this store a copy. Returns how the copy is written (undefined: the
 *  thread is gone). */
export function attachRemoteChat(r: RemoteChat): (key: string, s: AgentChatState | undefined) => void {
  remote = r;
  return (key, s) => {
    const had = store.get(key);
    if (s) {
      store.set(key, s);
      ready.add(key);
    } else {
      store.delete(key);
      gone.add(key);
      ready.delete(key);
      hydrating.delete(key);
    }
    if (!s || !had || had.title !== s.title || had.messages.length !== s.messages.length) bumpThreads();
    emitMeta(key);
  };
}

// Told of every change to any thread, as it happens (`now`: a turn started or
// ended, not just more of a reply).
const changeSubs = new Set<(key: string, now: boolean) => void>();
export function onThreadChange(fn: (key: string, now: boolean) => void): () => void {
  changeSubs.add(fn);
  return () => void changeSubs.delete(fn);
}

/** The keys of every loaded thread. */
export const storeKeys = (): string[] => [...store.keys()];

/** Short names for the routines and agent updates waiting in a queue. */
export function waitingLabels(queue: Queued[]): string[] {
  return queue
    .filter((q) => !isUserTurn(q.opts))
    .map((q) => {
      const m = /^\[(?:Routine|Agent update): ([^\]]+)\]/.exec(q.text);
      const t = (m ? m[1] : q.text).replace(/\s+/g, " ").trim();
      return t.length > 48 ? `${t.slice(0, 48)}…` : t;
    });
}

/** Add a turn to a thread's queue: the user's messages go ahead of waiting
 *  routines and agent updates; a routine already waiting is not queued twice. */
export function enqueue(queue: Queued[], item: Queued): Queued[] {
  const rid = item.opts?.routineId;
  if (rid && queue.some((q) => q.opts?.routineId === rid)) return queue;
  if (!isUserTurn(item.opts)) return [...queue, item];
  const at = queue.findIndex((q) => !isUserTurn(q.opts));
  return at === -1 ? [...queue, item] : [...queue.slice(0, at), item, ...queue.slice(at)];
}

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
  /** Mid-run follow-ups and routines: sent while streaming, delivered as the
   *  next turn(s), the user's first. Saved with the thread, so a restart
   *  still delivers them. */
  queue: { text: string; opts?: SendOpts }[];
  /** The user's waiting messages when they pressed Stop. They may no longer
   *  want them, so these stay here until the user sends or drops them. */
  held?: { text: string; opts?: SendOpts }[];
  /** Background tasks running in the thread's agent process now (they outlive
   *  the turn that started them). Kept in memory only: the backend is asked
   *  again on start, so a reload shows them and a restart (the tasks are gone
   *  with the process) does not. */
  bgTasks: BgTask[];
  /** Something arrived (a background task ended) while the thread was not on
   *  screen; cleared when it is shown. */
  unread: boolean;
  /** The thread's name, and how many messages the user had sent when it was
   *  written (-1: the user typed it). Absent: the first message is its name. */
  title?: string;
  titleAt?: number;
};

const store = new Map<string, AgentChatState>();
// request_id -> which install the stream belongs to AND which assistant message
// it writes into. The message is addressed BY ID: `applyStreamEvent` clears the
// `pending` flag on the first delta/tool event, so scanning for a pending
// message finds nothing from the second event on and the whole stream would be
// silently dropped (the "agent freezes mid-run" bug).
// `got` marks that the stream produced anything at all, so a turn that ends
// with nothing to show says so instead of leaving an empty reply.
// `adopted` marks a turn the backend began on its own (a background task's
// report), not one a message of ours asked for.
// `report` marks the turn the CLI runs about a background task that just ended
// while the user was elsewhere: when it is done, a notification says so.
const activeStreams = new Map<
  string,
  { installId: string; assistantId: string; got?: boolean; adopted?: boolean; report?: BgTaskEnd }
>();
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
// The stream listener's registration. A turn is only started once it is in
// place, or a fast first event could arrive before anyone listens.
let listening: Promise<unknown> = Promise.resolve();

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
  return (arr as PersistedMessage[]).filter((m) => m && (!m.pending || m.rid)).map(migrateMessage);
}

// A thread is created empty the moment a panel asks for it, then filled from
// disk. `ready` marks threads whose file has been read: nothing is written
// before that, or an empty panel could overwrite a long thread on disk.
// `generation` bumps on Clear so a read still in flight cannot bring the
// cleared thread back.
const ready = new Set<string>();
const hydrating = new Set<string>();
const generation = new Map<string, number>();
// Threads deleted in this session: late news of their last process must not
// bring them back.
const gone = new Set<string>();

function hydrate(installId: string) {
  if (ready.has(installId) || hydrating.has(installId)) return;
  hydrating.add(installId);
  if (remote) return remote.load(installId);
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
        // Turns that were waiting when Even quit are still owed an answer.
        let queue = s.queue;
        for (const q of file?.queue ?? []) queue = enqueue(queue, q as Queued);
        store.set(installId, {
          ...s,
          messages,
          queue,
          sessions: { ...source.sessions, ...s.sessions },
          ...(file?.held?.length ? { held: [...(file.held as Queued[]), ...(s.held ?? [])] } : {}),
          ...(file?.title && !s.title ? { title: file.title, titleAt: file.titleAt } : {}),
        });
      }
      ready.add(installId);
      // Also when there was nothing to read: who waits for the thread knows now.
      if (source) emitMeta(installId);
      else {
        changeSubs.forEach((f) => f(installId, true));
        markDirty(installId);
      }
      if (file?.queue?.length) {
        // A waiting user message goes before a restart's pickup turn.
        // Not before a reply that was running when the window reloaded is back.
        void restored.then(() => setTimeout(() => maybeDispatchQueued(installId), 0));
      }
      void restored.then(() => settleOrphans(installId));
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
    void saveThread(id, {
      v: 1,
      messages: compactForStorage(s.messages),
      sessions: s.sessions,
      ...(s.queue.length ? { queue: s.queue.map(({ text, opts }) => ({ text, opts: savedOpts(opts) })) } : {}),
      ...(s.held?.length ? { held: s.held.map(({ text, opts }) => ({ text, opts: savedOpts(opts) })) } : {}),
      ...(s.title ? { title: s.title, titleAt: s.titleAt } : {}),
    })
      .then(bumpThreads)
      .catch(() => {});
  }
}

/** What of a queued turn's options is worth keeping across a restart. */
function savedOpts(opts?: SendOpts): SendOpts | undefined {
  if (!opts) return undefined;
  const { inflight: _drop, ...rest } = opts;
  return rest;
}

function persist(installId: string) {
  if (remote) return;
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
  void pruneThreads([...new Set([...keep, EA_ID, ...store.keys()])]).catch(() => {});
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
  for (const w of threadWatchers) if (ids.some(w.match)) w.fn();
}

// Listeners for a family of threads (an assistant's background routine runs),
// coalesced per frame like a single thread's.
const threadWatchers = new Set<{ match: (key: string) => boolean; fn: () => void }>();

/** Listen for changes to every thread whose key `match`es (per frame). */
export function subscribeThreads(match: (key: string) => boolean, fn: () => void): () => void {
  ensureStarted();
  const w = { match, fn };
  threadWatchers.add(w);
  return () => void threadWatchers.delete(w);
}

/** A thread changed: notify its panel on the next frame (bursts coalesce). */
function emit(installId: string) {
  changeSubs.forEach((f) => f(installId, false));
  markDirty(installId);
}

function markDirty(installId: string) {
  dirty.add(installId);
  if (flushScheduled) return;
  flushScheduled = true;
  schedule(flush);
}

/** Streaming started/ended or the queue changed: notify meta listeners now,
 *  and the thread's own panel too. */
function emitMeta(installId: string) {
  changeSubs.forEach((f) => f(installId, true));
  markDirty(installId);
  metaSubs.forEach((f) => f());
}

function getOrCreate(installId: string): AgentChatState {
  let s = store.get(installId);
  if (!s) {
    s = {
      messages: [],
      streaming: false,
      sessionId: "",
      sessions: {},
      lastAgent: "",
      queue: [],
      bgTasks: [],
      unread: unreadKeys().has(installId),
    };
    store.set(installId, s);
    hydrate(installId);
  }
  return s;
}

/** The backend began a reply nobody is waiting on (a background task
 *  finished, or a follow-up landed just after the turn ended): open a reply
 *  for it so its answer shows instead of being dropped. */
function adopt(p: ChatStreamMsg) {
  if (!p.install_id || activeStreams.has(p.request_id)) return;
  const installId = threadKey(p.install_id, p.thread || undefined);
  if (gone.has(installId)) return;
  const s = getOrCreate(installId);
  // Replies a request of ours is still waiting on. A message sent just as a
  // background task finished crosses this adopted turn: its reply and its
  // stream stay its own (the backend hands the turn over to it next), and the
  // adopted reply goes above that message.
  const owned = new Set<string>();
  for (const v of activeStreams.values()) if (v.installId === installId) owned.add(v.assistantId);
  const firstOwned = s.messages.findIndex((m) => owned.has(m.id));
  // A reply the thread is still waiting on with no stream (empty, or a
  // steered follow-up's reply) takes it; otherwise a new one is opened.
  const last = s.messages[s.messages.length - 1];
  let messages = s.messages;
  let assistantId: string;
  if (
    firstOwned === -1 &&
    last &&
    last.role === "assistant" &&
    !last.notice &&
    !last.error &&
    last.parts.length === 0 &&
    !last.reasoning
  ) {
    assistantId = last.id;
    messages = [...s.messages.slice(0, -1), { ...last, pending: true, rid: p.request_id }];
  } else {
    assistantId = nextId();
    const reply = { id: assistantId, role: "assistant" as const, parts: [], pending: true, rid: p.request_id };
    let at = s.messages.length;
    if (firstOwned !== -1) {
      at = firstOwned;
      while (at > 0 && s.messages[at - 1].role === "user" && !s.messages[at - 1].routineRun) at--;
    }
    messages = [...s.messages.slice(0, at), reply, ...s.messages.slice(at)];
  }
  // Earlier adopted turns of this thread have ended (the backend runs one turn
  // at a time); a request of ours that is still waiting is kept.
  for (const [rid, v] of activeStreams) if (v.installId === installId && v.adopted) activeStreams.delete(rid);
  // The report of a background task that just ended: its first line is what
  // the notification says, once it is written.
  const report = awaitingReport.get(installId);
  if (report) {
    awaitingReport.delete(installId);
    clearTimeout(report.timer);
  }
  activeStreams.set(p.request_id, { installId, assistantId, adopted: true, report: report?.end });
  store.set(installId, { ...s, messages, streaming: true });
  emitMeta(installId);
}

/** Close a finished reply: one that got nothing at all says so (the user must
 *  never be left looking at silence); an empty reply that later messages
 *  superseded (a follow-up took over the turn) is dropped. */
function settleReply(messages: ChatMessage[], idx: number, got: boolean, handedOver = false): ChatMessage[] {
  const m = messages[idx];
  if (!m || m.error || m.parts.length > 0 || m.reasoning) return messages;
  // A routine run's marker is not a message to this turn: it never supersedes it.
  const superseded = handedOver || messages.slice(idx + 1).some((x) => x.role === "user" && !x.routineRun);
  if (got || superseded) return messages.filter((_, i) => i !== idx);
  const out = [...messages];
  out[idx] = {
    ...m,
    pending: false,
    error: true,
    errorText: "No reply came back from the agent. Try sending it again.",
  };
  return out;
}

function ensureStarted() {
  if (started) return;
  started = true;
  watchWindowFocus();
  if (remote) return;
  listening = listen<ChatStreamMsg>("even-agent-chat", (ev) => {
    const p = ev.payload;
    // A reply that was running when this window reloaded: its record is on its
    // way, and these go on from it.
    if (restoring && p.kind !== "adopt" && p.kind !== "bg_tasks" && p.kind !== "bg_done" && !activeStreams.has(p.request_id)) {
      early.set(p.request_id, [...(early.get(p.request_id) ?? []), p]);
      return;
    }
    onStream(p);
  });
  // Replies running (or finished) while this window reloaded.
  void listening
    .then(() => chatLive())
    .then((runs) => Promise.all((runs ?? []).map(restoreRun)))
    .catch(() => {})
    .then(() => {
      restoring = false;
      early.clear();
      resolveRestored();
    });
  // What was in flight when Even last quit: picked up (or said why not), once.
  void listening
    .then(() => chatInterrupted())
    .then((list) => Promise.all((list ?? []).map(resumeInterrupted)))
    .catch(() => {})
    .then(() => resolveInterrupted());
  // Tasks already running (the UI reloaded while the backend kept going).
  // After an Even restart the backend has none, so nothing stale shows.
  void listening
    .then(() => chatBgTasks())
    .then((list) => {
      for (const t of list ?? []) {
        const key = threadKey(t.install_id, t.thread || undefined);
        if (!(store.get(key)?.bgTasks.length)) setBgTasks(key, t.tasks);
      }
    })
    .catch(() => {});
}

// ---- a window that reloads mid-answer ----

let restoring = true;
/** Events of replies not restored yet, in order. */
const early = new Map<string, ChatStreamMsg[]>();
let resolveRestored: () => void = () => {};
const restored = new Promise<void>((r) => (resolveRestored = r));

/** Rebuild one reply from its record and let its stream go on into it. */
async function restoreRun(r: LiveRun) {
  if (activeStreams.has(r.requestId)) return;
  const key = threadKey(r.installId, r.thread || undefined);
  const gen = generation.get(key) ?? 0;
  await whenReady(key, gen);
  const s = store.get(key);
  if (!s || (generation.get(key) ?? 0) !== gen || activeStreams.has(r.requestId)) return;
  const at = s.messages.findIndex((m) => m.rid === r.requestId);
  // It ended before the reload, and this window had it all.
  if (at === -1 && r.done) return;
  const old = s.messages[at];
  const reply: ChatMessage = {
    id: old?.id ?? nextId(),
    role: "assistant",
    ...(old?.ts ? { ts: old.ts } : {}),
    parts: [],
    pending: true,
    rid: r.requestId,
  };
  const messages = at === -1 ? [...s.messages, reply] : s.messages.map((m, i) => (i === at ? reply : m));
  activeStreams.set(r.requestId, { installId: key, assistantId: reply.id, adopted: r.adopted });
  store.set(key, { ...s, messages, streaming: true });
  emitMeta(key);
  for (const e of r.events) onStream(e);
  for (const e of early.get(r.requestId) ?? []) if ((e.seq ?? Infinity) > r.seq) onStream(e);
  early.delete(r.requestId);
}

/** Replies saved mid-answer that nothing writes into any more (Even itself
 *  restarted): what arrived stays, an empty one goes. */
function settleOrphans(key: string) {
  const s = store.get(key);
  if (!s?.messages.some((m) => m.rid && !activeStreams.has(m.rid))) return;
  const messages = s.messages.flatMap((m) => {
    if (!m.rid || activeStreams.has(m.rid)) return [m];
    if (!m.parts.length && !m.reasoning) return [];
    const { rid: _rid, pending: _pending, ...rest } = m;
    return [rest];
  });
  store.set(key, { ...s, messages });
  persist(key);
  emitMeta(key);
}

/** One event of a reply's stream. */
function onStream(p: ChatStreamMsg) {
  if (p.kind === "adopt") {
    adopt(p);
    return;
  }
  if (p.kind === "bg_tasks") {
    if (p.install_id) setBgTasks(threadKey(p.install_id, p.thread || undefined), p.tasks ?? []);
    return;
  }
  if (p.kind === "bg_done") {
    if (p.install_id && p.task) taskEnded(threadKey(p.install_id, p.thread || undefined), p.task);
    return;
  }
  const stream = activeStreams.get(p.request_id);
  if (!stream) return;
  const { installId, assistantId } = stream;
  let s = store.get(installId);
  if (!s) return;
  if (p.kind !== "session" && p.kind !== "done") stream.got = true;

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
      const live = [...activeStreams.values()].some((v) => v.installId === installId);
      store.set(installId, { ...s, streaming: live });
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
  let messages = [...s.messages];
  messages[target] = target === idx ? result.message : { ...result.message, pending: false };
  const done = result.done || p.kind === "done" || p.kind === "error";
  // "handover": another message joined the running turn and its output now
  // goes to that request, so this reply ends where it is.
  // An adopted turn (a background task's report) that said nothing is
  // dropped quietly: nobody asked for it.
  // "skipped": the backend dropped the turn (its routine was already
  // running, or the user stopped the thread before it started).
  const skipped = p.kind === "done" && p.text === "skipped";
  // The user pressed Stop: not a failure, and said where it happened.
  const stopped = p.kind === "done" && p.text === "stopped";
  if (done) {
    const { rid: _rid, ...ended } = messages[idx];
    messages[idx] = ended;
  }
  if (done)
    messages = settleReply(
      messages,
      idx,
      !!stream.got,
      (p.kind === "done" && p.text === "handover") || skipped || stopped || (!!stream.adopted && p.kind === "done"),
    );
  if (skipped) messages = [...messages, skipNotice()];
  if (stopped) messages = [...messages, stopNotice(s.held?.length ?? 0)];
  if (done) activeStreams.delete(p.request_id);
  if (done && stream.report) {
    const reply = messages.find((m) => m.id === assistantId);
    notifyEnded(installId, stream.report, reply && !reply.error ? partsText(reply.parts) : "");
  }
  // Another request of this thread can still be live (a message that
  // crossed an adopted turn): the thread streams until all are done.
  const live = done ? [...activeStreams.values()].some((v) => v.installId === installId) : true;

  store.set(installId, { ...s, messages, streaming: live });

  if (done) {
    persist(installId);
    emitMeta(installId);
    maybeDispatchQueued(installId);
  } else {
    emit(installId);
  }
}

// ---- restarts: picking interrupted work back up ----

let resolveInterrupted: () => void = () => {};
const interrupted = new Promise<void>((r) => (resolveInterrupted = r));

/** Resolves once what the last quit interrupted has been picked up (or
 *  declined) and queued on its threads. Starts the store if needed. */
export function interruptedChecked(): Promise<void> {
  ensureStarted();
  return interrupted;
}

function noticeLine(notice: ChatMessage["notice"], text: string): ChatMessage {
  return { id: nextId(), role: "assistant", ts: Date.now(), parts: [{ type: "text", text }], notice };
}

function skipNotice(): ChatMessage {
  const text = "Skipped, the same run was already going.";
  return noticeLine({ kind: "skip", status: "skipped", description: "", summary: text }, text);
}

function stopNotice(held: number): ChatMessage {
  const text =
    held === 0
      ? "You stopped this reply."
      : `You stopped this reply. ${held === 1 ? "Your next message is" : `Your next ${held} messages are`} on hold.`;
  return noticeLine({ kind: "stop", status: "stopped", description: "", summary: "" }, text);
}

/** A restart's pickup turn: behind the user's messages, ahead of other
 *  background runs. */
function enqueueResume(queue: Queued[], item: Queued): Queued[] {
  const at = queue.findIndex((q) => !isUserTurn(q.opts));
  if (at === -1) return [...queue, item];
  return [...queue.slice(0, at), item, ...queue.slice(at)];
}

/** Resolves once the thread file has been read, or the thread was cleared. */
function whenReady(key: string, gen: number): Promise<void> {
  getOrCreate(key);
  return new Promise((resolve) => {
    const tick = () => {
      if ((generation.get(key) ?? 0) !== gen || ready.has(key)) resolve();
      else setTimeout(tick, 0);
    };
    tick();
  });
}

/** One thread's work that Even's last quit interrupted: a line in the chat,
 *  then (for "resume") a turn on the thread's session that picks it up. The
 *  turn's prompt is Even's, not the user's, so it gets no user bubble. A
 *  user message that was already waiting goes first. */
export function resumeInterrupted(r: InterruptedRun): Promise<void> {
  const key = threadKey(r.installId, r.thread || undefined);
  const s = getOrCreate(key);
  const gen = generation.get(key) ?? 0;
  const resumed = r.action === "resume";
  const line = noticeLine(
    { kind: "resume", status: resumed ? "resumed" : "not_resumed", description: "", summary: r.notice },
    r.notice,
  );
  store.set(key, { ...s, messages: [...s.messages, line] });
  persist(key);
  emitMeta(key);
  if (!resumed || !r.prompt) return Promise.resolve();
  const opts: SendOpts = {
    agent: r.agent || undefined,
    model: r.model || undefined,
    cwd: r.cwd || undefined,
    channel: r.channel || "routine",
    resumeSession: r.sessionId || undefined,
    routineId: r.routineId || undefined,
    inflight: r.inflight,
  };
  return whenReady(key, gen).then(() => {
    if ((generation.get(key) ?? 0) !== gen) return;
    const cur = store.get(key);
    if (!cur) return;
    store.set(key, { ...cur, queue: enqueueResume(cur.queue, { text: r.prompt, opts }) });
    persist(key);
    emitMeta(key);
    maybeDispatchQueued(key);
  });
}

/** The user stopped a thread's reply: the routines and agent updates waiting
 *  behind it (here and in the backend) are dropped, so none starts the moment
 *  it stops. The user's own waiting messages still go. */
export function cancelQueued(key: string) {
  if (remote) return remote.cancelQueued(key);
  const s = store.get(key);
  if (s?.queue.some((q) => !isUserTurn(q.opts))) {
    store.set(key, { ...s, queue: s.queue.filter((q) => isUserTurn(q.opts)) });
    persist(key);
    emitMeta(key);
  }
  const { installId, thread } = splitKey(key);
  void Promise.resolve()
    .then(() => chatCancel(installId, thread))
    .catch(() => {});
}

// ---- background tasks: the running indicator and the "finished" signal ----

function setBgTasks(key: string, tasks: BgTask[]) {
  if (gone.has(key)) return;
  const s = getOrCreate(key);
  store.set(key, { ...s, bgTasks: tasks });
  emitMeta(key);
}

/** Notifications wait for the report the CLI writes about the task (its first
 *  line is the body); if none comes, the task's own description is used. */
const REPORT_WAIT_MS = 90_000;
const awaitingReport = new Map<string, { end: BgTaskEnd; timer: ReturnType<typeof setTimeout> }>();

function fmtDuration(ms?: number | null): string {
  if (ms == null || !(ms >= 0)) return "";
  const t = Math.round(ms / 1000);
  const h = Math.floor(t / 3600);
  const m = Math.floor((t % 3600) / 60);
  const sec = t % 60;
  if (h) return `${h}h ${String(m).padStart(2, "0")}m`;
  if (m) return `${m}m ${String(sec).padStart(2, "0")}s`;
  return `${sec}s`;
}
export { fmtDuration as formatElapsed };

/** "finished" | "failed" | "stopped", from the CLI's status word. */
export function taskOutcome(status: string): "finished" | "failed" | "stopped" {
  const st = status.toLowerCase();
  if (st === "failed" || st === "error") return "failed";
  if (st === "stopped" || st === "killed" || st === "cancelled" || st === "canceled") return "stopped";
  return "finished";
}

/** The system line's text: "Background task finished: <what> · 3m 02s". */
export function taskEndLine(end: BgTaskEnd): string {
  const outcome = taskOutcome(end.status);
  const what = end.description || end.summary || "a task";
  const dur = fmtDuration(end.duration_ms);
  // A stop or failure says why, when the CLI gave a reason beyond the name.
  const why = outcome !== "finished" && end.summary && end.summary !== what ? ` (${end.summary})` : "";
  return `Background task ${outcome}: ${what}${why}${dur ? ` · ${dur}` : ""}`;
}

/** A system line not tied to any turn (the overnight memory tidy), at the
 *  end of the thread; unread when nobody is looking. */
export function postNotice(key: string, text: string, notice: ChatNotice) {
  const s = getOrCreate(key);
  const line: ChatMessage = { id: nextId(), role: "assistant", ts: Date.now(), parts: [{ type: "text", text }], notice };
  const away = !isWatched(key);
  store.set(key, { ...s, messages: [...s.messages, line], unread: s.unread || away });
  if (away) setUnreadKey(key, true);
  persist(key);
  emitMeta(key);
}

/** A background task ended: a system line in the thread, right where its
 *  report will go; unread and a notification when nobody is looking. */
function taskEnded(key: string, end: BgTaskEnd) {
  if (gone.has(key)) return;
  const s = getOrCreate(key);
  const text = taskEndLine(end);
  const line: ChatMessage = {
    id: nextId(),
    role: "assistant",
    parts: [{ type: "text", text }],
    notice: {
      kind: "task",
      status: taskOutcome(end.status),
      description: end.description,
      summary: end.summary,
      durationMs: end.duration_ms ?? undefined,
    },
  };
  // Like an adopted reply, it goes above a message of ours still waiting for
  // its answer, so the report (adopted next) follows right under it.
  const owned = new Set<string>();
  for (const v of activeStreams.values()) if (v.installId === key && !v.adopted) owned.add(v.assistantId);
  const firstOwned = s.messages.findIndex((m) => owned.has(m.id));
  let at = s.messages.length;
  if (firstOwned !== -1) {
    at = firstOwned;
    while (at > 0 && s.messages[at - 1].role === "user" && !s.messages[at - 1].routineRun) at--;
  }
  const messages = [...s.messages.slice(0, at), line, ...s.messages.slice(at)];
  const bgTasks = s.bgTasks.filter((t) => t.id !== end.id);
  const away = !isWatched(key);
  store.set(key, { ...s, messages, bgTasks, unread: s.unread || away });
  if (away) setUnreadKey(key, true);
  persist(key);
  emitMeta(key);
  if (!away) return;
  // A turn of ours is running: the CLI folds the news into it rather than
  // writing a report of its own, so say it now.
  if (owned.size > 0) {
    notifyEnded(key, end, "");
    return;
  }
  const prev = awaitingReport.get(key);
  if (prev) {
    // Two tasks ended back to back: the first one is told about now.
    clearTimeout(prev.timer);
    notifyEnded(key, prev.end, "");
  }
  const timer = setTimeout(() => {
    awaitingReport.delete(key);
    notifyEnded(key, end, "");
  }, REPORT_WAIT_MS);
  awaitingReport.set(key, { end, timer });
}

function notifyEnded(key: string, end: BgTaskEnd, report: string) {
  if (isWatched(key)) return; // they came back meanwhile
  const first = report
    .split("\n")
    .map((l) => l.replace(/^[#>*\-\s]+/, "").trim())
    .find(Boolean);
  const body = (first || taskEndLine(end)).slice(0, 300);
  void Promise.resolve()
    .then(() => chatNotify(installOf(key), body))
    .catch(() => {});
}

// Which threads are on screen. A surface showing a thread registers it with
// useWatchThread; a thread counts as watched only while Even's window is
// focused too.
const viewing = new Map<string, number>();
let focusWatched = false;

function windowFocused(): boolean {
  if (typeof document === "undefined") return true;
  return document.visibilityState !== "hidden" && (typeof document.hasFocus !== "function" || document.hasFocus());
}

export function isWatched(key: string): boolean {
  return remoteWatching.has(key) || ((viewing.get(key) ?? 0) > 0 && windowFocused());
}

// The threads on screen in the assistant's own window, while that has focus.
let remoteWatching = new Set<string>();
export function setRemoteWatching(keys: string[]) {
  remoteWatching = new Set(keys);
  for (const k of remoteWatching) markRead(k);
}

/** A copy's window: tell the owner what the user is looking at. */
function tellWatching() {
  remote?.watching(windowFocused() ? [...viewing.keys()] : []);
}

function watchWindowFocus() {
  if (focusWatched || typeof window === "undefined") return;
  focusWatched = true;
  const seen = () => {
    if (remote) return tellWatching();
    for (const k of viewing.keys()) markRead(k);
  };
  window.addEventListener("focus", seen);
  if (remote) window.addEventListener("blur", seen);
  if (typeof document !== "undefined") document.addEventListener("visibilitychange", seen);
}

/** The thread is on screen and Even is focused: it is read. */
export function markRead(key: string) {
  if (remote || !isWatched(key)) return;
  const s = store.get(key);
  if (s?.unread) {
    store.set(key, { ...s, unread: false });
    emitMeta(key);
  }
  setUnreadKey(key, false);
}

/** Register a thread as on screen; the returned function unregisters it. */
export function watchThread(key: string): () => void {
  ensureStarted();
  viewing.set(key, (viewing.get(key) ?? 0) + 1);
  if (remote) tellWatching();
  markRead(key);
  return () => {
    const n = (viewing.get(key) ?? 1) - 1;
    if (n > 0) viewing.set(key, n);
    else viewing.delete(key);
    if (remote) tellWatching();
  };
}

export function useWatchThread(key: string, shown = true) {
  useEffect(() => (key && shown ? watchThread(key) : undefined), [key, shown]);
}

// Unread threads survive a restart (a tiny list in localStorage).
const UNREAD_KEY = "even.agentunread";
let unreadCache: Set<string> | undefined;
function unreadKeys(): Set<string> {
  if (unreadCache) return unreadCache;
  try {
    const raw = JSON.parse(localStorage.getItem(UNREAD_KEY) || "[]") as unknown;
    unreadCache = new Set(Array.isArray(raw) ? raw.filter((x): x is string => typeof x === "string") : []);
  } catch {
    unreadCache = new Set();
  }
  return unreadCache;
}
function setUnreadKey(key: string, on: boolean) {
  const set = unreadKeys();
  if (set.has(key) === on) return;
  if (on) set.add(key);
  else set.delete(key);
  try {
    if (set.size) localStorage.setItem(UNREAD_KEY, JSON.stringify([...set].slice(-200)));
    else localStorage.removeItem(UNREAD_KEY);
  } catch {
    /* ignore */
  }
}

/** The background tasks running in ONE thread (by thread key). */
export function threadBgTasks(key: string): BgTask[] {
  return store.get(key)?.bgTasks ?? [];
}

/** Is ONE thread (by thread key) unread. */
export function threadUnread(key: string): boolean {
  return store.get(key)?.unread ?? unreadKeys().has(key);
}

/** How many background tasks run across all of an agent's threads. */
export function agentBgTaskCount(installId: string): number {
  let n = 0;
  for (const [k, s] of store) if (installOf(k) === installId) n += s.bgTasks.length;
  return n;
}

/** Is any of an agent's threads unread. */
export function agentUnread(installId: string): boolean {
  for (const [k, s] of store) if (s.unread && installOf(k) === installId) return true;
  for (const k of unreadKeys()) if (installOf(k) === installId && !store.has(k)) return true;
  return false;
}

/** The agent + model each thread's running turn started with. A follow-up
 *  steers that turn only while the choice is unchanged; after a switch it
 *  waits and runs as the next turn, on the newly chosen agent/model. */
const turnChoice = new Map<string, { agent: string; model: string }>();
const choiceOf = (o?: SendOpts) => ({ agent: o?.agent ?? "", model: o?.model ?? "" });

export function sendMessage(installId: string, text: string, opts?: SendOpts) {
  if (remote) return remote.send(installId, text, opts);
  ensureStarted();
  const shown = withAttachments(text, opts?.attachments);
  const s = getOrCreate(installId);
  const running = turnChoice.get(installId);
  const next = choiceOf(opts);
  const sameChoice = !running || (running.agent === next.agent && running.model === next.model);
  // Mid-turn follow-up: steer the running turn (Claude, Codex and the others
  // take it at their next step without stopping). It waits in the queue for
  // the next turn when the agent cannot be steered or the user switched the
  // agent or model since the turn started.
  // Only a background task's report is streaming (no request of ours): this is
  // a new message, not a follow-up to that report. Sent as its own turn, it
  // gets its own reply once the report is done (the backend holds it there).
  if (s.streaming && onlyAdopted(installId)) {
    dispatch(installId, text, opts, true);
    return;
  }
  if (s.streaming && sameChoice && isUserTurn(opts)) {
    // Show it at once; then either it steers the running turn or it waits.
    const userId = nextId();
    store.set(installId, {
      ...s,
      messages: [...s.messages, { id: userId, role: "user" as const, ts: Date.now(), parts: [{ type: "text" as const, text: shown }] }],
    });
    persist(installId);
    emitMeta(installId);
    const { installId: agentId, thread } = splitKey(installId);
    let p: Promise<boolean>;
    try {
      p = chatSteer(agentId, text, thread, opts?.attachments);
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
    const rid = opts?.routineId;
    if (rid && s.queue.some((q) => q.opts?.routineId === rid)) return; // already waiting
    const messages = [
      ...s.messages,
      { id: nextId(), role: "user" as const, ts: Date.now(), parts: [{ type: "text" as const, text: shown }] },
    ];
    store.set(installId, { ...s, messages, queue: enqueue(s.queue, { text, opts }) });
    persist(installId);
    emitMeta(installId);
    return;
  }
  dispatch(installId, text, opts, true);
}

/** The thread's live streams are all adopted turns (none of ours). */
function onlyAdopted(installId: string): boolean {
  let any = false;
  for (const v of activeStreams.values()) {
    if (v.installId !== installId) continue;
    if (!v.adopted) return false;
    any = true;
  }
  return any;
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
  const messages = s.messages.map((m) => {
    if (m.id !== oldAssistant) return m;
    const { rid: _rid, ...before } = m;
    return { ...before, pending: false };
  });
  // The continued reply goes right after the follow-up bubble.
  const at = messages.findIndex((m) => m.id === userId);
  const reply = { id: assistantId, role: "assistant" as const, parts: [], pending: true, rid };
  if (at === -1) messages.push(reply);
  else messages.splice(at + 1, 0, reply);
  // The user asked something now: an empty answer must say so.
  activeStreams.set(rid, { ...activeStreams.get(rid), installId, assistantId, adopted: false });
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
  store.set(installId, { ...s, queue: enqueue(s.queue, { text, opts }) });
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
      ? [
          {
            id: nextId(),
            role: "user" as const,
            ts: Date.now(),
            parts: [{ type: "text" as const, text: withAttachments(text, opts?.attachments) }],
          },
        ]
      : []),
    { id: assistantId, role: "assistant" as const, parts: [], pending: true, rid },
  ];
  store.set(installId, { ...s, messages, streaming: true });
  activeStreams.set(rid, { installId, assistantId });
  turnChoice.set(installId, choiceOf(opts));
  emitMeta(installId);
  persist(installId);

  const { installId: agentId, thread } = splitKey(installId);
  const start = () =>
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
      attachments: opts?.attachments,
      routine: opts?.routineId,
      inflight: opts?.inflight,
    });
  // Only once the stream listener is registered, so no early event is lost.
  void listening
    .catch(() => {})
    .then(start)
    .catch((e: unknown) => {
      const s2 = store.get(installId);
      if (!s2) return;
      const msgs = s2.messages.map((m) =>
        m.id === assistantId
          ? { ...m, rid: undefined, pending: false, error: true, errorText: `Couldn't start the agent: ${plainError(e)}` }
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
  if (remote) return remote.clear(installId);
  const s = getOrCreate(installId);
  // Clearing closes the thread's agent process, and its tasks with it.
  store.set(installId, {
    ...s,
    messages: [],
    queue: [],
    held: undefined,
    streaming: false,
    sessionId: "",
    sessions: {},
    bgTasks: [],
    unread: false,
    title: undefined,
    titleAt: undefined,
  });
  setUnreadKey(installId, false);
  const report = awaitingReport.get(installId);
  if (report) clearTimeout(report.timer);
  awaitingReport.delete(installId);
  generation.set(installId, (generation.get(installId) ?? 0) + 1);
  pendingSaves.delete(installId);
  ready.add(installId);
  dropLegacy(installId);
  void deleteThread(installId)
    .catch(() => {})
    .then(bumpThreads);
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
  remote?.show(key);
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
export function bumpThreads() {
  threadsVersion++;
  threadSubs.forEach((f) => f());
}

/** Told when the list of threads changed (one added, renamed, saved, gone). */
export function onThreadsChange(fn: () => void): () => void {
  threadSubs.add(fn);
  return () => void threadSubs.delete(fn);
}

/** What a thread is called until it has a name: how its first message starts. */
export function titleOf(messages: ChatMessage[]): string {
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

/** When the thread's newest message was written. */
function lastTs(messages: ChatMessage[]): number | undefined {
  for (let i = messages.length - 1; i >= 0; i--) if (messages[i].ts) return messages[i].ts;
  return undefined;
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
  return mergeThreads(installId, disk);
}

/** The files' list brought up to date with the threads in memory. */
export function mergeThreads(installId: string, disk: ThreadInfo[]): ThreadInfo[] {
  // The list on disk may be a moment behind a delete.
  const byKey = new Map(disk.filter((t) => !gone.has(t.key)).map((t) => [t.key, t]));
  for (const [k, s] of store) {
    if (installOf(k) !== installId || !s.messages.length) continue;
    const prev = byKey.get(k);
    byKey.set(k, {
      key: k,
      title: s.title || titleOf(s.messages) || prev?.title || "",
      updated_ms: s.streaming ? Date.now() : (lastTs(s.messages) ?? prev?.updated_ms ?? Date.now()),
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
  // A streamed reply re-renders its thread every frame. As a transition, that
  // render yields to typing: a keystroke in the composer is handled first and
  // the reply catches up, instead of the input waiting behind the markdown.
  useEffect(() => subscribeInstall(installId, () => startTransition(() => force((n) => n + 1))), [installId]);
  return getOrCreate(installId);
}

// ---- messages Even writes into a thread itself ----

/** Add a message at the end of a thread (not a turn: nothing is sent). */
export function appendMessage(key: string, m: ChatMessage) {
  const s = getOrCreate(key);
  store.set(key, { ...s, messages: [...s.messages, m] });
  persist(key);
  emitMeta(key);
}

/** Change one message of a thread in place. False when it is not there. */
export function updateMessage(key: string, id: string, f: (m: ChatMessage) => ChatMessage): boolean {
  const s = store.get(key);
  const i = s?.messages.findIndex((m) => m.id === id) ?? -1;
  if (!s || i === -1) return false;
  const messages = [...s.messages];
  messages[i] = f(messages[i]);
  store.set(key, { ...s, messages });
  persist(key);
  emitMeta(key);
  return true;
}

/** Is any thread whose key `match`es streaming (an assistant's routine runs). */
export function threadsStreaming(match: (key: string) => boolean): boolean {
  for (const [k, s] of store) if (s.streaming && match(k)) return true;
  return false;
}

/** A thread's state if it is loaded (never creates or loads one). */
export function peekThread(key: string): AgentChatState | undefined {
  return store.get(key);
}

/** The thread's file has been read (or there was none). */
export function threadReady(key: string): boolean {
  getOrCreate(key);
  return ready.has(key);
}

/** Was this thread deleted. */
export const threadGone = (key: string): boolean => gone.has(key);

/** The user opened this thread somewhere else (the phone): it is read. */
export function readElsewhere(key: string) {
  const s = store.get(key);
  if (!threadUnread(key)) return;
  if (s) store.set(key, { ...s, unread: false });
  setUnreadKey(key, false);
  emitMeta(key);
}

/** Mark a thread unread unless it is on screen. */
export function markUnread(key: string) {
  if (isWatched(key)) return;
  const s = getOrCreate(key);
  if (!s.unread) store.set(key, { ...s, unread: true });
  setUnreadKey(key, true);
  emitMeta(key);
}

/** Close a thread for good: its process, its queue, its file and its state.
 *  For a background run that is over (its transcript is kept elsewhere). */
export function discardThread(key: string) {
  clearChat(key);
  for (const [rid, v] of activeStreams) if (v.installId === key) activeStreams.delete(rid);
  store.delete(key);
  gone.add(key);
  changeSubs.forEach((f) => f(key, true));
  ready.delete(key);
  setUnreadKey(key, false);
  bumpThreads();
}

/** Delete a thread the user is done with, running or not. Whoever shows it is
 *  sent to the agent's original thread. */
export function removeThread(key: string) {
  const { installId } = splitKey(key);
  if (key === installId) return;
  if (getActiveThread(installId) === key) setActiveThread(installId, installId);
  if (remote) return remote.remove(key);
  const s = store.get(key);
  if (s?.streaming || s?.bgTasks.length) stopThread(key);
  discardThread(key);
}

/** Name a thread. `at`: how many messages the user had sent when Even wrote
 *  the name; -1 is the user's own, which Even never replaces. */
export function setThreadTitle(key: string, title: string, at = -1) {
  const name = title.replace(/\s+/g, " ").trim().slice(0, 120);
  if (!name) return;
  if (remote) return remote.rename(key, name);
  const gen = generation.get(key) ?? 0;
  void whenReady(key, gen).then(() => {
    const s = store.get(key);
    if (!s || !s.messages.length || (generation.get(key) ?? 0) !== gen) return;
    if (at !== -1 && s.titleAt === -1) return;
    store.set(key, { ...s, title: name, titleAt: at });
    persist(key);
    emitMeta(key);
  });
}

/** Does this thread exist (it has messages, in memory or on disk). */
export async function threadExists(key: string): Promise<boolean> {
  if (gone.has(key)) return false;
  if (store.get(key)?.messages.length) return true;
  const { installId } = splitKey(key);
  return listThreads(installId)
    .then((l) => l.some((t) => t.key === key && t.messages > 0))
    .catch(() => false);
}

/** The user pressed Stop in a chat. What waits on it for the assistant itself
 *  (routines, agent updates) is dropped; the user's own waiting messages are
 *  put on hold, since they may belong to the work just stopped. Only the
 *  replies on screen now are stopped: if they ended meanwhile, the next one
 *  is left alone. */
export function stopReply(key: string, requestIds?: string[]): Promise<void> {
  const ids = requestIds ?? (store.get(key)?.messages ?? []).flatMap((m) => (m.rid ? [m.rid] : []));
  if (remote) {
    remote.stop(key, ids);
    return Promise.resolve();
  }
  const s = store.get(key);
  const mine = s?.queue.filter((q) => isUserTurn(q.opts)) ?? [];
  if (s && mine.length) store.set(key, { ...s, queue: s.queue.filter((q) => !isUserTurn(q.opts)), held: [...(s.held ?? []), ...mine] });
  if (mine.length) {
    persist(key);
    emitMeta(key);
  }
  cancelQueued(key);
  const { installId, thread } = splitKey(key);
  return Promise.resolve()
    .then(() => (ids.length ? chatStop(installId, thread, ids) : chatStop(installId, thread)))
    .catch(() => {});
}

/** Send what a stop put on hold, in order, or drop it. */
export function resolveHeld(key: string, send: boolean) {
  if (remote) return remote.resolveHeld(key, send);
  const s = store.get(key);
  if (!s?.held?.length) return;
  let queue = s.queue;
  if (send) for (const q of s.held) queue = enqueue(queue, q);
  store.set(key, { ...s, queue, held: undefined });
  persist(key);
  emitMeta(key);
  if (send) maybeDispatchQueued(key);
}

/** Compact a chat now: its next turn starts a fresh session with the last few
 *  messages. Everything on screen stays. */
export function compactChat(key: string) {
  if (remote) return remote.compact(key);
  const s = store.get(key);
  if (!s?.messages.length) return;
  const { installId, thread } = splitKey(key);
  void Promise.resolve()
    .then(() => chatCompact(installId, thread))
    .then(() => {
      const cur = store.get(key);
      if (!cur) return;
      const text = "Compacted. From your next message, the agent carries only the end of this chat.";
      store.set(key, { ...cur, messages: [...cur.messages, noticeLine({ kind: "compact", status: "asked", description: "", summary: "" }, text)] });
      persist(key);
      emitMeta(key);
    })
    .catch(() => {});
}

/** Stop ONE thread: what waits on it is dropped and its running turn (and
 *  the process it runs in) is stopped. Other threads of the agent go on. */
export function stopThread(key: string) {
  const s = store.get(key);
  if (s?.queue.length) {
    store.set(key, { ...s, queue: [] });
    persist(key);
    emitMeta(key);
  }
  const { installId, thread } = splitKey(key);
  void Promise.resolve()
    .then(() => chatStop(installId, thread))
    .catch(() => {});
}
