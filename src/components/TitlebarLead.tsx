import { useEffect, useState, type MouseEvent as ReactMouseEvent } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { BrandMark } from "@/components/BrandMark";
import { ModeSwitch } from "@/components/ModeSwitch";
import { IS_MAC } from "@/lib/shortcuts";

/** Left inset of the title bar's brand mark. On macOS a windowed title bar
 *  clears the traffic lights. The title bar scales with the webview zoom but
 *  the native lights don't, so the CSS inset grows as zoom shrinks (inset *
 *  zoom must exceed the lights' ~80 device px). In macOS fullscreen the lights
 *  are gone, so the logo takes that space and sits flush-left. It moves only
 *  when the window enters or leaves fullscreen, never when macOS reveals its
 *  menu bar on a hover at the top edge (that reveal is a system overlay drawn
 *  above Even, not inside it). On Windows / Linux the window controls are on
 *  the right, so just a small inset. */
export function titlebarInset(zoom: number, fullscreen = false): number {
  return IS_MAC && !fullscreen ? Math.ceil(82 / zoom) : 12;
}

/** True while the native window is fullscreen. Synced on resize, which fires
 *  on every enter / leave of fullscreen. */
export function useWindowFullscreen(): boolean {
  const [fullscreen, setFullscreen] = useState(false);
  useEffect(() => {
    if (!IS_MAC) return;
    let alive = true;
    let un: (() => void) | undefined;
    try {
      const w = getCurrentWindow();
      const sync = () =>
        w.isFullscreen().then((f) => alive && setFullscreen(f)).catch(() => {});
      sync();
      w.onResized(sync)
        .then((f) => (alive ? (un = f) : f()))
        .catch(() => {});
    } catch {
      /* not running under Tauri (tests) */
    }
    return () => {
      alive = false;
      un?.();
    };
  }, []);
  return fullscreen;
}

/** The left of every Even title bar: the logo, then the Assistant / Workspace
 *  switch. Shared by the Workspace top bar and the Assistant so the logo sits
 *  at the exact same x in both views and both window states. */
export function TitlebarLead({
  zoom,
  onDrag,
  tour,
}: {
  zoom: number;
  onDrag: (e: ReactMouseEvent) => void;
  /** Mark the brand for the guided tour (only one view should). */
  tour?: boolean;
}) {
  const fullscreen = useWindowFullscreen();
  return (
    <>
      <div
        data-tour={tour ? "brand" : undefined}
        data-even-ui="titlebar-brand"
        className="flex h-full shrink-0 items-center"
        style={{ paddingLeft: titlebarInset(zoom, fullscreen) }}
        onMouseDown={onDrag}
      >
        {/* On-brand always: the mark uses the constant --brand token (mode-aware
            green), never the theme's --primary, so the logo stays Even across
            every theme. */}
        <BrandMark size={18} className="text-[var(--brand)]" />
      </div>
      <ModeSwitch className="ml-2 shrink-0" />
    </>
  );
}
