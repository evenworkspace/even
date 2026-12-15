import { describe, expect, it, vi } from "vitest";
import type { ChatMessage } from "@/lib/agentChat";
import type { AgentChatState } from "@/lib/agentChatStore";

const invoke = vi.fn(async (..._a: unknown[]) => "Rent for March" as unknown);
vi.mock("@tauri-apps/api/core", () => ({ invoke }));
vi.mock("@tauri-apps/api/event", () => ({ emit: async () => {}, listen: async () => () => {} }));
const chatStart = vi.fn(async (..._a: unknown[]) => {});
const chatStop = vi.fn(async (..._a: unknown[]) => undefined);
const chatReset = vi.fn(async (..._a: unknown[]) => undefined);
vi.mock("@/lib/agentPackages", () => ({
  chatStart,
  chatStop,
  chatReset,
  chatSteer: vi.fn(async () => false),
  chatCancel: vi.fn(async () => undefined),
  chatNotify: vi.fn(async () => undefined),
  chatBgTasks: vi.fn(async () => []),
  chatInterrupted: vi.fn(async () => []),
  agentModels: vi.fn(async () => []),
}));
const files = new Map<string, unknown>();
const deleteThread = vi.fn(async (k: string) => void files.delete(k));
vi.mock("@/lib/agentThreads", () => ({
  loadThread: vi.fn(async (k: string) => files.get(k) ?? null),
  saveThread: vi.fn(async (k: string, t: unknown) => void files.set(k, t)),
  saveThreadIfAbsent: vi.fn(async () => false),
  deleteThread,
  listThreads: vi.fn(async () => [...files.keys()].map((key) => ({ key, title: "", updated_ms: 0, messages: 1 }))),
  pruneThreads: vi.fn(async () => 0),
}));

const { chatsByDay, dayLabel, isSideChat, startSideChats, titleDue, titleText } = await import("@/lib/eaChats");
const store = await import("@/lib/agentChatStore");
const { sendToEa } = await import("@/lib/ea");

const wait = (ms = 0) => new Promise((r) => setTimeout(r, ms));
const user = (text: string, ts = 1): ChatMessage => ({ id: `u${text}${ts}`, role: "user", ts, parts: [{ type: "text", text }] });
const reply = (text: string): ChatMessage => ({ id: `a${text}`, role: "assistant", parts: [{ type: "text", text }] });
const state = (messages: ChatMessage[], more: Partial<AgentChatState> = {}) =>
  ({ messages, streaming: false, sessionId: "", sessions: {}, lastAgent: "", queue: [], bgTasks: [], unread: false, ...more }) as AgentChatState;

describe("the list of chats", () => {
  const now = new Date(2026, 11, 14, 15, 0).getTime();
  const at = (y: number, m: number, d: number, h = 12) => new Date(y, m, d, h).getTime();

  it("is grouped by day: today, yesterday, then dates", () => {
    expect(dayLabel(at(2026, 11, 14, 0), now)).toBe("Today");
    expect(dayLabel(at(2026, 11, 13, 23), now)).toBe("Yesterday");
    expect(dayLabel(at(2026, 11, 12), now)).toMatch(/12/);
    expect(dayLabel(at(2026, 11, 12), now)).not.toMatch(/2026/);
    expect(dayLabel(at(2025, 11, 12), now)).toMatch(/2025/);
  });

  it("holds side chats only, newest first, and searches names", () => {
    const t = (key: string, title: string, updated_ms: number) => ({ key, title, updated_ms, messages: 2 });
    const list = [
      t("ea", "main", now),
      t("ea--rt_1", "a routine", now),
      t("ea--t1", "Rent for March", at(2026, 11, 13)),
      t("ea--t2", "Trip", at(2026, 11, 14, 9)),
      t("ea--t3", "Logo", at(2026, 11, 14, 11)),
    ];
    expect(chatsByDay(list, "", now).map((d) => [d.label, d.chats.map((c) => c.title)])).toEqual([
      ["Today", ["Logo", "Trip"]],
      ["Yesterday", ["Rent for March"]],
    ]);
    expect(chatsByDay(list, "rent", now).flatMap((d) => d.chats.map((c) => c.key))).toEqual(["ea--t1"]);
    expect(isSideChat("ea")).toBe(false);
  });
});

describe("names", () => {
  it("come after the first reply and once more later, never over the user's own", () => {
    expect(titleDue(state([user("hi")]))).toBeNull();
    expect(titleDue(state([user("hi"), reply("hello")], { streaming: true }))).toBeNull();
    expect(titleDue(state([user("hi"), reply("hello")]))).toBe(1);
    const four = [1, 2, 3, 4].flatMap((n) => [user(`q${n}`, n), reply(`r${n}`)]);
    expect(titleDue(state(four.slice(0, 6), { title: "x", titleAt: 1 }))).toBeNull();
    expect(titleDue(state(four, { title: "x", titleAt: 1 }))).toBe(4);
    expect(titleDue(state(four, { title: "x", titleAt: 4 }))).toBeNull();
    expect(titleDue(state(four, { title: "mine", titleAt: -1 }))).toBeNull();
  });

  it("are written from the words, not the attachments", () => {
    expect(titleText([user("look\n\n[Attached files]\n- /tmp/secret.png"), reply("ok")])).toBe("User: look\nAssistant: ok");
  });

  it("are stored with the chat", async () => {
    const stop = startSideChats();
    const key = "ea--tname";
    store.getSnapshot(key);
    await wait(5);
    store.appendMessage(key, user("the rent is due"));
    store.appendMessage(key, reply("I'll draft it"));
    await wait(350);
    expect(invoke).toHaveBeenCalledWith("ea_thread_title", expect.anything());
    expect(store.getSnapshot(key).title).toBe("Rent for March");
    expect((files.get(key) as { title?: string }).title).toBe("Rent for March");
    store.setThreadTitle(key, "  My   rent ");
    store.setThreadTitle(key, "Even's idea", 4);
    await wait(5);
    expect(store.getSnapshot(key)).toMatchObject({ title: "My rent", titleAt: -1 });
    stop();
  });
});

describe("side chats", () => {
  it("take the user's messages while open; everything else goes to the main chat", async () => {
    const key = store.startThread("ea");
    sendToEa("for this chat");
    sendToEa("[via telegram] hello", "telegram");
    await wait(5);
    const last = (k: string) => store.getSnapshot(k).messages.filter((m) => m.role === "user").map((m) => (m.parts[0] as { text: string }).text);
    expect(last(key)).toEqual(["for this chat"]);
    expect(last("ea")).toEqual(["[via telegram] hello"]);
    expect(chatStart).toHaveBeenCalledWith("ea", "for this chat", expect.objectContaining({ thread: key.slice(4) }));
  });

  it("show as new when a reply ends while another chat is open", async () => {
    const stop = startSideChats();
    const key = "ea--tnew";
    store.sendMessage(key, "hello", { channel: "desktop" });
    await wait(5);
    expect(store.threadUnread(key)).toBe(false);
    chatStart.mockRejectedValueOnce(new Error("no agent"));
    store.sendMessage("ea--tnew2", "hello", { channel: "desktop" });
    const off = store.watchThread("ea--tnew3");
    await wait(5);
    expect(store.threadUnread("ea--tnew2")).toBe(true);
    off();
    stop();
  });

  it("delete for good, even mid-reply, and leave the main chat alone", async () => {
    const key = store.getActiveThread("ea");
    await wait(350);
    expect(files.has(key)).toBe(true);
    expect(store.isStreaming(key)).toBe(true);
    const main = store.getSnapshot("ea").messages.length;
    store.removeThread(key);
    await wait(5);
    expect(chatStop).toHaveBeenCalledWith("ea", key.slice(4));
    expect(chatReset).toHaveBeenCalledWith("ea", key.slice(4));
    expect(store.getActiveThread("ea")).toBe("ea");
    expect(store.peekThread(key)).toBeUndefined();
    expect(files.has(key)).toBe(false);
    expect(await store.threadExists(key)).toBe(false);
    expect(store.getSnapshot("ea").messages.length).toBe(main);
    store.removeThread("ea");
    expect(store.getSnapshot("ea").messages.length).toBe(main);
  });
});
