import { useCallback, useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { HelperPerms, PermsRequest } from "@/lib/helperPerms";

// Live + historical agent runs, persisted by the backend (~/.even/agents.json)
// so they survive restarts. status: "live" | "idle" | "ended". Field names are
// snake_case (serde struct fields, as Tauri returns them).
export type AgentRunDto = {
  run_id: string;
  pane_id: string;
  agent_id: string;
  identity: string;
  cwd: string;
  /** The folder the agent was launched against (for folder-scoping the list). */
  repo_cwd: string;
  task: string;
  started_at: number;
  status: string;
  /** ms of the agent's last PTY output (drives idle/stuck). */
  last_activity: number;
  /** True for an orchestrator run (it supervises a team of workers). */
  orchestrator: boolean;
  /** Set only by launch/resume — the shell command to spawn the pane with. */
  command: string;
  worktree: string | null;
  branch: string | null;
  /** What this helper may touch, declared at launch (null only on old records). */
  perms?: HelperPerms | null;
  /** One compact line describing `perms`, for the helper's row. */
  perms_summary?: string;
};

export type AgentDisplayStatus = "live" | "idle" | "stuck" | "ended";

// An idle agent that has produced no output for this long is surfaced as
// "stuck" — worth a look (wedged, waiting on a gate, or quietly done).
const STUCK_AFTER_MS = 3 * 60_000;

/** Fold the backend status + activity recency into a display status. */
export function displayStatus(r: AgentRunDto, now: number): AgentDisplayStatus {
  if (r.status === "ended") return "ended";
  if (r.status === "idle") {
    return r.last_activity > 0 && now - r.last_activity > STUCK_AFTER_MS ? "stuck" : "idle";
  }
  return "live";
}

export const agentLaunch = (
  agentId: string,
  cwd: string,
  task: string,
  isolate: boolean,
  plan = false,
  perms?: PermsRequest,
  launcherRun?: string
) =>
  invoke<AgentRunDto>("agent_launch", {
    agentId,
    cwd,
    task,
    isolate,
    plan,
    perms: perms ?? null,
    launcherRun: launcherRun ?? null,
  });
export const agentOrchestrate = (agentId: string, cwd: string, goal: string) =>
  invoke<AgentRunDto>("agent_orchestrate", { agentId, cwd, goal });
export const agentStop = (runId: string) => invoke<void>("agent_stop", { runId });
export const agentResume = (runId: string) => invoke<AgentRunDto>("agent_resume", { runId });
export const agentDiscard = (runId: string) => invoke<void>("agent_discard", { runId });
export const agentList = () => invoke<AgentRunDto[]>("agent_list");

export function useAgentRuns() {
  const [runs, setRuns] = useState<AgentRunDto[]>([]);
  // The backend is the source of truth (it persists + reconciles on startup +
  // runs the live/idle watchdog); re-fetch after any mutation or watchdog tick.
  // This hook lives in the app root, so only adopt a list that actually changed:
  // a new-but-equal array re-rendered the entire app on every watchdog tick.
  const lastRef = useRef("");
  const refresh = useCallback(() => {
    void agentList()
      .then((next) => {
        const key = JSON.stringify(next);
        if (key === lastRef.current) return;
        lastRef.current = key;
        setRuns(next);
      })
      .catch(() => {});
  }, []);
  useEffect(() => {
    refresh();
  }, [refresh]);
  // The watchdog emits "agents-changed" when a status flips (live <-> idle).
  useEffect(() => {
    let un: (() => void) | undefined;
    let alive = true;
    listen("agents-changed", () => refresh()).then((f) => (alive ? (un = f) : f()));
    return () => {
      alive = false;
      un?.();
    };
  }, [refresh]);
  const byPane = (paneId: string) => runs.find((r) => r.pane_id === paneId);
  return { runs, refresh, byPane };
}
