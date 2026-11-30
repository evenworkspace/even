import { useState } from "react";
import { Icon, Icons } from "@/components/icons";
import { cn } from "@/lib/utils";
import { openInEvenBrowser } from "@/lib/openInBrowser";
import { focusChangesPanel } from "@/lib/focusChanges";
import {
  ciDisplay,
  deployTone,
  isCiActive,
  relTime,
  statusDisplay,
  stepTone,
  useGithubStatus,
  TONE_DOT,
  TONE_TEXT,
  type Tone,
} from "@/integrations/github/useGithubStatus";

// Leading icon for a run/step: a spinning loader while active, a check when it
// passed, an x when it failed, a muted dot while still pending.
function StateIcon({ tone, size = 12 }: { tone: Tone; size?: number }) {
  if (tone === "run")
    return <Icon icon={Icons.reload} size={size} className="shrink-0 animate-spin text-amber-400" />;
  if (tone === "ok") return <Icon icon={Icons.check} size={size} className="shrink-0 text-primary" />;
  if (tone === "bad") return <Icon icon={Icons.close} size={size} className="shrink-0 text-destructive" />;
  return <Icon icon={Icons.dot} size={size} className="shrink-0 text-muted-foreground/40" />;
}

// GitHub native surface: the CI/PR tracker for the selected repo's current
// branch. Renders nothing when GitHub isn't enabled or there's no GitHub remote.
export function GithubCiSurface({ repoCwd }: { repoCwd?: string }) {
  const st = useGithubStatus(repoCwd);
  const [expanded, setExpanded] = useState(false);
  const [runsOpen, setRunsOpen] = useState(false);
  if (!st || !st.available) return null;

  const ci = st.ci ?? null;
  const pr = st.pr ?? null;
  const ahead = st.ahead ?? 0;
  const behind = st.behind ?? 0;
  const dirty = st.dirty ?? 0;
  const hasGit = ahead > 0 || behind > 0 || dirty > 0;
  const dep = st.cd?.deployment ?? null;
  const rel = st.cd?.release ?? null;
  const hasCd = !!(dep || rel);

  // Local-git summary ("committed, not pushed" + uncommitted), shown above CI.
  const gitParts: string[] = [];
  if (ahead > 0) gitParts.push(`${ahead} to push`);
  if (behind > 0) gitParts.push(`${behind} behind`);
  if (dirty > 0) gitParts.push(`${dirty} uncommitted`);
  const gitLine = hasGit && st.repo && (
    <button
      onClick={() => focusChangesPanel()}
      title="Open source control (changed files)"
      className="flex w-full items-center gap-2 text-left text-[11px] text-muted-foreground hover:text-foreground"
    >
      <span className="h-2 w-2 shrink-0 rounded-full bg-amber-400/80" />
      <span className="min-w-0 flex-1 truncate font-mono text-[10.5px]">{gitParts.join(" · ")}</span>
    </button>
  );

  // Connected to GitHub for this repo, but nothing to show — quiet "no runs" row.
  if (!ci && !pr && !hasGit && !hasCd) {
    return (
      <div className="mb-2 flex items-center gap-2 rounded-md border border-border bg-background/40 px-2.5 py-1.5 text-[11px] text-muted-foreground">
        <span className="h-2 w-2 shrink-0 rounded-full bg-muted-foreground/40" />
        <span className="min-w-0 flex-1 truncate">
          GitHub · no CI runs or PR for {st.branch || "this branch"}
        </span>
        {st.repo && (
          <button
            onClick={() => openInEvenBrowser(`https://github.com/${st.repo}/actions`)}
            className="shrink-0 hover:text-foreground"
            title="Open Actions in Even's browser"
          >
            Actions
          </button>
        )}
      </div>
    );
  }

  const d = ci ? ciDisplay(ci) : null;
  const running = isCiActive(ci);
  const total = ci?.steps_total ?? 0;
  const done = ci?.steps_done ?? 0;
  const steps = ci?.steps ?? [];
  const runs = st.runs ?? [];
  const multiJob = new Set(steps.map((s) => s.job).filter(Boolean)).size > 1;
  // Show the step list only while the run is active; once finished it collapses,
  // and clicking the run header expands it for review.
  const showSteps = steps.length > 0 && (running || expanded);

  return (
    <div className="mb-2 rounded-md border border-border bg-background/40 px-2.5 py-1.5">
      {gitLine}

      {ci && d && (
        <div className={cn(hasGit && "mt-1 border-t border-border/50 pt-1")}>
          {/* run header — toggles the step list; the icon opens the run */}
          <div className="flex w-full items-center gap-2">
            <button
              onClick={() => steps.length > 0 && !running && setExpanded((v) => !v)}
              title={steps.length > 0 && !running ? "Show steps" : undefined}
              className="flex min-w-0 flex-1 items-center gap-2 text-left"
            >
              {running ? (
                <StateIcon tone="run" />
              ) : (
                <span className={cn("h-2 w-2 shrink-0 rounded-full", TONE_DOT[d.tone])} />
              )}
              <span className="min-w-0 flex-1 truncate text-[11.5px] text-foreground/85">{ci.name || "CI"}</span>
              {running && total > 0 && (
                <span className="shrink-0 font-mono text-[10px] text-muted-foreground">
                  {done}/{total}
                </span>
              )}
              <span className={cn("shrink-0 font-mono text-[10px] font-medium", TONE_TEXT[d.tone])}>{d.label}</span>
              {steps.length > 0 && !running && (
                <Icon
                  icon={Icons.chevron}
                  size={12}
                  className={cn("shrink-0 text-muted-foreground transition-transform", expanded && "rotate-90")}
                />
              )}
            </button>
            {ci.html_url && (
              <button
                onClick={() => openInEvenBrowser(ci.html_url!)}
                title="Open the run in Even's browser"
                className="shrink-0 text-muted-foreground hover:text-foreground"
              >
                <Icon icon={Icons.openExternal} size={12} />
              </button>
            )}
          </div>

          {showSteps && (
            <div className="mt-1.5 max-h-56 space-y-0.5 overflow-y-auto border-t border-border/50 pt-1.5">
              {steps.map((s, i) => {
                const tone = stepTone(s);
                return (
                  <div
                    key={`${s.job ?? ""}-${s.number ?? i}`}
                    className="flex items-center gap-1.5 text-[11px] leading-tight"
                  >
                    <StateIcon tone={tone} size={11} />
                    {multiJob && s.job && (
                      <span className="shrink-0 truncate font-mono text-[9px] text-muted-foreground/60">
                        {s.job}
                      </span>
                    )}
                    <span
                      className={cn(
                        "min-w-0 flex-1 truncate",
                        tone === "run"
                          ? "text-foreground/90"
                          : tone === "muted"
                            ? "text-muted-foreground/60"
                            : "text-muted-foreground"
                      )}
                    >
                      {s.name || "step"}
                    </span>
                  </div>
                );
              })}
            </div>
          )}
        </div>
      )}

      {/* Recent Actions runs for this branch — collapsed by default */}
      {runs.length > 0 && (
        <div className={cn((ci || hasGit) && "mt-1 border-t border-border/50 pt-1")}>
          <button
            onClick={() => setRunsOpen((v) => !v)}
            className="flex w-full items-center gap-1.5 text-left text-[10px] font-medium uppercase tracking-wide text-muted-foreground hover:text-foreground"
          >
            <Icon
              icon={Icons.chevron}
              size={11}
              className={cn("shrink-0 transition-transform", runsOpen && "rotate-90")}
            />
            Recent runs · {runs.length}
          </button>
          {runsOpen && (
            <div className="mt-0.5 max-h-48 space-y-0.5 overflow-y-auto">
              {runs.map((r) => {
                const rd = statusDisplay(r.status, r.conclusion);
                const active = r.status === "in_progress" || r.status === "queued";
                return (
                  <button
                    key={r.id ?? r.html_url}
                    onClick={() => r.html_url && openInEvenBrowser(r.html_url)}
                    title={`${r.name || "run"} · ${rd.label}${r.event ? ` · ${r.event}` : ""}`}
                    className="flex w-full items-center gap-2 py-0.5 text-left"
                  >
                    <span
                      className={cn(
                        "h-2 w-2 shrink-0 rounded-full",
                        TONE_DOT[rd.tone],
                        active && "animate-pulse"
                      )}
                    />
                    <span className="max-w-[80px] shrink-0 truncate text-[10px] font-medium text-foreground/70">
                      {r.name || "run"}
                    </span>
                    <span className="min-w-0 flex-1 truncate text-[11px] text-muted-foreground">
                      {r.title}
                    </span>
                    <span className="shrink-0 text-[9px] text-muted-foreground/70">
                      {relTime(r.created_at)}
                    </span>
                  </button>
                );
              })}
            </div>
          )}
        </div>
      )}

      {/* CD — latest deployment (environment + status) and latest release */}
      {dep && (
        <button
          onClick={() =>
            openInEvenBrowser(dep.target_url || `https://github.com/${st.repo}/deployments`)
          }
          title="Open the deployment"
          className={cn(
            "flex w-full items-center gap-2 text-left",
            (ci || hasGit || runs.length > 0) && "mt-1 border-t border-border/50 pt-1"
          )}
        >
          <span
            className={cn(
              "h-2 w-2 shrink-0 rounded-full",
              TONE_DOT[deployTone(dep.state)],
              deployTone(dep.state) === "run" && "animate-pulse"
            )}
          />
          <span className="min-w-0 flex-1 truncate text-[11px] text-foreground/80">
            {dep.environment || "deployment"}
            {dep.state ? ` · ${dep.state.replace(/_/g, " ")}` : ""}
          </span>
          <span className="shrink-0 text-[10px] text-muted-foreground">{relTime(dep.created_at)}</span>
        </button>
      )}
      {rel && (
        <button
          onClick={() => rel.html_url && openInEvenBrowser(rel.html_url)}
          title="Open the release"
          className={cn(
            "flex w-full items-center gap-2 text-left",
            (ci || hasGit || dep || runs.length > 0) && "mt-1 border-t border-border/50 pt-1"
          )}
        >
          <Icon icon={Icons.download} size={11} className="shrink-0 text-muted-foreground" />
          <span className="min-w-0 flex-1 truncate text-[11px] text-foreground/80">
            {rel.tag || rel.name || "release"}
            {rel.prerelease ? " · pre" : ""}
          </span>
          <span className="shrink-0 text-[10px] text-muted-foreground">{relTime(rel.published_at)}</span>
        </button>
      )}

      {pr && pr.number && (
        <button
          onClick={() => pr.html_url && openInEvenBrowser(pr.html_url)}
          title="Open the pull request in Even's browser"
          className={cn(
            "flex w-full items-center gap-1.5 text-left",
            (ci || hasGit || hasCd || runs.length > 0) && "mt-1 border-t border-border/50 pt-1"
          )}
        >
          <span className="shrink-0 font-mono text-[10px] text-muted-foreground">#{pr.number}</span>
          <span className="min-w-0 flex-1 truncate text-[11px] text-muted-foreground">{pr.title}</span>
          {pr.draft && (
            <span className="shrink-0 rounded-full border border-border px-1 text-[9px] text-muted-foreground">
              draft
            </span>
          )}
        </button>
      )}
    </div>
  );
}
