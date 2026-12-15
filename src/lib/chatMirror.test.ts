import { beforeEach, describe, expect, it, vi } from "vitest";
import type { ChatMessage } from "@/lib/agentChat";
import type { AgentChatState } from "@/lib/agentChatStore";

// Two copies of the modules, joined by one event bus: the main window and the
// assistant's own window.
type Handler = (e: { payload: unknown }) => void;
const bus = new Map<string, Set<Handler>>();
const log: { event: string; bytes: number }[] = [];
let dropNext = "";
const emit = async (event: string, payload?: unknown) => {
  const text = JSON.stringify(payload ?? null);
  log.push({ event, bytes: text.length });
  if (dropNext === event) {
    dropNext = "";
    return;
  }
  for (const h of [...(bus.get(event) ?? [])]) h({ payload: JSON.parse(text) });
};
const listen = async (event: string, h: Handler) => {
  if (!bus.has(event)) bus.set(event, new Set());
  bus.get(event)!.add(h);
  return () => void bus.get(event)!.delete(h);
};
vi.mock("@tauri-apps/api/event", () => ({ emit, listen }));

const chatStart = vi.fn(async (..._a: unknown[]) => {});
const nothing = async () => undefined;
vi.mock("@/lib/agentPackages", () => ({
  chatStart,
  chatSteer: vi.fn(async () => false),
  chatStop: vi.fn(nothing),
  chatCancel: vi.fn(nothing),
  chatReset: vi.fn(nothing),
  chatNotify: vi.fn(nothing),
  chatBgTasks: vi.fn(async () => []),
  chatInterrupted: vi.fn(async () => []),
}));
const saveThread = vi.fn(nothing);
vi.mock("@/lib/agentThreads", () => ({
  loadThread: vi.fn(async () => null),
  saveThread,
  saveThreadIfAbsent: vi.fn(nothing),
  deleteThread: vi.fn(nothing),
  listThreads: vi.fn(async () => []),
  pruneThreads: vi.fn(nothing),
}));

const wait = (ms = 0) => new Promise((r) => setTimeout(r, ms));

async function windows() {
  vi.resetModules();
  bus.clear();
  log.length = 0;
  const main = { store: await import("@/lib/agentChatStore"), mirror: await import("@/lib/chatMirror") };
  const stopRoutine = vi.fn();
  const stop = main.mirror.serveChatMirror({ stopRoutine });
  main.store.getSnapshot("ea");
  await wait(5);
  vi.resetModules();
  const other = { store: await import("@/lib/agentChatStore"), mirror: await import("@/lib/chatMirror") };
  return { main, other, stopRoutine, stop };
}

const msg = (id: string, text: string): ChatMessage => ({ id, role: "assistant", parts: [{ type: "text", text }] });

describe("splices", () => {
  it("turn any list into any other", async () => {
    const { splice, applySplice } = await import("@/lib/chatMirror");
    const pool = Array.from({ length: 6 }, (_, i) => ({ i }));
    const pick = () => Array.from({ length: Math.floor(Math.random() * 6) }, () => pool[Math.floor(Math.random() * 6)]);
    for (let n = 0; n < 2000; n++) {
      const [a, b] = [pick(), pick()];
      const s = splice(a, b);
      expect(s ? applySplice(a, s) : a).toEqual(b);
    }
  });

  it("send one changed part, and refuse what does not fit", async () => {
    const { diffThread, applyThread } = await import("@/lib/chatMirror");
    const big = msg("m1", "x".repeat(50_000));
    const tool = { type: "text" as const, text: "y".repeat(50_000) };
    const rest = { streaming: true, sessionId: "", sessions: {}, lastAgent: "", queue: [], bgTasks: [], unread: false };
    const a: AgentChatState = { ...rest, messages: [big, { ...msg("m2", ""), parts: [tool, { type: "text", text: "a" }] }] };
    const b: AgentChatState = { ...rest, messages: [big, { ...a.messages[1], parts: [tool, { type: "text", text: "ab" }] }] };
    const p = diffThread("ea", 2, a, b);
    expect(JSON.stringify(p).length).toBeLessThan(400);
    expect(applyThread(a, p)).toEqual(b);
    expect(applyThread(undefined, p)).toBeNull();
    expect(applyThread({ ...a, messages: [big] }, p)).toBeNull();
  });
});

describe("the assistant in its own window", () => {
  beforeEach(() => {
    chatStart.mockClear();
    saveThread.mockClear();
  });

  it("shows the conversation, streams it, and starts nothing itself", async () => {
    const { main, other, stop } = await windows();
    main.store.appendMessage("ea", msg("old", "before"));
    other.mirror.startChatMirror();
    await wait(20);
    expect(other.store.getSnapshot("ea").messages.map((m) => m.id)).toEqual(["old"]);

    other.store.sendMessage("ea", "hello", { channel: "desktop" });
    await wait(20);
    expect(chatStart).toHaveBeenCalledTimes(1);
    const rid = (chatStart.mock.calls[0][2] as { requestId: string }).requestId;
    expect(other.store.getSnapshot("ea").streaming).toBe(true);
    for (const w of ["one ", "two ", "three"]) void emit("even-agent-chat", { request_id: rid, kind: "delta", text: w });
    void emit("even-agent-chat", { request_id: rid, kind: "done" });
    await wait(20);
    expect(other.store.getSnapshot("ea")).toEqual(main.store.getSnapshot("ea"));
    const last = other.store.getSnapshot("ea").messages.slice(-1)[0];
    expect(last.parts).toEqual([{ type: "text", text: "one two three" }]);
    expect(other.store.getSnapshot("ea").streaming).toBe(false);

    other.store.clearChat("ea");
    await wait(20);
    expect(main.store.getSnapshot("ea").messages).toEqual([]);
    expect(other.store.getSnapshot("ea").messages).toEqual([]);
    stop();
  });

  it("asks for everything again when a change went missing", async () => {
    const { main, other, stop } = await windows();
    other.mirror.startChatMirror();
    await wait(20);
    dropNext = "even-chat-patch";
    main.store.appendMessage("ea", msg("a", "lost"));
    await wait(60);
    main.store.appendMessage("ea", msg("b", "seen"));
    await wait(60);
    expect(other.store.getSnapshot("ea").messages.map((m) => m.id)).toEqual(["a", "b"]);
    stop();
  });

  it("a message is sent once, however often it is asked for", async () => {
    const { other, stop } = await windows();
    other.mirror.startChatMirror();
    await wait(20);
    dropNext = "even-chat-ack";
    other.store.sendMessage("ea", "once");
    await wait(900);
    expect(log.filter((l) => l.event === "even-chat-call").length).toBeGreaterThan(2);
    expect(chatStart).toHaveBeenCalledTimes(1);
    stop();
  });

  it("follows routine threads, not other agents' chats, and lets go of ended ones", async () => {
    const { main, other, stop } = await windows();
    const { fallbackThreadId, routineThreadKey } = await import("@/lib/eaRoutineRuns");
    const key = routineThreadKey(fallbackThreadId("run-1"));
    other.mirror.startChatMirror();
    await wait(20);
    main.store.appendMessage(key, msg("r", "working"));
    main.store.appendMessage("some-agent", msg("x", "private to its panel"));
    await wait(80);
    expect(other.store.peekThread(key)?.messages.map((m) => m.id)).toEqual(["r"]);
    expect(other.store.peekThread("some-agent")).toBeUndefined();
    main.store.discardThread(key);
    await wait(80);
    expect(other.store.peekThread(key)).toBeUndefined();
    stop();
  });

  it("opens, renames and deletes side chats from either window", async () => {
    const { main, other, stop } = await windows();
    const key = "ea--t1";
    main.store.appendMessage(key, msg("s", "side"));
    await wait(5);
    other.mirror.startChatMirror();
    await wait(20);
    // One the main window has not read yet is read for this one.
    other.store.setActiveThread("ea", "ea--t2");
    expect(other.store.threadReady("ea--t2")).toBe(false);
    await wait(40);
    expect(other.store.threadReady("ea--t2")).toBe(true);
    expect(main.store.getActiveThread("ea")).toBe("ea--t2");
    other.store.setActiveThread("ea", key);
    other.store.setThreadTitle(key, "Rent");
    await wait(80);
    expect(main.store.getSnapshot(key)).toMatchObject({ title: "Rent", titleAt: -1 });
    expect(other.store.getSnapshot(key).title).toBe("Rent");
    let lists = 0;
    other.store.onThreadsChange(() => lists++);
    other.store.removeThread(key);
    expect(other.store.getActiveThread("ea")).toBe("ea");
    await wait(80);
    expect(main.store.peekThread(key)).toBeUndefined();
    expect(other.store.peekThread(key)).toBeUndefined();
    expect(main.store.getActiveThread("ea")).toBe("ea");
    expect(lists).toBeGreaterThan(0);
    stop();
  });

  it("hands over what the store does not own, and what is being read", async () => {
    const { main, other, stopRoutine, stop } = await windows();
    other.mirror.startChatMirror();
    await wait(20);
    other.mirror.callMain("stopRoutine", "marker-1");
    other.mirror.callMain("constructor");
    await wait(20);
    expect(stopRoutine).toHaveBeenCalledWith("marker-1");
    main.store.markUnread("ea");
    expect(main.store.threadUnread("ea")).toBe(true);
    main.store.setRemoteWatching(["ea"]);
    expect(main.store.isWatched("ea")).toBe(true);
    expect(main.store.threadUnread("ea")).toBe(false);
    void emit("even-assistant-window", false);
    expect(main.store.isWatched("ea")).toBe(false);
    // Nobody is listening any more: nothing is sent.
    log.length = 0;
    main.store.appendMessage("ea", msg("later", "x"));
    await wait(80);
    expect(log.filter((l) => l.event === "even-chat-patch")).toEqual([]);
    stop();
  });
});
