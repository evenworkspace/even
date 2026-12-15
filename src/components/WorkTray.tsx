// The bar on top of the assistant's message box: "1 running  2 done  1
// failed". It opens upwards to the list of everything that runs or ran in the
// background, so the conversation holds only the talk. Rows come from
// src/lib/workTray.ts.

import { useEffect, useRef, useState, type ReactNode } from "react";
import { Icon, Icons } from "@/components/icons";
import { Spinner } from "@/components/stage/ActivityView";
import { formatElapsed } from "@/lib/agentChatStore";
import type { EaJobFile } from "@/lib/eaJobs";
import { useTick } from "@/lib/useTick";
import { isOver, trayCounts, type TrayRow, type TrayState } from "@/lib/workTray";
import { cn } from "@/lib/utils";

export type TrayHandlers = {
  /** Show the routine's run in the chat. */
  onOpenRoutine: (id: string) => void;
  /** Show the assistant's news about an agent that finished. */
  onViewAgent: (row: TrayRow) => void;
  /** A job's report or log, on the stage or in the default app. */
  onOpenJob: (id: string, what: EaJobFile) => void;
  onOpenJobExternal: (id: string, what: EaJobFile) => void;
  onStop: (row: TrayRow) => void;
  onClear: (rows: TrayRow[]) => void;
};

function Mark({ state }: { state: TrayState }) {
  if (state === "running") return <Spinner className="m-px border-t-primary" />;
  if (state === "waiting") return <Icon icon={Icons.routine} size={14} className="shrink-0 text-muted-foreground" />;
  const tone = state === "done" ? "bg-success/15 text-success" : state === "failed" ? "bg-destructive/15 text-destructive" : "bg-muted text-muted-foreground";
  return (
    <span aria-hidden className={cn("flex h-3.5 w-3.5 shrink-0 items-center justify-center rounded-full", tone)}>
      <Icon icon={state === "done" ? Icons.check : state === "failed" ? Icons.close : Icons.stop} size={state === "stopped" ? 7 : 9} strokeWidth={2.6} />
    </span>
  );
}

const LINK = "shrink-0 rounded-md px-1 text-[12px] font-medium text-primary underline-offset-2 hover:underline";
/** Seen on hover, and when reached with the keyboard. */
const QUIET =
  "flex h-5 shrink-0 items-center gap-1 rounded-md px-1 text-[12px] text-muted-foreground opacity-0 transition-opacity hover:bg-muted hover:text-foreground focus-visible:opacity-100 group-hover:opacity-100";

/** Stop asks once more first: the work so far is lost. */
function StopButton({ title, onStop }: { title: string; onStop: () => void }) {
  const [sure, setSure] = useState(false);
  useEffect(() => {
    if (!sure) return;
    const t = setTimeout(() => setSure(false), 4000);
    return () => clearTimeout(t);
  }, [sure]);
  return (
    <button
      type="button"
      data-even-ui="ea-tray-stop"
      aria-label={sure ? `Confirm stop ${title}` : `Stop ${title}`}
      title={sure ? "Click again to stop it" : "Stop"}
      onClick={() => (sure ? (setSure(false), onStop()) : setSure(true))}
      className={cn(QUIET, sure && "text-destructive opacity-100 hover:text-destructive")}
    >
      <Icon icon={Icons.stop} size={11} />
      {sure && "Stop?"}
    </button>
  );
}

function Row({ row, on }: { row: TrayRow; on: TrayHandlers }) {
  const [why, setWhy] = useState(false);
  const s = row.source;
  const ms = row.state === "running" ? (row.startedMs ? Date.now() - row.startedMs : 0) : (row.tookMs ?? 0);
  const links: ReactNode[] = [];
  const link = (key: string, text: string, go: () => void, hint?: string) =>
    links.push(
      <button key={key} type="button" data-even-ui="ea-tray-open" data-what={key} title={hint} onClick={go} className={LINK}>
        {text}
      </button>,
    );
  if (s.kind === "job" && isOver(row)) {
    const files = (["report", "log"] as const).filter((w) => (w === "report" ? s.job.hasReport : s.job.hasLog));
    files.forEach((w, i) =>
      link(w, row.state === "failed" && i === 0 ? "See why" : w === "report" ? "Report" : "Log", () => on.onOpenJob(s.job.id, w), `Show the ${w} beside the chat`),
    );
    if (files.length)
      links.push(
        <button
          key="external"
          type="button"
          data-even-ui="ea-tray-open-external"
          aria-label={`Open the ${files[0]} of ${row.title} in an app`}
          title={`Open the ${files[0]} in an app`}
          onClick={() => on.onOpenJobExternal(s.job.id, files[0])}
          className={QUIET}
        >
          <Icon icon={Icons.openExternal} size={11} />
        </button>,
      );
  }
  if (s.kind === "routine") link("routine", "Show", () => on.onOpenRoutine(s.id), "Show what it is doing");
  if (s.kind === "agentDone") link("agent", "Show", () => on.onViewAgent(row), "Show the news in the chat");
  if (row.why) link("why", why ? "Hide" : row.state === "failed" ? "See why" : "Details", () => setWhy((v) => !v));
  return (
    <li data-even-ui="ea-tray-row" data-state={row.state} className="group rounded-md px-2 hover:bg-muted/50">
      <div className="flex min-h-7 min-w-0 items-center gap-2 text-[12.5px] text-foreground">
        <Mark state={row.state} />
        <span className="sr-only">{`${row.state}: `}</span>
        <span className="min-w-0 truncate" title={row.title}>
          {row.title}
        </span>
        {row.note && <span className="min-w-0 max-w-[40%] shrink-[2] truncate text-[11.5px] text-muted-foreground">{row.note}</span>}
        <span className="ml-auto flex shrink-0 items-center gap-1">
          {links}
          {((s.kind === "job" && row.state === "running") || s.kind === "routine") && <StopButton title={row.title} onStop={() => on.onStop(row)} />}
          {isOver(row) && (
            <button type="button" data-even-ui="ea-tray-clear-one" aria-label={`Clear ${row.title}`} title="Clear" onClick={() => on.onClear([row])} className={QUIET}>
              <Icon icon={Icons.close} size={11} />
            </button>
          )}
          {ms >= 1000 && <span className="pl-1 text-[12px] tabular-nums text-muted-foreground">{formatElapsed(ms)}</span>}
        </span>
      </div>
      {why && <p className="whitespace-pre-wrap break-words pb-1.5 pl-[22px] text-[12px] leading-5 text-muted-foreground">{row.why}</p>}
    </li>
  );
}

/** Frames the message box (`children`), with the bar on top when there is
 *  something to show. */
export function WorkTray({ rows, error, on, children, startOpen = false }: { rows: TrayRow[]; error?: string; on: TrayHandlers; children: ReactNode; startOpen?: boolean }) {
  const [open, setOpen] = useState(startOpen);
  const ref = useRef<HTMLDivElement>(null);
  const any = rows.length > 0;
  const shown = open && any;
  const running = rows.some((r) => r.state === "running");
  useTick(shown && running);
  // Nothing left: the next job does not arrive with the list open.
  useEffect(() => {
    if (!any) setOpen(false);
  }, [any]);
  // The list lies over the chat: a click elsewhere or Escape puts it away.
  useEffect(() => {
    if (!shown) return;
    const onDown = (e: PointerEvent) => {
      if (!ref.current?.contains(e.target as Node)) setOpen(false);
    };
    const onKey = (e: KeyboardEvent) => {
      if (e.key !== "Escape" || e.defaultPrevented) return;
      e.preventDefault();
      setOpen(false);
    };
    window.addEventListener("pointerdown", onDown);
    window.addEventListener("keydown", onKey, true);
    return () => {
      window.removeEventListener("pointerdown", onDown);
      window.removeEventListener("keydown", onKey, true);
    };
  }, [shown]);
  const over = rows.filter(isOver);
  return (
    <div ref={ref} className="relative">
      {shown && (
        <div className="absolute inset-x-3 bottom-full z-20 -mb-px rounded-t-xl border border-b-0 border-border bg-popover shadow-lg">
          <ul id="ea-tray-list" data-even-ui="ea-tray-list" aria-label="Background work" className="max-h-[min(50vh,20rem)] overflow-y-auto p-1.5">
            {rows.map((r) => (
              <Row key={r.key} row={r} on={on} />
            ))}
          </ul>
        </div>
      )}
      <div className="rounded-2xl border border-border bg-card shadow-sm">
        {error && (
          <p role="alert" data-even-ui="ea-tray-error" className="border-b border-border px-4 py-1.5 text-[12px] text-destructive">
            {error}
          </p>
        )}
        {any && (
          <div className="flex items-center border-b border-border pr-2 text-[12px] text-muted-foreground">
            <button
              type="button"
              data-even-ui="ea-tray"
              aria-expanded={shown}
              aria-controls={shown ? "ea-tray-list" : undefined}
              title={shown ? "Hide background work" : "Show background work"}
              onClick={() => setOpen((o) => !o)}
              className="flex h-8 min-w-0 flex-1 items-center gap-2.5 rounded-tl-2xl pl-4 text-left transition-colors hover:text-foreground"
            >
              {running && <Spinner className="border-t-primary" />}
              <span role="status" className="flex min-w-0 gap-2.5 truncate">
                {trayCounts(rows).map((c) => (
                  <span key={c.state} className={cn(c.state === "failed" && "text-destructive")}>
                    {c.text}
                  </span>
                ))}
              </span>
              <span className="flex-1" />
              {!shown && <Icon icon={Icons.chevronDown} size={12} className="mr-1.5 shrink-0 rotate-180" />}
            </button>
            {shown && over.length > 0 && (
              <button type="button" data-even-ui="ea-tray-clear" onClick={() => on.onClear(over)} className="h-6 rounded-md px-1.5 transition-colors hover:bg-muted hover:text-foreground">
                Clear finished
              </button>
            )}
            {shown && (
              <button type="button" aria-label="Hide background work" onClick={() => setOpen(false)} className="flex h-6 w-6 items-center justify-center rounded-md hover:bg-muted hover:text-foreground">
                <Icon icon={Icons.chevronDown} size={12} />
              </button>
            )}
          </div>
        )}
        {children}
      </div>
    </div>
  );
}
