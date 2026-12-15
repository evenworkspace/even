import { useCallback, useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { getCurrentWebviewWindow } from "@tauri-apps/api/webviewWindow";
import { AssistantNotices } from "@/components/AssistantNotices";
import { AssistantView } from "@/components/AssistantView";
import { GateCards } from "@/components/GateCards";
import { ThemeFxRoot } from "@/components/ThemeFx";
import { TooltipProvider } from "@/components/ui/tooltip";
import { askMain, BOUNDS_KEY, closeAssistantWindow, relayWorkspaceEvents, type WindowBounds } from "@/lib/assistantWindow";
import { isForwarded } from "@/lib/mainRequests";
import { IS_MAC, IS_WINDOWS, matchShortcut } from "@/lib/shortcuts";
import { denyShownGate, runAssistantCommand, runOwnCommand } from "@/lib/commands";
import { applyMode, loadMode } from "@/lib/theme";
import { applyActiveTheme } from "@/lib/themes/engine";
import { loadFxEnabled } from "@/lib/themes/fx";
import { ACTIVE_THEME_KEY, CUSTOM_THEMES_KEY, THEME_FX_KEY } from "@/lib/themes/types";

// The assistant in a window of its own, beside the workspace. Everything it
// shows is live from the main window (chatMirror.ts); what it cannot do here
// (open a tab, select a folder) it hands back (assistantWindow.ts).

const ZOOM_KEY = "even.ea.zoom.v1";

function loadZoom(): number {
  try {
    const z = parseFloat(localStorage.getItem(ZOOM_KEY) || localStorage.getItem("termem.zoom.v1") || "");
    return z >= 0.6 && z <= 2 ? z : 1;
  } catch {
    return 1;
  }
}

/** Theme changes are made in the main window; both share its storage. */
function useAppearance() {
  useEffect(() => {
    const onStorage = (e: StorageEvent) => {
      if (e.key === "even.theme.v1") applyMode(loadMode());
      else if (e.key === ACTIVE_THEME_KEY || e.key === CUSTOM_THEMES_KEY) applyActiveTheme();
      else if (e.key === THEME_FX_KEY) {
        applyActiveTheme();
        window.dispatchEvent(new CustomEvent("even:themefx", { detail: { enabled: loadFxEnabled() } }));
      }
    };
    window.addEventListener("storage", onStorage);
    const mq = window.matchMedia("(prefers-color-scheme: dark)");
    const onSystem = () => loadMode() === "system" && applyMode("system");
    mq.addEventListener("change", onSystem);
    return () => {
      window.removeEventListener("storage", onStorage);
      mq.removeEventListener("change", onSystem);
    };
  }, []);
}

/** Remember where the window is, for the next time. */
function useBounds() {
  useEffect(() => {
    const w = getCurrentWebviewWindow();
    let timer: ReturnType<typeof setTimeout> | undefined;
    const save = async () => {
      if ((await w.isFullscreen()) || (await w.isMinimized())) return;
      const s = await w.scaleFactor();
      const p = (await w.outerPosition()).toLogical(s);
      const z = (await w.innerSize()).toLogical(s);
      localStorage.setItem(BOUNDS_KEY, JSON.stringify({ x: p.x, y: p.y, w: z.width, h: z.height } satisfies WindowBounds));
    };
    const later = () => {
      clearTimeout(timer);
      timer = setTimeout(() => void save().catch(() => {}), 400);
    };
    const uns = [w.onMoved(later), w.onResized(later)];
    return () => {
      clearTimeout(timer);
      uns.forEach((u) => void u.then((f) => f()).catch(() => {}));
    };
  }, []);
}

export function AssistantWindow() {
  const [zoom, setZoom] = useState(loadZoom);
  useAppearance();
  useBounds();
  useEffect(relayWorkspaceEvents, []);
  // The launch splash waits for a terminal in the main window; here the
  // conversation is all there is to wait for.
  useEffect(() => document.getElementById("even-splash")?.remove(), []);
  useEffect(() => {
    void getCurrentWebviewWindow().setZoom(zoom).catch(() => {});
    try {
      localStorage.setItem(ZOOM_KEY, String(zoom));
    } catch {
      /* not remembered */
    }
  }, [zoom]);

  const onShortcut = useCallback((id: string) => {
    const step = (d: number) => setZoom((z) => Math.min(2, Math.max(0.6, Number((z + d).toFixed(2)))));
    if (id === "toggle-assistant") askMain({ do: "workspace" });
    else if (id === "detach-assistant") askMain({ do: "attach" });
    // Cmd+W closes a window that has no tabs.
    else if (id === "browser-close-tab" || id === "close-pane") void closeAssistantWindow().catch(() => {});
    else if (id === "zoom-in") step(0.1);
    else if (id === "zoom-out") step(-0.1);
    else if (id === "zoom-reset") setZoom(1);
    else if (id === "gate-deny") denyShownGate();
    else if (runAssistantCommand(id)) return;
    else if (id.startsWith("model:")) runOwnCommand(id);
    else if (isForwarded(id)) askMain({ do: "shortcut", id });
  }, []);
  const ref = useRef(onShortcut);
  ref.current = onShortcut;
  // The native menu (macOS, Windows), or the keys themselves (Linux).
  useEffect(() => {
    const un = listen<string>("even://assistant-menu", (e) => ref.current(e.payload));
    const onKey = (e: KeyboardEvent) => {
      const id = matchShortcut(e);
      if (!id) return;
      e.preventDefault();
      e.stopPropagation();
      ref.current(id);
    };
    const keys = !IS_MAC && !IS_WINDOWS;
    if (keys) window.addEventListener("keydown", onKey, true);
    return () => {
      void un.then((f) => f());
      if (keys) window.removeEventListener("keydown", onKey, true);
    };
  }, []);

  return (
    <TooltipProvider delayDuration={300}>
      <AssistantView zoom={zoom} />
      <ThemeFxRoot assistant />
      <GateCards />
      <AssistantNotices />
    </TooltipProvider>
  );
}
