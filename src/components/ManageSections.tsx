import { useState } from "react";
import { Icon, Icons } from "@/components/icons";
import { Button } from "@/components/ui/button";
import { CollapsibleSection } from "@/components/CollapsibleSection";
import { ConfirmDialog } from "@/components/ConfirmDialog";
import { SkillsMarketplace } from "@/components/SkillsMarketplace";
import { PublishSkillDialog } from "@/components/PublishSkillDialog";
import { cn } from "@/lib/utils";
import {
  isActive,
  refreshAgentItems,
  type McpEntry,
  type SkillEntry,
  type useAgentItems,
} from "@/lib/agents";
import { AgentReach } from "@/components/AgentToggles";
import { Input } from "@/components/ui/input";
import { agentsFor, applyToggles, itemLabel, type Toggle } from "@/lib/agentToggles";
import { plainError } from "@/lib/plainError";

type Manage = ReturnType<typeof useAgentItems>;

// Active/inactive indicator: filled green when wired into ≥1 agent.
function ActiveDot({ active }: { active: boolean }) {
  return (
    <Icon
      icon={Icons.dot}
      size={10}
      className={cn("shrink-0", active ? "text-primary" : "text-muted-foreground/40")}
    />
  );
}

// The hover title for an MCP row: what it actually connects to. For a hosted
// server that includes the env vars Codex/opencode read its secret headers from,
// since those have to exist in the shell those agents launch in.
function mcpTitle(m: McpEntry): string {
  if (m.transport !== "http") return `${m.command} ${m.args.join(" ")}`.trim();
  const vars = Object.values(m.header_env);
  return vars.length ? `${m.url}\nreads: ${vars.join(", ")}` : m.url;
}

function BuiltInBadge() {
  return (
    <span title="Comes with Even" className="shrink-0 rounded bg-muted px-1 text-[10px] leading-[15px] text-muted-foreground">
      built in
    </span>
  );
}

export function ManageSections({
  manage,
  onOpenSkillDoc,
  onAddMcp,
  onAddSkill,
}: {
  manage: Manage;
  onOpenSkillDoc: (s: SkillEntry) => void;
  onAddMcp: () => void;
  onAddSkill: () => void;
}) {
  const { mcps, skills, agents } = manage;
  const forMcps = agentsFor(agents, "mcp");
  const forSkills = agentsFor(agents, "skills");
  const [find, setFind] = useState("");
  const q = find.trim().toLowerCase();
  const shownSkills = q ? skills.filter((s) => `${itemLabel(s.name)} ${s.name} ${s.description}`.toLowerCase().includes(q)) : skills;
  const [err, setErr] = useState("");
  const [confirm, setConfirm] = useState<
    | { title: string; message: string; run: () => void }
    | null
  >(null);
  const [market, setMarket] = useState(false);
  const [publishing, setPublishing] = useState<SkillEntry | null>(null);

  const guard = (p: Promise<unknown>) => p.catch((e) => setErr(plainError(e)));

  const toggle = async (list: Toggle[]) => {
    setErr("");
    const failed = await applyToggles(list, manage.toggle);
    await refreshAgentItems();
    if (failed) setErr(failed);
  };

  return (
    <>
      <CollapsibleSection
        icon={Icons.skill}
        tint="skills"
        label="Skills"
        count={skills.length}
        defaultOpen={false}
        action={
          <div className="flex items-center gap-0.5">
            <Button
              variant="ghost"
              size="icon-sm"
              className="h-5 w-5"
              title="Explore the marketplace"
              onClick={() => setMarket(true)}
            >
              <Icon icon={Icons.globe} size={13} />
            </Button>
            <Button variant="ghost" size="icon-sm" className="h-5 w-5" title="Add skill" onClick={onAddSkill}>
              <Icon icon={Icons.fontPlus} size={13} />
            </Button>
          </div>
        }
      >
        {skills.length === 0 && (
          <div className="flex flex-col">
            <button
              onClick={() => setMarket(true)}
              className="flex w-full items-center gap-2 px-3 py-1.5 text-xs text-muted-foreground hover:text-foreground"
            >
              <Icon icon={Icons.globe} size={13} /> Explore the marketplace
            </button>
            <button
              onClick={onAddSkill}
              className="flex w-full items-center gap-2 px-3 py-1.5 text-xs text-muted-foreground hover:text-foreground"
            >
              <Icon icon={Icons.skill} size={13} /> Add a skill
            </button>
          </div>
        )}
        {skills.length > 8 && (
          <div className="px-2.5 pb-1.5 pt-1">
            <Input value={find} onChange={(e) => setFind(e.target.value)} placeholder="Search skills" aria-label="Search skills" className="h-7 text-[12px]" />
          </div>
        )}
        {q && !shownSkills.length && <p className="px-3 py-2 text-[12px] text-muted-foreground">No skill matches that.</p>}
        {shownSkills.map((s) => (
          <div
            key={s.name}
            className="group/skill flex rounded-md items-center gap-2 px-2.5 py-1 text-[13px] text-foreground/80 hover:bg-accent/40"
          >
            <ActiveDot active={isActive(s.connected)} />
            <div className="flex min-w-0 flex-1 items-center gap-1.5">
              <button
                onClick={() => onOpenSkillDoc(s)}
                title={`${s.name}\n${s.description || s.source_dir}`}
                className="min-w-0 truncate text-left hover:text-foreground"
              >
                {itemLabel(s.name)}
              </button>
              {s.builtin && <BuiltInBadge />}
            </div>
            {!s.builtin && (
              <>
                <button
                  title="Publish or manage on the marketplace"
                  onClick={() => setPublishing(s)}
                  className="sr-only shrink-0 rounded text-muted-foreground focus-visible:not-sr-only hover:bg-accent hover:text-foreground group-hover/skill:not-sr-only group-hover/skill:p-0.5"
                >
                  <Icon icon={Icons.external} size={12} />
                </button>
                <button
                  title="Remove skill"
                  onClick={() =>
                    setConfirm({
                      title: "Remove skill",
                      message:
                        s.source === "external"
                          ? `Remove "${itemLabel(s.name)}"? This unlinks it from all agents. If its files live inside an agent's skills folder, they will be deleted.`
                          : `Remove "${itemLabel(s.name)}"? This unlinks it from all agents and deletes its folder in ~/.even/skills.`,
                      run: () => guard(manage.skillRemove(s.name)),
                    })
                  }
                  className="sr-only shrink-0 rounded text-muted-foreground focus-visible:not-sr-only hover:bg-accent hover:text-foreground group-hover/skill:not-sr-only group-hover/skill:p-0.5"
                >
                  <Icon icon={Icons.close} size={12} />
                </button>
              </>
            )}
            <AgentReach name={s.name} kind="skill" agents={forSkills} connected={s.connected} onToggle={toggle} />
          </div>
        ))}
      </CollapsibleSection>

      <CollapsibleSection
        icon={Icons.mcp}
        tint="mcps"
        label="MCPs"
        count={mcps.length}
        action={
          <Button variant="ghost" size="icon-sm" className="h-5 w-5" title="Add MCP" onClick={onAddMcp}>
            <Icon icon={Icons.fontPlus} size={13} />
          </Button>
        }
      >
        {mcps.length === 0 && (
          <button
            onClick={onAddMcp}
            className="flex w-full items-center gap-2 px-3 py-1.5 text-xs text-muted-foreground hover:text-foreground"
          >
            <Icon icon={Icons.mcp} size={13} /> Add an MCP server
          </button>
        )}
        {mcps.map((m) => (
          <div
            key={m.name}
            className="group/mcp flex rounded-md items-center gap-2 px-2.5 py-1 text-[13px] text-foreground/80 hover:bg-accent/40"
          >
            <ActiveDot active={isActive(m.connected)} />
            <div className="flex min-w-0 flex-1 items-center gap-1.5">
              <span className="min-w-0 truncate" title={mcpTitle(m)}>
                {m.name}
              </span>
              {m.transport === "http" && (
                <span
                  title="Hosted server, reached over HTTP"
                  className="shrink-0 rounded border border-border px-1 text-[9px] uppercase leading-[14px] text-muted-foreground"
                >
                  http
                </span>
              )}
              {m.builtin && <BuiltInBadge />}
            </div>
            {!m.builtin && (
              <button
                title="Remove MCP"
                onClick={() =>
                  setConfirm({
                    title: "Remove MCP",
                    message: `Remove "${m.name}"? This disconnects it from all agents and forgets its definition.`,
                    run: () => guard(manage.mcpRemove(m.name)),
                  })
                }
                className="sr-only shrink-0 rounded text-muted-foreground focus-visible:not-sr-only hover:bg-accent hover:text-foreground group-hover/mcp:not-sr-only group-hover/mcp:p-0.5"
              >
                <Icon icon={Icons.close} size={12} />
              </button>
            )}
            <AgentReach name={m.name} kind="mcp" agents={forMcps} connected={m.connected} onToggle={toggle} />
          </div>
        ))}
      </CollapsibleSection>

      {err && (
        <div className="flex items-start justify-between gap-2 border-b border-border/50 px-3.5 py-1.5 text-[11px] leading-relaxed text-destructive">
          <span className="min-w-0">{err}</span>
          <button
            title="Re-read your PATH (after installing a CLI) and refresh"
            onClick={() => {
              setErr("");
              void manage.rescan();
            }}
            className="shrink-0 rounded border border-destructive/30 px-1.5 py-0.5 text-[10px] font-medium text-destructive hover:bg-destructive/10"
          >
            Rescan
          </button>
        </div>
      )}

      {confirm && (
        <ConfirmDialog
          title={confirm.title}
          message={confirm.message}
          onConfirm={confirm.run}
          onClose={() => setConfirm(null)}
        />
      )}

      {market && (
        <SkillsMarketplace
          agents={agents}
          onClose={() => setMarket(false)}
          onInstalled={() => void manage.refresh()}
        />
      )}
      {publishing && <PublishSkillDialog skill={publishing} onClose={() => setPublishing(null)} />}
    </>
  );
}
