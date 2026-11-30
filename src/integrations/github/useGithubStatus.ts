import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";

// Shared GitHub status: polls `github_status(repoCwd)` for a repo or an agent's
// worktree (whose HEAD is its branch), faster while a run is active. Used by the
// Git-panel CI surface and the per-agent CI badge.

export type Step = {
  job?: string;
  name?: string | null;
  status?: string | null; // queued | in_progress | completed
  conclusion?: string | null; // success | failure | skipped | cancelled | …
  number?: number;
};
export type Ci = {
  name?: string | null;
  status?: string | null; // queued | in_progress | completed
  conclusion?: string | null; // success | failure | cancelled | …
  html_url?: string;
  run_started_at?: string;
  steps_done?: number;
  steps_total?: number;
  steps?: Step[];
};
export type Pr = { number?: number; title?: string; draft?: boolean; html_url?: string };
export type Run = {
  id?: number;
  name?: string | null; // workflow name
  title?: string | null; // commit subject
  status?: string | null;
  conclusion?: string | null;
  event?: string | null; // push | pull_request | schedule | …
  created_at?: string | null;
  html_url?: string | null;
};
export type Deployment = {
  environment?: string | null;
  state?: string | null; // success | failure | error | in_progress | queued | pending | …
  created_at?: string | null;
  target_url?: string | null; // the live deployed URL
};
export type Release = {
  tag?: string | null;
  name?: string | null;
  published_at?: string | null;
  prerelease?: boolean | null;
  html_url?: string | null;
};
export type Cd = { deployment?: Deployment | null; release?: Release | null };
export type GhStatus = {
  available: boolean;
  reason?: string;
  repo?: string;
  branch?: string;
  ci?: Ci | null;
  pr?: Pr | null;
  cd?: Cd | null;
  runs?: Run[]; // recent Actions runs for this branch (newest first)
  ahead?: number | null; // local commits not pushed
  behind?: number | null; // upstream commits not pulled
  dirty?: number; // uncommitted working-tree changes
};

export type Tone = "ok" | "bad" | "run" | "muted";

// Label + tone for any workflow run/ci from its status + conclusion.
export function statusDisplay(
  status?: string | null,
  conclusion?: string | null
): { label: string; tone: Tone } {
  if (status === "completed") {
    if (conclusion === "success") return { label: "passed", tone: "ok" };
    if (conclusion === "failure" || conclusion === "timed_out")
      return { label: "failed", tone: "bad" };
    return { label: conclusion || "done", tone: "muted" };
  }
  if (status === "in_progress") return { label: "running", tone: "run" };
  return { label: status || "queued", tone: "muted" };
}

export function ciDisplay(ci: Ci): { label: string; tone: Tone } {
  return statusDisplay(ci.status, ci.conclusion);
}

export const TONE_TEXT: Record<Tone, string> = {
  ok: "text-primary",
  bad: "text-destructive",
  run: "text-amber-400",
  muted: "text-muted-foreground",
};
export const TONE_DOT: Record<Tone, string> = {
  ok: "bg-primary",
  bad: "bg-destructive",
  run: "bg-amber-400",
  muted: "bg-muted-foreground/50",
};

export const isCiActive = (ci?: Ci | null) =>
  !!ci && (ci.status === "in_progress" || ci.status === "queued");

// Tone for a single step's leading icon: spinner (run) for the active step,
// check (ok) / x (bad) for finished steps, muted circle for not-yet-started.
export function stepTone(s: Step): Tone {
  if (s.status === "in_progress") return "run";
  if (s.status === "completed") {
    if (s.conclusion === "success") return "ok";
    if (s.conclusion === "failure" || s.conclusion === "timed_out") return "bad";
    return "muted"; // skipped / cancelled / neutral
  }
  return "muted"; // queued / pending
}

// Tone for a deployment's state dot.
export function deployTone(state?: string | null): Tone {
  if (state === "success") return "ok";
  if (state === "failure" || state === "error") return "bad";
  if (state === "in_progress" || state === "queued" || state === "pending" || state === "waiting")
    return "run";
  return "muted";
}

// Compact relative time ("just now", "5m", "3h", "2d", "4mo", "1y") for CD rows.
export function relTime(iso?: string | null): string {
  if (!iso) return "";
  const t = Date.parse(iso);
  if (Number.isNaN(t)) return "";
  const s = Math.max(0, (Date.now() - t) / 1000);
  if (s < 60) return "just now";
  const m = s / 60;
  if (m < 60) return `${Math.floor(m)}m`;
  const h = m / 60;
  if (h < 24) return `${Math.floor(h)}h`;
  const dys = h / 24;
  if (dys < 30) return `${Math.floor(dys)}d`;
  const mo = dys / 30;
  if (mo < 12) return `${Math.floor(mo)}mo`;
  return `${Math.floor(mo / 12)}y`;
}

// Poll while a `repoCwd` is given; pass undefined to stop (and not poll at all).
export function useGithubStatus(repoCwd?: string) {
  const [st, setSt] = useState<GhStatus | null>(null);
  const timer = useRef<number | undefined>(undefined);
  useEffect(() => {
    if (!repoCwd) {
      setSt(null);
      return;
    }
    let alive = true;
    const tick = () => {
      invoke<GhStatus>("github_status", { repoCwd })
        .then((s) => {
          if (!alive) return;
          setSt(s);
          timer.current = window.setTimeout(tick, isCiActive(s.ci) ? 6000 : 20000);
        })
        .catch(() => {
          if (alive) timer.current = window.setTimeout(tick, 20000);
        });
    };
    tick();
    return () => {
      alive = false;
      window.clearTimeout(timer.current);
    };
  }, [repoCwd]);
  return st;
}
