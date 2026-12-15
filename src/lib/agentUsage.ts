// What the coding agents used (src-tauri/src/agent_usage.rs reads it from the
// agents' own files). Pure sums over its rows, so the Usage screen stays thin.
import { invoke } from "@tauri-apps/api/core";
import type { StageChart } from "@/lib/stage";
import { humanList } from "@/lib/codingAgents";
import { formatValue } from "@/lib/stageView";

export type UsageRow = {
  day: string;
  agent: string;
  folder: string;
  model: string;
  requests: number;
  input: number;
  output: number;
  cache_read: number;
  cache_write: number;
  /** Dollars the agent reported, and dollars Even estimated. */
  reported: number;
  estimated: number;
  /** Tokens of answers that have neither. */
  unpriced: number;
};
export type UsageWindow = { id: string; minutes: number; used_pct: number; resets_at: number };
export type UsageLimits = { agent: string; plan: string; at: number; windows: UsageWindow[] };
export type AgentUsage = { rows: UsageRow[]; limits: UsageLimits[]; errors: Record<string, string>; scanned_at: number; since: string };

/** `refresh` reads the agents' files first; without it, what is known is back at once. */
export const agentUsage = (days: number, refresh: boolean) => invoke<AgentUsage>("agent_usage", { days, refresh });

export const RANGES = [
  { days: 1, label: "Today" },
  { days: 7, label: "7 days" },
  { days: 30, label: "30 days" },
  { days: 0, label: "All" },
] as const;

export type Sums = { tokens: number; input: number; output: number; cached: number; requests: number; cost: number; estimated: number; unpriced: number };

export const tokensOf = (r: UsageRow) => r.input + r.output + r.cache_read + r.cache_write;

export function sum(rows: UsageRow[]): Sums {
  const s: Sums = { tokens: 0, input: 0, output: 0, cached: 0, requests: 0, cost: 0, estimated: 0, unpriced: 0 };
  for (const r of rows) {
    s.tokens += tokensOf(r);
    s.input += r.input + r.cache_write;
    s.output += r.output;
    s.cached += r.cache_read;
    s.requests += r.requests;
    s.cost += r.reported + r.estimated;
    s.estimated += r.estimated;
    s.unpriced += r.unpriced;
  }
  return s;
}

const WORKTREES = /[\\/]\.even[\\/]worktrees[\\/]/;

/** The project a folder belongs to: Even's worktrees count under their repo. */
export function projectOf(folder: string): { key: string; name: string } {
  const path = folder.replace(/[\\/]+$/, "");
  if (!path) return { key: "", name: "No project" };
  const own = /^.*[\\/]\.even[\\/]ea(?=[\\/]|$)/.exec(path);
  if (own) return { key: own[0], name: "Your assistant" };
  const tree = /^(.*[\\/]\.even[\\/]worktrees[\\/])([^\\/]+)/.exec(path);
  if (tree) return { key: tree[1] + tree[2], name: tree[2] };
  return { key: path, name: path.split(/[\\/]/).pop() || path };
}

export type GroupBy = "agent" | "project" | "model";
export type Group = Sums & { key: string; name: string };

/** Biggest first: by cost, then by tokens. */
export function groupRows(rows: UsageRow[], by: GroupBy, agentName: (id: string) => string): Group[] {
  const groups = new Map<string, { name: string; rows: UsageRow[] }>();
  // A repo and its worktrees are one project when only one folder has the name.
  const homes = new Map<string, Set<string>>();
  if (by === "project") {
    for (const r of rows) {
      const { key, name } = projectOf(r.folder);
      if (!WORKTREES.test(key)) homes.set(name, (homes.get(name) ?? new Set()).add(key));
    }
  }
  const project = (folder: string) => {
    const p = projectOf(folder);
    const home = WORKTREES.test(p.key) ? homes.get(p.name) : undefined;
    return home?.size === 1 ? { ...p, key: [...home][0] } : p;
  };
  for (const r of rows) {
    const { key, name } =
      by === "agent" ? { key: r.agent, name: agentName(r.agent) } : by === "model" ? { key: r.model, name: r.model || "Unknown model" } : project(r.folder);
    const g = groups.get(key);
    if (g) g.rows.push(r);
    else groups.set(key, { name, rows: [r] });
  }
  return [...groups].map(([key, g]) => ({ key, name: g.name, ...sum(g.rows) })).sort((a, b) => b.cost - a.cost || b.tokens - a.tokens);
}

const DAY = 86_400_000;
const at = (day: string) => Date.parse(`${day}T00:00:00Z`);
const iso = (ms: number) => new Date(ms).toISOString().slice(0, 10);
/** This computer's date, as the rows write it. */
export function today(now = new Date()): string {
  return `${now.getFullYear()}-${String(now.getMonth() + 1).padStart(2, "0")}-${String(now.getDate()).padStart(2, "0")}`;
}

/** One bar per day with the empty days in between, or per week or month when
 *  there are too many days to tell apart. Null when one bar would say it all. */
export function usageChart(rows: UsageRow[], metric: "cost" | "tokens", days: number, now = today()): StageChart | null {
  if (days === 1 || !rows.length) return null;
  const first = days ? at(now) - (days - 1) * DAY : Math.min(...rows.map((r) => at(r.day)));
  const count = Math.round((at(now) - first) / DAY) + 1;
  if (count < 2) return null;
  const month = count > 200;
  const step = count > 45 ? 7 : 1;
  // Weeks end today, so the last bar is always a full one.
  const bucket = (ms: number) => (month ? iso(ms).slice(0, 7) : iso(at(now) - Math.floor((at(now) - ms) / DAY / step) * step * DAY - (step - 1) * DAY));
  const bars = new Map<string, number>();
  for (let t = first; t <= at(now); t += DAY) bars.set(bucket(t), 0);
  for (const r of rows) {
    const k = bucket(at(r.day));
    if (bars.has(k)) bars.set(k, (bars.get(k) ?? 0) + (metric === "cost" ? r.reported + r.estimated : tokensOf(r)));
  }
  const name = (k: string) =>
    month
      ? new Date(`${k}-01T00:00:00Z`).toLocaleDateString(undefined, { month: "short", year: "2-digit", timeZone: "UTC" })
      : new Date(at(k)).toLocaleDateString(undefined, { day: "numeric", month: "short", timeZone: "UTC" });
  return {
    type: "bar",
    labels: [...bars.keys()].map((k) => (step === 7 && !month ? `From ${name(k)}` : name(k))),
    series: [{ name: metric === "cost" ? "Cost" : "Tokens", values: [...bars.values()] }],
    unit: metric === "cost" ? "$" : undefined,
  };
}

/** "$0.42", "$1,204", "under $0.01". */
export function money(v: number): string {
  if (v <= 0) return "$0";
  if (v < 0.01) return "under $0.01";
  return `$${v.toLocaleString("en-US", v < 1000 ? { minimumFractionDigits: 2, maximumFractionDigits: 2 } : { maximumFractionDigits: 0 })}`;
}

/** A group's cost: "~" marks an estimate; nothing known is not zero. */
export function costText(s: Sums): string {
  if (s.cost <= 0 && s.unpriced > 0) return "Not known";
  return `${s.estimated > 0 && s.cost >= 0.01 ? "~" : ""}${money(s.cost)}`;
}

export const tokenText = (n: number) => formatValue(n);

/** The four headline numbers of a period. */
export const usageTiles = (t: Sums) => [
  { label: t.estimated > 0 ? "Cost (estimate)" : "Cost", value: costText(t).replace("~", ""), hint: "" },
  { label: "Tokens", value: tokenText(t.tokens), hint: t.tokens ? `${Math.round((t.cached / t.tokens) * 100)}% reused from cache` : "" },
  { label: "Written by agents", value: tokenText(t.output), hint: "Output tokens" },
  { label: "Requests", value: tokenText(t.requests), hint: "" },
];

/** What the numbers leave out, in plain words. `silent`: agents with nothing to show. */
export function usageNotes(data: AgentUsage | null, silent: string[], unpriced: number, agentName: (id: string) => string): string[] {
  const failed = Object.keys(data?.errors ?? {});
  return [
    failed.length > 0 && `${humanList(failed.map(agentName))} could not be read just now, so the numbers may be behind.`,
    unpriced > 0 && `${tokenText(unpriced)} tokens have no known price, so they are not in the cost.`,
    silent.length > 0 && `Nothing found for ${humanList(silent.map(agentName))} in this period. Some agents do not save their usage on this computer.`,
    data?.since && `Counted since ${new Date(`${data.since}T00:00:00`).toLocaleDateString(undefined, { day: "numeric", month: "long", year: "numeric" })}.`,
  ].filter(Boolean) as string[];
}

export function windowName(w: UsageWindow): string {
  if (w.id === "five_hour") return "5 hours";
  if (w.id === "seven_day") return "Week";
  if (w.id.startsWith("seven_day_")) return `Week, ${w.id.slice(10).replace(/_/g, " ")}`;
  if (w.minutes >= 1440) return `${Math.round(w.minutes / 1440)} days`;
  if (w.minutes >= 60) return `${Math.round(w.minutes / 60)} hours`;
  return w.id.replace(/_/g, " ");
}

/** "in 3 h 20 min", or "in 4 days". */
export function untilText(resetsAt: number, now = Date.now()): string {
  const min = Math.max(1, Math.round((resetsAt * 1000 - now) / 60_000));
  if (min < 60) return `in ${min} min`;
  const h = Math.floor(min / 60);
  if (h < 48) return h < 10 && min % 60 ? `in ${h} h ${min % 60} min` : `in ${h} h`;
  return `in ${Math.floor(h / 24)} days`;
}

/** What can still be trusted: a window that has since reset says nothing. */
export const liveWindows = (l: UsageLimits, now = Date.now()) => l.windows.filter((w) => w.resets_at * 1000 > now).sort((a, b) => a.minutes - b.minutes);

export const limitTone = (pct: number): "ok" | "near" | "full" => (pct >= 95 ? "full" : pct >= 80 ? "near" : "ok");
