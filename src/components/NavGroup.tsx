import { useEffect, useRef, useState } from "react";
import { Icon, Icons } from "@/components/icons";
import { cn } from "@/lib/utils";

/** Sent from inside a group to open it, e.g. when an agent or the guide points
 *  at one of its sections. Bubbles up from the section. */
export const OPEN_NAV_GROUP = "even-open-nav-group";

/** A titled group of sidebar sections. The sections stay mounted while the group
 *  is folded, so their dialogs and listeners keep working. A group whose
 *  sections all render nothing (features that are off) disappears. */
export function NavGroup({ id, label, children }: { id: string; label: string; children: React.ReactNode }) {
  const key = `even.navgroup.${id}`;
  const [open, setOpen] = useState(() => {
    try {
      return localStorage.getItem(key) !== "0";
    } catch {
      return true;
    }
  });
  const set = (next: boolean) => {
    setOpen(next);
    try {
      localStorage.setItem(key, next ? "1" : "0");
    } catch {
      /* ignore */
    }
  };
  const ref = useRef<HTMLDivElement>(null);
  useEffect(() => {
    const el = ref.current;
    const onOpen = () => set(true);
    el?.addEventListener(OPEN_NAV_GROUP, onOpen);
    return () => el?.removeEventListener(OPEN_NAV_GROUP, onOpen);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);
  return (
    <div ref={ref} data-nav-group={id} className="px-2 pt-3 first:pt-2 has-[>[data-nav-body]:empty]:hidden">
      <button
        onClick={() => set(!open)}
        aria-expanded={open}
        className="group/navh flex h-6 w-full items-center gap-1 rounded-md px-2 text-left text-[11px] font-medium text-muted-foreground transition-colors hover:text-sidebar-foreground"
      >
        <span className="truncate">{label}</span>
        <Icon
          icon={Icons.chevron}
          size={10}
          className={cn(
            "shrink-0 transition-[transform,opacity]",
            open ? "rotate-90 opacity-0 group-hover/navh:opacity-100 group-focus-visible/navh:opacity-100" : "opacity-100",
          )}
        />
      </button>
      <div data-nav-body className={cn("flex flex-col gap-px", !open && "hidden")}>
        {children}
      </div>
    </div>
  );
}
