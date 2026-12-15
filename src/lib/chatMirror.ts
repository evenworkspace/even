// One conversation, two windows. The main window owns the chat store: it
// starts turns, reads the stream, saves the thread. When the assistant is in
// its own window, the main one sends every change of the assistant's threads
// there, and that window sends what the user does back (RemoteChat).
//
// Changes go as splices. Messages and parts are immutable, so what is the
// same object was not touched: a streamed word costs the one message part it
// landed in, however long the conversation is.

import { emit, listen } from "@tauri-apps/api/event";
import type { ChatMessage } from "@/lib/agentChat";
import {
  attachRemoteChat,
  bumpThreads,
  clearChat,
  cancelQueued,
  compactChat,
  resolveHeld,
  stopReply,
  getSnapshot,
  installOf,
  onThreadChange,
  onThreadsChange,
  peekThread,
  removeThread,
  sendMessage,
  setActiveThread,
  setRemoteWatching,
  setThreadTitle,
  storeKeys,
  threadReady,
  type AgentChatState,
  type RemoteChat,
} from "@/lib/agentChatStore";
import { EA_ID } from "@/lib/eaId";

// ---- splices ----

export type Splice<T> = { at: number; del: number; add: T[] };

/** What turns `a` into `b`, comparing by identity. Null when nothing changed. */
export function splice<T>(a: readonly T[], b: readonly T[]): Splice<T> | null {
  if (a === b) return null;
  const max = Math.min(a.length, b.length);
  let at = 0;
  while (at < max && a[at] === b[at]) at++;
  let tail = 0;
  while (tail < max - at && a[a.length - 1 - tail] === b[b.length - 1 - tail]) tail++;
  if (at + tail === a.length && a.length === b.length) return null;
  return { at, del: a.length - at - tail, add: b.slice(at, b.length - tail) };
}

export const applySplice = <T>(a: readonly T[], s: Splice<T>): T[] => [...a.slice(0, s.at), ...s.add, ...a.slice(s.at + s.del)];

type Rest = Omit<AgentChatState, "messages">;
/** One message changed in place: its parts as a splice, the rest whole. */
type MessageEdit = { i: number; rest: Omit<ChatMessage, "parts">; parts: Splice<ChatMessage["parts"][number]> | null };

export type ThreadPatch = {
  key: string;
  /** Counts up per thread; a gap means something was missed. */
  rev: number;
  rest: Rest;
  /** The whole thread (the first time, or after a gap). */
  full?: ChatMessage[];
  messages?: Splice<ChatMessage>;
  edit?: MessageEdit;
  /** The thread is gone. */
  gone?: boolean;
};

export function diffThread(key: string, rev: number, prev: AgentChatState | undefined, next: AgentChatState): ThreadPatch {
  const { messages, ...rest } = next;
  if (!prev) return { key, rev, rest, full: messages };
  const s = splice(prev.messages, messages);
  if (!s) return { key, rev, rest };
  const old = prev.messages[s.at];
  if (s.del === 1 && s.add.length === 1 && old.id === s.add[0].id) {
    const { parts, ...m } = s.add[0];
    return { key, rev, rest, edit: { i: s.at, rest: m, parts: splice(old.parts, parts) } };
  }
  return { key, rev, rest, messages: s };
}

/** Null when the patch does not fit what we have (ask for the whole thread). */
export function applyThread(prev: AgentChatState | undefined, p: ThreadPatch): AgentChatState | null {
  if (p.full) return { ...p.rest, messages: p.full };
  if (!prev) return null;
  if (p.messages) {
    if (p.messages.at + p.messages.del > prev.messages.length) return null;
    return { ...p.rest, messages: applySplice(prev.messages, p.messages) };
  }
  if (p.edit) {
    const { i, rest, parts } = p.edit;
    const old = prev.messages[i];
    if (!old || old.id !== rest.id || (parts && parts.at + parts.del > old.parts.length)) return null;
    const messages = [...prev.messages];
    messages[i] = { ...rest, parts: parts ? applySplice(old.parts, parts) : old.parts };
    return { ...p.rest, messages };
  }
  return { ...p.rest, messages: prev.messages };
}

// ---- the main window's side ----

const PATCH = "even-chat-patch";
const CALL = "even-chat-call";
const ACK = "even-chat-ack";
const THREADS = "even-chat-threads";

/** The assistant's threads: the main chat, side chats, routine runs. */
const mirrored = (key: string) => installOf(key) === EA_ID;

type Call = { id: string; fn: string; args: unknown[] };

/** Calls that do not need the thread's file read first. */
const ANYTIME = new Set(["watching", "load", "show", "remove"]);

/** At most this often while a reply streams. */
const EVERY_MS = 50;

/** Serve the assistant's window from the main one. `extra` are calls the
 *  store does not own (stopping a routine run). */
export function serveChatMirror(extra: Record<string, (...args: never[]) => void> = {}): () => void {
  // What the other window has, per thread. Null: nobody is listening.
  let sent: Map<string, { state: AgentChatState; rev: number }> | null = null;
  const waiting = new Set<string>();
  let lastSend = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;

  /** The patch that brings the other window up to date on a thread. */
  const next = (key: string): ThreadPatch | null => {
    if (!sent) return null;
    const state = peekThread(key);
    const had = sent.get(key);
    // Its file is still being read: it goes out once that is done.
    if (state && !had && !threadReady(key)) return null;
    if (!state) {
      if (!had) return null;
      sent.delete(key);
      const { messages: _m, ...rest } = had.state;
      return { key, rev: had.rev + 1, rest, gone: true };
    }
    if (had?.state === state) return null;
    const rev = (had?.rev ?? 0) + 1;
    sent.set(key, { state, rev });
    return diffThread(key, rev, had?.state, state);
  };
  // One patch on its way at a time: they arrive in order, and what changes
  // meanwhile goes out together.
  let sending = false;
  const flush = () => {
    if (timer !== undefined) clearTimeout(timer);
    timer = undefined;
    if (sending) return;
    lastSend = Date.now();
    for (const key of waiting) {
      waiting.delete(key);
      const p = next(key);
      if (!p) continue;
      sending = true;
      void emit(PATCH, p)
        .catch(() => {})
        .then(() => {
          sending = false;
          if (waiting.size) flush();
        });
      return;
    }
  };
  // Not on animation frames: this window may be hidden behind the other one,
  // and then frames stop and timers slow down. So the first change goes out
  // right away, and the start and end of a turn never wait.
  const unsub = onThreadChange((key, now) => {
    if (!sent || !mirrored(key)) return;
    waiting.add(key);
    const since = Date.now() - lastSend;
    if (now || since >= EVERY_MS) flush();
    else if (timer === undefined) timer = setTimeout(flush, EVERY_MS - since);
  });

  const calls: Record<string, (...args: never[]) => void> = {
    send: (key: string, text: string, opts?: Parameters<typeof sendMessage>[2]) => sendMessage(key, text, opts),
    clear: (key: string) => clearChat(key),
    cancelQueued: (key: string) => cancelQueued(key),
    stop: (key: string, ids: string[]) => void stopReply(key, ids),
    resolveHeld: (key: string, send: boolean) => resolveHeld(key, send),
    compact: (key: string) => compactChat(key),
    load: (key: string) => {
      getSnapshot(key);
      waiting.add(key);
      flush();
    },
    show: (key: string) => setActiveThread(EA_ID, key),
    remove: (key: string) => removeThread(key),
    rename: (key: string, title: string) => setThreadTitle(key, title),
    watching: (keys: string[]) => setRemoteWatching(keys),
    /** The window is up (or missed something): every thread, whole. */
    hello: () => {
      getSnapshot(EA_ID);
      sent = new Map();
      for (const key of storeKeys()) if (mirrored(key)) waiting.add(key);
      flush();
    },
    ...extra,
  };
  // A call is sent again until it is answered, so it may arrive twice.
  const seen = new Set<string>();
  const un = listen<Call>(CALL, (e) => {
    const { id, fn, args } = e.payload;
    // Before the thread's file is read there is nothing to show or add to:
    // not answered yet, so it is asked again in a moment.
    const key = typeof args[0] === "string" && mirrored(args[0]) ? args[0] : EA_ID;
    if (!seen.has(id) && !ANYTIME.has(fn) && !threadReady(key)) return;
    void emit(ACK, id).catch(() => {});
    if (seen.has(id)) return;
    seen.add(id);
    if (seen.size > 500) seen.delete(seen.values().next().value as string);
    if (Object.prototype.hasOwnProperty.call(calls, fn)) calls[fn](...(args as never[]));
  });
  const unClosed = listen<boolean>("even-assistant-window", (e) => {
    if (e.payload) return;
    sent = null;
    waiting.clear();
    setRemoteWatching([]);
  });
  // The list of threads changed on disk: the other window reads it again.
  const unThreads = onThreadsChange(() => {
    if (sent) void emit(THREADS).catch(() => {});
  });
  return () => {
    unsub();
    unThreads();
    if (timer !== undefined) clearTimeout(timer);
    void un.then((f) => f());
    void unClosed.then((f) => f());
  };
}

// ---- the assistant window's side ----

const AGAIN_MS = 700;
let n = 0;
const unanswered = new Map<string, ReturnType<typeof setInterval>>();

/** Have the main window do something; asked again until it answers. */
export function callMain(fn: string, ...args: unknown[]) {
  const id = `${Date.now().toString(36)}-${++n}`;
  const go = () => void emit(CALL, { id, fn, args } satisfies Call).catch(() => {});
  unanswered.set(id, setInterval(go, AGAIN_MS));
  go();
}

/** Make this window's chat store a live copy of the main window's. Call once,
 *  before anything reads the store. */
export function startChatMirror() {
  const revs = new Map<string, number>();
  let asked = false;
  const hello = () => {
    if (asked) return;
    asked = true;
    callMain("hello");
  };
  const remote: RemoteChat = {
    send: (key, text, opts) => callMain("send", key, text, opts),
    clear: (key) => callMain("clear", key),
    cancelQueued: (key) => callMain("cancelQueued", key),
    stop: (key, ids) => callMain("stop", key, ids),
    resolveHeld: (key, send) => callMain("resolveHeld", key, send),
    compact: (key) => callMain("compact", key),
    load: (key) => callMain("load", key),
    show: (key) => callMain("show", key),
    remove: (key) => callMain("remove", key),
    rename: (key, title) => callMain("rename", key, title),
    watching: (keys) => callMain("watching", keys),
  };
  const put = attachRemoteChat(remote);
  const ready = Promise.all([
    listen(THREADS, bumpThreads),
    listen<string>(ACK, (e) => {
      const t = unanswered.get(e.payload);
      if (t !== undefined) clearInterval(t);
      unanswered.delete(e.payload);
    }),
    listen<ThreadPatch>(PATCH, (e) => {
      const p = e.payload;
      if (p.gone) {
        revs.delete(p.key);
        put(p.key, undefined);
        return;
      }
      if (p.full) asked = false;
      else if (p.rev !== (revs.get(p.key) ?? 0) + 1) return hello();
      const next = applyThread(peekThread(p.key), p);
      if (!next) return hello();
      revs.set(p.key, p.rev);
      put(p.key, next);
    }),
  ]);
  void ready.then(hello).catch(() => {});
}
