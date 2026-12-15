import { describe, it, expect } from "vitest";
import { renderWorkspace, templateList, todoList, DEFAULT_MAX_CHARS } from "./workspace-compact.mjs";
import { pickLaunchedRun, startFailureReason, looksLikeStartFailure } from "./launch-wait.mjs";

// A realistic "busy machine" snapshot, not an empty one: dozens of panes, a
// fleet of agents each carrying a long task brief, many apps and browser tabs,
// and long absolute paths. This is what produced ~773k chars in the field.
function busyWorkspace() {
  const longPath = "/Users/dev/Projects/very-long-monorepo-name/packages/some-deeply-nested-subpackage/src/components/features";
  const longTask =
    "Refactor the entire billing pipeline to use the new idempotent job runner, " +
    "including migrating the legacy cron jobs, adding retries with jittered backoff, " +
    "and updating the integration tests. ".repeat(4);
  const panes = Array.from({ length: 60 }, (_, i) => ({
    id: `agent-${i + 1}`,
    cwd: `${longPath}/pane-${i}`,
    focused: i === 3,
    agent: i % 2 ? `claude-agent-${i}` : null,
  }));
  const agents = Array.from({ length: 200 }, (_, i) => ({
    runId: `run-${i + 1}`,
    paneId: `agent-${i + 1}`,
    identity: `claude-agent-${i + 1}`,
    agentId: "claude",
    task: `${longTask} [subtask ${i}]`,
    status: i % 7 === 0 ? "ended" : "live",
    orchestrator: i === 0,
    branch: `even/agent-${i + 1}`,
    worktree: `${longPath}/.worktrees/agent-${i + 1}`,
  }));
  const apps = Array.from({ length: 30 }, (_, i) => ({
    id: `app-${i}`,
    name: `App number ${i} with a reasonably long display name`,
    url: `https://example.com/some/deep/route/${i}?query=abcdefghijklmnop`,
    active: i === 2,
  }));
  const tabs = Array.from({ length: 50 }, (_, i) => ({
    id: `tab-${i}`,
    url: `https://github.com/leox255/even-app/pull/${i}`,
    title: `Some long pull request title number ${i} — even-app`,
    active: i === 0,
  }));
  const pinnedFolders = Array.from({ length: 25 }, (_, i) => ({
    path: `${longPath}/pinned-${i}`,
    name: `pinned-${i}`,
  }));
  return {
    selectedFolder: longPath,
    columns: ["left", "center", "code", "browser", "agent"],
    codeVisible: true,
    browserVisible: true,
    agentVisible: true,
    panes,
    pinnedFolders,
    launchAgents: [{ id: "claude", label: "Claude Code" }],
    apps,
    agents,
    tabs,
  };
}

describe("renderWorkspace (even_workspace compact mode)", () => {
  it("bounds a busy-machine snapshot well under the default budget", () => {
    const raw = busyWorkspace();
    const out = renderWorkspace(raw);
    expect(out.length).toBeLessThanOrEqual(DEFAULT_MAX_CHARS);
    // The whole point: far smaller than the ~773k-char raw snapshot.
    expect(out.length).toBeLessThan(25_000);
    const parsed = JSON.parse(out);
    expect(parsed.mode).toBe("compact");
    expect(parsed.selectedFolder).toBe(raw.selectedFolder);
  });

  it("always reports true totals in counts, even after shedding detail", () => {
    const raw = busyWorkspace();
    const parsed = JSON.parse(renderWorkspace(raw, { maxChars: 4000 }));
    expect(parsed.counts).toEqual({
      panes: 60,
      agents: 200,
      apps: 30,
      tabs: 50,
      pinnedFolders: 25,
    });
    expect(parsed.omitted.agents).toBeGreaterThan(0);
    expect(parsed.truncated).toBe(true);
  });

  it("honors a tiny maxChars by shedding sections rather than exceeding it", () => {
    const raw = busyWorkspace();
    const tiny = renderWorkspace(raw, { maxChars: 1000 });
    expect(tiny.length).toBeLessThanOrEqual(1000);
    // Counts survive the shedding, so the caller knows what it is missing.
    expect(JSON.parse(tiny).counts.agents).toBe(200);
  });

  it("restricts to requested sections", () => {
    const parsed = JSON.parse(renderWorkspace(busyWorkspace(), { sections: ["agents"] }));
    expect(parsed.panes.length).toBe(0);
    expect(parsed.tabs.length).toBe(0);
    expect(parsed.agents.length).toBeGreaterThan(0);
    expect(parsed.counts.panes).toBe(60);
  });

  it("targets a single pane when paneId is given", () => {
    const parsed = JSON.parse(renderWorkspace(busyWorkspace(), { paneId: "agent-3" }));
    expect(parsed.panes).toHaveLength(1);
    expect(parsed.panes[0].id).toBe("agent-3");
    expect(parsed.focused).toBe("agent-3");
  });

  it("handles an empty or null snapshot without throwing", () => {
    expect(() => renderWorkspace(null)).not.toThrow();
    const parsed = JSON.parse(renderWorkspace(null));
    expect(parsed.counts.panes).toBe(0);
    expect(parsed.panes).toEqual([]);
  });

  it("truncates long strings", () => {
    const raw = busyWorkspace();
    const parsed = JSON.parse(renderWorkspace(raw, { taskChars: 40 }));
    for (const a of parsed.agents) expect(a.task.length).toBeLessThanOrEqual(40);
  });

  // Regression for the review's S3: an oversized `columns` array (and huge ids)
  // must not defeat the hard bound. Previously columns were uncapped, so a
  // 10,000-element array returned ~319k chars even at maxChars:1000.
  it("bounds an oversized columns array and huge ids", () => {
    const raw = busyWorkspace();
    raw.columns = Array.from({ length: 10_000 }, (_, i) => `column-name-${i}-${"x".repeat(400)}`);
    raw.panes[0].id = "p".repeat(10_000);
    raw.panes[0].cwd = "/" + "y".repeat(10_000);
    raw.focusedPaneId = "f".repeat(10_000);
    for (const limit of [DEFAULT_MAX_CHARS, 1000]) {
      const out = renderWorkspace(raw, { maxChars: limit });
      expect(out.length).toBeLessThanOrEqual(limit);
      expect(() => JSON.parse(out)).not.toThrow();
    }
    const parsed = JSON.parse(renderWorkspace(raw, { maxChars: 1000 }));
    expect(parsed.counts.panes).toBe(60); // true total still reported
  });
});

describe("pickLaunchedRun", () => {
  const before = [
    { run_id: "run-1", agent_id: "claude", task: "old", status: "ended", started_at: 1 },
  ];

  it("ignores runs that already existed", () => {
    expect(pickLaunchedRun(before, before, { agentId: "claude", task: "old" })).toBeNull();
  });

  it("picks the newly registered run for this agent", () => {
    const after = [
      ...before,
      { run_id: "run-2", agent_id: "claude", task: "do x", status: "live", started_at: 2 },
      { run_id: "run-3", agent_id: "codex", task: "do y", status: "live", started_at: 3 },
    ];
    const r = pickLaunchedRun(before, after, { agentId: "claude", task: "do x" });
    expect(r.run_id).toBe("run-2");
  });

  it("prefers an exact task match, then a live run, then the newest", () => {
    const after = [
      ...before,
      { run_id: "run-2", agent_id: "claude", task: "other", status: "live", started_at: 5 },
      { run_id: "run-4", agent_id: "claude", task: "do x", status: "ended", started_at: 4 },
    ];
    expect(pickLaunchedRun(before, after, { agentId: "claude", task: "do x" }).run_id).toBe("run-4");
  });

  it("soft-narrows by cwd when that actually distinguishes candidates", () => {
    const after = [
      ...before,
      { run_id: "run-2", agent_id: "claude", task: "t", status: "live", started_at: 9, repo_cwd: "/other/repo" },
      { run_id: "run-5", agent_id: "claude", task: "t", status: "live", started_at: 2, repo_cwd: "/work/myproj/.worktrees/agent-5" },
    ];
    const r = pickLaunchedRun(before, after, { agentId: "claude", task: "other-task", cwd: "/work/myproj" });
    expect(r.run_id).toBe("run-5");
  });
});

describe("start failure detection", () => {
  it("flags an ended run with no output", () => {
    expect(startFailureReason({ status: "ended" }, "")).toContain("exited before producing any output");
  });

  it("flags a shell 'command not found' (the missing-CLI case)", () => {
    expect(looksLikeStartFailure("bash: claude: command not found")).toBe(true);
    expect(startFailureReason({ status: "ended" }, "bash: claude: command not found")).toBeTruthy();
  });

  it("does not flag a live run, nor an ended run that produced real output", () => {
    expect(startFailureReason({ status: "live" }, "")).toBeNull();
    expect(startFailureReason({ status: "ended" }, "Done. 3 files changed.")).toBeNull();
  });
});

describe("long lists for agents", () => {
  const templates = Array.from({ length: 800 }, (_, i) => ({ id: `t${i}`, name: `T${i}`, category: i % 2 ? "Database" : "Media", blurb: "b", desc: "d".repeat(900) }));

  it("lists templates briefly, narrows them, and gives one in full", () => {
    const all = templateList(templates);
    expect(all.total).toBe(800);
    expect(all.templates).toHaveLength(60);
    expect(all.note).toContain("search");
    expect(JSON.stringify(all).length).toBeLessThan(8000);
    expect(templateList(templates, { search: "database t7" }).templates.every((t) => t.category === "Database")).toBe(true);
    expect(templateList(templates, { id: "t5" }).desc).toHaveLength(900);
    expect(templateList(templates, { id: "nope" }).error).toContain("nope");
  });

  it("keeps every to-do and says which notes were shortened", () => {
    const todos = Array.from({ length: 100 }, (_, i) => ({ id: `${i}`, title: `Do ${i}`, notes: "n".repeat(i ? 500 : 10), done: i % 2 === 0 }));
    const out = todoList(todos);
    expect(out).toHaveLength(100);
    expect(out[0].notesCut).toBeUndefined();
    expect(out[1].notesCut).toBe(true);
    expect(todoList(todos, { id: "1" })[0].notes).toHaveLength(500);
    expect(todoList(todos, { open: true })).toHaveLength(50);
    expect(todoList(todos.slice(0, 3))[1].notes).toHaveLength(500);
    expect(todoList([{ id: "a", title: "No notes" }], { search: "no" })).toHaveLength(1);
  });
});
