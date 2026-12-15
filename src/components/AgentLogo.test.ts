import { describe, expect, it } from "vitest";
import { CODING_AGENTS } from "@/lib/codingAgents";
import { agentLogoSvg, withOwnIds } from "./AgentLogo";

describe("agent logos", () => {
  it("has one for every coding agent in the registry", () => {
    expect(CODING_AGENTS.filter((a) => !agentLogoSvg(a.id)).map((a) => a.id)).toEqual([]);
  });
  it("finds it by alias too", () => {
    for (const a of CODING_AGENTS) for (const alias of a.aliases) expect(agentLogoSvg(alias)).toBe(agentLogoSvg(a.id));
  });
  it("keeps every gradient reference pointing at its own copy", () => {
    for (const a of CODING_AGENTS) {
      const svg = withOwnIds(agentLogoSvg(a.id)!, "x1");
      for (const [, ref] of svg.matchAll(/url\(#([^)]+)\)/g)) {
        expect(ref.startsWith("x1")).toBe(true);
        expect(svg).toContain(`id="${ref}"`);
      }
    }
  });
});
