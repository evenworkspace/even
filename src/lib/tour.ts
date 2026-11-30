// A lightweight, app-wide guided tour. Each step anchors to a real element via a
// `data-tour="<key>"` attribute; the <Tour/> overlay (mounted once in App)
// spotlights the elements in turn. Mirrors the agentLaunchBus pattern: a tiny
// window-event bus so any component (e.g. the Settings menu, or first-run
// bootstrap) can start or restart the tour without prop drilling.

export type TourPlacement = "top" | "bottom" | "left" | "right" | "center";

export type TourStep = {
  /** Stable key. For anchored steps it must equal the target's `data-tour` value. */
  key: string;
  title: string;
  body: string;
  /** Where to place the tooltip relative to the highlighted element.
   *  "center" (or a missing target) shows a centered card with no spotlight. */
  placement?: TourPlacement;
  /** Run before the step is shown — e.g. open the panel/section the target lives
   *  in so it's on screen. May be async; the overlay awaits it before measuring. */
  before?: () => void | Promise<void>;
};

const SEEN_KEY = "even.tourSeen.v1";

/** Whether the user has already finished or dismissed the tour. */
export const tourSeen = (): boolean => {
  try {
    return localStorage.getItem(SEEN_KEY) === "1";
  } catch {
    return false;
  }
};

export const markTourSeen = (): void => {
  try {
    localStorage.setItem(SEEN_KEY, "1");
  } catch {
    /* private mode / disabled storage — the tour just shows again next launch */
  }
};

const START_EVENT = "even:tour-start";

/** Start (or restart) the tour from anywhere. */
export const startTour = (): void => {
  window.dispatchEvent(new Event(START_EVENT));
};

/** Subscribe to start requests; returns an unsubscribe fn. Used by <Tour/>. */
export const onTourStart = (fn: () => void): (() => void) => {
  window.addEventListener(START_EVENT, fn);
  return () => window.removeEventListener(START_EVENT, fn);
};
