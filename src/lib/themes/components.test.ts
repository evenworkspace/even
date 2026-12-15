import { readFileSync, existsSync } from "node:fs";
import { join } from "node:path";
import { describe, expect, it } from "vitest";
import { componentsCss, resolveCardGlow, resolveComponents, resolveFill, validateComponents } from "./components";
import { validateTheme } from "./engine";
import { contrast, parseColor, resolveFx, type RGB } from "./fx";
import { PRESETS } from "./presets";
import { evergreenChristmas, neonCoast } from "./presets/ambient";
import { even } from "./presets/even";
import type { Theme } from "./types";

const PACK = join(process.cwd(), "landing", "theme-pack", "even-themes.json");
const pack: Theme[] = existsSync(PACK) ? JSON.parse(readFileSync(PACK, "utf8")) : [];
const withC = (components: unknown, base: Theme = even): Theme =>
  ({ ...base, id: "c-test", name: "C test", group: "custom", components }) as Theme;

describe("components schema", () => {
  it("leaves themes without components alone", () => {
    for (const t of [...PRESETS, ...pack]) expect(validateTheme(t), t.id).toEqual([]);
    for (const t of [...PRESETS, ...pack].filter((t) => !t.components)) expect(componentsCss(t)).toBe("");
  });

  it("accepts the ambient presets", () => {
    expect(validateTheme(neonCoast)).toEqual([]);
    expect(validateTheme(evergreenChristmas)).toEqual([]);
    expect(neonCoast.name).toBe("Neon Coast");
    expect(evergreenChristmas.name).toBe("Evergreen Christmas");
  });

  it("rejects unknown groups, fields and values", () => {
    const e = (c: unknown) => validateComponents({ components: c });
    expect(e({ sliders: {} })[0]).toMatch(/not a component group/);
    expect(e({ buttons: { wobble: true } })[0]).toMatch(/unknown field `wobble`/);
    expect(e({ buttons: { shape: "blob" } })[0]).toMatch(/shape` must be one of/);
    expect(e({ tabs: { selection: "rainbow" } })[0]).toMatch(/selection/);
    expect(e({ buttons: { fill: { ghost: "solid" } } })[0]).toMatch(/not a button variant/);
    expect(e({ cards: { glow: "lots" } })[0]).toMatch(/must be a number/);
    expect(e("pink")[0]).toMatch(/must be an object/);
  });

  it("only takes token names and hex colours, never url() or code", () => {
    const e = (c: unknown) => validateComponents({ components: c });
    expect(e({ accent: "url(https://x.example/a.png)" }).length).toBe(1);
    expect(e({ focus: { color: "var(--x)" } }).length).toBe(1);
    expect(e({ buttons: { glow: { color: "expression(1)" } } }).length).toBe(1);
    expect(e({ buttons: { fill: { primary: { stops: ["primary", "url(x)"] } } } }).length).toBe(1);
    expect(e({ accent: { light: "ring", dark: "#e3b65c" } })).toEqual([]);
  });

  it("needs 2 to 4 gradient stops", () => {
    const f = (n: number) => validateComponents({ components: { buttons: { fill: { primary: { stops: Array(n).fill("primary") } } } } });
    expect(f(1).length).toBe(1);
    expect(f(2)).toEqual([]);
    expect(f(4)).toEqual([]);
    expect(f(5).length).toBe(1);
  });

  it("effect.modes limits an effect to one mode", () => {
    expect(resolveFx(neonCoast).light.effect).toBeNull();
    expect(resolveFx(neonCoast).dark.effect?.name).toBe("scanlines");
    expect(validateTheme({ ...neonCoast, effect: { name: "snow", modes: ["dusk"] } } as unknown as Theme).length).toBe(1);
  });
});

// Independent check of the emitted fill: parse it back and test the label.
function stopsOf(css: string): RGB[] {
  return [...css.matchAll(/#[0-9a-f]{6}/gi)].map((m) => parseColor(m[0])!);
}

describe("button fills keep their label readable", () => {
  it("Neon Coast's gradient survives in both modes and passes the bar", () => {
    for (const mode of ["light", "dark"] as const) {
      const fill = resolveComponents(neonCoast)![mode].fills.primary;
      expect(fill.css, mode).toMatch(/^linear-gradient\(100deg,/);
      const fg = parseColor(neonCoast[mode]["primary-foreground"])!;
      for (const c of stopsOf(fill.css!)) expect(contrast(fg, c), mode).toBeGreaterThanOrEqual(3);
    }
  });

  it("falls back to the solid fill when a gradient would hide the label", () => {
    // White label on a yellow stop: 1.07:1.
    const r = resolveFill({ stops: ["primary", "#ffff00"] }, "primary", even.light, "light");
    expect(r).toEqual({ css: null, fellBack: true });
    expect(resolveFill("solid", "primary", even.light, "light")).toEqual({ css: null, fellBack: false });
  });

  it("holds across the pack with an aggressive request", () => {
    const bad: string[] = [];
    for (const t of pack) {
      const r = resolveComponents(withC({ buttons: { fill: { primary: { stops: ["primary", "accent", "#ffffff", "#000000"] } } } }, t))!;
      for (const mode of ["light", "dark"] as const) {
        const css = r[mode].fills.primary.css;
        if (!css) continue;
        const fg = parseColor(t[mode]["primary-foreground"])!;
        const need = Math.min(3, contrast(fg, parseColor(t[mode].primary)!)) - 0.01;
        for (const c of stopsOf(css)) if (contrast(fg, c) < need) bad.push(`${t.id} ${mode}`);
      }
    }
    expect(bad).toEqual([]);
  });

  it("scales card glow down until card text keeps its contrast", () => {
    expect(resolveCardGlow(5, even.dark)).toBeLessThanOrEqual(0.3);
    // A glow in the text colour has no headroom at all on a light card.
    expect(resolveCardGlow(0.3, { ...even.light, primary: even.light["card-foreground"] })).toBeLessThan(0.3);
  });
});

describe("components CSS", () => {
  const neon = componentsCss(neonCoast);
  const ever = componentsCss(evergreenChristmas);

  it("Neon Coast: slanted gradient buttons with glow, display font, neon underline tabs", () => {
    expect(neon).toContain("transform:skewX(-10deg)");
    expect(neon).toContain("background-image:var(--btn-primary-fill)");
    expect(neon).toContain("--btn-glow:0 0 18px color-mix(in srgb, #ff4fa3 45%, transparent)");
    expect(neon).toContain("font-family:var(--ui-font-display)");
    expect(neon).toContain("box-shadow:inset 0 -2px 0 var(--fx-accent),0 10px 14px -10px");
    expect(neon).toContain("@keyframes even-btn-pulse");
    expect(neon).toContain('html[data-theme-fx="off"]');
    expect(neon).toContain("prefers-reduced-motion");
  });

  it("Evergreen: rounded buttons, gold hairlines, pill tabs, warm focus glow", () => {
    expect(ever).toContain("border-radius:max(var(--radius), 6px)");
    expect(ever).toContain(".dark{--btn-primary-fill:none;");
    expect(ever).toMatch(/:root\{[^}]*--fx-accent:#a8781f;/);
    expect(ever).toMatch(/\.dark\{[^}]*--fx-accent:#e3b65c;/);
    expect(ever).toContain("solid color-mix(in srgb, var(--fx-accent) 75%, transparent)");
    expect(ever).toContain(":focus-visible:not(");
    expect(ever).not.toContain("skewX");
  });

  it("reshapes a segmented control as a whole, never its items, so the ends stay concentric", () => {
    // Pill tabs: the group becomes a capsule (items follow via index.css), and
    // the item-level radius only reaches standalone tabs.
    expect(ever).toContain('[data-slot="segmented"]{--seg-radius:9999px}');
    expect(ever).toContain(':is([role="tab"],[data-slot="pane-tab"]){border-radius:9999px}');
    // Underline tabs square standalone tabs only.
    expect(neon).toContain(':is([role="tab"],[data-slot="pane-tab"]):is(');
    for (const css of [neon, ever])
      for (const rule of css.split("\n").filter((l) => l.includes('[data-slot="segmented"] > button')))
        expect(rule, rule).not.toMatch(/border-radius/);
    const index = readFileSync(join(process.cwd(), "src", "index.css"), "utf8");
    expect(index).toContain("border-radius: max(0px, calc(var(--seg-radius) - var(--seg-pad)));");
  });

  it("never emits anything that could fetch or run", () => {
    for (const css of [neon, ever]) expect(css).not.toMatch(/url\(|@import|expression|javascript:/i);
  });

  it("the app uses the display font for headings, defaulting to the sans stack", () => {
    const index = readFileSync(join(process.cwd(), "src", "index.css"), "utf8");
    expect(index).toMatch(/\[data-even-heading\] \{\s*font-family: var\(--ui-font-display\);/);
    expect(index).toContain("--ui-font-display: var(--ui-font-sans);");
  });

  it("both presets load their fonts from Google Fonts only, with system fallbacks", () => {
    for (const t of [neonCoast, evergreenChristmas]) {
      expect(t.fontImport!.startsWith("https://fonts.googleapis.com/")).toBe(true);
      expect(t.fonts.sans).toMatch(/system-ui/);
      expect(t.fonts.display).toMatch(/sans-serif|serif/);
      expect(t.fonts.mono).toMatch(/monospace/);
    }
  });

  it("names nothing after the games or studios that inspired the vibe", () => {
    const text = JSON.stringify([neonCoast, evergreenChristmas]);
    expect(text).not.toMatch(/gta|rockstar|grand theft|vice city/i);
  });
});
