import { describe, expect, it } from "vitest";
import {
  CODING_AGENTS,
  agentCan,
  agentChip,
  agentLabel,
  agentShortLabel,
  agentsPhrase,
  agentsWith,
  humanList,
} from "./codingAgents";

describe("coding agent registry", () => {
  it("lists every supported agent once, in display order", () => {
    expect(CODING_AGENTS.map((a) => a.id)).toEqual([
      "claude",
      "codex",
      "opencode",
      "grok",
      "gemini",
      "antigravity",
      "copilot",
      "kilo",
      "cursor",
      "amp",
      "kimi",
      "qwen",
    ]);
    const chips = CODING_AGENTS.map((a) => a.chip);
    expect(new Set(chips).size).toBe(chips.length);
  });

  it("resolves labels, short labels and aliases", () => {
    expect(agentLabel("claude")).toBe("Claude Code");
    expect(agentLabel("claude_code")).toBe("Claude Code");
    expect(agentShortLabel("claude")).toBe("Claude");
    expect(agentLabel("gemini")).toBe("Gemini CLI");
    expect(agentLabel("grok")).toBe("Grok");
    expect(agentChip("grok")).toBe("Gk");
    expect(agentLabel("copilot")).toBe("GitHub Copilot CLI");
    expect(agentShortLabel("copilot-cli")).toBe("Copilot");
    expect(agentLabel("agy")).toBe("Antigravity");
    expect(agentLabel("cursor-agent")).toBe("Cursor CLI");
    expect(agentLabel("mystery")).toBe("mystery");
  });

  it("gates where each agent is offered by capability", () => {
    expect(agentsWith("skills").map((a) => a.id)).toHaveLength(12);
    expect(agentsWith("headless").map((a) => a.id)).toEqual(["claude", "codex", "opencode"]);
    expect(agentsWith("chat").map((a) => a.id)).toEqual(["claude", "codex", "opencode", "grok"]);
    // Amp never asks before running a tool, Kimi Code can't start with a task,
    // and Cursor hasn't been seen to ask on a signed-in build.
    expect(agentsWith("launch").map((a) => a.id)).toEqual([
      "claude",
      "codex",
      "opencode",
      "grok",
      "gemini",
      "antigravity",
      "copilot",
      "kilo",
      "qwen",
    ]);
    expect(agentsWith("plan").map((a) => a.id)).toEqual(["claude", "grok", "antigravity", "copilot", "kilo", "qwen"]);
    expect(agentCan("gemini", "chat")).toBe(false);
    expect(agentCan("grok", "plan")).toBe(true);
    expect(agentCan("nope", "launch")).toBe(false);
  });

  it("says in the install hint when an agent needs a key, in plain copy", () => {
    const hint = (id: string) => CODING_AGENTS.find((a) => a.id === id)!.installHint;
    expect(hint("gemini")).toContain("needs a Gemini API key");
    expect(hint("kimi")).toContain("needs a paid Kimi plan or an API key");
    expect(hint("qwen")).toContain("needs a paid plan or an API key");
    for (const a of CODING_AGENTS) {
      expect(a.installHint).not.toMatch(/[\u2013\u2014]/);
      expect(a.docsUrl).toMatch(/^https:\/\//);
    }
  });

  it("builds agent lists for copy from what is installed", () => {
    expect(humanList([])).toBe("");
    expect(humanList(["Claude Code"])).toBe("Claude Code");
    expect(humanList(["Claude Code", "Codex"])).toBe("Claude Code and Codex");
    expect(humanList(["Claude Code", "Codex", "Grok"])).toBe("Claude Code, Codex and Grok");
    expect(
      agentsPhrase([
        { id: "claude", present: true },
        { id: "codex", present: false },
        { id: "grok", present: true },
      ])
    ).toBe("Claude Code and Grok");
    expect(agentsPhrase([])).toBe("your coding agents");
  });
});
