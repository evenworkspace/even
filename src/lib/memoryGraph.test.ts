import { describe, expect, it } from "vitest";
import {
  applyLabels,
  buildGraph,
  fadingLinks,
  factsForNode,
  fallbackLabel,
  filterByTime,
  isMintedId,
  linkColor,
  matchNodes,
  nodeDegree,
  nodeShape,
  timeBounds,
  EMPTY_GRAPH,
} from "./memoryGraph";
import type { Fact, TrustTier } from "./memory";

const DAY = 24 * 60 * 60 * 1000;
const MON = Date.UTC(2026, 6, 6); // week 1
const TUE = MON + DAY;
const WED = MON + 2 * DAY;
const NEXT_WEEK = MON + 7 * DAY;

function fact(over: Partial<Fact> & { id: string }): Fact {
  return {
    statement: "",
    subject: "s",
    predicate: "p",
    object: "o",
    trustTier: "user_stated" as TrustTier,
    decayClass: "preference",
    staged: false,
    confidence: 1,
    tIngested: MON,
    tInvalid: null,
    sources: [],
    ...over,
  };
}

describe("buildGraph", () => {
  it("dedupes nodes across facts and keeps one link per fact", () => {
    const g = buildGraph([
      fact({ id: "f1", subject: "amos", object: "even.dev", tIngested: MON }),
      fact({ id: "f2", subject: "amos", object: "redis", tIngested: TUE }),
      fact({ id: "f3", subject: "redis", object: "even.dev", tIngested: WED }),
    ]);

    expect(g.nodes.map((n) => n.id).sort()).toEqual(["amos", "even.dev", "redis"]);
    expect(g.links).toHaveLength(3);
    expect(g.links.map((l) => l.factId)).toEqual(["f1", "f2", "f3"]);
  });

  it("spans firstSeen and lastSeen over every fact touching a node", () => {
    const g = buildGraph([
      fact({ id: "f1", subject: "amos", object: "even.dev", tIngested: TUE }),
      fact({ id: "f2", subject: "amos", object: "redis", tIngested: MON }),
      fact({ id: "f3", subject: "amos", object: "vite", tIngested: WED }),
    ]);

    const amos = g.nodes.find((n) => n.id === "amos");
    expect(amos?.firstSeen).toBe(MON);
    expect(amos?.lastSeen).toBe(WED);
  });

  it("counts a repeated fact id once", () => {
    const g = buildGraph([
      fact({ id: "f1", subject: "amos", object: "redis" }),
      fact({ id: "f1", subject: "amos", object: "redis" }),
    ]);

    expect(g.links).toHaveLength(1);
    expect(g.nodes).toHaveLength(2);
  });

  it("hangs an objectless fact on its subject instead of making a link", () => {
    const g = buildGraph([
      fact({ id: "f1", subject: "amos", object: null, statement: "prefers no em-dashes" }),
      fact({ id: "f2", subject: "amos", object: "   ", statement: "ships on Fridays" }),
    ]);

    expect(g.links).toEqual([]);
    expect(g.nodes).toHaveLength(1);
    const amos = g.nodes[0];
    expect(amos.id).toBe("amos");
    expect(amos.annotations.map((a) => a.statement)).toEqual([
      "prefers no em-dashes",
      "ships on Fridays",
    ]);
    // The annotation keeps its provenance so the side list can show receipts.
    expect(amos.annotations[0].trustTier).toBe("user_stated");
  });

  it("drops a link whose endpoint never became a node", () => {
    const g = buildGraph([
      fact({ id: "f1", subject: "   ", object: "redis" }),
      fact({ id: "f2", subject: "amos", object: "redis" }),
    ]);

    // No node was made for the blank subject, so f1 is dropped rather than
    // left pointing at nothing. f2 still connects.
    expect(g.links.map((l) => l.factId)).toEqual(["f2"]);
    expect(g.nodes.map((n) => n.id).sort()).toEqual(["amos", "redis"]);
  });

  it("trims whitespace so the same entity is one node", () => {
    const g = buildGraph([
      fact({ id: "f1", subject: " amos ", object: "redis" }),
      fact({ id: "f2", subject: "amos", object: " redis  " }),
    ]);

    expect(g.nodes.map((n) => n.id).sort()).toEqual(["amos", "redis"]);
    expect(g.links).toHaveLength(2);
  });

  it("returns an empty graph for no facts", () => {
    expect(buildGraph([])).toEqual(EMPTY_GRAPH);
  });
});

describe("filterByTime", () => {
  // The story the scrubber replays: on Monday "amos uses redis" is recorded.
  // On Wednesday it is retracted and replaced by "amos uses postgres".
  const history = buildGraph([
    fact({ id: "f-redis", subject: "amos", object: "redis", tIngested: MON, tInvalid: WED }),
    fact({ id: "f-postgres", subject: "amos", object: "postgres", tIngested: WED }),
  ]);

  it("shows nothing before the first fact existed", () => {
    const at = filterByTime(history, MON - DAY);
    expect(at.links).toEqual([]);
    expect(at.nodes).toEqual([]);
  });

  it("shows a fact while it is valid", () => {
    const at = filterByTime(history, TUE);
    expect(at.links.map((l) => l.factId)).toEqual(["f-redis"]);
    expect(at.nodes.map((n) => n.id).sort()).toEqual(["amos", "redis"]);
  });

  it("drops an invalidated fact from that moment on, and shows what replaced it", () => {
    const at = filterByTime(history, WED);
    expect(at.links.map((l) => l.factId)).toEqual(["f-postgres"]);
    // redis is gone as an edge; postgres has arrived.
    expect(at.nodes.map((n) => n.id)).toContain("postgres");
    expect(at.links.some((l) => l.target === "redis")).toBe(false);

    const later = filterByTime(history, WED + 5 * DAY);
    expect(later.links.map((l) => l.factId)).toEqual(["f-postgres"]);
  });

  it("treats invalidation as exclusive at the instant it happens", () => {
    // tInvalid > atMs is the validity test, so the fact is already gone at WED
    // but still there a millisecond earlier.
    expect(filterByTime(history, WED - 1).links.map((l) => l.factId)).toEqual(["f-redis"]);
  });

  it("hides a link whose endpoint has not appeared yet", () => {
    const g = buildGraph([
      fact({ id: "f1", subject: "amos", object: "redis", tIngested: NEXT_WEEK }),
    ]);
    expect(filterByTime(g, MON).links).toEqual([]);
    expect(filterByTime(g, NEXT_WEEK).links).toHaveLength(1);
  });

  it("filters annotations by the same rule", () => {
    const g = buildGraph([
      fact({ id: "a1", subject: "amos", object: null, tIngested: MON, tInvalid: WED }),
      fact({ id: "a2", subject: "amos", object: null, tIngested: WED }),
    ]);

    expect(filterByTime(g, TUE).nodes[0].annotations.map((a) => a.factId)).toEqual(["a1"]);
    expect(filterByTime(g, WED).nodes[0].annotations.map((a) => a.factId)).toEqual(["a2"]);
  });
});

describe("the scrubber at its extremes", () => {
  // Four weeks of work: a project cluster forms, then one fact is retracted.
  const history = buildGraph([
    fact({ id: "w1", subject: "amos", object: "even", tIngested: MON }),
    fact({ id: "w2", subject: "even", object: "redis", tIngested: MON + 7 * DAY, tInvalid: MON + 21 * DAY }),
    fact({ id: "w3", subject: "even", object: "sqlite", tIngested: MON + 14 * DAY }),
    fact({ id: "w4", subject: "even", object: "postgres", tIngested: MON + 21 * DAY }),
  ]);
  const b = timeBounds(history);

  it("starts at the first thing ever recorded, and nothing else", () => {
    expect(b.min).toBe(MON);
    const first = filterByTime(history, b.min);
    expect(first.links.map((l) => l.factId)).toEqual(["w1"]);
    expect(first.nodes.map((n) => n.id).sort()).toEqual(["amos", "even"]);
  });

  it("ends on everything still true, with the retraction already applied", () => {
    expect(b.max).toBe(MON + 21 * DAY);
    const last = filterByTime(history, b.max);
    expect(last.links.map((l) => l.factId).sort()).toEqual(["w1", "w3", "w4"]);
    // redis is still a node (it has a first-seen), but nothing connects to it.
    expect(last.nodes.map((n) => n.id)).toContain("redis");
    expect(last.links.some((l) => l.target === "redis")).toBe(false);
  });

  it("grows monotonically apart from retractions", () => {
    const counts = [0, 7, 14, 21].map((d) => filterByTime(history, MON + d * DAY).links.length);
    expect(counts).toEqual([1, 2, 3, 3]);
  });
});

describe("fadingLinks", () => {
  const g = buildGraph([
    fact({ id: "f-redis", subject: "amos", object: "redis", tIngested: MON, tInvalid: WED }),
  ]);

  it("fades a retracted link out over the window rather than vanishing it", () => {
    const window = 2 * DAY;
    expect(fadingLinks(g, WED, window)[0].fade).toBe(1);
    expect(fadingLinks(g, WED + DAY, window)[0].fade).toBeCloseTo(0.5);
    expect(fadingLinks(g, WED + 2 * DAY, window)).toEqual([]);
  });

  it("ignores links that are still valid", () => {
    expect(fadingLinks(g, TUE)).toEqual([]);
  });
});

describe("timeBounds", () => {
  it("is a zero range on an empty graph", () => {
    expect(timeBounds(EMPTY_GRAPH)).toEqual({ min: 0, max: 0 });
    expect(timeBounds(buildGraph([]))).toEqual({ min: 0, max: 0 });
  });

  it("spans the earliest fact to the latest invalidation", () => {
    const g = buildGraph([
      fact({ id: "f1", subject: "amos", object: "redis", tIngested: MON, tInvalid: NEXT_WEEK }),
      fact({ id: "f2", subject: "amos", object: "vite", tIngested: TUE }),
    ]);
    // The scrubber has to be able to reach past the retraction to watch it.
    expect(timeBounds(g)).toEqual({ min: MON, max: NEXT_WEEK });
  });

  it("ignores missing stamps", () => {
    const g = buildGraph([
      fact({ id: "f1", subject: "amos", object: "redis", tIngested: 0 }),
      fact({ id: "f2", subject: "amos", object: "vite", tIngested: TUE }),
    ]);
    expect(timeBounds(g)).toEqual({ min: TUE, max: TUE });
  });

  it("covers annotations on an otherwise linkless graph", () => {
    const g = buildGraph([fact({ id: "a1", subject: "amos", object: null, tIngested: WED })]);
    expect(timeBounds(g)).toEqual({ min: WED, max: WED });
  });
});

describe("nodeDegree", () => {
  it("counts links at both ends and keeps isolated nodes at zero", () => {
    const g = buildGraph([
      fact({ id: "f1", subject: "amos", object: "redis" }),
      fact({ id: "f2", subject: "amos", object: "vite" }),
      fact({ id: "f3", subject: "amos", object: null }),
      fact({ id: "f4", subject: "lonely", object: null }),
    ]);

    const d = nodeDegree(g);
    expect(d.get("amos")).toBe(2);
    expect(d.get("redis")).toBe(1);
    expect(d.get("vite")).toBe(1);
    // An annotation is not a link, so a node with only annotations has no degree.
    expect(d.get("lonely")).toBe(0);
  });

  it("counts a self-referential fact at both ends", () => {
    const g = buildGraph([fact({ id: "f1", subject: "amos", object: "amos" })]);
    expect(nodeDegree(g).get("amos")).toBe(2);
  });

  it("is empty for an empty graph", () => {
    expect(nodeDegree(EMPTY_GRAPH).size).toBe(0);
  });
});

describe("labels", () => {
  it("recognises minted ids", () => {
    expect(isMintedId("ent_19a4f0c-2")).toBe(true);
    expect(isMintedId("even.dev")).toBe(false);
    expect(isMintedId("amos")).toBe(false);
  });

  it("shortens an unnamed minted id and leaves a readable one alone", () => {
    expect(fallbackLabel("ent_19a4f0c-2")).toBe("ent_19a4f0…");
    expect(fallbackLabel("even.dev")).toBe("even.dev");
  });

  it("applies resolved names and types", () => {
    const g = buildGraph([
      fact({ id: "f1", subject: "ent_19a4f0c-1", object: "ent_19a4f0c-2" }),
    ]);
    const named = applyLabels(
      g,
      new Map([["ent_19a4f0c-1", { name: "amos", entityType: "person" }]]),
    );

    const [a, b] = named.nodes;
    expect(a.label).toBe("amos");
    expect(a.type).toBe("person");
    // No entry, so the id stays selectable rather than being dropped.
    expect(b.label).toBe("ent_19a4f0…");
    expect(b.type).toBe("unknown");
    expect(named.links).toEqual(g.links);
  });
});

describe("provenance mapping", () => {
  it("gives every trust tier its own colour", () => {
    const colors = (["user_stated", "api", "dom", "inferred"] as TrustTier[]).map(linkColor);
    expect(new Set(colors).size).toBe(4);
  });

  it("maps entity types to shapes and falls back for unknown ones", () => {
    expect(nodeShape("person")).toBe("circle");
    expect(nodeShape("service")).toBe("square");
    expect(nodeShape("artifact")).toBe("diamond");
    expect(nodeShape("error_signature")).toBe("triangle");
    expect(nodeShape("something-new")).toBe("dot");
  });
});

describe("factsForNode", () => {
  it("gathers edges at both ends plus annotations, newest first", () => {
    const g = buildGraph([
      fact({ id: "f1", subject: "amos", object: "redis", tIngested: MON }),
      fact({ id: "f2", subject: "vite", object: "redis", tIngested: WED }),
      fact({ id: "f3", subject: "redis", object: null, tIngested: TUE }),
      fact({ id: "f4", subject: "amos", object: "vite", tIngested: WED }),
    ]);

    const ids = factsForNode(g, "redis").map((f) => f.factId);
    expect(ids).toEqual(["f2", "f3", "f1"]);
  });

  it("is empty for a node that is not in the graph", () => {
    expect(factsForNode(EMPTY_GRAPH, "nobody")).toEqual([]);
  });
});

describe("matchNodes", () => {
  const g = applyLabels(
    buildGraph([fact({ id: "f1", subject: "ent_19a4f0c-1", object: "even.dev" })]),
    new Map([["ent_19a4f0c-1", { name: "Amos", entityType: "person" }]]),
  );

  it("matches labels case-insensitively", () => {
    expect(matchNodes(g, "amo")).toEqual(["ent_19a4f0c-1"]);
    expect(matchNodes(g, "EVEN")).toEqual(["even.dev"]);
  });

  it("matches nothing for a blank query", () => {
    expect(matchNodes(g, "   ")).toEqual([]);
  });
});
