import { useEffect, useMemo, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { Icon, Icons } from "@/components/icons";
import { IntegrationLogo } from "@/integrations/logos";
import { MinimizedPill } from "@/components/MinimizedPill";
import { monogram } from "@/integrations/docker/logo";
import { useOverlayRef } from "@/lib/overlay";
import { openInEvenBrowser } from "@/lib/openInBrowser";
import { packRecommendedConnectors, type InstalledPackGroup } from "@/lib/market";
import { ConnectAccounts } from "@/components/ConnectAccounts";

// The full Even Connect catalog, browsed in a modal (mirrors the Even Stacks
// launcher). The sidebar section only lists *connected* services; everything
// connectable lives here. Real brand logos per card (Simple Icons slug, else
// the domain favicon, else a monogram). "Connect" hands off to the secure key
// dialog. The modal minimizes (keeping its state) so the user can read the
// browser without losing where they were.

export type ConnectAccount = {
  id: string;
  label: string;
  createdAt?: number;
  connected: boolean;
  default: boolean;
};

export type ConnectService = {
  id: string;
  name: string;
  category: string;
  connected: boolean;
  // Connected accounts (a service can hold several); the default is the one
  // agents use when they name no account.
  accounts?: ConnectAccount[];
  defaultAccount?: string | null;
  hasIdentity?: boolean;
  authKind?: string;
  needsBaseUrl?: boolean;
  tools: number;
  toolNames?: string[];
  customTools?: number;
  hooksNeedReview?: boolean;
  domain?: string | null;
  logo?: string | null;
  useCase?: string | null;
  blurb?: string | null;
  docs?: string | null;
  connectPrompt?: string;
};

const AUTH_LABEL: Record<string, string> = {
  api_key: "API key",
  basic: "Username + key",
  multi: "Multiple keys",
  oauth2: "OAuth (your own app)",
};

// A service's brand mark: Simple Icons slug, then the domain favicon, then a
// colored monogram. Real logos, the way the marketing pages show them.
export function ConnectLogo({
  domain,
  logo,
  id,
  name,
  size = 22,
}: {
  domain?: string | null;
  logo?: string | null;
  id: string;
  name?: string;
  size?: number;
}) {
  const [err, setErr] = useState(false);
  const url = logo
    ? `https://cdn.simpleicons.org/${logo}`
    : domain
      ? `https://www.google.com/s2/favicons?domain=${domain}&sz=64`
      : "";
  if (err || !url) {
    const m = monogram(id, name);
    return (
      <span
        style={{
          display: "flex",
          width: size,
          height: size,
          alignItems: "center",
          justifyContent: "center",
          background: m.color + "22",
          color: m.color,
          fontWeight: 700,
          fontSize: Math.round(size * 0.62),
          borderRadius: 5,
        }}
      >
        {m.ch}
      </span>
    );
  }
  return (
    <img
      src={url}
      alt=""
      loading="lazy"
      referrerPolicy="no-referrer"
      onError={() => setErr(true)}
      style={{ width: size, height: size, objectFit: "contain" }}
    />
  );
}

function cat(s: string) {
  return (s || "other").replace(/(^|\s)\S/g, (c) => c.toUpperCase());
}

export function ConnectBrowseDialog({ onClose }: { onClose: () => void }) {
  const [services, setServices] = useState<ConnectService[]>([]);
  const [q, setQ] = useState("");
  // By id, so the detail view follows catalog reloads (accounts change under it).
  const [detailId, setDetailId] = useState<string | null>(null);
  const [minimized, setMinimized] = useState(false);
  const [busy, setBusy] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);

  const copyPrompt = (text: string) => {
    void navigator.clipboard?.writeText(text);
    setCopied(true);
    setTimeout(() => setCopied(false), 1500);
  };

  // Installed role packs pin their recommended connectors as groups up top.
  const [packGroups, setPackGroups] = useState<InstalledPackGroup[]>([]);

  const reload = () => {
    invoke<ConnectService[]>("connect_catalog").then(setServices).catch(() => {});
    packRecommendedConnectors().then(setPackGroups).catch(() => {});
  };
  useEffect(() => {
    reload();
    const on = () => reload();
    window.addEventListener("even-connect-changed", on);
    // Same event from the Rust side (agent hook mutations via the bridge).
    const un = listen("even-connect-changed", on);
    return () => {
      window.removeEventListener("even-connect-changed", on);
      void un.then((f) => f());
    };
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const detail = services.find((s) => s.id === detailId) ?? null;

  // Hide the browser webview while the modal is up; when minimized the backdrop
  // unmounts and the ref callback releases the overlay automatically.
  const overlayRef = useOverlayRef();

  const query = q.trim().toLowerCase();
  const filtered = useMemo(
    () =>
      query
        ? services.filter((s) =>
            `${s.name} ${s.blurb ?? ""} ${s.useCase ?? ""} ${s.id} ${s.category}`
              .toLowerCase()
              .includes(query)
          )
        : services,
    [services, query]
  );
  const groups = useMemo(() => {
    const m = new Map<string, ConnectService[]>();
    for (const s of [...filtered].sort((a, b) => a.name.localeCompare(b.name))) {
      const arr = m.get(s.category) ?? [];
      arr.push(s);
      m.set(s.category, arr);
    }
    const out: [string, ConnectService[]][] = [...m.entries()].sort((a, b) =>
      a[0].localeCompare(b[0])
    );
    // Installed role packs surface their recommended connectors as pinned
    // groups up top (the services also keep their normal category spots).
    for (const g of [...packGroups].reverse()) {
      const list = g.connectors
        .map((id) => filtered.find((s) => s.id === id))
        .filter((s): s is ConnectService => !!s);
      if (list.length) out.unshift([`Recommended for ${g.name}`, list]);
    }
    return out;
  }, [filtered, packGroups]);

  const connect = (s: ConnectService) => {
    setBusy(s.id);
    // Raises the secure ConnectKeyDialog (which opens the key page in the
    // browser and has its own resume-after-peek memory). Close the catalog so
    // the two never stack.
    void invoke("connect_begin", { service: s.id, addAccount: s.connected })
      .catch(() => {})
      .finally(() => {
        setBusy(null);
        onClose();
      });
  };
  const disconnect = (s: ConnectService) => {
    setBusy(s.id);
    void invoke("connect_disconnect", { service: s.id })
      .then(reload)
      .catch(() => {})
      .finally(() => setBusy(null));
  };
  // Open a URL in the browser and step aside (minimize) so it's readable.
  const peek = (url: string) => {
    openInEvenBrowser(url);
    setMinimized(true);
  };

  if (minimized) {
    return (
      <MinimizedPill
        label="Even Connect"
        sub={detail ? detail.name : "Browse services"}
        logo={<IntegrationLogo id="connect" size={14} />}
        onResume={() => setMinimized(false)}
        onClose={onClose}
      />
    );
  }

  return (
    <>
      <div
        ref={overlayRef}
        className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 backdrop-blur-sm"
        onMouseDown={onClose}
      >
        <div
          className="flex max-h-[80vh] w-[580px] flex-col overflow-hidden rounded-xl border border-border bg-popover shadow-2xl"
          onMouseDown={(e) => e.stopPropagation()}
        >
          <div className="flex items-center gap-2 border-b border-border px-4 py-3">
            <IntegrationLogo id="connect" size={18} className="shrink-0" />
            <div className="flex-1">
              <div className="text-sm font-semibold">Even Connect</div>
              <div className="text-[11px] text-muted-foreground">
                Connect a service once; every agent can use it. Keys stay on your device.
              </div>
            </div>
            <button
              onClick={() => setMinimized(true)}
              title="Minimize to read the browser"
              className="rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground"
            >
              <Icon icon={Icons.minimize} size={15} />
            </button>
            <button
              onClick={onClose}
              className="rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground"
            >
              <Icon icon={Icons.close} size={15} />
            </button>
          </div>

          <div className="min-h-0 flex-1 overflow-auto p-3">
            <input
              value={q}
              onChange={(e) => setQ(e.target.value)}
              placeholder="Search 1,000+ services… e.g. stripe, calendar, github"
              className="mb-3 h-8 w-full rounded border border-border bg-background px-2 text-[12px] text-foreground outline-none focus:border-primary"
            />
            {groups.map(([category, list]) => (
              <div key={category} className="mb-3">
                <div className="mb-1 px-1 text-[10px] font-semibold uppercase tracking-wide text-muted-foreground">
                  {cat(category)} <span className="text-muted-foreground/60">{list.length}</span>
                </div>
                <div className="grid grid-cols-2 gap-2">
                  {list.map((s) => (
                    <div
                      key={s.id}
                      className="flex items-center gap-2 rounded-lg border border-border bg-background/40 p-2"
                    >
                      <button
                        type="button"
                        onClick={() => {
                          setCopied(false);
                          setDetailId(s.id);
                        }}
                        title="Details"
                        className="flex min-w-0 flex-1 items-center gap-2 text-left"
                      >
                        <span className="grid h-9 w-9 shrink-0 place-items-center overflow-hidden rounded-md border border-border bg-white/5">
                          <ConnectLogo domain={s.domain} logo={s.logo} id={s.id} name={s.name} size={22} />
                        </span>
                        <span className="min-w-0 flex-1">
                          <span className="block truncate text-[12px] font-medium text-foreground/90">{s.name}</span>
                          <span className="block truncate text-[10px] text-muted-foreground">
                            {s.blurb || `${s.tools} tools`}
                          </span>
                        </span>
                      </button>
                      {s.connected ? (
                        <span
                          className="flex shrink-0 items-center gap-1 text-[10px] text-success"
                          title={(s.accounts ?? []).map((a) => a.label).join(", ")}
                        >
                          <span className="h-1.5 w-1.5 rounded-full bg-success" /> on
                          {(s.accounts?.length ?? 0) > 1 ? ` · ${s.accounts!.length}` : ""}
                        </span>
                      ) : (
                        <button
                          disabled={busy === s.id}
                          onClick={() => connect(s)}
                          data-even-ui={`connect-service-${s.id}`}
                          className="shrink-0 rounded bg-primary/15 px-2 py-1 text-[11px] text-foreground hover:bg-primary/25 disabled:opacity-50"
                        >
                          {busy === s.id ? "…" : "Connect"}
                        </button>
                      )}
                    </div>
                  ))}
                </div>
              </div>
            ))}
            {services.length === 0 ? (
              <p className="px-2 py-4 text-center text-[11px] text-muted-foreground">Loading…</p>
            ) : query && groups.length === 0 ? (
              <p className="px-2 py-5 text-center text-[11px] text-muted-foreground">
                Nothing matches “{q.trim()}”.
              </p>
            ) : null}
          </div>
        </div>
      </div>

      {detail && (
        <div
          className="fixed inset-0 z-[60] flex items-center justify-center bg-black/60 backdrop-blur-sm"
          onMouseDown={() => setDetailId(null)}
        >
          <div
            className="flex max-h-[82vh] w-[480px] flex-col overflow-hidden rounded-xl border border-border bg-popover shadow-2xl"
            onMouseDown={(e) => e.stopPropagation()}
          >
            <div className="flex items-start gap-3 border-b border-border p-4">
              <span className="grid h-12 w-12 shrink-0 place-items-center overflow-hidden rounded-lg border border-border bg-white/5">
                <ConnectLogo domain={detail.domain} logo={detail.logo} id={detail.id} name={detail.name} size={30} />
              </span>
              <div className="min-w-0 flex-1">
                <div className="text-sm font-semibold text-foreground">{detail.name}</div>
                <div className="text-[11px] text-muted-foreground">
                  {cat(detail.category)} · {detail.tools} tools
                  {detail.customTools ? ` (+${detail.customTools} custom)` : ""} ·{" "}
                  {AUTH_LABEL[detail.authKind || "api_key"]}
                </div>
                {detail.hooksNeedReview ? (
                  <div className="mt-0.5 text-[10.5px] text-amber-600 dark:text-amber-400">
                    Connector updated: ask an agent to run connect_hook_review("{detail.id}") to
                    merge your custom hooks.
                  </div>
                ) : null}
              </div>
              <button
                onClick={() => setDetailId(null)}
                className="rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground"
              >
                <Icon icon={Icons.close} size={15} />
              </button>
            </div>

            <div className="min-h-0 flex-1 overflow-auto p-4">
              {detail.useCase && (
                <div className="rounded-lg border border-primary/25 bg-primary/5 p-3">
                  <div className="mb-1 text-[10px] font-semibold uppercase tracking-wide text-primary">
                    What your agents can do
                  </div>
                  <p className="text-[12.5px] leading-relaxed text-foreground/85">{detail.useCase}</p>
                </div>
              )}
              {detail.toolNames?.length ? (
                <div className="mt-3">
                  <div className="mb-1.5 text-[10px] font-semibold uppercase tracking-wide text-muted-foreground">
                    Tools
                  </div>
                  <div className="flex flex-wrap gap-1">
                    {detail.toolNames.map((t) => (
                      <span
                        key={t}
                        className="rounded border border-border bg-background/60 px-1.5 py-0.5 font-mono text-[10px] text-foreground/75"
                      >
                        {t}
                      </span>
                    ))}
                  </div>
                </div>
              ) : null}
              {detail.connectPrompt && (
                <div className="mt-3 rounded-lg border border-primary/25 bg-primary/[0.04] p-3">
                  <div className="mb-1.5 flex items-center justify-between gap-2">
                    <span className="text-[10px] font-semibold uppercase tracking-wide text-primary">
                      Let an agent connect it
                    </span>
                    <button
                      onClick={() => copyPrompt(detail.connectPrompt!)}
                      title="Copy the prompt"
                      className="flex shrink-0 items-center gap-1 rounded border border-border px-1.5 py-0.5 text-[10.5px] text-muted-foreground hover:bg-accent hover:text-foreground"
                    >
                      <Icon icon={copied ? Icons.check : Icons.copy} size={12} />
                      {copied ? "Copied" : "Copy"}
                    </button>
                  </div>
                  <code className="block whitespace-pre-wrap break-words font-mono text-[11px] leading-relaxed text-foreground/80">
                    {detail.connectPrompt}
                  </code>
                  <p className="mt-1.5 text-[10px] leading-snug text-muted-foreground/80">
                    Paste into Claude Code, Codex, OpenCode, or any agent in Even to connect it hands-free.
                  </p>
                </div>
              )}
              {(detail.accounts?.length ?? 0) > 0 && (
                <div className="mt-3">
                  <div className="mb-1.5 text-[10px] font-semibold uppercase tracking-wide text-muted-foreground">
                    Accounts
                  </div>
                  <ConnectAccounts
                    service={detail}
                    onChanged={reload}
                    onAdd={() => {
                      setDetailId(null);
                      connect(detail);
                    }}
                  />
                  {(detail.accounts?.length ?? 0) > 1 && (
                    <p className="mt-1.5 text-[10.5px] leading-snug text-muted-foreground/80">
                      Agents use the default account unless they name another one.
                    </p>
                  )}
                </div>
              )}
              <p className="mt-3 text-[11px] leading-snug text-muted-foreground">
                Your keys live in your OS keychain; requests go straight from your machine
                to {detail.name}. Nothing transits Even's cloud.
              </p>
            </div>

            <div className="flex items-center gap-2 border-t border-border p-3">
              {detail.docs && (
                <button
                  onClick={() => peek(detail.docs!)}
                  className="rounded border border-border px-3 py-1.5 text-[12px] text-muted-foreground hover:bg-accent hover:text-foreground"
                >
                  API docs
                </button>
              )}
              <div className="ml-auto">
                {detail.connected ? (
                  <button
                    disabled={busy === detail.id}
                    onClick={() => disconnect(detail)}
                    className="rounded border border-border px-3 py-1.5 text-[12px] text-muted-foreground hover:bg-accent hover:text-destructive disabled:opacity-50"
                  >
                    {busy === detail.id
                      ? "…"
                      : (detail.accounts?.length ?? 0) > 1
                        ? "Disconnect all"
                        : "Disconnect"}
                  </button>
                ) : (
                  <button
                    disabled={busy === detail.id}
                    onClick={() => {
                      setDetailId(null);
                      connect(detail);
                    }}
                    data-even-ui={`connect-service-${detail.id}`}
                    className="rounded bg-primary px-3 py-1.5 text-[12px] font-medium text-primary-foreground hover:bg-primary/90 disabled:opacity-50"
                  >
                    {busy === detail.id ? "…" : "Connect"}
                  </button>
                )}
              </div>
            </div>
          </div>
        </div>
      )}
    </>
  );
}
