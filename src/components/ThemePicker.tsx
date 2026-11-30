import { useCallback, useEffect, useRef, useState } from "react";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { ScrollArea } from "@/components/ui/scroll-area";
import { Icon, Icons } from "@/components/icons";
import { useOverlay } from "@/lib/overlay";
import { cn } from "@/lib/utils";
import {
  allThemes,
  loadActiveThemeId,
  loadCustomThemes,
  saveCustomThemes,
  ThemeStoreFullError,
  setActiveTheme,
  validateTheme,
} from "@/lib/themes/engine";
import { even } from "@/lib/themes/presets/even";
import type { Theme } from "@/lib/themes/types";

// A theme card: swatch preview (uses the theme's DARK palette for a consistent
// gallery), the font name, a radius corner sample, and selection state.
function ThemeCard({
  theme,
  active,
  onSelect,
  onDelete,
}: {
  theme: Theme;
  active: boolean;
  onSelect: () => void;
  onDelete?: () => void;
}) {
  const p = theme.dark;
  return (
    <button
      onClick={onSelect}
      className={cn(
        "group relative flex flex-col gap-2 rounded-lg border p-2.5 text-left transition-colors",
        active ? "border-primary ring-1 ring-primary" : "border-border hover:border-muted-foreground/50",
      )}
    >
      {/* mini window preview */}
      <div
        className="relative h-20 w-full overflow-hidden rounded-md border"
        style={{ background: p.background, borderColor: p.border, borderRadius: `min(${theme.radius}, 0.5rem)` }}
      >
        <div className="flex h-5 items-center gap-1 px-2" style={{ background: p.sidebar, borderBottom: `1px solid ${p.border}` }}>
          <span className="h-1.5 w-1.5 rounded-full" style={{ background: p.destructive }} />
          <span className="h-1.5 w-1.5 rounded-full" style={{ background: p.warning }} />
          <span className="h-1.5 w-1.5 rounded-full" style={{ background: p.success }} />
        </div>
        <div className="flex gap-1.5 p-2">
          <span
            className="px-2 py-1 text-[9px] font-semibold"
            style={{ background: p.primary, color: p["primary-foreground"], borderRadius: theme.radius, fontFamily: theme.fonts.sans }}
          >
            Button
          </span>
          <span
            className="px-2 py-1 text-[9px]"
            style={{ background: p.secondary, color: p["secondary-foreground"], borderRadius: theme.radius, fontFamily: theme.fonts.sans }}
          >
            Aa
          </span>
        </div>
        <div className="flex gap-1 px-2">
          {[p.primary, p.accent, p.muted, p.info, p.success, p.warning].map((c, i) => (
            <span key={i} className="h-2 w-2 rounded-full" style={{ background: c }} />
          ))}
        </div>
      </div>
      <div className="flex items-center justify-between">
        <div className="min-w-0">
          <div className="truncate text-[12px] font-medium" style={{ fontFamily: theme.fonts.sans }}>
            {theme.name}
          </div>
          {theme.author && <div className="truncate text-[10px] text-muted-foreground">{theme.author}</div>}
        </div>
        {active && <Icon icon={Icons.check} size={14} className="shrink-0 text-primary" />}
      </div>
      {onDelete && (
        <span
          role="button"
          tabIndex={0}
          onClick={(e) => {
            e.stopPropagation();
            onDelete();
          }}
          className="absolute right-1.5 top-1.5 rounded p-0.5 text-muted-foreground opacity-0 hover:bg-black/30 hover:text-foreground group-hover:opacity-100"
          title="Delete custom theme"
        >
          <Icon icon={Icons.trash} size={12} />
        </span>
      )}
    </button>
  );
}

export function ThemePicker({ open, onOpenChange }: { open: boolean; onOpenChange: (v: boolean) => void }) {
  const [activeId, setActiveId] = useState(loadActiveThemeId);
  const [themes, setThemes] = useState<Theme[]>(allThemes);
  const [importErr, setImportErr] = useState<string | null>(null);
  const [importOpen, setImportOpen] = useState(false);
  const [importText, setImportText] = useState("");
  const fileRef = useRef<HTMLInputElement>(null);

  // The in-app browser / agent panes are native OS webviews painted over the
  // DOM, so a plain z-index can't lift this dialog above them. Register a
  // full-screen overlay while open so those webviews hide and the picker shows.
  useOverlay(open);

  // Refresh the list whenever the dialog opens (custom themes may have changed).
  useEffect(() => {
    if (open) {
      setThemes(allThemes());
      setActiveId(loadActiveThemeId());
    }
  }, [open]);

  const select = useCallback((id: string) => {
    setActiveTheme(id);
    setActiveId(id);
  }, []);

  // Accepts a single theme OR an array of them, so a downloaded pack installs in
  // one go rather than one file at a time. A pack is all-or-nothing: if any theme
  // in it is malformed, nothing is installed and the first problems are shown,
  // because half-installing a pack leaves no obvious way to tell what landed.
  const addCustom = useCallback((raw: string) => {
    let parsed: unknown;
    try {
      parsed = JSON.parse(raw);
    } catch {
      setImportErr("That is not valid JSON.");
      return;
    }
    const list = Array.isArray(parsed) ? parsed : [parsed];
    if (!list.length) {
      setImportErr("That file contains no themes.");
      return;
    }
    const problems: string[] = [];
    for (const [i, candidate] of list.entries()) {
      const errs = validateTheme(candidate);
      if (!errs.length) continue;
      const label = (candidate as Theme)?.name || (candidate as Theme)?.id || `#${i + 1}`;
      problems.push(list.length > 1 ? `${label}: ${errs[0]}` : errs.slice(0, 3).join(" "));
    }
    if (problems.length) {
      setImportErr(problems.slice(0, 3).join(" "));
      return;
    }
    const incoming = list.map((t) => ({ ...(t as Theme), group: "custom" as const }));
    // Re-importing a pack replaces its themes rather than duplicating them.
    const ids = new Set(incoming.map((t) => t.id));
    const kept = loadCustomThemes().filter((t) => !ids.has(t.id));
    try {
      saveCustomThemes([...kept, ...incoming]);
    } catch (e) {
      // A full store used to fail silently and look like success. Say what
      // happened, in numbers, and point at the way out.
      if (e instanceof ThemeStoreFullError) {
        const mb = (n: number) => `${(n / 1024 / 1024).toFixed(1)} MB`;
        setImportErr(
          `Not enough room to store ${incoming.length} theme${incoming.length === 1 ? "" : "s"}: ` +
            `they need ${mb(e.needed)} and this workspace is already using ${mb(e.used)}. ` +
            `Import fewer at a time, or remove some custom themes first.`,
        );
      } else {
        setImportErr(`Could not save the themes: ${String(e)}`);
      }
      return;
    }
    setThemes(allThemes());
    setImportErr(null);
    setImportText("");
    setImportOpen(false);
    // Selecting one of a hundred at random would be obnoxious; a single theme is
    // clearly what the user wants to see, a pack is something to browse.
    if (incoming.length === 1) select(incoming[0].id);
  }, [select]);

  const onFile = useCallback(
    (f: File | undefined) => {
      if (!f) return;
      f.text().then(addCustom).catch(() => setImportErr("Could not read that file."));
    },
    [addCustom],
  );

  const downloadTemplate = useCallback(() => {
    const tmpl = { ...even, id: "my-theme", name: "My Theme", group: "custom", author: "You", description: "A custom Even theme. Edit the values and import this file." };
    const blob = new Blob([JSON.stringify(tmpl, null, 2)], { type: "application/json" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = "even-theme-template.json";
    a.click();
    URL.revokeObjectURL(url);
  }, []);

  const groups: { key: Theme["group"]; label: string }[] = [
    { key: "design-system", label: "Design systems" },
    { key: "editor", label: "Editor themes" },
    { key: "custom", label: "Custom" },
  ];

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="w-[calc(100vw-2rem)] max-w-3xl! gap-0 overflow-hidden p-0">
        <DialogHeader className="border-b border-border px-5 py-3.5">
          <DialogTitle className="text-sm">Themes</DialogTitle>
          <DialogDescription className="text-[12px]">
            Restyle every surface of Even. Pick a design system or import your own.
          </DialogDescription>
        </DialogHeader>

        <ScrollArea className="max-h-[60vh]">
          <div className="space-y-5 p-5">
            {groups.map(({ key, label }) => {
              const list = themes.filter((t) => t.group === key);
              if (key !== "custom" && list.length === 0) return null;
              return (
                <div key={key}>
                  <div className="mb-2 text-[10px] font-medium uppercase tracking-wide text-muted-foreground">
                    {label}
                  </div>
                  {key === "custom" && list.length === 0 ? (
                    <p className="text-[12px] text-muted-foreground">
                      No custom themes yet. Import one below to get started.
                    </p>
                  ) : (
                    <div className="grid grid-cols-2 gap-3 sm:grid-cols-3">
                      {list.map((t) => (
                        <ThemeCard
                          key={t.id}
                          theme={t}
                          active={t.id === activeId}
                          onSelect={() => select(t.id)}
                          onDelete={
                            key === "custom"
                              ? () => {
                                  saveCustomThemes(loadCustomThemes().filter((x) => x.id !== t.id));
                                  if (activeId === t.id) select("even");
                                  setThemes(allThemes());
                                }
                              : undefined
                          }
                        />
                      ))}
                    </div>
                  )}
                </div>
              );
            })}
          </div>
        </ScrollArea>

        <div className="border-t border-border px-5 py-3">
          {importOpen ? (
            <div className="space-y-2">
              <textarea
                data-even-ui="theme-import-text"
                value={importText}
                onChange={(e) => setImportText(e.target.value)}
                placeholder="Paste a theme, or a whole pack, as JSON…"
                className="h-24 w-full resize-none rounded-md border border-input bg-transparent p-2 font-mono text-[11px] outline-none focus-visible:ring-2 focus-visible:ring-ring/50"
              />
              {importErr && <p className="text-[11px] text-destructive">{importErr}</p>}
              <div className="flex items-center gap-2">
                <button
                  data-even-ui="theme-import-confirm"
                  onClick={() => addCustom(importText)}
                  className="shrink-0 whitespace-nowrap rounded-md bg-primary px-3 py-1.5 text-[12px] font-medium text-primary-foreground hover:bg-primary/90"
                >
                  Import
                </button>
                <button
                  onClick={() => fileRef.current?.click()}
                  className="shrink-0 whitespace-nowrap rounded-md border border-border px-3 py-1.5 text-[12px] hover:bg-accent"
                >
                  Choose file…
                </button>
                <button
                  onClick={() => {
                    setImportOpen(false);
                    setImportErr(null);
                  }}
                  className="ml-auto text-[12px] text-muted-foreground hover:text-foreground"
                >
                  Cancel
                </button>
              </div>
            </div>
          ) : (
            <div className="flex items-center gap-2">
              <button
                data-even-ui="theme-import-open"
                onClick={() => setImportOpen(true)}
                className="flex shrink-0 items-center gap-1.5 whitespace-nowrap rounded-md bg-primary px-3 py-1.5 text-[12px] font-medium text-primary-foreground hover:bg-primary/90"
              >
                <Icon icon={Icons.download} size={13} /> Import themes
              </button>
              <button
                onClick={downloadTemplate}
                className="shrink-0 whitespace-nowrap rounded-md border border-border px-3 py-1.5 text-[12px] hover:bg-accent"
              >
                Download template
              </button>
              <span className="ml-auto min-w-0 truncate text-[11px] text-muted-foreground">
                Pair with Light / Dark in the top bar.
              </span>
            </div>
          )}
          <input
            ref={fileRef}
            type="file"
            accept="application/json,.json"
            className="hidden"
            onChange={(e) => onFile(e.target.files?.[0])}
          />
        </div>
      </DialogContent>
    </Dialog>
  );
}
