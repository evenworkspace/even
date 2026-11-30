import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Icon, Icons } from "@/components/icons";
import { Button } from "@/components/ui/button";
import { useOverlay } from "@/lib/overlay";

const inputCls =
  "h-8 rounded border border-border bg-background px-2 text-sm text-foreground outline-none focus:border-primary";

type Info = { hasToken: boolean; paired: boolean; pairCode: string; running: boolean };

function Badge({ ok, label }: { ok: boolean; label: string }) {
  return (
    <span
      className={
        "flex items-center gap-1 rounded border px-1.5 py-0.5 " +
        (ok ? "border-primary/40 bg-primary/10 text-foreground" : "border-border text-muted-foreground")
      }
    >
      <Icon icon={ok ? Icons.check : Icons.dot} size={11} className={ok ? "text-primary" : ""} />
      {label}
    </span>
  );
}

// Telegram relay setup: paste a bot token, copy the pair code, watch it come
// alive. The relay process itself is supervised by the Rust backend.
export function MissionControlDialog({ onClose }: { onClose: () => void }) {
  const [info, setInfo] = useState<Info | null>(null);
  const [token, setToken] = useState("");
  const [busy, setBusy] = useState(false);
  const [copied, setCopied] = useState(false);
  useOverlay(true);

  const refresh = () =>
    invoke<Info>("relay_info")
      .then(setInfo)
      .catch(() => {});
  useEffect(() => {
    refresh();
    const t = setInterval(refresh, 2000); // reflect running/paired as they change
    return () => clearInterval(t);
  }, []);

  const saveToken = async () => {
    if (!token.trim()) return;
    setBusy(true);
    try {
      await invoke("relay_set_token", { token: token.trim() });
      setToken("");
      await refresh();
    } finally {
      setBusy(false);
    }
  };

  const copyCode = () => {
    if (!info?.pairCode) return;
    navigator.clipboard.writeText(info.pairCode).then(() => {
      setCopied(true);
      setTimeout(() => setCopied(false), 1200);
    });
  };

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 backdrop-blur-sm"
      onMouseDown={onClose}
    >
      <div
        className="flex max-h-[88vh] w-[480px] flex-col overflow-hidden rounded-xl border border-border bg-popover shadow-2xl"
        onMouseDown={(e) => e.stopPropagation()}
      >
        <div className="flex items-center gap-2 border-b border-border px-3 py-2.5">
          <Icon icon={Icons.agents} size={16} className="text-primary" />
          <span className="text-sm font-medium text-foreground">Mission Control</span>
          <button
            onClick={onClose}
            className="ml-auto rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground"
          >
            <Icon icon={Icons.close} size={14} />
          </button>
        </div>

        <div className="flex flex-col gap-3 overflow-y-auto p-4">
          <p className="text-[12px] leading-relaxed text-muted-foreground">
            Approve your agents' risky commands from Telegram. The relay runs on this machine
            (outbound-only — no public server), and Even keeps it alive.
          </p>

          <div className="flex flex-wrap gap-1.5 text-[11px]">
            <Badge ok={!!info?.hasToken} label={info?.hasToken ? "Token set" : "No token"} />
            <Badge ok={!!info?.paired} label={info?.paired ? "Paired" : "Not paired"} />
            <Badge ok={!!info?.running} label={info?.running ? "Relay running" : "Relay stopped"} />
          </div>

          <label className="flex flex-col gap-1 text-[11px] text-muted-foreground">
            1. Bot token (create a bot with @BotFather)
            <div className="flex gap-2">
              <input
                value={token}
                onChange={(e) => setToken(e.target.value)}
                placeholder={info?.hasToken ? "•••••••• (set — paste to replace)" : "123456:ABC-..."}
                spellCheck={false}
                className={inputCls + " flex-1"}
              />
              <Button size="sm" onClick={saveToken} disabled={busy || !token.trim()}>
                <Icon icon={Icons.key} size={13} /> Save
              </Button>
            </div>
          </label>

          <div className="flex flex-col gap-1 text-[11px] text-muted-foreground">
            2. DM your bot to pair this chat:
            <div className="flex items-center gap-2">
              <code className="rounded border border-border bg-background px-2 py-1 font-mono text-[13px] text-foreground">
                /pair {info?.pairCode || "……"}
              </code>
              <Button variant="ghost" size="sm" onClick={copyCode}>
                <Icon icon={copied ? Icons.check : Icons.copy} size={13} /> {copied ? "Copied" : "Copy"}
              </Button>
            </div>
            {info?.paired && <span className="text-[11px] text-primary">Paired — you're all set.</span>}
          </div>
        </div>

        <div className="flex items-center justify-end gap-2 border-t border-border px-3 py-2.5">
          <Button variant="ghost" size="sm" onClick={onClose}>
            Done
          </Button>
        </div>
      </div>
    </div>
  );
}
