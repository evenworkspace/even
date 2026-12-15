// What the assistant did, as a sentence in the conversation: "I read 6 files,
// changed 3 and ran the tests. It took 1m 12s." The underlined words open the
// steps behind them, and resting on them shows a small card with the last of it.
// The words come from src/lib/workSentence.ts.

import { useId, useMemo, useState, type ReactNode } from "react";
import { Icon, Icons } from "@/components/icons";
import { Spinner, StageActions, type StageAction } from "@/components/stage/ActivityView";
import { HoverCard, HoverCardContent, HoverCardTrigger } from "@/components/ui/hover-card";
import { CodeView } from "@/components/stage/KindViews";
import type { ChatToolCall } from "@/lib/agentChat";
import { formatElapsed } from "@/lib/agentChatStore";
import { stepText, str, toolInput } from "@/lib/toolStep";
import { useTick } from "@/lib/useTick";
import { ANSI, describeWork, failedText, joiner, peekAt, toolFailed, type Peek } from "@/lib/workSentence";
import { cn } from "@/lib/utils";

/** Shorter than this is not worth saying. */
const SAY_TIME_FROM_MS = 2000;

/** A tool call's input or output as text for a code view. */
function toolText(v: unknown): string {
  if (v === undefined || v === null) return "";
  let text: string;
  if (typeof v === "string") {
    try {
      text = JSON.stringify(JSON.parse(v), null, 2);
    } catch {
      text = v.replace(ANSI, "");
    }
  } else {
    try {
      text = JSON.stringify(v, null, 2);
    } catch {
      text = String(v);
    }
  }
  return text.length > 20_000 ? `${text.slice(0, 20_000)}\n…` : text;
}

/** What went in: a command or a script as itself, anything else as data. */
function inputView(tool: ChatToolCall): { language: string; text: string; path: string } | null {
  const i = toolInput(tool);
  if (str(i.command)) return { language: "bash", text: str(i.command), path: "Command" };
  if (str(i.js)) return { language: "javascript", text: str(i.js), path: "Script" };
  const text = toolText(tool.input);
  return text && text !== "{}" ? { language: "json", text, path: "Input" } : null;
}

/** One tool call's input and output, as code views. */
function ToolDetails({ tool, running }: { tool: ChatToolCall; running: boolean }) {
  const bad = toolFailed(tool);
  const input = inputView(tool);
  const output = tool.errorText || toolText(tool.output);
  return (
    <div className="mb-1.5 ml-6 mt-1 flex flex-col gap-1.5">
      {input && <CodeView code={input} />}
      {output ? (
        <CodeView code={{ language: !bad && /^\s*[[{]/.test(output) ? "json" : "text", text: output, path: bad ? "Error" : "Output" }} />
      ) : (
        <span className="text-[12px] text-muted-foreground">{running ? "Running…" : "No output captured."}</span>
      )}
    </div>
  );
}

function Step({ tool, running, startOpen }: { tool: ChatToolCall; running: boolean; startOpen: boolean }) {
  const [open, setOpen] = useState(startOpen);
  const bad = toolFailed(tool);
  const ms = tool.startedMs && tool.endedMs ? tool.endedMs - tool.startedMs : 0;
  return (
    <li>
      <button
        type="button"
        aria-expanded={open}
        onClick={() => setOpen((o) => !o)}
        className="flex w-full min-w-0 items-center gap-2 rounded-md px-1.5 text-left text-[12.5px] leading-7 text-foreground/85 transition-colors hover:bg-muted/60"
      >
        {running ? (
          <Spinner />
        ) : (
          <Icon icon={bad ? Icons.close : Icons.check} size={12} className={cn("shrink-0", bad ? "text-destructive" : "text-muted-foreground")} />
        )}
        <span className={cn("min-w-0 flex-1 truncate", running && "shimmer")}>
          <span className="sr-only">{running ? "Running: " : bad ? "Didn't work: " : "Done: "}</span>
          {stepText(tool)}
        </span>
        {ms >= SAY_TIME_FROM_MS && <span className="shrink-0 tabular-nums text-muted-foreground">{formatElapsed(ms)}</span>}
      </button>
      {open && <ToolDetails tool={tool} running={running} />}
    </li>
  );
}

/** The small card over a word: what it was, how long it took, and the last
 *  few lines. The newest line is the clearest one. */
function PeekCard({ peek, running, failed }: { peek: Peek; running: boolean; failed: boolean }) {
  const n = peek.lines.length;
  const steps = peek.lines.some((l) => l.state);
  return (
    <div data-even-ui="work-peek">
      <div className={cn("flex min-w-0 items-center gap-2 bg-muted/50 px-3 py-1.5 text-[12.5px] text-foreground", n > 0 && "border-b border-border")}>
        {running ? (
          <Spinner className="border-t-primary" />
        ) : (
          <span aria-hidden className={cn("flex h-3.5 w-3.5 shrink-0 items-center justify-center rounded-full", failed ? "bg-destructive/15 text-destructive" : "bg-success/15 text-success")}>
            <Icon icon={failed ? Icons.close : Icons.check} size={9} strokeWidth={2.6} />
          </span>
        )}
        <span className="min-w-0 flex-1 truncate">{peek.title}</span>
        {peek.tookMs !== null && peek.tookMs >= 1000 && <span className="shrink-0 tabular-nums text-muted-foreground">{formatElapsed(peek.tookMs)}</span>}
      </div>
      {n > 0 && (
        <div className={cn("flex flex-col px-3 py-2 text-[11.5px] leading-5 text-foreground", !steps && "font-mono text-[11px]")}>
          {peek.more > 0 && <span className="text-muted-foreground">{peek.more} more before these</span>}
          {peek.lines.map((l, i) => (
            <span key={i} style={{ opacity: Math.max(0.5, 1 - (n - 1 - i) * 0.15) }} className="flex min-w-0 items-center gap-1.5">
              {l.state === "running" && <Spinner className="h-2.5 w-2.5" />}
              {(l.state === "done" || l.state === "failed") && (
                <Icon icon={l.state === "failed" ? Icons.close : Icons.check} size={10} className={cn("shrink-0", l.state === "failed" ? "text-destructive" : "text-muted-foreground")} />
              )}
              <span className={cn("truncate", !l.state && "whitespace-pre")}>{l.text}</span>
              {l.times && <span className="shrink-0 tabular-nums text-muted-foreground">{l.times} times</span>}
            </span>
          ))}
        </div>
      )}
    </div>
  );
}

/** Worked out only while the card is up. */
function Peeked({ tools, at, title, running }: { tools: ChatToolCall[]; at: number[]; title: string; running: boolean }) {
  const peek = peekAt(tools, at, title.charAt(0).toUpperCase() + title.slice(1), running);
  return peek && <PeekCard peek={peek} running={running} failed={at.every((i) => toolFailed(tools[i]))} />;
}

/** `running`: the turn is still on these calls. `actions`: small buttons at
 *  the end of the sentence. */
export function WorkSentence({ tools, running, actions = [] }: { tools: ChatToolCall[]; running: boolean; actions?: StageAction[] }) {
  // Which words are open: a part's key, "failed" or "now".
  const [open, setOpen] = useState<string | null>(null);
  const listId = useId();
  const work = useMemo(() => describeWork(tools, running), [tools, running]);
  const { parts, failed, now, tookMs } = work;
  useTick(!!now?.startedMs);

  const word = (key: string, text: string, at: number[], className = "") => (
    <HoverCard openDelay={200} closeDelay={80}>
      <HoverCardTrigger asChild>
        <button
          type="button"
          aria-expanded={open === key}
          aria-controls={open === key ? listId : undefined}
          onClick={() => setOpen((o) => (o === key ? null : key))}
          className={cn(
            "inline rounded-sm text-left text-foreground/80 underline decoration-border decoration-2 underline-offset-4 transition-colors hover:text-foreground hover:decoration-muted-foreground/60",
            open === key && "text-foreground decoration-primary hover:decoration-primary",
            className,
          )}
        >
          {text}
        </button>
      </HoverCardTrigger>
      {/* With its list open there is nothing left to peek at. */}
      {open !== key && (
        <HoverCardContent side="top" align="start" sideOffset={6} className="w-auto min-w-56 max-w-sm overflow-hidden rounded-xl p-0 shadow-lg">
          <Peeked tools={tools} at={at} title={text} running={key === "now"} />
        </HoverCardContent>
      )}
    </HoverCard>
  );

  const said: ReactNode[] = [];
  if (parts.length) {
    said.push(
      <span key="did">
        I {parts.map((p, i) => <span key={p.key}>{joiner(i, parts.length)}{word(p.key, p.text, p.tools)}</span>)}.
      </span>,
    );
  }
  if (failed.length) said.push(<span key="failed">{word("failed", failedText(failed.length, tools.length), failed)}.</span>);
  if (now) {
    const ms = now.startedMs ? Date.now() - now.startedMs : 0;
    said.push(
      <span key="now">
        {word("now", now.text, [now.tool], "shimmer no-underline")}
        {ms >= SAY_TIME_FROM_MS && <span className="tabular-nums"> {formatElapsed(ms)}</span>}
      </span>,
    );
  }
  if (tookMs !== null && tookMs >= SAY_TIME_FROM_MS) said.push(<span key="took">It took {formatElapsed(tookMs)}.</span>);

  // Words that are no longer there (the running step ended) close their list.
  const shown = open === "failed" ? failed : open === "now" ? (now ? [now.tool] : []) : (parts.find((p) => p.key === open)?.tools ?? []);
  return (
    <div data-even-ui="work-sentence" className="my-1 min-w-0 text-[13px] leading-6 text-muted-foreground">
      <div className="flex items-start gap-1">
        <p className="min-w-0 break-words">{said.map((s, i) => [i > 0 && " ", s])}</p>
        <StageActions actions={actions} />
      </div>
      {shown.length > 0 && (
        <ul id={listId} key={open} className="my-1 ml-1 flex max-h-96 flex-col overflow-y-auto border-l border-border pl-2">
          {shown.map((i) => (
            <Step key={tools[i].id} tool={tools[i]} running={!!now && i === now.tool} startOpen={shown.length === 1} />
          ))}
        </ul>
      )}
    </div>
  );
}
