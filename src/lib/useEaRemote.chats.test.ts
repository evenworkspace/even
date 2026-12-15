// The assistant's side chats on a phone, through the real thread store: the
// hook's effect runs at once, and events and commands are played by hand.
import { beforeEach, describe, expect, it, vi } from "vitest";

const calls: { cmd: string; args: Record<string, unknown> }[] = [];
const handlers: Record<string, ((e: { payload: unknown }) => void)[]> = {};
const files: Record<string, { title?: string; messages: unknown[] }> = {};

vi.mock("react", async (orig) => ({ ...(await orig<typeof import("react")>()), useEffect: (f: () => void) => void f() }));
vi.mock("@tauri-apps/api/core", () => ({
  invoke: vi.fn(async (cmd: string, args: Record<string, unknown> = {}) => {
    calls.push({ cmd, args });
    const id = args.installId as string;
    if (cmd === "agent_thread_list")
      return Object.entries(files).map(([key, f]) => ({ key, title: f.title ?? "", updated_ms: Date.now(), messages: f.messages.length }));
    if (cmd === "agent_thread_load") return files[id] ? JSON.stringify({ v: 1, sessions: {}, ...files[id] }) : null;
    if (cmd === "ea_config_get") return { name: "Nova", agent: "claude", model: "" };
    return null;
  }),
}));
vi.mock("@tauri-apps/api/event", () => ({
  listen: vi.fn(async (name: string, f: (e: { payload: unknown }) => void) => {
    (handlers[name] ??= []).push(f);
    return () => {};
  }),
}));
const kept: Record<string, string> = {};
vi.stubGlobal("localStorage", {
  getItem: (k: string) => kept[k] ?? null,
  setItem: (k: string, v: string) => void (kept[k] = v),
  removeItem: (k: string) => void delete kept[k],
});

import { phoneChats, phoneThread, useEaRemote } from "@/lib/useEaRemote";
import { getActiveThread } from "@/lib/agentChatStore";

const msg = (id: string, role: string, text: string) => ({ id, role, parts: [{ type: "text", text }] });
const phone = (payload: Record<string, unknown>) => handlers["pager-chat"].forEach((f) => f({ payload: { chatId: "p1", ...payload } }));
const wait = (ms = 450) => new Promise((r) => setTimeout(r, ms));
const frame = () => {
  const c = calls.filter((x) => x.cmd === "pager_push_chat" && x.args.chatId === "p1").pop()!;
  return {
    text: JSON.stringify(JSON.parse(c.args.messagesJson as string)),
    chats: JSON.parse(c.args.extrasJson as string).chats as { open: string; title: string; list: { key: string; title: string; day?: string }[] },
  };
};

describe("phoneThread", () => {
  it("takes the main chat and side chats, nothing else", () => {
    expect(phoneThread("ea")).toBe("ea");
    expect(phoneThread("ea--tabc123")).toBe("ea--tabc123");
    for (const bad of ["ea--rt_x1234", "other", "ea--../../x", "ea--", "", null, 3]) expect(phoneThread(bad)).toBeNull();
  });
});

describe("phoneChats", () => {
  it("lists the main chat first, then side chats by day, capped, without empty ones or routine runs", () => {
    const now = new Date(2026, 11, 14, 12).getTime();
    const t = (key: string, ago: number, messages = 2) => ({ key, title: key, updated_ms: now - ago * 864e5, messages });
    const l = phoneChats([t("ea--told", 1), t("ea--tnew", 0), t("ea--tempty", 0, 0), t("ea--rt_run1", 0), t("ea", 0)], (k) => (k === "ea--told" ? "new" : undefined), now);
    expect(l.map((c) => [c.key, c.day, c.state])).toEqual([
      ["ea", undefined, undefined],
      ["ea--tnew", "Today", undefined],
      ["ea--told", "Yesterday", "new"],
    ]);
    expect(phoneChats(Array.from({ length: 90 }, (_, i) => t(`ea--t${i}aaa`, 0)), () => undefined, now)).toHaveLength(41);
  });
});

describe("side chats on the phone", () => {
  beforeEach(() => void (calls.length = 0));

  it("opens, types in, starts and deletes a side chat without moving the desktop", async () => {
    files.ea = { messages: [msg("1", "user", "main hello"), msg("2", "assistant", "main reply")] };
    files["ea--tside01"] = { title: "Plan the launch", messages: [msg("3", "user", "side hello"), msg("4", "assistant", "side reply")] };
    useEaRemote();
    phone({ action: "open", installId: "ea" });
    await wait();
    expect(frame().text).toContain("main reply");
    expect(frame().chats.open).toBe("ea");
    expect(frame().chats.list.map((c) => c.title)).toEqual(["Main chat", "Plan the launch"]);

    phone({ action: "open", installId: "ea", thread: "ea--tside01" });
    await wait();
    expect(frame().text).toContain("side reply");
    expect(frame().text).not.toContain("main reply");
    expect(frame().chats).toMatchObject({ open: "ea--tside01", title: "Plan the launch" });
    expect(getActiveThread("ea")).toBe("ea");

    // Attaching again without naming a chat keeps the one that was open.
    phone({ action: "open", installId: "ea" });
    await wait();
    expect(frame().chats.open).toBe("ea--tside01");

    // A message goes to the chat it was typed in.
    phone({ action: "send", text: "go on", thread: "ea--tside01" });
    await wait();
    const start = calls.filter((c) => c.cmd === "even_agent_chat_start").pop();
    expect(JSON.stringify(start?.args)).toContain("[via phone] go on");
    expect(JSON.stringify(start?.args)).toContain("tside01");

    // A new chat: the phone made its key, nothing is in it yet.
    phone({ action: "open", installId: "ea", thread: "ea--tfresh1" });
    await wait();
    expect(frame().chats).toMatchObject({ open: "ea--tfresh1", title: "New chat" });
    expect(JSON.parse(frame().text)).toEqual([]);

    // Deleting the open chat falls back to the main one; the main one stays.
    phone({ action: "open", installId: "ea", thread: "ea--tside01" });
    phone({ action: "chat_delete", thread: "ea--tside01" });
    phone({ action: "chat_delete", thread: "ea" });
    await wait();
    expect(frame().chats.open).toBe("ea");
    expect(frame().chats.list.map((c) => c.key)).toEqual(["ea"]);
    expect(frame().text).toContain("main reply");
    expect(calls.some((c) => c.cmd === "agent_thread_delete" && c.args.installId === "ea--tside01")).toBe(true);
    expect(calls.some((c) => c.cmd === "agent_thread_delete" && c.args.installId === "ea")).toBe(false);
  }, 15000);
});
