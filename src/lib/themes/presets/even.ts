import type { Theme } from "../types";

// The default theme. Token values reproduce src/index.css exactly, so selecting
// "Even" is visually identical to the app's shipped look. Status tokens
// (success/warning/info) consolidate the indicator colors that used to be
// hardcoded Tailwind palette classes.
export const even: Theme = {
  id: "even",
  name: "Even",
  group: "design-system",
  author: "Even",
  description: "Even's terminal-first identity. Deep navy, electric green, system UI.",
  radius: "0.625rem",
  fonts: {
    sans: 'ui-sans-serif, system-ui, -apple-system, "Segoe UI", sans-serif',
    mono: '"MesloLGS Nerd Font Mono", "MesloLGLDZ Nerd Font", "MesloLGL DZ Nerd Font", ui-monospace, SFMono-Regular, Menlo, monospace',
  },
  icons: { set: "hugeicons", strokeWidth: 1.8 },
  // Polish only: depth from Even's own navy, a whisper of the brand green in
  // the title bar, a deeper-green gradient on primary buttons. No motion.
  surfaces: {
    light: {
      app: { type: "radial", position: "top left", stops: [{ color: "#e4f3ee", at: 0, alpha: 0.55 }, { color: "background", at: 60, alpha: 0 }] },
      sidebar: { type: "linear", angle: 180, stops: [{ color: "#ffffff", alpha: 0.45 }, { color: "sidebar", alpha: 0 }] },
    },
    dark: {
      app: { type: "radial", position: "top", stops: [{ color: "#0c3a5c", at: 0, alpha: 0.45 }, { color: "background", at: 70, alpha: 0 }] },
      titlebar: { type: "linear", angle: 90, stops: [{ color: "primary", at: 0, alpha: 0.05 }, { color: "sidebar", at: 45, alpha: 0 }] },
      sidebar: { type: "linear", angle: 180, stops: [{ color: "#06263d", alpha: 0.55 }, { color: "sidebar", alpha: 0 }] },
      panel: { type: "linear", angle: 180, stops: [{ color: "#0a3150", at: 0, alpha: 0.45 }, { color: "card", at: 45, alpha: 0 }] },
    },
  },
  components: {
    buttons: {
      shape: "rounded",
      fill: { primary: { angle: 180, stops: [{ light: "#10a86d", dark: "#5cffab" }, { light: "#0c935e", dark: "#3ef093" }] } },
      motion: "lift",
    },
    badges: { style: "soft" },
    scrollbars: { style: "thin" },
  },
  light: {
    background: "#f6f9fb", foreground: "#0b2435",
    card: "#ffffff", "card-foreground": "#0b2435",
    popover: "#ffffff", "popover-foreground": "#0b2435",
    primary: "#10a86d", "primary-foreground": "#ffffff",
    secondary: "#e8eef3", "secondary-foreground": "#0b2435",
    muted: "#eef3f7", "muted-foreground": "#5b748a",
    accent: "#e4edf4", "accent-foreground": "#0b2435",
    destructive: "#d92d2d", "destructive-foreground": "#ffffff",
    border: "#d7e2ec", input: "#dde7ef", ring: "#10a86d",
    success: "#16a34a", "success-foreground": "#ffffff",
    warning: "#d97706", "warning-foreground": "#ffffff",
    info: "#0969da", "info-foreground": "#ffffff",
    sidebar: "#eef2f6", "sidebar-foreground": "#0b2435",
    "sidebar-primary": "#10a86d", "sidebar-primary-foreground": "#ffffff",
    "sidebar-accent": "#e4edf4", "sidebar-accent-foreground": "#0b2435",
    "sidebar-border": "#d1dfe9", "sidebar-ring": "#10a86d",
  },
  dark: {
    background: "#011423", foreground: "#cbe0f0",
    card: "#04243a", "card-foreground": "#cbe0f0",
    popover: "#052a44", "popover-foreground": "#cbe0f0",
    primary: "#47ff9c", "primary-foreground": "#011423",
    secondary: "#0a2f4a", "secondary-foreground": "#cbe0f0",
    muted: "#072438", "muted-foreground": "#6f93ad",
    accent: "#0c3a5c", "accent-foreground": "#e7f3ff",
    destructive: "#e52e2e", "destructive-foreground": "#ffffff",
    border: "#103a59", input: "#0e3350", ring: "#47ff9c",
    success: "#44ffb1", "success-foreground": "#011423",
    warning: "#fbbf24", "warning-foreground": "#011423",
    info: "#38bdf8", "info-foreground": "#011423",
    sidebar: "#021a2b", "sidebar-foreground": "#cbe0f0",
    "sidebar-primary": "#47ff9c", "sidebar-primary-foreground": "#011423",
    "sidebar-accent": "#0c3a5c", "sidebar-accent-foreground": "#e7f3ff",
    "sidebar-border": "#103a59", "sidebar-ring": "#47ff9c",
  },
};
