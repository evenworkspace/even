import { useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Icon, Icons } from "@/components/icons";
import { AppPane } from "@/components/AppPane";
import type { AppItem } from "@/lib/apps";

// A full column hosting one app, so an app that drives the browser can sit
// beside the browser column (both visible at once). The column participates in
// the region order, so it can be shifted like the others.
export function AppColumn({
  app,
  zoom,
  onClose,
}: {
  app: AppItem;
  zoom: number;
  onClose: () => void;
}) {
  // Reload the app to its configured URL (recovers a webview left stranded on an
  // auth redirect, and is a plain refresh otherwise).
  const reload = () =>
    void invoke("nbrowser_navigate", { label: `app-${app.id}`, url: app.url }).catch(() => {});

  // Mute/unmute the app's audio natively (WKWebView-level, like browser tabs).
  const [muted, setMuted] = useState(false);
  const toggleMute = () => {
    const next = !muted;
    setMuted(next);
    void invoke("nbrowser_mute", { label: `app-${app.id}`, muted: next }).catch(() => {});
  };

  return (
    <div className="flex h-full flex-col bg-card">
      <div className="flex h-8 shrink-0 items-center gap-2 border-b border-border px-3">
        <Icon icon={Icons.apps} size={13} className="text-primary" />
        <span className="min-w-0 flex-1 truncate text-[11px] text-foreground/80">{app.name}</span>
        <button
          onClick={reload}
          title="Reload app"
          className="rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground"
        >
          <Icon icon={Icons.reload} size={13} />
        </button>
        <button
          onClick={toggleMute}
          title={muted ? "Unmute app" : "Mute app"}
          className={
            "rounded p-1 hover:bg-accent hover:text-foreground " +
            (muted ? "text-primary" : "text-muted-foreground")
          }
        >
          <Icon icon={muted ? Icons.mute : Icons.volume} size={13} />
        </button>
        <button
          onClick={onClose}
          title="Close app column"
          className="rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground"
        >
          <Icon icon={Icons.close} size={13} />
        </button>
      </div>
      <div className="min-h-0 flex-1">
        <AppPane key={app.id} app={app} appZoom={zoom} visible={true} />
      </div>
    </div>
  );
}
