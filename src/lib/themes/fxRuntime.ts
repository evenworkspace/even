// When ambient effects may run. One place decides, so every layer pauses and
// resumes together.
//
// Effects stop when: the user turned them off, the OS asks for reduced motion,
// the window is hidden, the Even window has been in the background for a while, or the
// machine is on battery and low (when the platform tells us; WebKit does not
// expose the Battery API, in which case this signal is simply absent).

import { onWindowFocusChange, windowFocused } from "../windowFocus";
import { loadFxEnabled, onFxPreferenceChange, type ResolvedEffect, type ResolvedModeFx } from "./fx";

export interface FxSignals {
  enabled: boolean; // the "Theme effects" setting
  reducedMotion: boolean;
  hidden: boolean;
  idleUnfocused: boolean; // unfocused for longer than BLUR_PAUSE_MS
  lowBattery: boolean;
}

export const BLUR_PAUSE_MS = 60_000;

// What a mode actually renders given the signals. Gradients are pure CSS and
// never pass through here. Motion keeps its layer (it is a gradient too) and
// only stops animating; the particle effect is dropped entirely when it may not
// move, so it costs nothing.
export function effectiveFx(mode: ResolvedModeFx, s: Pick<FxSignals, "enabled" | "reducedMotion">): {
  motion: ResolvedModeFx["motion"];
  effect: ResolvedEffect | null;
} {
  return {
    motion: mode.motion,
    effect: s.enabled && !s.reducedMotion ? mode.effect : null,
  };
}

// Whether the running layers should advance right now.
export function shouldAnimate(s: FxSignals): boolean {
  return s.enabled && !s.reducedMotion && !s.hidden && !s.idleUnfocused && !s.lowBattery;
}

type Listener = (s: FxSignals) => void;

let state: FxSignals | null = null;
const listeners = new Set<Listener>();
let teardown: (() => void) | null = null;

function emit(patch: Partial<FxSignals>) {
  if (!state) return;
  const next = { ...state, ...patch };
  if (Object.keys(patch).every((k) => next[k as keyof FxSignals] === state![k as keyof FxSignals])) return;
  state = next;
  if (typeof document !== "undefined") {
    if (shouldAnimate(next)) document.documentElement.removeAttribute("data-theme-fx-paused");
    else document.documentElement.setAttribute("data-theme-fx-paused", "");
  }
  for (const l of listeners) l(next);
}

// Start watching the signals. Only while at least one layer subscribes, so a
// theme without effects installs no listeners at all.
function start() {
  const mq = window.matchMedia?.("(prefers-reduced-motion: reduce)");
  state = {
    enabled: loadFxEnabled(),
    reducedMotion: !!mq?.matches,
    hidden: document.visibilityState === "hidden",
    idleUnfocused: false,
    lowBattery: false,
  };
  if (!shouldAnimate(state)) document.documentElement.setAttribute("data-theme-fx-paused", "");
  let blurTimer: ReturnType<typeof setTimeout> | null = null;
  const onMq = () => emit({ reducedMotion: !!mq?.matches });
  const onVis = () => emit({ hidden: document.visibilityState === "hidden" });
  // The NATIVE window's key state, not DOM focus: clicking into the browser
  // pane or an app webview blurs this document while Even is still in front.
  const onFocusChange = (focused: boolean) => {
    if (blurTimer) clearTimeout(blurTimer);
    blurTimer = null;
    if (focused) emit({ idleUnfocused: false });
    else blurTimer = setTimeout(() => emit({ idleUnfocused: true }), BLUR_PAUSE_MS);
  };
  mq?.addEventListener?.("change", onMq);
  document.addEventListener("visibilitychange", onVis);
  const offFocus = onWindowFocusChange(onFocusChange);
  const offPref = onFxPreferenceChange((enabled) => emit({ enabled }));
  if (!windowFocused()) onFocusChange(false);

  // Battery saver, where the platform exposes it.
  let battery: { level: number; charging: boolean; addEventListener: (t: string, f: () => void) => void; removeEventListener: (t: string, f: () => void) => void } | null = null;
  const onBattery = () => battery && emit({ lowBattery: !battery.charging && battery.level <= 0.2 });
  const nav = navigator as Navigator & { getBattery?: () => Promise<typeof battery> };
  nav.getBattery?.()
    .then((b) => {
      battery = b;
      if (!b || !state) return;
      onBattery();
      b.addEventListener("levelchange", onBattery);
      b.addEventListener("chargingchange", onBattery);
    })
    .catch(() => {});

  teardown = () => {
    mq?.removeEventListener?.("change", onMq);
    document.removeEventListener("visibilitychange", onVis);
    offFocus();
    offPref();
    if (blurTimer) clearTimeout(blurTimer);
    battery?.removeEventListener("levelchange", onBattery);
    battery?.removeEventListener("chargingchange", onBattery);
    document.documentElement.removeAttribute("data-theme-fx-paused");
    state = null;
  };
}

export function subscribeFxSignals(l: Listener): () => void {
  if (!state) start();
  listeners.add(l);
  l(state!);
  return () => {
    listeners.delete(l);
    if (!listeners.size) {
      teardown?.();
      teardown = null;
    }
  };
}

// The signals right now, without subscribing (for first render).
export function currentFxSignals(): Pick<FxSignals, "enabled" | "reducedMotion"> {
  if (state) return state;
  return {
    enabled: loadFxEnabled(),
    reducedMotion: typeof window !== "undefined" && !!window.matchMedia?.("(prefers-reduced-motion: reduce)").matches,
  };
}

// ── shared frame loop ────────────────────────────────────────────────────────
// Every canvas layer registers a tick; one requestAnimationFrame loop drives
// them all, capped at FX fps, and stops when nothing is registered or when the
// signals say pause.
type Tick = (dt: number) => void;
const ticks = new Set<Tick>();
let raf = 0;
let last = 0;
let paused = false;

function loop(now: number) {
  raf = 0;
  if (paused || !ticks.size) return;
  const minGap = 1000 / 30 - 2;
  if (!last) last = now;
  const gap = now - last;
  if (gap >= minGap) {
    // A long gap (tab came back) should not teleport every particle.
    const dt = Math.min(gap, 100) / 1000;
    last = now;
    for (const t of ticks) t(dt);
  }
  raf = requestAnimationFrame(loop);
}

function kick() {
  if (!raf && !paused && ticks.size) {
    last = 0;
    raf = requestAnimationFrame(loop);
  }
}

export function addTick(t: Tick): () => void {
  ticks.add(t);
  kick();
  return () => {
    ticks.delete(t);
    if (!ticks.size && raf) {
      cancelAnimationFrame(raf);
      raf = 0;
    }
  };
}

export function setLoopPaused(p: boolean): void {
  paused = p;
  if (p && raf) {
    cancelAnimationFrame(raf);
    raf = 0;
  }
  kick();
}
