// Central keyboard-shortcut registry + a tiny event bus.
//
// A single capture-phase keydown listener (installed in App) matches an event
// to a command id and broadcasts it; App and BrowserPane each subscribe and
// handle the ids they own. "mod" = Cmd on macOS, Ctrl elsewhere.
//
// Limitation: a native webview (the browser / an app) that has keyboard focus
// receives keystrokes at the OS layer, so these DOM shortcuts don't fire while
// you're typing inside the in-app browser. Full coverage there needs native
// menu accelerators (a follow-up).

export type Mod = "mod" | "shift" | "alt";

export type ShortcutDef = {
  id: string;
  group: string;
  label: string;
  mods: Mod[];
  // The matched key. Compared case-insensitively against KeyboardEvent.key,
  // with a few aliases (see matchShortcut).
  key: string;
  keyLabel?: string; // display override (e.g. "=" shown as "+")
};

export const IS_MAC =
  typeof navigator !== "undefined" && /Mac|iPhone|iPad/i.test(navigator.userAgent || navigator.platform || "");

export const IS_WINDOWS =
  typeof navigator !== "undefined" && /Win/i.test(navigator.userAgent || navigator.platform || "");

export const SHORTCUTS: ShortcutDef[] = [
  // General
  { id: "command-palette", group: "General", label: "Command palette", mods: ["mod", "shift"], key: "p" },
  { id: "toggle-assistant", group: "General", label: "Switch Assistant / Workspace", mods: ["mod", "shift"], key: "j" },
  // Panels
  { id: "toggle-left", group: "Panels", label: "Toggle left sidebar", mods: ["mod"], key: "b" },
  { id: "toggle-terminal", group: "Panels", label: "Toggle terminal", mods: ["mod"], key: "j" },
  { id: "open-code", group: "Panels", label: "Toggle Code", mods: ["mod", "alt"], key: "1" },
  { id: "open-browser", group: "Panels", label: "Toggle Browser", mods: ["mod", "alt"], key: "2" },
  { id: "open-agent", group: "Panels", label: "Toggle Even Agents", mods: ["mod", "alt"], key: "3" },
  // Panes
  { id: "split-lr", group: "Panes", label: "Split left / right", mods: ["mod"], key: "d" },
  { id: "split-tb", group: "Panes", label: "Split top / bottom", mods: ["mod", "shift"], key: "d" },
  { id: "split-worktree", group: "Panes", label: "Split into new worktree", mods: ["mod", "alt"], key: "d" },
  { id: "close-pane", group: "Panes", label: "Close focused pane", mods: ["mod", "shift"], key: "w" },
  { id: "collapse-pane", group: "Panes", label: "Collapse / expand focused pane", mods: ["mod"], key: "e" },
  // Zoom
  { id: "zoom-in", group: "Zoom", label: "Zoom in", mods: ["mod"], key: "=", keyLabel: "+" },
  { id: "zoom-out", group: "Zoom", label: "Zoom out", mods: ["mod"], key: "-" },
  { id: "zoom-reset", group: "Zoom", label: "Reset zoom", mods: ["mod"], key: "0" },
  // Browser (work when the browser pane is open; not while a webview is focused)
  { id: "browser-new-tab", group: "Browser", label: "New tab", mods: ["mod"], key: "t" },
  { id: "browser-close-tab", group: "Browser", label: "Close tab", mods: ["mod"], key: "w" },
  { id: "browser-next-tab", group: "Browser", label: "Next tab", mods: ["mod", "shift"], key: "]" },
  { id: "browser-prev-tab", group: "Browser", label: "Previous tab", mods: ["mod", "shift"], key: "[" },
  { id: "browser-back", group: "Browser", label: "Back", mods: ["mod"], key: "[" },
  { id: "browser-forward", group: "Browser", label: "Forward", mods: ["mod"], key: "]" },
  { id: "browser-reload", group: "Browser", label: "Reload page", mods: ["mod"], key: "r" },
  { id: "browser-hard-reload", group: "Browser", label: "Hard reload (skip the cache)", mods: ["mod", "shift"], key: "r" },
  { id: "browser-fullscreen", group: "Browser", label: "Toggle browser fullscreen", mods: ["mod", "shift"], key: "f" },
  // Apps
  { id: "add-app", group: "Apps", label: "Add app", mods: ["mod", "shift"], key: "a" },
  // Agents (MCPs + skills)
  { id: "add-mcp", group: "Agents", label: "Add MCP server", mods: ["mod", "shift"], key: "m" },
  { id: "add-skill", group: "Agents", label: "Add skill", mods: ["mod", "shift"], key: "k" },
  // Layouts
  { id: "layout-save", group: "Layouts", label: "Save current layout", mods: ["mod"], key: "s" },
  { id: "layout-1", group: "Layouts", label: "Switch to layout 1", mods: ["mod"], key: "1" },
  { id: "layout-2", group: "Layouts", label: "Switch to layout 2", mods: ["mod"], key: "2" },
  { id: "layout-3", group: "Layouts", label: "Switch to layout 3", mods: ["mod"], key: "3" },
  { id: "layout-4", group: "Layouts", label: "Switch to layout 4", mods: ["mod"], key: "4" },
  // Help
  { id: "shortcuts-help", group: "Help", label: "Keyboard shortcuts", mods: ["mod"], key: "/" },
];

const ALIASES: Record<string, string[]> = {
  "=": ["=", "+"],
  "-": ["-", "_"],
};

export function matchShortcut(e: KeyboardEvent): string | null {
  // Mac uses Cmd as the modifier (so the terminal keeps its Ctrl readline keys:
  // Ctrl+D EOF, Ctrl+R search, Ctrl+W delete-word, ...); other platforms use Ctrl.
  const mod = IS_MAC ? e.metaKey : e.ctrlKey;
  for (const s of SHORTCUTS) {
    if (s.mods.includes("mod") !== mod) continue;
    if (s.mods.includes("shift") !== e.shiftKey) continue;
    if (s.mods.includes("alt") !== e.altKey) continue;
    const want = ALIASES[s.key] ?? [s.key];
    if (want.includes(e.key.toLowerCase())) return s.id;
  }
  return null;
}

/** Shortcuts grouped by their `group` (order = first appearance), optionally
 *  excluding some ids. Used by the command palette; a pure function so it can be
 *  unit-tested without rendering. */
export function groupedShortcuts(exclude: string[] = []): [string, ShortcutDef[]][] {
  const skip = new Set(exclude);
  const m = new Map<string, ShortcutDef[]>();
  for (const s of SHORTCUTS) {
    if (skip.has(s.id)) continue;
    const arr = m.get(s.group);
    if (arr) arr.push(s);
    else m.set(s.group, [s]);
  }
  return [...m.entries()];
}

export function comboLabel(s: ShortcutDef): string {
  const parts: string[] = [];
  for (const m of s.mods) {
    if (m === "mod") parts.push(IS_MAC ? "⌘" : "Ctrl");
    else if (m === "shift") parts.push(IS_MAC ? "⇧" : "Shift");
    else if (m === "alt") parts.push(IS_MAC ? "⌥" : "Alt");
  }
  parts.push((s.keyLabel ?? s.key).toUpperCase());
  return parts.join(IS_MAC ? "" : "+");
}

type Handler = (id: string) => void;
const handlers = new Set<Handler>();

export function onShortcut(h: Handler): () => void {
  handlers.add(h);
  return () => handlers.delete(h);
}

export function emitShortcut(id: string): void {
  for (const h of handlers) h(id);
}
