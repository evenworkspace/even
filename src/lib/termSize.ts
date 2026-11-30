// Sizing rules for terminal panes, kept free of xterm and Tauri so they are
// unit tested. TerminalPane applies them; the backend enforces the same floor
// (src-tauri/src/pty_stream.rs).

export type Size = { cols: number; rows: number };

// A hidden or mid-transition pane can measure to a couple of columns. Resizing
// a running TUI (claude, vim) to that garbles its screen and the scrollback it
// leaves behind, so smaller proposals are ignored and the size is kept.
export const MIN_COLS = 20;
export const MIN_ROWS = 5;

/** The size a terminal should take from a fit proposal, or null to keep its
 *  current size (host hidden, not laid out, or too small to be real). */
export function targetSize(proposed: Partial<Size> | undefined, hostVisible: boolean): Size | null {
  if (!hostVisible || !proposed) return null;
  const { cols, rows } = proposed;
  if (!Number.isFinite(cols) || !Number.isFinite(rows)) return null;
  if (cols! < MIN_COLS || rows! < MIN_ROWS) return null;
  return { cols: cols!, rows: rows! };
}

export function sameSize(a: Size | null | undefined, b: Size | null | undefined): boolean {
  return !!a && !!b && a.cols === b.cols && a.rows === b.rows;
}

// ---------- divider drags ----------
// While a split divider is dragged the panes change size on every pointer
// move. Refitting each time sent the program a SIGWINCH per pause, and every
// one made a TUI redraw its whole screen (ConPTY also repaints into the
// scrollback). Terminals hold their size during a drag and fit once on release.

let drags = 0;
const dragEndSubs = new Set<() => void>();

export function dividerDragging(): boolean {
  return drags > 0;
}

export function setDividerDragging(on: boolean): void {
  drags = Math.max(0, drags + (on ? 1 : -1));
  if (drags === 0) dragEndSubs.forEach((f) => f());
}

export function onDividerDragEnd(fn: () => void): () => void {
  dragEndSubs.add(fn);
  return () => void dragEndSubs.delete(fn);
}
