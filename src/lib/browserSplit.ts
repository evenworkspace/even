import { useSyncExternalStore } from "react";

// Whether the second browser panel ("b") is open. Shared across the app so the
// primary browser's split toggle and the layout (which renders the second
// browser as its own movable column) stay in sync.
const KEY = "even.browser.split.v1";
const focusSubs = new Set<() => void>();

let on = (() => {
  try {
    return localStorage.getItem(KEY) === "1";
  } catch {
    return false;
  }
})();

const subs = new Set<() => void>();

export function setSplitBrowser(v: boolean) {
  if (on === v) return;
  on = v;
  if (!v && focused !== "a") {
    focused = "a"; // second browser closed → primary regains shortcuts + the picker
    focusSubs.forEach((f) => f());
  }
  try {
    localStorage.setItem(KEY, v ? "1" : "0");
  } catch {
    /* ignore */
  }
  subs.forEach((f) => f());
}

// Which browser panel the user last clicked into. Keyboard shortcuts (new tab,
// close, back, …) and the top-bar Spaces picker act on the focused browser only.
let focused = "a";
export function setFocusedBrowser(paneId: string) {
  if (focused === paneId) return;
  focused = paneId;
  focusSubs.forEach((f) => f());
}
export function isFocusedBrowser(paneId: string) {
  return focused === paneId;
}
export function useFocusedBrowser(): string {
  return useSyncExternalStore(
    (f) => {
      focusSubs.add(f);
      return () => focusSubs.delete(f);
    },
    () => focused
  );
}

// Which browser pane is maximized (fullscreen holder), if any. Shared so the
// OTHER pane's native webview can hide: native layers ignore DOM z-index, so
// without this the non-maximized browser keeps painting on top of the
// maximized one wherever their rects overlap.
let maxed: string | null = null;
const maxSubs = new Set<() => void>();
export function setMaximizedBrowser(paneId: string | null) {
  if (maxed === paneId) return;
  maxed = paneId;
  maxSubs.forEach((f) => f());
}
export function maximizedBrowser(): string | null {
  return maxed;
}
export function useMaximizedBrowser(): string | null {
  return useSyncExternalStore(
    (f) => {
      maxSubs.add(f);
      return () => maxSubs.delete(f);
    },
    () => maxed
  );
}

export function useSplitBrowser(): [boolean, (v: boolean) => void] {
  const value = useSyncExternalStore(
    (f) => {
      subs.add(f);
      return () => subs.delete(f);
    },
    () => on
  );
  return [value, setSplitBrowser];
}
