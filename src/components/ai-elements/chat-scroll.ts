// The pin-to-bottom behaviour of a chat scroll area, kept free of React so it
// can be driven by a test that models the browser's frame order.

const PIN_SLACK_PX = 64;
// The jump-to-bottom arrow: shown once you are well away from the bottom and
// hidden only when you are back near it. The gap between the two (hysteresis)
// keeps it from flickering while you scroll around one threshold, and it is
// the ONLY scroll state that re-renders anything.
const ARROW_SHOW_PX = 160;
const ARROW_HIDE_PX = 24;

export type ChatScrollState = {
  /** Following the bottom: content growth keeps the end in view. */
  pinned: { current: boolean };
  /** The user scrolled up since the last jump to the end (sending, the
   *  arrow). A click inside the thread pauses following; this does not. */
  away: { current: boolean };
  /** Where our own code last left scrollTop (a write, or a layout clamp seen
   *  after it). A scroll event at that spot is ours, not the user's. */
  ownTop: { current: number };
  arrowShown: { current: boolean };
  setIsAtBottom: (v: boolean) => void;
};

/** Scroll to the end and follow it again. */
export function jumpToEnd(s: ChatScrollState, el: HTMLElement | null) {
  s.pinned.current = true;
  s.away.current = false;
  s.arrowShown.current = false;
  s.setIsAtBottom(true);
  if (!el) return;
  el.scrollTop = el.scrollHeight;
  s.ownTop.current = el.scrollTop;
}

/** Wire the scroll container `el` (holding `content`) to follow the bottom
 *  while `s.pinned`. Returns the teardown. */
export function attachChatScroll(s: ChatScrollState, el: HTMLElement, content: HTMLElement): () => void {
  el.scrollTop = el.scrollHeight;
  s.ownTop.current = el.scrollTop;
  let raf = 0;
  // Layout moves scrollTop too: a shorter thread (the spinner goes, a tool
  // list collapses) clamps it, and that scroll event is read a frame later.
  // Resize callbacks run right after layout, so note the clamped spot here.
  const noteLayout = () => {
    s.ownTop.current = el.scrollTop;
  };
  const pin = () => {
    noteLayout();
    if (!s.pinned.current) return;
    cancelAnimationFrame(raf);
    raf = requestAnimationFrame(() => {
      if (!s.pinned.current) return;
      el.scrollTop = el.scrollHeight;
      s.ownTop.current = el.scrollTop;
    });
  };
  // The viewport itself shrinks or grows when the composer below changes
  // height; follow that only for a real change, never a sub-pixel wobble
  // (at 90% zoom an autosizing input can jitter by 1px per keystroke, and
  // re-pinning on each made the replies shake while typing).
  let lastH = el.clientHeight;
  const roContent = new ResizeObserver(pin);
  const roViewport = new ResizeObserver(() => {
    noteLayout();
    const h = el.clientHeight;
    if (Math.abs(h - lastH) < 2) return;
    lastH = h;
    pin();
  });
  roContent.observe(content);
  roViewport.observe(el);
  // Opening or closing something yourself (a tool list, a collapsible) is
  // reading, not waiting for the reply: stop following the bottom, or the
  // section you just opened would be carried away as it grows.
  const onToggle = (e: Event) => {
    const t = e.target as HTMLElement | null;
    if (!t || !t.closest("button, [role=button], summary, [data-state]")) return;
    if (t.closest("a[href]")) return;
    s.pinned.current = false;
  };
  content.addEventListener("click", onToggle, true);
  // Scrolling up is intent: stop following the bottom at once. Waiting for
  // the scroll event's distance check lost that race while a reply streamed
  // (each frame's growth re-pinned before the gap passed the slack), so a
  // long conversation could not be scrolled up at all.
  // Only when there is somewhere to go: a flick up in a thread that does
  // not scroll (or is already at the top) is not reading back.
  const release = () => {
    if (el.scrollTop <= 0) return;
    s.pinned.current = false;
    s.away.current = true;
  };
  const onWheel = (e: WheelEvent) => {
    if (e.deltaY < 0) release();
  };
  let touchY = 0;
  const onTouchStart = (e: TouchEvent) => {
    touchY = e.touches[0]?.clientY ?? 0;
  };
  const onTouchMove = (e: TouchEvent) => {
    if ((e.touches[0]?.clientY ?? 0) > touchY + 4) release();
  };
  const onKey = (e: KeyboardEvent) => {
    if (["PageUp", "ArrowUp", "Home"].includes(e.key)) release();
  };
  // Grabbing the scrollbar (a press on the scroll container itself).
  const onDown = (e: MouseEvent) => {
    if (e.target === el) release();
  };
  el.addEventListener("wheel", onWheel, { passive: true });
  el.addEventListener("touchstart", onTouchStart, { passive: true });
  el.addEventListener("touchmove", onTouchMove, { passive: true });
  el.addEventListener("keydown", onKey);
  el.addEventListener("mousedown", onDown);
  const onScroll = () => {
    const top = el.scrollTop;
    const gap = el.scrollHeight - top - el.clientHeight;
    // Following the bottom is a plain flag: no render on every crossing.
    // The event is read a frame after the scroll happened. When it is our
    // own (the pin, a clamp), the reply may have grown since, so the gap
    // says nothing about intent: it must not let go (it did, and any chunk
    // over the slack landing in that frame stopped the follow for good).
    // Anything else moving up (the scroll bar, find, a jump to a message)
    // is reading back; arriving near the end follows again.
    const ours = Math.abs(top - s.ownTop.current) < 1;
    if (gap <= PIN_SLACK_PX) {
      s.pinned.current = true;
      s.away.current = false;
    } else if (!ours && top < s.ownTop.current) {
      s.pinned.current = false;
      s.away.current = true;
    }
    s.ownTop.current = top;
    if (!s.arrowShown.current && gap > ARROW_SHOW_PX) {
      s.arrowShown.current = true;
      s.setIsAtBottom(false);
    } else if (s.arrowShown.current && gap <= ARROW_HIDE_PX) {
      s.arrowShown.current = false;
      s.setIsAtBottom(true);
    }
  };
  el.addEventListener("scroll", onScroll, { passive: true });
  return () => {
    cancelAnimationFrame(raf);
    roContent.disconnect();
    roViewport.disconnect();
    content.removeEventListener("click", onToggle, true);
    el.removeEventListener("wheel", onWheel);
    el.removeEventListener("touchstart", onTouchStart);
    el.removeEventListener("touchmove", onTouchMove);
    el.removeEventListener("keydown", onKey);
    el.removeEventListener("mousedown", onDown);
    el.removeEventListener("scroll", onScroll);
  };
}
