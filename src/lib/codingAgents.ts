// The coding agents Even supports, from the registry shared with the Rust side
// (codingAgents.json; src-tauri/src/agents.rs include_str!s the same file).
// Use these helpers instead of hardcoding agent ids or labels: an agent added to
// the registry then shows up everywhere, and agents that aren't installed are
// filtered by the `present` flag the backend reports (agents_detect).
import registry from "./codingAgents.json";
import type { AgentOption } from "./starts";

export type AgentCapability = "mcp" | "skills" | "launch" | "chat" | "headless" | "reviewer" | "inline" | "plan";

export type AgentCaps = Record<AgentCapability, boolean>;

export type CodingAgent = {
  id: string;
  label: string;
  shortLabel: string;
  chip: string;
  bin: string;
  aliases: string[];
  installHint: string;
  docsUrl: string;
  latest: string;
  update: string;
  /** Its maker's install script, when the updater can not (agent_updates.rs). */
  installer?: string;
  capabilities: AgentCaps;
  /** What the + menu and a terminal's bar offer (lib/starts.ts). */
  options?: AgentOption[];
  /** The arguments that open a chat again. */
  resume?: { session?: string[]; latest?: string[]; pick?: string[] };
};

export const CODING_AGENTS: readonly CodingAgent[] = registry.agents;

/** The registry entry for an id or alias (`claude_code` -> Claude Code). */
export function agentSpec(id: string | undefined | null): CodingAgent | undefined {
  if (!id) return undefined;
  return CODING_AGENTS.find((a) => a.id === id || a.aliases.includes(id));
}

/** Full product name ("Claude Code"); the raw id when unknown. */
export const agentLabel = (id: string): string => agentSpec(id)?.label ?? id;

/** Compact name for tight UI ("Claude"); the raw id when unknown. */
export const agentShortLabel = (id: string): string => agentSpec(id)?.shortLabel ?? id;

/** One- or two-letter chip ("C", "Cx", "Gk"). */
export const agentChip = (id: string): string => agentSpec(id)?.chip ?? id.slice(0, 2);

/** Registry agents that have a capability, in display order. */
export const agentsWith = (cap: AgentCapability): CodingAgent[] =>
  CODING_AGENTS.filter((a) => a.capabilities[cap]);

/** Whether an agent id has a capability (false for unknown ids). */
export const agentCan = (id: string, cap: AgentCapability): boolean =>
  !!agentSpec(id)?.capabilities[cap];

/** "A", "A and B", "A, B and C". */
export function humanList(items: string[]): string {
  if (items.length <= 1) return items[0] ?? "";
  return `${items.slice(0, -1).join(", ")} and ${items[items.length - 1]}`;
}

/**
 * Names for a set of agents in copy: the installed ones when known ("Claude
 * Code, Codex and Grok"), else the generic "your coding agents".
 */
export function agentsPhrase(present: { id: string; present?: boolean }[] | null | undefined): string {
  const names = (present ?? []).filter((a) => a.present !== false).map((a) => agentLabel(a.id));
  return names.length ? humanList(names) : "your coding agents";
}
