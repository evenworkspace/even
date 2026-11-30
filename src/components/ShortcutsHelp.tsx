import { useEffect } from "react";
import { Icon, Icons } from "@/components/icons";
import { useOverlay } from "@/lib/overlay";
import { SHORTCUTS, comboLabel } from "@/lib/shortcuts";

// Modal cheat-sheet of every keyboard shortcut, grouped.
export function ShortcutsHelp({ onClose }: { onClose: () => void }) {
  useOverlay(true);
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") onClose();
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [onClose]);

  const groups = [...new Set(SHORTCUTS.map((s) => s.group))];

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 backdrop-blur-sm"
      onMouseDown={onClose}
    >
      <div
        className="flex max-h-[80vh] w-[620px] flex-col overflow-hidden rounded-xl border border-border bg-popover shadow-2xl"
        onMouseDown={(e) => e.stopPropagation()}
      >
        <div className="flex items-center gap-2 border-b border-border px-3 py-2.5">
          <Icon icon={Icons.keyboard} size={16} className="text-primary" />
          <span className="text-sm font-medium text-foreground">Keyboard shortcuts</span>
          <button
            onClick={onClose}
            className="ml-auto rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground"
          >
            <Icon icon={Icons.close} size={14} />
          </button>
        </div>

        <div className="grid grid-cols-2 gap-x-6 gap-y-4 overflow-auto p-4">
          {groups.map((g) => (
            <div key={g}>
              <div className="mb-1.5 text-[10px] font-semibold uppercase tracking-wide text-muted-foreground">
                {g}
              </div>
              <div className="space-y-1">
                {SHORTCUTS.filter((s) => s.group === g).map((s) => (
                  <div key={s.id} className="flex items-center justify-between gap-3 text-[12px]">
                    <span className="truncate text-foreground/85">{s.label}</span>
                    <kbd className="shrink-0 rounded border border-border bg-background px-1.5 py-0.5 font-mono text-[11px] text-foreground/80">
                      {comboLabel(s)}
                    </kbd>
                  </div>
                ))}
              </div>
            </div>
          ))}
        </div>

        <div className="border-t border-border px-3 py-2 text-[11px] text-muted-foreground">
          Shortcuts work from the app and terminal. While typing inside the in-app browser, click
          the app chrome first.
        </div>
      </div>
    </div>
  );
}
