import { useEffect, useRef } from "react";
import { Icon, Icons } from "@/components/icons";
import { Button } from "@/components/ui/button";
import { useUpdater } from "@/lib/updater";
import { onShortcut } from "@/lib/shortcuts";
import { useOverlay } from "@/lib/overlay";

function iconClass(status: string): string {
  if (status === "current") return "text-success";
  if (status === "error") return "text-destructive";
  if (status === "checking") return "animate-spin text-primary";
  return "text-primary";
}

// A small bottom-right card. Appears when a newer version is available (auto, on
// launch) and when the user picks "Check for Updates" from the app menu — which
// also surfaces a checking / up-to-date result.
export function UpdateBanner() {
  const { update, status, pct, error, install, dismiss, recheck } = useUpdater();
  const ref = useRef<HTMLDivElement>(null);

  // App-menu "Check for Updates…" routes through the shortcut bus as this id.
  useEffect(() => onShortcut((id) => id === "check-updates" && void recheck()), [recheck]);

  // "Up to date" is just an acknowledgement — clear it after a moment.
  useEffect(() => {
    if (status !== "current") return;
    const t = window.setTimeout(dismiss, 3000);
    return () => window.clearTimeout(t);
  }, [status, dismiss]);

  const visible = status !== "idle";
  // The native browser/app webviews paint over the DOM, so register the card's
  // rect — the covered webview steps aside (frozen snapshot) while it shows.
  useOverlay(visible, ref);
  if (!visible) return null;

  const busy = status === "downloading" || status === "installing";
  const title =
    status === "checking"
      ? "Checking for updates…"
      : status === "current"
        ? "You're up to date"
        : status === "error" && !update
          ? "Update check failed"
          : "Update available";

  return (
    <div
      ref={ref}
      className="fixed bottom-4 right-4 z-50 flex w-[320px] flex-col gap-2 rounded-lg border border-border bg-popover p-3 text-popover-foreground shadow-2xl duration-200 animate-in fade-in-0 slide-in-from-bottom-2"
    >
      <div className="flex items-center gap-2">
        <Icon icon={status === "current" ? Icons.check : Icons.reload} size={15} className={iconClass(status)} />
        <span className="text-sm font-medium">{title}</span>
        {update && (
          <span className="ml-auto font-mono text-[11px] text-muted-foreground">
            {update.currentVersion} → {update.version}
          </span>
        )}
      </div>

      {update?.body && status === "available" && (
        <p className="line-clamp-3 text-[11px] leading-relaxed text-foreground/70">{update.body}</p>
      )}

      {status === "downloading" && (
        <div className="flex flex-col gap-1">
          <div className="h-1.5 w-full overflow-hidden rounded-full bg-muted">
            <div className="h-full rounded-full bg-primary transition-[width]" style={{ width: `${pct}%` }} />
          </div>
          <span className="text-[10px] text-muted-foreground">Downloading… {pct}%</span>
        </div>
      )}
      {status === "installing" && (
        <span className="text-[11px] text-muted-foreground">Installing, the app will restart…</span>
      )}
      {status === "error" && <p className="text-[11px] leading-relaxed text-destructive">{error}</p>}

      {(status === "available" || (status === "error" && update)) && (
        <div className="flex items-center justify-end gap-2 pt-0.5">
          <Button variant="ghost" size="sm" className="h-7 px-2 text-[12px]" onClick={dismiss} disabled={busy}>
            Later
          </Button>
          <Button size="sm" className="h-7 px-2 text-[12px]" onClick={install} disabled={busy}>
            {status === "error" ? "Retry" : "Update now"}
          </Button>
        </div>
      )}
      {(status === "current" || (status === "error" && !update)) && (
        <div className="flex justify-end pt-0.5">
          <Button variant="ghost" size="sm" className="h-7 px-2 text-[12px]" onClick={dismiss}>
            Dismiss
          </Button>
        </div>
      )}
    </div>
  );
}
