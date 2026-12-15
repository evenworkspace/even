// Theme audit: the legibility checks a theme must pass, as pure functions.
//
// validateTheme (engine.ts) decides whether Even can load a theme at all. This
// decides whether it reads well once loaded: every text / fill pair the engine
// paints keeps WCAG AA in both modes, the gradients, motion and effect leave
// that text where it was (fx.ts clamps them, this proves the clamp held), and
// every gradient button fill the theme asks for is actually drawn instead of
// silently falling back to the solid colour. Used by the preset tests and by
// the custom-theme file check, so built-in and user themes meet one bar.

import { resolveComponents } from "./components";
import { contrast, parseColor, resolveFx, type RGB } from "./fx";
import type { Theme, TokenSet } from "./types";

// text 4.5 (AA body), ui 3.0 (a label on a filled control, AA large / non-text),
// edge 1.2 (a border that has not vanished; Tailwind's own is 1.23 on white).
export const TOKEN_PAIRS: [keyof TokenSet, keyof TokenSet, number][] = [
  ["foreground", "background", 4.5],
  ["card-foreground", "card", 4.5],
  ["popover-foreground", "popover", 4.5],
  ["secondary-foreground", "secondary", 4.5],
  ["sidebar-foreground", "sidebar", 4.5],
  ["muted-foreground", "background", 3.0],
  ["muted-foreground", "muted", 3.0],
  ["muted-foreground", "card", 3.0],
  ["primary-foreground", "primary", 3.0],
  ["accent-foreground", "accent", 3.0],
  ["destructive-foreground", "destructive", 3.0],
  ["success-foreground", "success", 3.0],
  ["warning-foreground", "warning", 3.0],
  ["info-foreground", "info", 3.0],
  ["sidebar-primary-foreground", "sidebar-primary", 3.0],
  ["sidebar-accent-foreground", "sidebar-accent", 3.0],
  ["border", "background", 1.2],
  ["sidebar-border", "sidebar", 1.2],
  // Fills that sit on a card must not melt into it: input borders and the
  // composer use --input, secondary buttons and chat bubbles use --secondary.
  ["input", "card", 1.1],
  ["secondary", "card", 1.1],
];

const MODES = ["light", "dark"] as const;

/** Token pairs below their bar, as "mode fg/bg=ratio<bar". */
export function tokenContrastProblems(t: Theme): string[] {
  const bad: string[] = [];
  for (const mode of MODES) {
    for (const [fg, bg, min] of TOKEN_PAIRS) {
      const a = parseColor(t[mode][fg]);
      const b = parseColor(t[mode][bg]);
      if (!a || !b) {
        bad.push(`${mode} ${fg}/${bg} not a parseable colour`);
        continue;
      }
      const r = contrast(a, b);
      if (r < min - 1e-9) bad.push(`${mode} ${fg}/${bg}=${r.toFixed(2)}<${min}`);
    }
  }
  return bad;
}

// ── fx: what the resolved CSS actually paints ──────────────────────────────
const over = (b: RGB, c: RGB, a: number): RGB => [0, 1, 2].map((i) => b[i] + (c[i] - b[i]) * a) as RGB;

function cssStops(css: string): { rgb: RGB; a: number }[] {
  return [...css.matchAll(/rgba\(([\d.]+),([\d.]+),([\d.]+),([\d.]+)\)/g)].map((m) => ({
    rgb: [Number(m[1]), Number(m[2]), Number(m[3])] as RGB,
    a: Number(m[4]),
  }));
}

function painted(base: RGB, css: string): RGB[] {
  const s = cssStops(css).map((x) => over(base, x.rgb, x.a));
  const out = [...s];
  for (let i = 0; i < s.length - 1; i++) out.push(over(s[i], s[i + 1], 0.5));
  return out.length ? out : [base];
}

const SURFACE_TEXT: Record<string, [keyof TokenSet, keyof TokenSet, number][]> = {
  app: [["foreground", "background", 4.5], ["muted-foreground", "background", 3]],
  titlebar: [["sidebar-foreground", "sidebar", 4.5], ["muted-foreground", "sidebar", 3]],
  sidebar: [["sidebar-foreground", "sidebar", 4.5], ["muted-foreground", "sidebar", 3]],
  panel: [["card-foreground", "card", 4.5], ["muted-foreground", "card", 3]],
  composer: [["card-foreground", "card", 4.5], ["muted-foreground", "card", 3]],
};

/**
 * Text that a gradient, the motion layer or the effect would push below its bar
 * (or below the theme's own ratio when that is already lower). Recomputed from
 * the CSS the engine emits, independently of the clamp in fx.ts.
 */
export function fxContrastProblems(t: Theme): string[] {
  const bad: string[] = [];
  for (const mode of MODES) {
    const set = t[mode];
    const r = resolveFx(t)[mode];
    const surfaces = new Set([...Object.keys(r.surfaces), ...(r.motion ? ["app"] : []), ...(r.effect?.covers ?? [])]);
    for (const surface of surfaces) {
      for (const [fgK, bgK, bar] of SURFACE_TEXT[surface]) {
        const fg = parseColor(set[fgK]);
        const bg = parseColor(set[bgK]);
        if (!fg || !bg) continue; // fx.ts keeps unparseable themes to a whisper
        const need = Math.min(bar, contrast(fg, bg)) - 0.01;
        const css = r.surfaces[surface as keyof typeof r.surfaces];
        let layers = css ? painted(bg, css) : [bg];
        if (surface === "app" && r.motion) layers = layers.flatMap((b) => painted(b, r.motion!.css));
        if (r.effect?.covers.includes(surface as never)) {
          const o = r.effect.opacity;
          const a = r.effect.name === "bokeh" ? 1 - (1 - o) ** 2 : o;
          layers = layers.flatMap((b) => r.effect!.colors.map((c) => over(b, parseColor(c) ?? b, a)));
        }
        const worst = Math.min(...layers.map((p) => contrast(fg, p)));
        if (worst < need) bad.push(`${mode} ${surface} ${fgK}=${worst.toFixed(2)}<${need.toFixed(2)}`);
      }
    }
  }
  return bad;
}

/** Gradient button fills the theme asks for that Even would draw solid instead. */
export function fillFallbacks(t: Theme): string[] {
  const r = resolveComponents(t);
  if (!r) return [];
  const out: string[] = [];
  for (const mode of MODES)
    for (const [variant, f] of Object.entries(r[mode].fills)) if (f.fellBack) out.push(`${mode} buttons.fill.${variant}`);
  return out;
}

/** Every legibility problem with a theme, prefixed with its id. Empty = fine. */
export function auditTheme(t: Theme): string[] {
  return [...tokenContrastProblems(t), ...fxContrastProblems(t), ...fillFallbacks(t)].map((p) => `${t.id}: ${p}`);
}
