import { cn } from "@/lib/utils";
import { AgentLogo } from "@/components/AgentLogo";
import { useEffect, useState } from "react";
import { Icon, Icons } from "@/components/icons";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { refreshAgentItems, useAgentItems, type AgentInfo } from "@/lib/agents";
import { checkAgentUpdates, outdated, updateAgent, updatesPhrase, useAgentUpdates, versionStep } from "@/lib/agentUpdates";
import { agentLabel } from "@/lib/codingAgents";
import { canInstall, cancelSignIn, setUpAgent, stepLabel, useAgentSetup } from "@/lib/agentSetup";
import { agentsFor, applyToggles, changes, itemsOf } from "@/lib/agentToggles";

const count = (n: number, one: string) => `${n} ${one}${n === 1 ? "" : "s"}`;

/** Window event that opens the dialog (SettingsMenu owns it). */
export const OPEN_CODING_AGENTS = "even-open-coding-agents";

/** The top bar's Coding agents: the ones on this computer, what each can use,
 *  and how to install the rest. One MCP or skill at a time is switched in the
 *  sidebar. */
export function CodingAgentsDialog({ open, onOpenChange }: { open: boolean; onOpenChange: (open: boolean) => void }) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="flex max-h-[80vh] flex-col gap-3 sm:max-w-lg" data-even-ui="coding-agents">
        <DialogHeader>
          <DialogTitle>Coding agents</DialogTitle>
          <DialogDescription>
            Give an agent all your MCPs and skills, or take them away. To switch a single one, use its button in the sidebar.
          </DialogDescription>
        </DialogHeader>
        {open && <AgentList />}
      </DialogContent>
    </Dialog>
  );
}

/** The agents with a newer version, and how updating them went. Gone when there
 *  is nothing to say. */
function Updates() {
  const { list, updating, errors, done } = useAgentUpdates();
  const old = outdated(list);
  const rows = list.filter((a) => a.outdated || updating.includes(a.id) || errors[a.id] || a.id in done);
  if (!rows.length) return null;
  const waiting = old.filter((a) => !updating.includes(a.id));
  return (
    <section aria-label="Updates" className="rounded-md border border-border bg-muted/40 px-3 py-2" data-even-ui="agent-updates">
      <div className="flex min-h-7 items-center gap-2">
        <h3 className="min-w-0 flex-1 text-[13px] font-medium text-foreground">
          {updating.length ? `Updating ${updating.length === 1 ? "1 agent" : `${updating.length} agents`}…` : updatesPhrase(list) || "Your agents are up to date"}
        </h3>
        {old.length > 1 && !updating.length && (
          <Button size="sm" className="h-7 px-2.5 text-[12px]" onClick={() => waiting.forEach((a) => void updateAgent(a.id))}>
            Update all
          </Button>
        )}
      </div>
      <ul className="max-h-56 overflow-y-auto">
        {rows.map((a) => {
          const busy = updating.includes(a.id);
          const failed = !busy && errors[a.id];
          return (
            <li key={a.id} className={cn("flex gap-2 py-1.5", failed ? "items-start" : "items-center")}>
              <AgentLogo id={a.id} size={16} />
              <div className="min-w-0 flex-1">
                <div className="flex items-baseline gap-2 text-[12.5px]">
                  <span className="truncate text-foreground">{agentLabel(a.id)}</span>
                  <span className="shrink-0 tabular-nums text-muted-foreground">
                    {a.outdated ? versionStep(a.installed ?? "", a.latest ?? "") : (a.installed ?? "").replace(/-.*$/, "")}
                  </span>
                </div>
                {failed && <p role="alert" className="mt-0.5 break-words text-[12px] leading-relaxed text-destructive">{errors[a.id]}</p>}
              </div>
              {busy || (!failed && !a.outdated) ? (
                <span aria-live="polite" className="flex h-7 shrink-0 items-center gap-1 text-[12px] text-muted-foreground">
                  {!busy && <Icon icon={Icons.check} size={12} className="text-success" />}
                  {busy ? "Updating…" : "Updated"}
                </span>
              ) : (
                <Button size="sm" variant={old.length > 1 ? "secondary" : "default"} className="h-7 px-2.5 text-[12px]" onClick={() => void updateAgent(a.id)}>
                  {failed ? "Try again" : "Update"}
                </Button>
              )}
            </li>
          );
        })}
      </ul>
    </section>
  );
}

function AgentList() {
  const { agents, mcps, skills, rescan, toggle } = useAgentItems();
  const [busy, setBusy] = useState("");
  const [copied, setCopied] = useState("");
  const [err, setErr] = useState("");
  const updates = useAgentUpdates();
  const setup = useAgentSetup();
  // Opening this looks again (the answer is kept for a few hours).
  useEffect(() => void checkAgentUpdates().catch(() => {}), []);
  const items = itemsOf(mcps, skills);
  const managed = agents.filter((a) => a.capabilities?.mcp !== false || a.capabilities?.skills !== false);
  const present = managed.filter((a) => a.present);
  const missing = managed.filter((a) => !a.present);
  const run = (a: AgentInfo, on: boolean) => {
    setErr("");
    setBusy(a.id);
    void applyToggles(changes(items, [a], on), toggle)
      .then(setErr)
      .then(refreshAgentItems)
      .finally(() => setBusy(""));
  };
  const look = () => {
    setBusy("look");
    void Promise.all([rescan(), checkAgentUpdates(true).catch(() => {})]).finally(() => setBusy(""));
  };
  return (
    <>
      <Updates />
      <div className="-mx-2 min-h-0 flex-1 overflow-y-auto px-2">
        {present.map((a) => {
          const m = agentsFor([a], "mcp").length ? mcps.filter((x) => x.connected[a.id]).length : 0;
          const s = agentsFor([a], "skills").length ? skills.filter((x) => x.connected[a.id]).length : 0;
          const v = updates.list.find((x) => x.id === a.id);
          return (
            <div key={a.id} className="flex items-center gap-2 border-b border-border/60 py-2 last:border-0">
              <AgentLogo id={a.id} size={20} className="mr-1" />
              <div className="min-w-0 flex-1">
                <div className="truncate text-[13px] font-medium text-foreground">{a.label}</div>
                <div className="text-[12px] text-muted-foreground">
                  {busy === a.id ? "Switching…" : `${count(m, "MCP")}, ${count(s, "skill")}`}
                  {v?.installed && (
                    <span>{` · ${v.installed.replace(/-.*$/, "")}`}</span>
                  )}
                </div>
              </div>
              <Button
                size="sm"
                variant="ghost"
                className="h-7 px-2 text-[12px]"
                disabled={!!busy || !changes(items, [a], false).length}
                onClick={() => run(a, false)}
              >
                All off
              </Button>
              <Button
                size="sm"
                variant="secondary"
                className="h-7 px-2 text-[12px]"
                disabled={!!busy || !changes(items, [a], true).length}
                onClick={() => run(a, true)}
              >
                All on
              </Button>
            </div>
          );
        })}
        {missing.length > 0 && (
          <section aria-label="Not installed" className="pt-3">
            <h3 className="pb-1 text-[12px] font-medium text-muted-foreground">Not installed</h3>
            {missing.map((a) => (
              <div key={a.id} className="flex items-center gap-2 py-1.5">
                <AgentLogo id={a.id} size={20} className="mr-1 opacity-60" />
                <div className="min-w-0 flex-1">
                  <div className="truncate text-[13px] text-foreground/80">{a.label}</div>
                  {setup.busy === a.id ? (
                    <div aria-live="polite" className="text-[12px] text-muted-foreground">{`${stepLabel(setup.step, setup.percent)}…`}</div>
                  ) : (
                    !canInstall(a.id) &&
                    a.installHint && <code className="block truncate text-[11.5px] text-muted-foreground" title={a.installHint}>{a.installHint}</code>
                  )}
                  {setup.errors[a.id] && setup.busy !== a.id && (
                    <p role="alert" className="text-[12px] leading-relaxed text-destructive">{setup.errors[a.id]}</p>
                  )}
                </div>
                {canInstall(a.id) ? (
                  setup.busy === a.id && setup.step === "sign-in" ? (
                    <Button size="sm" variant="ghost" className="h-7 px-2 text-[12px]" onClick={cancelSignIn}>
                      Cancel
                    </Button>
                  ) : (
                    <Button size="sm" variant="secondary" className="h-7 px-2 text-[12px]" disabled={!!setup.busy} onClick={() => void setUpAgent(a.id, false)}>
                      {setup.busy === a.id ? "Installing…" : "Install"}
                    </Button>
                  )
                ) : a.installHint ? (
                  <Button
                    size="sm"
                    variant="ghost"
                    className="h-7 px-2 text-[12px]"
                    onClick={() => void navigator.clipboard.writeText(a.installHint ?? "").then(() => setCopied(a.id))}
                  >
                    {copied === a.id ? "Copied" : "Copy command"}
                  </Button>
                ) : null}
              </div>
            ))}
          </section>
        )}
      </div>
      {err && <p role="alert" className="text-[12px] leading-relaxed text-destructive">{err}</p>}
      <Button size="sm" variant="ghost" className="h-7 self-start px-2 text-[12px] text-muted-foreground" disabled={!!busy} onClick={look}>
        <Icon icon={Icons.reload} size={13} className="mr-1" /> {busy === "look" ? "Looking…" : "Look for installs and updates"}
      </Button>
    </>
  );
}
