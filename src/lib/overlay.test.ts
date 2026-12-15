import { beforeAll, describe, expect, it, vi } from "vitest";
import { overlayCovers, overlayFreezeCovers, overlayHides, pushOverlay } from "@/lib/overlay";

beforeAll(() => {
  vi.stubGlobal("requestAnimationFrame", () => 0);
});

describe("a popup over a browser that is already hidden", () => {
  it("is told apart from a popup over a live one", () => {
    const pane = { left: 100, top: 100, right: 500, bottom: 500 };
    const modal = pushOverlay(null);
    expect(overlayFreezeCovers(pane)).toBe(true);
    expect(overlayHides(pane)).toBe(false); // live: worth a snapshot
    const assistant = pushOverlay(null, false);
    expect(overlayHides(pane)).toBe(true); // hidden: never bring it back
    modal.release();
    assistant.release();
    expect(overlayCovers(pane)).toBe(false);
  });
});
