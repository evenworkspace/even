import { describe, expect, it } from "vitest";
import {
  APP_SANDBOX,
  TABLE_INLINE_MAX,
  confirmMessage,
  entriesFromMessage,
  followChat,
  followStageKey,
  initialStageNav,
  itemOpensStage,
  JOB_LOG_STAGE_CHARS,
  jobStageId,
  jobStageItem,
  parseStageItem,
  loadStageCollapsed,
  noteUserScroll,
  parseStageSegments,
  pickStage,
  pinStage,
  refreshInstruction,
  replaceBookmarked,
  sandboxReachesParent,
  saveStageCollapsed,
  searchBookmarks,
  shownStageId,
  stageItems,
  stageSearchText,
  type StageBookmark,
  type StageItem,
} from "@/lib/stage";

const fence = (json: unknown) => "```even-stage\n" + JSON.stringify(json) + "\n```";

const chart = (extra: Record<string, unknown> = {}): StageItem => ({
  id: "signup-chart",
  kind: "chart",
  title: "Signups today",
  chart: { type: "bar", labels: ["Mon"], series: [{ name: "Signups", values: [3] }] },
  ...extra,
});

const bookmark = (item: StageItem, text = stageSearchText(item)): StageBookmark => ({
  id: item.id,
  title: item.title,
  kind: item.kind,
  text,
  savedMs: 1,
  item,
});

describe("even-stage fences", () => {
  it("parses a chart and keeps the sentence around it", () => {
    const text = `Here are today's signups.\n\n${fence({
      id: "signup-chart",
      kind: "chart",
      title: "Signups today",
      refresh: "Pull today's signups again",
      chart: { type: "bar", points: [{ label: "Mon", value: 3 }] },
    })}\n\nMonday was quiet.`;
    const segs = parseStageSegments(text);
    expect(segs.map((s) => s.type)).toEqual(["text", "item", "text"]);
    const item = segs[1].type === "item" ? segs[1].item : null;
    expect(item).toMatchObject({
      id: "signup-chart",
      kind: "chart",
      title: "Signups today",
      refresh: "Pull today's signups again",
    });
    expect(segs[0].type === "text" && segs[0].text).toContain("today's signups");
    expect(segs[2].type === "text" && segs[2].text).toContain("Monday was quiet");
  });

  it("parses table, confirm, media, file, and app", () => {
    const text = [
      fence({ id: "t", kind: "table", title: "People", table: { columns: ["Name"], rows: [["Ada"]] } }),
      fence({ id: "c", kind: "confirm", title: "Send it?", confirm: { text: "This sends the note.", label: "Send the note" } }),
      fence({ id: "a", kind: "audio", title: "Take", audio: { src: "https://example.com/a.mp3" } }),
      fence({ id: "v", kind: "video", title: "Clip", video: { src: "/tmp/clip.mp4" } }),
      fence({ id: "f", kind: "file", title: "Notes", file: { path: "/Users/me/notes.txt", language: "markdown", text: "hello" } }),
      fence({ id: "g", kind: "app", title: "Snake", app: { html: "<!doctype html><p>Play</p>" } }),
    ].join("\n");
    expect(stageItems(text).map((i) => i.kind)).toEqual(["table", "confirm", "audio", "video", "file", "app"]);
  });

  it("ignores bad JSON and unknown kinds, and still returns the prose", () => {
    const text = "Before\n```even-stage\n{not json}\n```\nMiddle\n```even-stage\n" + '{"id":"x","kind":"hologram","title":"Nope"}\n```\nAfter';
    const segs = parseStageSegments(text);
    expect(segs.every((s) => s.type === "text")).toBe(true);
    const prose = segs.map((s) => (s.type === "text" ? s.text : "")).join("\n");
    expect(prose).toContain("Before");
    expect(prose).toContain("Middle");
    expect(prose).toContain("After");
    expect(prose).not.toContain("not json");
    expect(stageItems(text)).toEqual([]);
  });

  it("ignores a fence that is still streaming", () => {
    const text = "Working.\n```even-stage\n{\"id\":\"signup-chart\",\"kind\":\"chart\"";
    expect(parseStageSegments(text)).toEqual([{ type: "text", text: "Working." }]);
  });

  it("opens a saved bookmark when the block says so", () => {
    const segs = parseStageSegments(fence({ id: "signup-chart", open: "saved" }));
    expect(segs).toEqual([{ type: "saved", id: "signup-chart" }]);
  });

  it("drops script urls and html data urls", () => {
    expect(stageItems(fence({ id: "a", kind: "audio", title: "A", audio: { src: "javascript:alert(1)" } }))).toEqual([]);
    expect(stageItems(fence({ id: "a", kind: "video", title: "A", video: { src: "data:text/html,<script>" } }))).toEqual([]);
  });

  it("keeps the app html as data, and the sandbox cannot reach the parent", () => {
    const [item] = stageItems(fence({ id: "g", kind: "app", title: "Game", app: { html: "<html><body>hi</body></html>" } }));
    expect(item.app?.html).toContain("hi");
    expect(APP_SANDBOX).toBe("allow-scripts");
    expect(sandboxReachesParent(APP_SANDBOX)).toBe(false);
    expect(sandboxReachesParent("allow-scripts allow-same-origin")).toBe(true);
  });
});

describe("what opens on the stage", () => {
  it("puts a long table on the stage and leaves a short one in the chat", () => {
    const short: StageItem = {
      id: "s",
      kind: "table",
      title: "Short",
      table: { columns: ["N"], rows: Array.from({ length: TABLE_INLINE_MAX }, (_, i) => [String(i)]) },
    };
    const long: StageItem = {
      ...short,
      id: "l",
      table: { columns: ["N"], rows: Array.from({ length: TABLE_INLINE_MAX + 1 }, (_, i) => [String(i)]) },
    };
    expect(itemOpensStage(short)).toBe(false);
    expect(itemOpensStage(long)).toBe(true);
  });

  it("opens charts, files, and apps, and keeps players and confirms inline", () => {
    expect(itemOpensStage(chart())).toBe(true);
    expect(itemOpensStage({ id: "f", kind: "file", title: "F", file: { path: "/a", language: "", text: "" } })).toBe(true);
    expect(itemOpensStage({ id: "g", kind: "app", title: "G", app: { html: "<p></p>" } })).toBe(true);
    expect(itemOpensStage({ id: "a", kind: "audio", title: "A", audio: { src: "https://example.com/a.mp3" } })).toBe(false);
    expect(itemOpensStage({ id: "c", kind: "confirm", title: "C", confirm: { text: "Go?", label: "Go" } })).toBe(false);
  });

  it("puts an opened player on the stage", () => {
    const text = fence({ id: "take", kind: "audio", title: "Take", audio: { src: "https://example.com/a.mp3" } });
    const closed = entriesFromMessage("m1", text, new Set());
    expect(closed[0].onStage).toBe(false);
    const opened = entriesFromMessage("m1", text, new Set([closed[0].key]));
    expect(opened[0].onStage).toBe(true);
  });
});

describe("scroll-follow and pin", () => {
  const ids = ["m1", "m2", "m3", "m4"];
  const entries = [
    { messageId: "m1", key: "a", onStage: true },
    { messageId: "m3", key: "c", onStage: true },
    { messageId: "m3", key: "c2", onStage: true },
  ];

  it("follows the topmost stage item in view, else the one just above", () => {
    expect(followStageKey(ids, ["m1"], entries)).toBe("a");
    expect(followStageKey(ids, ["m2"], entries)).toBe("a");
    expect(followStageKey(ids, ["m2", "m3"], entries)).toBe("c");
    expect(followStageKey(ids, ["m4"], entries)).toBe("c");
    expect(followStageKey(ids, [], entries)).toBeNull();
    expect(followStageKey(ids, ["m1"], [])).toBeNull();
  });

  it("keeps a pin when the chat scrolls, until Follow chat", () => {
    const pinned = pinStage("c");
    expect(shownStageId(pinned, "a")).toBe("c");
    expect(shownStageId(noteUserScroll(pinned), "a")).toBe("c");
    expect(shownStageId(followChat(), "a")).toBe("a");
  });

  it("shows a stack pick until the user scrolls, and a pin ignores that scroll", () => {
    const picked = pickStage(initialStageNav(), "c");
    expect(shownStageId(picked, "a")).toBe("c");
    expect(shownStageId(noteUserScroll(picked), "a")).toBe("a");
    const pinnedPick = pickStage(pinStage("a"), "c");
    expect(pinnedPick).toEqual({ mode: "pinned", pinnedId: "c", pickedId: null });
    expect(shownStageId(noteUserScroll(pinnedPick), "a")).toBe("c");
  });

  it("does not pin when nothing is showing", () => {
    expect(pinStage(null)).toEqual(initialStageNav());
  });
});

describe("bookmarks", () => {
  const saved = [
    bookmark(chart()),
    bookmark({
      id: "people",
      kind: "table",
      title: "People",
      table: { columns: ["Name", "City"], rows: [["Ada", "London"]] },
    }),
  ];

  it("searches title and the text inside", () => {
    expect(searchBookmarks(saved, "signups").map((b) => b.id)).toEqual(["signup-chart"]);
    expect(searchBookmarks(saved, "MON").map((b) => b.id)).toEqual(["signup-chart"]);
    expect(searchBookmarks(saved, "ada london").map((b) => b.id)).toEqual(["people"]);
    expect(searchBookmarks(saved, "signups london")).toEqual([]);
    expect(searchBookmarks(saved, "   ")).toHaveLength(2);
  });

  it("replaces a saved item with the same id and does not bookmark a new one", () => {
    const updated = chart({ title: "Signups tomorrow", chart: { type: "bar", labels: ["Tue"], series: [{ name: "Signups", values: [9] }] } });
    const fresh: StageItem = { id: "other", kind: "chart", title: "Other", chart: { type: "line", labels: ["A"], series: [{ name: "A", values: [1] }] } };
    const next = replaceBookmarked(saved, [updated, fresh]);
    expect(next.map((b) => b.id)).toEqual(["signup-chart", "people"]);
    expect(next[0].item.title).toBe("Signups tomorrow");
    expect(next[0].text).toContain("Tue");
    expect(next[1]).toBe(saved[1]);
    expect(replaceBookmarked(saved, [fresh])).toBe(saved);
  });
});

describe("refresh", () => {
  it("is on only when the block set an instruction", () => {
    expect(refreshInstruction(chart({ refresh: "Pull today's signups again" }))).toBe("Pull today's signups again");
    expect(refreshInstruction(chart())).toBeNull();
    expect(refreshInstruction({ refresh: "   " })).toBeNull();
    expect(refreshInstruction({ refresh: "" })).toBeNull();
    expect(refreshInstruction({})).toBeNull();
  });

  it("asks with Yes and the button label", () => {
    expect(confirmMessage("Send the note")).toBe("Yes. Send the note");
  });
});

describe("remembered stage", () => {
  it("remembers whether it was hidden", () => {
    expect(loadStageCollapsed()).toBe(false);
    saveStageCollapsed(true);
    expect(loadStageCollapsed()).toBe(true);
  });
});

describe("job reports and logs on the stage", () => {
  const job = { id: "vault", title: "Assistant Vault" };

  it("keys are stable per job and per file, so a second open focuses the same item", () => {
    expect(jobStageId("vault", "report")).toBe("job-report:vault");
    expect(jobStageItem(job, "report", "a").id).toBe(jobStageItem(job, "report", "b").id);
    expect(jobStageItem(job, "report", "a").id).not.toBe(jobStageItem(job, "log", "a").id);
    expect(jobStageItem(job, "report", "a").id).not.toBe(jobStageItem({ id: "other", title: "x" }, "report", "a").id);
  });

  it("a report is a rendered document with the file's current text", () => {
    const item = jobStageItem(job, "report", "# Done\n\n- built\n- tested");
    expect(item).toEqual({ id: "job-report:vault", kind: "doc", title: "Assistant Vault report", doc: { markdown: "# Done\n\n- built\n- tested" } });
    expect(parseStageItem(item)).toEqual(item);
    expect(jobStageItem(job, "report", "# Changed").doc?.markdown).toBe("# Changed");
  });

  it("an empty or cut report still makes a valid item", () => {
    expect(parseStageItem(jobStageItem(job, "report", "  "))).not.toBeNull();
    const cut = jobStageItem(job, "report", "# Big", true);
    expect(cut.doc?.markdown).toContain("longer than the stage shows");
    const huge = jobStageItem(job, "report", "x".repeat(300_000));
    expect(parseStageItem(huge)).not.toBeNull();
    expect(huge.doc?.markdown).toContain("longer than the stage shows");
  });

  it("a log is a code view of its end, from a whole line", () => {
    const item = jobStageItem(job, "log", "one\ntwo\n");
    expect(item).toMatchObject({ id: "job-log:vault", kind: "code", title: "Assistant Vault log", code: { language: "log", text: "one\ntwo\n" } });
    expect(parseStageItem(item)).not.toBeNull();
    const long = Array.from({ length: 20_000 }, (_, i) => `line ${i}`).join("\n");
    const tail = jobStageItem(job, "log", long).code!.text;
    expect(tail.length).toBeLessThanOrEqual(JOB_LOG_STAGE_CHARS + 40);
    expect(tail.startsWith("… earlier lines not shown\nline ")).toBe(true);
    expect(tail.endsWith("line 19999")).toBe(true);
  });
});

describe("markdown tables become stage tables", () => {
  const SALES = "| Day | **Sales** | Cash |\n|---|--:|:-:|\n| Mon | `12` | [yes](https://x.test) |\n| Tue | 3 \\| 4 | 9 |";

  it("turns a GFM table into a table item and splits the prose around it", () => {
    const segs = parseStageSegments(`Here is the week.\n\n${SALES}\n\nTuesday was slow.`);
    expect(segs.map((s) => s.type)).toEqual(["text", "item", "text"]);
    expect(segs[0]).toEqual({ type: "text", text: "Here is the week." });
    expect(segs[2]).toEqual({ type: "text", text: "Tuesday was slow." });
    const item = (segs[1] as { item: StageItem }).item;
    expect(item.kind).toBe("table");
    expect(item.title).toBe("Day, Sales, Cash");
    expect(item.id).toMatch(/^md-table-[0-9a-z]+$/);
    expect(item.refresh).toBeUndefined();
    expect(item.table).toEqual({
      columns: ["Day", "Sales", "Cash"],
      rows: [
        ["Mon", "12", "yes"],
        ["Tue", "3 | 4", "9"],
      ],
    });
    // Same table, same id: streaming re-parses and bookmarks stay put.
    expect((parseStageSegments(SALES)[0] as { item: StageItem }).item.id).toBe(item.id);
  });

  it("takes the title from a heading or a bold label right above, and drops that line", () => {
    for (const label of ["## Sales this week", "**Sales this week:**", "**Sales this week**"]) {
      const segs = parseStageSegments(`Intro.\n\n${label}\n\n${SALES}`);
      expect(segs.map((s) => s.type)).toEqual(["text", "item"]);
      expect(segs[0]).toEqual({ type: "text", text: "Intro." });
      expect((segs[1] as { item: StageItem }).item.title).toBe("Sales this week");
    }
  });

  it("leaves a table inside a code fence alone", () => {
    const text = "Like this:\n\n```md\n" + SALES + "\n```\n\nThat is all.";
    const segs = parseStageSegments(text);
    expect(segs).toEqual([{ type: "text", text: text }]);
  });

  it("holds back a table still being written, and shows it once the reply is done", () => {
    const partial = `Sales:\n\n**Week**\n\n${SALES}\n| Wed |`;
    expect(parseStageSegments(partial, { live: true })).toEqual([{ type: "text", text: "Sales:" }]);
    expect(parseStageSegments(`Sales:\n\n${SALES}\n`, { live: true })).toEqual([{ type: "text", text: "Sales:" }]);
    // Just the header (and part of the separator): no flash of raw pipes.
    expect(parseStageSegments("Sales:\n\n| Day | Sales |\n|--", { live: true })).toEqual([{ type: "text", text: "Sales:" }]);
    expect(parseStageSegments("Sales:\n\n| Day | Sales |", { live: true })).toEqual([{ type: "text", text: "Sales:" }]);
    // A blank line (or more prose) after it: done.
    expect(parseStageSegments(`${SALES}\n\n`, { live: true }).map((s) => s.type)).toEqual(["item"]);
    expect(parseStageSegments(`${SALES}\nNext`, { live: true }).map((s) => s.type)).toEqual(["item", "text"]);
    // A finished reply that ends in a table shows it.
    const done = parseStageSegments(`Sales:\n\n${SALES}`);
    expect(done.map((s) => s.type)).toEqual(["text", "item"]);
    expect((done[1] as { item: StageItem }).item.table?.rows).toHaveLength(2);
  });

  it("turns two tables in one reply into two items with their own ids", () => {
    const other = "| Name | Role |\n|---|---|\n| Ada | Admin |";
    const segs = parseStageSegments(`One:\n\n${SALES}\n\nTwo:\n\n${other}\n\nAgain:\n\n${SALES}`);
    expect(segs.map((s) => s.type)).toEqual(["text", "item", "text", "item", "text", "item"]);
    const ids = segs.flatMap((s) => (s.type === "item" ? [s.item.id] : []));
    expect(new Set(ids).size).toBe(3);
    expect(ids[2]).toBe(`${ids[0]}-2`);
    expect(stageItems(`${SALES}\n\n${other}`).map((i) => i.title)).toEqual(["Day, Sales, Cash", "Name, Role"]);
  });

  it("works next to an even-stage block and keeps their order", () => {
    const text = `Numbers:\n${SALES}\n${fence(chart())}\nAnd more:\n\n| A | B |\n|---|---|\n| 1 | 2 |`;
    const segs = parseStageSegments(text);
    expect(segs.map((s) => (s.type === "item" ? s.item.kind : s.type))).toEqual(["text", "table", "chart", "text", "table"]);
    // A table inside an even-stage block is the block's business, not ours.
    expect(parseStageSegments(fence({ id: "t", kind: "table", table: { columns: ["| a |"], rows: [] } }))).toHaveLength(1);
  });

  it("leaves pipes that are not a table as prose", () => {
    expect(parseStageSegments("a | b\nnot a separator")).toEqual([{ type: "text", text: "a | b\nnot a separator" }]);
    expect(parseStageSegments("| a | b |\n|---|")).toEqual([{ type: "text", text: "| a | b |\n|---|" }]);
  });

  it("puts a long markdown table on the stage like any table", () => {
    const rows = Array.from({ length: TABLE_INLINE_MAX + 1 }, (_, i) => `| ${i} | x |`).join("\n");
    const entries = entriesFromMessage("m1", `| N | V |\n|---|---|\n${rows}`, new Set());
    expect(entries).toHaveLength(1);
    expect(entries[0].onStage).toBe(true);
  });
});
