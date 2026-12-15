// The parts of the stage views that are decisions, not drawing: how a table
// sorts and filters, what a chart tooltip says, where a zoomed image may pan,
// and which lines a diff changed. No DOM here, so all of it is tested.

import type { StageChart } from "@/lib/stage";

/* ---------- numbers ---------- */

const CURRENCY = new Set(["$", "€", "£", "¥", "₹", "₦", "₩", "R$", "KSh"]);

/** 1234 → "1,234", 1250000 → "1.25M". Units that are currency go first. */
export function formatValue(v: number | null | undefined, unit?: string): string {
  if (v === null || v === undefined || !Number.isFinite(v)) return "–";
  const abs = Math.abs(v);
  let body: string;
  if (abs >= 1e9) body = `${trim(v / 1e9)}B`;
  else if (abs >= 1e6) body = `${trim(v / 1e6)}M`;
  else if (abs >= 1e4) body = `${trim(v / 1e3)}K`;
  else body = v.toLocaleString("en-US", { maximumFractionDigits: abs < 1 && abs > 0 ? 3 : 2 });
  if (!unit) return body;
  if (CURRENCY.has(unit)) return v < 0 ? `-${unit}${body.slice(1)}` : `${unit}${body}`;
  return unit === "%" ? `${body}%` : `${body} ${unit}`;
}

function trim(n: number): string {
  return String(Number(n.toFixed(2)));
}

/** Round axis ticks that cover [min, max]. */
export function niceTicks(min: number, max: number, count = 4): number[] {
  if (!Number.isFinite(min) || !Number.isFinite(max)) return [0];
  if (min === max) {
    if (min === 0) return [0, 1];
    min = Math.min(0, min);
    max = Math.max(0, max);
  }
  const span = max - min;
  const raw = span / Math.max(1, count);
  const mag = 10 ** Math.floor(Math.log10(raw));
  const norm = raw / mag;
  const step = (norm <= 1 ? 1 : norm <= 2 ? 2 : norm <= 2.5 ? 2.5 : norm <= 5 ? 5 : 10) * mag;
  const start = Math.floor(min / step) * step;
  const end = Math.ceil(max / step) * step;
  const out: number[] = [];
  for (let t = start; t <= end + step / 2; t += step) out.push(Number(t.toPrecision(12)));
  return out;
}

/* ---------- charts ---------- */

/** The colours a chart draws with, all theme tokens so light, dark and
 *  custom themes follow. The first series is the plain foreground. */
export const SERIES_COLORS = [
  "var(--foreground)",
  "var(--primary)",
  "var(--info)",
  "var(--warning)",
  "var(--destructive)",
  "var(--muted-foreground)",
  "var(--success)",
] as const;

export function seriesColor(i: number): string {
  return SERIES_COLORS[((i % SERIES_COLORS.length) + SERIES_COLORS.length) % SERIES_COLORS.length];
}

/** Slices after the palette runs out repeat it, a little lighter. */
export function sliceOpacity(i: number): number {
  return i < SERIES_COLORS.length ? 0.85 : 0.5;
}

/** The y range the visible series need. Bars and areas start at zero; a
 *  line hugs its data so small moves stay visible. */
export function chartDomain(chart: StageChart, hidden: ReadonlySet<number>): { min: number; max: number } {
  let min = Infinity;
  let max = -Infinity;
  chart.series.forEach((s, si) => {
    if (hidden.has(si)) return;
    for (const v of s.values) {
      if (v === null) continue;
      if (v < min) min = v;
      if (v > max) max = v;
    }
  });
  if (min === Infinity) return { min: 0, max: 1 };
  if (chart.type !== "line") {
    min = Math.min(0, min);
    max = Math.max(0, max);
  }
  if (min === max) max = min + 1;
  return { min, max };
}

export type TooltipRow = { name: string; value: string; color: string; seriesIndex: number };
export type ChartTooltip = { label: string; rows: TooltipRow[]; total?: string };

/** What the tooltip says for one label: every visible series at that point.
 *  A pie slice also shows its share of the whole. */
export function chartTooltip(chart: StageChart, index: number, hidden: ReadonlySet<number> = new Set()): ChartTooltip | null {
  if (index < 0 || index >= chart.labels.length) return null;
  const label = chart.labels[index];
  if (chart.type === "pie" || chart.type === "donut") {
    const values = chart.series[0].values;
    const visibleTotal = values.reduce<number>((sum, v, i) => sum + (hidden.has(i) ? 0 : (v ?? 0)), 0);
    const v = values[index] ?? 0;
    const pct = visibleTotal > 0 && !hidden.has(index) ? Math.round((v / visibleTotal) * 1000) / 10 : 0;
    return {
      label,
      rows: [{ name: chart.series[0].name, value: formatValue(v, chart.unit), color: seriesColor(index), seriesIndex: 0 }],
      total: `${pct}% of ${formatValue(visibleTotal, chart.unit)}`,
    };
  }
  const rows: TooltipRow[] = [];
  chart.series.forEach((s, si) => {
    if (hidden.has(si)) return;
    rows.push({ name: s.name, value: formatValue(s.values[index], chart.unit), color: seriesColor(si), seriesIndex: si });
  });
  return { label, rows };
}

/** The label slot under x, for a chart whose slots are equal width. */
export function nearestIndex(x: number, left: number, width: number, count: number): number {
  if (count <= 0 || width <= 0) return -1;
  const slot = width / count;
  const i = Math.floor((x - left) / slot);
  return Math.max(0, Math.min(count - 1, i));
}

/** Arrow keys walk the points. Home and End jump. Other keys change nothing. */
export function stepIndex(current: number, key: string, count: number): number {
  if (count <= 0) return -1;
  if (key === "Home") return 0;
  if (key === "End") return count - 1;
  if (key === "ArrowRight" || key === "ArrowDown") return current < 0 ? 0 : Math.min(count - 1, current + 1);
  if (key === "ArrowLeft" || key === "ArrowUp") return current < 0 ? count - 1 : Math.max(0, current - 1);
  return current;
}

/** Turn one series on or off. The last visible one stays on. */
export function toggleSeries(hidden: ReadonlySet<number>, i: number, count: number): Set<number> {
  const next = new Set(hidden);
  if (next.has(i)) next.delete(i);
  else if (count - next.size > 1) next.add(i);
  return next;
}

export type Slice = { index: number; start: number; end: number; share: number };

/** Angles (radians, clockwise from 12 o'clock) for each visible slice. */
export function pieSlices(values: readonly (number | null)[], hidden: ReadonlySet<number> = new Set()): Slice[] {
  const total = values.reduce<number>((sum, v, i) => sum + (hidden.has(i) ? 0 : Math.max(0, v ?? 0)), 0);
  if (total <= 0) return [];
  const out: Slice[] = [];
  let angle = 0;
  values.forEach((v, i) => {
    if (hidden.has(i)) return;
    const share = Math.max(0, v ?? 0) / total;
    if (share <= 0) return;
    const end = angle + share * Math.PI * 2;
    out.push({ index: i, start: angle, end, share });
    angle = end;
  });
  return out;
}

/** An SVG path for a pie slice, or a donut ring segment when inner > 0. */
export function arcPath(cx: number, cy: number, r: number, inner: number, start: number, end: number): string {
  const full = end - start >= Math.PI * 2 - 1e-6;
  if (full) end = start + Math.PI * 2 - 1e-4;
  const pt = (radius: number, a: number) => `${cx + radius * Math.sin(a)} ${cy - radius * Math.cos(a)}`;
  const large = end - start > Math.PI ? 1 : 0;
  if (inner <= 0) {
    return `M ${cx} ${cy} L ${pt(r, start)} A ${r} ${r} 0 ${large} 1 ${pt(r, end)} Z`;
  }
  return `M ${pt(r, start)} A ${r} ${r} 0 ${large} 1 ${pt(r, end)} L ${pt(inner, end)} A ${inner} ${inner} 0 ${large} 0 ${pt(inner, start)} Z`;
}

/** Which slice an angle (radians from 12 o'clock, clockwise) falls in. */
export function sliceAt(slices: readonly Slice[], angle: number): number {
  const a = ((angle % (Math.PI * 2)) + Math.PI * 2) % (Math.PI * 2);
  const hit = slices.find((s) => a >= s.start && a < s.end);
  return hit ? hit.index : -1;
}

/** Points of a sparkline in a w×h box. */
export function sparkPoints(values: readonly number[], w: number, h: number, pad = 2): string {
  if (values.length < 2) return "";
  const min = Math.min(...values);
  const max = Math.max(...values);
  const span = max - min || 1;
  return values
    .map((v, i) => {
      const x = pad + (i / (values.length - 1)) * (w - pad * 2);
      const y = pad + ((max - v) / span) * (h - pad * 2);
      return `${round(x)},${round(y)}`;
    })
    .join(" ");
}

function round(n: number): number {
  return Math.round(n * 100) / 100;
}

/** A delta reads as good or bad from the stat's own direction. */
export function deltaTone(trend: "up" | "down" | "flat" | null, good: "up" | "down"): "good" | "bad" | "neutral" {
  if (!trend || trend === "flat") return "neutral";
  return trend === good ? "good" : "bad";
}

/* ---------- tables ---------- */

/** Show the filter box once a table has more rows than this. */
export const TABLE_FILTER_MIN = 10;

export type SortDir = "asc" | "desc";
export type TableSort = { col: number; dir: SortDir } | null;

/** A number inside a cell, ignoring currency, commas, and a trailing % or unit.
 *  Null when the cell is not a number. */
export function cellNumber(cell: string): number | null {
  const t = cell.trim();
  if (!t) return null;
  const m = /^\(?([-+−]?)\s*[$€£¥₹₦]?\s*([0-9][0-9,]*(?:\.[0-9]+)?|\.[0-9]+)\s*(%|[kKmMbB]|[a-zA-Z]{1,4})?\)?$/.exec(t);
  if (!m) return null;
  let n = Number(m[2].replace(/,/g, ""));
  if (!Number.isFinite(n)) return null;
  const suffix = m[3] ?? "";
  if (/^[kK]$/.test(suffix)) n *= 1e3;
  else if (/^[mM]$/.test(suffix)) n *= 1e6;
  else if (/^[bB]$/.test(suffix)) n *= 1e9;
  if (m[1] === "-" || m[1] === "−" || (t.startsWith("(") && t.endsWith(")"))) n = -n;
  return n;
}

function cellDate(cell: string): number | null {
  const t = cell.trim();
  if (!/^\d{4}-\d{2}-\d{2}/.test(t)) return null;
  const ms = Date.parse(t);
  return Number.isFinite(ms) ? ms : null;
}

const collator = new Intl.Collator(undefined, { numeric: true, sensitivity: "base" });

/** Compare two cells: numbers as numbers, ISO dates as dates, the rest as
 *  text (with 2 before 10). Empty cells sort last either way. */
export function compareCells(a: string, b: string): number {
  const ea = !a.trim();
  const eb = !b.trim();
  if (ea || eb) return ea === eb ? 0 : ea ? 1 : -1;
  const da = cellDate(a);
  const db = cellDate(b);
  if (da !== null && db !== null) return da - db;
  const na = cellNumber(a);
  const nb = cellNumber(b);
  if (na !== null && nb !== null) return na - nb;
  return collator.compare(a.trim(), b.trim());
}

/** Rows in sort order. Stable, so equal cells keep the order they came in.
 *  Empty cells stay at the bottom whichever way the column sorts. */
export function sortRows(rows: readonly string[][], sort: TableSort): string[][] {
  if (!sort) return rows.slice();
  const { col, dir } = sort;
  const sign = dir === "asc" ? 1 : -1;
  return rows
    .map((row, i) => ({ row, i }))
    .sort((x, y) => {
      const a = x.row[col] ?? "";
      const b = y.row[col] ?? "";
      const ea = !a.trim();
      const eb = !b.trim();
      if (ea || eb) return ea === eb ? x.i - y.i : ea ? 1 : -1;
      return compareCells(a, b) * sign || x.i - y.i;
    })
    .map((x) => x.row);
}

/** Header click: unsorted → ascending → descending → unsorted. */
export function nextSort(current: TableSort, col: number): TableSort {
  if (!current || current.col !== col) return { col, dir: "asc" };
  if (current.dir === "asc") return { col, dir: "desc" };
  return null;
}

/** Rows that contain every word of the query, in any cell. */
export function filterRows(rows: readonly string[][], query: string): string[][] {
  const words = query.trim().toLowerCase().split(/\s+/).filter(Boolean);
  if (!words.length) return rows.slice();
  return rows.filter((row) => {
    const hay = row.join("\u0000").toLowerCase();
    return words.every((w) => hay.includes(w));
  });
}

/* ---------- images ---------- */

export const ZOOM_MAX = 4;
export const ZOOM_STEP = 2.5;

export type View = { scale: number; x: number; y: number };

/** Keep a zoomed image covering its frame: it cannot be dragged so far that
 *  empty space opens on a side it fills. An image smaller than the frame
 *  stays centred on that axis. */
export function clampPan(view: View, content: { w: number; h: number }, frame: { w: number; h: number }): View {
  const w = content.w * view.scale;
  const h = content.h * view.scale;
  const maxX = Math.max(0, (w - frame.w) / 2);
  const maxY = Math.max(0, (h - frame.h) / 2);
  // + 0 turns -0 into 0.
  return { scale: view.scale, x: clamp(view.x, -maxX, maxX) + 0, y: clamp(view.y, -maxY, maxY) + 0 };
}

/** Zoom to `scale` keeping the point under the cursor (frame-centred coords) still. */
export function zoomAt(view: View, scale: number, px: number, py: number): View {
  const s = clamp(scale, 1, ZOOM_MAX);
  const k = s / view.scale;
  return { scale: s, x: px - (px - view.x) * k, y: py - (py - view.y) * k };
}

/** Fit content of w×h inside a frame, never scaling up past natural size. */
export function fitSize(content: { w: number; h: number }, frame: { w: number; h: number }): { w: number; h: number } {
  if (content.w <= 0 || content.h <= 0) return { w: 0, h: 0 };
  const k = Math.min(1, frame.w / content.w, frame.h / content.h);
  return { w: content.w * k, h: content.h * k };
}

function clamp(n: number, lo: number, hi: number): number {
  return Math.min(hi, Math.max(lo, n));
}

/* ---------- media ---------- */

/** 75.4 → "1:15", 3725 → "1:02:05". Unknown durations are "". */
export function formatDuration(seconds: number): string {
  if (!Number.isFinite(seconds) || seconds < 0) return "";
  const s = Math.round(seconds);
  const h = Math.floor(s / 3600);
  const m = Math.floor((s % 3600) / 60);
  const sec = String(s % 60).padStart(2, "0");
  return h ? `${h}:${String(m).padStart(2, "0")}:${sec}` : `${m}:${sec}`;
}

/** The last part of a path or url, for a player's title. */
export function mediaName(src: string): string {
  if (src.startsWith("data:")) return "";
  const clean = src.split(/[?#]/)[0].replace(/\/+$/, "");
  const name = clean.slice(clean.lastIndexOf("/") + 1);
  try {
    return decodeURIComponent(name);
  } catch {
    return name;
  }
}

/* ---------- diff ---------- */

export type DiffLine = { type: "same" | "add" | "del"; text: string; a: number | null; b: number | null };

/** The cells the line diff may compare. Past this it shows the two sides
 *  as one removal and one addition rather than freeze the window. */
export const DIFF_MAX_CELLS = 4_000_000;

/** A line diff (longest common subsequence). Line numbers are 1-based. */
export function lineDiff(before: string, after: string): DiffLine[] {
  const a = before === "" ? [] : before.split("\n");
  const b = after === "" ? [] : after.split("\n");
  let start = 0;
  while (start < a.length && start < b.length && a[start] === b[start]) start++;
  let endA = a.length;
  let endB = b.length;
  while (endA > start && endB > start && a[endA - 1] === b[endB - 1]) {
    endA--;
    endB--;
  }
  const out: DiffLine[] = [];
  for (let i = 0; i < start; i++) out.push({ type: "same", text: a[i], a: i + 1, b: i + 1 });
  const midA = a.slice(start, endA);
  const midB = b.slice(start, endB);
  const n = midA.length;
  const m = midB.length;
  if (n * m > DIFF_MAX_CELLS) {
    midA.forEach((text, i) => out.push({ type: "del", text, a: start + i + 1, b: null }));
    midB.forEach((text, j) => out.push({ type: "add", text, a: null, b: start + j + 1 }));
  } else {
    const lcs: Uint32Array[] = Array.from({ length: n + 1 }, () => new Uint32Array(m + 1));
    for (let i = n - 1; i >= 0; i--) {
      for (let j = m - 1; j >= 0; j--) {
        lcs[i][j] = midA[i] === midB[j] ? lcs[i + 1][j + 1] + 1 : Math.max(lcs[i + 1][j], lcs[i][j + 1]);
      }
    }
    let i = 0;
    let j = 0;
    while (i < n || j < m) {
      if (i < n && j < m && midA[i] === midB[j]) {
        out.push({ type: "same", text: midA[i], a: start + i + 1, b: start + j + 1 });
        i++;
        j++;
      } else if (i < n && (j >= m || lcs[i + 1][j] >= lcs[i][j + 1])) {
        // Removals before additions, as git shows them.
        out.push({ type: "del", text: midA[i], a: start + i + 1, b: null });
        i++;
      } else {
        out.push({ type: "add", text: midB[j], a: null, b: start + j + 1 });
        j++;
      }
    }
  }
  for (let i = endA, j = endB; i < a.length; i++, j++) out.push({ type: "same", text: a[i], a: i + 1, b: j + 1 });
  return out;
}

export function diffCounts(lines: readonly DiffLine[]): { added: number; removed: number } {
  let added = 0;
  let removed = 0;
  for (const l of lines) {
    if (l.type === "add") added++;
    else if (l.type === "del") removed++;
  }
  return { added, removed };
}

/* ---------- checklist ---------- */

export function checklistProgress(items: readonly { done: boolean }[]): { done: number; total: number; pct: number } {
  const done = items.filter((i) => i.done).length;
  const total = items.length;
  return { done, total, pct: total ? Math.round((done / total) * 100) : 0 };
}

/* ---------- links ---------- */

/** "https://www.example.com/a/b" → "example.com". */
export function hostOf(url: string): string {
  try {
    return new URL(url).hostname.replace(/^www\./, "");
  } catch {
    return "";
  }
}

/** Columns whose filled cells are mostly numbers. They align right. */
export function numericColumns(columns: readonly string[], rows: readonly string[][]): boolean[] {
  return columns.map((_, c) => {
    let filled = 0;
    let numbers = 0;
    for (const row of rows) {
      const cell = (row[c] ?? "").trim();
      if (!cell) continue;
      filled++;
      if (cellNumber(cell) !== null) numbers++;
    }
    return filled > 0 && numbers / filled >= 0.8;
  });
}
