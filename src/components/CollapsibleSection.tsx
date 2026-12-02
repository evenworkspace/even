import { useEffect, useRef, useState } from "react";
import { Icon, Icons, type IconKind } from "@/components/icons";
import { cn } from "@/lib/utils";
import { track } from "@/lib/telemetry";

// Normalise a section name for matching ("To-do" → "todo", "MCPs" → "mcps").
const norm = (s: string) => s.toLowerCase().replace(/[^a-z0-9]/g, "");

export function CollapsibleSection({
  icon,
  iconNode,
  label,
  aliases,
  storeId,
  count,
  defaultOpen = false,
  action,
  children,
}: {
  icon: IconKind;
  /** Custom icon element (e.g. a brand logo); overrides `icon` when provided. */
  iconNode?: React.ReactNode;
  label: string;
  /** Extra names `focus_section` accepts for this section. A section the agent
   * tool documents under an older name keeps answering to it after a rename. */
  aliases?: string[];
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
    <div ref={ref} data-tour-section className="border-b border-border/50">
      <div
        data-tour={`section-${norm(label)}`}
        className="group/sec flex items-center gap-1 px-1.5 py-1.5 hover:bg-accent/30"
      >
        <button onClick={toggle} className="flex flex-1 items-center gap-1.5 text-left">
          <Icon
            icon={Icons.chevron}
            size={12}
            className={cn("text-muted-foreground transition-transform", open && "rotate-90")}
          />
          {iconNode ?? <Icon icon={icon} size={14} className="text-muted-foreground" />}
          <span className="text-[11px] font-semibold uppercase tracking-wide text-muted-foreground">
            {label}
          </span>
          {count !== undefined && (
            <span className="ml-1 rounded-full bg-muted px-1.5 text-[10px] leading-4 text-muted-foreground">
              {count}
            </span>
          )}
        </button>
        {action && (
          <div className="opacity-0 transition group-hover/sec:opacity-100">{action}</div>
        )}
      </div>
      {/* Indent the list so item icons line up under the section icon (past the
          chevron), with matching space on the right so row highlights are inset
          equally on both sides. */}
      {open && <div className="pb-2 px-3.5">{children}</div>}
    </div>
  );
}
