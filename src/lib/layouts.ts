import { useCallback, useEffect, useState } from "react";

// A saved layout = the exact view: which columns are open, their order, and how
// stretched each column is (`sizes`, a percentage per visible column, matching
// the visible-region order). Restoring a layout reapplies both the arrangement
// and the sizes. The code / browser / Even-Agents surfaces are independent
// columns (each toggled on its own), so each has its own visibility flag.
export type Region = "left" | "center" | "code" | "browser" | "agent" | "memory" | "computer" | "right2" | "app";

export type LayoutState = {
  order: Region[];
  leftVisible: boolean;
  centerVisible: boolean;
  codeVisible: boolean;
  browserVisible: boolean;
  agentVisible: boolean;
  memoryVisible?: boolean;
  computerVisible?: boolean;
  appVisible: boolean;
  activeAppId?: string;
  activeAgentInstallId?: string;
  /** Percentage size of each visible column, in the visible-region order. */
  sizes?: number[];
};

export type SavedLayout = { id: string; name: string } & LayoutState;

const KEY = "even.savedLayouts.v1";

// Migrate a layout saved under the old single-right-panel shape
// (rightVisible + rightMode + an "right" entry in order) to the three
// independent columns. Idempotent: a layout already in the new shape is
// returned unchanged.
function migrateLayout(x: Record<string, unknown>): Record<string, unknown> {
  const o = { ...x };
  if ("rightVisible" in o || "rightMode" in o) {
    const rv = !!o.rightVisible;
    const rm = o.rightMode;
    if (o.codeVisible === undefined) o.codeVisible = rv && rm === "code";
    if (o.browserVisible === undefined) o.browserVisible = rv && rm === "browser";
    if (o.agentVisible === undefined) o.agentVisible = rv && rm === "agent";
    delete o.rightVisible;
    delete o.rightMode;
  }
  if (Array.isArray(o.order)) {
    const expanded = (o.order as unknown[]).flatMap((k) =>
      k === "right" ? ["code", "browser", "agent"] : [k]
    );
    o.order = [...new Set(expanded)];
  }
  return o;
}

function load(): SavedLayout[] {
  try {
    const a = JSON.parse(localStorage.getItem(KEY) || "[]");
    if (!Array.isArray(a)) return [];
    return a
      .filter((x) => x && x.id && x.name && Array.isArray(x.order))
      .map((x) => migrateLayout(x) as unknown as SavedLayout);
  } catch {
    return [];
  }
}

export function useSavedLayouts() {
  const [layouts, setLayouts] = useState<SavedLayout[]>(load);

  useEffect(() => {
    try {
      localStorage.setItem(KEY, JSON.stringify(layouts));
    } catch {
      /* ignore */
    }
  }, [layouts]);

  const saveLayout = useCallback((name: string, state: LayoutState) => {
    const item: SavedLayout = { id: "ly" + Date.now().toString(36), name: name.trim() || "Layout", ...state };
    setLayouts((ls) => [...ls, item]);
    return item;
  }, []);

  const updateLayout = useCallback(
    (id: string, state: LayoutState) => setLayouts((ls) => ls.map((l) => (l.id === id ? { ...l, ...state } : l))),
    []
  );

  const renameLayout = useCallback(
    (id: string, name: string) =>
      setLayouts((ls) => ls.map((l) => (l.id === id ? { ...l, name: name.trim() || l.name } : l))),
    []
  );

  const removeLayout = useCallback((id: string) => setLayouts((ls) => ls.filter((l) => l.id !== id)), []);

  return { layouts, saveLayout, updateLayout, renameLayout, removeLayout };
}
