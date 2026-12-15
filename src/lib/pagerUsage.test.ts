import { beforeEach, expect, it, vi } from "vitest";

const calls: { cmd: string; args: Record<string, unknown> }[] = [];
let fail = false;
const row = (o: object) => ({ day: "2026-12-14", agent: "claude", folder: "/Users/someone/work/acme", model: "m", requests: 2, input: 10, output: 20, cache_read: 60, cache_write: 10, reported: 0, estimated: 1.5, unpriced: 0, ...o });
const usage = {
  rows: [row({}), row({ agent: "codex", folder: "/Users/someone/side", estimated: 0, reported: 3 })],
  limits: [{ agent: "claude", plan: "max", at: 1, windows: [{ id: "five_hour", minutes: 300, used_pct: 82.6, resets_at: 7200 }, { id: "seven_day", minutes: 10080, used_pct: 9, resets_at: 1 }] }],
  errors: {}, scanned_at: 5, since: "2026-12-01",
};
vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(async (cmd: string, args: Record<string, unknown>) => {
    calls.push({ cmd, args });
    if (cmd === "agent_usage" && fail) throw "disk full";
    return cmd === "agent_usage" ? usage : null;
  }),
}));
import { answerUsage, phoneUsage } from "./pagerUsage";

beforeEach(() => {
  calls.length = 0;
  fail = false;
});
const sent = () => calls.filter((c) => c.cmd === "pager_send_usage").map((c) => c.args.usage as Record<string, unknown>);

it("sends finished text, no folder paths, and only limits that still run", () => {
  const p = phoneUsage(usage, 30, false, 2000);
  expect(p.groups.agent.rows.map((r) => [r.agent, r.cost])).toEqual([["codex", "$3.00"], ["claude", "~$1.50"]]);
  expect(p.groups.project.rows.map((r) => r.name)).toEqual(["side", "acme"]);
  expect(p.limits[0].windows).toEqual([{ name: "5 hours", pct: 83, tone: "near", resets: "in 2 h" }]);
  expect(p.tiles.map((t) => t.value)).toContain("$4.50");
  expect(JSON.stringify(p)).not.toContain("/Users/");
});

it("answers at once, then after reading the files", async () => {
  await answerUsage("pair", 7);
  expect(calls.filter((c) => c.cmd === "agent_usage").map((c) => c.args)).toEqual([{ days: 7, refresh: false }, { days: 7, refresh: true }]);
  expect(sent().map((u) => u.reading)).toEqual([true, false]);
  expect(calls.every((c) => c.cmd !== "pager_send_usage" || c.args.pairingId === "pair")).toBe(true);
});

it("a period the phone made up becomes 30 days, and a failure is said", async () => {
  fail = true;
  await answerUsage("pair", 12345);
  expect(sent()).toEqual([{ days: 30, reading: false, error: "disk full" }]);
});

it("keeps long lists short", () => {
  const many = { ...usage, rows: Array.from({ length: 60 }, (_, i) => row({ model: `m${i}` })) };
  const p = phoneUsage(many, 0, false, 0);
  expect([p.groups.model.rows.length, p.groups.model.more]).toEqual([25, 35]);
});
