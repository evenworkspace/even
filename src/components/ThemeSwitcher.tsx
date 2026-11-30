import { useRef, useState } from "react";
import { Icon, Icons } from "@/components/icons";
import { useOverlay } from "@/lib/overlay";
import type { ThemeMode } from "@/lib/theme";

const OPTS: { mode: ThemeMode; label: string; icon: keyof typeof Icons }[] = [
  { mode: "light", label: "Light", icon: "sun" },
  { mode: "dark", label: "Dark", icon: "moon" },
  { mode: "system", label: "System", icon: "system" },
];

// Top-bar switcher between light / dark / system.
export function ThemeSwitcher({ mode, onMode }: { mode: ThemeMode; onMode: (m: ThemeMode) => void }) {
  const [open, setOpen] = useState(false);
  const menuRef = useRef<HTMLDivElement>(null);
  // Hide only the native webviews this popover actually overlaps.
  useOverlay(open, menuRef);
  const current = OPTS.find((o) => o.mode === mode) ?? OPTS[1];

  return (
    <div className="relative">
      <button
        title={`Theme: ${current.label}`}
        onClick={() => setOpen((v) => !v)}
        className={
          "flex h-7 w-7 items-center justify-center rounded hover:bg-accent " +
          (open ? "text-primary" : "text-muted-foreground hover:text-foreground")
        }
      >
        <Icon icon={Icons[current.icon]} size={17} />
      </button>
      {open && (
        <>
          <div className="fixed inset-0 z-40" onMouseDown={() => setOpen(false)} />
          <div
            ref={menuRef}
            className="absolute right-0 top-full z-50 mt-1 w-32 rounded border border-border bg-popover p-1 shadow-xl"
          >
            {OPTS.map((o) => (
              <button
                key={o.mode}
                onClick={() => {
                  onMode(o.mode);
                  setOpen(false);
                }}
                className={
                  "flex w-full items-center gap-2 rounded px-2 py-1 text-[11px] hover:bg-accent " +
                  (o.mode === mode ? "text-primary" : "text-foreground/90")
                }
              >
                <Icon icon={Icons[o.icon]} size={13} />
                <span className="flex-1 text-left">{o.label}</span>
                {o.mode === mode && <Icon icon={Icons.check} size={12} />}
              </button>
            ))}
          </div>
        </>
      )}
    </div>
  );
}
