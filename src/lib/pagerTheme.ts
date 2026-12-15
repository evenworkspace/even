// Capture the desktop's active theme as a small palette and pack it into the
// pairing QR, so the phone (even.dev/pager) can match whatever theme the user
// has set here, including custom themes and light mode. The palette rides in the
// QR's URL fragment next to the pair code and key, so like them it never reaches
// any server: the relay stays blind.

import { getActiveTheme } from "./themes/engine";
import { hasFx, loadFxEnabled, resolveFx, type ResolvedEffect, type ResolvedModeFx, type ResolvedMotion } from "./themes/fx";
import { resolveComponents } from "./themes/components";
import type { Theme, ThemeComponents } from "./themes/types";

// The Even design tokens we send. Kept small: just what the pager surfaces use.
const TOKENS: Array<[keyof PagerPalette, string]> = [
  ["background", "--background"],
  ["popover", "--popover"],
  ["foreground", "--foreground"],
  ["mutedForeground", "--muted-foreground"],
  ["border", "--border"],
  ["primary", "--primary"],
  ["primaryForeground", "--primary-foreground"],
  ["destructive", "--destructive"],
  ["warning", "--warning"],
  ["info", "--info"],
  ["card", "--card"],
  ["muted", "--muted"],
  ["accent", "--accent"],
  ["success", "--success"],
  ["radius", "--radius"],
  ["borderWidth", "--border-width"],
  ["fontSans", "--ui-font-sans"],
  ["fontMono", "--ui-font-mono"],
];

// The theme engine injects the active theme's web font as this <link>.
const THEME_FONT_LINK_ID = "even-theme-font";

export type PagerPalette = {
  background: string;
  popover: string;
  foreground: string;
  mutedForeground: string;
  border: string;
  primary: string;
  primaryForeground: string;
  destructive: string;
  warning: string;
  /** Theme's info/accent color — used for chat links and emphasis on the phone. */
  info?: string;
  fontSans?: string;
  fontMono?: string;
  /** URL of the theme's web font stylesheet, when it ships one. */
  fontImport?: string;
  /** The active theme's resolved effects and component styles for the
   *  current mode (PagerThemeFx). Rides only on the encrypted `theme` frame,
   *  never in the QR. */
  fx?: PagerThemeFx;
  /** Extra tokens sandboxed stage apps need for the --even-* variables
   *  (src/lib/stageTheme.ts). Older phones ignore them. */
  card?: string;
  muted?: string;
  accent?: string;
  success?: string;
  radius?: string;
  borderWidth?: string;
};

/** What the phone gets of the desktop theme's effects, for the mode the
 *  desktop shows right now. Every value comes from the theme-fx resolvers
 *  (src/lib/themes/fx.ts resolveFx, components.ts resolveComponents), so it
 *  is already clamped and contrast-checked; the phone (landing/pager/fx.js)
 *  checks it again as untrusted data. */
export type PagerThemeFx = {
  v: 2;
  mode: "light" | "dark";
  /** The desktop's "Theme effects" switch. Off: no motion, no particles,
   *  gradients stay. */
  enabled: boolean;
  /** CSS gradient per surface (ResolvedModeFx.surfaces). */
  surfaces?: ResolvedModeFx["surfaces"];
  motion?: ResolvedMotion;
  effect?: ResolvedEffect & { modes?: Array<"light" | "dark"> };
  components?: PagerComponents;
  /** Control weight, case and tracking (Theme.controls). */
  controls?: Theme["controls"];
  /** Headings font (Theme.fonts.display), when the theme sets one. */
  displayFont?: string;
};

type ThemeButtons = NonNullable<ThemeComponents["buttons"]>;

/** ThemeComponents with colours resolved for one mode. */
export type PagerComponents = Pick<ThemeComponents, "inputs" | "tabs" | "badges" | "selection"> & {
  /** Resolved accent colour (components.accent, default primary). */
  accent: string;
  /** Resolved focus colour (components.focus.color, default ring). */
  focusColor: string;
  buttons?: Omit<ThemeButtons, "fill" | "glow"> & {
    /** Gradient fills that passed the label contrast check; solid ones are left out. */
    fill?: Partial<Record<"primary" | "secondary" | "destructive", string>>;
    glow?: { blur: number; color: string };
  };
  /** cards.glow is the contrast-clamped inner glow. */
  cards?: NonNullable<ThemeComponents["cards"]>;
  focus?: { style?: NonNullable<ThemeComponents["focus"]>["style"] };
};

/** Largest fx object (JSON) the desktop sends. Bigger ones are dropped. */
export const PAGER_FX_MAX = 8 * 1024;

/** The phone's view of a theme's effects in one mode, or null when the theme
 *  has none (no surfaces, motion, effect, components, controls or display
 *  font). Pure: tests feed it presets directly. */
export function pagerThemeFx(theme: Theme, dark: boolean, enabled: boolean): PagerThemeFx | null {
  const mode = dark ? "dark" : "light";
  const out: PagerThemeFx = { v: 2, mode, enabled };
  if (hasFx(theme)) {
    const r = resolveFx(theme)[mode];
    if (Object.keys(r.surfaces).length) out.surfaces = { ...r.surfaces };
    if (r.motion) out.motion = { ...r.motion };
    if (r.effect) out.effect = { ...r.effect, colors: [...r.effect.colors], covers: [...r.effect.covers] };
  }
  const c = theme.components;
  const rc = resolveComponents(theme);
  if (c && rc) {
    const m = rc[mode];
    const comp: PagerComponents = { accent: m.accent, focusColor: m.focus };
    if (c.buttons) {
      const { fill: _fill, glow: _glow, ...rest } = c.buttons;
      const buttons: NonNullable<PagerComponents["buttons"]> = { ...rest };
      const fill: Record<string, string> = {};
      for (const [variant, f] of Object.entries(m.fills)) if (f.css) fill[variant] = f.css;
      if (Object.keys(fill).length) buttons.fill = fill;
      if (m.glow) buttons.glow = { blur: m.glow.blur, color: m.glow.color };
      comp.buttons = buttons;
    }
    if (c.inputs) comp.inputs = { ...c.inputs };
    if (c.tabs) comp.tabs = { ...c.tabs };
    if (c.badges) comp.badges = { ...c.badges };
    if (c.selection) comp.selection = { ...c.selection };
    if (c.cards) comp.cards = { ...c.cards, ...(c.cards.glow ? { glow: m.cardGlow } : {}) };
    if (c.focus?.style) comp.focus = { style: c.focus.style };
    out.components = comp;
  }
  if (theme.controls) out.controls = { ...theme.controls };
  if (theme.fonts.display) out.displayFont = theme.fonts.display;
  const has = out.surfaces || out.motion || out.effect || out.components || out.controls || out.displayFont;
  return has ? out : null;
}

/** pagerThemeFx for the theme the desktop shows now, or null when it is too
 *  big to send. */
function activePagerFx(dark: boolean): PagerThemeFx | null {
  let fx: PagerThemeFx | null;
  try {
    fx = pagerThemeFx(getActiveTheme(), dark, loadFxEnabled());
  } catch {
    return null;
  }
  if (!fx) return null;
  return JSON.stringify(fx).length <= PAGER_FX_MAX ? fx : null;
}

/** Read the resolved value of a CSS custom property from the document root. */
function readVar(styles: CSSStyleDeclaration, name: string): string {
  return styles.getPropertyValue(name).trim();
}

/** Snapshot the currently applied theme tokens. Returns null outside a DOM. */
export function currentThemePalette(): PagerPalette | null {
  if (typeof document === "undefined" || !document.documentElement) return null;
  const styles = getComputedStyle(document.documentElement);
  const out: Record<string, string> = {};
  for (const [key, cssVar] of TOKENS) {
    const v = readVar(styles, cssVar);
    if (v) out[key] = v;
  }
  const fontLink = document.getElementById(THEME_FONT_LINK_ID) as HTMLLinkElement | null;
  const fontImport = fontLink?.getAttribute("href")?.trim();
  if (fontImport) out.fontImport = fontImport;
  // Need at least a background and foreground to be worth sending.
  if (!out.background || !out.foreground) return null;
  const palette = out as unknown as PagerPalette;
  const fx = activePagerFx(document.documentElement.classList.contains("dark"));
  if (fx) palette.fx = fx;
  return palette;
}

/** base64url(JSON) with no padding, matching the phone's b64url decoder. */
export function encodePalette(palette: PagerPalette): string {
  const json = JSON.stringify(palette);
  const b64 = btoa(unescape(encodeURIComponent(json)));
  return b64.replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

/** Append the theme palette to a pairing QR url as the `t` fragment param. */
export function qrUrlWithTheme(qrUrl: string, palette: PagerPalette | null): string {
  if (!palette) return qrUrl;
  // Effects and the app-only tokens stay out of the QR (it must stay
  // scannable); the phone gets them on its first sealed theme frame.
  const { fx: _fx, card: _c, muted: _m, accent: _a, success: _s, radius: _r, borderWidth: _b, ...colors } = palette;
  const sep = qrUrl.includes("#") ? "&" : "#";
  return qrUrl + sep + "t=" + encodePalette(colors);
}
