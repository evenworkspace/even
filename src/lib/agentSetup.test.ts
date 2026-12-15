import { describe, expect, it } from "vitest";
import { canInstall, privateFreeModel, stepLabel } from "@/lib/agentSetup";

const m = (...ids: string[]) => ids.map((id) => ({ id, label: id }));

describe("agent setup", () => {
  it("picks a free model that does not train on chats, never OpenCode's default", () => {
    expect(privateFreeModel(m("", "opencode/big-pickle", "opencode/hy4-flash-free", "opencode/deepseek-v4.1-flash-free"))).toBe(
      "opencode/deepseek-v4.1-flash-free",
    );
    expect(privateFreeModel(m("opencode/big-pickle", "opencode/hy4-flash-free"))).toBe("opencode/hy4-flash-free");
    expect(privateFreeModel(m("opencode/deepseek-v4.1", "opencode/big-pickle"))).toBe("");
  });
  it("installs what npm publishes and leaves the rest to its own installer", () => {
    expect(["claude", "codex", "opencode"].every(canInstall)).toBe(true);
    expect(canInstall("grok")).toBe(false);
    expect(canInstall("nope")).toBe(false);
  });
  it("says where it is", () => {
    expect(stepLabel("node", 40)).toBe("Downloading, 40%");
    expect(stepLabel("node", 100)).toBe("Unpacking");
    expect(stepLabel("", null)).toBe("Getting ready");
  });
});
