import { AgentLogo } from "@/components/AgentLogo";
import { AgentSetup, useSetupCheck } from "@/components/AgentSetup";
import { ModelList } from "@/components/ModelList";
import { agentLabel } from "@/lib/codingAgents";
import { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, type MouseEvent as ReactMouseEvent, type MutableRefObject, type RefObject } from "react";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { Icon, Icons } from "@/components/icons";
import { TitlebarLead } from "@/components/TitlebarLead";
import { BypassToggle } from "@/components/BypassToggle";
import { BarItem, BarMenu } from "@/components/BarMenu";
import { setBypass, useBypass } from "@/lib/bypass";
import { IntegrationLogo } from "@/integrations/logos";
import MemoryPane from "@/components/MemoryPane";
import { CompaniesPanel, MissionsPanel, RoutinesPanel } from "@/components/AssistantPanels";
import { AttachmentChips, useChatAttachments } from "@/components/ChatAttachments";
import { SentFilesStage } from "@/components/stage/SentFilesStage";
import { ActivityView, type StageAction } from "@/components/stage/ActivityView";
import { WorkSentence } from "@/components/WorkSentence";
import { WorkTray, type TrayHandlers } from "@/components/WorkTray";
import { HeldMessages } from "@/components/HeldMessages";
import { noticeItem, routineItem } from "@/lib/stageActivity";
import { messageFiles } from "@/lib/sentFiles";
import { Conversation, ConversationContent, ConversationScrollButton, useChatScroll } from "@/components/ai-elements/conversation";
import { Message, MessageContent } from "@/components/ai-elements/message";
import { Reasoning, ReasoningContent, ReasoningTrigger } from "@/components/ai-elements/reasoning";
import { partsText, splitAttachments, type ChatMessage, type ChatToolCall } from "@/lib/agentChat";
import {
  VIA_RE,
  assistantBlocks,
  bareTool,
  composerNote,
  liveActivity,
  systemLine,
  type RoutineRun,
} from "@/lib/assistantDisplay";
import { threadExists, threadKey, threadReady, useActiveThread, useWatchThread, waitingLabels } from "@/lib/agentChatStore";
import { ChatsPanel, newChat } from "@/components/AssistantChats";
import { draftKey, isSideChat, showIn } from "@/lib/eaChats";
import { clearIds, loadCleared, saveCleared, trayNotices, trayRows } from "@/lib/workTray";
import { agentModels, type AgentModels } from "@/lib/agentPackages";
import { listen } from "@tauri-apps/api/event";
import {
  ModelSelector,
  ModelSelectorContent,
  ModelSelectorTrigger,
} from "@/components/ai-elements/model-selector";
import { useOverlay } from "@/lib/overlay";
import { comboOf, emitShortcut, withCombo } from "@/lib/shortcuts";
import { askMain, IS_ASSISTANT_WINDOW, openAssistantWindow } from "@/lib/assistantWindow";
import { useComposerFocus } from "@/lib/composerFocus";
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";
import { cn } from "@/lib/utils";
import { SideHandle } from "@/components/SideHandle";
import { fitSide, loadSideWidth, saveSideWidth } from "@/lib/sideWidth";
import {
  STAGE_HANDLE_ID,
  StageHandlerProvider,
  StageMessageText,
  StagePanel,
  StageTitleDivider,
  StageToggleButton,
  useAssistantStage,
} from "@/components/AssistantStage";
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
import { stopRoutineRun } from "@/lib/eaRuntime";
import { useEaJobs } from "@/lib/eaJobs";
import { plainError } from "@/lib/plainError";

// Even's front door: one assistant, one input, the whole window. Everything
// Even can do is reachable by asking. The side bar on the right shows what the
// assistant runs on its own (routines, missions), the companies it keeps
// apart, and what it remembers, one tab each.

type SideTab = "chats" | "routines" | "missions" | "companies" | "memory";
const SIDE_TABS: readonly SideTab[] = ["chats", "routines", "missions", "companies", "memory"];
const SIDE_TAB_KEY = "even.ea.sidebarTab";

function loadSideTab(): SideTab {
  try {
    const v = localStorage.getItem(SIDE_TAB_KEY);
    if (v && (SIDE_TABS as readonly string[]).includes(v)) return v as SideTab;
  } catch {
    /* storage unavailable: first tab */
  }
  return "chats";
}

type Draft = { text: string; files: string[] };

function loadDraft(thread: string): Draft {
  try {
    const d = JSON.parse(localStorage.getItem(draftKey(thread)) || "{}") as Partial<Draft>;
    return {
      text: typeof d.text === "string" ? d.text : "",
      files: Array.isArray(d.files) ? d.files.filter((f): f is string => typeof f === "string") : [],
    };
  } catch {
    return { text: "", files: [] };
  }
}

function saveDraft(thread: string, d: Draft) {
  try {
    if (d.text || d.files.length) localStorage.setItem(draftKey(thread), JSON.stringify(d));
    else localStorage.removeItem(draftKey(thread));
  } catch {
    /* storage full: the draft lives only here */
  }
}

/** The button that moves the assistant into a window of its own, and back. */
const TITLE_WORD =
  "flex h-7 items-center whitespace-nowrap rounded-md px-2 text-[12.5px] text-muted-foreground transition-colors hover:bg-muted hover:text-foreground disabled:pointer-events-none disabled:opacity-40";
const TITLE_ICON =
  "flex h-7 w-7 items-center justify-center rounded-md text-muted-foreground transition-colors hover:bg-muted hover:text-foreground";

/** Run one of Even's commands: here, or in the main window from this one. */
const command = (id: string) => (IS_ASSISTANT_WINDOW ? askMain({ do: "shortcut", id }) : emitShortcut(id));

/** What the title bar does not spell out. */
function MoreMenu() {
  const [menu, setMenu] = useState<string | null>(null);
  const bypass = useBypass();
  const then = (f: () => void) => () => {
    setMenu(null);
    f();
  };
  return (
    <BarMenu id="ea-more" label="More" open={menu} onOpen={setMenu} width={256}>
      <BarItem
        icon={IS_ASSISTANT_WINDOW ? Icons.attachBack : Icons.detach}
        label={IS_ASSISTANT_WINDOW ? "Put back in the main window" : "Open in its own window"}
        hint={comboOf("detach-assistant")}
        onClick={then(() => {
          if (IS_ASSISTANT_WINDOW) askMain({ do: "attach" });
          else void openAssistantWindow().catch((e) => console.error("assistant window:", e));
        })}
      />
      {!bypass.locked && (
        <BarItem
          icon={Icons.key}
          label="Bypass approvals"
          checked={bypass.enabled}
          userOnly="bypass"
          onClick={() => void setBypass(!bypass.enabled).catch((e) => console.error("bypass:", e))}
        />
      )}
      <BarItem icon={Icons.palette} label="Themes" hint={comboOf("show-themes")} onClick={then(() => command("show-themes"))} />
      <BarItem icon={Icons.settings} label="Settings" hint={comboOf("show-settings")} onClick={then(() => command("show-settings"))} />
    </BarMenu>
  );
}

function greeting(): string {
  const h = new Date().getHours();
  if (h < 5) return "Working late";
  if (h < 12) return "Good morning";
  if (h < 18) return "Good afternoon";
  return "Good evening";
}

// Memoized with stable props: while a reply streams the view re-renders every
// frame, and the composer (what the user is typing in) must not re-render
// with it. Its text lives here, so a keystroke re-renders only the composer.
const Composer = memo(function Composer({
  thread,
  onSend,
  onStop,
  streaming,
  inputRef,
  placeholder,
  big,
  framed,
}: {
  thread: string;
  onSend: (t: string, attachments: string[]) => void;
  onStop: () => void;
  streaming: boolean;
  /** Shared with the view, which keeps this input focused (useComposerFocus). */
  inputRef: MutableRefObject<HTMLTextAreaElement | null>;
  placeholder: string;
  big?: boolean;
  /** Something around it draws the box (WorkTray). */
  framed?: boolean;
}) {
  // What was typed stays when the view moves to its own window and back, or
  // the user switches to the Workspace.
  const [draft] = useState(() => loadDraft(thread));
  const [text, setText] = useState(draft.text);
  const files = useChatAttachments("assistant");
  const addFiles = files.add;
  useEffect(() => addFiles(draft.files), [addFiles, draft]);
  const restored = useRef(!draft.files.length);
  useEffect(() => {
    // The first pass runs before the restored files are in.
    if (restored.current) saveDraft(thread, { text, files: files.attachments });
    restored.current = true;
  }, [thread, text, files.attachments]);
  const ref = useRef<HTMLTextAreaElement>(null);
  useLayoutEffect(() => {
    const el = ref.current;
    inputRef.current = el;
    return () => {
      if (inputRef.current === el) inputRef.current = null;
    };
  }, [inputRef]);
  // Height in whole lines (24px each + 8px padding), measured before paint and
  // only written when it changes: a pixel-level autosize wobbles at fractional
  // zoom, and every wobble resized the conversation above it. Measuring forces
  // a layout, so it is skipped while the text cannot have wrapped (one short
  // line, no newline).
  const lastLen = useRef(0);
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const grew = text.length > lastLen.current;
    lastLen.current = text.length;
    if (grew && !text.includes("\n") && text.length < 40 && el.style.height) return;
    const prev = el.style.height;
    el.style.height = "0px";
    const lines = Math.max(1, Math.round((el.scrollHeight - 8) / 24));
    const next = `${Math.min(lines * 24 + 8, 248)}px`;
    el.style.height = prev === next ? prev : next;
  }, [text]);
  const canSend = text.trim().length > 0 || files.attachments.length > 0;
  const submit = () => {
    if (!canSend) return;
    onSend(text.trim(), files.attachments);
    setText("");
    files.clear();
  };
  return (
    <div
      className={cn(
        "flex w-full flex-col px-3 py-2.5",
        !framed && "rounded-2xl border border-border bg-card shadow-sm",
        big && "px-4 py-3.5",
      )}
    >
      <AttachmentChips paths={files.attachments} onRemove={files.remove} className="pb-2" />
      <textarea
        ref={ref}
        data-even-ui="ea-composer"
        // What is sent from here is the user's word: no agent may say it for them.
        data-even-private="as-user"
        rows={1}
        value={text}
        placeholder={placeholder}
        onChange={(e) => setText(e.target.value)}
        onPaste={files.onPaste}
        onKeyDown={(e) => {
          if (e.key === "Enter" && !e.shiftKey && !e.nativeEvent.isComposing) {
            e.preventDefault();
            submit();
          }
        }}
        className={cn(
          "max-h-60 min-h-8 w-full resize-none bg-transparent px-1 py-1 text-[14px] leading-6 text-foreground outline-none placeholder:text-muted-foreground",
          big && "text-[15px]",
        )}
      />
      {/* toolbar: attach and the model chip on the left, send on the right */}
      <div className="mt-1 flex w-full items-center gap-1">
        <button
          type="button"
          aria-label="Attach files"
          data-even-ui="ea-attach"
          title="Attach files (or drop or paste them)"
          onClick={files.pick}
          className="-ml-1 flex h-8 w-8 shrink-0 items-center justify-center rounded-full text-muted-foreground transition-colors hover:bg-muted hover:text-foreground"
        >
          <Icon icon={Icons.attachAdd} size={16} />
        </button>
        <EaModelPicker busy={streaming} />
        <div className="flex-1" />
        {streaming && (
          <button
            type="button"
            aria-label="Stop"
            title={withCombo("Stop", "ea-stop")}
            data-even-ui="ea-stop"
            onClick={onStop}
            className="flex h-8 w-8 shrink-0 items-center justify-center rounded-full bg-foreground text-background"
          >
            <Icon icon={Icons.stop} size={14} />
          </button>
        )}
        {(!streaming || canSend) && (
          <button
            type="button"
            aria-label="Send"
            data-even-private="as-user"
            disabled={!canSend}
            onClick={submit}
            className="flex h-8 w-8 shrink-0 items-center justify-center rounded-full bg-foreground text-background transition-opacity disabled:opacity-25"
          >
            <Icon icon={Icons.send} size={15} />
          </button>
        )}
      </div>
    </div>
  );
});

/** A user's message: its text, and the files that went with it. Memoized:
 *  sent messages never change while a reply streams below them. */
const UserBubble = memo(function UserBubble({ raw }: { raw: string }) {
  const via = VIA_RE.exec(raw);
  const { text, paths } = splitAttachments(raw.replace(VIA_RE, ""));
  return (
    <Message from="user">
      <MessageContent className="text-[14.5px] leading-7">
        {via && <span className="mb-0.5 block text-[11px] text-muted-foreground">via {via[1]}</span>}
        {text}
        <AttachmentChips paths={paths} className={text ? "mt-1.5" : undefined} />
      </MessageContent>
    </Message>
  );
});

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

/** A run of tool calls, told as a sentence; its words open the calls. */
function ToolGroup({ tools, running }: { tools: ChatToolCall[]; running: boolean }) {
  let tab: string | null = null;
  for (const t of tools) tab = tabOf(t) ?? tab;
  const actions: StageAction[] = tab ? [{ key: "tab", label: "Show this tab", icon: Icons.eye, onClick: () => showTab(tab!) }] : [];
  return <WorkSentence tools={tools} running={running} actions={actions} />;
}

/** `live`: this reply's turn is still running. (A message's own `pending`
 *  only means "no output yet": the stream reducer clears it on the first text
 *  or tool event, so it cannot say whether the turn is still going.) */
const AssistantMessage = memo(function AssistantMessage({ m, live }: { m: ChatMessage; live: boolean }) {
  // The turn can end while text is still typing in; the spinner waits for it.
  const [revealing, setRevealing] = useState(false);
  const hasText = m.parts.some((p) => p.type === "text" && p.text);
  // Consecutive tool calls collapse into one sentence.
  const blocks = assistantBlocks(m);
  // Only the LAST text block reports typing-in. When a tool call (or a
  // follow-up splitting the reply) puts something after it, no block is left
  // to clear the flag, and a finished reply kept spinning.
  const lastIsText = blocks.length > 0 && blocks[blocks.length - 1].kind === "text";
  useEffect(() => {
    if (!lastIsText) setRevealing(false);
  }, [lastIsText]);
  // Text the reply already had when it came on screen (the user left the view
  // mid-answer and is back) shows at once; only what arrives after types in.
  const onScreen = useRef(false);
  useEffect(() => {
    onScreen.current = true;
  }, []);
  return (
    <div data-stage-msg={m.id} className="min-w-0">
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
              running={live && bi === blocks.length - 1}
            />
          ) : (
            <StageMessageText
              key={`${m.id}-text-${b.i}`}
              text={b.text}
              messageId={m.id}
              live={live}
              typeIn={onScreen.current}
              tail={bi === blocks.length - 1}
              onRevealing={bi === blocks.length - 1 ? setRevealing : undefined}
            />
          ),
        )}
        {/* Until the turn is completely done (and its text fully typed in), a
            spinner (the Pager's) sits at the end of the reply, through tool
            calls too; it says what is happening whenever nothing visible is
            streaming. */}
        {(live || revealing) && (
          <span className="mt-1 flex items-center gap-2 text-[13px] text-muted-foreground">
            <span className="inline-block h-3.5 w-3.5 animate-spin rounded-full border-2 border-muted-foreground/25 border-t-muted-foreground" />
            {liveActivity(m) || null}
          </span>
        )}
        <SentFilesStage files={messageFiles(m)} scope={m.id} />
        {m.error && m.errorText && <span className="mt-1 block text-[13px] text-destructive">{m.errorText}</span>}
      </MessageContent>
    </Message>
    </div>
  );
});




// Which routine rows are open, by trigger id. Lives for the session only.
const openRoutines = new Set<string>();

/** Open a routine run's row and bring it into view (the bar above the
 *  message box calls this). */
export const OPEN_ROUTINE_EVENT = "even:ea-open-routine";

/** Work picked up after a restart, a skipped routine, the memory tidy, or (in
 *  a routine's transcript) a background task that ended: one quiet line. */
const NoticeRow = memo(function NoticeRow({ m }: { m: ChatMessage }) {
  const item = useMemo(() => noticeItem(m), [m]);
  return item ? <ActivityView item={item} className="max-w-full" /> : null;
});

/** A routine run folded into one activity row: name, time, a line from the
 *  result. Opens to the full transcript, exactly as any other turn shows it.
 *  A background run (`run.ref`) draws from its own thread, live while it
 *  works, and can be stopped from here. */
function RoutineRow({ run, live }: { run: RoutineRun; live: (m: ChatMessage) => boolean }) {
  const [open, setOpen] = useState(() => openRoutines.has(run.id));
  const ref = useRef<HTMLDivElement>(null);
  const toggle = () => {
    if (open) openRoutines.delete(run.id);
    else openRoutines.add(run.id);
    setOpen(!open);
  };
  useEffect(() => {
    const onOpen = (e: Event) => {
      if ((e as CustomEvent<string>).detail !== run.id) return;
      openRoutines.add(run.id);
      setOpen(true);
      window.requestAnimationFrame(() => ref.current?.scrollIntoView({ block: "start", behavior: "smooth" }));
    };
    window.addEventListener(OPEN_ROUTINE_EVENT, onOpen);
    return () => window.removeEventListener(OPEN_ROUTINE_EVENT, onOpen);
  }, [run.id]);
  const item = routineItem(run);
  const working = run.running || !!run.queued;
  // A background run's newest reply is live while its thread streams.
  const lastReply = run.ref ? [...run.replies].reverse().find((m) => !m.notice)?.id : undefined;
  const isLive = (m: ChatMessage) => (run.ref ? !!run.streaming && m.id === lastReply : live(m));
  const actions: StageAction[] =
    run.ref && working
      ? [
          {
            key: "stop",
            label: `Stop ${run.name}`,
            hint: run.queued ? "Don't run it" : "Stop this run",
            icon: Icons.stop,
            ui: "ea-routine-stop",
            onClick: () => stopRoutineRun(run.id),
          },
        ]
      : [];
  return (
    <div ref={ref} data-even-ui="ea-routine-run" data-routine={run.id} data-stage-msg={run.id} data-run-id={run.ref?.runId || undefined} className="flex flex-col">
      <ActivityView item={item} open={open} onToggle={toggle} actions={actions}>
        <div className="mt-1 flex flex-col gap-6">
          {run.replies.map((m) =>
            m.notice ? <NoticeRow key={m.id} m={m} /> : <AssistantMessage key={m.id} m={m} live={isLive(m)} />,
          )}
          {run.replies.length === 0 && (
            <span className="text-[12.5px] text-muted-foreground">{run.queued ? "Waiting for another routine to finish." : "Starting…"}</span>
          )}
        </div>
      </ActivityView>
    </div>
  );
}

/** Everything that runs or ran in the background, for the bar on top of the
 *  message box. */
function useWorkTray(thread: string, chat: ReturnType<typeof useEaChat>, routines: RoutineRun[], jobs: ReturnType<typeof useEaJobs>) {
  const [tasks, refreshTasks] = useTasks();
  // Cleared here, until the list that still has them is read again.
  const [goneAgents, setGoneAgents] = useState<string[]>([]);
  const [cleared, setCleared] = useState(loadCleared);
  const rows = trayRows({
    tasks: chat.bgTasks,
    notices: trayNotices(chat.messages, cleared),
    routines: routines.map((r) => ({ id: r.id, name: r.name, startedMs: r.ts, queued: r.queued })),
    waiting: waitingLabels(chat.queue),
    jobs: jobs.jobs,
    agents: { running: tasks.running, finished: tasks.finished.filter((f) => !goneAgents.includes(f.runId)) },
  });
  const on: TrayHandlers = {
    onOpenRoutine: (id) => window.dispatchEvent(new CustomEvent(OPEN_ROUTINE_EVENT, { detail: id })),
    // The update is in the chat that launched the agent, or in the main one.
    onViewAgent: (row) => {
      if (row.source.kind !== "agentDone") return;
      const f = row.source.task;
      const find = () => document.querySelector(`[data-run="${CSS.escape(f.runId)}"]`);
      const from = f.thread ? threadKey(EA_ID, f.thread) : EA_ID;
      void (async () => {
        if (find()) return showIn(thread, find);
        if (isSideChat(from) && (await threadExists(from)) && (await showIn(from, find))) return;
        await showIn(EA_ID, find);
      })();
    },
    onOpenJob: jobs.open,
    onOpenJobExternal: jobs.openExternal,
    onStop: ({ source }) => {
      if (source.kind === "job") jobs.stop(source.job.id);
      else if (source.kind === "routine") stopRoutineRun(source.id);
    },
    onClear: (over) => {
      const notices: string[] = [];
      for (const { source } of over) {
        if (source.kind === "notice") notices.push(source.id);
        else if (source.kind === "job") jobs.dismiss(source.job);
        else if (source.kind === "agentDone") {
          const id = source.task.runId;
          setGoneAgents((g) => [...g, id]);
          void eaTaskDismiss(id).then(refreshTasks).catch(() => {});
        }
      }
      if (!notices.length) return;
      const next = clearIds(cleared, notices);
      setCleared(next);
      saveCleared(next);
    },
  };
  return { rows, on };
}

// Agents whose running task takes a follow-up without stopping.
const STEERABLE = new Set(["claude", "codex", "grok", "opencode"]);

/** Which coding agent + model the assistant runs on. Saved in the assistant's
 *  config, so the phone, Telegram and routines use the same choice. */
function EaModelPicker({ busy }: { busy: boolean }) {
  const cfg = useEaConfig();
  const agent = cfg?.agent ?? "";
  const model = cfg?.model ?? "";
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
      .catch((e: unknown) => setLoadErr(plainError(e)));
  }, [open]);
  useEffect(() => {
    const un = listen<{ wanted: string; used: string }>("ea-agent-fallback", (e) => setFallback(e.payload));
    return () => void un.then((f) => f());
  }, []);
  // What runs now: the saved choice, else the backend default (first installed).
  const cur = catalog.find((a) => a.agent === agent) ?? catalog.find((a) => a.models.length > 0);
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
              : withCombo("Choose the agent and model the assistant runs on", "ea-model")
        }
        className={cn(
          "flex h-7 min-w-0 items-center gap-1 rounded-full px-2.5 text-[12px] text-muted-foreground transition-colors hover:bg-muted hover:text-foreground disabled:opacity-50",
          fallback && "text-[var(--warning)]",
        )}
      >
        {fallback && <Icon icon={Icons.info} size={12} />}
        {curAgent && <AgentLogo id={curAgent} size={13} />}
        <span className="max-w-[260px] truncate">{label}</span>
        <Icon icon={Icons.chevronDown} size={12} className="shrink-0 opacity-70" />
      </ModelSelectorTrigger>
      {/* Closing hands focus back to the composer, not to this chip. */}
      <ModelSelectorContent title="Choose the assistant's agent" onCloseAutoFocus={(e) => e.preventDefault()}>
        <ModelList
          catalog={catalog}
          agent={curAgent}
          model={curModel?.id ?? ""}
          agentNote={(a) => (STEERABLE.has(a) ? null : "Follow-ups wait for the current task.")}
          onPick={(a, m) => {
            setOpen(false);
            setFallback(null);
            void eaConfigSet({ agent: a, model: m.id }).catch(() => {});
          }}
        />
      </ModelSelectorContent>
    </ModelSelector>
  );
}

/** From this width the chat and the side bar fit next to each other. */
const SIDE_BY_SIDE_FROM = 780;

/** The assistant, full window: one chat at a time, and the side bar. */
export function AssistantView({ zoom = 1 }: { zoom?: number }) {
  const thread = useActiveThread(EA_ID);
  const [sideOpen, setSideOpen] = useState(false);
  const [sideTab, setSideTabState] = useState<SideTab>(loadSideTab);
  const setSideTab = (t: SideTab) => {
    setSideTabState(t);
    try {
      localStorage.setItem(SIDE_TAB_KEY, t);
    } catch {
      /* not remembered, still switches */
    }
  };
  const rootRef = useRef<HTMLDivElement>(null);
  // Too narrow for both (its own window, on the side of a screen): the side
  // bar slides over the chat, and goes once a chat is picked.
  const [narrow, setNarrow] = useState(false);
  // The side bar and the stage are one width: sizing either sizes both.
  const [rootWidth, setRootWidth] = useState(() => window.innerWidth);
  const [sideWidth, setSideWidthState] = useState(() => loadSideWidth(window.innerWidth));
  const [sizing, setSizing] = useState(false);
  const [stageOpen, setStageOpen] = useState(false);
  const setSideWidth = useCallback((n: number) => {
    setSideWidthState(n);
    saveSideWidth(n);
  }, []);
  useLayoutEffect(() => {
    const el = rootRef.current;
    if (!el) return;
    const measure = () => {
      setNarrow(el.clientWidth < SIDE_BY_SIDE_FROM);
      setRootWidth(el.clientWidth);
    };
    measure();
    const ro = new ResizeObserver(measure);
    ro.observe(el);
    return () => ro.disconnect();
  }, []);
  const shownThread = useRef(thread);
  useEffect(() => {
    if (shownThread.current === thread) return;
    shownThread.current = thread;
    if (narrow) setSideOpen(false);
  }, [thread, narrow]);
  // Native webviews (browser tabs, apps) paint over the DOM; hide them while
  // the Assistant covers the window.
  useOverlay(true, null, false);

  // Esc closes the side bar (unless something on top, like a dialog, took it).
  useEffect(() => {
    if (!sideOpen) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape" || e.defaultPrevented) return;
      if (document.querySelector("[role=dialog][data-state=open]")) return;
      setSideOpen(false);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [sideOpen]);

  // Over the chat (narrow), the side bar takes no room from the stage.
  const columns = (stageOpen ? 1 : 0) + (sideOpen && !narrow ? 1 : 0);
  const side: SideSize = {
    width: fitSide(sideWidth, rootWidth, columns),
    columns,
    sizing,
    setWidth: setSideWidth,
    setSizing,
  };

  return (
    <div ref={rootRef} className="fixed inset-0 z-[45] flex flex-col bg-background" data-chat-drop="assistant">
      {/* A chat is its own view (scroll, stage, draft); the side bar stays
          as it is when the user goes from one to another. */}
      <ChatView key={thread} thread={thread} zoom={zoom} rootRef={rootRef} sideOpen={sideOpen} narrow={narrow} setSideOpen={setSideOpen} side={side} onStageOpen={setStageOpen} />
      {sideOpen && <SideBar over={narrow} side={side} rootRef={rootRef} sideTab={sideTab} setSideTab={setSideTab} onClose={() => setSideOpen(false)} />}
    </div>
  );
}

/** The width the side bar and the stage share. */
type SideSize = {
  width: number;
  /** How many of the two stand beside the chat. */
  columns: number;
  sizing: boolean;
  setWidth: (n: number) => void;
  setSizing: (on: boolean) => void;
};

/** Chats, routines, missions, companies and memory, one tab each. */
function SideBar({ over, side, rootRef, sideTab, setSideTab, onClose }: { over: boolean; side: SideSize; rootRef: RefObject<HTMLDivElement | null>; sideTab: SideTab; setSideTab: (t: SideTab) => void; onClose: () => void }) {
  const [routines] = useRoutines();
  const [missions] = useMissions();
  const activeMissions = missions.filter((m) => m.status === "active").length;
  const enabledRoutines = routines.filter((r) => r.enabled).length;
  const sideTabs: { key: SideTab; icon: typeof Icons.routine; label: string; count?: number }[] = [
    { key: "chats", icon: Icons.chat, label: "Chats" },
    { key: "routines", icon: Icons.routine, label: "Routines", count: enabledRoutines },
    { key: "missions", icon: Icons.mission, label: "Missions", count: activeMissions },
    { key: "companies", icon: Icons.company, label: "Companies" },
    { key: "memory", icon: Icons.brain, label: "Memory" },
  ];

  return (
    <aside
      data-even-ui="ea-sidebar-panel"
      style={{ width: side.width }}
      className={cn("absolute bottom-0 right-0 top-11 z-10 flex flex-col bg-sidebar animate-in fade-in slide-in-from-right-4 duration-200 ease-out motion-reduce:animate-none", over && "max-w-[92%] shadow-2xl")}
    >
      <SideHandle
        id="ea-sidebar-handle"
        label="Resize the side bar"
        rootRef={rootRef}
        width={side.width}
        columns={1}
        open={Math.max(1, side.columns)}
        onWidth={side.setWidth}
        onDragging={side.setSizing}
        className="absolute inset-y-0 left-0"
      />
      <div className="flex h-11 shrink-0 items-center gap-0.5 border-b border-border px-2" role="tablist" aria-label="Side bar">
        {/* icon tabs; the open one also names itself */}
        {sideTabs.map((t) => {
          const on = sideTab === t.key;
          return (
            <Tooltip key={t.key}>
              <TooltipTrigger asChild>
                <button
                  type="button"
                  role="tab"
                  aria-selected={on}
                  aria-label={t.key}
                  data-even-ui={`ea-sidebar-${t.key}`}
                  onClick={() => setSideTab(t.key)}
                  className={cn(
                    "flex h-7 shrink-0 items-center gap-1.5 rounded-md px-2 text-[12px] text-muted-foreground transition-colors hover:bg-muted hover:text-foreground",
                    on && "bg-muted font-medium text-foreground",
                  )}
                >
                  <Icon icon={t.icon} size={14} />
                  {on && <span>{t.label}</span>}
                  {!!t.count && <span className="text-[11px] tabular-nums text-muted-foreground">{t.count}</span>}
                </button>
              </TooltipTrigger>
              {!on && <TooltipContent side="bottom">{t.label}</TooltipContent>}
            </Tooltip>
          );
        })}
        <button
          type="button"
          className="ml-auto flex h-7 w-7 items-center justify-center rounded-md text-muted-foreground hover:bg-muted hover:text-foreground"
          onClick={onClose}
          aria-label="Close side bar"
          title="Close (Esc)"
        >
          <Icon icon={Icons.close} size={14} />
        </button>
      </div>
      {sideTab === "chats" && <ChatsPanel />}
        {sideTab === "routines" && <RoutinesPanel />}
      {sideTab === "missions" && <MissionsPanel />}
      {sideTab === "companies" && <CompaniesPanel />}
      {sideTab === "memory" && <MemoryPane embedded className="min-h-0 flex-1" />}
    </aside>
  );
}

/** One chat: title bar, conversation, composer and stage. */
function ChatView({
  thread,
  zoom,
  rootRef,
  sideOpen,
  narrow,
  setSideOpen,
  side: sideSize,
  onStageOpen,
}: {
  thread: string;
  zoom: number;
  rootRef: RefObject<HTMLDivElement | null>;
  sideOpen: boolean;
  narrow: boolean;
  setSideOpen: (f: (v: boolean) => boolean) => void;
  side: SideSize;
  onStageOpen: (open: boolean) => void;
}) {
  const cfg = useEaConfig();
  const chat = useEaChat(thread);
  const stick = useChatScroll();
  const inputRef = useRef<HTMLTextAreaElement | null>(null);
  const focusComposer = useComposerFocus(rootRef, inputRef);

  const name = eaName(cfg);
  const pronoun = eaPronoun(cfg);
  const messages = chat.messages;
  const lastAssistantId = [...messages].reverse().find((x) => x.role === "assistant" && !x.notice)?.id;
  // Only the newest reply can still be running.
  const isLive = (m: ChatMessage) => chat.streaming && m.id === lastAssistantId;
  // On screen: a background task ending here is not "unread".
  useWatchThread(thread);
  const side = isSideChat(thread);
  const empty = messages.length === 0;
  // Its file is still being read: not a greeting, for a chat that has messages.
  const loading = empty && !threadReady(thread);
  const onboarded = !!cfg?.onboarded;
  // Nothing on this computer can answer yet: ask what to run on first.
  const ready = useSetupCheck();
  const [skipped, setSkipped] = useState(false);
  const needsAgent = ready === false && !skipped;
  // A new user waits for that answer, so the composer doesn't flash by.
  const asking = ready === null && cfg !== null && !onboarded;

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

  // Stable, so the memoized composer does not re-render on every streamed frame.
  const stickRef = useRef(stick);
  stickRef.current = stick;
  const send = useCallback(
    (t: string, attachments: string[] = []) => {
      sendToEa(t, "desktop", attachments, undefined, thread);
      stickRef.current.scrollToBottom();
      focusComposer();
    },
    [focusComposer, thread],
  );
  const stop = useCallback(() => void stopEa(thread), [thread]);
  const stage = useAssistantStage(messages, chat.streaming, stick.scrollRef, (text) => send(text));
  // The shared width depends on it, so it is known before the first paint.
  useLayoutEffect(() => onStageOpen(stage.wantsOpen), [stage.wantsOpen, onStageOpen]);
  // Routine runs working (or waiting for a slot) in the background.
  const bgRoutines = stage.grouped.flatMap((it) =>
    it.kind === "routine" && it.run.ref && (it.run.running || it.run.queued) ? [it.run] : [],
  );
  // Detached agent jobs (builders started outside Even), polled while this view shows.
  const jobs = useEaJobs(true, stage.openItem);
  const tray = useWorkTray(thread, chat, bgRoutines, jobs);

  // A reply finished: it ends at the bottom (unless the user scrolled up to
  // read since sending), and typing goes to the composer again.
  const wasStreaming = useRef(chat.streaming);
  useEffect(() => {
    const ended = wasStreaming.current && !chat.streaming;
    wasStreaming.current = chat.streaming;
    if (!ended) return;
    stickRef.current.settle();
    focusComposer();
  }, [chat.streaming, focusComposer]);
  // The composer swapped (first message), or the side bar or the stage
  // opened or closed: re-check (the rules leave a field the user is in alone).
  useEffect(() => {
    focusComposer();
  }, [empty, sideOpen, stage.wantsOpen, focusComposer]);

  return (
    <>
      {/* title bar: logo + the two doors (same spot as the Workspace), a drag
          strip, then New chat, Stage and More in words, search and the side bar */}
      <div className="relative flex h-11 shrink-0 items-center border-b border-transparent" onMouseDown={onTitlebarDrag}>
        {/* the chat/stage divider, carried up through the title bar */}
        <StageTitleDivider open={stage.wantsOpen} />
        <TitlebarLead zoom={zoom} onDrag={onTitlebarDrag} />
        <div className="h-full flex-1" onMouseDown={onTitlebarDrag} />
        {/* with the side bar open this segment takes the side bar's
            width and background, so the bar runs unbroken to the top edge */}
        <div
          style={sideOpen && !narrow ? { width: sideSize.width } : undefined}
          className={cn(
            "flex h-full shrink-0 items-center justify-end gap-0.5 pr-2",
            sideOpen && !narrow && "border-l border-border bg-sidebar",
          )}
        >
          <BypassToggle />
          <Tooltip>
            <TooltipTrigger asChild>
              <button type="button" data-even-ui="ea-new-chat" disabled={empty} onClick={newChat} className={TITLE_WORD}>
                New chat
              </button>
            </TooltipTrigger>
            <TooltipContent side="bottom">{withCombo("New chat", "ea-new-chat")}</TooltipContent>
          </Tooltip>
          <StageToggleButton open={stage.wantsOpen} waiting={stage.hasStage} onToggle={stage.onToggle} />
          <MoreMenu />
          <span className="mx-1 h-5 w-px bg-border" aria-hidden />
          <Tooltip>
            <TooltipTrigger asChild>
              <button type="button" aria-label="Search Even" data-even-ui="ea-search" onClick={() => command("command-palette")} className={TITLE_ICON}>
                <Icon icon={Icons.search} size={15} />
              </button>
            </TooltipTrigger>
            <TooltipContent side="bottom">{withCombo("Search Even", "command-palette")}</TooltipContent>
          </Tooltip>
          <Tooltip>
            <TooltipTrigger asChild>
              <button
                type="button"
                aria-label="Side bar"
                aria-expanded={sideOpen}
                data-even-ui="ea-sidebar"
                onClick={() => setSideOpen((v) => !v)}
                className={cn(TITLE_ICON, sideOpen && "bg-muted text-foreground")}
              >
                <Icon icon={Icons.panelRight} size={15} />
              </button>
            </TooltipTrigger>
            <TooltipContent side="bottom">{withCombo("Chats, routines, missions, companies and memory", "ea-sidebar")}</TooltipContent>
          </Tooltip>
        </div>
      </div>

      <div className="flex min-h-0 flex-1" style={sideOpen && !narrow ? { paddingRight: sideSize.width } : undefined}>
        <StageHandlerProvider handlers={stage.handlers}>
        <div className="relative min-w-0 flex-1 overflow-hidden">
        <div className="absolute inset-0 flex min-h-0 min-w-0 flex-col">
          {loading || (empty && asking) ? (
            <div className="flex-1" aria-busy="true" />
          ) : empty ? (
            <div className="flex flex-1 flex-col items-center justify-center px-6 pb-24">
              <div className="flex w-full max-w-2xl flex-col items-center gap-6">
                <div className="flex h-14 w-14 items-center justify-center rounded-2xl border border-border bg-card shadow-sm">
                  <IntegrationLogo id="bot" size={34} />
                </div>
                <div className="text-center">
                  <h1 className="text-[26px] font-semibold tracking-tight text-foreground">
                    {side ? "New chat" : onboarded ? `${greeting()}${cfg?.userName ? `, ${cfg.userName}` : ""}` : "Meet your assistant"}
                  </h1>
                  <p className="mt-1.5 text-[14px] text-muted-foreground">
                    {needsAgent
                      ? "Choose what it runs on. Even sets it up for you, and you can start talking in about a minute."
                      : side
                      ? `A separate task for ${name}. Your other chats go on beside it.`
                      : onboarded
                      ? `${name} is here. Ask for anything: email, research, code, your companies, or a long goal.`
                      : "One assistant for everything Even can do: browser, terminals, agents, computers and 1000+ apps. Just ask."}
                  </p>
                </div>
                {needsAgent ? <AgentSetup onSkip={() => setSkipped(true)} /> : <>
                <Composer
                  thread={thread}
                  big
                  inputRef={inputRef}
                  onSend={send}
                  onStop={stop}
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
                </>}
              </div>
            </div>
          ) : (
            <>
              <Conversation className="min-h-0 flex-1" instance={stick}>
                <ConversationContent className="mx-auto w-full max-w-3xl gap-6 px-6 pb-8 pt-4">
                  {stage.grouped.map((it) => {
                    if (it.kind === "routine") return <RoutineRow key={it.run.id} run={it.run} live={isLive} />;
                    const m = it.m;
                    // A background task that ended is in the bar above the box.
                    if (m.notice?.kind === "task") return null;
                    if (m.notice) {
                      return (
                        <div key={m.id} data-stage-msg={m.id} className="flex flex-col">
                          <NoticeRow m={m} />
                        </div>
                      );
                    }
                    if (m.role === "user") {
                      const line = systemLine(m);
                      if (line) {
                        return (
                          <div
                            key={m.id}
                            data-stage-msg={m.id}
                            data-run={line.run}
                            className="flex items-center gap-2 self-center text-[12px] text-muted-foreground"
                          >
                            <Icon icon={line.kind === "routine" ? Icons.routine : Icons.team} size={13} />
                            {line.text}
                          </div>
                        );
                      }
                      const raw = partsText(m.parts);
                      return (
                        <div key={m.id} data-stage-msg={m.id}>
                          <UserBubble raw={raw} />
                        </div>
                      );
                    }
                    return <AssistantMessage key={m.id} m={m} live={isLive(m)} />;
                  })}
                </ConversationContent>
                <ConversationScrollButton />
              </Conversation>
              <div className="shrink-0">
              <div className="mx-auto w-full max-w-3xl px-6 pb-5">
                <HeldMessages thread={thread} held={chat.held} className="mb-1.5" />
                {needsAgent && <AgentSetup onSkip={() => setSkipped(true)} className="mb-3" />}
                <WorkTray rows={tray.rows} error={jobs.error} on={tray.on}>
                  <Composer thread={thread} framed onSend={send} onStop={stop} streaming={chat.streaming} placeholder={`Message ${name}`} inputRef={inputRef} />
                </WorkTray>
                <p className="mt-1.5 text-center text-[11px] text-muted-foreground/70">
                  {composerNote(name, pronoun, chat.queue.length)}
                </p>
              </div>
              </div>
            </>
          )}
        </div>
        </div>
        <SideHandle
          id={STAGE_HANDLE_ID}
          label="Resize the stage"
          rootRef={rootRef}
          width={sideSize.width}
          columns={Math.max(1, sideSize.columns)}
          open={Math.max(1, sideSize.columns)}
          onWidth={sideSize.setWidth}
          onDragging={sideSize.setSizing}
          className={cn(!stage.wantsOpen && "pointer-events-none invisible w-0")}
        />
        <div
          style={{ width: stage.wantsOpen ? sideSize.width : 0 }}
          className={cn("relative min-w-0 shrink-0 overflow-hidden", !sideSize.sizing && "transition-[width] duration-200 ease-out motion-reduce:transition-none")}
        >
          {stage.wantsOpen && (
            <div className="absolute inset-0">
              <StagePanel
                item={stage.shownItem}
                pinned={stage.pinned}
                empty={stage.empty}
                onOpenSaved={stage.onOpenBookmark}
                stack={stage.stack}
                onPick={stage.onPick}
                onFollow={stage.onFollow}
                onHide={stage.onHide}
                onRefresh={stage.onRefresh}
                onPin={() => stage.handlers.current.pin()}
              />
            </div>
          )}
        </div>
        </StageHandlerProvider>

      </div>
    </>
  );
}
