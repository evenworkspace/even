// Charts drawn with SVG. Hover or arrow keys pick a label: the tooltip shows
// every visible series there, line and area charts draw a guide, and the
// legend turns a series (or a pie slice) on and off.

import { useId, useMemo, useState, type KeyboardEvent, type PointerEvent } from "react";
import type { StageChart } from "@/lib/stage";
import {
  arcPath,
  chartDomain,
  chartTooltip,
  formatValue,
  nearestIndex,
  niceTicks,
  pieSlices,
  seriesColor,
  sliceOpacity,
  stepIndex,
  toggleSeries,
} from "@/lib/stageView";
import { cn } from "@/lib/utils";
import { useWidth } from "./useWidth";

const PAD = { t: 12, r: 10, b: 26 };

export function ChartView({ chart, tall }: { chart: StageChart; tall?: boolean }) {
  const [box, width] = useWidth<HTMLDivElement>();
  const [active, setActive] = useState(-1);
  const [hidden, setHidden] = useState<ReadonlySet<number>>(() => new Set());
  const round = chart.type === "pie" || chart.type === "donut";
  const legendCount = round ? chart.labels.length : chart.series.length;
  const tip = active >= 0 ? chartTooltip(chart, active, hidden) : null;
  const summary = useMemo(() => {
    const head = chart.series.map((s) => s.name).join(", ");
    const first = chart.series[0];
    const pts = chart.labels.map((l, i) => `${l} ${formatValue(first.values[i], chart.unit)}`).join(", ");
    return `${chart.type} chart${chart.series.length > 1 ? ` of ${head}` : ""}: ${pts}`;
  }, [chart]);
  const descId = useId();

  return (
    <div className="min-w-0">
      <div ref={box} className="relative w-full">
        {round ? (
          <PieChart chart={chart} width={width} tall={tall} active={active} setActive={setActive} hidden={hidden} label={summary} />
        ) : (
          <XYChart chart={chart} width={width} tall={tall} active={active} setActive={setActive} hidden={hidden} label={summary} />
        )}
        {tip && <TooltipBox tip={tip} left={tipLeft(chart, hidden, width, active, round, tall)} />}
        <p id={descId} className="sr-only" aria-live="polite">
          {tip ? `${tip.label}: ${tip.rows.map((r) => `${r.name} ${r.value}`).join(", ")}${tip.total ? `, ${tip.total}` : ""}` : ""}
        </p>
      </div>
      {legendCount > 1 && (
        <div className="mt-2 flex flex-wrap gap-x-1 gap-y-0.5" role="group" aria-label="Show or hide">
          {(round ? chart.labels : chart.series.map((s) => s.name)).map((name, i) => {
            const off = hidden.has(i);
            return (
              <button
                key={`${name}-${i}`}
                type="button"
                aria-pressed={!off}
                onClick={() => setHidden((h) => toggleSeries(h, i, legendCount))}
                onPointerEnter={() => round && !off && setActive(i)}
                onPointerLeave={() => round && setActive(-1)}
                className={cn(
                  "flex items-center gap-1.5 rounded-md px-1.5 py-0.5 text-[12px] text-muted-foreground transition-colors hover:bg-muted hover:text-foreground",
                  off && "opacity-45",
                )}
              >
                <span
                  className="h-2 w-2 shrink-0 rounded-[2px]"
                  style={{ background: seriesColor(i), opacity: round ? sliceOpacity(i) : 1 }}
                />
                <span className={cn("max-w-[14rem] truncate", off && "line-through")}>{name}</span>
              </button>
            );
          })}
        </div>
      )}
    </div>
  );
}

const TIP_W = 176;

/** Beside the point, never on top of it: right of the hovered label when it
 *  fits, else left of it. A pie puts it beside the circle. */
function tipLeft(chart: StageChart, hidden: ReadonlySet<number>, width: number, active: number, round: boolean, tall?: boolean): number {
  if (round) {
    const size = Math.min(width, tall ? 280 : 200);
    const right = pieCx(width, tall) + size / 2;
    return width - right >= TIP_W + 8 ? right + 8 : 0;
  }
  const padL = PAD_L(chart, hidden);
  const slot = (width - padL - PAD.r) / chart.labels.length;
  const x = padL + (active + 0.5) * slot;
  const gap = Math.max(10, slot / 2 + 6);
  const left = x + gap + TIP_W <= width ? x + gap : x - gap - TIP_W;
  return Math.max(0, Math.min(width - TIP_W, left));
}

/** A pie sits in the middle, or on the left when the middle would leave no
 *  room beside it for the tooltip. */
function pieCx(width: number, tall?: boolean): number {
  const size = Math.min(width, tall ? 280 : 200);
  const centred = width / 2;
  return width - (centred + size / 2) >= TIP_W + 8 ? centred : size / 2;
}

function TooltipBox({ tip, left }: { tip: NonNullable<ReturnType<typeof chartTooltip>>; left: number }) {
  return (
    <div
      role="presentation"
      className="pointer-events-none absolute top-1 z-10 rounded-md border border-border bg-popover px-2 py-1.5 text-[12px] text-popover-foreground shadow-sm"
      style={{ left, width: TIP_W }}
    >
      <div className="truncate font-medium text-foreground">{tip.label}</div>
      {tip.rows.map((r) => (
        <div key={r.seriesIndex} className="mt-0.5 flex items-center gap-1.5">
          <span className="h-2 w-2 shrink-0 rounded-[2px]" style={{ background: r.color }} />
          <span className="min-w-0 flex-1 truncate text-muted-foreground">{r.name}</span>
          <span className="shrink-0 tabular-nums text-foreground">{r.value}</span>
        </div>
      ))}
      {tip.total && <div className="mt-0.5 text-muted-foreground">{tip.total}</div>}
    </div>
  );
}

/** Left padding: room for the widest y tick label. */
function PAD_L(chart: StageChart, hidden: ReadonlySet<number>): number {
  const { min, max } = chartDomain(chart, hidden);
  const ticks = niceTicks(min, max, 4);
  const longest = Math.max(...ticks.map((t) => formatValue(t, chart.unit).length));
  return Math.min(72, 10 + longest * 6.2);
}

type Props = {
  chart: StageChart;
  width: number;
  tall?: boolean;
  active: number;
  setActive: (i: number) => void;
  hidden: ReadonlySet<number>;
  label: string;
};

function onKeys(e: KeyboardEvent, active: number, count: number, setActive: (i: number) => void) {
  if (e.key === "Escape") {
    setActive(-1);
    return;
  }
  const next = stepIndex(active, e.key, count);
  if (next !== active) {
    e.preventDefault();
    setActive(next);
  }
}

function XYChart({ chart, width, tall, active, setActive, hidden, label }: Props) {
  const height = tall ? 300 : 176;
  const padL = PAD_L(chart, hidden);
  const innerW = Math.max(10, width - padL - PAD.r);
  const innerH = height - PAD.t - PAD.b;
  const { min, max } = chartDomain(chart, hidden);
  const ticks = niceTicks(min, max, tall ? 5 : 3);
  const lo = Math.min(min, ticks[0]);
  const hi = Math.max(max, ticks[ticks.length - 1]);
  const span = hi - lo || 1;
  const yOf = (v: number) => PAD.t + ((hi - v) / span) * innerH;
  const n = chart.labels.length;
  const slot = innerW / n;
  const xOf = (i: number) => padL + i * slot + slot / 2;
  const zero = yOf(Math.max(lo, Math.min(hi, 0)));
  const labelEvery = Math.max(1, Math.ceil(n / Math.max(1, Math.floor(innerW / 56))));
  const visible = chart.series.map((_, i) => i).filter((i) => !hidden.has(i));

  const onMove = (e: PointerEvent<SVGSVGElement>) => {
    const r = e.currentTarget.getBoundingClientRect();
    setActive(nearestIndex(e.clientX - r.left, padL, innerW, n));
  };

  const segments = (values: (number | null)[]) => {
    // A null value breaks the line into separate runs.
    const runs: { i: number; v: number }[][] = [];
    let run: { i: number; v: number }[] = [];
    values.forEach((v, i) => {
      if (v === null) {
        if (run.length) runs.push(run);
        run = [];
      } else run.push({ i, v });
    });
    if (run.length) runs.push(run);
    return runs;
  };

  return (
    <svg
      width={width}
      height={height}
      className="block text-foreground outline-none focus-visible:ring-2 focus-visible:ring-ring/50 rounded-sm"
      role="img"
      aria-label={label}
      tabIndex={0}
      onPointerMove={onMove}
      onPointerLeave={() => setActive(-1)}
      onFocus={() => active < 0 && setActive(0)}
      onBlur={() => setActive(-1)}
      onKeyDown={(e) => onKeys(e, active, n, setActive)}
    >
      {ticks.map((t) => (
        <g key={t}>
          <line x1={padL} x2={width - PAD.r} y1={yOf(t)} y2={yOf(t)} stroke="currentColor" strokeOpacity={t === 0 ? 0.25 : 0.07} />
          <text x={padL - 6} y={yOf(t) + 3.5} textAnchor="end" fontSize={10.5} fill="currentColor" fillOpacity={0.5}>
            {formatValue(t, chart.unit)}
          </text>
        </g>
      ))}
      {active >= 0 && (
        <rect
          x={padL + active * slot}
          y={PAD.t}
          width={slot}
          height={innerH}
          fill="currentColor"
          fillOpacity={chart.type === "bar" ? 0.05 : 0}
        />
      )}
      {chart.type === "bar" &&
        chart.labels.map((_, i) => {
          const groupW = Math.max(2, slot * 0.7);
          const barW = groupW / Math.max(1, visible.length);
          return visible.map((si, k) => {
            const v = chart.series[si].values[i];
            if (v === null) return null;
            const y = yOf(Math.max(v, 0));
            const y2 = yOf(Math.min(v, 0));
            const x = padL + i * slot + (slot - groupW) / 2 + k * barW;
            const dim = active >= 0 && active !== i;
            return (
              <rect
                key={`${i}-${si}`}
                x={x + (visible.length > 1 ? 0.5 : 0)}
                y={Math.min(y, y2)}
                width={Math.max(1, barW - (visible.length > 1 ? 1 : 0))}
                height={Math.max(1, Math.abs(y2 - y))}
                rx={2}
                fill={seriesColor(si)}
                fillOpacity={dim ? 0.35 : 0.85}
                className="transition-[fill-opacity] duration-100 motion-reduce:transition-none"
              />
            );
          });
        })}
      {chart.type !== "bar" && active >= 0 && (
        <line
          x1={xOf(active)}
          x2={xOf(active)}
          y1={PAD.t}
          y2={PAD.t + innerH}
          stroke="currentColor"
          strokeOpacity={0.35}
          strokeDasharray="3 3"
        />
      )}
      {chart.type !== "bar" &&
        visible.map((si) => {
          const color = seriesColor(si);
          const runs = segments(chart.series[si].values);
          return (
            <g key={si}>
              {chart.type === "area" &&
                runs.map((run, r) => (
                  <path
                    key={`a${r}`}
                    d={`M ${xOf(run[0].i)} ${zero} ${run.map((p) => `L ${xOf(p.i)} ${yOf(p.v)}`).join(" ")} L ${xOf(run[run.length - 1].i)} ${zero} Z`}
                    fill={color}
                    fillOpacity={0.12}
                  />
                ))}
              {runs.map((run, r) => (
                <polyline
                  key={`l${r}`}
                  fill="none"
                  stroke={color}
                  strokeWidth={2}
                  strokeLinejoin="round"
                  strokeLinecap="round"
                  points={run.map((p) => `${xOf(p.i)},${yOf(p.v)}`).join(" ")}
                />
              ))}
              {chart.series[si].values.map((v, i) =>
                v === null || (n > 30 && active !== i) ? null : (
                  <circle
                    key={i}
                    cx={xOf(i)}
                    cy={yOf(v)}
                    r={active === i ? 4.5 : 2.75}
                    fill={active === i ? "var(--background)" : color}
                    stroke={color}
                    strokeWidth={active === i ? 2 : 0}
                  />
                ),
              )}
            </g>
          );
        })}
      {chart.labels.map((l, i) =>
        i % labelEvery !== 0 && i !== active ? null : (
          <text
            key={`x${i}`}
            x={xOf(i)}
            y={height - 8}
            textAnchor="middle"
            fontSize={11}
            fill="currentColor"
            fillOpacity={i === active ? 0.95 : 0.55}
            fontWeight={i === active ? 500 : 400}
          >
            {l.length > 10 && i !== active ? `${l.slice(0, 9)}…` : l}
          </text>
        ),
      )}
    </svg>
  );
}

function PieChart({ chart, width, tall, active, setActive, hidden, label }: Props) {
  const height = tall ? 280 : 200;
  const size = Math.min(width, height);
  const r = size / 2 - 8;
  const inner = chart.type === "donut" ? r * 0.6 : 0;
  const cx = pieCx(width, tall);
  const cy = height / 2;
  const values = chart.series[0].values;
  const slices = pieSlices(values, hidden);
  const total = values.reduce<number>((s, v, i) => s + (hidden.has(i) ? 0 : (v ?? 0)), 0);
  const order = slices.map((s) => s.index);
  const step = (key: string) => {
    if (!order.length) return;
    const pos = order.indexOf(active);
    const next = stepIndex(pos, key, order.length);
    if (next !== pos && next >= 0) setActive(order[next]);
  };
  return (
    <svg
      width={width}
      height={height}
      className="block text-foreground outline-none focus-visible:ring-2 focus-visible:ring-ring/50 rounded-sm"
      role="img"
      aria-label={label}
      tabIndex={0}
      onPointerLeave={() => setActive(-1)}
      onFocus={() => active < 0 && order.length && setActive(order[0])}
      onBlur={() => setActive(-1)}
      onKeyDown={(e) => {
        if (e.key === "Escape") return setActive(-1);
        if (["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown", "Home", "End"].includes(e.key)) {
          e.preventDefault();
          step(e.key);
        }
      }}
    >
      {slices.map((s) => {
        const mid = (s.start + s.end) / 2;
        const pop = active === s.index ? 5 : 0;
        return (
          <path
            key={s.index}
            d={arcPath(cx, cy, r, inner, s.start, s.end)}
            fill={seriesColor(s.index)}
            fillOpacity={active >= 0 && active !== s.index ? 0.35 : sliceOpacity(s.index)}
            stroke="var(--background)"
            strokeWidth={1.5}
            transform={pop ? `translate(${Math.sin(mid) * pop} ${-Math.cos(mid) * pop})` : undefined}
            onPointerEnter={() => setActive(s.index)}
            className="transition-[fill-opacity,transform] duration-100 motion-reduce:transition-none"
          />
        );
      })}
      {chart.type === "donut" && (
        <g pointerEvents="none">
          <text x={cx} y={cy - 2} textAnchor="middle" fontSize={18} fontWeight={600} fill="currentColor">
            {formatValue(active >= 0 ? values[active] : total, chart.unit)}
          </text>
          <text x={cx} y={cy + 15} textAnchor="middle" fontSize={11} fill="currentColor" fillOpacity={0.55}>
            {active >= 0 ? chart.labels[active].slice(0, 18) : "Total"}
          </text>
        </g>
      )}
    </svg>
  );
}
