import { describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn().mockResolvedValue(vi.fn()) }));

import { chatTitle } from "./usePagerChat";

// The phone reads the running agent back out of these titles (chatAgentInfo
// in landing/pager/app.js) to drive its agent picker, so their shape is a
// contract: "<Agent> · <folder>" for a coding agent chat, "<Name>" or
// "<Name> · <Agent>" for a specialist.
describe("chatTitle", () => {
  const labels = { "inst-1": "Gmail" };

  it("leads with the agent for a coding agent chat", () => {
    expect(chatTitle(false, "pager:c1", "codex", "/Users/a/my-repo", labels)).toBe("Codex · my-repo");
    expect(chatTitle(false, "pager:c1", "opencode", undefined, labels)).toBe("OpenCode");
  });

  it("names a specialist alone on its default agent", () => {
    expect(chatTitle(true, "inst-1", undefined, "/Users/a/ws", labels)).toBe("Gmail");
  });

  it("appends a chosen agent to a specialist", () => {
    expect(chatTitle(true, "inst-1", "claude", undefined, labels)).toBe("Gmail · Claude");
  });

  it("falls back to Agent for an unknown specialist", () => {
    expect(chatTitle(true, "inst-9", undefined, undefined, labels)).toBe("Agent");
  });
});
