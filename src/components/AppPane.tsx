import { useEffect, useRef } from "react";
import { invoke } from "@tauri-apps/api/core";
import { overlayCovers } from "@/lib/overlay";
import { useFreezeFrame } from "@/lib/freezeFrame";
import { isSplashGone, onSplashGone } from "@/lib/ready";
import type { AppItem } from "@/lib/apps";
import { windowFocused, onWindowFocus } from "@/lib/windowFocus";

// Renders a single app as a native webview (created with the bridge shim via
// napp_new), positioned over a placeholder like the browser tabs. Reuses the
// nbrowser_* bounds/show/hide/zoom commands (they act on any webview by label).

// Web apps use a larger base font (~16px) than the app UI; scale the page zoom
// down by this factor so apps visually match, same as the browser pane.
const CONTENT_SCALE = 0.8;
const label = (id: string) => `app-${id}`;

export function AppPane({ app, appZoom, visible }: { app: AppItem; appZoom: number; visible: boolean }) {
  const holderRef = useRef<HTMLDivElement>(null);
  const visibleRef = useRef(visible);
  visibleRef.current = visible;
  const appZoomRef = useRef(appZoom);
  appZoomRef.current = appZoom;

  // Freeze-frame: show a snapshot while a popup covers this app, instead of blank.
  const { snap, capturePendingRef } = useFreezeFrame(
    holderRef,
    visibleRef,
    () => label(app.id),
    layout
  );

  // An app's dark/light is NOT forced: it's a webapp, so it follows
  // `prefers-color-scheme` (which tracks the native window theme set in theme.ts)
  // just like any site. We never inject `color-scheme` into it — that darkened
  // apps that have no dark mode. The holder behind the webview is already themed
  // (bg-white dark:bg-[#181818]), so there's no white flash to paint over.
  const applyZoom = () =>
    void invoke("nbrowser_zoom", {
      label: label(app.id),
      factor: appZoomRef.current * CONTENT_SCALE,
    }).catch(() => {});

  function layout() {
    const r = holderRef.current?.getBoundingClientRect();
    const dpr = window.devicePixelRatio || 1;
    const lab = label(app.id);
    // Until the launch splash is fully gone, keep the webview hidden — a native
    // webview shown now would punch a dark cutout through the loading screen.
    if (isSplashGone() && visibleRef.current && r && r.width > 1 && r.height > 1 && (!overlayCovers(r) || capturePendingRef.current)) {
      void invoke("nbrowser_bounds", {
        label: lab,
        x: r.left * dpr,
        y: r.top * dpr,
        w: r.width * dpr,
        h: r.height * dpr,
      }).catch(() => {});
      void invoke("nbrowser_show", { label: lab }).catch(() => {});
    } else {
      void invoke("nbrowser_hide", { label: lab }).catch(() => {});
    }
  }

  // Create (or reattach to) the app webview on mount; hide on unmount so it
  // survives column toggles instead of being destroyed.
  useEffect(() => {
    let alive = true;
    const r = holderRef.current?.getBoundingClientRect();
    const dpr = window.devicePixelRatio || 1;
    const id = app.id;
    // Mark the app shown so its backend poller runs; cleared on hide so a hidden
    // app's poller idles instead of evaling forever.
    void invoke("napp_set_active", { label: label(id), active: true }).catch(() => {});
    void invoke("napp_new", {
      label: label(id),
      url: app.url,
      x: (r?.left ?? 0) * dpr,
      y: (r?.top ?? 80) * dpr,
      w: (r?.width ?? 600) * dpr,
      h: (r?.height ?? 600) * dpr,
    })
      .then(() => {
        // If we already unmounted before the webview existed, hide it now so it
        // doesn't orphan as a visible native layer over the UI.
        if (!alive) {
          void invoke("nbrowser_hide", { label: label(id) }).catch(() => {});
          return;
        }
        applyZoom();
        layout();
      })
      .catch(() => {});
    return () => {
      alive = false;
      void invoke("napp_set_active", { label: label(id), active: false }).catch(() => {});
      void invoke("nbrowser_hide", { label: label(id) }).catch(() => {});
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [app.id, app.url]);

  // Re-assert the page zoom periodically; an internal page load resets it to 1.0
  // (same reason the browser re-applies zoom on its info poll).
  useEffect(() => {
    const iv = window.setInterval(() => {
      if (windowFocused()) applyZoom();
    }, 1200);
    const unFocus = onWindowFocus(applyZoom);
    return () => {
      window.clearInterval(iv);
      unFocus();
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [app.id]);

  useEffect(() => {
    layout();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [visible]);

  // Show the webview the moment the launch splash is fully gone (layout() keeps
  // it hidden until then so it can't cut a dark hole through the splash).
  useEffect(() => {
    return onSplashGone(() => layout());
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    const el = holderRef.current;
    if (!el) return;
    let t: number | undefined;
    const onResize = () => {
      if (t) window.clearTimeout(t);
      t = window.setTimeout(layout, 30);
    };
    const ro = new ResizeObserver(onResize);
    ro.observe(el);
    window.addEventListener("resize", onResize);
    return () => {
      ro.disconnect();
      window.removeEventListener("resize", onResize);
      if (t) window.clearTimeout(t);
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // App font zoom -> native page zoom, then reposition (zoom reflows layout).
  useEffect(() => {
    applyZoom();
    layout();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [appZoom]);

  return (
    <div ref={holderRef} className="relative h-full w-full overflow-hidden bg-white dark:bg-[#181818]">
      {/* Captured size, top-left anchored, clipped by the holder — never
          stretched (a divider drag reshapes the holder continuously). */}
      {snap && (
        <img
          src={snap.url}
          alt=""
          draggable={false}
          style={{ width: snap.w, height: snap.h }}
          className="pointer-events-none absolute left-0 top-0 max-w-none"
        />
      )}
    </div>
  );
}
