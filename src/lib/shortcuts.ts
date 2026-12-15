// Every command Even has, the keys that run them, and a tiny event bus.
//
// Each command has an id, a default key (or none) and, when the user picked
// another one, the user's key. A key press becomes an id, the id is broadcast,
// and whoever owns it (App, BrowserPane, SettingsMenu...) acts on it.
// "mod" = Cmd on macOS, Ctrl elsewhere.
//
// On macOS and Windows the keys are native menu accelerators (menu.rs), so they
// also fire while a web page has the focus; menuKeys() is what the menu is told.
// On Linux a DOM listener matches them (matchShortcut).

import { useSyncExternalStore } from "react";
import { commandName, count } from "@/lib/usage";

export type Mod = "mod" | "ctrl" | "alt" | "shift";
export type Binding = { mods: Mod[]; key: string };

export type ShortcutDef = {
  id: string;
  group: string;
  label: string;
  /** The default key: lower case KeyboardEvent.key as typed without Shift, or
   *  "" for none. */
  mods: Mod[];
  key: string;
  keyLabel?: string; // display override (e.g. "=" shown as "+")
  /** Another default off macOS, where the key is taken (a terminal's Ctrl+N). */
  other?: Binding;
};

export const IS_MAC =
  typeof navigator !== "undefined" && /Mac|iPhone|iPad/i.test(navigator.userAgent || navigator.platform || "");

export const IS_WINDOWS =
  typeof navigator !== "undefined" && /Win/i.test(navigator.userAgent || navigator.platform || "");

const NONE = { mods: [] as Mod[], key: "" };
const cmd = (id: string, group: string, label: string, b: Binding = NONE, more: Partial<ShortcutDef> = {}): ShortcutDef => ({
  id,
  group,
  label,
  ...b,
  ...more,
});
const k = (key: string, ...mods: Mod[]): Binding => ({ mods: ["mod", ...mods], key });

export const SHORTCUTS: ShortcutDef[] = [
  cmd("command-palette", "General", "Command palette", k("p", "shift")),
  cmd("toggle-assistant", "General", "Switch Assistant / Workspace", k("j", "shift")),
  cmd("detach-assistant", "General", "Assistant in its own window, and back"),
  cmd("theme-mode", "General", "Switch light / dark"),
  cmd("gate-deny", "General", "Deny the approval on screen"),
  cmd("check-updates", "General", "Check for updates"),

  cmd("ea-focus", "Assistant", "Go to the message box", k("i", "alt")),
  cmd("ea-new-chat", "Assistant", "New chat", k("n"), { other: k("n", "shift") }),
  cmd("ea-next-chat", "Assistant", "Next chat", k("arrowdown", "alt")),
  cmd("ea-prev-chat", "Assistant", "Previous chat", k("arrowup", "alt")),
  cmd("ea-stop", "Assistant", "Stop the reply", k(".")),
  cmd("ea-attach", "Assistant", "Attach files", k("u", "alt")),
  cmd("ea-model", "Assistant", "Choose the agent and model", k("m", "alt")),
  cmd("ea-next-model", "Assistant", "Next model", k("]", "alt")),
  cmd("ea-prev-model", "Assistant", "Previous model", k("[", "alt")),
  cmd("ea-compact", "Assistant", "Compact the chat"),
  cmd("ea-stage", "Assistant", "Open / close the stage", k("s", "alt")),
  cmd("ea-sidebar", "Assistant", "Open / close the side bar", k("b", "alt")),
  cmd("ea-chats", "Assistant", "Chats", k("6", "alt")),
  cmd("ea-routines", "Assistant", "Routines", k("7", "alt")),
  cmd("ea-missions", "Assistant", "Missions", k("8", "alt")),
  cmd("ea-companies", "Assistant", "Companies", k("9", "alt")),
  cmd("ea-memory", "Assistant", "Memory in the side bar", k("0", "alt")),
  cmd("ea-bypass", "Assistant", "Turn bypass mode on / off"),

  cmd("show-settings", "Settings", "All settings", k(",")),
  cmd("show-vault", "Settings", "Vault", k("v", "alt")),
  cmd("show-passkeys", "Settings", "Passkeys"),
  cmd("show-coding-agents", "Settings", "Coding agents", k("a", "alt")),
  cmd("show-themes", "Settings", "Themes"),
  cmd("show-account", "Settings", "Account, plans and organization"),
  cmd("show-sync", "Settings", "Settings sync"),
  cmd("show-phone", "Settings", "Phone approvals"),
  cmd("show-telegram", "Settings", "Telegram"),
  cmd("show-audit", "Settings", "Activity log"),
  cmd("show-usage", "Settings", "Usage: cost, tokens and limits"),
  cmd("show-scoreboard", "Settings", "Scoreboard"),
  cmd("show-feedback", "Settings", "Send feedback"),
  cmd("show-tour", "Settings", "Take the tour"),

  cmd("toggle-left", "Panels", "Toggle left sidebar", k("b")),
  cmd("toggle-terminal", "Panels", "Toggle terminal", k("j")),
  cmd("open-code", "Panels", "Toggle Code", k("1", "alt")),
  cmd("open-browser", "Panels", "Toggle Browser", k("2", "alt")),
  cmd("open-agent", "Panels", "Toggle Even agents", k("3", "alt")),
  cmd("open-memory", "Panels", "Toggle Memory", k("4", "alt")),
  cmd("open-computer", "Panels", "Toggle Computers", k("5", "alt")),

  cmd("split-lr", "Panes", "Split left / right", k("d")),
  cmd("split-tb", "Panes", "Split top / bottom", k("d", "shift")),
  cmd("split-worktree", "Panes", "Split into new worktree", k("d", "alt")),
  cmd("pane-next", "Panes", "Go to the next pane", k("arrowright", "alt")),
  cmd("pane-prev", "Panes", "Go to the previous pane", k("arrowleft", "alt")),
  cmd("pane-new-tab", "Panes", "New terminal tab in this pane", k("t", "shift")),
  cmd("pane-next-tab", "Panes", "Next terminal tab"),
  cmd("pane-prev-tab", "Panes", "Previous terminal tab"),
  cmd("pane-close-tab", "Panes", "Close this terminal tab"),
  cmd("collapse-pane", "Panes", "Collapse / expand focused pane", k("e")),
  cmd("close-pane", "Panes", "Close focused pane", k("w", "shift")),
  cmd("manage-worktrees", "Panes", "Worktrees"),

  cmd("zoom-in", "Zoom", "Zoom in", k("="), { keyLabel: "+" }),
  cmd("zoom-out", "Zoom", "Zoom out", k("-")),
  cmd("zoom-reset", "Zoom", "Reset zoom", k("0")),

  // These act when a browser is on screen.
  cmd("browser-address", "Browser", "Go to the address bar", k("l"), { other: { mods: [], key: "f6" } }),
  cmd("browser-new-tab", "Browser", "New tab", k("t")),
  cmd("browser-close-tab", "Browser", "Close tab", k("w")),
  cmd("browser-next-tab", "Browser", "Next tab", k("]", "shift")),
  cmd("browser-prev-tab", "Browser", "Previous tab", k("[", "shift")),
  cmd("browser-back", "Browser", "Back", k("[")),
  cmd("browser-forward", "Browser", "Forward", k("]")),
  cmd("browser-reload", "Browser", "Reload page", k("r")),
  cmd("browser-hard-reload", "Browser", "Hard reload (skip the cache)", k("r", "shift")),
  cmd("browser-bookmark", "Browser", "Bookmark this page", k("b", "shift")),
  cmd("browser-bookmarks", "Browser", "Show bookmarks"),
  cmd("browser-history", "Browser", "Show history", k("y", "alt")),
  cmd("browser-downloads", "Browser", "Show downloads"),
  cmd("browser-split", "Browser", "Open / close the second browser", k("\\", "alt")),
  cmd("browser-fullscreen", "Browser", "Toggle browser fullscreen", k("f", "shift")),
  cmd("browser-external", "Browser", "Open the page in the system browser"),
  cmd("browser-pip", "Browser", "Detach the playing video"),

  cmd("launch-agent", "Agents", "Start a coding agent", k("g", "alt")),
  cmd("add-mcp", "Agents", "Add MCP server", k("m", "shift")),
  cmd("add-skill", "Agents", "Add skill", k("k", "shift")),
  cmd("add-app", "Agents", "Add app", k("a", "shift")),

  // The label the section has in the left sidebar follows the colon.
  ...["Pinned", "Files", "Changes", "Sessions", "Agents", "Apps", "MCPs", "Skills", "To-do", "Connect", "Integrations", "Stacks", "Computers", "LLMs"].map(
    // Ids keep the names these had first: people's own keys are saved under them.
    (s) => cmd(`section:${s}`, s === "Integrations" ? "Settings" : "Sidebar", `Show ${s === "Agents" ? "Even agents" : s}`),
  ),

  cmd("layout-save", "Layouts", "Save current layout", k("s")),
  ...[1, 2, 3, 4, 5, 6, 7, 8, 9].map((n) => cmd(`layout-${n}`, "Layouts", `Switch to layout ${n}`, k(String(n)))),

  cmd("shortcuts-help", "Help", "Keyboard shortcuts", k("/")),
];

const BY_ID = new Map(SHORTCUTS.map((s) => [s.id, s]));

/** The default key on this platform, or null. */
export function defaultBinding(s: ShortcutDef, mac = IS_MAC): Binding | null {
  if (!mac && s.other) return s.other;
  return s.key ? { mods: s.mods, key: s.key } : null;
}

// ---- the user's keys ----

/** `{ id: { mods, key, label? } | null }`; null = the user removed the key.
 *  Settings sync copies it between computers (syncCore.ts). */
export const SHORTCUT_KEYS = "even.shortcuts.v1";
/** `label`: a command of the user's own things (a model, an app) is not in
 *  SHORTCUTS, so what it was called is kept with its key. */
type Saved = Binding & { label?: string };
type Overrides = Record<string, Saved | null>;

const MODS: Mod[] = ["mod", "ctrl", "alt", "shift"];

export function parseOverrides(raw: string | null): Overrides {
  const out: Overrides = {};
  try {
    const v = JSON.parse(raw || "{}") as Record<string, unknown>;
    if (!v || typeof v !== "object" || Array.isArray(v)) return out;
    for (const [id, b] of Object.entries(v)) {
      if (b === null) out[id] = null;
      else if (b && typeof b === "object") {
        const { mods, key, label } = b as Partial<Saved>;
        if (typeof key !== "string" || !key || !Array.isArray(mods)) continue;
        const clean = { mods: MODS.filter((m) => mods.includes(m)), key: key.toLowerCase() };
        if (!isKey(clean.key)) continue;
        out[id] = typeof label === "string" ? { ...clean, label } : clean;
      }
    }
  } catch {
    /* not ours: the defaults */
  }
  return out;
}

let raw: string | null = null;
let overrides: Overrides = {};
let version = 0;
const subs = new Set<() => void>();

const readRaw = () => {
  try {
    return localStorage.getItem(SHORTCUT_KEYS);
  } catch {
    return null;
  }
};

/** Read the saved keys again (another window, or settings sync, wrote them). */
export function reloadShortcuts() {
  const now = readRaw();
  if (now === raw) return;
  raw = now;
  overrides = parseOverrides(now);
  version++;
  subs.forEach((f) => f());
}

function save(next: Overrides) {
  const text = Object.keys(next).length ? JSON.stringify(next) : null;
  // Not stored (no room): the keys still work until Even is closed.
  try {
    // "{}" and not a removal: sync leaves a missing setting alone, so the
    // other computers would keep the keys that were just reset.
    localStorage.setItem(SHORTCUT_KEYS, text ?? "{}");
  } catch {
    /* as above */
  }
  raw = text ?? "{}";
  overrides = next;
  version++;
  subs.forEach((f) => f());
}

export function subscribeShortcuts(f: () => void): () => void {
  subs.add(f);
  return () => void subs.delete(f);
}

/** Re-render when a key changes. */
export function useShortcuts(): number {
  return useSyncExternalStore(subscribeShortcuts, () => version, () => version);
}

const sameBinding = (a: Binding | null, b: Binding | null) =>
  a === b || (!!a && !!b && a.key === b.key && normMods(a.mods) === normMods(b.mods));

/** Off macOS "mod" and "ctrl" are one key. */
const normMods = (mods: Mod[], mac = IS_MAC) =>
  MODS.filter((m) => (m === "mod" && !mac ? mods.includes("mod") || mods.includes("ctrl") : m === "ctrl" && !mac ? false : mods.includes(m))).join("+");

/** The key that runs a command now, or null. */
export function bindingOf(id: string): Binding | null {
  if (id in overrides) {
    const o = overrides[id];
    // Synced from another system, where this key is free: kept, not used.
    return o && !bindingProblem(o) ? o : null;
  }
  const s = BY_ID.get(id);
  const b = s ? defaultBinding(s) : null;
  // The user gave this default to another command: it is that one's now.
  if (b && Object.entries(overrides).some(([other, o]) => other !== id && sameBinding(o, b))) return null;
  return b;
}

export const isCustom = (id: string) => id in overrides;
export const hasCustom = () => Object.keys(overrides).length > 0;

/** What already uses a key, except `id`. */
export function usedBy(b: Binding, id: string): ShortcutDef | null {
  return boundCommands().find((c) => c.def.id !== id && sameBinding(c.binding, b))?.def ?? null;
}

/** Give a command a key (null: none). Whatever had that key loses it. */
export function setBinding(def: Pick<ShortcutDef, "id" | "label">, b: Binding | null) {
  const next = { ...overrides };
  if (b) {
    const was = usedBy(b, def.id);
    if (was) {
      if (BY_ID.has(was.id)) next[was.id] = null;
      else delete next[was.id];
    }
  }
  const known = BY_ID.get(def.id);
  if (known && sameBinding(b, defaultBinding(known))) delete next[def.id];
  else if (b) next[def.id] = known ? { ...b } : { ...b, label: def.label };
  else if (known) next[def.id] = null;
  else delete next[def.id];
  save(next);
}

/** Back to the default key. Whatever the user gave that key to loses it. */
export function resetBinding(id: string) {
  const next = { ...overrides };
  delete next[id];
  const s = BY_ID.get(id);
  const b = s ? defaultBinding(s) : null;
  if (b) for (const [other, o] of Object.entries(next)) if (o && sameBinding(o, b)) delete next[other];
  save(next);
}

export const resetAllBindings = () => save({});

/** Every command that has a key, the user's own things included. */
export function boundCommands(): { def: ShortcutDef; binding: Binding }[] {
  const out: { def: ShortcutDef; binding: Binding }[] = [];
  for (const def of SHORTCUTS) {
    const binding = bindingOf(def.id);
    if (binding) out.push({ def, binding });
  }
  for (const [id, b] of Object.entries(overrides)) {
    if (b && !BY_ID.has(id) && !bindingProblem(b)) out.push({ def: cmd(id, "Yours", b.label || id), binding: b });
  }
  return out;
}

// ---- keys, as typed ----

const CODE_KEYS: Record<string, string> = {
  Minus: "-",
  Equal: "=",
  BracketLeft: "[",
  BracketRight: "]",
  Backslash: "\\",
  Semicolon: ";",
  Quote: "'",
  Backquote: "`",
  Comma: ",",
  Period: ".",
  Slash: "/",
  Space: "space",
};
const NAMED = new Set(["arrowup", "arrowdown", "arrowleft", "arrowright", "enter", "space", "tab", "backspace", "delete", "home", "end", "pageup", "pagedown", "insert"]);
const isF = (key: string) => /^f([1-9]|1\d|2[0-4])$/.test(key);
const isKey = (key: string) => /^[a-z0-9\-=[\]\\;'`,./]$/.test(key) || NAMED.has(key) || isF(key);

/** The key under the finger, whatever Shift or Alt turned it into. */
function keyFromCode(code: string | undefined): string | null {
  if (!code) return null;
  const m = /^(?:Key([A-Z])|Digit(\d))$/.exec(code);
  if (m) return (m[1] ?? m[2]).toLowerCase();
  return CODE_KEYS[code] ?? null;
}

const ALIASES: Record<string, string> = { "+": "=", _: "-", " ": "space" };

/** The names a key press can go by, the one the layout says first: on AZERTY
 *  the letter typed wins over where QWERTY has it. */
function keyNames(e: KeyboardEvent): string[] {
  const typed = e.key.toLowerCase();
  const names = [ALIASES[typed] ?? typed, keyFromCode(e.code)];
  return [...new Set(names.filter((n): n is string => !!n && isKey(n)))];
}

function eventMods(e: KeyboardEvent, mac: boolean): Mod[] {
  return MODS.filter((m) =>
    m === "mod" ? (mac ? e.metaKey : e.ctrlKey) : m === "ctrl" ? mac && e.ctrlKey : m === "alt" ? e.altKey : e.shiftKey,
  );
}

/** The user is choosing a key: the press is for that (Linux; elsewhere the
 *  native menu is paused). */
let paused = false;
export const pauseShortcuts = (on: boolean) => void (paused = on);

export function matchShortcut(e: KeyboardEvent): string | null {
  if (paused) return null;
  // The Windows / Super key is the system's.
  if (!IS_MAC && e.metaKey) return null;
  const mods = eventMods(e, IS_MAC);
  // AltGr types a character (@, [, \ on many layouts); it is not Ctrl+Alt.
  if (!IS_MAC && typeof e.getModifierState === "function" && e.getModifierState("AltGraph")) return null;
  const bound = boundCommands();
  for (const key of keyNames(e)) {
    const hit = bound.find((c) => sameBinding(c.binding, { mods, key }));
    if (hit) return hit.def.id;
  }
  return null;
}

/** A key press as a binding, or null while only modifiers are down. */
export function bindingFromEvent(e: KeyboardEvent, mac = IS_MAC): Binding | null {
  const key = keyNames(e)[0];
  return key ? { mods: eventMods(e, mac), key } : null;
}

// What the system or every text field needs. The Edit, Window and app menus
// hold them, so a command given one would never run (or copy would stop).
const RESERVED: Record<string, string> = {
  "mod|c": "copy",
  "mod|x": "cut",
  "mod|v": "paste",
  "mod|a": "select all",
  "mod|z": "undo",
  "mod+shift|z": "redo",
};
const RESERVED_MAC: Record<string, string> = {
  "mod|q": "quitting Even",
  "mod|h": "hiding Even",
  "mod+alt|h": "hiding other apps",
  "mod|m": "minimizing the window",
  "mod|tab": "switching apps",
  "mod|space": "Spotlight",
  "mod+ctrl|f": "full screen",
};
const RESERVED_OTHER: Record<string, string> = {
  "mod+shift|c": "copying in a terminal",
  "mod+shift|v": "pasting in a terminal",
  "alt|f4": "closing the window",
  "alt|tab": "switching windows",
};

/** Why a key can't be used, or "". */
export function bindingProblem(b: Binding, mac = IS_MAC): string {
  if (!isKey(b.key)) return "That key can't be used.";
  const mods = normMods(b.mods, mac);
  const id = `${mods}|${b.key}`;
  const taken = RESERVED[id] ?? (mac ? RESERVED_MAC : RESERVED_OTHER)[id];
  if (taken) return `${bindingLabel(b, undefined, mac)} is for ${taken}.`;
  if (isF(b.key)) return "";
  if (!b.mods.some((m) => m !== "shift")) return `Add ${mac ? "⌘, ⌃ or ⌥" : "Ctrl or Alt"}, or use a function key.`;
  // On a Mac, Option alone types characters and Control alone is the shell's.
  if (mac && mods === "alt" && b.key.length === 1) return "⌥ with a letter types a character. Add ⌘ or ⌃.";
  return "";
}

// ---- how a key is written ----

const KEY_LABELS: Record<string, [mac: string, other: string]> = {
  arrowup: ["↑", "Up"],
  arrowdown: ["↓", "Down"],
  arrowleft: ["←", "Left"],
  arrowright: ["→", "Right"],
  enter: ["↩", "Enter"],
  tab: ["⇥", "Tab"],
  space: ["Space", "Space"],
  backspace: ["⌫", "Backspace"],
  delete: ["⌦", "Delete"],
  home: ["Home", "Home"],
  end: ["End", "End"],
  pageup: ["Page Up", "Page Up"],
  pagedown: ["Page Down", "Page Down"],
  insert: ["Insert", "Insert"],
};

export function bindingLabel(b: Binding, keyLabel?: string, mac = IS_MAC): string {
  const parts: string[] = [];
  // Apple's order: Control, Option, Shift, Command.
  if (mac) {
    if (b.mods.includes("ctrl")) parts.push("⌃");
    if (b.mods.includes("alt")) parts.push("⌥");
    if (b.mods.includes("shift")) parts.push("⇧");
    if (b.mods.includes("mod")) parts.push("⌘");
  } else {
    if (b.mods.includes("mod") || b.mods.includes("ctrl")) parts.push("Ctrl");
    if (b.mods.includes("alt")) parts.push("Alt");
    if (b.mods.includes("shift")) parts.push("Shift");
  }
  parts.push(KEY_LABELS[b.key]?.[mac ? 0 : 1] ?? (keyLabel ?? b.key).toUpperCase());
  return parts.join(mac ? "" : "+");
}

/** The command's key as shown to the user, or "" when it has none. */
export function comboOf(id: string): string {
  const b = bindingOf(id);
  return b ? bindingLabel(b, b.key === BY_ID.get(id)?.key ? BY_ID.get(id)?.keyLabel : undefined) : "";
}

export const comboLabel = (s: Pick<ShortcutDef, "id">): string => comboOf(s.id);

/** "Toggle Browser (⌥⌘2)": a tooltip that names the key, when there is one. */
export function withCombo(label: string, id: string): string {
  const c = comboOf(id);
  return c ? `${label} (${c})` : label;
}

// ---- the native menu ----

export type MenuKey = { id: string; label: string; group: string; accel: string };

/** A binding in the menu's words ("CmdOrCtrl+Alt+Right"). */
export function accelerator(b: Binding): string {
  const mods = MODS.filter((m) => b.mods.includes(m)).map((m) => ({ mod: "CmdOrCtrl", ctrl: "Ctrl", alt: "Alt", shift: "Shift" })[m]);
  return [...new Set(mods), b.key.length === 1 ? b.key.toUpperCase() : b.key[0].toUpperCase() + b.key.slice(1)].join("+");
}

export const menuKeys = (): MenuKey[] =>
  boundCommands().map(({ def, binding }) => ({ id: def.id, label: def.label, group: def.group, accel: accelerator(binding) }));

// ---- lists ----

/** Commands grouped by their `group` (order = first appearance), optionally
 *  without some ids. */
export function groupedShortcuts(exclude: string[] = [], list: ShortcutDef[] = SHORTCUTS): [string, ShortcutDef[]][] {
  const skip = new Set(exclude);
  const m = new Map<string, ShortcutDef[]>();
  for (const s of list) {
    if (skip.has(s.id)) continue;
    const arr = m.get(s.group);
    if (arr) arr.push(s);
    else m.set(s.group, [s]);
  }
  return [...m.entries()];
}

/** Commands whose group and label have every word typed. */
export function searchCommands(list: ShortcutDef[], query: string, max = Infinity): ShortcutDef[] {
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  const out: ShortcutDef[] = [];
  for (const s of list) {
    const text = `${s.group} ${s.label}`.toLowerCase();
    if (words.every((w) => text.includes(w))) out.push(s);
    if (out.length >= max) break;
  }
  return out;
}

/** Commands only the user may run or give a key: agents that drive Even's own
 *  interface are kept off them (data-even-private). */
export const USER_ONLY: Record<string, string> = { "ea-bypass": "bypass", "gate-deny": "gate" };

// ---- the bus ----

type Handler = (id: string) => void;
const handlers = new Set<Handler>();

export function onShortcut(h: Handler): () => void {
  handlers.add(h);
  return () => handlers.delete(h);
}

export function emitShortcut(id: string): void {
  const name = commandName(id, (c) => BY_ID.has(c));
  if (name) count(`command.${name}`);
  for (const h of handlers) h(id);
}

// Last: reading the saved keys needs the tables above.
reloadShortcuts();
if (typeof window !== "undefined" && typeof window.addEventListener === "function") {
  window.addEventListener("storage", (e) => e.key === SHORTCUT_KEYS && reloadShortcuts());
}
