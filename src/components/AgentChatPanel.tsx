import { ModelList } from "@/components/ModelList";
import { HeldMessages } from "@/components/HeldMessages";
import { AgentLogo } from "@/components/AgentLogo";

import { useEffect, useMemo, useRef, useState } from "react";
import { Icon, Icons } from "@/components/icons";
import { Button } from "@/components/ui/button";
import {
  Conversation,
  ConversationContent,
  ConversationEmptyState,
  ConversationScrollButton,
  useChatScroll,
} from "@/components/ai-elements/conversation";
import { SmoothResponse } from "@/components/ai-elements/smooth-response";
import { Message, MessageContent } from "@/components/ai-elements/message";
import { Reasoning, ReasoningContent, ReasoningTrigger } from "@/components/ai-elements/reasoning";
import { Tool, ToolContent, ToolHeader, ToolInput, ToolOutput } from "@/components/ai-elements/tool";
import type { ToolUIPart } from "ai";
import {
  PromptInput,
  PromptInputBody,
  PromptInputFooter,
  PromptInputSubmit,
  PromptInputTextarea,
  PromptInputTools,
  type PromptInputMessage,
} from "@/components/ai-elements/prompt-input";
import { cn } from "@/lib/utils";
import { BackgroundTasksIndicator, TaskNoticeLine } from "@/components/BackgroundTasks";
import { useViewMode } from "@/lib/ea";
import {
  partsText,
  type ChatToolCall,
} from "@/lib/agentChat";
import {
  clearChat as storeClearChat,
  compactChat,
  getSnapshot,
  deleteChatThread,
  isStreaming as storeIsStreaming,
  queuedCount,
  sendMessage as storeSendMessage,
  setActiveThread,
  startThread,
  useActiveThread,
  useAgentChat,
  useWatchThread,
  threadBgTasks,
  threadUnread,
  agentBgTaskCount,
  agentUnread,
  useChatMeta,
  useThreadList,
} from "@/lib/agentChatStore";
import type { ThreadInfo } from "@/lib/agentThreads";
import type { PagerChat } from "@/lib/usePagerChat";
import {
  agentModels,
  agentSecretAdd,
  agentSecretRemove,
  agentSecrets,
  agentWorkspace,
  pickAttachments,
  savePasted,
  agentMentions,
  agentWorkspaceCreate,
  auditVerify,
  chatHistory,
  killAgentProcess,
  listAgentProcesses,
  removePackage,
  secretDelete,
  secretSetRef,
  setAutoMode,
  useAgentPackages,
  describeMemoryGrant,
  type AgentModels,
  type AgentProcess,
  type AgentSecret,
  type AuditVerifyReport,
  type ChatTurn,
  type InstallRecord,
  type InstalledComponentRecord,
  type MentionEntry,
  type WorkspaceInfo,
} from "@/lib/agentPackages";
import { AuditDialog } from "@/components/AuditDialog";
import {
  ModelSelector,
  ModelSelectorContent,
  ModelSelectorTrigger,
} from "@/components/ai-elements/model-selector";
import { plainError } from "@/lib/plainError";

// Per-agent panel. An Even Agent is a normal coding agent (Claude Code / Codex /
// OpenCode) configured by its package: it runs WITH the package's bundled
// skills/MCPs plus access to the whole Even control plane (the even__* surface),
// all sandboxed by the package's declared capabilities. This panel is that
// agent's home: a real chat interface (built on Vercel AI Elements) plus its
// settings, installed skills/MCPs, runs, and history. It opens in the right
// column like the code panel.
//
// The Chat tab drives the package's configured coding agent (claude/codex/opencode)
// one turn at a time via even_agent_chat_send, in the current workspace, with the
// Even control-plane bridge in its env. Streaming + tool-call bubbles + multi-turn
// memory are the next enhancement.

// Chat model + stream reducers live in @/lib/agentChat (shared with the Agent
// Pager mirror). Types/helpers imported at the top of this file.

type ModelChoice = { agent: string; model: string; label: string };
const modelKey = (installId: string) => `even.agentmodel.${installId}`;
function loadModelChoice(installId: string): ModelChoice | null {
  try {
    const raw = localStorage.getItem(modelKey(installId));
    return raw ? (JSON.parse(raw) as ModelChoice) : null;
  } catch {
    return null;
  }
}

const TABS = [
  { id: "chat", label: "Chat" },
  { id: "settings", label: "Settings" },
  { id: "history", label: "History" },
  { id: "audit", label: "Audit" },
] as const;
type TabId = (typeof TABS)[number]["id"];

// Display names for the coding-agent runtimes (the ids stay lowercase for the
// backend; only what the user reads is cased).

function kindLabel(kind: InstalledComponentRecord["kind"]): string {
  return kind === "mcp" ? "MCP" : kind === "stack" ? "Stack" : "Skill";
}
function kindIcon(kind: InstalledComponentRecord["kind"]) {
  return kind === "mcp" ? Icons.mcp : kind === "stack" ? Icons.apps : Icons.skill;
}

// One tool/MCP call, rendered inline as a collapsible block. The header shows the tool name +
// live status; expanding reveals the input args (pretty JSON) and the output (or a running /
// no-output note, or an error). `running` is true only for the in-flight call while streaming.
export function ToolBlock({ tool, running }: { tool: ChatToolCall; running: boolean }) {
  const state: ToolUIPart["state"] = tool.errorText
    ? "output-error"
    : tool.output !== undefined
      ? "output-available"
      : running
        ? "input-available"
        : "output-available";
  const hasInput = tool.input !== undefined && tool.input !== null;
  const hasResult = tool.output !== undefined || !!tool.errorText;
  return (
    <Tool className="mb-2">
      <ToolHeader title={tool.name} type={`tool-${tool.name}`} state={state} />
      <ToolContent>
        {hasInput ? (
          <ToolInput input={tool.input} />
        ) : (
          <div className="px-2.5 pt-2 text-[11px] text-muted-foreground/70">No parameters captured.</div>
        )}
        {hasResult ? (
          <ToolOutput output={tool.output} errorText={tool.errorText} />
        ) : (
          <div className="px-2.5 pb-2.5 pt-1.5 text-[11px] text-muted-foreground/70">
            {running ? "Running…" : "Completed (no output captured)."}
          </div>
        )}
      </ToolContent>
    </Tool>
  );
}

/** How many messages a chat draws before "Show earlier messages". */
const CHAT_WINDOW = 60;
/** Settled messages scrolled out of view skip layout and paint entirely
 *  (WebKit content-visibility); the reserved size keeps the scrollbar honest. */
const OFFSCREEN_SKIP = { contentVisibility: "auto", containIntrinsicSize: "auto 120px" } as const;

function timeAgo(ms: number): string {
  const s = Math.max(0, Math.round((Date.now() - ms) / 1000));
  if (s < 60) return "now";
  if (s < 3600) return `${Math.floor(s / 60)}m`;
  if (s < 86400) return `${Math.floor(s / 3600)}h`;
  return `${Math.floor(s / 86400)}d`;
}

/** A thread's state as a dot: replying (solid), background task running
 *  (pulsing), unread (ring), or nothing. */
function ThreadDot({ threadKey }: { threadKey: string }) {
  const streaming = storeIsStreaming(threadKey);
  const bg = threadBgTasks(threadKey).length > 0;
  const unread = threadUnread(threadKey);
  return (
    <span
      title={streaming ? "Replying" : bg ? "Background task running" : unread ? "New since you looked" : undefined}
      className={cn(
        "size-1.5 shrink-0 rounded-full",
        streaming ? "bg-primary" : bg ? "bg-primary animate-pulse" : unread ? "ring-1 ring-primary bg-primary/30" : "bg-transparent"
      )}
    />
  );
}

/** The agent's threads: switch between them (a thread left mid-reply keeps
 *  running), start a new one, delete an idle one. */
function ThreadBar({ installId, threadKey }: { installId: string; threadKey: string }) {
  useChatMeta();
  const threads = useThreadList(installId);
  const [open, setOpen] = useState(false);
  const boxRef = useRef<HTMLDivElement | null>(null);
  useEffect(() => {
    if (!open) return;
    const close = (e: MouseEvent) => {
      if (!boxRef.current?.contains(e.target as Node)) setOpen(false);
    };
    window.addEventListener("mousedown", close);
    return () => window.removeEventListener("mousedown", close);
  }, [open]);
  const current = threads.find((t) => t.key === threadKey);
  const label = (t?: ThreadInfo) => t?.title || "New thread";
  const busyElsewhere = threads.some((t) => t.key !== threadKey && storeIsStreaming(t.key));
  const unreadElsewhere = threads.some((t) => t.key !== threadKey && threadUnread(t.key));
  return (
    <div ref={boxRef} className="relative flex h-8 shrink-0 items-center gap-1 border-b border-border px-2">
      <button
        type="button"
        data-even-ui="agent-thread-picker"
        onClick={() => setOpen((o) => !o)}
        className="flex min-w-0 flex-1 items-center gap-1.5 rounded px-1.5 py-1 text-left text-xs text-foreground/80 hover:bg-accent"
        title="Switch thread"
      >
        <ThreadDot threadKey={threadKey} />
        <span className="truncate">{label(current)}</span>
        <span className="shrink-0 text-muted-foreground/60">
          {threads.length > 1 ? `· ${threads.length} threads` : ""}
          {busyElsewhere ? " · another is working" : unreadElsewhere ? " · new in another" : ""}
        </span>
        <Icon icon={Icons.chevronDown} size={11} className="shrink-0 text-muted-foreground/60" />
      </button>
      <button
        type="button"
        data-even-ui="agent-thread-new"
        onClick={() => {
          startThread(installId);
          setOpen(false);
        }}
        className="flex shrink-0 items-center gap-1 rounded px-1.5 py-1 text-xs text-muted-foreground hover:bg-accent hover:text-foreground"
        title="New thread"
      >
        <Icon icon={Icons.threadNew} size={11} />
        New
      </button>
      {open && (
        <div className="absolute left-2 right-2 top-full z-30 mt-1 max-h-72 overflow-y-auto overscroll-contain rounded-lg border border-border bg-popover py-1 shadow-lg">
          {threads.map((t) => {
            const streaming = storeIsStreaming(t.key);
            const bg = threadBgTasks(t.key).length;
            const unread = threadUnread(t.key);
            return (
              <div
                key={t.key}
                className={cn(
                  "group flex items-center gap-2 px-2.5 py-1.5 text-xs",
                  t.key === threadKey ? "bg-accent text-foreground" : "text-foreground/80 hover:bg-accent/60"
                )}
              >
                <button
                  type="button"
                  data-even-ui="agent-thread-item"
                  onClick={() => {
                    setActiveThread(installId, t.key);
                    setOpen(false);
                  }}
                  className="flex min-w-0 flex-1 items-center gap-2 text-left"
                >
                  <ThreadDot threadKey={t.key} />
                  <span className={cn("min-w-0 flex-1 truncate", unread && "font-medium text-foreground")}>{label(t)}</span>
                  <span className="shrink-0 text-muted-foreground/60">
                    {streaming
                      ? "working"
                      : bg
                        ? `${bg} in background`
                        : unread
                          ? "new"
                          : t.messages
                            ? timeAgo(t.updated_ms)
                            : ""}
                  </span>
                </button>
                {!streaming && t.messages > 0 && (
                  <button
                    type="button"
                    onClick={() => deleteChatThread(t.key, threads)}
                    className="shrink-0 rounded p-0.5 text-muted-foreground/50 opacity-0 hover:text-destructive group-hover:opacity-100"
                    title="Delete thread"
                  >
                    <Icon icon={Icons.trash} size={11} />
                  </button>
                )}
              </div>
            );
          })}
        </div>
      )}
    </div>
  );
}

function ChatTab({ record, cwd, threadKey }: { record: InstallRecord; cwd?: string; threadKey: string }) {
  const storeState = useAgentChat(threadKey);
  // On screen: a background task ending here is not "unread". The Assistant
  // view covers the panel, so it only counts in the Workspace.
  useWatchThread(threadKey, useViewMode() === "workspace");
  const [input, setInput] = useState("");
  const [catalog, setCatalog] = useState<AgentModels[]>([]);
  const [agent, setAgent] = useState<string>("");
  const [model, setModel] = useState<string>(""); // model id ("" = agent default)
  const [modelLabel, setModelLabel] = useState<string>("Auto");
  const [modelOpen, setModelOpen] = useState(false);
  const [workspace, setWorkspace] = useState<WorkspaceInfo | null>(null);
  const [creatingWs, setCreatingWs] = useState(false);
  const count = record.components.length || record.registered_names.length;
  const ready = !!workspace?.ready;
  const messages = storeState.messages;
  const sending = storeState.streaming;
  // Long threads draw only their newest messages; "Show earlier" widens the
  // window. Opening a 400-message thread used to parse and lay out all of its
  // markdown at once.
  const [windowSize, setWindowSize] = useState(CHAT_WINDOW);
  const hiddenCount = Math.max(0, messages.length - windowSize);
  const visibleMessages = hiddenCount ? messages.slice(hiddenCount) : messages;

  // The agent's own working folder (consent gate): load it, let the user create it.
  useEffect(() => {
    void agentWorkspace(record.install_id).then(setWorkspace).catch(() => setWorkspace(null));
  }, [record.install_id]);

  const createWorkspace = () => {
    if (creatingWs) return;
    setCreatingWs(true);
    void agentWorkspaceCreate(record.install_id)
      .then(setWorkspace)
      .catch(() => {})
      .finally(() => setCreatingWs(false));
  };

  // Load the real, auto-updating model catalog + restore the saved choice.
  useEffect(() => {
    void agentModels(record.install_id)
      .then((cat) => {
        setCatalog(cat);
        const saved = loadModelChoice(record.install_id);
        const valid =
          !!saved && cat.some((a) => a.agent === saved.agent && a.models.some((m) => m.id === saved.model));
        if (valid && saved) {
          setAgent(saved.agent);
          setModel(saved.model);
          setModelLabel(saved.label);
        } else if (cat[0]) {
          setAgent(cat[0].agent);
          setModel(cat[0].models[0]?.id ?? "");
          setModelLabel(cat[0].models[0]?.label ?? "Auto");
        }
      })
      .catch(() => setCatalog([]));
  }, [record.install_id]);

  // Persist the model choice per install.
  useEffect(() => {
    if (!agent) return;
    try {
      localStorage.setItem(modelKey(record.install_id), JSON.stringify({ agent, model, label: modelLabel }));
    } catch {
      /* ignore */
    }
  }, [agent, model, modelLabel, record.install_id]);

  // Attachments: picked via the paperclip, dropped onto the panel, or pasted
  // as an image. Paths are listed under the message for the agent to read;
  // Claude also gets images inline.
  const [attachments, setAttachments] = useState<string[]>([]);
  useEffect(() => {
    const onFiles = (e: Event) => {
      const d = (e as CustomEvent<{ paths: string[]; target?: string }>).detail;
      if (d?.target === "assistant") return; // dropped on the Assistant, not this panel
      const paths = d?.paths ?? [];
      if (paths.length) setAttachments((a) => [...new Set([...a, ...paths])]);
    };
    window.addEventListener("even-chat-files", onFiles);
    return () => window.removeEventListener("even-chat-files", onFiles);
  }, []);

  const attachPick = () => {
    void pickAttachments()
      .then((paths) => {
        if (paths.length) setAttachments((a) => [...new Set([...a, ...paths])]);
      })
      .catch(() => {});
  };

  const onPaste = (e: React.ClipboardEvent) => {
    const items = Array.from(e.clipboardData?.items ?? []).filter((i) => i.kind === "file");
    if (!items.length) return;
    e.preventDefault();
    for (const item of items) {
      const file = item.getAsFile();
      if (!file) continue;
      const ext = (file.type.split("/")[1] || "png").replace(/[^a-z0-9]/gi, "");
      void file.arrayBuffer().then((buf) => {
        const bytes = new Uint8Array(buf);
        let bin = "";
        for (let i = 0; i < bytes.length; i += 0x8000) {
          bin += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
        }
        return savePasted(btoa(bin), ext).then((path) =>
          setAttachments((a) => [...new Set([...a, path])])
        );
      });
    }
  };

  // @even-<agent> mentions: typing "@" suggests the OTHER installed agents;
  // picking one inserts "@even-<slug>", which the backend turns into
  // delegation instructions (the tagged agent runs as a sub-task and returns
  // its result to this one). Slugs come from Rust — the same list the message
  // parser resolves — so a suggested tag always works.
  const [mentionables, setMentionables] = useState<MentionEntry[]>([]);
  const [mention, setMention] = useState<{ start: number; query: string } | null>(null);
  const [mentionSel, setMentionSel] = useState(0);
  const composerRef = useRef<HTMLDivElement | null>(null);
  const mentionListRef = useRef<HTMLDivElement | null>(null);
  // Set while the mouse is down inside the popup (e.g. dragging its scrollbar),
  // so the textarea blur that causes doesn't close the list mid-drag.
  const mentionPressRef = useRef(false);
  const mentionOpen = !!mention;
  useEffect(() => {
    const el = mentionListRef.current;
    if (!el) return;
    // WKWebView can route a trackpad scroll over this overlay to the chat
    // scroller behind it (scroll latching), leaving the list stuck. A
    // non-passive wheel listener makes WebKit hit-test it in the page, and we
    // scroll the list ourselves.
    const onWheel = (e: WheelEvent) => {
      e.preventDefault();
      e.stopPropagation();
      el.scrollTop += e.deltaMode === 1 ? e.deltaY * 16 : e.deltaY;
    };
    el.addEventListener("wheel", onWheel, { passive: false });
    return () => el.removeEventListener("wheel", onWheel);
  }, [mentionOpen]);
  useEffect(() => {
    // Keep the arrow-key selection visible as it moves past the fold.
    mentionListRef.current
      ?.querySelector<HTMLElement>(`[data-mention-index="${mentionSel}"]`)
      ?.scrollIntoView({ block: "nearest" });
  }, [mentionSel, mentionOpen]);
  useEffect(() => {
    if (!mentionOpen) return;
    const up = () => {
      if (!mentionPressRef.current) return;
      mentionPressRef.current = false;
      composerRef.current?.querySelector("textarea")?.focus();
    };
    window.addEventListener("mouseup", up);
    return () => window.removeEventListener("mouseup", up);
  }, [mentionOpen]);
  useEffect(() => {
    void agentMentions()
      .then((all) => setMentionables(all.filter((m) => m.install_id !== record.install_id)))
      .catch(() => setMentionables([]));
  }, [record.install_id]);

  const mentionMatches = (() => {
    if (!mention) return [];
    const q = mention.query.toLowerCase();
    // "@ev", "@even-" etc. are still the prefix itself: show everything.
    if ("even-".startsWith(q)) return mentionables;
    const bare = q.startsWith("even-") ? q.slice(5) : q;
    return mentionables.filter(
      (m) => m.slug.includes(bare) || m.name.toLowerCase().includes(bare)
    );
  })();

  // The "@token" being typed at the caret (must start the text or follow
  // whitespace), or null when the caret isn't inside one.
  const syncMention = (el: HTMLTextAreaElement) => {
    const caret = el.selectionStart ?? el.value.length;
    const upto = el.value.slice(0, caret);
    const m = /(^|\s)@([a-zA-Z0-9-]*)$/.exec(upto);
    if (m && mentionables.length) {
      setMention({ start: caret - m[2].length - 1, query: m[2] });
      setMentionSel(0);
    } else {
      setMention(null);
    }
  };

  const insertMention = (entry: MentionEntry) => {
    const el = composerRef.current?.querySelector("textarea");
    if (!el || !mention) return;
    const caret = el.selectionStart ?? el.value.length;
    const next = `${el.value.slice(0, mention.start)}@even-${entry.slug} ${el.value.slice(caret)}`;
    // Native setter + input event: PromptInputTextarea is uncontrolled, so this
    // updates both the DOM value and React's onChange mirror.
    const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")?.set;
    setter?.call(el, next);
    el.dispatchEvent(new Event("input", { bubbles: true }));
    const pos = mention.start + `@even-${entry.slug} `.length;
    el.setSelectionRange(pos, pos);
    el.focus();
    setMention(null);
  };

  // Capture-phase so the popup owns the keys while open; otherwise the AI
  // Elements textarea keeps its own Enter-to-submit behavior untouched.
  const onComposerKeyDownCapture = (e: React.KeyboardEvent) => {
    if (!mention || mentionMatches.length === 0) return;
    if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      e.stopPropagation();
      const d = e.key === "ArrowDown" ? 1 : -1;
      setMentionSel((s) => (s + d + mentionMatches.length) % mentionMatches.length);
    } else if (e.key === "Enter" || e.key === "Tab") {
      e.preventDefault();
      e.stopPropagation();
      insertMention(mentionMatches[Math.min(mentionSel, mentionMatches.length - 1)]);
    } else if (e.key === "Escape") {
      e.preventDefault();
      e.stopPropagation();
      setMention(null);
    }
  };

  // Sending while the agent is mid-turn is allowed: the store shows the message
  // immediately and delivers it as the next turn when the current one ends.
  // Sending re-engages stick-to-bottom: if the user had scrolled up into
  // history, the view snaps back down so the streaming response is visible.
  const stick = useChatScroll();

  const handleSubmit = (msg: PromptInputMessage) => {
    const text = (msg.text ?? "").trim();
    if ((!text && attachments.length === 0) || !ready) return;
    const sent = attachments;
    setInput("");
    setAttachments([]);
    setMention(null);
    void stick.scrollToBottom();
    storeSendMessage(threadKey, text, {
      cwd: workspace?.path ?? cwd,
      agent: agent || undefined,
      model: model || undefined,
      // Listed under the message for the agent to read; Claude also gets
      // images inline.
      attachments: sent.length ? sent : undefined,
      // The session to resume is resolved in the store, per agent: it knows which
      // CLI ran last and which of them this thread has a live session with.
    });
  };

  const clearChatFn = () => {
    storeClearChat(threadKey);
  };

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <ThreadBar installId={record.install_id} threadKey={threadKey} />
      <Conversation className="min-h-0 flex-1" instance={stick}>
        {/* As wide as the box below. */}
        <ConversationContent className="gap-4 px-2 py-3">
          {hiddenCount > 0 && (
            <button
              type="button"
              onClick={() => setWindowSize((n) => n + CHAT_WINDOW)}
              className="self-center rounded-full border border-border px-3 py-1 text-xs text-muted-foreground hover:bg-accent hover:text-foreground"
            >
              Show {Math.min(hiddenCount, CHAT_WINDOW)} earlier message{Math.min(hiddenCount, CHAT_WINDOW) === 1 ? "" : "s"}
            </button>
          )}
          {visibleMessages.map((m) => {
            if (m.notice) return <TaskNoticeLine key={m.id} m={m} />;
            if (m.role === "user") {
              return (
                <Message key={m.id} from="user" style={m.pending ? undefined : OFFSCREEN_SKIP}>
                  <MessageContent>{partsText(m.parts)}</MessageContent>
                </Message>
              );
            }
            const hasText = m.parts.some((p) => p.type === "text" && p.text);
            const hasOutput = m.parts.length > 0 || !!m.reasoning;
            // The in-flight tool is the last tool part while the turn is still streaming;
            // only it pulses as "running" — earlier tool calls have already returned.
            let lastToolIndex = -1;
            m.parts.forEach((p, i) => {
              if (p.type === "tool") lastToolIndex = i;
            });
            return (
              <Message key={m.id} from="assistant" style={m.pending ? undefined : OFFSCREEN_SKIP}>
                <MessageContent>
                  {/* Chain-of-thought: claude extended-thinking, when the agent emits it. */}
                  {m.reasoning && (
                    <Reasoning className="mb-2 w-full" isStreaming={!!m.pending && !hasText} defaultOpen={false}>
                      <ReasoningTrigger />
                      <ReasoningContent>{m.reasoning}</ReasoningContent>
                    </Reasoning>
                  )}
                  {/* Stream parts, rendered INLINE in arrival order: text as markdown, tool
                      calls as their own collapsible block keyed by a stable id so they never
                      reorder or jump as more content streams in. */}
                  {m.parts.map((part, i) =>
                    part.type === "tool" ? (
                      <ToolBlock
                        key={`${m.id}-tool-${part.tool.id}`}
                        tool={part.tool}
                        running={!!m.pending && i === lastToolIndex}
                      />
                    ) : (
                      <SmoothResponse key={`${m.id}-text-${i}`} live={!!m.pending}>
                        {part.text}
                      </SmoothResponse>
                    )
                  )}
                  {m.pending && !hasOutput && (
                    <span className="shimmer text-[13px] text-muted-foreground">Thinking…</span>
                  )}
                  {m.error && m.errorText && (
                    <span className="mt-1 block text-[13px] text-destructive">{m.errorText}</span>
                  )}
                </MessageContent>
              </Message>
            );
          })}
        </ConversationContent>
        {!ready ? (
          <div className="absolute inset-0 flex flex-col items-center justify-center gap-3 px-6 text-center">
            <Icon icon={Icons.folder} size={22} className="text-muted-foreground/50" />
            <p data-even-heading className="text-sm font-medium text-foreground/80">{record.display_name || record.package_id}</p>
            <p className="max-w-[280px] text-xs leading-relaxed text-muted-foreground/70">
              This agent runs in its own working folder. Create it to start chatting:
            </p>
            {workspace && (
              <code className="max-w-[300px] truncate rounded bg-muted px-2 py-1 text-xs text-muted-foreground">
                {workspace.path}
              </code>
            )}
            <Button size="sm" onClick={createWorkspace} disabled={creatingWs || !workspace}>
              <Icon icon={Icons.folderAdd} size={12} className="mr-1.5" />
              {creatingWs ? "Creating…" : "Create workspace & continue"}
            </Button>
          </div>
        ) : (
          messages.length === 0 && (
            <ConversationEmptyState
              className="absolute inset-0"
              icon={<Icon icon={Icons.agents} size={22} className="text-muted-foreground/50" />}
              title={record.display_name || record.package_id}
              description={`Runs in its own workspace with ${count} bundled component${count === 1 ? "" : "s"} plus your Even control plane, sandboxed to its capabilities.`}
            />
          )
        )}
        <ConversationScrollButton />
      </Conversation>
      <div ref={composerRef} onKeyDownCapture={onComposerKeyDownCapture} data-fx-surface="composer" className="relative shrink-0 px-2 pb-2">
        {mention && mentionMatches.length > 0 && (
          <div
            ref={mentionListRef}
            onMouseDown={() => {
              mentionPressRef.current = true;
            }}
            className="absolute bottom-full left-2 right-2 z-20 mb-1 max-h-56 overflow-y-auto overscroll-contain rounded-lg border border-border bg-popover py-1 shadow-lg"
          >
            <div className="px-2.5 pb-1 pt-0.5 text-[11px] font-medium text-muted-foreground/70">
              Tag an Even Agent
            </div>
            {mentionMatches.map((m, i) => (
              <button
                key={m.install_id}
                type="button"
                data-mention-index={i}
                onMouseDown={(e) => {
                  e.preventDefault(); // keep the textarea focused
                  insertMention(m);
                }}
                onMouseEnter={() => setMentionSel(i)}
                className={`flex w-full items-baseline gap-2 px-2.5 py-1.5 text-left text-xs ${
                  i === mentionSel ? "bg-accent text-foreground" : "text-foreground/80"
                }`}
              >
                <span className="shrink-0 font-mono text-primary">@even-{m.slug}</span>
                {/* The highlighted row (hovered or arrow-selected) unclamps so the
                    whole description is readable. */}
                <span
                  className={`min-w-0 text-muted-foreground ${
                    i === mentionSel ? "whitespace-normal break-words" : "truncate"
                  }`}
                >
                  {m.name}
                  {m.description ? `: ${m.description}` : ""}
                </span>
              </button>
            ))}
            <div className="px-2.5 pb-0.5 pt-1 text-[10px] leading-relaxed text-muted-foreground/60">
              Tagged agents can be run by this agent as sub-tasks, so workflows chain.
            </div>
          </div>
        )}
        {attachments.length > 0 && (
          <div className="flex flex-wrap gap-1 px-1 pb-1">
            {attachments.map((p) => (
              <span
                key={p}
                className="flex max-w-56 items-center gap-1 rounded-full border border-border bg-muted/40 px-2 py-0.5 text-xs text-foreground/80"
                title={p}
              >
                <Icon icon={Icons.attach} size={10} className="shrink-0 text-muted-foreground" />
                <span className="truncate">{p.split("/").pop()}</span>
                <button
                  type="button"
                  onClick={() => setAttachments((a) => a.filter((x) => x !== p))}
                  className="shrink-0 rounded p-0.5 text-muted-foreground/50 hover:text-foreground"
                >
                  <Icon icon={Icons.close} size={9} />
                </button>
              </span>
            ))}
          </div>
        )}
        <BackgroundTasksIndicator tasks={storeState.bgTasks} streaming={sending} className="mb-1" />
        <HeldMessages thread={threadKey} held={getSnapshot(threadKey).held} className="mb-1.5" />
        <PromptInput onSubmit={handleSubmit}>
          <PromptInputBody>
            <PromptInputTextarea
              onChange={(e) => {
                setInput(e.currentTarget.value);
                syncMention(e.currentTarget);
              }}
              onPaste={onPaste}
              onBlur={() => {
                if (!mentionPressRef.current) setMention(null);
              }}
              disabled={!ready}
              placeholder={ready ? `Message ${record.display_name || record.package_id}…` : "Create the workspace to start chatting…"}
            />
          </PromptInputBody>
          <PromptInputFooter>
            <PromptInputTools>
              <button
                type="button"
                onClick={attachPick}
                disabled={!ready}
                title="Attach files (or drop / paste them)"
                className="rounded p-1 text-muted-foreground/60 hover:text-foreground disabled:opacity-40"
              >
                <Icon icon={Icons.attach} size={13} />
              </button>
              {catalog.length > 0 && (
                <ModelSelector open={modelOpen} onOpenChange={setModelOpen}>
                  <ModelSelectorTrigger
                    disabled={sending}
                    className="flex items-center gap-1 rounded-md border border-border bg-background px-2 py-0.5 text-xs text-foreground/80 outline-none hover:border-primary/50 disabled:opacity-40"
                    title="Choose the agent + model"
                  >
                    <AgentLogo id={agent} size={12} />
                    <span className="max-w-[160px] truncate">{modelLabel}</span>
                    <Icon icon={Icons.chevronDown} size={11} className="text-muted-foreground" />
                  </ModelSelectorTrigger>
                  <ModelSelectorContent title="Choose a model">
                    <ModelList
                      catalog={catalog}
                      agent={agent}
                      model={model}
                      onPick={(a, m) => {
                        setAgent(a);
                        setModel(m.id);
                        setModelLabel(m.label);
                        setModelOpen(false);
                      }}
                    />
                  </ModelSelectorContent>
                </ModelSelector>
              )}
              {messages.length > 0 && (
                <button
                  type="button"
                  onClick={() => compactChat(threadKey)}
                  disabled={sending}
                  className="rounded px-1 text-xs text-muted-foreground/60 hover:text-foreground disabled:opacity-40"
                  title="Keep only the end of this chat in the agent's context. The chat itself stays."
                >
                  Compact
                </button>
              )}
              {messages.length > 0 && (
                <button
                  type="button"
                  onClick={clearChatFn}
                  disabled={sending}
                  className="rounded px-1 text-xs text-muted-foreground/60 hover:text-foreground disabled:opacity-40"
                  title="Clear conversation"
                >
                  Clear
                </button>
              )}
              {sending && (
                <span className="px-1 text-xs text-muted-foreground/60">
                  working…
                  {queuedCount(threadKey) > 0 &&
                    ` ${queuedCount(threadKey)} follow-up${queuedCount(threadKey) === 1 ? "" : "s"} queued`}
                </span>
              )}
            </PromptInputTools>
            <PromptInputSubmit
              disabled={(!input.trim() && attachments.length === 0) || !ready}
              status={sending ? "submitted" : undefined}
            />
          </PromptInputFooter>
        </PromptInput>
      </div>
    </div>
  );
}

// Granted MCP tools, deduplicated and expandable. A dispatcher tool like
// connect_execute can appear in several grants (one per action class, each
// with its own resource_targets); joining raw methods printed
// "connect_execute, connect_execute" and hid the targets entirely.
function ToolGrantsRow({ tools }: { tools: import("@/lib/agentPackages").McpToolGrant[] }) {
  const [open, setOpen] = useState(false);
  if (!tools.length) return <MetaRow label="Tools" value="none granted" />;

  const byName = new Map<string, { classes: string[]; targets: string[] }>();
  for (const t of tools) {
    const name = t.method === "*" || !t.method ? `${t.server} (all)` : t.method;
    const e = byName.get(name) ?? { classes: [], targets: [] };
    if (t.action_class && !e.classes.includes(t.action_class)) e.classes.push(t.action_class);
    for (const rt of t.resource_targets ?? []) if (!e.targets.includes(rt)) e.targets.push(rt);
    byName.set(name, e);
  }
  const entries = [...byName.entries()];
  const summary = entries
    .map(([n, e]) => (e.targets.length ? `${n} (${e.targets.length} targets)` : n))
    .join(", ");

  return (
    <div className="py-1">
      <button
        onClick={() => setOpen((o) => !o)}
        className="flex w-full items-baseline justify-between gap-3 text-left"
        title={open ? "Collapse" : "Show every granted tool and target"}
      >
        <span className="flex shrink-0 items-center gap-1 text-xs text-muted-foreground">
          <Icon
            icon={Icons.chevron}
            size={10}
            className={cn("shrink-0 transition-transform", open && "rotate-90")}
          />
          Tools
        </span>
        <span className="min-w-0 truncate text-right text-xs text-foreground/90">{summary}</span>
      </button>
      {open && (
        <div className="mt-1.5 space-y-1.5 border-l border-border/60 pl-2">
          {entries.map(([name, e]) => (
            <div key={name} className="leading-tight">
              <div className="flex items-center gap-1.5">
                <span className="font-mono text-xs text-foreground/90">{name}</span>
                {e.classes.map((c) => (
                  <span
                    key={c}
                    className={cn(
                      "rounded-sm px-1 text-[9px] font-medium",
                      c === "destructive" || c === "admin"
                        ? "bg-destructive/15 text-destructive"
                        : c === "write"
                          ? "bg-warning/15 text-warning"
                          : "bg-primary/10 text-primary"
                    )}
                  >
                    {c}
                  </span>
                ))}
              </div>
              {e.targets.length > 0 && (
                <div className="mt-0.5 flex flex-wrap gap-1">
                  {e.targets.map((t) => (
                    <span
                      key={t}
                      className="rounded-sm bg-muted px-1 py-0.5 font-mono text-[10px] text-muted-foreground"
                    >
                      {t}
                    </span>
                  ))}
                </div>
              )}
            </div>
          ))}
        </div>
      )}
    </div>
  );
}

function MetaRow({ label, value, mono }: { label: string; value: string; mono?: boolean }) {
  return (
    <div className="flex items-baseline justify-between gap-3 py-1">
      <span className="shrink-0 text-xs text-muted-foreground">{label}</span>
      <span
        className={cn(
          "min-w-0 text-right text-xs text-foreground/90",
          mono ? "break-all font-mono" : "truncate"
        )}
      >
        {value}
      </span>
    </div>
  );
}

function Section({ title, children }: { title: string; children: React.ReactNode }) {
  return (
    <section className="space-y-1.5">
      <h4 className="text-xs font-semibold text-muted-foreground/70">{title}</h4>
      {children}
    </section>
  );
}

function SecretRow({
  secret,
  installId,
  onChanged,
}: {
  secret: AgentSecret;
  installId: string;
  onChanged: () => void;
}) {
  const [value, setValue] = useState("");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);

  const save = () => {
    if (busy || !value.trim()) return;
    setBusy(true);
    setErr(null);
    void secretSetRef(secret.secret_ref, value)
      .then(() => {
        setValue("");
        onChanged();
      })
      .catch((e) => setErr(plainError(e)))
      .finally(() => setBusy(false));
  };
  // Custom secrets also drop their key from the install record on remove.
  const remove = () => {
    if (busy) return;
    setBusy(true);
    setErr(null);
    void (secret.custom ? agentSecretRemove(installId, secret.name) : secretDelete(secret.secret_ref))
      .then(() => onChanged())
      .catch((e) => setErr(plainError(e)))
      .finally(() => setBusy(false));
  };

  return (
    <div className="rounded-lg border border-border bg-muted/30 px-3 py-2">
      <div className="flex items-center gap-2">
        <span
          className={cn("h-2 w-2 shrink-0 rounded-full", secret.present ? "bg-success" : "bg-warning")}
          title={secret.present ? "set" : "not set"}
        />
        <span className="min-w-0 flex-1 truncate text-xs text-foreground/90">
          {secret.custom ? `EVEN_SECRET_${secret.name.toUpperCase()}` : secret.name}
        </span>
        <span className="shrink-0 text-xs text-muted-foreground/60">
          {secret.custom ? "yours" : secret.present ? "set" : "needed"}
        </span>
      </div>
      <div className="mt-1.5 flex items-center gap-1.5">
        <input
          type="password"
          value={value}
          onChange={(e) => setValue(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter") save();
          }}
          placeholder={secret.present ? "Replace value…" : "Paste value…"}
          className="min-w-0 flex-1 rounded-md border border-border bg-background px-2 py-1 text-xs outline-none"
        />
        <Button size="sm" variant="outline" onClick={save} disabled={busy || !value.trim()}>
          Save
        </Button>
        {secret.present && (
          <button
            type="button"
            onClick={remove}
            disabled={busy}
            title="Remove secret"
            className="rounded p-1 text-muted-foreground/50 hover:bg-destructive/15 hover:text-destructive disabled:opacity-40"
          >
            <Icon icon={Icons.trash} size={12} />
          </button>
        )}
      </div>
      {err && <p className="mt-1 text-xs text-destructive">{err}</p>}
    </div>
  );
}

function AddSecretRow({ installId, onAdded }: { installId: string; onAdded: () => void }) {
  const [key, setKey] = useState("");
  const [value, setValue] = useState("");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  const valid = /^[A-Za-z0-9_]{1,64}$/.test(key.trim());

  const add = () => {
    if (busy || !valid || !value.trim()) return;
    setBusy(true);
    setErr(null);
    void agentSecretAdd(installId, key.trim(), value)
      .then(() => {
        setKey("");
        setValue("");
        onAdded();
      })
      .catch((e) => setErr(plainError(e)))
      .finally(() => setBusy(false));
  };

  return (
    <div className="rounded-lg border border-dashed border-border bg-muted/20 px-3 py-2">
      <div className="flex items-center gap-1.5">
        <input
          value={key}
          onChange={(e) => setKey(e.target.value)}
          placeholder="KEY"
          spellCheck={false}
          className="w-28 min-w-0 shrink-0 rounded-md border border-border bg-background px-2 py-1 font-mono text-xs uppercase outline-none"
        />
        <input
          type="password"
          value={value}
          onChange={(e) => setValue(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter") add();
          }}
          placeholder="Value…"
          className="min-w-0 flex-1 rounded-md border border-border bg-background px-2 py-1 text-xs outline-none"
        />
        <Button size="sm" variant="outline" onClick={add} disabled={busy || !valid || !value.trim()}>
          Add
        </Button>
      </div>
      {key.trim() && !valid && (
        <p className="mt-1 text-xs text-muted-foreground/60">Letters, digits, and underscores only.</p>
      )}
      {err && <p className="mt-1 text-xs text-destructive">{err}</p>}
    </div>
  );
}

function SecretsSection({ installId }: { installId: string }) {
  const [secrets, setSecrets] = useState<AgentSecret[]>([]);
  const refresh = () => {
    void agentSecrets(installId).then(setSecrets).catch(() => setSecrets([]));
  };
  useEffect(refresh, [installId]);

  const declared = secrets.filter((s) => !s.custom);
  const missing = declared.filter((s) => !s.present).length;

  return (
    <Section
      title={`Secrets${declared.length ? ` · ${declared.length - missing}/${declared.length} set` : ""}`}
    >
      <div className="space-y-1.5">
        {missing > 0 && (
          <p className="text-xs text-warning dark:text-warning">
            {missing} secret{missing === 1 ? "" : "s"} needed before this agent can do its job.
          </p>
        )}
        {secrets.map((s) => (
          <SecretRow key={s.secret_ref} secret={s} installId={installId} onChanged={refresh} />
        ))}
        <AddSecretRow installId={installId} onAdded={refresh} />
        <p className="pt-0.5 text-xs leading-relaxed text-muted-foreground/55">
          Stored in your OS keychain, never written to config or shown in chat. Secrets you add here are
          this agent's only: it reads them as EVEN_SECRET_&lt;KEY&gt; environment variables.
        </p>
      </div>
    </Section>
  );
}

function AutonomySection({ record, onChanged }: { record: InstallRecord; onChanged: () => void }) {
  const [confirm, setConfirm] = useState(false);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const on = record.auto_mode;

  // Enabling needs a two-click confirm (same pattern as Remove); disabling is one click.
  const toggle = () => {
    if (busy) return;
    if (!on && !confirm) {
      setConfirm(true);
      window.setTimeout(() => setConfirm(false), 4000);
      return;
    }
    setConfirm(false);
    setBusy(true);
    setError(null);
    void setAutoMode(record.install_id, !on)
      .then(() => onChanged())
      .catch((e) => setError(plainError(e)))
      .finally(() => setBusy(false));
  };

  return (
    <Section title="Autonomy">
      <div className="rounded-lg border border-border bg-muted/30 px-3 py-2.5">
        <div className="flex items-center gap-2.5">
          <div className="min-w-0 flex-1 leading-tight">
            <div className="text-xs font-medium text-foreground/90">Auto mode</div>
            <div className="text-xs text-muted-foreground/60">
              {on ? "Running without permission prompts" : "Asks before actions outside its capabilities"}
            </div>
          </div>
          <Button
            size="sm"
            variant="outline"
            data-even-ui="agent-auto-toggle"
            onClick={toggle}
            disabled={busy}
            className={cn(
              "shrink-0",
              on && "border-warning text-warning hover:bg-warning/10 hover:text-warning",
              confirm && "border-warning bg-warning/10 text-warning hover:text-warning"
            )}
          >
            {busy ? "Saving…" : on ? "Turn off" : confirm ? "Click again to enable" : "Turn on"}
          </Button>
        </div>
        <p className="pt-1.5 text-xs leading-relaxed text-muted-foreground/55">
          Auto mode lets this agent use every tool without asking, beyond its declared capabilities.
          Credential files stay off-limits and each flip is recorded in the audit ledger. Applies from
          the agent's next message.
        </p>
        {error && <p className="pt-1 text-xs text-destructive">Failed: {error}</p>}
      </div>
    </Section>
  );
}

function ProcessesSection({ installId }: { installId: string }) {
  const [procs, setProcs] = useState<AgentProcess[]>([]);
  const [killing, setKilling] = useState<number | null>(null);
  const [confirmPid, setConfirmPid] = useState<number | null>(null);
  const [error, setError] = useState<string | null>(null);

  useEffect(() => {
    let alive = true;
    const tick = () =>
      void listAgentProcesses(installId)
        .then((p) => {
          if (alive) setProcs(p);
        })
        .catch(() => {});
    tick();
    const t = window.setInterval(tick, 4000);
    return () => {
      alive = false;
      window.clearInterval(t);
    };
  }, [installId]);

  // Two-click confirm, same pattern as package removal.
  const onStop = (pid: number) => {
    if (killing !== null) return;
    if (confirmPid !== pid) {
      setConfirmPid(pid);
      window.setTimeout(() => setConfirmPid((c) => (c === pid ? null : c)), 3000);
      return;
    }
    setConfirmPid(null);
    setKilling(pid);
    setError(null);
    void killAgentProcess(installId, pid)
      .then(() => listAgentProcesses(installId).then(setProcs))
      .catch((e) => setError(plainError(e)))
      .finally(() => setKilling(null));
  };

  return (
    <Section title={`Processes · ${procs.length}`}>
      {procs.length === 0 ? (
        <p className="text-xs text-muted-foreground/70">
          Nothing running. Each chat turn runs in its own process group, so
          anything this agent starts and leaves running (a dev server, a
          watcher) shows up here, even after the turn ends.
        </p>
      ) : (
        <div className="space-y-1">
          {procs.map((p) => (
            <div
              key={p.pid}
              className="flex items-center gap-2.5 rounded-lg border border-border bg-muted/30 px-3 py-2"
            >
              <div className="min-w-0 flex-1 leading-tight">
                <div className="truncate font-mono text-xs text-foreground/90" title={p.command}>
                  {p.command}
                </div>
                <div className="truncate text-xs text-muted-foreground/60">
                  pid {p.pid} · {p.agent} turn · up {p.elapsed} ·{" "}
                  {(p.rss_kb / 1024).toFixed(0)} MB · {p.cpu_pct.toFixed(1)}% cpu
                </div>
              </div>
              <Button
                size="sm"
                variant="outline"
                disabled={killing !== null}
                onClick={() => onStop(p.pid)}
                className={cn(
                  "shrink-0",
                  confirmPid === p.pid && "border-warning bg-warning/10 text-warning hover:text-warning"
                )}
              >
                {killing === p.pid ? "Stopping…" : confirmPid === p.pid ? "Click again to stop" : "Stop"}
              </Button>
            </div>
          ))}
        </div>
      )}
      {error && <p className="pt-1 text-xs text-destructive">Failed: {error}</p>}
    </Section>
  );
}

function SettingsTab({
  record,
  onRemoved,
  onChanged,
}: {
  record: InstallRecord;
  onRemoved: () => void;
  onChanged: () => void;
}) {
  const [removing, setRemoving] = useState(false);
  const [confirm, setConfirm] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const components = record.components;

  // Two-click confirm (window.confirm is unreliable in the Tauri webview).
  const onRemove = () => {
    if (removing) return;
    if (!confirm) {
      setConfirm(true);
      window.setTimeout(() => setConfirm(false), 3000);
      return;
    }
    setConfirm(false);
    setRemoving(true);
    setError(null);
    void removePackage({ installId: record.install_id })
      .then(() => onRemoved())
      .catch((e) => {
        setError(plainError(e));
        setRemoving(false);
      });
  };

  return (
    <div className="min-h-0 flex-1 overflow-y-auto overflow-x-hidden">
      <div className="space-y-5 p-4">
        <Section title="Package">
          <div className="rounded-lg border border-border bg-muted/30 px-3 py-1.5">
            <MetaRow label="ID" value={record.package_id} />
            <MetaRow label="Version" value={record.version} />
            <MetaRow label="State" value={record.state} />
            <MetaRow label="Trust" value={record.builtin ? "built-in (bundled with Even)" : record.unsigned_local_dev ? "unsigned (local dev)" : "signed"} />
            {record.signer_key_ids.length > 0 && (
              <MetaRow label="Signer" value={record.signer_key_ids.join(", ")} mono />
            )}
            <MetaRow label="Digest" value={record.payload_digest} mono />
          </div>
        </Section>

        <Section title={`Installed skills & MCPs · ${components.length}`}>
          {components.length === 0 ? (
            <p className="text-xs text-muted-foreground/70">No components recorded for this install.</p>
          ) : (
            <div className="space-y-1">
              {components.map((c) => (
                <div
                  key={c.name}
                  className="flex items-center gap-2.5 rounded-lg border border-border bg-muted/30 px-3 py-2"
                >
                  <span className="flex h-6 w-6 shrink-0 items-center justify-center rounded-md bg-primary/10 text-primary">
                    <Icon icon={kindIcon(c.kind)} size={13} />
                  </span>
                  <div className="min-w-0 flex-1 leading-tight">
                    <div className="truncate text-xs text-foreground/90">{c.component_id}</div>
                    <div className="truncate text-xs text-muted-foreground/60">
                      {kindLabel(c.kind)}
                      {c.agents.length > 0 ? ` · ${c.agents.join(", ")}` : ""}
                    </div>
                  </div>
                </div>
              ))}
            </div>
          )}
        </Section>

        <SecretsSection installId={record.install_id} />

        <AutonomySection record={record} onChanged={onChanged} />

        <ProcessesSection installId={record.install_id} />

        <Section title="Capabilities">
          {record.policy_grants ? (
            <div className="space-y-1.5">
              <div className="rounded-lg border border-border bg-muted/30 px-3 py-1.5">
                <MetaRow
                  label="Files"
                  value={
                    record.policy_grants.fs_read || record.policy_grants.fs_write
                      ? [record.policy_grants.fs_read && "read", record.policy_grants.fs_write && "write"]
                          .filter(Boolean)
                          .join(" + ")
                      : "no access"
                  }
                />
                <MetaRow label="Shell" value={record.policy_grants.shell_level || "none"} />
                <MetaRow
                  label="Web"
                  value={
                    record.policy_grants.web_domains.length
                      ? record.policy_grants.web_domains.join(", ")
                      : "no access"
                  }
                />
                <MetaRow
                  label="Memory"
                  value={describeMemoryGrant(record.policy_grants.memory)}
                />
                <ToolGrantsRow tools={record.policy_grants.mcp_tools} />
              </div>
              <p className="text-xs leading-relaxed text-muted-foreground/55">
                Deny-by-default: a tool outside these grants asks you first, and "Always allow" adds it
                here permanently.
              </p>
            </div>
          ) : (
            <p className="text-xs leading-relaxed text-muted-foreground/70">
              Installed before capability enforcement: Even tool calls ask you first until grants are
              built up via "Always allow".
            </p>
          )}
        </Section>

        <Button
          variant="outline"
          size="sm"
          onClick={onRemove}
          disabled={removing}
          className={cn(
            "w-full text-destructive hover:bg-destructive/10 hover:text-destructive",
            confirm && "border-destructive bg-destructive/10"
          )}
        >
          <Icon icon={confirm ? Icons.check : Icons.trash} size={12} className="mr-1.5" />
          {removing ? "Removing…" : confirm ? "Click again to remove" : "Remove agent"}
        </Button>
        {error && <p className="text-xs text-destructive">Remove failed: {error}</p>}
      </div>
    </div>
  );
}

function EmptyTab({ icon, title, body }: { icon: keyof typeof Icons; title: string; body: string }) {
  return (
    <div className="flex min-h-0 flex-1 flex-col items-center justify-center gap-2 px-6 text-center">
      <Icon icon={Icons[icon]} size={22} className="text-muted-foreground/40" />
      <p className="text-sm font-medium text-foreground/70">{title}</p>
      <p className="max-w-[240px] text-xs leading-relaxed text-muted-foreground/60">{body}</p>
    </div>
  );
}

// GAP-10: durable on-disk chat history (survives a localStorage clear), read from the
// agent's runs/<install_id>/chat.jsonl. Read-only transcript view.
// Group a flat turn list into "sessions": a new session starts after a gap of
// more than 30 minutes between turns (the transcript has timestamps but no
// session id). Newest session first, so the list reads top-down.
type HistorySession = { start: number; turns: ChatTurn[]; index: number };
const SESSION_GAP_MS = 30 * 60 * 1000;
function groupSessions(turns: ChatTurn[]): HistorySession[] {
  const out: HistorySession[] = [];
  for (const t of turns) {
    const last = out[out.length - 1];
    if (!last || t.ts - last.turns[last.turns.length - 1].ts > SESSION_GAP_MS) {
      out.push({ start: t.ts, turns: [t], index: out.length });
    } else {
      last.turns.push(t);
    }
  }
  return out.reverse();
}

function HistoryTab({ installId }: { installId: string }) {
  const [turns, setTurns] = useState<ChatTurn[]>([]);
  const [error, setError] = useState<string | null>(null);
  const [open, setOpen] = useState<Record<number, boolean>>({});

  useEffect(() => {
    setError(null);
    void chatHistory(installId)
      .then(setTurns)
      .catch((e) => setError(plainError(e)));
  }, [installId]);

  if (error) {
    return <EmptyTab icon="board" title="History unavailable" body={error} />;
  }
  if (turns.length === 0) {
    return (
      <EmptyTab
        icon="board"
        title="No history yet"
        body="Your conversations with this agent are saved here durably as you chat."
      />
    );
  }
  const sessions = groupSessions(turns);
  const firstUserText = (s: HistorySession) =>
    (s.turns.find((t) => t.role === "user") ?? s.turns[0]).text.replace(/\s+/g, " ").trim();
  return (
    <div className="flex min-h-0 flex-1 flex-col gap-1.5 overflow-y-auto overflow-x-hidden p-3">
      {sessions.map((s) => {
        const isOpen = !!open[s.index];
        return (
          <div key={s.index} className="overflow-hidden rounded-md border border-border">
            <button
              onClick={() => setOpen((o) => ({ ...o, [s.index]: !o[s.index] }))}
              className="flex w-full items-center gap-2 px-2.5 py-1.5 text-left hover:bg-accent/50"
            >
              <Icon
                icon={Icons.chevron}
                size={12}
                className={cn("shrink-0 text-muted-foreground transition-transform", isOpen && "rotate-90")}
              />
              <div className="min-w-0 flex-1">
                <div className="truncate text-[11px] text-foreground/85">{firstUserText(s) || "Conversation"}</div>
                <div className="text-[10px] text-muted-foreground/55">
                  {new Date(s.start).toLocaleString(undefined, {
                    month: "short",
                    day: "numeric",
                    hour: "numeric",
                    minute: "2-digit",
                  })}
                  {" · "}
                  {s.turns.length} {s.turns.length === 1 ? "turn" : "turns"}
                </div>
              </div>
            </button>
            {isOpen && (
              <div className="space-y-2 border-t border-border px-2.5 py-2">
                {s.turns.map((t, i) => (
                  <div key={i} className="leading-snug">
                    <div
                      className={cn(
                        "text-[11px] font-medium",
                        t.role === "user" ? "text-muted-foreground/55" : "text-primary/70"
                      )}
                    >
                      {t.role}
                    </div>
                    <div className="whitespace-pre-wrap break-words text-xs text-foreground/85">{t.text}</div>
                  </div>
                ))}
              </div>
            )}
          </div>
        );
      })}
      <p className="pt-1 text-[10px] text-muted-foreground/45">
        Durable on-disk transcript ({sessions.length} {sessions.length === 1 ? "session" : "sessions"}, {turns.length} turns).
      </p>
    </div>
  );
}

// A compact launcher for the shared Audit modal, opened scoped to this agent.
// The full, filterable ledger lives in AuditDialog, so the panel stays light and
// there is one audit surface, not a separate cramped copy.
function AuditTab({ installId, label }: { installId: string; label?: string }) {
  const [open, setOpen] = useState(false);
  const [report, setReport] = useState<AuditVerifyReport | null>(null);

  useEffect(() => {
    void auditVerify().then(setReport).catch(() => {});
  }, []);

  const chainOk =
    report != null && report.ok && !report.rollback_suspected && report.checkpoint_ok !== false;

  return (
    <div className="flex min-h-0 flex-1 flex-col items-start gap-3 p-4">
      <div className="flex w-full items-center gap-2 text-sm">
        <span className="font-medium text-foreground/85">Audit ledger</span>
        {report && (
          <span
            className={cn(
              "inline-flex items-center gap-1 rounded-full px-2 py-0.5 text-[11px] font-medium",
              chainOk ? "bg-success/15 text-success" : "bg-destructive/15 text-destructive"
            )}
          >
            <Icon icon={chainOk ? Icons.check : Icons.close} size={11} />
            {chainOk ? "Chain verified" : "Chain broken"}
          </span>
        )}
      </div>
      <p className="text-xs leading-relaxed text-muted-foreground">
        This agent's secret, capability, and policy activity, recorded in the tamper-evident ledger.
        Refs and decisions only, never secret values.
      </p>
      <button
        onClick={() => setOpen(true)}
        className="rounded-md bg-primary px-3 py-1.5 text-xs font-medium text-primary-foreground hover:opacity-90"
      >
        Open audit ledger
      </button>
      <AuditDialog open={open} onOpenChange={setOpen} installId={installId} scopeLabel={label} />
    </div>
  );
}

export function AgentChatPanel({
  installId,
  onClose,
  cwd,
  openIds: _openIds,
  activeId: _activeId,
  onActivate,
  onCloseTab,
  onReplaceTab,
  remoteChats,
  onSendRemote,
  onCloseRemote,
}: {
  installId?: string;
  onClose: () => void;
  cwd?: string;
  openIds?: string[];
  activeId?: string;
  onActivate?: (id: string) => void;
  onCloseTab?: (id: string) => void;
  onReplaceTab?: (oldId: string, newId: string) => void;
  remoteChats?: Record<string, PagerChat>;
  onSendRemote?: (chatId: string, text: string) => void;
  onCloseRemote?: (chatId: string) => void;
}) {
  // The tab strip's activity dots follow streaming starts/ends (not tokens).
  useChatMeta();
  const isMulti = _openIds !== undefined && _activeId !== undefined;
  const effectiveActiveId = (_activeId ?? installId) ?? "";
  const openIds = _openIds ?? (installId ? [installId] : []);

  const { records, refresh } = useAgentPackages();
  const record = useMemo(
    () => records.find((r) => r.install_id === effectiveActiveId && r.state !== "removed"),
    [records, effectiveActiveId]
  );
  // A remote chat (started from the phone pager or Telegram) uses a synthetic
  // install ID that has no install record. Look it up in remoteChats instead.
  const remoteChat = remoteChats?.[effectiveActiveId] ?? null;
  const [tab, setTab] = useState<TabId>("chat");
  // Which of this agent's threads the chat shows; switching never stops the
  // thread being left.
  const activeThread = useActiveThread(record?.install_id ?? "");

  // After an update install of the same package, an open tab may point at a
  // superseded record. Swap it for its successor so the tab follows the new
  // install instead of rendering a stale duplicate.
  useEffect(() => {
    if (!onReplaceTab) return;
    for (const id of openIds) {
      const r = records.find((x) => x.install_id === id);
      if (r && r.state === "superseded" && r.superseded_by) {
        const successor = records.find((x) => x.install_id === r.superseded_by);
        // Only follow a live successor; if it was itself removed, close the
        // tab instead of pointing it at a dead id.
        if (successor && successor.state !== "removed") onReplaceTab(id, r.superseded_by);
        else onCloseTab?.(id);
      }
    }
  }, [records, openIds, onReplaceTab, onCloseTab]);

  const agentLabel = (id: string) => {
    const r = records.find((x) => x.install_id === id && x.state !== "removed");
    if (r) return r.display_name || r.package_id;
    // Remote chats carry their own title.
    const rc = remoteChats?.[id];
    if (rc) return rc.title;
    return id;
  };

  // Streaming for the tab dot: local agents use the shared store; remote chats
  // have their own sending flag in the PagerChat object.
  const tabStreaming = (id: string) => {
    const rc = remoteChats?.[id];
    if (rc) return rc.sending;
    return storeIsStreaming(id);
  };

  return (
    <div className="flex h-full min-w-0 flex-col overflow-hidden bg-card" data-chat-drop data-fx-surface="panel">
      {/* Multi-agent tab strip (above the header) */}
      {isMulti && openIds.length > 0 && (
        <div className="flex h-7 shrink-0 items-stretch overflow-x-auto border-b border-border overflow-y-hidden">
          {openIds.map((id) => {
            const streaming = tabStreaming(id);
            const bg = !remoteChats?.[id] && agentBgTaskCount(id) > 0;
            const unread = !remoteChats?.[id] && agentUnread(id);
            const active = id === effectiveActiveId;
            return (
              <div
                key={id}
                onClick={() => onActivate?.(id)}
                className={cn(
                  "flex shrink-0 cursor-pointer items-center gap-1 border-b-2 px-2 text-xs min-w-0 transition-colors",
                  active
                    ? "border-primary text-foreground"
                    : "border-transparent text-muted-foreground hover:text-foreground"
                )}
              >
                <span
                  className={cn(
                    "h-1.5 w-1.5 shrink-0 rounded-full",
                    streaming || bg ? "bg-primary animate-pulse" : unread ? "bg-primary" : "bg-muted-foreground/30"
                  )}
                  title={streaming ? "Replying" : bg ? "Background task running" : unread ? "New since you looked" : undefined}
                />
                <AgentLogo id={id} size={12} />
                <span className="truncate">{agentLabel(id)}</span>
                <span
                  onClick={(e) => {
                    e.stopPropagation();
                    onCloseTab?.(id);
                  }}
                  className="ml-0.5 shrink-0 rounded p-0.5 text-muted-foreground/40 hover:text-foreground"
                >
                  <Icon icon={Icons.close} size={10} />
                </span>
              </div>
            );
          })}
        </div>
      )}

      {/* Header: agent identity */}
      <div className="flex h-11 shrink-0 items-center gap-2.5 border-b border-border px-3">
        <span className="flex h-6 w-6 shrink-0 items-center justify-center rounded-md bg-primary/10 text-primary">
          <Icon icon={Icons.agents} size={13} />
        </span>
        <div className="min-w-0 flex-1 leading-tight">
          <div className="flex items-center gap-1.5">
            <span className="truncate text-sm font-medium text-foreground">
              {remoteChat ? remoteChat.title : record?.package_id ?? "Agent"}
            </span>
            {record?.builtin ? (
              <span className="shrink-0 rounded-sm bg-primary/15 px-1 text-xs font-medium text-primary dark:text-primary">
                built-in
              </span>
            ) : record?.unsigned_local_dev && !remoteChat && (
              <span className="shrink-0 rounded-sm bg-warning/15 px-1 text-xs font-medium text-warning dark:text-warning">
                unsigned
              </span>
            )}
            {remoteChat && (
              <span className="shrink-0 rounded-sm bg-primary/15 px-1 text-xs font-medium text-primary dark:text-primary">
                Remote
              </span>
            )}
          </div>
          {record && !remoteChat && <div className="truncate text-xs text-muted-foreground/70">v{record.version}</div>}
          {remoteChat && <div className="truncate text-xs text-muted-foreground/70">On your phone · mirrored here</div>}
        </div>
        <Button size="icon-sm" variant="ghost" onClick={onClose} title="Close">
          <Icon icon={Icons.close} size={13} />
        </Button>
      </div>

      {remoteChat ? (
        <RemoteChatTab chat={remoteChat} onSend={onSendRemote} onClose={onCloseRemote} />
      ) : !record ? (
        <EmptyTab
          icon="agents"
          title="No agent selected"
          body="Pick an installed agent from Even agents in the sidebar to open its panel."
        />
      ) : (
        <>
          {/* Tab strip: underline nav, Even-native */}
          <div className="flex h-8 shrink-0 items-center gap-3 overflow-x-auto border-b border-border px-3 whitespace-nowrap">
            {TABS.map((t) => (
              <button
                key={t.id}
                data-even-ui={`agent-tab-${t.id}`}
                onClick={() => setTab(t.id)}
                className={cn(
                  "relative -mb-px flex h-8 items-center border-b-2 text-xs font-medium transition-colors",
                  tab === t.id
                    ? "border-primary text-foreground"
                    : "border-transparent text-muted-foreground hover:text-foreground"
                )}
              >
                {t.label}
              </button>
            ))}
          </div>

          {/* Body */}
          {tab === "chat" && <ChatTab key={activeThread} record={record} cwd={cwd} threadKey={activeThread} />}
          {tab === "settings" && (
            <SettingsTab
              record={record}
              onRemoved={() => {
                refresh();
                onClose();
              }}
              onChanged={refresh}
            />
          )}
          {tab === "history" && <HistoryTab installId={record.install_id} />}
          {tab === "audit" && (
            <AuditTab installId={record.install_id} label={record.display_name || record.package_id} />
          )}
        </>
      )}
    </div>
  );
}

// The body of a REMOTE chat tab: a chat a paired phone (Agent Pager) or Telegram
// started, running here on the desktop. Same message model both sides see, plus a
// composer so the conversation can continue from the desktop. Deliberately lean:
// no settings/workspace/model UI, because a remote chat has no install record to
// configure; it is the live view of what the remote surface is driving.
//
// Messages render at FULL fidelity here: redaction happens on the way OUT to the
// phone/Telegram (usePagerChat's push), not in state, because this is the trusted
// machine.
function RemoteChatTab({
  chat,
  onSend,
  onClose,
}: {
  chat: PagerChat;
  onSend?: (chatId: string, text: string) => void;
  onClose?: (chatId: string) => void;
}) {
  const [input, setInput] = useState("");
  const { messages } = chat;

  // Same behavior as the local chat: sending snaps back to the stream.
  const stick = useChatScroll();

  const submit = (msg: PromptInputMessage) => {
    const text = (msg.text ?? "").trim();
    if (!text || chat.sending || !onSend) return;
    onSend(chat.chatId, text);
    setInput("");
    void stick.scrollToBottom();
  };

  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <Conversation className="min-h-0 flex-1" instance={stick}>
        <ConversationContent className="gap-4 p-3">
          {messages.map((m) => {
            if (m.role === "user") {
              return (
                <Message key={m.id} from="user">
                  <MessageContent>{partsText(m.parts)}</MessageContent>
                </Message>
              );
            }
            const hasText = m.parts.some((p) => p.type === "text" && p.text);
            const hasOutput = m.parts.length > 0 || !!m.reasoning;
            // The in-flight tool is the last tool part while the turn is still
            // streaming; only it pulses as "running".
            let lastToolIndex = -1;
            m.parts.forEach((p, i) => {
              if (p.type === "tool") lastToolIndex = i;
            });
            return (
              <Message key={m.id} from="assistant">
                <MessageContent>
                  {m.reasoning && (
                    <Reasoning className="mb-2 w-full" isStreaming={!!m.pending && !hasText} defaultOpen={false}>
                      <ReasoningTrigger />
                      <ReasoningContent>{m.reasoning}</ReasoningContent>
                    </Reasoning>
                  )}
                  {m.parts.map((part, i) =>
                    part.type === "tool" ? (
                      <ToolBlock
                        key={`${m.id}-tool-${part.tool.id}`}
                        tool={part.tool}
                        running={!!m.pending && i === lastToolIndex}
                      />
                    ) : (
                      <SmoothResponse key={`${m.id}-text-${i}`} live={!!m.pending}>
                        {part.text}
                      </SmoothResponse>
                    )
                  )}
                  {m.pending && !hasOutput && (
                    <span className="shimmer text-[13px] text-muted-foreground">Thinking…</span>
                  )}
                  {m.error && m.errorText && (
                    <span className="mt-1 block text-[13px] text-destructive">{m.errorText}</span>
                  )}
                </MessageContent>
              </Message>
            );
          })}
        </ConversationContent>
        {messages.length === 0 && (
          <ConversationEmptyState
            className="absolute inset-0"
            icon={<Icon icon={Icons.agents} size={22} className="text-muted-foreground/50" />}
            title="Waiting for the phone"
            description="This chat was started from your phone. Messages will appear here live."
          />
        )}
        <ConversationScrollButton />
      </Conversation>

      <div className="shrink-0 px-2 pb-2">
        <PromptInput onSubmit={submit}>
          <PromptInputBody>
            <PromptInputTextarea
              onChange={(e) => setInput(e.currentTarget.value)}
              placeholder="Reply from the desktop…"
            />
          </PromptInputBody>
          <PromptInputFooter>
            <PromptInputTools>
              {chat.sending && <span className="px-1 text-xs text-muted-foreground/60">working…</span>}
              {onClose && (
                <button
                  type="button"
                  className="rounded px-1.5 py-0.5 text-xs text-muted-foreground/70 hover:bg-muted hover:text-foreground"
                  onClick={() => onClose(chat.chatId)}
                  title="Close this chat"
                >
                  Close
                </button>
              )}
            </PromptInputTools>
            <PromptInputSubmit
              disabled={!input.trim() || chat.sending}
              status={chat.sending ? "submitted" : undefined}
            />
          </PromptInputFooter>
        </PromptInput>
      </div>
    </div>
  );
}
