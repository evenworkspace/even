// Theme engine: applies a Theme by injecting CSS custom properties over
// :root (light) and .dark, loading its web font, and broadcasting the active
// icon set + terminal palette. Coexists with lib/theme.ts: that module toggles
// the `.dark` class (light/dark/system mode); this one decides what each mode's
// tokens, radius, fonts, and icons are. Default theme ("even") reproduces the
// values already in index.css, so selecting it is a no-op visually.

import {
  ACTIVE_THEME_KEY,
  CUSTOM_THEMES_KEY,
  TOKEN_KEYS,
  type IconSet,
  type ShadowStyle,
  type TerminalPalette,
  type Theme,
  type TokenSet,
} from "./types";
import { PRESETS, DEFAULT_THEME_ID } from "./presets";
import { applyFxPreference, fxCss, validateFx } from "./fx";
import { componentsCss, validateComponents } from "./components";
import { navColorsCss } from "./navColors";

const STYLE_ID = "even-theme-vars";
const FONT_LINK_ID = "even-theme-font";

// Bundled symbols-only Nerd Font (+ common installed Nerd Fonts) appended to
// every mono font stack so the glyphs a theme's mono font lacks (powerline, git,
// devicons emitted by shell prompts and CLI tools) always resolve instead of
// rendering as missing-glyph boxes. The @font-face for "Symbols Nerd Font Mono"
// lives in index.css; it's last in the stack, so it only kicks in per-glyph when
// the theme's own mono font has no glyph for a codepoint.
export const GLYPH_FALLBACK =
  '"Symbols Nerd Font Mono", "MesloLGS Nerd Font Mono", "Symbols Nerd Font"';

// Append the glyph fallback to a mono font-family value (idempotent). Used by the
// terminal (xterm) and code editor (Monaco) so no theme is ever missing glyphs.
export function monoWithGlyphs(mono: string): string {
  return mono.includes("Symbols Nerd Font Mono") ? mono : `${mono}, ${GLYPH_FALLBACK}`;
}

let activeIconSet: IconSet = "hugeicons";
let activeIconStroke = 1.8;
let activeTheme: Theme | null = null;

// ── persistence ────────────────────────────────────────────────────────────
export function loadCustomThemes(): Theme[] {
  try {
    const raw = localStorage.getItem(CUSTOM_THEMES_KEY);
    if (!raw) return [];
    const arr = JSON.parse(raw);
    return Array.isArray(arr) ? arr.map(normalizeTheme).filter(isValidTheme) : [];
  } catch {
    return [];
  }
}

/** Bytes localStorage is holding for this origin, as UTF-16 (what WebKit counts). */
export function localStorageBytes(): number {
  try {
    let n = 0;
    for (let i = 0; i < localStorage.length; i++) {
      const k = localStorage.key(i);
      if (k == null) continue;
      n += (k.length + (localStorage.getItem(k)?.length ?? 0)) * 2;
    }
    return n;
  } catch {
    return 0;
  }
}

/** Thrown when the browser refuses to store the themes (quota, private mode). */
export class ThemeStoreFullError extends Error {
  constructor(readonly needed: number, readonly used: number) {
    super("theme storage is full");
    this.name = "ThemeStoreFullError";
  }
}

// Persist the custom themes. This used to swallow every failure, which made a
// full store look exactly like a successful import: the picker refreshed, the
// dialog closed, and nothing had been written. Callers now learn about it.
export function saveCustomThemes(themes: Theme[]): void {
  const payload = JSON.stringify(themes);
  try {
    localStorage.setItem(CUSTOM_THEMES_KEY, payload);
  } catch (e) {
    throw new ThemeStoreFullError(payload.length * 2, localStorageBytes());
  }
}

export function loadActiveThemeId(): string {
  try {
    return localStorage.getItem(ACTIVE_THEME_KEY) || DEFAULT_THEME_ID;
  } catch {
    return DEFAULT_THEME_ID;
  }
}

export function saveActiveThemeId(id: string): void {
  try {
    localStorage.setItem(ACTIVE_THEME_KEY, id);
  } catch {
    /* ignore */
  }
}

// ── theme registry ───────────────────────────────────────────────────────────
export function allThemes(): Theme[] {
  // A theme the user added before it came with Even: themeById finds Even's, so
  // the other would be a second row that does the same.
  const ours = new Set(PRESETS.map((t) => t.id));
  return [...PRESETS, ...loadCustomThemes().filter((t) => !ours.has(t.id))];
}

export function themeById(id: string): Theme {
  return allThemes().find((t) => t.id === id) ?? PRESETS.find((t) => t.id === DEFAULT_THEME_ID)!;
}

export function getActiveTheme(): Theme {
  return activeTheme ?? themeById(loadActiveThemeId());
}

export function getActiveIconSet(): IconSet {
  return activeIconSet;
}
export function getActiveIconStroke(): number {
  return activeIconStroke;
}

// ── validation (uploaded custom themes) ──────────────────────────────────────
export function isValidTheme(t: unknown): t is Theme {
  return validateTheme(t).length === 0;
}

export const SHADOW_STYLES: ShadowStyle[] = ["none", "flat", "soft", "elevated", "sharp"];

// Shadow names older theme files used before the list was fixed. Theme Studio
// once wrote "lifted"; the engine rendered any unknown name as "soft".
const LEGACY_SHADOWS: Record<string, ShadowStyle> = { lifted: "elevated", raised: "elevated", subtle: "soft", minimal: "flat" };

// Repair what older theme files got wrong in ways that have one obvious fix, so
// a stored or imported theme keeps working instead of vanishing from the
// picker. Anything else is left for validateTheme to report. Returns a copy.
export function normalizeTheme(t: unknown): unknown {
  if (typeof t !== "object" || t === null || Array.isArray(t)) return t;
  const o = { ...(t as Record<string, unknown>) };
  if (typeof o.shadow === "string" && !SHADOW_STYLES.includes(o.shadow as ShadowStyle)) {
    const mapped = LEGACY_SHADOWS[o.shadow.toLowerCase()];
    if (mapped) o.shadow = mapped;
    else delete o.shadow;
  }
  return o;
}

// Fields that are written into the theme stylesheet as raw CSS values. They
// must stay a single value: nothing that could close the declaration or the
// rule, open a comment, or reach out of the page.
const CSS_VALUE_UNSAFE = /[;{}<>\\]|\/\*|url\(|expression\(|@import|javascript:/i;
function checkCssValue(v: unknown, where: string, errs: string[]): void {
  if (v === undefined) return;
  if (typeof v !== "string" || CSS_VALUE_UNSAFE.test(v)) errs.push(`\`${where}\` must be a plain CSS value.`);
}

// Returns a list of human-readable problems; empty = valid.
export function validateTheme(t: unknown): string[] {
  const errs: string[] = [];
  if (typeof t !== "object" || t === null) return ["Theme must be a JSON object."];
  const o = t as Record<string, unknown>;
  if (typeof o.id !== "string" || !o.id.trim()) errs.push("Missing `id`.");
  if (typeof o.name !== "string" || !o.name.trim()) errs.push("Missing `name`.");
  if (typeof o.radius !== "string") errs.push("Missing `radius` (e.g. \"0.625rem\").");
  const fonts = o.fonts as Record<string, unknown> | undefined;
  if (!fonts || typeof fonts.sans !== "string" || typeof fonts.mono !== "string")
    errs.push("Missing `fonts.sans` / `fonts.mono`.");
  const icons = o.icons as Record<string, unknown> | undefined;
  if (!icons || typeof icons.set !== "string") errs.push("Missing `icons.set`.");
  for (const mode of ["light", "dark"] as const) {
    const set = o[mode] as Record<string, unknown> | undefined;
    if (!set) {
      errs.push(`Missing \`${mode}\` token set.`);
      continue;
    }
    const missing = TOKEN_KEYS.filter((k) => typeof set[k] !== "string");
    if (missing.length) errs.push(`\`${mode}\` is missing ${missing.length} token(s): ${missing.slice(0, 4).join(", ")}${missing.length > 4 ? "…" : ""}.`);
  }
  // Optional surfaces / motion / effect. Only checked once the tokens are
  // complete, since the contrast clamp resolves colours against them.
  if (o.shadow !== undefined && !SHADOW_STYLES.includes(o.shadow as ShadowStyle))
    errs.push(`\`shadow\` must be one of ${SHADOW_STYLES.join(", ")}.`);
  checkCssValue(o.radius, "radius", errs);
  checkCssValue(o.borderWidth, "borderWidth", errs);
  if (fonts) for (const k of ["sans", "mono", "display"]) checkCssValue(fonts[k], `fonts.${k}`, errs);
  const controls = o.controls as Record<string, unknown> | undefined;
  if (controls !== undefined) {
    if (typeof controls !== "object" || controls === null) errs.push("`controls` must be an object.");
    else {
      checkCssValue(controls.weight, "controls.weight", errs);
      checkCssValue(controls.tracking, "controls.tracking", errs);
      if (controls.transform !== undefined && controls.transform !== "none" && controls.transform !== "uppercase")
        errs.push("`controls.transform` must be none or uppercase.");
    }
  }
  if (!errs.length) errs.push(...validateFx(o), ...validateComponents(o));
  return errs;
}

// ── apply ────────────────────────────────────────────────────────────────────
function cssForTokens(selector: string, set: TokenSet, extra: string): string {
  const body = TOKEN_KEYS.map((k) => `--${k}:${set[k]};`).join("");
  return `${selector}{${body}${extra}}`;
}

// Map a shadow style to the Tailwind v4 --shadow-* scale (per mode). Returns ""
// for an unset style so the app's default shadows apply (used by Even).
function shadowCss(style: Theme["shadow"], dark: boolean): string {
  if (!style) return "";
  const set = (m: Record<string, string>) =>
    Object.entries(m).map(([k, v]) => `--shadow-${k}:${v};`).join("");
  if (style === "none")
    return set({ "2xs": "none", xs: "none", sm: "none", md: "none", lg: "none", xl: "none", "2xl": "none" });
  if (style === "sharp") {
    // Brutalist hard offset (e.g. Nothing). A light halo in dark mode so it
    // stays visible on near-black surfaces.
    const c = dark ? "rgba(255,255,255,0.16)" : "rgba(0,0,0,0.9)";
    return set({
      "2xs": `1px 1px 0 0 ${c}`, xs: `1px 1px 0 0 ${c}`, sm: `2px 2px 0 0 ${c}`,
      md: `3px 3px 0 0 ${c}`, lg: `4px 4px 0 0 ${c}`, xl: `6px 6px 0 0 ${c}`, "2xl": `8px 8px 0 0 ${c}`,
    });
  }
  const mult = style === "flat" ? 0.5 : style === "elevated" ? 1.5 : 1; // soft = 1
  const a = (base: number) => ((dark ? Math.min(base * 1.9, 0.62) : base) * mult).toFixed(3);
  const c = (base: number) => `rgba(0,0,0,${a(base)})`;
  return set({
    "2xs": `0 1px 1px ${c(0.05)}`,
    xs: `0 1px 2px ${c(0.06)}`,
    sm: `0 1px 3px ${c(0.08)}, 0 1px 2px ${c(0.06)}`,
    md: `0 4px 8px ${c(0.08)}, 0 2px 4px ${c(0.06)}`,
    lg: `0 10px 20px ${c(0.1)}, 0 3px 6px ${c(0.06)}`,
    xl: `0 20px 40px ${c(0.12)}, 0 8px 16px ${c(0.08)}`,
    "2xl": `0 25px 50px ${c(0.18)}`,
  });
}

// Derive an xterm palette from the token set when a theme doesn't ship one, so
// the terminal always tracks the active theme.
export function deriveTerminalPalette(set: TokenSet, dark: boolean): TerminalPalette {
  return {
    background: set.background,
    foreground: set.foreground,
    cursor: set.primary,
    selectionBackground: dark ? "#264f78" : "#b3d4fc",
    black: dark ? "#0b1f33" : "#1f2328",
    red: set.destructive,
    green: set.success,
    yellow: set.warning,
    blue: set.info,
    magenta: dark ? "#a277ff" : "#8250df",
    cyan: dark ? "#24eaf7" : "#1b7c83",
    white: set.foreground,
    brightBlack: set["muted-foreground"],
    brightRed: set.destructive,
    brightGreen: set.success,
    brightYellow: set.warning,
    brightBlue: set.info,
    brightMagenta: dark ? "#c4a7ff" : "#a371f7",
    brightCyan: dark ? "#7ff7ff" : "#3192aa",
    brightWhite: set.foreground,
  };
}

export function terminalPalettes(theme: Theme): { light: TerminalPalette; dark: TerminalPalette } {
  return (
    theme.terminal ?? {
      light: deriveTerminalPalette(theme.light, false),
      dark: deriveTerminalPalette(theme.dark, true),
    }
  );
}

function loadFont(theme: Theme): void {
  const existing = document.getElementById(FONT_LINK_ID) as HTMLLinkElement | null;
  if (!theme.fontImport) {
    existing?.remove();
    return;
  }
  if (existing && existing.href === theme.fontImport) return;
  const link = existing ?? document.createElement("link");
  link.id = FONT_LINK_ID;
  link.rel = "stylesheet";
  link.href = theme.fontImport;
  if (!existing) document.head.appendChild(link);
}

// Apply a theme to the document. Idempotent; safe to call before React mounts.
export function applyTheme(theme: Theme): void {
  activeTheme = theme;
  activeIconSet = theme.icons.set;
  activeIconStroke = theme.icons.strokeWidth ?? 1.8;

  const rootExtra =
    `--radius:${theme.radius};` +
    `--ui-font-sans:${theme.fonts.sans};` +
    `--ui-font-mono:${monoWithGlyphs(theme.fonts.mono)};` +
    `--ui-font-display:${theme.fonts.display ?? theme.fonts.sans};` +
    `--control-weight:${theme.controls?.weight ?? "500"};` +
    `--control-transform:${theme.controls?.transform ?? "none"};` +
    `--control-tracking:${theme.controls?.tracking ?? "0"};` +
    `--border-width:${theme.borderWidth ?? "1px"};` +
    shadowCss(theme.shadow, false);

  const css =
    cssForTokens(":root", theme.light, rootExtra) +
    "\n" +
    cssForTokens(".dark", theme.dark, shadowCss(theme.shadow, true)) +
    "\n" +
    // Sidebar icon colours, fitted to this theme's backgrounds.
    navColorsCss(theme) +
    "\n" +
    // Gradient surfaces + motion background. "" for themes without them.
    fxCss(theme) +
    // Control shapes, fills, glows, selection and focus styles. "" if unset.
    componentsCss(theme);

  let style = document.getElementById(STYLE_ID) as HTMLStyleElement | null;
  if (!style) {
    style = document.createElement("style");
    style.id = STYLE_ID;
    document.head.appendChild(style); // after index.css → wins
  }
  style.textContent = css;

  loadFont(theme);
  applyFxPreference();

  // Let theme-aware widgets (terminal, monaco) and React (icon set) react.
  window.dispatchEvent(
    new CustomEvent("even:themechange", {
      detail: { themeId: theme.id, iconSet: theme.icons.set },
    }),
  );

  // Surfaces outside this origin (Even Canvas) read the theme from disk.
  // Imported lazily so the engine stays usable in tests without Tauri.
  void import("./publish").then((m) => m.publishActiveTheme());
}

// Apply the persisted theme. Call in main.tsx before first paint.
export function applyActiveTheme(): void {
  applyTheme(themeById(loadActiveThemeId()));
}

export function setActiveTheme(id: string): void {
  saveActiveThemeId(id);
  applyTheme(themeById(id));
}

export function onThemeChange(cb: (detail: { themeId: string; iconSet: IconSet }) => void): () => void {
  const h = (e: Event) => cb((e as CustomEvent).detail);
  window.addEventListener("even:themechange", h);
  return () => window.removeEventListener("even:themechange", h);
}
