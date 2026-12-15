import { readdirSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { beforeEach, describe, expect, it, vi } from "vitest";

const invoke = vi.hoisted(() => vi.fn((..._: unknown[]) => Promise.resolve()));
vi.mock("@tauri-apps/api/core", () => ({ invoke }));
import { commandName, count, flushUsage, usageName } from "./usage";
import { UI_FAMILIES, UI_NAMES } from "./usageNames";

const files = (dir: string): string[] =>
  readdirSync(dir, { withFileTypes: true }).flatMap((e) => (e.isDirectory() ? files(join(dir, e.name)) : /\.tsx$/.test(e.name) ? [join(dir, e.name)] : []));
const code = files("src").map((f) => readFileSync(f, "utf8")).join("\n");

describe("usage names", () => {
  it("know every control in the code", () => {
    const fixed = [...code.matchAll(/data-even-ui="([^"]+)"/g)].map((m) => m[1]);
    expect(fixed.filter((n) => !UI_NAMES.includes(n))).toEqual([]);
    const made = [...code.matchAll(/data-even-ui=\{`([^$`]+)-\$\{/g)].map((m) => m[1]);
    expect(made.filter((f) => !UI_FAMILIES.includes(f))).toEqual([]);
  });
  it("never hold what the user named", () => {
    expect(usageName("start-menu")).toBe("start-menu");
    expect(usageName("start-x7f3acme")).toBe("start");
    expect(usageName("connect-service-acme-internal")).toBe("connect-service");
    expect(usageName("agent-tab-acme")).toBe("agent-tab");
    expect(usageName("acme-secret-project")).toBeNull();
    const known = (id: string) => id === "section:To-do";
    expect(commandName("section:To-do", known)).toBe("section:to-do");
    expect(commandName("app:acme.example.com", known)).toBe("app");
    expect(commandName("model:claude:opus", known)).toBe("model");
    expect(commandName("whatever", known)).toBeNull();
  });
});

describe("counting", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    flushUsage();
    invoke.mockClear();
  });
  it("sends one message a minute at most, and none when nothing happened", () => {
    for (let i = 0; i < 500; i++) count("ui.start-menu");
    count("command.zoom-in");
    expect(invoke).not.toHaveBeenCalled();
    vi.advanceTimersByTime(60_000);
    expect(invoke.mock.calls).toEqual([["telemetry_usage", { counts: { "ui.start-menu": 500, "command.zoom-in": 1 } }]]);
    vi.advanceTimersByTime(3_600_000);
    expect(invoke).toHaveBeenCalledTimes(1);
    expect(vi.getTimerCount()).toBe(0);
  });
});
