// Which coding agents an MCP server or a skill is on for: what a row says
// about it, and what switching does. (ManageSections draws it.)

import { agentLabel, agentShortLabel, type AgentCapability } from "@/lib/codingAgents";
import type { AgentInfo, Connected, McpEntry, SkillEntry } from "@/lib/agents";
import { plainError } from "@/lib/plainError";

/** The installed agents that can take this kind of thing. */
export const agentsFor = (agents: AgentInfo[], cap: Extract<AgentCapability, "mcp" | "skills">) =>
  agents.filter((a) => a.present && a.capabilities?.[cap] !== false);

const short = (a: AgentInfo) => a.shortLabel || agentShortLabel(a.id);

/** "All agents", "Off", the names of one or two, else "3 of 10". */
export function reachLabel(agents: AgentInfo[], connected: Connected): string {
  const on = agents.filter((a) => connected[a.id]);
  if (!agents.length) return "No agents";
  if (!on.length) return "Off";
  if (on.length === agents.length) return agents.length === 1 ? short(agents[0]) : "All agents";
  if (on.length <= 2) return on.map(short).join(", ");
  return `${on.length} of ${agents.length}`;
}

export type Toggle = { name: string; kind: "mcp" | "skill"; agent: string; on: boolean };

/** What has to change for `on` to hold for every item and agent given. */
export function changes(
  items: { name: string; kind: "mcp" | "skill"; connected: Connected }[],
  agents: AgentInfo[],
  on: boolean,
): Toggle[] {
  return items.flatMap((it) =>
    agents
      .filter((a) => !!it.connected[a.id] !== on && a.capabilities?.[it.kind === "mcp" ? "mcp" : "skills"] !== false)
      .map((a) => ({ name: it.name, kind: it.kind, agent: a.id, on })),
  );
}

/** Make the changes one after another (they edit the same config files), all
 *  of them even when one fails. Returns what went wrong, in plain words. */
export async function applyToggles(list: Toggle[], run: (t: Toggle) => Promise<unknown>): Promise<string> {
  const failed: string[] = [];
  for (const t of list) {
    try {
      await run(t);
    } catch (e) {
      failed.push(`Couldn't turn ${itemLabel(t.name)} ${t.on ? "on" : "off"} for ${agentLabel(t.agent)}: ${plainError(e)}`);
    }
  }
  return failed.length > 2 ? `${failed.slice(0, 2).join(" ")} And ${failed.length - 2} more.` : failed.join(" ");
}

export const itemsOf = (mcps: McpEntry[], skills: SkillEntry[]) => [
  ...mcps.map((m) => ({ name: m.name, kind: "mcp" as const, connected: m.connected })),
  ...skills.map((s) => ({ name: s.name, kind: "skill" as const, connected: s.connected })),
];

/** A skill's name as people read it. One that came with an installed Even
 *  Agent is stored as `evenpkg_<package>_<version>_<skill>`. */
export const itemLabel = (name: string) => name.replace(/^evenpkg_[0-9a-f]+_[0-9a-f]+_/, "").replace(/_/g, "-");
