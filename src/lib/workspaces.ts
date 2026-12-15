import { useCallback, useEffect, useSyncExternalStore } from "react";

// A browser workspace ("Space"): its own isolated cookies/storage, identified by
// `storeId` which is threaded into the native webview (data_store_identifier).
//   "default"   the shared store (today's behavior — keeps existing logins)
//   "incognito" an ephemeral store
//   "tor"       Tor routing: every tab gets its own ephemeral store proxied
//               through tor, with its own circuit (src-tauri/src/tor.rs)
//   32 hex      an isolated persistent store (macOS 14+ / WebView2 / WebKitGTK)
export type Workspace = {
  id: string;
  name: string;
  color: string;
  storeId: string;
  source?: string; // e.g. "chrome:Default" when imported
  kind?: "tor"; // a Tor Space (storeId "tor"); absent = an ordinary Space
};

export const isTorSpace = (w?: Workspace | null) => w?.kind === "tor";

const KEY = "even.browser.workspaces.v1";
export const DEFAULT_WS_ID = "ws-default";
const DEFAULT_WS: Workspace = {
  id: DEFAULT_WS_ID,
  name: "Default",
  color: "#5b9bd5",
  storeId: "default",
};

export const WS_COLORS = [
  "#5b9bd5",
  "#e06c75",
  "#e5c07b",
  "#98c379",
  "#c678dd",
  "#56b6c2",
  "#d19a66",
  "#7f848e",
];

function randStoreId(): string {
  const b = new Uint8Array(16);
  crypto.getRandomValues(b);
  return Array.from(b, (x) => x.toString(16).padStart(2, "0")).join("");
}

// ---- shared workspaces list -------------------------------------------------
// The Spaces list is shared across every browser panel (so a space imported in
// one shows up in the other), with a small external store so all panels re-render
// when it changes. Each panel keeps its OWN active selection (see useWorkspaces).

function loadList(): Workspace[] {
  try {
    const o = JSON.parse(localStorage.getItem(KEY) || "null");
    if (o && Array.isArray(o.workspaces) && o.workspaces.length) {
      const ws: Workspace[] = o.workspaces.filter((w: Workspace) => w && w.id && w.storeId);
      if (!ws.some((w) => w.id === DEFAULT_WS_ID)) ws.unshift(DEFAULT_WS);
      return ws;
    }
  } catch {
    /* ignore */
  }
  return [DEFAULT_WS];
}

// The active selection persisted by older single-browser builds — the primary
// panel inherits it so the user's current space survives the upgrade.
function legacyActive(): string {
  try {
    const o = JSON.parse(localStorage.getItem(KEY) || "null");
    if (o && typeof o.activeId === "string") return o.activeId;
  } catch {
    /* ignore */
  }
  return DEFAULT_WS_ID;
}

let listCache = loadList();
const subs = new Set<() => void>();

function saveList(ws: Workspace[]) {
  listCache = ws;
  try {
    // Keep the legacy `activeId` field so an older build still loads cleanly.
    localStorage.setItem(KEY, JSON.stringify({ workspaces: ws, activeId: legacyActive() }));
  } catch {
    /* ignore */
  }
  subs.forEach((f) => f());
}

// The active selection is ALSO a shared external store, keyed by `scope`, so the
// top-bar Spaces picker and the browser pane (and any other view) stay in sync —
// not per-instance state. `scope` namespaces it ("a" = primary, "b" = second
// browser). The workspaces list and per-space bookmarks/history are shared too.
const activeCache: Record<string, string> = {};
const activeSubs: Record<string, Set<() => void>> = {};
const activeKeyOf = (scope: string) => `even.browser.active.${scope}`;

function getActive(scope: string): string {
  if (activeCache[scope] == null) {
    let v = scope === "a" ? legacyActive() : DEFAULT_WS_ID;
    try {
      const saved = localStorage.getItem(activeKeyOf(scope));
      if (saved && listCache.some((w) => w.id === saved)) v = saved;
    } catch {
      /* ignore */
    }
    activeCache[scope] = v;
  }
  return activeCache[scope];
}
function setActiveScope(scope: string, id: string) {
  if (activeCache[scope] === id) return;
  activeCache[scope] = id;
  try {
    localStorage.setItem(activeKeyOf(scope), id);
  } catch {
    /* ignore */
  }
  (activeSubs[scope] ??= new Set()).forEach((f) => f());
}

/** Ensure a browser Space with this name exists (outside React: the assistant
 *  setting up a company). Returns its id. Does not change any pane's active Space. */
export function ensureSpace(name: string): string {
  const n = name.trim() || "Workspace";
  const existing = listCache.find((w) => w.name.toLowerCase() === n.toLowerCase());
  if (existing) return existing.id;
  const w: Workspace = {
    id: "ws" + Date.now().toString(36),
    name: n,
    color: WS_COLORS[Math.floor(Date.now() / 1000) % WS_COLORS.length],
    storeId: randStoreId(),
  };
  saveList([...listCache, w]);
  return w.id;
}

export function useWorkspaces(scope = "a") {
  const workspaces = useSyncExternalStore(
    (f) => {
      subs.add(f);
      return () => subs.delete(f);
    },
    () => listCache
  );
  const activeId = useSyncExternalStore(
    (f) => {
      (activeSubs[scope] ??= new Set()).add(f);
      return () => activeSubs[scope].delete(f);
    },
    () => getActive(scope)
  );

  // If the active space was removed (possibly by the other panel), fall back.
  useEffect(() => {
    if (!workspaces.some((w) => w.id === activeId)) setActiveScope(scope, DEFAULT_WS_ID);
  }, [workspaces, activeId, scope]);

  const active = workspaces.find((w) => w.id === activeId) ?? workspaces[0];

  const setActive = useCallback((id: string) => setActiveScope(scope, id), [scope]);

  const create = useCallback(
    (name: string, opts?: { color?: string; source?: string; kind?: "tor" }) => {
      const tor = opts?.kind === "tor";
      const w: Workspace = {
        id: "ws" + Date.now().toString(36),
        name: name.trim() || "Workspace",
        color: opts?.color ?? WS_COLORS[Math.floor(Date.now() / 1000) % WS_COLORS.length],
        // A Tor Space has no store of its own: each of its tabs gets a fresh
        // ephemeral one, so nothing it visits is kept after the tab closes.
        storeId: tor ? "tor" : randStoreId(),
        source: opts?.source,
        ...(tor ? { kind: "tor" as const } : {}),
      };
      saveList([...listCache, w]);
      setActiveScope(scope, w.id);
      return w;
    },
    [scope]
  );

  const rename = useCallback(
    (id: string, name: string) =>
      saveList(listCache.map((w) => (w.id === id ? { ...w, name: name.trim() || w.name } : w))),
    []
  );

  // The Default workspace can't be removed (it owns the shared store + tabs).
  const remove = useCallback(
    (id: string) => {
      if (id === DEFAULT_WS_ID) return;
      saveList(listCache.filter((w) => w.id !== id));
      if (getActive(scope) === id) setActiveScope(scope, DEFAULT_WS_ID);
      // Deleting a Space deletes its contents too: its tabs (and their webviews),
      // tab groups, history and bookmarks. Broadcast so each owner purges its own
      // data. That keeps this module free of import cycles with the pane / history /
      // bookmarks modules, and lets every mounted browser pane react.
      if (typeof window !== "undefined")
        window.dispatchEvent(new CustomEvent("even:browser-space-removed", { detail: id }));
    },
    [scope]
  );

  const storeOf = (wsId: string) => workspaces.find((w) => w.id === wsId)?.storeId ?? "default";

  return { workspaces, activeId, active, setActive, create, rename, remove, storeOf };
}

/** Every Space, outside React. */
export const listSpaces = (): readonly Workspace[] => listCache;
