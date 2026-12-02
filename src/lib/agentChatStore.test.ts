import { beforeAll, describe, expect, it, vi } from "vitest";
import type { ChatStreamMsg } from "./agentPackages";

// Capture the store's single "even-agent-chat" listener so tests can drive the
// stream exactly as the Rust side does.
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
// Default: the agent cannot be steered (codex/opencode), so follow-ups queue.
const chatSteerMock = vi.fn((..._args: unknown[]) => Promise.resolve(false));
const chatResetMock = vi.fn((..._args: unknown[]) => Promise.resolve());
vi.mock("./agentPackages", () => ({
  chatStart: (...args: unknown[]) => chatStartMock(...args),
  chatSteer: (...args: unknown[]) => chatSteerMock(...args),
  chatReset: (...args: unknown[]) => chatResetMock(...args),
}));

// The thread files (~/.even/agent-threads) as an in-memory disk.
type Thread = { v: 1; messages: unknown[]; sessions: Record<string, string> };
const disk = new Map<string, Thread>();
let loadGate: Promise<void> = Promise.resolve();
const pruneMock = vi.fn((_keep: string[]) => Promise.resolve(0));
vi.mock("./agentThreads", () => ({
  loadThread: async (id: string) => {
    await loadGate;
    return disk.get(id) ?? null;
  },
  saveThread: async (id: string, t: Thread) => void disk.set(id, t),
  saveThreadIfAbsent: async (id: string, t: Thread) => {
    if (disk.has(id)) return false;
    disk.set(id, t);
    return true;
  },
  deleteThread: async (id: string) => void disk.delete(id),
  pruneThreads: (keep: string[]) => pruneMock(keep),
}));

import {
  clearChat,
  getActiveThread,
  getSnapshot,
  isStreaming,
  newThreadKey,
  pruneStoredThreads,
  queuedCount,
  sendMessage,
  setActiveThread,
  subscribe,
  subscribeInstall,
} from "./agentChatStore";
import { partsText } from "./agentChat";

const lastCall = (): unknown[] => chatStartMock.mock.calls[chatStartMock.mock.calls.length - 1];
const lastRequestId = (): string => (lastCall()[2] as { requestId: string }).requestId;

const flush = () => new Promise((r) => setTimeout(r, 0));

beforeAll(() => {
  // The store touches localStorage best-effort; give node a working stand-in.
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

describe("agentChatStore streaming", () => {
  it("applies EVERY stream event, not just the first (freeze regression)", async () => {
    sendMessage("inst-a", "hi");
    await flush();
    const rid = lastRequestId();
    expect(isStreaming("inst-a")).toBe(true);

    // applyStreamEvent clears `pending` on the FIRST event; the old handler then
    // lost the message and dropped everything after this line.
    fireEvent({ request_id: rid, kind: "delta", text: "Hello " } as ChatStreamMsg);
    fireEvent({ request_id: rid, kind: "tool", toolId: "t1", name: "even_todo_list" } as ChatStreamMsg);
    fireEvent({ request_id: rid, kind: "tool_result", toolId: "t1", toolOutput: "[]" } as ChatStreamMsg);
    fireEvent({ request_id: rid, kind: "delta", text: "world" } as ChatStreamMsg);
    fireEvent({ request_id: rid, kind: "done" } as ChatStreamMsg);

    const s = getSnapshot("inst-a");
    const assistant = s.messages[s.messages.length - 1];
    expect(assistant.role).toBe("assistant");
    expect(partsText(assistant.parts)).toBe("Hello world");
    const tool = assistant.parts.find((p) => p.type === "tool");
    expect(tool && tool.type === "tool" ? tool.tool.output : undefined).toBe("[]");
    expect(isStreaming("inst-a")).toBe(false);
  });

  it("routes parallel streams to their own installs", async () => {
    sendMessage("inst-b", "one");
    await flush();
    const ridB = lastRequestId();
    sendMessage("inst-c", "two");
    await flush();
    const ridC = lastRequestId();

    fireEvent({ request_id: ridB, kind: "delta", text: "B-reply" } as ChatStreamMsg);
    fireEvent({ request_id: ridC, kind: "delta", text: "C-reply" } as ChatStreamMsg);
    fireEvent({ request_id: ridB, kind: "done" } as ChatStreamMsg);
    fireEvent({ request_id: ridC, kind: "done" } as ChatStreamMsg);

    const bMsgs = getSnapshot("inst-b").messages;
    expect(partsText(bMsgs[bMsgs.length - 1].parts)).toBe("B-reply");
    const cMsgs = getSnapshot("inst-c").messages;
    expect(partsText(cMsgs[cMsgs.length - 1].parts)).toBe("C-reply");
  });

  it("queues a mid-run follow-up and dispatches it when the turn ends", async () => {
    sendMessage("inst-d", "first");
    await flush();
    const rid1 = lastRequestId();
    const callsBefore = chatStartMock.mock.calls.length;

    sendMessage("inst-d", "follow-up"); // mid-run, not steerable: must queue, not start
    await flush();
    expect(chatStartMock.mock.calls.length).toBe(callsBefore);
    expect(queuedCount("inst-d")).toBe(1);
    // The follow-up is visible in the thread immediately.
    const userTexts = getSnapshot("inst-d")
      .messages.filter((m) => m.role === "user")
      .map((m) => partsText(m.parts));
    expect(userTexts).toContain("follow-up");

    fireEvent({ request_id: rid1, kind: "delta", text: "answer one" } as ChatStreamMsg);
    fireEvent({ request_id: rid1, kind: "done" } as ChatStreamMsg);
    await flush();

    // The queued follow-up dispatched exactly once, and did NOT add a second bubble.
    expect(chatStartMock.mock.calls.length).toBe(callsBefore + 1);
    expect(queuedCount("inst-d")).toBe(0);
    const userCount = getSnapshot("inst-d").messages.filter(
      (m) => m.role === "user" && partsText(m.parts) === "follow-up"
    ).length;
    expect(userCount).toBe(1);
    expect(isStreaming("inst-d")).toBe(true); // the follow-up turn is now running
  });

  it("steers a running turn: no new turn, follow-up in order, reply continues below it", async () => {
    sendMessage("inst-s", "first");
    await flush();
    const rid1 = lastRequestId();
    fireEvent({ request_id: rid1, kind: "delta", text: "working on it" } as ChatStreamMsg);
    const callsBefore = chatStartMock.mock.calls.length;
    chatSteerMock.mockImplementationOnce(() => Promise.resolve(true));

    sendMessage("inst-s", "change of plan");
    await flush();
    expect(chatStartMock.mock.calls.length).toBe(callsBefore); // no second turn
    expect(queuedCount("inst-s")).toBe(0);
    expect(chatSteerMock).toHaveBeenLastCalledWith("inst-s", "change of plan", undefined);

    fireEvent({ request_id: rid1, kind: "delta", text: "done, as you asked" } as ChatStreamMsg);
    fireEvent({ request_id: rid1, kind: "done" } as ChatStreamMsg);
    await flush();
    const roles = getSnapshot("inst-s").messages.map((m) => `${m.role}:${partsText(m.parts)}`);
    expect(roles).toEqual([
      "user:first",
      "assistant:working on it",
      "user:change of plan",
      "assistant:done, as you asked",
    ]);
    expect(isStreaming("inst-s")).toBe(false);
  });

  it("a tool started before a follow-up gets its result in the earlier reply, not a nameless block below", async () => {
    sendMessage("inst-tr", "first");
    await flush();
    const rid1 = lastRequestId();
    fireEvent({ request_id: rid1, kind: "tool", toolId: "t3", name: "Bash", toolInput: "echo three" } as ChatStreamMsg);
    chatSteerMock.mockImplementationOnce(() => Promise.resolve(true));
    sendMessage("inst-tr", "change of plan");
    await flush();
    fireEvent({ request_id: rid1, kind: "tool_result", toolId: "t3", toolOutput: "three" } as ChatStreamMsg);
    fireEvent({ request_id: rid1, kind: "delta", text: "ok" } as ChatStreamMsg);
    fireEvent({ request_id: rid1, kind: "done" } as ChatStreamMsg);
    await flush();
    const msgs = getSnapshot("inst-tr").messages;
    const tools = msgs.flatMap((m, i) => m.parts.filter((p) => p.type === "tool").map((p) => ({ i, p })));
    expect(tools.length).toBe(1); // no nameless duplicate
    expect(msgs[tools[0].i].role).toBe("assistant");
    expect(msgs[tools[0].i + 1].role).toBe("user"); // it sits in the reply above the follow-up
    expect(JSON.stringify(tools[0].p)).toContain("three");
    expect(msgs.every((m) => !m.pending)).toBe(true);
  });

  it("after a mid-task switch of agent or model, a follow-up waits for the next turn on the new choice", async () => {
    sendMessage("inst-sw", "first", { agent: "codex", model: "gpt-6.2-sol" });
    await flush();
    const rid1 = lastRequestId();
    fireEvent({ request_id: rid1, kind: "delta", text: "working" } as ChatStreamMsg);
    chatSteerMock.mockClear();
    const callsBefore = chatStartMock.mock.calls.length;

    sendMessage("inst-sw", "now on grok", { agent: "grok", model: "grok-4.7" });
    await flush();
    expect(chatSteerMock).not.toHaveBeenCalled(); // not steered into the codex turn
    expect(queuedCount("inst-sw")).toBe(1);

    fireEvent({ request_id: rid1, kind: "done" } as ChatStreamMsg);
    await flush();
    expect(chatStartMock.mock.calls.length).toBe(callsBefore + 1); // ran as its own turn
    const opts = lastCall()[2] as { agent?: string; model?: string };
    expect(opts.agent).toBe("grok");
    expect(opts.model).toBe("grok-4.7");
  });

  it("keeps the session id and resumes queued follow-ups with it", async () => {
    sendMessage("inst-e", "first");
    await flush();
    const rid1 = lastRequestId();
    fireEvent({ request_id: rid1, kind: "session", session_id: "sess-42" } as ChatStreamMsg);
    sendMessage("inst-e", "later");
    fireEvent({ request_id: rid1, kind: "done" } as ChatStreamMsg);
    await flush();
    const opts = lastCall()[2] as { resumeSession?: string };
    expect(getSnapshot("inst-e").sessionId).toBe("sess-42");
    expect(opts.resumeSession).toBe("sess-42");
  });

  // The thread-memory bug: resume was gated on `agent === "claude"`, so a codex
  // or opencode chat started a brand-new conversation on every single turn.
  it("resumes codex and opencode threads too, not just claude", async () => {
    for (const agent of ["codex", "opencode"]) {
      const inst = `inst-${agent}`;
      sendMessage(inst, "first", { agent });
      await flush();
      const rid = lastRequestId();
      fireEvent({ request_id: rid, kind: "session", session_id: `${agent}-sess`, agent } as ChatStreamMsg);
      fireEvent({ request_id: rid, kind: "done", agent } as ChatStreamMsg);
      await flush();

      sendMessage(inst, "second", { agent });
      await flush();
      const opts = lastCall()[2] as { resumeSession?: string };
      expect(opts.resumeSession).toBe(`${agent}-sess`);
    }
  });

  // Session stores are per CLI: resuming codex with a claude session id can only
  // fail, so a thread keeps one session per agent and picks by the agent running.
  it("keeps a session per agent and never crosses them", async () => {
    sendMessage("inst-mix", "hi", { agent: "claude" });
    await flush();
    const rid1 = lastRequestId();
    fireEvent({ request_id: rid1, kind: "session", session_id: "c-1", agent: "claude" } as ChatStreamMsg);
    fireEvent({ request_id: rid1, kind: "done", agent: "claude" } as ChatStreamMsg);
    await flush();

    // Switch the picker to codex: there is no codex session yet, so this turn
    // must start fresh rather than hand codex a claude session id.
    sendMessage("inst-mix", "now codex", { agent: "codex" });
    await flush();
    expect((lastCall()[2] as { resumeSession?: string }).resumeSession).toBeUndefined();
    const rid2 = lastRequestId();
    fireEvent({ request_id: rid2, kind: "session", session_id: "x-1", agent: "codex" } as ChatStreamMsg);
    fireEvent({ request_id: rid2, kind: "done", agent: "codex" } as ChatStreamMsg);
    await flush();

    sendMessage("inst-mix", "more codex", { agent: "codex" });
    await flush();
    expect((lastCall()[2] as { resumeSession?: string }).resumeSession).toBe("x-1");
    fireEvent({ request_id: lastRequestId(), kind: "done", agent: "codex" } as ChatStreamMsg);
    await flush();

    // Back to claude: its own session, untouched by the codex detour.
    sendMessage("inst-mix", "back to claude", { agent: "claude" });
    await flush();
    expect((lastCall()[2] as { resumeSession?: string }).resumeSession).toBe("c-1");
  });

  // With no explicit agent the backend resolves one; the thread learns it from
  // the stream so the NEXT turn still resumes the right session store.
  it("resumes using the agent the backend reported when none was requested", async () => {
    sendMessage("inst-auto", "first");
    await flush();
    const rid = lastRequestId();
    fireEvent({ request_id: rid, kind: "session", session_id: "auto-1", agent: "opencode" } as ChatStreamMsg);
    fireEvent({ request_id: rid, kind: "done", agent: "opencode" } as ChatStreamMsg);
    await flush();

    sendMessage("inst-auto", "second");
    await flush();
    expect((lastCall()[2] as { resumeSession?: string }).resumeSession).toBe("auto-1");
  });

  // Clearing must end the thread on BOTH sides: the panel and the durable
  // transcript the backend replays into a fresh turn.
  it("clearing a chat drops its sessions and closes the durable thread", async () => {
    sendMessage("inst-clear", "hi", { agent: "claude" });
    await flush();
    const rid = lastRequestId();
    fireEvent({ request_id: rid, kind: "session", session_id: "c-9", agent: "claude" } as ChatStreamMsg);
    fireEvent({ request_id: rid, kind: "done", agent: "claude" } as ChatStreamMsg);
    await flush();

    chatResetMock.mockClear();
    clearChat("inst-clear");
    expect(chatResetMock).toHaveBeenCalledWith("inst-clear", undefined);
    expect(getSnapshot("inst-clear").sessions).toEqual({});

    sendMessage("inst-clear", "fresh start", { agent: "claude" });
    await flush();
    expect((lastCall()[2] as { resumeSession?: string }).resumeSession).toBeUndefined();
  });
});

describe("agentChatStore notifications", () => {
  const frame = () => new Promise((r) => setTimeout(r, 30));

  it("meta listeners hear stream start/end, never individual tokens", async () => {
    let meta = 0;
    const off = subscribe(() => meta++);
    sendMessage("inst-meta", "go");
    await flush();
    const rid = lastRequestId();
    const afterStart = meta;
    expect(afterStart).toBe(1);
    for (let i = 0; i < 50; i++) fireEvent({ request_id: rid, kind: "delta", text: "x" } as ChatStreamMsg);
    expect(meta).toBe(afterStart);
    fireEvent({ request_id: rid, kind: "done" } as ChatStreamMsg);
    expect(meta).toBe(afterStart + 1);
    off();
  });

  it("a thread's listeners are coalesced per frame and isolated from other threads", async () => {
    sendMessage("inst-p", "p");
    await flush();
    const ridP = lastRequestId();
    sendMessage("inst-q", "q");
    await flush();
    await frame();
    let p = 0;
    let q = 0;
    const offP = subscribeInstall("inst-p", () => p++);
    const offQ = subscribeInstall("inst-q", () => q++);
    for (let i = 0; i < 40; i++) fireEvent({ request_id: ridP, kind: "delta", text: "y" } as ChatStreamMsg);
    await frame();
    expect(p).toBe(1);
    expect(q).toBe(0);
    const pMsgs = getSnapshot("inst-p").messages;
    expect(partsText(pMsgs[pMsgs.length - 1].parts)).toBe("y".repeat(40));
    offP();
    offQ();
  });
});

function fakeStorage(bag: Map<string, string>): Storage {
  return {
    getItem: (k: string) => bag.get(k) ?? null,
    setItem: (k: string, v: string) => void bag.set(k, v),
    removeItem: (k: string) => void bag.delete(k),
    key: (i: number) => [...bag.keys()][i] ?? null,
    get length() {
      return bag.size;
    },
  } as unknown as Storage;
}

const settle = () => new Promise((r) => setTimeout(r, 0));
const userMsg = (id: string, text: string) => ({ id, role: "user", parts: [{ type: "text", text }] });

describe("threads on disk", () => {
  it("moves kept localStorage threads to disk, drops the rest, prunes files", async () => {
    const prev = globalThis.localStorage;
    const bag = new Map<string, string>([
      ["even.agentchat.keep1", JSON.stringify([userMsg("k1", "hello")])],
      ["even.agentsession.keep1", JSON.stringify({ claude: "sess-1" })],
      ["even.agentchat.gone1", "[]"],
      ["even.agentsession.gone1", "{}"],
      ["even.browser.history.v2", "{}"],
    ]);
    globalThis.localStorage = fakeStorage(bag);
    pruneStoredThreads(new Set(["keep1"]));
    await settle();
    expect([...bag.keys()]).toEqual(["even.browser.history.v2"]);
    expect(disk.get("keep1")?.sessions).toEqual({ claude: "sess-1" });
    expect((disk.get("keep1")?.messages[0] as { id: string }).id).toBe("k1");
    expect(disk.has("gone1")).toBe(false);
    expect(pruneMock.mock.calls[pruneMock.mock.calls.length - 1]?.[0]).toContain("keep1");
    globalThis.localStorage = prev;
  });

  it("never overwrites a thread already on disk with a stale browser copy", async () => {
    const prev = globalThis.localStorage;
    disk.set("both1", { v: 1, messages: [userMsg("new", "newer")], sessions: {} });
    globalThis.localStorage = fakeStorage(new Map([["even.agentchat.both1", JSON.stringify([userMsg("old", "older")])]]));
    pruneStoredThreads(new Set(["both1"]));
    await settle();
    expect((disk.get("both1")?.messages[0] as { id: string }).id).toBe("new");
    globalThis.localStorage = prev;
  });

  it("fills a thread from its file after the panel opens it", async () => {
    disk.set("load1", { v: 1, messages: [userMsg("a", "from disk")], sessions: { codex: "s-c" } });
    expect(getSnapshot("load1").messages).toHaveLength(0);
    await settle();
    const s = getSnapshot("load1");
    expect(s.messages.map((m) => m.id)).toEqual(["a"]);
    expect(s.sessions).toEqual({ codex: "s-c" });
  });

  it("keeps a message sent while the file was still loading, after the history", async () => {
    let open!: () => void;
    loadGate = new Promise((r) => (open = r));
    disk.set("race1", { v: 1, messages: [userMsg("h", "history")], sessions: {} });
    getSnapshot("race1");
    sendMessage("race1", "typed early");
    open();
    loadGate = Promise.resolve();
    await settle();
    const ids = getSnapshot("race1").messages.map((m) => m.id);
    expect(ids[0]).toBe("h");
    expect(ids.length).toBe(3); // history, the user message, the pending reply
  });

  it("Clear wins over a file read still in flight", async () => {
    let open!: () => void;
    loadGate = new Promise((r) => (open = r));
    disk.set("clr1", { v: 1, messages: [userMsg("x", "old")], sessions: {} });
    getSnapshot("clr1");
    clearChat("clr1");
    open();
    loadGate = Promise.resolve();
    await settle();
    expect(getSnapshot("clr1").messages).toHaveLength(0);
    expect(disk.has("clr1")).toBe(false);
  });
});

describe("threads of one agent", () => {
  it("run side by side: each stream lands in its own thread", async () => {
    const t2 = newThreadKey("multi");
    sendMessage("multi", "first thread");
    await flush();
    const rid1 = lastRequestId();
    expect((lastCall()[2] as { thread?: string }).thread).toBeUndefined();
    sendMessage(t2, "second thread");
    await flush();
    const rid2 = lastRequestId();
    expect(lastCall()[0]).toBe("multi");
    expect((lastCall()[2] as { thread?: string }).thread).toBe(t2.split("--")[1]);

    // Both stream at once; neither interrupts the other.
    expect(isStreaming("multi")).toBe(true);
    expect(isStreaming(t2)).toBe(true);
    fireEvent({ request_id: rid2, kind: "delta", text: "two" } as ChatStreamMsg);
    fireEvent({ request_id: rid1, kind: "delta", text: "one" } as ChatStreamMsg);
    fireEvent({ request_id: rid1, kind: "done" } as ChatStreamMsg);
    expect(isStreaming("multi--x")).toBe(false);
    // The agent is still busy while any of its threads streams.
    expect(isStreaming("multi")).toBe(true);
    fireEvent({ request_id: rid2, kind: "done" } as ChatStreamMsg);
    expect(isStreaming("multi")).toBe(false);

    const one = getSnapshot("multi").messages;
    const two = getSnapshot(t2).messages;
    expect(partsText(one[one.length - 1].parts)).toBe("one");
    expect(partsText(two[two.length - 1].parts)).toBe("two");
    expect(one).toHaveLength(2);
    expect(two).toHaveLength(2);
  });

  it("Clear resets only that thread on the backend", () => {
    const t2 = newThreadKey("clr-multi");
    clearChat(t2);
    const call = chatResetMock.mock.calls[chatResetMock.mock.calls.length - 1];
    expect(call[0]).toBe("clr-multi");
    expect(call[1]).toBe(t2.split("--")[1]);
  });

  it("remembers which thread each agent shows, and refuses another agent's key", () => {
    expect(getActiveThread("act1")).toBe("act1");
    const t2 = newThreadKey("act1");
    setActiveThread("act1", t2);
    expect(getActiveThread("act1")).toBe(t2);
    setActiveThread("act1", newThreadKey("someone-else"));
    expect(getActiveThread("act1")).toBe(t2);
  });
});

