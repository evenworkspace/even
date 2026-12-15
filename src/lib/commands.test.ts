import { afterEach, beforeEach, expect, it, vi } from "vitest";

const models = vi.fn();
vi.mock("@/lib/agentPackages", () => ({ agentModels: () => models(), detectAgents: async () => [] }));

type Listed = { id?: string; note?: string }[];
let cmds: typeof import("@/lib/commands").agentCommands;
let ran: string[];

beforeEach(async () => {
  vi.resetModules();
  vi.useFakeTimers();
  models.mockReset();
  ran = [];
  const bus = await import("@/lib/shortcuts");
  bus.onShortcut((id) => void ran.push(id));
  cmds = (await import("@/lib/commands")).agentCommands;
});
afterEach(() => vi.useRealTimers());

const catalog = (n: number) => [{ agent: "opencode", models: Array.from({ length: n }, (_, i) => ({ id: `m${i}`, label: `M${i}` })) }];

it("answers with Even's own commands when the agents are slow to name their models", async () => {
  models.mockReturnValue(new Promise(() => {}));
  expect(cmds.list("")).toBe("loading");
  await vi.advanceTimersByTimeAsync(1000);
  expect(cmds.list("")).toBe("loading");
  await vi.advanceTimersByTimeAsync(1600);
  const out = cmds.list("settings") as Listed;
  expect(out.some((c) => c.id === "show-settings")).toBe(true);
  expect(out[out.length - 1].note).toContain("still being looked up");
  expect(models).toHaveBeenCalledTimes(1);
});

it("runs one of Even's own commands at once, and one of the user's when it is known", async () => {
  models.mockReturnValue(new Promise(() => {}));
  expect(cmds.run("show-settings")).toBe("done");
  await vi.advanceTimersByTimeAsync(1);
  expect(ran).toEqual(["show-settings"]);
  expect(cmds.run("model:opencode:m1")).toBe("loading");
  await vi.advanceTimersByTimeAsync(2600);
  expect(cmds.run("model:opencode:m1")).toContain("Try again");
  expect(cmds.run("gate-deny")).not.toBe("done");
});

it("lists the user's themes before hundreds of models, and says when there is more", async () => {
  models.mockResolvedValue(catalog(400));
  cmds.list("");
  await vi.advanceTimersByTimeAsync(1);
  const out = cmds.list("") as Listed;
  expect(out).toHaveLength(151);
  expect(out.some((c) => c.id?.startsWith("theme:"))).toBe(true);
  expect(out[150].note).toContain("Narrow it");
  expect(cmds.run("model:opencode:m399")).toBe("done");
  expect(cmds.run("nope")).toBe("no such command");
});
