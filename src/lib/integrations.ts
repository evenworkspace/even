import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { IS_MAC, IS_WINDOWS } from "@/lib/shortcuts";

// Integrations: per-service bundles of {auth + MCP + skills + (later) native UI}.
// Tier-1 today: enabling one wires its MCP server(s) + skills into the chosen
// agents (with auth injected), reusing the agent MCP/skill machinery.

export type AuthField = { key: string; label: string; help?: string };
export type CliSpec = {
  bin: string;
  loginHint?: string;
  installHint?: string;
  loginCmd?: string;
  installCmd?: string;
  installCmdWindows?: string;
  installCmdLinux?: string;
};

export type Integration = {
  id: string;
  name: string;
  icon: string;
  summary: string;
  categories: string[];
  auth: { kind?: string; fields: AuthField[]; cli?: CliSpec };
  enabled: boolean;
  configured: boolean; // token fields stored, or (cli) the CLI is installed
  agents: string[];
};

// The catalog ships a per-OS install command (macOS Homebrew, Windows winget,
// Linux apt/curl). Pick the one for this OS, falling back to the macOS/default
// `installCmd` when a platform-specific command is empty.
export function installCmdForOs(cli: CliSpec): string {
  if (IS_MAC) return cli.installCmd ?? "";
  if (IS_WINDOWS) return cli.installCmdWindows || cli.installCmd || "";
  return cli.installCmdLinux || cli.installCmd || "";
}

// GitHub CLI auth state (from `gh`), for the CLI-auth enable flow.
export type GhAccount = { login: string; active: boolean };
export const githubAccounts = () =>
  invoke<{ installed: boolean; accounts: GhAccount[] }>("github_accounts");
/** "owner/name" when the folder's origin is on GitHub. */
export const githubRepo = (repoCwd: string) => invoke<string | null>("github_repo", { repoCwd });
export const githubSwitch = (login: string) => invoke<void>("github_switch", { login });

export function useIntegrations() {
  const [items, setItems] = useState<Integration[]>([]);

  const refresh = useCallback(() => {
    void invoke<Integration[]>("integrations_list").then(setItems).catch(() => {});
  }, []);

  useEffect(() => {
    refresh();
  }, [refresh]);

  useEffect(() => {
    const un = listen("integrations-changed", () => refresh());
    return () => {
      void un.then((f) => f());
    };
  }, [refresh]);

  const enable = (id: string, agents: string[], auth: Record<string, string>) =>
    invoke<void>("integration_enable", { id, agents, auth }).finally(refresh);
  const disable = (id: string) => invoke<void>("integration_disable", { id }).finally(refresh);

  return { items, enable, disable, refresh };
}
