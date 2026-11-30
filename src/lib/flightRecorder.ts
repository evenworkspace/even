// Flight recorder capture: a light frontend poller that snapshots each live
// agent pane's terminal buffer, diffs consecutive snapshots, redacts
// secret-shaped strings, and appends the new output to the run's on-disk
// recording (~/.even/recordings/<run_id>.jsonl) via the backend. Lifecycle
// events (start/resume/end + git diff stat) are written by the backend's
// agent_run.rs hooks; this module only contributes terminal chunks.
//
// Capture is strictly best-effort: every step swallows errors, and a slow
// tick simply skips (no queueing), so recording can never break or slow a run.

import { useEffect, useRef } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { AgentRunDto } from "./agentRuns";
import { redactSecrets, terminalDelta } from "./recorderCore";

const POLL_MS = 3000;

export const recordingRead = (runId: string) => invoke<string>("recording_read", { runId });
export const recordingExists = (runIds: string[]) =>
  invoke<string[]>("recording_exists", { runIds });
export const recordingExport = (fileName: string, html: string) =>
  invoke<string>("recording_export", { fileName, html });

/** Poll live agent panes and append their new terminal output to disk. */
export function useFlightRecorder(runs: AgentRunDto[]) {
  const runsRef = useRef(runs);
  runsRef.current = runs;
  // Last snapshot per run_id, kept across ticks to diff against.
  const snaps = useRef(new Map<string, string>());
  // Last PTY geometry recorded per run_id ("<cols>x<rows>"). A pane that is
  // resized (or minimized and restored) makes a TUI agent redraw its whole
  // screen at the new width, so the replay has to know the width each chunk
  // was drawn for; without it a 234-column redraw replays wrapped into
  // whatever the replay pane happens to be, which garbles the output.
  const geom = useRef(new Map<string, string>());

  useEffect(() => {
    let busy = false;
    const tick = async () => {
      if (busy) return;
      busy = true;
      try {
        const live = runsRef.current.filter((r) => r.status !== "ended");
        const liveIds = new Set(live.map((r) => r.run_id));
        for (const id of [...snaps.current.keys()]) {
          if (!liveIds.has(id)) {
            snaps.current.delete(id);
            geom.current.delete(id);
          }
        }
        for (const r of live) {
          try {
            const cur = await invoke<string>("pty_snapshot", { id: r.pane_id });
            if (!cur) continue;
            const prev = snaps.current.get(r.run_id) ?? "";
            snaps.current.set(r.run_id, cur);
            const delta = terminalDelta(prev, cur);
            if (!delta) continue;
            // Stamp the geometry this output was drawn at, before the output
            // itself, and only when it changed.
            const events: Record<string, unknown>[] = [];
            try {
              const [cols, rows] = await invoke<number[]>("pty_size", { id: r.pane_id });
              const key = `${cols}x${rows}`;
              if (cols > 0 && rows > 0 && geom.current.get(r.run_id) !== key) {
                geom.current.set(r.run_id, key);
                events.push({ kind: "resize", ts: Date.now(), cols, rows });
              }
            } catch {
              // no size available: the chunk still records, the replay falls
              // back to inferring a width
            }
            events.push({ kind: "term", ts: Date.now(), data: redactSecrets(delta) });
            await invoke("recording_append", { runId: r.run_id, events });
          } catch {
            // pane not connected yet, or backend busy: try again next tick
          }
        }
      } finally {
        busy = false;
      }
    };
    const iv = setInterval(() => void tick(), POLL_MS);
    void tick();
    return () => clearInterval(iv);
  }, []);
}
