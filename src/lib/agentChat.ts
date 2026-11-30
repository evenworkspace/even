// Shared agent-chat model + stream reducers.
//
// Extracted from AgentChatPanel so the SAME message shape and the SAME streaming
// logic back both surfaces that render an agent conversation: the desktop chat
// panel and the Agent Pager (which mirrors a phone-driven chat and relays it to
// the phone). Keep this framework-free (no React) so it can run anywhere.

import type { ChatStreamMsg } from "@/lib/agentPackages";

export type ChatRole = "user" | "assistant";

// A single tool/MCP call the agent made. `input`/`output`/`errorText` stream in
// when the runtime provides them.
export type ChatToolCall = {
  id: string;
  name: string;
  input?: unknown;
  output?: unknown;
  errorText?: string;
};

// Ordered stream parts. Text and tool calls are interleaved in arrival order so a
// tool block renders INLINE exactly where the agent invoked it.
export type MessagePart =
  | { type: "text"; text: string }
  | { type: "tool"; tool: ChatToolCall };

export type ChatMessage = {
  id: string;
  role: ChatRole;
  parts: MessagePart[];
  reasoning?: string; // chain-of-thought (claude extended thinking), rendered first
  pending?: boolean;
  error?: boolean;
  errorText?: string;
};

// Older persisted chats stored a flat `content` string + a separate `tools` array.
export type PersistedMessage = {
  id: string;
  role: ChatRole;
  parts?: MessagePart[];
  content?: string;
  reasoning?: string;
  tools?: { name: string }[];
  pending?: boolean;
  error?: boolean;
  errorText?: string;
};

export const nextId = () =>
  typeof crypto !== "undefined" && crypto.randomUUID ? crypto.randomUUID() : `m${Date.now()}-${Math.random()}`;

export function migrateMessage(m: PersistedMessage): ChatMessage {
  if (Array.isArray(m.parts)) {
    return {
      id: m.id,
      role: m.role,
      parts: m.parts,
      reasoning: m.reasoning,
      error: m.error,
      errorText: m.errorText,
    };
  }
  // Legacy shape: rebuild ordered parts (tools used to render above the text, so
  // keep them first to preserve how old transcripts looked).
  const parts: MessagePart[] = [];
  for (const t of m.tools ?? []) {
    parts.push({ type: "tool", tool: { id: nextId(), name: t.name } });
  }
  if (m.content) parts.push({ type: "text", text: m.content });
  return { id: m.id, role: m.role, parts, reasoning: m.reasoning, error: m.error };
}

// Append a text chunk to the trailing text part, or start a new one (after a tool block).
export function appendText(parts: MessagePart[], text: string): MessagePart[] {
  const last = parts[parts.length - 1];
  if (last && last.type === "text") {
    return [...parts.slice(0, -1), { type: "text", text: last.text + text }];
  }
  return [...parts, { type: "text", text }];
}

// Upsert a tool call by its agent-provided id: the first "tool" event creates the
// block (in stream order), later events (input on completion, then "tool_result"
// output) merge into the same block so params + output fill in live.
export function upsertTool(
  parts: MessagePart[],
  patch: { id: string; name?: string; input?: unknown; output?: unknown }
): MessagePart[] {
  const idx = parts.findIndex((p) => p.type === "tool" && p.tool.id === patch.id);
  if (idx === -1) {
    return [
      ...parts,
      {
        type: "tool",
        tool: {
          id: patch.id,
          name: patch.name ?? "tool",
          ...(patch.input !== undefined ? { input: patch.input } : {}),
          ...(patch.output !== undefined ? { output: patch.output } : {}),
        },
      },
    ];
  }
  return parts.map((p, i) =>
    i === idx && p.type === "tool"
      ? {
          type: "tool",
          tool: {
            ...p.tool,
            ...(patch.name !== undefined ? { name: patch.name } : {}),
            ...(patch.input !== undefined ? { input: patch.input } : {}),
            ...(patch.output !== undefined ? { output: patch.output } : {}),
          },
        }
      : p
  );
}

// Flatten the text parts of a message (used for the plain user bubble).
export function partsText(parts: MessagePart[]): string {
  return parts.map((p) => (p.type === "text" ? p.text : "")).join("");
}

// Apply ONE streamed event to the in-flight assistant message. Pure: returns the
// updated message; `done`/`error` signal the caller to stop listening; `session`
// carries a resumable session id (the caller decides whether to persist it).
// This is the single source of truth for delta/reasoning/tool/tool_result/done/
// error handling, shared by the desktop panel and the pager mirror.
export type StreamOutcome = {
  message: ChatMessage;
  session?: string;
  done?: boolean;
  error?: boolean;
};

export function applyStreamEvent(msg: ChatMessage, p: ChatStreamMsg): StreamOutcome {
  if (p.kind === "delta" && p.text) {
    return { message: { ...msg, pending: false, parts: appendText(msg.parts, p.text) } };
  }
  if (p.kind === "reasoning" && p.text) {
    return { message: { ...msg, reasoning: (msg.reasoning ?? "") + p.text } };
  }
  if (p.kind === "tool" && p.toolId) {
    let input: unknown;
    if (p.toolInput) {
      try {
        input = JSON.parse(p.toolInput);
      } catch {
        input = p.toolInput; // not JSON (e.g. a raw shell command) → show as-is
      }
    }
    return {
      message: { ...msg, pending: false, parts: upsertTool(msg.parts, { id: p.toolId, name: p.name, input }) },
    };
  }
  if (p.kind === "tool_result" && p.toolId) {
    return { message: { ...msg, parts: upsertTool(msg.parts, { id: p.toolId, output: p.toolOutput ?? "" }) } };
  }
  if (p.kind === "session" && p.session_id) {
    return { message: msg, session: p.session_id };
  }
  if (p.kind === "done") {
    return { message: { ...msg, pending: false }, done: true };
  }
  if (p.kind === "error") {
    return {
      message: { ...msg, pending: false, error: true, errorText: `Couldn't reach the agent: ${p.text ?? ""}` },
      error: true,
      done: true,
    };
  }
  return { message: msg };
}

/** Most messages a saved thread keeps (the backend's transcript and the
 *  History tab keep the full record). */
export const PERSIST_MAX_MESSAGES = 400;
/** Longest tool input/output a saved thread keeps, in characters. */
export const PERSIST_TOOL_CHARS = 8000;
/** Most characters one saved thread keeps; the oldest messages go first.
 *  Threads are files now (~/.even/agent-threads), so this only bounds how much
 *  the panel parses when it opens a chat. */
export const PERSIST_MAX_CHARS = 1_000_000;

function clipPayload(v: unknown): unknown {
  if (v === undefined || v === null) return v;
  const str = typeof v === "string" ? v : JSON.stringify(v);
  if (str === undefined || str.length <= PERSIST_TOOL_CHARS) return v;
  return `${str.slice(0, PERSIST_TOOL_CHARS)}\n[… clipped from ${str.length.toLocaleString("en-US")} characters]`;
}

/** The persisted copy of a thread. Tool inputs and outputs were most of every
 *  saved thread (one 37-message chat held 375K characters of tool payloads for
 *  53K of conversation). The live thread in memory keeps everything; only what
 *  is written is clipped. */
export function compactForStorage(messages: ChatMessage[]): ChatMessage[] {
  const clipped = messages
    .filter((m) => !m.pending)
    .slice(-PERSIST_MAX_MESSAGES)
    .map((m) =>
      m.parts.some((p) => p.type === "tool")
        ? {
            ...m,
            parts: m.parts.map((p) =>
              p.type === "tool"
                ? { ...p, tool: { ...p.tool, input: clipPayload(p.tool.input), output: clipPayload(p.tool.output) } }
                : p
            ),
          }
        : m
    );
  // Keep the newest messages that fit the budget, and always the latest one.
  let used = 0;
  let start = clipped.length;
  while (start > 0) {
    const size = JSON.stringify(clipped[start - 1]).length + 1;
    if (used + size > PERSIST_MAX_CHARS && start < clipped.length) break;
    used += size;
    start--;
  }
  return clipped.slice(start);
}
