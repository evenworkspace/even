import { describe, expect, it, vi } from "vitest";
import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn(() => Promise.resolve([])) }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(() => Promise.resolve(() => {})) }));

import { WorkTray } from "@/components/WorkTray";
import type { ChatMessage, ChatNotice } from "@/lib/agentChat";
import type { EaJob } from "@/lib/eaJobs";
import { clearIds, isOver, trayCounts, trayNotices, trayRows, type TrayInput } from "@/lib/workTray";

const NOW = Date.now();
const none: TrayInput = { tasks: [], notices: [], routines: [], waiting: [], jobs: [], agents: { running: [], finished: [] } };
const job = (p: Partial<EaJob> & { id: string }): EaJob => ({
  title: p.id, kind: "builder", agent: "claude", branch: `even/${p.id}`, worktree: "/w", startedMs: NOW - 720_000, status: "running", endedMs: 0, hasReport: false, hasLog: true, ...p,
});
const user = (id: string, text = "hi"): ChatMessage => ({ id, role: "user", parts: [{ type: "text", text }] });
const notice = (id: string, n: Partial<ChatNotice> = {}): ChatMessage => ({
  id, role: "assistant", parts: [{ type: "text", text: "x" }],
  notice: { kind: "task", status: "finished", description: `Job ${id}`, summary: "", durationMs: 33_000, ...n } as ChatNotice,
});

const input: TrayInput = {
  tasks: [{ id: "b1", kind: "local_bash", description: "Building for Linux", started_ms: NOW - 124_000 }],
  notices: [notice("n1"), notice("n2", { status: "failed", description: "Timing the stop button", summary: "The agent did not start in time" })],
  routines: [{ id: "r1", name: "Night analytics", startedMs: NOW - 5000 }, { id: "r2", name: "Morning brief", queued: true }],
  waiting: ["Agent update"],
  jobs: [job({ id: "vault" }), job({ id: "theme", status: "died" }), job({ id: "mac", status: "done", hasReport: true, endedMs: NOW - 480_000 })],
  agents: {
    running: [{ runId: "a1", paneId: "p1", task: "Fix the build", createdMs: NOW - 9000 }],
    finished: [{ runId: "a2", paneId: "p2", task: "Write tests", state: "idle", startedMs: 1000, finishedMs: 61_000 }],
  },
};

describe("the bar above the message box", () => {
  it("puts every kind of background work in one list, what runs first", () => {
    const rows = trayRows(input);
    expect(rows.map((r) => [r.state, r.title])).toEqual([
      ["running", "Night analytics"],
      ["running", "Building for Linux"],
      ["running", "Fix the build"],
      ["running", "vault"],
      ["waiting", "Morning brief"],
      ["waiting", "Agent update"],
      ["failed", "theme"],
      ["failed", "Timing the stop button"],
      ["done", "mac"],
      ["done", "Job n1"],
      ["done", "Write tests"],
    ]);
    expect(new Set(rows.map((r) => r.key)).size).toBe(rows.length);
    expect(rows.find((r) => r.title === "theme")!.note).toBe("ended without a report");
    expect(rows.find((r) => r.title === "Timing the stop button")!.why).toBe("The agent did not start in time");
    expect(rows.find((r) => r.title === "mac")!.tookMs).toBe(240_000);
    expect(rows.filter(isOver)).toHaveLength(5);
    expect(trayCounts(rows).map((c) => c.text)).toEqual(["4 running", "2 waiting", "3 done", "2 failed"]);
  });

  it("keeps what ended through one more question, then lets it go", () => {
    const chat = [user("u1"), notice("old"), user("u2"), notice("a"), user("u3"), notice("b")];
    expect(trayNotices(chat, []).map((m) => m.id)).toEqual(["a", "b"]);
    expect(trayNotices(chat, ["a"]).map((m) => m.id)).toEqual(["b"]);
    // Even's own turns are not the user moving on.
    const own = [user("u1"), notice("a"), user("r", "[Routine: Brief] go"), user("g", "[Agent update: Fix] finished"), user("u2")];
    expect(trayNotices(own, []).map((m) => m.id)).toEqual(["a"]);
    // Only background tasks: a restart line stays in the chat.
    expect(trayNotices([notice("x", { kind: "resume", status: "resumed" } as Partial<ChatNotice>)], [])).toEqual([]);
  });

  it("remembers a bounded list of cleared rows", () => {
    const ids = Array.from({ length: 150 }, (_, i) => `n${i}`);
    expect(clearIds([], ids)).toHaveLength(100);
    expect(clearIds(["a"], ["a"])).toEqual(["a"]);
  });
});

const render = (rows: ReturnType<typeof trayRows>, startOpen = true, error = "") => {
  const no = () => {};
  const on = { onOpenRoutine: no, onViewAgent: no, onOpenJob: no, onOpenJobExternal: no, onStop: no, onClear: no };
  return renderToStaticMarkup(createElement(WorkTray, { rows, on, error, startOpen, children: "BOX" }));
};

describe("the bar on screen", () => {
  it("is not there with nothing to show, but an error is", () => {
    expect(render([])).not.toContain('data-even-ui="ea-tray"');
    expect(render([])).toContain("BOX");
    expect(render([], false, "could not stop it")).toContain("could not stop it");
  });

  it("closed, it only counts", () => {
    const html = render(trayRows(input), false);
    expect(html).toContain("4 running");
    expect(html).not.toContain("Building for Linux");
  });

  it("a running job can be stopped, an ended one opens its report and log", () => {
    const run = render(trayRows({ ...none, jobs: [job({ id: "vault" })] }));
    expect(run).toContain('data-even-ui="ea-tray-stop"');
    expect(run).not.toContain('data-even-ui="ea-tray-clear-one"');
    const done = render(trayRows({ ...none, jobs: [job({ id: "vault", status: "done", hasReport: true })] }));
    expect(done).toContain(">Report<");
    expect(done).toContain(">Log<");
    expect(done).toContain("Open the report of vault in an app");
    expect(done).toContain('data-even-ui="ea-tray-clear-one"');
    expect(done).not.toContain('data-even-ui="ea-tray-stop"');
  });

  it("a failure says See why", () => {
    expect(render(trayRows({ ...none, jobs: [job({ id: "x", status: "died" })] }))).toContain(">See why<");
    expect(render(trayRows({ ...none, notices: [input.notices[1]] }))).toContain(">See why<");
  });
});
