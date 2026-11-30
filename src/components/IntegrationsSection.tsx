import { useEffect, useState } from "react";
import { Icons } from "@/components/icons";
import { CollapsibleSection } from "@/components/CollapsibleSection";
import { EnableIntegrationDialog } from "@/components/EnableIntegrationDialog";
import { IntegrationLogo } from "@/integrations/logos";
import { cn } from "@/lib/utils";
import type { AgentInfo } from "@/lib/agents";
import { githubAccounts, useIntegrations, type Integration } from "@/lib/integrations";

// The Integrations catalog: per-service bundles you enable to give Even (and its
// agents) new powers. Tier-1 today wires an MCP server + skills into the chosen
// agents; native UI surfaces (e.g. a GitHub CI panel) come later.
export function IntegrationsSection({ agents }: { agents: AgentInfo[] }) {
  const { items, enable, disable } = useIntegrations();
  const [enabling, setEnabling] = useState<Integration | null>(null);
  const [ghActive, setGhActive] = useState<string | null>(null);
  const enabledCount = items.filter((i) => i.enabled).length;

  // The active gh account, shown as a chip on the enabled GitHub row.
  const githubOn = items.some((i) => i.id === "github" && i.enabled);
  useEffect(() => {
    if (!githubOn) return setGhActive(null);
    githubAccounts()
      .then((r) => setGhActive(r.accounts.find((a) => a.active)?.login ?? null))
      .catch(() => {});
  }, [githubOn]);

  return (
    <>
      <CollapsibleSection icon={Icons.mcp} label="Integrations" count={enabledCount} defaultOpen={false}>
        {items.map((it) => (
          <button
            key={it.id}
            onClick={() => setEnabling(it)}
            title={it.enabled ? "Manage" : "Enable"}
            className="group/int flex w-full flex-col gap-0.5 px-2.5 py-1.5 text-left hover:bg-accent/40"
          >
            <div className="flex items-center gap-1.5">
              <IntegrationLogo
                // `icon` is the brand-mark key (e.g. Even Stacks has id "docker"
                // but icon "stacks"); keying off id showed the Docker logo for it.
                id={it.icon}
                size={15}
                className={cn("shrink-0", it.enabled ? "opacity-100" : "opacity-50")}
              />
              <span className="min-w-0 flex-1 truncate text-sm text-foreground/85">{it.name}</span>
              {it.id === "github" && it.enabled && ghActive && (
                <span className="max-w-[84px] shrink-0 truncate rounded-full border border-border px-1.5 py-px font-mono text-[9px] text-muted-foreground">
                  @{ghActive}
                </span>
              )}
              <span
                title={it.enabled ? "Enabled" : "Disabled"}
                className={cn(
                  "h-2 w-2 shrink-0 rounded-full",
                  it.enabled ? "bg-success" : "bg-destructive"
                )}
              />
            </div>
            <p className="line-clamp-2 pl-[22px] text-[11px] leading-snug text-muted-foreground">
              {it.summary}
            </p>
          </button>
        ))}
      </CollapsibleSection>

      {enabling && (
        <EnableIntegrationDialog
          integration={enabling}
          agents={agents}
          onClose={() => setEnabling(null)}
          onEnable={(agentIds, auth) => enable(enabling.id, agentIds, auth)}
          onDisable={() => disable(enabling.id)}
        />
      )}
    </>
  );
}
