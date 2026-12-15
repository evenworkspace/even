import { beforeEach, describe, expect, it, vi } from "vitest";
import type { ChatStreamMsg, LiveRun } from "./agentPackages";

// A window that reloads mid-answer, and what Stop does to a chat.

type Saved = { v: 1; messages: unknown[]; sessions: Record<string, string>; queue?: unknown[]; held?: unknown[] };
const disk = new Map<string, Saved>();
let fire: (p: ChatStreamMsg) => void;
let live: () => Promise<LiveRun[]> = async () => [];
const chatStart = vi.fn(async (..._a: unknown[]) => undefined);
const chatStop = vi.fn(async (..._a: unknown[]) => undefined);
const chatCompact = vi.fn(async (..._a: unknown[]) => undefined);

vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn((_n: string, cb: (e: { payload: ChatStreamMsg }) => void) => {
    fire = (payload) => cb({ payload });
    return Promise.resolve(() => {});
  }),
}));
vi.mock("./agentPackages", () => ({
  chatStart: (...a: unknown[]) => chatStart(...a),
  chatStop: (...a: unknown[]) => chatStop(...a),
  chatCompact: (...a: unknown[]) => chatCompact(...a),
  chatLive: () => live(),
  chatSteer: async () => false,
  chatReset: async () => undefined,
  chatBgTasks: async () => [],
  chatNotify: async () => undefined,
  chatInterrupted: async () => [],
  chatCancel: async () => [],
}));
vi.mock("./agentThreads", () => ({
  loadThread: async (id: string) => structuredClone(disk.get(id)) ?? null,
  saveThread: async (id: string, t: Saved) => void disk.set(id, structuredClone(t)),
  saveThreadIfAbsent: async () => false,
  deleteThread: async (id: string) => void disk.delete(id),
  pruneThreads: async () => 0,
}));

const tick = (ms = 20) => new Promise((r) => setTimeout(r, ms));
const text = (m: { parts: { type: string; text?: string }[] }) => m.parts.map((p) => p.text ?? "").join("");
const user = (id: string, t: string) => ({ id, role: "user", parts: [{ type: "text", text: t }] });
const run = (over: Partial<LiveRun>): LiveRun => ({ requestId: "r1", installId: "ea", adopted: false, done: false, seq: 5, events: [], ...over });
const ev = (kind: ChatStreamMsg["kind"], over: Partial<ChatStreamMsg> = {}): ChatStreamMsg => ({ request_id: "r1", kind, ...over });

/** A fresh window: the store's module state is new, the disk is not. */
async function reload() {
  vi.resetModules();
  const s = await import("./agentChatStore");
  s.subscribe(() => {});
  s.getSnapshot("ea");
  return s;
}

beforeEach(() => {
  disk.clear();
  live = async () => [];
  vi.clearAllMocks();
});

describe("a window that reloads mid-answer", () => {
  it("rebuilds the reply and goes on without a gap or a repeat", async () => {
    disk.set("ea", {
      v: 1,
      messages: [user("u", "hi"), { id: "a", role: "assistant", rid: "r1", pending: true, parts: [{ type: "text", text: "Hel" }] }],
      sessions: {},
    });
    let give: (r: LiveRun[]) => void = () => {};
    live = () => new Promise((r) => (give = r));
    const s = await reload();
    await tick();
    // These arrive before the record does: one is already in it, one is not.
    fire(ev("delta", { text: "lo", seq: 5 }));
    fire(ev("delta", { text: " Leo", seq: 6 }));
    give([run({ events: [ev("delta", { text: "Hello", seq: 5 })] })]);
    await tick();
    expect(s.getSnapshot("ea").messages.map(text)).toEqual(["hi", "Hello Leo"]);
    expect(s.isStreaming("ea")).toBe(true);
    fire(ev("delta", { text: "!", seq: 7 }));
    fire(ev("done", { seq: 8 }));
    expect(text(s.getSnapshot("ea").messages[1])).toBe("Hello Leo!");
    expect(s.getSnapshot("ea").messages[1].rid).toBeUndefined();
    expect(s.isStreaming("ea")).toBe(false);
  });

  it("gets an answer that finished during the reload, but not one it already had", async () => {
    disk.set("ea", { v: 1, messages: [user("u", "hi"), { id: "a", role: "assistant", rid: "r1", pending: true, parts: [] }], sessions: {} });
    const events = [ev("delta", { text: "All done", seq: 4 }), ev("done", { seq: 5 })];
    live = async () => [run({ done: true, events }), run({ requestId: "r0", done: true, events: [ev("delta", { request_id: "r0", text: "old" })] })];
    const s = await reload();
    await tick();
    expect(s.getSnapshot("ea").messages.map(text)).toEqual(["hi", "All done"]);
    expect(s.isStreaming("ea")).toBe(false);
  });

  it("holds the queue back until the running reply is known", async () => {
    disk.set("ea", {
      v: 1,
      messages: [user("u", "hi"), { id: "a", role: "assistant", rid: "r1", pending: true, parts: [] }, user("u2", "next")],
      sessions: {},
      queue: [{ text: "next", opts: { channel: "desktop" } }],
    });
    live = async () => {
      await tick(30);
      return [run({ events: [] })];
    };
    const s = await reload();
    await tick(80);
    expect(chatStart).not.toHaveBeenCalled();
    fire(ev("delta", { text: "ok", seq: 6 }));
    fire(ev("done", { seq: 7 }));
    await tick();
    expect(chatStart.mock.calls[0][1]).toBe("next");
    expect(s.isStreaming("ea")).toBe(true);
  });

  it("after a real restart keeps what arrived and drops the empty reply", async () => {
    disk.set("ea", {
      v: 1,
      messages: [
        user("u", "hi"),
        { id: "a", role: "assistant", rid: "x1", parts: [{ type: "text", text: "half" }] },
        { id: "b", role: "assistant", rid: "x2", pending: true, parts: [] },
      ],
      sessions: {},
    });
    const s = await reload();
    await tick();
    const m = s.getSnapshot("ea").messages;
    expect(m.map(text)).toEqual(["hi", "half"]);
    expect(m[1].rid).toBeUndefined();
  });
});

describe("stop", () => {
  it("names the reply it stops, and says it was stopped, not failed", async () => {
    const s = await reload();
    await tick();
    s.sendMessage("ea", "go", { channel: "desktop" });
    await tick();
    const rid = (chatStart.mock.calls[0][2] as { requestId: string }).requestId;
    fire({ request_id: rid, kind: "delta", text: "Working on" });
    await s.stopReply("ea");
    expect(chatStop).toHaveBeenCalledWith("ea", undefined, [rid]);
    fire({ request_id: rid, kind: "done", text: "stopped" });
    const m = s.getSnapshot("ea").messages;
    expect(m.some((x) => x.error)).toBe(false);
    expect(text(m[m.length - 2])).toBe("Working on");
    expect(m[m.length - 1].notice?.kind).toBe("stop");
  });

  it("keeps the user's waiting message on hold until they send it, across a reload", async () => {
    let s = await reload();
    await tick();
    s.sendMessage("ea", "first", { channel: "desktop" });
    await tick();
    const rid = (chatStart.mock.calls[0][2] as { requestId: string }).requestId;
    s.sendMessage("ea", "second", { channel: "desktop" });
    await tick();
    await s.stopReply("ea");
    fire({ request_id: rid, kind: "done", text: "stopped" });
    await tick(350);
    expect(chatStart).toHaveBeenCalledTimes(1);
    expect(s.getSnapshot("ea").held?.map((h) => h.text)).toEqual(["second"]);
    s = await reload();
    await tick();
    expect(chatStart).toHaveBeenCalledTimes(1);
    s.resolveHeld("ea", true);
    await tick();
    expect(chatStart.mock.calls[1][1]).toBe("second");
    expect(s.getSnapshot("ea").held).toBeUndefined();
  });

  it("an error after part of the answer is shown as an incomplete reply", async () => {
    const s = await reload();
    await tick();
    s.sendMessage("ea", "go", { channel: "desktop" });
    await tick();
    const rid = (chatStart.mock.calls[0][2] as { requestId: string }).requestId;
    fire({ request_id: rid, kind: "delta", text: "The answer is" });
    fire({ request_id: rid, kind: "error", text: "codex: stream lost" });
    const last = s.getSnapshot("ea").messages.slice(-1)[0];
    expect(text(last)).toBe("The answer is");
    expect(last.errorText).toBe("This reply is incomplete. codex: stream lost");
  });

  it("compact asks the backend once and says so", async () => {
    const s = await reload();
    await tick();
    s.compactChat("ea--side"); // nothing in it yet
    s.sendMessage("ea--side", "hello", { channel: "desktop" });
    await tick();
    s.compactChat("ea--side");
    await tick();
    expect(chatCompact.mock.calls).toEqual([["ea", "side"]]);
    expect(s.getSnapshot("ea--side").messages.slice(-1)[0].notice?.kind).toBe("compact");
  });
});
