import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { CreditCard } from "lucide-react";
import { Button } from "@/components/ui/button";
import { guidedBox, vault, type GuidedView } from "@/lib/vault";

/**
 * Guided card filling, for a form Even cannot read: the user clicks a box on
 * the page, this bar says whose box it is, and Even fills that one box when
 * the user says so (src-tauri/src/vault/guided.rs). It sits above the page,
 * in Even's own window, and is closed to agents (data-even-private).
 */
export function GuidedFillBar({ label }: { label: string }) {
  const [view, setView] = useState<GuidedView | null>(null);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    let off: (() => void) | undefined;
    let alive = true;
    void listen<GuidedView | null>("vault-guided", (e) => {
      setView(e.payload);
      setBusy(false);
    }).then((f) => (alive ? (off = f) : f()));
    vault
      .guidedState()
      .then((v) => alive && setView((now) => now ?? v))
      .catch(() => {});
    return () => {
      alive = false;
      off?.();
    };
  }, []);

  if (!view) return null;
  if (view.label !== label)
    return (
      <div data-even-private="guided-fill" className="flex shrink-0 items-center gap-2 border-b border-border bg-popover px-3 py-2 text-[12px]">
        <CreditCard size={14} className="shrink-0 text-primary" />
        <p className="min-w-0 flex-1 text-foreground/90">Even is waiting for you to click the card boxes in the {view.site} tab.</p>
        <Button variant="ghost" size="sm" onClick={() => void vault.guidedAct("done")}>
          Cancel
        </Button>
      </div>
    );
  const box = view.picked;
  const { text, warn, button } = guidedBox(view);
  return (
    <div data-even-private="guided-fill" className="flex shrink-0 flex-col gap-1.5 border-b border-border bg-popover px-3 py-2 text-[12px]">
      <div className="flex items-center gap-2">
        <CreditCard size={14} className="shrink-0 text-primary" />
        <span className="min-w-0 flex-1 truncate font-medium text-foreground">
          {view.card} · {view.amount}
        </span>
        <span className="shrink-0 text-[11px] text-muted-foreground">{view.site}</span>
      </div>
      <p className="leading-relaxed text-foreground/90">{text}</p>
      {warn && <p className="leading-relaxed text-warning">{warn}</p>}
      {view.note && <p className="leading-relaxed text-destructive">{view.note}</p>}
      <div className="flex items-center justify-end gap-2">
        <Button variant="ghost" size="sm" onClick={() => void vault.guidedAct("done")}>
          {view.done.length ? "Finish" : "Cancel"}
        </Button>
        <Button variant="outline" size="sm" disabled={busy} onClick={() => void vault.guidedAct("skip")}>
          Skip the {view.stepName}
        </Button>
        {box && !box.refused && (
          <Button
            size="sm"
            disabled={busy}
            onClick={() => {
              setBusy(true);
              vault.guidedAct("fill", box.id).catch(() => setBusy(false));
            }}
          >
            {button}
          </Button>
        )}
      </div>
    </div>
  );
}
