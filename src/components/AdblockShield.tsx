import { useEffect, useRef, useState } from "react";
import { Shield01Icon } from "@hugeicons/core-free-icons";
import { Icon } from "@/components/icons";
import { api } from "@/lib/api";
import { useOverlay } from "@/lib/overlay";
import { cn } from "@/lib/utils";

// Browser-toolbar shield (Shields): a small menu with the per-site switch
// ("Shields off for this site": no blocking, hiding, scriptlets or URL cleanup
// on it) and the global ad blocker switch. Self-contained: reads + persists its
// state via the backend. `onSiteChange` reloads the tab so the change applies.
export function AdblockShield({ url, onSiteChange }: { url?: string; onSiteChange?: () => void }) {
  const [on, setOn] = useState(false);
  const [chunks, setChunks] = useState(0);
  const [site, setSite] = useState<{ host: string | null; off: boolean }>({ host: null, off: false });
  const [open, setOpen] = useState(false);
  const menuRef = useRef<HTMLDivElement>(null);
  const btnRef = useRef<HTMLButtonElement>(null);
  // The menu sits over the native webview: hide the area it covers while open.
  useOverlay(open, menuRef);

  useEffect(() => {
    api
      .adblockStatus()
      .then((s) => {
        setOn(s.enabled);
        setChunks(s.chunks);
      })
      .catch(() => {});
  }, [open]);

  useEffect(() => {
    if (!url) {
      setSite({ host: null, off: false });
      return;
    }
    let live = true;
    api
      .adblockSiteStatus(url)
      .then((s) => live && setSite(s))
      .catch(() => {});
    return () => {
      live = false;
    };
  }, [url]);

  const toggleAll = () => {
    const next = !on;
    setOn(next);
    void api.adblockSetEnabled(next).catch(() => {});
  };

  const toggleSite = () => {
    if (!url || !site.host) return;
    const enable = site.off;
    setSite({ ...site, off: !enable });
    void api
      .adblockSiteSet(url, enable)
      .then((s) => {
        setSite(s);
        onSiteChange?.();
      })
      .catch(() => {});
    setOpen(false);
  };

  const active = on && !site.off;
  const rect = btnRef.current?.getBoundingClientRect();

  return (
    <>
      <button
        ref={btnRef}
        onClick={() => setOpen((o) => !o)}
        title={
          !on
            ? "Shields off"
            : site.off
              ? `Shields off for ${site.host}`
              : `Shields on${chunks ? `: ${chunks} filter lists` : " (loading filter lists…)"}`
        }
        className={cn("rounded p-1 hover:bg-accent", active ? "text-primary" : "text-muted-foreground/60")}
      >
        <Icon icon={Shield01Icon} size={15} />
      </button>
      {open && rect && (
        <>
          <div className="fixed inset-0 z-40" onMouseDown={() => setOpen(false)} />
          <div
            ref={menuRef}
            className="fixed z-50 min-w-52 overflow-hidden rounded border border-border bg-popover py-1 text-[11px] text-popover-foreground shadow-xl"
            style={{ top: rect.bottom + 4, left: rect.left }}
          >
            {site.host && (
              <button
                className="flex w-full items-center justify-between gap-3 px-3 py-1 hover:bg-accent disabled:opacity-50"
                disabled={!on}
                onMouseDown={toggleSite}
              >
                <span className="truncate">Shields for {site.host}</span>
                <span className={site.off ? "text-muted-foreground" : "text-primary"}>{site.off ? "Off" : "On"}</span>
              </button>
            )}
            <button
              className="flex w-full items-center justify-between gap-3 px-3 py-1 hover:bg-accent"
              onMouseDown={toggleAll}
            >
              <span>Ad blocker (all sites)</span>
              <span className={on ? "text-primary" : "text-muted-foreground"}>{on ? "On" : "Off"}</span>
            </button>
          </div>
        </>
      )}
    </>
  );
}
