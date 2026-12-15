import { useCallback, useEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import {
  ResizablePanelGroup,
  ResizablePanel,
  ResizableHandle,
} from "@/components/ui/resizable";
import { paneStatus, subscribePaneStatus, TerminalPane, type PaneState } from "@/components/TerminalPane";
import { Icon, Icons } from "@/components/icons";
import { activeTabOf, leafTabs, type Leaf, type Pane, type TermTab } from "@/lib/paneTree";
import { useGitBranch } from "@/lib/gitBranch";
import { gitBranches, type Branch } from "@/lib/git";
import { cn } from "@/lib/utils";
import { useOverlayRef } from "@/lib/overlay";
import { windowFocused, onWindowFocus } from "@/lib/windowFocus";
import { AgentBar, type Restart } from "@/components/AgentBar";
import { AgentLogo } from "@/components/AgentLogo";
import { OPEN_START_MENU, StartMenu } from "@/components/StartMenu";
import type { AgentRunDto } from "@/lib/agentRuns";
import { agentLabel } from "@/lib/codingAgents";
import { usePaneAgents, type PaneAgent } from "@/lib/paneAgents";
import type { Setup } from "@/lib/starts";

// How a collapsed pane is laid out, decided by the orientation of its parent
// split: a stacked split collapses a child into a short horizontal "row"; a
// side-by-side split collapses it into a narrow vertical "column".
type Orientation = "row" | "column";

// The fixed extent of a collapsed pane (header height for a row, header width
// for a column). 28px ≈ Tailwind's h-7 / w-7.
const STRIP = "28px";

// Each pane-chrome action carries its own bright, distinct color on the glyph
// itself (no filled background). A drop-shadow keeps it legible over terminal
// text. Colors: collapse/expand = amber, close = red.
type Tone = "collapse" | "close";
const TONE: Record<Tone, string> = {
  collapse: "text-warning hover:text-warning",
  close: "text-destructive hover:text-destructive",
};

// A small chrome button (collapse / expand / close). Shared by the header and
// the floating cluster.
function ChromeButton({
  icon,
  title,
  tone,
  onClick,
}: {
  icon: typeof Icons.close;
  title: string;
  tone: Tone;
  onClick: () => void;
}) {
  return (
    <button
      // Stop the mousedown from bubbling to the pane (focus) / header (expand)
      // so the button does exactly one thing.
      onMouseDown={(e) => e.stopPropagation()}
      onClick={(e) => {
        e.stopPropagation();
        onClick();
      }}
      title={title}
      className={cn(
        "flex h-[16px] w-[16px] items-center justify-center rounded transition [filter:drop-shadow(0_1px_1px_rgba(0,0,0,0.7))] hover:bg-white/10",
        TONE[tone]
      )}
    >
      <Icon icon={icon} size={13} strokeWidth={2.2} />
    </button>
  );
}

// Close needs intent (EXPERIMENT): the first click arms the button (solid red)
// and the second click within the window actually closes. Arming decays so a
// stray click can't leave a live trap behind.
function ArmedCloseButton({ title, onConfirm }: { title: string; onConfirm: () => void }) {
  const [armed, setArmed] = useState(false);
  useEffect(() => {
    if (!armed) return;
    const t = window.setTimeout(() => setArmed(false), 2500);
    return () => window.clearTimeout(t);
  }, [armed]);
  return (
    <button
      onMouseDown={(e) => e.stopPropagation()}
      onClick={(e) => {
        e.stopPropagation();
        if (armed) onConfirm();
        else setArmed(true);
      }}
      title={armed ? "Click again to close" : `${title} (click twice)`}
      className={cn(
        "flex h-[16px] w-[16px] items-center justify-center rounded transition-colors [filter:drop-shadow(0_1px_1px_rgba(0,0,0,0.7))]",
        armed
          ? "animate-pulse bg-destructive text-white"
          : "text-destructive hover:bg-white/10 hover:text-destructive"
      )}
    >
      <Icon icon={Icons.close} size={13} strokeWidth={2.2} />
    </button>
  );
}

// Repaint driver for chrome that renders live pane status: subscription for
// title/bell changes plus a slow poll for the busy->done timeout.
function useStatusTick() {
  const [, tick] = useState(0);
  useEffect(() => {
    const iv = window.setInterval(() => {
      if (windowFocused()) tick((n) => n + 1);
    }, 1500);
    const unFocus = onWindowFocus(() => tick((n) => n + 1));
    const un = subscribePaneStatus(() => tick((n) => n + 1));
    return () => {
      window.clearInterval(iv);
      unFocus();
      un();
    };
  }, []);
}

// Pill colors per pane state: waiting = the program asked for input (bell),
// busy = output flowing, done = quiet.
const STATE_PILL: Record<PaneState, { text: string; cls: string; dot: string }> = {
  waiting: { text: "waiting", cls: "bg-warning/15 text-warning animate-pulse", dot: "bg-warning animate-pulse" },
  busy: { text: "running", cls: "bg-primary/15 text-primary", dot: "bg-primary" },
  done: { text: "done", cls: "bg-success/15 text-success", dot: "bg-success" },
};

/** The same, in the words of someone with an agent at work. */
const AGENT_STATE: Record<PaneState, { text: string; dot: string }> = {
  waiting: { text: "Needs you", dot: "bg-warning" },
  busy: { text: "Working", dot: "bg-primary" },
  done: { text: "Ready", dot: "bg-muted-foreground/50" },
};

/** One dot for the terminals of a project: an agent there needs you, or works. */
export function AgentsDot({ ids }: { ids: string[] }) {
  useStatusTick();
  const agents = usePaneAgents();
  const states = ids.filter((id) => agents[id] || /^agent-\d+$/.test(id)).map((id) => paneStatus(id).state);
  const at = states.includes("waiting") ? "waiting" : states.includes("busy") ? "busy" : null;
  if (!at) return null;
  return <span title={at === "waiting" ? "An agent here needs you" : "An agent is working here"} className={cn("h-1.5 w-1.5 shrink-0 rounded-full", AGENT_STATE[at].dot)} />;
}

// The bar shown while a pane is collapsed: what the session is doing (its OSC
// title, falling back to the pane name), a tiny status pill next to the close
// button, and an expand affordance. Clicking anywhere else expands the pane.
function CollapsedHeader({
  id,
  orientation,
  label,
  focused,
  onExpand,
  onClose,
}: {
  id: string;
  orientation: Orientation;
  label: string;
  focused: boolean;
  onExpand: () => void;
  onClose: () => void;
}) {
  const column = orientation === "column";
  useStatusTick();
  const status = paneStatus(id);
  const shown = status.title.trim() || label;
  const pill = STATE_PILL[status.state];
  return (
    <div
      onClick={onExpand}
      title={`Expand ${label}${status.title ? `: ${status.title}` : ""}`}
      className={cn(
        "flex h-full w-full cursor-pointer select-none items-center gap-1.5 overflow-hidden text-xs transition-colors",
        column ? "flex-col py-1.5" : "flex-row px-2",
        focused
          ? "bg-accent/60 text-foreground"
          : "bg-muted/40 text-muted-foreground hover:bg-accent/40"
      )}
    >
      {/* Chevron points "out" toward where the pane will grow: down for a row, right for a column. */}
      <span className="flex shrink-0" style={{ transform: `rotate(${column ? 0 : 90}deg)` }}>
        <Icon icon={Icons.chevron} size={12} />
      </span>
      <span
        className="min-h-0 min-w-0 flex-1 truncate font-medium"
        style={column ? { writingMode: "vertical-rl", textOrientation: "mixed" } : undefined}
      >
        {shown}
      </span>
      {column ? (
        <span className={cn("h-1.5 w-1.5 shrink-0 rounded-full", pill.dot)} title={pill.text} />
      ) : (
        <span className={cn("shrink-0 rounded-full px-1.5 py-px text-[9px] font-medium leading-3", pill.cls)}>
          {pill.text}
        </span>
      )}
      <ArmedCloseButton title="Close pane" onConfirm={onClose} />
    </div>
  );
}

// One terminal tab pill. Title priority: an agent tab shows its agent's name;
// a plain tab whose cwd is a git repo shows its BRANCH (worktree checkouts
// included — their codename branch is the tree's name); otherwise the
// session's OSC/status title, then the pane label / tab number.
function TermTabPill({
  tab,
  agent,
  index,
  active,
  paneLabel,
  paneCwd,
  getLabel,
  closable,
  onSelect,
  onClose,
}: {
  tab: TermTab;
  /** The coding agent running in it, if any. */
  agent?: PaneAgent;
  index: number;
  active: boolean;
  paneLabel: string;
  paneCwd?: string;
  getLabel: (id: string) => string;
  closable: boolean;
  onSelect: () => void;
  onClose: () => void;
}) {
  const status = paneStatus(tab.id);
  const branch = useGitBranch(tab.cwd ?? paneCwd);
  const [menuAt, setMenuAt] = useState<DOMRect | null>(null);
  // Namespaced branches (even/gentle-marsh — the worktree pattern) display
  // their last segment; the tooltip keeps the full ref.
  const gitName =
    branch && branch !== "HEAD" ? (branch.split("/").pop() ?? branch) : "";
  // Agent tabs prefer their worktree's name too (tab.cwd is the worktree, so
  // gitName is its codename branch); the agent identity backs it up in the
  // title order and rides along in the tooltip.
  const title = agent && !tab.agent
    ? // What the agent says it is doing; some put a mark in front of it.
      status.title.replace(/^[^\p{L}\p{N}/~]+/u, "").trim() || agentLabel(agent.agent)
    : tab.agent
    ? gitName || getLabel(tab.id) || status.title.trim() || `Tab ${index + 1}`
    : gitName || status.title.trim() || (index === 0 ? paneLabel : `Tab ${index + 1}`);
  const tooltip = agent && !tab.agent ? (gitName ? `${title} (${branch})` : title) : gitName
    ? tab.agent && getLabel(tab.id)
      ? `${branch} · ${getLabel(tab.id)}`
      : branch
    : title;
  return (
    <div
      data-term-tab={tab.id}
      data-slot="pane-tab"
      data-active={active ? "true" : undefined}
      onMouseDown={(e) => {
        if (e.button === 0) onSelect();
      }}
      title={tooltip}
      className={cn(
        "group/tab flex h-6 w-32 shrink-0 items-center gap-1.5 rounded-t px-2 text-[11px] transition-colors",
        active ? "bg-background text-foreground" : "text-muted-foreground hover:bg-background/40"
      )}
    >
      {agent ? (
        <AgentLogo id={agent.agent} size={12} className="shrink-0" />
      ) : tab.agent ? (
        <Icon
          icon={Icons.agents}
          size={11}
          className={cn("shrink-0", STATE_PILL[status.state].dot.includes("warning") ? "text-warning" : "text-primary")}
        />
      ) : (
        <span className={cn("h-1.5 w-1.5 shrink-0 rounded-full", STATE_PILL[status.state].dot)} />
      )}
      <span className="min-w-0 flex-1 truncate">{title}</span>
      {gitName && !tab.agent && (
        <button
          onMouseDown={(e) => e.stopPropagation()}
          onClick={(e) => {
            e.stopPropagation();
            setMenuAt((m) => (m ? null : (e.currentTarget as HTMLElement).getBoundingClientRect()));
          }}
          title="Switch this terminal's branch"
          className={cn(
            "shrink-0 rounded p-0.5 hover:bg-accent",
            menuAt ? "opacity-100" : "opacity-0 group-hover/tab:opacity-100"
          )}
        >
          <Icon icon={Icons.chevronDown} size={10} />
        </button>
      )}
      {menuAt && (tab.cwd ?? paneCwd) && (
        <BranchMenu
          tabId={tab.id}
          cwd={(tab.cwd ?? paneCwd)!}
          current={branch ?? ""}
          anchor={menuAt}
          onClose={() => setMenuAt(null)}
        />
      )}
      {closable && (
        <button
          onMouseDown={(e) => e.stopPropagation()}
          onClick={(e) => {
            e.stopPropagation();
            onClose();
          }}
          title="Close tab"
          className="shrink-0 rounded p-0.5 opacity-0 hover:bg-accent group-hover/tab:opacity-100"
        >
          <Icon icon={Icons.close} size={10} />
        </button>
      )}
    </div>
  );
}

// Branch switcher for ONE terminal tab. Picking a branch never runs a checkout
// in a folder other panes share: App moves this tab to the working tree that
// has the branch (see switchTabBranch), so every other terminal keeps its own.
function BranchMenu({
  tabId,
  cwd,
  current,
  anchor,
  onClose,
}: {
  tabId: string;
  cwd: string;
  current: string;
  anchor: DOMRect;
  onClose: () => void;
}) {
  const [branches, setBranches] = useState<Branch[] | null>(null);
  const [query, setQuery] = useState("");
  const boxRef = useRef<HTMLDivElement | null>(null);
  // The browser is a native layer above the DOM, so a menu dropped over it
  // painted underneath. Registering as an overlay hides (or freezes) the
  // browser wherever the menu covers it, like every other menu.
  const overlayRef = useOverlayRef();
  const setBox = useCallback(
    (el: HTMLDivElement | null) => {
      boxRef.current = el;
      overlayRef(el);
    },
    [overlayRef]
  );
  useEffect(() => {
    void gitBranches(cwd)
      .then(setBranches)
      .catch(() => setBranches([]));
  }, [cwd]);
  useEffect(() => {
    const close = (e: MouseEvent) => {
      if (!boxRef.current?.contains(e.target as Node)) onClose();
    };
    window.addEventListener("mousedown", close);
    return () => window.removeEventListener("mousedown", close);
  }, [onClose]);
  const pick = (branch: string, create = false) => {
    window.dispatchEvent(new CustomEvent("even:tab-branch", { detail: { tabId, branch, create } }));
    onClose();
  };
  const q = query.trim();
  const shown = (branches ?? []).filter((b) => !q || b.name.toLowerCase().includes(q.toLowerCase()));
  const exists = (branches ?? []).some((b) => b.name === q);
  // Portaled to <body>: inside the tab strip, an ancestor's stacking context
  // kept the menu under the terminal below it no matter its z-index.
  return createPortal(
    <div
      ref={setBox}
      onMouseDown={(e) => e.stopPropagation()}
      // Fixed, so the tab strip's overflow cannot clip it.
      style={{ position: "fixed", left: anchor.left, top: anchor.bottom + 4, zIndex: 60 }}
      className="w-64 rounded-md border border-border bg-popover py-1 text-[11px] shadow-xl"
    >
      <input
        autoFocus
        value={query}
        onChange={(e) => setQuery(e.target.value)}
        onKeyDown={(e) => {
          if (e.key === "Escape") onClose();
          if (e.key === "Enter" && q) pick(q, !exists);
        }}
        placeholder="Find or create a branch"
        className="mx-2 mb-1 w-[calc(100%-1rem)] rounded border border-border bg-background px-2 py-1 font-mono text-[11px] outline-none"
      />
      <div className="max-h-56 overflow-y-auto overscroll-contain">
        {branches === null ? (
          <div className="px-2 py-1 text-muted-foreground">Loading…</div>
        ) : (
          shown.map((b) => (
            <button
              key={b.name}
              disabled={b.name === current}
              onClick={() => pick(b.name)}
              className={cn(
                "flex w-full items-center gap-1.5 px-2 py-1 text-left font-mono hover:bg-accent disabled:hover:bg-transparent",
                b.name === current ? "text-foreground" : "text-foreground/75"
              )}
            >
              <Icon icon={Icons.check} size={11} className={cn("shrink-0", b.name === current ? "text-primary" : "opacity-0")} />
              <span className="truncate">{b.name}</span>
            </button>
          ))
        )}
        {q && !exists && (
          <button
            onClick={() => pick(q, true)}
            className="flex w-full items-center gap-1.5 px-2 py-1 text-left hover:bg-accent"
          >
            <Icon icon={Icons.threadNew} size={11} className="shrink-0 text-primary" />
            <span className="truncate">
              Create <span className="font-mono">{q}</span> from this terminal&apos;s branch
            </span>
          </button>
        )}
      </div>
    </div>,
    document.body
  );
}

// The always-on pane header (EXPERIMENT): browser-style terminal tabs on the
// left (each tab is its own PTY session inside this pane; splits are unchanged),
// pane chrome (collapse + armed close) on the right. Clicks fall through to the
// PaneSlot's onMouseDown, so touching the bar also focuses the pane.
function TermBar({
  leaf,
  label,
  multi,
  getLabel,
  agents,
  menuOpen,
  onSelectTab,
  onMenu,
  onCloseTab,
  onToggleCollapse,
  onClose,
}: {
  leaf: Leaf;
  label: string;
  multi: boolean;
  getLabel: (id: string) => string;
  agents: Record<string, PaneAgent>;
  menuOpen: boolean;
  onSelectTab: (tabId: string) => void;
  onMenu: (anchor: DOMRect) => void;
  onCloseTab: (tabId: string) => void;
  onToggleCollapse: () => void;
  onClose: () => void;
}) {
  useStatusTick();
  const tabs = leafTabs(leaf);
  const active = activeTabOf(leaf);
  const state = agents[active] ? AGENT_STATE[paneStatus(active).state] : null;
  return (
    <div className="flex h-7 shrink-0 items-end gap-1 border-b border-border bg-sidebar/60 pl-1.5 pr-2">
      <div className="flex h-full min-w-0 flex-1 items-end gap-1 overflow-x-auto" style={{ scrollbarWidth: "none" }}>
        {tabs.map((tab, i) => (
          <TermTabPill
            key={tab.id}
            tab={tab}
            agent={agents[tab.id]}
            index={i}
            active={tab.id === active}
            paneLabel={label}
            paneCwd={leaf.cwd}
            getLabel={getLabel}
            closable={tabs.length > 1}
            onSelect={() => onSelectTab(tab.id)}
            onClose={() => onCloseTab(tab.id)}
          />
        ))}
        <button
          onMouseDown={(e) => e.stopPropagation()}
          onClick={(e) => {
            e.stopPropagation();
            onMenu(e.currentTarget.getBoundingClientRect());
          }}
          title="New terminal or coding agent"
          aria-label="New terminal or coding agent"
          aria-haspopup="menu"
          aria-expanded={menuOpen}
          data-even-ui="new-terminal"
          data-tour="new-terminal"
          className="mb-0.5 flex h-5 w-5 shrink-0 items-center justify-center rounded text-muted-foreground hover:bg-background hover:text-foreground aria-expanded:bg-background aria-expanded:text-foreground"
        >
          <Icon icon={Icons.fontPlus} size={12} />
        </button>
      </div>
      <div className="mb-1 flex shrink-0 items-center gap-1">
        {state && (
          <span className="flex items-center gap-1.5 whitespace-nowrap pr-1 text-[11px] text-foreground">
            <i className={cn("h-1.5 w-1.5 rounded-full", state.dot)} />
            {state.text}
          </span>
        )}
        {multi && (
          <ChromeButton
            icon={Icons.minimize}
            title="Minimize pane"
            tone="collapse"
            onClick={onToggleCollapse}
          />
        )}
        <ArmedCloseButton title="Close pane" onConfirm={onClose} />
      </div>
    </div>
  );
}

function PaneSlot({
  leaf,
  focused,
  multi,
  orientation,
  label,
  getLabel,
  agents,
  helperOf,
  menuOpen,
  onFocus,
  onClose,
  onToggleCollapse,
  onSelectTab,
  onMenu,
  onCloseTab,
  onRestart,
  onReview,
}: {
  leaf: Leaf;
  focused: boolean;
  multi: boolean;
  orientation: Orientation;
  label: string;
  getLabel: (id: string) => string;
  agents: Record<string, PaneAgent>;
  helperOf: (id: string) => AgentRunDto | undefined;
  menuOpen: boolean;
  onFocus: () => void;
  onClose: () => void;
  onToggleCollapse: () => void;
  onSelectTab: (tabId: string) => void;
  onMenu: (anchor: DOMRect) => void;
  onCloseTab: (tabId: string) => void;
  onRestart: (tabId: string, r: Restart) => void;
  onReview: (folder: string) => void;
}) {
  const { id, cwd, collapsed } = leaf;
  const tabs = leafTabs(leaf);
  const active = activeTabOf(leaf);
  return (
    <div
      data-pane-id={id}
      onMouseDown={onFocus}
      className={cn(
        "relative flex h-full w-full flex-col bg-background transition-[filter] duration-200",
        // WezTerm-style: active pane full brightness, inactive panes slightly
        // dimmed. Collapsed panes are headers, not terminals — never dim them.
        multi && !focused && !collapsed && "brightness-[0.86] saturate-[0.95]"
      )}
    >
      {collapsed ? (
        <CollapsedHeader
          id={active}
          orientation={orientation}
          label={label}
          focused={focused}
          onExpand={onToggleCollapse}
          onClose={onClose}
        />
      ) : (
        <TermBar
          leaf={leaf}
          label={label}
          multi={multi}
          getLabel={getLabel}
          agents={agents}
          menuOpen={menuOpen}
          onSelectTab={onSelectTab}
          onMenu={onMenu}
          onCloseTab={onCloseTab}
          onToggleCollapse={onToggleCollapse}
          onClose={onClose}
        />
      )}
      {!collapsed && agents[active] && (
        <AgentBar key={active} id={active} agent={agents[active]} helper={helperOf(active)} onRestart={(r) => onRestart(active, r)} onReview={onReview} />
      )}
      {/* Every tab's terminal stays mounted (hidden when inactive or collapsed)
          so its PTY stays connected and its output keeps buffering; switching
          tabs or expanding just reveals it — no reattach, no replay. A tab may
          carry its own cwd/command (a docked worktree agent); plain tabs
          inherit the pane's cwd. */}
      {tabs.map((tab) => (
        <div key={tab.id} className={cn(collapsed || tab.id !== active ? "hidden" : "min-h-0 flex-1")}>
          <TerminalPane id={tab.id} cwd={tab.cwd ?? cwd} command={tab.command} />
        </div>
      ))}
    </div>
  );
}

export function PaneArea({
  tree,
  focusedId,
  multi,
  getLabel,
  project,
  helperOf,
  onStart,
  onTask,
  onRestart,
  onReview,
  onFocus,
  onClose,
  onToggleCollapse,
  onSelectTab,
  onAddTab,
  onCloseTab,
}: {
  tree: Pane;
  focusedId: string;
  multi: boolean;
  getLabel: (id: string) => string;
  /** The folder these terminals belong to: options are remembered for it. */
  project?: string;
  /** The helper Even started in this terminal, if it did. */
  helperOf: (id: string) => AgentRunDto | undefined;
  onStart: (id: string, s: Setup) => void;
  onTask: (agent: string, task: string) => void;
  onRestart: (id: string, tabId: string, r: Restart) => void;
  onReview: (folder: string) => void;
  onFocus: (id: string) => void;
  onClose: (id: string) => void;
  onToggleCollapse: (id: string) => void;
  onSelectTab: (id: string, tabId: string) => void;
  onAddTab: (id: string) => void;
  onCloseTab: (id: string, tabId: string) => void;
}) {
  const agents = usePaneAgents();
  const [menu, setMenu] = useState<{ pane: string; anchor: DOMRect; task?: string } | null>(null);
  const closeMenu = useCallback(() => setMenu(null), []);
  // Opened from elsewhere (a key, the command list, the assistant): at the +
  // of the terminal in use.
  useEffect(() => {
    const open = (e: Event) => {
      const plus = (id: string) => document.querySelector(`[data-pane-id="${id}"] [data-even-ui="new-terminal"]`);
      const at = plus(focusedId) ?? document.getElementById("terminal-area");
      if (!at) return;
      const r = at.getBoundingClientRect();
      const anchor = at.id === "terminal-area" ? new DOMRect(r.left + 8, r.top, 0, 28) : r;
      setMenu({ pane: focusedId, anchor, task: (e as CustomEvent<{ task?: string }>).detail?.task });
    };
    window.addEventListener(OPEN_START_MENU, open);
    return () => window.removeEventListener(OPEN_START_MENU, open);
  }, [focusedId]);

  function renderLeaf(node: Extract<Pane, { kind: "leaf" }>, orientation: Orientation) {
    return (
      <PaneSlot
        key={node.id}
        leaf={node}
        focused={node.id === focusedId}
        multi={multi}
        orientation={orientation}
        label={getLabel(node.id)}
        getLabel={getLabel}
        agents={agents}
        helperOf={helperOf}
        menuOpen={menu?.pane === node.id}
        onMenu={(anchor) => setMenu((m) => (m ? null : { pane: node.id, anchor }))}
        onRestart={(tabId, r) => onRestart(node.id, tabId, r)}
        onReview={onReview}
        onFocus={() => onFocus(node.id)}
        onClose={() => onClose(node.id)}
        onToggleCollapse={() => onToggleCollapse(node.id)}
        onSelectTab={(tabId) => onSelectTab(node.id, tabId)}
        onCloseTab={(tabId) => onCloseTab(node.id, tabId)}
      />
    );
  }

  // `orientation` is how THIS node should render if it is a collapsed leaf (set
  // by its parent split). Splits decide their own children's orientation.
  function render(node: Pane, orientation: Orientation): React.ReactNode {
    if (node.kind === "leaf") return renderLeaf(node, orientation);

    const [a, b] = node.children;
    const aCollapsed = a.kind === "leaf" && !!a.collapsed;
    const bCollapsed = b.kind === "leaf" && !!b.collapsed;
    // Children of a stacked (vertical) split collapse to rows; children of a
    // side-by-side (horizontal) split collapse to columns.
    const childOrientation: Orientation = node.dir === "vertical" ? "row" : "column";

    // Neither child collapsed → the normal resizable split.
    if (!aCollapsed && !bCollapsed) {
      return (
        <ResizablePanelGroup key={node.id} direction={node.dir} className="h-full w-full">
          <ResizablePanel id={a.id} order={1} minSize={12}>
            {render(a, childOrientation)}
          </ResizablePanel>
          <ResizableHandle />
          <ResizablePanel id={b.id} order={2} minSize={12}>
            {render(b, childOrientation)}
          </ResizablePanel>
        </ResizablePanelGroup>
      );
    }

    // At least one child collapsed → a plain flex layout: collapsed children are
    // pinned to the header strip, the rest flexes to fill. No resize handle
    // (there's nothing to drag against a fixed strip). The terminals inside are
    // re-parented, not remounted, so they keep running across the switch.
    const fixed = node.dir === "vertical" ? { height: STRIP } : { width: STRIP };
    const wrap = (child: Pane, isCollapsed: boolean) => (
      <div
        key={child.id}
        className={isCollapsed ? "shrink-0 overflow-hidden" : "min-h-0 min-w-0 flex-1"}
        style={isCollapsed ? fixed : undefined}
      >
        {render(child, childOrientation)}
      </div>
    );
    return (
      <div
        key={node.id}
        className={cn("flex h-full w-full", node.dir === "vertical" ? "flex-col" : "flex-row")}
      >
        {wrap(a, aCollapsed)}
        {wrap(b, bCollapsed)}
      </div>
    );
  }

  return (
    <div id="terminal-area" data-tour="terminal" className="h-full w-full">
      {render(tree, "row")}
      {menu && (
        <StartMenu
          anchor={menu.anchor}
          project={project}
          task={menu.task}
          onTerminal={() => onAddTab(menu.pane)}
          onStart={(s) => onStart(menu.pane, s)}
          onTask={onTask}
          onClose={closeMenu}
        />
      )}
    </div>
  );
}
