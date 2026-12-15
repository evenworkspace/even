import { useEffect, useRef, useState } from "react";
import { CollapsibleSection } from "@/components/CollapsibleSection";
import { Icon, Icons } from "@/components/icons";
import { iconForFile, colorForFile } from "@/lib/fileIcons";
import { cn } from "@/lib/utils";
import { basename } from "@/lib/paths";
import {
  useGitStatus,
  gitStage,
  gitUnstage,
  gitCommit,
  gitPush,
  gitLog,
  gitBranches,
  type GitFile,
  type Commit,
  type Branch,
} from "@/lib/git";
import { useIntegrations } from "@/lib/integrations";
import { surfacesFor } from "@/integrations/surfaces";
import { plainError } from "@/lib/plainError";
import { GithubOffer } from "@/components/GithubOffer";

// Source-control panel for the selected folder: branch + unpushed/behind, staged
// vs unstaged changes (stage/unstage), commit, push, and the unpushed commits.
export function GitPanel({ cwd, onOpenFile }: { cwd?: string; onOpenFile: (path: string) => void }) {
  const { status, refresh } = useGitStatus(cwd);
  const { items: integrations } = useIntegrations();
  const [msg, setMsg] = useState("");
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState("");
  const [unpushed, setUnpushed] = useState<Commit[] | null>(null);
  const [history, setHistory] = useState<Commit[] | null>(null);
  const [branchOpen, setBranchOpen] = useState(false);
  const [branches, setBranches] = useState<Branch[] | null>(null);
  const branchRef = useRef<HTMLDivElement>(null);
  // Brief flash of the pending files when source control is opened from the git
  // chip (even:focus-changes → even:highlight-changes), and auto-reveal the
  // unpushed-commits list when there are commits to push. A ref keeps the
  // once-registered listener pointed at the latest status.
  const [highlight, setHighlight] = useState(false);
  const stRef = useRef(status);
  stRef.current = status;
  useEffect(() => {
    const on = () => {
      setHighlight(true);
      window.setTimeout(() => setHighlight(false), 1700);
      const s = stRef.current;
      if (s?.is_repo && (s.ahead ?? 0) > 0) {
        gitLog(s.root, true)
          .then(setUnpushed)
          .catch(() => setUnpushed([]));
      }
    };
    window.addEventListener("even:highlight-changes", on);
    return () => window.removeEventListener("even:highlight-changes", on);
  }, []);

  // Close the branch dropdown on an outside click.
  useEffect(() => {
    if (!branchOpen) return;
    const onDown = (e: MouseEvent) => {
      if (branchRef.current && !branchRef.current.contains(e.target as Node)) setBranchOpen(false);
    };
    document.addEventListener("mousedown", onDown);
    return () => document.removeEventListener("mousedown", onDown);
  }, [branchOpen]);

  if (!status?.is_repo) return null;
  const root = status.root;
  const staged = status.files.filter((f) => f.staged);
  const unstaged = status.files.filter((f) => !f.staged);
  // Native surfaces contributed by enabled integrations (e.g. GitHub CI/PR).
  const enabledIds = new Set(integrations.filter((i) => i.enabled).map((i) => i.id));
  const panelSurfaces = surfacesFor("git-panel", enabledIds);

  const act = async (p: Promise<unknown>) => {
    setBusy(true);
    setErr("");
    try {
      await p;
      refresh();
    } catch (e) {
      setErr(plainError(e));
    } finally {
      setBusy(false);
    }
  };
  const commit = async () => {
    if (!msg.trim()) return;
    await act(gitCommit(root, msg.trim()));
    setMsg("");
  };
  const toggleUnpushed = async () => {
    if (unpushed) return setUnpushed(null);
    try {
      setUnpushed(await gitLog(root, true));
    } catch {
      setUnpushed([]);
    }
  };
  const toggleHistory = async () => {
    if (history) return setHistory(null);
    try {
      setHistory(await gitLog(root, false));
    } catch {
      setHistory([]);
    }
  };
  const toggleBranches = async () => {
    if (branchOpen) {
      setBranchOpen(false);
      return;
    }
    setBranchOpen(true);
    setBranches(null);
    try {
      setBranches(await gitBranches(root));
    } catch {
      setBranches([]);
    }
  };
  const switchBranch = (name: string) => {
    setBranchOpen(false);
    // Never a checkout here: every terminal of the project shares this working
    // tree, so `git checkout` switched all of them at once. App moves the
    // focused terminal to the branch's own worktree instead (or opens a new pane
    // there when the focused one is in another project); see switchTabBranch.
    window.dispatchEvent(new CustomEvent("even:tab-branch", { detail: { branch: name, repo: root } }));
  };

  const row = (f: GitFile) => {
    const c = f.status.trim()[0] || "?";
    const badge = c === "?" ? "U" : c;
    const color =
      c === "?" || c === "A" ? "text-success" : c === "D" ? "text-destructive" : "text-warning";
    return (
      <div
        key={(f.staged ? "s:" : "u:") + f.path}
        className={cn(
          "group/gf flex items-center gap-2 rounded px-3 py-0.5 text-[11px] hover:bg-accent/50",
          // One-shot amber flash that fades, so the pending rows don't look
          // permanently "selected" when there are many (e.g. a big untracked dir).
          highlight && "even-flash"
        )}
      >
        <span className={cn("w-3 shrink-0 text-center font-mono", color)}>{badge}</span>
        <Icon icon={iconForFile(f.path)} size={12} className={cn("shrink-0", colorForFile(f.path))} />
        <button
          onClick={() => onOpenFile(`${root}/${f.path}`)}
          title={f.path}
          className="min-w-0 flex-1 truncate text-left text-foreground/85"
        >
          {basename(f.path)}
        </button>
        <button
          onClick={() => act(f.staged ? gitUnstage(root, f.path) : gitStage(root, f.path))}
          disabled={busy}
          title={f.staged ? "Unstage" : "Stage"}
          className="shrink-0 rounded px-1 font-mono text-muted-foreground opacity-0 hover:bg-accent hover:text-foreground group-hover/gf:opacity-100"
        >
          {f.staged ? "−" : "+"}
        </button>
      </div>
    );
  };

  return (
    <CollapsibleSection
      icon={Icons.fileCode}
      tint="changes"
      label="Changes"
      count={status.files.length}
    >
      {panelSurfaces.length > 0 && (
        <div className="px-3 pt-1.5">
          {panelSurfaces.map((s) => (
            <s.Component key={s.id} repoCwd={root} />
          ))}
        </div>
      )}
      {integrations.length > 0 && !enabledIds.has("github") && <GithubOffer root={root} />}
      <div className="flex items-center gap-2 px-3 py-1 text-[10px] text-muted-foreground">
        <div ref={branchRef} className="relative shrink-0">
          <button
            onClick={() => void toggleBranches()}
            disabled={busy}
            title="Switch branch"
            className="flex max-w-[150px] items-center gap-1 rounded px-1 font-mono text-foreground/70 hover:bg-accent disabled:opacity-50"
          >
            <span className="truncate">{status.branch || "—"}</span>
            <Icon icon={Icons.chevron} size={10} className="shrink-0 rotate-90 opacity-60" />
          </button>
          {branchOpen && (
            <div className="absolute left-0 top-full z-20 mt-1 max-h-56 w-52 overflow-auto rounded-md border border-border bg-popover py-1 shadow-xl">
              {branches === null ? (
                <div className="px-2 py-1 text-[10px] text-muted-foreground">Loading…</div>
              ) : branches.length === 0 ? (
                <div className="px-2 py-1 text-[10px] text-muted-foreground">No local branches.</div>
              ) : (
                branches.map((b) => (
                  <button
                    key={b.name}
                    onClick={() => {
                      if (!b.current) switchBranch(b.name);
                    }}
                    disabled={b.current || busy}
                    title={b.current ? "Current branch" : `Switch the focused terminal to ${b.name}`}
                    className={cn(
                      "flex w-full items-center gap-1.5 px-2 py-1 text-left text-[11px] hover:bg-accent disabled:hover:bg-transparent",
                      b.current ? "text-foreground" : "text-foreground/75"
                    )}
                  >
                    <Icon
                      icon={Icons.check}
                      size={11}
                      className={cn("shrink-0", b.current ? "text-primary" : "opacity-0")}
                    />
                    <span className="truncate font-mono">{b.name}</span>
                  </button>
                ))
              )}
            </div>
          )}
        </div>
        {status.behind > 0 && <span title="behind upstream">↓{status.behind}</span>}
        <button
          onClick={toggleUnpushed}
          disabled={status.ahead === 0}
          className="rounded px-1 hover:bg-accent disabled:opacity-50 disabled:hover:bg-transparent"
          title="Show unpushed commits"
        >
          ↑{status.ahead}
        </button>
        <button onClick={toggleHistory} className="rounded px-1 hover:bg-accent" title="Recent commits">
          Log
        </button>
        <button
          onClick={() => act(gitPush(root))}
          disabled={busy || status.ahead === 0}
          className="ml-auto rounded bg-primary/15 px-1.5 py-0.5 text-foreground hover:bg-primary/25 disabled:opacity-40"
        >
          Push
        </button>
      </div>

      {unpushed && (
        <div className="px-3 pb-1">
          {unpushed.length === 0 ? (
            <p className="text-[10px] text-muted-foreground">No unpushed commits.</p>
          ) : (
            unpushed.map((c) => (
              <div key={c.hash} className="truncate text-[10px] text-foreground/60" title={c.subject}>
                • {c.subject}
              </div>
            ))
          )}
        </div>
      )}

      {history && (
        <div className="border-t border-border/50 px-3 py-1">
          <div className="pb-0.5 text-[11px] text-muted-foreground">Recent commits</div>
          {history.length === 0 ? (
            <p className="text-[10px] text-muted-foreground">No commits.</p>
          ) : (
            history.map((c) => (
              <div key={c.hash} className="truncate text-[10px] text-foreground/60" title={c.subject}>
                <span className="font-mono text-foreground/40">{c.hash}</span> {c.subject}
              </div>
            ))
          )}
        </div>
      )}

      {status.files.length === 0 && (
        <p className="px-3 py-1 text-[11px] text-muted-foreground">
          {status.ahead > 0
            ? `Working tree clean, ${status.ahead} unpushed commit${status.ahead > 1 ? "s" : ""}.`
            : "Working tree clean, no uncommitted changes."}
        </p>
      )}

      {staged.length > 0 && (
        <div className="px-3 pt-1 text-[11px] text-muted-foreground">
          Staged ({staged.length})
        </div>
      )}
      {staged.map(row)}

      {unstaged.length > 0 && (
        <div className="px-3 pt-1 text-[11px] text-muted-foreground">
          Changes ({unstaged.length})
        </div>
      )}
      {unstaged.map(row)}

      {staged.length > 0 && (
        <div className="flex flex-col gap-1 px-3 py-1.5">
          <input
            value={msg}
            onChange={(e) => setMsg(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") void commit();
            }}
            placeholder="Commit message"
            className="h-6 rounded border border-border bg-background px-2 text-[11px] text-foreground/90 outline-none"
          />
          <button
            onClick={() => void commit()}
            disabled={busy || !msg.trim()}
            className="flex items-center justify-center gap-1.5 rounded bg-primary/15 px-2 py-1 text-[11px] text-foreground hover:bg-primary/25 disabled:opacity-40"
          >
            <Icon icon={Icons.check} size={12} /> Commit {staged.length} file{staged.length > 1 ? "s" : ""}
          </button>
        </div>
      )}

      {err && <p className="px-3 py-1 text-[10px] text-destructive">{err}</p>}
    </CollapsibleSection>
  );
}
