import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useOverlay } from "@/lib/overlay";
import { Icon, type IconKind } from "@/components/icons";
import { cn } from "@/lib/utils";

// A small right-click menu rendered at the cursor. Portaled to <body>, it hides
// any native webview it covers (via useOverlay), clamps itself onto the screen,
// and closes on Escape / click-away / scroll.

export type ContextMenuItem = {
  label: string;
  icon?: IconKind;
  onSelect: () => void;
  danger?: boolean;
};

export function ContextMenu({
  x,
  y,
  items,
  onClose,
}: {
  x: number;
  y: number;
  items: ContextMenuItem[];
  onClose: () => void;
}) {
  const ref = useRef<HTMLDivElement>(null);
  const [pos, setPos] = useState({ x, y });
  // Hide the native webviews this menu paints over while it's open.
  useOverlay(true, ref);

  // Keep the menu fully on-screen: nudge left / up if it would overflow.
  useLayoutEffect(() => {
    const el = ref.current;
    if (!el) return;
    const r = el.getBoundingClientRect();
    const nx = x + r.width > window.innerWidth - 6 ? Math.max(6, window.innerWidth - r.width - 6) : x;
    const ny = y + r.height > window.innerHeight - 6 ? Math.max(6, window.innerHeight - r.height - 6) : y;
    setPos({ x: nx, y: ny });
  }, [x, y]);

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    const onScroll = () => onClose();
    window.addEventListener("keydown", onKey);
    window.addEventListener("scroll", onScroll, true);
    return () => {
      window.removeEventListener("keydown", onKey);
      window.removeEventListener("scroll", onScroll, true);
    };
  }, [onClose]);

  return createPortal(
    <>
      {/* Backdrop: a click or right-click anywhere else dismisses the menu. */}
      <div
        className="fixed inset-0 z-[60]"
        onMouseDown={onClose}
        onContextMenu={(e) => {
          e.preventDefault();
          onClose();
        }}
      />
      <div
        ref={ref}
        role="menu"
        style={{ top: pos.y, left: pos.x }}
        className="fixed z-[61] min-w-[170px] overflow-hidden rounded-md border border-border bg-popover py-1 text-popover-foreground shadow-xl duration-100 animate-in fade-in-0 zoom-in-95"
      >
        {items.map((it, i) => (
          <button
            key={i}
            role="menuitem"
            onClick={() => {
              it.onSelect();
              onClose();
            }}
            className={cn(
              "flex w-full items-center gap-2 px-3 py-1.5 text-left text-[12px] hover:bg-accent",
              it.danger ? "text-destructive" : "text-foreground/90"
            )}
          >
            {it.icon && <Icon icon={it.icon} size={13} className="shrink-0 opacity-80" />}
            <span className="truncate">{it.label}</span>
          </button>
        ))}
      </div>
    </>,
    document.body
  );
}
