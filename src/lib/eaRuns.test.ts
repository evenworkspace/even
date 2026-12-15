import { describe, expect, it } from "vitest";
import type { Run, Target } from "@/lib/ea";
import { baseline, daysLeft, deadlineText, formatDuration, runLine, runMeta, targetProgress, targetSummary, targetValueText, withUnit } from "@/lib/eaRuns";

const target = (over: Partial<Target>): Target => ({
  id: "t1",
  metric: "Signups",
  target: 500,
  unit: "users",
  deadline: "",
  start: null,
  current: null,
  updatedMs: 0,
  history: [],
  ...over,
});

const run = (over: Partial<Run>): Run => ({
  id: "run_1",
  kind: "routine",
  name: "Content plan",
  refId: "r_1",
  mission: "",
  trigger: "schedule",
  startedMs: new Date(2026, 11, 9, 10, 0).getTime(),
  endedMs: new Date(2026, 11, 9, 10, 2, 5).getTime(),
  status: "ok",
  engine: "claude",
  model: "",
  summary: "Planned three posts.",
  error: "",
  thread: "ea",
  messageIds: [],
  checklist: [],
  detail: "",
  ...over,
});

describe("run record display", () => {
  it("durations", () => {
    expect(formatDuration(4_400)).toBe("4s");
    expect(formatDuration(125_000)).toBe("2m 5s");
    expect(formatDuration(120_000)).toBe("2m");
    expect(formatDuration(3_900_000)).toBe("1h 5m");
  });

  it("meta line: when, how long, how it started", () => {
    const m = runMeta(run({}));
    expect(m).toContain("2m 5s");
    expect(m).toContain("on schedule");
    expect(runMeta(run({ status: "running", endedMs: 0, trigger: "manual" }), run({}).startedMs + 30_000)).toContain("running 30s · run by you");
  });

  it("the line shows the summary, or the error for a run that did not go well", () => {
    expect(runLine(run({}))).toBe("Planned three posts.");
    expect(runLine(run({ status: "failed", summary: "", error: "timeout" }))).toBe("timeout");
    expect(runLine(run({ status: "skipped", summary: "", error: "Missed the 10:00 run" }))).toBe("Missed the 10:00 run");
    expect(runLine(run({ status: "running", summary: "" }))).toBe("Working on it");
    expect(runLine(run({ status: "cancelled", summary: "", error: "" }))).toBe("Cancelled");
  });
});

describe("mission targets", () => {
  it("progress from zero for a number to raise", () => {
    expect(targetProgress(target({}))).toBeNull();
    expect(targetProgress(target({ current: 125 }))).toBe(0.25);
    expect(targetProgress(target({ current: 900 }))).toBe(1);
    expect(targetProgress(target({ current: 200, start: 100 }))).toBe(0.25);
  });

  it("progress from the first reading for a number to bring down (matches the backend)", () => {
    const t = target({ metric: "Churn", target: 2, unit: "%", current: 3.5, history: [{ ts: 1, value: 5, note: "" }, { ts: 2, value: 3.5, note: "" }] });
    expect(baseline(t)).toBe(5);
    expect(targetProgress(t)).toBe(0.5);
  });

  it("values with units", () => {
    expect(withUnit(40, "%")).toBe("40%");
    expect(withUnit(2000.5, "$")).toBe("$2,000.5");
    expect(withUnit(3, "")).toBe("3");
    expect(targetValueText(target({}))).toBe("Target 500 users");
    expect(targetValueText(target({ current: 1200 }))).toBe("1,200 of 500 users");
  });

  it("deadlines in local days", () => {
    const now = new Date(2026, 11, 9, 15, 0).getTime();
    expect(daysLeft("2026-12-19", now)).toBe(10);
    expect(daysLeft("2026-12-09", now)).toBe(0);
    expect(daysLeft("2026-12-07", now)).toBe(-2);
    expect(daysLeft("soon", now)).toBeNull();
    expect(deadlineText("2026-12-19", now)).toMatch(/· 10 days left$/);
    expect(deadlineText("2026-12-08", now)).toMatch(/· 1 day late$/);
    expect(targetSummary(target({ current: 125, deadline: "2026-12-19" }), now)).toMatch(/^Signups: 125 of 500 users \(25%\), due .+ · 10 days left$/);
  });
});
