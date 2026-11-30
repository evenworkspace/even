import { describe, it, expect } from "vitest";
import { SHORTCUTS, groupedShortcuts, comboLabel, matchShortcut, type ShortcutDef } from "@/lib/shortcuts";

// A stand-in KeyboardEvent for matchShortcut (which only reads these fields).
function keyEvent(key: string, mods: { meta?: boolean; ctrl?: boolean; shift?: boolean; alt?: boolean }): KeyboardEvent {
  return { key, metaKey: !!mods.meta, ctrlKey: !!mods.ctrl, shiftKey: !!mods.shift, altKey: !!mods.alt } as KeyboardEvent;
}

const comboOf = (s: ShortcutDef) => [...s.mods].sort().join("+") + "|" + s.key.toLowerCase();

describe("shortcut registry integrity", () => {
  it("has no duplicate command ids", () => {
    const ids = SHORTCUTS.map((s) => s.id);
    expect(ids.length).toBe(new Set(ids).size);
  });

  it("has no conflicting accelerators (same mods + key)", () => {
    // A duplicate combo would fire two commands ambiguously. This guards every
    // future shortcut addition — and proves the command palette's Cmd+Shift+P
    // doesn't collide with an existing binding.
    const combos = SHORTCUTS.map(comboOf);
    const dupes = combos.filter((c, i) => combos.indexOf(c) !== i);
    expect(dupes).toEqual([]);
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
    expect(comboOf(palette!)).toBe("mod+shift|p");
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
