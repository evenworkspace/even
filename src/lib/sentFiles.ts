// Files the assistant sends: on ea_notify and on its chat replies (ea_attach).
//
// The backend (src-tauri/src/ea/attachments.rs) keeps a copy of each file and
// the tool output carries one line, `even-attachments: [...]`, listing them
// (id, name, mime, kind, size; never a local path). Every surface reads that
// line: the desktop chat shows file cards, the phone gets `attachments` on the
// message (useEaRemote.phoneView), and the Telegram mirror sends the files.

import type { ChatMessage } from "@/lib/agentChat";
import { bareTool } from "@/lib/assistantDisplay";

export type SentFile = {
  id: string;
  name: string;
  mime: string;
  kind: "image" | "video" | "audio" | "pdf" | "file";
  size: number;
};

const MARKER = "even-attachments:";
const ID_RE = /^[0-9a-f]{32}$/;
const KINDS = new Set(["image", "video", "audio", "pdf", "file"]);

function outputText(output: unknown): string {
  if (typeof output === "string") return output;
  if (output == null) return "";
  try {
    return JSON.stringify(output);
  } catch {
    return "";
  }
}

/** The files listed in a tool output's marker line (invalid entries dropped). */
export function parseSentFiles(output: unknown): SentFile[] {
  const text = outputText(output);
  const i = text.indexOf(MARKER);
  if (i < 0) return [];
  const line = text.slice(i + MARKER.length).trimStart().split("\n")[0];
  let list: unknown;
  try {
    list = JSON.parse(line);
  } catch {
    return [];
  }
  if (!Array.isArray(list)) return [];
  const out: SentFile[] = [];
  for (const f of list) {
    if (!f || typeof f !== "object") continue;
    const r = f as Record<string, unknown>;
    if (typeof r.id !== "string" || !ID_RE.test(r.id)) continue;
    const kind = typeof r.kind === "string" && KINDS.has(r.kind) ? (r.kind as SentFile["kind"]) : "file";
    out.push({
      id: r.id,
      name: typeof r.name === "string" && r.name ? r.name : "file",
      mime: typeof r.mime === "string" ? r.mime : "application/octet-stream",
      kind,
      size: typeof r.size === "number" && r.size >= 0 ? r.size : 0,
    });
  }
  return out;
}

/** Files an assistant message carries: what its ea_attach and ea_notify
 *  calls sent, once each, in order. */
export function messageFiles(m: Pick<ChatMessage, "parts">): SentFile[] {
  const seen = new Set<string>();
  const out: SentFile[] = [];
  for (const p of m.parts) {
    if (p.type !== "tool") continue;
    const name = bareTool(p.tool.name);
    if (name !== "ea_attach" && name !== "ea_notify") continue;
    for (const f of parseSentFiles(p.tool.output)) {
      if (seen.has(f.id)) continue;
      seen.add(f.id);
      out.push(f);
    }
  }
  return out;
}

export function humanSize(n: number): string {
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${Math.round(n / 1024)} KB`;
  if (n < 1024 * 1024 * 1024) return `${(n / 1024 / 1024).toFixed(1)} MB`;
  return `${(n / 1024 / 1024 / 1024).toFixed(1)} GB`;
}
