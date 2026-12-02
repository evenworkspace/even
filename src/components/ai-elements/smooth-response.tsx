import { useEffect, useRef, useState } from "react";
import { MessageResponse, type MessageResponseProps } from "@/components/ai-elements/message";

// Streaming text that reads like typing. Agents deliver text in uneven bursts
// (a word, then a paragraph); revealing it at a steady, adaptive pace turns
// those bursts into a smooth flow. The pace speeds up with the backlog so the
// display never falls far behind, and text that was already complete when the
// message mounted (history) shows at once.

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
        setShown(shownRef.current);
      }
      raf.current = requestAnimationFrame(step);
    };
    raf.current = requestAnimationFrame(step);
  }, [text]);

  useEffect(() => () => cancelAnimationFrame(raf.current), []);

  return text.slice(0, shown);
}

/** Markdown that types itself in while `live`; static otherwise.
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
