import { useState } from "react";
import { Button } from "@/components/ui/button";
import { cancelGithub, connectGithub, githubStep, openGithubPage, useGithubSetup } from "@/lib/githubSetup";

/** "Connect GitHub" and, once pressed, the code to type on GitHub's page. */
export function GithubConnect({ onDone, label = "Connect GitHub" }: { onDone: () => void; label?: string }) {
  const s = useGithubSetup();
  const [copied, setCopied] = useState(false);
  if (!s.busy)
    return (
      <div className="flex flex-col items-start gap-1.5">
        <Button size="sm" className="h-7 px-2.5 text-[12px]" data-even-ui="github-connect" onClick={() => void connectGithub().then((ok) => ok && onDone())}>
          {label}
        </Button>
        {s.error && <p role="alert" className="text-[11px] leading-relaxed text-destructive">{s.error}</p>}
      </div>
    );
  return (
    <div className="flex flex-col gap-2" data-even-ui="github-connecting">
      <p aria-live="polite" className="text-[12px] text-muted-foreground">{githubStep(s)}{!s.code && "…"}</p>
      {s.code && (
        <button
          title="Copy the code"
          onClick={() => {
            void navigator.clipboard?.writeText(s.code);
            setCopied(true);
            setTimeout(() => setCopied(false), 1400);
          }}
          className="flex items-center justify-between rounded-md border border-border bg-background px-3 py-2 font-mono text-[15px] text-foreground hover:bg-accent"
        >
          {s.code}
          <span className="font-sans text-[11px] text-muted-foreground">{copied ? "Copied" : "Copy"}</span>
        </button>
      )}
      <div className="flex flex-wrap gap-1.5">
        {s.code && (
          <Button size="sm" className="h-7 px-2.5 text-[12px]" onClick={openGithubPage}>
            Open GitHub
          </Button>
        )}
        <Button size="sm" variant="ghost" className="h-7 px-2.5 text-[12px]" onClick={cancelGithub}>
          Cancel
        </Button>
      </div>
    </div>
  );
}
