import { useCallback, useEffect, useState } from "react";
import { Icon, Icons } from "@/components/icons";
import { Button } from "@/components/ui/button";
import { useEscape, useOverlay } from "@/lib/overlay";
import { ConfirmDialog } from "@/components/ConfirmDialog";
import {
  listWorktrees,
  removeWorktree,
  deleteBranch,
  pruneWorktrees,
  type WorktreeInfo,
} from "@/lib/git";
import { plainError } from "@/lib/plainError";
import { AgentLogo } from "@/components/AgentLogo";
import type { AgentRunDto } from "@/lib/agentRuns";

// The worktree manager: lists every git worktree for the active repo and lets
// you go back to one (Open → a new terminal pane in that worktree) or remove
// one (Delete, with an option to also drop its branch). The main worktree is
// listed for context but can't be deleted. Closing a worktree pane no longer
// deletes anything — removal is explicit, here.
export function WorktreeManager({
  cwd,
  onOpen,
  runs,
  onReplay,
  onContinue,
  onDiscard,
  onClose,
}: {
  /** A path inside the repo whose worktrees we list (the active pane's cwd). */
  cwd: string;
  /** Open a worktree path in a fresh terminal pane (NOT flagged for deletion). */
  onOpen: (path: string) => void;
  /** Agents Even started in copies of their own; the ones that ended show here. */
  runs: AgentRunDto[];
  onReplay: (run: AgentRunDto) => void;
  onContinue: (runId: string) => void;
  onDiscard: (runId: string) => Promise<void>;
  onClose: () => void;
}) {
  useOverlay(true);
  useEscape(onClose);
  const [list, setList] = useState<WorktreeInfo[] | null>(null);
  const [error, setError] = useState("");
  const [confirm, setConfirm] = useState<WorktreeInfo | null>(null);

  const [drop, setDrop] = useState<AgentRunDto | null>(null);
  const paths = new Set(list?.map((w) => w.path));
  const ended = runs
    .filter((r) => r.status === "ended" && (r.cwd === cwd || r.repo_cwd === cwd || (r.worktree && paths.has(r.worktree))))
    .sort((a, b) => b.started_at - a.started_at);

  const refresh = useCallback(() => {
    if (!cwd) {
      setList([]);
      setError("No folder selected.");
      return;
    }
    listWorktrees(cwd)
      .then((w) => {
        setList(w);
        setError("");
      })
      .catch((e) => {
        setList([]);
        setError(plainError(e));
      });
  }, [cwd]);
  useEffect(refresh, [refresh]);

  const open = (w: WorktreeInfo) => {
    onOpen(w.path);
    onClose();
  };

  const del = async (w: WorktreeInfo, checked: boolean[]) => {
    await removeWorktree(w.path).catch(() => {});
    // Optionally drop the branch too. Runs from `cwd` (the main / another
    // worktree), never from the one just removed.
    if (checked[0] && w.branch) {
      await deleteBranch(cwd, w.branch).catch(() => {});
    }
    refresh();
  };

  const prune = async () => {
    await pruneWorktrees(cwd).catch(() => {});
    refresh();
  };

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 backdrop-blur-sm"
      onMouseDown={onClose}
    >
      <div
        className="flex max-h-[80vh] w-[560px] flex-col overflow-hidden rounded-xl border border-border bg-popover shadow-2xl"
        onMouseDown={(e) => e.stopPropagation()}
      >
        <div className="flex items-center gap-2 border-b border-border px-3 py-2.5">
          <Icon icon={Icons.splitWorktree} size={15} className="text-muted-foreground" />
          <span className="text-sm font-medium text-foreground">Worktrees</span>
          <button
            onClick={onClose}
            className="ml-auto rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground"
          >
            <Icon icon={Icons.close} size={14} />
          </button>
        </div>

        <div className="min-h-0 flex-1 overflow-auto p-2">
          {error && (
            <div className="rounded-md border border-border bg-muted/40 px-3 py-2 text-[12px] text-muted-foreground">
              {error}
            </div>
          )}
          {!error && list && list.length === 0 && (
            <div className="px-3 py-6 text-center text-[12px] text-muted-foreground">
              No worktrees.
            </div>
          )}
          {!error && list === null && (
            <div className="px-3 py-6 text-center text-[12px] text-muted-foreground">Loading…</div>
          )}
          {list?.map((w) => (
            <div
              key={w.path}
              className={
                "group/wt flex items-center gap-3 rounded-lg border px-3 py-2 " +
                (w.is_current
                  ? "border-primary/50 bg-primary/5"
                  : "border-transparent hover:bg-accent/60")
              }
            >
              <div className="min-w-0 flex-1">
                <div className="flex items-center gap-2">
                  <span className="truncate text-[13px] font-medium text-foreground">
                    {w.branch || "(detached)"}
                  </span>
                  <span className="shrink-0 font-mono text-[10px] text-muted-foreground">
                    {w.head}
                  </span>
                  {w.is_main && (
                    <span className="shrink-0 rounded bg-muted px-1.5 py-0.5 text-[9px] font-medium text-muted-foreground">
                      main
                    </span>
                  )}
                  {w.is_current && (
                    <span className="shrink-0 rounded bg-primary/15 px-1.5 py-0.5 text-[9px] font-medium text-primary">
                      current
                    </span>
                  )}
                </div>
                <div className="truncate font-mono text-[11px] text-muted-foreground">{w.path}</div>
              </div>
              <Button variant="ghost" size="sm" className="shrink-0" onClick={() => open(w)}>
                <Icon icon={Icons.folderOpen} size={13} className="mr-1" />
                Open
              </Button>
              <button
                title={w.is_main ? "The main worktree can't be removed" : "Delete worktree"}
                disabled={w.is_main}
                onClick={() => setConfirm(w)}
                className="shrink-0 rounded p-1.5 text-muted-foreground hover:bg-accent hover:text-destructive disabled:cursor-not-allowed disabled:opacity-25 disabled:hover:bg-transparent disabled:hover:text-muted-foreground"
              >
                <Icon icon={Icons.trash} size={14} />
              </button>
            </div>
          ))}
          {ended.length > 0 && <div className="px-3 pb-1 pt-4 text-[11px] text-muted-foreground">Finished helpers</div>}
          {ended.map((r) => (
            <div key={r.run_id} className="flex items-center gap-2 rounded-lg px-3 py-1.5 hover:bg-accent/60">
              <AgentLogo id={r.agent_id} size={14} className="shrink-0" />
              <div className="min-w-0 flex-1">
                <div className="truncate text-[12.5px] text-foreground" title={r.task}>{r.task || r.identity}</div>
                {r.branch && <div className="truncate font-mono text-[10.5px] text-muted-foreground">{r.branch}</div>}
              </div>
              <Button variant="ghost" size="sm" onClick={() => (onReplay(r), onClose())}>Replay</Button>
              <Button variant="ghost" size="sm" onClick={() => (onContinue(r.run_id), onClose())}>Continue</Button>
              <button
                title="Delete its work"
                aria-label={`Delete the work of ${r.identity}`}
                onClick={() => setDrop(r)}
                className="shrink-0 rounded p-1.5 text-muted-foreground hover:bg-accent hover:text-destructive"
              >
                <Icon icon={Icons.trash} size={14} />
              </button>
            </div>
          ))}
        </div>

        <div className="flex items-center justify-between gap-2 border-t border-border px-3 py-2.5">
          <span className="text-[11px] text-muted-foreground">
            Closing a worktree pane keeps the worktree — delete it here.
          </span>
          <Button variant="ghost" size="sm" onClick={prune}>
            Prune
          </Button>
        </div>
      </div>

      {drop && (
        <ConfirmDialog
          title="Delete this helper's work"
          message={
            drop.worktree
              ? `This deletes its copy of the project and its branch${drop.branch ? ` ${drop.branch}` : ""}. Anything not merged is lost.`
              : "This removes it from the list, with its recording. The files it changed stay."
          }
          confirmLabel="Delete"
          onConfirm={() => void onDiscard(drop.run_id).then(refresh, (e) => setError(plainError(e)))}
          onClose={() => setDrop(null)}
        />
      )}
      {confirm && (
        <ConfirmDialog
          title="Delete worktree"
          message={`Remove the worktree at ${confirm.path}? Uncommitted changes there are lost.`}
          confirmLabel="Delete"
          checkboxes={
            confirm.branch
              ? [{ label: `Also delete branch ${confirm.branch}`, defaultChecked: false }]
              : undefined
          }
          onConfirm={(checked) => void del(confirm, checked)}
          onClose={() => setConfirm(null)}
        />
      )}
    </div>
  );
}
