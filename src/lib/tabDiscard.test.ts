import { describe, expect, it } from "vitest";
import { discardCandidates, probeAllowsDiscard, DISCARD_AFTER_MS, type DiscardState } from "./tabDiscard";

const NOW = 10 * 24 * 3600_000; // days into the session
const OLD = NOW - DISCARD_AFTER_MS - 1;
const RECENT = NOW - 60_000;

type T = { id: string; ws: string; loading?: boolean };
const tabs: T[] = [
  { id: "active", ws: "even" },
  { id: "bg", ws: "even" },
  { id: "otherSpaceLast", ws: "workspace" },
  { id: "otherSpaceDash", ws: "workspace", loading: true },
];

const state = (over: Partial<DiscardState> = {}): DiscardState => ({
  activeId: "active",
  hydrated: new Set(tabs.map((t) => t.id)),
  loadErrors: {},
  lastShown: { active: NOW, bg: OLD, otherSpaceLast: OLD },
  agentTouchSecs: {},
  now: NOW,
  ...over,
});
const ids = (s: DiscardState) => discardCandidates(tabs, s).map((t) => t.id);

describe("discardCandidates", () => {
  it("never discards the active tab", () => {
    expect(ids(state())).not.toContain("active");
  });

  it("considers idle tabs in every Space, including a Space's last-used tab", () => {
    // Regression: each Space's last-active tab used to be pinned hot forever,
    // so a dashboard left showing in a background Space was never discarded.
    expect(ids(state())).toEqual(["bg", "otherSpaceLast", "otherSpaceDash"]);
  });

  it("ignores the model's stale loading flag (the probe reads it live)", () => {
    // Regression: the info poll skips other Spaces, so `loading: true` stuck.
    expect(ids(state())).toContain("otherSpaceDash");
  });

  it("treats a never-shown tab (agent-hydrated) as idle since forever", () => {
    expect(ids(state({ lastShown: { active: NOW } }))).toContain("otherSpaceDash");
  });

  it("skips dormant, recently shown, and errored tabs", () => {
    const s = state({
      hydrated: new Set(["active", "bg", "otherSpaceLast"]),
      lastShown: { active: NOW, bg: RECENT, otherSpaceLast: OLD },
      loadErrors: { otherSpaceLast: "http://localhost:3100/" },
    });
    expect(ids(s)).toEqual([]);
  });

  it("keeps recently agent-touched tabs, releases them once the touch is old", () => {
    expect(ids(state({ agentTouchSecs: { bg: 30 } }))).not.toContain("bg");
    expect(ids(state({ agentTouchSecs: { bg: DISCARD_AFTER_MS / 1000 + 1 } }))).toContain("bg");
  });

  it("honours a custom idle threshold", () => {
    expect(ids(state({ idleMs: NOW + 1 }))).toEqual([]);
  });
});

describe("probeAllowsDiscard", () => {
  it("allows a settled, silent page with no edits", () => {
    expect(probeAllowsDiscard({ audio: false, unsaved: false, loading: false })).toBe(true);
  });
  it("keeps audible, edited, or still-loading pages", () => {
    expect(probeAllowsDiscard({ audio: true, unsaved: false, loading: false })).toBe(false);
    expect(probeAllowsDiscard({ audio: false, unsaved: true, loading: false })).toBe(false);
    expect(probeAllowsDiscard({ audio: false, unsaved: false, loading: true })).toBe(false);
  });
});
