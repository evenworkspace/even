import { getCurrentWindow } from "@tauri-apps/api/window";

// Shared "is the Even window focused" signal. Non-essential UI timers pause on
// it while the window is in the background (most of the day for a workspace
// app) and resume with an immediate tick on refocus so nothing looks stale.
// Timers agents rely on (flight recorder, browser info poll) must NOT gate on
// this: agents work precisely when the user is not looking.
//
// This is the NATIVE window's key state, not DOM focus: Even is a
// multi-webview app, so clicking into a browser tab or an app webview blurs
// the shell webview's DOM while the window is still key, and the UI must keep
// ticking then.

let focused = true;
const subs = new Set<() => void>();

const changeSubs = new Set<(focused: boolean) => void>();

try {
  void getCurrentWindow()
    .onFocusChanged(({ payload }) => {
      const was = focused;
      focused = payload;
      if (payload && !was) for (const cb of subs) cb();
      if (payload !== was) for (const cb of changeSubs) cb(payload);
    })
    .catch(() => {
      /* not running under Tauri (tests): stay always-focused */
    });
} catch {
  /* no Tauri internals at all (plain browser preview): stay always-focused */
}

/** True while the Even window is focused (key). */
export const windowFocused = () => focused;

/** Subscribe to focus-regained; returns an unsubscribe. */
export function onWindowFocus(cb: () => void): () => void {
  subs.add(cb);
  return () => subs.delete(cb);
}

/** Subscribe to every focus change (gained and lost); returns an unsubscribe. */
export function onWindowFocusChange(cb: (focused: boolean) => void): () => void {
  changeSubs.add(cb);
  return () => changeSubs.delete(cb);
}
