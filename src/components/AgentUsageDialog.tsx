import { useCallback, useEffect, useMemo, useRef, useState, type ReactNode } from "react";
import { AgentLogo } from "@/components/AgentLogo";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from "@/components/ui/select";
import { ChartView } from "@/components/stage/ChartView";
import { StatsView } from "@/components/stage/KindViews";
import { detectAgents } from "@/lib/agentPackages";
import {
  RANGES, agentUsage, costText, groupRows, limitTone, liveWindows, sum, tokenText, untilText, usageChart, usageNotes, usageTiles, windowName,
  type AgentUsage, type GroupBy, type UsageLimits,
} from "@/lib/agentUsage";
import { agentLabel } from "@/lib/codingAgents";
import { cn } from "@/lib/utils";

/** Cost, tokens and plan limits of every coding agent, from the files they keep
 *  on this computer. */
export function AgentUsageDialog({ open, onOpenChange }: { open: boolean; onOpenChange: (open: boolean) => void }) {
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="flex h-[84vh] max-h-[800px] flex-col gap-3 sm:max-w-3xl" data-even-ui="agent-usage">
        <DialogHeader>
          <DialogTitle>Usage</DialogTitle>
          <DialogDescription>What your coding agents used on this computer, in Even and outside it.</DialogDescription>
        </DialogHeader>
        {open && <Body />}
      </DialogContent>
    </Dialog>
  );
}

function Segmented<T extends string | number>({ label, value, options, onChange }: { label: string; value: T; options: readonly { value: T; label: string }[]; onChange: (v: T) => void }) {
  return (
    <div role="group" aria-label={label} data-slot="segmented" className="flex items-center bg-muted">
      {options.map((o) => (
        <button
          key={o.value}
          type="button"
          aria-pressed={o.value === value}
          onClick={() => onChange(o.value)}
          className={cn(
            "h-6 whitespace-nowrap px-2.5 text-[12px] font-medium text-muted-foreground transition-colors hover:text-foreground",
            o.value === value && "bg-background text-foreground shadow-sm",
          )}
        >
          {o.label}
        </button>
      ))}
    </div>
  );
}

function Section({ title, aside, children }: { title: string; aside?: ReactNode; children: ReactNode }) {
  return (
    <section aria-label={title}>
      <div className="mb-2 flex min-h-6 items-center justify-between gap-2">
        <h3 className="text-[13px] font-medium text-foreground">{title}</h3>
        {aside}
      </div>
      {children}
    </section>
  );
}

const ALL = "all";

function Body() {
  const [days, setDays] = useState(30);
  const [agent, setAgent] = useState(ALL);
  const [by, setBy] = useState<GroupBy>("agent");
  const [metric, setMetric] = useState<"cost" | "tokens">("cost");
  const [data, setData] = useState<AgentUsage | null>(null);
  const [reading, setReading] = useState(true);
  const [error, setError] = useState("");
  const [installed, setInstalled] = useState<string[]>([]);
  const wanted = useRef(days);
  wanted.current = days;

  const load = useCallback(async (d: number, refresh: boolean) => {
    if (refresh) setReading(true);
    try {
      const u = await agentUsage(d, refresh);
      // A slow answer for a range that is no longer picked is dropped.
      if (wanted.current === d) setData((old) => (refresh ? u : { ...u, errors: old?.errors ?? {} }));
      else if (refresh) void load(wanted.current, false);
      setError("");
    } catch (e) {
      setError(String(e));
    } finally {
      if (refresh) setReading(false);
    }
  }, []);
  useEffect(() => void load(days, false), [days, load]);
  useEffect(() => {
    void load(wanted.current, true);
    const t = setInterval(() => void load(wanted.current, true), 60_000);
    void detectAgents().then((a) => setInstalled(a.filter((x) => x.present).map((x) => x.id))).catch(() => {});
    return () => clearInterval(t);
  }, [load]);

  const agents = useMemo(() => [...new Set((data?.rows ?? []).map((r) => r.agent))].sort((a, b) => agentLabel(a).localeCompare(agentLabel(b))), [data]);
  const rows = useMemo(() => (data?.rows ?? []).filter((r) => agent === ALL || r.agent === agent), [data, agent]);
  const total = useMemo(() => sum(rows), [rows]);
  const groups = useMemo(() => groupRows(rows, by, agentLabel), [rows, by]);
  const chart = useMemo(() => usageChart(rows, metric, days), [rows, metric, days]);
  const silent = installed.filter((id) => !agents.includes(id));
  const limits = (data?.limits ?? []).filter((l) => agent === ALL || l.agent === agent);
  const firstRead = !data?.scanned_at;

  if (firstRead && !error) {
    return (
      <p role="status" className="flex flex-1 items-center justify-center text-[13px] text-muted-foreground">
        Reading your agents' history for the first time. This can take a minute.
      </p>
    );
  }

  return (
    <>
      <div className="flex flex-wrap items-center gap-2">
        <Segmented label="Period" value={days} options={RANGES.map((r) => ({ value: r.days as number, label: r.label }))} onChange={setDays} />
        <Select value={agent} onValueChange={setAgent}>
          <SelectTrigger size="sm" className="h-7 text-[12px]" aria-label="Agent">
            <SelectValue />
          </SelectTrigger>
          <SelectContent>
            <SelectItem value={ALL}>All agents</SelectItem>
            {[...new Set([...agents, ...(agent === ALL ? [] : [agent])])].map((id) => (
              <SelectItem key={id} value={id}>{agentLabel(id)}</SelectItem>
            ))}
          </SelectContent>
        </Select>
        <Button variant="ghost" size="sm" className="ml-auto h-7 px-2.5 text-[12px]" disabled={reading} onClick={() => void load(days, true)}>
          {reading ? "Updating…" : "Refresh"}
        </Button>
      </div>
      {error && <p role="alert" className="text-[12px] text-destructive">{`Usage could not be read: ${error}`}</p>}

      <div className="-mx-2 flex min-h-0 flex-1 flex-col gap-5 overflow-y-auto px-2 pb-1">
        {limits.length > 0 && (
          <Section title="Plan limits">
            <div className="grid gap-x-8 gap-y-3 sm:grid-cols-2">
              {limits.map((l) => <LimitCard key={l.agent} limits={l} />)}
            </div>
          </Section>
        )}

        {rows.length === 0 ? !error && (
          <p className="py-8 text-center text-[13px] text-muted-foreground">{days === 1 ? "Nothing used today yet." : "Nothing used in this period."}</p>
        ) : (
          <>
            <div>
              <StatsView
                stats={{
                  items: usageTiles(total).map((t) => ({ ...t, delta: "", trend: null, good: "up" as const, spark: [] })),
                }}
              />
              {total.estimated > 0 && (
                <p className="mt-1.5 text-[12px] leading-relaxed text-muted-foreground">
                  Estimated from public API prices. On a subscription you pay your plan's price, not this amount.
                </p>
              )}
            </div>

            {chart && (
              <Section
                title={metric === "cost" ? "Cost over time" : "Tokens over time"}
                aside={<Segmented label="Chart shows" value={metric} options={[{ value: "cost", label: "Cost" }, { value: "tokens", label: "Tokens" }]} onChange={setMetric} />}
              >
                <ChartView chart={chart} />
              </Section>
            )}

            <Section
              title="Where it went"
              aside={<Segmented label="Group by" value={by} options={[{ value: "agent", label: "Agent" }, { value: "project", label: "Project" }, { value: "model", label: "Model" }]} onChange={setBy} />}
            >
              <table className="w-full table-fixed text-[12.5px]">
                <thead className="text-left text-[12px] text-muted-foreground">
                  <tr className="border-b border-border">
                    <th className="pb-1.5 font-normal">{by === "agent" ? "Agent" : by === "project" ? "Project" : "Model"}</th>
                    <th className="w-24 pb-1.5 text-right font-normal">Requests</th>
                    <th className="w-24 pb-1.5 text-right font-normal">Tokens</th>
                    <th className="w-28 pb-1.5 text-right font-normal">Cost</th>
                  </tr>
                </thead>
                <tbody>
                  {groups.map((g) => (
                    <tr key={g.key} className="border-b border-border/50 last:border-0">
                      <td className="py-1.5 pr-3">
                        <span className="flex min-w-0 items-center gap-2" title={by === "project" ? g.key : undefined}>
                          {by === "agent" && <AgentLogo id={g.key} size={15} />}
                          <span className="truncate text-foreground">{g.name}</span>
                        </span>
                      </td>
                      <td className="py-1.5 text-right tabular-nums text-muted-foreground">{tokenText(g.requests)}</td>
                      <td className="py-1.5 text-right tabular-nums text-muted-foreground">{tokenText(g.tokens)}</td>
                      <td className="py-1.5 text-right tabular-nums text-foreground" title={g.unpriced > 0 && g.cost > 0 ? `${tokenText(g.unpriced)} more tokens have no known price` : undefined}>
                        {costText(g)}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </Section>
          </>
        )}

        <Notes data={data} silent={silent} unpriced={total.unpriced} />
      </div>
    </>
  );
}

const BAR = { ok: "bg-foreground/80", near: "bg-warning", full: "bg-destructive" };

function LimitCard({ limits }: { limits: UsageLimits }) {
  const live = liveWindows(limits);
  const seen = new Date(limits.at).toLocaleDateString(undefined, { day: "numeric", month: "long" });
  return (
    <div className="min-w-0">
      <div className="mb-1.5 flex items-center gap-2 text-[13px] font-medium text-foreground">
        <AgentLogo id={limits.agent} size={15} />
        {agentLabel(limits.agent)}
        {limits.plan && <span className="font-normal capitalize text-muted-foreground">{limits.plan}</span>}
      </div>
      {live.length === 0 && (
        <p className="text-[12px] leading-relaxed text-muted-foreground">{`Last reported on ${seen}, and reset since. Use it again to see the current numbers.`}</p>
      )}
      {live.map((w) => {
        const pct = Math.round(w.used_pct);
        const tone = limitTone(w.used_pct);
        return (
          <div key={w.id} className="mb-2 last:mb-0">
            <div className="mb-1 flex justify-between gap-2 text-[12px]">
              <span className="shrink-0 text-muted-foreground">{windowName(w)}</span>
              <span className="text-right tabular-nums text-foreground">
                {`${pct}% used`}
                {tone !== "ok" && <span className="font-medium">{tone === "full" ? ", almost out" : ", running low"}</span>}
                <span className="text-muted-foreground">{` · resets ${untilText(w.resets_at)}`}</span>
              </span>
            </div>
            <div
              role="meter"
              aria-label={`${agentLabel(limits.agent)}, ${windowName(w)}`}
              aria-valuemin={0}
              aria-valuemax={100}
              aria-valuenow={Math.min(100, pct)}
              className="h-1.5 overflow-hidden rounded-full bg-muted"
            >
              <div className={cn("h-full rounded-full", BAR[tone])} style={{ width: `${Math.max(0, Math.min(100, w.used_pct))}%` }} />
            </div>
          </div>
        );
      })}
    </div>
  );
}

/** What the numbers leave out, in plain words. */
function Notes({ data, silent, unpriced }: { data: AgentUsage | null; silent: string[]; unpriced: number }) {
  const lines = usageNotes(data, silent, unpriced, agentLabel);
  if (data?.since) lines.push("Everything stays on this computer.");
  return (
    <div className="space-y-1 text-[12px] leading-relaxed text-muted-foreground">
      {lines.map((l) => <p key={l}>{l}</p>)}
    </div>
  );
}
