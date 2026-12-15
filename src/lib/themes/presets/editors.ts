import type { Theme } from "../types";

// Editor-inspired themes. Names are distinct from their trademarks (see
// licenses.md); palettes reproduce well-known color values (facts) only.

export const tokyomidnight: Theme = {
  id: "tokyomidnight", name: "Tokyo Midnight", group: "editor",
  author: "Inspired by Tokyo Night", description: "Neon blues and purples on a deep midnight base.",
  radius: "0.5rem",
  fonts: { sans: '"Inter", system-ui, sans-serif', mono: '"JetBrains Mono", ui-monospace, monospace' },
  fontImport: "https://fonts.googleapis.com/css2?family=Inter:wght@400;500;600;700&family=JetBrains+Mono:wght@400;500;700&display=swap",
  icons: { set: "lucide" },
  // Tokyo at night: a slow blue-violet city glow, light rain after dark, neon
  // underline tabs and a blue-to-violet primary button with a soft halo.
  surfaces: {
    light: {
      app: { type: "radial", position: "top", stops: [{ color: "#f3f4fb", at: 0, alpha: 0.6 }, { color: "background", at: 60, alpha: 0 }] },
      sidebar: { type: "linear", angle: 180, stops: [{ color: "#dcdff0", alpha: 0.5 }, { color: "sidebar", alpha: 0 }] },
    },
    dark: {
      app: { type: "linear", angle: 180, stops: [{ color: "#1f2340", at: 0, alpha: 0.5 }, { color: "background", at: 55, alpha: 0 }] },
      titlebar: { type: "linear", angle: 90, stops: [{ color: "#7aa2f7", alpha: 0.08 }, { color: "sidebar", alpha: 0 }, { color: "#bb9af7", alpha: 0.08 }] },
      sidebar: { type: "linear", angle: 180, stops: [{ color: "#1d2033", alpha: 0.6 }, { color: "sidebar", alpha: 0 }] },
    },
  },
  motion: {
    style: "drift",
    speed: "very-slow",
    intensity: 0.35,
    light: { type: "radial", position: "bottom", stops: [{ color: "#f4f1fd", at: 0, alpha: 0.3 }, { color: "background", at: 100, alpha: 0 }] },
    dark: { type: "radial", position: "bottom", stops: [{ color: "#7aa2f7", at: 0, alpha: 0.12 }, { color: "#bb9af7", at: 40, alpha: 0.07 }, { color: "background", at: 100, alpha: 0 }] },
  },
  effect: { name: "rain", density: "low", speed: "very-slow", color: "#7dcfff", opacity: 0.07, covers: ["app"], modes: ["dark"] },
  components: {
    buttons: {
      shape: "rounded",
      fill: { primary: { angle: 110, stops: [{ light: "#2e7de9", dark: "#7aa2f7" }, { light: "#7847bd", dark: "#bb9af7" }] } },
      glow: { color: "primary", blur: 14, opacity: 0.28 },
      motion: "lift",
    },
    inputs: { shape: "rounded", border: "solid" },
    tabs: { selection: "neon-underline" },
    badges: { shape: "pill", style: "soft" },
    cards: { border: "accent-hairline", glow: 0.04, header: "plain" },
    selection: { style: "glow" },
    focus: { style: "glow", color: "primary" },
  },
  light: {
    background: "#e1e2e7", foreground: "#3760bf", card: "#ffffff", "card-foreground": "#3760bf",
    popover: "#ffffff", "popover-foreground": "#3760bf", primary: "#2e7de9", "primary-foreground": "#ffffff",
    secondary: "#d0d5e3", "secondary-foreground": "#2f58af", muted: "#d6dae4", "muted-foreground": "#6172b0",
    accent: "#c4c8da", "accent-foreground": "#3760bf", destructive: "#f52a65", "destructive-foreground": "#ffffff",
    border: "#c4c8da", input: "#d0d5e3", ring: "#2e7de9",
    success: "#587539", "success-foreground": "#ffffff", warning: "#8c6c3e", "warning-foreground": "#ffffff",
    info: "#07879d", "info-foreground": "#ffffff",
    sidebar: "#d5d6db", "sidebar-foreground": "#2f58af", "sidebar-primary": "#2e7de9", "sidebar-primary-foreground": "#ffffff",
    "sidebar-accent": "#c4c8da", "sidebar-accent-foreground": "#3760bf", "sidebar-border": "#bcc4d6", "sidebar-ring": "#2e7de9",
  },
  dark: {
    background: "#1a1b26", foreground: "#c0caf5", card: "#1f2335", "card-foreground": "#c0caf5",
    popover: "#1f2335", "popover-foreground": "#c0caf5", primary: "#7aa2f7", "primary-foreground": "#1a1b26",
    secondary: "#292e42", "secondary-foreground": "#c0caf5", muted: "#24283b", "muted-foreground": "#8088b8",
    accent: "#2f334d", "accent-foreground": "#c0caf5", destructive: "#f7768e", "destructive-foreground": "#1a1b26",
    border: "#2a2e42", input: "#2a2e42", ring: "#7aa2f7",
    success: "#9ece6a", "success-foreground": "#1a1b26", warning: "#e0af68", "warning-foreground": "#1a1b26",
    info: "#7dcfff", "info-foreground": "#1a1b26",
    sidebar: "#16161e", "sidebar-foreground": "#c0caf5", "sidebar-primary": "#7aa2f7", "sidebar-primary-foreground": "#1a1b26",
    "sidebar-accent": "#2f334d", "sidebar-accent-foreground": "#c0caf5", "sidebar-border": "#2a2e42", "sidebar-ring": "#7aa2f7",
  },
};

export const polar: Theme = {
  id: "polar", name: "Polar", group: "editor",
  author: "Inspired by Nord", description: "An arctic, frost-blue palette. Calm and low-contrast.",
  radius: "0.375rem",
  fonts: { sans: '"Inter", system-ui, sans-serif', mono: '"JetBrains Mono", ui-monospace, monospace' },
  fontImport: "https://fonts.googleapis.com/css2?family=Inter:wght@400;500;600;700&family=JetBrains+Mono:wght@400;500;700&display=swap",
  icons: { set: "tabler" },
  // The arctic: frost-white sheen by day; by night a faint aurora drifting
  // over the polar sky with a few stars. Calm, quiet controls.
  surfaces: {
    light: {
      app: { type: "linear", angle: 180, stops: [{ color: "#ffffff", at: 0, alpha: 0.55 }, { color: "background", at: 50, alpha: 0 }, { color: "#dce4ee", at: 100, alpha: 0.4 }] },
      sidebar: { type: "linear", angle: 180, stops: [{ color: "#f2f5f9", alpha: 0.5 }, { color: "sidebar", alpha: 0 }] },
    },
    dark: {
      app: { type: "linear", angle: 180, stops: [{ color: "#3b4a5c", at: 0, alpha: 0.35 }, { color: "background", at: 60, alpha: 0 }] },
      sidebar: { type: "linear", angle: 180, stops: [{ color: "#2e3646", alpha: 0.5 }, { color: "sidebar", alpha: 0 }] },
    },
  },
  motion: {
    style: "drift",
    speed: "very-slow",
    intensity: 0.3,
    dark: {
      type: "radial",
      position: "top",
      stops: [{ color: "#a3be8c", at: 0, alpha: 0.08 }, { color: "#88c0d0", at: 30, alpha: 0.07 }, { color: "#b48ead", at: 60, alpha: 0.05 }, { color: "background", at: 100, alpha: 0 }],
    },
  },
  effect: { name: "stars", density: "low", speed: "very-slow", color: "#d8dee9", opacity: 0.12, covers: ["app"], modes: ["dark"] },
  components: {
    buttons: { shape: "rounded", motion: "none" },
    inputs: { shape: "rounded", border: "solid" },
    tabs: { selection: "underline" },
    badges: { shape: "pill", style: "soft" },
    cards: { border: "solid", header: "plain" },
    selection: { style: "left-bar" },
    focus: { style: "ring", color: "primary" },
  },
  light: {
    background: "#eceff4", foreground: "#2e3440", card: "#ffffff", "card-foreground": "#2e3440",
    popover: "#ffffff", "popover-foreground": "#2e3440", primary: "#5e81ac", "primary-foreground": "#ffffff",
    secondary: "#e5e9f0", "secondary-foreground": "#2e3440", muted: "#e5e9f0", "muted-foreground": "#4c566a",
    accent: "#d8dee9", "accent-foreground": "#2e3440", destructive: "#bf616a", "destructive-foreground": "#ffffff",
    border: "#cad7e2", input: "#e5e9f0", ring: "#5e81ac",
    success: "#4f7942", "success-foreground": "#ffffff", warning: "#97772f", "warning-foreground": "#ffffff",
    info: "#5e81ac", "info-foreground": "#ffffff",
    sidebar: "#e5e9f0", "sidebar-foreground": "#2e3440", "sidebar-primary": "#5e81ac", "sidebar-primary-foreground": "#ffffff",
    "sidebar-accent": "#d8dee9", "sidebar-accent-foreground": "#2e3440", "sidebar-border": "#cad7e2", "sidebar-ring": "#5e81ac",
  },
  dark: {
    background: "#2e3440", foreground: "#eceff4", card: "#3b4252", "card-foreground": "#eceff4",
    popover: "#3b4252", "popover-foreground": "#eceff4", primary: "#88c0d0", "primary-foreground": "#2e3440",
    secondary: "#434c5e", "secondary-foreground": "#eceff4", muted: "#3b4252", "muted-foreground": "#9aa3b5",
    accent: "#434c5e", "accent-foreground": "#eceff4", destructive: "#bf616a", "destructive-foreground": "#2e3440",
    border: "#434c5e", input: "#434c5e", ring: "#88c0d0",
    success: "#a3be8c", "success-foreground": "#2e3440", warning: "#ebcb8b", "warning-foreground": "#2e3440",
    info: "#81a1c1", "info-foreground": "#2e3440",
    sidebar: "#292e39", "sidebar-foreground": "#eceff4", "sidebar-primary": "#88c0d0", "sidebar-primary-foreground": "#2e3440",
    "sidebar-accent": "#434c5e", "sidebar-accent-foreground": "#eceff4", "sidebar-border": "#434c5e", "sidebar-ring": "#88c0d0",
  },
};

export const macchiato: Theme = {
  id: "macchiato", name: "Macchiato", group: "editor",
  author: "Inspired by Catppuccin", description: "Soft pastel mauve and blue on a warm dark base.",
  radius: "0.75rem",
  shadow: "soft",
  fonts: { sans: '"Inter", system-ui, sans-serif', mono: '"JetBrains Mono", ui-monospace, monospace' },
  fontImport: "https://fonts.googleapis.com/css2?family=Inter:wght@400;500;600;700&family=JetBrains+Mono:wght@400;500;700&display=swap",
  icons: { set: "phosphor" },
  // Catppuccin: cosy pastels. Mauve into pink (lavender by day) on soft pill
  // buttons, pill tabs and selection, a warm mauve corner glow.
  surfaces: {
    light: {
      app: { type: "radial", position: "top right", stops: [{ color: "#ead7fb", at: 0, alpha: 0.5 }, { color: "background", at: 60, alpha: 0 }] },
      sidebar: { type: "linear", angle: 180, stops: [{ color: "#efe6f7", alpha: 0.5 }, { color: "sidebar", alpha: 0 }] },
    },
    dark: {
      app: { type: "radial", position: "bottom left", stops: [{ color: "#c6a0f6", at: 0, alpha: 0.09 }, { color: "background", at: 60, alpha: 0 }] },
      titlebar: { type: "linear", angle: 90, stops: [{ color: "#c6a0f6", alpha: 0.07 }, { color: "#8aadf4", alpha: 0.06 }] },
      sidebar: { type: "linear", angle: 180, stops: [{ color: "#24273a", alpha: 0.5 }, { color: "sidebar", alpha: 0 }] },
    },
  },
  components: {
    buttons: {
      shape: "pill",
      fill: { primary: { angle: 120, stops: [{ light: "#8839ef", dark: "#c6a0f6" }, { light: "#6f73e8", dark: "#f5bde6" }] } },
      motion: "lift",
    },
    inputs: { shape: "rounded", border: "solid" },
    tabs: { selection: "pill" },
    badges: { shape: "pill", style: "soft" },
    cards: { border: "accent-hairline", header: "plain" },
    selection: { style: "pill" },
    focus: { style: "glow", color: "primary" },
  },
  light: {
    background: "#eff1f5", foreground: "#4c4f69", card: "#ffffff", "card-foreground": "#4c4f69",
    popover: "#ffffff", "popover-foreground": "#4c4f69", primary: "#8839ef", "primary-foreground": "#ffffff",
    secondary: "#dce0e8", "secondary-foreground": "#4c4f69", muted: "#e6e9ef", "muted-foreground": "#6c6f85",
    accent: "#dce0e8", "accent-foreground": "#4c4f69", destructive: "#d20f39", "destructive-foreground": "#ffffff",
    border: "#ccd0da", input: "#dce0e8", ring: "#8839ef",
    success: "#40a02b", "success-foreground": "#ffffff", warning: "#df8e1d", "warning-foreground": "#1e1e2e",
    info: "#209fb5", "info-foreground": "#ffffff",
    sidebar: "#e6e9ef", "sidebar-foreground": "#4c4f69", "sidebar-primary": "#8839ef", "sidebar-primary-foreground": "#ffffff",
    "sidebar-accent": "#dce0e8", "sidebar-accent-foreground": "#4c4f69", "sidebar-border": "#ccd0da", "sidebar-ring": "#8839ef",
  },
  dark: {
    background: "#24273a", foreground: "#cad3f5", card: "#363a4f", "card-foreground": "#cad3f5",
    popover: "#363a4f", "popover-foreground": "#cad3f5", primary: "#c6a0f6", "primary-foreground": "#24273a",
    secondary: "#494d64", "secondary-foreground": "#cad3f5", muted: "#363a4f", "muted-foreground": "#a5adcb",
    accent: "#494d64", "accent-foreground": "#cad3f5", destructive: "#ed8796", "destructive-foreground": "#24273a",
    border: "#494d64", input: "#494d64", ring: "#c6a0f6",
    success: "#a6da95", "success-foreground": "#24273a", warning: "#eed49f", "warning-foreground": "#24273a",
    info: "#91d7e3", "info-foreground": "#24273a",
    sidebar: "#1e2030", "sidebar-foreground": "#cad3f5", "sidebar-primary": "#c6a0f6", "sidebar-primary-foreground": "#24273a",
    "sidebar-accent": "#494d64", "sidebar-accent-foreground": "#cad3f5", "sidebar-border": "#494d64", "sidebar-ring": "#c6a0f6",
  },
};

export const onyx: Theme = {
  id: "onyx", name: "Onyx", group: "editor",
  author: "Inspired by One Dark", description: "The classic editor dark. Muted blue, purple, and green.",
  radius: "0.375rem",
  fonts: { sans: '"Inter", system-ui, sans-serif', mono: '"Fira Code", ui-monospace, monospace' },
  fontImport: "https://fonts.googleapis.com/css2?family=Inter:wght@400;500;600;700&family=Fira+Code:wght@400;500;700&display=swap",
  icons: { set: "lucide" },
  // One Dark: the editor itself. Restrained: the side bar a shade deeper, an
  // underline on the active tab, a left bar in the tree.
  surfaces: {
    light: {
      sidebar: { type: "linear", angle: 180, stops: [{ color: "#fafafa", alpha: 0.5 }, { color: "sidebar", alpha: 0 }] },
    },
    dark: {
      app: { type: "radial", position: "top", stops: [{ color: "#2f3542", at: 0, alpha: 0.5 }, { color: "background", at: 60, alpha: 0 }] },
      sidebar: { type: "linear", angle: 180, stops: [{ color: "#252a33", alpha: 0.5 }, { color: "sidebar", alpha: 0 }] },
    },
  },
  components: {
    buttons: { shape: "rounded", motion: "none" },
    inputs: { shape: "rounded", border: "solid" },
    tabs: { selection: "underline" },
    badges: { shape: "rounded", style: "soft" },
    cards: { border: "solid", header: "plain" },
    selection: { style: "left-bar" },
  },
  light: {
    background: "#fafafa", foreground: "#383a42", card: "#ffffff", "card-foreground": "#383a42",
    popover: "#ffffff", "popover-foreground": "#383a42", primary: "#4078f2", "primary-foreground": "#ffffff",
    secondary: "#eaeaeb", "secondary-foreground": "#383a42", muted: "#f0f0f1", "muted-foreground": "#696c77",
    accent: "#e5e5e6", "accent-foreground": "#383a42", destructive: "#e45649", "destructive-foreground": "#ffffff",
    border: "#e1e1e2", input: "#eaeaeb", ring: "#4078f2",
    success: "#50a14f", "success-foreground": "#ffffff", warning: "#986801", "warning-foreground": "#ffffff",
    info: "#0184bc", "info-foreground": "#ffffff",
    sidebar: "#f0f0f1", "sidebar-foreground": "#383a42", "sidebar-primary": "#4078f2", "sidebar-primary-foreground": "#ffffff",
    "sidebar-accent": "#e5e5e6", "sidebar-accent-foreground": "#383a42", "sidebar-border": "#dcdcdd", "sidebar-ring": "#4078f2",
  },
  dark: {
    background: "#282c34", foreground: "#abb2bf", card: "#2c313c", "card-foreground": "#abb2bf",
    popover: "#2c313c", "popover-foreground": "#abb2bf", primary: "#61afef", "primary-foreground": "#282c34",
    secondary: "#3a3f4b", "secondary-foreground": "#abb2bf", muted: "#21252b", "muted-foreground": "#7f848e",
    accent: "#3a3f4b", "accent-foreground": "#abb2bf", destructive: "#e06c75", "destructive-foreground": "#282c34",
    border: "#3a3f4b", input: "#21252b", ring: "#61afef",
    success: "#98c379", "success-foreground": "#282c34", warning: "#e5c07b", "warning-foreground": "#282c34",
    info: "#56b6c2", "info-foreground": "#282c34",
    sidebar: "#21252b", "sidebar-foreground": "#abb2bf", "sidebar-primary": "#61afef", "sidebar-primary-foreground": "#282c34",
    "sidebar-accent": "#3a3f4b", "sidebar-accent-foreground": "#abb2bf", "sidebar-border": "#3a3f4b", "sidebar-ring": "#61afef",
  },
};

export const retrobox: Theme = {
  id: "retrobox", name: "Retrobox", group: "editor",
  author: "Inspired by Gruvbox", description: "Warm retro earth tones. Amber, olive, and rust.",
  radius: "0.25rem",
  shadow: "flat",
  fonts: { sans: '"Public Sans", system-ui, sans-serif', mono: '"JetBrains Mono", ui-monospace, monospace', display: '"JetBrains Mono", ui-monospace, monospace' },
  fontImport: "https://fonts.googleapis.com/css2?family=Public+Sans:wght@400;500;600;700&family=JetBrains+Mono:wght@400;500;700&display=swap",
  icons: { set: "tabler" },
  // Retro groove: a warm vignette, faint CRT scanlines after dark, square
  // keys, amber block tabs, double-ruled cards with caps mono headings.
  surfaces: {
    light: {
      app: { type: "radial", position: "center", stops: [{ color: "background", at: 40, alpha: 0 }, { color: "#ebdbb2", at: 100, alpha: 0.55 }] },
    },
    dark: {
      app: { type: "radial", position: "center", stops: [{ color: "background", at: 40, alpha: 0 }, { color: "#1d2021", at: 100, alpha: 0.6 }] },
      titlebar: { type: "linear", angle: 180, stops: [{ color: "#3c3836", alpha: 0.4 }, { color: "sidebar", alpha: 0 }] },
    },
  },
  effect: { name: "scanlines", speed: "very-slow", color: "#d79921", opacity: 0.05, covers: ["app"], modes: ["dark"] },
  components: {
    buttons: { shape: "sharp", border: "solid", motion: "none" },
    inputs: { shape: "sharp", border: "solid" },
    tabs: { selection: "underline" },
    badges: { shape: "sharp", style: "solid" },
    cards: { border: "double", header: "caps" },
    selection: { style: "left-bar" },
    scrollbars: { style: "accent" },
  },
  light: {
    background: "#fbf1c7", foreground: "#3c3836", card: "#f9f5d7", "card-foreground": "#3c3836",
    popover: "#f9f5d7", "popover-foreground": "#3c3836", primary: "#b57614", "primary-foreground": "#fbf1c7",
    secondary: "#ebdbb2", "secondary-foreground": "#3c3836", muted: "#ebdbb2", "muted-foreground": "#7c6f64",
    accent: "#d5c4a1", "accent-foreground": "#3c3836", destructive: "#9d0006", "destructive-foreground": "#fbf1c7",
    border: "#d5c4a1", input: "#ebdbb2", ring: "#b57614",
    success: "#79740e", "success-foreground": "#fbf1c7", warning: "#b57614", "warning-foreground": "#fbf1c7",
    info: "#076678", "info-foreground": "#fbf1c7",
    sidebar: "#ebdbb2", "sidebar-foreground": "#3c3836", "sidebar-primary": "#b57614", "sidebar-primary-foreground": "#fbf1c7",
    "sidebar-accent": "#d5c4a1", "sidebar-accent-foreground": "#3c3836", "sidebar-border": "#d5c4a1", "sidebar-ring": "#b57614",
  },
  dark: {
    background: "#282828", foreground: "#ebdbb2", card: "#32302f", "card-foreground": "#ebdbb2",
    popover: "#32302f", "popover-foreground": "#ebdbb2", primary: "#d79921", "primary-foreground": "#282828",
    secondary: "#3c3836", "secondary-foreground": "#ebdbb2", muted: "#32302f", "muted-foreground": "#a89984",
    accent: "#504945", "accent-foreground": "#ebdbb2", destructive: "#fb4934", "destructive-foreground": "#282828",
    border: "#504945", input: "#3c3836", ring: "#d79921",
    success: "#b8bb26", "success-foreground": "#282828", warning: "#fabd2f", "warning-foreground": "#282828",
    info: "#83a598", "info-foreground": "#282828",
    sidebar: "#1d2021", "sidebar-foreground": "#ebdbb2", "sidebar-primary": "#d79921", "sidebar-primary-foreground": "#282828",
    "sidebar-accent": "#504945", "sidebar-accent-foreground": "#ebdbb2", "sidebar-border": "#504945", "sidebar-ring": "#d79921",
  },
};

export const solar: Theme = {
  id: "solar", name: "Solar", group: "editor",
  author: "Inspired by Solarized", description: "The precision-tuned solar palette. Teal, blue, and base tones.",
  radius: "0.375rem",
  fonts: { sans: '"Source Sans 3", system-ui, sans-serif', mono: '"Source Code Pro", ui-monospace, monospace' },
  fontImport: "https://fonts.googleapis.com/css2?family=Source+Sans+3:wght@400;500;600;700&family=Source+Code+Pro:wght@400;500;700&display=swap",
  icons: { set: "lucide" },
  // Solarized: low glare. Paper that deepens toward the base by day, a teal
  // depth by night, cyan for the hairlines. Quiet controls, no motion.
  surfaces: {
    light: {
      app: { type: "linear", angle: 180, stops: [{ color: "background", at: 0, alpha: 0 }, { color: "#eee8d5", at: 100, alpha: 0.6 }] },
      sidebar: { type: "linear", angle: 180, stops: [{ color: "#f5efdc", alpha: 0.5 }, { color: "sidebar", alpha: 0 }] },
    },
    dark: {
      app: { type: "radial", position: "top left", stops: [{ color: "#073642", at: 0, alpha: 0.6 }, { color: "background", at: 60, alpha: 0 }] },
    },
  },
  components: {
    accent: "info",
    buttons: { shape: "rounded", motion: "none" },
    inputs: { shape: "rounded", border: "solid" },
    tabs: { selection: "underline" },
    badges: { shape: "rounded", style: "outline" },
    cards: { border: "solid", header: "plain" },
    selection: { style: "left-bar" },
    focus: { style: "ring", color: "primary" },
  },
  light: {
    background: "#fdf6e3", foreground: "#586e75", card: "#fdf6e3", "card-foreground": "#586e75",
    popover: "#fdf6e3", "popover-foreground": "#586e75", primary: "#268bd2", "primary-foreground": "#fdf6e3",
    secondary: "#eee8d5", "secondary-foreground": "#4f646b", muted: "#eee8d5", "muted-foreground": "#6f7f80",
    accent: "#e6dfc4", "accent-foreground": "#586e75", destructive: "#dc322f", "destructive-foreground": "#fdf6e3",
    border: "#e0d8b8", input: "#eee8d5", ring: "#268bd2",
    success: "#859900", "success-foreground": "#002b36", warning: "#b58900", "warning-foreground": "#002b36",
    info: "#2aa198", "info-foreground": "#002b36",
    sidebar: "#eee8d5", "sidebar-foreground": "#4f646b", "sidebar-primary": "#268bd2", "sidebar-primary-foreground": "#fdf6e3",
    "sidebar-accent": "#e6dfc4", "sidebar-accent-foreground": "#586e75", "sidebar-border": "#dcd5b0", "sidebar-ring": "#268bd2",
  },
  dark: {
    background: "#002b36", foreground: "#839496", card: "#073642", "card-foreground": "#93a1a1",
    popover: "#073642", "popover-foreground": "#93a1a1", primary: "#268bd2", "primary-foreground": "#002b36",
    secondary: "#002b36", "secondary-foreground": "#93a1a1", muted: "#073642", "muted-foreground": "#6c8289",
    accent: "#0a4b5a", "accent-foreground": "#93a1a1", destructive: "#dc322f", "destructive-foreground": "#002b36",
    border: "#0a4b5a", input: "#0a4b5a", ring: "#268bd2",
    success: "#859900", "success-foreground": "#002b36", warning: "#b58900", "warning-foreground": "#002b36",
    info: "#2aa198", "info-foreground": "#002b36",
    sidebar: "#00212b", "sidebar-foreground": "#93a1a1", "sidebar-primary": "#268bd2", "sidebar-primary-foreground": "#002b36",
    "sidebar-accent": "#0a4b5a", "sidebar-accent-foreground": "#93a1a1", "sidebar-border": "#0a4b5a", "sidebar-ring": "#268bd2",
  },
};
