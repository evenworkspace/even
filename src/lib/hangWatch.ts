import { invoke } from "@tauri-apps/api/core";
import { onWindowFocus, windowFocused } from "@/lib/windowFocus";

// Webview half of the hang recorder (src-tauri/src/hangs.rs). Long JS tasks or,
// where WebKit lacks the `longtask` entry type, a timer that fires late while
// the document is visible are reported to Rust, which appends them to
// ~/.even/logs/hangs/hangs.jsonl with "source": "webview".

export const HANG_REPORT_MS = 500;
export const HANG_REPORT_GAP_MS = 5_000;

/** Rate limiter: true when a stall of `ms` at time `now` should be reported. */
export function makeHangGate(minMs = HANG_REPORT_MS, gapMs = HANG_REPORT_GAP_MS) {
  let last = -Infinity;
  return (ms: number, now: number) => {
    if (ms < minMs || now - last < gapMs) return false;
    last = now;
    return true;
  };
}

/** How often the fallback timer looks. */
export const HANG_TICK_MS = 250;

/** How long the thread was blocked when a tick due HANG_TICK_MS after `prev`
 *  came at `now`; 0 when that is not a hang. */
export function lateBy(prev: number, now: number): number {
  const late = now - prev - HANG_TICK_MS;
  return late >= HANG_REPORT_MS ? late : 0;
}

let started = false;

export function startHangWatch() {
  if (started || typeof window === "undefined" || !("__TAURI_INTERNALS__" in window)) return;
  started = true;
  const gate = makeHangGate();
  const report = (kind: string, ms: number, detail?: string) => {
    if (!gate(ms, Date.now())) return;
    void invoke("hang_report", { kind, ms: Math.round(ms), detail }).catch(() => {});
  };

  const types = (typeof PerformanceObserver !== "undefined" && PerformanceObserver.supportedEntryTypes) || [];
  if (types.includes("longtask")) {
    try {
      new PerformanceObserver((list) => {
        for (const e of list.getEntries()) if (e.duration >= HANG_REPORT_MS) report("longtask", e.duration, e.name);
      }).observe({ type: "longtask", buffered: true });
      return;
    } catch {
      // fall through to the frame-gap detector
    }
  }

  // Fallback: a slow timer. The main JS thread was blocked for as long as a
  // tick comes late. It must NOT be a requestAnimationFrame loop: that made the
  // webview draw every frame (up to 120 a second) for as long as Even was in
  // front, even with nothing changing on screen. Timers are throttled in a
  // hidden window, so the clock restarts whenever visibility or focus changes.
  let prev = 0;
  let timer: ReturnType<typeof setInterval> | null = null;
  const tick = () => {
    if (!windowFocused()) {
      if (timer) clearInterval(timer);
      timer = null;
      return;
    }
    const now = performance.now();
    const late = lateBy(prev, now);
    if (late && document.visibilityState === "visible") report("timer-gap", late);
    prev = now;
  };
  const run = () => {
    prev = performance.now();
    if (!timer) timer = setInterval(tick, HANG_TICK_MS);
  };
  document.addEventListener("visibilitychange", () => {
    prev = performance.now();
  });
  onWindowFocus(run);
  run();
}
