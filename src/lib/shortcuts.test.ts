import { beforeEach, describe, it, expect, vi } from "vitest";

const stored = vi.hoisted(() => {
  const map = new Map<string, string>();
  vi.stubGlobal("localStorage", {
    getItem: (k: string) => map.get(k) ?? null,
    setItem: (k: string, v: string) => void map.set(k, v),
    removeItem: (k: string) => void map.delete(k),
  });
  return map;
});

import {
  accelerator,
  bindingFromEvent,
  bindingLabel,
  bindingOf,
  bindingProblem,
  comboLabel,
  defaultBinding,
  groupedShortcuts,
  matchShortcut,
  menuKeys,
  reloadShortcuts,
  resetAllBindings,
  resetBinding,
  searchCommands,
  setBinding,
  SHORTCUT_KEYS,
  SHORTCUTS,
  usedBy,
  withCombo,
  type Binding,
  type ShortcutDef,
} from "@/lib/shortcuts";

beforeEach(resetAllBindings);

// A stand-in KeyboardEvent for matchShortcut (which only reads these fields).
function keyEvent(key: string, mods: { meta?: boolean; ctrl?: boolean; shift?: boolean; alt?: boolean }): KeyboardEvent {
  return { key, metaKey: !!mods.meta, ctrlKey: !!mods.ctrl, shiftKey: !!mods.shift, altKey: !!mods.alt } as KeyboardEvent;
}

const comboId = (s: Pick<ShortcutDef, "mods" | "key">) => [...s.mods].sort().join("+") + "|" + s.key.toLowerCase();

describe("shortcut registry integrity", () => {
  it("has no duplicate command ids", () => {
    const ids = SHORTCUTS.map((s) => s.id);
    expect(ids.length).toBe(new Set(ids).size);
  });

  it("has no conflicting accelerators (same mods + key)", () => {
    // A duplicate combo would fire two commands ambiguously. This guards every
    // future shortcut addition — and proves the command palette's Cmd+Shift+P
    // doesn't collide with an existing binding.
    for (const mac of [true, false]) {
      const keys = SHORTCUTS.map((s) => defaultBinding(s, mac)).filter((b): b is Binding => !!b);
      const combos = keys.map(comboId);
      expect(combos.filter((c, i) => combos.indexOf(c) !== i)).toEqual([]);
      // And none of them is a key the system or a text field needs.
      expect(keys.map((b) => bindingProblem(b, mac)).filter(Boolean)).toEqual([]);
    }
  });

  it("every shortcut has a group and a non-empty label", () => {
    for (const s of SHORTCUTS) {
      expect(s.group.length).toBeGreaterThan(0);
      expect(s.label.length).toBeGreaterThan(0);
    }
  });

  it("registers the command palette on Cmd/Ctrl+Shift+P", () => {
    const palette = SHORTCUTS.find((s) => s.id === "command-palette");
    expect(palette).toBeDefined();
    expect(comboId(palette!)).toBe("mod+shift|p");
  });
});

describe("groupedShortcuts (command palette source)", () => {
  it("excludes the palette itself and keeps everything else", () => {
    const groups = groupedShortcuts(["command-palette"]);
    const flat = groups.flatMap(([, items]) => items);
    expect(flat.some((s) => s.id === "command-palette")).toBe(false);
    expect(flat.length).toBe(SHORTCUTS.length - 1);
  });

  it("groups by section with no empty groups", () => {
    for (const [group, items] of groupedShortcuts()) {
      expect(group.length).toBeGreaterThan(0);
      expect(items.length).toBeGreaterThan(0);
      expect(items.every((s) => s.group === group)).toBe(true);
    }
  });
});

describe("matchShortcut", () => {
  it("resolves a modifier combo to its command id", () => {
    // In the test (node) env IS_MAC is false, so the modifier is Ctrl.
    expect(matchShortcut(keyEvent("p", { ctrl: true, shift: true }))).toBe("command-palette");
    expect(matchShortcut(keyEvent("b", { ctrl: true }))).toBe("toggle-left");
  });

  it("does not match when a required modifier is missing", () => {
    expect(matchShortcut(keyEvent("p", { ctrl: true }))).toBeNull(); // no shift
    expect(matchShortcut(keyEvent("b", {}))).toBeNull();
  });

  it("splits reload from hard reload on Shift (Shift turns the key to R)", () => {
    expect(matchShortcut(keyEvent("r", { ctrl: true }))).toBe("browser-reload");
    expect(matchShortcut(keyEvent("R", { ctrl: true, shift: true }))).toBe("browser-hard-reload");
  });

  it("honors key aliases (= / +)", () => {
    expect(matchShortcut(keyEvent("+", { ctrl: true }))).toBe("zoom-in");
    expect(matchShortcut(keyEvent("=", { ctrl: true }))).toBe("zoom-in");
  });
});

describe("comboLabel", () => {
  it("formats non-mac combos with + joins and Ctrl", () => {
    const s = SHORTCUTS.find((x) => x.id === "command-palette")!;
    // IS_MAC is false in node → "Ctrl+Shift+P".
    expect(comboLabel(s)).toBe("Ctrl+Shift+P");
  });
});

describe("the user's own keys", () => {
  const def = (id: string) => SHORTCUTS.find((s) => s.id === id)!;
  const key = (k: string, ...mods: Binding["mods"]): Binding => ({ mods, key: k });

  it("replaces the default, in the matcher, the labels and the menu", () => {
    setBinding(def("show-vault"), key("f9"));
    expect(matchShortcut(keyEvent("F9", {}))).toBe("show-vault");
    expect(matchShortcut(keyEvent("v", { ctrl: true, alt: true }))).toBeNull();
    expect(withCombo("Vault", "show-vault")).toBe("Vault (F9)");
    expect(menuKeys().find((m) => m.id === "show-vault")?.accel).toBe("F9");
    expect(JSON.parse(stored.get(SHORTCUT_KEYS)!)).toEqual({ "show-vault": { mods: [], key: "f9" } });
  });

  it("takes a key from the command that had it, and gives it back on reset", () => {
    const b = key("b", "mod");
    expect(usedBy(b, "show-vault")?.id).toBe("toggle-left");
    setBinding(def("show-vault"), b);
    expect(matchShortcut(keyEvent("b", { ctrl: true }))).toBe("show-vault");
    expect(bindingOf("toggle-left")).toBeNull();
    resetBinding("toggle-left");
    expect(matchShortcut(keyEvent("b", { ctrl: true }))).toBe("toggle-left");
    // The vault is back on its own default, not left without a key.
    expect(bindingOf("show-vault")).toEqual(key("v", "mod", "alt"));
  });

  it("removes a key for good, and keeps that after a restart", () => {
    setBinding(def("toggle-left"), null);
    expect(matchShortcut(keyEvent("b", { ctrl: true }))).toBeNull();
    const kept = stored.get(SHORTCUT_KEYS)!;
    resetAllBindings();
    stored.set(SHORTCUT_KEYS, kept);
    reloadShortcuts();
    expect(bindingOf("toggle-left")).toBeNull();
  });

  it("gives a key to a model, which the menu then lists by name", () => {
    setBinding({ id: "model:claude:claude-opus-5-5", label: "Claude Code: Opus 5.5" }, key("o", "mod", "alt"));
    expect(matchShortcut(keyEvent("o", { ctrl: true, alt: true }))).toBe("model:claude:claude-opus-5-5");
    expect(menuKeys().find((m) => m.id.startsWith("model:"))).toEqual({
      id: "model:claude:claude-opus-5-5",
      label: "Claude Code: Opus 5.5",
      group: "Yours",
      accel: "CmdOrCtrl+Alt+O",
    });
  });

  it("ignores what is not a saved key", () => {
    for (const bad of ["nope", "[]", '{"show-vault":{"key":5}}', '{"show-vault":{"mods":["mod"],"key":"é"}}']) {
      stored.set(SHORTCUT_KEYS, bad);
      reloadShortcuts();
      expect(bindingOf("show-vault")).toEqual(key("v", "mod", "alt"));
    }
  });

  it("refuses keys the system or typing needs", () => {
    expect(bindingProblem(key("c", "mod"), true)).toContain("copy");
    expect(bindingProblem(key("q", "mod"), true)).toContain("quitting");
    expect(bindingProblem(key("g"), true)).not.toBe("");
    expect(bindingProblem(key("g", "shift"), true)).not.toBe("");
    expect(bindingProblem(key("g", "alt"), true)).toContain("types a character");
    expect(bindingProblem(key("c", "mod", "shift"), false)).toContain("terminal");
    expect(bindingProblem(key("f5"), true)).toBe("");
    expect(bindingProblem(key("g", "ctrl"), true)).toBe("");
  });
});

describe("keys as they are typed", () => {
  const press = (k: string, code: string, mods: Parameters<typeof keyEvent>[1]) => ({ ...keyEvent(k, mods), code }) as KeyboardEvent;

  it("sees through what Shift and Option turn a key into", () => {
    expect(matchShortcut(press("}", "BracketRight", { ctrl: true, shift: true }))).toBe("browser-next-tab");
    expect(bindingFromEvent(press("√", "KeyV", { meta: true, alt: true }), true)).toEqual({ mods: ["mod", "alt"], key: "v" });
  });

  it("goes by the letter typed on another layout", () => {
    // AZERTY: the A key sits where QWERTY has Q.
    expect(bindingFromEvent(press("a", "KeyQ", { ctrl: true, alt: true }), false)?.key).toBe("a");
  });

  it("waits while only modifiers are down", () => {
    expect(bindingFromEvent(press("Meta", "MetaLeft", { meta: true }), true)).toBeNull();
  });

  it("leaves AltGr characters alone", () => {
    const e = { ...press("v", "KeyV", { ctrl: true, alt: true }), getModifierState: (m: string) => m === "AltGraph" } as unknown as KeyboardEvent;
    expect(matchShortcut(e)).toBeNull();
  });

  it("writes them as each system does, and as the menu wants them", () => {
    const b: Binding = { mods: ["mod", "alt"], key: "arrowdown" };
    expect(bindingLabel(b, undefined, true)).toBe("⌥⌘↓");
    expect(bindingLabel(b, undefined, false)).toBe("Ctrl+Alt+Down");
    expect(accelerator(b)).toBe("CmdOrCtrl+Alt+Arrowdown");
  });
});

describe("searchCommands", () => {
  it("needs every word, in any order", () => {
    expect(searchCommands(SHORTCUTS, "reload hard").map((s) => s.id)).toEqual(["browser-hard-reload"]);
    expect(searchCommands(SHORTCUTS, "e", 3)).toHaveLength(3);
  });
});
