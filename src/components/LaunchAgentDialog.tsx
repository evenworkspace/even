import { useEffect, useState } from "react";
import { Icon, Icons } from "@/components/icons";
import { Button } from "@/components/ui/button";
import { useOverlay } from "@/lib/overlay";
import { scoreboardRuns } from "@/lib/scoreboard";
import { aggregate, agentLabel, bestAgent, fmtRate, type AgentStats } from "@/lib/scoreboardCore";
import type { AgentInfo } from "@/lib/agents";

// The scoreboard hint is dismissible once, globally: no nagging.
const HINT_DISMISS_KEY = "even.scoreboard.hintDismissed";

// Launch a coding agent (Claude Code, …) into a pane: pick a detected tool, give
// it a task. Even briefs it with this project's memory + active board claims and
// posts a board claim under the agent's identity (handled in the backend).
export function LaunchAgentDialog({
  agents,
  cwd,
  initialTask,
  onClose,
  onLaunch,
  onOrchestrate,
}: {
  agents: AgentInfo[];
  cwd?: string;
  initialTask?: string;
  onClose: () => void;
  onLaunch: (
    agentId: string,
    task: string,
    isolate: boolean,
    folder?: string,
    opts?: { plan?: boolean }
  ) => void;
  onOrchestrate: (agentId: string, goal: string) => void;
}) {
  const present = agents.filter((a) => a.present);
  const [agentId, setAgentId] = useState(present[0]?.id ?? "claude");
  const [task, setTask] = useState(initialTask ?? "");
  const [isolate, setIsolate] = useState(true);
  // Plan-first: launch in Claude Code's read-only plan mode (propose before
  // editing). Only Claude Code has a native plan mode, so it's Claude-only.
  const [plan, setPlan] = useState(false);
  const planSupported = agentId === "claude";
  // "single" = one agent on a task; "orchestrate" = a lead that decomposes a
  // goal and runs a team of isolated workers itself.
  const [mode, setMode] = useState<"single" | "orchestrate">("single");
  const orchestrate = mode === "orchestrate";

  // Scoreboard hint: which agent has the best record in this folder. Small and
  // dismissible; only shown when there is real history to compare (2+ agents).
  const [hint, setHint] = useState<AgentStats | null>(null);
  const [hintDismissed, setHintDismissed] = useState(() => {
    try {
      return localStorage.getItem(HINT_DISMISS_KEY) === "1";
    } catch {
      return false;
    }
  });
  useEffect(() => {
    if (!cwd || hintDismissed) return;
    let live = true;
    scoreboardRuns()
      .then((recs) => live && setHint(bestAgent(aggregate(recs, cwd))))
      .catch(() => {});
    return () => {
      live = false;
    };
  }, [cwd, hintDismissed]);
  const dismissHint = () => {
    setHintDismissed(true);
    try {
      localStorage.setItem(HINT_DISMISS_KEY, "1");
    } catch {
      /* ignore */
    }
  };
  const showHint =
    !hintDismissed && hint != null && present.some((a) => a.id === hint.agentId);

  useOverlay(true);

  const canLaunch = !!cwd && !!task.trim() && present.length > 0;
  const submit = () => {
    if (!canLaunch) return;
    if (orchestrate) onOrchestrate(agentId, task.trim());
    else onLaunch(agentId, task.trim(), isolate, undefined, { plan: plan && planSupported });
    onClose();
  };

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 backdrop-blur-sm"
      onMouseDown={onClose}
    >
      <div
        className="flex w-[480px] flex-col overflow-hidden rounded-xl border border-border bg-popover shadow-2xl"
        onMouseDown={(e) => e.stopPropagation()}
      >
        <div className="flex items-center gap-2 border-b border-border px-3 py-2.5">
          <span className="text-sm font-medium text-foreground">Launch agent</span>
          <button
            onClick={onClose}
            className="ml-auto rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground"
          >
            <Icon icon={Icons.close} size={14} />
          </button>
        </div>

        <div className="flex flex-col gap-3 p-4">
          <div className="flex rounded-md border border-border p-0.5 text-xs">
            {(
              [
                ["single", "Single agent", "One agent on a task"],
                ["orchestrate", "Orchestrate", "Lead decomposes + runs a team"],
              ] as const
            ).map(([m, label, hint]) => (
              <button
                key={m}
                onClick={() => setMode(m)}
                title={hint}
                className={
                  "flex-1 rounded px-2 py-1 font-medium transition-colors " +
                  (mode === m
                    ? "bg-primary/10 text-foreground"
                    : "text-muted-foreground hover:text-foreground")
                }
              >
                {label}
              </button>
            ))}
          </div>

          <div className="flex flex-col gap-1.5 text-[11px] text-muted-foreground">
            {orchestrate ? "Lead agent" : "Agent"}
            {present.length === 0 ? (
              <span className="text-[11px] text-destructive">
                No coding agents detected on this machine.
              </span>
            ) : (
              <div className="flex flex-wrap gap-1.5">
                {present.map((a) => (
                  <button
                    key={a.id}
                    onClick={() => setAgentId(a.id)}
                    className={
                      "rounded-md border px-2.5 py-1 text-xs font-medium transition-colors " +
                      (a.id === agentId
                        ? "border-primary bg-primary/10 text-foreground"
                        : "border-border text-muted-foreground hover:bg-accent hover:text-accent-foreground")
                    }
                  >
                    {a.label}
                  </button>
                ))}
              </div>
            )}
            {showHint && hint && (
              <div className="flex items-center gap-1.5 rounded-md bg-primary/5 px-2 py-1.5 text-[11px] leading-snug">
                <Icon icon={Icons.star} size={12} className="shrink-0 text-primary" />
                <button
                  onClick={() => setAgentId(hint.agentId)}
                  title={`Use ${agentLabel(hint.agentId)}`}
                  className="min-w-0 flex-1 text-left text-foreground/85 hover:text-foreground"
                >
                  <span className="font-medium">{agentLabel(hint.agentId)}</span> has the best
                  record in this folder: {fmtRate(hint.successRate)} of {hint.scored} runs kept.
                </button>
                <button
                  onClick={dismissHint}
                  title="Dismiss this hint"
                  className="shrink-0 rounded p-0.5 text-muted-foreground hover:bg-accent hover:text-foreground"
                >
                  <Icon icon={Icons.close} size={11} />
                </button>
              </div>
            )}
          </div>

          <label className="flex flex-col gap-1 text-[11px] text-muted-foreground">
            {orchestrate ? "Goal" : "Task"}
            <textarea
              autoFocus
              value={task}
              onChange={(e) => setTask(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter" && (e.metaKey || e.ctrlKey)) submit();
              }}
              placeholder={
                orchestrate
                  ? "A goal to break into subtasks for a team of agents…"
                  : "What should the agent do?"
              }
              rows={4}
              className="resize-none rounded border border-border bg-background px-2 py-1.5 text-sm text-foreground outline-none focus:border-primary"
            />
          </label>

          {!orchestrate && (
            <label className="flex items-start gap-2 text-[11px] leading-relaxed text-muted-foreground">
              <input
                type="checkbox"
                checked={isolate}
                onChange={(e) => setIsolate(e.target.checked)}
                className="mt-0.5 h-3.5 w-3.5 accent-primary"
              />
              <span>
                Isolate in a git worktree — the agent works on its own branch{" "}
                <span className="font-mono text-foreground/80">even/agent-N</span> so it can't touch
                your working tree; you review &amp; merge it. (Ignored if the folder isn't a git repo.)
              </span>
            </label>
          )}

          {!orchestrate && planSupported && (
            <label className="flex items-start gap-2 text-[11px] leading-relaxed text-muted-foreground">
              <input
                type="checkbox"
                checked={plan}
                onChange={(e) => setPlan(e.target.checked)}
                className="mt-0.5 h-3.5 w-3.5 accent-primary"
              />
              <span>
                Plan first — the agent researches and proposes a plan{" "}
                <span className="text-foreground/80">without editing anything</span>, then waits for
                you to approve before it acts. A safe review gate for bigger changes.
              </span>
            </label>
          )}

          <p className="text-[11px] leading-relaxed text-muted-foreground">
            {orchestrate ? (
              <>
                The lead runs in{" "}
                <span className="font-mono text-foreground/80">{cwd ?? "(no folder selected)"}</span>{" "}
                and decomposes the goal into subtasks, spawning an isolated worker agent (its own
                worktree branch) for each, then reviews &amp; merges their work. Watch them all in
                the Sub Agents list.
              </>
            ) : (
              <>
                Runs in a new pane in{" "}
                <span className="font-mono text-foreground/80">{cwd ?? "(no folder selected)"}</span>
                , briefed with this project's memory + active board claims, and posts a claim to the
                board. Launches autonomous (skips permission prompts).
              </>
            )}
          </p>
        </div>

        <div className="flex items-center justify-end gap-2 border-t border-border px-3 py-2.5">
          <Button variant="ghost" size="sm" onClick={onClose}>
            Cancel
          </Button>
          <Button size="sm" onClick={submit} disabled={!canLaunch}>
            {orchestrate ? "Orchestrate" : "Launch"}
          </Button>
        </div>
      </div>
    </div>
  );
}
