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

export interface Theme {
  id: string;
  name: string;
  group: "design-system" | "editor" | "custom";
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
}

// What persists / what an uploaded custom theme file contains.
export const CUSTOM_THEMES_KEY = "even.custom-themes.v1";
export const ACTIVE_THEME_KEY = "even.theme-id.v1";
