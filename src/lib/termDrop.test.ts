import { describe, expect, it } from "vitest";
import { shellQuote, resolveDropTarget } from "./termDrop";

describe("shellQuote", () => {
  it("single-quotes POSIX paths and escapes embedded quotes", () => {
    expect(shellQuote("/tmp/plain.txt", false)).toBe("'/tmp/plain.txt'");
    expect(shellQuote("/tmp/with space.txt", false)).toBe("'/tmp/with space.txt'");
    expect(shellQuote("/tmp/it's.txt", false)).toBe(`'/tmp/it'\\''s.txt'`);
  });

  it("double-quotes Windows paths and doubles embedded quotes", () => {
    expect(shellQuote("C:\\Program Files\\foo.txt", true)).toBe('"C:\\Program Files\\foo.txt"');
    expect(shellQuote('C:\\odd"name.txt', true)).toBe('"C:\\odd""name.txt"');
  });
});

describe("resolveDropTarget", () => {
  function termPane(id: string): Element {
    return {
      closest(_: string): Element | null {
        return null;
      },
      getAttribute(name: string): string | null {
        return name === "data-term-pane" ? id : null;
      },
    } as Element;
  }

  function chatDrop(which = ""): Element {
    return {
      closest(_: string): Element | null {
        return null;
      },
      getAttribute(name: string): string | null {
        return name === "data-chat-drop" ? which : null;
      },
    } as Element;
  }

  function childOf(parents: Record<string, Element | null>): Element {
    return {
      closest(selector: string): Element | null {
        return parents[selector] ?? null;
      },
      getAttribute(_: string): string | null {
        return null;
      },
    } as Element;
  }

  it("returns null for null input", () => {
    expect(resolveDropTarget(null)).toBeNull();
  });

  it("returns null for an element with no matching ancestor", () => {
    const el = childOf({});
    expect(resolveDropTarget(el)).toBeNull();
  });

  it("detects a term-pane ancestor and returns its id", () => {
    const el = childOf({ "[data-term-pane]": termPane("pane-1") });
    expect(resolveDropTarget(el)).toMatchObject({ kind: "term", id: "pane-1" });
  });

  it("prefers term-pane over chat-drop when both are ancestors", () => {
    const el = childOf({
      "[data-term-pane]": termPane("pane-1"),
      "[data-chat-drop]": chatDrop(),
    });
    expect(resolveDropTarget(el)).toMatchObject({ kind: "term", id: "pane-1" });
  });

  it("detects a chat-drop ancestor when no term pane is present", () => {
    const el = childOf({ "[data-chat-drop]": chatDrop() });
    expect(resolveDropTarget(el)).toMatchObject({ kind: "chat", target: "" });
  });

  it("names which chat took the drop, so only that composer attaches the files", () => {
    const el = childOf({ "[data-chat-drop]": chatDrop("assistant") });
    expect(resolveDropTarget(el)).toMatchObject({ kind: "chat", target: "assistant" });
  });
});
