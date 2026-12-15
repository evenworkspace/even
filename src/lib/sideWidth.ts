// The assistant's two side columns, the stage and the side bar, share one
// width: dragging either one sizes both, and it is remembered.

const KEY = "even.ea.sideWidth";
/** The stage's own width before the two were linked, in percent. */
const OLD_STAGE_KEY = "even.ea.stageWidth";

export const SIDE_DEFAULT = 400;
export const SIDE_MIN = 300;
const SIDE_MAX = 1600;
/** The chat never gets narrower than this while there is room for it. */
const CHAT_MIN = 380;

const clamp = (n: number, lo: number, hi: number) => Math.max(lo, Math.min(hi, n));

/** The width to show in a window this wide: the chosen one, as far as the chat
 *  keeps its room. `columns` is how many of the two are open. */
export function fitSide(wanted: number, windowWidth: number, columns: number): number {
  if (columns < 1 || windowWidth <= 0) return Math.round(wanted);
  return Math.round(clamp(wanted, SIDE_MIN, Math.max(SIDE_MIN, (windowWidth - CHAT_MIN) / columns)));
}

/** The width that puts a column's left edge under the pointer. `columns`
 *  counts the ones from that edge to the window's right edge. */
export function sideFromPointer(x: number, windowRight: number, windowWidth: number, columns: number, open: number): number {
  return fitSide((windowRight - x) / columns, windowWidth, open);
}

export function loadSideWidth(windowWidth: number): number {
  try {
    const n = Number(localStorage.getItem(KEY));
    if (n >= SIDE_MIN && n <= SIDE_MAX) return n;
    const old = Number(localStorage.getItem(OLD_STAGE_KEY));
    if (old >= 22 && old <= 58 && windowWidth > 0) return Math.max(SIDE_MIN, Math.round((old / 100) * windowWidth));
  } catch {
    /* storage unavailable */
  }
  return SIDE_DEFAULT;
}

export function saveSideWidth(n: number) {
  if (!Number.isFinite(n)) return;
  try {
    localStorage.setItem(KEY, String(Math.round(clamp(n, SIDE_MIN, SIDE_MAX))));
  } catch {
    /* not remembered */
  }
}
