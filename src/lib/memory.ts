// Even Memory (v2): the executive assistant's memory. Thin typed wrappers over
// the Tauri commands in src-tauri/src/memory/mod.rs.

import { invoke } from "@tauri-apps/api/core";

export const FACT_KINDS = [
  "profile",
  "preference",
  "person",
  "company",
  "project",
  "commitment",
  "procedure",
  "note",
] as const;
export type FactKind = (typeof FACT_KINDS)[number];

export const KIND_LABEL: Record<FactKind, string> = {
  profile: "About you",
  preference: "Preferences",
  person: "People",
  company: "Companies",
  project: "Projects",
  commitment: "Commitments",
  procedure: "How you do things",
  note: "Notes",
};

export type Fact = {
  id: string;
  text: string;
  kind: FactKind;
  subject: string;
  scope: string;
  source: "user" | "assistant" | "observed";
  status: "active" | "pending" | "past" | "retired";
  quote: string;
  createdMs: number;
  updatedMs: number;
  lastUsedMs: number;
  uses: number;
  pinned: boolean;
  /** When it happens or is due (unix ms); 0 = timeless. */
  dueMs: number;
  followedUp: boolean;
};

export type MemoryStats = {
  active: number;
  pending: number;
  retired: number;
  past: number;
  episodes: number;
  journalChars: number;
  path: string;
  encrypted: boolean;
};

export type ListQuery = {
  status?: Fact["status"];
  kind?: FactKind;
  scope?: string;
  query?: string;
  limit?: number;
};

export const listFacts = (query: ListQuery = {}) => invoke<Fact[]>("memory_list", { query });

export const addFact = (fact: { text: string; kind: FactKind; subject?: string; scope?: string; pinned?: boolean }) =>
  invoke<{ id: string; status: string; action: string; note: string }>("memory_add", { fact });

export const updateFact = (
  id: string,
  patch: Partial<Pick<Fact, "text" | "kind" | "subject" | "scope" | "pinned">>,
) => invoke<Fact>("memory_update", { id, patch });

export const confirmFact = (id: string, accept: boolean) => invoke<void>("memory_confirm", { id, accept });

export const forgetFact = (id: string) => invoke<boolean>("memory_forget", { id });

export const memoryStats = () => invoke<MemoryStats>("memory_stats");

export const journalGet = () => invoke<string>("memory_journal_get");

export const journalSet = (text: string) => invoke<void>("memory_journal_set", { text });

export const wipeMemory = () => invoke<void>("memory_wipe");

export function sourceLabel(f: Fact): string {
  if (f.source === "user") return "you said";
  if (f.source === "observed") return "seen in your data";
  return "your assistant's conclusion";
}

export function fmtDue(ms: number): string {
  return new Date(ms).toLocaleString([], { weekday: "short", month: "short", day: "numeric", hour: "2-digit", minute: "2-digit" });
}

export function relTime(ms: number): string {
  if (!ms) return "never";
  const d = Date.now() - ms;
  const m = Math.round(d / 60000);
  if (m < 1) return "just now";
  if (m < 60) return `${m}m ago`;
  const h = Math.round(m / 60);
  if (h < 24) return `${h}h ago`;
  const days = Math.round(h / 24);
  if (days < 30) return `${days}d ago`;
  return new Date(ms).toLocaleDateString();
}
