import { useState } from "react";
import { Icon, Icons } from "@/components/icons";
import { Button } from "@/components/ui/button";
import { useEscape, useOverlay } from "@/lib/overlay";

// A small modal confirm for destructive actions (removing an MCP / skill).
// Used instead of window.confirm, which Tauri webviews don't reliably provide.
// Optional checkboxes (e.g. "also delete volumes / images") ride along; their
// states are passed to onConfirm as a boolean[] in the same order.
export function ConfirmDialog({
  title,
  message,
  confirmLabel = "Remove",
  destructive = true,
  checkboxes,
  onConfirm,
  onClose,
}: {
  title: string;
  message: string;
  confirmLabel?: string;
  destructive?: boolean;
  checkboxes?: { label: string; defaultChecked?: boolean }[];
  onConfirm: (checked: boolean[]) => void;
  onClose: () => void;
}) {
  useOverlay(true);
  useEscape(onClose);
  const [checked, setChecked] = useState<boolean[]>(() =>
    (checkboxes ?? []).map((c) => c.defaultChecked ?? true)
  );
  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 backdrop-blur-sm"
      onMouseDown={onClose}
    >
      <div
        className="flex w-[420px] flex-col overflow-hidden rounded-xl border border-border bg-popover shadow-2xl"
        onMouseDown={(e) => e.stopPropagation()}
      >
        <div className="flex items-center gap-2 border-b border-border px-3 py-2.5">
          <span className="text-sm font-medium text-foreground">{title}</span>
          <button
            onClick={onClose}
            className="ml-auto rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground"
          >
            <Icon icon={Icons.close} size={14} />
          </button>
        </div>
        <p className="px-4 pt-4 text-[13px] leading-relaxed text-foreground/80">{message}</p>
        {(checkboxes ?? []).map((c, i) => (
          <label
            key={i}
            className="flex cursor-pointer items-center gap-2 px-4 pt-3 text-[12.5px] text-foreground/80"
          >
            <input
              type="checkbox"
              checked={checked[i]}
              onChange={(e) => setChecked((arr) => arr.map((v, j) => (j === i ? e.target.checked : v)))}
              className="h-3.5 w-3.5 accent-destructive"
            />
            {c.label}
          </label>
        ))}
        <div className="mt-4 flex items-center justify-end gap-2 border-t border-border px-3 py-2.5">
          <Button variant="ghost" size="sm" onClick={onClose}>
            Cancel
          </Button>
          <Button
            size="sm"
            className={destructive ? "bg-destructive text-white hover:bg-destructive/90" : ""}
            onClick={() => {
              onConfirm(checked);
              onClose();
            }}
          >
            {confirmLabel}
          </Button>
        </div>
      </div>
    </div>
  );
}
