import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { Icons } from "@/components/icons";
import { CollapsibleSection } from "@/components/CollapsibleSection";
import { IntegrationLogo } from "@/integrations/logos";
import { ConnectBrowseDialog, ConnectLogo, type ConnectService } from "@/components/ConnectBrowseDialog";
import { ConnectAccounts } from "@/components/ConnectAccounts";
import { useIntegrations } from "@/lib/integrations";

// The Even Connect surface in the left sidebar. The list shows only the services
// you have actually connected; everything connectable lives in the browse modal
// (raised by "+ Connect"), mirroring how Even Stacks keeps its full catalog in a
// launcher. Connecting a service runs the secure key flow (ConnectKeyDialog),
// with the key going straight to the OS keychain.

export function ConnectSection() {
  const { items } = useIntegrations();
  const enabled = items.some((i) => i.id === "even-connect" && i.enabled);
  const [services, setServices] = useState<ConnectService[]>([]);
  const [copied, setCopied] = useState("");
  const [browse, setBrowse] = useState(false);

  const reload = useCallback(() => {
    invoke<ConnectService[]>("connect_catalog").then(setServices).catch(() => {});
  }, []);
  useEffect(() => {
    reload();
    window.addEventListener("even-connect-changed", reload);
    // Same event from the Rust side: the runtime pings the bridge when an
    // agent adds/removes/merges custom hooks.
    const un = listen("even-connect-changed", reload);
    return () => {
      window.removeEventListener("even-connect-changed", reload);
      void un.then((f) => f());
    };
  }, [reload]);

  const copyPrompt = (s: ConnectService) => {
    if (!s.connectPrompt) return;
    void navigator.clipboard?.writeText(s.connectPrompt);
    setCopied(s.id);
    setTimeout(() => setCopied(""), 1400);
  };

  if (!enabled) return null;

  const connected = services.filter((s) => s.connected);
  if (!services.length) return null;

  return (
    <>
      <CollapsibleSection
        iconNode={<IntegrationLogo id="connect" size={15} className="shrink-0" />}
        icon={Icons.key}
        label="Connect"
        count={connected.length || undefined}
      >
        {/* header: connected summary + browse-all launcher */}
        <div className="flex items-center gap-1.5 px-2.5 py-1.5">
          <span className="min-w-0 flex-1 truncate text-[11px] text-muted-foreground">
            {connected.length
              ? `${connected.length} connected · ${services.length} available`
              : `${services.length} services available`}
          </span>
          <button
            onClick={() => setBrowse(true)}
            data-even-ui="connect-launcher"
            className="shrink-0 rounded bg-primary/15 px-2 py-0.5 text-[10.5px] font-medium text-foreground hover:bg-primary/25"
          >
            + Connect
          </button>
        </div>

        {connected.length === 0 ? (
          <p className="px-2.5 pb-1.5 text-[11px] leading-snug text-muted-foreground/80">
            No services connected yet. Click Connect to link one; your key stays in the
            OS keychain.
          </p>
        ) : (
          connected.map((s) => (
            <div key={s.id} className="group/svc flex rounded-md items-start gap-1.5 px-2.5 py-1.5 hover:bg-accent/40">
              <span className="mt-0.5 grid h-4 w-4 shrink-0 place-items-center overflow-hidden rounded">
                <ConnectLogo domain={s.domain} logo={s.logo} id={s.id} name={s.name} size={16} />
              </span>
              <div className="min-w-0 flex-1 leading-tight">
                <div className="truncate text-[11px] font-medium text-foreground/85">{s.name}</div>
                <div className="flex items-center gap-2 text-[10px] text-muted-foreground/70">
                  <span className="shrink-0">{s.tools} tools</span>
                  {s.customTools ? (
                    <span
                      className="shrink-0 rounded bg-primary/10 px-1 text-foreground/70"
                      title="Custom hooks added by your agents; they survive connector updates"
                    >
                      +{s.customTools} custom
                    </span>
                  ) : null}
                  {s.hooksNeedReview ? (
                    <span
                      className="shrink-0 rounded bg-amber-500/15 px-1 text-amber-600 dark:text-amber-400"
                      title="This connector updated; ask an agent to run connect_hook_review to merge your custom hooks"
                    >
                      review hooks
                    </span>
                  ) : null}
                  <button
                    title="Copy the connect prompt for any agent"
                    onClick={() => copyPrompt(s)}
                    className="shrink-0 rounded px-1 py-0.5 opacity-0 hover:text-foreground group-hover/svc:opacity-100"
                  >
                    {copied === s.id ? "Copied" : "Prompt"}
                  </button>
                </div>
                {/* Accounts: default marker, Make default, per-account Disconnect, Add account. */}
                <div className="mt-0.5">
                  <ConnectAccounts service={s} compact onChanged={reload} />
                </div>
              </div>
            </div>
          ))
        )}
      </CollapsibleSection>

      {browse && <ConnectBrowseDialog onClose={() => setBrowse(false)} />}
    </>
  );
}
