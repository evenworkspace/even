import { AgentLogo } from "@/components/AgentLogo";
import { useState } from "react";
import { Icon, Icons } from "@/components/icons";
import {
  DropdownMenu,
  DropdownMenuCheckboxItem,
  DropdownMenuContent,
  DropdownMenuLabel,
  DropdownMenuSeparator,
  DropdownMenuTrigger,
} from "@/components/ui/dropdown-menu";
import type { AgentInfo, Connected } from "@/lib/agents";
import { changes, itemLabel, reachLabel, type Toggle } from "@/lib/agentToggles";
import { cn } from "@/lib/utils";

const keepOpen = (e: Event) => e.preventDefault();

/** Which agents an MCP server or a skill is on for: one button that says it in
 *  words, and a list of agents by name to change it. */
export function AgentReach({
  name,
  kind,
  agents,
  connected,
  onToggle,
}: {
  name: string;
  kind: "mcp" | "skill";
  agents: AgentInfo[];
  connected: Connected;
  /** Resolves once the switches are made. */
  onToggle: (list: Toggle[]) => Promise<void>;
}) {
  const [busy, setBusy] = useState<Set<string>>(new Set());
  const label = reachLabel(agents, connected);
  const on = agents.filter((a) => connected[a.id]).length;
  const all = on === agents.length;
  const run = (who: AgentInfo[], want: boolean) => {
    const list = changes([{ name, kind, connected }], who, want);
    if (!list.length) return;
    setBusy(new Set(list.map((t) => t.agent)));
    void onToggle(list).finally(() => setBusy(new Set()));
  };
  return (
    <DropdownMenu>
      <DropdownMenuTrigger
        data-even-ui="agent-reach"
        aria-label={`${itemLabel(name)}: ${label === "Off" ? "off for every agent" : `on for ${label}`}. Choose agents`}
        disabled={!agents.length}
        title={agents.length ? undefined : "No coding agent is installed. See Coding agents in the top bar."}
        className={cn(
          "flex h-6 max-w-[112px] shrink-0 items-center gap-1 rounded-md border px-1.5 text-[11px] transition-colors disabled:opacity-50",
          on
            ? "border-border text-foreground/80 hover:bg-accent"
            : "border-transparent text-muted-foreground hover:border-border hover:text-foreground",
        )}
      >
        <span className="truncate">{label}</span>
        <Icon icon={Icons.chevronDown} size={10} className="shrink-0 opacity-60" />
      </DropdownMenuTrigger>
      <DropdownMenuContent align="end" className="w-56">
        <DropdownMenuLabel className="truncate text-[12px] font-medium">Use {itemLabel(name)} in</DropdownMenuLabel>
        {agents.length > 1 && (
          <>
            <DropdownMenuCheckboxItem
              checked={all}
              disabled={busy.size > 0}
              onSelect={keepOpen}
              onCheckedChange={() => run(agents, !all)}
              className="text-[13px]"
            >
              All agents
            </DropdownMenuCheckboxItem>
            <DropdownMenuSeparator />
          </>
        )}
        {agents.map((a) => (
          <DropdownMenuCheckboxItem
            key={a.id}
            checked={!!connected[a.id]}
            disabled={busy.size > 0}
            onSelect={keepOpen}
            onCheckedChange={() => run([a], !connected[a.id])}
            className="text-[13px]"
          >
            <AgentLogo id={a.id} size={15} />
            <span className="flex-1">{a.label}</span>
            {busy.has(a.id) && (
              <span className="h-3 w-3 animate-spin rounded-full border-2 border-muted-foreground/25 border-t-muted-foreground" />
            )}
          </DropdownMenuCheckboxItem>
        ))}
      </DropdownMenuContent>
    </DropdownMenu>
  );
}
