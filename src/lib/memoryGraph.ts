import {
  queryFactsWith,
  queryHops,
  type Fact,
  type FactSource,
  type TrustTier,
} from "./memory";

// Shaping the fact table into something you can look at.
//
// Three things make this graph worth drawing, and all three come from data the
// backend already keeps and other graph views do not have:
//  - facts are bi-temporal (`tIngested` / `tInvalid`), so the graph has a
//    history and can be replayed rather than only shown as it stands now;
//  - every fact carries a trust tier and its source episodes, so an edge can
//    say how it is known instead of hiding that in a tooltip;
//  - invalidation is recorded, not deleted, so a retracted fact can be watched
//    leaving the graph.
//
// Everything below the fetch is pure so the replay logic is testable without a
// backend or a canvas.

// ---------------------------------------------------------------------------
// types
// ---------------------------------------------------------------------------

/** The entity types the extractor mints, plus a catch-all for free-form
 *  subjects that were never resolved to a typed entity. */
export type EntityType = "person" | "service" | "artifact" | "error_signature" | "unknown";

export type NodeShape = "circle" | "square" | "diamond" | "triangle" | "dot";

/** A fact that names no object. It describes its subject rather than joining
 *  two entities, so it hangs on the node instead of becoming an edge. */
export type GraphAnnotation = {
  factId: string;
  statement: string;
  trustTier: TrustTier;
  tIngested: number;
  tInvalid: number | null;
  sources: FactSource[];
};

/** One entity. `firstSeen` / `lastSeen` span every fact that touches it, which
 *  is what lets the scrubber decide whether it exists yet at a given moment. */
export type GraphNode = {
  id: string;
  label: string;
  type: EntityType;
  firstSeen: number;
  lastSeen: number;
  annotations: GraphAnnotation[];
};

/** One fact, as an edge. `tInvalid` is kept rather than filtered away: the
 *  scrubber needs to know when the edge stopped being true. */
export type GraphLink = {
  factId: string;
  source: string;
  target: string;
  statement: string;
  trustTier: TrustTier;
  tIngested: number;
  tInvalid: number | null;
  sources: FactSource[];
};

export type Graph = {
  nodes: GraphNode[];
  links: GraphLink[];
};

export const EMPTY_GRAPH: Graph = { nodes: [], links: [] };

// ---------------------------------------------------------------------------
// provenance encoding
// ---------------------------------------------------------------------------

/** Edge colour by trust tier. Fixed hexes rather than theme tokens: these are
 *  read as a scale, so they have to mean the same thing in light and dark, and
 *  the canvas cannot resolve an oklch token anyway. Amber matches the "needs
 *  review" amber the fact list already uses for page-sourced content. */
export const LINK_COLORS: Record<TrustTier, string> = {
  user_stated: "#34d399",
  api: "#38bdf8",
  dom: "#f59e0b",
  inferred: "#a78bfa",
};

export function linkColor(tier: TrustTier): string {
  return LINK_COLORS[tier] ?? LINK_COLORS.inferred;
}

/** Node shape by entity type, so the kind of thing is legible without reading
 *  the label. */
export const NODE_SHAPES: Record<EntityType, NodeShape> = {
  person: "circle",
  service: "square",
  artifact: "diamond",
  error_signature: "triangle",
  unknown: "dot",
};

export function nodeShape(entityType: string): NodeShape {
  return NODE_SHAPES[normalizeEntityType(entityType)];
}

export function normalizeEntityType(raw: string): EntityType {
  switch (raw) {
    case "person":
    case "service":
    case "artifact":
    case "error_signature":
      return raw;
    default:
      return "unknown";
  }
}

/** Legend rows, in the order they read best: most trusted first. */
export const TIER_LEGEND: { tier: TrustTier; label: string; color: string }[] = [
  { tier: "user_stated", label: "you said it", color: LINK_COLORS.user_stated },
  { tier: "api", label: "a service", color: LINK_COLORS.api },
  { tier: "dom", label: "a page", color: LINK_COLORS.dom },
  { tier: "inferred", label: "inferred", color: LINK_COLORS.inferred },
];

export const SHAPE_LEGEND: { type: EntityType; label: string; shape: NodeShape }[] = [
  { type: "person", label: "person", shape: NODE_SHAPES.person },
  { type: "service", label: "service", shape: NODE_SHAPES.service },
  { type: "artifact", label: "file or page", shape: NODE_SHAPES.artifact },
  { type: "error_signature", label: "error", shape: NODE_SHAPES.error_signature },
];

// ---------------------------------------------------------------------------
// pure shaping
// ---------------------------------------------------------------------------

function clean(s: string | null | undefined): string {
  return (s ?? "").trim();
}

/** Turn a fact list into nodes and links.
 *
 *  - one node per distinct entity, deduped across every fact that names it;
 *  - one link per fact that has an object;
 *  - a fact with no object annotates its subject instead of dangling;
 *  - a link is dropped when either endpoint never became a node (a blank
 *    subject or object, which the backend can store for free-form relations);
 *  - a repeated fact id is counted once. */
export function buildGraph(facts: Fact[]): Graph {
  const nodes = new Map<string, GraphNode>();
  const seenFacts = new Set<string>();
  const unique: Fact[] = [];

  for (const f of facts) {
    if (f.id) {
      if (seenFacts.has(f.id)) continue;
      seenFacts.add(f.id);
    }
    unique.push(f);
  }

  const touch = (id: string, ts: number) => {
    const existing = nodes.get(id);
    if (existing) {
      if (ts < existing.firstSeen) existing.firstSeen = ts;
      if (ts > existing.lastSeen) existing.lastSeen = ts;
      return;
    }
    nodes.set(id, {
      id,
      label: id,
      type: "unknown",
      firstSeen: ts,
      lastSeen: ts,
      annotations: [],
    });
  };

  // Pass 1: every non-blank endpoint becomes a node exactly once.
  for (const f of unique) {
    const subject = clean(f.subject);
    const object = clean(f.object);
    if (subject) touch(subject, f.tIngested);
    if (object) touch(object, f.tIngested);
  }

  // Pass 2: objects become edges, objectless facts become annotations.
  const links: GraphLink[] = [];
  for (const f of unique) {
    const subject = clean(f.subject);
    const object = clean(f.object);
    const from = nodes.get(subject);
    if (!object) {
      from?.annotations.push({
        factId: f.id,
        statement: f.statement,
        trustTier: f.trustTier,
        tIngested: f.tIngested,
        tInvalid: f.tInvalid,
        sources: f.sources,
      });
      continue;
    }
    if (!from || !nodes.has(object)) continue;
    links.push({
      factId: f.id,
      source: subject,
      target: object,
      statement: f.statement,
      trustTier: f.trustTier,
      tIngested: f.tIngested,
      tInvalid: f.tInvalid,
      sources: f.sources,
    });
  }

  return { nodes: [...nodes.values()], links };
}

/** Was this fact true at `atMs`? Ingested by then, and either never
 *  invalidated or invalidated later. This one predicate is the scrubber. */
export function isLiveAt(
  f: { tIngested: number; tInvalid: number | null },
  atMs: number,
): boolean {
  return f.tIngested <= atMs && (f.tInvalid === null || f.tInvalid > atMs);
}

/** The graph as it stood at `atMs`. Nodes that had no fact yet are absent, and
 *  a link that was invalidated by then is gone from that moment on, so dragging
 *  the scrubber forward replays the graph being built and revised. */
export function filterByTime(graph: Graph, atMs: number): Graph {
  const nodes = graph.nodes
    .filter((n) => n.firstSeen <= atMs)
    .map((n) => ({ ...n, annotations: n.annotations.filter((a) => isLiveAt(a, atMs)) }));
  const present = new Set(nodes.map((n) => n.id));
  const links = graph.links.filter(
    (l) => isLiveAt(l, atMs) && present.has(l.source) && present.has(l.target),
  );
  return { nodes, links };
}

/** How long a retracted fact stays visible, fading, after it is invalidated. */
export const FADE_WINDOW_MS = 3 * 24 * 60 * 60 * 1000;

/** Links that were invalidated just before `atMs`, with how much of their fade
 *  is left (1 at the moment of retraction, 0 at the end of the window). Facts
 *  are not deleted here, so a retraction can be watched happening rather than
 *  showing up as an edge that was simply never there. */
export function fadingLinks(
  graph: Graph,
  atMs: number,
  windowMs = FADE_WINDOW_MS,
): { link: GraphLink; fade: number }[] {
  if (windowMs <= 0) return [];
  const out: { link: GraphLink; fade: number }[] = [];
  for (const l of graph.links) {
    if (l.tInvalid === null || l.tIngested > atMs) continue;
    const age = atMs - l.tInvalid;
    if (age < 0 || age >= windowMs) continue;
    out.push({ link: l, fade: 1 - age / windowMs });
  }
  return out;
}

/** The span the scrubber runs over: earliest fact to the last thing that
 *  happened, invalidations included. Without the invalidation stamps the
 *  scrubber could not reach the moment a fact leaves the graph. An empty graph
 *  has no span, reported as a zero range for callers to guard on. */
export function timeBounds(graph: Graph): { min: number; max: number } {
  let min = Number.POSITIVE_INFINITY;
  let max = Number.NEGATIVE_INFINITY;
  const stamp = (t: number | null | undefined) => {
    if (typeof t !== "number" || !Number.isFinite(t) || t <= 0) return;
    if (t < min) min = t;
    if (t > max) max = t;
  };
  for (const n of graph.nodes) {
    stamp(n.firstSeen);
    stamp(n.lastSeen);
    for (const a of n.annotations) {
      stamp(a.tIngested);
      stamp(a.tInvalid);
    }
  }
  for (const l of graph.links) {
    stamp(l.tIngested);
    stamp(l.tInvalid);
  }
  if (min === Number.POSITIVE_INFINITY) return { min: 0, max: 0 };
  return { min, max };
}

/** Links touching each node, including isolated nodes at zero. Drives node
 *  size, so the hubs of the graph read first. A fact whose subject and object
 *  are the same entity counts at both ends. */
export function nodeDegree(graph: Graph): Map<string, number> {
  const degree = new Map<string, number>();
  for (const n of graph.nodes) degree.set(n.id, 0);
  const bump = (id: string) => degree.set(id, (degree.get(id) ?? 0) + 1);
  for (const l of graph.links) {
    bump(l.source);
    bump(l.target);
  }
  return degree;
}

/** Every fact touching a node: the edges at either end, plus its annotations,
 *  newest first. This is what the side list shows when you click a node. */
export function factsForNode(
  graph: Graph,
  nodeId: string,
): (GraphLink | GraphAnnotation)[] {
  const node = graph.nodes.find((n) => n.id === nodeId);
  const out: (GraphLink | GraphAnnotation)[] = [
    ...graph.links.filter((l) => l.source === nodeId || l.target === nodeId),
    ...(node?.annotations ?? []),
  ];
  return out.sort((a, b) => b.tIngested - a.tIngested);
}

/** Node ids whose label or id contains `query`, case-insensitively. Empty for a
 *  blank query rather than everything, so an empty search box highlights
 *  nothing. */
export function matchNodes(graph: Graph, query: string): string[] {
  const q = query.trim().toLowerCase();
  if (!q) return [];
  return graph.nodes
    .filter((n) => n.label.toLowerCase().includes(q) || n.id.toLowerCase().includes(q))
    .map((n) => n.id);
}

// ---------------------------------------------------------------------------
// labels
// ---------------------------------------------------------------------------

/** A minted id, e.g. `ent_19a4f0c-2`. Facts store these for typed entities, so
 *  a node built straight from the fact table has an id where a name should be. */
const MINTED_ID = /^[a-z]+_[0-9a-f]+-[0-9a-f]+$/;

export function isMintedId(id: string): boolean {
  return MINTED_ID.test(id);
}

/** What to show for an entity that could not be named. Shortened so a stray id
 *  does not crowd out the readable nodes around it. */
export function fallbackLabel(id: string): string {
  if (!isMintedId(id)) return id;
  return `${id.slice(0, 10)}…`;
}

/** Apply resolved names and types to a graph. Nodes with no entry keep a
 *  shortened id, so an unnamed entity is still selectable rather than dropped. */
export function applyLabels(
  graph: Graph,
  labels: Map<string, { name: string; entityType: string }>,
): Graph {
  return {
    links: graph.links,
    nodes: graph.nodes.map((n) => {
      const hit = labels.get(n.id);
      if (!hit) return { ...n, label: fallbackLabel(n.id) };
      return {
        ...n,
        label: hit.name || fallbackLabel(n.id),
        type: normalizeEntityType(hit.entityType),
      };
    }),
  };
}

// ---------------------------------------------------------------------------
// fetch
// ---------------------------------------------------------------------------

export const DEFAULT_GRAPH_LIMIT = 500;
/** The backend clamps facts mode here too. */
export const MAX_GRAPH_LIMIT = 500;
/** Ceiling on hops lookups per load. Each one names its start entity plus
 *  everything within four hops, so a connected graph needs very few; the cap
 *  stops a graph of isolated entities turning into hundreds of round trips. */
export const MAX_LABEL_QUERIES = 12;

export type FetchGraphOptions = {
  limit?: number;
  trustTiers?: TrustTier[];
  maxLabelQueries?: number;
};

/** Name the entity ids in a graph, cheaply. Each hops call is seeded from an
 *  id that is still unnamed and resolves a whole neighbourhood at once. */
export async function resolveLabels(
  graph: Graph,
  maxQueries = MAX_LABEL_QUERIES,
): Promise<Map<string, { name: string; entityType: string }>> {
  const labels = new Map<string, { name: string; entityType: string }>();
  const pending = graph.nodes.map((n) => n.id).filter(isMintedId);
  let queries = 0;
  for (const id of pending) {
    if (queries >= maxQueries) break;
    if (labels.has(id)) continue;
    queries += 1;
    for (const e of await queryHops(id)) {
      labels.set(e.id, { name: e.name, entityType: e.entityType });
    }
  }
  return labels;
}

/** Load the graph. Invalidated facts are included on purpose: the scrubber
 *  needs them to replay a retraction, and `filterByTime` hides them at any
 *  moment they were not true. */
export async function fetchGraph(opts: FetchGraphOptions = {}): Promise<Graph> {
  const limit = Math.min(Math.max(1, opts.limit ?? DEFAULT_GRAPH_LIMIT), MAX_GRAPH_LIMIT);
  const params: Record<string, unknown> = { limit, include_invalidated: true };
  if (opts.trustTiers?.length) params.trust_tiers = opts.trustTiers;

  const graph = buildGraph(await queryFactsWith(params));
  if (!graph.nodes.length) return graph;
  return applyLabels(graph, await resolveLabels(graph, opts.maxLabelQueries));
}
