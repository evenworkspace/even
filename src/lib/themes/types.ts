// Theme schema for Even's theming system. A Theme supplies a full token set for
// both light and dark, plus shape (radius), fonts, and icon system. The engine
// (engine.ts) injects these as CSS custom properties over :root / .dark, so the
// existing light/dark/system mode (lib/theme.ts) still selects which palette is
// live. Custom themes uploaded by users conform to this same shape.

// Every color token, as a CSS color string (hex/rgb/oklch/hsl). Keys mirror the
// --* custom properties in index.css. A theme provides one TokenSet per mode.
export interface TokenSet {
  background: string;
  foreground: string;
  card: string;
  "card-foreground": string;
  popover: string;
  "popover-foreground": string;
  primary: string;
  "primary-foreground": string;
  secondary: string;
  "secondary-foreground": string;
  muted: string;
  "muted-foreground": string;
  accent: string;
  "accent-foreground": string;
  destructive: string;
  "destructive-foreground": string;
  border: string;
  input: string;
  ring: string;
  // status (de-hardcoded indicator colors: running / warning / info)
  success: string;
  "success-foreground": string;
  warning: string;
  "warning-foreground": string;
  info: string;
  "info-foreground": string;
  // sidebar / chrome
  sidebar: string;
  "sidebar-foreground": string;
  "sidebar-primary": string;
  "sidebar-primary-foreground": string;
  "sidebar-accent": string;
  "sidebar-accent-foreground": string;
  "sidebar-border": string;
  "sidebar-ring": string;
}

export const TOKEN_KEYS: (keyof TokenSet)[] = [
  "background", "foreground", "card", "card-foreground", "popover",
  "popover-foreground", "primary", "primary-foreground", "secondary",
  "secondary-foreground", "muted", "muted-foreground", "accent",
  "accent-foreground", "destructive", "destructive-foreground", "border",
  "input", "ring", "success", "success-foreground", "warning",
  "warning-foreground", "info", "info-foreground", "sidebar",
  "sidebar-foreground", "sidebar-primary", "sidebar-primary-foreground",
  "sidebar-accent", "sidebar-accent-foreground", "sidebar-border", "sidebar-ring",
];

// A terminal (xterm) palette. Optional per theme; when absent the engine derives
// it from the token set so the terminal always tracks the theme.
export interface TerminalPalette {
  background: string;
  foreground: string;
  cursor: string;
  selectionBackground?: string;
  black: string; red: string; green: string; yellow: string;
  blue: string; magenta: string; cyan: string; white: string;
  brightBlack: string; brightRed: string; brightGreen: string; brightYellow: string;
  brightBlue: string; brightMagenta: string; brightCyan: string; brightWhite: string;
}

// Icon system. `set` selects which icon library renders the app's semantic icons.
// "hugeicons" is the built-in default (no network, no regression). Any other set
// is resolved through Iconify (see lib/themes/icons map + components/icons.tsx).
export type IconSet =
  | "hugeicons"
  | "lucide"
  | "phosphor"
  | "material-symbols"
  | "carbon"
  | "ant-design"
  | "tabler"
  | "fluent"
  | "remix";

export interface IconConfig {
  set: IconSet;
  // Stroke width for stroke-based sets (hugeicons/lucide/tabler). Ignored by
  // filled/variable sets that don't expose it.
  strokeWidth?: number;
}

export interface ThemeFonts {
  sans: string; // UI font stack (CSS font-family value)
  mono: string; // terminal / code font stack
  display?: string; // optional headings font; falls back to sans
}

// Elevation style. Drives the Tailwind --shadow-* scale so shadows match the
// design language: "elevated" (Material soft depth), "soft" (subtle), "flat"
// (minimal, enterprise), "sharp" (brutalist hard offset, e.g. Nothing), "none".
// Omit to keep the app's default shadows (used by the Even theme).
export type ShadowStyle = "none" | "flat" | "soft" | "elevated" | "sharp";

// ── Surfaces and ambient effects (all optional) ─────────────────────────────
// Themes stay pure data: gradients are built from token names or hex colours,
// effects are picked from a fixed built-in set, and every number is clamped by
// lib/themes/fx.ts before it reaches the page. A theme without these fields
// renders exactly as it did before they existed.

// The surfaces a theme may paint a gradient on. Terminals are deliberately
// absent: xterm paints its own opaque canvas, and the browser pane is a native
// webview, so neither can (or should) be covered.
export type FxSurface = "app" | "titlebar" | "sidebar" | "panel" | "composer";
export const FX_SURFACES: FxSurface[] = ["app", "titlebar", "sidebar", "panel", "composer"];

export type GradientType = "linear" | "radial" | "conic";
export type GradientPosition =
  | "center" | "top" | "bottom" | "left" | "right"
  | "top left" | "top right" | "bottom left" | "bottom right";
export const GRADIENT_POSITIONS: GradientPosition[] = [
  "center", "top", "bottom", "left", "right", "top left", "top right", "bottom left", "bottom right",
];

export interface GradientStop {
  // A token name ("primary", "accent", ...) or a hex colour (#rgb / #rrggbb).
  color: string;
  // Position along the gradient, 0-100. Omit to space stops evenly.
  at?: number;
  // Opacity of this stop, 0-1. The stop is drawn OVER the surface's own token
  // colour, so a low alpha reads as a tint. Clamped, then lowered further if it
  // would cost the surface's text any contrast below the bar.
  alpha?: number;
}

export interface SurfaceGradient {
  type: GradientType;
  angle?: number; // degrees; linear direction or conic start
  position?: GradientPosition; // radial / conic centre
  stops: GradientStop[]; // 2-5
}

export type SurfaceGradients = Partial<Record<FxSurface, SurfaceGradient>>;
export interface ThemeSurfaces {
  light?: SurfaceGradients;
  dark?: SurfaceGradients;
}

// A slow animated gradient over the app background. Pure CSS (transform or
// filter animation on its own layer), so the compositor does the work.
export type MotionStyle = "drift" | "rotate" | "hue";
export type MotionSpeed = "slow" | "very-slow";
export interface ThemeMotion {
  style: MotionStyle;
  speed?: MotionSpeed; // default "slow"
  intensity?: number; // 0-1 amplitude of the movement, default 0.5
  light?: SurfaceGradient;
  dark?: SurfaceGradient;
}

// A decorative overlay from Even's built-in set. Themes cannot ship code.
export type AmbientEffectName =
  | "snow" | "rain" | "stars" | "embers" | "confetti" | "bokeh" | "scanlines" | "grain";
export const AMBIENT_EFFECTS: AmbientEffectName[] = [
  "snow", "rain", "stars", "embers", "confetti", "bokeh", "scanlines", "grain",
];
export type EffectSpeed = "very-slow" | "slow" | "medium";
export type EffectSurface = "app" | "titlebar" | "sidebar";
// A token name or hex, or one per mode.
export type FxColor = string | { light: string; dark: string };
export interface ThemeEffect {
  name: AmbientEffectName;
  density?: "low" | "medium"; // default "low"
  speed?: EffectSpeed; // default "slow"
  color?: FxColor; // default depends on the effect
  opacity?: number; // 0-0.25, default 0.15
  // Which surfaces it shows on. Always drawn BEHIND their content. Default ["app"].
  covers?: EffectSurface[];
  // Which modes it shows in. Default both.
  modes?: ("light" | "dark")[];
}

// ── Components (optional) ────────────────────────────────────────────────────
// How controls are shaped and styled, so a theme can look authentic rather than
// recoloured. Pure data: every option is a name from a fixed list or a clamped
// number, turned into CSS by lib/themes/components.ts and applied through the
// data-slot / data-even-* hooks Even's own components carry.

export type ControlShape = "sharp" | "rounded" | "pill";
export type ButtonShape = ControlShape | "slant";

// A button fill: plain token colour, or a gradient of 2-4 stops (token names or
// hex, optionally one per mode). The label must stay readable on every stop or
// Even falls back to the solid fill.
export type ButtonFill =
  | "solid"
  | { angle?: number; stops: (FxColor | { color: FxColor; at?: number })[] };

export interface ThemeComponents {
  // The colour used for hairlines, neon edges, glows, underlines and selection
  // marks. A token name or hex (or one per mode). Default "primary".
  accent?: FxColor;
  buttons?: {
    shape?: ButtonShape;
    fill?: { primary?: ButtonFill; secondary?: ButtonFill; destructive?: ButtonFill };
    // Soft glow around primary buttons.
    glow?: { color?: FxColor; blur?: number; opacity?: number }; // blur 0-32px, opacity 0-0.6
    border?: "none" | "solid" | "double" | "neon";
    font?: "sans" | "display";
    density?: "compact" | "default" | "roomy";
    motion?: "none" | "lift" | "glow-pulse"; // hover / press feedback
  };
  inputs?: { shape?: ControlShape; border?: "solid" | "underline" | "neon" | "none" };
  tabs?: { selection?: "pill" | "underline" | "neon-underline" | "block" };
  badges?: { shape?: ControlShape; style?: "soft" | "solid" | "outline" };
  cards?: {
    border?: "solid" | "double" | "accent-hairline" | "neon" | "none";
    glow?: number; // inner glow opacity 0-0.3
    header?: "plain" | "caps";
  };
  // Selected rows in the sidebar and active items in the title bar.
  selection?: { style?: "fill" | "pill" | "underline" | "left-bar" | "glow" };
  scrollbars?: { style?: "thin" | "accent" | "bold" | "hidden" };
  focus?: { style?: "ring" | "glow"; color?: FxColor };
}

export interface Theme {
  id: string;
  name: string;
  group: "design-system" | "editor" | "ambient" | "custom";
  author?: string;
  description?: string;
  // shape
  radius: string; // --radius value, e.g. "0.625rem", "0", "1rem"
  shadow?: ShadowStyle; // elevation language; omit for the app default
  // Control/button typography, so a theme's buttons read authentically (e.g.
  // technical uppercase for Teenage Engineering, mono wide-tracking for Nothing).
  // Omit for the app default (medium weight, sentence case).
  controls?: { weight?: string; transform?: "none" | "uppercase"; tracking?: string };
  // Border thickness (CSS length). Omit for the 1px default.
  borderWidth?: string;
  fonts: ThemeFonts;
  // Optional web-font stylesheet URL (e.g. Google Fonts). Loaded when present;
  // the font stacks always include system fallbacks so themes work offline.
  fontImport?: string;
  icons: IconConfig;
  light: TokenSet;
  dark: TokenSet;
  terminal?: { light: TerminalPalette; dark: TerminalPalette };
  // Optional gradient surfaces, motion background and ambient effect.
  surfaces?: ThemeSurfaces;
  motion?: ThemeMotion;
  effect?: ThemeEffect;
  // Optional control / component styling.
  components?: ThemeComponents;
}

// What persists / what an uploaded custom theme file contains.
export const CUSTOM_THEMES_KEY = "even.custom-themes.v1";
export const ACTIVE_THEME_KEY = "even.theme-id.v1";
// "off" when the user turned theme effects (motion + particles) off.
export const THEME_FX_KEY = "even.theme-fx.v1";
