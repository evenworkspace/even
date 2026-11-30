import { useEffect, useRef, useState } from "react";
import { Icon, Icons } from "@/components/icons";
import { Button } from "@/components/ui/button";
import { api, type FsEntry, type DirHit } from "@/lib/api";
import { cn } from "@/lib/utils";
import { useOverlay } from "@/lib/overlay";

// Pin a folder: a deep fuzzy search over folders under home (seeded with your
// pins + recent projects), or browse manually when the query is empty.
export function Finder({
  onClose,
  onPin,
  pinned = [],
}: {
  onClose: () => void;
  onPin: (path: string) => void;
  pinned?: string[];
}) {
  const [path, setPath] = useState<string>("");
  const [entries, setEntries] = useState<FsEntry[]>([]);
  const [query, setQuery] = useState("");
  const [results, setResults] = useState<DirHit[]>([]);
  const [sel, setSel] = useState(0);
  // Known folders (pins + recent projects) seed the search so they always rank.
  const extraRef = useRef<string[]>(pinned);
  const listRef = useRef<HTMLDivElement>(null);
  const searching = query.trim().length > 0;

  // This modal must show over every native webview.
  useOverlay(true);

  // Warm the folder index (so the first keystroke is instant) + gather seeds.
  useEffect(() => {
    void api.dirIndexWarm().catch(() => {});
    api
      .projects()
      .then((ps) => {
        extraRef.current = Array.from(new Set([...pinned, ...ps.map((p) => p.path)]));
      })
      .catch(() => {});
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  useEffect(() => {
    api.homeDir().then(setPath).catch(() => setPath("/"));
  }, []);

  // Browse listing (only when not searching).
  useEffect(() => {
    if (!path || searching) return;
    let live = true;
    api
      .listDir(path)
      .then((e) => live && setEntries(e))
      .catch(() => live && setEntries([]));
    return () => {
      live = false;
    };
  }, [path, searching]);

  // Debounced fuzzy search.
  useEffect(() => {
    const q = query.trim();
    if (!q) {
      setResults([]);
      return;
    }
    const t = window.setTimeout(() => {
      api
        .dirSearch(q, extraRef.current)
        .then((r) => {
          setResults(r);
          setSel(0);
        })
        .catch(() => setResults([]));
    }, 90);
    return () => window.clearTimeout(t);
  }, [query]);

  // Keep the selected result in view.
  useEffect(() => {
    listRef.current?.querySelector<HTMLElement>(`[data-i="${sel}"]`)?.scrollIntoView({ block: "nearest" });
  }, [sel]);

  const up = () =>
    setPath((p) => {
      // Strip the last segment, handling both `/` (unix) and `\` (Windows).
      const parent = p.replace(/[\\/]+[^\\/]+[\\/]*$/, "");
      if (/^[A-Za-z]:$/.test(parent)) return parent + "\\"; // "C:" -> "C:\"
      return parent || "/";
    });
  const dirs = entries.filter((e) => e.is_dir);
  const choose = (p: string) => {
    onPin(p);
    onClose();
  };

  const onKey = (e: React.KeyboardEvent) => {
    if (e.key === "Escape") {
      onClose();
      return;
    }
    if (!searching) return;
    if (e.key === "ArrowDown") {
      e.preventDefault();
      setSel((s) => Math.min(s + 1, results.length - 1));
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      setSel((s) => Math.max(s - 1, 0));
    } else if (e.key === "Enter") {
      e.preventDefault();
      const r = results[sel];
      if (r) choose(r.path);
    }
  };

  return (
    <div
      className="fixed inset-0 z-50 flex items-start justify-center bg-black/50 pt-[10vh] backdrop-blur-sm"
      onMouseDown={onClose}
    >
      <div
        className="flex max-h-[70vh] w-[560px] flex-col overflow-hidden rounded-xl border border-border bg-popover shadow-2xl"
        onMouseDown={(e) => e.stopPropagation()}
      >
        <div className="flex items-center gap-2 border-b border-border px-3 py-2.5">
          <span className="text-sm font-medium text-foreground">Pin a folder</span>
          <button
            onClick={onClose}
            className="ml-auto rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground"
          >
            <Icon icon={Icons.close} size={14} />
          </button>
        </div>

        {/* Search */}
        <div className="flex items-center gap-2 border-b border-border px-3 py-2">
          <Icon icon={Icons.search} size={14} className="shrink-0 text-muted-foreground" />
          <input
            autoFocus
            value={query}
            onChange={(e) => setQuery(e.target.value)}
            onKeyDown={onKey}
            placeholder="Search"
            className="flex-1 bg-transparent text-sm text-foreground outline-none placeholder:text-muted-foreground"
          />
          {searching && (
            <button
              onClick={() => setQuery("")}
              className="shrink-0 rounded p-0.5 text-muted-foreground hover:bg-accent hover:text-foreground"
              title="Clear"
            >
              <Icon icon={Icons.close} size={13} />
            </button>
          )}
        </div>

        {searching ? (
          /* Search results */
          <div ref={listRef} className="min-h-[200px] flex-1 overflow-auto p-1">
            {results.length === 0 ? (
              <p className="px-2 py-3 text-xs text-muted-foreground">No matching folders.</p>
            ) : (
              results.map((r, i) => (
                <button
                  key={r.path}
                  data-i={i}
                  onClick={() => choose(r.path)}
                  onMouseEnter={() => setSel(i)}
                  className={cn(
                    "flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left",
                    i === sel ? "bg-accent" : "hover:bg-accent/50"
                  )}
                >
                  <Icon icon={Icons.folder} size={15} className="shrink-0 text-muted-foreground" />
                  <span className="shrink-0 truncate text-sm text-foreground/90">{r.name}</span>
                  <span className="min-w-0 flex-1 truncate text-[11px] text-muted-foreground" dir="rtl">
                    {r.parent}
                  </span>
                </button>
              ))
            )}
          </div>
        ) : (
          /* Browse */
          <>
            <div className="flex items-center gap-1 border-b border-border px-2 py-1.5">
              <Button variant="ghost" size="icon-sm" title="Home" onClick={() => api.homeDir().then(setPath)}>
                <Icon icon={Icons.home} size={14} />
              </Button>
              <Button variant="ghost" size="sm" className="h-7 px-2" title="Up one level" onClick={up}>
                ..
              </Button>
              <span className="ml-1 truncate text-xs text-muted-foreground" dir="rtl">
                {path}
              </span>
            </div>
            <div className="min-h-[200px] flex-1 overflow-auto p-1">
              {dirs.length === 0 && (
                <p className="px-2 py-3 text-xs text-muted-foreground">No subfolders here.</p>
              )}
              {dirs.map((d) => (
                <button
                  key={d.path}
                  onClick={() => setPath(d.path)}
                  className="flex w-full items-center gap-2 rounded-md px-2 py-1.5 text-left text-sm text-foreground/85 hover:bg-accent"
                >
                  <Icon icon={Icons.folder} size={15} className="shrink-0 text-muted-foreground" />
                  <span className="truncate">{d.name}</span>
                  <Icon icon={Icons.chevron} size={12} className="ml-auto shrink-0 text-muted-foreground" />
                </button>
              ))}
            </div>
          </>
        )}

        <div className="flex items-center gap-2 border-t border-border px-3 py-2.5">
          <span className="flex-1 truncate text-[11px] text-muted-foreground">
            {searching ? "↑↓ to move · ↵ to pin" : path}
          </span>
          {!searching && (
            <Button size="sm" onClick={() => choose(path)}>
              Pin this folder
            </Button>
          )}
        </div>
      </div>
    </div>
  );
}
