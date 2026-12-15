import { useState } from "react";
import { Icon, Icons } from "@/components/icons";
import type { ChatMessage } from "@/lib/agentChat";
import type { BgTask } from "@/lib/agentPackages";
import { formatElapsed } from "@/lib/agentChatStore";
import { useTick } from "@/lib/useTick";
import { cn } from "@/lib/utils";

// Background work (Bash run_in_background, background sub-agents, Monitor)
// outlives the turn that started it. While it runs and no reply is streaming,
// the chat says so quietly above the composer; when it ends, a system line
// in the conversation says how it went.

const since = (t: BgTask) => formatElapsed(Math.max(0, Date.now() - t.started_ms));

/** "1 task running in the background · 2m 14s", expandable to the list.
 *  Hidden while a reply streams ("working…" says the agent is busy then).
 *  The assistant has its own bar for this (WorkTray.tsx). */
export function BackgroundTasksIndicator({ tasks, streaming, className }: { tasks: BgTask[]; streaming: boolean; className?: string }) {
  const shown = tasks.length > 0 && !streaming;
  const [open, setOpen] = useState(false);
  useTick(shown);
  if (!shown) return null;
  return (
    <div className={cn("text-xs text-muted-foreground", className)} data-even-ui="agent-bg-tasks">
      <RunningTasks tasks={tasks} open={open} setOpen={setOpen} />
    </div>
  );
}

function RunningTasks({ tasks, open, setOpen }: { tasks: BgTask[]; open: boolean; setOpen: (f: (o: boolean) => boolean) => void }) {
  const oldest = tasks.reduce((a, b) => (b.started_ms < a.started_ms ? b : a));
  const n = tasks.length;
  return (
    <>
      <button
        type="button"
        onClick={() => setOpen((o) => !o)}
        aria-expanded={open}
        title={open ? "Hide background tasks" : "Show background tasks"}
        className="flex max-w-full items-center gap-1.5 rounded-md px-1.5 py-0.5 transition-colors hover:bg-muted hover:text-foreground"
      >
        <span className="relative flex size-2 shrink-0">
          <span className="absolute inline-flex size-full animate-ping rounded-full bg-primary/50" />
          <span className="relative inline-flex size-2 rounded-full bg-primary" />
        </span>
        <span className="truncate">
          {n} task{n === 1 ? "" : "s"} running in the background · {since(oldest)}
        </span>
        <Icon icon={open ? Icons.chevronDown : Icons.chevronRight} size={11} className="shrink-0" />
      </button>
      {open && (
        <ul className="mt-1 space-y-0.5 border-l border-border pl-3 ml-2.5">
          {tasks.map((t) => (
            <li key={t.id} className="flex items-center gap-2">
              <span className="min-w-0 flex-1 truncate text-foreground/80" title={t.description || t.kind}>
                {t.description || kindLabel(t.kind)}
              </span>
              <span className="shrink-0 tabular-nums">{since(t)}</span>
            </li>
          ))}
        </ul>
      )}
    </>
  );
}

function kindLabel(kind: string): string {
  if (kind.includes("bash")) return "Shell command";
  if (kind.includes("agent")) return "Sub-agent";
  return "Task";
}

function noticeIcon(n: NonNullable<ChatMessage["notice"]>) {
  if (n.kind === "memory") return Icons.assistant;
  if (n.kind === "resume") return n.status === "resumed" ? Icons.rotate : Icons.info;
  if (n.kind === "skip") return Icons.routine;
  if (n.kind === "compact") return Icons.minimize;
  return n.status === "finished" ? Icons.check : n.status === "failed" ? Icons.close : Icons.stop;
}

/** The system line for a background task that ended, work picked up after
 *  a restart, or a routine run that was skipped. */
export function TaskNoticeLine({ m, className }: { m: ChatMessage; className?: string }) {
  const n = m.notice;
  if (!n) return null;
  const text = m.parts.map((p) => (p.type === "text" ? p.text : "")).join("");
  const bad = n.kind === "task" && n.status === "failed";
  return (
    <div
      className={cn("flex max-w-full items-center gap-1.5 self-center text-xs text-muted-foreground", className)}
      title={n.summary || undefined}
    >
      <Icon
        icon={noticeIcon(n)}
        size={12}
        className={cn("shrink-0", bad && "text-destructive")}
      />
      {/* The memory tidy line is a sentence worth reading whole. */}
      <span className={n.kind === "memory" ? "text-center" : "truncate"}>{text}</span>
    </div>
  );
}
