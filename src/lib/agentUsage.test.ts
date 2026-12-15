import { describe, expect, it } from "vitest";
import { costText, groupRows, limitTone, liveWindows, money, projectOf, sum, today, untilText, usageChart, windowName, type UsageRow } from "./agentUsage";

const row = (o: Partial<UsageRow>): UsageRow => ({
  day: "2026-12-15", agent: "claude", folder: "/p/a", model: "m", requests: 1, input: 10, output: 5, cache_read: 80, cache_write: 5, reported: 0, estimated: 0, unpriced: 0, ...o,
});

describe("sums", () => {
  it("adds tokens and both kinds of cost", () => {
    const s = sum([row({ reported: 1 }), row({ estimated: 2, requests: 3 })]);
    expect(s).toMatchObject({ tokens: 200, input: 30, output: 10, cached: 160, requests: 4, cost: 3, estimated: 2 });
  });
  it("groups biggest first, and worktrees under their repo", () => {
    const rows = [row({ folder: "/Users/x/.even/worktrees/Even/calm-thicket", estimated: 1 }), row({ folder: "/Users/x/.even/worktrees/Even/vault/src", estimated: 1 }), row({ folder: "/Users/x/site/", estimated: 1.5 }), row({ folder: "" })];
    expect(groupRows(rows, "project", String).map((g) => [g.name, g.cost])).toEqual([["Even", 2], ["site", 1.5], ["No project", 0]]);
    const repo = [...rows, row({ folder: "/Users/x/code/Even", estimated: 1 }), row({ folder: "/Users/x/.even/ea/jobs", estimated: 9 })];
    expect(groupRows(repo, "project", String).slice(0, 2).map((g) => [g.name, g.key, g.cost])).toEqual([["Your assistant", "/Users/x/.even/ea", 9], ["Even", "/Users/x/code/Even", 3]]);
    expect(groupRows([...repo, row({ folder: "/old/Even" })], "project", String).filter((g) => g.name === "Even")).toHaveLength(3);
    expect(projectOf("C:\\Users\\x\\.even\\worktrees\\Even\\a").name).toBe("Even");
  });
});

describe("what a cost says", () => {
  it("marks an estimate and never shows unknown as zero", () => {
    expect(costText(sum([row({ reported: 1.5 })]))).toBe("$1.50");
    expect(costText(sum([row({ estimated: 1204.4 })]))).toBe("~$1,204");
    expect(costText(sum([row({ unpriced: 100 })]))).toBe("Not known");
    expect(costText(sum([row({})]))).toBe("$0");
    expect(money(0.004)).toBe("under $0.01");
  });
});

describe("chart", () => {
  it("has a bar for every day, the empty ones too", () => {
    const c = usageChart([row({ day: "2026-12-13", estimated: 2 }), row({ estimated: 1 })], "cost", 7, "2026-12-15")!;
    expect(c.series[0].values).toEqual([0, 0, 0, 0, 2, 0, 1]);
    expect(usageChart([row({})], "cost", 1)).toBeNull();
    expect(usageChart([], "cost", 30)).toBeNull();
  });
  it("turns into weeks, then months, and loses nothing", () => {
    const weeks = usageChart([row({ day: "2026-10-10", estimated: 2 }), row({ estimated: 1 })], "cost", 0, "2026-12-15")!;
    expect(weeks.labels.length).toBe(10);
    const months = usageChart([row({ day: "2025-12-31", estimated: 2 }), row({ estimated: 1 })], "cost", 0, "2026-12-15")!;
    expect(months.labels.length).toBe(13);
    for (const c of [weeks, months]) expect(c.series[0].values.reduce((a, b) => a! + b!, 0)).toBe(3);
  });
  it("uses this computer's date", () => expect(today(new Date(2026, 0, 5, 0, 10))).toBe("2026-01-05"));
});

describe("limits", () => {
  const w = (id: string, resets_at: number, minutes = 300) => ({ id, minutes, used_pct: 10, resets_at });
  it("drops a window that has reset", () => {
    const l = { agent: "codex", plan: "team", at: 0, windows: [w("seven_day", 200, 10080), w("five_hour", 150), w("old", 50)] };
    expect(liveWindows(l, 100_000).map((x) => x.id)).toEqual(["five_hour", "seven_day"]);
  });
  it("says when and how close", () => {
    expect([untilText(60, 0), untilText(12_000, 0), untilText(90_000, 0), untilText(400_000, 0)]).toEqual(["in 1 min", "in 3 h 20 min", "in 25 h", "in 4 days"]);
    expect([79, 80, 95].map(limitTone)).toEqual(["ok", "near", "full"]);
    expect([windowName(w("five_hour", 0)), windowName(w("seven_day_opus", 0)), windowName(w("43200_minutes", 0, 43200))]).toEqual(["5 hours", "Week, opus", "30 days"]);
  });
});
