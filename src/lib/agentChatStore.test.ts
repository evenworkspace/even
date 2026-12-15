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
// What the backend says is running when the store starts: one thread whose
// task outlived a UI reload. (After an Even restart it says nothing.)
const RELOAD_TASK = { id: "r1", kind: "local_bash", description: "long build", started_ms: 1000 };
const chatBgTasksMock = vi.fn(() => Promise.resolve([{ install_id: "reloaded", tasks: [RELOAD_TASK] }]));
const chatNotifyMock = vi.fn((..._args: unknown[]) => Promise.resolve());
vi.mock("./agentPackages", () => ({
  chatStart: (...args: unknown[]) => chatStartMock(...args),
  chatSteer: (...args: unknown[]) => chatSteerMock(...args),
  chatReset: (...args: unknown[]) => chatResetMock(...args),
  chatBgTasks: () => chatBgTasksMock(),
  chatNotify: (...args: unknown[]) => chatNotifyMock(...args),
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
  postNotice,
  pruneStoredThreads,
  queuedCount,
  sendMessage,
  setActiveThread,
  subscribe,
  subscribeInstall,
  taskEndLine,
  threadBgTasks,
  threadUnread,
  agentUnread,
  agentBgTaskCount,
  watchThread,
} from "./agentChatStore";
import { partsText, splitAttachments } from "./agentChat";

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
    expect(chatSteerMock).toHaveBeenLastCalledWith("inst-s", "change of plan", undefined, undefined);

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

describe("replies are never silently lost", () => {
  it("a turn that ends with nothing says so instead of showing an empty reply", async () => {
    sendMessage("inst-empty", "hello?");
    await flush();
    fireEvent({ request_id: lastRequestId(), kind: "done" } as ChatStreamMsg);
    await flush();
    const last = getSnapshot("inst-empty").messages.slice(-1)[0];
    expect(last.role).toBe("assistant");
    expect(last.error).toBe(true);
    expect(last.errorText).toMatch(/No reply came back/);
    expect(isStreaming("inst-empty")).toBe(false);
  });

  it("an empty reply superseded by a steered follow-up is dropped, not shown as an error", async () => {
    sendMessage("inst-sup", "first");
    await flush();
    const rid = lastRequestId();
    fireEvent({ request_id: rid, kind: "delta", text: "on it" } as ChatStreamMsg);
    chatSteerMock.mockImplementationOnce(() => Promise.resolve(true));
    sendMessage("inst-sup", "and this");
    await flush();
    fireEvent({ request_id: rid, kind: "done" } as ChatStreamMsg);
    await flush();
    const msgs = getSnapshot("inst-sup").messages;
    expect(msgs.map((m) => `${m.role}:${partsText(m.parts)}`)).toEqual(["user:first", "assistant:on it", "user:and this"]);
    expect(msgs.some((m) => m.error)).toBe(false);
  });

  it("a reply handed over to another surface's message ends quietly", async () => {
    sendMessage("inst-ho", "question");
    await flush();
    fireEvent({ request_id: lastRequestId(), kind: "done", text: "handover" } as ChatStreamMsg);
    await flush();
    const msgs = getSnapshot("inst-ho").messages;
    expect(msgs.map((m) => m.role)).toEqual(["user"]);
    expect(isStreaming("inst-ho")).toBe(false);
  });

  it("adopts a reply the backend started on its own and streams it into the thread", async () => {
    sendMessage("inst-adopt", "start a background job");
    await flush();
    const rid = lastRequestId();
    fireEvent({ request_id: rid, kind: "delta", text: "started" } as ChatStreamMsg);
    fireEvent({ request_id: rid, kind: "done" } as ChatStreamMsg);
    await flush();
    expect(isStreaming("inst-adopt")).toBe(false);

    fireEvent({ request_id: "live:1", kind: "adopt", install_id: "inst-adopt" } as ChatStreamMsg);
    expect(isStreaming("inst-adopt")).toBe(true);
    fireEvent({ request_id: "live:1", kind: "delta", text: "the job finished" } as ChatStreamMsg);
    fireEvent({ request_id: "live:1", kind: "done" } as ChatStreamMsg);
    await flush();
    const msgs = getSnapshot("inst-adopt").messages;
    expect(msgs.map((m) => `${m.role}:${partsText(m.parts)}`)).toEqual([
      "user:start a background job",
      "assistant:started",
      "assistant:the job finished",
    ]);
    expect(isStreaming("inst-adopt")).toBe(false);
  });

  it("an adopted reply fills the steered reply that was still waiting", async () => {
    sendMessage("inst-late", "first");
    await flush();
    const rid = lastRequestId();
    fireEvent({ request_id: rid, kind: "delta", text: "a" } as ChatStreamMsg);
    chatSteerMock.mockImplementationOnce(() => Promise.resolve(true));
    sendMessage("inst-late", "late follow-up");
    await flush();
    // The CLI took the follow-up only after this turn ended: its answer comes
    // as a turn of its own.
    fireEvent({ request_id: rid, kind: "done" } as ChatStreamMsg);
    fireEvent({ request_id: "live:2", kind: "adopt", install_id: "inst-late" } as ChatStreamMsg);
    fireEvent({ request_id: "live:2", kind: "delta", text: "b" } as ChatStreamMsg);
    fireEvent({ request_id: "live:2", kind: "done" } as ChatStreamMsg);
    await flush();
    expect(getSnapshot("inst-late").messages.map((m) => `${m.role}:${partsText(m.parts)}`)).toEqual([
      "user:first",
      "assistant:a",
      "user:late follow-up",
      "assistant:b",
    ]);
  });

  it("a message crossing a background task's report keeps its own reply (the race)", async () => {
    sendMessage("inst-bg", "run a background job");
    await flush();
    fireEvent({ request_id: lastRequestId(), kind: "delta", text: "started" } as ChatStreamMsg);
    fireEvent({ request_id: lastRequestId(), kind: "done" } as ChatStreamMsg);
    await flush();
    // The user sends just as the job finishes: the backend adopted the report
    // a moment before the message reached it.
    sendMessage("inst-bg", "what is 2+2?");
    await flush();
    const rid = lastRequestId();
    fireEvent({ request_id: "live:bg", kind: "adopt", install_id: "inst-bg" } as ChatStreamMsg);
    fireEvent({ request_id: "live:bg", kind: "delta", text: "the job finished" } as ChatStreamMsg);
    fireEvent({ request_id: "live:bg", kind: "done" } as ChatStreamMsg);
    await flush();
    expect(isStreaming("inst-bg")).toBe(true); // our message is still waiting
    fireEvent({ request_id: rid, kind: "delta", text: "4" } as ChatStreamMsg);
    fireEvent({ request_id: rid, kind: "done" } as ChatStreamMsg);
    await flush();
    expect(getSnapshot("inst-bg").messages.map((m) => `${m.role}:${partsText(m.parts)}`)).toEqual([
      "user:run a background job",
      "assistant:started",
      "assistant:the job finished",
      "user:what is 2+2?",
      "assistant:4",
    ]);
    expect(getSnapshot("inst-bg").messages.some((m) => m.error)).toBe(false);
    expect(isStreaming("inst-bg")).toBe(false);
  });

  it("a message sent while only a background report streams is a new turn, not a steer", async () => {
    sendMessage("inst-bg2", "run a background job");
    await flush();
    fireEvent({ request_id: lastRequestId(), kind: "done" } as ChatStreamMsg);
    fireEvent({ request_id: "live:bg2", kind: "adopt", install_id: "inst-bg2" } as ChatStreamMsg);
    fireEvent({ request_id: "live:bg2", kind: "delta", text: "job done" } as ChatStreamMsg);
    const steers = chatSteerMock.mock.calls.length;
    const starts = chatStartMock.mock.calls.length;
    sendMessage("inst-bg2", "thanks, next?");
    await flush();
    expect(chatSteerMock.mock.calls.length).toBe(steers);
    expect(chatStartMock.mock.calls.length).toBe(starts + 1);
    const rid = lastRequestId();
    fireEvent({ request_id: "live:bg2", kind: "done" } as ChatStreamMsg);
    fireEvent({ request_id: rid, kind: "delta", text: "next" } as ChatStreamMsg);
    fireEvent({ request_id: rid, kind: "done" } as ChatStreamMsg);
    await flush();
    expect(getSnapshot("inst-bg2").messages.map((m) => `${m.role}:${partsText(m.parts)}`).slice(-3)).toEqual([
      "assistant:job done",
      "user:thanks, next?",
      "assistant:next",
    ]);
  });

  it("a background report that says nothing leaves no error behind", async () => {
    sendMessage("inst-bg3", "hi");
    await flush();
    fireEvent({ request_id: lastRequestId(), kind: "delta", text: "hello" } as ChatStreamMsg);
    fireEvent({ request_id: lastRequestId(), kind: "done" } as ChatStreamMsg);
    fireEvent({ request_id: "live:bg3", kind: "adopt", install_id: "inst-bg3" } as ChatStreamMsg);
    fireEvent({ request_id: "live:bg3", kind: "done" } as ChatStreamMsg);
    await flush();
    const msgs = getSnapshot("inst-bg3").messages;
    expect(msgs.map((m) => m.role)).toEqual(["user", "assistant"]);
    expect(msgs.some((m) => m.error)).toBe(false);
    expect(isStreaming("inst-bg3")).toBe(false);
  });

  it("adopts into the right thread of an agent", async () => {
    const key = newThreadKey("inst-adopt2");
    sendMessage(key, "hi");
    await flush();
    fireEvent({ request_id: lastRequestId(), kind: "done" } as ChatStreamMsg);
    const thread = key.split("--")[1];
    fireEvent({ request_id: "live:3", kind: "adopt", install_id: "inst-adopt2", thread } as ChatStreamMsg);
    fireEvent({ request_id: "live:3", kind: "delta", text: "later" } as ChatStreamMsg);
    fireEvent({ request_id: "live:3", kind: "done" } as ChatStreamMsg);
    await flush();
    expect(partsText(getSnapshot(key).messages.slice(-1)[0].parts)).toBe("later");
    expect(getSnapshot("inst-adopt2").messages.length).toBe(0);
  });
});

describe("attachments", () => {
  it("are shown under the message and passed to the backend separately", async () => {
    sendMessage("inst-att", "look at these", { attachments: ["/tmp/a.png", "/tmp/notes.txt"] });
    await flush();
    const call = lastCall();
    expect(call[1]).toBe("look at these");
    expect((call[2] as { attachments?: string[] }).attachments).toEqual(["/tmp/a.png", "/tmp/notes.txt"]);
    const user = getSnapshot("inst-att").messages.find((m) => m.role === "user")!;
    expect(splitAttachments(partsText(user.parts))).toEqual({
      text: "look at these",
      paths: ["/tmp/a.png", "/tmp/notes.txt"],
    });
  });

  it("go along with a steered follow-up", async () => {
    sendMessage("inst-att2", "first");
    await flush();
    chatSteerMock.mockImplementationOnce(() => Promise.resolve(true));
    sendMessage("inst-att2", "this one too", { attachments: ["/tmp/b.jpg"] });
    await flush();
    expect(chatSteerMock).toHaveBeenLastCalledWith("inst-att2", "this one too", undefined, ["/tmp/b.jpg"]);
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


describe("background tasks", () => {
  const TASK = { id: "b1", kind: "local_bash", description: "sleep then echo", started_ms: Date.now() - 5000 };
  const bg = (install: string, tasks: (typeof TASK)[], thread?: string) =>
    fireEvent({ request_id: `live:${install}|:bg`, kind: "bg_tasks", install_id: install, thread, tasks } as ChatStreamMsg);
  const ended = (install: string, over: Partial<{ status: string; summary: string; duration_ms: number }> = {}, thread?: string) =>
    fireEvent({
      request_id: `live:${install}|:bg`,
      kind: "bg_done",
      install_id: install,
      thread,
      task: { id: "b1", status: "completed", summary: "Background command completed (exit code 0)", description: "sleep then echo", duration_ms: 182_000, ...over },
    } as ChatStreamMsg);
  const report = (install: string, rid: string, text: string) => {
    fireEvent({ request_id: rid, kind: "adopt", install_id: install } as ChatStreamMsg);
    fireEvent({ request_id: rid, kind: "delta", text } as ChatStreamMsg);
    fireEvent({ request_id: rid, kind: "done" } as ChatStreamMsg);
  };
  const lines = (id: string) => getSnapshot(id).messages.map((m) => `${m.notice ? "notice" : m.role}:${partsText(m.parts)}`);

  async function startedTask(id: string) {
    sendMessage(id, "run it in the background");
    await flush();
    const rid = lastRequestId();
    bg(id, [TASK]);
    fireEvent({ request_id: rid, kind: "delta", text: "started" } as ChatStreamMsg);
    fireEvent({ request_id: rid, kind: "done" } as ChatStreamMsg);
    await flush();
  }

  it("shows the running task after the turn ends, then the finished line above the report", async () => {
    const stop = watchThread("bg-ind");
    await startedTask("bg-ind");
    // The turn is over but the task runs: not streaming, one task.
    expect(isStreaming("bg-ind")).toBe(false);
    expect(threadBgTasks("bg-ind")).toEqual([TASK]);
    expect(agentBgTaskCount("bg-ind")).toBe(1);

    ended("bg-ind");
    expect(threadBgTasks("bg-ind")).toEqual([]);
    report("bg-ind", "live:bg-ind|:1", "All done: printed done-marker");
    bg("bg-ind", []);
    await flush();
    expect(lines("bg-ind")).toEqual([
      "user:run it in the background",
      "assistant:started",
      "notice:Background task finished: sleep then echo · 3m 02s",
      "assistant:All done: printed done-marker",
    ]);
    expect(getSnapshot("bg-ind").messages[2].notice).toMatchObject({ kind: "task", status: "finished" });
    expect(threadBgTasks("bg-ind")).toEqual([]);
    // Watched the whole time: nothing unread, no notification.
    expect(threadUnread("bg-ind")).toBe(false);
    expect(chatNotifyMock).not.toHaveBeenCalledWith("bg-ind", expect.anything());
    stop();
  });

  it("a thread nobody is looking at turns unread and notifies with the report's first line", async () => {
    await startedTask("bg-away");
    ended("bg-away");
    expect(threadUnread("bg-away")).toBe(true);
    expect(agentUnread("bg-away")).toBe(true);
    // The notification waits for the report.
    expect(chatNotifyMock).not.toHaveBeenCalledWith("bg-away", expect.anything());
    report("bg-away", "live:bg-away|:1", "## Build finished\nAll 12 tests passed.");
    await flush();
    expect(chatNotifyMock).toHaveBeenCalledWith("bg-away", "Build finished");
    // Opening the thread reads it.
    const stop = watchThread("bg-away");
    expect(threadUnread("bg-away")).toBe(false);
    stop();
  });

  it("a task that ends during a turn of ours is notified at once, with its line", async () => {
    sendMessage("bg-mid", "something else");
    await flush();
    ended("bg-mid", { status: "failed", summary: "exit code 1", duration_ms: 4000 });
    await flush();
    expect(chatNotifyMock).toHaveBeenCalledWith("bg-mid", "Background task failed: sleep then echo (exit code 1) · 4s");
    // The line sits above the message still waiting for its answer.
    expect(lines("bg-mid")).toEqual(["notice:Background task failed: sleep then echo (exit code 1) · 4s", "user:something else", "assistant:"]);
  });

  it("a notice never takes the place of a reply and is not saved as one", async () => {
    await startedTask("bg-keep");
    ended("bg-keep", { status: "stopped", summary: "Background shell command didn't finish before the previous session ended" });
    report("bg-keep", "live:bg-keep|:1", "It was stopped.");
    await flush();
    await new Promise((r) => setTimeout(r, 350)); // the coalesced write
    const saved = disk.get("bg-keep")!;
    expect(JSON.stringify(saved)).not.toContain("bgTasks");
    const notice = (saved.messages as { notice?: { status: string } }[]).find((m) => m.notice);
    expect(notice?.notice?.status).toBe("stopped");
    expect(lines("bg-keep").slice(-2)).toEqual([
      "notice:Background task stopped: sleep then echo (Background shell command didn't finish before the previous session ended) · 3m 02s",
      "assistant:It was stopped.",
    ]);
  });

  it("Clear drops the indicator and the unread mark", async () => {
    await startedTask("bg-clr");
    ended("bg-clr");
    bg("bg-clr", [TASK]);
    expect(threadUnread("bg-clr")).toBe(true);
    clearChat("bg-clr");
    expect(threadBgTasks("bg-clr")).toEqual([]);
    expect(threadUnread("bg-clr")).toBe(false);
    expect(agentUnread("bg-clr")).toBe(false);
  });

  it("after a reload shows what the backend still runs; after a restart shows nothing", async () => {
    await flush();
    expect(chatBgTasksMock).toHaveBeenCalled();
    expect(threadBgTasks("reloaded")).toEqual([RELOAD_TASK]);
    // Any other thread (its process gone with a restart) has no indicator,
    // since running tasks are never read back from disk.
    disk.set("restarted", { v: 1, messages: [{ id: "x", role: "user", parts: [{ type: "text", text: "hi" }] }], sessions: {} });
    getSnapshot("restarted");
    await flush();
    expect(threadBgTasks("restarted")).toEqual([]);
  });

  it("threads of one agent keep their own tasks", () => {
    const t2 = newThreadKey("bg-multi");
    bg("bg-multi", [TASK], t2.split("--")[1]);
    expect(threadBgTasks(t2)).toEqual([TASK]);
    expect(threadBgTasks("bg-multi")).toEqual([]);
    expect(agentBgTaskCount("bg-multi")).toBe(1);
  });

  it("words the line for each outcome", () => {
    const e = { id: "x", status: "completed", summary: "", description: "deploy", duration_ms: 3_725_000 };
    expect(taskEndLine(e)).toBe("Background task finished: deploy · 1h 02m");
    expect(taskEndLine({ ...e, status: "killed", duration_ms: null })).toBe("Background task stopped: deploy");
    expect(taskEndLine({ ...e, description: "", summary: "Monitor ended" })).toBe("Background task finished: Monitor ended · 1h 02m");
  });
});

describe("postNotice (the overnight memory tidy line)", () => {
  it("adds one system line at the end, unread when nobody is looking", () => {
    postNotice("tidy-away", "Overnight I tidied my memory: condensed 3 old journal notes into a short summary.", {
      kind: "memory",
      status: "finished",
      description: "Memory tidy",
      summary: "",
    });
    const m = getSnapshot("tidy-away").messages;
    expect(m).toHaveLength(1);
    expect(m[0].role).toBe("assistant");
    expect(m[0].notice).toMatchObject({ kind: "memory", status: "finished" });
    expect(partsText(m[0].parts)).toContain("Overnight I tidied my memory");
    expect(threadUnread("tidy-away")).toBe(true);
  });

  it("stays read in a thread the user is watching", () => {
    const stop = watchThread("tidy-here");
    postNotice("tidy-here", "Overnight I tidied my memory.", { kind: "memory", status: "finished", description: "", summary: "" });
    expect(threadUnread("tidy-here")).toBe(false);
    stop();
  });
});
