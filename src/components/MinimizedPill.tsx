import { useEffect, useState } from "react";
import { createPortal } from "react-dom";
import { Icon, Icons } from "@/components/icons";

// A dialog that is "minimized" so the user can read the in-app browser (e.g. a
// service's API-key page) collapses to this floating pill instead of closing.
// The dialog stays mounted, so every field the user already typed is preserved.
// Clicking Resume restores it with that exact state. Used by the Connect flow
// and the Even Stacks launcher.
//
// When the top-bar anchor (#even-minimized-dock) is present, the pill renders
// there via portal so it is never hidden behind native webviews. Otherwise it
// falls back to the original fixed bottom-right position.
export function MinimizedPill({
  label,
  sub,
  onResume,
  onClose,
  logo,
}: {
  label: string;
  sub?: string;
  onResume: () => void;
  onClose: () => void;
  logo?: React.ReactNode;
}) {
  const [anchor, setAnchor] = useState<HTMLElement | null>(null);

  useEffect(() => {
    const check = () => setAnchor(document.getElementById("even-minimized-dock"));
    check();
    // Retry once in case TopBar hasn't mounted yet (edge case)
    const timer = setTimeout(check, 50);
    return () => clearTimeout(timer);
  }, []);

  if (anchor) {
    return createPortal(
      <div className="flex h-7 items-center gap-1 rounded-md border border-border bg-accent/40 px-2">
        <button onClick={onResume} className="flex items-center gap-1.5 text-left" title="Resume">
          {logo && <span className="grid h-4 w-4 shrink-0 place-items-center">{logo}</span>}
          <span className="max-w-[150px] truncate text-[11px] font-medium text-foreground">{label}</span>
          <span className="shrink-0 rounded bg-primary/15 px-1.5 py-0.5 text-[10px] font-medium text-primary">Resume</span>
        </button>
        <button
          onClick={onClose}
          title="Discard"
          className="shrink-0 rounded p-0.5 text-muted-foreground hover:bg-accent hover:text-foreground"
        >
          <Icon icon={Icons.close} size={11} />
        </button>
      </div>,
      anchor,
    );
  }

  return (
    <div className="fixed bottom-4 right-4 z-50 flex items-center gap-2 rounded-xl border border-border bg-popover/95 py-2 pl-3 pr-2 shadow-2xl backdrop-blur">
      <button onClick={onResume} className="flex items-center gap-2 text-left" title="Resume">
        {logo && <span className="grid h-6 w-6 shrink-0 place-items-center overflow-hidden rounded-md border border-border bg-white/5">{logo}</span>}
        <span className="min-w-0">
          <span className="block max-w-[190px] truncate text-[12px] font-medium text-foreground">{label}</span>
          {sub && <span className="block max-w-[190px] truncate text-[10px] text-muted-foreground">{sub}</span>}
        </span>
        <span className="ml-1 shrink-0 rounded bg-primary/15 px-2 py-0.5 text-[10.5px] font-medium text-primary">Resume</span>
      </button>
      <button
        onClick={onClose}
        title="Discard"
        className="shrink-0 rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground"
      >
        <Icon icon={Icons.close} size={13} />
      </button>
    </div>
  );
}
