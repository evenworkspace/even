import { describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));

import { tidyHeadline, undoablePass, type TidyReport, type TidyStatus } from "@/lib/memory";

const DAY = 86_400_000;
const pass = (id: string, tsMs: number, extra: Partial<TidyReport> = {}): TidyReport => ({
  id,
  tsMs,
  trigger: "scheduled",
  engine: "none",
  changed: true,
  condensed: 3,
  closed: 1,
  stale: 0,
  promoted: 0,
  followUpsClosed: 0,
  conflicts: 0,
  contextBefore: 2500,
  contextAfter: 1200,
  note: "I tidied my memory: condensed 3 old journal notes into a short summary.",
  items: [],
  undone: false,
  ...extra,
});
const status = (passes: TidyReport[], lastRunMs = 0): TidyStatus => ({
  config: { enabled: true, time: "03:30", lastSlotMs: 0, lastRunMs, lastError: "" },
  running: false,
  passes,
  flags: [],
  summary: "",
  archived: 0,
});

describe("memory tidy helpers", () => {
  it("offers undo only for the newest pass not yet undone, within 7 days", () => {
    const now = 100 * DAY;
    expect(undoablePass([], now)).toBeNull();
    expect(undoablePass([pass("b", now - DAY), pass("a", now - 2 * DAY)], now)?.id).toBe("b");
    expect(undoablePass([pass("b", now - DAY, { undone: true }), pass("a", now - 2 * DAY)], now)?.id).toBe("a");
    expect(undoablePass([pass("a", now - 8 * DAY)], now)).toBeNull();
  });

  it("says when memory was last tidied", () => {
    expect(tidyHeadline(null)).toBe("Not tidied yet");
    expect(tidyHeadline(status([]))).toBe("Not tidied yet");
    expect(tidyHeadline(status([], Date.now() - 5 * 60_000))).toBe("Checked 5m ago, nothing to tidy");
    expect(tidyHeadline(status([pass("a", Date.now() - 2 * 3_600_000)]))).toBe("Tidied 2h ago");
  });
});
