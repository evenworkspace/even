import { memo, useEffect, useLayoutEffect, useMemo, useRef, useState, type MouseEvent as ReactMouseEvent } from "react";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { Icon, Icons } from "@/components/icons";
import { BrandMark } from "@/components/BrandMark";
import { ModeSwitch } from "@/components/ModeSwitch";
import { IntegrationLogo } from "@/integrations/logos";
import MemoryPane from "@/components/MemoryPane";
import { CompaniesPanel, MissionsPanel, RoutinesPanel } from "@/components/AssistantPanels";
import { ToolBlock } from "@/components/AgentChatPanel";
import { Conversation, ConversationContent, ConversationScrollButton, useChatScroll } from "@/components/ai-elements/conversation";
import { SmoothResponse } from "@/components/ai-elements/smooth-response";
import { Message, MessageContent } from "@/components/ai-elements/message";
import { Reasoning, ReasoningContent, ReasoningTrigger } from "@/components/ai-elements/reasoning";
import { partsText, type ChatMessage, type ChatToolCall } from "@/lib/agentChat";
import { clearChat } from "@/lib/agentChatStore";
import { agentModels, type AgentModels } from "@/lib/agentPackages";
import { listen } from "@tauri-apps/api/event";
import {
  ModelSelector,
  ModelSelectorContent,
  ModelSelectorEmpty,
  ModelSelectorGroup,
  ModelSelectorInput,
  ModelSelectorItem,
  ModelSelectorList,
  ModelSelectorTrigger,
} from "@/components/ai-elements/model-selector";
import { useOverlay } from "@/lib/overlay";
import { cn } from "@/lib/utils";
import {
  EA_ID,
  eaConfigSet,
  eaName,
  eaPronoun,
  sendToEa,
  setMode,
  stopEa,
  useEaChat,
  useEaConfig,
  useMissions,
  useTasks,
  eaTaskDismiss,
  useRoutines,
} from "@/lib/ea";

// Even's front door: one assistant, one input, the whole window. Everything
// Even can do is reachable by asking. The drawer on the right shows what the
// assistant runs on its own (routines, missions), the companies it keeps
// apart, and what it remembers.

type Drawer = null | "routines" | "missions" | "companies" | "memory";

const isMac = typeof navigator !== "undefined" && navigator.platform.toLowerCase().includes("mac");

function greeting(): string {
  const h = new Date().getHours();
  if (h < 5) return "Working late";
  if (h < 12) return "Good morning";
  if (h < 18) return "Good afternoon";
  return "Good evening";
}

// Routine turns are stored as "[Routine: name] task"; show them as a quiet
// system line instead of a user bubble.
const ROUTINE_RE = /^\[Routine: ([^\]]+)\]/;
// Messages relayed from Telegram / the phone carry a small tag.
const VIA_RE = /^\[via (telegram|phone|agent [^\]]*)\]\s*/;
// Updates about pane agents Nova is watching.
const AGENT_UPDATE_RE = /^\[Agent update: ([^\]]*)\]/;

function Composer({
  onSend,
  onStop,
  streaming,
  autoFocus,
  placeholder,
  big,
}: {
  onSend: (t: string) => void;
  onStop: () => void;
  streaming: boolean;
  autoFocus?: boolean;
  placeholder: string;
  big?: boolean;
}) {
  const [text, setText] = useState("");
  const ref = useRef<HTMLTextAreaElement>(null);
  useEffect(() => {
    if (autoFocus) ref.current?.focus();
  }, [autoFocus]);
  // Height in whole lines (24px each + 8px padding), measured before paint and
  // only written when it changes: a pixel-level autosize wobbles at fractional
  // zoom, and every wobble resized the conversation above it.
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const prev = el.style.height;
    el.style.height = "0px";
    const lines = Math.max(1, Math.round((el.scrollHeight - 8) / 24));
    const next = `${Math.min(lines * 24 + 8, 248)}px`;
    el.style.height = prev === next ? prev : next;
  }, [text]);
  const submit = () => {
    const t = text.trim();
    if (!t) return;
    onSend(t);
    setText("");
  };
  return (
    <div
      className={cn(
        "flex w-full items-end gap-2 rounded-2xl border border-border bg-card px-3 py-2.5 shadow-sm transition-shadow focus-within:shadow-md",
        big && "px-4 py-3.5",
      )}
    >
      <textarea
        ref={ref}
        rows={1}
        value={text}
        placeholder={placeholder}
        onChange={(e) => setText(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
            e.preventDefault();
            submit();
          }
        }}
        className={cn(
          // py-1 makes one line exactly the send button's height (32px), so the
          // text and placeholder sit on its center line; more lines grow down.
          "max-h-60 min-h-8 flex-1 resize-none bg-transparent py-1 text-[14px] leading-6 text-foreground outline-none placeholder:text-muted-foreground",
          big && "text-[15px]",
        )}
      />
      {streaming && !text.trim() ? (
        <button
          type="button"
          aria-label="Stop"
          onClick={onStop}
          className="flex h-8 w-8 shrink-0 items-center justify-center rounded-full bg-foreground text-background"
        >
          <Icon icon={Icons.stop} size={14} />
        </button>
      ) : (
        <button
          type="button"
          aria-label="Send"
          disabled={!text.trim()}
          onClick={submit}
          className="flex h-8 w-8 shrink-0 items-center justify-center rounded-full bg-foreground text-background transition-opacity disabled:opacity-25"
        >
          <Icon icon={Icons.send} size={15} />
        </button>
      )}
    </div>
  );
}

// Tool calls in plain words. The assistant view is for people, not for
// reading MCP names: "Scheduled a routine", not mcp__even__ea_routine_add.
const TOOL_WORDS: [RegExp, string][] = [
  [/^ea_set_names$/, "Saved your names"],
  [/^ea_routine_add$/, "Scheduled a routine"],
  [/^ea_routine_update$/, "Updated a routine"],
  [/^ea_routine_remove$/, "Removed a routine"],
  [/^ea_routine_run$/, "Ran a routine"],
  [/^ea_routine_list$/, "Checked routines"],
  [/^ea_company_add$/, "Set up a company"],
  [/^ea_company_update$/, "Updated a company"],
  [/^ea_company_match$/, "Matched a company"],
  [/^ea_company_list$/, "Checked companies"],
  [/^ea_mission_create$/, "Drafted a mission"],
  [/^ea_mission_update$/, "Updated a mission"],
  [/^ea_mission_log$/, "Logged mission progress"],
  [/^ea_mission_(get|list)$/, "Checked missions"],
  [/^ea_notify$/, "Notified you"],
  [/^ea_guide(_targets)?$/, "Showed you around"],
  [/^ea_mode$/, "Switched your view"],
  [/^memory_remember$/, "Remembered something"],
  [/^memory_(recall|search|status)$/, "Checked memory"],
  [/^memory_journal$/, "Updated its journal"],
  [/^memory_(update|forget)$/, "Updated memory"],
  [/^browser_/, "Used the browser"],
  [/^app_/, "Used an app"],
  [/^even_launch_agent$/, "Launched an agent"],
  [/^even_agent_invoke$/, "Asked an agent"],
  [/^even_agent_/, "Checked agents"],
  [/^even_computer_/, "Used a computer"],
  [/^even_todo_/, "Updated your to-do list"],
  [/^even_docker_/, "Used Stacks"],
  [/^even_llm_/, "Used a local model"],
  [/^even_/, "Used Even"],
  [/^connect_|^.*_(list|get|send|create)_/, "Used a connected app"],
  [/^Bash$/, "Ran a command"],
  [/^(Read|Glob|Grep|LS)$/, "Looked at files"],
  [/^(Write|Edit|MultiEdit|NotebookEdit)$/, "Edited a file"],
  [/^(WebFetch|WebSearch)$/, "Searched the web"],
  [/^(Task|Agent)$/, "Delegated a task"],
];

function bareTool(name: string): string {
  return name.replace(/^mcp__[^_]+(?:[-_][^_]+)*?__/, "");
}

/** Internal plumbing the user never needs to see. */
function hiddenTool(name: string): boolean {
  return /^(ToolSearch|TodoWrite|ExitPlanMode)$/.test(bareTool(name));
}

function toolWords(name: string): string {
  const n = bareTool(name);
  for (const [re, w] of TOOL_WORDS) if (re.test(n)) return w;
  return "Used a tool";
}

/** The browser tab a tool call worked in, if any (its handle, "tab-<id>"). */
function tabOf(t: ChatToolCall): string | null {
  const n = bareTool(t.name);
  if (!/^browser_/.test(n) || n === "browser_list_tabs") return null;
  // The tab it acted on: an explicit tabId argument...
  let input: unknown = t.input;
  if (typeof input === "string") {
    try {
      input = JSON.parse(input);
    } catch {
      /* not JSON */
    }
  }
  const arg = input && typeof input === "object" ? (input as { tabId?: unknown }).tabId : undefined;
  if (typeof arg === "string" && /tab-/.test(arg)) return arg;
  // ...or the tab it just opened (browser_open_tab reports "tabId: tab-…").
  if (n === "browser_open_tab") {
    const out = typeof t.output === "string" ? t.output : JSON.stringify(t.output ?? "");
    const m = /tabId:\s*((?:[a-z]-)?tab-[A-Za-z0-9]+)/.exec(out);
    if (m) return m[1];
  }
  return null;
}

/** Take the user to a tab the assistant used, in its Space. */
function showTab(tab: string) {
  setMode("workspace");
  window.setTimeout(() => window.dispatchEvent(new CustomEvent("even:browser-show-tab", { detail: tab })), 120);
}

function ToolGroup({ tools, running, messageId }: { tools: ChatToolCall[]; running: boolean; messageId: string }) {
  const [open, setOpen] = useState(false);
  let tab: string | null = null;
  for (const t of tools) tab = tabOf(t) ?? tab;
  const words: string[] = [];
  for (const t of tools) {
    const w = toolWords(t.name);
    if (!words.includes(w)) words.push(w);
  }
  const summary = words.length > 3 ? `${words.slice(0, 3).join(" · ")} and ${words.length - 3} more` : words.join(" · ");
  const failed = tools.some((t) => t.errorText);
  return (
    <div className="my-1.5">
      <div className="flex items-center">
      <button
        type="button"
        onClick={() => setOpen((v) => !v)}
        className="flex items-center gap-1.5 rounded-md py-0.5 text-[12.5px] text-muted-foreground transition-colors hover:text-foreground"
      >
        <Icon icon={open ? Icons.chevronDown : Icons.chevronRight} size={12} />
        <span className={cn(running && "shimmer")}>{summary}</span>
        {failed && <span className="text-destructive">· something failed</span>}
      </button>
      {tab && (
        <button
          type="button"
          title="Show this tab"
          aria-label="Show this tab"
          onClick={() => showTab(tab!)}
          className="ml-1 flex h-5 w-5 items-center justify-center rounded text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
        >
          <Icon icon={Icons.eye} size={13} />
        </button>
      )}
      </div>
      {open && (
        <div className="mt-1 space-y-1.5 border-l border-border pl-3">
          {tools.map((t, i) => (
            <ToolBlock key={`${messageId}-tool-${t.id}`} tool={t} running={running && i === tools.length - 1} />
          ))}
        </div>
      )}
    </div>
  );
}

/** Is a (visible) tool call still waiting for its result? */
function runningTool(m: ChatMessage): boolean {
  for (let i = m.parts.length - 1; i >= 0; i--) {
    const p = m.parts[i];
    if (p.type === "tool" && !hiddenTool(p.tool.name)) return p.tool.output === undefined && !p.tool.errorText;
  }
  return false;
}

/** `live`: this reply's turn is still running. (A message's own `pending`
 *  only means "no output yet": the stream reducer clears it on the first text
 *  or tool event, so it cannot say whether the turn is still going.) */
const AssistantMessage = memo(function AssistantMessage({ m, live }: { m: ChatMessage; live: boolean }) {
  // The turn can end while text is still typing in; the spinner waits for it.
  const [revealing, setRevealing] = useState(false);
  const hasText = m.parts.some((p) => p.type === "text" && p.text);
  // Consecutive tool calls collapse into one plain-language activity line.
  type Block = { kind: "text"; text: string; i: number } | { kind: "tools"; tools: ChatToolCall[]; i: number };
  const blocks: Block[] = [];
  m.parts.forEach((p, i) => {
    if (p.type === "text") {
      if (p.text) blocks.push({ kind: "text", text: p.text, i });
    } else if (!hiddenTool(p.tool.name)) {
      const last = blocks[blocks.length - 1];
      if (last && last.kind === "tools") last.tools.push(p.tool);
      else blocks.push({ kind: "tools", tools: [p.tool], i });
    }
  });
  // Only the LAST text block reports typing-in. When a tool call (or a
  // follow-up splitting the reply) puts something after it, no block is left
  // to clear the flag, and a finished reply kept spinning.
  const lastIsText = blocks.length > 0 && blocks[blocks.length - 1].kind === "text";
  useEffect(() => {
    if (!lastIsText) setRevealing(false);
  }, [lastIsText]);
  return (
    <Message from="assistant">
      <MessageContent className="text-[14.5px] leading-7">
        {m.reasoning && (
          <Reasoning className="mb-2 w-full" isStreaming={live && !hasText} defaultOpen={false}>
            <ReasoningTrigger />
            <ReasoningContent>{m.reasoning}</ReasoningContent>
          </Reasoning>
        )}
        {blocks.map((b, bi) =>
          b.kind === "tools" ? (
            <ToolGroup
              key={`${m.id}-tools-${b.i}`}
              tools={b.tools}
              messageId={m.id}
              running={live && bi === blocks.length - 1}
            />
          ) : (
            <SmoothResponse
              key={`${m.id}-text-${b.i}`}
              live={live}
              onRevealing={bi === blocks.length - 1 ? setRevealing : undefined}
            >
              {b.text}
            </SmoothResponse>
          ),
        )}
        {/* Until the turn is completely done (and its text fully typed in), a
            spinner (the Pager's) sits at the end of the reply, through tool
            calls too; it says what is happening whenever nothing visible is
            streaming. */}
        {(live || revealing) && (
          <span className="mt-1 flex items-center gap-2 text-[13px] text-muted-foreground">
            <span className="inline-block h-3.5 w-3.5 animate-spin rounded-full border-2 border-muted-foreground/25 border-t-muted-foreground" />
            {blocks.length === 0
              ? "Thinking…"
              : blocks[blocks.length - 1].kind === "tools" && !runningTool(m)
                ? "Working…"
                : null}
          </span>
        )}
        {m.error && m.errorText && <span className="mt-1 block text-[13px] text-destructive">{m.errorText}</span>}
      </MessageContent>
    </Message>
  );
});




/** Work Nova handed to agents: what is running, and what came back. Minimal,
 *  no colors: a spinner while running, a check when done, View jumps to the
 *  agent update (Nova's follow-up is right after it). */
function TasksStrip() {
  const [tasks, refresh] = useTasks();
  const [done, setDone] = useState<string[]>([]);
  const finished = tasks.finished.filter((f) => !done.includes(f.runId)).slice(0, 3);
  if (!tasks.running.length && !finished.length) return null;
  const view = (runId: string) => {
    const el = document.querySelector(`[data-run="${CSS.escape(runId)}"]`);
    el?.scrollIntoView({ block: "center", behavior: "smooth" });
  };
  const short = (t: string) => (t.length > 70 ? `${t.slice(0, 70)}…` : t);
  return (
    <div className="mb-2 space-y-1 rounded-xl border border-border bg-card/60 px-3 py-2 text-[12px]">
      <div className="text-[11px] font-medium uppercase tracking-wide text-muted-foreground">Tasks</div>
      {tasks.running.map((t) => (
        <div key={t.runId} className="flex items-center gap-2 text-foreground/80">
          <span className="inline-block h-3 w-3 shrink-0 animate-spin rounded-full border-2 border-muted-foreground/25 border-t-muted-foreground" />
          <span className="min-w-0 flex-1 truncate">{short(t.task)}</span>
          <span className="shrink-0 text-muted-foreground">working · {t.paneId}</span>
        </div>
      ))}
      {finished.map((f) => (
        <div key={f.runId} className="flex items-center gap-2 text-foreground/80">
          <Icon icon={Icons.check} size={12} className="shrink-0 text-muted-foreground" />
          <span className="min-w-0 flex-1 truncate">{short(f.task)}</span>
          <span className="shrink-0 text-muted-foreground">done</span>
          <button className="shrink-0 text-muted-foreground underline-offset-2 hover:text-foreground hover:underline" onClick={() => view(f.runId)}>
            View
          </button>
          <button
            aria-label="Dismiss"
            className="shrink-0 text-muted-foreground hover:text-foreground"
            onClick={() => {
              setDone((d) => [...d, f.runId]);
              void eaTaskDismiss(f.runId).then(refresh);
            }}
          >
            <Icon icon={Icons.close} size={11} />
          </button>
        </div>
      ))}
    </div>
  );
}



const AGENT_LABELS: Record<string, string> = { claude: "Claude Code", codex: "Codex", opencode: "OpenCode", grok: "Grok" };
const agentLabel = (a: string) => AGENT_LABELS[a] ?? a;
// Agents whose running task takes a follow-up without stopping.
const STEERABLE = new Set(["claude", "codex", "grok", "opencode"]);

/** Which coding agent + model the assistant runs on. Saved in the assistant's
 *  config, so the phone, Telegram and routines use the same choice. */
function EaModelPicker({ agent, model, busy }: { agent: string; model: string; busy: boolean }) {
  const [catalog, setCatalog] = useState<AgentModels[]>([]);
  const [open, setOpen] = useState(false);
  const [fallback, setFallback] = useState<{ wanted: string; used: string } | null>(null);
  const [loadErr, setLoadErr] = useState("");
  useEffect(() => {
    void agentModels(EA_ID)
      .then((c) => {
        setCatalog(c);
        setLoadErr("");
      })
      .catch((e: unknown) => setLoadErr(String(e)));
  }, [open]);
  useEffect(() => {
    const un = listen<{ wanted: string; used: string }>("ea-agent-fallback", (e) => setFallback(e.payload));
    return () => void un.then((f) => f());
  }, []);
  // What runs now: the saved choice, else the backend default (first installed).
  const cur = catalog.find((a) => a.agent === agent) ?? catalog[0];
  const curAgent = cur?.agent ?? agent;
  const curModel = cur?.agent === agent ? cur.models.find((m) => m.id === model) : undefined;
  // Always name the model: the chosen one (its id until the list has loaded),
  // or "Auto" when the agent picks its own default.
  const modelName = curAgent === agent && model ? (curModel?.label ?? model) : "Auto";
  const label = curAgent ? `${agentLabel(curAgent)} · ${modelName}` : "Agent";
  return (
    <ModelSelector open={open} onOpenChange={setOpen}>
      <ModelSelectorTrigger
        disabled={busy}
        data-even-ui="ea-model"
        title={
          fallback
            ? `${agentLabel(fallback.wanted)} isn't available, so ${agentLabel(fallback.used)} answered.`
            : loadErr
              ? `Couldn't list the agents: ${loadErr}`
              : "Choose the agent and model the assistant runs on"
        }
        className={cn(
          "flex h-7 items-center gap-1.5 rounded-md px-2 text-[12px] text-muted-foreground transition-colors hover:bg-muted hover:text-foreground disabled:opacity-50",
          fallback && "text-amber-600 dark:text-amber-400",
        )}
      >
        <Icon icon={fallback ? Icons.info : Icons.chevron} size={12} />
        <span className="max-w-[260px] truncate">{label}</span>
      </ModelSelectorTrigger>
      <ModelSelectorContent title="Choose the assistant's agent">
        <ModelSelectorInput placeholder="Search models…" />
        <ModelSelectorList>
          <ModelSelectorEmpty>No models found.</ModelSelectorEmpty>
          {catalog.map((ag) => (
            <ModelSelectorGroup
              key={ag.agent}
              heading={STEERABLE.has(ag.agent) ? agentLabel(ag.agent) : `${agentLabel(ag.agent)} (follow-ups wait for the current task)`}
            >
              {ag.models.map((m) => (
                <ModelSelectorItem
                  key={`${ag.agent}:${m.id || "auto"}`}
                  value={`${agentLabel(ag.agent)} ${m.label} ${m.id}`}
                  onSelect={() => {
                    setOpen(false);
                    setFallback(null);
                    void eaConfigSet({ agent: ag.agent, model: m.id }).catch(() => {});
                  }}
                >
                  <span className="flex-1">{m.label}</span>
                  {ag.agent === curAgent && m.id === (curModel?.id ?? "") && (
                    <Icon icon={Icons.check} size={12} className="text-primary" />
                  )}
                </ModelSelectorItem>
              ))}
            </ModelSelectorGroup>
          ))}
        </ModelSelectorList>
      </ModelSelectorContent>
    </ModelSelector>
  );
}

export function AssistantView() {
  const cfg = useEaConfig();
  const chat = useEaChat();
  const [drawer, setDrawer] = useState<Drawer>(null);
  const [routines] = useRoutines();
  const [missions] = useMissions();
  const stick = useChatScroll();
  // Native webviews (browser tabs, apps) paint over the DOM; hide them while
  // the Assistant covers the window.
  useOverlay(true, null, false);

  const name = eaName(cfg);
  const pronoun = eaPronoun(cfg);
  const messages = chat.messages;
  const lastAssistantId = [...messages].reverse().find((x) => x.role === "assistant")?.id;
  const empty = messages.length === 0;
  const onboarded = !!cfg?.onboarded;
  const activeMissions = missions.filter((m) => m.status === "active").length;
  const enabledRoutines = routines.filter((r) => r.enabled).length;

  const suggestions = useMemo(
    () =>
      onboarded
        ? [
            { icon: Icons.mail, text: "What needs my attention today?" },
            { icon: Icons.routine, text: "Set up my morning brief" },
            { icon: Icons.mission, text: "Plan a marketing strategy for my company" },
            { icon: Icons.idea, text: "Show me around Even" },
          ]
        : [
            { icon: Icons.assistant, text: "Hi! Let's get set up." },
            { icon: Icons.idea, text: "What can you do?" },
            { icon: Icons.company, text: "I run a few companies. Help me keep them organised." },
            { icon: Icons.routine, text: "Show me around Even" },
          ],
    [onboarded],
  );

  const onTitlebarDrag = (e: ReactMouseEvent) => {
    if (e.button !== 0 || e.target !== e.currentTarget) return;
    const win = getCurrentWebviewWindow();
    if (e.detail === 2) void win.toggleMaximize();
    else void win.startDragging();
  };

  const send = (t: string) => {
    sendToEa(t);
    stick.scrollToBottom();
  };

  return (
    <div className="fixed inset-0 z-[45] flex flex-col bg-background">
      {/* title bar: drag strip, the two doors, the drawer toggles */}
      <div
        className="flex h-11 shrink-0 items-center gap-2 pr-2"
        style={{ paddingLeft: isMac ? 84 : 12 }}
        onMouseDown={onTitlebarDrag}
      >
        <BrandMark size={18} className="text-[var(--brand)]" />
        <ModeSwitch className="ml-1" />
        <div className="h-full flex-1" onMouseDown={onTitlebarDrag} />
        <EaModelPicker agent={cfg?.agent ?? ""} model={cfg?.model ?? ""} busy={chat.streaming} />
        {(
          [
            ["routines", Icons.routine, `Routines${enabledRoutines ? ` (${enabledRoutines})` : ""}`],
            ["missions", Icons.mission, `Missions${activeMissions ? ` (${activeMissions})` : ""}`],
            ["companies", Icons.company, "Companies"],
            ["memory", Icons.brain, "Memory"],
          ] as const
        ).map(([key, icon, label]) => (
          <button
            key={key}
            type="button"
            aria-label={key}
            onClick={() => setDrawer(drawer === key ? null : key)}
            className={cn(
              "flex h-7 items-center gap-1.5 rounded-md px-2 text-[12px] text-muted-foreground transition-colors hover:bg-muted hover:text-foreground",
              drawer === key && "bg-muted text-foreground",
            )}
          >
            <Icon icon={icon} size={14} />
            <span className="hidden md:inline">{label}</span>
          </button>
        ))}
        {!empty && (
          <button
            type="button"
            title="New conversation"
            onClick={() => clearChat(EA_ID)}
            className="flex h-7 w-7 items-center justify-center rounded-md text-muted-foreground hover:bg-muted hover:text-foreground"
          >
            <Icon icon={Icons.threadNew} size={15} />
          </button>
        )}
      </div>

      <div className="flex min-h-0 flex-1">
        <div className="relative flex min-w-0 flex-1 flex-col">
          {empty ? (
            <div className="flex flex-1 flex-col items-center justify-center px-6 pb-24">
              <div className="flex w-full max-w-2xl flex-col items-center gap-6">
                <div className="flex h-14 w-14 items-center justify-center rounded-2xl border border-border bg-card shadow-sm">
                  <IntegrationLogo id="bot" size={34} />
                </div>
                <div className="text-center">
                  <h1 className="text-[26px] font-semibold tracking-tight text-foreground">
                    {onboarded ? `${greeting()}${cfg?.userName ? `, ${cfg.userName}` : ""}` : "Meet your assistant"}
                  </h1>
                  <p className="mt-1.5 text-[14px] text-muted-foreground">
                    {onboarded
                      ? `${name} is here. Ask for anything: email, research, code, your companies, or a long goal.`
                      : "One assistant for everything Even can do: browser, terminals, agents, computers and 1000+ apps. Just ask."}
                  </p>
                </div>
                <Composer
                  big
                  autoFocus
                  onSend={send}
                  onStop={() => void stopEa()}
                  streaming={chat.streaming}
                  placeholder={onboarded ? `Message ${name}` : "Say hello"}
                />
                <div className="grid w-full grid-cols-1 gap-2 sm:grid-cols-2">
                  {suggestions.map((s) => (
                    <button
                      key={s.text}
                      type="button"
                      onClick={() => send(s.text)}
                      className="flex items-center gap-2.5 rounded-xl border border-border bg-card px-3.5 py-2.5 text-left text-[13px] text-foreground/85 transition-colors hover:bg-muted"
                    >
                      <Icon icon={s.icon} size={15} className="shrink-0 text-muted-foreground" />
                      {s.text}
                    </button>
                  ))}
                </div>
              </div>
            </div>
          ) : (
            <>
              <Conversation className="min-h-0 flex-1" instance={stick}>
                <ConversationContent className="mx-auto w-full max-w-3xl gap-6 px-6 pb-8 pt-4">
                  {messages.map((m) => {
                    if (m.role === "user") {
                      const raw = partsText(m.parts);
                      const au = AGENT_UPDATE_RE.exec(raw);
                      if (au) {
                        return (
                          <div
                            key={m.id}
                            data-run={/\(run ([^)\s]+)\)/.exec(raw)?.[1] ?? undefined}
                            className="flex items-center gap-2 self-center text-[12px] text-muted-foreground"
                          >
                            <Icon icon={Icons.team} size={13} />
                            Agent update: {au[1] || "a task"}
                          </div>
                        );
                      }
                      const r = ROUTINE_RE.exec(raw);
                      if (r) {
                        return (
                          <div key={m.id} className="flex items-center gap-2 self-center text-[12px] text-muted-foreground">
                            <Icon icon={Icons.routine} size={13} />
                            Routine: {r[1]}
                          </div>
                        );
                      }
                      const via = VIA_RE.exec(raw);
                      return (
                        <Message key={m.id} from="user">
                          <MessageContent className="text-[14.5px] leading-7">
                            {via && <span className="mb-0.5 block text-[11px] text-muted-foreground">via {via[1]}</span>}
                            {raw.replace(VIA_RE, "")}
                          </MessageContent>
                        </Message>
                      );
                    }
                    // Only the newest reply can still be running.
                    const live = chat.streaming && m.id === lastAssistantId;
                    return <AssistantMessage key={m.id} m={m} live={live} />;
                  })}
                </ConversationContent>
                <ConversationScrollButton />
              </Conversation>
              <div className="mx-auto w-full max-w-3xl shrink-0 px-6 pb-5">
                <TasksStrip />
                <Composer onSend={send} onStop={() => void stopEa()} streaming={chat.streaming} placeholder={`Message ${name}`} autoFocus />
                <p className="mt-1.5 text-center text-[11px] text-muted-foreground/70">
                  {chat.queue.length > 0
                    ? `${name} will get ${chat.queue.length === 1 ? "your next message" : `your ${chat.queue.length} messages`} ${pronoun ? `when ${pronoun} finishes this one` : "after this one"}.`
                    : pronoun
                      ? `${name} asks before ${pronoun} sends, pays or deletes anything for you.`
                      : `${name} asks before sending, paying or deleting anything for you.`}
                </p>
              </div>
            </>
          )}
        </div>

        {drawer && (
          <aside className="flex w-[380px] shrink-0 flex-col border-l border-border bg-sidebar">
            <div className="flex h-10 items-center border-b border-border px-4">
              <span className="text-[13px] font-medium capitalize text-foreground">{drawer}</span>
              <button className="ml-auto text-muted-foreground hover:text-foreground" onClick={() => setDrawer(null)} aria-label="Close">
                <Icon icon={Icons.close} size={14} />
              </button>
            </div>
            {drawer === "routines" && <RoutinesPanel />}
            {drawer === "missions" && <MissionsPanel />}
            {drawer === "companies" && <CompaniesPanel />}
            {drawer === "memory" && <MemoryPane embedded className="min-h-0 flex-1" />}
          </aside>
        )}
      </div>
    </div>
  );
}
