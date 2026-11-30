import { describe, it, expect } from "vitest";
import {
  newLeaf,
  splitLeaf,
  closeLeaf,
  leafIds,
  leafNodes,
  toggleCollapsed,
  stripCommands,
  leafTabs,
  activeTabOf,
  addLeafTab,
  closeLeafTab,
  setLeafTab,
  setTabCwd,
  type Leaf,
  type Pane,
} from "@/lib/paneTree";

const leaf = (over = {}) => newLeaf(over) as Extract<Pane, { kind: "leaf" }>;

describe("newLeaf", () => {
  it("mints unique ids and carries data", () => {
    const a = newLeaf();
    const b = newLeaf();
    expect(a.id).not.toBe(b.id);
    const c = newLeaf({ id: "forced", cwd: "/x", command: "ls", collapsed: true, worktree: true });
    expect(c).toMatchObject({ id: "forced", cwd: "/x", command: "ls", collapsed: true, worktree: true });
  });
});

describe("splitLeaf", () => {
  it("turns a leaf into a split of [existing, new] and returns the new id", () => {
    const root = leaf({ id: "a", cwd: "/repo" });
    const { tree, newId } = splitLeaf(root, "a", "horizontal");
    expect(tree.kind).toBe("split");
    if (tree.kind !== "split") throw new Error("expected split");
    expect(tree.dir).toBe("horizontal");
    expect(tree.children[0]).toMatchObject({ id: "a" });
    expect(tree.children[1].id).toBe(newId);
    // The new leaf inherits the target's cwd when no data is given.
    expect((tree.children[1] as { cwd?: string }).cwd).toBe("/repo");
    expect(leafIds(tree)).toEqual(["a", newId]);
  });

  it("splits a nested leaf without disturbing siblings", () => {
    const root = splitLeaf(leaf({ id: "a" }), "a", "horizontal").tree; // [a, b]
    const bId = leafIds(root)[1];
    const { tree, newId } = splitLeaf(root, bId, "vertical", { cwd: "/new" });
    expect(leafIds(tree)).toEqual(["a", bId, newId]);
    expect(leafNodes(tree).find((l) => l.id === newId)?.cwd).toBe("/new");
  });

  it("is a no-op-ish leaf when the target id is absent (tree still valid)", () => {
    const root = leaf({ id: "a" });
    const { tree } = splitLeaf(root, "missing", "horizontal");
    // Nothing matched → the single leaf is unchanged.
    expect(leafIds(tree)).toEqual(["a"]);
  });
});

describe("closeLeaf", () => {
  it("promotes the sibling when a leaf in a split is closed", () => {
    const { tree, newId } = splitLeaf(leaf({ id: "a" }), "a", "horizontal");
    const closed = closeLeaf(tree, "a");
    expect(closed).not.toBeNull();
    expect(closed!.kind).toBe("leaf");
    expect((closed as { id: string }).id).toBe(newId);
  });

  it("returns null when the last remaining leaf is closed", () => {
    expect(closeLeaf(leaf({ id: "only" }), "only")).toBeNull();
  });

  it("closes a deeply nested leaf and collapses its split", () => {
    let tree: Pane = leaf({ id: "a" });
    tree = splitLeaf(tree, "a", "horizontal").tree; // [a, b]
    const bId = leafIds(tree)[1];
    tree = splitLeaf(tree, bId, "vertical").tree; // a | (b / c)
    const cId = leafIds(tree)[2];
    const closed = closeLeaf(tree, cId)!;
    expect(leafIds(closed)).toEqual(["a", bId]); // c gone, b promoted
  });
});

describe("leafIds / leafNodes", () => {
  it("reads all leaves left-to-right", () => {
    let tree: Pane = leaf({ id: "a" });
    tree = splitLeaf(tree, "a", "horizontal").tree;
    const bId = leafIds(tree)[1];
    tree = splitLeaf(tree, bId, "vertical").tree;
    expect(leafIds(tree).length).toBe(3);
    expect(leafNodes(tree).map((l) => l.id)).toEqual(leafIds(tree));
  });
});

describe("toggleCollapsed", () => {
  it("flips only the targeted leaf", () => {
    const { tree } = splitLeaf(leaf({ id: "a" }), "a", "horizontal");
    const bId = leafIds(tree)[1];
    const t2 = toggleCollapsed(tree, bId);
    const nodes = leafNodes(t2);
    expect(nodes.find((l) => l.id === "a")?.collapsed).toBeFalsy();
    expect(nodes.find((l) => l.id === bId)?.collapsed).toBe(true);
    // Idempotent flip back.
    expect(leafNodes(toggleCollapsed(t2, bId)).find((l) => l.id === bId)?.collapsed).toBe(false);
  });
});

describe("stripCommands", () => {
  it("removes one-shot startup commands everywhere but keeps cwd/collapsed/worktree/id", () => {
    let tree: Pane = leaf({ id: "a", cwd: "/r", command: "claude", collapsed: true, worktree: true });
    tree = splitLeaf(tree, "a", "horizontal", { id: "b", cwd: "/s", command: "codex" }).tree;
    const stripped = stripCommands(tree);
    for (const l of leafNodes(stripped)) {
      expect(l.command).toBeUndefined();
    }
    const a = leafNodes(stripped).find((l) => l.id === "a")!;
    expect(a).toMatchObject({ cwd: "/r", collapsed: true, worktree: true });
  });

  it("strips per-tab commands too (a docked agent tab must not relaunch on restore)", () => {
    const t = addLeafTab(leaf({ id: "a", cwd: "/r" }), "a", {
      id: "agent-1",
      cwd: "/wt",
      command: "claude -p 'task'",
      agent: true,
    }).tree;
    const tabs = leafTabs(leafNodes(stripCommands(t))[0]);
    expect(tabs.find((x) => x.id === "agent-1")).toMatchObject({ cwd: "/wt", agent: true });
    for (const x of tabs) expect(x.command).toBeUndefined();
  });
});

describe("terminal tabs", () => {
  it("materializes the implicit first tab from the leaf itself", () => {
    const l = leaf({ id: "a", cwd: "/r", command: "htop" });
    expect(leafTabs(l)).toEqual([{ id: "a", cwd: "/r", command: "htop" }]);
    expect(activeTabOf(l)).toBe("a");
  });

  it("addLeafTab appends, honors a forced id, and activates the new tab", () => {
    const { tree, newId } = addLeafTab(leaf({ id: "a" }), "a", { id: "agent-9", agent: true });
    expect(newId).toBe("agent-9");
    const l = leafNodes(tree)[0];
    expect(leafTabs(l).map((t) => t.id)).toEqual(["a", "agent-9"]);
    expect(activeTabOf(l)).toBe("agent-9");
  });

  it("closeLeafTab activates the left neighbor and never removes the last tab", () => {
    let tree: Pane = leaf({ id: "a" });
    tree = addLeafTab(tree, "a", { id: "t2" }).tree;
    tree = addLeafTab(tree, "a", { id: "t3" }).tree;
    tree = closeLeafTab(tree, "a", "t3");
    let l = leafNodes(tree)[0];
    expect(leafTabs(l).map((t) => t.id)).toEqual(["a", "t2"]);
    expect(activeTabOf(l)).toBe("t2");
    tree = closeLeafTab(tree, "a", "t2");
    tree = closeLeafTab(tree, "a", "a"); // last tab: no-op, caller closes the pane
    l = leafNodes(tree)[0];
    expect(leafTabs(l).map((t) => t.id)).toEqual(["a"]);
  });

  it("setLeafTab switches only to known tabs", () => {
    let tree: Pane = addLeafTab(leaf({ id: "a" }), "a", { id: "t2" }).tree;
    tree = setLeafTab(tree, "a", "a");
    expect(activeTabOf(leafNodes(tree)[0])).toBe("a");
    tree = setLeafTab(tree, "a", "nope");
    expect(activeTabOf(leafNodes(tree)[0])).toBe("a");
  });
});

describe("setTabCwd", () => {
  it("moves a single-tab pane by moving the leaf", () => {
    const leaf = newLeaf({ id: "p1", cwd: "/repo" });
    const t = setTabCwd(leaf, "p1", "p1", "/wt/feat") as Leaf;
    expect(t.cwd).toBe("/wt/feat");
  });

  it("moves only the chosen tab, and the leaf when it is the first tab", () => {
    let tree = newLeaf({ id: "p1", cwd: "/repo" });
    tree = addLeafTab(tree, "p1", { id: "t2" }).tree;
    const second = setTabCwd(tree, "p1", "t2", "/wt/b") as Leaf;
    expect(second.cwd).toBe("/repo");
    expect(leafTabs(second).find((x) => x.id === "t2")?.cwd).toBe("/wt/b");
    const first = setTabCwd(tree, "p1", "p1", "/wt/a") as Leaf;
    expect(first.cwd).toBe("/wt/a");
    expect(leafTabs(first)[0].cwd).toBe("/wt/a");
  });
});

