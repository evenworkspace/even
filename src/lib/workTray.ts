// The bar on top of the assistant's message box: everything that runs or ran
// in the background, in one list (src/components/WorkTray.tsx). Background
// tasks, agents at work, detached jobs and routines each keep their own
// record; here they become rows that look the same. Pure data.

import type { ChatMessage } from "@/lib/agentChat";
import type { BgTask } from "@/lib/agentPackages";
import type { FinishedTask, RunningTask } from "@/lib/ea";
import { addDismissed, type EaJob } from "@/lib/eaJobs";

export type TrayState = "running" | "waiting" | "failed" | "stopped" | "done";

export type TraySource =
  | { kind: "task"; id: string }
  | { kind: "notice"; id: string }
  | { kind: "routine"; id: string }
  | { kind: "waiting" }
  | { kind: "job"; job: EaJob }
  | { kind: "agent"; task: RunningTask }
  | { kind: "agentDone"; task: FinishedTask };

export type TrayRow = {
  key: string;
  state: TrayState;
  title: string;
  /** Where it works (a branch), or how it ended when the mark does not say. */
  note: string;
  /** Counts up while it runs. */
  startedMs?: number;
  /** How long it took. */
  tookMs?: number;
  /** Why it failed or stopped. */
  why: string;
  source: TraySource;
};

export type TrayInput = {
  tasks: BgTask[];
  notices: ChatMessage[];
  routines: { id: string; name: string; startedMs?: number; queued?: boolean }[];
  /** Runs and updates waiting for the reply being written. */
  waiting: string[];
  jobs: EaJob[];
  agents: { running: RunningTask[]; finished: FinishedTask[] };
};

const ORDER: TrayState[] = ["running", "waiting", "failed", "stopped", "done"];

function taskTitle(kind: string): string {
  if (kind.includes("bash")) return "Shell command";
  if (kind.includes("agent")) return "Helper agent";
  return "Background task";
}

function took(from?: number, to?: number): number | undefined {
  return from && to && to >= from ? to - from : undefined;
}

export function trayRows(i: TrayInput): TrayRow[] {
  const rows: TrayRow[] = [
    ...i.routines.map((r): TrayRow => ({
      key: `routine:${r.id}`,
      state: r.queued ? "waiting" : "running",
      title: r.name,
      note: r.queued ? "waiting for another routine" : "routine",
      startedMs: r.queued ? undefined : r.startedMs,
      why: "",
      source: { kind: "routine", id: r.id },
    })),
    ...i.tasks.map((t): TrayRow => ({
      key: `task:${t.id}`,
      state: "running",
      title: t.description || taskTitle(t.kind),
      note: "",
      startedMs: t.started_ms || undefined,
      why: "",
      source: { kind: "task", id: t.id },
    })),
    ...i.agents.running.map((t): TrayRow => ({
      key: `agent:${t.runId}`,
      state: "running",
      title: t.task || "Agent at work",
      note: "agent",
      startedMs: t.createdMs || undefined,
      why: "",
      source: { kind: "agent", task: t },
    })),
    ...i.jobs.map((j): TrayRow => ({
      key: `job:${j.id}@${j.startedMs}`,
      state: j.status === "died" ? "failed" : j.status,
      title: j.title,
      note: j.status === "died" ? "ended without a report" : j.branch,
      startedMs: j.status === "running" ? j.startedMs : undefined,
      tookMs: j.status === "running" ? undefined : took(j.startedMs, j.endedMs),
      why: "",
      source: { kind: "job", job: j },
    })),
    ...i.waiting.map((w, n): TrayRow => ({
      key: `waiting:${n}:${w}`,
      state: "waiting",
      title: w,
      note: "after this reply",
      why: "",
      source: { kind: "waiting" },
    })),
    // Newest first, like the jobs.
    ...[...i.notices].reverse().flatMap((m): TrayRow[] => {
      const n = m.notice;
      if (n?.kind !== "task") return [];
      const state: TrayState = n.status === "failed" ? "failed" : n.status === "finished" ? "done" : "stopped";
      const title = n.description || n.summary || "Background task";
      return [
        {
          key: `notice:${m.id}`,
          state,
          title,
          note: "",
          tookMs: n.durationMs,
          why: state !== "done" && n.summary !== title ? n.summary : "",
          source: { kind: "notice", id: m.id },
        },
      ];
    }),
    ...i.agents.finished.map((t): TrayRow => ({
      key: `agent:${t.runId}`,
      state: "done",
      title: t.task || "Agent",
      note: "agent",
      tookMs: took(t.startedMs, t.finishedMs),
      why: "",
      source: { kind: "agentDone", task: t },
    })),
  ];
  return rows.sort((a, b) => ORDER.indexOf(a.state) - ORDER.indexOf(b.state));
}

/** In the bar the good news comes before the bad, which stands out in red. */
const COUNT_ORDER: TrayState[] = ["running", "waiting", "done", "stopped", "failed"];

/** "1 running", "2 done", "1 failed". */
export function trayCounts(rows: TrayRow[]): { state: TrayState; text: string }[] {
  return COUNT_ORDER.flatMap((state) => {
    const n = rows.filter((r) => r.state === state).length;
    return n ? [{ state, text: `${n} ${state}` }] : [];
  });
}

/** Can the user clear this row (it is over)? */
export const isOver = (r: TrayRow) => r.state !== "running" && r.state !== "waiting";

// ---- tasks that ended in this chat ----

/** The chat keeps a line for every background task that ended. The tray shows
 *  those since the message before the user's last one: what they came back to
 *  stays through a question about it, and an old chat does not fill the bar. */
export function trayNotices(messages: ChatMessage[], cleared: readonly string[]): ChatMessage[] {
  const gone = new Set(cleared);
  const out: ChatMessage[] = [];
  let asked = 0;
  for (let i = messages.length - 1; i >= 0 && asked < 2; i--) {
    const m = messages[i];
    if (isOwnMessage(m)) asked += 1;
    else if (m.notice?.kind === "task" && !gone.has(m.id)) out.push(m);
  }
  return out.reverse();
}

/** A message the user wrote (not a routine's trigger or an agent's update). */
function isOwnMessage(m: ChatMessage): boolean {
  if (m.role !== "user" || m.routineRun) return false;
  const first = m.parts[0];
  return !(first?.type === "text" && /^\[(Routine|Agent update): /.test(first.text));
}

const CLEARED_KEY = "even.ea.tray.cleared.v1";

export function loadCleared(): string[] {
  try {
    const v: unknown = JSON.parse(localStorage.getItem(CLEARED_KEY) || "[]");
    return Array.isArray(v) ? v.filter((x): x is string => typeof x === "string") : [];
  } catch {
    return [];
  }
}

export function saveCleared(ids: string[]) {
  try {
    localStorage.setItem(CLEARED_KEY, JSON.stringify(ids));
  } catch {
    /* storage full: the rows come back next launch */
  }
}

export const clearIds = (list: string[], ids: string[]) => ids.reduce(addDismissed, list);
