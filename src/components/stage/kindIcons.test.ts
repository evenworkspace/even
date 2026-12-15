import { describe, expect, it } from "vitest";
import { Icons } from "@/components/icons";
import { STAGE_KINDS } from "@/lib/stage";
import { KIND_ICON, kindIcon } from "./kindIcons";

describe("stage kind icons", () => {
  it("gives every kind its own icon", () => {
    const icons = STAGE_KINDS.map((k) => kindIcon(k));
    expect(icons.every(Boolean)).toBe(true);
    expect(new Set(icons).size).toBe(STAGE_KINDS.length);
    expect(Object.keys(KIND_ICON).sort()).toEqual([...STAGE_KINDS].sort());
  });

  it("shows a pie for pie and donut charts, and no other kind uses it", () => {
    const pie = kindIcon("chart", { id: "p", kind: "chart", title: "P", chart: { type: "donut", labels: ["a"], series: [{ name: "s", values: [1] }] } });
    expect(pie).toBe(Icons.pie);
    expect(STAGE_KINDS.map((k) => kindIcon(k))).not.toContain(Icons.pie);
  });
});
