import { BrowserPane } from "@/components/BrowserPane";
import { setMaximizedBrowser, useMaximizedBrowser } from "@/lib/browserSplit";
import { cn } from "@/lib/utils";

// A standalone browser column. Used both for the primary in-app browser and for
// the second, movable browser (the split). Each is its own region so the user
// can drop a terminal / code / agent pane between them. The BrowserPane owns its
// own chrome (tab strip + toolbar), so the column has no extra header row; it is
// shown/hidden from the top bar toggle (and Cmd/Ctrl+Alt+2) or the split control.
export function BrowserColumn({
  paneId,
  zoom,
  visible,
}: {
  paneId: string;
  zoom: number;
  visible: boolean;
}) {
  // Maximize state lives in the shared store (not local state) so the OTHER
  // browser pane can hide its native webview while this one is fullscreen.
  const maxed = useMaximizedBrowser();
  const fs = maxed === paneId;
  return (
    <div className="flex h-full flex-col bg-card" data-fx-surface="panel">
      <div className={cn("min-h-0 flex-1", fs && "fixed inset-0 top-11 z-30")}>
        <BrowserPane
          paneId={paneId}
          fullscreen={fs}
          onToggleFullscreen={() => setMaximizedBrowser(fs ? null : paneId)}
          appZoom={zoom}
          visible={visible}
        />
      </div>
    </div>
  );
}
