import { describe, expect, it } from "vitest";
import { agentsFor, applyToggles, changes, itemLabel, reachLabel } from "@/lib/agentToggles";
import type { AgentInfo } from "@/lib/agents";

const caps = { mcp: true, skills: true, launch: true, chat: true, headless: true, reviewer: true, inline: true, plan: true };
const a = (id: string, label: string, more: Partial<AgentInfo> = {}): AgentInfo => ({ id, label, present: true, capabilities: caps, ...more });
const three = [a("claude", "Claude Code"), a("codex", "Codex"), a("grok", "Grok")];

describe("who an MCP or skill is on for", () => {
  it("is said in words", () => {
    expect(reachLabel(three, {})).toBe("Off");
    expect(reachLabel(three, { claude: true })).toBe("Claude");
    expect(reachLabel(three, { claude: true, grok: true })).toBe("Claude, Grok");
    expect(reachLabel(three, { claude: true, codex: true, grok: true })).toBe("All agents");
    expect(reachLabel([...three, a("amp", "Amp")], { claude: true, codex: true, grok: true })).toBe("3 of 4");
    expect(reachLabel([], {})).toBe("No agents");
    // An agent that is gone does not count.
    expect(reachLabel(three, { gone: true })).toBe("Off");
  });

  it("drops the package ids from a skill's name", () => {
    expect(itemLabel("evenpkg_fc4bc55fa230_a9d27e1dc5_agent_creator")).toBe("agent-creator");
    expect(itemLabel("n8n-even-setup")).toBe("n8n-even-setup");
  });

  it("offers installed agents that can take it", () => {
    const list = [...three, a("kimi", "Kimi", { present: false }), a("x", "X", { capabilities: { ...caps, skills: false } })];
    expect(agentsFor(list, "skills").map((x) => x.id)).toEqual(["claude", "codex", "grok"]);
    expect(agentsFor(list, "mcp").map((x) => x.id)).toContain("x");
  });

  it("changes only what differs, one at a time, past a failure", async () => {
    const list = changes([{ name: "even", kind: "mcp", connected: { claude: true } }], three, true);
    expect(list.map((t) => t.agent)).toEqual(["codex", "grok"]);
    let running = 0;
    const seen: string[] = [];
    const err = await applyToggles(list, async (t) => {
      expect(++running).toBe(1);
      await Promise.resolve();
      running--;
      seen.push(t.agent);
      if (t.agent === "codex") throw "busy";
    });
    expect(seen).toEqual(["codex", "grok"]);
    expect(err).toBe("Couldn't turn even on for Codex: Busy.");
  });
});
