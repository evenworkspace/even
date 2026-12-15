import { useState } from "react";
import { Zap } from "lucide-react";
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";
import { cn } from "@/lib/utils";
import { setBypass, useBypass } from "@/lib/bypass";
import { plainError } from "@/lib/plainError";

/** The bypass lightning. Off: an outline bolt, static and muted. On: a filled
 *  amber bolt that breathes slowly (still under prefers-reduced-motion). */
export function BypassBolt({ on, size = 15, className }: { on: boolean; size?: number; className?: string }) {
  return (
    <Zap
      size={size}
      strokeWidth={1.8}
      aria-hidden
      fill={on ? "currentColor" : "none"}
      className={cn(on ? "even-bypass-pulse text-[var(--warning)]" : "text-current", className)}
    />
  );
}

// Bypass mode in the assistant title bar: a lightning icon while it is on, so
// nobody forgets it. It is turned on from the More menu. Hidden when managed
// policy forbids bypass.
export function BypassToggle({ className }: { className?: string }) {
  const { enabled, locked } = useBypass();
  const [busy, setBusy] = useState(false);
  const [err, setErr] = useState("");
  if (locked || (!enabled && !err)) return null;
  const flip = async () => {
    setBusy(true);
    setErr("");
    try {
      await setBypass(!enabled);
    } catch (e) {
      setErr(plainError(e));
    } finally {
      setBusy(false);
    }
  };
  return (
    <Tooltip>
      <TooltipTrigger asChild>
        <button
          type="button"
          role="switch"
          aria-checked={enabled}
          aria-label="Bypass mode"
          data-even-ui="bypass-toggle"
          // Only the user flips this: agents driving Even's UI are kept out.
          data-even-private="bypass"
          disabled={busy}
          onClick={() => void flip()}
          className={cn(
            "flex h-7 w-7 items-center justify-center rounded-md transition-colors disabled:opacity-60",
            enabled
              ? "hover:bg-[color-mix(in_srgb,var(--warning)_14%,transparent)]"
              : "text-muted-foreground hover:bg-muted hover:text-foreground",
            className,
          )}
        >
          <BypassBolt on={enabled} />
        </button>
      </TooltipTrigger>
      <TooltipContent side="bottom" className="max-w-64">
        {err ? (
          err
        ) : (
          <>
            <div className="font-medium">Bypass mode: {enabled ? "on" : "off"}</div>
            <div className="opacity-80">
              {enabled
                ? "Agents act without asking, even risky actions. Everything is logged."
                : "Agents ask before risky actions. Click to let them act without asking."}
            </div>
          </>
        )}
      </TooltipContent>
    </Tooltip>
  );
}
