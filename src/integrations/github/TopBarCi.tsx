import { Separator } from "@/components/ui/separator";
import { Tooltip, TooltipTrigger, TooltipContent } from "@/components/ui/tooltip";
import { cn } from "@/lib/utils";
import { openInEvenBrowser } from "@/lib/openInBrowser";
import { focusChangesPanel } from "@/lib/focusChanges";
import { useIntegrations } from "@/lib/integrations";
import {
  ciDisplay,
  isCiActive,
  useGithubStatus,
  TONE_DOT,
  TONE_TEXT,
} from "@/integrations/github/useGithubStatus";

// Top-bar GitHub status (anchored at the extreme left, after the brand): a git
// chip — ↑ commits committed-but-not-pushed, ↓ behind, ● uncommitted — and a CI
// pill, so you see both without expanding the Changes panel. Renders nothing
// unless GitHub is enabled, the folder has a GitHub remote, and there's
// something to report.
export function GithubTopBarCi({ repoCwd }: { repoCwd?: string }) {
  const { items } = useIntegrations();
  const enabled = items.some((i) => i.id === "github" && i.enabled);
  const st = useGithubStatus(enabled ? repoCwd : undefined);
  if (!enabled || !st?.available) return null;

  const ci = st.ci ?? null;
  const ahead = st.ahead ?? 0;
  const behind = st.behind ?? 0;
  const dirty = st.dirty ?? 0;
  const hasGit = ahead > 0 || behind > 0 || dirty > 0;
  if (!ci && !hasGit) return null;

  const d = ci ? ciDisplay(ci) : null;
  const running = isCiActive(ci);
  const total = ci?.steps_total ?? 0;
  const done = ci?.steps_done ?? 0;

  return (
    <>
      {hasGit && (
        <Tooltip>
          <TooltipTrigger asChild>
            <button
              onClick={() => focusChangesPanel()}
              className="flex h-7 items-center gap-1.5 rounded px-1.5 font-mono text-[10px] hover:bg-accent"
            >
              {ahead > 0 && <span className="text-foreground/80">↑{ahead}</span>}
              {behind > 0 && <span className="text-muted-foreground">↓{behind}</span>}
              {dirty > 0 && <span className="text-amber-400/90">●{dirty}</span>}
            </button>
          </TooltipTrigger>
          <TooltipContent>
            {ahead > 0 ? `${ahead} commit${ahead === 1 ? "" : "s"} not pushed` : "up to date with remote"}
            {dirty > 0 ? ` · ${dirty} uncommitted change${dirty === 1 ? "" : "s"}` : ""}
            {behind > 0 ? ` · ${behind} behind` : ""}
          </TooltipContent>
        </Tooltip>
      )}
      {ci && d && (
        <Tooltip>
          <TooltipTrigger asChild>
            <button
              onClick={() => ci.html_url && openInEvenBrowser(ci.html_url)}
              className="flex h-7 items-center gap-1.5 rounded px-1.5 hover:bg-accent"
            >
              <span
                className={cn("h-2 w-2 shrink-0 rounded-full", TONE_DOT[d.tone], running && "animate-pulse")}
              />
              <span className="text-[10px] font-semibold tracking-wide text-foreground/70">CI</span>
              {running && total > 0 ? (
                <span className="font-mono text-[10px] text-muted-foreground">
                  {done}/{total}
                </span>
              ) : (
                <span className={cn("text-[10px] font-medium", TONE_TEXT[d.tone])}>{d.label}</span>
              )}
            </button>
          </TooltipTrigger>
          <TooltipContent>
            CI · {st.branch || "branch"} — {d.label}
            {running && total > 0 ? ` (${done}/${total} steps)` : ""}
          </TooltipContent>
        </Tooltip>
      )}
      {/* trailing separator so CI sits as its own group, first among the
          right-side toolbar icons */}
      <Separator orientation="vertical" className="mx-1 h-5" />
    </>
  );
}
