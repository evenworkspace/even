import { describe, expect, it, vi } from "vitest";

vi.mock("@tauri-apps/api/core", () => ({ invoke: vi.fn(() => Promise.resolve(null)) }));
vi.mock("@tauri-apps/api/event", () => ({ listen: vi.fn(() => Promise.resolve(() => {})) }));

import { phoneView, telegramView } from "@/lib/useEaRemote";
import type { ChatMessage } from "@/lib/agentChat";

const u = (id: string, text: string): ChatMessage => ({ id, role: "user", parts: [{ type: "text", text }] });
const a = (id: string, text: string): ChatMessage => ({ id, role: "assistant", parts: [{ type: "text", text }] });

describe("the assistant on the phone and Telegram", () => {
  it("phone: the whole recent thread, channel markers removed", () => {
    const v = phoneView([u("1", "hi"), a("2", "hello"), u("3", "[via phone] from my phone"), a("4", "got it")]);
    expect(v.map((m) => (m.parts[0] as { text: string }).text)).toEqual(["hi", "hello", "from my phone", "got it"]);
  });

  it("telegram: only replies to the latest Telegram message, stopping at a message typed elsewhere", () => {
    const msgs = [
      u("1", "[via telegram] old"),
      a("2", "old answer"),
      u("3", "[via telegram] what's on today?"),
      a("4", "Looking"),
      u("5", "[via telegram] also check mail"), // a Telegram follow-up mid-task
      a("6", "Two meetings and three emails."),
      u("7", "a desktop message later"),
      a("8", "desktop answer"),
    ];
    expect(telegramView(msgs)?.map((m) => m.id)).toEqual(["6"]);
    expect(telegramView(msgs.slice(0, 7))?.map((m) => m.id)).toEqual(["6"]);
    expect(telegramView(msgs.slice(0, 4))?.map((m) => m.id)).toEqual(["4"]);
    expect(telegramView([u("1", "desktop only"), a("2", "x")])).toBeNull();
  });
});
