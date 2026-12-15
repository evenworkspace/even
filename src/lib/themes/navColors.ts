// The sidebar's coloured icons. Each item has one hue; the theme decides how
// light or dark it is drawn, so it stays visible on any sidebar, light or dark,
// plain or gradient, including themes people write themselves.

import { contrast, surfaceColors, SURFACE_SELECTORS, type RGB } from "./fx";
import type { Theme } from "./types";

// Neighbours in the sidebar are kept far apart in hue.
export const NAV_COLORS = {
  pinned: "#f43f5e",
  files: "#3b9dff",
  changes: "#84cc16",
  sessions: "#f5a524",
  subagents: "#9b6bff",
  apps: "#f5a524",
  mcps: "#ff7a1a",
  skills: "#ec4fb0",
  integrations: "#12b8b0",
  todo: "#2fbf4f",
  // Even's own marks keep their green bars; the name under each has its colour.
  mark: "#47ff9c",
  connect: "#ff5c7a",
  stacks: "#3b9dff",
  llms: "#a67bff",
  computers: "#f04fa8",
  agents: "#f5a524",
  bot: "#f59e0b",
} as const;
export type NavColor = keyof typeof NAV_COLORS;

/** Non-text contrast (WCAG 1.4.11): the least an icon may have on its surface. */
export const NAV_MIN_CONTRAST = 3;

export const navColor = (id: NavColor): string => `var(--nav-${id}, ${NAV_COLORS[id]})`;

const toRgb = (hex: string): RGB => [1, 3, 5].map((i) => parseInt(hex.slice(i, i + 2), 16)) as RGB;
const toHex = (c: RGB): string => "#" + c.map((v) => Math.round(v).toString(16).padStart(2, "0")).join("");

// The colour, moved toward black or white in small steps until it clears the
// bar on every background. The shorter move wins, so it stays as bright as it
// can. A surface no colour can clear (mid-grey gradients) gets the best found.
export function fitNavColor(hex: string, backgrounds: RGB[], min = NAV_MIN_CONTRAST): string {
  const from = toRgb(hex);
  const worst = (c: RGB) => Math.min(...backgrounds.map((b) => contrast(c, b)));
  let best = { hex, ratio: worst(from) };
  if (best.ratio >= min) return hex;
  for (let step = 1; step <= 50; step++) {
    const tries = [0, 255].map((end) => {
      const out = toHex(from.map((v) => v + (end - v) * (step / 50)) as RGB);
      return { hex: out, ratio: worst(toRgb(out)) };
    });
    const top = tries[0].ratio >= tries[1].ratio ? tries[0] : tries[1];
    if (top.ratio >= min) return top.hex;
    if (top.ratio > best.ratio) best = top;
  }
  return best.hex;
}

export function navColorsFor(
  theme: Theme,
  mode: "light" | "dark",
  surface: "sidebar" | "app" = "sidebar",
): Record<NavColor, string> {
  const bg = surfaceColors(theme, mode, surface) ?? [mode === "dark" ? [20, 20, 20] : [245, 245, 245]];
  return Object.fromEntries(
    Object.entries(NAV_COLORS).map(([id, hex]) => [id, fitNavColor(hex, bg)]),
  ) as Record<NavColor, string>;
}

// Custom properties for both modes. The sidebar can be dark in a light theme,
// so it gets its own set; dialogs and panels use the one fitted to the app.
export function navColorsCss(theme: Theme): string {
  const vars = (mode: "light" | "dark", surface: "sidebar" | "app") =>
    Object.entries(navColorsFor(theme, mode, surface)).map(([id, c]) => `--nav-${id}:${c};`).join("");
  const side = SURFACE_SELECTORS.sidebar;
  return [
    `:root{${vars("light", "app")}}`,
    `.dark{${vars("dark", "app")}}`,
    `${side.join(",")}{${vars("light", "sidebar")}}`,
    `${side.map((s) => `.dark ${s}`).join(",")}{${vars("dark", "sidebar")}}`,
  ].join("\n");
}
