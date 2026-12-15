import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type { AgentCaps } from "@/lib/codingAgents";

// The coding agents even can wire MCPs/skills into. `present` = detected on this
// machine (CLI on PATH or an install marker). Backed by the Rust `agents` module,
// which reads the shared registry (codingAgents.json): the extra fields mirror it.
export type AgentInfo = {
  id: string;
  label: string;
  present: boolean;
  shortLabel?: string;
  chip?: string;
  installHint?: string;
  docsUrl?: string;
  capabilities?: AgentCaps;
};

export type Connected = Record<string, boolean>;

export type McpEntry = {
  name: string;
  // Which transport this server uses, and therefore which fields below matter:
  // "stdio" runs a command, "http" connects to a hosted URL.
  transport: "stdio" | "http";
  command: string;
  args: string[];
  env: Record<string, string>;
  url: string;
  // Header VALUES are literals or `even-secret://…` refs — never a token.
  headers: Record<string, string>;
  // header name -> the env var Codex/opencode read that header's secret from.
  header_env: Record<string, string>;
  source: "even" | "user";
  builtin: boolean;
  connected: Connected;
};

export type SkillEntry = {
  name: string;
  source_dir: string;
  description: string;
  doc: string; // SKILL.md path, for the editor
  source: "even" | "user" | "external";
  builtin: boolean;
  connected: Connected;
};

export type Bootstrap = {
  first_run: boolean;
  upgraded: boolean; // built-ins were reconciled because the app version changed
  connected: string[];
};

export const evenBootstrap = () => invoke<Bootstrap>("even_bootstrap");
// Forget cached PATH/CLI lookups so the next detect re-reads the environment —
// used after installing Claude Code / Node so even sees it without a restart.
export const agentsRescan = () => invoke<void>("agents_rescan");

// An item is "active" when it's wired into at least one agent.
export const isActive = (c: Connected) => Object.values(c).some(Boolean);

// Everyone showing the lists (the sidebar, Settings), so a change made in one
// shows in the other.
const shown = new Set<() => Promise<void>>();
export const refreshAgentItems = () => Promise.all([...shown].map((f) => f().catch(() => {}))).then(() => {});

export function useAgentItems() {
  const [agents, setAgents] = useState<AgentInfo[]>([]);
  const [mcps, setMcps] = useState<McpEntry[]>([]);
  const [skills, setSkills] = useState<SkillEntry[]>([]);

  const refresh = useCallback(async () => {
    const [a, m, s] = await Promise.all([
      invoke<AgentInfo[]>("agents_detect"),
      invoke<McpEntry[]>("mcp_list"),
      invoke<SkillEntry[]>("skills_list"),
    ]);
    setAgents(a);
    setMcps(m);
    setSkills(s);
  }, []);

  useEffect(() => {
    shown.add(refresh);
    void refresh().catch(() => {});
    return () => void shown.delete(refresh);
  }, [refresh]);

  // An agent can author/install skills + MCP servers through the even control
  // bridge; it emits this event on every such change so the panel reflects it live.
  useEffect(() => {
    const un = listen("even-agents-changed", () => void refresh().catch(() => {}));
    return () => {
      void un.then((f) => f());
    };
  }, [refresh]);

  // Re-read the environment (PATH/CLIs), then refresh — so a CLI installed since
  // launch is detected without restarting the app.
  const rescan = useCallback(async () => {
    await agentsRescan().catch(() => {});
    await refreshAgentItems();
  }, []);

  // Every mutation refreshes the live view afterward. Errors propagate so the UI
  // can surface them (a CLI may be missing, a name reserved, etc.).
  const after = <T,>(p: Promise<T>) => p.finally(() => void refresh().catch(() => {}));

  const mcpAdd = (
    name: string,
    command: string,
    args: string[],
    env: Record<string, string>,
    agentIds: string[]
  ) => after(invoke<void>("mcp_add", { name, command, args, env, agents: agentIds }));
  // Add a hosted server. Header values named in `secretHeaders` are moved into
  // the OS keychain by the backend; only a ref is persisted by even.
  const mcpAddHttp = (
    name: string,
    url: string,
    headers: Record<string, string>,
    secretHeaders: string[],
    agentIds: string[]
  ) =>
    after(
      invoke<void>("mcp_add_http", {
        name,
        url,
        headers,
        secretHeaders,
        agents: agentIds,
      })
    );
  /** One switch, without reading everything again (several are made in a row). */
  const toggle = (t: { name: string; kind: "mcp" | "skill"; agent: string; on: boolean }) =>
    invoke<void>(`${t.kind}_${t.on ? "connect" : "disconnect"}`, { name: t.name, agent: t.agent });
  const mcpRemove = (name: string) => after(invoke<void>("mcp_remove", { name }));

  const skillCreate = (name: string, agentIds: string[]) =>
    after(invoke<string>("skill_create", { name, agents: agentIds }));
  const skillImport = (dir: string, agentIds: string[]) =>
    after(invoke<string>("skill_import", { dir, agents: agentIds }));
  const skillRemove = (name: string) => after(invoke<void>("skill_remove", { name }));

  return {
    agents,
    mcps,
    skills,
    refresh,
    rescan,
    toggle,
    mcpAdd,
    mcpAddHttp,
    mcpRemove,
    skillCreate,
    skillImport,
    skillRemove,
  };
}
