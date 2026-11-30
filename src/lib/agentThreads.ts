import { invoke } from "@tauri-apps/api/core";

// Agent chat threads on disk (~/.even/agent-threads/<install>.json), written by
// Rust. They replaced localStorage, whose 5 MiB per-origin cap long chats kept
// filling, and past it every other setting in the app silently stopped saving.

export type StoredThread = {
  v: 1;
  messages: unknown[];
  sessions: Record<string, string>;
};

export async function loadThread(installId: string): Promise<StoredThread | null> {
  const raw = await invoke<string | null>("agent_thread_load", { installId });
  if (!raw) return null;
  const o = JSON.parse(raw) as Partial<StoredThread>;
  return {
    v: 1,
    messages: Array.isArray(o.messages) ? o.messages : [],
    sessions: o.sessions && typeof o.sessions === "object" ? o.sessions : {},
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
