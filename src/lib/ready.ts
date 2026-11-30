// A one-shot "the app is ready to show" signal. Fired once the first terminal
// pane has connected and laid out — i.e. the real content is up, not a
// half-built UI. The launch splash (index.html) waits on this instead of a timer.

let ready = false;
const waiters = new Set<() => void>();

/** Mark the app as ready (idempotent — only the first call has effect). */
export function signalReady(): void {
  if (ready) return;
  ready = true;
  for (const cb of waiters) cb();
  waiters.clear();
}

/** Run `cb` once the app is ready (immediately if it already is). Returns an
 *  unsubscribe for the not-yet-ready case. */
export function onReady(cb: () => void): () => void {
  if (ready) {
    cb();
    return () => {};
  }
  waiters.add(cb);
  return () => waiters.delete(cb);
}

// A second one-shot signal: the launch splash has been fully removed from the
// DOM. Native child webviews (browser / app panes) paint ABOVE the DOM, so one
// shown while the splash is up punches a dark hole through the loading screen —
// they must stay hidden until this fires. App.tsx flips it once the splash is
// gone (or immediately if there is no splash).
let splashGone = false;
const splashWaiters = new Set<() => void>();

/** Whether the launch splash is gone — i.e. native webviews may be shown. */
export const isSplashGone = (): boolean => splashGone;

/** Mark the launch splash as fully removed (idempotent). */
export function markSplashGone(): void {
  if (splashGone) return;
  splashGone = true;
  for (const cb of splashWaiters) cb();
  splashWaiters.clear();
}

/** Run `cb` once the splash is gone (immediately if it already is). */
export function onSplashGone(cb: () => void): () => void {
  if (splashGone) {
    cb();
    return () => {};
  }
  splashWaiters.add(cb);
  return () => splashWaiters.delete(cb);
}
