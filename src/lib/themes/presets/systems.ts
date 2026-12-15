import type { Theme } from "../types";

// Design-system-inspired themes. Names are distinct from their trademarks (see
// licenses.md); palettes reproduce published color values (facts) only. No
// affiliation is claimed with any named company or project.

export const antler: Theme = {
  id: "antler", name: "Antler", group: "design-system",
  author: "Inspired by Ant Design", description: "Crisp enterprise blue on white. Clean, dense, productive.",
  radius: "0.375rem",
  shadow: "soft",
  fonts: { sans: '"Inter", system-ui, sans-serif', mono: '"JetBrains Mono", ui-monospace, monospace' },
  fontImport: "https://fonts.googleapis.com/css2?family=Inter:wght@400;500;600;700&family=JetBrains+Mono:wght@400;500&display=swap",
  icons: { set: "ant-design" },
  // Ant Design Pro's soft blue wash behind the layout, ink-bar tabs, tinted
  // tags and the light-blue focus halo.
  surfaces: {
    light: {
      app: { type: "radial", position: "top left", stops: [{ color: "#e6f4ff", at: 0, alpha: 0.6 }, { color: "background", at: 55, alpha: 0 }] },
      sidebar: { type: "linear", angle: 180, stops: [{ color: "#ffffff", alpha: 0.5 }, { color: "#f0f5ff", alpha: 0.4 }] },
    },
    dark: {
      app: { type: "radial", position: "top left", stops: [{ color: "#112545", at: 0, alpha: 0.5 }, { color: "background", at: 55, alpha: 0 }] },
      sidebar: { type: "linear", angle: 180, stops: [{ color: "#111a2c", alpha: 0.5 }, { color: "sidebar", alpha: 0 }] },
    },
  },
  components: {
    buttons: { shape: "rounded", motion: "none" },
    inputs: { shape: "rounded", border: "solid" },
    tabs: { selection: "underline" },
    badges: { shape: "rounded", style: "soft" },
    cards: { border: "solid", header: "plain" },
    selection: { style: "fill" },
    focus: { style: "glow", color: "primary" },
  },
  light: {
    background: "#ffffff", foreground: "#141414", card: "#ffffff", "card-foreground": "#141414",
    popover: "#ffffff", "popover-foreground": "#141414", primary: "#1677ff", "primary-foreground": "#ffffff",
    secondary: "#f3f3f3", "secondary-foreground": "#141414", muted: "#fafafa", "muted-foreground": "#8c8c8c",
    accent: "#e6f4ff", "accent-foreground": "#0958d9", destructive: "#ff4d4f", "destructive-foreground": "#ffffff",
    border: "#d9d9d9", input: "#f0f0f0", ring: "#1677ff",
    success: "#52c41a", "success-foreground": "#141414", warning: "#faad14", "warning-foreground": "#141414",
    info: "#1677ff", "info-foreground": "#ffffff",
    sidebar: "#fafafa", "sidebar-foreground": "#141414", "sidebar-primary": "#1677ff", "sidebar-primary-foreground": "#ffffff",
    "sidebar-accent": "#e6f4ff", "sidebar-accent-foreground": "#0958d9", "sidebar-border": "#d9d9d9", "sidebar-ring": "#1677ff",
  },
  dark: {
    background: "#141414", foreground: "#e6e6e6", card: "#1f1f1f", "card-foreground": "#e6e6e6",
    popover: "#1f1f1f", "popover-foreground": "#e6e6e6", primary: "#177ddc", "primary-foreground": "#ffffff",
    secondary: "#282828", "secondary-foreground": "#e6e6e6", muted: "#1f1f1f", "muted-foreground": "#8c8c8c",
    accent: "#111a2c", "accent-foreground": "#65a9f3", destructive: "#dc4446", "destructive-foreground": "#ffffff",
    border: "#303030", input: "#303030", ring: "#177ddc",
    success: "#49aa19", "success-foreground": "#141414", warning: "#d89614", "warning-foreground": "#141414",
    info: "#177ddc", "info-foreground": "#ffffff",
    sidebar: "#1f1f1f", "sidebar-foreground": "#e6e6e6", "sidebar-primary": "#177ddc", "sidebar-primary-foreground": "#ffffff",
    "sidebar-accent": "#111a2c", "sidebar-accent-foreground": "#65a9f3", "sidebar-border": "#303030", "sidebar-ring": "#177ddc",
  },
};

export const fluid: Theme = {
  id: "fluid", name: "Fluid", group: "design-system",
  author: "Inspired by Microsoft Fluent", description: "Neutral grays with a confident azure. Calm and roomy.",
  radius: "0.25rem",
  fonts: { sans: '"Segoe UI", system-ui, sans-serif', mono: '"JetBrains Mono", ui-monospace, monospace' },
  fontImport: "https://fonts.googleapis.com/css2?family=JetBrains+Mono:wght@400;500&display=swap",
  icons: { set: "lucide" },
  // Fluent: Mica tint on the window chrome, acrylic grain on the title bar and
  // nav pane only, the small left pill on the selected nav item.
  surfaces: {
    light: {
      app: { type: "linear", angle: 135, stops: [{ color: "#e3eefa", at: 0, alpha: 0.55 }, { color: "background", at: 45, alpha: 0 }, { color: "#f3ece6", at: 100, alpha: 0.4 }] },
      titlebar: { type: "linear", angle: 90, stops: [{ color: "#dde9f6", alpha: 0.6 }, { color: "#efe9f3", alpha: 0.45 }] },
      sidebar: { type: "linear", angle: 160, stops: [{ color: "#dde9f6", alpha: 0.55 }, { color: "#f1ece8", alpha: 0.35 }] },
    },
    dark: {
      app: { type: "linear", angle: 135, stops: [{ color: "#1b2c3e", at: 0, alpha: 0.5 }, { color: "background", at: 50, alpha: 0 }, { color: "#2a2233", at: 100, alpha: 0.35 }] },
      titlebar: { type: "linear", angle: 90, stops: [{ color: "#1d2e40", alpha: 0.55 }, { color: "#2a2333", alpha: 0.4 }] },
      sidebar: { type: "linear", angle: 160, stops: [{ color: "#1d2e40", alpha: 0.5 }, { color: "#262230", alpha: 0.35 }] },
    },
  },
  effect: { name: "grain", opacity: 0.05, covers: ["titlebar", "sidebar"] },
  components: {
    buttons: { shape: "rounded", motion: "none" },
    inputs: { shape: "rounded", border: "solid" },
    tabs: { selection: "underline" },
    badges: { shape: "pill", style: "soft" },
    cards: { border: "solid", header: "plain" },
    selection: { style: "left-bar" },
    focus: { style: "ring", color: "foreground" },
  },
  light: {
    background: "#faf9f8", foreground: "#201f1e", card: "#ffffff", "card-foreground": "#201f1e",
    popover: "#ffffff", "popover-foreground": "#201f1e", primary: "#0078d4", "primary-foreground": "#ffffff",
    secondary: "#f3f2f1", "secondary-foreground": "#201f1e", muted: "#f3f2f1", "muted-foreground": "#605e5c",
    accent: "#deecf9", "accent-foreground": "#004578", destructive: "#d13438", "destructive-foreground": "#ffffff",
    border: "#e0dedc", input: "#f3f2f1", ring: "#0078d4",
    success: "#107c10", "success-foreground": "#ffffff", warning: "#c19c00", "warning-foreground": "#201f1e",
    info: "#0078d4", "info-foreground": "#ffffff",
    sidebar: "#f3f2f1", "sidebar-foreground": "#201f1e", "sidebar-primary": "#0078d4", "sidebar-primary-foreground": "#ffffff",
    "sidebar-accent": "#deecf9", "sidebar-accent-foreground": "#004578", "sidebar-border": "#e0dedc", "sidebar-ring": "#0078d4",
  },
  dark: {
    background: "#201f1e", foreground: "#f3f2f1", card: "#292827", "card-foreground": "#f3f2f1",
    popover: "#292827", "popover-foreground": "#f3f2f1", primary: "#2899f5", "primary-foreground": "#ffffff",
    secondary: "#323130", "secondary-foreground": "#f3f2f1", muted: "#292827", "muted-foreground": "#a19f9d",
    accent: "#004578", "accent-foreground": "#c7e0f4", destructive: "#f1707b", "destructive-foreground": "#201f1e",
    border: "#3b3a39", input: "#323130", ring: "#2899f5",
    success: "#54b054", "success-foreground": "#201f1e", warning: "#e0b137", "warning-foreground": "#201f1e",
    info: "#2899f5", "info-foreground": "#201f1e",
    sidebar: "#1b1a19", "sidebar-foreground": "#f3f2f1", "sidebar-primary": "#2899f5", "sidebar-primary-foreground": "#ffffff",
    "sidebar-accent": "#004578", "sidebar-accent-foreground": "#c7e0f4", "sidebar-border": "#3b3a39", "sidebar-ring": "#2899f5",
  },
};

export const aura: Theme = {
  id: "aura", name: "Aura", group: "design-system",
  author: "Inspired by Chakra UI", description: "Approachable teal with soft neutral surfaces.",
  radius: "0.375rem",
  fonts: { sans: '"Inter", system-ui, sans-serif', mono: '"JetBrains Mono", ui-monospace, monospace' },
  fontImport: "https://fonts.googleapis.com/css2?family=Inter:wght@400;500;600;700&family=JetBrains+Mono:wght@400;500&display=swap",
  icons: { set: "lucide" },
  // Chakra: approachable and soft. Teal wash, soft-rounded pill tabs, subtle
  // badges and the blue focus glow Chakra is known for.
  surfaces: {
    light: {
      app: { type: "radial", position: "top right", stops: [{ color: "#e6fffa", at: 0, alpha: 0.6 }, { color: "background", at: 60, alpha: 0 }] },
      sidebar: { type: "linear", angle: 180, stops: [{ color: "#e6fffa", alpha: 0.35 }, { color: "sidebar", alpha: 0 }] },
    },
    dark: {
      app: { type: "radial", position: "top right", stops: [{ color: "#234e52", at: 0, alpha: 0.4 }, { color: "background", at: 60, alpha: 0 }] },
      sidebar: { type: "linear", angle: 180, stops: [{ color: "#1d3a40", alpha: 0.4 }, { color: "sidebar", alpha: 0 }] },
    },
  },
  components: {
    buttons: { shape: "rounded", motion: "lift" },
    inputs: { shape: "rounded", border: "solid" },
    tabs: { selection: "pill" },
    badges: { shape: "rounded", style: "soft" },
    cards: { border: "solid", header: "plain" },
    selection: { style: "fill" },
    focus: { style: "glow", color: "info" },
  },
  light: {
    background: "#ffffff", foreground: "#1a202c", card: "#ffffff", "card-foreground": "#1a202c",
    popover: "#ffffff", "popover-foreground": "#1a202c", primary: "#319795", "primary-foreground": "#ffffff",
    secondary: "#edf2f7", "secondary-foreground": "#1a202c", muted: "#f7fafc", "muted-foreground": "#718096",
    accent: "#e6fffa", "accent-foreground": "#234e52", destructive: "#e53e3e", "destructive-foreground": "#ffffff",
    border: "#e2e8f0", input: "#edf2f7", ring: "#319795",
    success: "#38a169", "success-foreground": "#ffffff", warning: "#d69e2e", "warning-foreground": "#1a202c",
    info: "#3182ce", "info-foreground": "#ffffff",
    sidebar: "#f7fafc", "sidebar-foreground": "#1a202c", "sidebar-primary": "#319795", "sidebar-primary-foreground": "#ffffff",
    "sidebar-accent": "#e6fffa", "sidebar-accent-foreground": "#234e52", "sidebar-border": "#dee6ee", "sidebar-ring": "#319795",
  },
  dark: {
    background: "#1a202c", foreground: "#e2e8f0", card: "#2d3748", "card-foreground": "#e2e8f0",
    popover: "#2d3748", "popover-foreground": "#e2e8f0", primary: "#4fd1c5", "primary-foreground": "#1a202c",
    secondary: "#333d54", "secondary-foreground": "#e2e8f0", muted: "#2a2f3a", "muted-foreground": "#a0aec0",
    accent: "#234e52", "accent-foreground": "#b2f5ea", destructive: "#fc8181", "destructive-foreground": "#1a202c",
    border: "#2d3748", input: "#2a2f3a", ring: "#4fd1c5",
    success: "#68d391", "success-foreground": "#1a202c", warning: "#f6e05e", "warning-foreground": "#1a202c",
    info: "#63b3ed", "info-foreground": "#1a202c",
    sidebar: "#171c26", "sidebar-foreground": "#e2e8f0", "sidebar-primary": "#4fd1c5", "sidebar-primary-foreground": "#1a202c",
    "sidebar-accent": "#234e52", "sidebar-accent-foreground": "#b2f5ea", "sidebar-border": "#2d3748", "sidebar-ring": "#4fd1c5",
  },
};

export const octo: Theme = {
  id: "octo", name: "Octo", group: "design-system",
  author: "Inspired by GitHub Primer", description: "The developer default. Neutral canvas, signature blue.",
  radius: "0.375rem",
  fonts: { sans: '"Public Sans", system-ui, sans-serif', mono: '"JetBrains Mono", ui-monospace, monospace' },
  fontImport: "https://fonts.googleapis.com/css2?family=Public+Sans:wght@400;500;600;700&family=JetBrains+Mono:wght@400;500&display=swap",
  icons: { set: "lucide" },
  // Primer: flat and practical. Underline nav, pill labels with an outline,
  // the left accent bar on the current nav item, and a dimmed-night glow.
  surfaces: {
    light: {
      sidebar: { type: "linear", angle: 180, stops: [{ color: "#ffffff", alpha: 0.5 }, { color: "sidebar", alpha: 0 }] },
    },
    dark: {
      app: { type: "radial", position: "top", stops: [{ color: "#121d2f", at: 0, alpha: 0.5 }, { color: "background", at: 60, alpha: 0 }] },
    },
  },
  components: {
    buttons: { shape: "rounded", motion: "none" },
    inputs: { shape: "rounded", border: "solid" },
    tabs: { selection: "underline" },
    badges: { shape: "pill", style: "outline" },
    cards: { border: "solid", header: "plain" },
    selection: { style: "left-bar" },
    focus: { style: "ring", color: "primary" },
  },
  light: {
    background: "#ffffff", foreground: "#1f2328", card: "#ffffff", "card-foreground": "#1f2328",
    popover: "#ffffff", "popover-foreground": "#1f2328", primary: "#0969da", "primary-foreground": "#ffffff",
    secondary: "#f2f4f8", "secondary-foreground": "#1f2328", muted: "#f6f8fa", "muted-foreground": "#656d76",
    accent: "#ddf4ff", "accent-foreground": "#0550ae", destructive: "#cf222e", "destructive-foreground": "#ffffff",
    border: "#d0d7de", input: "#d0d7de", ring: "#0969da",
    success: "#1a7f37", "success-foreground": "#ffffff", warning: "#9a6700", "warning-foreground": "#ffffff",
    info: "#0969da", "info-foreground": "#ffffff",
    sidebar: "#f6f8fa", "sidebar-foreground": "#1f2328", "sidebar-primary": "#0969da", "sidebar-primary-foreground": "#ffffff",
    "sidebar-accent": "#ddf4ff", "sidebar-accent-foreground": "#0550ae", "sidebar-border": "#d0d7de", "sidebar-ring": "#0969da",
  },
  dark: {
    background: "#0d1117", foreground: "#c9d1d9", card: "#161b22", "card-foreground": "#c9d1d9",
    popover: "#161b22", "popover-foreground": "#c9d1d9", primary: "#2f81f7", "primary-foreground": "#ffffff",
    secondary: "#21262d", "secondary-foreground": "#c9d1d9", muted: "#161b22", "muted-foreground": "#8b949e",
    accent: "#121d2f", "accent-foreground": "#58a6ff", destructive: "#f85149", "destructive-foreground": "#0d1117",
    border: "#30363d", input: "#21262d", ring: "#2f81f7",
    success: "#3fb950", "success-foreground": "#0d1117", warning: "#d29922", "warning-foreground": "#0d1117",
    info: "#2f81f7", "info-foreground": "#0d1117",
    sidebar: "#010409", "sidebar-foreground": "#c9d1d9", "sidebar-primary": "#2f81f7", "sidebar-primary-foreground": "#ffffff",
    "sidebar-accent": "#121d2f", "sidebar-accent-foreground": "#58a6ff", "sidebar-border": "#30363d", "sidebar-ring": "#2f81f7",
  },
};

export const spectre: Theme = {
  id: "spectre", name: "Spectre", group: "design-system",
  author: "Inspired by Vercel Geist", description: "Stark monochrome. Pure black and white, minimal chrome.",
  radius: "0.5rem",
  shadow: "flat",
  fonts: { sans: '"Geist", "Inter", system-ui, sans-serif', mono: '"Geist Mono", "JetBrains Mono", ui-monospace, monospace' },
  fontImport: "https://fonts.googleapis.com/css2?family=Geist:wght@400;500;600;700&family=Geist+Mono:wght@400;500&display=swap",
  icons: { set: "lucide" },
  // Geist: monochrome, so no colour washes. A faint spotlight from above in
  // dark, Geist type, outline pills and Vercel's blue focus ring.
  surfaces: {
    dark: {
      app: { type: "radial", position: "top", stops: [{ color: "#ffffff", at: 0, alpha: 0.06 }, { color: "background", at: 55, alpha: 0 }] },
    },
  },
  components: {
    buttons: { shape: "rounded", border: "none", motion: "none" },
    inputs: { shape: "rounded", border: "solid" },
    tabs: { selection: "underline" },
    badges: { shape: "pill", style: "outline" },
    cards: { border: "solid", header: "plain" },
    selection: { style: "fill" },
    focus: { style: "ring", color: "info" },
  },
  light: {
    background: "#ffffff", foreground: "#000000", card: "#ffffff", "card-foreground": "#000000",
    popover: "#ffffff", "popover-foreground": "#000000", primary: "#000000", "primary-foreground": "#ffffff",
    secondary: "#f2f2f2", "secondary-foreground": "#000000", muted: "#f2f2f2", "muted-foreground": "#666666",
    accent: "#f2f2f2", "accent-foreground": "#000000", destructive: "#ee0000", "destructive-foreground": "#ffffff",
    border: "#eaeaea", input: "#f2f2f2", ring: "#000000",
    success: "#0cce6b", "success-foreground": "#000000", warning: "#f5a623", "warning-foreground": "#000000",
    info: "#0070f3", "info-foreground": "#ffffff",
    sidebar: "#fafafa", "sidebar-foreground": "#000000", "sidebar-primary": "#000000", "sidebar-primary-foreground": "#ffffff",
    "sidebar-accent": "#f2f2f2", "sidebar-accent-foreground": "#000000", "sidebar-border": "#e5e5e5", "sidebar-ring": "#000000",
  },
  dark: {
    background: "#000000", foreground: "#ededed", card: "#0a0a0a", "card-foreground": "#ededed",
    popover: "#0a0a0a", "popover-foreground": "#ededed", primary: "#ffffff", "primary-foreground": "#000000",
    secondary: "#171717", "secondary-foreground": "#ededed", muted: "#1a1a1a", "muted-foreground": "#888888",
    accent: "#1a1a1a", "accent-foreground": "#ededed", destructive: "#ff4d4d", "destructive-foreground": "#000000",
    border: "#333333", input: "#1a1a1a", ring: "#ffffff",
    success: "#0cce6b", "success-foreground": "#000000", warning: "#f5a623", "warning-foreground": "#000000",
    info: "#3291ff", "info-foreground": "#000000",
    sidebar: "#0a0a0a", "sidebar-foreground": "#ededed", "sidebar-primary": "#ffffff", "sidebar-primary-foreground": "#000000",
    "sidebar-accent": "#1a1a1a", "sidebar-accent-foreground": "#ededed", "sidebar-border": "#333333", "sidebar-ring": "#ffffff",
  },
};

export const vector: Theme = {
  id: "vector", name: "Vector", group: "design-system",
  author: "Inspired by Linear", description: "Focused indigo on near-black. Sleek and modern.",
  radius: "0.5rem",
  shadow: "soft",
  fonts: { sans: '"Inter", system-ui, sans-serif', mono: '"JetBrains Mono", ui-monospace, monospace', display: '"Inter Tight", "Inter", system-ui, sans-serif' },
  fontImport: "https://fonts.googleapis.com/css2?family=Inter:wght@400;500;600;700&family=Inter+Tight:wght@500;600;700&family=JetBrains+Mono:wght@400;500&display=swap",
  icons: { set: "lucide" },
  // Linear: an indigo haze over near-black, a soft sheen on the primary
  // button, pill segmented tabs and an indigo focus glow.
  surfaces: {
    light: {
      app: { type: "radial", position: "top", stops: [{ color: "#e9ebfb", at: 0, alpha: 0.6 }, { color: "background", at: 60, alpha: 0 }] },
      sidebar: { type: "linear", angle: 180, stops: [{ color: "#eceef8", alpha: 0.5 }, { color: "sidebar", alpha: 0 }] },
    },
    dark: {
      app: { type: "radial", position: "top", stops: [{ color: "#5e6ad2", at: 0, alpha: 0.14 }, { color: "background", at: 60, alpha: 0 }] },
      titlebar: { type: "linear", angle: 90, stops: [{ color: "sidebar", at: 0, alpha: 0 }, { color: "#5e6ad2", at: 50, alpha: 0.08 }, { color: "sidebar", at: 100, alpha: 0 }] },
      sidebar: { type: "linear", angle: 180, stops: [{ color: "#1a1c2e", alpha: 0.55 }, { color: "sidebar", alpha: 0 }] },
      panel: { type: "radial", position: "top", stops: [{ color: "#5e6ad2", at: 0, alpha: 0.08 }, { color: "card", at: 50, alpha: 0 }] },
    },
  },
  components: {
    buttons: {
      shape: "rounded",
      fill: { primary: { angle: 180, stops: [{ light: "#6873d8", dark: "#6e79dc" }, { light: "#555fc4", dark: "#5763c9" }] } },
      glow: { color: "primary", blur: 12, opacity: 0.22 },
      motion: "none",
    },
    inputs: { shape: "rounded", border: "solid" },
    tabs: { selection: "pill" },
    badges: { shape: "pill", style: "soft" },
    cards: { border: "solid", glow: 0.04, header: "plain" },
    selection: { style: "fill" },
    focus: { style: "glow", color: "primary" },
  },
  light: {
    background: "#ffffff", foreground: "#1c1d21", card: "#ffffff", "card-foreground": "#1c1d21",
    popover: "#ffffff", "popover-foreground": "#1c1d21", primary: "#5e6ad2", "primary-foreground": "#ffffff",
    secondary: "#f2f3f7", "secondary-foreground": "#1c1d21", muted: "#f4f5f8", "muted-foreground": "#6b6f76",
    accent: "#eceef2", "accent-foreground": "#1c1d21", destructive: "#eb5757", "destructive-foreground": "#ffffff",
    border: "#e6e6e8", input: "#e6e6e8", ring: "#5e6ad2",
    success: "#4cb782", "success-foreground": "#1c1d21", warning: "#d4a72c", "warning-foreground": "#1c1d21",
    info: "#4ea7fc", "info-foreground": "#1c1d21",
    sidebar: "#f4f5f8", "sidebar-foreground": "#1c1d21", "sidebar-primary": "#5e6ad2", "sidebar-primary-foreground": "#ffffff",
    "sidebar-accent": "#eceef2", "sidebar-accent-foreground": "#1c1d21", "sidebar-border": "#e0e0e2", "sidebar-ring": "#5e6ad2",
  },
  dark: {
    background: "#08090a", foreground: "#f7f8f8", card: "#101113", "card-foreground": "#f7f8f8",
    popover: "#101113", "popover-foreground": "#f7f8f8", primary: "#5e6ad2", "primary-foreground": "#ffffff",
    secondary: "#1c1d1f", "secondary-foreground": "#f7f8f8", muted: "#141516", "muted-foreground": "#8a8f98",
    accent: "#23252a", "accent-foreground": "#f7f8f8", destructive: "#eb5757", "destructive-foreground": "#08090a",
    border: "#23252a", input: "#1c1d1f", ring: "#5e6ad2",
    success: "#4cb782", "success-foreground": "#08090a", warning: "#f2c94c", "warning-foreground": "#08090a",
    info: "#4ea7fc", "info-foreground": "#08090a",
    sidebar: "#101113", "sidebar-foreground": "#f7f8f8", "sidebar-primary": "#5e6ad2", "sidebar-primary-foreground": "#ffffff",
    "sidebar-accent": "#23252a", "sidebar-accent-foreground": "#f7f8f8", "sidebar-border": "#23252a", "sidebar-ring": "#5e6ad2",
  },
};

export const northstar: Theme = {
  id: "northstar", name: "North Star", group: "design-system",
  author: "Inspired by Shopify Polaris", description: "Commerce green on clean surfaces. Trustworthy and clear.",
  radius: "0.5rem",
  shadow: "soft",
  fonts: { sans: '"Inter", system-ui, sans-serif', mono: '"JetBrains Mono", ui-monospace, monospace' },
  fontImport: "https://fonts.googleapis.com/css2?family=Inter:wght@400;500;600;700&family=JetBrains+Mono:wght@400;500&display=swap",
  icons: { set: "lucide" },
  // Polaris: the bevelled primary button (light top, deeper base), pill tabs
  // and badges, soft card elevation on a quiet admin canvas.
  surfaces: {
    light: {
      app: { type: "linear", angle: 180, stops: [{ color: "#ffffff", at: 0, alpha: 0.5 }, { color: "#ebebeb", at: 100, alpha: 0.5 }] },
      sidebar: { type: "linear", angle: 180, stops: [{ color: "#ebebeb", alpha: 0.5 }, { color: "sidebar", alpha: 0 }] },
    },
    dark: {
      app: { type: "radial", position: "top left", stops: [{ color: "#0c2f22", at: 0, alpha: 0.4 }, { color: "background", at: 55, alpha: 0 }] },
    },
  },
  components: {
    buttons: {
      shape: "rounded",
      fill: { primary: { angle: 180, stops: [{ light: "#00916d", dark: "#00b386" }, { light: "#006e52", dark: "#00936e" }] } },
      motion: "lift",
    },
    inputs: { shape: "rounded", border: "solid" },
    tabs: { selection: "pill" },
    badges: { shape: "pill", style: "soft" },
    cards: { border: "solid", header: "plain" },
    selection: { style: "fill" },
  },
  light: {
    background: "#ffffff", foreground: "#202223", card: "#ffffff", "card-foreground": "#202223",
    popover: "#ffffff", "popover-foreground": "#202223", primary: "#008060", "primary-foreground": "#ffffff",
    secondary: "#f2f2f5", "secondary-foreground": "#202223", muted: "#f1f1f1", "muted-foreground": "#6d7175",
    accent: "#e3f1df", "accent-foreground": "#0c5132", destructive: "#d72c0d", "destructive-foreground": "#ffffff",
    border: "#e1e3e5", input: "#e1e3e5", ring: "#008060",
    success: "#29845a", "success-foreground": "#ffffff", warning: "#b98900", "warning-foreground": "#ffffff",
    info: "#0094d5", "info-foreground": "#ffffff",
    sidebar: "#f6f6f7", "sidebar-foreground": "#202223", "sidebar-primary": "#008060", "sidebar-primary-foreground": "#ffffff",
    "sidebar-accent": "#e3f1df", "sidebar-accent-foreground": "#0c5132", "sidebar-border": "#dcdee1", "sidebar-ring": "#008060",
  },
  dark: {
    background: "#1a1a1a", foreground: "#e3e3e3", card: "#202020", "card-foreground": "#e3e3e3",
    popover: "#202020", "popover-foreground": "#e3e3e3", primary: "#00a47c", "primary-foreground": "#03110c",
    secondary: "#2a2a2a", "secondary-foreground": "#e3e3e3", muted: "#202020", "muted-foreground": "#a0a0a0",
    accent: "#0c2f22", "accent-foreground": "#8fd7b8", destructive: "#e8846b", "destructive-foreground": "#1a1a1a",
    border: "#303030", input: "#2a2a2a", ring: "#00a47c",
    success: "#4bb98e", "success-foreground": "#1a1a1a", warning: "#e0b34a", "warning-foreground": "#1a1a1a",
    info: "#53b9e8", "info-foreground": "#1a1a1a",
    sidebar: "#151515", "sidebar-foreground": "#e3e3e3", "sidebar-primary": "#00a47c", "sidebar-primary-foreground": "#03110c",
    "sidebar-accent": "#0c2f22", "sidebar-accent-foreground": "#8fd7b8", "sidebar-border": "#303030", "sidebar-ring": "#00a47c",
  },
};

export const strap: Theme = {
  id: "strap", name: "Strap", group: "design-system",
  author: "Inspired by Bootstrap", description: "The familiar framework blue. Rounded, friendly, ubiquitous.",
  radius: "0.375rem",
  fonts: { sans: '"Public Sans", system-ui, sans-serif', mono: '"JetBrains Mono", ui-monospace, monospace' },
  fontImport: "https://fonts.googleapis.com/css2?family=Public+Sans:wght@400;500;600;700&family=JetBrains+Mono:wght@400;500&display=swap",
  icons: { set: "lucide" },
  // Bootstrap: its .bg-gradient sheen on the buttons and title bar, nav-pills
  // for tabs, solid badges and the famous blue focus halo.
  surfaces: {
    light: {
      titlebar: { type: "linear", angle: 180, stops: [{ color: "#ffffff", alpha: 0.5 }, { color: "sidebar", alpha: 0 }] },
    },
    dark: {
      titlebar: { type: "linear", angle: 180, stops: [{ color: "#ffffff", alpha: 0.05 }, { color: "sidebar", alpha: 0 }] },
    },
  },
  components: {
    buttons: {
      shape: "rounded",
      fill: {
        primary: { angle: 180, stops: ["#3d8bfd", "#0d6efd"] },
        destructive: { angle: 180, stops: ["#e25563", "#dc3545"] },
      },
      motion: "none",
    },
    inputs: { shape: "rounded", border: "solid" },
    tabs: { selection: "pill" },
    badges: { shape: "rounded", style: "solid" },
    cards: { border: "solid", header: "plain" },
    selection: { style: "fill" },
    focus: { style: "glow", color: "primary" },
  },
  light: {
    background: "#ffffff", foreground: "#212529", card: "#ffffff", "card-foreground": "#212529",
    popover: "#ffffff", "popover-foreground": "#212529", primary: "#0d6efd", "primary-foreground": "#ffffff",
    secondary: "#6c757d", "secondary-foreground": "#ffffff", muted: "#f8f9fa", "muted-foreground": "#6c757d",
    accent: "#e7f1ff", "accent-foreground": "#0a58ca", destructive: "#dc3545", "destructive-foreground": "#ffffff",
    border: "#dee2e6", input: "#e9ecef", ring: "#0d6efd",
    success: "#198754", "success-foreground": "#ffffff", warning: "#ffc107", "warning-foreground": "#212529",
    info: "#0dcaf0", "info-foreground": "#212529",
    sidebar: "#f8f9fa", "sidebar-foreground": "#212529", "sidebar-primary": "#0d6efd", "sidebar-primary-foreground": "#ffffff",
    "sidebar-accent": "#e7f1ff", "sidebar-accent-foreground": "#0a58ca", "sidebar-border": "#dee2e6", "sidebar-ring": "#0d6efd",
  },
  dark: {
    background: "#212529", foreground: "#dee2e6", card: "#2b3035", "card-foreground": "#dee2e6",
    popover: "#2b3035", "popover-foreground": "#dee2e6", primary: "#0d6efd", "primary-foreground": "#ffffff",
    secondary: "#343a40", "secondary-foreground": "#dee2e6", muted: "#2b3035", "muted-foreground": "#adb5bd",
    accent: "#031633", "accent-foreground": "#6ea8fe", destructive: "#dc3545", "destructive-foreground": "#ffffff",
    border: "#495057", input: "#343a40", ring: "#0d6efd",
    success: "#198754", "success-foreground": "#ffffff", warning: "#ffc107", "warning-foreground": "#212529",
    info: "#0dcaf0", "info-foreground": "#212529",
    sidebar: "#1a1d20", "sidebar-foreground": "#dee2e6", "sidebar-primary": "#0d6efd", "sidebar-primary-foreground": "#ffffff",
    "sidebar-accent": "#031633", "sidebar-accent-foreground": "#6ea8fe", "sidebar-border": "#495057", "sidebar-ring": "#0d6efd",
  },
};

export const atlas: Theme = {
  id: "atlas", name: "Atlas", group: "design-system",
  author: "Inspired by Atlassian Design", description: "Corporate blue, tight radii, dense information design.",
  radius: "0.25rem",
  fonts: { sans: '"Inter", system-ui, sans-serif', mono: '"JetBrains Mono", ui-monospace, monospace' },
  fontImport: "https://fonts.googleapis.com/css2?family=Inter:wght@400;500;600;700&family=JetBrains+Mono:wght@400;500&display=swap",
  icons: { set: "lucide" },
  // Atlassian: dense and businesslike. Compact buttons on its own 3px radius,
  // underline tabs, a left bar on the current nav item, a faint blue wash.
  surfaces: {
    light: {
      app: { type: "linear", angle: 180, stops: [{ color: "#deebff", at: 0, alpha: 0.35 }, { color: "background", at: 40, alpha: 0 }] },
    },
    dark: {
      app: { type: "linear", angle: 180, stops: [{ color: "#092957", at: 0, alpha: 0.35 }, { color: "background", at: 40, alpha: 0 }] },
    },
  },
  components: {
    buttons: { density: "compact", motion: "none" },
    inputs: { border: "solid" },
    tabs: { selection: "underline" },
    badges: { style: "soft" },
    cards: { border: "solid", header: "plain" },
    selection: { style: "left-bar" },
  },
  light: {
    background: "#ffffff", foreground: "#172b4d", card: "#ffffff", "card-foreground": "#172b4d",
    popover: "#ffffff", "popover-foreground": "#172b4d", primary: "#0052cc", "primary-foreground": "#ffffff",
    secondary: "#f2f3f6", "secondary-foreground": "#172b4d", muted: "#f4f5f7", "muted-foreground": "#5e6c84",
    accent: "#deebff", "accent-foreground": "#0747a6", destructive: "#de350b", "destructive-foreground": "#ffffff",
    border: "#dfe1e6", input: "#ebecf0", ring: "#0052cc",
    success: "#36b37e", "success-foreground": "#172b4d", warning: "#ff991f", "warning-foreground": "#172b4d",
    info: "#0065ff", "info-foreground": "#ffffff",
    sidebar: "#f4f5f7", "sidebar-foreground": "#172b4d", "sidebar-primary": "#0052cc", "sidebar-primary-foreground": "#ffffff",
    "sidebar-accent": "#deebff", "sidebar-accent-foreground": "#0747a6", "sidebar-border": "#dcdfe4", "sidebar-ring": "#0052cc",
  },
  dark: {
    background: "#1d2125", foreground: "#c7d1db", card: "#22272b", "card-foreground": "#c7d1db",
    popover: "#22272b", "popover-foreground": "#c7d1db", primary: "#579dff", "primary-foreground": "#1d2125",
    secondary: "#2c333a", "secondary-foreground": "#c7d1db", muted: "#22272b", "muted-foreground": "#8c9bab",
    accent: "#092957", "accent-foreground": "#85b8ff", destructive: "#f87168", "destructive-foreground": "#1d2125",
    border: "#38414a", input: "#2c333a", ring: "#579dff",
    success: "#4bce97", "success-foreground": "#1d2125", warning: "#f5cd47", "warning-foreground": "#1d2125",
    info: "#579dff", "info-foreground": "#1d2125",
    sidebar: "#161a1d", "sidebar-foreground": "#c7d1db", "sidebar-primary": "#579dff", "sidebar-primary-foreground": "#1d2125",
    "sidebar-accent": "#092957", "sidebar-accent-foreground": "#85b8ff", "sidebar-border": "#38414a", "sidebar-ring": "#579dff",
  },
};

export const slate: Theme = {
  id: "slate", name: "Slate", group: "design-system",
  author: "Inspired by shadcn/ui + Radix Colors", description: "The neutral default. Near-monochrome zinc with crisp contrast.",
  radius: "0.5rem",
  fonts: { sans: '"Inter", system-ui, sans-serif', mono: '"JetBrains Mono", ui-monospace, monospace' },
  fontImport: "https://fonts.googleapis.com/css2?family=Inter:wght@400;500;600;700&family=JetBrains+Mono:wght@400;500&display=swap",
  icons: { set: "lucide" },
  // shadcn/ui is the baseline, so this stays close to it: a zinc spotlight in
  // dark, a clean sheen in light, and the standard ring.
  surfaces: {
    light: {
      app: { type: "linear", angle: 180, stops: [{ color: "#fafafa", at: 0, alpha: 0.6 }, { color: "background", at: 50, alpha: 0 }] },
    },
    dark: {
      app: { type: "radial", position: "top", stops: [{ color: "#27272a", at: 0, alpha: 0.5 }, { color: "background", at: 60, alpha: 0 }] },
    },
  },
  components: {
    buttons: { shape: "rounded", motion: "none" },
    inputs: { shape: "rounded", border: "solid" },
    badges: { shape: "rounded", style: "solid" },
    cards: { border: "solid", header: "plain" },
    selection: { style: "fill" },
  },
  light: {
    background: "#ffffff", foreground: "#09090b", card: "#ffffff", "card-foreground": "#09090b",
    popover: "#ffffff", "popover-foreground": "#09090b", primary: "#18181b", "primary-foreground": "#fafafa",
    secondary: "#f2f2f4", "secondary-foreground": "#18181b", muted: "#f4f4f5", "muted-foreground": "#71717a",
    accent: "#f4f4f5", "accent-foreground": "#18181b", destructive: "#ef4444", "destructive-foreground": "#fafafa",
    border: "#e4e4e7", input: "#e4e4e7", ring: "#18181b",
    success: "#22c55e", "success-foreground": "#09090b", warning: "#f59e0b", "warning-foreground": "#18181b",
    info: "#3b82f6", "info-foreground": "#ffffff",
    sidebar: "#fafafa", "sidebar-foreground": "#09090b", "sidebar-primary": "#18181b", "sidebar-primary-foreground": "#fafafa",
    "sidebar-accent": "#f4f4f5", "sidebar-accent-foreground": "#18181b", "sidebar-border": "#e4e4e7", "sidebar-ring": "#18181b",
  },
  dark: {
    background: "#09090b", foreground: "#fafafa", card: "#18181b", "card-foreground": "#fafafa",
    popover: "#18181b", "popover-foreground": "#fafafa", primary: "#fafafa", "primary-foreground": "#18181b",
    secondary: "#27272a", "secondary-foreground": "#fafafa", muted: "#27272a", "muted-foreground": "#a1a1aa",
    accent: "#27272a", "accent-foreground": "#fafafa", destructive: "#f87171", "destructive-foreground": "#18181b",
    border: "#27272a", input: "#27272a", ring: "#d4d4d8",
    success: "#4ade80", "success-foreground": "#09090b", warning: "#fbbf24", "warning-foreground": "#09090b",
    info: "#60a5fa", "info-foreground": "#09090b",
    sidebar: "#111113", "sidebar-foreground": "#fafafa", "sidebar-primary": "#fafafa", "sidebar-primary-foreground": "#18181b",
    "sidebar-accent": "#27272a", "sidebar-accent-foreground": "#fafafa", "sidebar-border": "#27272a", "sidebar-ring": "#d4d4d8",
  },
};

export const tangerine: Theme = {
  id: "tangerine", name: "Tangerine", group: "design-system",
  controls: { weight: "500", transform: "uppercase", tracking: "0.06em" },
  author: "Inspired by Teenage Engineering", description: "Playful signature orange on warm off-white. Technical and toy-like.",
  radius: "0.375rem",
  shadow: "flat",
  fonts: { sans: '"Space Grotesk", system-ui, sans-serif', mono: '"Space Mono", ui-monospace, monospace', display: '"Space Mono", ui-monospace, monospace' },
  fontImport: "https://fonts.googleapis.com/css2?family=Space+Grotesk:wght@400;500;600;700&family=Space+Mono:wght@400;700&display=swap",
  icons: { set: "tabler" },
  // Teenage Engineering: flat and graphic. Compact keys, lit-block tabs, solid
  // orange tags, caps headings in a mono display face. No washes.
  components: {
    buttons: { shape: "rounded", border: "none", font: "display", density: "compact", motion: "none" },
    inputs: { shape: "rounded", border: "solid" },
    tabs: { selection: "block" },
    badges: { shape: "pill", style: "soft" },
    cards: { border: "solid", header: "caps" },
    selection: { style: "fill" },
    scrollbars: { style: "accent" },
  },
  light: {
    background: "#f0efea", foreground: "#1a1a1a", card: "#ffffff", "card-foreground": "#1a1a1a",
    popover: "#ffffff", "popover-foreground": "#1a1a1a", primary: "#ff4f00", "primary-foreground": "#ffffff",
    secondary: "#e4e3dd", "secondary-foreground": "#1a1a1a", muted: "#eae9e3", "muted-foreground": "#6b6b66",
    accent: "#ffe8dd", "accent-foreground": "#b23600", destructive: "#e5352b", "destructive-foreground": "#ffffff",
    border: "#d8d7d0", input: "#eae9e3", ring: "#ff4f00",
    success: "#2e9e5b", "success-foreground": "#ffffff", warning: "#f2a900", "warning-foreground": "#1a1a1a",
    info: "#2b7de0", "info-foreground": "#ffffff",
    sidebar: "#e8e7e1", "sidebar-foreground": "#1a1a1a", "sidebar-primary": "#ff4f00", "sidebar-primary-foreground": "#ffffff",
    "sidebar-accent": "#ffe8dd", "sidebar-accent-foreground": "#b23600", "sidebar-border": "#d4d3cc", "sidebar-ring": "#ff4f00",
  },
  dark: {
    background: "#1a1a1a", foreground: "#f0efea", card: "#242424", "card-foreground": "#f0efea",
    popover: "#242424", "popover-foreground": "#f0efea", primary: "#ff5b1a", "primary-foreground": "#1a1a1a",
    secondary: "#2e2e2e", "secondary-foreground": "#f0efea", muted: "#242424", "muted-foreground": "#9a9a95",
    accent: "#3a2519", "accent-foreground": "#ffb08a", destructive: "#ff5a4d", "destructive-foreground": "#1a1a1a",
    border: "#333333", input: "#333333", ring: "#ff5b1a",
    success: "#57c785", "success-foreground": "#1a1a1a", warning: "#ffbf3f", "warning-foreground": "#1a1a1a",
    info: "#5aa3ff", "info-foreground": "#1a1a1a",
    sidebar: "#151515", "sidebar-foreground": "#f0efea", "sidebar-primary": "#ff5b1a", "sidebar-primary-foreground": "#1a1a1a",
    "sidebar-accent": "#3a2519", "sidebar-accent-foreground": "#ffb08a", "sidebar-border": "#333333", "sidebar-ring": "#ff5b1a",
  },
};

export const glyph: Theme = {
  id: "glyph", name: "Glyph", group: "design-system",
  controls: { weight: "400", transform: "uppercase", tracking: "0.14em" },
  author: "Inspired by Nothing", description: "Stark black and white with a single red accent. Dot-matrix technical type.",
  radius: "0.125rem",
  shadow: "sharp",
  fonts: { sans: '"Space Mono", ui-monospace, monospace', mono: '"Space Mono", ui-monospace, monospace', display: '"Doto", "Space Mono", ui-monospace, monospace' },
  fontImport: "https://fonts.googleapis.com/css2?family=Doto:wght@600;800&family=Space+Mono:wght@400;700&display=swap",
  icons: { set: "lucide" },
  // Nothing: stark black and white, dot-matrix display type, pill controls and
  // a fine grain like the dot-matrix print. The red stays rare.
  effect: { name: "grain", opacity: 0.06, covers: ["app", "titlebar", "sidebar"] },
  components: {
    buttons: { shape: "pill", border: "none", motion: "none" },
    inputs: { shape: "pill", border: "solid" },
    tabs: { selection: "pill" },
    badges: { shape: "pill", style: "outline" },
    cards: { border: "solid", header: "caps" },
    selection: { style: "pill" },
    scrollbars: { style: "thin" },
    focus: { style: "ring", color: "primary" },
  },
  light: {
    background: "#ffffff", foreground: "#000000", card: "#ffffff", "card-foreground": "#000000",
    popover: "#ffffff", "popover-foreground": "#000000", primary: "#d71921", "primary-foreground": "#ffffff",
    secondary: "#f2f2f2", "secondary-foreground": "#000000", muted: "#f5f5f5", "muted-foreground": "#757575",
    accent: "#f2f2f2", "accent-foreground": "#000000", destructive: "#d71921", "destructive-foreground": "#ffffff",
    border: "#e2e2e2", input: "#eeeeee", ring: "#d71921",
    success: "#2e7d32", "success-foreground": "#ffffff", warning: "#9a6a00", "warning-foreground": "#ffffff",
    info: "#404040", "info-foreground": "#ffffff",
    sidebar: "#fafafa", "sidebar-foreground": "#000000", "sidebar-primary": "#d71921", "sidebar-primary-foreground": "#ffffff",
    "sidebar-accent": "#f2f2f2", "sidebar-accent-foreground": "#000000", "sidebar-border": "#e2e2e2", "sidebar-ring": "#d71921",
  },
  dark: {
    background: "#000000", foreground: "#ffffff", card: "#0a0a0a", "card-foreground": "#ffffff",
    popover: "#0a0a0a", "popover-foreground": "#ffffff", primary: "#ff2d3f", "primary-foreground": "#ffffff",
    secondary: "#1a1a1a", "secondary-foreground": "#ffffff", muted: "#141414", "muted-foreground": "#8a8a8a",
    accent: "#1a1a1a", "accent-foreground": "#ffffff", destructive: "#ff2d3f", "destructive-foreground": "#000000",
    border: "#262626", input: "#1a1a1a", ring: "#ff2d3f",
    success: "#43a047", "success-foreground": "#000000", warning: "#d0a020", "warning-foreground": "#000000",
    info: "#b0b0b0", "info-foreground": "#000000",
    sidebar: "#0a0a0a", "sidebar-foreground": "#ffffff", "sidebar-primary": "#ff2d3f", "sidebar-primary-foreground": "#ffffff",
    "sidebar-accent": "#1a1a1a", "sidebar-accent-foreground": "#ffffff", "sidebar-border": "#262626", "sidebar-ring": "#ff2d3f",
  },
};
