import { withCombo } from "@/lib/shortcuts";
import { useMemo, useRef, useState } from "react";
import { Icon, Icons } from "@/components/icons";
import { Favicon } from "@/components/Favicon";
import { useOverlay } from "@/lib/overlay";
import { useBookmarks, removeBookmark, type Bookmark } from "@/lib/bookmarks";

// Toolbar dropdown listing the active workspace's bookmarks. Searchable; click
// an entry to open it in a new tab.

function host(url: string): string {
  try {
    return new URL(url).hostname.replace(/^www\./, "");
  } catch {
    return url;
  }
}

function BFavicon({ url }: { url: string }) {
  return <Favicon url={url} size={14} />;
}

export function BookmarksMenu({ wsId, onOpen }: { wsId: string; onOpen: (url: string) => void }) {
  const [open, setOpen] = useState(false);
  const [q, setQ] = useState("");
  const menuRef = useRef<HTMLDivElement>(null);
  const bookmarks = useBookmarks(wsId);
  useOverlay(open, menuRef);

  const close = () => {
    setOpen(false);
    setQ("");
  };

  const filtered = useMemo(() => {
    const term = q.trim().toLowerCase();
    if (!term) return bookmarks;
    return bookmarks.filter((b: Bookmark) => (b.title + " " + b.url).toLowerCase().includes(term));
  }, [q, bookmarks]);

  return (
    <div className="relative">
      <button
        title={withCombo("Bookmarks", "browser-bookmarks")}
        data-even-ui="browser-bookmarks"
        onClick={() => setOpen((v) => !v)}
        className={
          "rounded p-1 hover:bg-accent " +
          (open ? "text-primary" : "text-muted-foreground hover:text-foreground")
        }
      >
        <Icon icon={Icons.bookmark} size={15} />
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
                placeholder="Search bookmarks"
                spellCheck={false}
                className="h-5 w-full min-w-0 bg-transparent text-[11px] text-foreground/90 outline-none placeholder:text-muted-foreground"
              />
            </div>
            <div className="min-h-0 flex-1 overflow-y-auto py-1">
              {filtered.length === 0 && (
                <div className="px-3 py-2 text-[11px] text-muted-foreground">
                  {bookmarks.length === 0 ? "No bookmarks in this workspace." : "No matches."}
                </div>
              )}
              {filtered.map((b) => (
                <div
                  key={b.url}
                  className="group/b flex items-center gap-2 px-2.5 py-1 text-[11px] hover:bg-accent"
                >
                  <button
                    onClick={() => {
                      onOpen(b.url);
                      close();
                    }}
                    title={b.url}
                    className="flex min-w-0 flex-1 items-center gap-2 text-left"
                  >
                    <BFavicon url={b.url} />
                    <span className="min-w-0 flex-1 truncate text-foreground/90">{b.title || host(b.url)}</span>
                  </button>
                  <button
                    onClick={() => removeBookmark(wsId, b.url)}
                    title="Remove bookmark"
                    className="shrink-0 rounded p-0.5 text-muted-foreground opacity-0 hover:bg-accent hover:text-foreground group-hover/b:opacity-100"
                  >
                    <Icon icon={Icons.close} size={10} />
                  </button>
                </div>
              ))}
            </div>
          </div>
        </>
      )}
    </div>
  );
}
