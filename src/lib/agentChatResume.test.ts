import { beforeAll, describe, expect, it, vi } from "vitest";
import type { ChatStreamMsg, InterruptedRun } from "./agentPackages";

// Restarts, queue order and one-run-per-routine in the chat store.

let fireEvent: (payload: ChatStreamMsg) => void = () => {
  throw new Error("listener not registered");
};
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn((_name: string, cb: (ev: { payload: ChatStreamMsg }) => void) => {
    fireEvent = (payload) => cb({ payload });
    return Promise.resolve(() => {});
  }),
}));

const chatStartMock = vi.fn((..._args: unknown[]) => Promise.resolve());
const chatCancelMock = vi.fn((..._args: unknown[]) => Promise.resolve([] as string[]));
// What the backend says was interrupted by the last quit (given once).
const INTERRUPTED: InterruptedRun[] = [
  {
    installId: "ea",
    action: "resume",
    agent: "claude",
    model: "opus",
    cwd: "/tmp/work",
    sessionId: "S-old",
    channel: "routine",
    routineId: "r_metrics",
    inflight: ["f_1", "f_2"],
    prompt: "[Even restarted] Pick up the metrics report.",
    notice: 'Even restarted. Picking up "Write the metrics report".',
  },
  {
    installId: "agent-x",
    thread: "t2",
    action: "too_old",
    agent: "codex",
    channel: "routine",
    inflight: [],
    prompt: "",
    notice: "Not picked up after the restart: \"old\" stopped over a day ago. Ask to continue it if it still matters.",
  },
];
vi.mock("./agentPackages", () => ({
  chatStart: (...args: unknown[]) => chatStartMock(...args),
  chatSteer: () => Promise.resolve(false),
  chatReset: () => Promise.resolve(),
  chatBgTasks: () => Promise.resolve([]),
  chatNotify: () => Promise.resolve(),
  chatInterrupted: () => Promise.resolve(INTERRUPTED),
  chatCancel: (...args: unknown[]) => chatCancelMock(...args),
}));

type Thread = { v: 1; messages: unknown[]; sessions: Record<string, string>; queue?: unknown[] };
const disk = new Map<string, Thread>();
// A thread saved with a message still waiting when Even quit.
disk.set("queued-thread", {
  v: 1,
  messages: [{ id: "u1", role: "user", parts: [{ type: "text", text: "and then this" }] }],
  sessions: { claude: "S9" },
  queue: [{ text: "and then this", opts: { channel: "desktop", agent: "claude" } }],
});
vi.mock("./agentThreads", () => ({
  loadThread: async (id: string) => disk.get(id) ?? null,
  saveThread: async (id: string, t: Thread) => void disk.set(id, t),
  saveThreadIfAbsent: async () => false,
  deleteThread: async (id: string) => void disk.delete(id),
  pruneThreads: () => Promise.resolve(0),
}));

import {
  cancelQueued,
  clearChat,
  enqueue,
  getSnapshot,
  isStreaming,
  queuedCount,
  resumeInterrupted,
  sendMessage,
  subscribe,
  waitingLabels,
} from "./agentChatStore";
import { partsText } from "./agentChat";

const flush = () => new Promise((r) => setTimeout(r, 0));
const callOpts = (i: number) => chatStartMock.mock.calls[i][2] as Record<string, unknown>;
const lastCall = () => chatStartMock.mock.calls.length - 1;

beforeAll(() => {
  const bag = new Map<string, string>();
  globalThis.localStorage = {
    getItem: (k: string) => bag.get(k) ?? null,
    setItem: (k: string, v: string) => void bag.set(k, v),
    removeItem: (k: string) => void bag.delete(k),
    clear: () => bag.clear(),
    key: () => null,
    length: 0,
  } as unknown as Storage;
});

describe("queue order", () => {
  const user = (t: string) => ({ text: t, opts: { channel: "desktop" } });
  const routine = (t: string, id: string) => ({ text: `[Routine: ${t}] do it`, opts: { channel: "routine", routineId: id } });

  it("puts the user's messages ahead of waiting routines, in their own order", () => {
    let q = enqueue([], routine("Metrics", "r1"));
    q = enqueue(q, user("first"));
    q = enqueue(q, routine("Brief", "r2"));
    q = enqueue(q, user("second"));
    expect(q.map((x) => x.text.slice(0, 18))).toEqual(["first", "second", "[Routine: Metrics]", "[Routine: Brief] d"]);
  });

  it("never queues the same routine twice", () => {
    const q = enqueue(enqueue([], routine("Metrics", "r1")), routine("Metrics", "r1"));
    expect(q).toHaveLength(1);
  });

  it("names what waits for the indicator", () => {
    const q = [user("hi"), routine("Metrics", "r1"), { text: "[Agent update: deploy check] ...", opts: { channel: "agent" } }];
    expect(waitingLabels(q)).toEqual(["Metrics", "deploy check"]);
  });
});

describe("after a restart", () => {
  it("picks up interrupted work with one line and no user bubble, on the old session", async () => {
    subscribe(() => {}); // starts the store, which asks what was interrupted
    await flush();
    await flush();
    const ea = getSnapshot("ea");
    const line = ea.messages.find((m) => m.notice?.kind === "resume");
    expect(line && partsText(line.parts)).toContain("Picking up");
    expect(ea.messages.some((m) => m.role === "user")).toBe(false);
    expect(isStreaming("ea")).toBe(true);
    const call = chatStartMock.mock.calls.find((c) => c[0] === "ea")!;
    expect(call[1]).toBe("[Even restarted] Pick up the metrics report.");
    expect(call[2]).toMatchObject({
      agent: "claude",
      model: "opus",
      cwd: "/tmp/work",
      channel: "routine",
      resumeSession: "S-old",
      routine: "r_metrics",
      inflight: ["f_1", "f_2"],
    });
  });

  it("work that is not resumed only gets its line", () => {
    const t = getSnapshot("agent-x--t2");
    expect(t.messages).toHaveLength(1);
    expect(t.messages[0].notice).toMatchObject({ kind: "resume", status: "not_resumed" });
    expect(chatStartMock.mock.calls.some((c) => c[0] === "agent-x")).toBe(false);
  });

  it("a message still waiting when Even quit is sent once the thread loads", async () => {
    const before = chatStartMock.mock.calls.length;
    getSnapshot("queued-thread");
    await flush();
    await flush();
    expect(chatStartMock.mock.calls.length).toBe(before + 1);
    expect(chatStartMock.mock.calls[lastCall()][1]).toBe("and then this");
    expect(callOpts(lastCall()).resumeSession).toBe("S9");
    // Its bubble was already in the thread: not shown twice.
    const users = getSnapshot("queued-thread").messages.filter((m) => m.role === "user");
    expect(users).toHaveLength(1);
  });
});

describe("one run per routine", () => {
  it("a skipped turn leaves a line, not an empty or failed reply", async () => {
    sendMessage("rt", "[Routine: Metrics] go", { channel: "routine", routineId: "r1" });
    await flush();
    const rid = (callOpts(lastCall()) as { requestId: string }).requestId;
    expect(callOpts(lastCall()).routine).toBe("r1");
    fireEvent({ request_id: rid, kind: "done", text: "skipped" } as ChatStreamMsg);
    const msgs = getSnapshot("rt").messages;
    expect(msgs.some((m) => m.error)).toBe(false);
    expect(msgs[msgs.length - 1].notice).toMatchObject({ kind: "skip" });
    expect(isStreaming("rt")).toBe(false);
  });

  it("a routine fired twice while a reply runs waits once, behind the user's message", async () => {
    sendMessage("rq", "hello");
    await flush();
    const rid = (callOpts(lastCall()) as { requestId: string }).requestId;
    sendMessage("rq", "[Routine: Metrics] go", { channel: "routine", routineId: "r1" });
    sendMessage("rq", "[Routine: Metrics] go", { channel: "routine", routineId: "r1" });
    sendMessage("rq", "also this"); // not steerable here: it waits too
    await flush();
    expect(queuedCount("rq")).toBe(2);
    expect(getSnapshot("rq").queue.map((q) => q.text)).toEqual(["also this", "[Routine: Metrics] go"]);
    // Stopping drops the routine but keeps the user's message.
    cancelQueued("rq");
    await flush();
    expect(getSnapshot("rq").queue.map((q) => q.text)).toEqual(["also this"]);
    expect(chatCancelMock).toHaveBeenCalledWith("rq", undefined);
    fireEvent({ request_id: rid, kind: "done" } as ChatStreamMsg);
    await flush();
    expect(chatStartMock.mock.calls[lastCall()][1]).toBe("also this");
  });
});

describe("a restart yields to a waiting user message", () => {
  it("sends the user's message before the pickup turn", async () => {
    disk.set("prio", {
      v: 1,
      messages: [{ id: "u", role: "user", parts: [{ type: "text", text: "user first" }] }],
      sessions: { claude: "S" },
      queue: [{ text: "user first", opts: { channel: "desktop", agent: "claude" } }],
    });
    resumeInterrupted({
      installId: "prio",
      action: "resume",
      agent: "claude",
      channel: "routine",
      sessionId: "S-old",
      inflight: ["f"],
      prompt: "[Even restarted] Pick up the report.",
      notice: 'Even restarted. Picking up "the report".',
    });
    await flush();
    await flush();
    await flush();
    const calls = chatStartMock.mock.calls.filter((c) => c[0] === "prio");
    expect(calls[0][1]).toBe("user first");
    expect(getSnapshot("prio").queue.map((q) => q.text)).toEqual(["[Even restarted] Pick up the report."]);
    const line = getSnapshot("prio").messages.find((m) => m.notice?.kind === "resume");
    expect(line && partsText(line.parts)).toContain("Picking up");
  });

  it("clearing a chat drops a message that was waiting", async () => {
    sendMessage("clr", "hello");
    await flush();
    sendMessage("clr", "also this");
    await flush();
    expect(queuedCount("clr")).toBe(1);
    clearChat("clr");
    expect(queuedCount("clr")).toBe(0);
    const rid = (callOpts(chatStartMock.mock.calls.findIndex((c) => c[0] === "clr" && c[1] === "hello")) as { requestId: string }).requestId;
    fireEvent({ request_id: rid, kind: "done" } as ChatStreamMsg);
    await flush();
    expect(chatStartMock.mock.calls.filter((c) => c[0] === "clr").map((c) => c[1])).toEqual(["hello"]);
  });
});
