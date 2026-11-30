// Agent scoreboard: pure aggregation over per-run outcome records.
// The backend (src-tauri/src/scoreboard.rs) owns capture + classification and
// serves one record per run; everything here is display math, unit tested in
// scoreboardCore.test.ts. All data is local; nothing leaves the machine.

/** One per-run outcome record, as the backend returns it (snake_case serde). */
export type RunOutcome = {
  run_id: string;
  agent_id: string;
  /** The folder the agent was launched against (grouping key). */
  folder: string;
  task: string;
  started_at: number;
  ended_at: number;
  duration_ms: number;
  /** merged | committed | clean | discarded | timeout | error | unknown */
  result: string;
  reason: string;
  files: number;
  insertions: number;
  deletions: number;
  commits: number;
  branch: string | null;
  head_sha: string | null;
  source: string;
};

export type AgentStats = {
  agentId: string;
  /** All recorded runs for this agent (in scope). */
  runs: number;
  /** Runs with a known result (everything except "unknown"). */
  scored: number;
  /** Runs whose work was kept: merged + committed. */
  kept: number;
  /** kept / scored, or null when nothing is scored. */
  successRate: number | null;
  /** Median duration across runs with a positive duration, or null. */
  medianDurationMs: number | null;
  files: number;
  insertions: number;
  deletions: number;
};

/** Work was kept: it reached the repo or sits committed on its branch. */
export const isKept = (result: string): boolean => result === "merged" || result === "committed";

/** A result that counts toward the success rate (unknown is excluded). */
export const isScored = (result: string): boolean => result !== "unknown";

function median(values: number[]): number | null {
  if (values.length === 0) return null;
  const s = [...values].sort((a, b) => a - b);
  const mid = Math.floor(s.length / 2);
  return s.length % 2 === 1 ? s[mid] : (s[mid - 1] + s[mid]) / 2;
}

/**
 * Per-agent aggregates over the given records, optionally scoped to one
 * folder. Sorted best first: success rate desc (unscored last), then run
 * count desc, then agent id for stability.
 */
export function aggregate(records: RunOutcome[], folder?: string): AgentStats[] {
  const scoped = folder ? records.filter((r) => r.folder === folder) : records;
  const byAgent = new Map<string, RunOutcome[]>();
  for (const r of scoped) {
    const list = byAgent.get(r.agent_id);
    if (list) list.push(r);
    else byAgent.set(r.agent_id, [r]);
  }
  const stats: AgentStats[] = [];
  for (const [agentId, runs] of byAgent) {
    const scoredRuns = runs.filter((r) => isScored(r.result));
    const kept = scoredRuns.filter((r) => isKept(r.result)).length;
    stats.push({
      agentId,
      runs: runs.length,
      scored: scoredRuns.length,
      kept,
      successRate: scoredRuns.length > 0 ? kept / scoredRuns.length : null,
      medianDurationMs: median(runs.map((r) => r.duration_ms).filter((d) => d > 0)),
      files: runs.reduce((n, r) => n + r.files, 0),
      insertions: runs.reduce((n, r) => n + r.insertions, 0),
      deletions: runs.reduce((n, r) => n + r.deletions, 0),
    });
  }
  stats.sort(
    (a, b) =>
      (b.successRate ?? -1) - (a.successRate ?? -1) ||
      b.runs - a.runs ||
      a.agentId.localeCompare(b.agentId)
  );
  return stats;
}

/**
 * The agent with the best record, or null when there is nothing worth saying:
 * the hint only appears once at least two agents have scored runs (otherwise
 * there is no comparison) and the leader has at least `minRuns` scored runs.
 * Ties on success rate go to the faster median duration.
 */
export function bestAgent(stats: AgentStats[], minRuns = 3): AgentStats | null {
  const withHistory = stats.filter((s) => s.scored >= 1);
  if (withHistory.length < 2) return null;
  const qualified = stats.filter((s) => s.scored >= minRuns && s.successRate != null);
  if (qualified.length === 0) return null;
  const best = [...qualified].sort(
    (a, b) =>
      (b.successRate ?? 0) - (a.successRate ?? 0) ||
      (a.medianDurationMs ?? Infinity) - (b.medianDurationMs ?? Infinity)
  )[0];
  return best;
}

/** Friendly agent names for the UI (falls back to the raw id). */
export const agentLabel = (id: string): string =>
  ({ claude: "Claude Code", codex: "Codex", opencode: "OpenCode" })[id] ?? id;

export const fmtRate = (rate: number | null): string =>
  rate == null ? "n/a" : `${Math.round(rate * 100)}%`;

export function fmtDuration(ms: number | null): string {
  if (ms == null || ms <= 0) return "n/a";
  const s = Math.round(ms / 1000);
  if (s < 90) return `${s}s`;
  const m = Math.round(s / 60);
  if (m < 90) return `${m}m`;
  const h = Math.floor(m / 60);
  return `${h}h ${m - h * 60}m`;
}
