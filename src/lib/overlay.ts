// The native browser / app webviews are real OS layers painted over the app's
// DOM, so they can't sit "under" a z-index. To let DOM menus / popovers / modals
// show on top of one, the covered webview hides for the duration.
//
// This is SPATIAL: an overlay registers the screen rect it occupies, and a
// webview hides only while some overlay actually overlaps it. A full-screen
// modal registers a `null` rect (covers everything → hides all webviews), while
// a small menu or hover card registers its own rect, so webviews it doesn't
// touch stay visible. (Previously any popup blanked every webview at once.)

import { useCallback, useEffect, useRef } from "react";
import type { RefObject } from "react";

export type OverlayRect = { left: number; top: number; right: number; bottom: number };

let seq = 0;
type Entry = { rect: OverlayRect | null; freeze: boolean };
// id -> overlay entry. rect=null means "covers everything" (full-screen modal).
// freeze=true (default) means a covered native browser should show a frozen
// snapshot instead of blanking; the high-frequency hover card opts out.
const overlays = new Map<number, Entry>();
const listeners = new Set<() => void>();

// Coalesce bursts of overlay changes into one notification per frame. A scroll
// fires `sync` on every event (capture phase), so without this the native
// webviews' show/hide layout would run dozens of times a second while scrolling
// — the thrash/flicker and content vanishing the user saw. One layout per frame
// is smooth and still visually immediate.
let notifyScheduled = false;
function notify() {
  if (notifyScheduled) return;
  notifyScheduled = true;
  requestAnimationFrame(() => {
    notifyScheduled = false;
    listeners.forEach((l) => l());
  });
}

/** Force one native-layout pass without changing overlay state. Column moves
 *  (split toggle, region reorder, sidebar show/hide) translate a browser
 *  holder without resizing it, and ResizeObserver ignores pure translation —
 *  so the native webview keeps painting at its old rect (covering whatever
 *  moved into that space). Callers nudge after such layout changes; every
 *  subscribed native pane re-measures and re-bounds. rAF-coalesced like all
 *  overlay notifications. */
export function nudgeNativeLayout() {
  notify();
}

// A handle is itself the release function (so legacy callers can use the return
// value directly as a React effect cleanup), with `update`/`release` attached
// for callers that move the overlay or want to read intent explicitly.
export type OverlayHandle = (() => void) & {
  /** Move/resize the overlay (e.g. a hover card that follows the cursor). */
  update: (rect: OverlayRect | null) => void;
  /** Remove the overlay (call when it closes). */
  release: () => void;
};

/** Register an open overlay. Pass its screen rect, or null/undefined for a
 *  full-screen overlay that should hide every native webview. `freeze` (default
 *  true) lets a covered browser show a frozen snapshot instead of blanking. */
export function pushOverlay(rect?: OverlayRect | null, freeze = true): OverlayHandle {
  const id = ++seq;
  overlays.set(id, { rect: rect ?? null, freeze });
  notify();
  let released = false;
  const release = () => {
    if (!released) {
      released = true;
      overlays.delete(id);
      notify();
    }
  };
  const handle = release as OverlayHandle;
  handle.update = (r) => {
    if (released) return;
    // Element-tracking overlays re-measure on EVERY scroll anywhere in the app
    // (capture listener). An unmoved rect must not trigger a native layout
    // pass over every browser webview per scroll frame.
    const cur = overlays.get(id)?.rect ?? null;
    const next = r ?? null;
    const same =
      cur === next ||
      (!!cur &&
        !!next &&
        Math.abs(cur.left - next.left) < 0.5 &&
        Math.abs(cur.top - next.top) < 0.5 &&
        Math.abs(cur.right - next.right) < 0.5 &&
        Math.abs(cur.bottom - next.bottom) < 0.5);
    if (same) return;
    overlays.set(id, { rect: next, freeze });
    notify();
  };
  handle.release = release;
  return handle;
}

/** Subscribe to any change in the active overlay set (push / update / release). */
export function onOverlay(l: () => void): () => void {
  listeners.add(l);
  return () => {
    listeners.delete(l);
  };
}

type Box = { left: number; top: number; right: number; bottom: number };

function covers(rect: OverlayRect | null, r: Box): boolean {
  if (rect === null) return true; // full-screen overlay
  return rect.left < r.right && rect.right > r.left && rect.top < r.bottom && rect.bottom > r.top;
}

/** True if some open overlay covers (overlaps) the given rect — i.e. a webview
 *  filling that rect must hide. Accepts a DOMRect (left/top/right/bottom). */
export function overlayCovers(r: Box): boolean {
  for (const o of overlays.values()) if (covers(o.rect, r)) return true;
  return false;
}

/** Like overlayCovers, but only overlays that requested a freeze frame
 *  (dropdowns / modals) — so the browser can show a snapshot, not a blank. */
export function overlayFreezeCovers(r: Box): boolean {
  for (const o of overlays.values()) if (o.freeze && covers(o.rect, r)) return true;
  return false;
}

/** True if an overlay that does not freeze covers the rect: the webview there is
 *  hidden outright, so a popup on top must not bring it back for a snapshot. */
export function overlayHides(r: Box): boolean {
  for (const o of overlays.values()) if (!o.freeze && covers(o.rect, r)) return true;
  return false;
}

function rectOf(el: HTMLElement | null): OverlayRect {
  if (!el) return { left: 0, top: 0, right: 0, bottom: 0 }; // not mounted yet → covers nothing
  const r = el.getBoundingClientRect();
  const pad = 2; // a hair of slack so a sub-pixel gap never reveals the webview through the popup
  return { left: r.left - pad, top: r.top - pad, right: r.right + pad, bottom: r.bottom + pad };
}

/** React helper: register an overlay while `open` is true.
 *  - Pass a `ref` to the overlay element to hide only the webviews it covers
 *    (tracks moves/resizes/scrolls). Use for menus, popovers, hover cards.
 *  - Omit `ref` for a full-screen modal that should hide every webview. */
/** Ref-callback variant for portaled popup content that only mounts while open
 *  (Radix dialog / menu / select content). Attach the returned callback as the
 *  element's `ref`: the overlay registers when the element mounts and releases
 *  when it unmounts, tracking moves/resizes in between. */
export function useOverlayRef(freeze = true): (el: HTMLElement | null) => void {
  const active = useRef<{ handle: OverlayHandle; cleanup: () => void } | null>(null);
  return useCallback(
    (el: HTMLElement | null) => {
      active.current?.cleanup();
      active.current = null;
      if (!el) return;
      const handle = pushOverlay(rectOf(el), freeze);
      const sync = () => handle.update(rectOf(el));
      const raf = requestAnimationFrame(sync); // re-measure once positioned/painted
      const ro = new ResizeObserver(sync);
      ro.observe(el);
      window.addEventListener("resize", sync);
      window.addEventListener("scroll", sync, true);
      active.current = {
        handle,
        cleanup: () => {
          cancelAnimationFrame(raf);
          ro.disconnect();
          window.removeEventListener("resize", sync);
          window.removeEventListener("scroll", sync, true);
          handle.release();
        },
      };
    },
    [freeze]
  );
}

export function useOverlay(
  open: boolean,
  ref?: RefObject<HTMLElement | null> | null,
  freeze = true
): void {
  useEffect(() => {
    if (!open) return;
    const handle = pushOverlay(ref ? rectOf(ref.current) : null, freeze);
    if (!ref) return handle.release;
    const sync = () => handle.update(rectOf(ref.current));
    const raf = requestAnimationFrame(sync); // re-measure once the element has painted
    const ro = new ResizeObserver(sync);
    if (ref.current) ro.observe(ref.current);
    window.addEventListener("resize", sync);
    window.addEventListener("scroll", sync, true);
    return () => {
      cancelAnimationFrame(raf);
      ro.disconnect();
      window.removeEventListener("resize", sync);
      window.removeEventListener("scroll", sync, true);
      handle.release();
    };
  }, [open, ref, freeze]);
}

// Dialogs built here by hand: the one opened last closes on Escape, as the
// library's own do. Something inside that used the key has said so
// (preventDefault), and keeps it.
const onEscape: { current: () => void }[] = [];

export function escapePressed(e: Pick<KeyboardEvent, "key" | "defaultPrevented" | "isComposing" | "preventDefault">): void {
  const top = onEscape[onEscape.length - 1];
  if (e.key !== "Escape" || e.defaultPrevented || e.isComposing || !top) return;
  e.preventDefault();
  top.current();
}

/** Put a dialog on the stack. Returns what takes it off again. */
export function pushEscape(close: { current: () => void }): () => void {
  if (!onEscape.length) window.addEventListener("keydown", escapePressed);
  onEscape.push(close);
  return () => {
    const i = onEscape.indexOf(close);
    if (i >= 0) onEscape.splice(i, 1);
    if (!onEscape.length) window.removeEventListener("keydown", escapePressed);
  };
}

export function useEscape(close: () => void, on = true): void {
  const latest = useRef(close);
  latest.current = close;
  useEffect(() => (on ? pushEscape({ get current() { return latest.current; } }) : undefined), [on]);
}
