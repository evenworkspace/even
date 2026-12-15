import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { attachChatScroll, jumpToEnd, type ChatScrollState } from "./chat-scroll";

// A model of one browser frame, in the order the HTML event loop runs it:
//   1. scroll events for scroll positions that changed since the last frame
//   2. requestAnimationFrame callbacks
//   3. layout (scrollTop clamps to the new end), then ResizeObserver callbacks
// Stream deltas, React commits, image loads and the like happen BETWEEN frames
// (tasks), which is where the race lives: our own scrollTop write in step 2
// queues a scroll event that is only read in the NEXT frame's step 1, after
// whatever grew in between.

type RafCb = (t: number) => void;
let rafQ: { id: number; cb: RafCb }[] = [];
let rafId = 0;
let observers: FakeRO[] = [];

class FakeRO {
  targets = new Map<FakeEl, number>();
  constructor(private cb: () => void) {
    observers.push(this);
  }
  observe(t: FakeEl) {
    this.targets.set(t, t.boxSize());
  }
  disconnect() {
    this.targets.clear();
  }
  /** Layout step: report targets whose box changed. */
  check() {
    let changed = false;
    for (const [t, last] of this.targets) {
      const now = t.boxSize();
      if (now !== last) {
        this.targets.set(t, now);
        changed = true;
      }
    }
    if (changed) this.cb();
  }
}

class FakeEl extends EventTarget {
  height = 0;
  width = 600;
  clientHeight = 0;
  child: FakeEl | null = null;
  private top = 0;
  scrollDirty = false;
  constructor(public selectorHits: string[] = []) {
    super();
  }
  boxSize() {
    return this.height * 100000 + this.width + this.clientHeight * 7;
  }
  get scrollHeight() {
    return Math.max(this.child?.height ?? 0, this.clientHeight);
  }
  get scrollTop() {
    return this.top;
  }
  set scrollTop(v: number) {
    const next = Math.max(0, Math.min(v, this.scrollHeight - this.clientHeight));
    if (next !== this.top) {
      this.top = next;
      this.scrollDirty = true;
    }
  }
  /** Layout: a shorter document clamps the position (and fires scroll). */
  clamp() {
    this.scrollTop = this.top;
  }
  closest(sel: string) {
    return this.selectorHits.some((h) => sel.includes(h)) ? this : null;
  }
}

function setup(opts: { content?: number; viewport?: number } = {}) {
  const el = new FakeEl();
  const content = new FakeEl();
  el.child = content;
  el.clientHeight = opts.viewport ?? 500;
  content.height = opts.content ?? 2000;
  const arrows: boolean[] = [];
  const s: ChatScrollState = {
    pinned: { current: true },
    away: { current: false },
    ownTop: { current: 0 },
    arrowShown: { current: false },
    setIsAtBottom: (v) => arrows.push(v),
  };
  const detach = attachChatScroll(s, el as unknown as HTMLElement, content as unknown as HTMLElement);
  el.scrollDirty = false;
  const frame = () => {
    if (el.scrollDirty) {
      el.scrollDirty = false;
      el.dispatchEvent(new Event("scroll"));
    }
    const q = rafQ;
    rafQ = [];
    for (const r of q) r.cb(0);
    el.clamp();
    for (const o of observers) o.check();
  };
  const frames = (n: number) => {
    for (let i = 0; i < n; i++) frame();
  };
  const gap = () => el.scrollHeight - el.scrollTop - el.clientHeight;
  /** The user scrolls up by `px` with the wheel. */
  const wheelUp = (px: number) => {
    const ev = Object.assign(new Event("wheel"), { deltaY: -px });
    el.dispatchEvent(ev);
    el.scrollTop = el.scrollTop - px;
  };
  /** A click on something inside the thread (a tool list, a copy button). */
  const clickButton = () => {
    const btn = new FakeEl(["button"]);
    // Dispatched on the content, as a capture listener sees a click inside it.
    Object.defineProperty(btn, "closest", { value: (sel: string) => (sel.includes("button") && !sel.startsWith("a[") ? btn : null) });
    const ev = new Event("click");
    Object.defineProperty(ev, "target", { value: btn });
    content.dispatchEvent(ev);
  };
  /** What useChatScroll().settle does when the reply finishes. */
  const settle = () => {
    if (!s.away.current) jumpToEnd(s, el as unknown as HTMLElement);
  };
  return { el, content, s, frame, frames, gap, wheelUp, clickButton, settle, arrows, detach };
}

beforeEach(() => {
  rafQ = [];
  observers = [];
  const g = globalThis as Record<string, unknown>;
  g.requestAnimationFrame = (cb: RafCb) => {
    rafQ.push({ id: ++rafId, cb });
    return rafId;
  };
  g.cancelAnimationFrame = (id: number) => {
    rafQ = rafQ.filter((r) => r.id !== id);
  };
  g.ResizeObserver = FakeRO;
});

afterEach(() => {
  const g = globalThis as Record<string, unknown>;
  delete g.requestAnimationFrame;
  delete g.cancelAnimationFrame;
  delete g.ResizeObserver;
});

describe("chat scroll: following the reply to the end", () => {
  it("starts at the bottom", () => {
    const t = setup();
    expect(t.gap()).toBe(0);
  });

  it("follows a reply that arrives all at once", () => {
    const t = setup();
    t.content.height += 1500;
    t.frames(3);
    expect(t.gap()).toBe(0);
  });

  it("follows a large chunk that lands right after its own scroll (the race)", () => {
    const t = setup();
    // A small delta: the pin scrolls in frame 2, its scroll event is read in frame 3.
    t.content.height += 20;
    t.frames(2);
    // A big chunk lands between frames 2 and 3 (a code block, a card, a table).
    t.content.height += 400;
    t.frames(4);
    expect(t.s.pinned.current).toBe(true);
    expect(t.gap()).toBe(0);
  });

  it("follows chunks landing every frame", () => {
    const t = setup();
    for (let i = 0; i < 20; i++) {
      t.content.height += 30 + (i % 3) * 120;
      t.frame();
    }
    t.frames(3);
    expect(t.gap()).toBe(0);
  });

  it("stays at the end when the reply finishes (spinner gone, tools collapse, regroup)", () => {
    const t = setup();
    t.content.height += 600;
    t.frames(2);
    t.content.height -= 24; // spinner removed
    t.content.height -= 180; // tool list collapses
    t.frames(1);
    t.content.height += 260; // final message regrouped / re-rendered taller
    t.frames(3);
    expect(t.gap()).toBe(0);
  });

  it("follows the chat reflowing while the stage opens beside it", () => {
    const t = setup();
    t.content.height += 40;
    t.frames(2);
    // The column narrows over ~12 frames; text reflows taller each frame,
    // while deltas keep landing between frames.
    for (let i = 0; i < 12; i++) {
      t.content.width -= 20;
      t.content.height += 180;
      t.frame();
    }
    t.frames(3);
    expect(t.gap()).toBe(0);
  });

  it("follows images and cards that load after the text", () => {
    const t = setup();
    t.content.height += 200;
    t.frames(2);
    t.content.height += 320; // first image decodes
    t.frame();
    t.content.height += 320; // second image, the very next frame
    t.frames(3);
    expect(t.gap()).toBe(0);
  });

  it("follows when the background-task strip appears and the viewport shrinks", () => {
    const t = setup();
    t.content.height += 30;
    t.frames(2);
    t.el.clientHeight -= 90;
    t.content.height += 200;
    t.frames(3);
    expect(t.gap()).toBe(0);
  });
});

describe("chat scroll: the user's own scrolling wins", () => {
  it("scrolling up while a reply streams is never snapped back", () => {
    const t = setup();
    t.content.height += 30;
    t.frames(2);
    t.wheelUp(300);
    for (let i = 0; i < 10; i++) {
      t.content.height += 50;
      t.frame();
    }
    expect(t.s.pinned.current).toBe(false);
    expect(t.el.scrollTop).toBe(2000 + 30 - 500 - 300);
  });

  it("an upward scroll the user did not make with a wheel (find, scrollIntoView) still lets go", () => {
    const t = setup();
    t.el.scrollTop = 200;
    t.frame();
    t.content.height += 400;
    t.frames(3);
    expect(t.el.scrollTop).toBe(200);
  });

  it("the arrow appears when far from the bottom and hides back at it", () => {
    const t = setup();
    t.wheelUp(400);
    t.frame();
    expect(t.arrows[t.arrows.length - 1]).toBe(false);
    t.el.scrollTop = 1e9;
    t.frame();
    expect(t.arrows[t.arrows.length - 1]).toBe(true);
  });
});

describe("chat scroll: when the reply is complete", () => {
  it("a click inside the thread pauses following, and the finished reply still ends at the bottom", () => {
    const t = setup();
    t.clickButton(); // opens a tool list before the reply lands
    t.content.height += 900;
    t.frames(3);
    expect(t.gap()).toBe(900); // paused while streaming: the opened section is not carried away
    t.settle();
    t.frames(2);
    expect(t.gap()).toBe(0);
    // ...and it keeps following what loads after the text.
    t.content.height += 300;
    t.frames(3);
    expect(t.gap()).toBe(0);
  });

  it("a user who scrolled up since sending is left where they are", () => {
    const t = setup();
    t.wheelUp(400);
    t.frame();
    t.content.height += 900;
    t.frames(3);
    t.settle();
    t.frames(2);
    expect(t.el.scrollTop).toBe(2000 - 500 - 400);
  });

  it("scrolling back down to the end counts as following again", () => {
    const t = setup();
    t.wheelUp(400);
    t.frame();
    t.el.scrollTop = 1e9;
    t.frame();
    expect(t.s.away.current).toBe(false);
    t.content.height += 500;
    t.frames(3);
    expect(t.gap()).toBe(0);
  });

  it("a flick up in a thread that does not scroll yet does not stop the follow", () => {
    const t = setup({ content: 300, viewport: 500 });
    t.wheelUp(100);
    t.frame();
    t.content.height += 900;
    t.frames(3);
    expect(t.gap()).toBe(0);
    expect(t.s.away.current).toBe(false);
  });
});
