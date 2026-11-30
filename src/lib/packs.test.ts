import { describe, expect, it } from "vitest";
import packsBundle from "../../packs/packs.bundle.json";
import connectorsBundle from "../../even-connect/connectors.bundle.json";
import templates from "../../src-tauri/src/integrations/templates.json";

// Contract tests for the first-party role packs: the embedded bundle
// (packs/packs.bundle.json, generated + validated by
// scripts/gen-packs-bundle.mjs and shipped via include_str in market.rs)
// parses, carries the full pack format, and every referenced connector /
// stack template id resolves against the catalogs the app actually ships.
// Rust-side twins live in market.rs pack_tests.

type Pack = (typeof packsBundle)[number];

const connectorIds = new Set(connectorsBundle.map((c: { id: string }) => c.id));
const templateIds = new Set(templates.map((t: { id: string }) => t.id));

describe("role packs", () => {
  it("ships the five curated packs", () => {
    expect(packsBundle.map((p) => p.id).sort()).toEqual([
      "ai-engineer",
      "data",
      "devops",
      "founder",
      "support",
    ]);
  });

  for (const p of packsBundle as Pack[]) {
    it(`${p.id}: carries the full pack format`, () => {
      for (const field of [
        "name",
        "tagline",
        "description",
        "icon",
        "version",
        "agent_briefing",
      ] as const) {
        expect(p[field], field).toBeTruthy();
      }
      expect(Array.isArray(p.skills)).toBe(true);
      expect(Array.isArray(p.connectors)).toBe(true);
      expect(Array.isArray(p.stack_templates)).toBe(true);
      expect(p.suggested_agents.length).toBeGreaterThan(0);
    });

    it(`${p.id}: every referenced id resolves and skills are self-contained`, () => {
      for (const c of p.connectors) expect(connectorIds.has(c), `connector ${c}`).toBe(true);
      for (const t of p.stack_templates) expect(templateIds.has(t), `template ${t}`).toBe(true);
      for (const s of p.skills) {
        expect(s.name, "skill name").toBeTruthy();
        expect(s.content.length, `skill ${s.name} content inlined`).toBeGreaterThan(0);
      }
    });
  }

  it("founder bundles browser-qa with its content inlined", () => {
    const founder = packsBundle.find((p) => p.id === "founder")!;
    const qa = founder.skills.find((s) => s.name === "browser-qa");
    expect(qa?.content).toContain("Browser QA loop");
  });

  it("no em-dashes in pack copy or bundled skills", () => {
    expect(JSON.stringify(packsBundle).includes("—")).toBe(false);
  });
});
