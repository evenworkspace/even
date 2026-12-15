import { readFileSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { contrast, parseColor, surfaceColors } from "./fx";
import { NAV_COLORS, NAV_MIN_CONTRAST, fitNavColor, navColorsCss, navColorsFor, type NavColor } from "./navColors";
import { PRESETS } from "./presets";
import type { Theme } from "./types";

const PACK: Theme[] = JSON.parse(
  readFileSync(join(process.cwd(), "landing", "theme-pack", "even-themes.json"), "utf8"),
);
const ALL = [...PRESETS, ...PACK];

describe("sidebar icon colours", () => {
  it("are visible on every theme's sidebar and background, light and dark", () => {
    const bad: string[] = [];
    for (const t of ALL)
      for (const mode of ["light", "dark"] as const)
        for (const surface of ["sidebar", "app"] as const) {
          const bg = surfaceColors(t, mode, surface)!;
          for (const [id, hex] of Object.entries(navColorsFor(t, mode, surface))) {
            const r = Math.min(...bg.map((b) => contrast(parseColor(hex)!, b)));
            if (r < NAV_MIN_CONTRAST) bad.push(`${t.id}.${mode}.${surface}.${id} ${r.toFixed(2)}`);
          }
        }
    expect(bad).toEqual([]);
  });

  it("keep a colour that is already visible", () => {
    expect(fitNavColor("#f43f5e", [[2, 26, 43]])).toBe("#f43f5e");
  });

  it("give neighbours in the sidebar clearly different colours", () => {
    const order: NavColor[] = [
      "pinned", "files", "changes", "sessions", "todo", "subagents", "agents", "skills", "mcps",
      "connect", "integrations", "apps", "stacks", "llms", "computers",
    ];
    for (let i = 1; i < order.length; i++) {
      const [a, b] = [order[i - 1], order[i]].map((k) => parseColor(NAV_COLORS[k])!);
      expect(Math.hypot(a[0] - b[0], a[1] - b[1], a[2] - b[2]), `${order[i - 1]}/${order[i]}`).toBeGreaterThan(90);
    }
  });

  it("falls back to a visible colour when a theme's background cannot be read", () => {
    const t = { ...ALL[0], light: { ...ALL[0].light, sidebar: "oklch(0.97 0 0)" } } as Theme;
    expect(navColorsCss(t)).toContain("--nav-pinned:#");
  });
});
