// Routine runs in the background (pure parts, tested).
//
// A routine run works in its own thread of the assistant ("ea--rt_…"): its
// own agent process, started exactly like the assistant's main session (same
// install, so the same briefing, tools, MCP servers, run token and approval
// policy). The main thread only holds a marker message for it, which the
// Assistant draws as one collapsed row, so the main conversation never waits
// for a routine and never has its replies folded into one. The runtime
// (eaRuntime.ts) drives the runs; this file decides what it does.

import type { ChatMessage, RoutineRunRef } from "@/lib/agentChat";
import { routineNeedsYou, routineSummary, runReplies } from "@/lib/assistantDisplay";

/** At most this many routine runs work at once; later ones wait their turn
 *  (behind other routines, never in front of the chat). */
export const ROUTINE_MAX_CONCURRENT = 2;

/** Thread ids of routine runs start with this (the backend's `rt_` ids). */
const THREAD_ID_PREFIX = "rt_";
const EA = "ea";

/** The chat thread key a run works in, from the thread id the backend minted. */
export function routineThreadKey(threadId: string): string {
  return `${EA}--${threadId}`;
}

/** Is this thread key a routine run's thread. */
export function isRoutineThread(key: string): boolean {
  return key.startsWith(`${EA}--${THREAD_ID_PREFIX}`);
}

/** A thread id for a run when the backend sent none (an older backend). */
export function fallbackThreadId(runId: string): string {
  const base = (runId || `${Date.now().toString(36)}${Math.random().toString(36).slice(2, 8)}`).replace(/[^A-Za-z0-9_-]/g, "");
  return `${THREAD_ID_PREFIX}${base}`.slice(0, 64);
}

export type Marker = ChatMessage & { routineRun: RoutineRunRef };

/** The markers whose run may start now: queued ones, oldest first, filling
 *  the free slots under the cap. */
export function startable(markers: Marker[], max = ROUTINE_MAX_CONCURRENT): Marker[] {
  const running = markers.filter((m) => m.routineRun.state === "running").length;
  const free = Math.max(0, max - running);
  return markers.filter((m) => m.routineRun.state === "queued").slice(0, free);
}

/** Labels for the routine runs genuinely waiting behind other routine runs. */
export function queuedLabels(markers: Marker[]): string[] {
  return markers.filter((m) => m.routineRun.state === "queued").map((m) => m.routineRun.name);
}

/** What a run's thread looks like to the runtime. */
export type ThreadState = { ready: boolean; streaming: boolean; queue: number; bgTasks: number };

/** The run has stopped working: its thread is loaded, no turn streams, no
 *  turn waits, and nothing it started runs in the background. */
export function threadIdle(t: ThreadState): boolean {
  return t.ready && !t.streaming && t.queue === 0 && t.bgTasks === 0;
}

/** How a finished run's thread reads: its status, its line for the run
 *  record and the row, and whether it needs the user. `stopped`: the user
 *  stopped it. `inherited`: it was running when Even last quit. */
export type Outcome = {
  state: "done" | "failed" | "cancelled";
  status: "ok" | "failed" | "cancelled";
  summary: string;
  error?: string;
  needsYou: boolean;
  replies: ChatMessage[];
};

export function runOutcome(messages: ChatMessage[], opts: { stopped?: boolean; inherited?: boolean } = {}): Outcome {
  const replies = runReplies(messages);
  const needsYou = routineNeedsYou(replies);
  const last = [...replies].reverse().find((m) => !m.notice);
  if (opts.stopped) {
    const summary = "Stopped.";
    return { state: "cancelled", status: "cancelled", summary, error: summary, needsYou, replies };
  }
  if (!last) {
    const skip = replies.find((m) => m.notice?.kind === "skip");
    const summary = skip
      ? "Skipped, the same run was already going."
      : opts.inherited
        ? "Even closed before this run finished."
        : "No reply came back from the assistant.";
    return { state: "cancelled", status: "cancelled", summary, error: summary, needsYou: false, replies };
  }
  if (last.error) {
    const error = last.errorText || "The run failed.";
    return { state: "failed", status: "failed", summary: error, error, needsYou, replies };
  }
  return { state: "done", status: "ok", summary: routineSummary(replies) || "Done", needsYou, replies };
}

/** The message ids the run record keeps: the marker, then its replies. */
export function recordIds(marker: ChatMessage, replies: ChatMessage[]): string[] {
  return [marker.id, ...replies.map((m) => m.id)];
}
