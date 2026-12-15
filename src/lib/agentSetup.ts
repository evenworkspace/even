// Getting a coding agent running with one click (src-tauri/src/agent_setup.rs):
// install, sign in through the browser, and make it the assistant's agent.
// Shared by the assistant's first screen and the Coding agents dialog, so both
// show the same progress.
import { useSyncExternalStore } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { agentSpec } from "@/lib/codingAgents";
import { agentsRescan, refreshAgentItems } from "@/lib/agents";
import { checkAgentUpdates } from "@/lib/agentUpdates";
import { agentModels, type ModelInfo } from "@/lib/agentPackages";
import { eaConfigSet } from "@/lib/ea";
import { plainError } from "@/lib/plainError";

export type SetupAgent = { id: string; installed: boolean; signed_in: boolean | null };
type Found = { ready: boolean; agents: SetupAgent[] };

export type SetupStep = "node" | "agent" | "connect" | "sign-in" | "finish";
type Setup = {
  /** null until it is known. */
  ready: boolean | null;
  agents: SetupAgent[];
  /** The agent being set up, and where that is. */
  busy: string;
  step: SetupStep | "";
  percent: number | null;
  /** The sign-in page, once the agent has opened it. */
  page: string;
  errors: Record<string, string>;
};

let state: Setup = { ready: null, agents: [], busy: "", step: "", percent: null, page: "", errors: {} };
const listeners = new Set<() => void>();
const set = (next: Partial<Setup>) => {
  state = { ...state, ...next };
  listeners.forEach((l) => l());
};

export const useAgentSetup = () =>
  useSyncExternalStore(
    (l) => {
      listeners.add(l);
      return () => listeners.delete(l);
    },
    () => state,
  );

/** Agents with a sign-in of their own. OpenCode's free models need none. */
export const SIGNS_IN = new Set(["claude", "codex"]);

/** Whether Even can install this agent itself. */
export const canInstall = (id: string) => !!agentSpec(id)?.latest.startsWith("npm:");

export async function checkSetup() {
  try {
    const found = await invoke<Found>("agent_setup_state");
    set({ ready: found.ready, agents: found.agents });
  } catch {
    // Can't tell: never stand in the way of the composer.
    set({ ready: state.ready ?? true });
  }
}

/** Free OpenCode models whose provider keeps nothing and does not train on
 *  what it is sent (opencode.ai/docs/zen), best first. OpenCode's own default
 *  is not one of them. */
const PRIVATE_FREE = [/^opencode\/deepseek-.*-free$/, /^opencode\/hy\d.*-free$/];

export const privateFreeModel = (models: ModelInfo[]): string => {
  for (const want of PRIVATE_FREE) {
    const hit = models.find((m) => want.test(m.id));
    if (hit) return hit.id;
  }
  return "";
};

/** "Downloading what it needs, 40%" */
export function stepLabel(step: SetupStep | "", percent: number | null): string {
  switch (step) {
    case "node":
      return percent === null || percent >= 100 ? "Unpacking" : `Downloading, ${percent}%`;
    case "agent":
      return "Installing. This takes about a minute";
    case "connect":
      return "Connecting it to Even";
    case "sign-in":
      return "Waiting for you to sign in in your browser";
    case "finish":
      return "Almost done";
    default:
      return "Getting ready";
  }
}

let listening = false;
function hear() {
  if (listening) return;
  listening = true;
  void listen<{ id: string; step: SetupStep; percent: number | null }>("agent-setup", ({ payload: p }) => {
    if (p.id === state.busy) set({ step: p.step, percent: p.percent });
  });
  void listen<{ id: string; url: string }>("agent-sign-in", ({ payload: p }) => {
    if (p.id === state.busy) set({ page: p.url });
  });
}

/** Install `id` if needed and sign in if it asks for it. With `use`, the
 *  assistant then runs on it. Resolves true when it is ready. */
export async function setUpAgent(id: string, use: boolean): Promise<boolean> {
  if (state.busy) return false;
  hear();
  const { [id]: _, ...errors } = state.errors;
  set({ busy: id, step: "", percent: null, page: "", errors });
  let cancelled = false;
  try {
    await invoke("agent_install", { id });
    if (SIGNS_IN.has(id)) {
      await checkSetup();
      if (state.agents.find((a) => a.id === id)?.signed_in === false) {
        set({ step: "sign-in", page: "" });
        await invoke("agent_sign_in", { id });
      }
    }
    set({ step: "finish" });
    if (use) {
      let model = "";
      if (id === "opencode") {
        const list = await agentModels("ea").catch(() => []);
        model = privateFreeModel(list.find((a) => a.agent === id)?.models ?? []);
      }
      await eaConfigSet({ agent: id, model });
    }
  } catch (e) {
    cancelled = String(e) === "cancelled";
    if (!cancelled) set({ errors: { ...state.errors, [id]: plainError(e) } });
  }
  await checkSetup();
  const failed = cancelled || !!state.errors[id];
  set({ busy: "", step: "", percent: null, page: "" });
  void agentsRescan().then(refreshAgentItems).catch(() => {});
  void checkAgentUpdates(true).catch(() => {});
  return !failed;
}

export const cancelSignIn = () => void invoke("agent_sign_in_cancel", { id: state.busy }).catch(() => {});

export const sendSignInCode = (code: string) => invoke<void>("agent_sign_in_code", { id: state.busy, code });

export const openSignInPage = () => void invoke("nbrowser_open_external", { url: state.page }).catch(() => {});
