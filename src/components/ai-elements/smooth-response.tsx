import { startTransition, useEffect, useRef, useState } from "react";
import { MessageResponse, type MessageResponseProps } from "@/components/ai-elements/message";

// Streaming text that reads like typing. Agents deliver text in uneven bursts
// (a word, then a paragraph); revealing it at a steady, adaptive pace turns
// those bursts into a smooth flow. The pace speeds up with the backlog so the
// display never falls far behind, and text that was already complete when the
// message mounted (history) shows at once.
//
// Each reveal re-renders the reply's markdown, which costs milliseconds per
// kilobyte (about 36 ms for a 9 KB reply). Revealing on every animation frame
// kept the main thread busy for the whole answer and the composer lagged
// behind every keystroke. So the reveal paints at most every PAINT_MS, as a
// transition that typing interrupts.

/** Minimum time between two reveal paints. */
export const PAINT_MS = 50;

/** Whether the reveal loop paints this frame: enough time since the last
 *  paint, or the text is fully shown (the last paint is never skipped). */
export function shouldPaint(now: number, lastPaint: number, shown: number, target: number): boolean {
  return shown >= target || now - lastPaint >= PAINT_MS;
}

function useSmoothReveal(text: string, live: boolean): string {
  const [shown, setShown] = useState(() => (live ? 0 : text.length));
  const shownRef = useRef(shown);
  const textRef = useRef(text);
  textRef.current = text;

  const raf = useRef(0);

  useEffect(() => {
    // A rewrite (not an append) or a shrink: show it as is.
    if (shownRef.current > text.length) {
      shownRef.current = text.length;
      setShown(text.length);
      return;
    }
    if (shownRef.current >= text.length || raf.current) return;
    // Run the reveal loop only while there is text left to show.
    let last = performance.now();
    let lastPaint = 0;
    let carry = 0;
    const step = (now: number) => {
      const target = textRef.current.length;
      const dt = Math.min(64, now - last);
      last = now;
      const backlog = target - shownRef.current;
      if (backlog <= 0) {
        raf.current = 0;
        return;
      }
      // ~80 chars/s at minimum, and a big backlog clears in about 1.2s: fast
      // enough that long answers never drag, slow enough to read as typing
      // when the model delivers a paragraph at once.
      carry += Math.max(0.08, backlog / 1200) * dt;
      const n = Math.floor(carry);
      if (n > 0) {
        carry -= n;
        shownRef.current = Math.min(target, shownRef.current + n);
        if (shouldPaint(now, lastPaint, shownRef.current, target)) {
          lastPaint = now;
          const v = shownRef.current;
          startTransition(() => setShown(v));
        }
      }
      raf.current = requestAnimationFrame(step);
    };
    raf.current = requestAnimationFrame(step);
  }, [text]);

  useEffect(() => () => cancelAnimationFrame(raf.current), []);

  return text.slice(0, shown);
}

/** Markdown that types itself in. `live` is read when this mounts: true starts
 *  from nothing, false shows the text there is (what is appended later types in
 *  either way). Pass false for a running reply that is only back on screen.
 *  `onRevealing` reports whether text is still typing in, so the caller can
 *  keep its "not done yet" indicator up until the reply is fully shown. */
export function SmoothResponse({
  children,
  live,
  onRevealing,
  ...props
}: MessageResponseProps & { children: string; live: boolean; onRevealing?: (revealing: boolean) => void }) {
  const text = useSmoothReveal(children, live);
  const revealing = text.length < children.length;
  useEffect(() => {
    onRevealing?.(revealing);
  }, [revealing, onRevealing]);
  return <MessageResponse {...props}>{text}</MessageResponse>;
}
