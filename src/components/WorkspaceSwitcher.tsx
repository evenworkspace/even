import { useRef, useState } from "react";
import { Icon, Icons } from "@/components/icons";
import { useOverlay } from "@/lib/overlay";
import { cn } from "@/lib/utils";
import { DEFAULT_WS_ID, WS_COLORS, isTorSpace, type Workspace } from "@/lib/workspaces";
import { TorGlyph, TOR_NOTE } from "@/components/TorRouting";
import { TOR_PURPLE } from "@/lib/tor";

// Sits at the left of the browser tab strip. Shows the active workspace and a
// dropdown to switch / create / import / rename / delete. The dropdown floats
// over native webviews, so it registers an overlay (hides only what it covers).
// Tor Spaces show the onion mark in Tor purple instead of a color dot.
export function WorkspaceSwitcher({
  workspaces,
  activeId,
  onSwitch,
  onNew,
  onNewTor,
  onImportChrome,
  onRename,
  onRemove,
}: {
  workspaces: Workspace[];
  activeId: string;
  onSwitch: (id: string) => void;
  onNew: () => void;
  onNewTor: () => void;
  onImportChrome: () => void;
  onRename: (id: string, name: string) => void;
  onRemove: (id: string) => void;
}) {
  const [open, setOpen] = useState(false);
  const [editing, setEditing] = useState<string | null>(null);
  const menuRef = useRef<HTMLDivElement>(null);
  useOverlay(open, menuRef);

  const active = workspaces.find((w) => w.id === activeId) ?? workspaces[0];

  return (
    <div className="relative shrink-0">
      <button
        onClick={() => setOpen((o) => !o)}
        title="Browser space (of the focused browser)"
        className="flex h-7 items-center gap-1.5 rounded-md border border-border bg-background/40 px-2 text-[11px] font-medium text-foreground/85 hover:bg-background"
      >
        <Icon icon={Icons.globe} size={12} className="shrink-0 text-muted-foreground" />
        {isTorSpace(active) ? (
          <span style={{ color: TOR_PURPLE }}>
            <TorGlyph size={11} />
          </span>
        ) : (
          <span className="h-2.5 w-2.5 shrink-0 rounded-full" style={{ backgroundColor: active?.color }} />
        )}
        <span className="max-w-[120px] truncate">{active?.name}</span>
        <Icon icon={Icons.chevron} size={10} className="rotate-90 opacity-60" />
      </button>

      {open && (
        <>
          <div className="fixed inset-0 z-40" onClick={() => setOpen(false)} />
          <div
            ref={menuRef}
            className="absolute right-0 top-full z-50 mt-1 w-60 overflow-hidden rounded-lg border border-border bg-popover py-1 shadow-2xl"
          >
            <div className="px-2 pb-1 pt-0.5 text-[10px] uppercase tracking-wide text-muted-foreground">
              Workspaces
            </div>
            {workspaces.map((w) => (
              <div
                key={w.id}
                className={cn(
                  "group/ws flex items-center gap-2 px-2 py-1 text-[13px]",
                  w.id === activeId ? "bg-accent/60" : "hover:bg-accent/40"
                )}
              >
                <button
                  onClick={() => {
                    onSwitch(w.id);
                    setOpen(false);
                  }}
                  className="flex min-w-0 flex-1 items-center gap-2 text-left"
                >
                  {isTorSpace(w) ? (
                    <span style={{ color: TOR_PURPLE }}>
                      <TorGlyph size={11} />
                    </span>
                  ) : (
                    <span className="h-2.5 w-2.5 shrink-0 rounded-full" style={{ backgroundColor: w.color }} />
                  )}
                  {editing === w.id ? (
                    <input
                      autoFocus
                      defaultValue={w.name}
                      onFocus={(e) => e.target.select()}
                      onClick={(e) => e.stopPropagation()}
                      onBlur={(e) => {
                        onRename(w.id, e.target.value);
                        setEditing(null);
                      }}
                      onKeyDown={(e) => {
                        if (e.key === "Enter") (e.target as HTMLInputElement).blur();
                        else if (e.key === "Escape") setEditing(null);
                        e.stopPropagation();
                      }}
                      className="min-w-0 flex-1 bg-transparent outline-none"
                    />
                  ) : (
                    <span className="truncate">{w.name}</span>
                  )}
                  {w.source && <span className="shrink-0 text-[9px] text-muted-foreground">chrome</span>}
                  {isTorSpace(w) && (
                    <span className="shrink-0 text-[9px]" style={{ color: TOR_PURPLE }}>
                      tor
                    </span>
                  )}
                </button>
                <button
                  title="Rename"
                  onClick={() => setEditing(w.id)}
                  className="shrink-0 rounded p-0.5 text-muted-foreground opacity-0 hover:text-foreground group-hover/ws:opacity-100"
                >
                  <Icon icon={Icons.settings} size={11} />
                </button>
                {w.id !== DEFAULT_WS_ID && (
                  <button
                    title="Delete workspace"
                    onClick={() => onRemove(w.id)}
                    className="shrink-0 rounded p-0.5 text-muted-foreground opacity-0 hover:text-destructive group-hover/ws:opacity-100"
                  >
                    <Icon icon={Icons.close} size={11} />
                  </button>
                )}
              </div>
            ))}
            <div className="my-1 border-t border-border/60" />
            <button
              onClick={() => {
                onNew();
                setOpen(false);
              }}
              className="flex w-full items-center gap-2 px-2 py-1 text-[13px] text-foreground/85 hover:bg-accent/40"
            >
              <Icon icon={Icons.fontPlus} size={12} /> New workspace
            </button>
            <button
              onClick={() => {
                onNewTor();
                setOpen(false);
              }}
              title={TOR_NOTE}
              className="flex w-full items-start gap-2 px-2 py-1 text-left text-[13px] text-foreground/85 hover:bg-accent/40"
            >
              <span className="mt-0.5" style={{ color: TOR_PURPLE }}>
                <TorGlyph size={12} />
              </span>
              <span className="min-w-0">
                <span className="block">New Tor Space (Tor routing)</span>
                <span className="block text-[10px] leading-snug text-muted-foreground">{TOR_NOTE}</span>
              </span>
            </button>
            <button
              onClick={() => {
                onImportChrome();
                setOpen(false);
              }}
              className="flex w-full items-center gap-2 px-2 py-1 text-[13px] text-foreground/85 hover:bg-accent/40"
            >
              <Icon icon={Icons.globe} size={12} /> Import from Chrome…
            </button>
          </div>
        </>
      )}
    </div>
  );
}

export { WS_COLORS };
