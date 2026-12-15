// How the Assistant shows its thread: tool calls in plain words, grouped, and
// the quiet system lines (routine runs, agent updates). Shared by the desktop
// Assistant view and the phone (useEaRemote annotates the snapshot it sends
// with these, so the Pager shows the same summaries without its own copy).

import { partsText, type ChatMessage, type ChatToolCall, type RoutineRunRef } from "@/lib/agentChat";

// Routine turns are stored as "[Routine: name] task"; show them as a quiet
// system line instead of a user bubble.
export const ROUTINE_RE = /^\[Routine: ([^\]]+)\]/;
// Messages relayed from Telegram / the phone carry a small tag.
export const VIA_RE = /^\[via (telegram|phone|agent [^\]]*)\]\s*/;
// Updates about pane agents the assistant is watching.
export const AGENT_UPDATE_RE = /^\[Agent update: ([^\]]*)\]/;

// Tool calls in plain words. The assistant view is for people, not for
// reading MCP names: "Scheduled a routine", not mcp__even__ea_routine_add.
const TOOL_WORDS: [RegExp, string][] = [
  [/^ea_set_names$/, "Saved your names"],
  [/^ea_routine_add$/, "Scheduled a routine"],
  [/^ea_routine_update$/, "Updated a routine"],
  [/^ea_routine_remove$/, "Removed a routine"],
  [/^ea_routine_run$/, "Ran a routine"],
  [/^ea_routine_list$/, "Checked routines"],
  [/^ea_routine_check$/, "Ticked the checklist"],
  [/^ea_routine_checklist$/, "Edited a checklist"],
  [/^ea_runs_search$|^ea_run_get$/, "Checked run history"],
  [/^ea_company_add$/, "Set up a company"],
  [/^ea_company_update$/, "Updated a company"],
  [/^ea_company_match$/, "Matched a company"],
  [/^ea_company_list$/, "Checked companies"],
  [/^ea_mission_create$/, "Drafted a mission"],
  [/^ea_mission_update$/, "Updated a mission"],
  [/^ea_mission_log$/, "Logged mission progress"],
  [/^ea_mission_measure$/, "Recorded a measurement"],
  [/^ea_mission_(get|list)$/, "Checked missions"],
  [/^ea_notify$/, "Notified you"],
  [/^ea_attach$/, "Attached files"],
  [/^ea_guide(_targets)?$/, "Showed you around"],
  [/^ea_mode$/, "Switched your view"],
  [/^ea_stage_find$/, "Looked through saved items"],
  [/^memory_remember$/, "Remembered something"],
  [/^memory_(recall|search|status)$/, "Checked memory"],
  [/^memory_journal$/, "Updated its journal"],
  [/^memory_tidy$/, "Tidied its memory"],
  [/^memory_(update|forget)$/, "Updated memory"],
  [/^browser_/, "Used the browser"],
  [/^app_/, "Used an app"],
  [/^even_launch_agent$/, "Launched an agent"],
  [/^even_secret_request$/, "Used a saved key"],
  [/^even_secret_list$/, "Checked saved keys"],
  [/^even_login_fill$/, "Filled a saved login"],
  [/^even_agent_invoke$/, "Asked an agent"],
  [/^even_agent_/, "Checked agents"],
  [/^even_computer_/, "Used a computer"],
  [/^even_todo_/, "Updated your to-do list"],
  [/^even_docker_/, "Used Stacks"],
  [/^even_llm_/, "Used a local model"],
  [/^even_(workspace|ui_snapshot)$/, "Looked at your workspace"],
  [/^even_terminal_read$/, "Read a terminal"],
  [/^even_run_in_pane$/, "Typed in a terminal"],
  [/^even_(card|totp|identity|vault)_/, "Used your Vault"],
  [/^even_skill_/, "Looked after skills"],
  [/^even_mcp_/, "Looked after MCP servers"],
  [/^even_(integration|github)/, "Checked your connections"],
  [/^even_agents_list$/, "Checked agents"],
  [/^even_/, "Used Even's controls"],
  [/^connect_|^.*_(list|get|send|create)_/, "Used a connected app"],
  [/^Bash$/, "Ran a command"],
  [/^(Read|Glob|Grep|LS)$/, "Looked at files"],
  [/^(Write|Edit|MultiEdit|NotebookEdit)$/, "Edited a file"],
  [/^(WebFetch|WebSearch)$/, "Searched the web"],
  [/^(Task|Agent)$/, "Delegated a task"],
  [/^Skill$/, "Used a skill"],
  [/^SendMessage$/, "Messaged an agent"],
  [/^ListAgents$/, "Checked agents"],
  [/^TaskStop$/, "Stopped a task"],
  [/^Monitor$/, "Kept watch"],
];

export function bareTool(name: string): string {
  return name.replace(/^mcp__[^_]+(?:[-_][^_]+)*?__/, "");
}

/** Internal plumbing the user never needs to see. */
export function hiddenTool(name: string): boolean {
  return /^(ToolSearch|TodoWrite|ExitPlanMode)$/.test(bareTool(name));
}

export function toolWords(name: string): string {
  if (/^mcp__termem__/.test(name)) return "Looked up earlier work";
  const n = bareTool(name);
  for (const [re, w] of TOOL_WORDS) if (re.test(n)) return w;
  return "Used a tool";
}

export type AssistantBlock =
  | { kind: "text"; text: string; i: number }
  | { kind: "tools"; tools: ChatToolCall[]; i: number };

/** A reply as the Assistant shows it: text, and consecutive (visible) tool
 *  calls collapsed into one activity line. `i` is the first part's index. */
export function assistantBlocks(m: ChatMessage): AssistantBlock[] {
  const blocks: AssistantBlock[] = [];
  m.parts.forEach((p, i) => {
    if (p.type === "text") {
      if (p.text) blocks.push({ kind: "text", text: p.text, i });
    } else if (!hiddenTool(p.tool.name)) {
      const last = blocks[blocks.length - 1];
      if (last && last.kind === "tools") last.tools.push(p.tool);
      else blocks.push({ kind: "tools", tools: [p.tool], i });
    }
  });
  return blocks;
}

/** Is a (visible) tool call still waiting for its result? */
export function runningTool(m: ChatMessage): boolean {
  for (let i = m.parts.length - 1; i >= 0; i--) {
    const p = m.parts[i];
    if (p.type === "tool" && !hiddenTool(p.tool.name)) return p.tool.output === undefined && !p.tool.errorText;
  }
  return false;
}

/** What the spinner under a running reply says: "Thinking…" before anything
 *  shows, "Working…" after a finished tool run, nothing while text or a tool
 *  is visibly in progress. */
export function liveActivity(m: ChatMessage): string {
  const blocks = assistantBlocks(m);
  if (blocks.length === 0) return "Thinking…";
  return blocks[blocks.length - 1].kind === "tools" && !runningTool(m) ? "Working…" : "";
}

/** A user-side message the Assistant shows as a quiet system line. */
export type SystemLine = { kind: "routine" | "agent"; text: string; run?: string };

export function systemLine(m: ChatMessage): SystemLine | null {
  if (m.role !== "user") return null;
  const raw = partsText(m.parts);
  const au = AGENT_UPDATE_RE.exec(raw);
  if (au) return { kind: "agent", text: `Agent update: ${au[1] || "a task"}`, run: /\(run ([^)\s]+)\)/.exec(raw)?.[1] };
  const r = ROUTINE_RE.exec(raw);
  if (r) return { kind: "routine", text: `Routine: ${r[1]}` };
  return null;
}

/** The line under the composer: queued messages, or the promise to ask first. */
export function composerNote(name: string, pronoun: string | null, queued: number): string {
  if (queued > 0)
    return `${name} will get ${queued === 1 ? "your next message" : `your ${queued} messages`} ${pronoun ? `when ${pronoun} finishes this one` : "after this one"}.`;
  return pronoun
    ? `${name} asks before ${pronoun} sends, pays or deletes anything for you.`
    : `${name} asks before sending, paying or deleting anything for you.`;
}

/** One routine run as the Assistant shows it: the trigger and every reply to
 *  it, folded into a single small row the user can open. */
export type RoutineRun = {
  /** The trigger message's id (the row's id). */
  id: string;
  name: string;
  /** When it was triggered (or started), if known. */
  ts?: number;
  /** The assistant replies (and task notices) that answer it, in order. */
  replies: ChatMessage[];
  /** A short line from the final reply, plain text. */
  summary: string;
  /** It told the user something (ea_notify) or ends on a question. */
  needsYou: boolean;
  /** Still working. */
  running: boolean;
  /** Waiting for another routine run to finish (background runs only). */
  queued?: boolean;
  /** A background run: its marker. Absent for legacy, in-thread runs. */
  ref?: RoutineRunRef;
  /** A background run's newest reply is streaming now. */
  streaming?: boolean;
};

/** What a background routine run's own thread holds right now. */
export type LiveRun = { messages: ChatMessage[]; streaming: boolean };
/** Looks up a background run's live thread by its key. */
export type LiveRuns = (thread: string) => LiveRun | undefined;

/** A routine run's marker (a run that works in its own background thread). */
export function isRoutineMarker(m: ChatMessage): m is ChatMessage & { routineRun: RoutineRunRef } {
  return m.role === "user" && !!m.routineRun;
}

/** The replies of a background run's thread: everything but the prompt it
 *  was given (and any other user-side turn Even sent it). */
export function runReplies(messages: ChatMessage[]): ChatMessage[] {
  return messages.filter((m) => m.role === "assistant");
}

/** A background run as a row: from its live thread while it works, from the
 *  transcript its marker keeps once it ended. Attributed by run, so nothing
 *  the main conversation says ever lands in it. */
export function routineRunView(marker: ChatMessage & { routineRun: RoutineRunRef }, live?: LiveRun): RoutineRun {
  const ref = marker.routineRun;
  const active = ref.state === "running" || ref.state === "queued";
  const replies = ref.replies?.length || !live ? (ref.replies ?? []) : runReplies(live.messages);
  const running = ref.state === "running";
  return {
    id: marker.id,
    name: ref.name,
    ts: ref.startedMs ?? marker.ts,
    replies,
    summary: active ? "" : ref.summary ?? routineSummary(replies),
    needsYou: !active && (ref.needsYou ?? routineNeedsYou(replies)),
    running,
    queued: ref.state === "queued",
    ref,
    streaming: running && !!live?.streaming,
  };
}

export type ThreadItem = { kind: "message"; m: ChatMessage } | { kind: "routine"; run: RoutineRun };

const SUMMARY_MAX = 80;

/** First line of the final reply's last text, markdown stripped, clipped. */
export function routineSummary(replies: ChatMessage[]): string {
  const last = [...replies].reverse().find((m) => m.role === "assistant" && !m.notice);
  if (!last) return "";
  if (last.error) return last.errorText ? `Failed: ${last.errorText}` : "Failed";
  const text = [...assistantBlocks(last)].reverse().find((b) => b.kind === "text");
  if (!text || text.kind !== "text") return "";
  const line =
    text.text
      .split("\n")
      .map((l) =>
        l
          .replace(/^\s*(?:#{1,6}\s+|[-*+]\s+|>\s*|\d+[.)]\s+)/, "")
          .replace(/[*_`~]+/g, "")
          .replace(/\[([^\]]*)\]\([^)]*\)/g, "$1")
          .trim(),
      )
      .find(Boolean) ?? "";
  return line.length > SUMMARY_MAX ? `${line.slice(0, SUMMARY_MAX - 1).trimEnd()}…` : line;
}

/** Did a routine's replies call for the user: an ea_notify, or a final text
 *  that ends on a question? */
export function routineNeedsYou(replies: ChatMessage[]): boolean {
  for (const m of replies)
    for (const p of m.parts) if (p.type === "tool" && bareTool(p.tool.name) === "ea_notify") return true;
  const last = [...replies].reverse().find((m) => m.role === "assistant" && !m.notice && !m.error);
  return !!last && /\?\s*$/.test(partsText(last.parts).trim());
}

/** The thread with each routine run folded into one row. A background run
 *  (its marker carries `routineRun`) gets its replies from its own thread,
 *  through `live`, or from the transcript its marker kept: nothing is taken
 *  by position, so replies the main conversation writes while it runs stay
 *  normal messages. Legacy `[Routine: …]` turns stored before runs went to
 *  the background still fold the replies that follow them (up to the next
 *  user-side message). `streaming`: the newest main reply is still running. */
export function groupRoutines(messages: ChatMessage[], streaming = false, live?: LiveRuns): ThreadItem[] {
  const lastAssistantId = [...messages].reverse().find((x) => x.role === "assistant" && !x.notice)?.id;
  const items: ThreadItem[] = [];
  let run: RoutineRun | null = null;
  const close = () => {
    if (!run) return;
    run.summary = routineSummary(run.replies);
    run.needsYou = !run.running && routineNeedsYou(run.replies);
    run = null;
  };
  for (const m of messages) {
    if (isRoutineMarker(m)) {
      close();
      items.push({ kind: "routine", run: routineRunView(m, live?.(m.routineRun.thread)) });
      continue;
    }
    if (m.role === "user") {
      close();
      const r = ROUTINE_RE.exec(partsText(m.parts));
      if (r) {
        run = { id: m.id, name: r[1], ts: m.ts, replies: [], summary: "", needsYou: false, running: false };
        items.push({ kind: "routine", run });
        continue;
      }
      items.push({ kind: "message", m });
      continue;
    }
    // The overnight memory tidy line stands alone, never inside a routine run.
    if (m.notice?.kind === "memory") {
      close();
      items.push({ kind: "message", m });
      continue;
    }
    if (run) {
      run.replies.push(m);
      if (streaming && m.id === lastAssistantId) run.running = true;
      continue;
    }
    items.push({ kind: "message", m });
  }
  close();
  return items;
}
