import { useEffect, useMemo, useState, type ReactNode } from "react";
import { Dialog, DialogContent, DialogDescription, DialogTitle } from "@/components/ui/dialog";
import { Icon, Icons, type IconKind } from "@/components/icons";
import { findSettings } from "@/lib/settingsSearch";
import { cn } from "@/lib/utils";

// Every setting in one window: categories on the left, a search over all of
// them. The rows come from SettingsMenu, which owns what they open.

export type SettingRow = {
  id: string;
  title: string;
  about: string;
  /** Other words people look for it by. */
  words?: string;
  /** How it stands now ("On", "2 updates"). */
  status?: string;
  control: ReactNode;
};
export type SettingGroup = { id: string; label: string; icon: IconKind; badge?: number; rows: SettingRow[] };

export function SettingsWindow({ open, onOpenChange, groups, openTo }: { open: boolean; onOpenChange: (v: boolean) => void; groups: SettingGroup[]; openTo?: string }) {
  const [at, setAt] = useState(groups[0].id);
  const [query, setQuery] = useState("");
  useEffect(() => {
    if (!open) return;
    setQuery("");
    if (openTo) setAt(openTo);
  }, [open, openTo]);
  const found = useMemo(() => findSettings(groups, query), [groups, query]);
  const searching = query.trim().length > 0;
  const shown = searching ? found : groups.filter((g) => g.id === at);

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent
        data-even-ui="settings-window"
        className="flex h-[min(560px,calc(100vh-4rem))] gap-0 overflow-hidden bg-popover p-0 sm:max-w-[780px]"
      >
        <DialogDescription className="sr-only">Every setting in Even, with search</DialogDescription>
        <div className="flex w-52 shrink-0 flex-col border-r border-border bg-sidebar p-3">
          <DialogTitle className="mb-3 px-1 text-sm font-semibold">Settings</DialogTitle>
          <label className="mb-2 flex h-8 items-center gap-2 rounded-md border border-border bg-background px-2">
            <Icon icon={Icons.search} size={13} className="shrink-0 text-muted-foreground" />
            <input
              autoFocus
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder="Search settings"
              aria-label="Search settings"
              className="min-w-0 flex-1 bg-transparent text-[12.5px] outline-none placeholder:text-muted-foreground"
            />
          </label>
          <nav aria-label="Settings categories" className="min-h-0 flex-1 space-y-0.5 overflow-y-auto">
            {groups.map((g) => {
              const on = !searching && g.id === at;
              return (
                <button
                  key={g.id}
                  aria-current={on ? "page" : undefined}
                  onClick={() => {
                    setQuery("");
                    setAt(g.id);
                  }}
                  className={cn(
                    "flex h-8 w-full items-center gap-2.5 rounded-md px-2 text-left text-[13px] text-sidebar-foreground outline-none transition-colors hover:bg-sidebar-accent/60 focus-visible:bg-sidebar-accent",
                    on && "bg-sidebar-accent text-sidebar-accent-foreground",
                  )}
                >
                  <Icon icon={g.icon} size={15} className="shrink-0 text-muted-foreground" />
                  <span className="min-w-0 flex-1 truncate">{g.label}</span>
                  {!!g.badge && (
                    <span className="rounded-full bg-primary px-1.5 text-[10px] font-semibold leading-4 text-primary-foreground">{g.badge}</span>
                  )}
                </button>
              );
            })}
          </nav>
        </div>
        <div className="min-w-0 flex-1 overflow-y-auto px-6 pb-6 pt-5">
          {shown.length === 0 && (
            <p className="pt-8 text-center text-[12.5px] text-muted-foreground">No setting matches “{query.trim()}”.</p>
          )}
          {shown.map((g) => (
            <section key={g.id} className="mb-5">
              <h3 className="mb-1 pr-8 text-[15px] font-semibold text-foreground">{g.label}</h3>
              {g.rows.map((r) => (
                <div key={r.id} data-even-ui={`settings-${r.id}`} className="flex items-center gap-4 border-b border-border py-3 last:border-0">
                  <div className="min-w-0 flex-1">
                    <div className="text-[13px] font-medium text-foreground">{r.title}</div>
                    <div className="mt-0.5 text-[12px] leading-snug text-muted-foreground">{r.about}</div>
                  </div>
                  {r.status && <span className="shrink-0 text-[12px] text-muted-foreground">{r.status}</span>}
                  <div className="shrink-0">{r.control}</div>
                </div>
              ))}
            </section>
          ))}
        </div>
      </DialogContent>
    </Dialog>
  );
}
