import { describe, expect, it, vi } from "vitest";
import {
  MIN_COLS,
  MIN_ROWS,
  dividerDragging,
  onDividerDragEnd,
  sameSize,
  setDividerDragging,
  targetSize,
} from "./termSize";

describe("targetSize", () => {
  it("keeps the current size while the host is hidden", () => {
    expect(targetSize({ cols: 120, rows: 40 }, false)).toBeNull();
  });

  it("ignores missing and non-finite proposals", () => {
    expect(targetSize(undefined, true)).toBeNull();
    expect(targetSize({ cols: NaN, rows: 30 }, true)).toBeNull();
    expect(targetSize({ cols: Infinity, rows: 30 }, true)).toBeNull();
  });

  it("refuses slivers that would garble a running TUI", () => {
    expect(targetSize({ cols: 11, rows: 6 }, true)).toBeNull();
    expect(targetSize({ cols: 2, rows: 1 }, true)).toBeNull();
    expect(targetSize({ cols: 120, rows: MIN_ROWS - 1 }, true)).toBeNull();
  });

  it("accepts real sizes, including the floor itself", () => {
    expect(targetSize({ cols: 120, rows: 40 }, true)).toEqual({ cols: 120, rows: 40 });
    expect(targetSize({ cols: MIN_COLS, rows: MIN_ROWS }, true)).toEqual({ cols: MIN_COLS, rows: MIN_ROWS });
  });
});

describe("sameSize", () => {
  it("compares both dimensions and treats unknown as different", () => {
    expect(sameSize({ cols: 80, rows: 24 }, { cols: 80, rows: 24 })).toBe(true);
    expect(sameSize({ cols: 80, rows: 24 }, { cols: 80, rows: 25 })).toBe(false);
    expect(sameSize(null, { cols: 80, rows: 24 })).toBe(false);
  });
});

describe("divider drags", () => {
  it("fires drag-end once the last overlapping drag releases", () => {
    const end = vi.fn();
    const off = onDividerDragEnd(end);
    setDividerDragging(true);
    setDividerDragging(true);
    expect(dividerDragging()).toBe(true);
    setDividerDragging(false);
    expect(end).not.toHaveBeenCalled();
    setDividerDragging(false);
    expect(dividerDragging()).toBe(false);
    expect(end).toHaveBeenCalledTimes(1);
    off();
  });

  it("never goes negative on an unmatched release", () => {
    setDividerDragging(false);
    expect(dividerDragging()).toBe(false);
    setDividerDragging(true);
    expect(dividerDragging()).toBe(true);
    setDividerDragging(false);
  });
});
