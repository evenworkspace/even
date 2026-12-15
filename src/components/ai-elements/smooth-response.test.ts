import { describe, expect, it } from "vitest";
import { PAINT_MS, shouldPaint } from "./smooth-response";

// The reveal used to re-render the reply's markdown on every animation frame,
// which kept the main thread busy and made typing lag while a reply streamed.
describe("smooth reveal pacing", () => {
  it("paints at most every PAINT_MS while text is still coming", () => {
    const frames = Array.from({ length: 60 }, (_, i) => i * 16.7); // one second at 60 fps
    let lastPaint = 0;
    let paints = 0;
    for (const now of frames) {
      if (shouldPaint(now, lastPaint, 10, 1000)) {
        lastPaint = now;
        paints++;
      }
    }
    expect(paints).toBeLessThanOrEqual(Math.ceil(1000 / PAINT_MS));
    expect(paints).toBeGreaterThan(10); // still reads as typing
  });

  it("always paints the frame that shows the last of the text", () => {
    expect(shouldPaint(5, 0, 1000, 1000)).toBe(true);
  });
});
