import { useEffect, useRef, type ReactNode } from "react";
import { Icon, Icons, type IconKind } from "@/components/icons";
import { useOverlay } from "@/lib/overlay";
import { cn } from "@/lib/utils";

// The top bar's named menus (Panels, Layout, Appearance): one open at a time,
// like a menu bar. With one open, moving to another name switches to it.

export function BarMenu({
  id,
  label,
  open,
  onOpen,
  width = 248,
  children,
}: {
  id: string;
  label: string;
  /** The menu that is open now, if any. */
  open: string | null;
  onOpen: (id: string | null) => void;
  width?: number;
  children: ReactNode;
}) {
  const on = open === id;
  const root = useRef<HTMLDivElement>(null);
  const button = useRef<HTMLButtonElement>(null);
  const menu = useRef<HTMLDivElement>(null);
  useOverlay(on, menu);

  useEffect(() => {
    if (!on) return;
    const away = (e: MouseEvent) => !root.current?.contains(e.target as Node) && onOpen(null);
    // A click into a web page never reaches this document: it only takes focus.
    const blur = () => onOpen(null);
    document.addEventListener("mousedown", away, true);
    window.addEventListener("blur", blur);
    return () => {
      document.removeEventListener("mousedown", away, true);
      window.removeEventListener("blur", blur);
    };
  }, [on, onOpen]);

  const onKey = (e: React.KeyboardEvent) => {
    if (!on) return;
    if (e.key === "Escape") {
      e.stopPropagation();
      onOpen(null);
      button.current?.focus();
      return;
    }
    if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return;
    e.preventDefault();
    const items = [...(menu.current?.querySelectorAll<HTMLElement>("button:not(:disabled), input") ?? [])];
    const at = items.indexOf(document.activeElement as HTMLElement);
    const to = e.key === "ArrowDown" ? at + 1 : at < 0 ? items.length - 1 : at - 1;
    items[(to + items.length) % items.length]?.focus();
  };

  return (
    <div ref={root} className="relative" onKeyDown={onKey}>
      <button
        ref={button}
        aria-haspopup="true"
        aria-expanded={on}
        data-even-ui={`bar-${id}`}
        data-tour={id === "panels" ? "browser" : undefined}
        onClick={() => onOpen(on ? null : id)}
        onMouseEnter={() => open && !on && onOpen(id)}
        className={cn(
          "flex h-7 items-center gap-1 whitespace-nowrap rounded-md px-2 text-[12.5px] transition-colors hover:bg-accent hover:text-foreground",
          on ? "bg-accent text-foreground" : "text-muted-foreground",
        )}
      >
        {label}
        <Icon icon={Icons.chevronDown} size={11} />
      </button>
      {on && (
        <div
          ref={menu}
          role="group"
          data-even-layer
          aria-label={label}
          style={{ width }}
          className="absolute right-0 top-full z-50 mt-1.5 max-h-[calc(100vh-4rem)] overflow-y-auto rounded-lg border border-border bg-popover p-1 shadow-xl"
        >
          {children}
        </div>
      )}
    </div>
  );
}

export const BarHead = ({ children }: { children: ReactNode }) => (
  <div className="px-2 pb-0.5 pt-2 text-[11px] text-muted-foreground first:pt-1">{children}</div>
);

export function BarItem({
  icon,
  label,
  hint,
  checked,
  userOnly,
  onClick,
}: {
  icon?: IconKind;
  label: string;
  hint?: string;
  /** Set for something that is on or off. */
  checked?: boolean;
  /** Only the user may press it: agents driving Even's UI are kept out. */
  userOnly?: string;
  onClick: () => void;
}) {
  return (
    <button
      data-even-private={userOnly}
      role={checked === undefined ? undefined : "switch"}
      aria-checked={checked}
      onClick={onClick}
      className="flex h-7 w-full items-center gap-2 rounded-md px-2 text-left text-[12.5px] text-foreground outline-none hover:bg-accent focus-visible:bg-accent"
    >
      {icon && <Icon icon={icon} size={14} className="shrink-0 text-muted-foreground" />}
      <span className="min-w-0 flex-1 truncate">{label}</span>
      {hint && <span className="shrink-0 text-[11px] text-muted-foreground">{hint}</span>}
      {checked !== undefined && <SwitchDot on={checked} />}
    </button>
  );
}

/** How a switch looks. The element around it is the control. */
export const SwitchDot = ({ on }: { on: boolean }) => (
  <span className={cn("inline-flex h-4 w-7 shrink-0 items-center rounded-full transition-colors", on ? "bg-primary" : "bg-muted-foreground/40")}>
    <span className={cn("h-3 w-3 rounded-full bg-white shadow-sm transition-transform", on ? "translate-x-[14px]" : "translate-x-0.5")} />
  </span>
);
