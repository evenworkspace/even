// Detached agent jobs: long builder runs the assistant starts outside Even
// (see src-tauri/src/ea/jobs.rs). The Assistant's background-task line shows
// each running one by name, and a quiet line for each that ended, until
// dismissed.

import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { BgTask } from "@/lib/agentPackages";
import { jobStageItem, type StageItem } from "@/lib/stage";

export type EaJobStatus = "running" | "done" | "failed" | "stopped" | "died";

export type EaJob = {
  id: string;
  title: string;
  kind: string;
  agent: string;
  branch: string;
  worktree: string;
  startedMs: number;
  status: EaJobStatus;
  /** When it ended (its report's time), else 0. */
  endedMs: number;
  hasReport: boolean;
  hasLog: boolean;
};

export const eaJobsList = () => invoke<EaJob[]>("ea_jobs");
export const eaJobStop = (id: string) => invoke<void>("ea_job_stop", { id });
export type EaJobFile = "report" | "log";
/** Open the report or log in the default app for its type. */
export const eaJobOpen = (id: string, what: EaJobFile) => invoke<void>("ea_job_open", { id, what });
/** The report or log text (capped by the backend: a report's start, a log's end). */
export const eaJobRead = (id: string, what: EaJobFile) =>
  invoke<{ text: string; truncated: boolean }>("ea_job_read", { id, what });

/** Read a job's report or log and hand it to the stage as an item. */
export async function showJobOnStage(job: Pick<EaJob, "id" | "title">, what: EaJobFile, show: (item: StageItem) => void) {
  const r = await eaJobRead(job.id, what);
  show(jobStageItem(job, what, typeof r?.text === "string" ? r.text : "", !!r?.truncated));
}

// ---- dismissing ended jobs ----

const DISMISS_KEY = "even:ea-jobs-dismissed";
const DISMISS_MAX = 100;

/** A job is one run of an id: a rerun of the same id shows again. */
export const jobRunKey = (j: Pick<EaJob, "id" | "startedMs">) => `${j.id}@${j.startedMs}`;

export function loadDismissed(): string[] {
  try {
    const v = JSON.parse(localStorage.getItem(DISMISS_KEY) || "[]");
    return Array.isArray(v) ? v.filter((x): x is string => typeof x === "string") : [];
  } catch {
    return [];
  }
}

export function addDismissed(list: string[], key: string): string[] {
  return [...list.filter((k) => k !== key), key].slice(-DISMISS_MAX);
}

function saveDismissed(list: string[]) {
  try {
    localStorage.setItem(DISMISS_KEY, JSON.stringify(list));
  } catch {
    /* storage full: the line just comes back next launch */
  }
}

/** What the indicator shows: running jobs (oldest first), then ended ones not
 *  dismissed (newest first). */
export function visibleJobs(jobs: EaJob[], dismissed: readonly string[]): EaJob[] {
  const gone = new Set(dismissed);
  const running = jobs.filter((j) => j.status === "running").sort((a, b) => a.startedMs - b.startedMs);
  const ended = jobs
    .filter((j) => j.status !== "running" && !gone.has(jobRunKey(j)))
    .sort((a, b) => (b.endedMs || b.startedMs) - (a.endedMs || a.startedMs));
  return [...running, ...ended];
}

/** Running jobs as phone background tasks (the pager's list already shows these). */
export function jobsAsBgTasks(jobs: EaJob[]): BgTask[] {
  return jobs
    .filter((j) => j.status === "running")
    .map((j) => ({
      id: `job:${j.id}`,
      kind: "job",
      description: j.branch ? `${j.title} · ${j.branch}` : j.title,
      started_ms: j.startedMs,
    }));
}

// ---- live list ----

const POLL_MS = 10_000;

/** The jobs, kept fresh while `active` (the Assistant view is showing): on
 *  the registry-change event, on window focus, and every 10 s while the
 *  window is visible (a job's process dying changes no file). */
export function useEaJobs(active: boolean, showOnStage?: (item: StageItem) => void) {
  const showRef = useRef(showOnStage);
  showRef.current = showOnStage;
  const [jobs, setJobs] = useState<EaJob[]>([]);
  const [dismissed, setDismissed] = useState<string[]>(loadDismissed);
  const [error, setError] = useState("");
  useEffect(() => {
    if (!error) return;
    const t = setTimeout(() => setError(""), 6000);
    return () => clearTimeout(t);
  }, [error]);
  const fail = useCallback((e: unknown) => setError(String((e as Error)?.message ?? e)), []);

  const refresh = useCallback(() => {
    void eaJobsList()
      .then((j) => setJobs(Array.isArray(j) ? j : []))
      .catch(() => {});
  }, []);

  useEffect(() => {
    if (!active) return;
    refresh();
    const un = listen("ea-jobs-changed", refresh);
    const onFocus = () => refresh();
    window.addEventListener("focus", onFocus);
    const t = setInterval(() => {
      if (document.visibilityState === "visible") refresh();
    }, POLL_MS);
    return () => {
      clearInterval(t);
      window.removeEventListener("focus", onFocus);
      void un.then((f) => f()).catch(() => {});
    };
  }, [active, refresh]);

  const dismiss = useCallback((j: EaJob) => {
    setDismissed((d) => {
      const next = addDismissed(d, jobRunKey(j));
      saveDismissed(next);
      return next;
    });
  }, []);

  const stop = useCallback(
    (id: string) => {
      void eaJobStop(id).catch(fail).finally(refresh);
    },
    [refresh, fail],
  );
  /** On the stage when there is one, else in the default app. */
  const open = useCallback(
    (id: string, what: EaJobFile) => {
      const show = showRef.current;
      const job = jobs.find((j) => j.id === id);
      if (show && job) void showJobOnStage(job, what, show).catch(fail);
      else void eaJobOpen(id, what).catch(fail);
    },
    [fail, jobs],
  );
  /** In the default app (the secondary action). */
  const openExternal = useCallback(
    (id: string, what: EaJobFile) => {
      void eaJobOpen(id, what).catch(fail);
    },
    [fail],
  );

  return { jobs: visibleJobs(jobs, dismissed), error, refresh, dismiss, stop, open, openExternal };
}
