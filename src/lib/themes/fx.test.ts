import { readFileSync, existsSync } from "node:fs";
import { join } from "node:path";
import { beforeEach, describe, expect, it, vi } from "vitest";
import { validateTheme } from "./engine";
import {
  contrast,
  FX_LIMITS,
  fxCss,
  loadFxEnabled,
  parseColor,
  resolveFx,
  setFxEnabled,
  validateFx,
  type RGB,
} from "./fx";
import { effectiveFx, shouldAnimate } from "./fxRuntime";
import { createField, particleCount } from "./particles";
import { PRESETS } from "./presets";
import { evergreenChristmas as winter, neonCoast as afterglow } from "./presets/ambient";
import { even } from "./presets/even";
import { THEME_FX_KEY, TOKEN_KEYS, type Theme, type TokenSet } from "./types";

// setFxEnabled publishes the theme through an import nobody waits for. On a slow
// machine it landed after the test environment was gone and failed the whole run.
vi.mock("./publish", () => ({ publishActiveTheme: vi.fn() }));

const PACK = join(process.cwd(), "landing", "theme-pack", "even-themes.json");
const pack: Theme[] = existsSync(PACK) ? JSON.parse(readFileSync(PACK, "utf8")) : [];

// The two examples the theme-studio SKILL.md teaches. Kept identical to the
// doc so the agent's examples can never drift into something Even rejects.
const SKILL_WINTER = {
  surfaces: {
    light: {
      app: { type: "linear", angle: 180, stops: [{ color: "#d6e6f5", at: 0, alpha: 0.6 }, { color: "background", at: 60, alpha: 0 }] },
      sidebar: { type: "linear", angle: 180, stops: [{ color: "#e3eef8", alpha: 0.5 }, { color: "sidebar", alpha: 0 }] },
    },
    dark: {
      app: { type: "radial", position: "top", stops: [{ color: "#1d4b73", at: 0, alpha: 0.45 }, { color: "background", at: 70, alpha: 0 }] },
      sidebar: { type: "linear", angle: 180, stops: [{ color: "accent", alpha: 0.35 }, { color: "sidebar", alpha: 0 }] },
    },
  },
  effect: { name: "snow", density: "low", speed: "slow", opacity: 0.16, covers: ["app", "titlebar"] },
};
const SKILL_NEON = {
  surfaces: {
    dark: {
      titlebar: { type: "linear", angle: 90, stops: [{ color: "primary", at: 0, alpha: 0.18 }, { color: "#7c4dff", at: 55, alpha: 0.12 }, { color: "sidebar", at: 100, alpha: 0 }] },
    },
  },
  motion: {
    style: "drift",
    speed: "very-slow",
    intensity: 0.6,
    light: { type: "radial", position: "bottom", stops: [{ color: "#ffb199", alpha: 0.4 }, { color: "#ff9ec4", alpha: 0.25 }, { color: "background", alpha: 0 }] },
    dark: { type: "radial", position: "bottom", stops: [{ color: "#ff6a3d", alpha: 0.28 }, { color: "#ff3d8b", alpha: 0.2 }, { color: "#6a3dff", alpha: 0.14 }, { color: "background", alpha: 0 }] },
  },
  effect: { name: "scanlines", speed: "very-slow", color: "primary", opacity: 0.06 },
};

const withFx = (fx: Record<string, unknown>, base: Theme = even): Theme =>
  ({ ...base, id: "fx-test", name: "Fx test", group: "custom", ...fx }) as Theme;

describe("theme fx schema", () => {
  it("leaves every existing theme valid and untouched", () => {
    for (const t of [...PRESETS, ...pack]) expect(validateTheme(t), t.id).toEqual([]);
    // Themes without surfaces or motion pay nothing: no fx CSS is emitted.
    for (const t of PRESETS.filter((p) => !p.surfaces && !p.motion)) expect(fxCss(t)).toBe("");
    // ...and the built-ins that do paint surfaces or motion really emit CSS.
    expect(PRESETS.filter((p) => p.surfaces || p.motion).length).toBeGreaterThan(0);
  });

  it("accepts the ambient presets and the SKILL.md examples", () => {
    expect(validateTheme(winter)).toEqual([]);
    expect(validateTheme(afterglow)).toEqual([]);
    expect(validateTheme(withFx(SKILL_WINTER))).toEqual([]);
    expect(validateTheme(withFx(SKILL_NEON, afterglow))).toEqual([]);
    // ... and on top of any theme from the downloadable pack.
    for (const t of pack.slice(0, 10)) expect(validateTheme(withFx(SKILL_NEON, t)), t.id).toEqual([]);
  });

  it("rejects unknown effects, surfaces and fields", () => {
    expect(validateFx({ effect: { name: "fireworks" } })[0]).toMatch(/Unknown effect `fireworks`/);
    expect(validateFx({ surfaces: { dark: { terminal: { type: "linear", stops: [] } } } })[0]).toMatch(/not a surface/);
    expect(validateFx({ effect: { name: "snow", script: "alert(1)" } })[0]).toMatch(/unknown field `script`/);
    expect(validateFx({ effect: { name: "snow", covers: ["panel"] } })[0]).toMatch(/cannot include `panel`/);
    expect(validateFx({ effect: { name: "snow", density: "high" } })[0]).toMatch(/density/);
    expect(validateFx({ motion: { style: "spin", dark: { type: "linear", stops: [{ color: "primary" }, { color: "accent" }] } } })[0]).toMatch(/motion.style/);
    expect(validateFx({ motion: { style: "drift" } })[0]).toMatch(/needs a `light` and\/or `dark`/);
    expect(validateFx({ surfaces: "pink" })[0]).toMatch(/surfaces/);
  });

  it("only accepts token names and hex colours, never url() or code", () => {
    const grad = (color: unknown) => ({ surfaces: { dark: { app: { type: "linear", stops: [{ color }, { color: "accent" }] } } } });
    for (const bad of [
      "url(https://evil.example/x.png)",
      "var(--primary)",
      "expression(alert(1))",
      "red",
      "rgb(0,0,0)",
      "#12345",
      "#ff0000;background:url(x)",
      42,
    ])
      expect(validateFx(grad(bad)).length, String(bad)).toBeGreaterThan(0);
    for (const good of ["primary", "sidebar-accent", "#fff", "#A1B2C3"]) expect(validateFx(grad(good))).toEqual([]);
    expect(validateFx({ effect: { name: "snow", color: "url(x)" } }).length).toBe(1);
    expect(validateFx({ effect: { name: "snow", color: { light: "#fff", dark: "url(x)" } } }).length).toBe(1);
  });

  it("needs 2 to 5 stops", () => {
    const stops = (n: number) => ({ surfaces: { light: { app: { type: "linear", stops: Array.from({ length: n }, () => ({ color: "primary" })) } } } });
    expect(validateFx(stops(1)).length).toBe(1);
    expect(validateFx(stops(2))).toEqual([]);
    expect(validateFx(stops(5))).toEqual([]);
    expect(validateFx(stops(6)).length).toBe(1);
  });

  it("does not validate fx until the tokens are complete", () => {
    const broken = { ...withFx({ effect: { name: "fireworks" } }), dark: undefined };
    const errs = validateTheme(broken);
    expect(errs.some((e) => e.includes("dark"))).toBe(true);
    expect(errs.some((e) => e.includes("fireworks"))).toBe(false);
  });
});

describe("theme fx clamping", () => {
  it("clamps numbers instead of trusting them", () => {
    const t = withFx({
      surfaces: {
        dark: { app: { type: "linear", angle: -90, stops: [{ color: "#ffffff", at: 150, alpha: 5 }, { color: "accent", at: -20, alpha: -1 }] } },
      },
      effect: { name: "snow", opacity: 0.9 },
    });
    const r = resolveFx(t).dark;
    const css = r.surfaces.app!;
    // Motion on its own, so the surface above has not used up the headroom.
    const m = resolveFx(withFx({ motion: { style: "drift", intensity: 7, dark: { type: "linear", stops: [{ color: "background", alpha: 9 }, { color: "sidebar" }] } } })).dark;
    expect(css.startsWith("linear-gradient(270deg,")).toBe(true);
    // Sorted by position, positions inside 0-100.
    expect(css).toMatch(/ 0%,.* 100%\)$/);
    for (const a of alphas(css)) expect(a).toBeLessThanOrEqual(FX_LIMITS.surfaceAlpha);
    expect(alphas(m.motion!.css)[0]).toBe(FX_LIMITS.motionAlpha);
    expect(m.motion!.amplitude).toBe(12); // intensity clamped to 1
    // The opaque surface left no headroom, so the overlay was dropped outright.
    expect(r.effect).toBeNull();
    const e = resolveFx(withFx({ effect: { name: "snow", opacity: 0.9 } })).dark.effect!;
    expect(e.opacity).toBeGreaterThan(0);
    expect(e.opacity).toBeLessThanOrEqual(FX_LIMITS.effectOpacity);
  });

  it("caps overlay opacity at 0.25 even when contrast would allow more", () => {
    const r = resolveFx(withFx({ effect: { name: "stars", color: "background", opacity: 1 } })).dark;
    // Particles the colour of the background cost no contrast at all.
    expect(r.effect!.opacity).toBe(0.25);
  });

  it("defaults covers to the app background only", () => {
    expect(resolveFx(withFx({ effect: { name: "snow" } })).dark.effect!.covers).toEqual(["app"]);
  });
});

// ── contrast ─────────────────────────────────────────────────────────────────
// Independent of fx.ts's own search: parse the CSS it emits, composite every
// stop (and points between stops) over the surface, and check the text.

function alphas(css: string): number[] {
  return [...css.matchAll(/rgba\([\d.]+,[\d.]+,[\d.]+,([\d.]+)\)/g)].map((m) => Number(m[1]));
}
function stops(css: string): { rgb: RGB; a: number }[] {
  return [...css.matchAll(/rgba\(([\d.]+),([\d.]+),([\d.]+),([\d.]+)\)/g)].map((m) => ({
    rgb: [Number(m[1]), Number(m[2]), Number(m[3])] as RGB,
    a: Number(m[4]),
  }));
}
const over = (b: RGB, c: RGB, a: number): RGB => [0, 1, 2].map((i) => b[i] + (c[i] - b[i]) * a) as RGB;
function painted(base: RGB, css: string): RGB[] {
  const s = stops(css).map((x) => over(base, x.rgb, x.a));
  const out = [...s];
  for (let i = 0; i < s.length - 1; i++) out.push(over(s[i], s[i + 1], 0.5));
  return out;
}

const SURFACE_TEXT: Record<string, [keyof TokenSet, keyof TokenSet, number][]> = {
  app: [["foreground", "background", 4.5], ["muted-foreground", "background", 3]],
  titlebar: [["sidebar-foreground", "sidebar", 4.5], ["muted-foreground", "sidebar", 3]],
  sidebar: [["sidebar-foreground", "sidebar", 4.5], ["muted-foreground", "sidebar", 3]],
  panel: [["card-foreground", "card", 4.5], ["muted-foreground", "card", 3]],
  composer: [["card-foreground", "card", 4.5], ["muted-foreground", "card", 3]],
};

function contrastProblems(t: Theme): string[] {
  const bad: string[] = [];
  for (const mode of ["light", "dark"] as const) {
    const set = t[mode];
    const r = resolveFx(t)[mode];
    for (const [surface, css] of Object.entries(r.surfaces)) {
      for (const [fgK, bgK, bar] of SURFACE_TEXT[surface]) {
        const fg = parseColor(set[fgK])!;
        const bg = parseColor(set[bgK])!;
        const need = Math.min(bar, contrast(fg, bg)) - 0.01;
        let layers = painted(bg, css!);
        if (surface === "app" && r.motion) layers = layers.flatMap((b) => painted(b, r.motion!.css));
        if (r.effect?.covers.includes(surface as never)) {
          const o = r.effect.opacity;
          const a = r.effect.name === "bokeh" ? 1 - (1 - o) ** 2 : o;
          layers = layers.flatMap((b) => r.effect!.colors.map((c) => over(b, parseColor(c)!, a)));
        }
        for (const p of layers) {
          const c = contrast(fg, p);
          if (c < need) bad.push(`${t.id} ${mode} ${surface} ${fgK}=${c.toFixed(2)}<${need.toFixed(2)}`);
        }
      }
    }
  }
  return bad;
}

describe("theme fx never costs text its contrast", () => {
  it("holds for the ambient presets", () => {
    expect(contrastProblems(winter)).toEqual([]);
    expect(contrastProblems(afterglow)).toEqual([]);
  });

  it("holds when a theme asks for far too much", () => {
    // Opaque white over a dark theme, opaque black over a light one, on every
    // surface, plus a full-strength overlay in the text colour.
    const loud = (c: string) => ({
      type: "linear",
      stops: [{ color: c, alpha: 1 }, { color: "foreground", alpha: 1 }, { color: c, alpha: 1 }],
    });
    const surfaces = (c: string) => Object.fromEntries(["app", "titlebar", "sidebar", "panel", "composer"].map((s) => [s, loud(c)]));
    const t = withFx({
      surfaces: { light: surfaces("#000000"), dark: surfaces("#ffffff") },
      motion: { style: "hue", intensity: 1, light: loud("#ff0000"), dark: loud("#00ffff") },
      effect: { name: "snow", color: "foreground", opacity: 1, covers: ["app", "titlebar", "sidebar"] },
    });
    expect(contrastProblems(t)).toEqual([]);
    // And the clamp actually bit: nothing like the requested alpha survived.
    expect(Math.max(...alphas(resolveFx(t).dark.surfaces.app!))).toBeLessThan(0.6);
  });

  it("holds across the whole downloadable pack with the SKILL examples applied", () => {
    const bad = pack.flatMap((t) => [...contrastProblems(withFx(SKILL_WINTER, t)), ...contrastProblems(withFx(SKILL_NEON, t))]);
    expect(bad).toEqual([]);
  });

  it("stays a whisper when token colours cannot be parsed", () => {
    const oklch = Object.fromEntries(TOKEN_KEYS.map((k) => [k, "oklch(0.3 0.05 250)"])) as unknown as TokenSet;
    const t = withFx({ surfaces: { dark: { app: { type: "linear", stops: [{ color: "primary", alpha: 0.6 }, { color: "#ffffff", alpha: 0.6 }] } } }, effect: { name: "snow", opacity: 0.25 } }, { ...even, dark: oklch });
    const r = resolveFx(t).dark;
    expect(r.surfaces.app).toContain("color-mix(in srgb, oklch(0.3 0.05 250) 6%, transparent)");
    expect(r.effect!.opacity).toBeLessThanOrEqual(0.06);
  });
});

describe("theme fx CSS", () => {
  it("emits per-mode variables and surface rules, nothing external", () => {
    const css = fxCss(winter);
    expect(css).toMatch(/^:root\{--fx-app:linear-gradient\(180deg,rgba\(/);
    expect(css).toContain('.dark{--fx-app:radial-gradient(ellipse at bottom right,');
    expect(css).toContain('[data-fx-surface="app"],[data-chat-drop="assistant"]{background-image:var(--fx-app)}');
    expect(css).toContain('[data-fx-surface="titlebar"]{background-image:var(--fx-titlebar)}');
    // Surfaces the theme does not paint get no rule at all.
    expect(css).not.toContain("--fx-panel");
    for (const t of [winter, afterglow]) {
      expect(fxCss(t)).not.toMatch(/url\(|@import|expression|javascript:/i);
    }
  });

  it("sets a surface to none in a mode that does not paint it", () => {
    const css = fxCss(withFx({ surfaces: { dark: { panel: { type: "conic", angle: 45, stops: [{ color: "primary", alpha: 0.1 }, { color: "accent", alpha: 0.1 }] } } } }));
    expect(css).toContain(":root{--fx-panel:none;}");
    expect(css).toMatch(/\.dark\{--fx-panel:conic-gradient\(from 45deg at center,/);
  });

  it("adds the motion layer only for motion themes, with a still fallback", () => {
    expect(fxCss(withFx({ surfaces: SKILL_WINTER.surfaces }))).not.toContain("even-fx-motion");
    const css = fxCss(afterglow);
    expect(css).toContain("--fx-anim:even-fx-drift;--fx-dur:90s;--fx-amp:8vmax;");
    expect(css).toContain("@keyframes even-fx-drift");
    // Reduced motion, effects off, paused: the gradient stays, the animation stops.
    expect(css).toContain("@media (prefers-reduced-motion: reduce){.even-fx-motion{animation:none}}");
    expect(css).toContain('html[data-theme-fx="off"] .even-fx-motion{animation:none}');
    expect(css).toContain("html[data-theme-fx-paused] .even-fx-motion{animation-play-state:paused}");
  });
});

describe("reduced motion and the theme effects setting", () => {
  const mode = resolveFx(afterglow).dark;
  const signals = { enabled: true, reducedMotion: false, hidden: false, idleUnfocused: false, lowBattery: false };

  it("drops particles but keeps the (still) motion gradient under reduced motion", () => {
    const r = effectiveFx(mode, { enabled: true, reducedMotion: true });
    expect(r.effect).toBeNull();
    expect(r.motion).not.toBeNull();
    expect(shouldAnimate({ ...signals, reducedMotion: true })).toBe(false);
  });

  it("turning theme effects off drops particles and stops motion", () => {
    expect(effectiveFx(mode, { enabled: false, reducedMotion: false }).effect).toBeNull();
    expect(shouldAnimate({ ...signals, enabled: false })).toBe(false);
    expect(effectiveFx(mode, { enabled: true, reducedMotion: false }).effect).not.toBeNull();
  });

  it("pauses while hidden, idle unfocused or low on battery", () => {
    expect(shouldAnimate(signals)).toBe(true);
    expect(shouldAnimate({ ...signals, hidden: true })).toBe(false);
    expect(shouldAnimate({ ...signals, idleUnfocused: true })).toBe(false);
    expect(shouldAnimate({ ...signals, lowBattery: true })).toBe(false);
  });

  describe("persisted setting", () => {
    beforeEach(() => localStorage.removeItem(THEME_FX_KEY));
    it("is on by default and remembers off", () => {
      const attrs = new Map<string, string>();
      (globalThis as Record<string, unknown>).document = {
        documentElement: {
          setAttribute: (k: string, v: string) => attrs.set(k, v),
          removeAttribute: (k: string) => attrs.delete(k),
        },
      };
      expect(loadFxEnabled()).toBe(true);
      setFxEnabled(false);
      expect(localStorage.getItem(THEME_FX_KEY)).toBe("off");
      expect(loadFxEnabled()).toBe(false);
      expect(attrs.get("data-theme-fx")).toBe("off");
      setFxEnabled(true);
      expect(loadFxEnabled()).toBe(true);
      expect(attrs.has("data-theme-fx")).toBe(false);
      delete (globalThis as Record<string, unknown>).document;
    });
  });
});

describe("ambient particles", () => {
  const snow = resolveFx(winter).dark.effect!;

  it("caps particle count and scales with area and density", () => {
    expect(particleCount(snow, 8000, 8000)).toBe(FX_LIMITS.maxParticles);
    const low = particleCount(snow, 1440, 900);
    const med = particleCount({ ...snow, density: "medium" }, 1440, 900);
    expect(low).toBeGreaterThan(10);
    expect(med).toBeGreaterThan(low);
    expect(particleCount({ ...snow, name: "scanlines" }, 1440, 900)).toBe(0);
    expect(particleCount(snow, 0, 0)).toBe(0);
  });

  it("textures have no particle field; particle fields keep their count and stay drawable", () => {
    expect(createField({ ...snow, name: "grain" }, 100, 100)).toBeNull();
    const calls: number[] = [];
    const alphasSet: number[] = [];
    const ctx = new Proxy(
      {},
      {
        get: (_t, k) => (k === "globalAlpha" ? 1 : () => calls.push(1)),
        set: (_t, k, v) => {
          if (k === "globalAlpha") alphasSet.push(v);
          return true;
        },
      },
    ) as unknown as CanvasRenderingContext2D;
    for (const name of ["snow", "rain", "stars", "embers", "confetti"] as const) {
      let seed = 1;
      const rand = () => ((seed = (seed * 16807) % 2147483647) / 2147483647);
      const f = createField({ ...snow, name }, 1200, 800, rand)!;
      const n = f.count;
      for (let i = 0; i < 300; i++) f.step(1 / 30);
      f.draw(ctx);
      expect(f.count).toBe(n);
    }
    expect(calls.length).toBeGreaterThan(0);
    // Every particle is drawn at or under the resolved opacity (the trailing 1
    // is the context being reset after each frame).
    const drawn = alphasSet.filter((a) => a !== 1);
    expect(drawn.length).toBeGreaterThan(0);
    expect(Math.max(...drawn)).toBeLessThanOrEqual(snow.opacity + 1e-9);
  });
});
