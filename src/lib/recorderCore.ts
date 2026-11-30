// Flight recorder core logic: pure functions shared by the capture poller
// (src/lib/flightRecorder.ts), the replay dialog (RunReplay.tsx), and the HTML
// export (replayExport.ts). No Tauri imports, so it unit-tests in node.

/** One timeline event, as persisted in ~/.even/recordings/<run_id>.jsonl. */
export type RecEvent = {
  /** "start" | "term" | "resume" | "end" | "capped" */
  kind: string;
  /** epoch ms */
  ts: number;
  /** terminal chunk (kind "term") */
  data?: string;
  /** start fields */
  agent?: string;
  identity?: string;
  task?: string;
  cwd?: string;
  branch?: string | null;
  base?: string | null;
  /** resize fields (kind "resize") */
  cols?: number;
  rows?: number;
  /** nav fields (kind "nav") */
  tab?: string;
  url?: string;
  /** tool fields (kind "tool") */
  name?: string;
  summary?: string;
  risky?: boolean;
  /** end fields */
  status?: string;
  reason?: string;
  diff?: { files: number; insertions: number; deletions: number } | null;
};

// ---------- redaction ----------

// Conservative secret-shaped patterns, redacted from terminal chunks BEFORE
// they are persisted. Labels show up in the replay as [REDACTED:<label>].
// Order matters: the private-key block runs first so its body is never
// partially matched by the narrower token patterns.
const SECRET_PATTERNS: [RegExp, string][] = [
  // PEM private key blocks. An unterminated block (still printing when the
  // chunk was cut) is redacted to the end of the chunk.
  [
    /-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----[\s\S]*?(?:-----END [A-Z0-9 ]*PRIVATE KEY-----|$)/g,
    "private-key",
  ],
  // OpenAI / Anthropic style keys: sk-..., sk-ant-..., sk-proj-...
  [/\bsk-[A-Za-z0-9_-]{16,}/g, "api-key"],
  // GitHub tokens: classic (ghp_), oauth (gho_), user (ghu_), server (ghs_),
  // refresh (ghr_), and fine-grained (github_pat_).
  [/\b(?:ghp|gho|ghu|ghs|ghr)_[A-Za-z0-9]{20,}/g, "github-token"],
  [/\bgithub_pat_[A-Za-z0-9_]{20,}/g, "github-token"],
  // AWS access key ids.
  [/\bAKIA[0-9A-Z]{16}\b/g, "aws-key"],
  // Slack tokens: xoxb-, xoxa-, xoxp-, xoxr-, xoxs-.
  [/\bxox[baprs]-[A-Za-z0-9-]{10,}/g, "slack-token"],
  // JWTs (three base64url segments starting with eyJ).
  [/\beyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{5,}/g, "jwt"],
];

/** Replace secret-shaped substrings with [REDACTED:<label>]. Idempotent. */
export function redactSecrets(text: string): string {
  let out = text;
  for (const [re, label] of SECRET_PATTERNS) {
    out = out.replace(re, `[REDACTED:${label}]`);
  }
  return out;
}

// ---------- terminal snapshot diffing ----------

/** How much of the previous snapshot's tail is used to re-anchor after the
 * backend's ring buffer drops its front. */
export const DELTA_ANCHOR = 256;

/**
 * The text appended between two consecutive snapshots of a pane's capped ring
 * buffer. Fast path: cur extends prev. When the ring dropped its front, the
 * tail of prev is located inside cur and everything after it is the new
 * output. If no overlap is found (full rotation between polls), the whole
 * current snapshot is returned so output is never silently lost; a repeated
 * anchor can at worst duplicate a small stretch, which replay tolerates.
 */
export function terminalDelta(prev: string, cur: string): string {
  if (!prev) return cur;
  if (cur === prev) return "";
  if (cur.startsWith(prev)) return cur.slice(prev.length);
  const anchor = prev.slice(-DELTA_ANCHOR);
  if (anchor) {
    const idx = cur.indexOf(anchor);
    if (idx >= 0) return cur.slice(idx + anchor.length);
  }
  return cur;
}

// ---------- recording parsing + timeline ----------

/** Parse a JSONL recording, tolerating blank/corrupt lines, sorted by ts.
 * Terminal chunks get a second redaction pass (idempotent) so a secret that
 * straddled two capture chunks in an old recording still can't render. */
export function parseRecording(jsonl: string): RecEvent[] {
  const events: RecEvent[] = [];
  for (const line of jsonl.split("\n")) {
    const t = line.trim();
    if (!t) continue;
    try {
      const v = JSON.parse(t) as RecEvent;
      if (v && typeof v === "object" && typeof v.kind === "string" && typeof v.ts === "number") {
        if (v.kind === "term" && typeof v.data === "string") v.data = redactSecrets(v.data);
        // Tool summaries are raw commands / MCP arguments from the hook, so
        // they get the same redaction terminal output does.
        if (v.kind === "tool" && typeof v.summary === "string") v.summary = redactSecrets(v.summary);
        events.push(v);
      }
    } catch {
      // skip corrupt line
    }
  }
  events.sort((a, b) => a.ts - b.ts);
  return events;
}

/** Idle between two recorded events above this cap replays as exactly this much
 * time. The recording keeps real timestamps; only the replay clock compresses,
 * so a run that sat idle for an hour between outputs replays as a 2s pause
 * instead of an hour of empty terminal. */
export const IDLE_CAP_MS = 2000;


// ---------- terminal geometry ----------

const DEFAULT_COLS = 100;
const DEFAULT_ROWS = 30;

/** Strip ANSI/OSC so a line can be measured and pattern-matched as displayed.
 * Matching the raw line does not work: TUI agents emit colour escapes BETWEEN
 * the glyphs of a box border, so the border is only contiguous once stripped. */
function visibleText(line: string): string {
  return line
    .replace(/\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)/g, "")
    .replace(/\x1b\[[0-9;?]*[ -/]*[@-~]/g, "")
    .replace(/\x1b[78]/g, "")
    .replace(/\r/g, "");
}

/** Infer the terminal width of a recording that predates `resize` events.
 *
 * TUI agents (opencode, codex) draw a full-width box border, so the widest
 * box-drawing run is the column count they were drawn for. Falling back to the
 * widest visible line is close enough for line-oriented output, where width
 * only affects wrapping. Capped so one pathological line can't produce a
 * terminal thousands of columns wide. */
export function inferCols(chunks: { data: string }[]): number {
  // A TUI's outermost frame spans the full terminal, so the terminal width is
  // the WIDEST border it drew; narrower borders are nested boxes, which is why
  // the most common width is the wrong answer.
  //
  // Deliberately errs wide. Replaying into a terminal narrower than the output
  // was drawn for re-wraps every line and destroys the layout, which is the bug
  // this exists to fix. Replaying into a wider one just leaves space on the
  // right, and the replay scales to fit anyway.
  const borders: number[] = [];
  const plain: number[] = [];
  for (const c of chunks) {
    for (const raw of c.data.split("\n")) {
      const clean = visibleText(raw);
      const w = clean.length;
      if (w < 20 || w > 400) continue;
      // Any glyph from the Box Drawing block marks a frame line. Two traps
      // here, both hit while building this: a run of dashes is not a reliable
      // signal (opencode frames with corners and padding, not a solid rule),
      // and the rounded corners it actually uses sit at U+256D-U+2570, above
      // the sharp-corner range.
      if (/[\u2500-\u257f]/.test(clean)) borders.push(w);
      else plain.push(w);
    }
  }
  if (borders.length) return Math.max(...borders);
  if (plain.length) {
    // No TUI borders (line-oriented output, e.g. Claude Code): width only
    // affects wrapping, and the 90th percentile keeps one runaway line from
    // defining the terminal.
    plain.sort((a, b) => a - b);
    const p90 = plain[Math.min(plain.length - 1, Math.floor(plain.length * 0.9))];
    return Math.min(400, Math.max(40, p90));
  }
  return DEFAULT_COLS;
}

export type Timeline = {
  events: RecEvent[];
  /** terminal chunks only, sorted by ts; `vt` is the compressed replay-clock offset */
  chunks: { ts: number; vt: number; data: string }[];
  /** PTY geometry over replay time, earliest first. Always non-empty: with no
   * recorded `resize` events the width is inferred from the output itself. */
  geometry: { vt: number; cols: number; rows: number }[];
  /** true when `geometry` was inferred rather than recorded (old recordings) */
  geometryInferred: boolean;
  /** lifecycle + milestone events (everything that isn't a terminal chunk) */
  marks: (RecEvent & { vt: number })[];
  start: number;
  end: number;
  /** compressed (idle-capped) replay length in ms; at least 1 so scrubber math never divides by zero */
  duration: number;
  /** raw wall-clock span in ms (what the run actually took) */
  wallDuration: number;
  startEvent?: RecEvent;
  endEvent?: RecEvent;
};

export function buildTimeline(events: RecEvent[]): Timeline {
  // Compressed replay clock: each inter-event gap counts for at most IDLE_CAP_MS.
  const vts: number[] = [];
  let vt = 0;
  let prevTs = events.length ? events[0].ts : 0;
  for (const e of events) {
    vt += Math.min(Math.max(0, e.ts - prevTs), IDLE_CAP_MS);
    prevTs = e.ts;
    vts.push(vt);
  }
  const chunks: Timeline["chunks"] = [];
  const marks: Timeline["marks"] = [];
  events.forEach((e, i) => {
    if (e.kind === "term" && typeof e.data === "string") {
      chunks.push({ ts: e.ts, vt: vts[i], data: e.data });
    } else {
      marks.push({ ...e, vt: vts[i] });
    }
  });
  // Geometry track: recorded resizes when we have them, otherwise one inferred
  // entry so an old recording still replays at a sane width instead of the
  // replay pane's arbitrary one.
  const geometry: Timeline["geometry"] = [];
  events.forEach((e, i) => {
    if (e.kind === "resize" && e.cols && e.rows) {
      geometry.push({ vt: vts[i], cols: e.cols, rows: e.rows });
    }
  });
  const geometryInferred = geometry.length === 0;
  if (geometryInferred) {
    geometry.push({ vt: 0, cols: inferCols(chunks), rows: DEFAULT_ROWS });
  }

  const startEvent = events.find((e) => e.kind === "start");
  const endEvent = [...events].reverse().find((e) => e.kind === "end");
  const start = events.length ? events[0].ts : 0;
  const end = events.length ? events[events.length - 1].ts : 0;
  return {
    events,
    chunks,
    marks,
    geometry,
    geometryInferred,
    start,
    end,
    duration: Math.max(1, vt),
    wallDuration: Math.max(1, end - start),
    startEvent,
    endEvent,
  };
}

/** All terminal text at or before replay-clock offset `t` ms, concatenated in order. */
export function termTextUntil(tl: Timeline, t: number): string {
  let out = "";
  for (const c of tl.chunks) {
    if (c.vt > t) break;
    out += c.data;
  }
  return out;
}

/** "1h 04m" / "4m 12s" / "38s" for a millisecond span. */
export function formatDuration(ms: number): string {
  const s = Math.max(0, Math.round(ms / 1000));
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  if (m < 60) return `${m}m ${String(s % 60).padStart(2, "0")}s`;
  const h = Math.floor(m / 60);
  return `${h}h ${String(m % 60).padStart(2, "0")}m`;
}

/** Safe embed of a JSON value inside an inline <script> block. */
export function jsonForInlineScript(value: unknown): string {
  return JSON.stringify(value).replace(/<\//g, "<\\/").replace(/<!--/g, "<\\!--");
}

/** Minimal HTML escaping for text interpolated into the export template. */
export function escapeHtml(s: string): string {
  return s
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}
