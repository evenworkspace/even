import { invoke } from "@tauri-apps/api/core";
import type { AgentModels, ModelInfo } from "@/lib/agentPackages";

/** One model the user sends messages to (model "" is the agent's Auto). */
export type ModelUse = { agent: string; model: string };

export const modelUse = () => invoke<ModelUse[]>("ea_model_use");

export const MOST_USED = 5;

/** The most used models that can still be picked, best first. */
export function mostUsed(catalog: AgentModels[], used: ModelUse[], max = MOST_USED): { agent: string; model: ModelInfo }[] {
  const out: { agent: string; model: ModelInfo }[] = [];
  for (const u of used) {
    const model = catalog.find((a) => a.agent === u.agent)?.models.find((m) => m.id === u.model);
    if (model) out.push({ agent: u.agent, model });
    if (out.length === max) break;
  }
  return out;
}
