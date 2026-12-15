import { invoke } from "@tauri-apps/api/core";

// The Even skills marketplace (eventerm.com / Supabase), surfaced through the
// Rust `market` module. Browse, inspect (headless safety review), install (after
// the user approves the verdict), and publish.

export type MarketSkill = {
  slug: string;
  name: string;
  description: string;
  author: string;
  version: string;
  tags: string[];
  downloads: number;
  owner?: { handle: string; verified: boolean }; // publisher identity (+ verified badge)
  content?: string; // present on inspect, omitted from the list
};

export type Verdict = {
  safe: boolean;
  summary: string;
  concerns: string[];
  reviewer: string; // a registry agent id (codingAgents.json) or "none"
};

export type InspectResult = { skill: MarketSkill; verdict: Verdict };

export const marketList = () => invoke<MarketSkill[]>("market_list");
export const marketInspect = (slug: string) => invoke<InspectResult>("market_inspect", { slug });
export const marketInstall = (slug: string, content: string, agents: string[]) =>
  invoke<void>("market_install", { slug, content, agents });
export const marketPublish = (s: {
  slug: string;
  name: string;
  description: string;
  content: string;
  tags: string[];
}) => invoke<void>("market_publish", s);

export const marketReport = (slug: string, reason: string) =>
  invoke<void>("market_report", { slug, reason });

// Anonymous publisher identity: a local token (kept in Rust) + a chosen handle.
export const publisherGet = () => invoke<{ handle: string | null }>("publisher_get");
export const publisherClaim = (handle: string) => invoke<string>("publisher_claim", { handle });

// ---------- first-party role packs (bundled in the app, fully offline) ----------
// Curated one-click bundles: skills + recommended connectors + Docker stacks +
// an agent briefing for a role. Installing is idempotent; connectors still
// connect individually through Even Connect and stacks launch on demand.

export type PackListItem = {
  id: string;
  name: string;
  tagline: string;
  icon: string;
  version: string;
  skill_count: number;
  connector_count: number;
  stack_count: number;
  installed: boolean;
  installed_version?: string;
};

export type PackSkill = { name: string; content: string };

export type RolePack = {
  id: string;
  name: string;
  tagline: string;
  description: string;
  icon: string;
  version: string;
  skills: PackSkill[];
  connectors: string[];
  stack_templates: string[];
  agent_briefing: string;
  suggested_agents: string[];
};

export type PackDetail = {
  pack: RolePack;
  briefing_skill: string;
  installed: boolean;
  installed_version?: string;
  connectors: { id: string; name: string; connected: boolean }[];
  stacks: { id: string; name: string }[];
};

export type PackStep = { step: string; label: string; ok: boolean; detail: string };
export type PackInstallReport = { pack_id: string; ok: boolean; steps: PackStep[] };
export type InstalledPackGroup = { id: string; name: string; connectors: string[] };

export const packList = () => invoke<PackListItem[]>("pack_list");
export const packGet = (id: string) => invoke<PackDetail>("pack_get", { id });
export const packInstall = (id: string, agents: string[]) =>
  invoke<PackInstallReport>("pack_install", { id, agents });
export const packUninstall = (id: string) => invoke<void>("pack_uninstall", { id });
export const packRecommendedConnectors = () =>
  invoke<InstalledPackGroup[]>("pack_recommended_connectors");
