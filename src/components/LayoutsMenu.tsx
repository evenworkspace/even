import { useState } from "react";
import { Icon, Icons } from "@/components/icons";
import type { SavedLayout } from "@/lib/layouts";

// The saved layouts, in the Layout menu: switch to one, rename or delete it, or
// save the columns as they are now.
export function LayoutsList({
  layouts,
  onApply,
  onSaveCurrent,
  onRename,
  onRemove,
  close,
}: {
  layouts: SavedLayout[];
  onApply: (id: string) => void;
  onSaveCurrent: (name: string) => void;
  onRename: (id: string, name: string) => void;
  onRemove: (id: string) => void;
  close: () => void;
}) {
  const [naming, setNaming] = useState(false);
  const [editId, setEditId] = useState<string | null>(null);

  return (
    <>
      {layouts.length === 0 && !naming && (
        <div className="px-2 py-1.5 text-[11px] text-muted-foreground">No saved layouts yet.</div>
      )}
      {layouts.map((l) => (
        <div
          key={l.id}
          className="group/ly flex items-center gap-1 rounded px-2 py-1 text-[12.5px] text-foreground hover:bg-accent"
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
          className="h-6 w-full rounded border border-border bg-background px-2 text-[11px] outline-none"
        />
      ) : (
        <button
          onClick={() => setNaming(true)}
          className="flex w-full items-center gap-2 rounded px-2 py-1 text-[12.5px] text-foreground hover:bg-accent"
        >
          <Icon icon={Icons.fontPlus} size={12} /> Save current layout
        </button>
      )}
    </>
  );
}
