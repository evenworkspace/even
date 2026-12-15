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
  normalizeTheme,
  validateTheme,
} from "@/lib/themes/engine";
import { even } from "@/lib/themes/presets/even";
import { loadFxEnabled, resolveFx, setFxEnabled, type ResolvedEffect } from "@/lib/themes/fx";
import { resolveComponents } from "@/lib/themes/components";
import type { Theme } from "@/lib/themes/types";
import { plainError } from "@/lib/plainError";

const EFFECT_LABEL: Record<ResolvedEffect["name"], string> = {
  snow: "Snow",
  rain: "Rain",
  stars: "Stars",
  embers: "Embers",
  confetti: "Confetti",
  bokeh: "Bokeh",
  scanlines: "Scanlines",
  grain: "Film grain",
};

// Fixed scatter so every card hints its effect the same way on each render.
const HINT_DOTS = [
  [8, 30], [22, 62], [35, 18], [47, 78], [58, 40], [70, 12], [82, 66], [91, 34], [15, 88], [64, 90], [40, 50], [77, 84],
];

// A still, miniature version of the theme's effect for the gallery card.
function EffectHint({ effect }: { effect: ResolvedEffect }) {
  const c = effect.colors;
  // Previews are small, so lift the opacity a little to make the hint legible.
  const op = Math.min(0.6, effect.opacity * 2.4);
  if (effect.name === "scanlines") {
    return (
      <div
        className="pointer-events-none absolute inset-0"
        style={{ opacity: op, backgroundImage: `repeating-linear-gradient(to bottom, ${c[0]} 0 1px, transparent 1px 3px)` }}
      />
    );
  }
  if (effect.name === "grain") {
    return (
      <div
        className="pointer-events-none absolute inset-0"
        style={{
          opacity: op,
          backgroundImage: `radial-gradient(${c[0]} 0.5px, transparent 0.6px)`,
          backgroundSize: "3px 3px",
        }}
      />
    );
  }
  return (
    <div className="pointer-events-none absolute inset-0">
      {HINT_DOTS.map(([x, y], i) => {
        const color = c[i % c.length];
        const base = { left: `${x}%`, top: `${y}%`, opacity: op, background: color } as const;
        if (effect.name === "bokeh")
          return i < 4 ? (
            <span key={i} className="absolute h-6 w-6 rounded-full blur-[3px]" style={{ ...base, opacity: op * 0.6 }} />
          ) : null;
        if (effect.name === "rain")
          return <span key={i} className="absolute h-2 w-px rotate-12" style={base} />;
        if (effect.name === "confetti")
          return <span key={i} className="absolute h-[2px] w-1" style={{ ...base, transform: `rotate(${i * 37}deg)` }} />;
        return <span key={i} className={cn("absolute rounded-full", i % 3 ? "h-[2px] w-[2px]" : "h-[3px] w-[3px]")} style={base} />;
      })}
    </div>
  );
}

// "Theme effects" setting: motion and particles. Gradients are not affected.
function FxToggle() {
  const [on, setOn] = useState(loadFxEnabled);
  return (
    <button
      type="button"
      role="switch"
      aria-checked={on}
      data-even-ui="theme-effects-toggle"
      onClick={() => {
        setFxEnabled(!on);
        setOn(!on);
      }}
      title="Motion backgrounds and ambient effects. Gradients stay on."
      className="flex shrink-0 items-center gap-2 rounded-md px-1.5 py-1 text-[12px] text-foreground hover:bg-accent"
    >
      Theme effects
      <span
        className={cn(
          "relative h-4 w-7 rounded-full border transition-colors",
          on ? "border-primary bg-primary" : "border-border bg-muted",
        )}
      >
        <span
          className={cn(
            "absolute top-1/2 h-3 w-3 -translate-y-1/2 rounded-full transition-[left]",
            on ? "left-[13px] bg-primary-foreground" : "left-px bg-muted-foreground",
          )}
        />
      </span>
    </button>
  );
}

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
  // The gallery shows the dark variant, so show its surfaces and effect too.
  const fx = resolveFx(theme).dark;
  const comp = resolveComponents(theme);
  const btn = theme.components?.buttons;
  const appImage = [fx.motion?.css, fx.surfaces.app].filter(Boolean).join(",") || undefined;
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
        style={{
          backgroundColor: p.background,
          backgroundImage: appImage,
          borderColor: p.border,
          borderRadius: `min(${theme.radius}, 0.5rem)`,
        }}
      >
        {fx.effect && <EffectHint effect={fx.effect} />}
        <div
          className="relative flex h-5 items-center gap-1 px-2"
          style={{ backgroundColor: p.sidebar, backgroundImage: fx.surfaces.titlebar, borderBottom: `1px solid ${p.border}` }}
        >
          <span className="h-1.5 w-1.5 rounded-full" style={{ background: p.destructive }} />
          <span className="h-1.5 w-1.5 rounded-full" style={{ background: p.warning }} />
          <span className="h-1.5 w-1.5 rounded-full" style={{ background: p.success }} />
        </div>
        <div className="flex gap-1.5 p-2">
          <span
            className="px-2 py-1 text-[9px] font-semibold"
            style={{
              backgroundColor: p.primary,
              backgroundImage: comp?.dark.fills.primary.css ?? undefined,
              color: p["primary-foreground"],
              borderRadius: btn?.shape === "pill" ? 999 : btn?.shape === "sharp" || btn?.shape === "slant" ? 0 : theme.radius,
              transform: btn?.shape === "slant" ? "skewX(-10deg)" : undefined,
              boxShadow: comp?.dark.glow?.shadow,
              fontFamily: btn?.font === "display" ? (theme.fonts.display ?? theme.fonts.sans) : theme.fonts.sans,
              textTransform: theme.controls?.transform,
              letterSpacing: theme.controls?.tracking,
            }}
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
          <div className="truncate text-[12px] font-medium" style={{ fontFamily: theme.fonts.display ?? theme.fonts.sans }}>
            {theme.name}
          </div>
          {theme.author && <div className="truncate text-[10px] text-muted-foreground">{theme.author}</div>}
        </div>
        {(fx.effect || fx.motion) && (
          <span className="ml-auto mr-1 shrink-0 truncate rounded border border-border/70 px-1 py-px text-[9px] text-muted-foreground">
            {fx.effect ? EFFECT_LABEL[fx.effect.name] : "Motion"}
          </span>
        )}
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
    const list = (Array.isArray(parsed) ? parsed : [parsed]).map(normalizeTheme);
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
        setImportErr(`Could not save the themes: ${plainError(e)}`);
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
    { key: "ambient", label: "Ambient" },
    { key: "custom", label: "Custom" },
  ];

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="w-[calc(100vw-2rem)] max-w-3xl! gap-0 overflow-hidden p-0">
        <DialogHeader className="flex-row items-center gap-3 space-y-0 border-b border-border px-5 py-3.5 pr-12">
          <div className="min-w-0 flex-1">
            <DialogTitle className="text-sm">Themes</DialogTitle>
            <DialogDescription className="text-[12px]">
              Restyle every surface of Even. Pick a design system or import your own.
            </DialogDescription>
          </div>
          <FxToggle />
        </DialogHeader>

        <ScrollArea className="max-h-[60vh]">
          <div className="space-y-5 p-5">
            {groups.map(({ key, label }) => {
              const list = themes.filter((t) => t.group === key);
              if (key !== "custom" && list.length === 0) return null;
              return (
                <div key={key}>
                  <div className="mb-2 text-[11px] font-medium text-muted-foreground">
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
                className="h-24 w-full resize-none rounded-md border border-input bg-transparent p-2 font-mono text-[11px] outline-none"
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
