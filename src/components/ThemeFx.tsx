import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { getActiveTheme, onThemeChange as onThemeIdChange } from "@/lib/themes/engine";
import { resolveFx, type ResolvedEffect, type ResolvedMotion } from "@/lib/themes/fx";
import {
  addTick,
  currentFxSignals,
  effectiveFx,
  setLoopPaused,
  shouldAnimate,
  subscribeFxSignals,
  type FxSignals,
} from "@/lib/themes/fxRuntime";
import { createField } from "@/lib/themes/particles";
import { onThemeChange as onModeChange } from "@/lib/theme";
import type { EffectSurface, Theme } from "@/lib/themes/types";

// Ambient theme layers: the motion background and the particle / texture
// effect. Each one is portaled into the surface it decorates as an absolutely
// positioned, pointer-events-none layer at z-index -1 inside that surface's
// stacking context, so it paints over the surface's own colour and UNDER all of
// its content. Nothing here can cover text, terminals (opaque xterm canvas) or
// the browser pane (a native webview above the DOM).
//
// Gradients are plain CSS from the engine and never come through here. When the
// active theme has no motion and no effect, ThemeFxRoot renders nothing and
// installs no listeners.

const isDark = () => document.documentElement.classList.contains("dark");

function useActiveTheme(): { theme: Theme; dark: boolean } {
  const [s, set] = useState(() => ({ theme: getActiveTheme(), dark: isDark() }));
  useEffect(() => {
    const refresh = () => set({ theme: getActiveTheme(), dark: isDark() });
    const a = onThemeIdChange(refresh);
    const b = onModeChange(refresh);
    return () => {
      a();
      b();
    };
  }, []);
  return s;
}

// Make `el` a containing block and stacking context so a z-index -1 child stays
// above its background. Inline styles only, restored on unmount; React does not
// manage these properties on any host we attach to.
function claimHost(el: HTMLElement): () => void {
  const prev = { isolation: el.style.isolation, position: el.style.position };
  el.style.isolation = "isolate";
  if (getComputedStyle(el).position === "static") el.style.position = "relative";
  return () => {
    el.style.isolation = prev.isolation;
    el.style.position = prev.position;
  };
}

function findHosts(assistant: boolean, covers: EffectSurface[], motion: boolean): { surface: EffectSurface; el: HTMLElement }[] {
  const q = (sel: string) => document.querySelector<HTMLElement>(sel);
  const out: { surface: EffectSurface; el: HTMLElement }[] = [];
  // The assistant view covers the whole window, so the workspace hosts under it
  // would only burn frames.
  const app = assistant ? q('[data-chat-drop="assistant"]') : q('[data-fx-host="app"]');
  if (app && (motion || covers.includes("app"))) out.push({ surface: "app", el: app });
  if (!assistant) {
    for (const s of ["titlebar", "sidebar"] as const) {
      const el = covers.includes(s) ? q(`[data-fx-surface="${s}"]`) : null;
      if (el) out.push({ surface: s, el });
    }
  }
  return out;
}

export function ThemeFxRoot({ assistant, layoutKey }: { assistant: boolean; layoutKey?: string }) {
  const { theme, dark } = useActiveTheme();
  const [signals, setSignals] = useState<Pick<FxSignals, "enabled" | "reducedMotion">>(currentFxSignals);
  const mode = resolveFx(theme)[dark ? "dark" : "light"];
  const { motion, effect } = effectiveFx(mode, signals);
  const active = !!(motion || effect);
  // The particle effect may be allowed but parked (hidden window, battery).
  const [running, setRunning] = useState(true);

  useEffect(() => {
    // Watch the signals only while there is something that could move.
    if (!mode.motion && !mode.effect) return;
    return subscribeFxSignals((s) => {
      setSignals((p) => (p.enabled === s.enabled && p.reducedMotion === s.reducedMotion ? p : { enabled: s.enabled, reducedMotion: s.reducedMotion }));
      const go = shouldAnimate(s);
      setRunning(go);
      setLoopPaused(!go);
    });
  }, [mode.motion, mode.effect]);

  const [hosts, setHosts] = useState<{ surface: EffectSurface; el: HTMLElement }[]>([]);
  const coversKey = effect?.covers.join(",") ?? "";
  useLayoutEffect(() => {
    if (!active) {
      setHosts([]);
      return;
    }
    const covers = (effect?.covers ?? []) as EffectSurface[];
    const scan = () => {
      const next = findHosts(assistant, covers, !!motion);
      setHosts((prev) =>
        prev.length === next.length && prev.every((h, i) => h.el === next[i].el && h.surface === next[i].surface) ? prev : next,
      );
    };
    scan();
    // Hosts can remount (view switches, panels toggling); re-check cheaply.
    const id = window.setInterval(scan, 1500);
    return () => window.clearInterval(id);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [active, assistant, layoutKey, coversKey, !!motion]);

  if (!active) return null;
  return (
    <>
      {hosts.map(({ surface, el }) =>
        createPortal(
          <FxLayer
            key={`${theme.id}-${dark}-${surface}`}
            host={el}
            motion={surface === "app" ? motion : null}
            effect={effect && effect.covers.includes(surface) ? effect : null}
            running={running}
          />,
          el,
          `fx-${surface}`,
        ),
      )}
    </>
  );
}

function FxLayer({
  host,
  motion,
  effect,
  running,
}: {
  host: HTMLElement;
  motion: ResolvedMotion | null;
  effect: ResolvedEffect | null;
  running: boolean;
}) {
  useLayoutEffect(() => claimHost(host), [host]);
  if (!motion && !effect) return null;
  return (
    <div
      aria-hidden
      data-even-fx-layer=""
      className="pointer-events-none absolute inset-0 overflow-hidden"
      style={{ zIndex: -1, borderRadius: "inherit" }}
    >
      {motion && <div className="even-fx-motion" />}
      {effect && (effect.name === "scanlines" || effect.name === "grain") ? (
        <TextureLayer effect={effect} running={running} />
      ) : effect ? (
        <ParticleCanvas effect={effect} host={host} />
      ) : null}
    </div>
  );
}

function ParticleCanvas({ effect, host }: { effect: ResolvedEffect; host: HTMLElement }) {
  const ref = useRef<HTMLCanvasElement>(null);
  useEffect(() => {
    const canvas = ref.current;
    const ctx = canvas?.getContext("2d");
    if (!canvas || !ctx) return;
    const dpr = Math.min(window.devicePixelRatio || 1, 1.5);
    let w = host.clientWidth;
    let h = host.clientHeight;
    const field = createField(effect, w, h);
    if (!field) return;
    const size = () => {
      w = host.clientWidth;
      h = host.clientHeight;
      canvas.width = Math.max(1, Math.round(w * dpr));
      canvas.height = Math.max(1, Math.round(h * dpr));
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
      field.resize(w, h);
    };
    size();
    const ro = new ResizeObserver(size);
    ro.observe(host);
    const off = addTick((dt) => {
      field.step(dt);
      field.draw(ctx);
    });
    return () => {
      off();
      ro.disconnect();
    };
  }, [effect, host]);
  return <canvas ref={ref} className="absolute inset-0 h-full w-full" />;
}

// A small grain tile, generated once per colour. The data URL is made here from
// the theme's colour; themes cannot supply images.
const grainTiles = new Map<string, string>();
function grainTile(color: string): string {
  const hit = grainTiles.get(color);
  if (hit) return hit;
  const c = document.createElement("canvas");
  c.width = c.height = 128;
  const g = c.getContext("2d");
  if (!g) return "";
  g.fillStyle = color;
  for (let i = 0; i < 128 * 128 * 0.35; i++) {
    g.globalAlpha = Math.random();
    g.fillRect(Math.floor(Math.random() * 128), Math.floor(Math.random() * 128), 1, 1);
  }
  const url = c.toDataURL("image/png");
  grainTiles.set(color, url);
  return url;
}

function TextureLayer({ effect, running }: { effect: ResolvedEffect; running: boolean }) {
  const moving = useRef<HTMLDivElement>(null);
  const anim = useRef<Animation | null>(null);
  const color = effect.colors[0];
  const slow = effect.speed === "very-slow" ? 2 : effect.speed === "medium" ? 0.6 : 1;

  useEffect(() => {
    const el = moving.current;
    if (!el || typeof el.animate !== "function") return;
    anim.current =
      effect.name === "scanlines"
        ? el.animate([{ transform: "translateY(-40%)" }, { transform: "translateY(140%)" }], {
            duration: 14000 * slow,
            iterations: Infinity,
            easing: "linear",
          })
        : el.animate(
            [
              { transform: "translate3d(0,0,0)" },
              { transform: "translate3d(-37px,23px,0)" },
              { transform: "translate3d(19px,-41px,0)" },
              { transform: "translate3d(-11px,-7px,0)" },
            ],
            { duration: 800 * slow, iterations: Infinity, easing: "steps(4, end)" },
          );
    return () => anim.current?.cancel();
  }, [effect.name, slow]);

  useEffect(() => {
    if (!anim.current) return;
    if (running) anim.current.play();
    else anim.current.pause();
  }, [running]);

  if (effect.name === "scanlines") {
    return (
      <>
        <div
          className="absolute inset-0"
          style={{
            opacity: effect.opacity,
            backgroundImage: `repeating-linear-gradient(to bottom, ${color} 0 1px, transparent 1px 3px)`,
          }}
        />
        {/* A soft neon band that sweeps down very slowly. */}
        <div
          ref={moving}
          className="absolute inset-x-0 top-0 h-1/3"
          style={{
            opacity: effect.opacity * 0.6,
            backgroundImage: `linear-gradient(to bottom, transparent, ${color}, transparent)`,
            willChange: "transform",
          }}
        />
      </>
    );
  }
  return (
    <div
      ref={moving}
      className="absolute"
      style={{
        inset: -64,
        opacity: effect.opacity,
        backgroundImage: `url(${grainTile(color)})`,
        backgroundSize: "128px 128px",
        willChange: "transform",
      }}
    />
  );
}
