import { useMemo, useState } from "react";
import { Icon, Icons } from "@/components/icons";
import { Input } from "@/components/ui/input";
import { showIn } from "@/lib/eaChats";
import { EA_ID } from "@/lib/eaId";
import { cn } from "@/lib/utils";
import { useRuns, type Run, type RunQuery } from "@/lib/ea";
import { RUN_KIND, RUN_STATUS, runLine, runMeta } from "@/lib/eaRuns";

// The run record in the Assistant's drawer: every routine run, mission
// heartbeat, helper agent and background task, newest first. A full,
// searchable view (Routines > History) and a short list for one routine or
// mission.

const DOT: Record<Run["status"], string> = {
  running: "bg-sky-500 animate-pulse",
  ok: "bg-emerald-500",
  failed: "bg-destructive",
  skipped: "bg-amber-500",
  cancelled: "bg-muted-foreground/40",
};

/** Scroll the assistant's chat to a routine run, if it is loaded. A run that
 *  worked in the background is found by its run id; older ones by their
 *  first message (the routine turn). */
function showInChat(r: Run): Promise<boolean> {
  const first = r.messageIds[0];
  const find = () =>
    document.querySelector(`[data-run-id="${CSS.escape(r.id)}"][data-routine]`) ??
    (first ? document.querySelector(`[data-routine="${CSS.escape(first)}"]`) : null);
  // Routines show in the main chat.
  return showIn(EA_ID, find);
}

export function RunRow({ r, showKind = true }: { r: Run; showKind?: boolean }) {
  const [open, setOpen] = useState(false);
  const [missing, setMissing] = useState(false);
  const done = r.checklist.filter((c) => c.done).length;
  return (
    <div className="rounded-md px-2 py-1.5 hover:bg-muted/50" data-even-ui="ea-run" data-run-id={r.id}>
      <button type="button" className="flex w-full items-start gap-2 text-left" onClick={() => setOpen(!open)} aria-expanded={open}>
        <span className={cn("mt-1.5 h-2 w-2 shrink-0 rounded-full", DOT[r.status])} title={RUN_STATUS[r.status]} />
        <span className="min-w-0 flex-1">
          <span className="flex items-center gap-1.5">
            <span className="min-w-0 truncate text-[12.5px] font-medium text-foreground/90">{r.name || RUN_KIND[r.kind]}</span>
            {showKind && <span className="shrink-0 text-[10.5px] text-muted-foreground">{RUN_KIND[r.kind]}</span>}
          </span>
          <span className="block text-[11px] text-muted-foreground">{runMeta(r)}</span>
          <span className={cn("block text-[11.5px] leading-snug text-foreground/70", !open && "line-clamp-2", r.status === "failed" && "text-destructive")}>
            {runLine(r)}
          </span>
        </span>
      </button>
      {open && (
        <div className="ml-4 mt-1.5 space-y-1.5 text-[11.5px] text-muted-foreground">
          <div>
            {RUN_STATUS[r.status]}
            {r.engine && ` · ${r.engine}${r.model ? ` ${r.model}` : ""}`}
            {r.detail && ` · ${r.detail}`}
          </div>
          {r.error && r.summary && <div className="text-destructive">{r.error}</div>}
          {r.checklist.length > 0 && (
            <div className="space-y-0.5">
              <div className="font-medium text-foreground/70">
                Checklist {done}/{r.checklist.length}
              </div>
              {r.checklist.map((c, i) => (
                <div key={i} className="flex gap-1.5">
                  <Icon icon={c.done ? Icons.check : Icons.close} size={11} className={cn("mt-0.5 shrink-0", c.done ? "text-emerald-500" : "text-muted-foreground/60")} />
                  <span className={cn(c.done ? "text-foreground/75" : "text-muted-foreground")}>
                    {c.text}
                    {c.note && <span className="text-muted-foreground"> · {c.note}</span>}
                  </span>
                </div>
              ))}
            </div>
          )}
          {((r.messageIds.length > 0 && r.thread === "ea") || r.thread.startsWith("ea--rt_")) && (
            <button
              type="button"
              className="text-[11px] font-medium text-foreground/70 underline-offset-2 hover:underline"
              onClick={() => void showInChat(r).then((ok) => setMissing(!ok))}
            >
              {missing ? "Not in the loaded chat" : "Show in chat"}
            </button>
          )}
        </div>
      )}
    </div>
  );
}

/** A short list of runs (one routine's, one mission's). */
export function RunList({ query, empty }: { query: RunQuery; empty: string }) {
  const [runs] = useRuns(query);
  if (!runs.length) return <div className="px-2 py-1 text-[11.5px] text-muted-foreground">{empty}</div>;
  return (
    <div className="space-y-0.5">
      {runs.map((r) => (
        <RunRow key={r.id} r={r} showKind={false} />
      ))}
    </div>
  );
}

const KIND_FILTERS: { key: string; label: string }[] = [
  { key: "", label: "All" },
  { key: "routine", label: "Routines" },
  { key: "mission", label: "Missions" },
  { key: "helper", label: "Helpers" },
  { key: "task", label: "Tasks" },
];

const STATUS_FILTERS: { key: string; label: string }[] = [
  { key: "", label: "Any result" },
  { key: "running", label: "Running" },
  { key: "ok", label: "Done" },
  { key: "failed", label: "Failed" },
  { key: "skipped", label: "Skipped" },
  { key: "cancelled", label: "Cancelled" },
];

/** Everything that ran, searchable. */
export function RunHistory() {
  const [text, setText] = useState("");
  const [kind, setKind] = useState("");
  const [status, setStatus] = useState("");
  const query = useMemo<RunQuery>(() => ({ text: text.trim(), kind, status, limit: 200 }), [text, kind, status]);
  const [runs] = useRuns(query);
  return (
    <div className="space-y-2">
      <Input value={text} onChange={(e) => setText(e.target.value)} placeholder="Search runs" className="h-7 text-[12px]" />
      <div className="flex flex-wrap items-center gap-1">
        {KIND_FILTERS.map((f) => (
          <button
            key={f.key}
            type="button"
            onClick={() => setKind(f.key)}
            className={cn(
              "rounded-full px-2 py-0.5 text-[11px] transition-colors",
              kind === f.key ? "bg-foreground text-background" : "bg-muted text-muted-foreground hover:text-foreground",
            )}
          >
            {f.label}
          </button>
        ))}
        <select
          value={status}
          onChange={(e) => setStatus(e.target.value)}
          aria-label="Result"
          className="ml-auto h-6 rounded-md border border-border bg-background px-1 text-[11px] text-foreground"
        >
          {STATUS_FILTERS.map((f) => (
            <option key={f.key} value={f.key}>
              {f.label}
            </option>
          ))}
        </select>
      </div>
      {runs.length === 0 ? (
        <div className="px-3 py-10 text-center text-[12px] leading-relaxed text-muted-foreground">
          {text || kind || status ? "No run matches." : "Nothing has run yet. Runs are kept for 90 days."}
        </div>
      ) : (
        <div className="space-y-0.5">
          {runs.map((r) => (
            <RunRow key={r.id} r={r} />
          ))}
        </div>
      )}
    </div>
  );
}
