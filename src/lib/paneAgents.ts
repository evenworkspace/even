// Which coding agent runs in each terminal. The backend looks every few
// seconds anyway (so sessions come back after a restart) and says when it
// changed; nothing here asks on a timer.
import { useSyncExternalStore } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { Chat } from "@/lib/starts";

export type PaneAgent = { agent: string; cwd: string; args: string[] };

/** What Even itself just started: shown until the backend has had its look. */
const GUESS_MS = 20_000;
type Guess = PaneAgent & { at: number };

let live: Record<string, PaneAgent> = {};
const guesses = new Map<string, Guess>();
/** Terminals the backend has said something about. Windows cannot tell what
 *  runs in one, so there a guess stays until its terminal closes. */
let told = false;
let shown: Record<string, PaneAgent> = {};
const subs = new Set<() => void>();

/** The backend's word wins; a guess only fills the gap right after a start. */
export function merge(now: Record<string, PaneAgent>, guessed: ReadonlyMap<string, Guess>, at: number, keep: boolean): Record<string, PaneAgent> {
  const out: Record<string, PaneAgent> = {};
  for (const [id, g] of guessed) if (keep || at - g.at < GUESS_MS) out[id] = g;
  return { ...out, ...now };
}

function publish() {
  shown = merge(live, guesses, Date.now(), !told);
  subs.forEach((f) => f());
}

let started = false;
function start() {
  if (started) return;
  started = true;
  const take = (next: Record<string, PaneAgent>) => {
    if (Object.keys(next).length) told = true;
    live = next;
    for (const id of Object.keys(next)) guesses.delete(id);
    publish();
  };
  void listen<Record<string, PaneAgent>>("pane-agents", (e) => take(e.payload)).catch(() => {});
  void invoke<Record<string, PaneAgent>>("pane_agents").then(take).catch(() => {});
}

/** Even is starting this agent in this terminal. */
export function expectAgent(id: string, agent: string, args: string[], cwd: string) {
  guesses.set(id, { agent, args, cwd, at: Date.now() });
  window.setTimeout(publish, GUESS_MS + 100);
  publish();
}

/** The terminal is gone. */
export function forgetPaneAgent(id: string) {
  if (guesses.delete(id)) publish();
}

export function usePaneAgents(): Record<string, PaneAgent> {
  return useSyncExternalStore(
    (f) => {
      start();
      subs.add(f);
      return () => void subs.delete(f);
    },
    () => shown,
    () => shown,
  );
}

/** The chat the agent in this terminal is in. */
export const paneChat = (id: string) => invoke<(Chat & { cwd: string }) | null>("pane_agent_session", { paneId: id }).catch(() => null);
