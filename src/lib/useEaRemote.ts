// The user's assistant on the phone pager and in Telegram: ONE conversation.
//
// The phone's assistant chat (install id "ea") and Telegram's messages to the
// assistant are not separate agent chats. They mirror Nova's own thread (the
// same store the desktop Assistant view shows), so history carries across
// desktop, phone and Telegram, and nothing opens in the Even Agents panel.
//
// - Phone: the whole recent thread is pushed to the phone's chat (it replaces
//   its view on every push), with Nova's approval cards inline.
// - Telegram: Nova's replies since the latest Telegram message stream into the
//   "tg-ea" mirror, which edits its Telegram messages in place as they grow.
//
// Messages typed on either surface go into Nova's thread; while Nova is
// working they steer the running task like a desktop follow-up.

import { useEffect } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { partsText, type ChatMessage } from "@/lib/agentChat";
import { getSnapshot, isStreaming, subscribeInstall } from "@/lib/agentChatStore";
import { EA_ID, eaRemoteCommand, sendToEa } from "@/lib/ea";
import type { Gate } from "@/lib/gates";
import { redactMessages } from "@/lib/redact";

/** Telegram's mirror of the assistant (src-tauri/src/telegram.rs EA_CHAT_ID). */
export const TG_EA_CHAT = "tg-ea";
const PHONE_KEY = "even.ea.phoneChats";
/** How much of the thread the phone gets: enough history to scroll back. */
const PHONE_WINDOW = 80;
const VIA_RE = /^\[via (telegram|phone)\]\s*/;

type ChatGate = { gate_id: string; tool: string; command: string; description?: string; cwd?: string; kind?: string };

function loadPhoneChats(): Set<string> {
  try {
    const v = JSON.parse(localStorage.getItem(PHONE_KEY) || "[]");
    return new Set(Array.isArray(v) ? v.filter((x) => typeof x === "string") : []);
  } catch {
    return new Set();
  }
}
function savePhoneChats(s: Set<string>) {
  try {
    localStorage.setItem(PHONE_KEY, JSON.stringify([...s]));
  } catch {
    /* best effort */
  }
}

const textOf = (m: ChatMessage) => (m.role === "user" ? partsText(m.parts) : "");

/** The thread as the phone shows it: recent window, channel markers removed. */
export function phoneView(messages: ChatMessage[]): ChatMessage[] {
  return messages.slice(-PHONE_WINDOW).map((m) =>
    m.role === "user" && VIA_RE.test(textOf(m))
      ? { ...m, parts: [{ type: "text" as const, text: textOf(m).replace(VIA_RE, "") }] }
      : m,
  );
}

/** Nova's replies to the latest Telegram message (Telegram already shows what
 *  the user typed). Ends at the next message typed somewhere else, so a later
 *  desktop conversation is not posted to Telegram. */
export function telegramView(messages: ChatMessage[]): ChatMessage[] | null {
  let start = -1;
  for (let i = messages.length - 1; i >= 0; i--) {
    if (messages[i].role === "user" && textOf(messages[i]).startsWith("[via telegram]")) {
      start = i;
      break;
    }
  }
  if (start === -1) return null;
  const out: ChatMessage[] = [];
  for (const m of messages.slice(start + 1)) {
    if (m.role === "user") {
      if (textOf(m).startsWith("[via telegram]")) continue;
      break;
    }
    out.push(m);
  }
  return out;
}

export function useEaRemote() {
  useEffect(() => {
    const phones = loadPhoneChats();
    let name = "Assistant";
    let gates: ChatGate[] = [];
    let telegramLive = false;
    // Answers to /model and /agent typed on the phone: shown at the end of the
    // phone's thread until the conversation moves on (they are not messages to
    // the assistant, so they are not in its thread).
    let notes: { at: number; msg: ChatMessage }[] = [];
    const last: Record<string, number> = {};
    const timers: Record<string, ReturnType<typeof setTimeout> | null> = {};

    const pushNow = (chatId: string) => {
      last[chatId] = Date.now();
      const msgs = getSnapshot(EA_ID).messages;
      const status = isStreaming(EA_ID) ? "thinking" : "idle";
      if (chatId === TG_EA_CHAT) {
        const view = telegramView(msgs);
        if (!view) return;
        void invoke("pager_push_chat", {
          chatId,
          messagesJson: JSON.stringify(redactMessages(view)),
          title: name,
          status,
          gatesJson: "[]",
        }).catch(() => {});
        return;
      }
      notes = notes.filter((n) => n.at === msgs.length);
      void invoke("pager_push_chat", {
        chatId,
        messagesJson: JSON.stringify(redactMessages([...phoneView(msgs), ...notes.map((n) => n.msg)])),
        title: name,
        status,
        gatesJson: JSON.stringify(gates),
      }).catch(() => {});
    };
    // ~7 pushes a second while streaming, always delivering the final state.
    const push = (chatId: string) => {
      const gap = Date.now() - (last[chatId] || 0);
      if (gap >= 150) pushNow(chatId);
      else if (!timers[chatId])
        timers[chatId] = setTimeout(() => {
          timers[chatId] = null;
          pushNow(chatId);
        }, 150 - gap);
    };
    const pushAll = () => {
      for (const id of phones) push(id);
      if (telegramLive) push(TG_EA_CHAT);
    };

    const unsub = subscribeInstall(EA_ID, pushAll);
    const uns: Promise<() => void>[] = [];
    // The title carries the agent and model ("Nova · Codex · gpt-6.2-sol"):
    // the phone shows the name as the header and the rest on its model chip.
    const AGENTS: Record<string, string> = { claude: "Claude Code", codex: "Codex", opencode: "OpenCode", grok: "Grok" };
    type Cfg = { name?: string; agent?: string; model?: string };
    const titleOf = (c: Cfg | null) => {
      const n = c?.name?.trim() ? c.name.trim() : "Assistant";
      const a = c?.agent ? AGENTS[c.agent] ?? c.agent : "";
      return [n, a, a ? c?.model || "Auto" : ""].filter(Boolean).join(" · ");
    };
    void invoke<Cfg>("ea_config_get")
      .then((c) => (name = titleOf(c)))
      .catch(() => {});
    uns.push(
      listen<Cfg>("ea-config", (e) => {
        name = titleOf(e.payload);
        for (const id of phones) pushNow(id);
      }),
    );

    // A message from Telegram to the assistant: start mirroring the reply.
    uns.push(
      listen<{ channel: string }>("ea-remote", (e) => {
        if (e.payload.channel === "telegram") telegramLive = true;
      }),
    );

    uns.push(
      listen<{ action: string; chatId?: string; installId?: string | null; text?: string }>("pager-chat", (ev) => {
        const p = ev.payload;
        if (p.action === "open" && p.installId === EA_ID && p.chatId) {
          phones.add(p.chatId);
          savePhoneChats(phones);
          pushNow(p.chatId);
        } else if (p.action === "send" && p.chatId && phones.has(p.chatId)) {
          const text = (p.text || "").trim();
          if (!text) return;
          const chatId = p.chatId;
          void eaRemoteCommand(text).then((reply) => {
            if (reply === null) {
              sendToEa(`[via phone] ${text}`, "phone");
              return;
            }
            const at = getSnapshot(EA_ID).messages.length;
            const id = `note-${Date.now()}`;
            notes.push(
              { at, msg: { id: `${id}-q`, role: "user", parts: [{ type: "text", text }] } },
              { at, msg: { id, role: "assistant", parts: [{ type: "text", text: reply }] } },
            );
            pushNow(chatId);
          });
        } else if (p.action === "close" && p.chatId && phones.delete(p.chatId)) {
          savePhoneChats(phones);
        } else if (p.action === "sync") {
          for (const id of phones) pushNow(id);
        }
      }),
    );

    // Nova's approval cards, shown inline in the phone's assistant chat.
    uns.push(
      listen<Gate>("even-gate", (e) => {
        const g = e.payload;
        if (g.runId !== `chat:${EA_ID}`) return;
        gates = [
          ...gates.filter((x) => x.gate_id !== g.gateId),
          { gate_id: g.gateId, tool: g.tool, command: g.command, description: g.description, cwd: g.cwd, kind: g.kind },
        ];
        for (const id of phones) pushNow(id);
      }),
    );
    uns.push(
      listen<{ gateId: string }>("even-gate-resolved", (e) => {
        if (!gates.some((g) => g.gate_id === e.payload.gateId)) return;
        gates = gates.filter((g) => g.gate_id !== e.payload.gateId);
        for (const id of phones) pushNow(id);
      }),
    );

    return () => {
      unsub();
      uns.forEach((u) => void u.then((f) => f()));
      Object.values(timers).forEach((t) => t && clearTimeout(t));
    };
  }, []);
}
