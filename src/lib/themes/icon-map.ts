// Maps Even's semantic icon names (the keys of the `Icons` registry in
// components/icons.tsx) to icon names in alternate icon systems, rendered via
// Iconify. The default set "hugeicons" never goes through here (it uses the
// bundled native icons). Any name a set lacks falls back to hugeicons, so
// nothing ever renders blank.
import type { IconSet } from "./types";

export const PREFIX: Record<Exclude<IconSet, "hugeicons">, string> = {
  lucide: "lucide",
  "material-symbols": "material-symbols",
  carbon: "carbon",
  phosphor: "ph",
  tabler: "tabler",
  "ant-design": "ant-design",
  fluent: "fluent",
  remix: "ri",
};

// Per semantic name, the icon name (without set prefix) in each set we map.
// Sets not listed for a name fall back to hugeicons.
type SetName = Exclude<IconSet, "hugeicons">;
type Row = Partial<Record<SetName, string>>;

export const MAP: Record<string, Row> = {
  panelLeft: { lucide: "panel-left", "material-symbols": "dock-to-right-outline", carbon: "open-panel-left", phosphor: "sidebar-simple", tabler: "layout-sidebar", "ant-design": "layout-outlined" },
  panelRight: { lucide: "panel-right", "material-symbols": "dock-to-left-outline", carbon: "open-panel-right", phosphor: "sidebar-simple", tabler: "layout-sidebar-right", "ant-design": "layout-outlined" },
  splitLR: { lucide: "columns-2", "material-symbols": "splitscreen-vertical-add-outline", carbon: "split-screen", phosphor: "columns", tabler: "layout-columns", "ant-design": "border-verticle-outlined" },
  splitTB: { lucide: "rows-2", "material-symbols": "splitscreen-add-outline", carbon: "open-panel-bottom", phosphor: "rows", tabler: "layout-rows", "ant-design": "border-horizontal-outlined" },
  splitWorktree: { lucide: "git-branch", "material-symbols": "account-tree-outline", carbon: "branch", phosphor: "git-branch", tabler: "git-branch", "ant-design": "branches-outlined" },
  fontMinus: { lucide: "minus", "material-symbols": "remove", carbon: "subtract", phosphor: "minus", tabler: "minus", "ant-design": "minus-outlined" },
  fontPlus: { lucide: "plus", "material-symbols": "add", carbon: "add", phosphor: "plus", tabler: "plus", "ant-design": "plus-outlined" },
  search: { lucide: "search", "material-symbols": "search", carbon: "search", phosphor: "magnifying-glass", tabler: "search", "ant-design": "search-outlined" },
  settings: { lucide: "settings", "material-symbols": "settings-outline", carbon: "settings", phosphor: "gear", tabler: "settings", "ant-design": "setting-outlined" },
  folder: { lucide: "folder", "material-symbols": "folder-outline", carbon: "folder", phosphor: "folder", tabler: "folder", "ant-design": "folder-outlined" },
  folderOpen: { lucide: "folder-open", "material-symbols": "folder-open-outline", carbon: "folder-open", phosphor: "folder-open", tabler: "folder-open", "ant-design": "folder-open-outlined" },
  folderAdd: { lucide: "folder-plus", "material-symbols": "create-new-folder-outline", carbon: "folder-add", phosphor: "folder-plus", tabler: "folder-plus", "ant-design": "folder-add-outlined" },
  agents: { lucide: "bot", "material-symbols": "smart-toy-outline", carbon: "bot", phosphor: "robot", tabler: "robot", "ant-design": "robot-outlined" },
  sessions: { lucide: "clock", "material-symbols": "schedule-outline", carbon: "time", phosphor: "clock", tabler: "clock", "ant-design": "clock-circle-outlined" },
  board: { lucide: "message-square", "material-symbols": "chat-outline", carbon: "chat", phosphor: "chat", tabler: "message", "ant-design": "message-outlined" },
  todo: { lucide: "list-checks", "material-symbols": "checklist", carbon: "task", phosphor: "list-checks", tabler: "checklist", "ant-design": "check-square-outlined" },
  dot: { lucide: "circle", "material-symbols": "circle", carbon: "circle-filled", phosphor: "circle", tabler: "circle-filled", "ant-design": "check-circle-filled" },
  fileCode: { lucide: "file-code", "material-symbols": "code", carbon: "code", phosphor: "file-code", tabler: "file-code", "ant-design": "file-text-outlined" },
  grip: { lucide: "grip-vertical", "material-symbols": "drag-indicator", carbon: "draggable", phosphor: "dots-six-vertical", tabler: "grip-vertical", "ant-design": "holder-outlined" },
  pin: { lucide: "pin", "material-symbols": "push-pin-outline", carbon: "pin", phosphor: "push-pin", tabler: "pin", "ant-design": "pushpin-outlined" },
  home: { lucide: "home", "material-symbols": "home-outline", carbon: "home", phosphor: "house", tabler: "home", "ant-design": "home-outlined" },
  chevron: { lucide: "chevron-right", "material-symbols": "chevron-right", carbon: "chevron-right", phosphor: "caret-right", tabler: "chevron-right", "ant-design": "right-outlined" },
  close: { lucide: "x", "material-symbols": "close", carbon: "close", phosphor: "x", tabler: "x", "ant-design": "close-outlined" },
  globe: { lucide: "globe", "material-symbols": "language", carbon: "earth", phosphor: "globe", tabler: "world", "ant-design": "global-outlined" },
  back: { lucide: "arrow-left", "material-symbols": "arrow-back", carbon: "arrow-left", phosphor: "arrow-left", tabler: "arrow-left", "ant-design": "arrow-left-outlined" },
  forward: { lucide: "arrow-right", "material-symbols": "arrow-forward", carbon: "arrow-right", phosphor: "arrow-right", tabler: "arrow-right", "ant-design": "arrow-right-outlined" },
  reload: { lucide: "rotate-cw", "material-symbols": "refresh", carbon: "renew", phosphor: "arrow-clockwise", tabler: "refresh", "ant-design": "reload-outlined" },
  maximize: { lucide: "maximize", "material-symbols": "fullscreen", carbon: "maximize", phosphor: "corners-out", tabler: "maximize", "ant-design": "fullscreen-outlined" },
  minimize: { lucide: "minimize", "material-symbols": "fullscreen-exit", carbon: "minimize", phosphor: "corners-in", tabler: "minimize", "ant-design": "fullscreen-exit-outlined" },
  external: { lucide: "arrow-up-right", "material-symbols": "north-east", carbon: "arrow-up-right", phosphor: "arrow-up-right", tabler: "arrow-up-right", "ant-design": "arrow-up-outlined" },
  openExternal: { lucide: "external-link", "material-symbols": "open-in-new", carbon: "launch", phosphor: "arrow-square-out", tabler: "external-link", "ant-design": "export-outlined" },
  apps: { lucide: "layout-grid", "material-symbols": "apps", carbon: "grid", phosphor: "squares-four", tabler: "apps", "ant-design": "appstore-outlined" },
  terminal: { lucide: "terminal", "material-symbols": "terminal", carbon: "terminal", phosphor: "terminal-window", tabler: "terminal-2", "ant-design": "code-outlined" },
  mute: { lucide: "volume-x", "material-symbols": "volume-off-outline", carbon: "volume-mute", phosphor: "speaker-x", tabler: "volume-off", "ant-design": "sound-outlined" },
  volume: { lucide: "volume-2", "material-symbols": "volume-up-outline", carbon: "volume-up", phosphor: "speaker-high", tabler: "volume", "ant-design": "sound-outlined" },
  layouts: { lucide: "layout-dashboard", "material-symbols": "dashboard-outline", carbon: "dashboard", phosphor: "squares-four", tabler: "layout-dashboard", "ant-design": "appstore-outlined" },
  keyboard: { lucide: "keyboard", "material-symbols": "keyboard-outline", carbon: "keyboard", phosphor: "keyboard", tabler: "keyboard", "ant-design": "control-outlined" },
  info: { lucide: "info", "material-symbols": "info-outline", carbon: "information", phosphor: "info", tabler: "info-circle", "ant-design": "info-circle-outlined" },
  command: { lucide: "command", "material-symbols": "keyboard-command-key", carbon: "fade", phosphor: "command", tabler: "command", "ant-design": "control-outlined" },
  trash: { lucide: "trash-2", "material-symbols": "delete-outline", carbon: "trash-can", phosphor: "trash", tabler: "trash", "ant-design": "delete-outlined" },
  eye: { lucide: "eye", "material-symbols": "visibility-outline", carbon: "view", phosphor: "eye", tabler: "eye", "ant-design": "eye-outlined" },
  eyeOff: { lucide: "eye-off", "material-symbols": "visibility-off-outline", carbon: "view-off", phosphor: "eye-slash", tabler: "eye-off", "ant-design": "eye-invisible-outlined" },
  check: { lucide: "check", "material-symbols": "check", carbon: "checkmark", phosphor: "check", tabler: "check", "ant-design": "check-outlined" },
  sun: { lucide: "sun", "material-symbols": "light-mode-outline", carbon: "sun", phosphor: "sun", tabler: "sun", "ant-design": "sun-outlined" },
  moon: { lucide: "moon", "material-symbols": "dark-mode-outline", carbon: "moon", phosphor: "moon", tabler: "moon", "ant-design": "moon-outlined" },
  system: { lucide: "monitor", "material-symbols": "computer-outline", carbon: "screen", phosphor: "desktop", tabler: "device-desktop", "ant-design": "desktop-outlined" },
  mcp: { lucide: "puzzle", "material-symbols": "extension-outline", carbon: "plug", phosphor: "puzzle-piece", tabler: "puzzle", "ant-design": "api-outlined" },
  skill: { lucide: "graduation-cap", "material-symbols": "school-outline", carbon: "education", phosphor: "graduation-cap", tabler: "school", "ant-design": "read-outlined" },
  bookmark: { lucide: "bookmark", "material-symbols": "bookmark-outline", carbon: "bookmark", phosphor: "bookmark-simple", tabler: "bookmark", "ant-design": "book-outlined" },
  bookmarkFilled: { lucide: "bookmark", "material-symbols": "bookmark", carbon: "bookmark-filled", phosphor: "bookmark-simple-fill", tabler: "bookmark-filled", "ant-design": "book-filled" },
  bookmarks: { lucide: "library-big", "material-symbols": "collections-bookmark-outline", carbon: "catalog", phosphor: "books", tabler: "books", "ant-design": "book-outlined" },
  key: { lucide: "key", "material-symbols": "key-outline", carbon: "password", phosphor: "key", tabler: "key", "ant-design": "key-outlined" },
  star: { lucide: "star", "material-symbols": "star-outline", carbon: "star", phosphor: "star", tabler: "star", "ant-design": "star-outlined" },
  download: { lucide: "download", "material-symbols": "download", carbon: "download", phosphor: "download-simple", tabler: "download", "ant-design": "download-outlined" },
  copy: { lucide: "copy", "material-symbols": "content-copy-outline", carbon: "copy", phosphor: "copy", tabler: "copy", "ant-design": "copy-outlined" },
  palette: { lucide: "palette", "material-symbols": "palette-outline", carbon: "color-palette", phosphor: "palette", tabler: "palette", "ant-design": "bg-colors-outlined" },
};

// Returns a full Iconify id (`prefix:name`) for a semantic name in the given
// set, or null when the set has no mapping (caller falls back to hugeicons).
export function iconifyId(name: string, set: IconSet): string | null {
  if (set === "hugeicons") return null;
  const n = MAP[name]?.[set as SetName];
  return n ? `${PREFIX[set as SetName]}:${n}` : null;
}
