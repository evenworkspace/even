import { describe, expect, it } from "vitest";
import { mostUsed } from "./modelUse";

const catalog = [
  { agent: "claude", models: [{ id: "", label: "Auto" }, { id: "opus", label: "Opus" }, { id: "sonnet", label: "Sonnet" }] },
  { agent: "codex", models: ["", "a", "b", "c"].map((id) => ({ id, label: id || "Auto" })) },
];
const use = (s: string) => s.split(" ").map((x) => ({ agent: x.split(":")[0], model: x.split(":")[1] }));

describe("mostUsed", () => {
  it("keeps the order and leaves out what is gone", () => {
    const got = mostUsed(catalog, use("codex:b claude:old grok:x claude:opus claude:"));
    expect(got.map((g) => `${g.agent}:${g.model.label}`)).toEqual(["codex:b", "claude:Opus", "claude:Auto"]);
  });
  it("shows five at most", () => {
    expect(mostUsed(catalog, use("codex:a codex:b codex:c codex: claude:opus claude:sonnet"))).toHaveLength(5);
  });
});
