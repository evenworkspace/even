import { useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Icon, Icons } from "@/components/icons";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { useOwnCommands } from "@/lib/commands";
import { useOverlay } from "@/lib/overlay";
import {
  bindingFromEvent,
  bindingLabel,
  bindingProblem,
  boundCommands,
  comboOf,
  groupedShortcuts,
  hasCustom,
  isCustom,
  pauseShortcuts,
  resetAllBindings,
  resetBinding,
  searchCommands,
  setBinding,
  SHORTCUTS,
  usedBy,
  USER_ONLY,
  useShortcuts,
  type Binding,
  type ShortcutDef,
} from "@/lib/shortcuts";
import { cn } from "@/lib/utils";

/** The command that waits for its key, and the press it got. */
type Recording = { def: ShortcutDef; pressed?: Binding; problem?: string; takes?: ShortcutDef };

// Every command, its key, and the way to pick another one. The user's own
// things (models, apps, Spaces, themes) are hundreds: they show up in a search,
// and stay listed once they have a key.
export function ShortcutsHelp({ onClose }: { onClose: () => void }) {
  useOverlay(true);
  const version = useShortcuts();
  const [query, setQuery] = useState("");
  const [rec, setRec] = useState<Recording | null>(null);
  const own = useOwnCommands(true);

  // The menu's keys are taken before the page sees them: off while recording.
  const recording = !!rec;
  useEffect(() => {
    if (!recording) return;
    const pause = (paused: boolean) => {
      pauseShortcuts(paused);
      void invoke("menu_pause_shortcuts", { paused }).catch(() => {});
    };
    pause(true);
    return () => pause(false);
  }, [recording]);

  const recRef = useRef(rec);
  recRef.current = rec;
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      const r = recRef.current;
      if (!r) {
        if (e.key === "Escape") onClose();
        return;
      }
      const plain = !e.metaKey && !e.ctrlKey && !e.altKey && !e.shiftKey;
      // "Replace" is waiting: Enter and Tab are for its buttons.
      if (r.takes && plain && (e.key === "Enter" || e.key === "Tab" || e.key === " ")) return;
      e.preventDefault();
      e.stopImmediatePropagation();
      if (plain && e.key === "Escape") return setRec(null);
      if (plain && (e.key === "Backspace" || e.key === "Delete")) {
        setBinding(r.def, null);
        return setRec(null);
      }
      const b = bindingFromEvent(e);
      if (!b) return;
      const problem = bindingProblem(b);
      if (problem) return setRec({ def: r.def, pressed: b, problem });
      const takes = usedBy(b, r.def.id);
      if (takes) return setRec({ def: r.def, pressed: b, takes });
      setBinding(r.def, b);
      setRec(null);
    };
    // Capture: before the search field gets the press.
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [onClose]);

  const groups = useMemo(() => {
    const yours = boundCommands()
      .filter((c) => c.def.group === "Yours")
      .map((c) => own.find((o) => o.id === c.def.id) ?? c.def)
      .map((d) => ({ ...d, group: "Yours" }));
    if (!query.trim()) return groupedShortcuts([], [...yours, ...SHORTCUTS]);
    return groupedShortcuts([], searchCommands([...SHORTCUTS, ...own], query, 120));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [query, own, version]);

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 backdrop-blur-sm"
      onMouseDown={() => (rec ? setRec(null) : onClose())}
    >
      <div
        role="dialog"
        aria-modal="true"
        aria-label="Keyboard shortcuts"
        data-state="open"
        className="flex h-[80vh] w-[640px] max-w-[94vw] flex-col overflow-hidden rounded-xl border border-border bg-popover shadow-2xl"
        onMouseDown={(e) => e.stopPropagation()}
      >
        <div className="flex h-12 shrink-0 items-center gap-2 border-b border-border px-3">
          <Icon icon={Icons.keyboard} size={16} className="text-primary" />
          <span className="text-sm font-medium text-foreground">Keyboard shortcuts</span>
          <div className="ml-auto flex items-center gap-1">
            {hasCustom() && (
              <Button variant="ghost" size="sm" onClick={() => (setRec(null), resetAllBindings())}>
                Reset all
              </Button>
            )}
            <button
              onClick={onClose}
              aria-label="Close"
              className="rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground"
            >
              <Icon icon={Icons.close} size={14} />
            </button>
          </div>
        </div>

        <div className="border-b border-border p-3">
          <Input
            autoFocus
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            onFocus={() => setRec(null)}
            placeholder="Search commands, models, apps, Spaces and themes"
            aria-label="Search commands"
          />
        </div>

        <div className="min-h-0 flex-1 overflow-auto px-3 pb-3">
          {groups.length === 0 && (
            <p className="py-10 text-center text-[12px] text-muted-foreground">No command matches “{query.trim()}”.</p>
          )}
          {groups.map(([group, items]) => (
            <section key={group}>
              <h3 className="sticky top-0 z-10 bg-popover pb-1 pt-3 text-[11px] font-semibold text-muted-foreground">{group}</h3>
              {items.map((s) => (
                <Row key={s.id} def={s} rec={rec?.def.id === s.id ? rec : null} onRecord={setRec} />
              ))}
            </section>
          ))}
        </div>

        <div className="border-t border-border px-3 py-2 text-[11px] text-muted-foreground">
          {rec
            ? "Press the new keys. Backspace removes the shortcut, Esc cancels."
            : "Click a shortcut to change it. Search to give one to a model, an app, a Space or a theme."}
        </div>
      </div>
    </div>
  );
}

function Row({ def, rec, onRecord }: { def: ShortcutDef; rec: Recording | null; onRecord: (r: Recording | null) => void }) {
  const combo = comboOf(def.id);
  return (
    <div data-even-private={USER_ONLY[def.id]} className="group rounded-md px-2 py-1 hover:bg-accent/40">
      <div className="flex min-h-7 items-center gap-2 text-[12.5px]">
        <span className="min-w-0 flex-1 truncate text-foreground/90" title={def.label}>
          {def.label}
        </span>
        {isCustom(def.id) && !rec && (
          <button
            type="button"
            onClick={() => resetBinding(def.id)}
            className="rounded px-1.5 py-0.5 text-[11px] text-muted-foreground hover:bg-accent hover:text-foreground"
          >
            Reset
          </button>
        )}
        <button
          type="button"
          aria-label={`${def.label}: ${combo || "no shortcut"}. Change`}
          onClick={() => onRecord(rec ? null : { def })}
          className={cn(
            "shrink-0 rounded border px-2 py-0.5 text-[12px] tracking-[0.08em] transition-colors",
            rec
              ? "border-primary text-primary"
              : combo
                ? "border-border bg-background text-foreground/85 hover:border-primary/60"
                : "border-dashed border-border text-muted-foreground/70 hover:border-primary/60 hover:text-foreground",
          )}
        >
          {rec ? (rec.pressed ? bindingLabel(rec.pressed) : "Press keys…") : combo || "Set"}
        </button>
      </div>
      {rec?.problem && (
        <p role="alert" className="pb-1 text-right text-[11px] text-[var(--warning)]">
          {rec.problem}
        </p>
      )}
      {rec?.takes && rec.pressed && (
        <div role="alert" className="flex items-center justify-end gap-2 pb-1 text-[11px] text-muted-foreground">
          <span className="min-w-0 truncate">Already used by “{rec.takes.label}”.</span>
          <Button
            size="sm"
            autoFocus
            onClick={() => {
              setBinding(def, rec.pressed!);
              onRecord(null);
            }}
          >
            Replace
          </Button>
          <Button variant="ghost" size="sm" onClick={() => onRecord(null)}>
            Cancel
          </Button>
        </div>
      )}
    </div>
  );
}
