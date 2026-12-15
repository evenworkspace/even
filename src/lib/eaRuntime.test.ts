import { beforeAll, describe, expect, it, vi } from "vitest";
import type { ChatStreamMsg } from "./agentPackages";

// The backend, as the store and the routine runtime see it.
const listeners = new Map<string, (ev: { payload: unknown }) => void>();
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn((name: string, cb: (ev: { payload: unknown }) => void) => {
    listeners.set(name, cb);
    return Promise.resolve(() => {});
  }),
}));
const stream = (p: Partial<ChatStreamMsg>) => listeners.get("even-agent-chat")!({ payload: p });
const fire = (p: Record<string, string>) => listeners.get("ea-routine")!({ payload: p });

const invokeMock = vi.fn((..._args: unknown[]) => Promise.resolve(null));
vi.mock("@tauri-apps/api/core", () => ({ invoke: (...a: unknown[]) => invokeMock(...a) }));

type StartOpts = { requestId: string; thread?: string; channel?: string; routine?: string };
const chatStartMock = vi.fn((_install: string, _text: string, _opts: StartOpts) => Promise.resolve());
const chatStopMock = vi.fn((..._a: unknown[]) => Promise.resolve());
const chatResetMock = vi.fn((..._a: unknown[]) => Promise.resolve());
vi.mock("./agentPackages", () => ({
  chatStart: (...a: [string, string, StartOpts]) => chatStartMock(...a),
  chatSteer: () => Promise.resolve(false),
  chatReset: (...a: unknown[]) => chatResetMock(...a),
  chatCancel: () => Promise.resolve([]),
  chatStop: (...a: unknown[]) => chatStopMock(...a),
  chatBgTasks: () => Promise.resolve([]),
  chatNotify: () => Promise.resolve(),
  chatInterrupted: () => Promise.resolve([]),
  agentModels: () => Promise.resolve([]),
}));

const disk = new Map<string, { v: 1; messages: unknown[]; sessions: Record<string, string> }>();
vi.mock("./agentThreads", () => ({
  loadThread: async (id: string) => disk.get(id) ?? null,
  saveThread: async (id: string, t: { v: 1; messages: unknown[]; sessions: Record<string, string> }) => void disk.set(id, t),
  saveThreadIfAbsent: async () => true,
  deleteThread: async (id: string) => void disk.delete(id),
  pruneThreads: () => Promise.resolve(0),
  listThreads: async () => [],
}));
vi.mock("./memory", () => ({ tidyTakeNote: () => Promise.resolve(null) }));
vi.mock("./workspaces", () => ({ ensureSpace: () => {} }));

import { getSnapshot, sendMessage } from "./agentChatStore";
import { groupRoutines, isRoutineMarker } from "./assistantDisplay";
import { startRoutineRuns, stopRoutineRun } from "./eaRuntime";

const flush = () => new Promise((r) => setTimeout(r, 0));
const wait = (ms: number) => new Promise((r) => setTimeout(r, ms));
const startOf = (thread?: string) => chatStartMock.mock.calls.filter((c) => c[0] === "ea" && c[2].thread === thread);
const ridOf = (thread?: string) => {
  const calls = startOf(thread);
  return calls[calls.length - 1][2].requestId;
};
const markers = () => getSnapshot("ea").messages.filter(isRoutineMarker);
const marker = (runId: string) => markers().find((m) => m.routineRun.runId === runId)!;
const results = () => invokeMock.mock.calls.filter((c) => c[0] === "ea_routine_result").map((c) => c[1] as Record<string, unknown>);

beforeAll(async () => {
  const bag = new Map<string, string>();
  globalThis.localStorage = {
    getItem: (k: string) => bag.get(k) ?? null,
    setItem: (k: string, v: string) => void bag.set(k, v),
    removeItem: (k: string) => void bag.delete(k),
    clear: () => bag.clear(),
    key: () => null,
    length: 0,
  } as unknown as Storage;
  startRoutineRuns();
  await wait(150); // the interrupted-work check and the main thread's file
});

describe("routine runs work in the background", () => {
  it("a routine that fires while the assistant is mid-reply starts at once, in its own thread", async () => {
    sendMessage("ea", "run the nightly build in the background", { channel: "desktop" });
    await flush();
    const mainRid = ridOf(undefined);
    stream({ request_id: mainRid, kind: "delta", text: "Started the build." });

    fire({ id: "r_1", name: "Night analytics", task: "Pull the numbers", prompt: "[Routine: Night analytics] Pull the numbers", runId: "run_1", thread: "rt_1" });
    await flush();
    // Not queued behind the reply: started now, on the routine channel, in its thread.
    const start = startOf("rt_1");
    expect(start).toHaveLength(1);
    expect(start[0][1]).toBe("[Routine: Night analytics] Pull the numbers");
    expect(start[0][2]).toMatchObject({ channel: "routine", routine: "r_1" });
    expect(getSnapshot("ea").queue).toHaveLength(0);
    expect(getSnapshot("ea").streaming).toBe(true);
    expect(marker("run_1").routineRun.state).toBe("running");

    // The main reply goes on and a new message gets answered while the routine works.
    stream({ request_id: mainRid, kind: "delta", text: " It passed." });
    stream({ request_id: mainRid, kind: "done" });
    sendMessage("ea", "great, what's next?", { channel: "desktop" });
    await flush();
    stream({ request_id: ridOf(undefined), kind: "delta", text: "Release notes." });
    stream({ request_id: ridOf(undefined), kind: "done" });

    // The routine reports in its own thread.
    const rRid = ridOf("rt_1");
    stream({ request_id: rRid, kind: "delta", text: "Signups up 4%." });
    stream({ request_id: rRid, kind: "done" });
    await wait(1700); // the moment a finished run gets for a late background report

    const m = marker("run_1");
    expect(m.routineRun.state).toBe("done");
    expect(m.routineRun.summary).toBe("Signups up 4%.");
    expect(m.routineRun.replies?.map((x) => x.parts)).toEqual([[{ type: "text", text: "Signups up 4%." }]]);
    // Filed with the run record: the marker and its reply.
    const res = results().find((r) => r.id === "r_1")!;
    expect(res.summary).toBe("Signups up 4%.");
    expect(res.run).toMatchObject({ runId: "run_1", status: "ok" });
    expect((res.run as { messageIds: string[] }).messageIds[0]).toBe(m.id);
    // Its thread is closed on the backend.
    expect(chatResetMock.mock.calls.some((c) => c[0] === "ea" && c[1] === "rt_1")).toBe(true);

    // The thread: the main replies are normal messages, the routine one row.
    const items = groupRoutines(getSnapshot("ea").messages);
    const shown = items.map((it) => (it.kind === "routine" ? `routine:${it.run.name}` : partsText(it.m)));
    expect(shown).toEqual([
      "run the nightly build in the background",
      "Started the build. It passed.",
      "routine:Night analytics",
      "great, what's next?",
      "Release notes.",
    ]);
  });

  it("at most two run at once; the third waits for a slot, then starts", async () => {
    for (const n of ["a", "b", "c"]) fire({ id: `r_${n}`, name: `R${n}`, task: "t", prompt: `[Routine: R${n}] t`, runId: `run_${n}`, thread: `rt_${n}` });
    await flush();
    expect(startOf("rt_a")).toHaveLength(1);
    expect(startOf("rt_b")).toHaveLength(1);
    expect(startOf("rt_c")).toHaveLength(0);
    expect(marker("run_c").routineRun.state).toBe("queued");

    const rid = ridOf("rt_a");
    stream({ request_id: rid, kind: "delta", text: "A done." });
    stream({ request_id: rid, kind: "done" });
    await wait(1700);
    expect(marker("run_a").routineRun.state).toBe("done");
    expect(startOf("rt_c")).toHaveLength(1);
    expect(marker("run_c").routineRun.state).toBe("running");
  });

  it("a run can be stopped from its row; a queued one never starts", async () => {
    // b and c are running from the test above.
    stopRoutineRun(marker("run_b").id);
    await flush();
    expect(chatStopMock.mock.calls.some((c) => c[0] === "ea" && c[1] === "rt_b")).toBe(true);
    // The backend ends the stopped turn.
    stream({ request_id: ridOf("rt_b"), kind: "error", text: "terminated" });
    await wait(50);
    expect(marker("run_b").routineRun.state).toBe("cancelled");
    expect(results().find((r) => r.id === "r_b")?.run).toMatchObject({ status: "cancelled" });

    fire({ id: "r_d", name: "Rd", task: "t", prompt: "[Routine: Rd] t", runId: "run_d", thread: "rt_d" });
    fire({ id: "r_e", name: "Re", task: "t", prompt: "[Routine: Re] t", runId: "run_e", thread: "rt_e" });
    await flush();
    expect(marker("run_e").routineRun.state).toBe("queued");
    stopRoutineRun(marker("run_e").id);
    expect(marker("run_e").routineRun.state).toBe("cancelled");
    expect(startOf("rt_e")).toHaveLength(0);
  });

  it("the same run is never started twice", async () => {
    const before = markers().length;
    fire({ id: "r_d", name: "Rd", task: "t", prompt: "[Routine: Rd] t", runId: "run_d", thread: "rt_d" });
    await flush();
    expect(markers()).toHaveLength(before);
  });
});

function partsText(m: { parts: { type: string; text?: string }[] }): string {
  return m.parts.map((p) => (p.type === "text" ? p.text : "")).join("");
}
