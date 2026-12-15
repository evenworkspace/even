import { useState } from "react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { cn } from "@/lib/utils";
import { eaMissionMeasure, eaMissionSet, type Mission, type Target } from "@/lib/ea";
import { deadlineText, targetProgress, targetValueText, withUnit } from "@/lib/eaRuns";
import { plainError } from "@/lib/plainError";

// A mission's measurable targets in the Missions tab: progress toward each
// number, and (when the card is open) recording a reading, adding and
// removing targets by hand. The assistant does the same with its tools.

function Spark({ t }: { t: Target }) {
  const pts = t.history.slice(-20);
  if (pts.length < 2) return null;
  const vals = pts.map((p) => p.value).concat(t.target);
  const lo = Math.min(...vals);
  const hi = Math.max(...vals);
  const span = hi - lo || 1;
  const w = 64;
  const h = 16;
  const d = pts
    .map((p, i) => `${i ? "L" : "M"}${((i / (pts.length - 1)) * w).toFixed(1)},${(h - ((p.value - lo) / span) * h).toFixed(1)}`)
    .join(" ");
  return (
    <svg width={w} height={h} viewBox={`0 0 ${w} ${h + 1}`} className="shrink-0 text-foreground/50" aria-hidden>
      <path d={d} fill="none" stroke="currentColor" strokeWidth={1.25} strokeLinejoin="round" />
    </svg>
  );
}

function TargetRow({ m, t, editable, refresh }: { m: Mission; t: Target; editable: boolean; refresh: () => void }) {
  const [entering, setEntering] = useState(false);
  const [value, setValue] = useState("");
  const [err, setErr] = useState("");
  const p = targetProgress(t);
  const reached = p !== null && p >= 1;
  const due = t.deadline ? deadlineText(t.deadline) : "";
  const save = async () => {
    const v = Number(value.replace(/,/g, ""));
    if (!value.trim() || !Number.isFinite(v)) return setErr("Enter a number.");
    try {
      await eaMissionMeasure(m.id, { target: t.id, value: v, note: "entered by you" });
      setEntering(false);
      setValue("");
      setErr("");
      refresh();
    } catch (e) {
      setErr(plainError(e));
    }
  };
  return (
    <div className="space-y-1" data-even-ui="ea-mission-target">
      <div className="flex items-baseline gap-2">
        <span className="min-w-0 flex-1 truncate text-[12px] font-medium text-foreground/85">{t.metric}</span>
        <Spark t={t} />
        <span className="shrink-0 text-[11.5px] tabular-nums text-muted-foreground">{targetValueText(t)}</span>
      </div>
      <div className="h-1 overflow-hidden rounded-full bg-muted">
        <div
          className={cn("h-full transition-all", reached ? "bg-emerald-500" : "bg-foreground/60")}
          style={{ width: `${(p ?? 0) * 100}%` }}
        />
      </div>
      <div className="flex items-center gap-2 text-[11px] text-muted-foreground">
        <span className="min-w-0 flex-1 truncate">
          {p === null ? "Not measured yet" : reached ? "Reached" : `${Math.round(p * 100)}%`}
          {due && ` · ${due}`}
          {t.updatedMs > 0 && ` · measured ${new Date(t.updatedMs).toLocaleDateString([], { month: "short", day: "numeric" })}`}
        </span>
        {editable && !entering && (
          <>
            <button type="button" className="shrink-0 hover:text-foreground" onClick={() => setEntering(true)}>
              Update
            </button>
            <button
              type="button"
              className="shrink-0 hover:text-destructive"
              onClick={() => void eaMissionSet(m.id, { removeTargets: [t.id] }).then(refresh)}
            >
              Remove
            </button>
          </>
        )}
      </div>
      {entering && (
        <div className="flex items-center gap-1.5">
          <Input
            autoFocus
            inputMode="decimal"
            value={value}
            onChange={(e) => setValue(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Enter") void save();
              if (e.key === "Escape") setEntering(false);
            }}
            placeholder={t.current !== null ? `Now ${withUnit(t.current, t.unit)}` : "Current value"}
            className="h-6 flex-1 text-[12px]"
          />
          <Button size="sm" className="h-6 px-2 text-[11px]" onClick={() => void save()}>
            Save
          </Button>
          <Button size="sm" variant="ghost" className="h-6 px-2 text-[11px]" onClick={() => setEntering(false)}>
            Cancel
          </Button>
        </div>
      )}
      {err && <div className="text-[11px] text-destructive">{err}</div>}
    </div>
  );
}

function AddTarget({ m, onDone }: { m: Mission; onDone: () => void }) {
  const [metric, setMetric] = useState("");
  const [target, setTarget] = useState("");
  const [unit, setUnit] = useState("");
  const [deadline, setDeadline] = useState("");
  const [err, setErr] = useState("");
  const save = async () => {
    const v = Number(target.replace(/,/g, ""));
    if (!metric.trim()) return setErr("Say what to measure.");
    if (!target.trim() || !Number.isFinite(v)) return setErr("The target is a number.");
    try {
      await eaMissionSet(m.id, { targets: [{ metric: metric.trim(), target: v, unit: unit.trim(), deadline }] });
      onDone();
    } catch (e) {
      setErr(plainError(e));
    }
  };
  return (
    <div className="space-y-1.5 rounded-md border border-border/70 p-2">
      <Input value={metric} onChange={(e) => setMetric(e.target.value)} placeholder="What to measure, like newsletter signups" className="h-6 text-[12px]" />
      <div className="flex gap-1.5">
        <Input inputMode="decimal" value={target} onChange={(e) => setTarget(e.target.value)} placeholder="Target" className="h-6 w-20 text-[12px]" />
        <Input value={unit} onChange={(e) => setUnit(e.target.value)} placeholder="Unit" className="h-6 w-20 text-[12px]" />
        <input
          type="date"
          value={deadline}
          onChange={(e) => setDeadline(e.target.value)}
          aria-label="Deadline"
          className="h-6 min-w-0 flex-1 rounded-md border border-border bg-background px-1 text-[11.5px] text-foreground"
        />
      </div>
      {err && <div className="text-[11px] text-destructive">{err}</div>}
      <div className="flex justify-end gap-1.5">
        <Button size="sm" variant="ghost" className="h-6 px-2 text-[11px]" onClick={onDone}>
          Cancel
        </Button>
        <Button size="sm" className="h-6 px-2 text-[11px]" onClick={() => void save()}>
          Add target
        </Button>
      </div>
    </div>
  );
}

/** The targets block of a mission card. `editable` once the card is open. */
export function MissionTargets({ m, editable, refresh }: { m: Mission; editable: boolean; refresh: () => void }) {
  const [adding, setAdding] = useState(false);
  const targets = m.targets ?? [];
  if (!targets.length && !editable) return null;
  return (
    <div className="space-y-2">
      {targets.map((t) => (
        <TargetRow key={t.id} m={m} t={t} editable={editable} refresh={refresh} />
      ))}
      {editable &&
        (adding ? (
          <AddTarget
            m={m}
            onDone={() => {
              setAdding(false);
              refresh();
            }}
          />
        ) : (
          <button type="button" className="text-[11px] font-medium text-muted-foreground hover:text-foreground" onClick={() => setAdding(true)}>
            {targets.length ? "Add a target" : "Add a measurable target"}
          </button>
        ))}
    </div>
  );
}
