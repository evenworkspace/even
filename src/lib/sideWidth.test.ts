import { beforeEach, describe, expect, it } from "vitest";
import { fitSide, loadSideWidth, saveSideWidth, SIDE_DEFAULT, SIDE_MIN, sideFromPointer } from "@/lib/sideWidth";

beforeEach(() => localStorage.clear());

describe("the stage and side bar's shared width", () => {
  it("is remembered, and starts from the stage's old size", () => {
    expect(loadSideWidth(1500)).toBe(SIDE_DEFAULT);
    localStorage.setItem("even.ea.stageWidth", "40");
    expect(loadSideWidth(1500)).toBe(600);
    saveSideWidth(512.4);
    expect(loadSideWidth(1500)).toBe(512);
    saveSideWidth(10);
    expect(loadSideWidth(1500)).toBe(SIDE_MIN);
  });

  it("leaves the chat its room, more so with both open", () => {
    expect(fitSide(500, 1500, 1)).toBe(500);
    expect(fitSide(900, 1500, 2)).toBe(560);
    expect(fitSide(900, 800, 2)).toBe(SIDE_MIN);
  });

  it("keeps the dragged edge under the pointer, whichever column it is", () => {
    // Side bar's edge, both open.
    expect(sideFromPointer(1000, 1500, 1500, 1, 2)).toBe(500);
    // Stage's edge with the side bar beside it: the two share the space.
    expect(sideFromPointer(600, 1500, 1500, 2, 2)).toBe(450);
    // Stage alone.
    expect(sideFromPointer(1000, 1500, 1500, 1, 1)).toBe(500);
  });
});
