import { Suspense, lazy, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { cn } from "@/lib/utils";
import { Icon, Icons } from "@/components/icons";
import MemorySettings from "@/components/MemorySettings";
import { Input } from "@/components/ui/input";
import { Button } from "@/components/ui/button";
import {
  DECAY_CLASSES,
  EMPTY_STATUS,
  TRUST_TIERS,
  decideStaged,
  deleteFact,
  formatBytes,
  formatSourceChip,
  getStatus,
  cleanTerminalText,
  queryFacts,
  recentEpisodes,
  trustLabel,
  updateFact,
  type DecayClass,
  type Episode,
  type Fact,
  type MemoryStatus,
  type TrustTier,
} from "@/lib/memory";

// What Even remembers about your work, in plain language. Every row shows
// where it came from: provenance is the point of this surface, not a detail.
// Facts extracted from pages arrive "needs review" and never act on their own.

const TIER_LABEL: Record<TrustTier, string> = {
  user_stated: "you",
  api: "service",
  dom: "page",
  inferred: "inferred",
};

// The graph view carries its own renderer and layout maths. Lazily loaded so
// none of it is in the startup path for a pane that mostly shows a list.
const MemoryGraph3D = lazy(() => import("@/components/MemoryGraph3D"));

type PaneView = "facts" | "graph" | "settings";

function StatusStrip({ status }: { status: MemoryStatus }) {
  const items = [
    { label: "facts", value: status.facts.toLocaleString() },
    { label: "entities", value: status.entities.toLocaleString() },
    { label: "needs review", value: status.staged.toLocaleString() },
    { label: "episodes", value: status.episodes.toLocaleString() },
    { label: "on disk", value: formatBytes(status.dbBytes) },
  ];
  return (
    <div className="flex flex-wrap items-center gap-x-3 gap-y-1 px-3 py-2 text-[11px] text-muted-foreground">
      {items.map((it) => (
        <span key={it.label} className="tabular-nums">
          <span className="text-foreground/80">{it.value}</span> {it.label}
        </span>
      ))}
      {status.quarantined > 0 && (
        <span
          className="tabular-nums text-amber-500/90"
          title="Instruction-shaped text found in captured content, never stored as fact"
        >
          {status.quarantined} quarantined
        </span>
      )}
    </div>
  );
}

function Chip({
  active,
  onClick,
  children,
}: {
  active: boolean;
  onClick: () => void;
  children: React.ReactNode;
}) {
  return (
    <button
      type="button"
      onClick={onClick}
      data-even-ui={`memory-chip-${String(children)
        .toLowerCase()
        .replace(/[^a-z0-9]+/g, "-")}`}
      className={cn(
        "rounded-full border px-2 py-0.5 text-[11px] transition-colors",
        active
          ? "border-foreground/30 bg-foreground/10 text-foreground"
          : "border-border/60 text-muted-foreground hover:text-foreground",
      )}
    >
      {children}
    </button>
  );
}

function FactRow({
  fact,
  now,
  onChanged,
}: {
  fact: Fact;
  now: number;
  onChanged: () => void;
}) {
  const [editing, setEditing] = useState(false);
  const [draft, setDraft] = useState(fact.statement);
  const [confirmDelete, setConfirmDelete] = useState(false);
  const [busy, setBusy] = useState(false);

  useEffect(() => setDraft(fact.statement), [fact.statement]);

  const save = async () => {
    const next = draft.trim();
    setEditing(false);
    if (!next || next === fact.statement) {
      setDraft(fact.statement);
      return;
    }
    setBusy(true);
    await updateFact(fact.id, { statement: next });
    setBusy(false);
    onChanged();
  };

  const act = async (fn: () => Promise<unknown>) => {
    setBusy(true);
    await fn();
    setBusy(false);
    onChanged();
  };

  return (
    <div
      data-even-ui="memory-fact"
      data-fact-staged={fact.staged ? "1" : "0"}
      className={cn(
        "group border-b border-border/40 px-3 py-2 last:border-b-0",
        fact.staged && "bg-amber-500/[0.04]",
        busy && "opacity-50",
      )}
    >
      <div className="flex items-start gap-2">
        <div className="min-w-0 flex-1">
          {editing ? (
            <Input
              autoFocus
              value={draft}
              onChange={(e) => setDraft(e.target.value)}
              onBlur={save}
              onKeyDown={(e) => {
                if (e.key === "Enter") save();
                if (e.key === "Escape") {
                  setDraft(fact.statement);
                  setEditing(false);
                }
              }}
              className="h-7 text-[13px]"
            />
          ) : (
            <button
              type="button"
              onClick={() => setEditing(true)}
              title="Click to edit"
              className="block w-full text-left text-[13px] leading-snug text-foreground/90 hover:text-foreground"
            >
              {fact.statement}
            </button>
          )}

          <div className="mt-1 flex flex-wrap items-center gap-x-2 gap-y-1 text-[10.5px] text-muted-foreground">
            <span
              className="rounded border border-border/60 px-1 py-px"
              title={trustLabel(fact.trustTier)}
            >
              {TIER_LABEL[fact.trustTier]}
            </span>
            <span className="text-muted-foreground/70">{fact.decayClass}</span>
            {fact.sources.map((s) => (
              <span key={s.episodeId} className="text-muted-foreground/70">
                {formatSourceChip(s, now)}
              </span>
            ))}
            {fact.sources.length === 0 && (
              <span className="text-muted-foreground/50">
                no source recorded
              </span>
            )}
          </div>
        </div>

        <div className="flex shrink-0 items-center gap-1 opacity-0 transition-opacity group-hover:opacity-100 focus-within:opacity-100">
          {fact.staged && (
            <>
              <Button
                size="sm"
                variant="ghost"
                className="h-6 px-1.5 text-[11px]"
                onClick={() => act(() => decideStaged(fact.id, true))}
              >
                Keep
              </Button>
              <Button
                size="sm"
                variant="ghost"
                className="h-6 px-1.5 text-[11px]"
                onClick={() => act(() => decideStaged(fact.id, false))}
              >
                Discard
              </Button>
            </>
          )}
          {confirmDelete ? (
            <Button
              size="sm"
              variant="ghost"
              className="h-6 px-1.5 text-[11px] text-destructive"
              onClick={() => act(() => deleteFact(fact.id))}
              onBlur={() => setConfirmDelete(false)}
              autoFocus
            >
              Confirm
            </Button>
          ) : (
            <Button
              size="sm"
              variant="ghost"
              className="h-6 w-6 p-0"
              title="Forget this"
              onClick={() => setConfirmDelete(true)}
            >
              <Icon icon={Icons.trash} className="size-3.5" />
            </Button>
          )}
        </div>
      </div>

      {fact.staged && (
        <div className="mt-1 text-[10.5px] text-amber-600/90 dark:text-amber-400/80">
          Needs review. Nothing acts on this until you keep it.
        </div>
      )}
    </div>
  );
}

export default function MemoryPane({ className }: { className?: string }) {
  const [status, setStatus] = useState<MemoryStatus>(EMPTY_STATUS);
  const [facts, setFacts] = useState<Fact[]>([]);
  const [episodes, setEpisodes] = useState<Episode[]>([]);
  const [search, setSearch] = useState("");
  const [tiers, setTiers] = useState<TrustTier[]>([]);
  const [classes, setClasses] = useState<DecayClass[]>([]);
  const [stagedOnly, setStagedOnly] = useState(false);
  const [loading, setLoading] = useState(true);
  const [now, setNow] = useState(() => Date.now());
  const [view, setView] = useState<PaneView>("facts");
  const debounce = useRef<ReturnType<typeof setTimeout> | null>(null);

  const refresh = useCallback(async () => {
    const [s, f, eps] = await Promise.all([
      getStatus(),
      queryFacts({
        search,
        trustTiers: tiers,
        decayClasses: classes,
        stagedOnly,
        limit: 100,
      }),
      recentEpisodes(40),
    ]);
    setStatus(s);
    setFacts(f);
    setEpisodes(eps);
    setNow(Date.now());
    setLoading(false);
  }, [search, tiers, classes, stagedOnly]);

  useEffect(() => {
    setLoading(true);
    if (debounce.current) clearTimeout(debounce.current);
    debounce.current = setTimeout(refresh, 250);
    return () => {
      if (debounce.current) clearTimeout(debounce.current);
    };
  }, [refresh]);

  const toggle = <T,>(list: T[], v: T, set: (next: T[]) => void) =>
    set(list.includes(v) ? list.filter((x) => x !== v) : [...list, v]);

  const empty = useMemo(
    () => !loading && facts.length === 0,
    [loading, facts.length],
  );

  return (
    <div className={cn("flex h-full min-h-0 flex-col text-sm", className)}>
      <StatusStrip status={status} />

      <div className="flex items-center justify-between border-t border-border/40 px-3 py-1">
        <span className="text-[11px] text-muted-foreground">
          {view === "settings"
            ? "What Even may record"
            : view === "graph"
              ? "How it connects"
              : "What Even remembers"}
        </span>
        <div className="flex items-center gap-1">
          <button
            type="button"
            data-even-ui="memory-toggle-graph"
            onClick={() => setView((v) => (v === "graph" ? "facts" : "graph"))}
            className={cn(
              "rounded px-1.5 py-0.5 text-[11px] hover:text-foreground",
              view === "graph" ? "text-foreground" : "text-muted-foreground",
            )}
          >
            {view === "graph" ? "Back to facts" : "Graph"}
          </button>
          <button
            type="button"
            data-even-ui="memory-toggle-settings"
            onClick={() => setView((v) => (v === "settings" ? "facts" : "settings"))}
            className={cn(
              "rounded px-1.5 py-0.5 text-[11px] hover:text-foreground",
              view === "settings" ? "text-foreground" : "text-muted-foreground",
            )}
          >
            {view === "settings" ? "Back to facts" : "Capture settings"}
          </button>
        </div>
      </div>

      {view === "settings" && (
        <MemorySettings className="min-h-0 flex-1 overflow-y-auto" />
      )}

      {view === "graph" && (
        <Suspense
          fallback={
            <div className="flex min-h-0 flex-1 items-center justify-center text-[12px] text-muted-foreground">
              Drawing your graph...
            </div>
          }
        >
          <MemoryGraph3D />
        </Suspense>
      )}

      {view === "facts" && (
        <>
          <div className="border-y border-border/40 px-3 py-2">
            <Input
              value={search}
              onChange={(e) => setSearch(e.target.value)}
              placeholder="Search what Even remembers"
              data-even-ui="memory-search"
              className="h-7 text-[13px]"
            />
            <div className="mt-2 flex flex-wrap items-center gap-1">
              {TRUST_TIERS.map((t) => (
                <Chip
                  key={t}
                  active={tiers.includes(t)}
                  onClick={() => toggle(tiers, t, setTiers)}
                >
                  {TIER_LABEL[t]}
                </Chip>
              ))}
              <span className="mx-1 h-3 w-px bg-border/60" />
              {DECAY_CLASSES.map((c) => (
                <Chip
                  key={c}
                  active={classes.includes(c)}
                  onClick={() => toggle(classes, c, setClasses)}
                >
                  {c}
                </Chip>
              ))}
              <span className="mx-1 h-3 w-px bg-border/60" />
              <Chip
                active={stagedOnly}
                onClick={() => setStagedOnly(!stagedOnly)}
              >
                needs review{status.staged > 0 ? ` (${status.staged})` : ""}
              </Chip>
            </div>
          </div>

          <div className="min-h-0 flex-1 overflow-y-auto">
            {loading && facts.length === 0 && (
              <div className="px-3 py-6 text-center text-[12px] text-muted-foreground">
                Reading your graph...
              </div>
            )}

            {empty && status.episodes === 0 && (
              <div className="mx-3 my-6 rounded-md border border-border/50 px-4 py-5 text-[12px] leading-relaxed text-muted-foreground">
                <div className="mb-1 text-[13px] text-foreground/90">
                  Nothing recorded yet.
                </div>
                Even Memory records nothing until you turn a source on. Choose
                what it may read, per terminal, per agent, per site, in capture
                settings. Everything stays on this machine, and you can edit or
                delete anything here at any time.
              </div>
            )}

            {empty && status.episodes > 0 && (
              <div
                data-even-ui="memory-raw-record"
                className="mx-3 my-4 rounded-md border border-border/50 px-4 py-3 text-[12px] leading-relaxed text-muted-foreground"
              >
                <div className="mb-1 text-[13px] text-foreground/90">
                  Recording, nothing distilled yet.
                </div>
                Even has kept {status.episodes.toLocaleString()} moments and
                noticed {status.entities.toLocaleString()} things, but has not
                turned any of it into a fact. Facts come from commitments,
                errors and statements about you, so plain browsing and output
                often produce none. The raw record is below.
              </div>
            )}

            {empty &&
              episodes.map((e) => (
                <div key={e.id} className="border-b border-border/40 px-3 py-2 last:border-b-0">
                  <div className="text-[12px] leading-snug text-foreground/80">
                    {cleanTerminalText(e.snippet) || "(no text)"}
                  </div>
                  <div className="mt-1 text-[10.5px] text-muted-foreground/70">
                    {formatSourceChip(
                      { episodeId: e.id, source: e.source, origin: e.origin, ts: e.ts },
                      now,
                    )}
                    {" · "}
                    {e.kind}
                  </div>
                </div>
              ))}

            {facts.map((f) => (
              <FactRow key={f.id} fact={f} now={now} onChanged={refresh} />
            ))}
          </div>
        </>
      )}
    </div>
  );
}
