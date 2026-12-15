// The assistant's chats. The main one is where Telegram, the phone, routines
// and agent updates land; the user opens side chats for separate tasks, and
// they run beside it. This file names them and sorts them by day; the threads
// themselves are agentChatStore's.

import { invoke } from "@tauri-apps/api/core";
import { partsText, splitAttachments, type ChatMessage } from "@/lib/agentChat";
import { VIA_RE } from "@/lib/assistantDisplay";
import { markUnread, onThreadChange, peekThread, setActiveThread, removeThread, setThreadTitle, threadReady, type AgentChatState } from "@/lib/agentChatStore";
import type { ThreadInfo } from "@/lib/agentThreads";
import { EA_ID } from "@/lib/eaId";
import { isRoutineThread } from "@/lib/eaRoutineRuns";

export const MAIN_CHAT = "Main chat";
export const NEW_CHAT = "New chat";

/** A chat the user opened beside the main one. */
export const isSideChat = (key: string) => key.startsWith(`${EA_ID}--`) && !isRoutineThread(key);

export const chatTitle = (t: Pick<ThreadInfo, "key" | "title">) => (t.key === EA_ID ? MAIN_CHAT : t.title.replace(VIA_RE, "") || NEW_CHAT);

/** Open a chat and bring something in it into view, once it is drawn. False
 *  when it is not there. */
export async function showIn(key: string, find: () => Element | null): Promise<boolean> {
  setActiveThread(EA_ID, key);
  for (let i = 0; i < 20; i++) {
    const el = find();
    if (el) {
      el.scrollIntoView({ block: "center", behavior: "smooth" });
      return true;
    }
    await new Promise((r) => setTimeout(r, 50));
  }
  return false;
}

/** What was typed in a chat and not sent is kept under this key. */
export const draftKey = (thread: string) => `even.ea.draft.v1${thread === EA_ID ? "" : `.${thread}`}`;

/** Delete a side chat, what was typed in it too. */
export function deleteChat(key: string) {
  removeThread(key);
  try {
    localStorage.removeItem(draftKey(key));
  } catch {
    /* nothing kept */
  }
}

// ---- the list, by day ----

const dayStart = (ms: number) => new Date(ms).setHours(0, 0, 0, 0);

/** "Today", "Yesterday", then the date ("Friday 12 December", with the year
 *  once it is another one). */
export function dayLabel(ms: number, now = Date.now()): string {
  const day = dayStart(ms);
  const today = dayStart(now);
  if (day >= today) return "Today";
  // Not 24 hours back: a day can be 23 or 25 hours long.
  if (day === dayStart(today - 1)) return "Yesterday";
  const year = new Date(ms).getFullYear() !== new Date(now).getFullYear();
  return new Date(ms).toLocaleDateString(undefined, { weekday: "long", day: "numeric", month: "long", ...(year ? { year: "numeric" } : {}) });
}

export type ChatDay = { label: string; chats: ThreadInfo[] };

/** Side chats that match, newest first, under their day. */
export function chatsByDay(threads: ThreadInfo[], search = "", now = Date.now()): ChatDay[] {
  const q = search.trim().toLowerCase();
  const days: ChatDay[] = [];
  const mine = threads
    .filter((t) => isSideChat(t.key) && (!q || chatTitle(t).toLowerCase().includes(q)))
    .sort((a, b) => b.updated_ms - a.updated_ms);
  for (const t of mine) {
    const label = dayLabel(t.updated_ms, now);
    const last = days[days.length - 1];
    if (last?.label === label) last.chats.push(t);
    else days.push({ label, chats: [t] });
  }
  return days;
}

// ---- names ----

/** A chat is named after its first reply, and once more when it has gone on
 *  long enough to show what it is about. */
const AGAIN_AT = 4;

const said = (m: ChatMessage) => m.role === "user" && !m.routineRun && !m.notice;

/** How many messages the user has sent, if the chat is due a name now. */
export function titleDue(s: AgentChatState): number | null {
  if (s.streaming || s.titleAt === -1) return null;
  const n = s.messages.filter(said).length;
  if (!n || !s.messages.some((m) => m.role === "assistant" && !m.error && !m.notice && partsText(m.parts).trim())) return null;
  if (s.titleAt === undefined) return n;
  return s.titleAt < AGAIN_AT && n >= AGAIN_AT ? n : null;
}

/** What the name is written from: how the chat starts, and where it is now. */
export function titleText(messages: ChatMessage[]): string {
  const lines = messages
    .filter((m) => !m.routineRun && !m.notice)
    .map((m) => {
      const text = splitAttachments(partsText(m.parts).replace(VIA_RE, "")).text.replace(/\s+/g, " ").trim();
      return text && `${m.role === "user" ? "User" : "Assistant"}: ${text.slice(0, 600)}`;
    })
    .filter(Boolean);
  return (lines.length > 8 ? [...lines.slice(0, 4), ...lines.slice(-4)] : lines).join("\n");
}

/** Name side chats as they go, and mark one as new when its reply is done
 *  while the user looks elsewhere. Main window only; returns the way to stop. */
export function startSideChats(): () => void {
  const replying = new Set<string>();
  const busy = new Set<string>();
  // One try per chat and length: a computer without a CLI that can write
  // names keeps the first message.
  const tried = new Map<string, number>();
  return onThreadChange((key, now) => {
    if (!now || !isSideChat(key)) return;
    const s = peekThread(key);
    if (!s) return void replying.delete(key);
    if (s.streaming) replying.add(key);
    // After the store is done telling everyone about the reply itself.
    else if (replying.delete(key)) queueMicrotask(() => peekThread(key) && markUnread(key));
    if (busy.has(key) || !threadReady(key)) return;
    const n = titleDue(s);
    if (n === null || tried.get(key) === n) return;
    tried.set(key, n);
    busy.add(key);
    void invoke<string>("ea_thread_title", { text: titleText(s.messages) })
      .then((title) => title && setThreadTitle(key, title, n))
      .catch(() => {})
      .then(() => void busy.delete(key));
  });
}
