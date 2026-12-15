import { useEffect, useMemo, useRef, useState } from "react";
import { Terminal as XTerm } from "@xterm/xterm";
import "@xterm/xterm/css/xterm.css";
import { Icon, Icons } from "@/components/icons";
import { Button } from "@/components/ui/button";
import { useEscape, useOverlay } from "@/lib/overlay";
import { isDark, loadMode } from "@/lib/theme";
import { getActiveTheme, monoWithGlyphs, terminalPalettes } from "@/lib/themes/engine";
import type { AgentRunDto } from "@/lib/agentRuns";
import { recordingExport, recordingRead } from "@/lib/flightRecorder";
import { revealDownload } from "@/lib/downloads";
import {
  buildTimeline,
  formatDuration,
  parseRecording,
  type Timeline,
  type RecEvent,
} from "@/lib/recorderCore";
import { buildExportHtml, exportFileName } from "@/lib/replayExport";
import { plainError } from "@/lib/plainError";

// Replay an ended agent run from its flight recording: a scrubbable timeline
// whose terminal pane retypes the captured output as you move through it, an
// event rail with the run's milestones, and a one-click export to a single
// self-contained HTML file anyone can open in a plain browser.

const SPEEDS = [1, 4, 16, 64];

function markLabel(m: RecEvent): string {
  switch (m.kind) {
    case "start":
      return "start";
    case "resume":
      return "resumed";
    case "capped":
      return "recording capped";
    case "tool":
      return m.name ?? "tool";
    case "nav":
      // Host + path is what reads well on a rail; the full url is on hover.
      return (m.url ?? "").replace(/^https?:\/\//, "").slice(0, 48) || "navigated";
    case "end":
      return `end (${m.reason ?? m.status ?? "ended"})`;
    default:
      return m.kind;
  }
}

export function RunReplay({ run, onClose }: { run: AgentRunDto; onClose: () => void }) {
  useOverlay(true);
  useEscape(onClose);
  const [timeline, setTimeline] = useState<Timeline | null>(null);
  const [loaded, setLoaded] = useState(false);
  const [time, setTime] = useState(0);
  const [playing, setPlaying] = useState(false);
  const [speedIdx, setSpeedIdx] = useState(2);
  const [exportState, setExportState] = useState<{ path?: string; error?: string } | null>(null);

  const hostRef = useRef<HTMLDivElement | null>(null);
  const termRef = useRef<XTerm | null>(null);
  // Chunks written to the terminal so far; seeking backwards resets + rewrites.
  const writtenRef = useRef(0);
  const timeRef = useRef(0);
  const playingRef = useRef(false);
  const speedRef = useRef(SPEEDS[2]);
  playingRef.current = playing;
  speedRef.current = SPEEDS[speedIdx];

  useEffect(() => {
    let alive = true;
    recordingRead(run.run_id)
      .then((jsonl) => {
        if (!alive) return;
        setTimeline(buildTimeline(parseRecording(jsonl)));
        setLoaded(true);
      })
      .catch(() => alive && setLoaded(true));
    return () => {
      alive = false;
    };
  }, [run.run_id]);

  const hasRecording = !!timeline && timeline.events.length > 0;

  // Mount the terminal once the recording is known to exist.
  useEffect(() => {
    if (!hasRecording || !hostRef.current || termRef.current) return;
    const dark = isDark(loadMode());
    const term = new XTerm({
      fontFamily: monoWithGlyphs(getActiveTheme().fonts.mono),
      fontSize: 12.5,
      lineHeight: 1.05,
      theme: terminalPalettes(getActiveTheme())[dark ? "dark" : "light"],
      // Light mode: 256-color/truecolor grays and dim text are dark-tuned and
      // wash out on a light background; let xterm enforce readable contrast
      // (same treatment as TerminalPane). Dark mode stays untouched.
      minimumContrastRatio: dark ? 1 : 4.5,
      disableStdin: true,
      scrollback: 20000,
      allowProposedApi: true,
    });
    term.open(hostRef.current);
    termRef.current = term;
    // Sizing is driven by the RECORDING, not by this pane: the output was drawn
    // for a specific column count (a TUI redraws its whole screen on resize), so
    // re-wrapping it here is what garbled opencode replays. The terminal is set
    // to the recorded geometry and scaled to fit, which keeps the layout the
    // agent actually produced.
    const ro = new ResizeObserver(() => applyScale());
    ro.observe(hostRef.current);
    return () => {
      ro.disconnect();
      term.dispose();
      termRef.current = null;
      writtenRef.current = 0;
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [hasRecording]);

  // Scale the recorded-size terminal so it fills the available width without
  // re-wrapping. Shrinks to fit a narrow pane; also grows a narrow recording so
  // a 66-column run does not sit in a sliver of a wide pane.
  const applyScale = () => {
    const host = hostRef.current;
    const term = termRef.current;
    if (!host || !term) return;
    const avail = host.clientWidth;
    if (!avail) return;
    // Fit by FONT SIZE, not a CSS transform: the terminal keeps its recorded
    // column count either way, but scaling the canvas down blurs the glyphs
    // (a 230-column recording squeezed into the pane rendered ~6px and was
    // unreadable). Sizing the font renders crisply at any width.
    //
    // A monospace advance width is ~0.6em; the floor keeps text legible and
    // lets the host scroll horizontally instead of shrinking past it, and the
    // ceiling stops a narrow recording from rendering comically large.
    const px = avail / (term.cols * 0.6);
    const next = Math.round(Math.min(15, Math.max(9.5, px)) * 2) / 2;
    if (term.options.fontSize !== next) {
      term.options.fontSize = next;
    }
  };

  // Apply the geometry in force at replay time `t`.
  const applyGeometry = (t: number) => {
    const tl = timeline;
    const term = termRef.current;
    if (!tl || !term) return;
    let g = tl.geometry[0];
    for (const cand of tl.geometry) {
      if (cand.vt <= t) g = cand;
      else break;
    }
    if (!g) return;
    if (term.cols !== g.cols || term.rows !== g.rows) {
      try {
        term.resize(g.cols, g.rows);
      } catch {
        /* xterm rejects absurd sizes; keep the current one */
      }
      applyScale();
    }
  };

  const seek = (nt: number) => {
    const tl = timeline;
    const term = termRef.current;
    if (!tl || !term) return;
    const t = Math.max(0, Math.min(tl.duration, nt));
    let target = 0;
    while (target < tl.chunks.length && tl.chunks[target].vt <= t) target++;
    if (target < writtenRef.current) {
      term.reset();
      writtenRef.current = 0;
    }
    // A resize mid-run means the agent redrew at a new width; match it before
    // writing the chunks that were drawn for it.
    applyGeometry(t);
    for (; writtenRef.current < target; writtenRef.current++) {
      term.write(tl.chunks[writtenRef.current].data);
    }
    timeRef.current = t;
    setTime(t);
  };

  // Size the terminal the moment the recording is parsed, so the very first
  // frame is already at the recorded width instead of the pane's.
  useEffect(() => {
    if (!timeline || !termRef.current) return;
    applyGeometry(0);
    applyScale();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [timeline]);

  // Playback clock: advances virtual time and skips long idle gaps so replay
  // stays snappy regardless of how long the agent sat thinking.
  useEffect(() => {
    if (!hasRecording) return;
    const iv = setInterval(() => {
      if (!playingRef.current || !timeline) return;
      let t = timeRef.current + 100 * speedRef.current;
      const next = timeline.chunks[writtenRef.current];
      if (next) {
        // The timeline clock is already idle-compressed (IDLE_CAP_MS); this only
        // hops the residual capped pauses at 1x.
        const gap = next.vt - t;
        if (gap > 0 && gap / speedRef.current > 800) t = next.vt;
      } else if (t >= timeline.duration) {
        t = timeline.duration;
        setPlaying(false);
      }
      seek(t);
    }, 100);
    return () => clearInterval(iv);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [hasRecording, timeline]);

  const meta = useMemo(() => {
    const startEv = timeline?.startEvent;
    const endEv = timeline?.endEvent;
    const diff = endEv?.diff;
    return {
      outcome: endEv ? `ended (${endEv.reason ?? "stopped"})` : run.status,
      diffText: diff
        ? `${diff.files} file${diff.files === 1 ? "" : "s"} changed, +${diff.insertions} -${diff.deletions}`
        : null,
      task: startEv?.task ?? run.task,
    };
  }, [timeline, run]);

  const doExport = async () => {
    if (!timeline) return;
    setExportState(null);
    try {
      const html = buildExportHtml(
        {
          agent: run.agent_id,
          identity: run.identity,
          task: meta.task,
          branch: run.branch,
          startedAt: run.started_at,
        },
        timeline.events
      );
      const path = await recordingExport(exportFileName(run.agent_id, run.started_at), html);
      setExportState({ path });
    } catch (e) {
      setExportState({ error: plainError(e) });
    }
  };

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 backdrop-blur-sm"
      onMouseDown={onClose}
    >
      <div
        className="flex h-[88vh] w-[1500px] max-w-[96vw] flex-col overflow-hidden rounded-xl border border-border bg-popover shadow-2xl"
        onMouseDown={(e) => e.stopPropagation()}
      >
        {/* header */}
        <div className="flex items-start gap-3 border-b border-border px-4 py-3">
          <div className="min-w-0 flex-1">
            <div className="flex items-center gap-2">
              <Icon icon={Icons.agents} size={14} className="shrink-0 text-primary" />
              <span className="truncate text-sm font-medium text-foreground" title={meta.task}>
                {meta.task || run.identity}
              </span>
            </div>
            <div className="mt-1 flex flex-wrap items-center gap-x-3 gap-y-0.5 text-[11.5px] text-muted-foreground">
              <span>{run.identity}</span>
              {run.branch && (
                <span className="rounded bg-accent px-1.5 py-px font-mono text-[10.5px]">
                  {run.branch}
                </span>
              )}
              <span>{meta.outcome}</span>
              {timeline && hasRecording && (
                <span>
                  ran {formatDuration(timeline.wallDuration)}
                  {timeline.duration < timeline.wallDuration - 1000 &&
                    ` · replay ${formatDuration(timeline.duration)} (idle trimmed)`}
                </span>
              )}
              {meta.diffText && <span className="text-foreground/80">{meta.diffText}</span>}
            </div>
          </div>
          {hasRecording && (
            <Button variant="outline" size="sm" onClick={() => void doExport()} title="Export a self-contained HTML replay">
              <Icon icon={Icons.download} size={13} className="mr-1" /> Export
            </Button>
          )}
          <button
            onClick={onClose}
            className="rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground"
          >
            <Icon icon={Icons.close} size={14} />
          </button>
        </div>

        {/* body */}
        {!loaded ? (
          <div className="flex flex-1 items-center justify-center text-sm text-muted-foreground">
            Loading recording...
          </div>
        ) : !hasRecording ? (
          <div className="flex flex-1 flex-col items-center justify-center gap-1 text-sm text-muted-foreground">
            <span>No recording for this run.</span>
            <span className="text-xs">Runs record automatically while they execute; this one predates the recorder or produced no output.</span>
          </div>
        ) : (
          <>
            <div className="min-h-0 flex-1 bg-background p-2">
              <div ref={hostRef} className="h-full w-full overflow-x-auto overflow-y-hidden" />
            </div>

            {/* controls */}
            <div className="border-t border-border px-4 py-2.5">
              <div className="flex items-center gap-2.5">
                <Button
                  variant="outline"
                  size="sm"
                  className="w-9 px-0"
                  onClick={() => {
                    if (!playing && timeline && timeRef.current >= timeline.duration) seek(0);
                    setPlaying((p) => !p);
                  }}
                  title={playing ? "Pause" : "Play"}
                >
                  <Icon icon={playing ? Icons.pause : Icons.play} size={13} />
                </Button>
                <Button
                  variant="ghost"
                  size="sm"
                  className="w-10 px-0 font-mono text-[11px]"
                  onClick={() => setSpeedIdx((i) => (i + 1) % SPEEDS.length)}
                  title="Playback speed"
                >
                  {SPEEDS[speedIdx]}x
                </Button>
                <div className="relative flex-1">
                  <input
                    type="range"
                    min={0}
                    max={timeline!.duration}
                    step={1}
                    value={time}
                    onChange={(e) => {
                      setPlaying(false);
                      seek(Number(e.target.value));
                    }}
                    className="w-full accent-primary"
                  />
                  {timeline!.marks.map((m, i) => (
                    <div
                      key={i}
                      className="pointer-events-none absolute top-0 h-1.5 w-0.5 bg-warning"
                      style={{ left: `${(m.vt / timeline!.duration) * 100}%` }}
                    />
                  ))}
                </div>
                <span className="min-w-[120px] text-right font-mono text-[11px] tabular-nums text-muted-foreground">
                  {formatDuration(time)} / {formatDuration(timeline!.duration)}
                </span>
              </div>

              {/* event rail */}
              <div className="mt-1.5 flex flex-wrap items-center gap-x-4 gap-y-0.5">
                {timeline!.marks.map((m, i) => {
                  const passed = m.vt <= time;
                  return (
                    <button
                      key={i}
                      onClick={() => {
                        setPlaying(false);
                        seek(m.vt);
                      }}
                      title={m.summary || m.url || undefined}
                      className={`flex items-center gap-1 text-[11px] transition-colors ${
                        passed ? "text-foreground/80" : "text-muted-foreground"
                      } hover:text-foreground`}
                    >
                      <span
                        className={`h-1 w-1 rounded-full ${
                          m.kind === "tool" && m.risky
                            ? "bg-destructive"
                            : m.kind === "tool"
                              ? "bg-primary"
                              : m.kind === "nav"
                                ? "bg-info"
                                : "bg-warning"
                        }`}
                      />
                      {/* wall-clock offset: when it actually happened, not replay time */}
                      {markLabel(m)} +{formatDuration(m.ts - timeline!.start)}
                    </button>
                  );
                })}
              </div>

              {exportState?.path && (
                <div className="mt-1.5 flex items-center gap-2 text-[11.5px] text-success">
                  <span className="truncate">Exported to {exportState.path}</span>
                  <button
                    className="shrink-0 text-primary hover:underline"
                    onClick={() => void revealDownload(exportState.path!)}
                  >
                    Reveal
                  </button>
                </div>
              )}
              {exportState?.error && (
                <div className="mt-1.5 text-[11.5px] text-destructive">
                  Export failed: {exportState.error}
                </div>
              )}
            </div>
          </>
        )}
      </div>
    </div>
  );
}
