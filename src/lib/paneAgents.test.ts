import { expect, it } from "vitest";
import { merge } from "@/lib/paneAgents";

const a = (agent: string) => ({ agent, cwd: "/w", args: [agent] });

it("shows what Even started until the backend has looked, then what is true", () => {
  const guess = new Map([["t1", { ...a("claude"), at: 1_000 }]]);
  expect(merge({}, guess, 5_000, false).t1.agent).toBe("claude");
  expect(merge({ t1: a("codex") }, guess, 5_000, false).t1.agent).toBe("codex");
  expect(merge({}, guess, 60_000, false)).toEqual({});
  // Windows: nobody can tell, so it stays.
  expect(merge({}, guess, 60_000, true).t1.agent).toBe("claude");
});
