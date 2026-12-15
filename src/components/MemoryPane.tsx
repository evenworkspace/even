import { useCallback, useEffect, useMemo, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { cn } from "@/lib/utils";
import { Icon, Icons } from "@/components/icons";
import { Input } from "@/components/ui/input";
import { Button } from "@/components/ui/button";
import {
  FACT_KINDS,
  KIND_LABEL,
  addFact,
  confirmFact,
  fmtDue,
  forgetFact,
  journalGet,
  journalSet,
  listFacts,
  memoryStats,
  relTime,
  sourceLabel,
  updateFact,
  journalArchive,
  tidyConfigSet,
  tidyFlagResolve,
  tidyHeadline,
  tidyRun,
  tidyStatus,
  tidyUndo,
  undoablePass,
  type ArchivedEntry,
  type Fact,
  type FactKind,
  type MemoryStats,
  type TidyFlag,
  type TidyStatus,
} from "@/lib/memory";
import { plainError } from "@/lib/plainError";

// What your assistant knows about you. Every fact is visible, says where it
// came from, and can be edited or forgotten. Facts the assistant was not told
// by you wait under "To confirm" and are never used until you say yes.

type View = "facts" | "pending" | "journal";

function FactRow({ f, onChanged }: { f: Fact; onChanged: () => void }) {
  const [editing, setEditing] = useState(false);
  const [text, setText] = useState(f.text);
  const save = async () => {
    const t = text.trim();
    if (t && t !== f.text) await updateFact(f.id, { text: t }).catch(() => {});
    setEditing(false);
    onChanged();
  };
  return (
    <div className="group flex items-start gap-2 rounded-md px-2 py-1.5 hover:bg-muted/50">
      <div className="min-w-0 flex-1">
        {editing ? (
          <Input
            autoFocus
            value={text}
            onChange={(e) => setText(e.target.value)}
            onBlur={save}
            onKeyDown={(e) => {
              if (e.key === "Enter") void save();
              if (e.key === "Escape") {
                setText(f.text);
                setEditing(false);
              }
            }}
            className="h-7 text-[13px]"
          />
        ) : (
          <div className="text-[13px] leading-snug text-foreground">{f.text}</div>
        )}
        <div className="mt-0.5 flex flex-wrap gap-x-2 text-[11px] text-muted-foreground">
          {f.dueMs > 0 && (
            <span className={cn("font-medium", f.status === "past" ? "text-muted-foreground" : "text-foreground/80")}>
              {f.status === "past" ? "was " : ""}
              {fmtDue(f.dueMs)}
            </span>
          )}
          <span>{sourceLabel(f)}</span>
          {f.scope && <span>· {f.scope}</span>}
          <span>· updated {relTime(f.updatedMs)}</span>
          {f.uses > 0 && <span>· used {f.uses}×</span>}
          {f.status === "pending" && f.quote && <span className="italic">· “{f.quote}”</span>}
        </div>
      </div>
      {f.status === "pending" ? (
        <div className="flex shrink-0 gap-1">
          <Button
            size="sm"
            variant="secondary"
            className="h-6 px-2 text-[11px]"
            onClick={() => void confirmFact(f.id, true).then(onChanged)}
          >
            Keep
          </Button>
          <Button
            size="sm"
            variant="ghost"
            className="h-6 px-2 text-[11px]"
            onClick={() => void confirmFact(f.id, false).then(onChanged)}
          >
            Discard
          </Button>
        </div>
      ) : (
        <div className="flex shrink-0 items-center gap-0.5 opacity-0 transition-opacity group-hover:opacity-100">
          <button
            title={f.pinned ? "Unpin" : "Pin: always in your assistant's context"}
            className={cn("rounded p-1 hover:bg-muted", f.pinned && "opacity-100 text-foreground")}
            onClick={() => void updateFact(f.id, { pinned: !f.pinned }).then(onChanged)}
          >
            <Icon icon={Icons.pin} size={13} />
          </button>
          <button title="Edit" className="rounded p-1 hover:bg-muted" onClick={() => setEditing(true)}>
            <Icon icon={Icons.edit} size={13} />
          </button>
          <button
            title="Forget"
            className="rounded p-1 hover:bg-muted"
            onClick={() => void forgetFact(f.id).then(onChanged)}
          >
            <Icon icon={Icons.trash} size={13} />
          </button>
        </div>
      )}
      {f.pinned && f.status !== "pending" && (
        <Icon icon={Icons.pin} size={11} className="mt-1 shrink-0 text-muted-foreground group-hover:hidden" />
      )}
    </div>
  );
}

function AddFact({ onAdded, onClose }: { onAdded: () => void; onClose: () => void }) {
  const [text, setText] = useState("");
  const [kind, setKind] = useState<FactKind>("note");
  const [pinned, setPinned] = useState(false);
  const submit = async () => {
    const t = text.trim();
    if (!t) return;
    await addFact({ text: t, kind, pinned }).catch(() => {});
    setText("");
    onAdded();
    onClose();
  };
  return (
    <div className="mx-3 mb-2 space-y-2 rounded-lg border border-border bg-card p-3">
      <textarea
        autoFocus
        rows={2}
        value={text}
        placeholder="Something your assistant should always know, e.g. “Anna handles invoices for Even”"
        onChange={(e) => setText(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Enter" && !e.shiftKey) {
            e.preventDefault();
            void submit();
          }
        }}
        className="w-full resize-none rounded-md border border-border bg-background px-2 py-1.5 text-[12.5px] leading-relaxed text-foreground outline-none"
      />
      <div className="flex items-center gap-2">
        <select
          value={kind}
          onChange={(e) => setKind(e.target.value as FactKind)}
          className="h-7 rounded-md border border-border bg-background px-1.5 text-[12px] text-foreground"
        >
          {FACT_KINDS.map((k) => (
            <option key={k} value={k}>
              {KIND_LABEL[k]}
            </option>
          ))}
        </select>
        <label className="flex items-center gap-1.5 text-[11.5px] text-muted-foreground">
          <input type="checkbox" checked={pinned} onChange={(e) => setPinned(e.target.checked)} />
          Always include
        </label>
        <div className="ml-auto flex gap-1">
          <Button size="sm" variant="ghost" className="h-7 text-[12px]" onClick={onClose}>
            Cancel
          </Button>
          <Button size="sm" className="h-7 text-[12px]" disabled={!text.trim()} onClick={() => void submit()}>
            Remember
          </Button>
        </div>
      </div>
    </div>
  );
}

const GROUP_PAGE = 25;

function KindGroup({ kind, rows, onChanged }: { kind: FactKind; rows: Fact[]; onChanged: () => void }) {
  const [all, setAll] = useState(false);
  const shown = all ? rows : rows.slice(0, GROUP_PAGE);
  return (
    <div className="mt-3 first:mt-1">
      <div className="flex items-center gap-1.5 px-2 pb-1 text-[11px] font-medium text-muted-foreground">
        {KIND_LABEL[kind]}
        <span className="tabular-nums font-normal normal-case tracking-normal text-muted-foreground/70">{rows.length}</span>
      </div>
      {shown.map((f) => (
        <FactRow key={f.id} f={f} onChanged={onChanged} />
      ))}
      {rows.length > GROUP_PAGE && (
        <button className="px-2 py-1 text-[11.5px] text-muted-foreground hover:text-foreground" onClick={() => setAll(!all)}>
          {all ? "Show less" : `Show all ${rows.length}`}
        </button>
      )}
    </div>
  );
}

function TidySchedule({ tidy, onChanged }: { tidy: TidyStatus | null; onChanged: () => void }) {
  const [time, setTime] = useState(tidy?.config.time ?? "03:30");
  useEffect(() => {
    if (tidy) setTime(tidy.config.time);
  }, [tidy?.config.time]);
  if (!tidy) return null;
  const save = (patch: { enabled?: boolean; time?: string }) => void tidyConfigSet(patch).then(onChanged).catch(() => {});
  return (
    <label className="flex items-center gap-1.5 text-[11.5px] text-muted-foreground" data-even-ui="memory-tidy-schedule">
      <input type="checkbox" checked={tidy.config.enabled} onChange={(e) => save({ enabled: e.target.checked })} />
      Tidy every night at
      <input
        type="time"
        value={time}
        disabled={!tidy.config.enabled}
        onChange={(e) => setTime(e.target.value)}
        onBlur={() => time && time !== tidy.config.time && save({ time })}
        className="h-6 rounded border border-border bg-background px-1 text-[11.5px] text-foreground disabled:opacity-50"
      />
    </label>
  );
}

const STATE_LABEL: Record<ArchivedEntry["state"], string> = {
  open: "open",
  note: "note",
  closed: "done",
  stale: "set aside",
};

function JournalArchive({ count }: { count: number }) {
  const [open, setOpen] = useState(false);
  const [rows, setRows] = useState<ArchivedEntry[]>([]);
  useEffect(() => {
    if (open) void journalArchive(300).then(setRows).catch(() => {});
  }, [open, count]);
  if (!count) return null;
  return (
    <div className="shrink-0">
      <button
        className="flex items-center gap-1.5 text-[11px] font-medium text-muted-foreground hover:text-foreground"
        onClick={() => setOpen(!open)}
      >
        <Icon icon={open ? Icons.chevronDown : Icons.chevronRight} size={11} />
        Older entries
        <span className="font-normal normal-case tracking-normal text-muted-foreground/70">{count.toLocaleString()}</span>
      </button>
      {open && (
        <div className="mt-1 max-h-48 overflow-y-auto rounded-md border border-border p-2 font-mono text-[11.5px] leading-relaxed text-muted-foreground">
          {rows.map((r) => (
            <div key={r.id}>
              {r.day} <span className="text-foreground/80">{r.text}</span> <span className="opacity-70">({STATE_LABEL[r.state]})</span>
            </div>
          ))}
        </div>
      )}
    </div>
  );
}

function Journal({ tidy, onTidyChanged }: { tidy: TidyStatus | null; onTidyChanged: () => void }) {
  const [text, setText] = useState("");
  const [dirty, setDirty] = useState(false);
  const lastPass = tidy?.passes[0]?.id;
  useEffect(() => {
    // A tidy moves old entries out: show the journal as it is now.
    if (!dirty) void journalGet().then(setText).catch(() => {});
  }, [lastPass]);
  return (
    <div className="flex min-h-0 flex-1 flex-col gap-2 p-3">
      <p className="text-[11px] text-muted-foreground">
        Your assistant's working notes: open loops, promises it made, what it is waiting on. You can edit them.
      </p>
      {tidy?.summary && (
        <div className="shrink-0 rounded-md border border-border bg-muted/40 p-2" data-even-ui="memory-journal-summary">
          <div className="pb-1 text-[11px] font-medium text-muted-foreground">Older entries, condensed</div>
          <div className="max-h-32 overflow-y-auto whitespace-pre-wrap text-[12px] leading-relaxed text-foreground/90">{tidy.summary}</div>
        </div>
      )}
      <JournalArchive count={tidy?.archived ?? 0} />
      <textarea
        value={text}
        onChange={(e) => {
          setText(e.target.value);
          setDirty(true);
        }}
        className="min-h-0 flex-1 resize-none rounded-md border border-border bg-background p-2 font-mono text-[12px] leading-relaxed text-foreground outline-none"
        placeholder="Empty for now."
      />
      <div className="flex items-center justify-between gap-2">
        <TidySchedule tidy={tidy} onChanged={onTidyChanged} />
        <Button
          size="sm"
          disabled={!dirty}
          onClick={() => void journalSet(text).then(() => setDirty(false))}
          className="h-7 text-[12px]"
        >
          Save
        </Button>
      </div>
    </div>
  );
}

function TidyBar({ tidy, onChanged }: { tidy: TidyStatus | null; onChanged: () => void }) {
  const [busy, setBusy] = useState(false);
  const [open, setOpen] = useState(false);
  const [err, setErr] = useState<string | null>(null);
  if (!tidy) return null;
  const running = busy || tidy.running;
  const last = tidy.passes.find((p) => !p.undone) ?? null;
  const undo = undoablePass(tidy.passes);
  const run = async () => {
    setBusy(true);
    setErr(null);
    try {
      const r = await tidyRun();
      if (r.changed) setOpen(true);
    } catch (e) {
      setErr(plainError(e));
    } finally {
      setBusy(false);
      onChanged();
    }
  };
  return (
    <div className="shrink-0 border-b border-border px-4 py-2" data-even-ui="memory-tidy">
      <div className="flex items-center gap-2">
        <Icon icon={Icons.assistant} size={13} className="shrink-0 text-muted-foreground" />
        <button
          className="min-w-0 flex-1 truncate text-left text-[11.5px] text-muted-foreground hover:text-foreground disabled:hover:text-muted-foreground"
          disabled={!last}
          onClick={() => setOpen(!open)}
          title={last?.note}
        >
          {running ? "Tidying memory…" : tidyHeadline(tidy)}
          {!running && last && <span className="text-muted-foreground/70">{open ? " · hide" : " · what changed"}</span>}
        </button>
        {undo && !running && (
          <Button
            size="sm"
            variant="ghost"
            className="h-6 shrink-0 px-2 text-[11px]"
            onClick={() =>
              void tidyUndo(undo.id)
                .catch((e) => setErr(plainError(e)))
                .then(onChanged)
            }
          >
            Undo
          </Button>
        )}
        <Button
          size="sm"
          variant="secondary"
          className="h-6 shrink-0 px-2 text-[11px]"
          disabled={running}
          onClick={() => void run()}
          data-even-ui="memory-tidy-now"
        >
          {running ? (
            <span className="inline-block h-3 w-3 animate-spin rounded-full border-2 border-muted-foreground/25 border-t-muted-foreground" />
          ) : (
            "Tidy now"
          )}
        </Button>
      </div>
      {err && <div className="pt-1 text-[11.5px] text-destructive">{err}</div>}
      {open && last && (
        <div className="pt-1.5 text-[11.5px] leading-relaxed text-muted-foreground">
          <div className="text-foreground/90">{last.note}</div>
          <ul className="mt-1 list-disc space-y-0.5 pl-4">
            {last.items.map((it, i) => (
              <li key={i}>{it}</li>
            ))}
          </ul>
          {last.contextAfter < last.contextBefore && (
            <div className="mt-1">
              Journal context each turn: {last.contextBefore.toLocaleString()} → {last.contextAfter.toLocaleString()} characters.
            </div>
          )}
          <div className="mt-1 text-muted-foreground/70">Nothing was deleted. You can undo the latest tidy for 7 days.</div>
        </div>
      )}
    </div>
  );
}

function FlagRow({ flag, onChanged }: { flag: TidyFlag; onChanged: () => void }) {
  return (
    <div className="mx-2 mb-2 rounded-md border border-border p-2" data-even-ui="memory-flag">
      <div className="pb-1 text-[11.5px] text-muted-foreground">{flag.note}</div>
      {flag.facts.map((f) => (
        <div key={f.id} className="flex items-start gap-2 py-0.5">
          <div className="min-w-0 flex-1 text-[13px] leading-snug text-foreground">
            {f.text}
            <span className="ml-1.5 text-[11px] text-muted-foreground">
              {sourceLabel(f)} · updated {relTime(f.updatedMs)}
            </span>
          </div>
          <Button
            size="sm"
            variant="ghost"
            className="h-6 shrink-0 px-2 text-[11px]"
            onClick={() => void forgetFact(f.id).then(onChanged)}
          >
            Forget
          </Button>
        </div>
      ))}
      <div className="flex justify-end pt-1">
        <Button
          size="sm"
          variant="secondary"
          className="h-6 px-2 text-[11px]"
          onClick={() => void tidyFlagResolve(flag.id).then(onChanged)}
        >
          Keep both
        </Button>
      </div>
    </div>
  );
}

export default function MemoryPane({ className, embedded }: { className?: string; embedded?: boolean }) {
  const [view, setView] = useState<View>("facts");
  const [facts, setFacts] = useState<Fact[]>([]);
  const [pending, setPending] = useState<Fact[]>([]);
  const [past, setPast] = useState<Fact[]>([]);
  const [showPast, setShowPast] = useState(false);
  const [stats, setStats] = useState<MemoryStats | null>(null);
  const [q, setQ] = useState("");
  const [error, setError] = useState<string | null>(null);
  const [tidy, setTidy] = useState<TidyStatus | null>(null);

  const refresh = useCallback(async () => {
    try {
      const [a, p, s, h, t] = await Promise.all([
        listFacts({ status: "active", query: q.trim() || undefined, limit: 2000 }),
        listFacts({ status: "pending", limit: 500 }),
        memoryStats(),
        listFacts({ status: "past", query: q.trim() || undefined, limit: 300 }),
        tidyStatus().catch(() => null),
      ]);
      setFacts(a);
      setPending(p);
      setPast(h.sort((x, y) => y.dueMs - x.dueMs));
      setStats(s);
      setTidy(t);
      setError(null);
    } catch (e) {
      setError(plainError(e));
    }
  }, [q]);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  // The assistant writes memory mid-conversation; refresh when it does.
  useEffect(() => {
    const un = listen("even-memory-changed", () => void refresh());
    const unTidy = listen("memory-tidied", () => void refresh());
    const t = window.setInterval(() => void refresh(), 15000);
    return () => {
      void un.then((f) => f());
      void unTidy.then((f) => f());
      window.clearInterval(t);
    };
  }, [refresh]);

  const grouped = useMemo(() => {
    const g = new Map<FactKind, Fact[]>();
    for (const f of facts) {
      const arr = g.get(f.kind) ?? [];
      arr.push(f);
      g.set(f.kind, arr);
    }
    return FACT_KINDS.filter((k) => g.has(k)).map((k) => [k, g.get(k)!] as const);
  }, [facts]);

  const flagsOpen = tidy?.flags ?? [];
  const toConfirm = pending.length + flagsOpen.length;
  const [adding, setAdding] = useState(false);
  const [pendingAll, setPendingAll] = useState(false);
  const pendingShown = pendingAll ? pending : pending.slice(0, 50);
  const decideAll = async (accept: boolean) => {
    for (const f of pending) await confirmFact(f.id, accept).catch(() => {});
    void refresh();
  };

  return (
    <div className={cn("flex min-h-0 flex-col bg-background", className)} data-tour="memory">
      <div className="shrink-0 border-b border-border px-4 pb-3 pt-3">
        <div className="flex items-center gap-2">
          {/* Inside the Assistant's drawer the drawer bar already says Memory. */}
          {!embedded && (
            <>
              <Icon icon={Icons.brain} size={15} className="text-muted-foreground" />
              <span className="text-[13px] font-medium text-foreground">Memory</span>
            </>
          )}
          {stats && (
            <span className={cn("text-[11.5px] tabular-nums text-muted-foreground", !embedded && "ml-auto")}>
              {stats.active.toLocaleString()} {stats.active === 1 ? "fact" : "facts"} · {stats.episodes.toLocaleString()} messages
            </span>
          )}
        </div>
        <div className="mt-2.5 grid grid-cols-3 gap-0.5 rounded-lg bg-muted p-0.5">
          {(["facts", "pending", "journal"] as View[]).map((v) => (
            <button
              key={v}
              onClick={() => setView(v)}
              className={cn(
                "flex h-7 items-center justify-center gap-1.5 rounded-md text-[12px] text-muted-foreground transition-colors hover:text-foreground",
                view === v && "bg-background text-foreground shadow-sm",
              )}
            >
              {v === "facts" ? "Facts" : v === "pending" ? "To confirm" : "Journal"}
              {v === "pending" && toConfirm > 0 && (
                <span className="rounded-full bg-foreground px-1.5 text-[10px] font-medium leading-4 text-background tabular-nums">
                  {toConfirm > 99 ? "99+" : toConfirm}
                </span>
              )}
            </button>
          ))}
        </div>
      </div>

      <TidyBar tidy={tidy} onChanged={() => void refresh()} />

      {error && <div className="px-4 py-2 text-[12px] text-destructive">{error}</div>}

      {view === "facts" && (
        <>
          <div className="flex shrink-0 items-center gap-1.5 px-3 pb-2 pt-3">
            <Input value={q} onChange={(e) => setQ(e.target.value)} placeholder="Search memory" className="h-7 flex-1 text-[12px]" />
            {!adding && (
              <Button size="sm" variant="secondary" className="h-7 shrink-0 px-2.5 text-[12px]" onClick={() => setAdding(true)}>
                <Icon icon={Icons.threadNew} size={13} className="mr-1" /> Add
              </Button>
            )}
          </div>
          {adding && <AddFact onAdded={() => void refresh()} onClose={() => setAdding(false)} />}
          <div className="min-h-0 flex-1 overflow-y-auto px-1 pb-3">
            {grouped.length === 0 && (
              <div className="px-4 py-10 text-center text-[12px] leading-relaxed text-muted-foreground">
                {q ? "Nothing matches." : "Nothing yet. Chat with your assistant and it will remember what matters, or add a fact yourself."}
              </div>
            )}
            {grouped.map(([kind, rows]) => (
              <KindGroup key={kind} kind={kind} rows={rows} onChanged={() => void refresh()} />
            ))}
            {past.length > 0 && (
              <div className="mt-4">
                <button
                  className="flex items-center gap-1.5 px-2 pb-1 text-[11px] font-medium text-muted-foreground hover:text-foreground"
                  onClick={() => setShowPast(!showPast)}
                >
                  <Icon icon={showPast ? Icons.chevronDown : Icons.chevronRight} size={11} />
                  Past
                  <span className="font-normal normal-case tracking-normal text-muted-foreground/70">{stats?.past ?? past.length}</span>
                </button>
                {showPast && past.map((f) => <FactRow key={f.id} f={f} onChanged={() => void refresh()} />)}
              </div>
            )}
            {!q && stats && stats.active > facts.length && (
              <p className="px-3 pt-3 text-[11px] text-muted-foreground">
                Showing the {facts.length.toLocaleString()} most recent of {stats.active.toLocaleString()} facts. Search finds any of them.
              </p>
            )}
          </div>
        </>
      )}

      {view === "pending" && (
        <div className="min-h-0 flex-1 overflow-y-auto px-1 pb-3">
          <div className="flex items-start gap-2 px-3 pb-2 pt-3">
            <p className="flex-1 text-[11.5px] leading-relaxed text-muted-foreground">
              Things your assistant noticed but you never told it. They are not used until you keep them.
            </p>
            {pending.length > 1 && (
              <div className="flex shrink-0 gap-1">
                <Button size="sm" variant="secondary" className="h-6 px-2 text-[11px]" onClick={() => void decideAll(true)}>
                  Keep all
                </Button>
                <Button size="sm" variant="ghost" className="h-6 px-2 text-[11px]" onClick={() => void decideAll(false)}>
                  Discard all
                </Button>
              </div>
            )}
          </div>
          {flagsOpen.length > 0 && (
            <div className="pb-2">
              <div className="px-3 pb-1.5 text-[11px] font-medium text-muted-foreground">Might conflict</div>
              {flagsOpen.map((fl) => (
                <FlagRow key={fl.id} flag={fl} onChanged={() => void refresh()} />
              ))}
            </div>
          )}
          {toConfirm === 0 && <div className="px-4 py-10 text-center text-[12px] text-muted-foreground">Nothing to confirm.</div>}
          {pendingShown.map((f) => (
            <FactRow key={f.id} f={f} onChanged={() => void refresh()} />
          ))}
          {pending.length > 50 && (
            <button className="px-3 py-1 text-[11.5px] text-muted-foreground hover:text-foreground" onClick={() => setPendingAll(!pendingAll)}>
              {pendingAll ? "Show less" : `Show all ${pending.length}`}
            </button>
          )}
        </div>
      )}

      {view === "journal" && <Journal tidy={tidy} onTidyChanged={() => void refresh()} />}
    </div>
  );
}
