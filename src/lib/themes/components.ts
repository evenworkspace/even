// Theme components: how controls are shaped and styled.
//
// Colour tokens alone make a theme a recolour. The optional `components` block
// (types.ts) lets a theme pick a button shape, gradient fill, glow, border,
// font, density and hover motion, plus input, tab, badge, card, selection,
// scrollbar and focus styles. Everything is a name from a fixed list or a
// clamped number; this module turns it into CSS that targets the hooks Even's
// components already carry (data-slot, data-variant, data-even-selected, ...).
// No per-theme code, nothing fetched. A theme without `components` emits "".
//
// The same contrast rule as fx.ts holds: a gradient button fill must keep its
// label at the bar the theme pack enforces (3.0 on filled controls, 4.5 on
// secondary), or the button falls back to its solid token colour; card inner
// glow is scaled down until card text keeps its contrast.

import {
  checkKeys,
  contrast,
  isNum,
  isObj,
  parseColor,
  resolveColorRef,
  validateFxColor,
  type RGB,
} from "./fx";
import type { ButtonFill, FxColor, Theme, ThemeComponents, TokenSet } from "./types";

// ── allowed values ──────────────────────────────────────────────────────────
const CONTROL_SHAPES = ["sharp", "rounded", "pill"];
const BUTTON_SHAPES = [...CONTROL_SHAPES, "slant"];
const ALLOWED: Record<string, Record<string, string[] | "fill" | "glow" | "number" | "color">> = {
  buttons: {
    shape: BUTTON_SHAPES,
    fill: "fill",
    glow: "glow",
    border: ["none", "solid", "double", "neon"],
    font: ["sans", "display"],
    density: ["compact", "default", "roomy"],
    motion: ["none", "lift", "glow-pulse"],
  },
  inputs: { shape: CONTROL_SHAPES, border: ["solid", "underline", "neon", "none"] },
  tabs: { selection: ["pill", "underline", "neon-underline", "block"] },
  badges: { shape: CONTROL_SHAPES, style: ["soft", "solid", "outline"] },
  cards: { border: ["solid", "double", "accent-hairline", "neon", "none"], glow: "number", header: ["plain", "caps"] },
  selection: { style: ["fill", "pill", "underline", "left-bar", "glow"] },
  scrollbars: { style: ["thin", "accent", "bold", "hidden"] },
  focus: { style: ["ring", "glow"], color: "color" },
};
const FILL_VARIANTS = ["primary", "secondary", "destructive"];

export const COMPONENT_LIMITS = { glowBlur: 32, glowOpacity: 0.6, cardGlow: 0.3, minFillStops: 2, maxFillStops: 4 } as const;

// ── validation ──────────────────────────────────────────────────────────────
function validateFill(f: unknown, where: string, errs: string[]) {
  if (f === "solid") return;
  if (!isObj(f)) {
    errs.push(`\`${where}\` must be "solid" or a gradient object.`);
    return;
  }
  checkKeys(f, ["angle", "stops"], where, errs);
  if (f.angle !== undefined && !isNum(f.angle)) errs.push(`\`${where}.angle\` must be a number.`);
  const stops = f.stops;
  if (!Array.isArray(stops) || stops.length < COMPONENT_LIMITS.minFillStops || stops.length > COMPONENT_LIMITS.maxFillStops) {
    errs.push(`\`${where}.stops\` needs ${COMPONENT_LIMITS.minFillStops} to ${COMPONENT_LIMITS.maxFillStops} stops.`);
    return;
  }
  stops.forEach((s, i) => {
    const w = `${where}.stops[${i}]`;
    if (isObj(s) && "color" in s) {
      checkKeys(s, ["color", "at"], w, errs);
      validateFxColor(s.color, `${w}.color`, errs);
      if (s.at !== undefined && !isNum(s.at)) errs.push(`\`${w}.at\` must be a number.`);
    } else validateFxColor(s, w, errs);
  });
}

export function validateComponents(t: Record<string, unknown>): string[] {
  const errs: string[] = [];
  const c = t.components;
  if (c === undefined) return errs;
  if (!isObj(c)) return ["`components` must be an object."];
  for (const [group, val] of Object.entries(c)) {
    if (group === "accent") {
      validateFxColor(val, "components.accent", errs);
      continue;
    }
    const spec = ALLOWED[group];
    if (!spec) {
      errs.push(`\`components.${group}\` is not a component group. Use one of ${Object.keys(ALLOWED).join(", ")}.`);
      continue;
    }
    if (!isObj(val)) {
      errs.push(`\`components.${group}\` must be an object.`);
      continue;
    }
    for (const [k, v] of Object.entries(val)) {
      const where = `components.${group}.${k}`;
      const rule = spec[k];
      if (!rule) {
        errs.push(`\`components.${group}\` has an unknown field \`${k}\`.`);
        continue;
      }
      if (Array.isArray(rule)) {
        if (!rule.includes(v as string)) errs.push(`\`${where}\` must be one of ${rule.join(", ")}.`);
      } else if (rule === "number") {
        if (!isNum(v)) errs.push(`\`${where}\` must be a number.`);
      } else if (rule === "color") {
        validateFxColor(v, where, errs);
      } else if (rule === "glow") {
        if (!isObj(v)) errs.push(`\`${where}\` must be an object.`);
        else {
          checkKeys(v, ["color", "blur", "opacity"], where, errs);
          if (v.color !== undefined) validateFxColor(v.color, `${where}.color`, errs);
          if (v.blur !== undefined && !isNum(v.blur)) errs.push(`\`${where}.blur\` must be a number.`);
          if (v.opacity !== undefined && !isNum(v.opacity)) errs.push(`\`${where}.opacity\` must be a number.`);
        }
      } else if (rule === "fill") {
        if (!isObj(v)) errs.push(`\`${where}\` must be an object with primary / secondary / destructive.`);
        else
          for (const [variant, f] of Object.entries(v)) {
            if (!FILL_VARIANTS.includes(variant)) errs.push(`\`${where}.${variant}\` is not a button variant. Use ${FILL_VARIANTS.join(", ")}.`);
            else validateFill(f, `${where}.${variant}`, errs);
          }
      }
    }
  }
  return errs;
}

// ── resolution ──────────────────────────────────────────────────────────────
const clamp = (v: number, lo: number, hi: number) => Math.min(hi, Math.max(lo, v));
const r3 = (v: number) => Math.round(v * 1000) / 1000;

function pick(c: FxColor, mode: "light" | "dark"): string {
  return typeof c === "string" ? c : c[mode];
}

function mixCss(color: string, alpha: number): string {
  return `color-mix(in srgb, ${color} ${r3(alpha * 100)}%, transparent)`;
}

const FILL_TEXT: Record<string, [keyof TokenSet, keyof TokenSet, number]> = {
  primary: ["primary-foreground", "primary", 3.0],
  secondary: ["secondary-foreground", "secondary", 4.5],
  destructive: ["destructive-foreground", "destructive", 3.0],
};

export interface ResolvedFill {
  css: string | null; // null = solid (requested, or fell back for contrast)
  fellBack: boolean;
}

// A gradient fill, or null when its label would drop below the bar on any
// stop or between stops. Unparseable colours fall back too: no guessing.
export function resolveFill(fill: ButtonFill | undefined, variant: string, set: TokenSet, mode: "light" | "dark"): ResolvedFill {
  if (!fill || fill === "solid") return { css: null, fellBack: false };
  const [fgK, bgK, bar] = FILL_TEXT[variant];
  const fg = parseColor(set[fgK]);
  const base = parseColor(set[bgK]);
  const n = fill.stops.length;
  const stops = fill.stops.map((s, i) => {
    const ref = isObj(s) && "color" in s ? (s as { color: FxColor }).color : (s as FxColor);
    const at = isObj(s) && "at" in s && isNum((s as { at?: number }).at) ? (s as { at: number }).at : (i / (n - 1)) * 100;
    const css = resolveColorRef(pick(ref, mode), set);
    return { css, rgb: parseColor(css), at: clamp(at, 0, 100) };
  }).sort((a, b) => a.at - b.at);
  if (!fg || !base || stops.some((s) => !s.rgb)) return { css: null, fellBack: true };
  const need = Math.min(bar, contrast(fg, base)) - 1e-6;
  const samples: RGB[] = stops.map((s) => s.rgb!);
  for (let i = 0; i < stops.length - 1; i++)
    for (const t of [0.25, 0.5, 0.75])
      samples.push([0, 1, 2].map((k) => stops[i].rgb![k] + (stops[i + 1].rgb![k] - stops[i].rgb![k]) * t) as RGB);
  if (samples.some((c) => contrast(fg, c) < need)) return { css: null, fellBack: true };
  const angle = ((((isNum(fill.angle) ? fill.angle : 135) % 360) + 360) % 360);
  return {
    css: `linear-gradient(${r3(angle)}deg,${stops.map((s) => `${s.css} ${r3(s.at)}%`).join(",")})`,
    fellBack: false,
  };
}

// Largest inner-glow alpha (<= requested) keeping card text at its bar.
export function resolveCardGlow(requested: number, set: TokenSet, accent: string = set.primary): number {
  const want = clamp(requested, 0, COMPONENT_LIMITS.cardGlow);
  const card = parseColor(set.card);
  const glow = parseColor(accent);
  const texts = (["card-foreground", "muted-foreground"] as const).map((k) => parseColor(set[k]));
  if (!card || !glow || texts.some((t) => !t)) return Math.min(want, 0.06);
  const bars = [4.5, 3.0];
  const ok = (a: number) => {
    const c = [0, 1, 2].map((i) => card[i] + (glow[i] - card[i]) * a) as RGB;
    return texts.every((t, i) => contrast(t!, c) >= Math.min(bars[i], contrast(t!, card)) - 1e-6);
  };
  let a = want;
  while (a > 0 && !ok(a)) a = r3(a - 0.01);
  return Math.max(0, a);
}

interface ModeVars {
  fills: Record<string, ResolvedFill>;
  glow: { shadow: string; blur: number; color: string } | null;
  focus: string;
  accent: string;
  cardGlow: number;
}

export interface ResolvedComponents {
  light: ModeVars;
  dark: ModeVars;
}

function resolveMode(c: ThemeComponents, set: TokenSet, mode: "light" | "dark"): ModeVars {
  const accent = resolveColorRef(pick(c.accent ?? "primary", mode), set);
  const fills: Record<string, ResolvedFill> = {};
  for (const v of FILL_VARIANTS) fills[v] = resolveFill(c.buttons?.fill?.[v as "primary"], v, set, mode);
  let glow: ModeVars["glow"] = null;
  const g = c.buttons?.glow;
  if (g) {
    const blur = r3(clamp(isNum(g.blur) ? g.blur : 14, 0, COMPONENT_LIMITS.glowBlur));
    const op = clamp(isNum(g.opacity) ? g.opacity : 0.35, 0, COMPONENT_LIMITS.glowOpacity);
    const color = mixCss(g.color ? resolveColorRef(pick(g.color, mode), set) : accent, op);
    if (blur > 0 && op > 0) glow = { shadow: `0 0 ${blur}px ${color}`, blur, color };
  }
  return {
    fills,
    glow,
    focus: resolveColorRef(pick(c.focus?.color ?? "ring", mode), set),
    accent,
    cardGlow: c.cards?.glow ? resolveCardGlow(c.cards.glow, set, accent) : 0,
  };
}

const cache = new WeakMap<Theme, ResolvedComponents>();
export function resolveComponents(theme: Theme): ResolvedComponents | null {
  if (!theme.components) return null;
  const hit = cache.get(theme);
  if (hit) return hit;
  const r = {
    light: resolveMode(theme.components, theme.light, "light"),
    dark: resolveMode(theme.components, theme.dark, "dark"),
  };
  cache.set(theme, r);
  return r;
}

// ── CSS ─────────────────────────────────────────────────────────────────────
// Hooks. `button.bg-*` catches the many plain <button> elements styled with
// the token classes directly, so the look reaches the whole app, not just the
// shared Button component.
const BTN_ALL =
  ':is([data-slot="button"]:not([data-variant="ghost"]):not([data-variant="link"]),button.bg-primary,button.bg-secondary,button.bg-destructive)';
const BTN: Record<string, string> = {
  primary: ':is([data-slot="button"][data-variant="default"],button.bg-primary)',
  secondary: ':is([data-slot="button"][data-variant="secondary"],button.bg-secondary)',
  destructive: ':is([data-slot="button"][data-variant="destructive"],button.bg-destructive)',
};
const BTN_FILLED = ':is([data-slot="button"]:is([data-variant="default"],[data-variant="secondary"],[data-variant="destructive"]),button.bg-primary,button.bg-secondary,button.bg-destructive)';
const BTN_OUTLINE = '[data-slot="button"][data-variant="outline"]';
const INPUTS =
  ':is([data-slot="input"],[data-slot="textarea"],[data-slot="input-group"],[data-chat-drop="assistant"] .bg-card:has(> textarea))';
const TAB = ':is([role="tab"],[data-slot="pane-tab"],[data-slot="segmented"] > button)';
// Tabs whose own corners a theme may reshape. Segmented items are left out:
// they sit inside a padded group, so a theme reshapes the group (--seg-radius)
// and the items follow concentrically (index.css).
const TAB_SHAPE = ':is([role="tab"],[data-slot="pane-tab"])';
const SEGMENTED = '[data-slot="segmented"]';
const ACTIVE = ':is([data-state="active"],[data-active="true"],[aria-pressed="true"],[aria-selected="true"])';
const CARD = ':is([data-slot="dialog-content"],[data-fx-surface="panel"])';
const SELECTED = ':is([data-fx-surface="sidebar"],[data-fx-surface="titlebar"]) [data-even-selected]';
const SELECTED_SIDEBAR = '[data-fx-surface="sidebar"] [data-even-selected]';
const SELECTED_TITLEBAR = '[data-fx-surface="titlebar"] [data-even-selected]';
const HEADINGS = ':is([data-slot="dialog-title"],[data-even-heading])';
const glowMix = (pct: number) => `color-mix(in srgb, var(--fx-accent) ${pct}%, transparent)`;
const RADIUS: Record<string, string> = { sharp: "0", rounded: "max(var(--radius), 6px)", pill: "9999px" };

function modeVars(m: ModeVars): string {
  let v = "";
  for (const variant of FILL_VARIANTS) v += `--btn-${variant}-fill:${m.fills[variant].css ?? "none"};`;
  if (m.glow) v += `--btn-glow:${m.glow.shadow};--btn-glow-blur:${m.glow.blur}px;--btn-glow-color:${m.glow.color};`;
  v += `--fx-focus:${m.focus};--fx-accent:${m.accent};--card-glow:${glowMix(r3(m.cardGlow * 100))};`;
  return v;
}

export function componentsCss(theme: Theme): string {
  const c = theme.components;
  const r = resolveComponents(theme);
  if (!c || !r) return "";
  const out: string[] = [`:root{${modeVars(r.light)}}`, `.dark{${modeVars(r.dark)}}`];
  const b = c.buttons ?? {};

  // Buttons
  if (b.shape === "slant") {
    out.push(`${BTN_ALL}{border-radius:2px;transform:skewX(-10deg)}`);
  } else if (b.shape) out.push(`${BTN_ALL}{border-radius:${RADIUS[b.shape]}}`);
  if (b.fill) {
    for (const v of FILL_VARIANTS)
      if (b.fill[v as "primary"]) out.push(`${BTN[v]}{background-image:var(--btn-${v}-fill)}`);
    out.push(`${BTN_FILLED}:hover:not(:disabled){filter:brightness(1.07) saturate(1.05)}`);
  }
  const inner = b.border === "neon" ? "inset 0 0 8px color-mix(in srgb, var(--primary-foreground) 22%, transparent)" : "0 0 #0000";
  if (b.glow || b.border === "neon") out.push(`${BTN.primary}{box-shadow:${inner},var(--btn-glow,0 0 #0000)}`);
  if (b.border === "none") out.push(`${BTN_FILLED}{border-width:0}`);
  else if (b.border === "solid")
    out.push(`${BTN_FILLED}{border:max(1px,var(--border-width)) solid color-mix(in srgb, var(--fx-accent) 75%, transparent)}`);
  else if (b.border === "double")
    out.push(`${BTN_ALL}{border:3px double color-mix(in srgb, currentColor 55%, transparent)}`);
  else if (b.border === "neon")
    out.push(
      `${BTN.primary}{border:1px solid color-mix(in srgb, var(--fx-accent) 70%, white)}`,
      `${BTN_OUTLINE}{border-color:var(--fx-accent);box-shadow:0 0 10px ${glowMix(35)},inset 0 0 8px ${glowMix(20)}}`,
    );
  if (b.font === "display") out.push(`${BTN_ALL}{font-family:var(--ui-font-display)}`);
  if (b.density === "compact")
    out.push('[data-slot="button"]:not([data-size^="icon"]){height:1.75rem;padding-inline:0.7rem;font-size:0.75rem}');
  else if (b.density === "roomy")
    out.push('[data-slot="button"]:not([data-size^="icon"]){height:2.6rem;padding-inline:1.4rem}');
  if (b.motion === "lift")
    out.push(
      `${BTN_ALL}{transition:translate .15s ease,box-shadow .15s ease,filter .15s ease}`,
      `${BTN_ALL}:hover:not(:disabled){translate:0 -1px}`,
      `${BTN_ALL}:active:not(:disabled){translate:0 0}`,
      `@media (prefers-reduced-motion: reduce){${BTN_ALL}:hover:not(:disabled){translate:none}}`,
    );
  else if (b.motion === "glow-pulse")
    out.push(
      `@keyframes even-btn-pulse{0%,100%{box-shadow:${inner},var(--btn-glow,0 0 #0000)}50%{box-shadow:${inner},0 0 calc(var(--btn-glow-blur,12px) * 1.8) var(--btn-glow-color,${glowMix(45)})}}`,
      `${BTN.primary}:hover:not(:disabled){animation:even-btn-pulse 1.6s ease-in-out infinite}`,
      `@media (prefers-reduced-motion: reduce){${BTN.primary}:hover{animation:none}}`,
      `html[data-theme-fx="off"] ${BTN.primary}:hover{animation:none}`,
    );

  // Inputs and the composer
  const i = c.inputs ?? {};
  if (i.shape) out.push(`${INPUTS}{border-radius:${RADIUS[i.shape]}}`);
  if (i.border === "underline")
    out.push(`${INPUTS}{border-width:0 0 max(1px,var(--border-width)) 0;border-radius:0;box-shadow:none;background-color:transparent}`);
  else if (i.border === "neon")
    out.push(`${INPUTS}{border-color:color-mix(in srgb, var(--fx-accent) 55%, var(--border))}`);
  else if (i.border === "none") out.push(`${INPUTS}{border-color:transparent}`);

  // Tabs and segmented controls
  const tab = c.tabs?.selection;
  if (tab === "pill")
    out.push(`${TAB_SHAPE}{border-radius:9999px}`, `${SEGMENTED}{--seg-radius:9999px}`, `${TAB}${ACTIVE}{background-color:color-mix(in srgb, var(--fx-accent) 16%, transparent);color:var(--foreground);box-shadow:none}`);
  else if (tab === "underline" || tab === "neon-underline")
    out.push(
      `${TAB_SHAPE}${ACTIVE}{border-radius:0}`,
      `${TAB}${ACTIVE}{background-color:transparent;color:var(--foreground);box-shadow:inset 0 -2px 0 var(--fx-accent)${tab === "neon-underline" ? `,0 10px 14px -10px ${glowMix(85)}` : ""}}`,
    );
  else if (tab === "block")
    out.push(`${TAB}${ACTIVE}{background-color:var(--primary);color:var(--primary-foreground);box-shadow:none}`);

  // Badges
  const bd = c.badges ?? {};
  if (bd.shape) out.push(`[data-slot="badge"]{border-radius:${RADIUS[bd.shape]}}`);
  const badgeMain = '[data-slot="badge"]:is([data-variant="default"],[data-variant="secondary"])';
  if (bd.style === "soft")
    out.push(`${badgeMain}{background-color:color-mix(in srgb, var(--fx-accent) 14%, transparent);color:var(--foreground);border-color:transparent}`);
  else if (bd.style === "solid") out.push(`${badgeMain}{background-color:var(--primary);color:var(--primary-foreground)}`);
  else if (bd.style === "outline")
    out.push(`${badgeMain}{background-color:transparent;color:var(--foreground);border:1px solid color-mix(in srgb, var(--fx-accent) 60%, var(--border))}`);

  // Cards, panels and dialogs
  const cd = c.cards ?? {};
  const outer =
    cd.border === "neon" ? `0 0 0 1px ${glowMix(40)},0 0 26px ${glowMix(22)}` : "var(--tw-shadow,0 0 #0000)";
  if (cd.border === "double") out.push(`${CARD}{border-style:double;border-width:3px}`);
  else if (cd.border === "accent-hairline") out.push(`${CARD}{border-color:color-mix(in srgb, var(--fx-accent) 55%, var(--border))}`);
  else if (cd.border === "neon") out.push(`${CARD}{border-color:color-mix(in srgb, var(--fx-accent) 70%, var(--border))}`);
  else if (cd.border === "none") out.push(`${CARD}{border-color:transparent}`);
  if (cd.border === "neon" || cd.glow) out.push(`${CARD}{box-shadow:${outer}${cd.glow ? ",inset 0 0 36px var(--card-glow)" : ""}}`);
  if (cd.header === "caps") out.push(`${HEADINGS}{text-transform:uppercase;letter-spacing:0.06em}`);

  // Selected rows in the sidebar, active items in the title bar
  const sel = c.selection?.style;
  if (sel === "pill") out.push(`${SELECTED}{border-radius:9999px}`);
  else if (sel === "underline") out.push(`${SELECTED}{background-color:transparent;box-shadow:inset 0 -2px 0 var(--fx-accent)}`);
  // The title bar is a horizontal strip of icon buttons: a bar beside an icon
  // reads as a rendering glitch, so there the same mark sits underneath.
  else if (sel === "left-bar")
    out.push(
      `${SELECTED_SIDEBAR}{box-shadow:inset 3px 0 0 var(--fx-accent)}`,
      `${SELECTED_TITLEBAR}{box-shadow:inset 0 -2px 0 var(--fx-accent)}`,
    );
  else if (sel === "glow")
    out.push(`${SELECTED}{box-shadow:inset 0 0 0 1px ${glowMix(55)},0 0 12px ${glowMix(28)}}`);

  // Scrollbars
  const sb = c.scrollbars?.style;
  if (sb === "accent") out.push(`::-webkit-scrollbar-thumb{background-color:color-mix(in srgb, var(--fx-accent) 65%, var(--border))}`);
  else if (sb === "bold") out.push(`::-webkit-scrollbar-thumb{border-width:1px}`);
  else if (sb === "hidden")
    out.push(`::-webkit-scrollbar-thumb{background-color:transparent}`, `:hover::-webkit-scrollbar-thumb{background-color:var(--border)}`);

  // Focus. The ring style keeps Even's own focus ring and only recolours it, so
  // a theme can pick a ring colour without opting into the glow. Text fields
  // never get either: their cursor is enough.
  if (c.focus?.color && c.focus.style !== "glow")
    out.push(`:focus-visible{--tw-ring-color:color-mix(in srgb, var(--fx-focus) 60%, transparent)}`);
  if (c.focus?.style === "glow")
    out.push(
      `:focus-visible:not(textarea,select,input){outline:none;box-shadow:0 0 0 1px var(--fx-focus),0 0 0 3px color-mix(in srgb, var(--fx-focus) 28%, transparent),0 0 16px color-mix(in srgb, var(--fx-focus) 45%, transparent) !important}`,
    );

  return out.join("\n") + "\n";
}

// Exposed for tests.
export const COMPONENT_HOOKS = { BTN_ALL, BTN, INPUTS, TAB, TAB_SHAPE, SEGMENTED, ACTIVE, CARD, SELECTED, SELECTED_SIDEBAR, SELECTED_TITLEBAR, HEADINGS };
