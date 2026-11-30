import { invoke } from "@tauri-apps/api/core";

// The Even Agent marketplace: signed packages published by the Even team.
//
// Everything here is served from even.dev; the Rust side never talks to the backend
// directly, so a shareable link and an in-app install resolve the same URL.

export type MarketAgent = {
  package_id: string;
  slug: string;
  name: string;
  description: string;
  version: string;
  publisher_handle: string;
  verified: boolean;
  declared_risk?: string | null;
  capabilities?: unknown;
  components?: { component_id: string; kind: string }[];
  compatibility?: Record<string, boolean>;
  mcp_tools: string[];
  installs: number;
  published_at?: string | null;
  untrusted_inputs?: unknown;
  payload_digest?: string | null;
};

export const listAgents = () => invoke<MarketAgent[]>("agent_market_list");
export const getAgent = (slug: string) => invoke<MarketAgent>("agent_market_get", { slug });

/** The URL shown in the UI and copied by the user. Mirrors the Rust helper. */
export const installUrl = (slug: string) => `https://even.dev/agents/${slug}.even`;
export const pageUrl = (slug: string) => `https://even.dev/agents/${slug}`;

/** A deep link that arrived before the UI was listening (e.g. it launched Even). */
export const takePendingDeepLink = () =>
  invoke<{ src: string } | null>("even_deep_link_take");
