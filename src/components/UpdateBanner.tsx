import { useEffect, useRef, useState } from "react";
import { Icon, Icons } from "@/components/icons";
import { Button } from "@/components/ui/button";
import { notePoints, progressText, useUpdater, versionPair } from "@/lib/updater";
import { openInEvenBrowser } from "@/lib/openInBrowser";
import { onShortcut } from "@/lib/shortcuts";
import { useOverlay } from "@/lib/overlay";

/** Points shown before "Show all". */
const FEW = 3;

// Even's own update, as a small card in the corner. It comes up by itself when
// there is a newer version, and after "Check for updates".
export function UpdateBanner() {
  const u = useUpdater();
  const { status, update, dismiss, recheck } = u;
  const ref = useRef<HTMLDivElement>(null);
  const [all, setAll] = useState(false);

  // App-menu "Check for Updates…" routes through the shortcut bus as this id.
  useEffect(() => onShortcut((id) => id === "check-updates" && void recheck()), [recheck]);
  useEffect(() => setAll(false), [update]);
  // "Up to date" is just an acknowledgement — clear it after a moment.
  useEffect(() => {
    if (status !== "current") return;
    const t = window.setTimeout(dismiss, 5000);
    return () => window.clearTimeout(t);
  }, [status, dismiss]);

  const visible = status !== "idle";
  // The native browser/app webviews paint over the DOM, so register the card's
  // rect — the covered webview steps aside (frozen snapshot) while it shows.
  useOverlay(visible, ref);
  if (!visible) return null;

  const [from, to] = update ? versionPair(update.currentVersion, update.version) : ["", ""];
  const points = status === "available" ? notePoints(update?.body) : [];
  const working = status === "checking" || status === "downloading" || status === "installing";
  const title = {
    checking: "Checking for updates…",
    current: "Even is up to date",
    managed: "Your organisation updates Even",
    available: `Even ${to} is available`,
    downloading: `Downloading Even ${to}`,
    installing: `Installing Even ${to}`,
    "check-failed": "Could not check for updates",
    "install-failed": `Even ${to} was not installed`,
  }[status];
  const sub = {
    checking: "",
    current: u.version && `You have version ${u.version}, the newest one.`,
    managed: "Ask your IT team when you need a newer version.",
    available: `You have ${from}. Even restarts to finish the update.`,
    downloading: progressText(u.progress),
    installing: "Even closes and opens again by itself.",
    "check-failed": u.error,
    "install-failed": `${u.error} You still have ${from}.`,
  }[status];
  const pct = u.progress.total > 0 ? Math.min(100, (u.progress.got / u.progress.total) * 100) : null;

  return (
    <div
      ref={ref}
      role="status"
      data-even-ui="update-card"
      className="fixed bottom-4 right-4 z-50 flex max-h-[min(70vh,480px)] w-[340px] max-w-[calc(100vw-2rem)] flex-col rounded-lg border border-border bg-popover text-popover-foreground shadow-2xl duration-200 animate-in fade-in-0 slide-in-from-bottom-2"
    >
      <div className="flex items-start gap-2 px-4 pt-3.5">
        <div className="min-w-0 flex-1">
          <h2 className="text-[14px] font-semibold leading-snug">{title}</h2>
          {sub && <p className="mt-0.5 text-[12.5px] leading-relaxed tabular-nums text-muted-foreground">{sub}</p>}
        </div>
        {!working && status !== "available" && status !== "install-failed" && (
          <button
            type="button"
            aria-label="Close"
            onClick={dismiss}
            className="-mr-1.5 -mt-0.5 flex size-6 shrink-0 items-center justify-center rounded text-muted-foreground hover:bg-accent hover:text-foreground"
          >
            <Icon icon={Icons.close} size={13} />
          </button>
        )}
      </div>

      {status === "downloading" && (
        <div
          role="progressbar"
          aria-label={title}
          aria-valuemin={0}
          aria-valuemax={100}
          aria-valuenow={pct === null ? undefined : Math.round(pct)}
          className="mx-4 mt-3 h-1.5 overflow-hidden rounded-full bg-muted"
        >
          <div className={pct === null ? "h-full w-full animate-pulse bg-primary/50" : "h-full rounded-full bg-primary transition-[width]"} style={pct === null ? undefined : { width: `${pct}%` }} />
        </div>
      )}

      {points.length > 0 && (
        <div className="mt-3 min-h-0 overflow-y-auto border-t border-border/60 px-4 pt-3">
          <h3 className="text-[12px] font-medium text-foreground">What's new</h3>
          <ul className="mt-1.5 space-y-1.5 text-[12.5px] leading-relaxed text-foreground/85">
            {(all ? points : points.slice(0, FEW)).map((p, i) => (
              <li key={i} className="flex gap-2">
                <span aria-hidden className="mt-[0.6em] size-1 shrink-0 rounded-full bg-muted-foreground" />
                <span className={all ? "min-w-0" : "line-clamp-2 min-w-0"}>{p}</span>
              </li>
            ))}
          </ul>
          <div className="mt-2 flex gap-3 text-[12px]">
            {points.length > FEW && !all && (
              <button type="button" className="text-foreground underline underline-offset-2" onClick={() => setAll(true)}>{`Show all ${points.length}`}</button>
            )}
            <button type="button" className="text-foreground underline underline-offset-2" onClick={() => openInEvenBrowser("https://even.dev/changelog")}>Full changelog</button>
          </div>
        </div>
      )}

      {status === "available" || status === "install-failed" ? (
        <div className="flex justify-end gap-2 px-4 pb-3.5 pt-3.5">
          <Button variant="ghost" size="sm" className="h-7 px-2.5 text-[12.5px]" onClick={dismiss}>Later</Button>
          <Button size="sm" className="h-7 px-2.5 text-[12.5px]" onClick={() => void u.install()}>{status === "available" ? "Update and restart" : "Try again"}</Button>
        </div>
      ) : status === "check-failed" ? (
        <div className="flex justify-end px-4 pb-3.5 pt-3">
          <Button size="sm" variant="secondary" className="h-7 px-2.5 text-[12.5px]" onClick={() => void recheck()}>Try again</Button>
        </div>
      ) : (
        <div className="pb-3.5" />
      )}
    </div>
  );
}
