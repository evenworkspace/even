// Even EA: the user's executive assistant (frontend side).
// Backend: src-tauri/src/ea/. Design: docs/even-ea-design.md.

import { EA_ID } from "@/lib/eaId";
import { askMain, IS_ASSISTANT_WINDOW, isDetached, openAssistantWindow, showMainWindow } from "@/lib/assistantWindow";
import { agentLabel } from "@/lib/codingAgents";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useState, useSyncExternalStore } from "react";
import { agentModels } from "@/lib/agentPackages";
import { getActiveThread, sendMessage, stopReply, useAgentChat } from "@/lib/agentChatStore";

export { EA_ID };

export type EaConfig = {
  name: string;
  userName: string;
  /** "female", "male", or "" (no gender). Set by asking the assistant. */
  gender: string;
  onboarded: boolean;
  agent: string;
  model: string;
  cwd: string;
  createdMs: number;
};

export type Schedule =
  | { kind: "daily"; time: string; days?: number[] }
  | { kind: "interval"; minutes: number }
  | { kind: "once"; atMs: number };

export type Routine = {
  id: string;
  name: string;
  task: string;
  schedule: Schedule;
  enabled: boolean;
  company: string;
  mission: string;
  createdMs: number;
  lastRunMs: number;
  nextRunMs: number;
  runs: number;
  lastResult: string;
  builtin: boolean;
  /** When the run in flight started (0 = none). One run at a time. */
  runningSinceMs?: number;
  /** The last fire skipped because a run was still going, and why. */
  lastSkipMs?: number;
  lastSkipReason?: string;
  /** Ordered items gone through on every run; `done` is this (or the last) run. */
  checklist?: CheckItem[];
};

export type CheckItem = { id: string; text: string; done: boolean; note: string; doneMs: number };

/** A routine's run is in flight (the backend stops counting after 3 hours). */
export const routineRunning = (r: Routine, now = Date.now()) =>
  !!r.runningSinceMs && now - r.runningSinceMs < 3 * 3_600_000;

export type Company = {
  id: string;
  name: string;
  description: string;
  domains: string[];
  emails: string[];
  space: string;
  folder: string;
  createdMs: number;
};

export type MissionStep = { id: string; title: string; owner: string; status: string; notes: string };
export type Mission = {
  id: string;
  title: string;
  goal: string;
  company: string;
  status: "planning" | "active" | "blocked" | "paused" | "done";
  plan: MissionStep[];
  team: { role: string; agent: string; installId: string }[];
  log: { ts: number; text: string }[];
  cadenceMinutes: number;
  routineId: string;
  createdMs: number;
  updatedMs: number;
  /** Measurable targets (missions from before targets have none). */
  targets?: Target[];
};

export type Measurement = { ts: number; value: number; note: string };
export type Target = {
  id: string;
  metric: string;
  target: number;
  unit: string;
  /** Local date "YYYY-MM-DD", or "". */
  deadline: string;
  start: number | null;
  current: number | null;
  updatedMs: number;
  history: Measurement[];
};

/** One entry of the run record (backend: src-tauri/src/ea/runs.rs). */
export type Run = {
  id: string;
  kind: "routine" | "mission" | "helper" | "task";
  name: string;
  refId: string;
  mission: string;
  trigger: "schedule" | "manual" | "user" | "assistant";
  startedMs: number;
  endedMs: number;
  /** How much of it was spent waiting for an approval. */
  waitedMs?: number;
  status: "running" | "ok" | "failed" | "skipped" | "cancelled";
  engine: string;
  model: string;
  summary: string;
  error: string;
  thread: string;
  messageIds: string[];
  checklist: { text: string; done: boolean; note: string }[];
  detail: string;
};
export type RunQuery = {
  text?: string;
  kind?: string;
  status?: string;
  refId?: string;
  mission?: string;
  day?: string;
  sinceMs?: number;
  untilMs?: number;
  limit?: number;
};
/** How a routine turn ended, closing its run record. */
export type RunResult = { runId: string; status: "ok" | "failed" | "cancelled"; error?: string; messageIds?: string[] };

export const eaConfigGet = () => invoke<EaConfig>("ea_config_get");
export const eaConfigSet = (patch: Partial<EaConfig>) => invoke<EaConfig>("ea_config_set", { patch });
export const eaRoutines = () => invoke<Routine[]>("ea_routines");
export const eaRoutineSet = (id: string, patch: Partial<Routine> & { schedule?: Schedule }) =>
  invoke<Routine>("ea_routine_set", { id, patch });
export const eaRoutineDelete = (id: string) => invoke<void>("ea_routine_delete", { id });
export const eaRoutineRun = (id: string) => invoke<Routine>("ea_routine_run", { id });
export const eaRoutineResult = (id: string, summary: string, run?: RunResult) =>
  invoke<void>("ea_routine_result", { id, summary, run: run ?? null });
export const eaRoutineChecklist = (id: string, edit: { items?: (string | { id: string; text: string })[] }) =>
  invoke<Routine>("ea_routine_checklist", { id, edit });
export const eaRuns = (query: RunQuery = {}) => invoke<Run[]>("ea_runs", { query });
export const eaRunGet = (id: string) => invoke<Run | null>("ea_run_get", { id });
export const eaMissionMeasure = (id: string, measurement: { target: string; value: number; note?: string }) =>
  invoke<Mission>("ea_mission_measure", { id, measurement });
export const eaRoutineCreate = (routine: { name: string; task: string; schedule: Schedule; company?: string; enabled?: boolean }) =>
  invoke<Routine>("ea_routine_create", { routine });
export const eaCompanies = () => invoke<Company[]>("ea_companies");
export const eaCompanyCreate = (company: Partial<Company> & { name: string }) => invoke<Company>("ea_company_create", { company });
export const eaCompanySet = (id: string, patch: Partial<Company>) => invoke<Company>("ea_company_set", { id, patch });
export const eaMissionDelete = (id: string) => invoke<void>("ea_mission_delete", { id });
export const eaCompanyDelete = (id: string) => invoke<void>("ea_company_delete", { id });
export const eaMissions = () => invoke<Mission[]>("ea_missions");
export const eaMissionSet = (
  id: string,
  patch: Partial<Omit<Mission, "targets">> & { targets?: Partial<Target>[]; removeTargets?: string[] },
) => invoke<Mission>("ea_mission_set", { id, patch });

// ---- view mode (Assistant / Workspace) -------------------------------------

export type ViewMode = "assistant" | "workspace";
const MODE_KEY = "even.view.mode.v1";
const modeSubs = new Set<() => void>();

function initialMode(): ViewMode {
  if (IS_ASSISTANT_WINDOW) return "assistant";
  try {
    const v = localStorage.getItem(MODE_KEY);
    if (v === "assistant" || v === "workspace") return v;
    // Nobody has chosen yet: open on the assistant, Even's front door. Moving
    // to the workspace is a choice, and is remembered.
    return "assistant";
  } catch {
    return "assistant";
  }
}

let mode: ViewMode = initialMode();

export function getMode(): ViewMode {
  return mode;
}

/** Show one of the two. With the assistant in its own window both are on
 *  screen already: the one asked for comes to the front. */
export function setMode(m: ViewMode) {
  if (IS_ASSISTANT_WINDOW) {
    if (m === "workspace") askMain({ do: "workspace" });
    return;
  }
  if (isDetached()) {
    if (m === "assistant") return void openAssistantWindow().catch(() => {});
    void showMainWindow();
  }
  switchMode(m);
}

/** Change what this window shows, and nothing else. */
export function switchMode(m: ViewMode) {
  if (m === mode) return;
  mode = m;
  try {
    localStorage.setItem(MODE_KEY, m);
  } catch {
    /* ignore */
  }
  modeSubs.forEach((f) => f());
}

export function useViewMode(): ViewMode {
  return useSyncExternalStore(
    (f) => {
      modeSubs.add(f);
      return () => void modeSubs.delete(f);
    },
    getMode,
    getMode,
  );
}

/** Open a company's context in the workspace: its folder (pinned and
 *  selected) and its browser Space. */
export function openCompany(c: Company) {
  setMode("workspace");
  window.setTimeout(() => {
    if (c.folder) {
      window.dispatchEvent(new CustomEvent("even:pin-folder", { detail: { path: c.folder, name: c.name } }));
      window.dispatchEvent(new CustomEvent("even:select-folder", { detail: c.folder }));
    }
    if (c.space) window.dispatchEvent(new CustomEvent("even:browser-show-space", { detail: c.space }));
  }, 120);
}

// ---- config ----------------------------------------------------------------

let cfg: EaConfig | null = null;
const cfgSubs = new Set<() => void>();
let cfgStarted = false;

function startCfg() {
  if (cfgStarted) return;
  cfgStarted = true;
  const set = (c: EaConfig) => {
    cfg = c;
    cfgSubs.forEach((f) => f());
  };
  void eaConfigGet().then(set).catch(() => {});
  void listen<EaConfig>("ea-config", (e) => set(e.payload));
}

export function useEaConfig(): EaConfig | null {
  startCfg();
  return useSyncExternalStore(
    (f) => {
      cfgSubs.add(f);
      return () => void cfgSubs.delete(f);
    },
    () => cfg,
    () => cfg,
  );
}

/** The assistant's pronoun as the user chose it; null = no gender (phrase
 *  around it instead of saying "it"). */
export function eaPronoun(c: EaConfig | null): "she" | "he" | null {
  return c?.gender === "female" ? "she" : c?.gender === "male" ? "he" : null;
}

export function eaName(c: EaConfig | null): string {
  return c?.name?.trim() || "Assistant";
}

// ---- talking to the assistant ----------------------------------------------

export function eaCwd(c: EaConfig | null): string | undefined {
  return c?.cwd?.trim() || undefined;
}

/** The user's messages go to the chat on screen; what comes from elsewhere
 *  (Telegram, the phone, other agents) to the main one, unless `thread` says
 *  which chat it belongs to. */
export function sendToEa(
  text: string,
  channel: "desktop" | "phone" | "telegram" | "routine" | "agent" = "desktop",
  attachments?: string[],
  routineId?: string,
  thread: string = channel === "desktop" ? getActiveThread(EA_ID) : EA_ID,
) {
  // The agent + model picked for the assistant (empty = the backend's
  // default), so the thread resumes that agent's own session and a follow-up
  // after a mid-task switch waits for the next turn instead of steering.
  sendMessage(thread, text, {
    channel,
    cwd: eaCwd(cfg),
    agent: cfg?.agent || undefined,
    model: cfg?.model || undefined,
    attachments: attachments?.length ? attachments : undefined,
    routineId,
  });
}

export function useEaChat(thread: string = EA_ID) {
  return useAgentChat(thread);
}

/** Start a routine run in its own background thread of the assistant: the
 *  same agent, model and folder as the main conversation, its own process. */
export function sendRoutineRun(threadKey: string, prompt: string, routineId: string) {
  sendMessage(threadKey, prompt, {
    channel: "routine",
    cwd: eaCwd(cfg),
    agent: cfg?.agent || undefined,
    model: cfg?.model || undefined,
    routineId,
  });
}

/** Stop a chat's running turn. Agent updates waiting behind it are dropped and
 *  the user's own waiting messages go on hold, so nothing starts the moment it stops.
 *  Routine runs work in their own threads and keep going; each has its own
 *  stop. */
export async function stopEa(thread: string = EA_ID) {
  await stopReply(thread);
}

// ---- live lists --------------------------------------------------------------

function useLive<T>(load: () => Promise<T>, event: string, initial: T): [T, () => void] {
  const [v, setV] = useState<T>(initial);
  const refresh = () => void load().then(setV).catch(() => {});
  useEffect(() => {
    refresh();
    const un = listen(event, refresh);
    const t = window.setInterval(refresh, 30000);
    return () => {
      void un.then((f) => f());
      window.clearInterval(t);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  return [v, refresh];
}

export type RunningTask = { runId: string; paneId: string; task: string; createdMs: number };
export type FinishedTask = { runId: string; paneId: string; task: string; thread?: string; state: string; startedMs: number; finishedMs: number };
export type Tasks = { running: RunningTask[]; finished: FinishedTask[] };
export const eaTasks = () => invoke<Tasks>("ea_tasks");
export const eaTaskDismiss = (runId: string) => invoke<void>("ea_task_dismiss", { runId });
export const useTasks = () => useLive<Tasks>(eaTasks, "ea-tasks-changed", { running: [], finished: [] });

export const useRoutines = () => useLive<Routine[]>(eaRoutines, "ea-routines-changed", []);
export const useCompanies = () => useLive<Company[]>(eaCompanies, "ea-companies-changed", []);
export const useMissions = () => useLive<Mission[]>(eaMissions, "ea-missions-changed", []);

/** The run record, live: refreshed whenever a run starts or ends. */
export function useRuns(query: RunQuery): [Run[], () => void] {
  const [v, setV] = useState<Run[]>([]);
  const key = JSON.stringify(query);
  useEffect(() => {
    let alive = true;
    const load = () =>
      void eaRuns(JSON.parse(key) as RunQuery)
        .then((r) => alive && setV(r))
        .catch(() => {});
    load();
    const un = listen("ea-runs-changed", load);
    const t = window.setInterval(load, 30000);
    return () => {
      alive = false;
      void un.then((f) => f());
      window.clearInterval(t);
    };
  }, [key]);
  return [v, () => void eaRuns(JSON.parse(key) as RunQuery).then(setV).catch(() => {})];
}

export function describeSchedule(s: Schedule): string {
  if (s.kind === "interval") {
    if (s.minutes % 1440 === 0) return `every ${s.minutes / 1440} day${s.minutes === 1440 ? "" : "s"}`;
    if (s.minutes % 60 === 0) return `every ${s.minutes / 60} hour${s.minutes === 60 ? "" : "s"}`;
    return `every ${s.minutes} min`;
  }
  if (s.kind === "once") return `once, ${new Date(s.atMs).toLocaleString()}`;
  const names = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
  const days = s.days ?? [];
  let when = "every day";
  if (days.length === 5 && [1, 2, 3, 4, 5].every((d) => days.includes(d))) when = "weekdays";
  else if (days.length) when = days.map((d) => names[d]).join(", ");
  return `${when} at ${s.time}`;
}

// ---- switching the assistant's agent/model from the phone or Telegram ----

const agentName = (a: string) => agentLabel(a);

/** `/model` and `/agent` typed on the phone or in Telegram to the assistant.
 *  Returns the reply to show (markdown), or null when the text is not one of
 *  them (it then goes to the assistant as a message). The choice is the same
 *  one the desktop picker sets, so all three surfaces stay in step. */
export async function eaRemoteCommand(raw: string): Promise<string | null> {
  const m = raw.trim().match(/^\/(model|agent)(?:@\S+)?(?:\s+(.*))?$/i);
  if (!m) return null;
  const which = m[1].toLowerCase();
  const arg = (m[2] || "").trim();
  const catalog = await agentModels(EA_ID).catch(() => []);
  if (!catalog.length) return "No coding agent is installed on this computer.";
  const c = await eaConfigGet().catch(() => null);
  const curAgent = catalog.find((a) => a.agent === c?.agent)?.agent ?? catalog[0].agent;
  const curModels = catalog.find((a) => a.agent === curAgent)?.models ?? [];
  const curModel = curModels.find((x) => x.id === (c?.model ?? ""))?.label ?? "Auto";
  const now = `Now: **${agentName(curAgent)} · ${curModel}**`;

  if (which === "agent") {
    if (!arg) {
      const list = catalog.map((a, i) => `${i + 1}. ${agentName(a.agent)}${a.agent === curAgent ? " (current)" : ""}`).join("\n");
      return `${now}\n\n${list}\n\nSend /agent 2 or /agent codex to switch.`;
    }
    const q = arg.toLowerCase();
    const n = Number(q);
    const pick = Number.isInteger(n) && n >= 1 && n <= catalog.length
      ? catalog[n - 1]
      : catalog.find((a) => a.agent === q || agentName(a.agent).toLowerCase().includes(q));
    if (!pick) return `No agent matches "${arg}". Send /agent to see the list.`;
    await eaConfigSet({ agent: pick.agent, model: "" });
    return `Switched to **${agentName(pick.agent)} · Auto**. It takes effect from your next message.`;
  }

  // /model: the current agent's models, or any agent's model by id or name.
  if (!arg) {
    const list = curModels.map((x, i) => `${i + 1}. ${x.label}${x.label === curModel ? " (current)" : ""}`).join("\n");
    return `${now}\n\n${list}\n\nSend /model 2 or a model name to switch. /agent changes the agent.`;
  }
  const q = arg.toLowerCase();
  const n = Number(q);
  let agent = curAgent;
  let model = Number.isInteger(n) && n >= 1 && n <= curModels.length ? curModels[n - 1] : undefined;
  if (!model) {
    for (const a of [catalog.find((x) => x.agent === curAgent)!, ...catalog.filter((x) => x.agent !== curAgent)]) {
      const hit = a.models.find((x) => x.id.toLowerCase() === q) ?? a.models.find((x) => x.label.toLowerCase().includes(q));
      if (hit) {
        agent = a.agent;
        model = hit;
        break;
      }
    }
  }
  if (!model) return `No model matches "${arg}". Send /model to see the list.`;
  await eaConfigSet({ agent, model: model.id });
  return `Switched to **${agentName(agent)} · ${model.label}**. It takes effect from your next message.`;
}
