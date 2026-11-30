import { cn } from "@/lib/utils";
import { openInEvenBrowser } from "@/lib/openInBrowser";
import { useIntegrations } from "@/lib/integrations";
import { ciDisplay, isCiActive, useGithubStatus, TONE_DOT, TONE_TEXT } from "@/integrations/github/useGithubStatus";

// A compact CI/PR badge for a launched agent's isolated worktree branch
// (even/agent-N). github_status(worktree) resolves that branch, so this shows the
// agent's own CI + PR. Renders nothing unless GitHub is enabled and the agent has
// a worktree with a pushed branch that has CI/PR.
export function AgentCiBadge({ worktree }: { worktree?: string | null }) {
  const { items } = useIntegrations();
  const enabled = items.some((i) => i.id === "github" && i.enabled);
  const st = useGithubStatus(enabled && worktree ? worktree : undefined);

  const ci = st?.ci ?? null;
  const pr = st?.pr ?? null;
  if (!enabled || !worktree || !st?.available || (!ci && !pr)) return null;

  const d = ci ? ciDisplay(ci) : null;
  const running = isCiActive(ci);
  const url = ci?.html_url || pr?.html_url;
  return (
    <button
      onClick={(e) => {
        e.stopPropagation();
        if (url) openInEvenBrowser(url);
      }}
      title={
        (ci ? `CI ${d?.label}` : "") + (pr?.number ? `${ci ? " · " : ""}PR #${pr.number}` : "") || "GitHub"
      }
      className="flex shrink-0 items-center gap-1 rounded px-1 font-mono text-[9px] hover:bg-accent"
    >
      {d && <span className={cn("h-1.5 w-1.5 rounded-full", TONE_DOT[d.tone], running && "animate-pulse")} />}
      {d && <span className={TONE_TEXT[d.tone]}>{d.label}</span>}
      {pr?.number && <span className="text-muted-foreground">#{pr.number}</span>}
    </button>
  );
}
