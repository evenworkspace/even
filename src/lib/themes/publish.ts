import { invoke } from "@tauri-apps/api/core";

import { getActiveTheme, monoWithGlyphs } from "./engine";

// Publish the resolved active theme to ~/.even/theme.json.
//
// Surfaces that render outside the app's own origin (Even Canvas on its
// loopback server today, anything similar later) cannot read the app's
// localStorage, so they cannot mirror the user's theme. The app publishes it
// instead: both token sets, which one is live, the fonts, the radius. A reader
// picks the active set and looks exactly like Even.
//
// Cheap and idempotent: it only writes when something actually changed, so the
// mode toggle and the theme picker can both call it on every apply.

export type PublishedTheme = {
  themeId: string;
  name: string;
  dark: boolean;
  radius: string;
  borderWidth: string;
  fonts: { sans: string; mono: string; display: string };
  tokens: { light: Record<string, string>; dark: Record<string, string> };
  publishedAt: string;
};

let lastPayload = "";

export function activeThemeSnapshot(): PublishedTheme {
  const theme = getActiveTheme();
  const dark = document.documentElement.classList.contains("dark");
  return {
    themeId: theme.id,
    name: theme.name,
    dark,
    radius: theme.radius,
    borderWidth: theme.borderWidth ?? "1px",
    fonts: {
      sans: theme.fonts.sans,
      mono: monoWithGlyphs(theme.fonts.mono),
      display: theme.fonts.display ?? theme.fonts.sans,
    },
    tokens: {
      light: { ...theme.light } as Record<string, string>,
      dark: { ...theme.dark } as Record<string, string>,
    },
    publishedAt: new Date().toISOString(),
  };
}

export function publishActiveTheme(): void {
  let snap: PublishedTheme;
  try {
    snap = activeThemeSnapshot();
  } catch {
    return;
  }
  // publishedAt changes every call, so compare everything else.
  const { publishedAt: _ignored, ...stable } = snap;
  const key = JSON.stringify(stable);
  if (key === lastPayload) return;
  lastPayload = key;
  invoke("even_theme_publish", { themeJson: JSON.stringify(snap) }).catch(() => {
    // Not in Tauri (tests, browser preview) or the write failed. A surface that
    // cannot read the file falls back to its own defaults; nothing to surface.
  });
}
