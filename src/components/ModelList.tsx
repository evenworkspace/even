// The body of every model picker: the models you use most, then each coding
// agent folded to one row. Typing searches all models at once.
import { useEffect, useMemo, useState, type ReactNode } from "react";
import { AgentLogo } from "@/components/AgentLogo";
import { Icon, Icons } from "@/components/icons";
import {
  ModelSelectorEmpty,
  ModelSelectorGroup,
  ModelSelectorInput,
  ModelSelectorItem,
  ModelSelectorList,
} from "@/components/ai-elements/model-selector";
import type { AgentModels, ModelInfo } from "@/lib/agentPackages";
import { agentLabel } from "@/lib/codingAgents";
import { modelUse, mostUsed, type ModelUse } from "@/lib/modelUse";
import { cn } from "@/lib/utils";

export function ModelList({
  catalog,
  agent,
  model,
  onPick,
  agentNote,
}: {
  catalog: AgentModels[];
  /** What runs now. */
  agent: string;
  model: string;
  onPick: (agent: string, model: ModelInfo) => void;
  /** A line shown inside an opened agent. */
  agentNote?: (agent: string) => ReactNode;
}) {
  const [query, setQuery] = useState("");
  const [opened, setOpened] = useState<string | null>(null);
  const [used, setUsed] = useState<ModelUse[]>([]);
  useEffect(() => {
    void modelUse().then(setUsed).catch(() => {});
  }, []);
  const top = useMemo(() => mostUsed(catalog, used), [catalog, used]);
  const searching = query.trim() !== "";
  const words = query.toLowerCase().split(/\s+/).filter(Boolean);
  const hit = (a: string, m: ModelInfo) => {
    const text = `${agentLabel(a)} ${m.label} ${m.id}`.toLowerCase();
    return words.every((w) => text.includes(w));
  };
  const agents = catalog.filter((a) => a.models.length > 0);
  const notReady = catalog.filter((a) => a.models.length === 0 && a.note);

  const row = (a: string, m: ModelInfo, where: "top" | "agent" | "search") => {
    const on = a === agent && m.id === model;
    return (
      <ModelSelectorItem
        key={`${where}:${a}:${m.id || "auto"}`}
        value={`${where === "top" ? "most used " : ""}${agentLabel(a)} ${m.label} ${m.id}`}
        onSelect={() => onPick(a, m)}
        className={cn(where === "agent" && "pl-8")}
      >
        {where !== "agent" && <AgentLogo id={a} size={14} />}
        <span className="min-w-0 truncate">{m.label}</span>
        {where !== "agent" && <span className="shrink-0 text-xs text-muted-foreground">{agentLabel(a)}</span>}
        {on && <Icon icon={Icons.check} size={12} className="ml-auto text-primary" />}
      </ModelSelectorItem>
    );
  };

  return (
    <>
      <ModelSelectorInput placeholder="Search models…" value={query} onValueChange={setQuery} />
      <ModelSelectorList className="max-h-[min(440px,60vh)]">
        <ModelSelectorEmpty>No models found.</ModelSelectorEmpty>
        {searching ? (
          <ModelSelectorGroup key="search">{agents.flatMap((a) => a.models.filter((m) => hit(a.agent, m)).map((m) => row(a.agent, m, "search")))}</ModelSelectorGroup>
        ) : (
          <>
            {top.length > 0 && (
              <ModelSelectorGroup key="top" heading="Most used">
                {top.map((t) => row(t.agent, t.model, "top"))}
              </ModelSelectorGroup>
            )}
            <ModelSelectorGroup key="agents" heading="Coding agents">
              {agents.flatMap((a) => {
                const open = opened === a.agent;
                const current = a.agent === agent ? a.models.find((m) => m.id === model) : undefined;
                const note = open ? agentNote?.(a.agent) : null;
                return [
                  <ModelSelectorItem
                    key={a.agent}
                    value={`agent ${a.agent}`}
                    aria-expanded={open}
                    // Keep the focus in the search field, so typing still searches.
                    onMouseDown={(e) => e.preventDefault()}
                    onSelect={() => setOpened(open ? null : a.agent)}
                  >
                    <AgentLogo id={a.agent} size={16} />
                    <span className="font-medium">{agentLabel(a.agent)}</span>
                    <span className="ml-auto min-w-0 truncate text-xs text-muted-foreground">
                      {current ? current.label : `${a.models.length} ${a.models.length === 1 ? "model" : "models"}`}
                    </span>
                    <Icon icon={Icons.chevronDown} size={12} className={cn("transition-transform", !open && "-rotate-90")} />
                  </ModelSelectorItem>,
                  note ? (
                    <p key={`${a.agent}:note`} className="px-2 pb-1 pl-8 text-xs text-muted-foreground">
                      {note}
                    </p>
                  ) : null,
                  ...(open ? a.models.map((m) => row(a.agent, m, "agent")) : []),
                ];
              })}
            </ModelSelectorGroup>
            {notReady.length > 0 && (
              <ModelSelectorGroup key="not-ready" heading="Installed, not ready">
                {notReady.map((a) => (
                  <ModelSelectorItem key={a.agent} value={`${a.agent} not ready`} disabled>
                    <AgentLogo id={a.agent} size={14} className="opacity-60" />
                    <span className="flex-1 whitespace-normal leading-relaxed">{a.note}</span>
                  </ModelSelectorItem>
                ))}
              </ModelSelectorGroup>
            )}
          </>
        )}
      </ModelSelectorList>
    </>
  );
}
