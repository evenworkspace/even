import { useEffect, useRef, useState } from "react";
import { Terminal as XTerm, type ILink } from "@xterm/xterm";
import { FitAddon } from "@xterm/addon-fit";
import { SearchAddon } from "@xterm/addon-search";
import { Icon, Icons } from "@/components/icons";
import { IS_MAC, IS_WINDOWS } from "@/lib/shortcuts";
import { cn } from "@/lib/utils";
import { Channel, invoke } from "@tauri-apps/api/core";
import { takeResume, shellQuote } from "@/lib/resumePlan";
import "@xterm/xterm/css/xterm.css";
import { isDark, loadMode, onThemeChange } from "@/lib/theme";
import { getActiveTheme, terminalPalettes, monoWithGlyphs, onThemeChange as onEngineThemeChange } from "@/lib/themes/engine";
import { openInEvenBrowser } from "@/lib/openInBrowser";
import { signalReady } from "@/lib/ready";
import { classifyPaneState, lastActivityLine, type PaneState } from "@/lib/paneStatusCore";
import { dividerDragging, onDividerDragEnd, sameSize, targetSize, type Size } from "@/lib/termSize";

// Matches http(s) URLs in terminal output. Trailing punctuation (.,;:) and a
// closing bracket are trimmed off the match so "(see https://x.com)." linkifies
// just the URL.
const TERM_URL_RE = /https?:\/\/[^\s"'<>`]+/g;
function trimUrl(u: string): string {
  let end = u.length;
  while (end > 0 && ".,;:!?".includes(u[end - 1])) end--;
  // Drop a trailing ) only if it isn't balanced by a ( inside the URL.
  if (u[end - 1] === ")" && !u.slice(0, end - 1).includes("(")) end--;
  return u.slice(0, end);
}

// The user's WezTerm palette, mapped to xterm's theme model (dark mode).
const DARK_THEME = {
  background: "#011423",
  foreground: "#CBE0F0",
  cursor: "#47FF9C",
  cursorAccent: "#011423",
  selectionBackground: "#033259",
  selectionForeground: "#CBE0F0",
  black: "#214969",
  red: "#E52E2E",
  green: "#44FFB1",
  yellow: "#FFE073",
  blue: "#0FC5ED",
  magenta: "#A277FF",
  cyan: "#24EAF7",
  white: "#CBE0F0",
  brightBlack: "#3A5E78",
  brightRed: "#E52E2E",
  brightGreen: "#44FFB1",
  brightYellow: "#FFE073",
  brightBlue: "#0FC5ED",
  brightMagenta: "#A277FF",
  brightCyan: "#24EAF7",
  brightWhite: "#FFFFFF",
};

// Light-mode palette (GitHub-light-ish): legible on a white background.
const LIGHT_THEME = {
  background: "#ffffff",
  foreground: "#1f2328",
  cursor: "#0969da",
  cursorAccent: "#ffffff",
  selectionBackground: "#b6d7ff",
  selectionForeground: "#1f2328",
  black: "#24292e",
  red: "#cf222e",
  green: "#116329",
  yellow: "#7d4e00",
  blue: "#0969da",
  magenta: "#8250df",
  cyan: "#1b7c83",
  white: "#57606a",
  brightBlack: "#57606a",
  brightRed: "#a40e26",
  brightGreen: "#1a7f37",
  brightYellow: "#633c01",
  brightBlue: "#218bff",
  brightMagenta: "#a475f9",
  brightCyan: "#3192aa",
  brightWhite: "#6e7781",
};

// xterm themes only cover the 16 ANSI colors. 256-color grays (Claude Code's
// muted text lives in the 38;5;244-252 band), truecolor grays, and the dim
// attribute all resolve against xterm's fixed dark-tuned ramp, so on a white
// background they land between #808080 and #d0d0d0 — faint to invisible. In
// light mode let xterm nudge any failing foreground to readable contrast; in
// dark mode a ratio of 1 disables the pass and keeps rendering byte-identical.
const contrastFor = (dark: boolean) => (dark ? 1 : 4.5);

// The active theme drives the terminal palette. "even" keeps its exact WezTerm
// palette above (byte-identical to the shipped look); every other theme derives
// an xterm palette from its tokens (background/foreground/cursor + ANSI), so the
// terminal always matches the selected theme.
const themeFor = (dark: boolean) => {
  const t = getActiveTheme();
  if (t.id === "even") return dark ? DARK_THEME : LIGHT_THEME;
  return terminalPalettes(t)[dark ? "dark" : "light"];
};

// A live terminal: its xterm instance, PTY subscription, and the DOM node it
// renders into. Cached by pane id at MODULE scope so it survives React remounts.
// Splitting a pane re-parents the whole pane subtree (a leaf becomes a
// ResizablePanelGroup), which would otherwise remount the terminal → reattach →
// replay the buffered prompt → the shell's resize-redraw adds a second one (the
// duplication). Keeping the instance alive turns a split/resize into a single
// live resize, exactly like a normal terminal.
type LiveTerm = {
  term: XTerm;
  fit: FitAddon;
  search: SearchAddon;
  el: HTMLDivElement;
  offTheme: () => void;
  // The PTY's size as the backend last confirmed it; null until connected.
  // Lives on the cached terminal, not a mount, so every path that changes the
  // xterm's size (mount, resize, theme, font load) compares against the truth.
  pty: Size | null;
  connected: boolean;
  resizing: boolean;
  resizeAgain: boolean;
  // A narrowing in progress: the PTY already has the new width, the xterm
  // waits for the program's redraw before it narrows (see shrinkShellFirst).
  shrinking: boolean;
  // Last real keypress. Unlike onData, which also carries the terminal's own
  // replies to shell queries, this only moves when the user types.
  userKeyAt: number;
  // Set by the mounted TerminalPane so the terminal's own key handler (which
  // fires only while the terminal is focused) can open the React search box.
  onFind?: () => void;
};
const TERMS = new Map<string, LiveTerm>();

// ---------- pane status (drives the collapsed-pane header) ----------
// A minimized pane shows what the session is DOING, not just its name: the OSC
// window title (shells and TUIs set it to the running command), plus a coarse
// state — "waiting" (the program rang the bell and the user hasn't typed since;
// how TUIs ask for input), "busy" (output in the last few seconds), or "done".
export type { PaneState };
type StatusRec = { title: string; lastOutput: number; bellAt: number; keyAt: number };
const PANE_STATUS = new Map<string, StatusRec>();
const statusSubs = new Set<() => void>();
function statusRec(id: string): StatusRec {
  let r = PANE_STATUS.get(id);
  if (!r) {
    r = { title: "", lastOutput: 0, bellAt: 0, keyAt: 0 };
    PANE_STATUS.set(id, r);
  }
  return r;
}
const emitStatus = () => statusSubs.forEach((f) => f());

export function subscribePaneStatus(fn: () => void): () => void {
  statusSubs.add(fn);
  return () => void statusSubs.delete(fn);
}

export function paneStatus(id: string): { title: string; state: PaneState } {
  const r = PANE_STATUS.get(id);
  if (!r) return { title: "", state: "done" };
  const now = Date.now();
  let tailLines: string[] = [];
  const live = TERMS.get(id);
  if (live) {
    try {
      const buf = live.term.buffer.active;
      const collected: string[] = [];
      for (let i = buf.length - 1; i >= 0 && collected.length < 6; i--) {
        const text = buf.getLine(i)?.translateToString(true) ?? "";
        if (text.trim()) collected.push(text.trim());
      }
      tailLines = collected.reverse();
    } catch {
      /* buffer not accessible */
    }
  }
  const state = classifyPaneState({
    bellUnanswered: r.bellAt > r.keyAt,
    msSinceOutput: now - r.lastOutput,
    tailLines,
  });
  // OSC title first: shells and TUIs (including coding agents) set it to what
  // the session is DOING, which is the summary a minimized pane should show.
  // The last raw output line is only a fallback for sessions that never set
  // one — it was previously preferred, which surfaced arbitrary agent output
  // as the pane "summary".
  const title = r.title || lastActivityLine(tailLines) || "";
  return { title, state };
}

/** Move keyboard focus into a pane's terminal (used on tab switch — the xterm
 *  stays mounted, so the mount-time focus never re-fires). */
export function focusTerminal(id: string) {
  TERMS.get(id)?.term.focus();
}

/** Tear a terminal down for good — call when its pane is CLOSED (not just
 *  remounted by a layout change). The PTY itself is killed separately. */
export function disposeTerminal(id: string) {
  const t = TERMS.get(id);
  if (!t) return;
  TERMS.delete(id);
  PANE_STATUS.delete(id);
  t.offTheme();
  t.term.dispose();
  t.el.remove();
}

// Fit the xterm to its host and bring the PTY to the same size. Every size
// change goes through here (mount, observer, theme or font change, font load,
// display change, divider release), so the xterm and the program behind it
// never disagree. A hidden host keeps the current size: fitting display:none
// measured a sliver and squeezed hidden tabs' TUIs to a dozen columns.
function syncSize(id: string, t: LiveTerm) {
  if (dividerDragging()) return; // fit once on release
  const host = t.el.parentElement;
  const visible = !!host && host.isConnected && host.clientWidth > 0 && host.clientHeight > 0;
  let want: Size | null = null;
  try {
    want = targetSize(t.fit.proposeDimensions(), visible);
  } catch {
    /* not laid out yet */
  }
  if (t.shrinking) return; // it re-syncs when the narrowing lands
  if (want && !sameSize(want, { cols: t.term.cols, rows: t.term.rows })) {
    if (t.connected && want.cols < t.term.cols) {
      shrinkShellFirst(id, t, want);
      return;
    }
    resizeXterm(t, want);
  }
  pushPtySize(id, t);
}

function resizeXterm(t: LiveTerm, want: Size) {
  t.term.resize(want.cols, want.rows);
  // xterm reflows the buffer on resize, but the renderer can hold stale rows
  // until the next write. Repaint so a running TUI rewraps immediately.
  try {
    t.term.refresh(0, t.term.rows - 1);
  } catch {
    /* ignore */
  }
}

// Narrowing a pane: tell the program FIRST, let it redraw, THEN narrow the
// xterm. In the other order xterm reflows the shell's prompt before the shell
// redraws it: a full-width line (a two-line p10k prompt's top row, padded
// with a gap char up to the right prompt) wraps onto two rows, the shell moves
// up the one row it knows about, clears and reprints, and the first half of
// the old line stays behind. Every shrink left one such stray line, which
// looked like the terminal typing newlines whenever panes changed or shrank.
// Drawn first, the redraw fits the new width, so the reflow has nothing to
// wrap. Widening keeps the old order: xterm grows, then the program redraws.
const SHRINK_SETTLE_MS = 40; // quiet after the redraw's first bytes
const SHRINK_MAX_WAIT_MS = 250; // programs that don't redraw at all

function shrinkShellFirst(id: string, t: LiveTerm, want: Size) {
  t.shrinking = true;
  const finish = () => {
    t.shrinking = false;
    t.resizing = false;
    if (TERMS.get(id) !== t) return;
    // Flush queued output into the buffer at the OLD width, then narrow.
    t.term.write("", () => {
      if (TERMS.get(id) !== t) return;
      if (!sameSize(want, { cols: t.term.cols, rows: t.term.rows })) resizeXterm(t, want);
      // Reconcile: the host may have changed again while this was in flight.
      t.resizeAgain = false;
      syncSize(id, t);
    });
  };
  const waitForRedraw = (start: number) => {
    const tick = () => {
      if (TERMS.get(id) !== t) return finish();
      const now = Date.now();
      const last = statusRec(id).lastOutput;
      const redrew = last >= start && now - last >= SHRINK_SETTLE_MS;
      if (redrew || now - start >= SHRINK_MAX_WAIT_MS) finish();
      else window.setTimeout(tick, 15);
    };
    window.setTimeout(tick, 15);
  };
  const send = () => {
    t.resizing = true;
    // Before the call: the shell can redraw before the invoke resolves.
    const start = Date.now();
    invoke<number[]>("pty_resize", { id, ...want })
      .then(([cols, rows]) => {
        if (cols) t.pty = { cols, rows };
        // Refused (too small) or unchanged: no SIGWINCH, no redraw to wait for.
        if (!cols || cols !== want.cols || rows !== want.rows) return finish();
        waitForRedraw(start);
      })
      .catch(() => finish());
  };
  // Let a resize already in flight land first, so they can't cross.
  if (t.resizing) {
    const wait = () => (t.resizing ? window.setTimeout(wait, 15) : send());
    wait();
  } else send();
}

// One pty_resize in flight per pane, always for the latest size. Before the
// PTY is connected nothing is sent: pty_connect carries the size itself, and
// a resize racing ahead of the spawn used to be dropped by the backend while
// the frontend believed it applied.
function pushPtySize(id: string, t: LiveTerm) {
  if (!t.connected || TERMS.get(id) !== t || t.shrinking) return;
  const want = { cols: t.term.cols, rows: t.term.rows };
  if (sameSize(want, t.pty)) return;
  if (t.resizing) {
    t.resizeAgain = true;
    return;
  }
  t.resizing = true;
  invoke<number[]>("pty_resize", { id, ...want })
    .then(([cols, rows]) => {
      if (cols) t.pty = { cols, rows };
    })
    .catch(() => {
      /* the pane's program exited; nothing to resize */
    })
    .finally(() => {
      t.resizing = false;
      if (t.resizeAgain) {
        t.resizeAgain = false;
        pushPtySize(id, t);
      }
    });
}

// xterm measures its cell once per font option change. A theme's mono font
// (and the Nerd Font glyph fallback) often finishes loading after that, which
// left cols/rows computed from the fallback font's metrics: text overran the
// pane or stopped short, and the PTY disagreed with the screen. Re-measure
// every terminal when fonts land or the display's pixel ratio changes.
let metricsWatched = false;
let remeasureQueued = false;
function remeasureAll() {
  if (remeasureQueued) return;
  remeasureQueued = true;
  requestAnimationFrame(() => {
    remeasureQueued = false;
    TERMS.forEach((t, id) => {
      const ff = t.term.options.fontFamily ?? "";
      t.term.options.fontFamily = `${ff} `;
      t.term.options.fontFamily = ff;
      syncSize(id, t);
    });
  });
}
function watchMetrics() {
  if (metricsWatched) return;
  metricsWatched = true;
  document.fonts?.addEventListener?.("loadingdone", remeasureAll);
  void document.fonts?.ready.then(remeasureAll);
  const watchDpr = () => {
    matchMedia(`(resolution: ${window.devicePixelRatio}dppx)`).addEventListener(
      "change",
      () => {
        remeasureAll();
        watchDpr();
      },
      { once: true }
    );
  };
  watchDpr();
}

// Create the live terminal for `id` inside `host` (which must be in the DOM so
// xterm can measure it), connect/reattach its PTY, and cache it.
function createLive(host: HTMLElement, id: string, cwd?: string, command?: string): LiveTerm {
  const dark = isDark(loadMode());
  const term = new XTerm({
    fontFamily: monoWithGlyphs(getActiveTheme().fonts.mono),
    fontSize: 13,
    lineHeight: 1.05,
    theme: themeFor(dark),
    minimumContrastRatio: contrastFor(dark),
    cursorBlink: true,
    allowProposedApi: true,
    scrollback: 10000,
  });
  const fit = new FitAddon();
  term.loadAddon(fit);
  const search = new SearchAddon();
  term.loadAddon(search);
  const el = document.createElement("div");
  el.style.width = "100%";
  el.style.height = "100%";
  host.appendChild(el);
  term.open(el);
  watchMetrics();
  // Linkify URLs in the terminal and open them in Even's own browser (not the
  // OS browser) on click. Disposed with the terminal.
  term.registerLinkProvider({
    provideLinks(lineY, cb) {
      const line = term.buffer.active.getLine(lineY - 1);
      if (!line) return cb(undefined);
      const text = line.translateToString(true);
      const links: ILink[] = [];
      TERM_URL_RE.lastIndex = 0;
      let m: RegExpExecArray | null;
      while ((m = TERM_URL_RE.exec(text))) {
        const url = trimUrl(m[0]);
        if (url.length < 8) continue;
        const startX = m.index + 1; // xterm columns are 1-based
        links.push({
          text: url,
          range: { start: { x: startX, y: lineY }, end: { x: startX + url.length - 1, y: lineY } },
          activate: () => openInEvenBrowser(url),
        });
      }
      cb(links.length ? links : undefined);
    },
  });
  // Re-style on BOTH mode changes (light/dark) and theme changes (palette +
  // mono font), refitting since the font metrics may change.
  const applyStyle = () => {
    const nowDark = isDark(loadMode());
    term.options.theme = themeFor(nowDark);
    term.options.minimumContrastRatio = contrastFor(nowDark);
    term.options.fontFamily = monoWithGlyphs(getActiveTheme().fonts.mono);
    syncSize(id, live);
  };
  const offMode = onThemeChange(applyStyle);
  const offEngine = onEngineThemeChange(applyStyle);
  const offTheme = () => {
    offMode();
    offEngine();
  };
  const live: LiveTerm = {
    term,
    fit,
    search,
    el,
    offTheme,
    pty: null,
    connected: false,
    resizing: false,
    resizeAgain: false,
    shrinking: false,
    userKeyAt: 0,
  };
  TERMS.set(id, live);
  // Spawn at the host's size when it is visible; a hidden host keeps xterm's
  // 80x24 default rather than a measured sliver.
  syncSize(id, live);

  // Open the scrollback search box on the platform-idiomatic find key, caught
  // while the terminal is focused. macOS: Cmd+F (the shell uses Ctrl, so this is
  // free). Elsewhere: Ctrl+Shift+F, so the shell keeps Ctrl+F (readline
  // forward-char). Returning false stops xterm/the shell from also seeing it.
  term.attachCustomKeyEventHandler((e) => {
    if (e.type !== "keydown") return true;
    live.userKeyAt = Date.now();
    const isFind = IS_MAC
      ? e.metaKey && !e.shiftKey && !e.altKey && e.key.toLowerCase() === "f"
      : e.ctrlKey && e.shiftKey && !e.altKey && e.key.toLowerCase() === "f";
    if (isFind) {
      live.onFind?.();
      return false;
    }
    return true;
  });

  term.onData((data) => {
    const r = statusRec(id);
    r.keyAt = Date.now();
    void invoke("pty_write", { id, data });
  });
  term.onTitleChange((t) => {
    statusRec(id).title = t;
    emitStatus();
  });
  term.onBell(() => {
    statusRec(id).bellAt = Date.now();
    emitStatus();
  });

  (async () => {
    // Output streams over this channel from the moment the PTY spawns (or is
    // reattached), so a fresh shell's first prompt is never lost. Anything that
    // arrives before pty_connect returns is held, then written after the
    // replay: the screen is always replay first, then live, with no gap.
    let early: string[] | null = [];
    const output = new Channel<string>();
    output.onmessage = (data) => {
      if (TERMS.get(id) !== live) return;
      statusRec(id).lastOutput = Date.now();
      if (early) early.push(data);
      else term.write(data);
    };
    let res: { existed: boolean; buffer: string };
    try {
      res = await invoke<{ existed: boolean; buffer: string }>("pty_connect", {
        id,
        cwd,
        cols: term.cols,
        rows: term.rows,
        onOutput: output,
      });
    } catch (err) {
      if (TERMS.get(id) === live) {
        term.write(`\r\n\x1b[31mCould not start this terminal: ${String(err)}\x1b[0m\r\n`);
        signalReady();
      }
      return;
    }
    if (!TERMS.has(id)) {
      // Closed while connecting. The close's pty_kill ran before the PTY
      // existed, so end the shell we just spawned instead of orphaning it.
      if (!res.existed) void invoke("pty_kill", { id }).catch(() => {});
      return;
    }
    if (TERMS.get(id) !== live) return;
    if (res.existed && res.buffer) term.write(res.buffer);
    for (const data of early) term.write(data);
    early = null;
    live.connected = true;
    // Reconcile the PTY with the xterm as it is NOW (the host may have changed
    // size while connecting). On reattach this resize lands after the replay,
    // so the program's redraw streams into the correctly sized xterm.
    syncSize(id, live);
    // The first pane is connected + has its content → the layout is up. Tell the
    // launch splash it can hand off (idempotent; only the first pane matters).
    signalReady();
    if (res.existed) return;

    // Type text once the shell is READY, not after a fixed delay: a fixed
    // 700ms raced slow shell inits (p10k/nvm), and keystrokes sent mid-init
    // got partially eaten ("zsh: command not found: s,"). Ready = output went
    // quiet for a beat AND (on Unix) the shell owns the terminal, so no init
    // subprocess is still in the foreground. A 5s cap still types into a
    // silent or promptless shell. If the user starts typing first, nothing is
    // typed: a resume must never land in, or press Enter on, their command.
    const spawnedAt = Date.now();
    const typeWhenSettled = (data: string) => {
      const attempt = async () => {
        if (TERMS.get(id) !== live || live.userKeyAt > spawnedAt) return;
        const last = statusRec(id).lastOutput;
        const quiet = last > 0 && Date.now() - last > 350;
        const ready =
          quiet &&
          (IS_WINDOWS || (await invoke<boolean>("pty_shell_idle", { id }).catch(() => true)));
        if (TERMS.get(id) !== live || live.userKeyAt > spawnedAt) return;
        if (ready || Date.now() - spawnedAt > 5000) {
          void invoke("pty_write", { id, data });
        } else {
          window.setTimeout(attempt, 120);
        }
      };
      window.setTimeout(attempt, 300);
    };
    // Only on a fresh spawn, never on reattach: the one-shot startup command,
    // or (when there is none) the session-resume plan captured before the last
    // shutdown. Auto entries run; non-auto entries are pre-typed without Enter
    // so a restart never re-runs a side-effectful command by itself.
    if (command) {
      typeWhenSettled(`${command}\r`);
    } else {
      const entry = await takeResume(id);
      if (entry && TERMS.get(id) === live) {
        const prefix = entry.cwd && cwd !== entry.cwd ? `cd ${shellQuote(entry.cwd)} && ` : "";
        typeWhenSettled(`${prefix}${entry.cmd}${entry.auto ? "\r" : ""}`);
      }
    }
  })();

  return live;
}

export function TerminalPane({
  id,
  cwd,
  command,
}: {
  id: string;
  cwd?: string;
  command?: string;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const liveRef = useRef<LiveTerm | null>(null);
  const searchInputRef = useRef<HTMLInputElement>(null);
  const [searchOpen, setSearchOpen] = useState(false);
  const [query, setQuery] = useState("");
  const [caseSensitive, setCaseSensitive] = useState(false);
  const [results, setResults] = useState<{ index: number; count: number }>({ index: -1, count: 0 });

  useEffect(() => {
    const host = ref.current;
    if (!host) return;

    // Reuse the live terminal for this id (a remount just re-parents its DOM),
    // else create it. No reattach/replay happens on a remount → no duplication.
    let live = TERMS.get(id);
    if (live) {
      host.appendChild(live.el);
    } else {
      live = createLive(host, id, cwd, command);
    }
    const t = live;
    liveRef.current = t;
    t.onFind = () => setSearchOpen(true);
    t.term.focus();

    // Fit to THIS host. After a split/resize the host is a new size → one live
    // resize (shell redraws in place), not a remount-replay.
    const raf = requestAnimationFrame(() => syncSize(id, t));
    let resizeTimer: number | undefined;
    const ro = new ResizeObserver(() => {
      if (resizeTimer) window.clearTimeout(resizeTimer);
      resizeTimer = window.setTimeout(() => syncSize(id, t), 80);
    });
    ro.observe(host);
    const offDragEnd = onDividerDragEnd(() => syncSize(id, t));

    // Keep the match counter (n of m) in sync as the search addon reports it.
    const offResults = t.search.onDidChangeResults((r) =>
      setResults({ index: r.resultIndex, count: r.resultCount })
    );

    return () => {
      cancelAnimationFrame(raf);
      if (resizeTimer) window.clearTimeout(resizeTimer);
      ro.disconnect();
      offDragEnd();
      offResults.dispose();
      if (t.onFind) t.onFind = undefined;
      // Detach the terminal DOM but KEEP the instance + PTY alive across remounts;
      // disposeTerminal() (on an explicit pane close) is the only teardown.
      if (t.el.parentNode === host) host.removeChild(t.el);
    };
  }, [id, cwd, command]);

  // Focus the search field when the box opens.
  useEffect(() => {
    if (searchOpen) requestAnimationFrame(() => searchInputRef.current?.select());
  }, [searchOpen]);

  // Highlight all matches (amber) with the active one brighter, plus overview-
  // ruler ticks so matches are findable in long scrollback.
  const SEARCH_OPTS = {
    decorations: {
      matchBackground: "#f59e0b66",
      matchOverviewRuler: "#f59e0b",
      activeMatchBackground: "#f59e0b",
      activeMatchColorOverviewRuler: "#f59e0b",
    },
  };
  const findNext = (q = query) => {
    if (q) liveRef.current?.search.findNext(q, { caseSensitive, ...SEARCH_OPTS });
  };
  const findPrev = () => {
    if (query) liveRef.current?.search.findPrevious(query, { caseSensitive, ...SEARCH_OPTS });
  };
  const closeSearch = () => {
    setSearchOpen(false);
    setResults({ index: -1, count: 0 });
    liveRef.current?.search.clearDecorations();
    liveRef.current?.term.focus();
  };

  const findKeyLabel = IS_MAC ? "⌘F" : "Ctrl⇧F";

  return (
    <div className="relative h-full w-full" data-term-pane={id}>
      <div ref={ref} className="h-full w-full overflow-hidden p-2" />
      {searchOpen && (
        <div className="absolute right-2 top-2 z-20 flex items-center gap-1 rounded-md border border-border bg-popover/95 px-1.5 py-1 shadow-lg backdrop-blur">
          <Icon icon={Icons.search} size={13} className="ml-0.5 shrink-0 text-muted-foreground" />
          <input
            ref={searchInputRef}
            value={query}
            autoFocus
            spellCheck={false}
            placeholder={`Find in terminal (${findKeyLabel})`}
            onChange={(e) => {
              setQuery(e.target.value);
              findNext(e.target.value);
            }}
            onKeyDown={(e) => {
              if (e.key === "Enter") {
                e.preventDefault();
                if (e.shiftKey) findPrev();
                else findNext();
              } else if (e.key === "Escape") {
                e.preventDefault();
                closeSearch();
              }
            }}
            className="h-6 w-52 bg-transparent px-1 text-[12px] text-foreground outline-none placeholder:text-muted-foreground/70"
          />
          <span className="min-w-9 shrink-0 text-center text-[10px] tabular-nums text-muted-foreground">
            {results.count ? `${results.index + 1}/${results.count}` : query ? "0/0" : ""}
          </span>
          <button
            onClick={() => setCaseSensitive((v) => !v)}
            title="Match case"
            className={cn(
              "shrink-0 rounded px-1 py-0.5 text-[11px] font-medium",
              caseSensitive ? "bg-primary/20 text-primary" : "text-muted-foreground hover:bg-accent"
            )}
          >
            Aa
          </button>
          <button onClick={() => findPrev()} title="Previous (Shift+Enter)" className="shrink-0 rounded px-1 text-muted-foreground hover:bg-accent hover:text-foreground">
            {"↑"}
          </button>
          <button onClick={() => findNext()} title="Next (Enter)" className="shrink-0 rounded px-1 text-muted-foreground hover:bg-accent hover:text-foreground">
            {"↓"}
          </button>
          <button onClick={closeSearch} title="Close (Esc)" className="shrink-0 rounded p-0.5 text-muted-foreground hover:bg-accent hover:text-foreground">
            <Icon icon={Icons.close} size={12} />
          </button>
        </div>
      )}
    </div>
  );
}
