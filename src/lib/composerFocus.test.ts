import { beforeEach, describe, expect, it } from "vitest";
import { composerMayTakeFocus, installComposerFocus, isTypingKey, type FocusEnv } from "./composerFocus";

// A tiny DOM: enough tree, attributes and selector matching (tag, [attr],
// [attr=value], :focus-visible) for the focus rules.

class El {
  parent: El | null = null;
  children: El[] = [];
  attrs: Record<string, string> = {};
  focusVisible = false;
  isContentEditable = false;
  rect = { left: 0, top: 0, width: 100, height: 20 };
  focusCalls: unknown[] = [];
  constructor(
    public tag: string,
    public doc: FakeDoc,
  ) {}
  add(child: El) {
    child.parent = this;
    this.children.push(child);
    return child;
  }
  get isConnected() {
    let e: El | null = this;
    while (e) {
      if (e === this.doc.documentElement) return true;
      e = e.parent;
    }
    return false;
  }
  getAttribute(k: string) {
    return this.attrs[k] ?? null;
  }
  contains(o: El | null) {
    for (let e = o; e; e = e.parent) if (e === this) return true;
    return false;
  }
  matches(sel: string): boolean {
    return sel.split(",").some((part) => {
      const p = part.trim();
      if (p === ":focus-visible") return this.focusVisible;
      const m = /^([a-z]*)(?:\[([a-z-]+)(?:=([^\]]+))?\])?$/.exec(p);
      if (!m) return false;
      const [, tag, attr, val] = m;
      if (tag && tag !== this.tag) return false;
      if (attr && !(attr in this.attrs)) return false;
      if (attr && val !== undefined && this.attrs[attr] !== val.replace(/"/g, "")) return false;
      return !!(tag || attr);
    });
  }
  closest(sel: string): El | null {
    for (let e: El | null = this; e; e = e.parent) if (e.matches(sel)) return e;
    return null;
  }
  getBoundingClientRect() {
    return this.rect;
  }
  focus(opts?: unknown) {
    this.focusCalls.push(opts);
    this.doc.active = this;
  }
}

class FakeDoc extends EventTarget {
  documentElement: El;
  body: El;
  active: El | null = null;
  visibilityState: "visible" | "hidden" = "visible";
  overlays: El[] = [];
  selection = "";
  topAt: El | null = null;
  constructor() {
    super();
    this.documentElement = new El("html", this);
    this.body = this.documentElement.add(new El("body", this));
  }
  get activeElement() {
    return this.active ?? this.body;
  }
  querySelectorAll() {
    return this.overlays;
  }
  getSelection() {
    return { isCollapsed: !this.selection, toString: () => this.selection };
  }
  elementFromPoint() {
    return this.topAt;
  }
}

class FakeWin extends EventTarget {
  q: (() => void)[] = [];
  requestAnimationFrame(cb: () => void) {
    this.q.push(cb);
    return this.q.length;
  }
  cancelAnimationFrame() {
    this.q = [];
  }
  frame() {
    const q = this.q;
    this.q = [];
    q.forEach((f) => f());
  }
}

let doc: FakeDoc;
let win: FakeWin;
let root: El;
let thread: El;
let input: El;
let stage: El;

function el(tag: string, parent: El, attrs: Record<string, string> = {}) {
  const e = parent.add(new El(tag, doc));
  e.attrs = attrs;
  return e;
}

beforeEach(() => {
  doc = new FakeDoc();
  win = new FakeWin();
  root = el("div", doc.body);
  thread = el("div", root, { "data-chat-scroll": "" });
  stage = el("div", root, { "data-even-ui": "ea-stage" });
  input = el("textarea", el("div", root));
  doc.topAt = root; // the Assistant covers the window
});

const env = (over: Partial<FocusEnv> = {}): FocusEnv =>
  ({ doc, root, input, pointerDown: false, ...over }) as unknown as FocusEnv;
const may = (over: Partial<FocusEnv> = {}, typing = false) => composerMayTakeFocus(env(over), { typing });

describe("composerMayTakeFocus", () => {
  it("takes focus when nothing has it", () => {
    expect(may()).toBe(true);
  });

  it("does nothing when the composer already has it", () => {
    doc.active = input;
    expect(may()).toBe(false);
  });

  it("never takes it from another field, the stage's app, or an editor", () => {
    for (const tag of ["input", "textarea", "select", "iframe"]) {
      doc.active = el(tag, stage);
      expect(may(), tag).toBe(false);
    }
    const editor = el("div", stage, { contenteditable: "true" });
    doc.active = el("span", editor);
    expect(may()).toBe(false);
    const cm = el("div", stage);
    cm.isContentEditable = true;
    doc.active = cm;
    expect(may()).toBe(false);
  });

  it("takes it from a control clicked with the mouse, not one reached with Tab", () => {
    const btn = el("button", thread);
    doc.active = btn;
    expect(may()).toBe(true);
    btn.focusVisible = true;
    expect(may()).toBe(false);
  });

  it("takes it from the thread's scroll area after a click in empty space", () => {
    doc.active = thread;
    expect(may()).toBe(true);
  });

  it("leaves other focused things in the view alone (a slider, a list)", () => {
    doc.active = el("div", stage, { role: "slider", tabindex: "0" });
    expect(may()).toBe(false);
  });

  it("waits while a dialog, menu or popover is open", () => {
    const dialog = el("div", doc.body, { role: "dialog", "data-state": "open" });
    doc.overlays = [dialog];
    expect(may()).toBe(false);
    dialog.attrs["data-state"] = "closed"; // closing: its exit animation
    expect(may()).toBe(true);
    doc.overlays = [el("div", stage, { role: "dialog" })]; // the stage's lightbox has no data-state
    expect(may()).toBe(false);
  });

  it("does not break a text selection, but a typed key still goes to the composer", () => {
    doc.selection = "selected words";
    expect(may()).toBe(false);
    expect(may({}, true)).toBe(true);
  });

  it("does not move focus mid-press (a drag selecting text)", () => {
    expect(may({ pointerDown: true })).toBe(false);
  });

  it("does nothing while the window is hidden or the composer is gone", () => {
    doc.visibilityState = "hidden";
    expect(may()).toBe(false);
    doc.visibilityState = "visible";
    expect(may({ input: null })).toBe(false);
    expect(may({ input: new El("textarea", doc) as unknown as HTMLElement })).toBe(false);
  });

  it("takes focus left behind in a view the Assistant covers, not from something on top", () => {
    const term = el("textarea", el("div", doc.body));
    doc.active = term;
    expect(may()).toBe(true); // the terminal is under the Assistant
    doc.topAt = term; // something above the Assistant (a global panel)
    expect(may()).toBe(false);
  });

  it("a typed key only moves focus from the page body, never from a button", () => {
    doc.active = el("button", thread);
    expect(may({}, true)).toBe(false);
    doc.active = null;
    expect(may({}, true)).toBe(true);
  });
});

describe("isTypingKey", () => {
  const k = (key: string, o: Partial<KeyboardEvent> = {}) =>
    isTypingKey({ key, metaKey: false, ctrlKey: false, altKey: false, isComposing: false, defaultPrevented: false, ...o });
  it("printable keys type", () => {
    expect(k("a")).toBe(true);
    expect(k("A")).toBe(true);
    expect(k("?")).toBe(true);
    expect(k(" ")).toBe(true);
  });
  it("shortcuts, named keys, IME and handled keys do not", () => {
    expect(k("k", { metaKey: true })).toBe(false);
    expect(k("c", { ctrlKey: true })).toBe(false);
    expect(k("Enter")).toBe(false);
    expect(k("Escape")).toBe(false);
    expect(k("ArrowUp")).toBe(false);
    expect(k("a", { isComposing: true })).toBe(false);
    expect(k("a", { defaultPrevented: true })).toBe(false);
  });
});

describe("installComposerFocus", () => {
  const install = () =>
    installComposerFocus(
      win as unknown as Window,
      doc as unknown as Document,
      () => root as unknown as Element,
      () => input as unknown as HTMLElement,
    );
  const key = (k: string, o: Record<string, boolean> = {}) =>
    win.dispatchEvent(Object.assign(new Event("keydown"), { key: k, metaKey: false, ctrlKey: false, altKey: false, isComposing: false, ...o }));

  it("a request focuses the composer on the next frame, without scrolling", () => {
    const f = install();
    f.request();
    expect(doc.active).toBe(null);
    win.frame();
    expect(doc.active).toBe(input);
    expect(input.focusCalls).toEqual([{ preventScroll: true }]);
  });

  it("a printable key with nothing focused goes to the composer at once", () => {
    install();
    key("h");
    expect(doc.active).toBe(input);
    key("k", { metaKey: true });
    expect(input.focusCalls.length).toBe(1);
  });

  it("clicking empty space in the thread refocuses after the press ends", () => {
    install();
    doc.active = input;
    doc.dispatchEvent(new Event("pointerdown"));
    doc.active = null; // the press blurred the composer
    doc.dispatchEvent(new Event("focusout"));
    win.frame();
    expect(doc.active).toBe(null); // not mid-press
    win.dispatchEvent(new Event("pointerup"));
    doc.dispatchEvent(new Event("click"));
    win.frame();
    expect(doc.active).toBe(input);
  });

  it("selecting text in a message keeps the selection", () => {
    install();
    doc.dispatchEvent(new Event("pointerdown"));
    doc.selection = "copy me";
    win.dispatchEvent(new Event("pointerup"));
    doc.dispatchEvent(new Event("click"));
    win.frame();
    expect(doc.active).toBe(null);
  });

  it("a closed dialog handing focus back to its trigger hands it to the composer", () => {
    install();
    const trigger = el("button", root);
    doc.active = trigger; // programmatic, after a mouse close: not focus-visible
    doc.dispatchEvent(new Event("focusin"));
    win.frame();
    expect(doc.active).toBe(input);
  });

  it("stops listening when disposed", () => {
    const f = install();
    f.dispose();
    key("h");
    doc.dispatchEvent(new Event("click"));
    win.frame();
    expect(doc.active).toBe(null);
  });
});
