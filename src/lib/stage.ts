// The assistant stage. A fenced even-stage block in a reply is the contract:
// every engine can emit one, and the desktop turns it into an inline card or
// the single stage beside the chat. The phone keeps the fence in the message
// text. This file is the decisions (parse, follow or pin, search, refresh).
// It does not touch the DOM or the disk.

export const STAGE_KINDS = [
  "table",
  "chart",
  "confirm",
  "audio",
  "video",
  "file",
  "app",
  "image",
  "doc",
  "code",
  "stats",
  "checklist",
  "progress",
  "timeline",
  "list",
  "diff",
  "form",
  "link",
  "embed",
] as const;
export type StageKind = (typeof STAGE_KINDS)[number];

/** Kinds Even draws itself (tool calls, routine runs, task notices) in the
 *  stage look. Never accepted from a reply: parseStageItem and the phone's
 *  parser drop them, so the assistant cannot fake a run or a stop button.
 *  Built by src/lib/stageActivity.ts. */
export const INTERNAL_STAGE_KINDS = ["activity"] as const;
export type InternalStageKind = (typeof INTERNAL_STAGE_KINDS)[number];

export function isInternalStageKind(kind: unknown): kind is InternalStageKind {
  return typeof kind === "string" && (INTERNAL_STAGE_KINDS as readonly string[]).includes(kind);
}

/** A table with more rows than this opens on the stage. Fewer stay in the chat. */
export const TABLE_INLINE_MAX = 8;
/** Lists, checklists, and timelines longer than this open on the stage. */
export const LIST_INLINE_MAX = 8;
/** Code with more lines than this opens on the stage. */
export const CODE_INLINE_LINES = 20;
/** A doc longer than this (characters) opens on the stage. */
export const DOC_INLINE_CHARS = 1200;

/** The app and embed iframes. Scripts may run. The page stays a unique
 *  origin, so it cannot reach the parent, Even's APIs, or the filesystem. */
export const APP_SANDBOX = "allow-scripts";

const MAX_ID = 80;
const MAX_TITLE = 120;
const MAX_APP_HTML = 400_000;
const MAX_FILE_TEXT = 2_000_000;
const MAX_TEXT = 200_000;
const MAX_POINTS = 60;
const MAX_SERIES = 8;
const MAX_ROWS = 200;
const MAX_COLS = 20;
const MAX_LIST = 100;
const MAX_IMAGES = 24;
const MAX_STATS = 12;
const MAX_FIELDS = 20;

export const CHART_TYPES = ["bar", "line", "area", "pie", "donut"] as const;
export type ChartType = (typeof CHART_TYPES)[number];

export type StageTable = { columns: string[]; rows: string[][] };
export type StageSeries = { name: string; values: (number | null)[] };
/** Every chart is labels plus one or more series. pie and donut use the first. */
export type StageChart = { type: ChartType; labels: string[]; series: StageSeries[]; unit?: string };
export type StageConfirm = { text: string; label: string };
export type StageMedia = { src: string };
export type StageFile = { path: string; language: string; text: string };
export type StageApp = { html: string };
export type StageImageOne = { src: string; alt: string; caption: string };
export type StageImage = { images: StageImageOne[] };
export type StageDoc = { markdown: string };
export type StageCode = { language: string; text: string; path: string };
export type Trend = "up" | "down" | "flat";
export type StageStat = {
  label: string;
  value: string;
  delta: string;
  trend: Trend | null;
  /** Which way is good. Up by default, so a fall reads as bad. */
  good: "up" | "down";
  spark: number[];
  hint: string;
};
export type StageStats = { items: StageStat[] };
export type StageChecklist = { items: { text: string; done: boolean }[] };
export type StageProgress = { items: { label: string; value: number; max: number }[] };
export type StageTimeline = { events: { date: string; title: string; text: string }[] };
export type StageListItem = { title: string; subtitle: string; image: string; url: string; meta: string };
export type StageList = { items: StageListItem[] };
export type StageDiff = { before: string; after: string; language: string };
export const FORM_FIELD_TYPES = ["text", "textarea", "number", "email", "date", "select", "checkbox"] as const;
export type FormFieldType = (typeof FORM_FIELD_TYPES)[number];
export type StageFormField = {
  name: string;
  label: string;
  type: FormFieldType;
  options: string[];
  placeholder: string;
  required: boolean;
  value: string;
};
export type StageForm = { fields: StageFormField[]; submit: string };
export type StageLink = { url: string; title: string; description: string; image: string };
export type StageEmbed = { url: string };

export type StageItem = {
  id: string;
  kind: StageKind;
  title: string;
  refresh?: string;
  table?: StageTable;
  chart?: StageChart;
  confirm?: StageConfirm;
  audio?: StageMedia;
  video?: StageMedia;
  file?: StageFile;
  app?: StageApp;
  image?: StageImage;
  doc?: StageDoc;
  code?: StageCode;
  stats?: StageStats;
  checklist?: StageChecklist;
  progress?: StageProgress;
  timeline?: StageTimeline;
  list?: StageList;
  diff?: StageDiff;
  form?: StageForm;
  link?: StageLink;
  embed?: StageEmbed;
};

export type StageSegment =
  | { type: "text"; text: string }
  | { type: "item"; item: StageItem }
  | { type: "saved"; id: string };

export type StageBookmark = {
  id: string;
  title: string;
  kind: StageKind;
  text: string;
  savedMs: number;
  item: StageItem;
};

export type StageEntry = {
  key: string;
  messageId: string;
  id: string;
  /** Set when the block only names a bookmark. Resolved once bookmarks load. */
  savedId?: string;
  item: StageItem | null;
  onStage: boolean;
};

const COLLAPSED_KEY = "even.ea.stageCollapsed";

export function loadStageCollapsed(): boolean {
  try {
    return localStorage.getItem(COLLAPSED_KEY) === "1";
  } catch {
    return false;
  }
}

export function saveStageCollapsed(collapsed: boolean) {
  try {
    localStorage.setItem(COLLAPSED_KEY, collapsed ? "1" : "0");
  } catch {
    /* not remembered */
  }
}

function cleanId(v: unknown): string | null {
  if (typeof v !== "string") return null;
  const id = v.trim();
  if (!id || id.length > MAX_ID) return null;
  if ([...id].some((c) => c.charCodeAt(0) < 32)) return null;
  return id;
}

function cleanTitle(v: unknown, fallback: string): string {
  const raw = typeof v === "string" ? v.trim() : "";
  const title = (raw || fallback).slice(0, MAX_TITLE);
  return title || fallback;
}

function strCell(v: unknown): string {
  if (typeof v === "string") return v;
  if (typeof v === "number" && Number.isFinite(v)) return String(v);
  if (typeof v === "boolean") return v ? "true" : "false";
  if (v == null) return "";
  return "";
}

function obj(v: unknown): Record<string, unknown> | null {
  return v && typeof v === "object" && !Array.isArray(v) ? (v as Record<string, unknown>) : null;
}

/** A trimmed string, cut to max. Numbers become text. Anything else is "". */
function str(v: unknown, max: number): string {
  return strCell(v).trim().slice(0, max);
}

function num(v: unknown): number | null {
  const n = typeof v === "number" ? v : typeof v === "string" && v.trim() ? Number(v) : NaN;
  return Number.isFinite(n) ? n : null;
}

function longText(v: unknown, max = MAX_TEXT): string | null {
  if (typeof v !== "string" || v.length > max) return null;
  return v;
}

function parseTable(v: unknown): StageTable | null {
  if (!v || typeof v !== "object") return null;
  const o = v as { columns?: unknown; rows?: unknown };
  if (!Array.isArray(o.columns) || !Array.isArray(o.rows)) return null;
  const columns = o.columns.slice(0, MAX_COLS).map(strCell);
  if (!columns.length || columns.every((c) => !c.trim())) return null;
  const rows = o.rows.slice(0, MAX_ROWS).map((row) => {
    const cells = Array.isArray(row) ? row : [];
    return columns.map((_, i) => strCell(cells[i]));
  });
  return { columns, rows };
}

/** Two shapes: points of label and value (one series), or labels with
 *  series of name and values. A bad value in a series becomes a gap. */
function parseChart(v: unknown, title = ""): StageChart | null {
  const o = obj(v);
  if (!o) return null;
  const type = o.type as ChartType;
  if (!(CHART_TYPES as readonly string[]).includes(type as string)) return null;
  let labels: string[] = [];
  let series: StageSeries[] = [];
  if (Array.isArray(o.points)) {
    const values: number[] = [];
    for (const p of o.points) {
      const po = obj(p);
      if (!po) continue;
      const label = str(po.label, 40);
      const value = num(po.value);
      if (!label || value === null) continue;
      labels.push(label);
      values.push(value);
      if (labels.length >= MAX_POINTS) break;
    }
    series = [{ name: str(o.name, 40) || title.slice(0, 40) || "Value", values }];
  } else if (Array.isArray(o.labels) && Array.isArray(o.series)) {
    labels = o.labels.slice(0, MAX_POINTS).map((l) => str(l, 40));
    if (labels.some((l) => !l)) return null;
    for (const s of o.series) {
      const so = obj(s);
      if (!so || !Array.isArray(so.values)) continue;
      const values = labels.map((_, i) => num((so.values as unknown[])[i]));
      if (values.every((x) => x === null)) continue;
      series.push({ name: str(so.name, 40) || `Series ${series.length + 1}`, values });
      if (series.length >= MAX_SERIES) break;
    }
  } else {
    return null;
  }
  if (!labels.length || !series.length) return null;
  if (type === "pie" || type === "donut") {
    const first = series[0];
    const keep = labels.map((_, i) => (first.values[i] ?? 0) > 0);
    if (!keep.some(Boolean)) return null;
    labels = labels.filter((_, i) => keep[i]);
    series = [{ name: first.name, values: first.values.filter((_, i) => keep[i]) }];
  }
  const chart: StageChart = { type, labels, series };
  const unit = str(o.unit, 12);
  if (unit) chart.unit = unit;
  return chart;
}

function parseConfirm(v: unknown): StageConfirm | null {
  if (!v || typeof v !== "object") return null;
  const text = (v as { text?: unknown }).text;
  const label = (v as { label?: unknown }).label;
  if (typeof text !== "string" || !text.trim()) return null;
  if (typeof label !== "string" || !label.trim()) return null;
  return { text: text.trim().slice(0, 2000), label: label.trim().slice(0, 80) };
}

export type MediaKind = "audio" | "video" | "image";

/** http(s), a data url of the right kind, or a local path. Anything else is dropped. */
export function mediaSrc(v: unknown, kind?: MediaKind): string | null {
  if (typeof v !== "string") return null;
  const src = v.trim();
  const lower = src.toLowerCase();
  const isData = lower.startsWith("data:");
  if (!src || src.length > (isData ? 300_000 : 2000)) return null;
  if (lower.startsWith("javascript:") || lower.startsWith("vbscript:") || lower.startsWith("blob:")) return null;
  if (isData) {
    const allowed = kind ? new RegExp(`^data:${kind}/`, "i") : /^data:(audio|video)\//i;
    if (!allowed.test(src)) return null;
  }
  return src;
}

/** An http(s) link. Anything else (javascript:, file:, data:) is dropped. */
export function webUrl(v: unknown): string | null {
  if (typeof v !== "string") return null;
  const url = v.trim();
  if (!url || url.length > 2000 || !/^https?:\/\/[^\s/]/i.test(url)) return null;
  try {
    const u = new URL(url);
    if (u.protocol !== "http:" && u.protocol !== "https:") return null;
  } catch {
    return null;
  }
  return url;
}

export function isRemoteMedia(src: string): boolean {
  return /^https?:\/\//i.test(src) || /^data:(audio|video|image)\//i.test(src);
}

/** A local path the app can try to read. Null for remote urls and odd schemes. */
export function localMediaPath(src: string): string | null {
  if (isRemoteMedia(src)) return null;
  if (/^[a-z][a-z0-9+.-]*:/i.test(src) && !src.toLowerCase().startsWith("file:")) return null;
  let path = src;
  if (path.toLowerCase().startsWith("file://")) {
    path = path.slice(7);
    try {
      path = decodeURIComponent(path);
    } catch {
      /* keep the raw path */
    }
  }
  return path.trim() || null;
}

function parseFile(v: unknown): StageFile | null {
  if (!v || typeof v !== "object") return null;
  const path = (v as { path?: unknown }).path;
  const text = (v as { text?: unknown }).text;
  const language = (v as { language?: unknown }).language;
  if (typeof path !== "string" || !path.trim() || path.length > 1000) return null;
  if (typeof text !== "string" || text.length > MAX_FILE_TEXT) return null;
  const lang = typeof language === "string" ? language.trim().slice(0, 40) : "";
  return { path: path.trim(), language: lang, text };
}

function parseApp(v: unknown): StageApp | null {
  if (!v || typeof v !== "object") return null;
  const html = (v as { html?: unknown }).html;
  if (typeof html !== "string" || !html.trim() || html.length > MAX_APP_HTML) return null;
  return { html };
}

function parseOneImage(v: unknown): StageImageOne | null {
  const o = typeof v === "string" ? { src: v } : obj(v);
  if (!o) return null;
  const src = mediaSrc(o.src, "image");
  if (!src) return null;
  return { src, alt: str(o.alt, 300), caption: str(o.caption, 500) };
}

/** image: {src}, image: [{src}...], or images: [...] beside it. */
function parseImage(o: Record<string, unknown>): StageImage | null {
  const raw = Array.isArray(o.images) ? o.images : Array.isArray(o.image) ? o.image : o.image != null ? [o.image] : [];
  const images: StageImageOne[] = [];
  for (const v of raw) {
    const one = parseOneImage(v);
    if (one) images.push(one);
    if (images.length >= MAX_IMAGES) break;
  }
  return images.length ? { images } : null;
}

function parseDoc(v: unknown): StageDoc | null {
  const o = typeof v === "string" ? { markdown: v } : obj(v);
  if (!o) return null;
  const md = longText(o.markdown ?? o.text);
  if (md === null || !md.trim()) return null;
  return { markdown: md };
}

function parseCode(v: unknown): StageCode | null {
  const o = obj(v);
  if (!o) return null;
  const text = longText(o.text ?? o.code);
  if (text === null || !text.trim()) return null;
  return { language: str(o.language, 40).toLowerCase(), text, path: str(o.path, 1000) };
}

function parseTrend(v: unknown): Trend | null {
  return v === "up" || v === "down" || v === "flat" ? v : null;
}

/** The trend a delta implies when the block did not say: +4% is up. */
export function trendOf(delta: string): Trend | null {
  const t = delta.trim();
  if (!t) return null;
  if (/^[+\u2191▲]/.test(t)) return "up";
  if (/^[-\u2212\u2193▼]/.test(t)) return "down";
  if (!/\d/.test(t)) return null;
  const n = Number(t.replace(/[^0-9.]/g, ""));
  if (Number.isFinite(n) && n === 0) return "flat";
  return null;
}

function parseStats(v: unknown): StageStats | null {
  const o = obj(v);
  const raw = o && Array.isArray(o.items) ? o.items : Array.isArray(v) ? v : null;
  if (!raw) return null;
  const items: StageStat[] = [];
  for (const it of raw) {
    const io = obj(it);
    if (!io) continue;
    const label = str(io.label, 60);
    const value = str(io.value, 40);
    if (!label || !value) continue;
    const delta = str(io.delta, 24);
    const spark = Array.isArray(io.spark)
      ? io.spark.slice(0, MAX_POINTS).map(num).filter((n): n is number => n !== null)
      : [];
    items.push({
      label,
      value,
      delta,
      trend: parseTrend(io.trend) ?? trendOf(delta),
      good: io.good === "down" ? "down" : "up",
      spark: spark.length >= 2 ? spark : [],
      hint: str(io.hint, 120),
    });
    if (items.length >= MAX_STATS) break;
  }
  return items.length ? { items } : null;
}

function itemsOf(v: unknown, key = "items"): unknown[] | null {
  const o = obj(v);
  if (o && Array.isArray(o[key])) return (o[key] as unknown[]).slice(0, MAX_LIST);
  return Array.isArray(v) ? v.slice(0, MAX_LIST) : null;
}

function parseChecklist(v: unknown): StageChecklist | null {
  const raw = itemsOf(v);
  if (!raw) return null;
  const items: { text: string; done: boolean }[] = [];
  for (const it of raw) {
    const io = typeof it === "string" ? { text: it } : obj(it);
    if (!io) continue;
    const text = str(io.text ?? io.label, 300);
    if (!text) continue;
    items.push({ text, done: io.done === true });
  }
  return items.length ? { items } : null;
}

function parseProgress(v: unknown): StageProgress | null {
  const raw = itemsOf(v);
  if (!raw) return null;
  const items: { label: string; value: number; max: number }[] = [];
  for (const it of raw.slice(0, 20)) {
    const io = obj(it);
    if (!io) continue;
    const label = str(io.label, 80);
    const value = num(io.value);
    const rawMax = num(io.max);
    const max = rawMax !== null && rawMax > 0 ? rawMax : 100;
    if (!label || value === null) continue;
    items.push({ label, value: Math.min(max, Math.max(0, value)), max });
  }
  return items.length ? { items } : null;
}

function parseTimeline(v: unknown): StageTimeline | null {
  const raw = itemsOf(v, "events");
  if (!raw) return null;
  const events: { date: string; title: string; text: string }[] = [];
  for (const it of raw) {
    const io = obj(it);
    if (!io) continue;
    const title = str(io.title, 200);
    if (!title) continue;
    events.push({ date: str(io.date, 40), title, text: str(io.text, 1000) });
  }
  return events.length ? { events } : null;
}

function parseList(v: unknown): StageList | null {
  const raw = itemsOf(v);
  if (!raw) return null;
  const items: StageListItem[] = [];
  for (const it of raw) {
    const io = obj(it);
    if (!io) continue;
    const title = str(io.title, 200);
    if (!title) continue;
    items.push({
      title,
      subtitle: str(io.subtitle, 400),
      image: mediaSrc(io.image, "image") ?? "",
      url: webUrl(io.url) ?? "",
      meta: str(io.meta, 60),
    });
  }
  return items.length ? { items } : null;
}

function parseDiff(v: unknown): StageDiff | null {
  const o = obj(v);
  if (!o) return null;
  const before = longText(o.before);
  const after = longText(o.after);
  if (before === null || after === null || (!before && !after)) return null;
  return { before, after, language: str(o.language, 40) };
}

function fieldName(v: unknown, i: number): string {
  const raw = str(v, 40).replace(/[^A-Za-z0-9_.-]/g, "_");
  return raw || `field_${i + 1}`;
}

function parseForm(v: unknown): StageForm | null {
  const o = obj(v);
  if (!o || !Array.isArray(o.fields)) return null;
  const fields: StageFormField[] = [];
  const seen = new Set<string>();
  for (const [i, f] of o.fields.slice(0, MAX_FIELDS).entries()) {
    const fo = obj(f);
    if (!fo) continue;
    const label = str(fo.label ?? fo.name, 120);
    if (!label) continue;
    let name = fieldName(fo.name ?? label, i);
    while (seen.has(name)) name = `${name}_`;
    seen.add(name);
    const type = (FORM_FIELD_TYPES as readonly string[]).includes(fo.type as string) ? (fo.type as FormFieldType) : "text";
    const options = Array.isArray(fo.options) ? fo.options.slice(0, 50).map((x) => str(x, 120)).filter(Boolean) : [];
    if (type === "select" && !options.length) continue;
    const raw = fo.value;
    const value = type === "checkbox" ? (raw === true || raw === "true" ? "true" : "") : str(raw, 4000);
    fields.push({
      name,
      label,
      type,
      options,
      placeholder: str(fo.placeholder, 120),
      required: fo.required === true,
      value: type === "select" && value && !options.includes(value) ? "" : value,
    });
  }
  if (!fields.length) return null;
  return { fields, submit: str(o.submit, 60) || "Send" };
}

function parseLink(v: unknown): StageLink | null {
  const o = typeof v === "string" ? { url: v } : obj(v);
  if (!o) return null;
  const url = webUrl(o.url);
  if (!url) return null;
  return {
    url,
    title: str(o.title, 200),
    description: str(o.description, 600),
    image: mediaSrc(o.image, "image") ?? "",
  };
}

function parseEmbed(v: unknown): StageEmbed | null {
  const o = typeof v === "string" ? { url: v } : obj(v);
  const url = o ? webUrl(o.url) : null;
  return url ? { url } : null;
}

/** Fill in the kind's body from a parsed object. False when it is missing or bad. */
/** The kind's body: the object under the kind's own key ("list": {...}), or
 *  the item itself when the fields were written flat next to id and kind. */
function kindBody(o: Record<string, unknown>, kind: string): unknown {
  return o[kind] ?? o;
}

function fillKind(item: StageItem, o: Record<string, unknown>): boolean {
  switch (item.kind) {
    case "table":
      return !!(item.table = parseTable(kindBody(o, "table")) ?? undefined);
    case "chart":
      return !!(item.chart = parseChart(kindBody(o, "chart"), item.title) ?? undefined);
    case "confirm":
      return !!(item.confirm = parseConfirm(kindBody(o, "confirm")) ?? undefined);
    case "audio":
    case "video": {
      const src = mediaSrc(obj(o[item.kind])?.src ?? o[item.kind], item.kind);
      if (!src) return false;
      item[item.kind] = { src };
      return true;
    }
    case "file":
      return !!(item.file = parseFile(kindBody(o, "file")) ?? undefined);
    case "app":
      return !!(item.app = parseApp(kindBody(o, "app")) ?? undefined);
    case "image": {
      const image = obj(o.image) && Array.isArray(obj(o.image)?.images) ? parseImage(obj(o.image)!) : parseImage(o);
      return !!(item.image = image ?? undefined);
    }
    case "doc":
      return !!(item.doc = parseDoc(o.doc ?? o.markdown) ?? undefined);
    case "code":
      return !!(item.code = parseCode(kindBody(o, "code")) ?? undefined);
    case "stats":
      return !!(item.stats = parseStats(kindBody(o, "stats")) ?? undefined);
    case "checklist":
      return !!(item.checklist = parseChecklist(kindBody(o, "checklist")) ?? undefined);
    case "progress":
      return !!(item.progress = parseProgress(kindBody(o, "progress")) ?? undefined);
    case "timeline":
      return !!(item.timeline = parseTimeline(kindBody(o, "timeline")) ?? undefined);
    case "list":
      return !!(item.list = parseList(kindBody(o, "list")) ?? undefined);
    case "diff":
      return !!(item.diff = parseDiff(kindBody(o, "diff")) ?? undefined);
    case "form":
      return !!(item.form = parseForm(kindBody(o, "form")) ?? undefined);
    case "link":
      return !!(item.link = parseLink(kindBody(o, "link")) ?? undefined);
    case "embed":
      return !!(item.embed = parseEmbed(kindBody(o, "embed")) ?? undefined);
  }
}

/** One item from a parsed object, or null when it is not a valid item.
 *  Also used to re-check a bookmark read from disk, so an old shape or a
 *  hand-edited file goes through the same rules as a fresh block. */
export function parseStageItem(value: unknown): StageItem | null {
  const o = obj(value);
  if (!o) return null;
  const id = cleanId(o.id);
  if (!id) return null;
  if (typeof o.kind !== "string" || !(STAGE_KINDS as readonly string[]).includes(o.kind)) return null;
  const item: StageItem = { id, kind: o.kind as StageKind, title: cleanTitle(o.title, id) };
  const refresh = typeof o.refresh === "string" ? o.refresh.trim() : "";
  if (refresh) item.refresh = refresh.slice(0, 500);
  if (!fillKind(item, o)) return null;
  for (const k of Object.keys(item) as (keyof StageItem)[]) {
    if (item[k] === undefined) delete item[k];
  }
  return item;
}

function parseStageBody(body: string): StageSegment | null {
  let value: unknown;
  try {
    value = JSON.parse(body);
  } catch {
    return null;
  }
  const o = obj(value);
  if (!o) return null;
  const id = cleanId(o.id);
  if (!id) return null;
  // Even's own rows (a tool call, a routine run) never come from a reply.
  if (isInternalStageKind(o.kind)) return null;
  if (o.open === "saved" && typeof o.kind !== "string") return { type: "saved", id };
  const item = parseStageItem(o);
  if (item) return { type: "item", item };
  if (o.open === "saved" && !(STAGE_KINDS as readonly string[]).includes(o.kind as string)) return { type: "saved", id };
  return null;
}

function pushText(out: StageSegment[], text: string) {
  const trimmed = text.trim();
  if (!trimmed) return;
  out.push({ type: "text", text: trimmed });
}

// ---------- markdown tables become stage tables ----------
//
// A reply that writes a GFM pipe table (| a | b |) gets a table item in its
// place, so every table in the chat has sort, filter, show on stage and
// bookmark. Kept identical to landing/pager/stage.js.

/** A GFM table separator row: | --- | :---: | ---: | */
const MD_TABLE_SEP = /^\s*\|?\s*:?-+:?\s*(\|\s*:?-+:?\s*)*\|?\s*$/;
const MD_FENCE = /^\s{0,3}(`{3,}|~{3,})/;
const MD_HEADING = /^\s{0,3}#{1,6}\s+(.+?)\s*#*\s*$/;
const MD_BOLD_LINE = /^\s*(\*\*|__)(.+?)\1\s*:?\s*$/;

/** The cells of one row; outer pipes optional, \\| stays a literal pipe. */
function mdRowCells(line: string): string[] {
  const s = line.trim().replace(/^\|/, "").replace(/\|$/, "");
  return s
    .replace(/\\\|/g, "\u0001")
    .split("|")
    .map((c) => c.replace(/\u0001/g, "|"));
}

/** A cell as plain text: bold, code, and link markers go, the text stays. */
function mdPlain(cell: string): string {
  return cell
    .replace(/<br\s*\/?>/gi, " ")
    .replace(/\*\*(.+?)\*\*/g, "$1")
    .replace(/__(.+?)__/g, "$1")
    .replace(/`([^`]*)`/g, "$1")
    .replace(/\[([^\]]*)\]\([^)]*\)/g, "$1")
    .trim();
}

function mdHash(s: string): string {
  let h = 0x811c9dc5;
  for (let i = 0; i < s.length; i++) {
    h ^= s.charCodeAt(i);
    h = Math.imul(h, 0x01000193) >>> 0;
  }
  return h.toString(36);
}

function isMdTableRow(line: string): boolean {
  return line.trim() !== "" && line.indexOf("|") !== -1;
}

/** A line above a table that names it: a heading or a whole-line bold label. */
function mdLabel(line: string): string | null {
  const m = MD_HEADING.exec(line) ?? MD_BOLD_LINE.exec(line);
  if (!m) return null;
  const label = mdPlain(m[m.length - 1]).replace(/:\s*$/, "").trim();
  return label || null;
}

type MdState = { live: boolean; ids: Set<string>; held: boolean };

/** Pops the label line (and one blank line under it) off the prose. */
function takeLabel(prose: string[]): string | null {
  let k = prose.length - 1;
  if (k >= 0 && !prose[k].trim()) k -= 1;
  if (k < 0) return null;
  const label = mdLabel(prose[k]);
  if (label) prose.length = k;
  return label;
}

/** Prose with each complete GFM table turned into a table item. Code fences
 *  are left alone. `tail`: this prose ends the reply, so while `live` a
 *  table that may still be growing is held back (the label above it too). */
function pushProse(out: StageSegment[], text: string, tail: boolean, st: MdState) {
  if (text.indexOf("|") === -1) {
    pushText(out, text);
    return;
  }
  const lines = text.split("\n");
  const prose: string[] = [];
  let fence = "";
  let i = 0;
  while (i < lines.length) {
    const line = lines[i];
    const f = MD_FENCE.exec(line);
    if (fence) {
      if (f && f[1][0] === fence[0] && f[1].length >= fence.length && !line.trim().slice(f[1].length).trim()) fence = "";
      prose.push(line);
      i += 1;
      continue;
    }
    if (f) {
      fence = f[1];
      prose.push(line);
      i += 1;
      continue;
    }
    const sep = lines[i + 1];
    if (
      line.indexOf("|") === -1 ||
      sep === undefined ||
      sep.indexOf("|") === -1 ||
      !MD_TABLE_SEP.test(sep.replace(/\r$/, "")) ||
      mdRowCells(line).length !== mdRowCells(sep).length
    ) {
      prose.push(line);
      i += 1;
      continue;
    }
    let end = i + 2;
    while (end < lines.length && isMdTableRow(lines[end])) end += 1;
    const growing = end === lines.length || (end === lines.length - 1 && lines[end] === "");
    if (st.live && tail && growing) {
      takeLabel(prose);
      pushText(out, prose.join("\n"));
      st.held = true;
      return;
    }
    const columns = mdRowCells(line).slice(0, MAX_COLS).map(mdPlain);
    if (columns.every((c) => !c)) {
      prose.push(...lines.slice(i, end));
      i = end;
      continue;
    }
    const rows = lines
      .slice(i + 2, end)
      .slice(0, MAX_ROWS)
      .map((r) => {
        const cells = mdRowCells(r.replace(/\r$/, ""));
        return columns.map((_, c) => mdPlain(cells[c] ?? ""));
      });
    const label = takeLabel(prose);
    pushText(out, prose.join("\n"));
    prose.length = 0;
    const base = "md-table-" + mdHash(columns.join("\u001f") + "\n" + (rows[0] ?? []).join("\u001f"));
    let id = base;
    for (let n = 2; st.ids.has(id); n++) id = `${base}-${n}`;
    st.ids.add(id);
    const title = cleanTitle(label ?? columns.filter(Boolean).slice(0, 4).join(", "), id);
    out.push({ type: "item", item: { id, kind: "table", title, table: { columns, rows } } });
    i = end;
  }
  // While streaming, the start of a table (a header row, maybe part of the
  // separator) should not flash as text before it becomes a table.
  if (st.live && tail && !fence) {
    let k = prose.length - 1;
    if (k >= 0 && prose[k] === "") k -= 1;
    let start = k;
    while (start >= 0 && prose[start].trim().startsWith("|")) start -= 1;
    const run = k - start;
    if (run === 1 || (run === 2 && /^[\s|:-]*$/.test(prose[k]))) {
      prose.length = start + 1;
      takeLabel(prose);
      st.held = true;
    }
  }
  pushText(out, prose.join("\n"));
}

export type StageParseOptions = {
  /** The reply is still streaming: a table that may still be growing at
   *  the end is held back instead of drawn half built. */
  live?: boolean;
};

/** Split a reply into prose and stage blocks. Invalid JSON and unknown kinds
 *  are dropped. An unclosed fence (still streaming) is dropped too. The
 *  surrounding prose is kept. GFM tables in the prose become table items. */
export function parseStageSegments(text: string, opts: StageParseOptions = {}): StageSegment[] {
  const out: StageSegment[] = [];
  const st: MdState = { live: !!opts.live, ids: new Set(), held: false };
  const re = /```even-stage[ \t]*\r?\n/g;
  let cursor = 0;
  let m: RegExpExecArray | null;
  while ((m = re.exec(text))) {
    const start = m.index;
    const bodyStart = re.lastIndex;
    const close = text.indexOf("```", bodyStart);
    pushProse(out, text.slice(cursor, start), false, st);
    if (close < 0) return out;
    const parsed = parseStageBody(text.slice(bodyStart, close));
    if (parsed) out.push(parsed);
    cursor = close + 3;
    if (text[cursor] === "\r") cursor += 1;
    if (text[cursor] === "\n") cursor += 1;
    re.lastIndex = cursor;
  }
  pushProse(out, text.slice(cursor), true, st);
  return out;
}

export function stageItems(text: string): StageItem[] {
  const items: StageItem[] = [];
  for (const seg of parseStageSegments(text)) {
    if (seg.type === "item") items.push(seg.item);
  }
  return items;
}

/** True when the sandbox string would let the page touch the parent. */
export function sandboxReachesParent(sandbox: string): boolean {
  return /\ballow-same-origin\b/.test(sandbox) || /\ballow-top-navigation\b/.test(sandbox);
}

/** Charts, files, apps, embeds, diffs, galleries, and anything long belong on
 *  the stage as soon as they appear. Players, confirms, forms, stats, links,
 *  and short items stay in the chat until the user opens them. */
export function itemOpensStage(item: StageItem): boolean {
  switch (item.kind) {
    case "app":
    case "file":
    case "chart":
    case "diff":
    case "embed":
      return true;
    case "table":
      return (item.table?.rows.length ?? 0) > TABLE_INLINE_MAX;
    case "image":
      return (item.image?.images.length ?? 0) > 1;
    case "doc":
      return (item.doc?.markdown.length ?? 0) > DOC_INLINE_CHARS;
    case "code":
      return (item.code?.text.split("\n").length ?? 0) > CODE_INLINE_LINES;
    case "checklist":
      return (item.checklist?.items.length ?? 0) > LIST_INLINE_MAX;
    case "timeline":
      return (item.timeline?.events.length ?? 0) > LIST_INLINE_MAX;
    case "list":
      return (item.list?.items.length ?? 0) > LIST_INLINE_MAX;
    default:
      return false;
  }
}

export function entriesFromMessage(
  messageId: string,
  text: string,
  openedKeys: ReadonlySet<string>,
  opts: StageParseOptions = {},
): StageEntry[] {
  const out: StageEntry[] = [];
  let i = 0;
  for (const seg of parseStageSegments(text, opts)) {
    if (seg.type === "text") continue;
    if (seg.type === "saved") {
      out.push({
        key: `${messageId}:${i}:saved:${seg.id}`,
        messageId,
        id: seg.id,
        savedId: seg.id,
        item: null,
        onStage: true,
      });
    } else {
      const key = `${messageId}:${i}:${seg.item.id}`;
      out.push({
        key,
        messageId,
        id: seg.item.id,
        item: seg.item,
        onStage: itemOpensStage(seg.item) || openedKeys.has(key),
      });
    }
    i += 1;
  }
  return out;
}

/** The stage item scroll-follow should show.
 *
 *  Among the messages currently in view, the topmost one that has a stage
 *  item. If none of them do, the latest stage item above the viewport, so
 *  reading the prose between two items does not blank the stage. */
export function followStageKey(
  messageIds: readonly string[],
  visibleIds: readonly string[],
  entries: readonly { messageId: string; key: string; onStage: boolean }[],
): string | null {
  if (!messageIds.length || !visibleIds.length) return null;
  const visible = new Set(visibleIds);
  const firstOnMessage = new Map<string, string>();
  for (const e of entries) {
    if (!e.onStage || firstOnMessage.has(e.messageId)) continue;
    firstOnMessage.set(e.messageId, e.key);
  }
  let firstVisible = -1;
  let lastVisible = -1;
  for (let i = 0; i < messageIds.length; i++) {
    if (!visible.has(messageIds[i])) continue;
    if (firstVisible < 0) firstVisible = i;
    lastVisible = i;
  }
  if (firstVisible < 0) return null;
  for (let i = firstVisible; i <= lastVisible; i++) {
    const key = firstOnMessage.get(messageIds[i]);
    if (key) return key;
  }
  for (let i = firstVisible - 1; i >= 0; i--) {
    const key = firstOnMessage.get(messageIds[i]);
    if (key) return key;
  }
  return null;
}

export type StageNav = {
  mode: "follow" | "pinned";
  pinnedId: string | null;
  /** A stack click, kept until the user scrolls. */
  pickedId: string | null;
};

export function initialStageNav(): StageNav {
  return { mode: "follow", pinnedId: null, pickedId: null };
}

/** What the stage shows. A pin wins. A stack pick wins over scroll-follow
 *  until the user scrolls. Otherwise the stage follows the chat. */
export function shownStageId(nav: StageNav, followId: string | null): string | null {
  if (nav.mode === "pinned" && nav.pinnedId) return nav.pinnedId;
  if (nav.pickedId) return nav.pickedId;
  return followId;
}

/** Working in the stage (a game, an editor, a player) pins it. */
export function pinStage(shownId: string | null): StageNav {
  if (!shownId) return initialStageNav();
  return { mode: "pinned", pinnedId: shownId, pickedId: null };
}

export function followChat(): StageNav {
  return initialStageNav();
}

export function pickStage(nav: StageNav, id: string): StageNav {
  if (nav.mode === "pinned") return { mode: "pinned", pinnedId: id, pickedId: null };
  return { mode: "follow", pinnedId: null, pickedId: id };
}

/** A real user scroll. A pin stays. A stack pick lets go. */
export function noteUserScroll(nav: StageNav): StageNav {
  if (nav.mode === "pinned" || !nav.pickedId) return nav;
  return { ...nav, pickedId: null };
}

export function stageSearchText(item: StageItem): string {
  const parts: string[] = [item.title, item.kind, item.id];
  if (item.refresh) parts.push(item.refresh);
  if (item.table) {
    parts.push(item.table.columns.join(" "));
    for (const row of item.table.rows) parts.push(row.join(" "));
  }
  if (item.chart) {
    parts.push(item.chart.type);
    if (item.chart.unit) parts.push(item.chart.unit);
    for (const s of item.chart.series) parts.push(s.name);
    item.chart.labels.forEach((label, i) => {
      parts.push(`${label} ${item.chart!.series.map((s) => s.values[i] ?? "").join(" ")}`.trim());
    });
  }
  if (item.confirm) parts.push(item.confirm.text, item.confirm.label);
  if (item.audio) parts.push(item.audio.src);
  if (item.video) parts.push(item.video.src);
  if (item.file) parts.push(item.file.path, item.file.language, item.file.text);
  if (item.image) for (const im of item.image.images) parts.push(im.alt, im.caption, im.src.startsWith("data:") ? "" : im.src);
  if (item.doc) parts.push(item.doc.markdown.slice(0, 8000));
  if (item.code) parts.push(item.code.path, item.code.language, item.code.text.slice(0, 8000));
  if (item.stats) for (const st of item.stats.items) parts.push(`${st.label} ${st.value} ${st.delta} ${st.hint}`.trim());
  if (item.checklist) for (const c of item.checklist.items) parts.push(c.text);
  if (item.progress) for (const p of item.progress.items) parts.push(`${p.label} ${p.value}`);
  if (item.timeline) for (const e of item.timeline.events) parts.push(`${e.date} ${e.title} ${e.text}`.trim());
  if (item.list) for (const l of item.list.items) parts.push(`${l.title} ${l.subtitle} ${l.meta} ${l.url}`.trim());
  if (item.diff) parts.push(item.diff.before.slice(0, 4000), item.diff.after.slice(0, 4000));
  if (item.form) for (const f of item.form.fields) parts.push(f.label);
  if (item.link) parts.push(item.link.title, item.link.description, item.link.url);
  if (item.embed) parts.push(item.embed.url);
  if (item.app) {
    const plain = item.app.html
      .replace(/<script[\s\S]*?<\/script>/gi, " ")
      .replace(/<style[\s\S]*?<\/style>/gi, " ")
      .replace(/<[^>]+>/g, " ")
      .replace(/\s+/g, " ")
      .trim();
    parts.push(plain.slice(0, 4000));
  }
  return parts.filter(Boolean).join("\n");
}

export function searchBookmarks<T extends { title: string; text: string; kind?: string; id?: string }>(
  items: readonly T[],
  query: string,
): T[] {
  const words = query.trim().toLowerCase().split(/\s+/).filter(Boolean);
  if (!words.length) return items.slice();
  return items.filter((b) => {
    const hay = `${b.title}\n${b.kind ?? ""}\n${b.id ?? ""}\n${b.text}`.toLowerCase();
    return words.every((w) => hay.includes(w));
  });
}

/** The Refresh control is shown only when the block set a real instruction. */
export function refreshInstruction(item: { refresh?: string | null }): string | null {
  if (typeof item.refresh !== "string") return null;
  const text = item.refresh.trim();
  return text ? text : null;
}

/** A new block replaces a bookmark with the same id. It never creates one. */
export function replaceBookmarked(bookmarks: readonly StageBookmark[], incoming: readonly StageItem[]): StageBookmark[] {
  if (!bookmarks.length || !incoming.length) return bookmarks as StageBookmark[];
  const byId = new Map(incoming.map((item) => [item.id, item]));
  let changed = false;
  const next = bookmarks.map((b) => {
    const item = byId.get(b.id);
    if (!item) return b;
    changed = true;
    return { ...b, title: item.title, kind: item.kind, text: stageSearchText(item), item };
  });
  return changed ? next : (bookmarks as StageBookmark[]);
}

/** The confirm button does not do the thing. It asks, in the user's voice. */
export function confirmMessage(label: string): string {
  return `Yes. ${label.trim()}`;
}

/** A form does not do anything either. Submit sends the answers as the
 *  user's own message, and the assistant decides what to do with them. */
export function formMessage(title: string, form: StageForm, values: Readonly<Record<string, string>>): string {
  const lines = form.fields.map((f) => {
    const raw = values[f.name] ?? "";
    const shown = f.type === "checkbox" ? (raw === "true" ? "yes" : "no") : raw.trim() || "(blank)";
    return `- ${f.label}: ${shown.includes("\n") ? shown.replace(/\n+/g, " / ") : shown}`;
  });
  return `${title.trim() || "Form"}:\n${lines.join("\n")}`;
}

/** Ticking a checklist item does not change anything by itself either. It
 *  tells the assistant, in the user's voice, which item and which way. */
export function checklistMessage(title: string, text: string, done: boolean): string {
  return `${done ? "Done" : "Not done"}: ${text.trim()} (${title.trim() || "Checklist"})`;
}

/** Required fields still empty. Submit waits until there are none. */
export function formMissing(form: StageForm, values: Readonly<Record<string, string>>): string[] {
  return form.fields
    .filter((f) => f.required && (f.type === "checkbox" ? values[f.name] !== "true" : !(values[f.name] ?? "").trim()))
    .map((f) => f.name);
}

export function formInitial(form: StageForm): Record<string, string> {
  const out: Record<string, string> = {};
  for (const f of form.fields) out[f.name] = f.value;
  return out;
}

/** Bookmarks from disk, each item checked again by the same parser as a
 *  fresh block. An old chart shape is brought up to date; anything that no
 *  longer parses is left out rather than drawn half broken. */
export function normalizeBookmarks(raw: unknown): StageBookmark[] {
  if (!Array.isArray(raw)) return [];
  const out: StageBookmark[] = [];
  for (const b of raw) {
    const o = obj(b);
    if (!o) continue;
    const item = parseStageItem(o.item);
    if (!item) continue;
    out.push({
      id: item.id,
      title: item.title,
      kind: item.kind,
      text: typeof o.text === "string" ? o.text : stageSearchText(item),
      savedMs: typeof o.savedMs === "number" ? o.savedMs : 0,
      item,
    });
  }
  return out;
}

// ---- standalone items (not from a message) ----

/** The stage id of a detached job's report or log. Stable per job, so
 *  opening it again focuses the same item (with the file's current text). */
export function jobStageId(jobId: string, what: "report" | "log"): string {
  return `job-${what}:${jobId}`;
}

/** Characters of a log kept for the stage (its end). Highlighting more is slow. */
export const JOB_LOG_STAGE_CHARS = 120_000;

/** A detached job's report (a document) or log (a code view) as a stage
 *  item. A report too long for the stage keeps its start, a log its end. */
export function jobStageItem(
  job: { id: string; title: string },
  what: "report" | "log",
  text: string,
  truncated = false,
): StageItem {
  const id = jobStageId(job.id, what);
  const title = cleanTitle(`${job.title} ${what}`, id);
  if (what === "report") {
    let md = text.length > MAX_TEXT ? text.slice(0, MAX_TEXT - 200) : text;
    const cut = truncated || md.length < text.length;
    if (!md.trim()) md = "_The report is empty._";
    if (cut) md += "\n\n---\n\n_The report is longer than the stage shows. Open it in an app for the rest._";
    return { id, kind: "doc", title, doc: { markdown: md } };
  }
  let log = text.length > JOB_LOG_STAGE_CHARS ? text.slice(text.length - JOB_LOG_STAGE_CHARS) : text;
  const cut = truncated || log.length < text.length;
  if (cut) {
    const nl = log.indexOf("\n");
    if (nl >= 0 && nl < log.length - 1) log = log.slice(nl + 1);
    log = `… earlier lines not shown\n${log}`;
  }
  if (!log.trim()) log = "(the log is empty)";
  return { id, kind: "code", title, code: { language: "log", text: log, path: "" } };
}
