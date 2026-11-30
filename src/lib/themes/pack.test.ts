import { readFileSync, existsSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { validateTheme } from "./engine";
import { TOKEN_KEYS, type Theme, type TokenSet } from "./types";
import { PRESETS } from "./presets";

// The downloadable theme pack (themes/build.mjs -> landing/theme-pack) is authored
// outside the app, so nothing in the build would otherwise catch a pack that the
// app's own importer rejects. This runs Even's REAL validateTheme over every
// theme in the pack — the same function the custom-theme import calls — plus the
// invariants the pack promises but the app cannot check on its own.

const PACK = join(process.cwd(), "landing", "theme-pack", "even-themes.json");
const themes: Theme[] = existsSync(PACK) ? JSON.parse(readFileSync(PACK, "utf8")) : [];

// Icon sets that actually resolve. `fluent` and `remix` exist in the IconSet
// union and in PREFIX, but map to no icons and bundle none, so a theme using one
// would silently render the default set.
const USABLE_ICON_SETS = ["hugeicons", "lucide", "phosphor", "material-symbols", "carbon", "tabler", "ant-design"];

describe("downloadable theme pack", () => {
  it("has been built", () => {
    expect(existsSync(PACK), "run `node themes/build.mjs` to build the pack").toBe(true);
    expect(themes.length).toBe(100);
  });

  it("every theme passes Even's own importer validation", () => {
    const failures = themes
      .map((t) => ({ id: t.id, errs: validateTheme(t) }))
      .filter((r) => r.errs.length);
    expect(failures.map((f) => `${f.id}: ${f.errs.join(" ")}`)).toEqual([]);
  });

  it("uses only icon sets that actually render", () => {
    const bad = themes.filter((t) => !USABLE_ICON_SETS.includes(t.icons.set));
    expect(bad.map((t) => `${t.id}=${t.icons.set}`)).toEqual([]);
  });

  it("ids are unique and never collide with a built-in preset", () => {
    const ids = themes.map((t) => t.id);
    expect(new Set(ids).size).toBe(ids.length);
    const builtin = new Set(PRESETS.map((p) => p.id));
    expect(ids.filter((id) => builtin.has(id))).toEqual([]);
  });

  it("carries every token as a plain hex color in both modes", () => {
    const bad: string[] = [];
    for (const t of themes) {
      for (const mode of ["light", "dark"] as const) {
        for (const k of TOKEN_KEYS) {
          if (!/^#[0-9a-f]{6}$/i.test(t[mode][k])) bad.push(`${t.id}.${mode}.${k}=${t[mode][k]}`);
        }
      }
    }
    expect(bad).toEqual([]);
  });

  it("actually varies shape, type and icons — not just color", () => {
    // A pack of 100 recolors would be a worse product than 20 real themes, so
    // this asserts the other three axes genuinely move.
    expect(new Set(themes.map((t) => t.radius)).size).toBeGreaterThanOrEqual(10);
    expect(new Set(themes.map((t) => t.shadow ?? "default")).size).toBeGreaterThanOrEqual(5);
    expect(new Set(themes.map((t) => t.icons.set)).size).toBeGreaterThanOrEqual(6);
    expect(new Set(themes.map((t) => t.fonts.sans)).size).toBeGreaterThanOrEqual(50);
    expect(new Set(themes.map((t) => t.fonts.mono)).size).toBeGreaterThanOrEqual(30);
  });

  it("only loads fonts it names, over https", () => {
    for (const t of themes) {
      if (!t.fontImport) continue;
      expect(t.fontImport.startsWith("https://fonts.googleapis.com/")).toBe(true);
      // Every family in the URL must appear in one of the theme's own stacks.
      const families = [...t.fontImport.matchAll(/family=([^:&]+)/g)].map((m) =>
        decodeURIComponent(m[1]).replace(/\+/g, " "),
      );
      const stacks = [t.fonts.sans, t.fonts.mono, t.fonts.display ?? ""].join(" ");
      for (const f of families) expect(stacks, `${t.id} imports ${f} unused`).toContain(f);
    }
  });

  // Every foreground/background pair the engine paints, in BOTH modes. The pack
  // build only checked five of these at first, which let themes ship that read
  // correctly in dark and were illegible in light — a dark sidebar inherited the
  // pale canvas accent's foreground, putting dark text on a dark row at 1.18:1.
  it("is legible on every surface it paints, in both modes", () => {
    const rgb = (c: string) => [1, 3, 5].map((i) => parseInt(c.slice(i, i + 2), 16));
    const lin = (v: number) => (v / 255 <= 0.04045 ? v / 255 / 12.92 : ((v / 255 + 0.055) / 1.055) ** 2.4);
    const lum = (c: string) => { const [r, g, b] = rgb(c).map(lin); return 0.2126 * r + 0.7152 * g + 0.0722 * b; };
    const ratio = (a: string, b: string) => { const [x, y] = [lum(a), lum(b)].sort((p, q) => q - p); return (x + 0.05) / (y + 0.05); };

    // text 4.5 (AA body), ui 3.0 (text on a fill), edge 1.2 (a border that has
    // not vanished — real systems are subtle here, Tailwind's is 1.23 on white).
    const pairs: [keyof TokenSet, keyof TokenSet, number][] = [
      ["foreground", "background", 4.5],
      ["card-foreground", "card", 4.5],
      ["popover-foreground", "popover", 4.5],
      ["secondary-foreground", "secondary", 4.5],
      ["muted-foreground", "background", 3.0],
      ["muted-foreground", "muted", 3.0],
      ["primary-foreground", "primary", 3.0],
      ["accent-foreground", "accent", 3.0],
      ["destructive-foreground", "destructive", 3.0],
      ["success-foreground", "success", 3.0],
      ["warning-foreground", "warning", 3.0],
      ["info-foreground", "info", 3.0],
      ["sidebar-foreground", "sidebar", 4.5],
      ["sidebar-primary-foreground", "sidebar-primary", 3.0],
      ["sidebar-accent-foreground", "sidebar-accent", 3.0],
      ["border", "background", 1.2],
      ["sidebar-border", "sidebar", 1.2],
      ["ring", "background", 1.2],
    ];

    const bad: string[] = [];
    for (const t of themes) {
      for (const mode of ["light", "dark"] as const) {
        for (const [fg, bg, min] of pairs) {
          const r = ratio(t[mode][fg], t[mode][bg]);
          if (r < min) bad.push(`${t.id} ${mode} ${fg}/${bg}=${r.toFixed(2)}<${min}`);
        }
      }
    }
    expect(bad).toEqual([]);
  });

  // Per-pair contrast cannot see a light mode that never happened. Frame and
  // Ceefax passed all 18 pairs while painting the dark mode's pure-black rail
  // onto a light canvas, so light mode read as a dark theme with a hole in it.
  // The tell is a dark surface byte-identical to its dark-mode value: nobody
  // picks the same hex for both modes deliberately. A dark rail that DIFFERS
  // between modes is a real choice (Slack, AWS, PatternFly all ship one) and is
  // intentionally left alone here.
  it("light mode has its own chrome, not the dark mode's", () => {
    const rgb = (c: string) => [1, 3, 5].map((i) => parseInt(c.slice(i, i + 2), 16));
    const lin = (v: number) => (v / 255 <= 0.04045 ? v / 255 / 12.92 : ((v / 255 + 0.055) / 1.055) ** 2.4);
    const lum = (c: string) => { const [r, g, b] = rgb(c).map(lin); return 0.2126 * r + 0.7152 * g + 0.0722 * b; };

    const surfaces: (keyof TokenSet)[] = ["sidebar", "card", "popover", "secondary", "muted", "input", "accent"];
    const bad: string[] = [];
    for (const t of themes) {
      if (lum(t.light.background) <= 0.5) continue; // not a light canvas to begin with
      for (const k of surfaces) {
        if (t.light[k].toLowerCase() === t.dark[k].toLowerCase() && lum(t.light[k]) < 0.25) {
          bad.push(`${t.id} light.${k}=${t.light[k]} is the dark-mode value`);
        }
      }
    }
    expect(bad).toEqual([]);
  });

  it("dark mode is actually darker than light mode", () => {
    const rgb = (c: string) => [1, 3, 5].map((i) => parseInt(c.slice(i, i + 2), 16));
    const lin = (v: number) => (v / 255 <= 0.04045 ? v / 255 / 12.92 : ((v / 255 + 0.055) / 1.055) ** 2.4);
    const lum = (c: string) => { const [r, g, b] = rgb(c).map(lin); return 0.2126 * r + 0.7152 * g + 0.0722 * b; };
    // Catches a theme authored for one mode and copied wholesale into the other.
    const bad = themes.filter((t) => lum(t.dark.background) >= lum(t.light.background));
    expect(bad.map((t) => t.id)).toEqual([]);
  });

  it("credits a source and describes itself", () => {
    for (const t of themes) {
      expect(t.author, `${t.id} has no author`).toMatch(/^Inspired by /);
      expect((t.description ?? "").length, `${t.id} has no description`).toBeGreaterThan(20);
    }
  });
});
