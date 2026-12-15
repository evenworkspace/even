import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Icon, Icons } from "@/components/icons";
import { useEscape, useOverlay } from "@/lib/overlay";
import { IS_MAC } from "@/lib/shortcuts";
import { plainError } from "@/lib/plainError";

// A profile from any Chromium-based browser (Chrome, Brave, Edge, Vivaldi, …).
// `browser` is the display name; `dir` the absolute profile directory.
export type BrowserProfile = { browser: string; dir: string; name: string };

// `access_blocked` = a browser's data dir is present but unreadable. On macOS
// that means Even lacks Full Disk Access (the data dirs are TCC-protected).
type ProfileScan = { profiles: BrowserProfile[]; access_blocked: boolean };

// Lists the browser profiles found on this machine and lets the user import one
// into a new workspace (cookies + bookmarks + history). The heavy lifting is in
// the backend `browser_import` command, run by the caller's `onImport`.
export function ImportChromeDialog({
  onClose,
  onImport,
}: {
  onClose: () => void;
  onImport: (profile: BrowserProfile) => void | Promise<void>;
}) {
  const [profiles, setProfiles] = useState<BrowserProfile[] | null>(null);
  const [blocked, setBlocked] = useState(false);
  const [err, setErr] = useState("");
  const [busy, setBusy] = useState<string | null>(null);
  useOverlay(true);
  useEscape(onClose);

  useEffect(() => {
    // The profile scan + bookmarks/history import work on every OS. Only the
    // login import (cookie/password decryption) is macOS-only: Chromium on
    // Windows now app-binds its cookie key, so logins there need real DPAPI/
    // elevation work. The dialog notes that difference below.
    invoke<ProfileScan>("browser_profiles")
      .then((r) => {
        setProfiles(r.profiles);
        setBlocked(r.access_blocked);
      })
      .catch((e) => {
        setProfiles([]);
        setErr(plainError(e));
      });
  }, []);

  const pick = async (p: BrowserProfile) => {
    setBusy(p.dir);
    setErr("");
    try {
      await onImport(p);
      onClose();
    } catch (e) {
      setErr(plainError(e));
      setBusy(null);
    }
  };

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 backdrop-blur-sm"
      onMouseDown={onClose}
    >
      <div
        className="flex max-h-[80vh] w-[460px] flex-col overflow-hidden rounded-xl border border-border bg-popover shadow-2xl"
        onMouseDown={(e) => e.stopPropagation()}
      >
        <div className="flex items-center gap-2 border-b border-border px-3 py-2.5">
          <Icon icon={Icons.globe} size={16} className="text-primary" />
          <span className="text-sm font-medium text-foreground">Import from a browser</span>
          <button
            onClick={onClose}
            className="ml-auto rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground"
          >
            <Icon icon={Icons.close} size={14} />
          </button>
        </div>

        <div className="flex flex-col gap-1 overflow-y-auto p-2">
          <p className="px-2 py-1 text-[11px] leading-relaxed text-muted-foreground">
            {IS_MAC
              ? "Pick a profile from a Chromium browser (Chrome, Brave, Edge, …) to copy into a new workspace: cookies (logins), bookmarks and history. Your browser may prompt for keychain access."
              : "Pick a profile from a Chromium browser (Chrome, Brave, Edge, …) to copy its bookmarks and history into a new workspace. Logins (cookies and passwords) can't be imported on this OS yet, so you'll sign in to sites once."}
          </p>
          {profiles === null && (
            <p className="px-2 py-3 text-xs text-muted-foreground">Looking for browser profiles…</p>
          )}
          {blocked && (
            <div className="mx-1 my-1 rounded-md border border-border bg-muted/40 px-3 py-2.5">
              <p className="text-xs leading-relaxed text-foreground/80">
                {IS_MAC
                  ? "macOS is blocking Even from reading your browsers' data. Grant Even Full Disk Access, then quit and reopen Even to import your profiles."
                  : "Even couldn't read your browser's data. Close the browser completely, then try again."}
              </p>
              {IS_MAC && (
                <button
                  onClick={() => void invoke("open_full_disk_access")}
                  className="mt-2 rounded-md bg-primary px-2.5 py-1.5 text-xs font-medium text-primary-foreground hover:opacity-90"
                >
                  Open Full Disk Access settings
                </button>
              )}
            </div>
          )}
          {profiles?.length === 0 && !blocked && (
            <p className="px-2 py-3 text-xs text-muted-foreground">No Chromium browser profiles found.</p>
          )}
          {profiles?.map((p) => (
            <button
              key={`${p.browser}:${p.dir}`}
              onClick={() => pick(p)}
              disabled={!!busy}
              className="flex items-center gap-2 rounded-md px-2 py-2 text-left text-sm text-foreground/85 hover:bg-accent disabled:opacity-50"
            >
              <span className="shrink-0 rounded bg-muted px-1.5 py-0.5 text-[10px] font-medium text-muted-foreground">
                {p.browser}
              </span>
              <span className="min-w-0 flex-1 truncate">{p.name}</span>
              {busy === p.dir && (
                <span className="shrink-0 text-[11px] text-muted-foreground">importing…</span>
              )}
            </button>
          ))}
          {err && <p className="px-2 py-1 text-[11px] leading-relaxed text-destructive">{err}</p>}
        </div>
      </div>
    </div>
  );
}
