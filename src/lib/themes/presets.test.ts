import { describe, expect, it } from "vitest";
import { validateTheme } from "./engine";
import { auditTheme } from "./audit";
import { DEFAULT_THEME_ID, PRESETS } from "./presets";

// The built-in presets are Even's default look, so they are held to the same
// bar as an imported theme — valid per the engine's own validator, legible per
// the audit (token contrast, clamped fx contrast, gradient fills that actually
// draw), with unique ids and a present, calm default.

describe("built-in theme presets", () => {
  it("every preset passes the engine's own validator", () => {
    const bad = PRESETS.flatMap((t) => validateTheme(t).map((e) => `${t.id}: ${e}`));
    expect(bad).toEqual([]);
  });

  it("every preset passes the legibility audit, in both modes", () => {
    const bad = PRESETS.flatMap((t) => auditTheme(t));
    expect(bad).toEqual([]);
  });

  it("ids are unique and the default resolves", () => {
    const ids = PRESETS.map((t) => t.id);
    expect(new Set(ids).size).toBe(ids.length);
    expect(PRESETS.some((t) => t.id === DEFAULT_THEME_ID)).toBe(true);
  });

  it("keeps the default Even theme calm: system UI, hugeicons, no motion", () => {
    const even = PRESETS.find((t) => t.id === DEFAULT_THEME_ID)!;
    expect(even.icons.set).toBe("hugeicons");
    expect(even.motion).toBeUndefined();
    expect(even.effect).toBeUndefined();
    expect(even.controls).toBeUndefined(); // app-default control typography
  });
});
