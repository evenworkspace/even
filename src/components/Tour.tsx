import { type CSSProperties, useCallback, useEffect, useRef, useState } from "react";
import { Icon, Icons } from "@/components/icons";
import { Button } from "@/components/ui/button";
import { useOverlay } from "@/lib/overlay";
import { markTourSeen, onTourStart, type TourStep } from "@/lib/tour";

// A first-run guided tour: dims the app and spotlights one real element at a time
// (matched by its `data-tour` key) with a tooltip card. Click anywhere — or Next
// — to advance; Back/arrows/Esc also work. Because Even's browser & app panes are
// native webviews painted over the DOM, the tour holds a full-screen `useOverlay`
// so they freeze behind the dim instead of punching through it.

type Rect = { top: number; left: number; width: number; height: number };

const PAD = 8; // breathing room around the highlighted element
const CARD_W = 324; // tooltip width
const CARD_H = 184; // approx tooltip height, for placement math
const GAP = 14; // gap between the spotlight and the tooltip

export function Tour({ steps }: { steps: TourStep[] }) {
  const [active, setActive] = useState(false);
  const [i, setI] = useState(0);
  const [rect, setRect] = useState<Rect | null>(null); // null → centered card, no spotlight
  const iRef = useRef(0);

  // Full-screen overlay → native webviews freeze behind our dim.
  useOverlay(active, null, true);

  // Start / restart from the bus (first-run autostart or the Settings entry).
  useEffect(
    () =>
      onTourStart(() => {
        setI(0);
        setActive(true);
      }),
    []
  );

  const step: TourStep | undefined = active ? steps[i] : undefined;

  const finish = useCallback(() => {
    setActive(false);
    markTourSeen();
  }, []);

  const go = useCallback(
    (next: number) => {
      if (next < 0) return;
      if (next >= steps.length) {
        finish();
        return;
      }
      setI(next);
    },
    [steps.length, finish]
  );

  const measure = useCallback((key: string): Rect | null => {
    const el = document.querySelector<HTMLElement>(`[data-tour="${CSS.escape(key)}"]`);
    if (!el) return null;
    const b = el.getBoundingClientRect();
    if (b.width === 0 && b.height === 0) return null;
    return { top: b.top, left: b.left, width: b.width, height: b.height };
  }, []);

  // On each step: run its `before` hook (opens the panel/section it lives in),
  // wait for paint, scroll the target into view, then measure the spotlight.
  useEffect(() => {
    if (!active || !step) return;
    let cancelled = false;
    iRef.current = i;
    setRect(null);
    const raf2 = (cb: () => void) =>
      requestAnimationFrame(() => requestAnimationFrame(cb));
    (async () => {
      try {
        await step.before?.();
      } catch {
        /* a panel failing to open shouldn't break the tour */
      }
      raf2(() => {
        if (cancelled || iRef.current !== i) return;
        if (step.placement === "center") {
          setRect(null);
          return;
        }
        const el = document.querySelector<HTMLElement>(`[data-tour="${CSS.escape(step.key)}"]`);
        el?.scrollIntoView({ block: "center", inline: "nearest" });
        raf2(() => {
          if (cancelled || iRef.current !== i) return;
          setRect(measure(step.key));
        });
      });
    })();
    return () => {
      cancelled = true;
    };
  }, [active, i, step, measure]);

  // Keep the spotlight glued to its element while scrolling / resizing.
  useEffect(() => {
    if (!active || !step || step.placement === "center") return;
    const sync = () => setRect((r) => measure(step.key) ?? r);
    window.addEventListener("resize", sync);
    window.addEventListener("scroll", sync, true);
    return () => {
      window.removeEventListener("resize", sync);
      window.removeEventListener("scroll", sync, true);
    };
  }, [active, i, step, measure]);

  // Esc to exit, arrows / Enter to navigate.
  useEffect(() => {
    if (!active) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        finish();
      } else if (e.key === "ArrowRight" || e.key === "Enter") {
        e.preventDefault();
        go(i + 1);
      } else if (e.key === "ArrowLeft") {
        e.preventDefault();
        go(i - 1);
      }
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [active, i, go, finish]);

  if (!active || !step) return null;

  const last = i === steps.length - 1;
  const vw = window.innerWidth;
  const vh = window.innerHeight;

  // Spotlight box (padded element rect) and the tooltip placement around it.
  let spot: CSSProperties | null = null;
  let card: CSSProperties;
  if (!rect) {
    card = { top: vh / 2, left: vw / 2, transform: "translate(-50%, -50%)", width: CARD_W };
  } else {
    const s = {
      top: rect.top - PAD,
      left: rect.left - PAD,
      width: rect.width + PAD * 2,
      height: rect.height + PAD * 2,
    };
    spot = {
      top: s.top,
      left: s.left,
      width: s.width,
      height: s.height,
    };
    const left = Math.min(Math.max(GAP, s.left), vw - CARD_W - GAP);
    const below = s.top + s.height + GAP;
    const fitsBelow = below + CARD_H < vh;
    const top = fitsBelow
      ? below
      : Math.max(GAP, Math.min(s.top - GAP - CARD_H, vh - CARD_H - GAP));
    card = { top, left, width: CARD_W };
  }

  const advance = () => go(i + 1);

  return (
    <div className="fixed inset-0 z-[100]" aria-live="polite">
      {/* Click-catcher: clicking anywhere advances ("click and the demo keeps going"). */}
      <div className="absolute inset-0 cursor-pointer" onClick={advance} />

      {/* The dim: a spotlight cut-out when anchored, else a plain scrim. */}
      {spot ? (
        <div
          className="pointer-events-none absolute rounded-lg ring-2 ring-primary/70 transition-all duration-300 ease-out"
          style={{ ...spot, boxShadow: "0 0 0 9999px rgba(0,0,0,0.55)" }}
        />
      ) : (
        <div className="pointer-events-none absolute inset-0 bg-black/55" />
      )}

      {/* Tooltip card. */}
      <div
        className="absolute flex flex-col gap-2 rounded-xl border border-border bg-popover p-4 shadow-2xl"
        style={card}
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex items-center gap-2">
          <span className="text-[10px] font-medium uppercase tracking-wide text-muted-foreground">
            {i + 1} / {steps.length}
          </span>
          <button
            onClick={finish}
            title="Skip the tour"
            className="ml-auto rounded p-0.5 text-muted-foreground hover:bg-accent hover:text-foreground"
          >
            <Icon icon={Icons.close} size={14} />
          </button>
        </div>

        <div className="text-sm font-semibold text-foreground">{step.title}</div>
        <p className="text-[12px] leading-relaxed text-muted-foreground">{step.body}</p>

        {/* Progress dots. */}
        <div className="mt-0.5 flex flex-wrap gap-1">
          {steps.map((s, idx) => (
            <span
              key={s.key}
              className={
                "h-1.5 rounded-full transition-all " +
                (idx === i ? "w-4 bg-primary" : "w-1.5 bg-muted-foreground/30")
              }
            />
          ))}
        </div>

        <div className="mt-1 flex items-center gap-2">
          {i > 0 ? (
            <Button variant="ghost" size="sm" onClick={() => go(i - 1)}>
              Back
            </Button>
          ) : (
            <button
              onClick={finish}
              className="text-[11px] text-muted-foreground hover:text-foreground"
            >
              Skip tour
            </button>
          )}
          <Button size="sm" className="ml-auto" onClick={advance}>
            {last ? "Done" : "Next"}
          </Button>
        </div>
      </div>
    </div>
  );
}
