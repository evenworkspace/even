// Display helpers for the run record and mission targets (pure, tested).
// The backend's own versions live in src-tauri/src/ea/runs.rs and missions.rs;
// progress here must match `missions::progress`.

import type { Run, Target } from "@/lib/ea";

export const RUN_STATUS: Record<Run["status"], string> = {
  running: "Running",
  ok: "Done",
  failed: "Failed",
  skipped: "Skipped",
  cancelled: "Cancelled",
};

export const RUN_TRIGGER: Record<Run["trigger"], string> = {
  schedule: "on schedule",
  manual: "run by you",
  user: "you asked",
  assistant: "started by your assistant",
};

export const RUN_KIND: Record<Run["kind"], string> = {
  routine: "Routine",
  mission: "Mission",
  helper: "Helper",
  task: "Background task",
};

/** "45s", "3m 10s", "1h 5m". */
export function formatDuration(ms: number): string {
  const s = Math.max(0, Math.round(ms / 1000));
  if (s < 60) return `${s}s`;
  const m = Math.floor(s / 60);
  if (m < 60) return s % 60 ? `${m}m ${s % 60}s` : `${m}m`;
  const h = Math.floor(m / 60);
  return m % 60 ? `${h}h ${m % 60}m` : `${h}h`;
}

/** One line under a run's name: when, how long, how it started. */
export function runMeta(r: Run, now = Date.now()): string {
  const when = new Date(r.startedMs).toLocaleString([], { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit" });
  const parts = [when];
  if (r.status === "running") parts.push(`running ${formatDuration(now - r.startedMs)}`);
  else if (r.endedMs > r.startedMs) {
    // Time spent waiting for an approval is not the run's.
    parts.push(formatDuration(r.endedMs - r.startedMs - (r.waitedMs ?? 0)));
    if ((r.waitedMs ?? 0) >= 60_000) parts.push(`waited ${formatDuration(r.waitedMs!)} for you`);
  }
  parts.push(RUN_TRIGGER[r.trigger] ?? r.trigger);
  return parts.join(" · ");
}

/** What a run did, in one line: its summary, else its error, else its status. */
export function runLine(r: Run): string {
  if (r.status === "failed" || r.status === "skipped" || r.status === "cancelled") return r.error || r.summary || RUN_STATUS[r.status];
  return r.summary || (r.status === "running" ? "Working on it" : RUN_STATUS[r.status]);
}

export function formatNumber(v: number): string {
  if (Number.isInteger(v)) return v.toLocaleString();
  return (Math.round(v * 100) / 100).toLocaleString();
}

export function withUnit(v: number, unit: string): string {
  if (!unit) return formatNumber(v);
  if (unit === "%") return `${formatNumber(v)}%`;
  if (["$", "€", "£"].includes(unit)) return `${unit}${formatNumber(v)}`;
  return `${formatNumber(v)} ${unit}`;
}

/** Where the number started: the given start, else 0, else the first reading
 *  when the goal is to bring the number down. */
export function baseline(t: Target): number {
  if (t.start !== null && t.start !== undefined) return t.start;
  const first = t.history?.[0];
  return first && first.value > t.target ? first.value : 0;
}

/** 0 to 1, or null before the first reading. */
export function targetProgress(t: Target): number | null {
  if (t.current === null || t.current === undefined) return null;
  const base = baseline(t);
  if (Math.abs(t.target - base) < Number.EPSILON) {
    const reached = t.target >= base ? t.current >= t.target : t.current <= t.target;
    return reached ? 1 : 0;
  }
  return Math.min(1, Math.max(0, (t.current - base) / (t.target - base)));
}

/** Whole days from today (local) to a "YYYY-MM-DD" deadline; negative = overdue. */
export function daysLeft(deadline: string, now = Date.now()): number | null {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(deadline.trim());
  if (!m) return null;
  const due = new Date(Number(m[1]), Number(m[2]) - 1, Number(m[3])).getTime();
  const d = new Date(now);
  const today = new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime();
  return Math.round((due - today) / 86_400_000);
}

/** "due Jan 31 · 53 days left" */
export function deadlineText(deadline: string, now = Date.now()): string {
  const n = daysLeft(deadline, now);
  if (n === null) return "";
  const [y, mo, d] = deadline.split("-").map(Number);
  const date = new Date(y, mo - 1, d).toLocaleDateString([], { month: "short", day: "numeric" });
  const left = n < 0 ? `${-n} day${n === -1 ? "" : "s"} late` : n === 0 ? "due today" : `${n} day${n === 1 ? "" : "s"} left`;
  return n === 0 ? `due ${date}, today` : `due ${date} · ${left}`;
}

/** "120 of 500 users" or "Target 500 users". */
export function targetValueText(t: Target): string {
  if (t.current === null || t.current === undefined) return `Target ${withUnit(t.target, t.unit)}`;
  // A word unit is said once ("120 of 500 users"); symbols stay on both ("$120 of $500").
  const word = !!t.unit && !["%", "$", "€", "£"].includes(t.unit);
  return `${word ? formatNumber(t.current) : withUnit(t.current, t.unit)} of ${withUnit(t.target, t.unit)}`;
}

/** Plain one-liner for small surfaces (the phone): "Signups: 120 of 500 users (24%), due Jan 31". */
export function targetSummary(t: Target, now = Date.now()): string {
  const p = targetProgress(t);
  const due = t.deadline ? deadlineText(t.deadline, now) : "";
  return `${t.metric}: ${targetValueText(t)}${p === null ? "" : ` (${Math.round(p * 100)}%)`}${due ? `, ${due}` : ""}`;
}
