import { readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it, vi } from "vitest";

// windowFocus touches the Tauri window API at import time.
vi.mock("@/lib/windowFocus", () => ({ windowFocused: () => true, onWindowFocus: () => () => {} }));

import { makeHangGate, HANG_TICK_MS, lateBy } from "./hangWatch";

describe("makeHangGate", () => {
  it("ignores stalls under the threshold", () => {
    const gate = makeHangGate(500, 5000);
    expect(gate(499, 0)).toBe(false);
    expect(gate(500, 0)).toBe(true);
  });

  it("rate limits reports, then lets the next one through", () => {
    const gate = makeHangGate(500, 5000);
    expect(gate(800, 1000)).toBe(true);
    expect(gate(2000, 3000)).toBe(false);
    expect(gate(2000, 5999)).toBe(false);
    expect(gate(900, 6000)).toBe(true);
  });
});

describe("the timer fallback", () => {
  it("reports only ticks that came a hang late", () => {
    expect(lateBy(1000, 1000 + HANG_TICK_MS)).toBe(0);
    expect(lateBy(1000, 1000 + HANG_TICK_MS + 400)).toBe(0);
    expect(lateBy(1000, 1000 + HANG_TICK_MS + 900)).toBe(900);
  });

  it("never drives the page with an animation frame loop", () => {
    const src = readFileSync(join(process.cwd(), "src/lib/hangWatch.ts"), "utf8");
    expect(src).not.toMatch(/requestAnimationFrame\(/);
  });
});
