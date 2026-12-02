// Even EA: the user's executive assistant (frontend side).
// Backend: src-tauri/src/ea/. Design: docs/even-ea-design.md.

import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useEffect, useState, useSyncExternalStore } from "react";
import { agentModels, killAgentProcess, listAgentProcesses } from "@/lib/agentPackages";
import { sendMessage, useAgentChat } from "@/lib/agentChatStore";

export const EA_ID = "ea";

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
};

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
};

export const eaConfigGet = () => invoke<EaConfig>("ea_config_get");
export const eaConfigSet = (patch: Partial<EaConfig>) => invoke<EaConfig>("ea_config_set", { patch });
export const eaRoutines = () => invoke<Routine[]>("ea_routines");
export const eaRoutineSet = (id: string, patch: Partial<Routine> & { schedule?: Schedule }) =>
  invoke<Routine>("ea_routine_set", { id, patch });
export const eaRoutineDelete = (id: string) => invoke<void>("ea_routine_delete", { id });
export const eaRoutineRun = (id: string) => invoke<Routine>("ea_routine_run", { id });
export const eaRoutineResult = (id: string, summary: string) => invoke<void>("ea_routine_result", { id, summary });
export const eaRoutineCreate = (routine: { name: string; task: string; schedule: Schedule; company?: string; enabled?: boolean }) =>
  invoke<Routine>("ea_routine_create", { routine });
export const eaCompanies = () => invoke<Company[]>("ea_companies");
export const eaCompanyCreate = (company: Partial<Company> & { name: string }) => invoke<Company>("ea_company_create", { company });
export const eaCompanySet = (id: string, patch: Partial<Company>) => invoke<Company>("ea_company_set", { id, patch });
export const eaMissionDelete = (id: string) => invoke<void>("ea_mission_delete", { id });
export const eaCompanyDelete = (id: string) => invoke<void>("ea_company_delete", { id });
export const eaMissions = () => invoke<Mission[]>("ea_missions");
export const eaMissionSet = (id: string, patch: Partial<Mission>) => invoke<Mission>("ea_mission_set", { id, patch });

// ---- view mode (Assistant / Workspace) -------------------------------------

export type ViewMode = "assistant" | "workspace";
const MODE_KEY = "even.view.mode.v1";
const modeSubs = new Set<() => void>();

function initialMode(): ViewMode {
  try {
    const v = localStorage.getItem(MODE_KEY);
    if (v === "assistant" || v === "workspace") return v;
    // A brand-new user (never saw the tour) starts in the Assistant: it is
    // Even's front door. Someone upgrading keeps their workspace and finds the
    // Assistant one click away.
    return localStorage.getItem("even.tourSeen.v1") ? "workspace" : "assistant";
  } catch {
    return "assistant";
  }
}

let mode: ViewMode = initialMode();

export function getMode(): ViewMode {
  return mode;
}

export function setMode(m: ViewMode) {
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

export function sendToEa(text: string, channel: "desktop" | "phone" | "telegram" | "routine" | "agent" = "desktop") {
  // The agent + model picked for the assistant (empty = the backend's
  // default), so the thread resumes that agent's own session and a follow-up
  // after a mid-task switch waits for the next turn instead of steering.
  sendMessage(EA_ID, text, { channel, cwd: eaCwd(cfg), agent: cfg?.agent || undefined, model: cfg?.model || undefined });
}

export function useEaChat() {
  return useAgentChat(EA_ID);
}

/** Stop the running turn (kills the assistant's agent process). */
export async function stopEa() {
  try {
    const procs = await listAgentProcesses(EA_ID);
    await Promise.all(procs.map((p) => killAgentProcess(EA_ID, p.pid).catch(() => {})));
  } catch {
    /* nothing running */
  }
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
export type FinishedTask = { runId: string; paneId: string; task: string; state: string; startedMs: number; finishedMs: number };
export type Tasks = { running: RunningTask[]; finished: FinishedTask[] };
export const eaTasks = () => invoke<Tasks>("ea_tasks");
export const eaTaskDismiss = (runId: string) => invoke<void>("ea_task_dismiss", { runId });
export const useTasks = () => useLive<Tasks>(eaTasks, "ea-tasks-changed", { running: [], finished: [] });

export const useRoutines = () => useLive<Routine[]>(eaRoutines, "ea-routines-changed", []);
export const useCompanies = () => useLive<Company[]>(eaCompanies, "ea-companies-changed", []);
export const useMissions = () => useLive<Mission[]>(eaMissions, "ea-missions-changed", []);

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

const AGENT_NAMES: Record<string, string> = { claude: "Claude Code", codex: "Codex", opencode: "OpenCode", grok: "Grok" };
const agentName = (a: string) => AGENT_NAMES[a] ?? a;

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
