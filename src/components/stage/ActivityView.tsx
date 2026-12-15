// The activity kind: Even's own lines in the assistant chat (a routine's
// run, work picked up after a restart, a skipped run, the memory tidy).
// Built only by src/lib/stageActivity.ts, never from a reply.

import type { ReactNode } from "react";
import { Icon, Icons } from "@/components/icons";
import { Button } from "@/components/ui/button";
import type { ActivityIcon, ActivityItem } from "@/lib/stageActivity";
import { cn } from "@/lib/utils";

type IconRef = (typeof Icons)[keyof typeof Icons];

const ACTIVITY_ICON: Record<ActivityIcon, IconRef> = {
  routine: Icons.routine,
  finished: Icons.check,
  failed: Icons.close,
  stopped: Icons.stop,
  memory: Icons.assistant,
  resume: Icons.rotate,
  skip: Icons.routine,
};

/** A button on a stage row: an icon, or a small text button when `text`. */
export type StageAction = {
  key: string;
  label: string;
  icon?: IconRef;
  onClick: () => void;
  /** Shown as a quiet text button instead of an icon. */
  text?: boolean;
  /** Hover text when it differs from the label. */
  hint?: string;
  /** data-even-ui, for guides and tests. */
  ui?: string;
};

const ICON_BTN = "h-6 w-6 shrink-0 text-muted-foreground hover:bg-muted hover:text-foreground";
const TEXT_BTN = "h-6 shrink-0 gap-1 px-1.5 text-[12px] text-muted-foreground hover:bg-muted hover:text-foreground";

export function StageActions({ actions, className }: { actions: StageAction[]; className?: string }) {
  if (!actions.length) return null;
  return (
    <div className={cn("flex shrink-0 items-center gap-0.5", className)}>
      {actions.map((a) => (
        <Button
          key={a.key}
          type="button"
          variant="ghost"
          size={a.text ? "sm" : "icon-sm"}
          aria-label={a.label}
          title={a.hint ?? a.label}
          data-even-ui={a.ui}
          onClick={(e) => {
            e.stopPropagation();
            a.onClick();
          }}
          className={a.text ? TEXT_BTN : ICON_BTN}
        >
          {a.icon && <Icon icon={a.icon} size={a.text ? 12 : 13} />}
          {a.text && a.label}
        </Button>
      ))}
    </div>
  );
}

export function Spinner({ className }: { className?: string }) {
  return (
    <span
      aria-hidden
      className={cn(
        "inline-block h-3 w-3 shrink-0 animate-spin rounded-full border-2 border-muted-foreground/25 border-t-muted-foreground",
        className,
      )}
    />
  );
}

/** One quiet line in the conversation, with no frame: an icon, what it is,
 *  when, and how it went. Opens to a body when the caller gives one. */
export function ActivityView({
  item,
  open,
  onToggle,
  actions = [],
  children,
  className,
}: {
  item: ActivityItem;
  /** Shows the body. */
  open?: boolean;
  /** Makes the row a toggle. Without it the row is a plain line. */
  onToggle?: () => void;
  actions?: StageAction[];
  /** The body while open (a routine's transcript). */
  children?: ReactNode;
  className?: string;
}) {
  const a = item.activity;
  const working = a.state === "running";
  const bad = a.state === "failed";
  const head = (
    <>
      <Icon
        icon={ACTIVITY_ICON[a.icon]}
        size={13}
        className={cn("shrink-0 text-muted-foreground", bad && "text-destructive", a.wrap && "mt-[5px]")}
      />
      <span className={cn("min-w-0 text-foreground/80", a.wrap ? "flex-1 whitespace-normal" : "shrink truncate", working && !a.status && "shimmer")}>
        {item.title}
      </span>
      {a.time && <span className="shrink-0 tabular-nums text-muted-foreground/70">{a.time}</span>}
      {a.status && <span className={cn("min-w-0 shrink truncate text-muted-foreground", working && "shimmer")}>{a.status}</span>}
      {working && <Spinner />}
      {a.attention && <span title="Needs you" aria-label="Needs you" className="h-1.5 w-1.5 shrink-0 rounded-full bg-primary" />}
      {onToggle && (
        <Icon icon={Icons.chevronDown} size={12} className={cn("shrink-0 text-muted-foreground transition-transform duration-150", !open && "-rotate-90")} />
      )}
    </>
  );
  const headClass = cn("flex min-w-0 items-center gap-2 text-left text-[13px] leading-6", a.wrap && "flex-1 items-start");
  return (
    <div data-stage-kind="activity" data-state={a.state} className={cn("min-w-0", className)}>
      <div className="flex min-w-0 items-center gap-1">
        {onToggle ? (
          <button type="button" onClick={onToggle} aria-expanded={!!open} className={cn(headClass, "rounded-md transition-opacity hover:opacity-80")}>
            {head}
          </button>
        ) : (
          <div className={headClass} title={a.status || undefined}>
            {head}
          </div>
        )}
        <StageActions actions={actions} />
      </div>
      {open && children && <div className="ml-1.5 mt-1.5 border-l border-border pl-4">{children}</div>}
    </div>
  );
}
