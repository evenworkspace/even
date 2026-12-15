import { useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Icon, Icons } from "@/components/icons";
import type { ConnectAccount, ConnectService } from "@/components/ConnectBrowseDialog";
import { plainError } from "@/lib/plainError";

// The accounts of one Even Connect service: each with its label, a default
// marker (or "Make default"), and its own Disconnect, plus "Add account".
// Used by the sidebar (compact) and the catalog's detail view. Agents use the
// default account unless they name another one.

export function connectAddAccount(s: ConnectService) {
  return invoke("connect_begin", { service: s.id, addAccount: true });
}

export function ConnectAccounts({
  service,
  compact = false,
  onChanged,
  onAdd,
}: {
  service: ConnectService;
  compact?: boolean;
  onChanged: () => void;
  // Replaces the default add flow (the catalog closes itself first so the key
  // dialog never stacks on it).
  onAdd?: () => void;
}) {
  const [busy, setBusy] = useState<string | null>(null);
  const [error, setError] = useState("");
  const accounts = service.accounts ?? [];
  const multi = accounts.length > 1;

  const run = (key: string, cmd: string, args: Record<string, unknown>) => {
    setBusy(key);
    setError("");
    void invoke(cmd, args)
      .then(onChanged)
      .catch((e) => setError(plainError(e)))
      .finally(() => setBusy(null));
  };
  const makeDefault = (a: ConnectAccount) =>
    run(`d:${a.id}`, "connect_set_default", { service: service.id, account: a.id });
  const disconnect = (a: ConnectAccount) =>
    run(`x:${a.id}`, "connect_disconnect", { service: service.id, account: a.id });

  const text = compact ? "text-[10.5px]" : "text-[12px]";
  const action = compact
    ? "shrink-0 rounded px-1 py-0.5 text-[10px] text-muted-foreground opacity-0 group-hover/acct:opacity-100"
    : "shrink-0 rounded border border-border px-2 py-0.5 text-[11px] text-muted-foreground hover:bg-accent";

  return (
    <div className={compact ? "flex flex-col" : "flex flex-col gap-1"}>
      {accounts.map((a) => (
        <div
          key={a.id}
          className={
            compact
              ? "group/acct flex items-center gap-1.5 rounded py-0.5 pl-1 hover:bg-accent/40"
              : "group/acct flex items-center gap-2 rounded-md border border-border bg-background/40 px-2.5 py-1.5"
          }
        >
          <span
            className={`h-1.5 w-1.5 shrink-0 rounded-full ${a.connected ? "bg-success" : "bg-muted-foreground/40"}`}
            title={a.connected ? "Connected" : "Credentials incomplete; reconnect this account"}
          />
          <span className={`min-w-0 flex-1 truncate ${text} text-foreground/85`} title={a.label}>
            {a.label}
          </span>
          {a.default && multi ? (
            compact ? (
              // Sidebar: icons only, so the account name keeps the width.
              <span className="shrink-0 px-0.5 text-primary" title="Default account: agents use it unless they name another">
                <Icon icon={Icons.star} size={11} />
              </span>
            ) : (
              <span
                className="flex shrink-0 items-center gap-0.5 rounded bg-primary/10 px-1 text-[10px] text-foreground/70"
                title="Agents use this account unless they name another"
              >
                <Icon icon={Icons.star} size={10} />
                default
              </span>
            )
          ) : null}
          {!a.default ? (
            <button
              disabled={busy !== null}
              onClick={() => makeDefault(a)}
              title="Make default (agents use the default account unless they name another)"
              aria-label="Make default"
              className={`${action} hover:text-foreground disabled:opacity-50`}
            >
              {busy === `d:${a.id}` ? "..." : compact ? <Icon icon={Icons.star} size={11} /> : "Make default"}
            </button>
          ) : null}
          <button
            disabled={busy !== null}
            onClick={() => disconnect(a)}
            title={`Disconnect ${a.label}`}
            aria-label="Disconnect"
            className={`${action} hover:text-destructive disabled:opacity-50`}
          >
            {busy === `x:${a.id}` ? "..." : compact ? <Icon icon={Icons.unlink} size={11} /> : "Disconnect"}
          </button>
        </div>
      ))}
      <button
        onClick={() =>
          onAdd ? onAdd() : void connectAddAccount(service).catch((e) => setError(plainError(e)))
        }
        data-even-ui={`connect-add-account-${service.id}`}
        className={
          compact
            ? "flex items-center gap-1 self-start rounded py-0.5 pl-1 text-[10px] text-muted-foreground hover:text-foreground"
            : "flex items-center gap-1 self-start rounded px-1 py-0.5 text-[11.5px] text-primary hover:underline"
        }
      >
        <Icon icon={Icons.fontPlus} size={compact ? 10 : 12} />
        Add account
      </button>
      {error ? <p className="px-1 text-[10.5px] leading-snug text-destructive">{error}</p> : null}
    </div>
  );
}
