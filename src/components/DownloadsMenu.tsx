import { withCombo } from "@/lib/shortcuts";
import { useEffect, useRef, useState } from "react";
import { Icon, Icons } from "@/components/icons";
import { cn } from "@/lib/utils";
import { basename } from "@/lib/paths";
import { useOverlay } from "@/lib/overlay";
import {
  useDownloads,
  activeCount,
  downloadSettings,
  setDownloadAsk,
  chooseDownloadDir,
  revealDownload,
  openDownload,
  clearDownloads,
  cancelDownload,
  downloadSpeed,
  formatBytes,
  type DownloadSettings,
} from "@/lib/downloads";

// Toolbar dropdown for browser downloads: lists recent files (open / reveal in
// Finder), and lets the user pick the download folder + toggle "ask where to save
// each file". A dot on the icon marks an in-progress download.

const statusLabel = (s: string) =>
  s === "active"
    ? "Downloading…"
    : s === "failed"
      ? "Failed"
      : s === "cancelled"
        ? "Cancelled"
        : "Done";

// Show the folder's name (full path on hover) — friendlier than the full path.
const dirName = (p: string) => basename(p);

export function DownloadsMenu() {
  const [open, setOpen] = useState(false);
  const [settings, setSettings] = useState<DownloadSettings | null>(null);
  const menuRef = useRef<HTMLDivElement>(null);
  const downloads = useDownloads();
  const active = activeCount(downloads);

  // Hide only the native webview area this dropdown covers, showing the page's
  // frozen snapshot under it (cached, so it appears instantly — not a dark slab).
  // Opening stays fast because settings are prefetched on mount, not on open.
  useOverlay(open, menuRef);

  // Prefetch settings once on mount (not on every open) so opening is instant —
  // no IPC round-trip / "Saving to …" flash.
  const refreshSettings = () => void downloadSettings().then(setSettings).catch(() => {});
  useEffect(() => {
    refreshSettings();
  }, []);

  return (
    <div className="relative">
      <button
        title={withCombo("Downloads", "browser-downloads")}
        data-even-ui="browser-downloads"
        onClick={() => setOpen((v) => !v)}
        className={cn(
          "relative rounded p-1 hover:bg-accent",
          open ? "text-primary" : "text-muted-foreground hover:text-foreground"
        )}
      >
        <Icon icon={Icons.download} size={15} />
        {active > 0 && (
          <span className="absolute right-0 top-0.5 h-1.5 w-1.5 rounded-full bg-primary" />
        )}
      </button>
      {open && (
        <>
          <div className="fixed inset-0 z-40" onMouseDown={() => setOpen(false)} />
          <div
            ref={menuRef}
            className="absolute right-0 top-full z-50 mt-1 flex max-h-[70vh] w-80 flex-col overflow-hidden rounded border border-border bg-popover shadow-xl"
          >
            <div className="flex items-center justify-between border-b border-border px-3 py-1.5 text-[11px] font-medium text-foreground/90">
              <span>Downloads</span>
              {downloads.length > 0 && (
                <button
                  onClick={() => void clearDownloads()}
                  className="text-[10px] text-muted-foreground hover:text-destructive"
                >
                  Clear
                </button>
              )}
            </div>

            <div className="min-h-0 flex-1 overflow-y-auto py-1">
              {downloads.length === 0 && (
                <div className="px-3 py-2 text-[11px] text-muted-foreground">No downloads yet.</div>
              )}
              {downloads.map((d) => (
                <div
                  key={d.id}
                  className="group/d flex items-center gap-2 px-2.5 py-1 text-[11px] hover:bg-accent"
                >
                  <Icon
                    icon={Icons.download}
                    size={13}
                    className={cn(
                      "shrink-0",
                      d.status === "failed"
                        ? "text-destructive"
                        : d.status === "active"
                          ? "text-primary"
                          : "text-muted-foreground"
                    )}
                  />
                  <button
                    onClick={() => void openDownload(d.path)}
                    title={d.path}
                    className="flex min-w-0 flex-1 flex-col items-start text-left"
                  >
                    <span className="w-full truncate text-foreground/90">{d.name}</span>
                    {d.status === "active" ? (
                      <div className="w-full">
                        <div className="flex w-full items-center justify-between gap-2 text-[10px] text-muted-foreground">
                          <span className="truncate">
                            {formatBytes(d.received)}
                            {d.total ? ` / ${formatBytes(d.total)}` : ""}
                            {downloadSpeed(d.id) > 0 ? ` · ${formatBytes(downloadSpeed(d.id))}/s` : ""}
                          </span>
                          {d.total ? <span className="shrink-0">{Math.floor((d.received / d.total) * 100)}%</span> : null}
                        </div>
                        <div className="mt-0.5 h-1 w-full overflow-hidden rounded-full bg-accent">
                          <div
                            className={cn("h-full bg-primary", d.total ? "transition-[width]" : "w-1/3 animate-pulse")}
                            style={d.total ? { width: `${Math.min(100, (d.received / d.total) * 100)}%` } : undefined}
                          />
                        </div>
                      </div>
                    ) : (
                      <span className="text-[10px] text-muted-foreground">{statusLabel(d.status)}</span>
                    )}
                  </button>
                  {d.status === "active" ? (
                    <button
                      onClick={() => void cancelDownload(d.id)}
                      title="Cancel download"
                      className="shrink-0 rounded p-0.5 text-muted-foreground hover:bg-accent hover:text-destructive"
                    >
                      <Icon icon={Icons.close} size={12} />
                    </button>
                  ) : (
                    <button
                      onClick={() => void revealDownload(d.path)}
                      title="Reveal in Finder"
                      className="shrink-0 rounded p-0.5 text-muted-foreground opacity-0 hover:bg-accent hover:text-foreground group-hover/d:opacity-100"
                    >
                      <Icon icon={Icons.folderOpen} size={12} />
                    </button>
                  )}
                </div>
              ))}
            </div>

            <div className="border-t border-border px-3 py-2 text-[11px]">
              <div className="flex items-center justify-between gap-2">
                <span className="min-w-0 truncate text-muted-foreground" title={settings?.dir}>
                  Saving to {settings ? dirName(settings.dir) : "…"}
                </span>
                <button
                  onClick={() => void chooseDownloadDir().then((p) => p && refreshSettings())}
                  className="shrink-0 text-primary hover:underline"
                >
                  Change…
                </button>
              </div>
              <label className="mt-1.5 flex cursor-pointer items-center gap-2 text-muted-foreground">
                <input
                  type="checkbox"
                  checked={!!settings?.ask}
                  onChange={(e) => void setDownloadAsk(e.target.checked).then(refreshSettings)}
                  className="accent-primary"
                />
                Ask where to save each file
              </label>
            </div>
          </div>
        </>
      )}
    </div>
  );
}
