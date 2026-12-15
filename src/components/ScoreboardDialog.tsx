import { AgentLogo } from "@/components/AgentLogo";
import { useCallback, useEffect, useState } from "react";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { Icon, Icons } from "@/components/icons";
import { scoreboardRuns } from "@/lib/scoreboard";
import {
  aggregate,
  agentLabel,
  bestAgent,
  fmtDuration,
  fmtRate,
  type RunOutcome,
} from "@/lib/scoreboardCore";
import { cn } from "@/lib/utils";

// The full scoreboard, in one modal instead of a cramped sidebar strip:
// per-agent aggregates (runs, kept-work rate, median duration, diff volume) plus
// a recent-runs log, scoped to the selected folder or the whole machine. Even
// runs claude, codex and opencode side by side, so this answers "which agent is
// best for this codebase". All local; nothing leaves the machine.

const RESULT_STYLE: Record<string, string> = {
  merged: "bg-success/15 text-success",
  committed: "bg-primary/10 text-primary",
  clean: "bg-muted text-muted-foreground",
  discarded: "bg-muted text-muted-foreground",
  timeout: "bg-warning/15 text-warning",
  error: "bg-destructive/15 text-destructive",
  unknown: "bg-muted text-muted-foreground/70",
};

function ago(ms: number, now: number): string {
  if (!ms) return "";
  const s = Math.floor((now - ms) / 1000);
  if (s < 60) return "now";
  const m = Math.floor(s / 60);
  if (m < 60) return `${m}m`;
  const h = Math.floor(m / 60);
  if (h < 24) return `${h}h`;
  return `${Math.floor(h / 24)}d`;
}

function diffLabel(ins: number, del: number, files: number): string {
  if (!files && !ins && !del) return "no changes";
  return `+${ins} -${del} · ${files} file${files === 1 ? "" : "s"}`;
}

function ScoreboardBody({ folder }: { folder?: string }) {
  const [records, setRecords] = useState<RunOutcome[]>([]);
  const [scope, setScope] = useState<"folder" | "all">(folder ? "folder" : "all");
  const [now, setNow] = useState(() => Date.now());

  const reload = useCallback(() => {
    setNow(Date.now());
    scoreboardRuns().then(setRecords).catch(() => {});
  }, []);
  useEffect(() => {
    reload();
    const t = window.setInterval(reload, 30000);
    return () => window.clearInterval(t);
  }, [reload]);

  const scopeFolder = scope === "folder" ? folder : undefined;
  const stats = aggregate(records, scopeFolder);
  const best = bestAgent(stats);
  const recent = (scopeFolder ? records.filter((r) => r.folder === scopeFolder) : records).slice(
    0,
    30,
  );

  return (
    <div className="flex min-h-0 flex-1 flex-col gap-3">
      {/* scope + refresh */}
      <div className="flex items-center gap-2">
        {folder && (
          <div className="flex rounded-md border-[length:var(--border-width)] border-border p-0.5 text-[11px]">
            {(
              [
                ["folder", "This folder"],
                ["all", "All folders"],
              ] as const
            ).map(([s, label]) => (
              <button
                key={s}
                onClick={() => setScope(s)}
                className={cn(
                  "rounded px-2 py-0.5 font-medium transition-colors",
                  scope === s
                    ? "bg-primary text-primary-foreground"
                    : "text-muted-foreground hover:text-foreground",
                )}
              >
                {label}
              </button>
            ))}
          </div>
        )}
        <button
          onClick={reload}
          className="ml-auto shrink-0 rounded-md border-[length:var(--border-width)] border-border px-2.5 py-1 text-[11px] font-medium text-muted-foreground hover:bg-accent"
        >
          Refresh
        </button>
      </div>

      {stats.length === 0 ? (
        <p className="rounded-md border-[length:var(--border-width)] border-border px-3 py-8 text-center text-[12px] text-muted-foreground/70">
          No finished agent runs {scopeFolder ? "in this folder" : "recorded"} yet. Launch agents
          and their outcomes land here.
        </p>
      ) : (
        <div className="flex min-h-0 flex-1 flex-col gap-3 overflow-y-auto">
          {best && (
            <div className="flex items-center gap-2 rounded-md bg-primary/5 px-3 py-2 text-[12px] leading-snug">
              <Icon icon={Icons.star} size={14} className="shrink-0 text-primary" />
              <span className="min-w-0 text-foreground/85">
                <span className="font-medium">{agentLabel(best.agentId)}</span> leads{" "}
                {scopeFolder ? "in this folder" : "overall"}: {fmtRate(best.successRate)} of runs
                kept across {best.scored} runs.
              </span>
            </div>
          )}

          {/* per-agent aggregates */}
          <div className="rounded-md border-[length:var(--border-width)] border-border">
            <div className="grid grid-cols-[1fr_auto_auto_auto_auto] gap-x-4 border-b-[length:var(--border-width)] border-border px-3 py-1.5 text-[11px] text-muted-foreground/70">
              <span>Agent</span>
              <span className="text-right">Runs</span>
              <span className="text-right">Kept</span>
              <span className="text-right">Median</span>
              <span className="text-right">Diff</span>
            </div>
            {stats.map((s) => (
              <div
                key={s.agentId}
                className="grid grid-cols-[1fr_auto_auto_auto_auto] items-center gap-x-4 px-3 py-1.5 text-[12px] hover:bg-accent/30"
              >
                <span className="flex min-w-0 items-center gap-1.5 font-medium text-foreground/90">
                  <AgentLogo id={s.agentId} size={14} />
                  <span className="truncate">{agentLabel(s.agentId)}</span>
                </span>
                <span className="text-right tabular-nums text-muted-foreground">{s.runs}</span>
                <span
                  className={cn(
                    "text-right tabular-nums",
                    s.successRate != null && s.successRate >= 0.5
                      ? "text-success"
                      : "text-muted-foreground",
                  )}
                >
                  {fmtRate(s.successRate)}
                </span>
                <span className="text-right tabular-nums text-muted-foreground">
                  {fmtDuration(s.medianDurationMs)}
                </span>
                <span className="text-right tabular-nums text-muted-foreground/80">
                  +{s.insertions} -{s.deletions}
                </span>
              </div>
            ))}
          </div>

          {/* recent runs */}
          {recent.length > 0 && (
            <div>
              <p className="pb-1 text-[11px] text-muted-foreground/70">
                Recent runs
              </p>
              <div className="rounded-md border-[length:var(--border-width)] border-border">
                {recent.map((r) => (
                  <div
                    key={r.run_id}
                    className="flex items-center gap-2 border-b-[length:var(--border-width)] border-border/40 px-3 py-1.5 last:border-b-0 hover:bg-accent/30"
                  >
                    <span
                      className={cn(
                        "shrink-0 rounded px-1.5 py-0.5 text-[10px] font-medium",
                        RESULT_STYLE[r.result] ?? RESULT_STYLE.unknown,
                      )}
                    >
                      {r.result}
                    </span>
                    <span className="min-w-0 flex-1 truncate text-[12px] text-foreground/85">
                      {r.task || r.run_id}
                    </span>
                    <span
                      className="hidden shrink-0 text-[10px] text-muted-foreground/60 sm:inline"
                      title={diffLabel(r.insertions, r.deletions, r.files)}
                    >
                      {diffLabel(r.insertions, r.deletions, r.files)}
                    </span>
                    <span className="w-16 shrink-0 truncate text-right text-[10px] text-muted-foreground/80">
                      {agentLabel(r.agent_id)}
                    </span>
                    <span className="w-8 shrink-0 text-right text-[10px] text-muted-foreground/60">
                      {ago(r.ended_at, now)}
                    </span>
                  </div>
                ))}
              </div>
            </div>
          )}
        </div>
      )}

      <p className="text-[10.5px] text-muted-foreground/60">
        Outcomes are classified locally from the audit ledger and recorder timelines. Nothing leaves
        this machine.
      </p>
    </div>
  );
}

export function ScoreboardDialog({
  open,
  onOpenChange,
  folder,
}: {
  open: boolean;
  onOpenChange: (open: boolean) => void;
  folder?: string;
}) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="flex h-[80vh] max-h-[720px] flex-col gap-3 sm:max-w-2xl">
        <DialogHeader>
          <DialogTitle className="flex items-center gap-2">
            <Icon icon={Icons.star} size={16} className="text-muted-foreground" />
            Scoreboard
          </DialogTitle>
          <DialogDescription>
            Which agent is best for your codebase, from real run outcomes.
          </DialogDescription>
        </DialogHeader>
        {open && <ScoreboardBody folder={folder} />}
      </DialogContent>
    </Dialog>
  );
}
