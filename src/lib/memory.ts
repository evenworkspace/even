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

// ---------------------------------------------------------------------------
// Nightly tidy (src-tauri/src/memory/tidy.rs)
// ---------------------------------------------------------------------------

export type TidyConfig = {
  enabled: boolean;
  /** Local "HH:MM". */
  time: string;
  lastSlotMs: number;
  lastRunMs: number;
  lastError: string;
};

export type TidyReport = {
  id: string;
  tsMs: number;
  trigger: "scheduled" | "manual" | "assistant";
  engine: string;
  changed: boolean;
  condensed: number;
  closed: number;
  stale: number;
  promoted: number;
  followUpsClosed: number;
  conflicts: number;
  contextBefore: number;
  contextAfter: number;
  note: string;
  items: string[];
  undone: boolean;
};

export type TidyFlag = { id: string; kind: string; note: string; facts: Fact[]; createdMs: number };

export type TidyStatus = {
  config: TidyConfig;
  running: boolean;
  passes: TidyReport[];
  flags: TidyFlag[];
  summary: string;
  archived: number;
};

export type ArchivedEntry = { id: number; day: string; text: string; state: "open" | "note" | "closed" | "stale" };

export const tidyStatus = () => invoke<TidyStatus>("memory_tidy_status");
export const tidyRun = () => invoke<TidyReport>("memory_tidy_run");
export const tidyUndo = (id: string) => invoke<TidyReport>("memory_tidy_undo", { id });
export const tidyConfigSet = (patch: { enabled?: boolean; time?: string }) =>
  invoke<TidyConfig>("memory_tidy_config_set", { patch });
export const tidyFlagResolve = (id: string) => invoke<void>("memory_tidy_flag_resolve", { id });
export const tidyTakeNote = () => invoke<string | null>("memory_tidy_take_note");
export const journalArchive = (limit?: number) => invoke<ArchivedEntry[]>("memory_journal_archive", { limit });

/** Undo is offered for the newest pass not yet undone, within 7 days. */
export function undoablePass(passes: TidyReport[], now = Date.now()): TidyReport | null {
  const p = passes.find((x) => !x.undone);
  if (!p || !p.changed || now - p.tsMs > 7 * 86_400_000) return null;
  return p;
}

/** "Tidied 2h ago" / "Not tidied yet". */
export function tidyHeadline(s: TidyStatus | null): string {
  const last = s?.passes.find((p) => !p.undone);
  if (!last) return s?.config.lastRunMs ? `Checked ${relTime(s.config.lastRunMs)}, nothing to tidy` : "Not tidied yet";
  return `Tidied ${relTime(last.tsMs)}`;
}
