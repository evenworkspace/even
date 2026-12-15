// The assistant in a window of its own ("detached"), beside the workspace.
// Backend: src-tauri/src/assistant_window.rs.
//
// Two webviews run this same bundle. The main one owns everything that must
// exist once (the chat store, routines, phone mirrors, panes, browser); the
// assistant's window draws a live copy of the conversation (chatMirror.ts) and
// hands anything that belongs to the workspace back to the main window here.

import { invoke } from "@tauri-apps/api/core";
import { emit, listen } from "@tauri-apps/api/event";
import { useSyncExternalStore } from "react";

/** This webview IS the assistant's own window. */
export const IS_ASSISTANT_WINDOW: boolean = (() => {
  try {
    const i = (window as unknown as { __TAURI_INTERNALS__?: { metadata?: { currentWebview?: { label?: string } } } })
      .__TAURI_INTERNALS__;
    return i?.metadata?.currentWebview?.label === "assistant";
  } catch {
    return false;
  }
})();

// ---- is it detached (main window) ----

const DETACHED_KEY = "even.ea.detached.v1";
export const BOUNDS_KEY = "even.ea.window.v1";

export type WindowBounds = { x: number; y: number; w: number; h: number };

export function loadBounds(): WindowBounds | null {
  try {
    const b = JSON.parse(localStorage.getItem(BOUNDS_KEY) || "null") as WindowBounds | null;
    return b && [b.x, b.y, b.w, b.h].every((n) => Number.isFinite(n)) ? { x: b.x, y: b.y, w: b.w, h: b.h } : null;
  } catch {
    return null;
  }
}

/** Was the assistant in its own window when Even last ran? */
export function wasDetached(): boolean {
  try {
    return localStorage.getItem(DETACHED_KEY) === "1";
  } catch {
    return false;
  }
}

let detached = false;
const subs = new Set<() => void>();

function setDetached(on: boolean) {
  try {
    if (on) localStorage.setItem(DETACHED_KEY, "1");
    else localStorage.removeItem(DETACHED_KEY);
  } catch {
    /* not remembered, still works */
  }
  if (on === detached) return;
  detached = on;
  subs.forEach((f) => f());
}

export const isDetached = () => detached;

export function useDetached(): boolean {
  return useSyncExternalStore(
    (f) => {
      subs.add(f);
      return () => void subs.delete(f);
    },
    isDetached,
    isDetached,
  );
}

/** Open the assistant's window, or bring it forward. */
export async function openAssistantWindow(focus = true): Promise<void> {
  await invoke("assistant_window_open", { bounds: loadBounds(), focus });
}

/** Close it: the assistant is in the main window again. */
export const closeAssistantWindow = () => invoke<void>("assistant_window_close");

export const showMainWindow = () => invoke<void>("main_window_show").catch(() => {});

// ---- handing things to the main window ----

/** What the assistant's window asks the main one to do. */
export type MainRequest =
  | { do: "workspace" }
  /** Put the assistant back and show it there. */
  | { do: "attach" }
  /** A shortcut that belongs to the main window (command palette, help...). */
  | { do: "shortcut"; id: string }
  /** A window event the workspace listens for (open a URL, show a tab...). */
  | { do: "event"; name: string; detail: unknown };

const REQUEST = "even-main-request";

export const askMain = (r: MainRequest) => void emit(REQUEST, r).catch(() => {});

/** Window events raised in the assistant view that only the workspace answers. */
export const WORKSPACE_EVENTS = [
  "even:open-url",
  "even:browser-show-tab",
  "even:browser-show-space",
  "even:pin-folder",
  "even:select-folder",
  "even:run-in-new-terminal",
  "even-open-memory",
  "even-open-computer",
] as const;

/** In the assistant's window: pass the workspace's events on to it. */
export function relayWorkspaceEvents(): () => void {
  const send = (e: Event) => askMain({ do: "event", name: e.type, detail: (e as CustomEvent).detail ?? null });
  for (const n of WORKSPACE_EVENTS) window.addEventListener(n, send);
  return () => {
    for (const n of WORKSPACE_EVENTS) window.removeEventListener(n, send);
  };
}

/** In the main window: follow the assistant's window and answer its requests.
 *  Opens it again when it was open the last time Even ran. */
export function followAssistantWindow(on: {
  request: (r: MainRequest) => void;
  /** The window opened or closed. */
  changed: (open: boolean) => void;
}): () => void {
  const uns = [
    listen<boolean>("even-assistant-window", (e) => {
      setDetached(!!e.payload);
      on.changed(!!e.payload);
    }),
    listen<MainRequest>(REQUEST, (e) => {
      if (e.payload && typeof e.payload === "object") on.request(e.payload);
    }),
  ];
  const again = wasDetached();
  void Promise.all(uns)
    .then(() => invoke<boolean>("assistant_window_is_open"))
    // Already open: this webview reloaded under it.
    .then((open) => (open || again ? openAssistantWindow(false) : undefined))
    .catch(() => {});
  return () => uns.forEach((u) => void u.then((f) => f()).catch(() => {}));
}
