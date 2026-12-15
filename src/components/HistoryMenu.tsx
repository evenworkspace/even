import { withCombo } from "@/lib/shortcuts";
import { useMemo, useRef, useState } from "react";
import { Icon, Icons } from "@/components/icons";
import { Favicon } from "@/components/Favicon";
import { useOverlay } from "@/lib/overlay";
import { useHistory, clearHistory, removeVisit, type Visit } from "@/lib/history";

// Toolbar dropdown listing pages visited in the in-app browser. Searchable;
// click an entry to open it in a new tab.

function ago(ts: number): string {
  const s = Math.floor((Date.now() - ts) / 1000);
  if (s < 60) return "just now";
  const m = Math.floor(s / 60);
  if (m < 60) return `${m}m ago`;
  const h = Math.floor(m / 60);
  if (h < 24) return `${h}h ago`;
  const d = Math.floor(h / 24);
  return `${d}d ago`;
}

function host(url: string): string {
  try {
    return new URL(url).hostname.replace(/^www\./, "");
  } catch {
    return url;
  }
}

function HistoryFavicon({ url }: { url: string }) {
  return <Favicon url={url} size={14} />;
}

export function HistoryMenu({ wsId, onOpen }: { wsId: string; onOpen: (url: string) => void }) {
  const [open, setOpen] = useState(false);
  const [q, setQ] = useState("");
  const menuRef = useRef<HTMLDivElement>(null);
  const history = useHistory(wsId);

  // Hide only the native webview area this dropdown covers.
  useOverlay(open, menuRef);

  const close = () => {
    setOpen(false);
    setQ("");
  };

  const filtered = useMemo(() => {
    const term = q.trim().toLowerCase();
    if (!term) return history;
    return history.filter((v: Visit) => (v.title + " " + v.url).toLowerCase().includes(term));
  }, [q, history]);

  return (
    <div className="relative">
      <button
        title={withCombo("History", "browser-history")}
        data-even-ui="browser-history"
        onClick={() => setOpen((v) => !v)}
        className={
          "rounded p-1 hover:bg-accent " +
          (open ? "text-primary" : "text-muted-foreground hover:text-foreground")
        }
      >
        <Icon icon={Icons.sessions} size={15} />
      </button>
      {open && (
        <>
          <div className="fixed inset-0 z-40" onMouseDown={close} />
          <div
            ref={menuRef}
            className="absolute right-0 top-full z-50 mt-1 flex max-h-[70vh] w-80 flex-col overflow-hidden rounded border border-border bg-popover shadow-xl"
          >
            <div className="flex items-center gap-2 border-b border-border px-2 py-1.5">
              <Icon icon={Icons.search} size={13} className="shrink-0 text-muted-foreground" />
              <input
                autoFocus
                value={q}
                onChange={(e) => setQ(e.target.value)}
                placeholder="Search history"
                spellCheck={false}
                className="h-5 w-full min-w-0 bg-transparent text-[11px] text-foreground/90 outline-none placeholder:text-muted-foreground"
              />
            </div>
            <div className="min-h-0 flex-1 overflow-y-auto py-1">
              {filtered.length === 0 && (
                <div className="px-3 py-2 text-[11px] text-muted-foreground">
                  {history.length === 0 ? "No history yet." : "No matches."}
                </div>
              )}
              {filtered.map((v) => (
                <div
                  key={v.url + v.ts}
                  className="group/h flex items-center gap-2 px-2.5 py-1 text-[11px] hover:bg-accent"
                >
                  <button
                    onClick={() => {
                      onOpen(v.url);
                      close();
                    }}
                    title={v.url}
                    className="flex min-w-0 flex-1 items-center gap-2 text-left"
                  >
                    <HistoryFavicon url={v.url} />
                    <span className="min-w-0 flex-1 truncate text-foreground/90">
                      {v.title || host(v.url)}
                    </span>
                    <span className="shrink-0 text-[10px] text-muted-foreground">{ago(v.ts)}</span>
                  </button>
                  <button
                    onClick={() => removeVisit(wsId, v.url, v.ts)}
                    title="Remove"
                    className="shrink-0 rounded p-0.5 text-muted-foreground opacity-0 hover:bg-accent hover:text-foreground group-hover/h:opacity-100"
                  >
                    <Icon icon={Icons.close} size={10} />
                  </button>
                </div>
              ))}
            </div>
            {history.length > 0 && (
              <button
                onClick={() => clearHistory(wsId)}
                className="flex items-center gap-2 border-t border-border px-3 py-1.5 text-[11px] text-muted-foreground hover:bg-accent hover:text-destructive"
              >
                <Icon icon={Icons.close} size={11} /> Clear history
              </button>
            )}
          </div>
        </>
      )}
    </div>
  );
}
