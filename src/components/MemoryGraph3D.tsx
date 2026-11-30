import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { cn } from "@/lib/utils";
import { Input } from "@/components/ui/input";
import { formatSourceChip, trustLabel } from "@/lib/memory";
import {
  SHAPE_LEGEND,
  TIER_LEGEND,
  EMPTY_GRAPH,
  factsForNode,
  fadingLinks,
  fetchGraph,
  filterByTime,
  linkColor,
  matchNodes,
  nodeDegree,
  nodeShape,
  timeBounds,
  type Graph,
  type GraphAnnotation,
  type GraphLink,
  type NodeShape,
} from "@/lib/memoryGraph";

// The memory graph, drawn.
//
// Renderer: a plain 2D canvas with a hand-rolled 3D force layout projected
// through a perspective divide. No WebGL library is pulled in for this. The
// project deliberately has no three.js and no react-force-graph, and a graph
// bounded at 500 facts does not justify adding one: the layout is a few hundred
// lines of float maths, and painter's-algorithm depth sorting reads as 3D
// perfectly well at this size. If the graph ever needs to hold tens of
// thousands of nodes, that is the moment to reach for WebGL.
//
// The whole module is behind React.lazy, so none of it loads until the Graph
// tab is opened.

const FOCAL = 700;
const MIN_DIST = 140;
const MAX_DIST = 2400;

// Layout constants. Tuned for a graph in the tens-to-hundreds of nodes: nodes
// push apart, edges pull together, everything drifts gently toward the origin
// so a disconnected component cannot wander off screen.
const REPULSION = 1400;
const MIN_SEP_SQ = 36;
const SPRING = 0.012;
const SPRING_LENGTH = 78;
const CENTER_PULL = 0.0038;
const DAMPING = 0.87;
const MAX_SPEED = 12;
const ALPHA_DECAY = 0.992;
const ALPHA_FLOOR = 0.008;

/** Slow orbit, so the layout reads as a volume rather than a tangle. Paused
 *  whenever the view is being used for something specific. */
const DRIFT = 0.0016;

type Body = { x: number; y: number; z: number; vx: number; vy: number; vz: number };
type Camera = { yaw: number; pitch: number; dist: number };
type Projected = { sx: number; sy: number; scale: number; depth: number };

/** Deterministic seed position from an id, so the same graph always starts in
 *  the same shape and a reload does not reshuffle everything. */
function seedBody(id: string): Body {
  let h = 2166136261;
  for (let i = 0; i < id.length; i++) {
    h ^= id.charCodeAt(i);
    h = Math.imul(h, 16777619);
  }
  const a = ((h >>> 0) % 1000) / 1000;
  const b = ((h >>> 10) % 1000) / 1000;
  const c = ((h >>> 20) % 1000) / 1000;
  const theta = a * Math.PI * 2;
  const phi = Math.acos(2 * b - 1);
  const r = 60 + c * 140;
  return {
    x: r * Math.sin(phi) * Math.cos(theta),
    y: r * Math.sin(phi) * Math.sin(theta),
    z: r * Math.cos(phi),
    vx: 0,
    vy: 0,
    vz: 0,
  };
}

function project(b: Body, cam: Camera, w: number, h: number): Projected | null {
  const cy = Math.cos(cam.yaw);
  const sy = Math.sin(cam.yaw);
  const x = b.x * cy + b.z * sy;
  let z = -b.x * sy + b.z * cy;
  const cp = Math.cos(cam.pitch);
  const sp = Math.sin(cam.pitch);
  const y = b.y * cp - z * sp;
  z = b.y * sp + z * cp;

  const depth = z + cam.dist;
  if (depth <= 20) return null;
  const scale = FOCAL / depth;
  return { sx: w / 2 + x * scale, sy: h / 2 + y * scale, scale, depth };
}

function drawShape(
  ctx: CanvasRenderingContext2D,
  shape: NodeShape,
  x: number,
  y: number,
  r: number,
) {
  ctx.beginPath();
  switch (shape) {
    case "square":
      ctx.rect(x - r, y - r, r * 2, r * 2);
      break;
    case "diamond":
      ctx.moveTo(x, y - r * 1.25);
      ctx.lineTo(x + r * 1.25, y);
      ctx.lineTo(x, y + r * 1.25);
      ctx.lineTo(x - r * 1.25, y);
      ctx.closePath();
      break;
    case "triangle":
      ctx.moveTo(x, y - r * 1.3);
      ctx.lineTo(x + r * 1.2, y + r * 0.9);
      ctx.lineTo(x - r * 1.2, y + r * 0.9);
      ctx.closePath();
      break;
    case "dot":
      ctx.arc(x, y, r * 0.66, 0, Math.PI * 2);
      break;
    default:
      ctx.arc(x, y, r, 0, Math.PI * 2);
  }
}

function dayStamp(ts: number): string {
  if (!ts) return "no history yet";
  return new Date(ts).toLocaleDateString(undefined, {
    year: "numeric",
    month: "short",
    day: "numeric",
  });
}

/** A link carries two endpoints; an annotation does not. */
function isLink(f: GraphLink | GraphAnnotation): f is GraphLink {
  return "source" in f;
}

function ShapeGlyph({ shape }: { shape: NodeShape }) {
  const common = "fill-foreground/70";
  return (
    <svg viewBox="0 0 12 12" className="size-2.5 shrink-0" aria-hidden="true">
      {shape === "square" && <rect x="2" y="2" width="8" height="8" className={common} />}
      {shape === "diamond" && <polygon points="6,1 11,6 6,11 1,6" className={common} />}
      {shape === "triangle" && <polygon points="6,1 11,10 1,10" className={common} />}
      {shape === "circle" && <circle cx="6" cy="6" r="4.5" className={common} />}
      {shape === "dot" && <circle cx="6" cy="6" r="2.5" className={common} />}
    </svg>
  );
}

export default function MemoryGraph3D({ className }: { className?: string }) {
  const [graph, setGraph] = useState<Graph>(EMPTY_GRAPH);
  const [loading, setLoading] = useState(true);
  const [atMs, setAtMs] = useState(0);
  const [playing, setPlaying] = useState(false);
  const [search, setSearch] = useState("");
  const [selected, setSelected] = useState<string | null>(null);
  const [now, setNow] = useState(() => Date.now());

  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const wrapRef = useRef<HTMLDivElement | null>(null);
  const bodies = useRef(new Map<string, Body>());
  const cam = useRef<Camera>({ yaw: 0.7, pitch: -0.32, dist: 620 });
  const alpha = useRef(1);
  const frame = useRef(0);
  const projections = useRef(new Map<string, Projected>());
  const drag = useRef<{ x: number; y: number; moved: boolean } | null>(null);
  const interacting = useRef(false);

  const bounds = useMemo(() => timeBounds(graph), [graph]);
  const view = useMemo(() => filterByTime(graph, atMs), [graph, atMs]);
  const fading = useMemo(() => fadingLinks(graph, atMs), [graph, atMs]);
  const degree = useMemo(() => nodeDegree(view), [view]);
  const matches = useMemo(() => matchNodes(view, search), [view, search]);

  // Refs the animation loop reads, so it never needs re-creating on every
  // scrub tick. Synced after commit rather than during render, so a render that
  // React throws away cannot leave the loop drawing a view that never shipped.
  const viewRef = useRef(view);
  const fadingRef = useRef(fading);
  const degreeRef = useRef(degree);
  const matchRef = useRef(new Set<string>());
  const selectedRef = useRef<string | null>(null);
  useEffect(() => {
    viewRef.current = view;
    fadingRef.current = fading;
    degreeRef.current = degree;
    matchRef.current = new Set(matches);
    selectedRef.current = selected;
  }, [view, fading, degree, matches, selected]);

  const load = useCallback(async () => {
    setLoading(true);
    const g = await fetchGraph({ limit: 500 });
    setGraph(g);
    const b = timeBounds(g);
    setAtMs(b.max);
    setNow(Date.now());
    setLoading(false);
    alpha.current = 1;
  }, []);

  useEffect(() => {
    void load();
  }, [load]);

  // Seed a body for every node, drop bodies for nodes that are gone, and reheat
  // the layout. Positions live over the FULL graph, not the time-filtered one,
  // so scrubbing reveals and hides nodes in place instead of relaxing the whole
  // layout on every tick.
  useEffect(() => {
    const next = new Map<string, Body>();
    for (const n of graph.nodes) {
      next.set(n.id, bodies.current.get(n.id) ?? seedBody(n.id));
    }
    bodies.current = next;
    alpha.current = 1;
  }, [graph]);

  // Playback: walk the scrubber from the start of history to the end over a
  // fixed run, so a long history and a short one both replay in about a minute.
  useEffect(() => {
    if (!playing) return;
    if (bounds.max <= bounds.min) {
      setPlaying(false);
      return;
    }
    const step = Math.max(1, (bounds.max - bounds.min) / 240);
    const timer = setInterval(() => {
      setAtMs((t) => {
        const next = t + step;
        if (next >= bounds.max) {
          setPlaying(false);
          return bounds.max;
        }
        return next;
      });
    }, 60);
    return () => clearInterval(timer);
  }, [playing, bounds.min, bounds.max]);

  // Centre on a searched node: pull the camera distance in and aim the orbit at
  // it, rather than teleporting, so you keep your bearings.
  const focusNode = useCallback((id: string) => {
    const b = bodies.current.get(id);
    if (!b) return;
    // Solve the projection for "this node lands at the middle of the canvas":
    // yaw puts it on the screen's vertical centre line, pitch on the horizontal
    // one. Then pull in close enough to read its neighbours.
    const radius = Math.hypot(b.x, b.z);
    cam.current.yaw = Math.atan2(-b.x, b.z);
    cam.current.pitch = Math.max(-1.45, Math.min(1.45, Math.atan2(b.y, radius || 1)));
    cam.current.dist = Math.max(MIN_DIST, Math.min(MAX_DIST, 340));
    setSelected(id);
  }, []);

  // The draw loop: integrate the layout one step, then paint back to front.
  useEffect(() => {
    const canvas = canvasRef.current;
    const wrap = wrapRef.current;
    if (!canvas || !wrap) return;
    const ctx = canvas.getContext("2d");
    if (!ctx) return;

    let width = 0;
    let height = 0;
    const resize = () => {
      const dpr = Math.min(window.devicePixelRatio || 1, 2);
      const rect = wrap.getBoundingClientRect();
      width = Math.max(1, Math.floor(rect.width));
      height = Math.max(1, Math.floor(rect.height));
      canvas.width = Math.floor(width * dpr);
      canvas.height = Math.floor(height * dpr);
      canvas.style.width = `${width}px`;
      canvas.style.height = `${height}px`;
      ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    };
    resize();
    const observer = new ResizeObserver(resize);
    observer.observe(wrap);

    const step = () => {
      const current = viewRef.current;
      const map = bodies.current;
      const a = alpha.current;

      if (a > ALPHA_FLOOR) {
        const list: Body[] = [];
        for (const n of current.nodes) {
          const b = map.get(n.id);
          if (b) list.push(b);
        }

        // Repulsion between every visible pair. Quadratic, which is fine at the
        // 500-fact ceiling this view loads.
        for (let i = 0; i < list.length; i++) {
          const p = list[i];
          for (let j = i + 1; j < list.length; j++) {
            const q = list[j];
            let dx = p.x - q.x;
            let dy = p.y - q.y;
            let dz = p.z - q.z;
            let d2 = dx * dx + dy * dy + dz * dz;
            if (d2 < MIN_SEP_SQ) {
              // Coincident nodes get a deterministic nudge instead of NaN.
              dx = (i % 3) - 1 || 0.5;
              dy = (j % 3) - 1 || 0.5;
              dz = ((i + j) % 3) - 1 || 0.5;
              d2 = MIN_SEP_SQ;
            }
            const d = Math.sqrt(d2);
            const f = (REPULSION * a) / d2;
            const ux = (dx / d) * f;
            const uy = (dy / d) * f;
            const uz = (dz / d) * f;
            p.vx += ux;
            p.vy += uy;
            p.vz += uz;
            q.vx -= ux;
            q.vy -= uy;
            q.vz -= uz;
          }
        }

        for (const l of current.links) {
          const p = map.get(l.source);
          const q = map.get(l.target);
          if (!p || !q || p === q) continue;
          const dx = q.x - p.x;
          const dy = q.y - p.y;
          const dz = q.z - p.z;
          const d = Math.sqrt(dx * dx + dy * dy + dz * dz) || 1;
          const f = (d - SPRING_LENGTH) * SPRING * a;
          const ux = (dx / d) * f;
          const uy = (dy / d) * f;
          const uz = (dz / d) * f;
          p.vx += ux;
          p.vy += uy;
          p.vz += uz;
          q.vx -= ux;
          q.vy -= uy;
          q.vz -= uz;
        }

        for (const b of list) {
          b.vx = (b.vx - b.x * CENTER_PULL) * DAMPING;
          b.vy = (b.vy - b.y * CENTER_PULL) * DAMPING;
          b.vz = (b.vz - b.z * CENTER_PULL) * DAMPING;
          const speed = Math.hypot(b.vx, b.vy, b.vz);
          if (speed > MAX_SPEED) {
            const k = MAX_SPEED / speed;
            b.vx *= k;
            b.vy *= k;
            b.vz *= k;
          }
          b.x += b.vx;
          b.y += b.vy;
          b.z += b.vz;
        }

        alpha.current = a * ALPHA_DECAY;
      }
    };

    const paint = () => {
      const current = viewRef.current;
      const dark = document.documentElement.classList.contains("dark");
      const ink = dark ? "#e8ebf2" : "#171a21";
      const faintInk = dark ? "rgba(232,235,242,0.55)" : "rgba(23,26,33,0.55)";
      const halo = dark ? "#0b0d12" : "#ffffff";

      ctx.clearRect(0, 0, width, height);

      const camera = cam.current;
      const proj = projections.current;
      proj.clear();
      for (const n of current.nodes) {
        const b = bodies.current.get(n.id);
        if (!b) continue;
        const p = project(b, camera, width, height);
        if (p) proj.set(n.id, p);
      }

      // Edges first, far ones first, so nearer edges lay over them.
      type Drawable = { depth: number; draw: () => void };
      const edges: Drawable[] = [];
      const pushEdge = (l: GraphLink, opacity: number) => {
        const a = proj.get(l.source);
        const b = proj.get(l.target);
        if (!a || !b) return;
        const depth = (a.depth + b.depth) / 2;
        edges.push({
          depth,
          draw: () => {
            const sel = selectedRef.current;
            const touched = sel === l.source || sel === l.target;
            const dimmed = sel !== null && !touched;
            ctx.globalAlpha = opacity * (dimmed ? 0.08 : touched ? 0.95 : 0.5);
            ctx.strokeStyle = linkColor(l.trustTier);
            ctx.lineWidth = Math.max(0.6, (touched ? 2.1 : 1.15) * ((a.scale + b.scale) / 2));
            ctx.beginPath();
            ctx.moveTo(a.sx, a.sy);
            ctx.lineTo(b.sx, b.sy);
            ctx.stroke();
          },
        });
      };
      for (const l of current.links) pushEdge(l, 1);
      // Retracted facts leave rather than blink out: they are drawn dashed and
      // dissolving for a few days of graph time after they were invalidated.
      for (const f of fadingRef.current) {
        const a = proj.get(f.link.source);
        const b = proj.get(f.link.target);
        if (!a || !b) continue;
        edges.push({
          depth: (a.depth + b.depth) / 2,
          draw: () => {
            ctx.save();
            ctx.setLineDash([3, 4]);
            ctx.globalAlpha = 0.42 * f.fade;
            ctx.strokeStyle = linkColor(f.link.trustTier);
            ctx.lineWidth = 1;
            ctx.beginPath();
            ctx.moveTo(a.sx, a.sy);
            ctx.lineTo(b.sx, b.sy);
            ctx.stroke();
            ctx.restore();
          },
        });
      }
      edges.sort((p, q) => q.depth - p.depth);
      for (const e of edges) e.draw();

      // Nodes, also back to front.
      const drawn = current.nodes
        .map((n) => ({ node: n, p: proj.get(n.id) }))
        .filter((e): e is { node: (typeof current.nodes)[number]; p: Projected } => !!e.p)
        .sort((a, b) => b.p.depth - a.p.depth);

      const sel = selectedRef.current;
      const hits = matchRef.current;
      const deg = degreeRef.current;

      for (const { node, p } of drawn) {
        const d = deg.get(node.id) ?? 0;
        const r = Math.max(1.6, (3.4 + Math.min(8, Math.sqrt(d) * 2.1)) * p.scale);
        const matched = hits.has(node.id);
        const isSel = sel === node.id;
        const dimmed = (sel !== null && !isSel) || (hits.size > 0 && !matched);

        ctx.globalAlpha = dimmed ? 0.18 : Math.min(1, 0.45 + p.scale * 0.9);
        ctx.fillStyle = ink;
        drawShape(ctx, nodeShape(node.type), p.sx, p.sy, r);
        ctx.fill();

        if (matched || isSel) {
          ctx.globalAlpha = 0.9;
          ctx.strokeStyle = isSel ? ink : "#f59e0b";
          ctx.lineWidth = 1.4;
          drawShape(ctx, nodeShape(node.type), p.sx, p.sy, r + 3.5);
          ctx.stroke();
        }

        // Label the things worth reading: what is near, what you searched for,
        // what you selected. Everything else would be noise.
        const worthLabelling = isSel || matched || (r > 4.2 && !dimmed);
        if (worthLabelling) {
          ctx.globalAlpha = dimmed ? 0.25 : isSel || matched ? 1 : 0.78;
          ctx.font = `${Math.max(9, Math.min(13, 10 * p.scale + 3))}px ui-sans-serif, system-ui, sans-serif`;
          ctx.textAlign = "center";
          ctx.textBaseline = "top";
          const text = node.label.length > 28 ? `${node.label.slice(0, 27)}…` : node.label;
          ctx.lineWidth = 3;
          ctx.strokeStyle = halo;
          ctx.strokeText(text, p.sx, p.sy + r + 3);
          ctx.fillStyle = isSel || matched ? ink : faintInk;
          ctx.fillText(text, p.sx, p.sy + r + 3);
        }
      }
      ctx.globalAlpha = 1;
    };

    const tick = () => {
      if (!interacting.current && !selectedRef.current && matchRef.current.size === 0) {
        cam.current.yaw += DRIFT;
      }
      step();
      paint();
      frame.current = requestAnimationFrame(tick);
    };
    frame.current = requestAnimationFrame(tick);

    return () => {
      cancelAnimationFrame(frame.current);
      observer.disconnect();
    };
  }, []);

  // Pointer handling: drag orbits, a click that did not drag selects.
  const onPointerDown = (e: React.PointerEvent<HTMLCanvasElement>) => {
    e.currentTarget.setPointerCapture(e.pointerId);
    drag.current = { x: e.clientX, y: e.clientY, moved: false };
    interacting.current = true;
  };

  const onPointerMove = (e: React.PointerEvent<HTMLCanvasElement>) => {
    const d = drag.current;
    if (!d) return;
    const dx = e.clientX - d.x;
    const dy = e.clientY - d.y;
    if (Math.abs(dx) + Math.abs(dy) > 3) d.moved = true;
    cam.current.yaw += dx * 0.006;
    cam.current.pitch = Math.max(-1.45, Math.min(1.45, cam.current.pitch + dy * 0.006));
    d.x = e.clientX;
    d.y = e.clientY;
  };

  const onPointerUp = (e: React.PointerEvent<HTMLCanvasElement>) => {
    const d = drag.current;
    drag.current = null;
    interacting.current = false;
    if (!d || d.moved) return;

    const rect = e.currentTarget.getBoundingClientRect();
    const x = e.clientX - rect.left;
    const y = e.clientY - rect.top;
    let best: string | null = null;
    let bestDist = 22;
    for (const [id, p] of projections.current) {
      const dist = Math.hypot(p.sx - x, p.sy - y);
      if (dist < bestDist) {
        bestDist = dist;
        best = id;
      }
    }
    setSelected(best);
  };

  const onWheel = (e: React.WheelEvent<HTMLCanvasElement>) => {
    const next = cam.current.dist * (1 + Math.sign(e.deltaY) * 0.12);
    cam.current.dist = Math.max(MIN_DIST, Math.min(MAX_DIST, next));
  };

  const selectedNode = useMemo(
    () => (selected ? (view.nodes.find((n) => n.id === selected) ?? null) : null),
    [selected, view.nodes],
  );
  const selectedFacts = useMemo(
    () => (selected ? factsForNode(view, selected) : []),
    [selected, view],
  );

  const hasHistory = bounds.max > bounds.min;
  const empty = !loading && graph.nodes.length === 0;

  return (
    <div className={cn("flex min-h-0 flex-1 flex-col", className)}>
      <div className="flex items-center gap-2 border-b border-border/40 px-3 py-2">
        <Input
          value={search}
          onChange={(e) => setSearch(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter" && matches[0]) focusNode(matches[0]);
          }}
          placeholder="Find something in the graph"
          data-even-ui="memory-graph-search"
          className="h-7 flex-1 text-[13px]"
        />
        {matches.length > 0 && (
          <button
            type="button"
            data-even-ui="memory-graph-focus"
            onClick={() => focusNode(matches[0])}
            className="shrink-0 rounded border border-border/60 px-1.5 py-0.5 text-[11px] text-muted-foreground hover:text-foreground"
          >
            Centre {matches.length > 1 ? `1 of ${matches.length}` : "it"}
          </button>
        )}
      </div>

      <div className="relative min-h-0 flex-1 overflow-hidden">
        <div ref={wrapRef} className="absolute inset-0">
          <canvas
            ref={canvasRef}
            data-even-ui="memory-graph-canvas"
            onPointerDown={onPointerDown}
            onPointerMove={onPointerMove}
            onPointerUp={onPointerUp}
            onPointerCancel={onPointerUp}
            onWheel={onWheel}
            className="block h-full w-full cursor-grab touch-none active:cursor-grabbing"
          />
        </div>

        {loading && (
          <div className="absolute inset-0 flex items-center justify-center text-[12px] text-muted-foreground">
            Reading your graph...
          </div>
        )}

        {empty && (
          <div className="absolute inset-0 flex items-center justify-center px-6">
            <div className="max-w-sm rounded-md border border-border/50 px-4 py-5 text-[12px] leading-relaxed text-muted-foreground">
              <div className="mb-1 text-[13px] text-foreground/90">Nothing to draw yet.</div>
              There are no facts to connect. Turn on the sources Even may read in
              Memory settings, and this fills in as you work. Every edge here is
              a fact you can read, edit, or delete.
            </div>
          </div>
        )}

        {!empty && !loading && (
          <div
            data-even-ui="memory-graph-legend"
            className="pointer-events-none absolute left-3 top-3 rounded-md border border-border/50 bg-background/80 px-2.5 py-2 text-[10.5px] leading-tight text-muted-foreground backdrop-blur-sm"
          >
            <div className="mb-1 text-foreground/70">How Even knows it</div>
            {TIER_LEGEND.map((t) => (
              <div key={t.tier} className="flex items-center gap-1.5" title={trustLabel(t.tier)}>
                <span
                  className="inline-block h-px w-4 shrink-0"
                  style={{ backgroundColor: t.color, boxShadow: `0 0 0 1px ${t.color}` }}
                />
                {t.label}
              </div>
            ))}
            <div className="mb-1 mt-2 text-foreground/70">What it is</div>
            {SHAPE_LEGEND.map((s) => (
              <div key={s.type} className="flex items-center gap-1.5">
                <ShapeGlyph shape={s.shape} />
                {s.label}
              </div>
            ))}
          </div>
        )}

        {selectedNode && (
          <div
            data-even-ui="memory-graph-facts"
            className="absolute bottom-3 right-3 top-3 flex w-56 max-w-[62%] flex-col overflow-hidden rounded-md border border-border/50 bg-background/90 backdrop-blur-sm"
          >
            <div className="flex items-start justify-between gap-2 border-b border-border/40 px-2.5 py-2">
              <div className="min-w-0">
                <div className="truncate text-[12.5px] text-foreground/90">
                  {selectedNode.label}
                </div>
                <div className="text-[10.5px] text-muted-foreground">
                  {selectedNode.type === "unknown" ? "entity" : selectedNode.type.replace("_", " ")}
                  {" · "}
                  {selectedFacts.length} {selectedFacts.length === 1 ? "fact" : "facts"}
                </div>
              </div>
              <button
                type="button"
                data-even-ui="memory-graph-close-facts"
                onClick={() => setSelected(null)}
                className="shrink-0 rounded px-1 text-[11px] text-muted-foreground hover:text-foreground"
              >
                Close
              </button>
            </div>

            <div className="min-h-0 flex-1 overflow-y-auto">
              {selectedFacts.length === 0 && (
                <div className="px-2.5 py-3 text-[11px] text-muted-foreground">
                  Nothing recorded about this yet at this point in time.
                </div>
              )}
              {selectedFacts.map((f) => (
                <div key={f.factId} className="border-b border-border/30 px-2.5 py-2 last:border-b-0">
                  <div className="text-[12px] leading-snug text-foreground/85">{f.statement}</div>
                  <div className="mt-1 flex flex-wrap items-center gap-x-1.5 gap-y-1 text-[10px] text-muted-foreground">
                    <span
                      className="rounded px-1 py-px"
                      style={{ color: linkColor(f.trustTier), border: `1px solid ${linkColor(f.trustTier)}55` }}
                      title={trustLabel(f.trustTier)}
                    >
                      {TIER_LEGEND.find((t) => t.tier === f.trustTier)?.label ?? f.trustTier}
                    </span>
                    {isLink(f) && (
                      <span className="text-muted-foreground/70">
                        {f.source === selectedNode.id ? "to" : "from"}{" "}
                        {view.nodes.find(
                          (n) => n.id === (f.source === selectedNode.id ? f.target : f.source),
                        )?.label ?? "something"}
                      </span>
                    )}
                    {f.sources.map((s) => (
                      <span key={s.episodeId} className="text-muted-foreground/70">
                        {formatSourceChip(s, now)}
                      </span>
                    ))}
                    {f.sources.length === 0 && (
                      <span className="text-muted-foreground/50">no source recorded</span>
                    )}
                  </div>
                </div>
              ))}
            </div>
          </div>
        )}
      </div>

      <div className="flex items-center gap-2 border-t border-border/40 px-3 py-2">
        <button
          type="button"
          data-even-ui="memory-graph-play"
          disabled={!hasHistory}
          onClick={() => {
            if (!playing && atMs >= bounds.max) setAtMs(bounds.min);
            setPlaying((v) => !v);
          }}
          className="shrink-0 rounded border border-border/60 px-1.5 py-0.5 text-[11px] text-muted-foreground hover:text-foreground disabled:opacity-40"
        >
          {playing ? "Pause" : "Replay"}
        </button>
        <input
          type="range"
          data-even-ui="memory-graph-scrubber"
          disabled={!hasHistory}
          min={bounds.min}
          max={bounds.max}
          step={Math.max(1, Math.floor((bounds.max - bounds.min) / 400) || 1)}
          value={atMs}
          onChange={(e) => {
            setPlaying(false);
            setAtMs(Number(e.target.value));
          }}
          className="h-1 min-w-0 flex-1 accent-foreground/70 disabled:opacity-40"
        />
        <span className="shrink-0 tabular-nums text-[10.5px] text-muted-foreground">
          {dayStamp(atMs)}
        </span>
        <span className="shrink-0 text-[10.5px] text-muted-foreground/70">
          {view.nodes.length} shown, {view.links.length} links
        </span>
      </div>
    </div>
  );
}
