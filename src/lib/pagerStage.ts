// The phone's side of assistant stage bookmarks.
//
// The phone draws stage items from the message text it already has, and can
// bookmark one. It never sends the item itself (the relay caps phone messages
// at 8 KB, and an app or a table is bigger): it names the assistant message
// and the item's id, and the desktop takes the item from its own copy of the
// conversation, parsed by the same rules as the desktop stage. What is saved
// goes back to the phone as a list of ids in the chat's extras.

import { parseStageSegments, type StageItem } from "@/lib/stage";

type TextMessage = { id: string; role: string; parts: readonly { type: string; text?: string }[] };

/** Most saved ids sent to the phone (the bookmarks file holds 200). */
export const PHONE_SAVED_MAX = 200;

/** The item with this id in that assistant message, or null. */
export function stageItemInMessage(
  messages: readonly TextMessage[],
  messageId: string,
  stageId: string,
): StageItem | null {
  const m = messages.find((x) => x.id === messageId);
  if (!m || m.role !== "assistant") return null;
  for (const p of m.parts) {
    if (p.type !== "text" || typeof p.text !== "string") continue;
    for (const seg of parseStageSegments(p.text)) {
      if (seg.type === "item" && seg.item.id === stageId) return seg.item;
    }
  }
  return null;
}

/** The ids the phone marks as saved. */
export function phoneSavedIds(bookmarks: readonly { id: string }[]): string[] {
  const out: string[] = [];
  const seen = new Set<string>();
  for (const b of bookmarks) {
    if (typeof b.id !== "string" || !b.id || seen.has(b.id)) continue;
    seen.add(b.id);
    out.push(b.id);
    if (out.length >= PHONE_SAVED_MAX) break;
  }
  return out;
}

/** A stage block bigger than this (JSON characters) is too big for the
 *  phone's chat frame (pager.rs CHAT_FRAME_BUDGET is 96 KB for the whole
 *  window), so the phone gets a stub naming it instead. */
export const PHONE_BLOCK_MAX = 40_000;

/** The text with each oversized even-stage block replaced by a stub
 *  ({id, kind, title, open: "desktop"}) the phone shows as a one-line
 *  "Open on desktop" card. Without it the frame would clip the reply
 *  mid-block and the phone would show raw HTML. The desktop never sees the
 *  stub: this only shapes what goes to the phone. */
export function shrinkStageForPhone(text: string, max = PHONE_BLOCK_MAX): string {
  if (!text.includes("```even-stage")) return text;
  const re = /```even-stage[ \t]*\r?\n/g;
  let out = "";
  let cursor = 0;
  while (re.exec(text)) {
    const bodyStart = re.lastIndex;
    const close = text.indexOf("```", bodyStart);
    if (close < 0) {
      // Still streaming a big block: keep only its opening fence, so the
      // phone shows that an item is on its way instead of raw markup.
      if (text.length - bodyStart > max) {
        out += text.slice(cursor, bodyStart);
        cursor = text.length;
      }
      break;
    }
    const body = text.slice(bodyStart, close);
    if (body.length > max) {
      out += text.slice(cursor, bodyStart) + stubFor(body) + "\n";
      cursor = close;
    }
    re.lastIndex = close + 3;
  }
  return cursor === 0 ? text : out + text.slice(cursor);
}

function stubFor(body: string): string {
  let id = "item";
  let kind = "app";
  let title = "";
  try {
    const o = JSON.parse(body) as Record<string, unknown>;
    if (typeof o.id === "string" && o.id.trim()) id = o.id.trim().slice(0, 80);
    if (typeof o.kind === "string" && o.kind.trim()) kind = o.kind.trim().slice(0, 32);
    if (typeof o.title === "string") title = o.title.trim().slice(0, 120);
  } catch {
    // Bad JSON: the desktop drops the block, so the phone drops it too (an
    // empty body never parses).
    return "";
  }
  return JSON.stringify({ id, kind, title: title || id, open: "desktop" });
}
