// Freeze-frame for native webview panes (browser tabs, app webviews). A native
// WKWebView can't be partially covered by DOM, so when a popup overlaps the
// pane the whole webview must hide — which looked like a jarring blank. Instead,
// while a FREEZE popup (dropdown / modal) covers the pane we snapshot the page
// (captured while it's still visible) and show that image, so the pane reads as
// paused. Non-freeze overlays (the high-frequency hover card) skip this.
//
// The pane passes its holder, a visibility ref, a getter for the webview label
// to snapshot, and its own layout(). The hook returns the snapshot, non-null
// only while a popup covers the pane (data URL +
// the holder's CSS size at capture time — render it at THAT size, anchored
// top-left, never stretched: during a pane resize the holder changes shape
// continuously and a stretched image distorts), plus capturePendingRef — which
// the pane's layout() reads to keep the webview shown *during* capture (so the
// snapshot has content) and hide it once the frozen image is in place. It also
// returns recapture(), for the pane to refresh the cached frame when what the
// webview shows changes underneath (e.g. the active tab switches) — a stale
// cached frame is what used to peek out at the pane's edges — and drop(), to
// forget a frame of a page that is no longer showing.

import { useCallback, useEffect, useRef, useState } from "react";
import type { RefObject } from "react";
import { invoke } from "@tauri-apps/api/core";
import { onOverlay, overlayFreezeCovers, overlayHides } from "@/lib/overlay";

export type FreezeSnap = { url: string; w: number; h: number };

export function useFreezeFrame(
  holderRef: RefObject<HTMLElement | null>,
  visibleRef: RefObject<boolean>,
  getLabel: () => string,
  relayout: () => void
) {
  const [snap, setSnap] = useState<FreezeSnap | null>(null);
  // Whether the frozen frame should be on screen. The cached frame is only ever
  // RENDERED while a popup covers the pane (plus a short tail on uncover, so the
  // live webview has painted over it before it goes): a snapshot left rendered
  // behind the live webview showed through as a stale page whenever that
  // webview wasn't up yet, e.g. the previous Space's page lingering after a
  // Space switch until something forced a re-layout.
  const [frozen, setFrozen] = useState(false);
  const coveredRef = useRef(false);
  const unfreezeTimer = useRef<number | undefined>(undefined);
  const capturePendingRef = useRef(false);
  const clearTimer = useRef<number | undefined>(undefined);
  // Keep the latest closures without re-subscribing onOverlay.
  const relayoutRef = useRef(relayout);
  relayoutRef.current = relayout;
  const getLabelRef = useRef(getLabel);
  getLabelRef.current = getLabel;

  // Snapshot the label and remember the holder's CSS size at request time, so
  // the image can render 1:1 later regardless of how the holder has changed.
  const capture = useCallback(
    (onDone?: (ok: boolean) => void) => {
      const r = holderRef.current?.getBoundingClientRect();
      // Nothing to see while something else hides the pane (the Assistant fills
      // the window over it): keep the frame there is.
      if (r && overlayHides(r)) {
        onDone?.(false);
        return;
      }
      const w = r?.width ?? 0;
      const h = r?.height ?? 0;
      void invoke<string>("nbrowser_snapshot", { label: getLabelRef.current() })
        .then((d) => {
          if (d && w > 1 && h > 1) {
            setSnap({ url: d, w, h });
            onDone?.(true);
          } else {
            onDone?.(false);
          }
        })
        .catch(() => onDone?.(false));
    },
    [holderRef]
  );

  // Refresh the cached frame from the live page (no-op while covered — the
  // webview is hidden then, and a snapshot of a hidden view can't render).
  const recapture = useCallback(() => {
    if (!coveredRef.current && visibleRef.current) capture();
  }, [capture, visibleRef]);

  // Forget the cached frame (it shows a page that is no longer the active one).
  // The next cover falls back to a blank hide until a fresh capture lands.
  const drop = useCallback(() => {
    if (!coveredRef.current) setSnap(null);
  }, []);

  useEffect(() => {
    // Pre-warm a snapshot shortly after mount so even the FIRST popup-cover shows
    // a frozen frame instead of a blank, then keep it fresh via re-captures.
    const warm = window.setTimeout(() => {
      if (!coveredRef.current && visibleRef.current) capture();
    }, 1200);
    const off = onOverlay(() => {
      const doLayout = () => relayoutRef.current();
      const r = holderRef.current?.getBoundingClientRect();
      const showable = !!(visibleRef.current && r && r.width > 1 && r.height > 1);
      const freezeCovered = showable && !!r && overlayFreezeCovers(r);

      if (freezeCovered && !coveredRef.current) {
        // Becoming covered: snapshot the page while it's still visible, then swap
        // to the image. We briefly hold the webview shown so the snapshot has
        // content — but NEVER for more than a couple of frames, otherwise a slow
        // snapshot (heavy pages like waveterm.dev) leaves the LIVE page painted on
        // top of the popup for seconds (the popup "appears underneath"). After the
        // cap we hide the webview regardless; the popup is then always on top, and
        // the frozen image still swaps in if/when the snapshot lands.
        coveredRef.current = true;
        window.clearTimeout(clearTimer.current);
        window.clearTimeout(unfreezeTimer.current);
        setFrozen(true);
        // Already hidden by something else (the Assistant fills the window):
        // holding the webview shown for a snapshot would flash the browser over
        // what the user is looking at, just before the popup.
        if (overlayHides(r)) {
          doLayout();
          return;
        }
        capturePendingRef.current = true;
        doLayout();
        const stopHolding = () => {
          if (coveredRef.current && capturePendingRef.current) {
            capturePendingRef.current = false;
            doLayout();
          }
        };
        const safety = window.setTimeout(stopHolding, 40);
        capture((ok) => {
          window.clearTimeout(safety);
          if (coveredRef.current && ok) {
            // Hide the live webview only after the frozen image has painted, so
            // the swap has no blank frame either.
            requestAnimationFrame(() => {
              capturePendingRef.current = false;
              doLayout();
            });
          } else {
            capturePendingRef.current = false; // snapshot failed → fall back to a blank hide
            doLayout();
          }
        });
      } else if (!freezeCovered && coveredRef.current) {
        // Uncovered: show the live webview (it paints over the frozen image). We
        // KEEP the snapshot cached (it sits invisibly behind the live webview) so
        // the NEXT time a popup covers the pane it shows instantly — no dark gap
        // while a fresh snapshot is captured. Then re-capture from the now-live
        // page so that cached frame stays current.
        coveredRef.current = false;
        capturePendingRef.current = false;
        doLayout();
        window.clearTimeout(unfreezeTimer.current);
        unfreezeTimer.current = window.setTimeout(() => {
          if (!coveredRef.current) setFrozen(false);
        }, 150);
        window.clearTimeout(clearTimer.current);
        clearTimer.current = window.setTimeout(() => {
          if (!coveredRef.current && visibleRef.current) capture();
        }, 200);
      } else {
        doLayout();
      }
    });
    return () => {
      window.clearTimeout(warm);
      window.clearTimeout(unfreezeTimer.current);
      off();
    };
  }, [holderRef, visibleRef, capture]);

  return { snap: frozen ? snap : null, capturePendingRef, recapture, drop };
}
