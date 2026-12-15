import { useEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Icon, Icons } from "@/components/icons";
import { plainError } from "@/lib/plainError";

// Even Passkeys (src-tauri/src/passkeys.rs): the passkeys Even's browser
// created, each confirmed with Touch ID on use. Listing never exposes keys.

export type PasskeyInfo = {
  id: string;
  rpId: string;
  userName: string;
  displayName: string;
  createdMs: number;
  lastUsedMs: number;
};

const when = (ms: number) => (ms ? new Date(ms).toLocaleDateString(undefined, { dateStyle: "medium" }) : "never");

export function PasskeysDialog({ open, onOpenChange }: { open: boolean; onOpenChange: (v: boolean) => void }) {
  const [items, setItems] = useState<PasskeyInfo[] | null>(null);
  const [error, setError] = useState("");
  const [confirm, setConfirm] = useState<string | null>(null);
  const [q, setQ] = useState("");

  useEffect(() => {
    if (!open) return;
    const load = () =>
      invoke<PasskeyInfo[]>("passkeys_list")
        .then((v) => {
          setItems(v);
          setError("");
        })
        .catch((e) => setError(plainError(e)));
    load();
    const un = listen("passkeys-changed", load);
    return () => void un.then((f) => f());
  }, [open]);

  const shown = useMemo(() => {
    const s = q.trim().toLowerCase();
    if (!items || !s) return items ?? [];
    return items.filter((p) => `${p.rpId} ${p.userName} ${p.displayName}`.toLowerCase().includes(s));
  }, [items, q]);

  const remove = async (id: string) => {
    try {
      await invoke("passkeys_delete", { id });
      setItems((v) => (v ?? []).filter((p) => p.id !== id));
    } catch (e) {
      setError(plainError(e));
    }
    setConfirm(null);
  };

  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="max-w-lg">
        <DialogHeader>
          <DialogTitle>Passkeys</DialogTitle>
          <DialogDescription>
            Passkeys you create in Even's browser. Each sign-in is confirmed with Touch ID or your Mac password.
            Passkeys saved in iCloud Keychain stay in your system browser.
          </DialogDescription>
        </DialogHeader>
        {items && items.length > 6 && (
          <input
            value={q}
            onChange={(e) => setQ(e.target.value)}
            placeholder="Search sites and accounts"
            className="h-8 w-full rounded-md border border-border bg-background px-2.5 text-[12px] outline-none"
          />
        )}
        {error && <p className="text-[12px] text-destructive">{error}</p>}
        <div className="max-h-[50vh] overflow-y-auto">
          {items === null && !error && <p className="py-6 text-center text-[12px] text-muted-foreground">Loading…</p>}
          {items && items.length === 0 && (
            <p className="py-6 text-center text-[12px] text-muted-foreground">
              No passkeys yet. When a site offers to create a passkey, Even saves it here.
            </p>
          )}
          {shown.map((p) => (
            <div key={p.id} className="flex items-center gap-3 border-b border-border/60 py-2.5 last:border-0">
              <Icon icon={Icons.key} size={15} className="shrink-0 text-muted-foreground" />
              <div className="min-w-0 flex-1">
                <div className="truncate text-[13px] font-medium">{p.rpId}</div>
                <div className="truncate text-[11px] text-muted-foreground">
                  {p.displayName && p.displayName !== p.userName ? `${p.displayName} · ` : ""}
                  {p.userName || "Account"} · last used {when(p.lastUsedMs)}
                </div>
              </div>
              {confirm === p.id ? (
                <div className="flex shrink-0 items-center gap-1.5">
                  <button
                    onClick={() => void remove(p.id)}
                    className="rounded-md bg-destructive px-2 py-1 text-[11px] font-medium text-destructive-foreground hover:bg-destructive/90"
                  >
                    Remove
                  </button>
                  <button
                    onClick={() => setConfirm(null)}
                    className="rounded-md px-2 py-1 text-[11px] text-muted-foreground hover:bg-accent"
                  >
                    Keep
                  </button>
                </div>
              ) : (
                <button
                  onClick={() => setConfirm(p.id)}
                  aria-label={`Remove the passkey for ${p.rpId}`}
                  title="Remove"
                  className="shrink-0 rounded p-1.5 text-muted-foreground hover:bg-accent hover:text-foreground"
                >
                  <Icon icon={Icons.trash} size={13} />
                </button>
              )}
            </div>
          ))}
        </div>
        {confirm && (
          <p className="text-[11px] text-muted-foreground">
            Removing it here does not remove it from the site. You will sign in another way next time.
          </p>
        )}
      </DialogContent>
    </Dialog>
  );
}
