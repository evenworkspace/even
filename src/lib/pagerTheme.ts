// Capture the desktop's active theme as a small palette and pack it into the
// pairing QR, so the phone (even.dev/pager) can match whatever theme the user
// has set here, including custom themes and light mode. The palette rides in the
// QR's URL fragment next to the pair code and key, so like them it never reaches
// any server: the relay stays blind.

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
};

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
  return out as PagerPalette;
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
  const sep = qrUrl.includes("#") ? "&" : "#";
  return qrUrl + sep + "t=" + encodePalette(palette);
}
