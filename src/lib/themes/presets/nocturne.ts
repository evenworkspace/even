import type { Theme } from "../types";

// Inspired by the Dracula editor palette. Distinct name to avoid trademark use;
// see licenses.md. Purple/pink/green on charcoal, Phosphor icons.
export const nocturne: Theme = {
  id: "nocturne",
  name: "Nocturne",
  group: "editor",
  author: "Inspired by Dracula",
  description: "A dusky purple, pink, and green editor palette on charcoal.",
  radius: "0.5rem",
  fonts: { sans: '"Inter", system-ui, sans-serif', mono: '"JetBrains Mono", ui-monospace, monospace' },
  fontImport: "https://fonts.googleapis.com/css2?family=Inter:wght@400;500;600;700&family=JetBrains+Mono:wght@400;500;700&display=swap",
  icons: { set: "phosphor" },
  // Dracula: purple into pink on the primary button, a dusky purple cast over
  // charcoal, a pink left bar on the selected row.
  surfaces: {
    light: {
      app: { type: "radial", position: "top right", stops: [{ color: "#e6e3f5", at: 0, alpha: 0.6 }, { color: "background", at: 60, alpha: 0 }] },
    },
    dark: {
      app: { type: "linear", angle: 160, stops: [{ color: "#bd93f9", at: 0, alpha: 0.07 }, { color: "background", at: 50, alpha: 0 }, { color: "#ff79c6", at: 100, alpha: 0.05 }] },
      sidebar: { type: "linear", angle: 180, stops: [{ color: "#2b2d3a", alpha: 0.6 }, { color: "sidebar", alpha: 0 }] },
      titlebar: { type: "linear", angle: 90, stops: [{ color: "#bd93f9", alpha: 0.06 }, { color: "sidebar", alpha: 0 }, { color: "#ff79c6", alpha: 0.05 }] },
    },
  },
  components: {
    accent: { light: "primary", dark: "#ff79c6" },
    buttons: {
      shape: "rounded",
      fill: { primary: { angle: 120, stops: [{ light: "#644ac9", dark: "#bd93f9" }, { light: "#8b3fa8", dark: "#ff79c6" }] } },
      motion: "none",
    },
    inputs: { shape: "rounded", border: "solid" },
    tabs: { selection: "underline" },
    badges: { shape: "pill", style: "soft" },
    cards: { border: "accent-hairline", header: "plain" },
    selection: { style: "left-bar" },
    focus: { style: "glow", color: "primary" },
  },
  light: {
    background: "#f5f5f5", foreground: "#1f1f1f",
    card: "#ffffff", "card-foreground": "#1f1f1f",
    popover: "#ffffff", "popover-foreground": "#1f1f1f",
    primary: "#644ac9", "primary-foreground": "#ffffff",
    secondary: "#e6e3f5", "secondary-foreground": "#1f1f1f",
    muted: "#ececec", "muted-foreground": "#6c6783",
    accent: "#e6e3f5", "accent-foreground": "#1f1f1f",
    destructive: "#cb3a2a", "destructive-foreground": "#ffffff",
    border: "#dcd9e6", input: "#e6e3f5", ring: "#644ac9",
    success: "#14710a", "success-foreground": "#ffffff",
    warning: "#846e15", "warning-foreground": "#ffffff",
    info: "#036a96", "info-foreground": "#ffffff",
    sidebar: "#efeef5", "sidebar-foreground": "#1f1f1f",
    "sidebar-primary": "#644ac9", "sidebar-primary-foreground": "#ffffff",
    "sidebar-accent": "#e6e3f5", "sidebar-accent-foreground": "#1f1f1f",
    "sidebar-border": "#dcd9e6", "sidebar-ring": "#644ac9",
  },
  dark: {
    background: "#282a36", foreground: "#f8f8f2",
    card: "#21222c", "card-foreground": "#f8f8f2",
    popover: "#21222c", "popover-foreground": "#f8f8f2",
    primary: "#bd93f9", "primary-foreground": "#282a36",
    secondary: "#44475a", "secondary-foreground": "#f8f8f2",
    muted: "#343746", "muted-foreground": "#7a85b5",
    accent: "#44475a", "accent-foreground": "#f8f8f2",
    destructive: "#ff5555", "destructive-foreground": "#282a36",
    border: "#44475a", input: "#343746", ring: "#bd93f9",
    success: "#50fa7b", "success-foreground": "#282a36",
    warning: "#f1fa8c", "warning-foreground": "#282a36",
    info: "#8be9fd", "info-foreground": "#282a36",
    sidebar: "#21222c", "sidebar-foreground": "#f8f8f2",
    "sidebar-primary": "#bd93f9", "sidebar-primary-foreground": "#282a36",
    "sidebar-accent": "#44475a", "sidebar-accent-foreground": "#f8f8f2",
    "sidebar-border": "#44475a", "sidebar-ring": "#bd93f9",
  },
};
