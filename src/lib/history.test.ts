import { describe, it, expect, beforeEach, vi } from "vitest";

// History lives in ~/.even/browser-history.json via Rust; stand in for that
// file with a string (null = no file yet). `gate` lets a test hold the first
// read open to record visits before hydration finishes.
const disk = vi.hoisted(() => ({
  file: null as string | null,
  gate: null as Promise<void> | null,
}));
vi.mock("@/lib/historyFile", () => ({
  loadHistoryFile: vi.fn(async () => {
    if (disk.gate) await disk.gate;
    return disk.file;
  }),
  saveHistoryFile: vi.fn(async (json: string) => {
    disk.file = json;
  }),
  saveHistoryFileIfAbsent: vi.fn(async (json: string) => {
    if (disk.file !== null) return false;
    disk.file = json;
    return true;
  }),
}));

import { recordVisit, suggestHistory, clearHistory, removeVisit, historyReady } from "@/lib/history";

/** Let queued saves reach the fake file. */
const settle = () => new Promise((r) => setTimeout(r, 0));

const WS = "ws-test";

beforeEach(async () => {
  localStorage.clear();
  await historyReady;
});

describe("suggestHistory ranking", () => {
  it("ranks a host prefix above a title/url substring match", () => {
    recordVisit(WS, "https://github.com/leox255/even-app", "even-app repo");
    recordVisit(WS, "https://news.ycombinator.com/item?id=1", "GitHub is down — discussion");
    // "git" is a host prefix of github.com but only a title substring of the HN page.
    const out = suggestHistory(WS, "git");
    expect(out.length).toBe(2);
    expect(out[0].url).toContain("github.com"); // host-prefix wins
  });

  it("breaks ties by recency (most recent first)", () => {
    recordVisit(WS, "https://example.com/a", "A");
    recordVisit(WS, "https://example.com/b", "B"); // more recent, same host prefix
    const out = suggestHistory(WS, "example");
    expect(out[0].url).toBe("https://example.com/b");
  });

  it("matches url prefixes with or without the scheme", () => {
    recordVisit(WS, "https://docs.rs/tokio", "tokio docs");
    expect(suggestHistory(WS, "docs.rs").length).toBe(1);
    expect(suggestHistory(WS, "https://docs.rs").length).toBe(1);
  });

  it("returns nothing for an empty query and respects the limit", () => {
    for (let i = 0; i < 12; i++) recordVisit(WS, `https://site${i}.com/`, `Site ${i}`);
    expect(suggestHistory(WS, "")).toEqual([]);
    expect(suggestHistory(WS, "site", 5).length).toBe(5);
  });

  it("is scoped per workspace", () => {
    recordVisit(WS, "https://only-here.com/", "x");
    expect(suggestHistory("other-ws", "only-here")).toEqual([]);
  });
});

describe("history mutation", () => {
  it("dedupes repeat visits to the same url (keeps one, refreshed)", () => {
    recordVisit(WS, "https://dup.com/", "first");
    recordVisit(WS, "https://dup.com/", "second");
    const out = suggestHistory(WS, "dup");
    expect(out.length).toBe(1);
  });

  it("removeVisit and clearHistory drop entries", () => {
    recordVisit(WS, "https://gone.com/", "t");
    const v = suggestHistory(WS, "gone")[0];
    removeVisit(WS, v.url, v.ts);
    expect(suggestHistory(WS, "gone")).toEqual([]);
    recordVisit(WS, "https://again.com/", "t");
    clearHistory(WS);
    expect(suggestHistory(WS, "again")).toEqual([]);
  });
});

// ── global cap (quota regression) ────────────────────────────────────────────
// MAX was per workspace, so 16 Spaces grew the localStorage key to 4.4 MB and
// consumed the whole origin quota, silently breaking every other write in the
// app. History is a file now, but the caps still bound its size.
describe("history stays bounded", () => {
  const read = () => JSON.parse(disk.file ?? "{}") as Record<string, unknown[]>;
  const total = () => Object.values(read()).reduce((n, v) => n + v.length, 0);

  it("caps total visits across ALL workspaces, not just per workspace", async () => {
    localStorage.clear();
    const { importHistory } = await import("./history");
    // 16 Spaces x 400 pages = 6400, far past the 4000 total budget. Bulk import
    // keeps this fast and exercises the Chrome/Brave path at the same time.
    for (let ws = 0; ws < 16; ws++) {
      importHistory(
        `ws-${ws}`,
        Array.from({ length: 400 }, (_, i) => ({ url: `https://example.com/${ws}/${i}`, title: `p${i}` })),
      );
    }
    await settle();
    expect(total()).toBeLessThanOrEqual(4000);
    expect(total()).toBeGreaterThan(0);
  });

  it("keeps the file small", () => {
    expect((disk.file ?? "").length).toBeLessThan(2.5 * 1024 * 1024);
  });

  it("still honours the per-workspace cap on its own", async () => {
    localStorage.clear();
    const { importHistory } = await import("./history");
    importHistory(
      "solo",
      Array.from({ length: 2200 }, (_, i) => ({ url: `https://solo.test/${i}`, title: `p${i}` })),
    );
    await settle();
    expect(read().solo.length).toBeLessThanOrEqual(1500);
  });

  it("drops Spaces that keep nothing rather than leaving empty keys behind", async () => {
    localStorage.clear();
    const { importHistory } = await import("./history");
    for (let ws = 0; ws < 16; ws++) {
      importHistory(
        `ws-${ws}`,
        Array.from({ length: 400 }, (_, i) => ({ url: `https://e.test/${ws}/${i}`, title: `p${i}` })),
      );
    }
    await settle();
    expect(Object.values(read()).every((v) => v.length > 0)).toBe(true);
  });
});

// ── file hydration + localStorage migration ──────────────────────────────────
// Each test loads a fresh copy of the module, the way an app launch would.
describe("history file", () => {
  const KEY = "even.browser.history.v2";
  const OLD_KEY = "termem.browser.history.v1";
  const fresh = async () => {
    vi.resetModules();
    return import("@/lib/history");
  };
  beforeEach(() => {
    localStorage.clear();
    disk.file = null;
    disk.gate = null;
  });

  it("merges visits recorded before hydration with the file, and never saves early", async () => {
    disk.file = JSON.stringify({ ws: [{ url: "https://old.test/", title: "Old", ts: 1 }] });
    let open!: () => void;
    disk.gate = new Promise<void>((r) => (open = r));
    const h = await fresh();
    h.recordVisit("ws", "https://new.test/", "New");
    h.clearHistory("gone");
    await settle();
    // Still loading: the file must not be replaced by the near-empty cache.
    expect(JSON.parse(disk.file!).ws.length).toBe(1);
    open();
    await h.historyReady;
    expect(h.suggestHistory("ws", "test").map((v) => v.url)).toEqual(["https://new.test/", "https://old.test/"]);
    await settle();
    expect(JSON.parse(disk.file!).ws.map((v: { url: string }) => v.url)).toEqual([
      "https://new.test/",
      "https://old.test/",
    ]);
  });

  it("does not resurrect a Space cleared before hydration", async () => {
    disk.file = JSON.stringify({ a: [{ url: "https://a.test/", title: "", ts: 1 }] });
    let open!: () => void;
    disk.gate = new Promise<void>((r) => (open = r));
    const h = await fresh();
    h.dropWorkspaceHistory("a");
    open();
    await h.historyReady;
    expect(h.suggestHistory("a", "a.test")).toEqual([]);
  });

  it("migrates the localStorage copy into a new file once, then removes the key", async () => {
    localStorage.setItem(KEY, JSON.stringify({ ws: [{ url: "https://m.test/", title: "M", ts: 5 }] }));
    const h = await fresh();
    await h.historyReady;
    expect(JSON.parse(disk.file!).ws[0].url).toBe("https://m.test/");
    expect(localStorage.getItem(KEY)).toBeNull();
    expect(h.suggestHistory("ws", "m.test").length).toBe(1);
  });

  it("migrates the pre-workspace flat list into the Default Space", async () => {
    localStorage.setItem(OLD_KEY, JSON.stringify([{ url: "https://flat.test/", title: "", ts: 1 }]));
    const h = await fresh();
    await h.historyReady;
    const { DEFAULT_WS_ID } = await import("@/lib/workspaces");
    expect(JSON.parse(disk.file!)[DEFAULT_WS_ID][0].url).toBe("https://flat.test/");
    expect(localStorage.getItem(OLD_KEY)).toBeNull();
  });

  it("an existing file wins over a stale localStorage copy", async () => {
    disk.file = JSON.stringify({ ws: [{ url: "https://file.test/", title: "", ts: 9 }] });
    localStorage.setItem(KEY, JSON.stringify({ ws: [{ url: "https://stale.test/", title: "", ts: 1 }] }));
    const h = await fresh();
    await h.historyReady;
    expect(h.suggestHistory("ws", "stale")).toEqual([]);
    expect(h.suggestHistory("ws", "file").length).toBe(1);
    expect(disk.file).not.toContain("stale");
    expect(localStorage.getItem(KEY)).toBeNull();
  });

  it("routes debounced visits to the file", async () => {
    vi.useFakeTimers();
    try {
      const h = await fresh();
      await h.historyReady;
      h.recordVisit("ws", "https://later.test/", "L");
      expect(disk.file).toBeNull();
      await vi.advanceTimersByTimeAsync(2100);
      expect(JSON.parse(disk.file!).ws[0].url).toBe("https://later.test/");
    } finally {
      vi.useRealTimers();
    }
  });
});
