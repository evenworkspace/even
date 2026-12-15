// Which installed coding agents have a newer version. Checked a little after
// launch and every six hours; the top bar's Coding agents icon shows how many.
import { useSyncExternalStore } from "react";
import { invoke } from "@tauri-apps/api/core";
import { agentLabel, humanList } from "@/lib/codingAgents";
import { plainError } from "@/lib/plainError";

export type AgentVersion = { id: string; installed: string | null; latest: string | null; outdated: boolean; update: string };

/** `done`: what was updated since Even opened, with the version it had. */
type State = { list: AgentVersion[]; updating: string[]; errors: Record<string, string>; done: Record<string, string> };
let state: State = { list: [], updating: [], errors: {}, done: {} };
const listeners = new Set<() => void>();
const set = (next: Partial<State>) => {
  state = { ...state, ...next };
  listeners.forEach((l) => l());
};

export const useAgentUpdates = () =>
  useSyncExternalStore(
    (l) => {
      listeners.add(l);
      return () => listeners.delete(l);
    },
    () => state,
  );

/** Old and new version, without the build codes when the numbers already differ. */
export function versionStep(from: string, to: string): string {
  const short = (v: string) => v.replace(/-.*$/, "");
  return short(from) === short(to) ? `${from} → ${to}` : `${short(from)} → ${short(to)}`;
}

export const outdated = (list: AgentVersion[]) => list.filter((a) => a.outdated);

/** "Codex and OpenCode have an update", or "" when all are current. */
export function updatesPhrase(list: AgentVersion[]): string {
  const names = outdated(list).map((a) => agentLabel(a.id));
  if (!names.length) return "";
  if (names.length > 3) return `${names.length} agents have an update`;
  return `${humanList(names)} ${names.length === 1 ? "has" : "have"} an update`;
}

export async function checkAgentUpdates(force = false) {
  set({ list: await invoke<AgentVersion[]>("agent_updates", { force }) });
}

export async function updateAgent(id: string) {
  if (state.updating.includes(id)) return;
  const { [id]: _, ...errors } = state.errors;
  const before = state.list.find((a) => a.id === id)?.installed ?? "";
  set({ updating: [...state.updating, id], errors });
  try {
    const now = await invoke<AgentVersion>("agent_update", { id });
    set({ list: state.list.map((a) => (a.id === id ? now : a)), done: { ...state.done, [id]: before } });
  } catch (e) {
    set({ errors: { ...state.errors, [id]: plainError(e) } });
  } finally {
    set({ updating: state.updating.filter((x) => x !== id) });
  }
}

let started = false;
/** Start checking (once; the top bar calls it). */
export function watchAgentUpdates() {
  if (started) return;
  started = true;
  const look = () => void checkAgentUpdates().catch(() => {});
  window.setTimeout(look, 20_000);
  window.setInterval(look, 6 * 3600_000 + 60_000);
}
