import { describe, expect, it } from "vitest";
import {
  CODE_INLINE_LINES,
  DOC_INLINE_CHARS,
  LIST_INLINE_MAX,
  STAGE_KINDS,
  formInitial,
  formMessage,
  formMissing,
  itemOpensStage,
  mediaSrc,
  normalizeBookmarks,
  parseStageItem,
  stageItems,
  stageSearchText,
  trendOf,
  webUrl,
  type StageItem,
} from "@/lib/stage";

const fence = (json: unknown) => "```even-stage\n" + JSON.stringify(json) + "\n```";
const one = (json: Record<string, unknown>): StageItem | undefined => stageItems(fence({ id: "x", title: "T", ...json }))[0];

describe("charts", () => {
  it("turns points into one series named after the title", () => {
    const item = one({ kind: "chart", title: "Signups", chart: { type: "bar", points: [{ label: "Mon", value: 3 }, { label: "Tue", value: "5" }] } });
    expect(item?.chart).toEqual({ type: "bar", labels: ["Mon", "Tue"], series: [{ name: "Signups", values: [3, 5] }] });
  });

  it("reads labels with several series, gaps as null, and a unit", () => {
    const item = one({
      kind: "chart",
      chart: {
        type: "line",
        unit: "$",
        labels: ["Jan", "Feb", "Mar"],
        series: [
          { name: "Revenue", values: [10, "x", 30] },
          { name: "Costs", values: [5, 6] },
          { name: "Empty", values: ["a", "b"] },
          { values: [1, 2, 3] },
        ],
      },
    });
    expect(item?.chart?.unit).toBe("$");
    expect(item?.chart?.series).toEqual([
      { name: "Revenue", values: [10, null, 30] },
      { name: "Costs", values: [5, 6, null] },
      { name: "Series 3", values: [1, 2, 3] },
    ]);
  });

  it("accepts area, pie and donut, and drops empty or negative slices", () => {
    expect(one({ kind: "chart", chart: { type: "area", points: [{ label: "A", value: 1 }] } })?.chart?.type).toBe("area");
    const pie = one({
      kind: "chart",
      chart: { type: "donut", labels: ["Web", "Phone", "None", "Bad"], series: [{ name: "Visits", values: [3, 5, 0, -2] }] },
    });
    expect(pie?.chart).toMatchObject({ type: "donut", labels: ["Web", "Phone"], series: [{ name: "Visits", values: [3, 5] }] });
    expect(one({ kind: "chart", chart: { type: "pie", points: [{ label: "A", value: 0 }] } })).toBeUndefined();
  });

  it("refuses an unknown type, a blank label, or no data", () => {
    expect(one({ kind: "chart", chart: { type: "radar", points: [{ label: "A", value: 1 }] } })).toBeUndefined();
    expect(one({ kind: "chart", chart: { type: "bar", labels: ["A", ""], series: [{ name: "s", values: [1, 2] }] } })).toBeUndefined();
    expect(one({ kind: "chart", chart: { type: "bar", points: [] } })).toBeUndefined();
  });
});

describe("images", () => {
  it("takes one image, an array under image, or images beside it", () => {
    expect(one({ kind: "image", image: { src: "https://example.com/a.png", alt: "A", caption: "Cap" } })?.image).toEqual({
      images: [{ src: "https://example.com/a.png", alt: "A", caption: "Cap" }],
    });
    expect(one({ kind: "image", image: ["~/Pictures/a.jpg", { src: "/Users/me/b.png" }] })?.image?.images).toHaveLength(2);
    expect(one({ kind: "image", images: [{ src: "https://example.com/a.png" }, { src: "javascript:alert(1)" }] })?.image?.images).toHaveLength(1);
  });

  it("allows data image urls only for images and never html or script", () => {
    expect(mediaSrc("data:image/png;base64,AAAA", "image")).toBe("data:image/png;base64,AAAA");
    expect(mediaSrc("data:image/png;base64,AAAA", "audio")).toBeNull();
    expect(mediaSrc("data:audio/mp3;base64,AAAA", "image")).toBeNull();
    expect(mediaSrc("data:text/html,<script>", "image")).toBeNull();
    expect(mediaSrc("javascript:alert(1)", "image")).toBeNull();
    expect(mediaSrc("blob:https://x/1", "image")).toBeNull();
    expect(one({ kind: "image", image: { src: "data:text/html,hi" } })).toBeUndefined();
  });

  it("opens a gallery on the stage and keeps one image in the chat", () => {
    const single = one({ kind: "image", image: { src: "https://example.com/a.png" } })!;
    const gallery = one({ kind: "image", images: ["https://example.com/a.png", "https://example.com/b.png"] })!;
    expect(itemOpensStage(single)).toBe(false);
    expect(itemOpensStage(gallery)).toBe(true);
  });
});

describe("doc and code", () => {
  it("reads markdown from doc.markdown, doc.text, or a plain string", () => {
    expect(one({ kind: "doc", doc: { markdown: "# Hi" } })?.doc).toEqual({ markdown: "# Hi" });
    expect(one({ kind: "doc", doc: { text: "Plain" } })?.doc).toEqual({ markdown: "Plain" });
    expect(one({ kind: "doc", doc: "Bare" })?.doc).toEqual({ markdown: "Bare" });
    expect(one({ kind: "doc", doc: { markdown: "   " } })).toBeUndefined();
  });

  it("opens a long doc on the stage", () => {
    expect(itemOpensStage(one({ kind: "doc", doc: "short" })!)).toBe(false);
    expect(itemOpensStage(one({ kind: "doc", doc: "x".repeat(DOC_INLINE_CHARS + 1) })!)).toBe(true);
  });

  it("reads code with a lowercased language and opens long code on the stage", () => {
    const code = one({ kind: "code", code: { language: "TypeScript", text: "let a = 1;", path: "src/a.ts" } });
    expect(code?.code).toEqual({ language: "typescript", text: "let a = 1;", path: "src/a.ts" });
    expect(itemOpensStage(code!)).toBe(false);
    const long = one({ kind: "code", code: { text: Array.from({ length: CODE_INLINE_LINES + 1 }, () => "x").join("\n") } });
    expect(itemOpensStage(long!)).toBe(true);
    expect(one({ kind: "code", code: { text: "" } })).toBeUndefined();
  });
});

describe("stats", () => {
  it("reads tiles, infers the trend from the delta, and keeps a sparkline", () => {
    const item = one({
      kind: "stats",
      stats: {
        items: [
          { label: "Revenue", value: 4200, delta: "+12%", spark: [1, 2, "3", "x"] },
          { label: "Churn", value: "2.1%", delta: "-0.4%", good: "down" },
          { label: "Flat", value: "1", delta: "0%" },
          { label: "Forced", value: "1", delta: "+1", trend: "down" },
          { label: "", value: "skip" },
        ],
      },
    });
    const items = item!.stats!.items;
    expect(items).toHaveLength(4);
    expect(items[0]).toMatchObject({ value: "4200", trend: "up", good: "up", spark: [1, 2, 3] });
    expect(items[1]).toMatchObject({ trend: "down", good: "down", spark: [] });
    expect(items[2].trend).toBe("flat");
    expect(items[3].trend).toBe("down");
    expect(itemOpensStage(item!)).toBe(false);
  });

  it("reads a delta's direction", () => {
    expect(trendOf("+3")).toBe("up");
    expect(trendOf("▲ 2")).toBe("up");
    expect(trendOf("−5%")).toBe("down");
    expect(trendOf("0")).toBe("flat");
    expect(trendOf("")).toBeNull();
    expect(trendOf("n/a")).toBeNull();
  });
});

describe("checklist, progress, timeline, list", () => {
  it("reads checklist items as objects or strings", () => {
    const item = one({ kind: "checklist", checklist: { items: [{ text: "Book", done: true }, "Pack", { text: "" }] } });
    expect(item?.checklist?.items).toEqual([
      { text: "Book", done: true },
      { text: "Pack", done: false },
    ]);
    const long = one({ kind: "checklist", checklist: { items: Array.from({ length: LIST_INLINE_MAX + 1 }, (_, i) => `Step ${i}`) } });
    expect(itemOpensStage(long!)).toBe(true);
  });

  it("clamps progress into 0 to max and defaults max to 100", () => {
    const item = one({
      kind: "progress",
      progress: { items: [{ label: "Fund", value: 140, max: 100 }, { label: "Neg", value: -3 }, { label: "Of", value: 3, max: 8 }, { label: "Bad", value: "x" }] },
    });
    expect(item?.progress?.items).toEqual([
      { label: "Fund", value: 100, max: 100 },
      { label: "Neg", value: 0, max: 100 },
      { label: "Of", value: 3, max: 8 },
    ]);
  });

  it("reads timeline events and needs a title", () => {
    const item = one({ kind: "timeline", timeline: { events: [{ date: "2026-01-02", title: "Opened", text: "Doors" }, { date: "x" }] } });
    expect(item?.timeline?.events).toEqual([{ date: "2026-01-02", title: "Opened", text: "Doors" }]);
  });

  it("keeps only web links and image sources in a list", () => {
    const item = one({
      kind: "list",
      list: {
        items: [
          { title: "Cafe", subtitle: "Coffee", url: "https://example.com", image: "https://example.com/c.png", meta: "4.5" },
          { title: "Bad", url: "javascript:alert(1)", image: "data:text/html,x" },
        ],
      },
    });
    expect(item?.list?.items[0]).toEqual({ title: "Cafe", subtitle: "Coffee", url: "https://example.com", image: "https://example.com/c.png", meta: "4.5" });
    expect(item?.list?.items[1]).toMatchObject({ url: "", image: "" });
  });
});

describe("diff", () => {
  it("needs before and after strings and opens on the stage", () => {
    const item = one({ kind: "diff", diff: { before: "a", after: "b", language: "text" } });
    expect(item?.diff).toEqual({ before: "a", after: "b", language: "text" });
    expect(itemOpensStage(item!)).toBe(true);
    expect(one({ kind: "diff", diff: { before: "a" } })).toBeUndefined();
    expect(one({ kind: "diff", diff: { before: "", after: "" } })).toBeUndefined();
  });
});

describe("form", () => {
  const form = one({
    kind: "form",
    title: "Trip details",
    form: {
      submit: "Send details",
      fields: [
        { name: "city", label: "City", type: "text", required: true },
        { name: "nights", label: "Nights", type: "number", value: 2 },
        { name: "room", label: "Room", type: "select", options: ["Single", "Double"], value: "Suite" },
        { name: "notes", label: "Notes", type: "textarea" },
        { name: "breakfast", label: "Breakfast", type: "checkbox", value: true },
        { name: "city", label: "City again", type: "weird" },
        { name: "pick", label: "Pick", type: "select" },
      ],
    },
  })!.form!;

  it("validates fields: unknown types become text, names stay unique, a select needs options", () => {
    expect(form.submit).toBe("Send details");
    expect(form.fields.map((f) => f.name)).toEqual(["city", "nights", "room", "notes", "breakfast", "city_"]);
    expect(form.fields[5].type).toBe("text");
    expect(form.fields[2].value).toBe("");
    expect(form.fields[4].value).toBe("true");
  });

  it("waits for required fields and sends a summary, never an action", () => {
    const values = formInitial(form);
    expect(formMissing(form, values)).toEqual(["city"]);
    values.city = "Lamu";
    values.notes = "Late\ncheck in";
    expect(formMissing(form, values)).toEqual([]);
    expect(formMessage("Trip details", form, values)).toBe(
      "Trip details:\n- City: Lamu\n- Nights: 2\n- Room: (blank)\n- Notes: Late / check in\n- Breakfast: yes\n- City again: (blank)",
    );
  });

  it("stays in the chat", () => {
    expect(itemOpensStage({ id: "f", kind: "form", title: "F", form })).toBe(false);
  });
});

describe("link and embed", () => {
  it("only takes http(s) urls", () => {
    expect(webUrl("https://example.com/a")).toBe("https://example.com/a");
    expect(webUrl("http://example.com")).toBe("http://example.com");
    expect(webUrl("file:///etc/passwd")).toBeNull();
    expect(webUrl("javascript:alert(1)")).toBeNull();
    expect(webUrl("https://")).toBeNull();
    expect(webUrl("about:blank")).toBeNull();
  });

  it("reads a link preview and keeps it inline", () => {
    const item = one({ kind: "link", link: { url: "https://example.com", title: "Example", description: "A page", image: "https://example.com/i.png" } });
    expect(item?.link).toEqual({ url: "https://example.com", title: "Example", description: "A page", image: "https://example.com/i.png" });
    expect(itemOpensStage(item!)).toBe(false);
    expect(one({ kind: "link", link: { url: "javascript:alert(1)" } })).toBeUndefined();
  });

  it("reads an embed and puts it on the stage", () => {
    const item = one({ kind: "embed", embed: { url: "https://example.com/page" } });
    expect(item?.embed).toEqual({ url: "https://example.com/page" });
    expect(itemOpensStage(item!)).toBe(true);
    expect(one({ kind: "embed", embed: { url: "file:///Users/me/x.html" } })).toBeUndefined();
  });
});

describe("every kind", () => {
  it("is searchable by its contents", () => {
    const samples: Record<string, unknown>[] = [
      { kind: "image", image: { src: "https://example.com/a.png", alt: "harbour" } },
      { kind: "doc", doc: "the harbour plan" },
      { kind: "code", code: { text: "harbour()" } },
      { kind: "stats", stats: { items: [{ label: "harbour", value: 1 }] } },
      { kind: "checklist", checklist: { items: ["harbour"] } },
      { kind: "progress", progress: { items: [{ label: "harbour", value: 1 }] } },
      { kind: "timeline", timeline: { events: [{ title: "harbour" }] } },
      { kind: "list", list: { items: [{ title: "harbour" }] } },
      { kind: "diff", diff: { before: "", after: "harbour" } },
      { kind: "form", form: { fields: [{ label: "harbour" }] } },
      { kind: "link", link: { url: "https://example.com", title: "harbour" } },
      { kind: "embed", embed: { url: "https://example.com/harbour" } },
      { kind: "chart", chart: { type: "pie", labels: ["harbour"], series: [{ name: "s", values: [1] }] } },
    ];
    for (const s of samples) {
      const item = one(s);
      expect(item, String(s.kind)).toBeTruthy();
      expect(stageSearchText(item!).toLowerCase()).toContain("harbour");
    }
    const kinds = new Set(samples.map((s) => s.kind));
    for (const k of ["table", "confirm", "audio", "video", "file", "app"]) kinds.add(k);
    expect([...kinds].sort()).toEqual([...STAGE_KINDS].sort());
  });

  it("re-checks a bookmark from disk and upgrades an old chart", () => {
    const old = {
      id: "signup-chart",
      title: "Signups",
      kind: "chart",
      text: "signups",
      savedMs: 5,
      item: { id: "signup-chart", kind: "chart", title: "Signups", chart: { type: "bar", points: [{ label: "Mon", value: 3 }] } },
    };
    const broken = { ...old, id: "b", item: { id: "b", kind: "chart", title: "B", chart: { type: "radar" } } };
    const out = normalizeBookmarks([old, broken, null, "x"]);
    expect(out).toHaveLength(1);
    expect(out[0].item.chart).toEqual({ type: "bar", labels: ["Mon"], series: [{ name: "Signups", values: [3] }] });
    expect(out[0].savedMs).toBe(5);
    expect(normalizeBookmarks("nope")).toEqual([]);
    expect(parseStageItem({ id: "x", kind: "doc" })).toBeNull();
  });
});
