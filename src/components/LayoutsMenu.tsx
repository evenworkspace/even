import { useRef, useState } from "react";
import { Icon, Icons } from "@/components/icons";
import { useOverlay } from "@/lib/overlay";
import type { SavedLayout } from "@/lib/layouts";

// Top-bar dropdown: save the current column arrangement as a named layout, and
// click any saved layout to switch to it.
export function LayoutsMenu({
  layouts,
  onApply,
  onSaveCurrent,
  onRename,
  onRemove,
}: {
  layouts: SavedLayout[];
  onApply: (id: string) => void;
  onSaveCurrent: (name: string) => void;
  onRename: (id: string, name: string) => void;
  onRemove: (id: string) => void;
}) {
  const [open, setOpen] = useState(false);
  const [naming, setNaming] = useState(false);
  const [editId, setEditId] = useState<string | null>(null);
  const menuRef = useRef<HTMLDivElement>(null);

  // Hide only the native webviews this popover actually overlaps so it shows on
  // top, instead of blanking every webview in the window.
  useOverlay(open, menuRef);

  const close = () => {
    setOpen(false);
    setNaming(false);
    setEditId(null);
  };

  return (
    <div className="relative">
      <button
        title="Layouts"
        onClick={() => setOpen((v) => !v)}
        className={
          "flex h-7 w-7 items-center justify-center rounded hover:bg-accent " +
          (open ? "text-primary" : "text-muted-foreground hover:text-foreground")
        }
      >
        <Icon icon={Icons.layouts} size={17} />
      </button>
      {open && (
        <>
          <div className="fixed inset-0 z-40" onMouseDown={close} />
          <div
            ref={menuRef}
            className="absolute right-0 top-full z-50 mt-1 w-52 rounded border border-border bg-popover p-1 shadow-xl"
          >
            <div className="px-2 py-1 text-[10px] uppercase tracking-wide text-muted-foreground">
              Layouts
            </div>
            {layouts.length === 0 && !naming && (
              <div className="px-2 py-1.5 text-[11px] text-muted-foreground">No saved layouts yet.</div>
            )}
            {layouts.map((l) => (
              <div
                key={l.id}
                className="group/ly flex items-center gap-1 rounded px-2 py-1 text-[11px] text-foreground/90 hover:bg-accent"
              >
                {editId === l.id ? (
                  <input
                    autoFocus
                    defaultValue={l.name}
                    onFocus={(e) => e.target.select()}
                    onBlur={(e) => {
                      onRename(l.id, e.target.value);
                      setEditId(null);
                    }}
                    onKeyDown={(e) => {
                      if (e.key === "Enter") (e.target as HTMLInputElement).blur();
                      else if (e.key === "Escape") setEditId(null);
                      e.stopPropagation();
                    }}
                    className="h-5 flex-1 rounded border border-border bg-background px-1 outline-none"
                  />
                ) : (
                  <button
                    className="flex flex-1 items-center gap-2 overflow-hidden text-left"
                    onClick={() => {
                      onApply(l.id);
                      close();
                    }}
                  >
                    <Icon icon={Icons.layouts} size={12} className="shrink-0 text-muted-foreground" />
                    <span className="truncate">{l.name}</span>
                  </button>
                )}
                <button
                  title="Rename"
                  onClick={() => setEditId(l.id)}
                  className="shrink-0 rounded p-0.5 text-muted-foreground opacity-0 hover:bg-accent hover:text-foreground group-hover/ly:opacity-100"
                >
                  <Icon icon={Icons.fileCode} size={11} />
                </button>
                <button
                  title="Delete layout"
                  onClick={() => onRemove(l.id)}
                  className="shrink-0 rounded p-0.5 text-muted-foreground opacity-0 hover:bg-accent hover:text-destructive group-hover/ly:opacity-100"
                >
                  <Icon icon={Icons.close} size={11} />
                </button>
              </div>
            ))}

            <div className="my-1 border-t border-border" />
            {naming ? (
              <input
                autoFocus
                placeholder="Layout name"
                onKeyDown={(e) => {
                  if (e.key === "Enter") {
                    onSaveCurrent((e.target as HTMLInputElement).value);
                    close();
                  } else if (e.key === "Escape") setNaming(false);
                  e.stopPropagation();
                }}
                className="h-6 w-full rounded border border-border bg-background px-2 text-[11px] outline-none focus:border-primary"
              />
            ) : (
              <button
                onClick={() => setNaming(true)}
                className="flex w-full items-center gap-2 rounded px-2 py-1 text-[11px] text-foreground/90 hover:bg-accent"
              >
                <Icon icon={Icons.fontPlus} size={12} /> Save current layout
              </button>
            )}
          </div>
        </>
      )}
    </div>
  );
}
