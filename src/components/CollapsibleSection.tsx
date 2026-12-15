import { useEffect, useRef, useState } from "react";
import { Icon, type IconKind } from "@/components/icons";
import { cn } from "@/lib/utils";
import { OPEN_NAV_GROUP } from "@/components/NavGroup";
import { track } from "@/lib/telemetry";
import { navColor, type NavColor } from "@/lib/themes/navColors";

// Normalise a section name for matching ("To-do" → "todo", "MCPs" → "mcps").
const norm = (s: string) => s.toLowerCase().replace(/[^a-z0-9]/g, "");

export function CollapsibleSection({
  icon,
  tint,
  iconNode,
  label,
  aliases,
  tourKey,
  storeId,
  count,
  defaultOpen = false,
  action,
  children,
}: {
  icon: IconKind;
  /** The icon's own colour, fitted to the theme. Muted when unset. */
  tint?: NavColor;
  /** Custom icon element (e.g. a brand logo); overrides `icon` when provided. */
  iconNode?: React.ReactNode;
  label: string;
  /** Extra names `focus_section` accepts for this section. A section the agent
   * tool documents under an older name keeps answering to it after a rename. */
  aliases?: string[];
  /** The `section-<key>` guides point at; defaults to the label. Set it when a
   * section is renamed, so guides written for the old name still find it. */
  tourKey?: string;
  /** Key for the persisted expand/collapse state; defaults to `label`. Set it
   * when a section is renamed, so the user's choice survives the new label. */
  storeId?: string;
  count?: number;
  defaultOpen?: boolean;
  action?: React.ReactNode;
  children: React.ReactNode;
}) {
  // Collapsed by default; the user's expand/collapse choice persists per section.
  const storeKey = `even.sec.${storeId ?? label}`;
  const [open, setOpen] = useState(() => {
    try {
      const v = localStorage.getItem(storeKey);
      if (v != null) return v === "1";
    } catch {
      /* ignore */
    }
    return defaultOpen;
  });
  const toggle = () =>
    setOpen((o) => {
      const next = !o;
      try {
        localStorage.setItem(storeKey, next ? "1" : "0");
      } catch {
        /* ignore */
      }
      if (next) track("section.opened", { section: label }); // which panels users explore
      return next;
    });

  // Let an agent (via the even control bridge → "focus_section") reveal a section:
  // expand it and scroll it into view. Match on the normalised label so "skills",
  // "mcp", "todo", etc. all resolve, singular or plural.
  const ref = useRef<HTMLDivElement>(null);
  const aliasKey = (aliases ?? []).join("|");
  useEffect(() => {
    const onFocus = (e: Event) => {
      const want = norm((e as CustomEvent).detail?.section ?? "");
      if (want.length < 2) return;
      const names = [label, ...(aliases ?? [])].map(norm);
      const hit = names.some(
        (mine) => mine === want || mine.startsWith(want) || want.startsWith(mine)
      );
      if (!hit) return;
      ref.current?.dispatchEvent(new CustomEvent(OPEN_NAV_GROUP, { bubbles: true }));
      setOpen(true);
      try {
        localStorage.setItem(storeKey, "1");
      } catch {
        /* ignore */
      }
      requestAnimationFrame(() =>
        ref.current?.scrollIntoView({ block: "nearest", behavior: "smooth" })
      );
    };
    window.addEventListener("even-focus-section", onFocus as EventListener);
    return () => window.removeEventListener("even-focus-section", onFocus as EventListener);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [label, aliasKey, storeKey]);

  return (
    <div ref={ref} data-tour-section>
      <div
        data-tour={`section-${tourKey ?? norm(label)}`}
        className="group/sec flex h-7 items-center rounded-md pr-1 transition-colors hover:bg-sidebar-accent/60"
      >
        <button
          onClick={toggle}
          aria-expanded={open}
          className="flex h-full min-w-0 flex-1 items-center gap-2.5 rounded-md pl-2 pr-1 text-left"
        >
          <span
            className="inline-flex w-4 shrink-0 justify-center text-muted-foreground"
            style={tint ? { color: navColor(tint) } : undefined}
          >
            {iconNode ?? <Icon icon={icon} size={15} />}
          </span>
          <span className="min-w-0 truncate text-[13px] font-medium text-sidebar-foreground">{label}</span>
          {/* Nothing to count reads as no number, not as a zero. */}
          {!!count && (
            <span
              className={cn(
                "ml-auto shrink-0 pl-2 text-[11px] tabular-nums text-muted-foreground",
                action && "group-focus-within/sec:hidden group-hover/sec:hidden"
              )}
            >
              {count}
            </span>
          )}
        </button>
        {action && (
          <div className="hidden shrink-0 items-center group-focus-within/sec:flex group-hover/sec:flex">{action}</div>
        )}
      </div>
      {/* The list hangs from a hairline under the section's icon. */}
      {open && <div className="mb-1.5 ml-4 mt-0.5 border-l border-sidebar-border pl-1.5">{children}</div>}
    </div>
  );
}
