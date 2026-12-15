import { useCallback, useEffect, useRef, useState, type CSSProperties } from "react";
import { listen } from "@tauri-apps/api/event";
import { IntegrationLogo } from "@/integrations/logos";
import { useOverlay } from "@/lib/overlay";
import { comboOf } from "@/lib/shortcuts";
import { eaName, setMode, useEaConfig } from "@/lib/ea";
import { dimStyle, measureSpot, ringStyle, spotBox, spotlightTarget } from "@/lib/spotlight";

// The assistant showing the user around: it switches to the workspace and
// talks them through features one at a time, with a speech bubble that points
// at the real element (matched by its `data-tour` key) and types its words in
// like someone speaking. Driven by the assistant's ea_guide tool.

export type GuideStep = { target: string; title: string; body: string };

type Rect = { top: number; left: number; width: number; height: number };

const W = 340;
const GAP = 16;

// "section-sessions" -> the sidebar label it came from, so the section can be
// expanded and scrolled into view before the bubble measures it.
const SECTION_LABELS: Record<string, string> = {
  "section-pinned": "Pinned",
  "section-files": "Files",
  "section-sessions": "Sessions",
  "section-agents": "Even agents",
  "section-apps": "Apps",
  "section-todo": "To-do",
  "section-connect": "Connect",
  "section-stacks": "Stacks",
  "section-llms": "LLMs",
  "section-computers": "Computers",
  "section-skills": "Skills",
  "section-mcps": "MCPs",
};

function useTypewriter(text: string, active: boolean): [string, boolean, () => void] {
  const [n, setN] = useState(0);
  useEffect(() => {
    setN(0);
    if (!active) return;
    let i = 0;
    const t = window.setInterval(() => {
      // Faster through spaces, a beat on punctuation: reads like speech.
      i += text[i] === " " ? 2 : 1;
      setN(Math.min(i, text.length));
      if (i >= text.length) window.clearInterval(t);
    }, 16);
    return () => window.clearInterval(t);
  }, [text, active]);
  return [text.slice(0, n), n >= text.length, () => setN(text.length)];
}

export function AssistantGuide({ befores }: { befores: Record<string, (() => void | Promise<void>) | undefined> }) {
  const cfg = useEaConfig();
  const [steps, setSteps] = useState<GuideStep[]>([]);
  const [i, setI] = useState(0);
  const [rect, setRect] = useState<Rect | null>(null);
  const [ready, setReady] = useState(false);
  const iRef = useRef(0);
  const active = steps.length > 0;
  useOverlay(active, null, true);

  useEffect(() => {
    const un = listen<{ steps: GuideStep[] }>("ea-guide", (e) => {
      const s = (e.payload.steps || []).filter((x) => x && x.title && x.body);
      if (!s.length) return;
      setMode("workspace");
      setI(0);
      setSteps(s);
    });
    const local = (e: Event) => {
      const s = (e as CustomEvent<GuideStep[]>).detail;
      if (Array.isArray(s) && s.length) {
        setMode("workspace");
        setI(0);
        setSteps(s);
      }
    };
    window.addEventListener("even:ea-guide", local);
    return () => {
      void un.then((f) => f());
      window.removeEventListener("even:ea-guide", local);
    };
  }, []);

  const step = active ? steps[i] : undefined;
  const [typed, typedAll, skipTyping] = useTypewriter(step?.body ?? "", ready);

  const finish = useCallback(() => {
    setSteps([]);
    setRect(null);
  }, []);

  const go = useCallback(
    (n: number) => {
      if (n < 0) return;
      if (n >= steps.length) finish();
      else setI(n);
    },
    [steps.length, finish],
  );

  const measure = useCallback((key: string): Rect | null => measureSpot(key), []);

  useEffect(() => {
    if (!step) return;
    let cancelled = false;
    iRef.current = i;
    setReady(false);
    setRect(null);
    const raf2 = (cb: () => void) => requestAnimationFrame(() => requestAnimationFrame(cb));
    (async () => {
      try {
        const label = SECTION_LABELS[step.target];
        if (label) window.dispatchEvent(new CustomEvent("even-focus-section", { detail: { section: label } }));
        await befores[step.target]?.();
      } catch {
        /* a panel failing to open should not break the guide */
      }
      // Give the workspace a moment to lay out after a mode switch.
      await new Promise((r) => setTimeout(r, i === 0 ? 260 : 90));
      raf2(() => {
        if (cancelled || iRef.current !== i) return;
        spotlightTarget(step.target)?.scrollIntoView({ block: "nearest", inline: "nearest" });
        raf2(() => {
          if (cancelled || iRef.current !== i) return;
          setRect(measure(step.target));
          setReady(true);
        });
      });
    })();
    return () => {
      cancelled = true;
    };
  }, [step, i, befores, measure]);

  useEffect(() => {
    if (!step) return;
    const sync = () => setRect((r) => measure(step.target) ?? r);
    window.addEventListener("resize", sync);
    window.addEventListener("scroll", sync, true);
    return () => {
      window.removeEventListener("resize", sync);
      window.removeEventListener("scroll", sync, true);
    };
  }, [step, measure]);

  useEffect(() => {
    if (!active) return;
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault();
        finish();
      } else if (e.key === "ArrowRight" || e.key === "Enter") {
        e.preventDefault();
        if (!typedAll) skipTyping();
        else go(i + 1);
      } else if (e.key === "ArrowLeft") {
        e.preventDefault();
        go(i - 1);
      }
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [active, i, go, finish, typedAll, skipTyping]);

  if (!active || !step) return null;

  const vw = window.innerWidth;
  const vh = window.innerHeight;
  const last = i === steps.length - 1;

  // Bubble placement: below the target if there is room, else above, else
  // beside it; centered on screen when the target is not visible.
  let dim: CSSProperties | null = null;
  let ring: CSSProperties | null = null;
  let bubble: CSSProperties;
  let tail: CSSProperties | null = null;
  const H = 190;
  if (rect) {
    dim = dimStyle(rect);
    ring = ringStyle(rect);
    const { box } = spotBox(rect);
    const cx = box.left + box.width / 2;
    const left = Math.max(12, Math.min(vw - W - 12, cx - W / 2));
    const below = box.top + box.height + GAP;
    const above = box.top - GAP - H;
    const tailX = Math.max(18, Math.min(W - 18, cx - left)) - 6;
    if (below + H < vh - 8) {
      bubble = { top: below, left };
      tail = { top: -6, left: tailX };
    } else if (above > 8) {
      bubble = { top: above, left };
      tail = { bottom: -6, left: tailX };
    } else {
      // Beside the target (tall areas like a sidebar section), vertically
      // aligned with its top so the bubble reads as pointing at it.
      const right = box.left + box.width + GAP;
      const sideLeft = right + W < vw - 8 ? right : Math.max(12, box.left - GAP - W);
      bubble = { top: Math.max(12, Math.min(vh - H - 12, box.top)), left: sideLeft };
      tail = sideLeft > box.left ? { left: -6, top: 18 } : { right: -6, top: 18 };
    }
  } else {
    bubble = { top: vh / 2 - H / 2, left: vw / 2 - W / 2 };
  }

  return (
    <div
      className="fixed inset-0 z-[70]"
      onClick={() => (typedAll ? go(i + 1) : skipTyping())}
      role="dialog"
      aria-label={`${eaName(cfg)} is showing you around`}
    >
      {dim && ring ? (
        <>
          <div className="pointer-events-none absolute transition-all duration-300 ease-out" style={dim} />
          <div className="pointer-events-none absolute transition-all duration-300 ease-out" style={ring} />
        </>
      ) : (
        <div className="absolute inset-0 bg-black/55" />
      )}
      <div
        className="absolute rounded-2xl border border-border bg-popover p-4 text-popover-foreground shadow-2xl transition-all duration-300 ease-out animate-in fade-in-0 zoom-in-95"
        style={{ ...bubble, width: W }}
        onClick={(e) => e.stopPropagation()}
      >
        {tail && (
          <div
            className="absolute h-3 w-3 rotate-45 border border-border bg-popover"
            style={{
              ...tail,
              ...(tail.bottom !== undefined
                ? { borderLeft: "none", borderTop: "none" }
                : tail.left === -6
                  ? { borderRight: "none", borderTop: "none" }
                  : tail.right === -6
                    ? { borderLeft: "none", borderBottom: "none" }
                    : { borderRight: "none", borderBottom: "none" }),
            }}
          />
        )}
        <div className="flex items-center gap-2.5">
          <div className="flex h-9 w-9 shrink-0 items-center justify-center rounded-xl border border-border bg-card">
            <IntegrationLogo id="bot" size={22} />
          </div>
          <div className="min-w-0 flex-1">
            <div className="text-[13px] font-semibold leading-tight">{eaName(cfg)}</div>
            <div className="truncate text-[11.5px] text-muted-foreground">{step.title}</div>
          </div>
          <span className="text-[11px] tabular-nums text-muted-foreground">
            {i + 1}/{steps.length}
          </span>
        </div>
        <p className="mt-2.5 min-h-[3.5em] text-[13.5px] leading-relaxed">
          {typed}
          {!typedAll && <span className="ml-0.5 inline-block h-[1em] w-[2px] translate-y-[2px] animate-pulse bg-foreground/70" />}
        </p>
        <div className="mt-3 flex items-center gap-2">
          <button className="text-[12px] text-muted-foreground hover:text-foreground" onClick={finish}>
            Skip
          </button>
          <div className="ml-auto flex gap-1.5">
            {i > 0 && (
              <button
                className="rounded-lg px-2.5 py-1 text-[12px] text-muted-foreground hover:bg-muted hover:text-foreground"
                onClick={() => go(i - 1)}
              >
                Back
              </button>
            )}
            <button
              className="rounded-lg bg-foreground px-3 py-1 text-[12px] font-medium text-background"
              onClick={() => (typedAll ? go(i + 1) : skipTyping())}
            >
              {last ? "Done" : "Next"}
            </button>
          </div>
        </div>
        {last && (
          <button
            className="mt-2 w-full text-center text-[11.5px] text-muted-foreground hover:text-foreground"
            onClick={() => {
              finish();
              setMode("assistant");
            }}
          >
            Back to {eaName(cfg)}
          </button>
        )}
      </div>
    </div>
  );
}

/** Built-in tour in the assistant's voice (used before the model is set up). */
export function defaultGuide(name: string): GuideStep[] {
  return [
    { target: "mode-switch", title: "Two doors", body: `This switch moves between me and your workspace. I'm ${name}: ask me for anything and I'll use the workspace for you.` },
    { target: "terminal", title: "Terminals", body: "Shells and coding agents run here. I can open panes, run commands and launch agents in them." },
    { target: "browser", title: "Browser", body: "Open it from Panels. It is a full browser with Spaces: each Space keeps its own logins, so your companies never mix." },
    { target: "section-agents", title: "Even agents", body: "Specialists you can install. I hand them work and bring back the results." },
    { target: "section-computers", title: "Computers", body: "Real virtual machines: Ubuntu, Kali, Windows, Android. I can test software on them for you." },
    { target: "section-connect", title: "Connect", body: "Over a thousand services, from email to Stripe. Connect one and I can work in it." },
    { target: "section-todo", title: "To-do", body: "Your list for this folder. I keep it updated when we plan work together." },
    { target: "mode-switch", title: "That's the tour", body: `Come back to me any time with this switch, or press ${comboOf("toggle-assistant")}.` },
  ];
}
