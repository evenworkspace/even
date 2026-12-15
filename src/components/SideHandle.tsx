import { useRef, useState, type KeyboardEvent, type PointerEvent, type RefObject } from "react";
import { SIDE_DEFAULT, sideFromPointer } from "@/lib/sideWidth";
import { cn } from "@/lib/utils";

/** The line on the left edge of the stage or the side bar. Drag it, use the
 *  arrow keys, or double-click for the default width. */
export function SideHandle({
  id,
  label,
  rootRef,
  width,
  columns,
  open,
  onWidth,
  onDragging,
  className,
}: {
  id: string;
  label: string;
  rootRef: RefObject<HTMLElement | null>;
  width: number;
  /** Columns from this edge to the window's right edge. */
  columns: number;
  /** Columns open in all. */
  open: number;
  onWidth: (n: number) => void;
  onDragging: (on: boolean) => void;
  className?: string;
}) {
  const [state, setState] = useState<"inactive" | "hover" | "drag">("inactive");
  // Where on the line it was grabbed, so it does not jump.
  const grab = useRef(0);
  const end = () => {
    if (state !== "drag") return;
    setState("inactive");
    onDragging(false);
  };
  const move = (e: PointerEvent) => {
    const r = rootRef.current?.getBoundingClientRect();
    if (state === "drag" && r) onWidth(sideFromPointer(e.clientX - grab.current, r.right, r.width, columns, open));
  };
  const key = (e: KeyboardEvent) => {
    const by = e.key === "ArrowLeft" ? 24 : e.key === "ArrowRight" ? -24 : 0;
    if (!by) return;
    e.preventDefault();
    onWidth(width + by);
  };
  return (
    <div
      role="separator"
      aria-orientation="vertical"
      aria-label={label}
      aria-valuenow={width}
      tabIndex={0}
      data-panel-resize-handle-id={id}
      data-resize-handle-state={state}
      title="Drag to resize. Double-click to reset."
      onPointerDown={(e) => {
        if (e.button !== 0) return;
        e.preventDefault();
        e.currentTarget.setPointerCapture(e.pointerId);
        grab.current = e.clientX - e.currentTarget.getBoundingClientRect().left;
        setState("drag");
        onDragging(true);
      }}
      onPointerMove={move}
      onPointerUp={end}
      onPointerCancel={end}
      onLostPointerCapture={end}
      onPointerEnter={() => setState((s) => (s === "drag" ? s : "hover"))}
      onPointerLeave={() => setState((s) => (s === "drag" ? s : "inactive"))}
      onDoubleClick={() => onWidth(SIDE_DEFAULT)}
      onKeyDown={key}
      className={cn(
        // A hairline with a wider, unseen grip around it.
        "relative z-20 w-px shrink-0 cursor-col-resize touch-none bg-border outline-none transition-colors after:absolute after:inset-y-0 after:-left-1 after:w-[9px] after:content-['']",
        state === "hover" && "bg-primary/60",
        state === "drag" && "bg-primary",
        "focus-visible:bg-primary",
        className,
      )}
    />
  );
}
