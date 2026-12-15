import { useEffect, useRef, type RefObject } from "react";

// Keep the Assistant's composer focused whenever nothing else should have
// focus, so the user can just start typing. Never take focus from something
// that holds it on purpose: another field, an open dialog/menu/popover, the
// stage's interactive content (its sandboxed app, forms, the code editor), a
// text selection, or a control the user reached with the keyboard.

/** Open overlays: while one is up, the composer waits. (A bare
 *  role=listbox is also an image strip in the thread, so only a popper's.) */
const OVERLAY = "[role=dialog],[role=alertdialog],[role=menu],[data-radix-popper-content-wrapper] [role=listbox]";
/** Elements that keep focus: typing or interacting goes there. */
const HOLDS_FOCUS = "input,textarea,select,iframe,video,audio,[contenteditable]";
/** Plain controls: once clicked with the mouse, focus on them means nothing. */
const CHROME = "button,a,summary,[role=button],[role=tab],[role=separator],[data-chat-scroll]";

export type FocusEnv = {
  doc: Document;
  /** The Assistant view. */
  root: Element | null;
  /** The composer's textarea. */
  input: HTMLElement | null;
  /** A press (or a drag selecting text) is in progress. */
  pointerDown: boolean;
};

function overlayOpen(doc: Document): boolean {
  return Array.from(doc.querySelectorAll(OVERLAY)).some((el) => el.getAttribute("data-state") !== "closed");
}

function selecting(doc: Document): boolean {
  const sel = doc.getSelection?.();
  return !!sel && !sel.isCollapsed && sel.toString().length > 0;
}

function focusVisible(el: Element): boolean {
  try {
    return el.matches(":focus-visible");
  } catch {
    return false;
  }
}

/** Focus left in a part of Even the Assistant now covers (a terminal, the
 *  browser's address bar): nobody can see it or type there. */
function covered(el: Element, doc: Document, root: Element): boolean {
  const r = el.getBoundingClientRect();
  if (r.width === 0 && r.height === 0) return true;
  const top = doc.elementFromPoint(r.left + r.width / 2, r.top + r.height / 2);
  return !top || root.contains(top);
}

/** Whether the element that has focus now may lose it to the composer. */
export function focusIsFree(doc: Document, root: Element, opts: { typing?: boolean } = {}): boolean {
  const active = doc.activeElement;
  if (!active || active === doc.body || active === doc.documentElement) return true;
  if (!root.contains(active)) return covered(active, doc, root);
  // A key pressed on a button activates it: only body focus is free then.
  if (opts.typing) return false;
  if ((active as HTMLElement).isContentEditable || active.closest(HOLDS_FOCUS)) return false;
  // A control clicked with the mouse. One reached with Tab keeps its focus.
  return active.matches(CHROME) && !focusVisible(active);
}

/** Whether the composer should take focus right now. `typing`: a printable
 *  key was pressed with nothing focused (a selection does not hold it then). */
export function composerMayTakeFocus(env: FocusEnv, opts: { typing?: boolean } = {}): boolean {
  const { doc, root, input } = env;
  if (!input || !root || !input.isConnected) return false;
  if (doc.visibilityState === "hidden") return false;
  if (doc.activeElement === input) return false;
  if (env.pointerDown && !opts.typing) return false;
  if (overlayOpen(doc)) return false;
  if (!opts.typing && selecting(doc)) return false;
  return focusIsFree(doc, root, opts);
}

/** A key that types a character (not a shortcut, not an IME composition). */
export function isTypingKey(e: Pick<KeyboardEvent, "key" | "metaKey" | "ctrlKey" | "altKey" | "isComposing" | "defaultPrevented">): boolean {
  if (e.defaultPrevented || e.isComposing || e.metaKey || e.ctrlKey || e.altKey) return false;
  return e.key.length === 1;
}

/** Install the listeners on a window/document. `request()` asks for focus on
 *  the next frame (the rules decide then); returns the teardown too. */
export function installComposerFocus(
  win: Window,
  doc: Document,
  root: () => Element | null,
  input: () => HTMLElement | null,
): { request: () => void; dispose: () => void } {
  let pointerDown = false;
  let raf = 0;
  const env = (): FocusEnv => ({ doc, root: root(), input: input(), pointerDown });
  const focus = () => input()?.focus({ preventScroll: true });
  const request = () => {
    if (raf) return;
    raf = win.requestAnimationFrame(() => {
      raf = 0;
      if (composerMayTakeFocus(env())) focus();
    });
  };
  const onDown = () => {
    pointerDown = true;
  };
  const onUp = () => {
    pointerDown = false;
  };
  const onKey = (e: KeyboardEvent) => {
    if (!isTypingKey(e)) return;
    // Focused now, before the key's default action: the character lands in
    // the composer.
    if (composerMayTakeFocus(env(), { typing: true })) focus();
  };
  // A click (empty space, a toggle, a button that closed something), focus
  // moving (the focused thing went away, a dialog handed it back to its
  // trigger), and the window coming back: each re-checks the rules.
  doc.addEventListener("pointerdown", onDown, true);
  win.addEventListener("pointerup", onUp, true);
  win.addEventListener("pointercancel", onUp, true);
  win.addEventListener("dragend", onUp, true);
  win.addEventListener("blur", onUp);
  doc.addEventListener("click", request);
  doc.addEventListener("focusout", request, true);
  doc.addEventListener("focusin", request, true);
  win.addEventListener("focus", request);
  win.addEventListener("keydown", onKey);
  return {
    request,
    dispose: () => {
      if (raf) win.cancelAnimationFrame(raf);
      raf = 0;
      doc.removeEventListener("pointerdown", onDown, true);
      win.removeEventListener("pointerup", onUp, true);
      win.removeEventListener("pointercancel", onUp, true);
      win.removeEventListener("dragend", onUp, true);
      win.removeEventListener("blur", onUp);
      doc.removeEventListener("click", request);
      doc.removeEventListener("focusout", request, true);
      doc.removeEventListener("focusin", request, true);
      win.removeEventListener("focus", request);
      win.removeEventListener("keydown", onKey);
    },
  };
}

/** The composer focus rules for a mounted view. Returns a stable `request`
 *  to call after the view's own changes (sent, reply done, a panel closed). */
export function useComposerFocus(root: RefObject<HTMLElement | null>, input: RefObject<HTMLElement | null>): () => void {
  const api = useRef<{ request: () => void } | null>(null);
  const request = useRef(() => api.current?.request()).current;
  useEffect(() => {
    const inst = installComposerFocus(window, document, () => root.current, () => input.current);
    api.current = inst;
    inst.request();
    return () => {
      api.current = null;
      inst.dispose();
    };
  }, [root, input]);
  return request;
}
