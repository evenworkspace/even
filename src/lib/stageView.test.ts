import { describe, expect, it } from "vitest";
import type { StageChart } from "@/lib/stage";
import {
  DIFF_MAX_CELLS,
  arcPath,
  cellNumber,
  chartDomain,
  chartTooltip,
  checklistProgress,
  clampPan,
  compareCells,
  deltaTone,
  diffCounts,
  filterRows,
  fitSize,
  formatDuration,
  formatValue,
  hostOf,
  lineDiff,
  mediaName,
  nearestIndex,
  nextSort,
  niceTicks,
  numericColumns,
  pieSlices,
  seriesColor,
  sliceAt,
  sortRows,
  sparkPoints,
  stepIndex,
  toggleSeries,
  zoomAt,
} from "@/lib/stageView";

const two: StageChart = {
  type: "line",
  labels: ["Jan", "Feb", "Mar"],
  series: [
    { name: "Revenue", values: [10, 20, null] },
    { name: "Costs", values: [5, 6, 7] },
  ],
  unit: "$",
};

describe("numbers", () => {
  it("formats compact values with units", () => {
    expect(formatValue(1234)).toBe("1,234");
    expect(formatValue(12_500)).toBe("12.5K");
    expect(formatValue(1_250_000)).toBe("1.25M");
    expect(formatValue(3e9)).toBe("3B");
    expect(formatValue(0.1234)).toBe("0.123");
    expect(formatValue(42, "$")).toBe("$42");
    expect(formatValue(-42, "$")).toBe("-$42");
    expect(formatValue(12, "%")).toBe("12%");
    expect(formatValue(3, "kg")).toBe("3 kg");
    expect(formatValue(null)).toBe("–");
  });

  it("makes round ticks that cover the range", () => {
    expect(niceTicks(0, 100, 4)).toEqual([0, 25, 50, 75, 100]);
    expect(niceTicks(0, 7, 4)).toEqual([0, 2, 4, 6, 8]);
    expect(niceTicks(-3, 3, 3)).toEqual([-4, -2, 0, 2, 4]);
    expect(niceTicks(0, 0)).toEqual([0, 1]);
    const t = niceTicks(95, 105, 4);
    expect(t[0]).toBeLessThanOrEqual(95);
    expect(t[t.length - 1]).toBeGreaterThanOrEqual(105);
  });
});

describe("chart tooltips and legend", () => {
  it("lists every visible series at a label, with the series name", () => {
    const tip = chartTooltip(two, 1);
    expect(tip).toEqual({
      label: "Feb",
      rows: [
        { name: "Revenue", value: "$20", color: seriesColor(0), seriesIndex: 0 },
        { name: "Costs", value: "$6", color: seriesColor(1), seriesIndex: 1 },
      ],
    });
    expect(chartTooltip(two, 2)?.rows[0].value).toBe("–");
    expect(chartTooltip(two, 1, new Set([0]))?.rows.map((r) => r.name)).toEqual(["Costs"]);
    expect(chartTooltip(two, -1)).toBeNull();
    expect(chartTooltip(two, 3)).toBeNull();
  });

  it("gives a pie slice its share of the visible total", () => {
    const pie: StageChart = { type: "pie", labels: ["A", "B", "C"], series: [{ name: "Visits", values: [1, 1, 2] }] };
    expect(chartTooltip(pie, 2)?.total).toBe("50% of 4");
    expect(chartTooltip(pie, 2, new Set([0]))?.total).toBe("66.7% of 3");
  });

  it("hugs a line's data but starts bars at zero", () => {
    const line: StageChart = { type: "line", labels: ["a", "b"], series: [{ name: "s", values: [95, 105] }] };
    expect(chartDomain(line, new Set())).toEqual({ min: 95, max: 105 });
    expect(chartDomain({ ...line, type: "bar" }, new Set())).toEqual({ min: 0, max: 105 });
    expect(chartDomain(two, new Set([0]))).toEqual({ min: 5, max: 7 });
    expect(chartDomain(two, new Set([0, 1]))).toEqual({ min: 0, max: 1 });
  });

  it("finds the label under the pointer and walks with the keys", () => {
    expect(nearestIndex(5, 0, 300, 3)).toBe(0);
    expect(nearestIndex(150, 0, 300, 3)).toBe(1);
    expect(nearestIndex(999, 0, 300, 3)).toBe(2);
    expect(nearestIndex(-10, 0, 300, 3)).toBe(0);
    expect(nearestIndex(10, 0, 300, 0)).toBe(-1);
    expect(stepIndex(-1, "ArrowRight", 3)).toBe(0);
    expect(stepIndex(2, "ArrowRight", 3)).toBe(2);
    expect(stepIndex(-1, "ArrowLeft", 3)).toBe(2);
    expect(stepIndex(1, "Home", 3)).toBe(0);
    expect(stepIndex(1, "End", 3)).toBe(2);
    expect(stepIndex(1, "a", 3)).toBe(1);
  });

  it("toggles a series but keeps the last one on", () => {
    let hidden = toggleSeries(new Set(), 0, 2);
    expect([...hidden]).toEqual([0]);
    hidden = toggleSeries(hidden, 1, 2);
    expect([...hidden]).toEqual([0]);
    expect([...toggleSeries(hidden, 0, 2)]).toEqual([]);
  });
});

describe("pie geometry", () => {
  it("splits the circle by share and skips hidden slices", () => {
    const s = pieSlices([1, 1, 2]);
    expect(s.map((x) => x.share)).toEqual([0.25, 0.25, 0.5]);
    expect(s[2].end).toBeCloseTo(Math.PI * 2);
    expect(pieSlices([1, 1, 2], new Set([2])).map((x) => x.share)).toEqual([0.5, 0.5]);
    expect(pieSlices([0, 0])).toEqual([]);
    expect(sliceAt(s, 0.1)).toBe(0);
    expect(sliceAt(s, Math.PI * 1.5)).toBe(2);
    expect(sliceAt(s, -0.1)).toBe(2);
  });

  it("draws a wedge or a ring segment", () => {
    expect(arcPath(50, 50, 40, 0, 0, Math.PI / 2)).toMatch(/^M 50 50 L 50 10 A 40 40 0 0 1 90 50/);
    const ring = arcPath(50, 50, 40, 20, 0, Math.PI);
    expect(ring).toContain("A 20 20 0 0 0");
    expect(arcPath(50, 50, 40, 0, 0, Math.PI * 2)).toContain(" 1 1 ");
  });

  it("draws a sparkline inside its box", () => {
    expect(sparkPoints([1], 10, 10)).toBe("");
    expect(sparkPoints([0, 10], 12, 12, 1)).toBe("1,11 11,1");
  });

  it("colours a delta by which way is good", () => {
    expect(deltaTone("up", "up")).toBe("good");
    expect(deltaTone("up", "down")).toBe("bad");
    expect(deltaTone("flat", "up")).toBe("neutral");
    expect(deltaTone(null, "up")).toBe("neutral");
  });
});

describe("tables", () => {
  const rows = [
    ["Ada", "$1,200", "2026-03-01"],
    ["bob", "900", "2026-01-15"],
    ["Cy", "", "2025-12-31"],
    ["Dee", "10K", ""],
    ["eve", "(50)", "2026-02-01"],
  ];

  it("reads numbers out of cells", () => {
    expect(cellNumber("$1,200")).toBe(1200);
    expect(cellNumber("12.5%")).toBe(12.5);
    expect(cellNumber("-3")).toBe(-3);
    expect(cellNumber("(50)")).toBe(-50);
    expect(cellNumber("10K")).toBe(10_000);
    expect(cellNumber("2.5M")).toBe(2_500_000);
    expect(cellNumber("3 kg")).toBe(3);
    expect(cellNumber("Ada")).toBeNull();
    expect(cellNumber("2026-01-02")).toBeNull();
    expect(cellNumber("")).toBeNull();
  });

  it("compares numbers, dates, and text with numbers inside", () => {
    expect(compareCells("9", "10")).toBeLessThan(0);
    expect(compareCells("item 2", "item 10")).toBeLessThan(0);
    expect(compareCells("2026-01-02", "2025-12-31")).toBeGreaterThan(0);
    expect(compareCells("apple", "Banana")).toBeLessThan(0);
    expect(compareCells("", "a")).toBeGreaterThan(0);
  });

  it("sorts by a column either way, empty cells last, and is stable", () => {
    expect(sortRows(rows, { col: 1, dir: "asc" }).map((r) => r[0])).toEqual(["eve", "bob", "Ada", "Dee", "Cy"]);
    expect(sortRows(rows, { col: 1, dir: "desc" }).map((r) => r[0])).toEqual(["Dee", "Ada", "bob", "eve", "Cy"]);
    expect(sortRows(rows, { col: 2, dir: "asc" }).map((r) => r[0])).toEqual(["Cy", "bob", "eve", "Ada", "Dee"]);
    expect(sortRows(rows, { col: 0, dir: "asc" }).map((r) => r[0])).toEqual(["Ada", "bob", "Cy", "Dee", "eve"]);
    expect(sortRows(rows, null)).toEqual(rows);
    const ties = [["a", "1"], ["b", "1"], ["c", "0"]];
    expect(sortRows(ties, { col: 1, dir: "desc" }).map((r) => r[0])).toEqual(["a", "b", "c"]);
  });

  it("cycles a header through ascending, descending, and off", () => {
    expect(nextSort(null, 1)).toEqual({ col: 1, dir: "asc" });
    expect(nextSort({ col: 1, dir: "asc" }, 1)).toEqual({ col: 1, dir: "desc" });
    expect(nextSort({ col: 1, dir: "desc" }, 1)).toBeNull();
    expect(nextSort({ col: 1, dir: "desc" }, 2)).toEqual({ col: 2, dir: "asc" });
  });

  it("filters rows by every word across cells", () => {
    expect(filterRows(rows, "ada").map((r) => r[0])).toEqual(["Ada"]);
    expect(filterRows(rows, "2026 eve").map((r) => r[0])).toEqual(["eve"]);
    expect(filterRows(rows, "  ")).toHaveLength(5);
    expect(filterRows(rows, "nobody")).toEqual([]);
  });

  it("right-aligns columns that are mostly numbers", () => {
    expect(numericColumns(["Name", "Amount", "Date"], rows)).toEqual([false, true, false]);
  });
});

describe("image zoom and pan", () => {
  it("fits without scaling up", () => {
    expect(fitSize({ w: 400, h: 200 }, { w: 200, h: 200 })).toEqual({ w: 200, h: 100 });
    expect(fitSize({ w: 50, h: 50 }, { w: 200, h: 200 })).toEqual({ w: 50, h: 50 });
    expect(fitSize({ w: 0, h: 0 }, { w: 200, h: 200 })).toEqual({ w: 0, h: 0 });
  });

  it("keeps the point under the cursor still while zooming", () => {
    const v = zoomAt({ scale: 1, x: 0, y: 0 }, 2, 50, 20);
    expect(v).toEqual({ scale: 2, x: -50, y: -20 });
    expect(zoomAt(v, 99, 0, 0).scale).toBe(4);
    expect(zoomAt(v, 0.1, 0, 0).scale).toBe(1);
  });

  it("cannot pan past the image edges, and a small axis stays centred", () => {
    const frame = { w: 200, h: 200 };
    const content = { w: 200, h: 100 };
    expect(clampPan({ scale: 2, x: 500, y: 500 }, content, frame)).toEqual({ scale: 2, x: 100, y: 0 });
    expect(clampPan({ scale: 2, x: -500, y: -5 }, content, frame)).toEqual({ scale: 2, x: -100, y: 0 });
    expect(clampPan({ scale: 1, x: 30, y: 30 }, content, frame)).toEqual({ scale: 1, x: 0, y: 0 });
  });
});

describe("media", () => {
  it("formats a duration", () => {
    expect(formatDuration(75.4)).toBe("1:15");
    expect(formatDuration(3725)).toBe("1:02:05");
    expect(formatDuration(0)).toBe("0:00");
    expect(formatDuration(Number.NaN)).toBe("");
    expect(formatDuration(Infinity)).toBe("");
  });

  it("names a file from its path or url", () => {
    expect(mediaName("/Users/me/Music/take%201.mp3")).toBe("take 1.mp3");
    expect(mediaName("https://example.com/a/clip.mp4?x=1")).toBe("clip.mp4");
    expect(mediaName("data:audio/mp3;base64,AAA")).toBe("");
    expect(hostOf("https://www.example.com/a")).toBe("example.com");
    expect(hostOf("nope")).toBe("");
  });
});

describe("diff", () => {
  it("marks added, removed, and kept lines with both line numbers", () => {
    const lines = lineDiff("a\nb\nc\nd", "a\nB\nc\nd\ne");
    expect(lines.map((l) => `${l.type[0]}${l.text}`)).toEqual(["sa", "db", "aB", "sc", "sd", "ae"]);
    expect(lines[2]).toEqual({ type: "add", text: "B", a: null, b: 2 });
    expect(lines[1]).toEqual({ type: "del", text: "b", a: 2, b: null });
    expect(lines[4]).toEqual({ type: "same", text: "d", a: 4, b: 4 });
    expect(diffCounts(lines)).toEqual({ added: 2, removed: 1 });
  });

  it("handles empty sides and identical text", () => {
    expect(lineDiff("", "x\ny").map((l) => l.type)).toEqual(["add", "add"]);
    expect(lineDiff("x", "").map((l) => l.type)).toEqual(["del"]);
    expect(lineDiff("same\ntext", "same\ntext").every((l) => l.type === "same")).toBe(true);
  });

  it("falls back to remove-all add-all when the middle is huge", () => {
    const n = Math.ceil(Math.sqrt(DIFF_MAX_CELLS)) + 2;
    const a = Array.from({ length: n }, (_, i) => `a${i}`).join("\n");
    const b = Array.from({ length: n }, (_, i) => `b${i}`).join("\n");
    const lines = lineDiff(`top\n${a}`, `top\n${b}`);
    expect(lines[0].type).toBe("same");
    expect(diffCounts(lines)).toEqual({ added: n, removed: n });
  });
});

describe("checklist", () => {
  it("counts what is done", () => {
    expect(checklistProgress([{ done: true }, { done: false }, { done: true }])).toEqual({ done: 2, total: 3, pct: 67 });
    expect(checklistProgress([])).toEqual({ done: 0, total: 0, pct: 0 });
  });
});
