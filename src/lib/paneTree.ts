// A binary layout tree for terminal panes. A leaf is one terminal; a split holds
// two children laid out side by side ("horizontal") or stacked ("vertical").
// Each leaf carries its own working directory and an optional command to run on
// spawn (used to resume a session in a fresh pane).

export type Dir = "horizontal" | "vertical";

export interface LeafData {
  id?: string;
  cwd?: string;
  command?: string;
  collapsed?: boolean;
  // True when this leaf's `cwd` is a git worktree Even created for it (an opt-in
  // "split into worktree", or an orchestrator-launched sub-agent). Worktrees now
  // PERSIST across pane close — this flag just records the pane's origin; removal
  // is explicit via the Worktrees manager. Panes that merely navigate to an
  // existing worktree (manager "Open") are left unflagged.
  worktree?: boolean;
  // Terminal tabs within this pane (EXPERIMENT). Each tab is its own PTY
  // session; absent means the single implicit tab whose session id IS the leaf
  // id. The first tab always keeps the leaf id, so agent panes, the bridge
  // tools (even_terminal_read / even_run_in_pane) and persisted layouts keep
  // resolving. A tab may carry its own cwd/command (a worktree agent docked
  // into the pane that launched it) and an `agent` marker for its tab pill.
  tabs?: TermTab[];
  activeTab?: string;
}

export type TermTab = {
  id: string;
  cwd?: string;
  command?: string;
  agent?: boolean;
};

export type Leaf = {
  kind: "leaf";
  id: string;
  cwd?: string;
  command?: string;
  collapsed?: boolean;
  worktree?: boolean;
  tabs?: TermTab[];
  activeTab?: string;
};

export type Pane =
  | Leaf
  | { kind: "split"; id: string; dir: Dir; children: [Pane, Pane] };

let counter = 0;
function uid(prefix: string): string {
  counter += 1;
  // Timestamped so ids stay unique across reloads (persisted layouts reuse old
  // ids; new panes created after a reload must not collide with them).
  return `${prefix}-${Date.now().toString(36)}-${counter}`;
}

/** An id for a terminal that is about to be made. */
export const newPaneId = () => uid("pane");

export function newLeaf(data: LeafData = {}): Pane {
  // `id` lets a caller (e.g. an agent launch) force the pane id so backend and
  // frontend agree on it; otherwise a fresh unique id is minted. `collapsed`
  // lets a launch start the pane minimized (an orchestrator-spawned worker) so a
  // team of them doesn't crowd the workspace.
  return {
    kind: "leaf",
    id: data.id ?? uid("pane"),
    cwd: data.cwd,
    command: data.command,
    collapsed: data.collapsed,
    worktree: data.worktree,
    tabs: data.tabs,
    activeTab: data.activeTab,
  };
}

// ---------- terminal tabs within a pane (EXPERIMENT) ----------

/** The pane's tabs, materializing the implicit first tab (the leaf itself). */
export function leafTabs(leaf: Leaf): TermTab[] {
  return leaf.tabs?.length
    ? leaf.tabs
    : [{ id: leaf.id, cwd: leaf.cwd, command: leaf.command }];
}

/** The session id of the pane's active tab. */
export function activeTabOf(leaf: Leaf): string {
  const tabs = leafTabs(leaf);
  return leaf.activeTab && tabs.some((t) => t.id === leaf.activeTab)
    ? leaf.activeTab
    : tabs[0].id;
}

function mapLeaf(tree: Pane, id: string, fn: (leaf: Leaf) => Leaf): Pane {
  if (tree.kind === "leaf") return tree.id === id ? fn(tree) : tree;
  return { ...tree, children: [mapLeaf(tree.children[0], id, fn), mapLeaf(tree.children[1], id, fn)] };
}

/** Add a tab to the pane and make it active. `data` may force the session id
 *  (a docked agent uses its backend-minted pane id) and carry the tab's own
 *  cwd/command; a plain new tab inherits the pane's cwd at render time. */
export function addLeafTab(
  tree: Pane,
  paneId: string,
  data?: Partial<TermTab>
): { tree: Pane; newId: string } {
  const newId = data?.id ?? uid("pane");
  return {
    tree: mapLeaf(tree, paneId, (leaf) => ({
      ...leaf,
      tabs: [...leafTabs(leaf), { ...data, id: newId }],
      activeTab: newId,
    })),
    newId,
  };
}

/** Put a fresh session in the place of one tab (an agent started again with
 *  other options). The caller owns ending the old one. */
export function replaceLeafTab(tree: Pane, paneId: string, tabId: string, data: Partial<TermTab>): { tree: Pane; newId: string } {
  const newId = uid("pane");
  return {
    tree: mapLeaf(tree, paneId, (leaf) => ({
      ...leaf,
      tabs: leafTabs(leaf).map((t) => (t.id === tabId ? { ...data, id: newId } : t)),
      activeTab: activeTabOf(leaf) === tabId ? newId : leaf.activeTab,
    })),
    newId,
  };
}

/** Remove one tab from the pane; the neighbor becomes active if it was. The
 *  caller must not remove the LAST tab (close the pane instead) and owns
 *  killing the tab's PTY + cached xterm. */
export function closeLeafTab(tree: Pane, paneId: string, tabId: string): Pane {
  return mapLeaf(tree, paneId, (leaf) => {
    const tabs = leafTabs(leaf);
    const idx = tabs.findIndex((t) => t.id === tabId);
    if (idx < 0 || tabs.length <= 1) return leaf;
    const next = tabs.filter((t) => t.id !== tabId);
    const active =
      activeTabOf(leaf) === tabId ? next[Math.max(0, idx - 1)].id : activeTabOf(leaf);
    return { ...leaf, tabs: next, activeTab: active };
  });
}

/** Point one tab at another folder (its shell was moved there, e.g. into the
 *  worktree of the branch it switched to). The first tab is the leaf itself,
 *  so its folder is the leaf's too. */
export function setTabCwd(tree: Pane, paneId: string, tabId: string, cwd: string): Pane {
  return mapLeaf(tree, paneId, (leaf) => {
    if (!leaf.tabs?.length) return tabId === leaf.id ? { ...leaf, cwd } : leaf;
    const tabs = leaf.tabs.map((t) => (t.id === tabId ? { ...t, cwd } : t));
    return { ...leaf, tabs, cwd: tabs[0].id === tabId ? cwd : leaf.cwd };
  });
}

/** Switch the pane's active tab. */
export function setLeafTab(tree: Pane, paneId: string, tabId: string): Pane {
  return mapLeaf(tree, paneId, (leaf) =>
    leafTabs(leaf).some((t) => t.id === tabId) ? { ...leaf, activeTab: tabId } : leaf
  );
}

function findLeaf(node: Pane, id: string): Pane | null {
  if (node.kind === "leaf") return node.id === id ? node : null;
  return findLeaf(node.children[0], id) || findLeaf(node.children[1], id);
}

/** Split the leaf with `targetId` into `[existing, new]`. The new leaf uses
 *  `data` if given, otherwise inherits the target leaf's cwd. Returns the new
 *  tree and the id of the freshly created leaf. */
export function splitLeaf(
  tree: Pane,
  targetId: string,
  dir: Dir,
  data?: LeafData
): { tree: Pane; newId: string } {
  const target = findLeaf(tree, targetId);
  const created = newLeaf(data ?? { cwd: target?.kind === "leaf" ? target.cwd : undefined });
  function walk(node: Pane): Pane {
    if (node.kind === "leaf") {
      if (node.id !== targetId) return node;
      return { kind: "split", id: uid("split"), dir, children: [node, created] };
    }
    return { ...node, children: [walk(node.children[0]), walk(node.children[1])] };
  }
  return { tree: walk(tree), newId: created.id };
}

/** Remove a leaf; its sibling takes its place. Returns null if the last leaf
 *  was removed (caller should reset to a fresh single pane). */
export function closeLeaf(tree: Pane, targetId: string): Pane | null {
  function walk(node: Pane): Pane | null {
    if (node.kind === "leaf") return node.id === targetId ? null : node;
    const a = walk(node.children[0]);
    const b = walk(node.children[1]);
    if (a === null) return b;
    if (b === null) return a;
    return { ...node, children: [a, b] };
  }
  return walk(tree);
}

export function leafIds(tree: Pane): string[] {
  if (tree.kind === "leaf") return [tree.id];
  return [...leafIds(tree.children[0]), ...leafIds(tree.children[1])];
}

/** Every leaf node, in left-to-right order (lets callers read per-pane state
 *  like `collapsed` without re-walking the tree themselves). */
export function leafNodes(tree: Pane): Leaf[] {
  if (tree.kind === "leaf") return [tree];
  return [...leafNodes(tree.children[0]), ...leafNodes(tree.children[1])];
}

/** Flip a leaf's collapsed flag. A collapsed leaf shrinks to a header strip; its
 *  terminal keeps running (the PTY lives in the backend, the xterm in a cache
 *  that survives the remount), so collapse/expand is purely a layout change. */
export function toggleCollapsed(tree: Pane, id: string): Pane {
  function walk(node: Pane): Pane {
    if (node.kind === "leaf") return node.id === id ? { ...node, collapsed: !node.collapsed } : node;
    return { ...node, children: [walk(node.children[0]), walk(node.children[1])] };
  }
  return walk(tree);
}

/** A copy of the tree with every leaf's startup `command` removed. A startup
 *  command is a ONE-SHOT run at pane creation; persisting it would re-run it on
 *  every app restart — e.g. re-launching an agent's entire task prompt, or
 *  re-running a session resume. Persist with this so restored panes reattach to
 *  their shell (or open a fresh one in their cwd) instead of replaying. */
export function stripCommands(tree: Pane): Pane {
  if (tree.kind === "leaf")
    return {
      kind: "leaf",
      id: tree.id,
      cwd: tree.cwd,
      collapsed: tree.collapsed,
      worktree: tree.worktree,
      // Tab commands are one-shot too (a docked agent tab's command is its
      // whole launch prompt) — restored tabs reattach or open a plain shell.
      tabs: tree.tabs?.map(({ command: _command, ...t }) => t),
      activeTab: tree.activeTab,
    };
  return { ...tree, children: [stripCommands(tree.children[0]), stripCommands(tree.children[1])] };
}
