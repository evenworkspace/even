import { useEffect, useMemo, useState } from "react";
import { Button } from "@/components/ui/button";
import { Icon, Icons } from "@/components/icons";
import { useOverlay } from "@/lib/overlay";
import { listAgents, installUrl, type MarketAgent } from "@/lib/agentMarket";

// The in-app agent directory. Unlike the skills marketplace, there is no safety-review
// step here and no "trust me" checkbox: every package is signed by Even, and the
// install path verifies that signature against the root compiled into this build. An
// unsigned or foreign-signed package cannot install at all, so the honest thing to show
// the user is not a warning but WHAT THE AGENT ASKED FOR — its capabilities, the tools
// it calls, and whether it handles untrusted input.

const RISK_STYLES: Record<string, string> = {
  low: "border-primary/30 text-primary",
  medium: "border-amber-500/40 text-amber-400",
  high: "border-orange-500/40 text-orange-400",
};

const RUNTIME_LABELS: Record<string, string> = {
  claude_code: "Claude Code",
  codex: "Codex",
  opencode: "OpenCode",
};

export function AgentMarketplace({
  onClose,
  onInstall,
}: {
  onClose: () => void;
  /** Hands the package's even.dev URL to the normal install dialog. */
  onInstall: (source: string) => void;
}) {
  useOverlay(true);
  const [list, setList] = useState<MarketAgent[] | null>(null);
  const [err, setErr] = useState("");
  const [q, setQ] = useState("");
  const [openSlug, setOpenSlug] = useState<string | null>(null);

  useEffect(() => {
    listAgents()
      .then(setList)
      .catch((e) => setErr(String(e)));
  }, []);

  const shown = useMemo(() => {
    const rows = list ?? [];
    const needle = q.trim().toLowerCase();
    if (!needle) return rows;
    return rows.filter((a) =>
      `${a.name} ${a.description} ${a.slug} ${a.mcp_tools.join(" ")}`.toLowerCase().includes(needle)
    );
  }, [list, q]);

  const detail = openSlug ? (list ?? []).find((a) => a.slug === openSlug) ?? null : null;

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 backdrop-blur-sm"
      onClick={onClose}
    >
      <div
        className="flex max-h-[80vh] w-[620px] flex-col overflow-hidden rounded-xl border border-border bg-popover shadow-2xl"
        onClick={(e) => e.stopPropagation()}
      >
        <div className="flex items-center gap-2 border-b border-border px-4 py-3">
          <span className="text-[13px] font-semibold text-foreground">
            {detail ? detail.name : "Agent directory"}
          </span>
          {detail && (
            <span className="font-mono text-[11px] text-muted-foreground">v{detail.version}</span>
          )}
          {!detail && (
            <span className="ml-auto font-mono text-[11px] text-muted-foreground">
              signed by Even
            </span>
          )}
          <button
            className={"text-muted-foreground hover:text-foreground " + (detail ? "ml-auto" : "")}
            onClick={detail ? () => setOpenSlug(null) : onClose}
            aria-label={detail ? "Back" : "Close"}
          >
            <Icon icon={detail ? Icons.back : Icons.close} className="h-4 w-4" />
          </button>
        </div>

        {!detail && (
          <div className="border-b border-border px-4 py-2">
            <input
              value={q}
              onChange={(e) => setQ(e.target.value)}
              placeholder="Search agents, capabilities, tools…"
              className="w-full rounded-md border border-border bg-background px-2.5 py-1.5 font-mono text-[12px] text-foreground outline-none focus:border-primary"
            />
          </div>
        )}

        <div className="flex-1 overflow-y-auto p-4">
          {err && <p className="text-[11px] leading-relaxed text-destructive">{err}</p>}
          {!list && !err && (
            <p className="py-10 text-center font-mono text-[12px] text-muted-foreground">
              Loading directory…
            </p>
          )}

          {list && !detail && shown.length === 0 && (
            <p className="py-10 text-center font-mono text-[12px] text-muted-foreground">
              {list.length ? "No agents match your search." : "No agents published yet."}
            </p>
          )}

          {list && !detail && (
            <div className="flex flex-col gap-2">
              {shown.map((a) => (
                <button
                  key={a.package_id}
                  onClick={() => setOpenSlug(a.slug)}
                  className="rounded-lg border border-border p-3 text-left transition-colors hover:border-primary/40"
                >
                  <div className="flex items-center gap-2">
                    <span className="text-[13px] font-semibold text-foreground">{a.name}</span>
                    {a.verified && (
                      <span className="rounded-full border border-primary/30 px-2 py-0.5 text-[10px] font-semibold text-primary">
                        verified
                      </span>
                    )}
                    <span className="ml-auto font-mono text-[10.5px] text-muted-foreground">
                      v{a.version}
                    </span>
                  </div>
                  <p className="mt-1.5 line-clamp-2 text-[12.5px] leading-relaxed text-foreground/85">
                    {a.description}
                  </p>
                  <div className="mt-2 flex flex-wrap items-center gap-1.5">
                    {a.mcp_tools.slice(0, 3).map((t) => (
                      <span
                        key={t}
                        className="rounded border border-border px-1.5 py-0.5 font-mono text-[10px] text-muted-foreground"
                      >
                        {t}
                      </span>
                    ))}
                    {a.mcp_tools.length > 3 && (
                      <span className="font-mono text-[10px] text-muted-foreground">
                        +{a.mcp_tools.length - 3}
                      </span>
                    )}
                    {a.declared_risk && (
                      <span
                        className={
                          "ml-auto rounded-full border px-2 py-0.5 font-mono text-[10px] " +
                          (RISK_STYLES[a.declared_risk] ?? "border-border text-muted-foreground")
                        }
                      >
                        {a.declared_risk} risk
                      </span>
                    )}
                  </div>
                </button>
              ))}
            </div>
          )}

          {detail && <AgentDetail agent={detail} />}
        </div>

        {detail && (
          <div className="flex items-center gap-2 border-t border-border px-4 py-3">
            <span className="mr-auto font-mono text-[10.5px] leading-relaxed text-muted-foreground">
              Even verifies the signature before writing anything.
            </span>
            <Button size="sm" onClick={() => onInstall(installUrl(detail.slug))}>
              Install
            </Button>
          </div>
        )}
      </div>
    </div>
  );
}

function Row({ k, children }: { k: string; children: React.ReactNode }) {
  return (
    <div className="flex gap-3 border-b border-border py-1.5 last:border-b-0">
      <span className="w-[110px] shrink-0 pt-0.5 font-mono text-[10.5px] text-muted-foreground">
        {k}
      </span>
      <span className="min-w-0 text-[12px] text-foreground/85">{children}</span>
    </div>
  );
}

function Tags({ items }: { items: string[] }) {
  if (!items.length) return <span className="text-muted-foreground">none</span>;
  return (
    <span className="flex flex-wrap gap-1">
      {items.map((t) => (
        <span
          key={t}
          className="rounded border border-border px-1.5 py-0.5 font-mono text-[10px] text-foreground/80"
        >
          {t}
        </span>
      ))}
    </span>
  );
}

function AgentDetail({ agent }: { agent: MarketAgent }) {
  const caps = (agent.capabilities ?? {}) as Record<string, any>;
  const untrusted = Array.isArray(agent.untrusted_inputs) ? agent.untrusted_inputs : [];
  const runtimes = Object.entries(agent.compatibility ?? {})
    .filter(([, on]) => on)
    .map(([k]) => RUNTIME_LABELS[k] ?? k);

  return (
    <div className="flex flex-col gap-4">
      <p className="text-[12.5px] leading-relaxed text-foreground/85">{agent.description}</p>

      <div>
        <div className="mb-1 font-mono text-[10px] uppercase tracking-widest text-primary">
          Package
        </div>
        <Row k="Package id">
          <code className="font-mono text-[11px]">{agent.package_id}</code>
        </Row>
        <Row k="Publisher">{agent.publisher_handle || "even"}</Row>
        <Row k="Runs under">
          <Tags items={runtimes} />
        </Row>
        <Row k="Components">
          <Tags items={(agent.components ?? []).map((c) => `${c.component_id} (${c.kind})`)} />
        </Row>
      </div>

      <div>
        <div className="mb-1 font-mono text-[10px] uppercase tracking-widest text-primary">
          Tools it calls
        </div>
        <Tags items={agent.mcp_tools} />
      </div>

      <div>
        <div className="mb-1 font-mono text-[10px] uppercase tracking-widest text-primary">
          Capabilities it declares
        </div>
        {caps.shell && <Row k="Shell">{caps.shell.level ?? "none"}</Row>}
        {caps.browser && (
          <>
            <Row k="Browser">
              <Tags items={caps.browser.actions ?? []} />
            </Row>
            {!!caps.browser.origins?.length && (
              <Row k="Origins">
                <Tags items={caps.browser.origins} />
              </Row>
            )}
          </>
        )}
        {caps.filesystem && (
          <>
            <Row k="Filesystem">
              <Tags items={caps.filesystem.ops ?? []} />
            </Row>
            {!!caps.filesystem.explicit_home_paths?.length && (
              <Row k="Paths">
                <Tags items={caps.filesystem.explicit_home_paths} />
              </Row>
            )}
          </>
        )}
        <Row k="Network">
          <Tags items={caps.network_egress ?? []} />
        </Row>
      </div>

      {/* An agent that reads the open web is handling attacker-controlled text. Saying
          so is more useful than a badge implying it cannot happen. */}
      {untrusted.length > 0 && (
        <div>
          <div className="mb-1 font-mono text-[10px] uppercase tracking-widest text-amber-400">
            Handles untrusted input
          </div>
          {untrusted.map((u: any, i: number) => (
            <div key={i} className="mb-2">
              <Row k="Source">
                {u.source} · {u.trust_level}
              </Row>
              <Row k="What">{u.selector ?? u.untrusted_input_ref}</Row>
              <Row k="May only">
                <Tags items={u.allowed_transforms ?? []} />
              </Row>
              <Row k="Never">
                <Tags items={u.blocked_capability_crossings ?? []} />
              </Row>
            </div>
          ))}
        </div>
      )}
    </div>
  );
}
