// Shared spotlight geometry for the guided tour and the assistant's guide.
//
// What gets highlighted must be the thing the step talks about: a sidebar
// section means the whole section (header and its contents, when it fits on
// screen), not just its label row. The cut-out hugs the target with padding
// and a corner radius scaled to its size, stays inside the window, and is
// drawn as a dim (one huge box-shadow) plus a separate brand-colored ring, so
// the ring is never swallowed by the dim's own box-shadow.

import type { CSSProperties } from "react";

export type SpotRect = { top: number; left: number; width: number; height: number };

const EDGE = 4; // keep the ring this far inside the window

/** The element a `data-tour` key should highlight. */
export function spotlightTarget(key: string): HTMLElement | null {
  const el = document.querySelector<HTMLElement>(`[data-tour="${CSS.escape(key)}"]`);
  if (!el) return null;
  if (key.startsWith("section-")) {
    const section = el.closest<HTMLElement>("[data-tour-section]") ?? el.parentElement;
    if (section) {
      const b = section.getBoundingClientRect();
      // The whole section when it is a reasonable size; a long, open list
      // would make the spotlight the size of the sidebar, so fall back to the
      // header row there.
      if (b.height > 0 && b.height <= window.innerHeight * 0.55) return section;
    }
  }
  return el;
}

export function measureSpot(key: string): SpotRect | null {
  const el = spotlightTarget(key);
  if (!el) return null;
  const b = el.getBoundingClientRect();
  if (b.width === 0 && b.height === 0) return null;
  return { top: b.top, left: b.left, width: b.width, height: b.height };
}

/** Padded, clamped cut-out box + radius for a target rect. */
export function spotBox(r: SpotRect): { box: SpotRect; radius: number } {
  const small = r.width < 56 && r.height < 56;
  const pad = small ? 4 : 6;
  const vw = window.innerWidth;
  const vh = window.innerHeight;
  const left = Math.max(EDGE, r.left - pad);
  const top = Math.max(EDGE, r.top - pad);
  const right = Math.min(vw - EDGE, r.left + r.width + pad);
  const bottom = Math.min(vh - EDGE, r.top + r.height + pad);
  const box = { left, top, width: Math.max(0, right - left), height: Math.max(0, bottom - top) };
  const radius = small ? 10 : Math.min(14, Math.max(8, Math.round(Math.min(box.width, box.height) / 6)));
  return { box, radius };
}

/** Style for the dimming layer with the cut-out. */
export function dimStyle(r: SpotRect): CSSProperties {
  const { box, radius } = spotBox(r);
  return { ...box, borderRadius: radius, boxShadow: "0 0 0 9999px rgba(0, 0, 0, 0.58)" };
}

/** Style for the ring drawn on top of the cut-out edge. */
export function ringStyle(r: SpotRect): CSSProperties {
  const { box, radius } = spotBox(r);
  return {
    ...box,
    borderRadius: radius,
    boxShadow:
      "0 0 0 2px var(--brand), 0 0 0 6px color-mix(in srgb, var(--brand) 22%, transparent), 0 0 24px 4px color-mix(in srgb, var(--brand) 30%, transparent)",
  };
}
