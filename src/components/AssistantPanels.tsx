import { useEffect, useMemo, useState, type ReactNode } from "react";
import { invoke } from "@tauri-apps/api/core";
import { Icon, Icons } from "@/components/icons";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { MissionTargets } from "@/components/MissionTargets";
import { RunHistory, RunList } from "@/components/RunHistory";
import { cn } from "@/lib/utils";
import {
  describeSchedule,
  eaCompanyCreate,
  eaCompanyDelete,
  eaCompanySet,
  eaMissionDelete,
  eaMissionSet,
  eaRoutineChecklist,
  eaRoutineCreate,
  eaRoutineDelete,
  eaRoutineRun,
  routineRunning,
  eaRoutineSet,
  openCompany,
  sendToEa,
  useCompanies,
  useMissions,
  useRoutines,
  type CheckItem,
  type Company,
  type Mission,
  type Routine,
  type Schedule,
} from "@/lib/ea";
import { plainError } from "@/lib/plainError";

// The Assistant's drawer: routines, missions and companies. Everything here
// can be managed by hand. Routines and companies are created, edited and
// deleted directly; a mission is started by describing the goal (the
// assistant drafts the plan and team for your approval) and is then paused,
// resumed, finished or deleted here. Long lists get a search box, and
// finished missions fold away.

const SEARCH_FROM = 6;

// ---- shared bits -------------------------------------------------------------

export function Switch({ on, onClick, label }: { on: boolean; onClick: () => void; label?: string }) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={on}
      aria-label={label}
      onClick={onClick}
      className={cn("relative h-4 w-7 shrink-0 rounded-full transition-colors", on ? "bg-foreground" : "bg-muted-foreground/30")}
    >
      <span className={cn("absolute top-0.5 h-3 w-3 rounded-full bg-background transition-all", on ? "left-3.5" : "left-0.5")} />
    </button>
  );
}

export function Empty({ text }: { text: string }) {
  return <div className="px-3 py-10 text-center text-[12px] leading-relaxed text-muted-foreground">{text}</div>;
}

export function PanelShell({
  intro,
  action,
  search,
  onSearch,
  showSearch,
  children,
  top,
}: {
  intro: string;
  action?: ReactNode;
  search: string;
  onSearch: (v: string) => void;
  showSearch: boolean;
  children: ReactNode;
  top?: ReactNode;
}) {
  return (
    <div className="flex min-h-0 flex-1 flex-col">
      <div className="space-y-2.5 border-b border-border/60 px-4 py-3">
        <p className="text-[12px] leading-relaxed text-muted-foreground">{intro}</p>
        {action}
        {showSearch && (
          <Input value={search} onChange={(e) => onSearch(e.target.value)} placeholder="Search" className="h-7 text-[12px]" />
        )}
      </div>
      {top}
      <div className="min-h-0 flex-1 space-y-1.5 overflow-y-auto px-3 py-3">{children}</div>
    </div>
  );
}

function Field({ label, children }: { label: string; children: ReactNode }) {
  return (
    <label className="block space-y-1">
      <span className="text-[11px] font-medium text-muted-foreground">{label}</span>
      {children}
    </label>
  );
}

const textareaCls =
  "w-full resize-none rounded-md border border-border bg-background px-2 py-1.5 text-[12.5px] leading-relaxed text-foreground outline-none";
const selectCls = "h-7 rounded-md border border-border bg-background px-1.5 text-[12px] text-foreground";

function Card({ children, className }: { children: ReactNode; className?: string }) {
  return <div className={cn("rounded-lg border border-border bg-card px-3 py-2.5", className)}>{children}</div>;
}

export function useConfirm(): [string | null, (id: string | null) => void] {
  const [id, setId] = useState<string | null>(null);
  useEffect(() => {
    if (!id) return;
    const t = window.setTimeout(() => setId(null), 4000);
    return () => window.clearTimeout(t);
  }, [id]);
  return [id, setId];
}

// ---- Always on ---------------------------------------------------------------

function AlwaysOnRow() {
  const [st, setSt] = useState<{ alwaysOn: boolean; serving: boolean } | null>(null);
  useEffect(() => {
    void invoke<{ alwaysOn: boolean; serving: boolean }>("ea_always_on_get").then(setSt).catch(() => {});
  }, []);
  if (!st) return null;
  return (
    <div className="mx-3 mt-3 flex items-start gap-3 rounded-lg border border-border bg-card px-3 py-2.5">
      <div className="min-w-0 flex-1">
        <div className="text-[13px] font-medium text-foreground">Always on</div>
        <div className="text-[11.5px] leading-snug text-muted-foreground">
          Start at login and keep running with the window closed, so routines and Telegram work while you're away.
          {st.serving && " Running in serve mode now."}
        </div>
      </div>
      <Switch
        label="Always on"
        on={st.alwaysOn}
        onClick={() =>
          void invoke<{ alwaysOn: boolean; serving: boolean }>("ea_always_on_set", { enabled: !st.alwaysOn })
            .then(setSt)
            .catch(() => {})
        }
      />
    </div>
  );
}

// ---- Routines ------------------------------------------------------------------

const DAY_NAMES = ["S", "M", "T", "W", "T", "F", "S"];

type When = "daily" | "interval" | "once";

function toLocalInput(ms: number): string {
  const d = new Date(ms - new Date().getTimezoneOffset() * 60000);
  return d.toISOString().slice(0, 16);
}

type Draft = { id?: string; text: string };

/** The routine's checklist, edited as a list: reword, reorder, add, remove. */
function ChecklistEditor({ items, onChange }: { items: Draft[]; onChange: (v: Draft[]) => void }) {
  const set = (i: number, text: string) => onChange(items.map((x, j) => (j === i ? { ...x, text } : x)));
  const move = (i: number, d: number) => {
    const j = i + d;
    if (j < 0 || j >= items.length) return;
    const next = [...items];
    [next[i], next[j]] = [next[j], next[i]];
    onChange(next);
  };
  const btn = "flex h-6 w-5 shrink-0 items-center justify-center rounded text-[11px] text-muted-foreground hover:bg-muted hover:text-foreground disabled:opacity-30";
  return (
    <div className="space-y-1">
      {items.map((it, i) => (
        <div key={it.id ?? `new-${i}`} className="flex items-center gap-1">
          <span className="w-4 shrink-0 text-right text-[11px] tabular-nums text-muted-foreground">{i + 1}.</span>
          <Input
            value={it.text}
            onChange={(e) => set(i, e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") {
                e.preventDefault();
                onChange([...items.slice(0, i + 1), { text: "" }, ...items.slice(i + 1)]);
              }
            }}
            placeholder="Check something"
            className="h-6 flex-1 text-[12px]"
          />
          <button type="button" className={btn} aria-label="Move up" disabled={i === 0} onClick={() => move(i, -1)}>
            ↑
          </button>
          <button type="button" className={btn} aria-label="Move down" disabled={i === items.length - 1} onClick={() => move(i, 1)}>
            ↓
          </button>
          <button type="button" className={btn} aria-label="Remove item" onClick={() => onChange(items.filter((_, j) => j !== i))}>
            <Icon icon={Icons.close} size={11} />
          </button>
        </div>
      ))}
      <button
        type="button"
        className="text-[11px] font-medium text-muted-foreground hover:text-foreground"
        onClick={() => onChange([...items, { text: "" }])}
      >
        {items.length ? "Add an item" : "Add a checklist"}
      </button>
    </div>
  );
}

/** The checklist on a routine card: what was ticked in the last run. */
function ChecklistView({ items }: { items: CheckItem[] }) {
  const [open, setOpen] = useState(false);
  const done = items.filter((c) => c.done).length;
  return (
    <div className="mt-1.5">
      <button type="button" className="flex items-center gap-1 text-[11.5px] text-muted-foreground hover:text-foreground" onClick={() => setOpen(!open)}>
        <Icon icon={open ? Icons.chevronDown : Icons.chevronRight} size={11} />
        Checklist · {items.length} item{items.length === 1 ? "" : "s"}
        {done > 0 && `, ${done} done last run`}
      </button>
      {open && (
        <ol className="mt-1 space-y-0.5 pl-4">
          {items.map((c) => (
            <li key={c.id} className="flex gap-1.5 text-[11.5px] leading-snug">
              <span className={cn("mt-1 h-2 w-2 shrink-0 rounded-sm border", c.done ? "border-emerald-500 bg-emerald-500" : "border-muted-foreground/40")} />
              <span className={cn("text-foreground/75", c.done && "text-muted-foreground")}>
                {c.text}
                {c.note && <span className="text-muted-foreground"> · {c.note}</span>}
              </span>
            </li>
          ))}
        </ol>
      )}
    </div>
  );
}

function RoutineForm({ initial, onDone }: { initial?: Routine; onDone: () => void }) {
  const s0 = initial?.schedule;
  const [name, setName] = useState(initial?.name ?? "");
  const [task, setTask] = useState(initial?.task ?? "");
  const [when, setWhen] = useState<When>(s0?.kind ?? "daily");
  const [time, setTime] = useState(s0?.kind === "daily" ? s0.time.padStart(5, "0") : "08:00");
  const [days, setDays] = useState<number[]>(s0?.kind === "daily" ? (s0.days ?? []) : [1, 2, 3, 4, 5]);
  const [every, setEvery] = useState(s0?.kind === "interval" ? (s0.minutes % 60 === 0 ? s0.minutes / 60 : s0.minutes) : 1);
  const [unit, setUnit] = useState<"minutes" | "hours">(s0?.kind === "interval" && s0.minutes % 60 !== 0 ? "minutes" : "hours");
  const [at, setAt] = useState(s0?.kind === "once" ? toLocalInput(s0.atMs) : toLocalInput(Date.now() + 3600000));
  const [checklist, setChecklist] = useState<Draft[]>(() => (initial?.checklist ?? []).map((c) => ({ id: c.id, text: c.text })));
  const [err, setErr] = useState("");

  const schedule = (): Schedule => {
    if (when === "interval") return { kind: "interval", minutes: unit === "hours" ? every * 60 : every };
    if (when === "once") return { kind: "once", atMs: new Date(at).getTime() };
    return { kind: "daily", time, days };
  };
  const save = async () => {
    setErr("");
    if (!name.trim() || !task.trim()) return setErr("Give it a name and say what to do.");
    const items = checklist.filter((c) => c.text.trim()).map((c) => (c.id ? { id: c.id, text: c.text.trim() } : c.text.trim()));
    try {
      if (initial) {
        await eaRoutineSet(initial.id, { name: name.trim(), task: task.trim(), schedule: schedule() });
        await eaRoutineChecklist(initial.id, { items });
      } else {
        const r = await eaRoutineCreate({ name: name.trim(), task: task.trim(), schedule: schedule() });
        if (items.length) await eaRoutineChecklist(r.id, { items });
      }
      onDone();
    } catch (e) {
      setErr(plainError(e));
    }
  };

  return (
    <Card className="space-y-2.5">
      <Field label="Name">
        <Input value={name} onChange={(e) => setName(e.target.value)} placeholder="Weekly sales summary" className="h-7 text-[12.5px]" />
      </Field>
      <Field label="What your assistant should do">
        <textarea
          rows={3}
          value={task}
          onChange={(e) => setTask(e.target.value)}
          placeholder="Summarise last week's sales for each company and send it to me."
          className={textareaCls}
        />
      </Field>
      <Field label="Checklist for every run">
        <ChecklistEditor items={checklist} onChange={setChecklist} />
      </Field>
      <Field label="When">
        <div className="flex flex-wrap items-center gap-1.5">
          <select value={when} onChange={(e) => setWhen(e.target.value as When)} className={selectCls}>
            <option value="daily">Every day at</option>
            <option value="interval">Every</option>
            <option value="once">Once, on</option>
          </select>
          {when === "daily" && (
            <input type="time" value={time} onChange={(e) => setTime(e.target.value)} className={selectCls} />
          )}
          {when === "interval" && (
            <>
              <input
                type="number"
                min={unit === "minutes" ? 5 : 1}
                value={every}
                onChange={(e) => setEvery(Math.max(1, Number(e.target.value) || 1))}
                className={cn(selectCls, "w-16")}
              />
              <select value={unit} onChange={(e) => setUnit(e.target.value as "minutes" | "hours")} className={selectCls}>
                <option value="minutes">minutes</option>
                <option value="hours">hours</option>
              </select>
            </>
          )}
          {when === "once" && (
            <input type="datetime-local" value={at} onChange={(e) => setAt(e.target.value)} className={selectCls} />
          )}
        </div>
        {when === "daily" && (
          <div className="mt-1.5 flex gap-1">
            {DAY_NAMES.map((d, i) => (
              <button
                key={i}
                type="button"
                onClick={() => setDays((v) => (v.includes(i) ? v.filter((x) => x !== i) : [...v, i].sort()))}
                className={cn(
                  "h-6 w-6 rounded-full text-[11px] transition-colors",
                  days.length === 0 || days.includes(i) ? "bg-foreground text-background" : "bg-muted text-muted-foreground",
                )}
              >
                {d}
              </button>
            ))}
          </div>
        )}
      </Field>
      {err && <div className="text-[11.5px] text-destructive">{err}</div>}
      <div className="flex justify-end gap-1.5">
        <Button size="sm" variant="ghost" className="h-7 text-[12px]" onClick={onDone}>
          Cancel
        </Button>
        <Button size="sm" className="h-7 text-[12px]" onClick={() => void save()}>
          {initial ? "Save" : "Create routine"}
        </Button>
      </div>
    </Card>
  );
}

export function RoutinesPanel() {
  const [routines, refresh] = useRoutines();
  const [q, setQ] = useState("");
  const [editing, setEditing] = useState<string | "new" | null>(null);
  const [confirm, setConfirm] = useConfirm();
  const [view, setView] = useState<"routines" | "history">("routines");
  const [historyOf, setHistoryOf] = useState<string | null>(null);
  const list = useMemo(() => {
    const t = q.trim().toLowerCase();
    return routines
      .filter((r) => !t || `${r.name} ${r.task}`.toLowerCase().includes(t))
      .sort((a, b) => Number(b.enabled) - Number(a.enabled) || (a.nextRunMs || Infinity) - (b.nextRunMs || Infinity));
  }, [routines, q]);
  const done = () => {
    setEditing(null);
    refresh();
  };
  return (
    <PanelShell
      intro="Tasks your assistant runs on its own schedule. Create one here or just ask: “every Monday at 9, summarise last week's sales”."
      action={
        <div className="space-y-2">
          <div className="flex gap-1 rounded-md bg-muted p-0.5" role="tablist">
            {(["routines", "history"] as const).map((v) => (
              <button
                key={v}
                type="button"
                role="tab"
                aria-selected={view === v}
                onClick={() => setView(v)}
                className={cn(
                  "h-6 flex-1 rounded text-[11.5px] font-medium transition-colors",
                  view === v ? "bg-background text-foreground shadow-sm" : "text-muted-foreground hover:text-foreground",
                )}
              >
                {v === "routines" ? "Routines" : "History"}
              </button>
            ))}
          </div>
          {view === "routines" && editing !== "new" && (
            <Button size="sm" variant="secondary" className="h-7 w-full text-[12px]" onClick={() => setEditing("new")}>
              <Icon icon={Icons.threadNew} size={13} className="mr-1" /> New routine
            </Button>
          )}
        </div>
      }
      search={q}
      onSearch={setQ}
      showSearch={view === "routines" && routines.length > SEARCH_FROM}
      top={view === "routines" ? <AlwaysOnRow /> : undefined}
    >
      {view === "history" && <RunHistory />}
      {view === "routines" && editing === "new" && <RoutineForm onDone={done} />}
      {view === "routines" && list.length === 0 && editing !== "new" && <Empty text={q ? "No routine matches." : "No routines yet."} />}
      {view === "routines" && list.map((r) =>
        editing === r.id ? (
          <RoutineForm key={r.id} initial={r} onDone={done} />
        ) : (
          <Card key={r.id}>
            <div className="flex items-center gap-2">
              <span className="min-w-0 flex-1 truncate text-[13px] font-medium text-foreground">{r.name}</span>
              <Switch label={`Turn ${r.name} ${r.enabled ? "off" : "on"}`} on={r.enabled} onClick={() => void eaRoutineSet(r.id, { enabled: !r.enabled }).then(refresh)} />
            </div>
            <div className="mt-0.5 text-[11.5px] text-muted-foreground">
              {describeSchedule(r.schedule)}
              {r.enabled && r.nextRunMs > 0 &&
                ` · next ${new Date(r.nextRunMs).toLocaleString([], { weekday: "short", hour: "2-digit", minute: "2-digit" })}`}
              {r.mission && " · mission heartbeat"}
            </div>
            <div className="mt-1.5 line-clamp-2 text-[12px] text-foreground/75">{r.task}</div>
            {r.lastResult && <div className="mt-1 line-clamp-2 text-[11.5px] italic text-muted-foreground">Last: {r.lastResult}</div>}
            {(r.checklist?.length ?? 0) > 0 && <ChecklistView items={r.checklist ?? []} />}
            {historyOf === r.id && (
              <div className="mt-1.5 max-h-56 overflow-y-auto rounded-md bg-muted/40 py-0.5">
                <RunList query={{ refId: r.id, limit: 10 }} empty="No runs yet." />
              </div>
            )}
            <div className="mt-2 flex gap-1">
              <Button
                size="sm"
                variant="secondary"
                className="h-6 px-2 text-[11px]"
                disabled={routineRunning(r)}
                title={routineRunning(r) ? "It runs once at a time" : undefined}
                onClick={() => void eaRoutineRun(r.id).then(refresh, refresh)}
              >
                {routineRunning(r) ? "Running" : "Run now"}
              </Button>
              <Button size="sm" variant="ghost" className="h-6 px-2 text-[11px]" onClick={() => setEditing(r.id)}>
                Edit
              </Button>
              <Button
                size="sm"
                variant="ghost"
                className="h-6 px-2 text-[11px]"
                aria-expanded={historyOf === r.id}
                onClick={() => setHistoryOf(historyOf === r.id ? null : r.id)}
              >
                History
              </Button>
              {!r.builtin && !r.mission && (
                <Button
                  size="sm"
                  variant="ghost"
                  className={cn("h-6 px-2 text-[11px]", confirm === r.id && "text-destructive")}
                  onClick={() => (confirm === r.id ? void eaRoutineDelete(r.id).then(refresh) : setConfirm(r.id))}
                >
                  {confirm === r.id ? "Confirm delete" : "Delete"}
                </Button>
              )}
            </div>
          </Card>
        ),
      )}
    </PanelShell>
  );
}

// ---- Missions --------------------------------------------------------------------

const STATUS_TONE: Record<Mission["status"], string> = {
  planning: "bg-muted text-muted-foreground",
  active: "bg-emerald-500/15 text-emerald-600 dark:text-emerald-400",
  blocked: "bg-amber-500/15 text-amber-600 dark:text-amber-400",
  paused: "bg-muted text-muted-foreground",
  done: "bg-sky-500/15 text-sky-600 dark:text-sky-400",
};

function MissionCard({ m, refresh }: { m: Mission; refresh: () => void }) {
  const [open, setOpen] = useState(false);
  const [confirm, setConfirm] = useConfirm();
  const done = m.plan.filter((s) => s.status === "done").length;
  const set = (status: Mission["status"]) => void eaMissionSet(m.id, { status }).then(refresh);
  return (
    <Card>
      <button className="flex w-full items-center gap-2 text-left" onClick={() => setOpen(!open)}>
        <Icon icon={open ? Icons.chevronDown : Icons.chevronRight} size={12} className="shrink-0 text-muted-foreground" />
        <span className="min-w-0 flex-1 truncate text-[13px] font-medium text-foreground">{m.title}</span>
        <span className={cn("shrink-0 rounded px-1.5 py-0.5 text-[10.5px] font-medium", STATUS_TONE[m.status])}>{m.status}</span>
      </button>
      <div className="mt-1.5 h-1 overflow-hidden rounded-full bg-muted">
        <div className="h-full bg-foreground/60 transition-all" style={{ width: `${m.plan.length ? (done / m.plan.length) * 100 : 0}%` }} />
      </div>
      <div className="mt-1 text-[11.5px] text-muted-foreground">
        {done}/{m.plan.length} steps{m.team.length ? ` · team of ${m.team.length}` : ""}
        {m.company && ` · ${m.company}`}
      </div>
      {(m.targets?.length ?? 0) > 0 && !open && (
        <div className="mt-2">
          <MissionTargets m={m} editable={false} refresh={refresh} />
        </div>
      )}
      {open && (
        <div className="mt-2 space-y-2.5 text-[12px]">
          <div className="leading-relaxed text-foreground/80">{m.goal}</div>
          <MissionTargets m={m} editable refresh={refresh} />
          {m.team.length > 0 && (
            <div className="space-y-0.5">
              {m.team.map((t, i) => (
                <div key={i} className="truncate text-muted-foreground">
                  <span className="text-foreground/80">{t.role}</span> · {t.agent}
                </div>
              ))}
            </div>
          )}
          <ul className="space-y-1">
            {m.plan.map((s) => (
              <li key={s.id} className="flex gap-1.5">
                <span
                  className={cn(
                    "mt-1.5 h-2 w-2 shrink-0 rounded-full",
                    s.status === "done" ? "bg-emerald-500" : s.status === "doing" ? "bg-sky-500" : s.status === "blocked" ? "bg-amber-500" : "bg-muted-foreground/30",
                  )}
                />
                <span className={cn("leading-snug text-foreground/80", s.status === "done" && "text-muted-foreground line-through")}>{s.title}</span>
              </li>
            ))}
          </ul>
          {m.routineId && (
            <div className="space-y-0.5">
              <div className="text-[11px] font-medium text-muted-foreground">Recent check-ins</div>
              <div className="max-h-40 overflow-y-auto rounded-md bg-muted/40 py-0.5">
                <RunList query={{ mission: m.id, limit: 5 }} empty="No check-ins yet." />
              </div>
            </div>
          )}
          {m.log.length > 0 && (
            <div className="max-h-32 space-y-0.5 overflow-y-auto rounded-md bg-muted/50 px-2 py-1.5">
              {m.log
                .slice(-20)
                .reverse()
                .map((l, i) => (
                  <div key={i} className="text-[11px] leading-snug text-muted-foreground">
                    <span className="tabular-nums">{new Date(l.ts).toLocaleString([], { month: "short", day: "numeric", hour: "2-digit", minute: "2-digit" })}</span> {l.text}
                  </div>
                ))}
            </div>
          )}
          <div className="flex flex-wrap gap-1">
            {m.status === "planning" && (
              <Button size="sm" className="h-6 px-2 text-[11px]" data-even-private="as-user" onClick={() => sendToEa(`Approved: start the mission "${m.title}" (${m.id}).`)}>
                Approve and start
              </Button>
            )}
            {(m.status === "active" || m.status === "blocked") && (
              <Button size="sm" variant="secondary" className="h-6 px-2 text-[11px]" onClick={() => set("paused")}>
                Pause
              </Button>
            )}
            {m.status === "paused" && (
              <Button size="sm" variant="secondary" className="h-6 px-2 text-[11px]" onClick={() => set("active")}>
                Resume
              </Button>
            )}
            {m.status !== "done" && m.status !== "planning" && (
              <Button size="sm" variant="ghost" className="h-6 px-2 text-[11px]" onClick={() => set("done")}>
                Mark done
              </Button>
            )}
            <Button
              size="sm"
              variant="ghost"
              className={cn("h-6 px-2 text-[11px]", confirm === m.id && "text-destructive")}
              onClick={() => (confirm === m.id ? void eaMissionDelete(m.id).then(refresh) : setConfirm(m.id))}
            >
              {confirm === m.id ? "Confirm delete" : "Delete"}
            </Button>
          </div>
        </div>
      )}
    </Card>
  );
}

export function MissionsPanel() {
  const [missions, refresh] = useMissions();
  const [q, setQ] = useState("");
  const [goal, setGoal] = useState("");
  const [composing, setComposing] = useState(false);
  const [showDone, setShowDone] = useState(false);
  const t = q.trim().toLowerCase();
  const match = (m: Mission) => !t || `${m.title} ${m.goal} ${m.company}`.toLowerCase().includes(t);
  const order: Record<Mission["status"], number> = { blocked: 0, active: 1, planning: 2, paused: 3, done: 4 };
  const open = missions.filter((m) => m.status !== "done" && match(m)).sort((a, b) => order[a.status] - order[b.status] || b.updatedMs - a.updatedMs);
  const finished = missions.filter((m) => m.status === "done" && match(m)).sort((a, b) => b.updatedMs - a.updatedMs);
  const start = () => {
    const g = goal.trim();
    if (!g) return;
    sendToEa(`Draft a new mission for this goal, with a plan and the team you'd use. Don't start it until I approve: ${g}`);
    setGoal("");
    setComposing(false);
  };
  return (
    <PanelShell
      intro="Long goals your assistant runs end to end with a team of agents. Describe the goal; it drafts the plan and team, and nothing starts until you approve."
      action={
        composing ? (
          <div className="space-y-1.5">
            <textarea
              autoFocus
              rows={3}
              value={goal}
              onChange={(e) => setGoal(e.target.value)}
              placeholder="Set up a marketing strategy for Even before the 1.0 launch."
              className={textareaCls}
            />
            <div className="flex justify-end gap-1.5">
              <Button size="sm" variant="ghost" className="h-7 text-[12px]" onClick={() => setComposing(false)}>
                Cancel
              </Button>
              <Button size="sm" className="h-7 text-[12px]" onClick={start}>
                Ask to plan it
              </Button>
            </div>
          </div>
        ) : (
          <Button size="sm" variant="secondary" className="h-7 w-full text-[12px]" onClick={() => setComposing(true)}>
            <Icon icon={Icons.threadNew} size={13} className="mr-1" /> New mission
          </Button>
        )
      }
      search={q}
      onSearch={setQ}
      showSearch={missions.length > SEARCH_FROM}
    >
      {open.length === 0 && finished.length === 0 && <Empty text={q ? "No mission matches." : "No missions yet."} />}
      {open.map((m) => (
        <MissionCard key={m.id} m={m} refresh={refresh} />
      ))}
      {finished.length > 0 && (
        <>
          <button
            className="flex w-full items-center gap-1.5 px-1 pt-2 text-[11.5px] font-medium text-muted-foreground hover:text-foreground"
            onClick={() => setShowDone(!showDone)}
          >
            <Icon icon={showDone ? Icons.chevronDown : Icons.chevronRight} size={12} />
            Done ({finished.length})
          </button>
          {showDone && finished.map((m) => <MissionCard key={m.id} m={m} refresh={refresh} />)}
        </>
      )}
    </PanelShell>
  );
}

// ---- Companies ---------------------------------------------------------------------

const splitList = (s: string) =>
  s
    .split(/[,\s]+/)
    .map((x) => x.trim().replace(/^@/, ""))
    .filter(Boolean);

function CompanyForm({ initial, onDone }: { initial?: Company; onDone: () => void }) {
  const [name, setName] = useState(initial?.name ?? "");
  const [description, setDescription] = useState(initial?.description ?? "");
  const [domains, setDomains] = useState((initial?.domains ?? []).join(", "));
  const [emails, setEmails] = useState((initial?.emails ?? []).join(", "));
  const [folder, setFolder] = useState(initial?.folder ?? "");
  const [space, setSpace] = useState(initial?.space ?? "");
  const [err, setErr] = useState("");
  const save = async () => {
    setErr("");
    if (!name.trim()) return setErr("A company needs a name.");
    const body = {
      name: name.trim(),
      description: description.trim(),
      domains: splitList(domains),
      emails: splitList(emails),
      folder: folder.trim(),
      space: space.trim(),
    };
    try {
      if (initial) await eaCompanySet(initial.id, body);
      else await eaCompanyCreate(body);
      onDone();
    } catch (e) {
      setErr(plainError(e));
    }
  };
  return (
    <Card className="space-y-2.5">
      <Field label="Name">
        <Input value={name} onChange={(e) => setName(e.target.value)} placeholder="Acme" className="h-7 text-[12.5px]" />
      </Field>
      <Field label="What it does">
        <Input value={description} onChange={(e) => setDescription(e.target.value)} placeholder="Compliance software for SACCOs" className="h-7 text-[12.5px]" />
      </Field>
      <Field label="Email domains">
        <Input value={domains} onChange={(e) => setDomains(e.target.value)} placeholder="acme.com, acme.co.ke" className="h-7 text-[12.5px]" />
      </Field>
      <Field label="Your addresses there">
        <Input value={emails} onChange={(e) => setEmails(e.target.value)} placeholder="you@acme.com" className="h-7 text-[12.5px]" />
      </Field>
      <div className="grid grid-cols-2 gap-2">
        <Field label="Folder">
          <Input value={folder} onChange={(e) => setFolder(e.target.value)} placeholder="~/Companies/Acme" className="h-7 text-[12.5px]" />
        </Field>
        <Field label="Browser Space">
          <Input value={space} onChange={(e) => setSpace(e.target.value)} placeholder={name || "Acme"} className="h-7 text-[12.5px]" />
        </Field>
      </div>
      {err && <div className="text-[11.5px] text-destructive">{err}</div>}
      <div className="flex justify-end gap-1.5">
        <Button size="sm" variant="ghost" className="h-7 text-[12px]" onClick={onDone}>
          Cancel
        </Button>
        <Button size="sm" className="h-7 text-[12px]" onClick={() => void save()}>
          {initial ? "Save" : "Set up company"}
        </Button>
      </div>
    </Card>
  );
}

export function CompaniesPanel() {
  const [companies, refresh] = useCompanies();
  const [q, setQ] = useState("");
  const [editing, setEditing] = useState<string | "new" | null>(null);
  const [confirm, setConfirm] = useConfirm();
  const t = q.trim().toLowerCase();
  const list = companies
    .filter((c) => !t || `${c.name} ${c.description} ${c.domains.join(" ")}`.toLowerCase().includes(t))
    .sort((a, b) => a.name.localeCompare(b.name));
  const done = () => {
    setEditing(null);
    refresh();
  };
  return (
    <PanelShell
      intro="Each company gets its own browser Space, folder, memory and email domains, so its work never mixes with the others."
      action={
        editing !== "new" && (
          <Button size="sm" variant="secondary" className="h-7 w-full text-[12px]" onClick={() => setEditing("new")}>
            <Icon icon={Icons.threadNew} size={13} className="mr-1" /> New company
          </Button>
        )
      }
      search={q}
      onSearch={setQ}
      showSearch={companies.length > SEARCH_FROM}
    >
      {editing === "new" && <CompanyForm onDone={done} />}
      {list.length === 0 && editing !== "new" && (
        <Empty text={q ? "No company matches." : "No companies yet. Add one, or tell your assistant about the companies you run."} />
      )}
      {list.map((c) =>
        editing === c.id ? (
          <CompanyForm key={c.id} initial={c} onDone={done} />
        ) : (
          <Card key={c.id}>
            <div className="flex items-center gap-2">
              <Icon icon={Icons.company} size={14} className="shrink-0 text-muted-foreground" />
              <span className="min-w-0 flex-1 truncate text-[13px] font-medium text-foreground">{c.name}</span>
              <button aria-label={`Open ${c.name}`} className="text-[11px] text-muted-foreground hover:text-foreground" onClick={() => openCompany(c)}>
                Open
              </button>
              <button className="text-[11px] text-muted-foreground hover:text-foreground" onClick={() => setEditing(c.id)}>
                Edit
              </button>
              <button
                className={cn("text-[11px] hover:text-foreground", confirm === c.id ? "text-destructive" : "text-muted-foreground")}
                onClick={() => (confirm === c.id ? void eaCompanyDelete(c.id).then(refresh) : setConfirm(c.id))}
              >
                {confirm === c.id ? "Confirm" : "Remove"}
              </button>
            </div>
            {c.description && <div className="mt-0.5 text-[12px] text-foreground/75">{c.description}</div>}
            <div className="mt-1 space-y-0.5 text-[11.5px] text-muted-foreground">
              {(c.domains.length > 0 || c.emails.length > 0) && (
                <div className="truncate">Mail: {[...c.emails, ...c.domains.map((d) => `@${d}`)].join(", ")}</div>
              )}
              {c.space && <div className="truncate">Space: {c.space}</div>}
              {c.folder && (
                <div className="truncate" title={c.folder}>
                  Folder: {c.folder}
                </div>
              )}
            </div>
          </Card>
        ),
      )}
    </PanelShell>
  );
}
