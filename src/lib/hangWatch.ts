import { invoke } from "@tauri-apps/api/core";
import { onWindowFocus, windowFocused } from "@/lib/windowFocus";

// Webview half of the hang recorder (src-tauri/src/hangs.rs). Long JS tasks or,
// where WebKit lacks the `longtask` entry type, gaps between animation frames
// while the document is visible are reported to Rust, which appends them to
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

  // Frame-gap fallback: one rAF callback per frame, so a gap between two
  // callbacks is time the main JS thread could not render. Hidden documents
  // stop rAF entirely, so the clock restarts on every visibility change. The
  // loop only runs while the Even window is key (the hangs we chase happen
  // while you use it), so a backgrounded app does not wake every frame.
  let prev = 0;
  let running = false;
  const frame = (t: number) => {
    if (!windowFocused()) {
      running = false;
      prev = 0;
      return;
    }
    if (prev && document.visibilityState === "visible" && t - prev > HANG_REPORT_MS) report("frame-gap", t - prev);
    prev = t;
    requestAnimationFrame(frame);
  };
  const run = () => {
    if (running) return;
    running = true;
    prev = 0;
    requestAnimationFrame(frame);
  };
  document.addEventListener("visibilitychange", () => {
    prev = 0;
  });
  onWindowFocus(run);
  run();
}
