// Theme surfaces and ambient effects: validation, clamping and CSS.
//
// A theme may describe gradient surfaces, a slow motion background and one
// ambient effect from a fixed built-in set (see types.ts). Everything here is
// pure: themes are data, this module turns that data into a ResolvedFx with
// every number clamped and every colour resolved, then into CSS. The runtime
// layer (components/ThemeFx.tsx) only ever reads a ResolvedFx.
//
// Contrast rule: a gradient, motion layer or particle is composited over the
// surface it decorates, and the text drawn on that surface must keep its
// contrast at or above the bar the theme pack enforces (4.5 for body text, 3.0
// for muted text), or at the theme's own ratio when that is already lower.
// When a theme asks for more than that allows, the alpha is scaled down until
// it fits. A theme can make Even prettier, never harder to read.

import {
  AMBIENT_EFFECTS,
  FX_SURFACES,
  GRADIENT_POSITIONS,
  THEME_FX_KEY,
  TOKEN_KEYS,
  type AmbientEffectName,
  type EffectSpeed,
  type EffectSurface,
  type FxColor,
  type FxSurface,
  type GradientPosition,
  type GradientType,
  type MotionSpeed,
  type MotionStyle,
  type SurfaceGradient,
  type Theme,
  type TokenSet,
} from "./types";

// ── limits ───────────────────────────────────────────────────────────────────
export const FX_LIMITS = {
  minStops: 2,
  maxStops: 5,
  surfaceAlpha: 0.6, // per gradient stop, before the contrast clamp
  motionAlpha: 0.35, // per motion stop, before the contrast clamp
  effectOpacity: 0.25, // overlay cap, before the contrast clamp
  maxParticles: 120, // per layer
  fps: 30,
} as const;

const EFFECT_SURFACES: EffectSurface[] = ["app", "titlebar", "sidebar"];
const MOTION_STYLES: MotionStyle[] = ["drift", "rotate", "hue"];
const MOTION_SPEEDS: MotionSpeed[] = ["slow", "very-slow"];
const EFFECT_SPEEDS: EffectSpeed[] = ["very-slow", "slow", "medium"];
const GRADIENT_TYPES: GradientType[] = ["linear", "radial", "conic"];

// ── colour helpers ───────────────────────────────────────────────────────────
export type RGB = [number, number, number];

const HEX_RE = /^#([0-9a-f]{3}|[0-9a-f]{6})$/i;

// Parse the colour forms themes actually use for tokens: hex and rgb()/rgba().
// Returns null for anything else (oklch, named colours); callers then fall back
// to a conservative path instead of guessing.
export function parseColor(c: string): RGB | null {
  const s = c.trim();
  const hex = /^#([0-9a-f]{3}|[0-9a-f]{6}|[0-9a-f]{8})$/i.exec(s);
  if (hex) {
    let h = hex[1];
    if (h.length === 3) h = h.split("").map((x) => x + x).join("");
    return [0, 2, 4].map((i) => parseInt(h.slice(i, i + 2), 16)) as RGB;
  }
  const rgb = /^rgba?\(\s*([\d.]+)[\s,]+([\d.]+)[\s,]+([\d.]+)/i.exec(s);
  if (rgb) return [1, 2, 3].map((i) => Math.max(0, Math.min(255, Number(rgb[i])))) as RGB;
  return null;
}

function lin(v: number): number {
  const x = v / 255;
  return x <= 0.04045 ? x / 12.92 : ((x + 0.055) / 1.055) ** 2.4;
}
export function luminance([r, g, b]: RGB): number {
  return 0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b);
}
export function contrast(a: RGB, b: RGB): number {
  const [x, y] = [luminance(a), luminance(b)].sort((p, q) => q - p);
  return (x + 0.05) / (y + 0.05);
}
function over(base: RGB, top: RGB, alpha: number): RGB {
  return [0, 1, 2].map((i) => base[i] + (top[i] - base[i]) * alpha) as RGB;
}
function lerp(a: RGB, b: RGB, t: number): RGB {
  return [0, 1, 2].map((i) => a[i] + (b[i] - a[i]) * t) as RGB;
}
// CSS filter hue-rotate(), per the Filter Effects spec matrix.
export function hueRotate([r, g, b]: RGB, deg: number): RGB {
  const a = (deg * Math.PI) / 180;
  const c = Math.cos(a);
  const s = Math.sin(a);
  const m = [
    0.213 + c * 0.787 - s * 0.213, 0.715 - c * 0.715 - s * 0.715, 0.072 - c * 0.072 + s * 0.928,
    0.213 - c * 0.213 + s * 0.143, 0.715 + c * 0.285 + s * 0.14, 0.072 - c * 0.072 - s * 0.283,
    0.213 - c * 0.213 - s * 0.787, 0.715 - c * 0.715 + s * 0.715, 0.072 + c * 0.928 + s * 0.072,
  ];
  const k = (v: number) => Math.max(0, Math.min(255, v));
  return [
    k(m[0] * r + m[1] * g + m[2] * b),
    k(m[3] * r + m[4] * g + m[5] * b),
    k(m[6] * r + m[7] * g + m[8] * b),
  ];
}

function isTokenName(s: string): s is keyof TokenSet {
  return (TOKEN_KEYS as string[]).includes(s);
}

// A colour a theme may use in fx: a token name or a plain hex. Nothing else, so
// no url(), var(), expressions or anything that could fetch or execute.
export function isFxColorRef(v: unknown): v is string {
  return typeof v === "string" && (HEX_RE.test(v) || isTokenName(v));
}

export function resolveColorRef(ref: string, set: TokenSet): string {
  return isTokenName(ref) ? set[ref] : ref;
}

// ── validation ───────────────────────────────────────────────────────────────
// Structural problems are errors (unknown names, wrong types, bad colours); out
// of range numbers are not, they are clamped when resolved.

export const isObj = (v: unknown): v is Record<string, unknown> =>
  typeof v === "object" && v !== null && !Array.isArray(v);
export const isNum = (v: unknown): v is number => typeof v === "number" && Number.isFinite(v);

export function checkKeys(o: Record<string, unknown>, allowed: string[], where: string, errs: string[]) {
  for (const k of Object.keys(o)) if (!allowed.includes(k)) errs.push(`\`${where}\` has an unknown field \`${k}\`.`);
}

function validateGradient(g: unknown, where: string, errs: string[]): void {
  if (!isObj(g)) {
    errs.push(`\`${where}\` must be an object.`);
    return;
  }
  checkKeys(g, ["type", "angle", "position", "stops"], where, errs);
  if (!GRADIENT_TYPES.includes(g.type as GradientType))
    errs.push(`\`${where}.type\` must be one of ${GRADIENT_TYPES.join(", ")}.`);
  if (g.angle !== undefined && !isNum(g.angle)) errs.push(`\`${where}.angle\` must be a number.`);
  if (g.position !== undefined && !GRADIENT_POSITIONS.includes(g.position as GradientPosition))
    errs.push(`\`${where}.position\` must be one of ${GRADIENT_POSITIONS.join(", ")}.`);
  if (!Array.isArray(g.stops) || g.stops.length < FX_LIMITS.minStops || g.stops.length > FX_LIMITS.maxStops) {
    errs.push(`\`${where}.stops\` needs ${FX_LIMITS.minStops} to ${FX_LIMITS.maxStops} stops.`);
    return;
  }
  g.stops.forEach((s, i) => {
    const w = `${where}.stops[${i}]`;
    if (!isObj(s)) {
      errs.push(`\`${w}\` must be an object.`);
      return;
    }
    checkKeys(s, ["color", "at", "alpha"], w, errs);
    if (!isFxColorRef(s.color)) errs.push(`\`${w}.color\` must be a token name or a hex colour.`);
    if (s.at !== undefined && !isNum(s.at)) errs.push(`\`${w}.at\` must be a number.`);
    if (s.alpha !== undefined && !isNum(s.alpha)) errs.push(`\`${w}.alpha\` must be a number.`);
  });
}

export function validateFxColor(c: unknown, where: string, errs: string[]): void {
  if (isObj(c)) {
    checkKeys(c, ["light", "dark"], where, errs);
    if (!isFxColorRef(c.light) || !isFxColorRef(c.dark))
      errs.push(`\`${where}\` needs a token name or hex colour for both light and dark.`);
  } else if (!isFxColorRef(c)) {
    errs.push(`\`${where}\` must be a token name or a hex colour.`);
  }
}

// Returns human-readable problems with a theme's surfaces / motion / effect.
export function validateFx(t: Record<string, unknown>): string[] {
  const errs: string[] = [];
  if (t.surfaces !== undefined) {
    if (!isObj(t.surfaces)) errs.push("`surfaces` must be an object with `light` and/or `dark`.");
    else {
      checkKeys(t.surfaces, ["light", "dark"], "surfaces", errs);
      for (const mode of ["light", "dark"] as const) {
        const m = t.surfaces[mode];
        if (m === undefined) continue;
        if (!isObj(m)) {
          errs.push(`\`surfaces.${mode}\` must be an object.`);
          continue;
        }
        for (const [k, g] of Object.entries(m)) {
          if (!FX_SURFACES.includes(k as FxSurface)) {
            errs.push(`\`surfaces.${mode}.${k}\` is not a surface. Use one of ${FX_SURFACES.join(", ")}.`);
            continue;
          }
          validateGradient(g, `surfaces.${mode}.${k}`, errs);
        }
      }
    }
  }
  if (t.motion !== undefined) {
    const m = t.motion;
    if (!isObj(m)) errs.push("`motion` must be an object.");
    else {
      checkKeys(m, ["style", "speed", "intensity", "light", "dark"], "motion", errs);
      if (!MOTION_STYLES.includes(m.style as MotionStyle))
        errs.push(`\`motion.style\` must be one of ${MOTION_STYLES.join(", ")}.`);
      if (m.speed !== undefined && !MOTION_SPEEDS.includes(m.speed as MotionSpeed))
        errs.push(`\`motion.speed\` must be one of ${MOTION_SPEEDS.join(", ")}.`);
      if (m.intensity !== undefined && !isNum(m.intensity)) errs.push("`motion.intensity` must be a number.");
      if (m.light === undefined && m.dark === undefined) errs.push("`motion` needs a `light` and/or `dark` gradient.");
      if (m.light !== undefined) validateGradient(m.light, "motion.light", errs);
      if (m.dark !== undefined) validateGradient(m.dark, "motion.dark", errs);
    }
  }
  if (t.effect !== undefined) {
    const e = t.effect;
    if (!isObj(e)) errs.push("`effect` must be an object.");
    else {
      checkKeys(e, ["name", "density", "speed", "color", "opacity", "covers", "modes"], "effect", errs);
      if (e.modes !== undefined) {
        if (!Array.isArray(e.modes) || e.modes.length === 0 || e.modes.some((m) => m !== "light" && m !== "dark"))
          errs.push("`effect.modes` must be a non-empty list of light and/or dark.");
      }
      if (!AMBIENT_EFFECTS.includes(e.name as AmbientEffectName))
        errs.push(`Unknown effect \`${String(e.name)}\`. Use one of ${AMBIENT_EFFECTS.join(", ")}.`);
      if (e.density !== undefined && e.density !== "low" && e.density !== "medium")
        errs.push("`effect.density` must be low or medium.");
      if (e.speed !== undefined && !EFFECT_SPEEDS.includes(e.speed as EffectSpeed))
        errs.push(`\`effect.speed\` must be one of ${EFFECT_SPEEDS.join(", ")}.`);
      if (e.color !== undefined) validateFxColor(e.color, "effect.color", errs);
      if (e.opacity !== undefined && !isNum(e.opacity)) errs.push("`effect.opacity` must be a number.");
      if (e.covers !== undefined) {
        if (!Array.isArray(e.covers) || e.covers.length === 0) errs.push("`effect.covers` must be a non-empty list.");
        else
          for (const c of e.covers)
            if (!EFFECT_SURFACES.includes(c as EffectSurface))
              errs.push(`\`effect.covers\` cannot include \`${String(c)}\`. Use ${EFFECT_SURFACES.join(", ")}.`);
      }
    }
  }
  return errs;
}

// ── resolution (clamp + contrast) ────────────────────────────────────────────
const clamp = (v: number, lo: number, hi: number) => Math.min(hi, Math.max(lo, v));
const round3 = (v: number) => Math.round(v * 1000) / 1000;

interface NormStop {
  css: string; // the colour as CSS (token value or hex)
  rgb: RGB | null; // null when the colour is not parseable (e.g. oklch token)
  at: number;
  alpha: number;
}
interface NormGradient {
  type: GradientType;
  angle: number;
  position: GradientPosition;
  stops: NormStop[];
}

function normalizeGradient(g: SurfaceGradient, set: TokenSet, maxAlpha: number): NormGradient {
  const n = g.stops.length;
  const stops = g.stops
    .map((s, i) => {
      const css = resolveColorRef(s.color, set);
      return {
        css,
        rgb: parseColor(css),
        at: clamp(isNum(s.at) ? s.at : n === 1 ? 0 : (i / (n - 1)) * 100, 0, 100),
        alpha: clamp(isNum(s.alpha) ? s.alpha : maxAlpha / 2, 0, maxAlpha),
      };
    })
    .sort((a, b) => a.at - b.at);
  return {
    type: g.type,
    angle: (((isNum(g.angle) ? g.angle : 180) % 360) + 360) % 360,
    position: g.position ?? "center",
    stops,
  };
}

// Colours a gradient produces over each base colour: every stop plus points
// between neighbours (and across the seam of a conic). An unparseable stop is
// tested as both black and white, the worst case either way.
function gradientSamples(bases: RGB[], g: NormGradient, scale: number, hues: number[] = [0]): RGB[] {
  const out: RGB[] = [];
  const variants = (s: NormStop): RGB[] => (s.rgb ? [s.rgb] : [[0, 0, 0], [255, 255, 255]]);
  for (const base of bases) {
    for (const hue of hues) {
      const comp = g.stops.map((s) =>
        variants(s).map((c) => over(base, hue ? hueRotate(c, hue) : c, s.alpha * scale)),
      );
      const pairs: [number, number][] = [];
      for (let i = 0; i < comp.length - 1; i++) pairs.push([i, i + 1]);
      if (g.type === "conic") pairs.push([comp.length - 1, 0]);
      for (const c of comp) out.push(...c);
      for (const [i, j] of pairs)
        for (const a of comp[i]) for (const b of comp[j]) for (const t of [0.25, 0.5, 0.75]) out.push(lerp(a, b, t));
    }
  }
  return out;
}

// The text each surface carries, and the bar it must keep.
const SURFACE_BASE: Record<FxSurface, keyof TokenSet> = {
  app: "background",
  titlebar: "sidebar",
  sidebar: "sidebar",
  panel: "card",
  composer: "card",
};
const SURFACE_TEXT: Record<FxSurface, [keyof TokenSet, number][]> = {
  app: [["foreground", 4.5], ["muted-foreground", 3.0]],
  titlebar: [["sidebar-foreground", 4.5], ["muted-foreground", 3.0]],
  sidebar: [["sidebar-foreground", 4.5], ["muted-foreground", 3.0]],
  panel: [["card-foreground", 4.5], ["muted-foreground", 3.0]],
  composer: [["card-foreground", 4.5], ["muted-foreground", 3.0]],
};

// Text colours with the minimum each must keep over `base`: the bar, or the
// theme's own ratio if it already sits below the bar (never made worse).
function textRequirements(surface: FxSurface, set: TokenSet, base: RGB): { fg: RGB; min: number }[] | null {
  const out: { fg: RGB; min: number }[] = [];
  for (const [k, bar] of SURFACE_TEXT[surface]) {
    const fg = parseColor(set[k]);
    if (!fg) return null;
    out.push({ fg, min: Math.min(bar, contrast(fg, base)) - 1e-6 });
  }
  return out;
}

function fits(reqs: { fg: RGB; min: number }[], samples: RGB[]): boolean {
  for (const s of samples) for (const r of reqs) if (contrast(r.fg, s) < r.min) return false;
  return true;
}

// Largest scale in [0, 1] for which `ok` holds (ok is monotone in practice).
function largestScale(ok: (scale: number) => boolean): number {
  if (ok(1)) return 1;
  let lo = 0;
  let hi = 1;
  for (let i = 0; i < 14; i++) {
    const mid = (lo + hi) / 2;
    if (ok(mid)) lo = mid;
    else hi = mid;
  }
  return lo;
}

// Used when a surface's colours are not parseable, so contrast cannot be
// computed. Keep it to a whisper rather than guess.
const BLIND_ALPHA = 0.06;

function rgbaCss(s: NormStop, alpha: number): string {
  const a = round3(alpha);
  if (s.rgb) return `rgba(${s.rgb.map((v) => Math.round(v)).join(",")},${a})`;
  return `color-mix(in srgb, ${s.css} ${round3(a * 100)}%, transparent)`;
}

export function gradientCss(g: NormGradient): string {
  const stops = g.stops.map((s) => `${rgbaCss(s, s.alpha)} ${round3(s.at)}%`).join(",");
  if (g.type === "linear") return `linear-gradient(${round3(g.angle)}deg,${stops})`;
  if (g.type === "radial") return `radial-gradient(ellipse at ${g.position},${stops})`;
  return `conic-gradient(from ${round3(g.angle)}deg at ${g.position},${stops})`;
}

function scaled(g: NormGradient, scale: number): NormGradient {
  return { ...g, stops: g.stops.map((s) => ({ ...s, alpha: s.alpha * scale })) };
}

export interface ResolvedMotion {
  css: string;
  style: MotionStyle;
  durationS: number;
  amplitude: number; // vmax for drift, degrees for rotate / hue
}

export interface ResolvedEffect {
  name: AmbientEffectName;
  density: "low" | "medium";
  speed: EffectSpeed;
  colors: string[]; // CSS colours; alpha is applied separately
  opacity: number; // final, after cap and contrast clamp
  covers: EffectSurface[];
}

export interface ResolvedModeFx {
  surfaces: Partial<Record<FxSurface, string>>;
  motion: ResolvedMotion | null;
  effect: ResolvedEffect | null;
}

export interface ResolvedFx {
  light: ResolvedModeFx;
  dark: ResolvedModeFx;
}

export function motionTiming(style: MotionStyle, speed: MotionSpeed, intensity: number) {
  const slow = speed === "slow";
  if (style === "drift") return { durationS: slow ? 45 : 90, amplitude: round3(4 + 8 * intensity) };
  if (style === "rotate") return { durationS: slow ? 120 : 240, amplitude: round3(20 + 70 * intensity) };
  return { durationS: slow ? 30 : 60, amplitude: round3(10 + 30 * intensity) };
}

const DEFAULT_EFFECT_COLOR: Record<AmbientEffectName, FxColor | string[]> = {
  snow: { light: "muted-foreground", dark: "foreground" },
  rain: { light: "muted-foreground", dark: "foreground" },
  stars: { light: "primary", dark: "foreground" },
  embers: "warning",
  confetti: ["primary", "info", "success", "warning", "destructive"],
  bokeh: "primary",
  scanlines: "foreground",
  grain: "foreground",
};

function effectColorRefs(e: { name: AmbientEffectName; color?: FxColor }, mode: "light" | "dark"): string[] {
  const c = e.color ?? DEFAULT_EFFECT_COLOR[e.name];
  if (Array.isArray(c)) return c;
  if (typeof c === "string") return [c];
  return [c[mode]];
}

// Every colour a surface can show once its gradient is painted (just the base
// for a plain surface), so anything drawn on it can be checked. Null when the
// theme's base colour is not parseable.
export function surfaceColors(theme: Theme, mode: "light" | "dark", surface: FxSurface): RGB[] | null {
  const set = theme[mode];
  const base = parseColor(set[SURFACE_BASE[surface]]);
  if (!base) return null;
  const g = theme.surfaces?.[mode]?.[surface];
  if (!g) return [base];
  const norm = normalizeGradient(g, set, FX_LIMITS.surfaceAlpha);
  const reqs = textRequirements(surface, set, base);
  const scale = reqs
    ? largestScale((sc) => fits(reqs, gradientSamples([base], norm, sc)))
    : Math.min(1, BLIND_ALPHA / Math.max(...norm.stops.map((s) => s.alpha), 1e-9));
  return [base, ...gradientSamples([base], norm, scale)];
}

function resolveMode(theme: Theme, mode: "light" | "dark"): ResolvedModeFx {
  const set = theme[mode];
  const out: ResolvedModeFx = { surfaces: {}, motion: null, effect: null };
  // What each surface looks like after its gradient: the base the next layer
  // (motion, particles) is composited over.
  const after: Partial<Record<FxSurface, RGB[] | null>> = {};

  for (const surface of FX_SURFACES) {
    const base = parseColor(set[SURFACE_BASE[surface]]);
    const reqs = base && textRequirements(surface, set, base);
    after[surface] = base ? [base] : null;
    const g = theme.surfaces?.[mode]?.[surface];
    if (!g) continue;
    const norm = normalizeGradient(g, set, FX_LIMITS.surfaceAlpha);
    let scale: number;
    if (base && reqs) scale = largestScale((sc) => fits(reqs, gradientSamples([base], norm, sc)));
    else scale = Math.min(1, BLIND_ALPHA / Math.max(...norm.stops.map((s) => s.alpha), 1e-9));
    const final = scaled(norm, scale);
    out.surfaces[surface] = gradientCss(final);
    if (base) after[surface] = gradientSamples([base], final, 1);
  }

  const m = theme.motion;
  const mg = m?.[mode];
  if (m && mg) {
    const intensity = clamp(isNum(m.intensity) ? m.intensity : 0.5, 0, 1);
    const speed = m.speed ?? "slow";
    const timing = motionTiming(m.style, speed, intensity);
    const norm = normalizeGradient(mg, set, FX_LIMITS.motionAlpha);
    const bg = parseColor(set.background);
    const reqs = bg && textRequirements("app", set, bg);
    const bases = after.app;
    const hues = m.style === "hue" ? [-1, -0.5, 0, 0.5, 1].map((f) => f * timing.amplitude) : [0];
    let scale: number;
    if (bases && reqs) scale = largestScale((sc) => fits(reqs, gradientSamples(bases, norm, sc, hues)));
    else scale = Math.min(1, BLIND_ALPHA / Math.max(...norm.stops.map((s) => s.alpha), 1e-9));
    const final = scaled(norm, scale);
    if (final.stops.some((s) => s.alpha > 0.002)) {
      out.motion = { css: gradientCss(final), style: m.style, ...timing };
      if (bases) after.app = gradientSamples(bases, final, 1, hues);
    }
  }

  const e = theme.effect;
  if (e && (!e.modes?.length || e.modes.includes(mode))) {
    const covers = (e.covers?.length ? [...new Set(e.covers)] : ["app"]) as EffectSurface[];
    const colors = effectColorRefs(e, mode).map((r) => resolveColorRef(r, set));
    const rgbs = colors.map(parseColor);
    let opacity = clamp(isNum(e.opacity) ? e.opacity : 0.15, 0, FX_LIMITS.effectOpacity);
    // Large soft bokeh discs overlap, so test their stacked alpha. The other
    // particles are a few pixels across and drawn sparsely; a lone particle's
    // alpha is what sits behind a glyph.
    const stacked = (a: number) => (e.name === "bokeh" ? 1 - (1 - a) ** 2 : a);
    const checks = covers.map((surface) => {
      const base = parseColor(set[SURFACE_BASE[surface]]);
      return { bases: after[surface], reqs: base && textRequirements(surface, set, base) };
    });
    if (checks.every((c) => c.bases && c.reqs) && rgbs.every(Boolean)) {
      const ok = (sc: number) =>
        checks.every((c) =>
          fits(
            c.reqs!,
            c.bases!.flatMap((b) => rgbs.map((rgb) => over(b, rgb!, stacked(opacity * sc)))),
          ),
        );
      opacity *= largestScale(ok);
    } else {
      opacity = Math.min(opacity, BLIND_ALPHA);
    }
    opacity = round3(opacity);
    if (opacity > 0.005) {
      out.effect = {
        name: e.name,
        density: e.density === "medium" ? "medium" : "low",
        speed: e.speed ?? "slow",
        colors,
        opacity,
        covers,
      };
    }
  }
  return out;
}

const resolvedCache = new WeakMap<Theme, ResolvedFx>();

// Resolve a theme's fx for both modes. Themes are treated as immutable, so the
// result is cached per theme object.
export function resolveFx(theme: Theme): ResolvedFx {
  const hit = resolvedCache.get(theme);
  if (hit) return hit;
  const r = { light: resolveMode(theme, "light"), dark: resolveMode(theme, "dark") };
  resolvedCache.set(theme, r);
  return r;
}

export function hasFx(theme: Theme): boolean {
  return !!(theme.surfaces || theme.motion || theme.effect);
}

// ── CSS ──────────────────────────────────────────────────────────────────────
// Where each surface lives in the DOM. `data-fx-surface` is set on Even's own
// shell; the assistant view is matched by its existing attributes.
export const SURFACE_SELECTORS: Record<FxSurface, string[]> = {
  app: ['[data-fx-surface="app"]', '[data-chat-drop="assistant"]'],
  titlebar: ['[data-fx-surface="titlebar"]'],
  sidebar: ['[data-fx-surface="sidebar"]', '[data-chat-drop="assistant"] .bg-sidebar'],
  panel: ['[data-fx-surface="panel"]'],
  composer: [
    '[data-fx-surface="composer"] [data-slot="input-group"]',
    '[data-chat-drop="assistant"] .bg-card:has(> textarea)',
  ],
};

const MOTION_CSS =
  "@keyframes even-fx-drift{from{transform:translate(-50%,-50%) translate3d(calc(var(--fx-amp)*-1),calc(var(--fx-amp)*-0.5),0)}" +
  "to{transform:translate(-50%,-50%) translate3d(var(--fx-amp),calc(var(--fx-amp)*0.5),0)}}" +
  "@keyframes even-fx-rotate{from{transform:translate(-50%,-50%) rotate(calc(var(--fx-amp)*-1))}" +
  "to{transform:translate(-50%,-50%) rotate(var(--fx-amp))}}" +
  "@keyframes even-fx-hue{from{filter:hue-rotate(calc(var(--fx-amp)*-1))}to{filter:hue-rotate(var(--fx-amp))}}" +
  ".even-fx-motion{position:absolute;left:50%;top:50%;width:150vmax;height:150vmax;" +
  "transform:translate(-50%,-50%);background-image:var(--fx-motion,none);" +
  "animation:var(--fx-anim) var(--fx-dur) ease-in-out infinite alternate;will-change:transform}" +
  // Theme effects off, paused or reduced motion: the gradient stays, still.
  'html[data-theme-fx="off"] .even-fx-motion{animation:none}' +
  "html[data-theme-fx-paused] .even-fx-motion{animation-play-state:paused}" +
  "@media (prefers-reduced-motion: reduce){.even-fx-motion{animation:none}}";

function motionVars(m: ResolvedMotion | null): string {
  if (!m) return "--fx-motion:none;";
  const unit = m.style === "drift" ? "vmax" : "deg";
  return (
    `--fx-motion:${m.css};--fx-anim:even-fx-${m.style};--fx-dur:${m.durationS}s;--fx-amp:${m.amplitude}${unit};`
  );
}

// CSS for a theme's fx, appended to the engine's token CSS. Empty for a theme
// with no surfaces and no motion, so plain themes pay nothing.
export function fxCss(theme: Theme): string {
  if (!theme.surfaces && !theme.motion) return "";
  const r = resolveFx(theme);
  const used = FX_SURFACES.filter((s) => r.light.surfaces[s] || r.dark.surfaces[s]);
  const vars = (m: ResolvedModeFx) =>
    used.map((s) => `--fx-${s}:${m.surfaces[s] ?? "none"};`).join("") + (theme.motion ? motionVars(m.motion) : "");
  let css = `:root{${vars(r.light)}}\n.dark{${vars(r.dark)}}\n`;
  for (const s of used) css += `${SURFACE_SELECTORS[s].join(",")}{background-image:var(--fx-${s})}\n`;
  if (theme.motion) css += MOTION_CSS + "\n";
  return css;
}

// ── user preference ─────────────────────────────────────────────────────────
// "Theme effects": motion and particles. Gradients are not affected.
export function loadFxEnabled(): boolean {
  try {
    return localStorage.getItem(THEME_FX_KEY) !== "off";
  } catch {
    return true;
  }
}

export function setFxEnabled(on: boolean): void {
  try {
    localStorage.setItem(THEME_FX_KEY, on ? "on" : "off");
  } catch {
    /* ignore */
  }
  applyFxPreference(on);
  window.dispatchEvent(new CustomEvent("even:themefx", { detail: { enabled: on } }));
  // Surfaces outside this origin (Even Canvas) honour the setting too.
  void import("./publish").then((m) => m.publishActiveTheme());
}

export function applyFxPreference(on: boolean = loadFxEnabled()): void {
  if (typeof document === "undefined") return;
  if (on) document.documentElement.removeAttribute("data-theme-fx");
  else document.documentElement.setAttribute("data-theme-fx", "off");
}

export function onFxPreferenceChange(cb: (enabled: boolean) => void): () => void {
  const h = (e: Event) => cb((e as CustomEvent).detail.enabled);
  window.addEventListener("even:themefx", h);
  return () => window.removeEventListener("even:themefx", h);
}
