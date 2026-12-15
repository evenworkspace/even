// Bypass mode: agents run every action without asking (Even's version of
// Claude Code's --dangerously-skip-permissions). Backend: src-tauri/src/bypass.rs.
//
// One machine-wide switch. The backend reads it live on every approval gate,
// so flipping it reaches agents that are already running on their next tool
// call. Every window listens for `even-bypass-mode` and stays in sync.

import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useSyncExternalStore } from "react";

export type BypassState = { enabled: boolean; locked: boolean };

let state: BypassState = { enabled: false, locked: false };
const subs = new Set<() => void>();
let started = false;

function set(next: BypassState) {
  if (next.enabled === state.enabled && next.locked === state.locked) return;
  state = next;
  subs.forEach((f) => f());
}

function start() {
  if (started) return;
  started = true;
  void invoke<BypassState>("bypass_mode_get")
    .then((s) => set(s))
    .catch(() => {});
  void listen<{ enabled: boolean }>("even-bypass-mode", (e) =>
    set({ ...state, enabled: !!e.payload?.enabled }),
  ).catch(() => {});
}

export function getBypass(): BypassState {
  return state;
}

/** Turn bypass mode on or off. Resolves to the backend's state afterwards. */
export async function setBypass(enabled: boolean): Promise<BypassState> {
  const s = await invoke<BypassState>("bypass_mode_set", { enabled });
  set(s);
  return s;
}

/** Subscribe to changes (starts the backend sync on first use). */
export function subscribeBypass(f: () => void) {
  start();
  subs.add(f);
  return () => void subs.delete(f);
}

export function useBypass(): BypassState {
  return useSyncExternalStore(subscribeBypass, getBypass, getBypass);
}

/** Test hook: reset module state. */
export function __resetBypassForTests() {
  state = { enabled: false, locked: false };
  started = false;
  subs.clear();
}
