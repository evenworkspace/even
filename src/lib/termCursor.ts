// The terminal cursor's blink.
//
// xterm's DOM renderer blinks with an endless CSS animation. WebKit then
// updates the whole page every frame for as long as a terminal has focus, which
// is most of the time: 25 to 40% of a core on Linux without a GPU, and a screen
// that never rests on a laptop. index.css switches that animation off, and this
// flips one attribute on the focused terminal twice a second instead. After a
// minute without a key the cursor stays solid and nothing moves at all.

export const BLINK_MS = 530;
export const BLINK_FOR_MS = 60_000;
const OFF = "data-cursor-off";

export function startTermCursor(doc: Document = document, now: () => number = Date.now): () => void {
  let term: Element | null = null;
  let timer: ReturnType<typeof setInterval> | null = null;
  let since = 0;

  const solid = () => {
    if (timer) clearInterval(timer);
    timer = null;
    term?.removeAttribute(OFF);
  };
  const tick = () => {
    if (!term?.isConnected || now() - since > BLINK_FOR_MS || doc.visibilityState === "hidden") return solid();
    term.toggleAttribute(OFF);
  };
  // Solid right away (the cursor must show where you type), then blinking.
  const restart = () => {
    solid();
    if (!term) return;
    since = now();
    timer = setInterval(tick, BLINK_MS);
  };
  const onFocus = (e: Event) => {
    const next = (e.target as Element | null)?.closest?.(".xterm") ?? null;
    if (next === term && timer) return;
    solid();
    term = next;
    restart();
  };
  const onBlur = () => {
    solid();
    term = null;
  };
  const onKey = () => {
    if (term) restart();
  };
  doc.addEventListener("focusin", onFocus, true);
  doc.addEventListener("focusout", onBlur, true);
  doc.addEventListener("keydown", onKey, true);
  return () => {
    solid();
    doc.removeEventListener("focusin", onFocus, true);
    doc.removeEventListener("focusout", onBlur, true);
    doc.removeEventListener("keydown", onKey, true);
  };
}
