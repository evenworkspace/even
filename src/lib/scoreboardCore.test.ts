import { describe, expect, it } from "vitest";
import {
  aggregate,
  agentLabel,
  bestAgent,
  fmtDuration,
  fmtRate,
  isKept,
  isScored,
  type RunOutcome,
} from "./scoreboardCore";

let seq = 0;
function run(agent: string, result: string, over: Partial<RunOutcome> = {}): RunOutcome {
  seq += 1;
  return {
    run_id: `run-${seq}`,
    agent_id: agent,
    folder: "/repo",
    task: "t",
    started_at: 0,
    ended_at: 60_000,
    duration_ms: 60_000,
    result,
    reason: "stopped",
    files: 0,
    insertions: 0,
    deletions: 0,
    commits: 0,
    branch: null,
    head_sha: null,
    source: "ui",
    ...over,
  };
}

describe("scoring predicates", () => {
  it("kept = merged or committed", () => {
    expect(isKept("merged")).toBe(true);
    expect(isKept("committed")).toBe(true);
    for (const r of ["clean", "discarded", "timeout", "error", "unknown"]) {
      expect(isKept(r)).toBe(false);
    }
  });
  it("everything except unknown is scored", () => {
    for (const r of ["merged", "committed", "clean", "discarded", "timeout", "error"]) {
      expect(isScored(r)).toBe(true);
    }
    expect(isScored("unknown")).toBe(false);
  });
});

describe("aggregate", () => {
  it("computes per-agent counts and success rate, excluding unknown from the rate", () => {
    const recs = [
      run("claude", "merged"),
      run("claude", "committed"),
      run("claude", "discarded"),
      run("claude", "unknown"),
      run("codex", "error"),
    ];
    const [claude] = aggregate(recs).filter((s) => s.agentId === "claude");
    expect(claude.runs).toBe(4);
    expect(claude.scored).toBe(3);
    expect(claude.kept).toBe(2);
    expect(claude.successRate).toBeCloseTo(2 / 3);
    const [codex] = aggregate(recs).filter((s) => s.agentId === "codex");
    expect(codex.successRate).toBe(0);
  });

  it("scopes to a folder when given", () => {
    const recs = [
      run("claude", "merged", { folder: "/a" }),
      run("claude", "error", { folder: "/b" }),
    ];
    const here = aggregate(recs, "/a");
    expect(here).toHaveLength(1);
    expect(here[0].runs).toBe(1);
    expect(here[0].successRate).toBe(1);
    expect(aggregate(recs)).toHaveLength(1);
    expect(aggregate(recs)[0].runs).toBe(2);
  });

  it("takes the median duration over positive durations only", () => {
    const recs = [
      run("claude", "merged", { duration_ms: 10 }),
      run("claude", "merged", { duration_ms: 30 }),
      run("claude", "merged", { duration_ms: 1000 }),
      run("claude", "unknown", { duration_ms: 0 }),
    ];
    expect(aggregate(recs)[0].medianDurationMs).toBe(30);
    // Even count averages the middle two.
    const even = [
      run("codex", "merged", { duration_ms: 10 }),
      run("codex", "merged", { duration_ms: 20 }),
    ];
    expect(aggregate(even)[0].medianDurationMs).toBe(15);
    // No durations at all yields null.
    expect(aggregate([run("codex", "unknown", { duration_ms: 0 })])[0].medianDurationMs).toBeNull();
  });

  it("sums diff volume", () => {
    const recs = [
      run("claude", "merged", { files: 2, insertions: 10, deletions: 3 }),
      run("claude", "committed", { files: 1, insertions: 5, deletions: 1 }),
    ];
    const s = aggregate(recs)[0];
    expect([s.files, s.insertions, s.deletions]).toEqual([3, 15, 4]);
  });

  it("sorts best success rate first, unscored last", () => {
    const recs = [
      run("codex", "discarded"),
      run("claude", "merged"),
      run("opencode", "unknown"),
    ];
    expect(aggregate(recs).map((s) => s.agentId)).toEqual(["claude", "codex", "opencode"]);
  });
});

describe("bestAgent", () => {
  it("returns null when only one agent has history (nothing to compare)", () => {
    const stats = aggregate([run("claude", "merged"), run("claude", "merged"), run("claude", "merged")]);
    expect(bestAgent(stats)).toBeNull();
  });

  it("returns null when nobody reaches the minimum scored runs", () => {
    const stats = aggregate([run("claude", "merged"), run("codex", "error")]);
    expect(bestAgent(stats, 3)).toBeNull();
  });

  it("picks the higher success rate once qualified", () => {
    const recs = [
      run("claude", "merged"),
      run("claude", "merged"),
      run("claude", "discarded"),
      run("codex", "merged"),
      run("codex", "merged"),
      run("codex", "merged"),
    ];
    const best = bestAgent(aggregate(recs), 3);
    expect(best?.agentId).toBe("codex");
    expect(best?.successRate).toBe(1);
  });

  it("breaks a rate tie by faster median duration", () => {
    const recs = [
      run("claude", "merged", { duration_ms: 100_000 }),
      run("claude", "merged", { duration_ms: 100_000 }),
      run("claude", "merged", { duration_ms: 100_000 }),
      run("codex", "merged", { duration_ms: 10_000 }),
      run("codex", "merged", { duration_ms: 10_000 }),
      run("codex", "merged", { duration_ms: 10_000 }),
    ];
    expect(bestAgent(aggregate(recs), 3)?.agentId).toBe("codex");
  });

  it("an unqualified rival still enables the comparison but cannot win", () => {
    const recs = [
      run("claude", "merged"),
      run("claude", "merged"),
      run("claude", "merged"),
      run("codex", "merged"),
    ];
    expect(bestAgent(aggregate(recs), 3)?.agentId).toBe("claude");
  });
});

describe("formatting", () => {
  it("labels known agents and falls back to the id", () => {
    expect(agentLabel("claude")).toBe("Claude Code");
    expect(agentLabel("codex")).toBe("Codex");
    expect(agentLabel("mystery")).toBe("mystery");
  });
  it("formats rates and durations", () => {
    expect(fmtRate(null)).toBe("n/a");
    expect(fmtRate(0.667)).toBe("67%");
    expect(fmtDuration(null)).toBe("n/a");
    expect(fmtDuration(45_000)).toBe("45s");
    expect(fmtDuration(5 * 60_000)).toBe("5m");
    expect(fmtDuration(2 * 3600_000 + 5 * 60_000)).toBe("2h 5m");
  });
});
