import { useRef } from "react";
import { Icon, Icons } from "@/components/icons";
import { useEscape, useOverlay } from "@/lib/overlay";
import { cn } from "@/lib/utils";

// A compact palette covering the common folder accents, plus a custom wheel.
const SWATCHES = [
  "#4f8cff", "#22c55e", "#eab308", "#f97316", "#ef4444", "#ec4899",
  "#a855f7", "#06b6d4", "#14b8a6", "#84cc16", "#f43f5e", "#94a3b8",
];

// Centered, in-app folder-color picker. Replaces the hidden native <input
// type="color"> whose OS panel anchored off-screen when the sidebar sat at the
// far-left edge. Rendered centered so it is always visible.
export function FolderColorPopover({
  name,
  current,
  onPick,
  onReset,
  onClose,
}: {
  name: string;
  current?: string;
  onPick: (hex: string) => void;
  onReset: () => void;
  onClose: () => void;
}) {
  useOverlay(true);
  useEscape(onClose);
  const customRef = useRef<HTMLInputElement>(null);

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/40 backdrop-blur-sm"
      onMouseDown={onClose}
    >
      <div
        className="w-[260px] rounded-xl border border-border bg-popover p-3 shadow-2xl"
        onMouseDown={(e) => e.stopPropagation()}
      >
        <div className="mb-2 flex items-center gap-2">
          <Icon icon={Icons.folder} size={14} className="shrink-0 text-muted-foreground" />
          <span className="min-w-0 flex-1 truncate text-[12px] font-medium">{name}</span>
          <button onClick={onClose} className="rounded p-0.5 text-muted-foreground hover:bg-accent hover:text-foreground">
            <Icon icon={Icons.close} size={13} />
          </button>
        </div>

        <div className="grid grid-cols-6 gap-1.5">
          {SWATCHES.map((c) => (
            <button
              key={c}
              title={c}
              onClick={() => onPick(c)}
              style={{ backgroundColor: c }}
              className={cn(
                "h-7 w-7 rounded-full ring-offset-2 ring-offset-popover transition-transform hover:scale-110",
                current?.toLowerCase() === c.toLowerCase() ? "ring-2 ring-foreground" : "ring-0"
              )}
            />
          ))}
        </div>

        <div className="mt-3 flex items-center gap-2">
          <button
            onClick={() => customRef.current?.click()}
            className="flex flex-1 items-center justify-center gap-1.5 rounded-md border border-border py-1 text-[11px] text-foreground/80 hover:bg-accent"
          >
            <span
              className="h-3.5 w-3.5 rounded-full border border-border"
              style={{ background: "conic-gradient(red,orange,yellow,lime,cyan,blue,magenta,red)" }}
            />
            Custom
          </button>
          {current && (
            <button
              onClick={onReset}
              className="rounded-md border border-border px-2.5 py-1 text-[11px] text-muted-foreground hover:bg-accent hover:text-foreground"
            >
              Reset
            </button>
          )}
        </div>

        {/* Native wheel for a precise custom color; opened from the Custom button,
            which is centered and visible so the OS panel anchors on-screen. */}
        <input
          ref={customRef}
          type="color"
          defaultValue={current || "#4f8cff"}
          aria-hidden
          tabIndex={-1}
          onChange={(e) => onPick(e.target.value)}
          style={{ position: "absolute", width: 0, height: 0, opacity: 0, pointerEvents: "none" }}
        />
      </div>
    </div>
  );
}
