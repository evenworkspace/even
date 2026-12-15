import { readFileSync } from "node:fs";
import { join } from "node:path";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { BLINK_FOR_MS, BLINK_MS, startTermCursor } from "./termCursor";

class FakeTerm {
  isConnected = true;
  off = false;
  toggles = 0;
  closest = () => this;
  toggleAttribute() {
    this.off = !this.off;
    this.toggles++;
  }
  removeAttribute() {
    this.off = false;
  }
}

function setup() {
  const on: Record<string, (e: unknown) => void> = {};
  const doc = {
    visibilityState: "visible",
    addEventListener: (t: string, f: (e: unknown) => void) => (on[t] = f),
    removeEventListener: (t: string) => delete on[t],
  };
  const stop = startTermCursor(doc as unknown as Document, () => Date.now());
  return { on, doc, stop };
}

describe("terminal cursor", () => {
  beforeEach(() => vi.useFakeTimers());
  afterEach(() => vi.useRealTimers());

  it("blinks only the focused terminal, and shows the cursor when focus leaves", () => {
    const { on } = setup();
    const t = new FakeTerm();
    on.focusin({ target: t });
    vi.advanceTimersByTime(BLINK_MS);
    expect(t.off).toBe(true);
    on.focusout({});
    expect(t.off).toBe(false);
    const n = t.toggles;
    vi.advanceTimersByTime(BLINK_MS * 10);
    expect(t.toggles).toBe(n);
  });

  it("is solid while you type", () => {
    const { on } = setup();
    const t = new FakeTerm();
    on.focusin({ target: t });
    vi.advanceTimersByTime(BLINK_MS);
    on.keydown({});
    expect(t.off).toBe(false);
  });

  it("rests, solid, after a minute without a key, and a key wakes it", () => {
    const { on } = setup();
    const t = new FakeTerm();
    on.focusin({ target: t });
    vi.advanceTimersByTime(BLINK_FOR_MS + BLINK_MS * 2);
    expect(vi.getTimerCount()).toBe(0);
    expect(t.off).toBe(false);
    on.keydown({});
    vi.advanceTimersByTime(BLINK_MS);
    expect(t.off).toBe(true);
  });

  it("ignores focus outside terminals and stops cleanly", () => {
    const { on, stop } = setup();
    on.focusin({ target: { closest: () => null } });
    expect(vi.getTimerCount()).toBe(0);
    on.focusin({ target: new FakeTerm() });
    stop();
    expect(vi.getTimerCount()).toBe(0);
  });

  it("xterm's endless animation stays off", () => {
    const css = readFileSync(join(process.cwd(), "src/index.css"), "utf8");
    expect(css).toMatch(/\.xterm-cursor-blink \{\s*animation: none !important/);
  });
});
