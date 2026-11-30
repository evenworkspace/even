// Self-contained HTML export of a run recording: one file, zero external
// references, opens from disk in any browser. The real xterm.js (plus its CSS
// and the fit addon) is inlined so the replay renders TUI output faithfully;
// the timeline events ride along as inline JSON driven by a tiny player.
//
// Everything interpolated into the template is escaped: text via escapeHtml,
// JSON via jsonForInlineScript (which neutralizes "</script>" and "<!--").

import xtermJs from "@xterm/xterm/lib/xterm.js?raw";
import xtermCss from "@xterm/xterm/css/xterm.css?raw";
import {
  buildTimeline,
  escapeHtml,
  formatDuration,
  jsonForInlineScript,
  type RecEvent,
} from "./recorderCore";

export type ExportMeta = {
  agent: string;
  identity: string;
  task: string;
  branch?: string | null;
  startedAt: number;
};

/** File name for a run's export: even-run-<agent>-<date>.html */
export function exportFileName(agent: string, startedAt: number): string {
  const d = new Date(startedAt || Date.now());
  const date = `${d.getFullYear()}-${String(d.getMonth() + 1).padStart(2, "0")}-${String(
    d.getDate()
  ).padStart(2, "0")}`;
  return `even-run-${agent || "agent"}-${date}.html`;
}

export function buildExportHtml(meta: ExportMeta, events: RecEvent[]): string {
  const tl = buildTimeline(events);
  const end = tl.endEvent;
  const diff = end?.diff;
  const outcome = end ? `ended (${end.reason ?? "stopped"})` : "no end recorded";
  const diffText = diff
    ? `${diff.files} file${diff.files === 1 ? "" : "s"} changed, +${diff.insertions} -${diff.deletions}`
    : "";
  const when = new Date(meta.startedAt || tl.start).toLocaleString();

  // Embed the built timeline (with the idle-compressed vt clock), not raw events,
  // so the exported file replays activity instead of hours of empty terminal.
  const metaJson = jsonForInlineScript({ start: tl.start, duration: tl.duration });
  const chunksJson = jsonForInlineScript(tl.chunks);
  const marksJson = jsonForInlineScript(tl.marks);
  // Geometry too: the export had the same bug the panel did, fitting the
  // terminal to the viewer's window instead of the width the output was drawn
  // for, which re-wrapped every TUI redraw.
  const geometryJson = jsonForInlineScript(tl.geometry);

  return `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>Even run replay: ${escapeHtml(meta.identity)}</title>
<style>${xtermCss}</style>
<style>
  :root { color-scheme: dark; }
  * { box-sizing: border-box; }
  body {
    margin: 0; background: #0b0f14; color: #cbd5e1;
    font: 13px/1.5 ui-sans-serif, system-ui, -apple-system, "Segoe UI", sans-serif;
    display: flex; flex-direction: column; height: 100vh;
  }
  header { padding: 14px 18px 10px; border-bottom: 1px solid #1e293b; flex: none; }
  .row { display: flex; align-items: baseline; gap: 10px; flex-wrap: wrap; }
  .brand { font-size: 11px; letter-spacing: .12em; text-transform: uppercase; color: #64748b; }
  h1 { font-size: 15px; margin: 2px 0 4px; color: #f1f5f9; font-weight: 600; }
  .meta { font-size: 12px; color: #94a3b8; }
  .meta b { color: #cbd5e1; font-weight: 500; }
  .pill { display: inline-block; padding: 1px 8px; border: 1px solid #334155; border-radius: 999px;
          font-size: 11px; color: #94a3b8; }
  #screen { flex: 1; min-height: 0; padding: 10px 14px; background: #0b0f14; }
  #term { width: 100%; height: 100%; }
  footer { flex: none; border-top: 1px solid #1e293b; padding: 10px 18px 12px; }
  .controls { display: flex; align-items: center; gap: 10px; }
  button {
    background: #1e293b; color: #e2e8f0; border: 1px solid #334155; border-radius: 6px;
    padding: 4px 12px; font-size: 12px; cursor: pointer; min-width: 64px;
  }
  button:hover { background: #273449; }
  .scrub { position: relative; flex: 1; height: 24px; display: flex; align-items: center; }
  input[type=range] { width: 100%; accent-color: #38bdf8; }
  .mark { position: absolute; top: 0; width: 2px; height: 6px; background: #f59e0b; pointer-events: none; }
  #elapsed { font-variant-numeric: tabular-nums; font-size: 12px; color: #94a3b8; min-width: 130px; text-align: right; }
  .note { margin-top: 6px; font-size: 11px; color: #475569; }
  #rail { margin-top: 8px; display: flex; gap: 14px; flex-wrap: wrap; font-size: 11px; color: #94a3b8; }
  #rail span { cursor: pointer; } #rail span:hover { color: #e2e8f0; }
  #rail i { font-style: normal; color: #f59e0b; margin-right: 4px; }
</style>
</head>
<body>
<header>
  <div class="row">
    <span class="brand">Even flight recorder</span>
    <span class="pill">${escapeHtml(meta.agent)}</span>
    ${meta.branch ? `<span class="pill">${escapeHtml(meta.branch)}</span>` : ""}
    <span class="pill">${escapeHtml(outcome)}</span>
  </div>
  <h1>${escapeHtml(meta.task || meta.identity)}</h1>
  <div class="meta">
    <b>${escapeHtml(meta.identity)}</b>
    &nbsp;started ${escapeHtml(when)}
    &nbsp;ran <b>${escapeHtml(formatDuration(tl.wallDuration))}</b>
    ${diffText ? `&nbsp;<b>${escapeHtml(diffText)}</b>` : ""}
  </div>
</header>
<div id="screen"><div id="term"></div></div>
<footer>
  <div class="controls">
    <button id="play">Play</button>
    <button id="speed" title="Playback speed">16x</button>
    <div class="scrub"><input id="slider" type="range" min="0" max="1" step="1" value="0"><div id="marks"></div></div>
    <span id="elapsed"></span>
  </div>
  <div id="rail"></div>
  <div class="note">Recorded locally by Even. Secret-shaped strings were redacted before this file was written.</div>
</footer>
<script>${xtermJs}</script>
<script>
var META = ${metaJson};
var CHUNKS = ${chunksJson};
var MARKS = ${marksJson};
var GEOMETRY = ${geometryJson};
(function () {
  var chunks = CHUNKS;
  var marks = MARKS;
  var start = META.start, duration = Math.max(1, META.duration);
  var term = new Terminal({
    fontSize: 13, lineHeight: 1.05, disableStdin: true, scrollback: 20000, convertEol: false,
    fontFamily: 'ui-monospace, SFMono-Regular, Menlo, Consolas, monospace',
    theme: {
      background: "#0b0f14", foreground: "#cbe0f0", cursor: "#38bdf8",
      selectionBackground: "#1e3a5f", black: "#1e293b", red: "#f87171", green: "#4ade80",
      yellow: "#facc15", blue: "#38bdf8", magenta: "#c084fc", cyan: "#22d3ee", white: "#cbd5e1",
      brightBlack: "#475569", brightRed: "#f87171", brightGreen: "#4ade80", brightYellow: "#facc15",
      brightBlue: "#38bdf8", brightMagenta: "#c084fc", brightCyan: "#22d3ee", brightWhite: "#f8fafc"
    }
  });
  var host = document.getElementById("term");
  term.open(host);
  // Size from the RECORDING, never from this window: the output was drawn for a
  // specific column count and re-wrapping it destroys TUI layout. Fit by font
  // size (crisp at any width) rather than scaling the canvas (blurry).
  function applyGeometry(t) {
    var g = GEOMETRY[0];
    for (var i = 0; i < GEOMETRY.length; i++) {
      if (GEOMETRY[i].vt <= t) g = GEOMETRY[i]; else break;
    }
    if (g && (term.cols !== g.cols || term.rows !== g.rows)) {
      try { term.resize(g.cols, g.rows); } catch (e) {}
    }
    fitFont();
  }
  function fitFont() {
    var avail = host.clientWidth;
    if (!avail) return;
    var px = avail / (term.cols * 0.6);
    var next = Math.round(Math.min(15, Math.max(9.5, px)) * 2) / 2;
    if (term.options.fontSize !== next) term.options.fontSize = next;
  }
  applyGeometry(0);
  window.addEventListener("resize", fitFont);

  var slider = document.getElementById("slider");
  var playBtn = document.getElementById("play");
  var speedBtn = document.getElementById("speed");
  var elapsed = document.getElementById("elapsed");
  var marksEl = document.getElementById("marks");
  var rail = document.getElementById("rail");
  slider.max = String(duration);

  var SPEEDS = [1, 4, 16, 64];
  var speedIdx = 2, t = 0, written = 0, playing = false;

  function fmt(ms) {
    var s = Math.max(0, Math.round(ms / 1000));
    if (s < 60) return s + "s";
    var m = Math.floor(s / 60);
    if (m < 60) return m + "m " + String(s % 60).padStart(2, "0") + "s";
    return Math.floor(m / 60) + "h " + String(m % 60).padStart(2, "0") + "m";
  }
  function markLabel(m) {
    if (m.kind === "start") return "start";
    if (m.kind === "resume") return "resumed";
    if (m.kind === "capped") return "recording capped";
    if (m.kind === "tool") return m.name || "tool";
    if (m.kind === "nav") return (m.url || "").replace(/^https?:\/\//, "").slice(0, 48) || "navigated";
    if (m.kind === "end") return "end (" + (m.reason || m.status || "ended") + ")";
    return m.kind;
  }
  marks.forEach(function (m) {
    var d = document.createElement("div");
    d.className = "mark";
    d.style.left = ((m.vt / duration) * 100) + "%";
    marksEl.appendChild(d);
    var s = document.createElement("span");
    s.innerHTML = "<i>\\u25cf</i>";
    // Wall-clock offset in the label; the replay clock is idle-compressed.
    s.appendChild(document.createTextNode(markLabel(m) + " +" + fmt(m.ts - start)));
    s.onclick = function () { seek(m.vt); };
    rail.appendChild(s);
  });

  function idxFor(time) {
    var i = 0;
    while (i < chunks.length && chunks[i].vt <= time) i++;
    return i;
  }
  function sync() {
    slider.value = String(Math.round(t));
    elapsed.textContent = fmt(t) + " / " + fmt(duration);
    playBtn.textContent = playing ? "Pause" : "Play";
    speedBtn.textContent = SPEEDS[speedIdx] + "x";
  }
  function seek(nt) {
    t = Math.max(0, Math.min(duration, nt));
    var target = idxFor(t);
    if (target < written) { term.reset(); written = 0; }
    // Match the width the upcoming chunks were drawn at before writing them.
    applyGeometry(t);
    for (; written < target; written++) term.write(chunks[written].data);
    sync();
  }
  setInterval(function () {
    if (!playing) return;
    t += 100 * SPEEDS[speedIdx];
    var next = chunks[written];
    if (next) {
      var gap = next.vt - t;
      if (gap > 0 && gap / SPEEDS[speedIdx] > 800) t = next.vt;
    } else if (t >= duration) { t = duration; playing = false; }
    seek(t);
  }, 100);

  playBtn.onclick = function () {
    if (!playing && t >= duration) seek(0);
    playing = !playing;
    sync();
  };
  speedBtn.onclick = function () { speedIdx = (speedIdx + 1) % SPEEDS.length; sync(); };
  slider.oninput = function () { playing = false; seek(Number(slider.value)); };

  seek(0);
})();
</script>
</body>
</html>
`;
}
