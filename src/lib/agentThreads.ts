import { invoke } from "@tauri-apps/api/core";

// Agent chat threads on disk (~/.even/agent-threads/<install>.json), written by
// Rust. They replaced localStorage, whose 5 MiB per-origin cap long chats kept
// filling, and past it every other setting in the app silently stopped saving.

export type StoredThread = {
  v: 1;
  messages: unknown[];
  sessions: Record<string, string>;
  /** Turns waiting to be sent when the thread was saved (absent = none). */
  queue?: { text: string; opts?: Record<string, unknown> }[];
  /** Messages put on hold by a stop: sent only when the user says so. */
  held?: { text: string; opts?: Record<string, unknown> }[];
  /** The thread's name (absent: its first message), and how many messages the
   *  user had sent when it was written; -1 when the user typed it. */
  title?: string;
  titleAt?: number;
};

export async function loadThread(installId: string): Promise<StoredThread | null> {
  const raw = await invoke<string | null>("agent_thread_load", { installId });
  if (!raw) return null;
  const o = JSON.parse(raw) as Partial<StoredThread>;
  return {
    v: 1,
    messages: Array.isArray(o.messages) ? o.messages : [],
    sessions: o.sessions && typeof o.sessions === "object" ? o.sessions : {},
    ...(Array.isArray(o.queue) && o.queue.length
      ? { queue: o.queue.filter((q) => q && typeof q.text === "string" && q.text) }
      : {}),
    ...(Array.isArray(o.held) && o.held.length
      ? { held: o.held.filter((q) => q && typeof q.text === "string" && q.text) }
      : {}),
    ...(typeof o.title === "string" && o.title ? { title: o.title, titleAt: typeof o.titleAt === "number" ? o.titleAt : -1 } : {}),
  };
}

export function saveThread(installId: string, thread: StoredThread): Promise<void> {
  return invoke("agent_thread_save", { installId, json: JSON.stringify(thread) });
}

/** Writes only when the install has no file yet (localStorage migration). */
export function saveThreadIfAbsent(installId: string, thread: StoredThread): Promise<boolean> {
  return invoke<boolean>("agent_thread_save_if_absent", { installId, json: JSON.stringify(thread) });
}

export function deleteThread(installId: string): Promise<void> {
  return invoke("agent_thread_delete", { installId });
}

export function pruneThreads(keep: string[]): Promise<number> {
  return invoke<number>("agent_thread_prune", { keep });
}

export type ThreadInfo = { key: string; title: string; updated_ms: number; messages: number };

/** Every stored thread of one agent, newest first. */
export function listThreads(installId: string): Promise<ThreadInfo[]> {
  return invoke<ThreadInfo[]>("agent_thread_list", { installId });
}
