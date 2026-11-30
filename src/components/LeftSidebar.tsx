import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Icon, Icons } from "@/components/icons";
import { Button } from "@/components/ui/button";
import { CollapsibleSection } from "@/components/CollapsibleSection";
import { TodoList } from "@/components/TodoList";
import { FileTree } from "@/components/FileTree";
import { Finder } from "@/components/Finder";
import { ManageSections } from "@/components/ManageSections";
import { IntegrationsSection } from "@/components/IntegrationsSection";
import { ConnectSection } from "@/components/ConnectSection";
import { ConnectKeyDialog } from "@/components/ConnectKeyDialog";
import { EvenAgentsSection } from "@/components/EvenAgentsSection";
import { DockerSection } from "@/components/DockerSection";
import { LlmsSection } from "@/components/LlmsSection";
import { ComputersSection } from "@/components/ComputersSection";
import { AgentCiBadge } from "@/integrations/github/AgentCiBadge";
import type { SkillEntry, useAgentItems } from "@/lib/agents";
import { displayStatus, type AgentRunDto } from "@/lib/agentRuns";
import { GitPanel } from "@/components/GitPanel";
import { Favicon } from "@/components/Favicon";
import { usePins } from "@/lib/pins";
import { ContextMenu, type ContextMenuItem } from "@/components/ContextMenu";
import { FolderColorPopover } from "@/components/FolderColorPopover";
import { pushOverlay, type OverlayHandle } from "@/lib/overlay";
import { cn } from "@/lib/utils";
import { basename } from "@/lib/paths";
import { api, type SessionDto } from "@/lib/api";
import type { AppItem } from "@/lib/apps";
import type { Dir } from "@/lib/paneTree";
import { windowFocused, onWindowFocus } from "@/lib/windowFocus";

function ago(ms: number): string {
  if (!ms) return "";
  const s = Math.floor((Date.now() - ms) / 1000);
  if (s < 60) return "now";
  const m = Math.floor(s / 60);
  if (m < 60) return `${m}m`;
  const h = Math.floor(m / 60);
  if (h < 24) return `${h}h`;
  return `${Math.floor(h / 24)}d`;
}

function Row({ label, value, mono }: { label: string; value: string; mono?: boolean }) {
  return (
    <div className="flex gap-2 text-[11px]">
      <span className="w-12 shrink-0 text-muted-foreground">{label}</span>
      <span className={cn("truncate text-foreground/85", mono && "font-mono text-[10px]")}>
        {value}
      </span>
    </div>
  );
}

function SessionDetail({ s }: { s: SessionDto }) {
  return (
    <div className="space-y-2">
      <p className="text-sm font-medium leading-snug text-foreground">{s.title}</p>
      <div className="flex flex-wrap items-center gap-x-2.5 gap-y-1 text-[11px] text-muted-foreground">
        <span className="bg-muted px-1.5 py-0.5 uppercase tracking-wide text-foreground/80">
          {s.source}
        </span>
        <span>{ago(s.last_active)} ago</span>
        <span>{s.msg_count} msg</span>
        {s.bypass && <span className="font-medium text-destructive">bypass</span>}
      </div>
      <div className="space-y-1">
        {s.model && <Row label="model" value={s.model} />}
        {s.git_branch && <Row label="branch" value={s.git_branch} />}
        <Row label="dir" value={s.cwd} mono />
        <Row label="id" value={s.id} mono />
      </div>
      {s.first_prompt && (
        <p className="line-clamp-5 border-t border-border/60 pt-2 text-xs leading-relaxed text-foreground/70">
          {s.first_prompt}
        </p>
      )}
    </div>
  );
}

type Hover = { s: SessionDto; top: number; left: number };

export function LeftSidebar({
  selected,
  onSelect,
  openFile,
  onOpenFile,
  onResume,
  apps,
  activeAppId,
  onOpenApp,
  onOpenAddApp,
  onRemoveApp,
  manage,
  onOpenSkillDoc,
  onAddMcp,
  onAddSkill,
  agentRuns,
  onLaunchAgent,
  onStopAgent,
  onTailAgent,
  onReviewAgent,
  onResumeAgent,
  onDiscardAgent,
  onReplayAgent,
  onOpenAgentChat,
}: {
  selected: string | undefined;
  onSelect: (path: string | undefined) => void;
  openFile?: string;
  onOpenFile: (path: string) => void;
  onResume: (id: string, dir: Dir) => void;
  apps: AppItem[];
  activeAppId?: string;
  onOpenApp: (id: string) => void;
  onOpenAddApp: () => void;
  onRemoveApp: (id: string) => void;
  manage: ReturnType<typeof useAgentItems>;
  onOpenSkillDoc: (s: SkillEntry) => void;
  onAddMcp: () => void;
  onAddSkill: () => void;
  agentRuns: AgentRunDto[];
  onLaunchAgent: () => void;
  onStopAgent: (runId: string) => void;
  onTailAgent: (paneId: string) => void;
  onReviewAgent: (worktree: string) => void;
  onResumeAgent: (runId: string) => void;
  onDiscardAgent: (runId: string) => void;
  onReplayAgent: (run: AgentRunDto) => void;
  onOpenAgentChat: (installId: string) => void;
}) {
  const { pins, pin, unpin, reorder, setColor } = usePins();
  const [sessions, setSessions] = useState<SessionDto[]>([]);
  const [finderOpen, setFinderOpen] = useState(false);
  // Drag-to-reorder state for the Pinned list, plus a shared right-click menu.
  // Reorder is driven by POINTER events (not HTML5 drag-and-drop), because the
  // macOS WKWebView this app runs in doesn't reliably fire `drop` — the row would
  // appear to move during the drag but never land. `overPin` is the insert-BEFORE
  // index (0..pins.length).
  const [dragPin, setDragPin] = useState<number | null>(null);
  const [overPin, setOverPin] = useState<number | null>(null);
  const pinRowsRef = useRef<(HTMLDivElement | null)[]>([]);
  const overPinRef = useRef<number | null>(null);
  // A real reorder only begins after the pointer moves past a threshold, so a
  // plain click still selects. `suppressClick` swallows the click that fires
  // right after a drag ends.
  const dragRef = useRef<{ index: number; startY: number; moved: boolean } | null>(null);
  const suppressPinClickRef = useRef(false);

  // Folder-color picker: a centered in-app popover (the old hidden native input
  // anchored its OS panel off-screen when the sidebar sat at the far-left edge).
  const [colorTarget, setColorTarget] = useState<{ path: string; name: string; color?: string } | null>(null);

  const onPinPointerDown = (index: number, e: React.PointerEvent) => {
    if (e.button !== 0) return;
    const count = pins.length;
    dragRef.current = { index, startY: e.clientY, moved: false };
    // Insert-before index for a pointer Y: the first row whose top half we're above.
    const indexAt = (y: number) => {
      for (let i = 0; i < count; i++) {
        const el = pinRowsRef.current[i];
        if (!el) continue;
        const r = el.getBoundingClientRect();
        if (y < r.top + r.height / 2) return i;
      }
      return count; // below every row → append
    };
    const onMove = (ev: PointerEvent) => {
      const d = dragRef.current;
      if (!d) return;
      if (!d.moved) {
        if (Math.abs(ev.clientY - d.startY) < 5) return; // still a click
        d.moved = true;
        overPinRef.current = d.index;
        setDragPin(d.index);
        setOverPin(d.index);
      }
      ev.preventDefault(); // no text selection while dragging
      const over = indexAt(ev.clientY);
      if (over !== overPinRef.current) {
        overPinRef.current = over;
        setOverPin(over);
      }
    };
    const onUp = () => {
      document.removeEventListener("pointermove", onMove);
      document.removeEventListener("pointerup", onUp);
      const d = dragRef.current;
      dragRef.current = null;
      if (d && d.moved) {
        const over = overPinRef.current ?? d.index;
        // `over` is insert-before; the final index shifts by one moving downward.
        const to = d.index < over ? over - 1 : over;
        if (to !== d.index) reorder(d.index, to);
        suppressPinClickRef.current = true; // block the click that follows a drag
      }
      setDragPin(null);
      setOverPin(null);
      overPinRef.current = null;
    };
    document.addEventListener("pointermove", onMove);
    document.addEventListener("pointerup", onUp);
  };
  const [ctx, setCtx] = useState<{ x: number; y: number; items: ContextMenuItem[] } | null>(null);
  const copy = (text: string) => void navigator.clipboard?.writeText(text).catch(() => {});
  const openCtx = (e: React.MouseEvent, items: ContextMenuItem[]) => {
    e.preventDefault();
    e.stopPropagation();
    setCtx({ x: e.clientX, y: e.clientY, items });
  };
  const [hover, setHover] = useState<Hover | null>(null);
  const showTimer = useRef<number | undefined>(undefined);
  const hideTimer = useRef<number | undefined>(undefined);
  const rootRef = useRef<HTMLDivElement>(null);
  // A slow tick so an agent's derived status (idle → stuck) + its idle duration
  // keep updating between watchdog events.
  const [now, setNow] = useState(() => Date.now());
  useEffect(() => {
    const t = window.setInterval(() => {
      if (windowFocused()) setNow(Date.now());
    }, 8000);
    const unFocus = onWindowFocus(() => setNow(Date.now()));
    return () => {
      window.clearInterval(t);
      unFocus();
    };
  }, []);

  // Agents are scoped to the folder they were launched in (repo_cwd). When
  // reviewing an isolated agent the selected folder is its worktree, so match
  // that (and run cwd) too. Active agents in OTHER folders surface as a
  // "running elsewhere" line so a background agent is never lost.
  const [showElsewhere, setShowElsewhere] = useState(false);
  const inFolder = (r: AgentRunDto) =>
    r.repo_cwd === selected || r.worktree === selected || r.cwd === selected;
  const agentsHere = agentRuns.filter(inFolder);
  const agentsElsewhere = agentRuns.filter((r) => !inFolder(r) && r.status !== "ended");
  const baseName = (p: string) => basename(p);

  useEffect(() => {
    if (!selected) {
      setSessions([]);
      return;
    }
    let live = true;
    api
      .sessions(selected)
      // `agent-*` ids are Claude subagent transcripts (Task-tool spawns), not
      // resumable conversations — exclude them from the resume list.
      .then((s) => live && setSessions(s.filter((x) => !x.id.startsWith("agent-"))))
      .catch(() => {});
    return () => {
      live = false;
    };
  }, [selected]);

  const POP_W = 300;
  const onEnter = (s: SessionDto, e: React.MouseEvent) => {
    window.clearTimeout(hideTimer.current);
    const row = (e.currentTarget as HTMLElement).getBoundingClientRect();
    showTimer.current = window.setTimeout(() => {
      // Attach to the sidebar PANEL's right edge (immune to row/content overflow),
      // aligned vertically with the hovered row.
      const sidebarRight = rootRef.current?.getBoundingClientRect().right ?? row.right;
      // sit just past the sidebar's divider line so it stays visible and shared
      const left = sidebarRight + 1;
      const maxTop = Math.max(8, window.innerHeight - 240);
      const top = Math.min(Math.max(row.top - 4, 8), maxTop);
      setHover({ s, top, left });
    }, 180);
  };
  const onLeave = () => {
    window.clearTimeout(showTimer.current);
    hideTimer.current = window.setTimeout(() => setHover(null), 120);
  };

  // The hover card sits over native webviews, which paint above the DOM, so the
  // webviews it covers must hide. Hide ONLY the area it covers (not every
  // webview in the window). Acquire on open/close — keyed on the boolean so
  // moving between rows doesn't tear down + re-acquire (which flickered) — and
  // re-measure the card's rect as it moves so the hidden region tracks it.
  const cardRef = useRef<HTMLDivElement>(null);
  const overlayHandle = useRef<OverlayHandle | null>(null);
  useLayoutEffect(() => {
    if (!hover) return;
    // freeze=false: the card is high-frequency, so a covered browser just hides
    // rather than snapshotting on every hover. Layout effect, defined before the
    // measure effect, so the handle exists when the first measurement runs.
    const h = pushOverlay({ left: 0, top: 0, right: 0, bottom: 0 }, false); // covers nothing until measured
    overlayHandle.current = h;
    return () => {
      h.release();
      overlayHandle.current = null;
    };
  }, [!!hover]);
  useLayoutEffect(() => {
    const el = cardRef.current;
    if (!hover || !el || !overlayHandle.current) return;
    const r = el.getBoundingClientRect();
    overlayHandle.current.update({ left: r.left, top: r.top, right: r.right, bottom: r.bottom });
  }, [hover]);

  return (
    <div ref={rootRef} className="flex h-full flex-col">
      <div className="h-full overflow-y-auto overflow-x-hidden">
        <CollapsibleSection
          icon={Icons.pin}
          label="Pinned"
          count={pins.length}
          action={
            <Button
              variant="ghost"
              size="icon-sm"
              className="h-5 w-5"
              title="Pin a folder"
              onClick={() => setFinderOpen(true)}
            >
              <Icon icon={Icons.folderAdd} size={13} />
            </Button>
          }
        >
          {pins.length === 0 && (
            <button
              onClick={() => setFinderOpen(true)}
              className="flex w-full items-center gap-2 px-3 py-1.5 text-xs text-muted-foreground hover:text-foreground"
            >
              <Icon icon={Icons.folderAdd} size={13} /> Pin a folder to begin
            </button>
          )}
          {pins.map((p, i) => {
            const active = p.path === selected;
            const dragging = dragPin !== null;
            const indicatorTop = dragging && overPin === i && overPin !== dragPin && overPin !== dragPin! + 1;
            const indicatorBottom = dragging && overPin === pins.length && i === pins.length - 1 && dragPin !== i;
            return (
              <div
                key={p.path}
                ref={(el) => {
                  pinRowsRef.current[i] = el;
                }}
                onPointerDown={(e) => onPinPointerDown(i, e)}
                onContextMenu={(e) =>
                  openCtx(e, [
                    { label: "Color…", icon: Icons.dot, onSelect: () => setColorTarget({ path: p.path, name: p.name, color: p.color }) },
                    ...(p.color
                      ? [{ label: "Reset color", icon: Icons.reload, onSelect: () => setColor(p.path, undefined) }]
                      : []),
                    { label: "Copy path", icon: Icons.copy, onSelect: () => copy(p.path) },
                    { label: "Copy name", icon: Icons.copy, onSelect: () => copy(p.name) },
                    {
                      label: "Unpin",
                      icon: Icons.close,
                      danger: true,
                      onSelect: () => {
                        unpin(p.path);
                        // If we're unpinning the folder we're currently in, drop
                        // the selection so panes fall back to home, not a folder
                        // that's no longer in the sidebar.
                        if (p.path === selected) onSelect(undefined);
                      },
                    },
                  ])
                }
                className={cn(
                  "group/pin flex select-none items-center gap-2 px-2.5 py-1 text-sm transition-colors",
                  active ? "bg-accent text-accent-foreground" : "text-foreground/80 hover:bg-accent/50",
                  dragPin === i && "opacity-40",
                  indicatorTop && "border-t-2 border-primary",
                  indicatorBottom && "border-b-2 border-primary"
                )}
              >
                <button
                  onClick={() => {
                    if (suppressPinClickRef.current) {
                      suppressPinClickRef.current = false;
                      return;
                    }
                    onSelect(p.path);
                  }}
                  title={p.path}
                  className="flex flex-1 items-center gap-2 overflow-hidden text-left"
                >
                  <span className="flex shrink-0" style={p.color ? { color: p.color } : undefined}>
                    <Icon
                      icon={active ? Icons.folderOpen : Icons.folder}
                      size={15}
                      className={p.color ? undefined : active ? "text-primary" : "text-muted-foreground"}
                    />
                  </span>
                  <span className="truncate">{p.name}</span>
                </button>
                <button
                  onClick={() => unpin(p.path)}
                  title="Unpin"
                  className="shrink-0 rounded p-0.5 text-muted-foreground opacity-0 hover:bg-accent hover:text-foreground group-hover/pin:opacity-100"
                >
                  <Icon icon={Icons.close} size={12} />
                </button>
              </div>
            );
          })}
        </CollapsibleSection>

        <CollapsibleSection icon={Icons.folder} label="Files">
          {!selected ? (
            <p className="px-3 py-1 text-xs text-muted-foreground">select a pinned folder</p>
          ) : (
            <FileTree
              root={selected}
              openFile={openFile}
              onOpenFile={onOpenFile}
              onContext={(e, item) =>
                openCtx(e, [
                  { label: "Copy path", icon: Icons.copy, onSelect: () => copy(item.path) },
                  { label: "Copy name", icon: Icons.copy, onSelect: () => copy(item.name) },
                ])
              }
            />
          )}
        </CollapsibleSection>

        {selected && <GitPanel cwd={selected} onOpenFile={onOpenFile} />}

        <CollapsibleSection icon={Icons.sessions} label="Sessions" count={sessions.length} defaultOpen={false}>
          {sessions.length === 0 && (
            <p className="px-3 py-1 text-xs text-muted-foreground">none in this project</p>
          )}
          {sessions.slice(0, 80).map((s) => (
            <div
              key={s.id}
              onMouseEnter={(e) => onEnter(s, e)}
              onMouseLeave={onLeave}
              className="group/sess flex items-center gap-2 px-2.5 py-1 text-xs text-foreground/70 hover:bg-accent/40"
            >
              <Icon icon={Icons.dot} size={11} className="shrink-0 text-primary/70" />
              <span className="min-w-0 flex-1 truncate">{s.title}</span>
              <span className="shrink-0 text-[9px] text-muted-foreground group-hover/sess:hidden">
                {ago(s.last_active)}
              </span>
              <div className="hidden shrink-0 items-center gap-0.5 group-hover/sess:flex">
                <button
                  onClick={() => {
                    setHover(null);
                    onResume(s.id, "horizontal");
                  }}
                  title="Split left / right and resume here"
                  className="rounded p-0.5 text-muted-foreground hover:bg-accent hover:text-primary"
                >
                  <Icon icon={Icons.splitLR} size={13} />
                </button>
                <button
                  onClick={() => {
                    setHover(null);
                    onResume(s.id, "vertical");
                  }}
                  title="Split top / bottom and resume here"
                  className="rounded p-0.5 text-muted-foreground hover:bg-accent hover:text-primary"
                >
                  <Icon icon={Icons.splitTB} size={13} />
                </button>
              </div>
            </div>
          ))}
        </CollapsibleSection>

        <CollapsibleSection
          icon={Icons.agents}
          // "Sub Agents" — the coding agents (Claude Code / Codex / OpenCode)
          // launched into terminal panes to work on a task. Named apart from
          // "Even Agents" below, which are the installed, packaged specialists.
          label="Sub Agents"
          aliases={["agents", "subagents"]}
          storeId="Agents"
          count={agentsHere.length}
          action={
            <Button
              variant="ghost"
              size="icon-sm"
              className="h-5 w-5"
              title="Launch agent"
              onClick={onLaunchAgent}
            >
              <Icon icon={Icons.fontPlus} size={13} />
            </Button>
          }
        >
          {agentsHere.length === 0 && agentsElsewhere.length === 0 && (
            <button
              onClick={onLaunchAgent}
              className="flex w-full items-center gap-2 px-3 py-1.5 text-xs text-muted-foreground hover:text-foreground"
            >
              <Icon icon={Icons.agents} size={13} /> Launch an agent
            </button>
          )}
          {agentsHere.map((r) => {
            const ds = displayStatus(r, now);
            const active = ds !== "ended";
            const dot =
              ds === "live"
                ? "bg-success"
                : ds === "idle"
                  ? "bg-warning"
                  : ds === "stuck"
                    ? "bg-destructive"
                    : "bg-muted-foreground/40";
            return (
              <div
                key={r.run_id}
                className="group/agent flex items-center gap-2 px-2.5 py-1 text-sm text-foreground/80 transition-colors hover:bg-accent/50"
              >
                <button
                  onClick={() => onTailAgent(r.pane_id)}
                  title={`${r.identity} — ${ds} — ${r.task}`}
                  className="flex flex-1 items-center gap-2 overflow-hidden text-left"
                >
                  <span
                    className={cn(
                      "h-1.5 w-1.5 shrink-0 rounded-full",
                      dot,
                      ds === "live" && "animate-pulse"
                    )}
                  />
                  <span className={cn("min-w-0 flex-1 truncate", !active && "text-muted-foreground")}>
                    {r.orchestrator && (
                      <span className="mr-1 rounded bg-primary/10 px-1 py-px text-[9px] font-medium uppercase tracking-wide text-primary">
                        lead
                      </span>
                    )}
                    {r.task || r.identity}
                  </span>
                  {ds === "idle" && (
                    <span className="shrink-0 text-[10px] text-warning dark:text-warning">
                      idle {ago(r.last_activity)}
                    </span>
                  )}
                  {ds === "stuck" && (
                    <span className="shrink-0 text-[10px] font-medium text-destructive">
                      stuck {ago(r.last_activity)}
                    </span>
                  )}
                </button>
                {r.worktree && <AgentCiBadge worktree={r.worktree} />}
                <div className="flex shrink-0 items-center gap-0.5 opacity-0 group-hover/agent:opacity-100">
                  {r.worktree && (
                    <button
                      onClick={() => onReviewAgent(r.worktree!)}
                      title={`Review ${r.branch ?? "worktree"}`}
                      className="rounded p-0.5 text-muted-foreground hover:bg-accent hover:text-primary"
                    >
                      <Icon icon={Icons.fileCode} size={12} />
                    </button>
                  )}
                  {active ? (
                    <button
                      onClick={() => onStopAgent(r.run_id)}
                      title="Stop agent"
                      className="rounded p-0.5 text-muted-foreground hover:bg-accent hover:text-destructive"
                    >
                      <Icon icon={Icons.close} size={12} />
                    </button>
                  ) : (
                    <>
                      <button
                        onClick={() => onReplayAgent(r)}
                        title="Replay run"
                        className="rounded p-0.5 text-muted-foreground hover:bg-accent hover:text-primary"
                      >
                        <Icon icon={Icons.play} size={12} />
                      </button>
                      <button
                        onClick={() => onResumeAgent(r.run_id)}
                        title="Resume agent"
                        className="rounded p-0.5 text-muted-foreground hover:bg-accent hover:text-primary"
                      >
                        <Icon icon={Icons.reload} size={12} />
                      </button>
                      <button
                        onClick={() => onDiscardAgent(r.run_id)}
                        title="Discard worktree + branch"
                        className="rounded p-0.5 text-muted-foreground hover:bg-accent hover:text-destructive"
                      >
                        <Icon icon={Icons.close} size={12} />
                      </button>
                    </>
                  )}
                </div>
              </div>
            );
          })}
          {agentsElsewhere.length > 0 && (
            <>
              <button
                onClick={() => setShowElsewhere((v) => !v)}
                className="flex w-full items-center gap-1.5 px-3 pb-0.5 pt-1.5 text-[11px] text-muted-foreground hover:text-foreground"
              >
                <Icon
                  icon={Icons.chevron}
                  size={11}
                  className={cn("transition-transform", showElsewhere && "rotate-90")}
                />
                {agentsElsewhere.length} running in other folder
                {agentsElsewhere.length > 1 ? "s" : ""}
              </button>
              {showElsewhere &&
                agentsElsewhere.map((r) => {
                  const ds = displayStatus(r, now);
                  const dot =
                    ds === "live"
                      ? "bg-success"
                      : ds === "stuck"
                        ? "bg-destructive"
                        : "bg-warning";
                  return (
                    <button
                      key={r.run_id}
                      onClick={() => {
                        onSelect(r.repo_cwd);
                        onTailAgent(r.pane_id);
                      }}
                      title={`${r.identity} — ${ds} — ${r.task}`}
                      className="flex w-full items-center gap-2 py-1 pl-6 pr-2.5 text-sm text-foreground/70 transition-colors hover:bg-accent/50"
                    >
                      <span className={cn("h-1.5 w-1.5 shrink-0 rounded-full", dot)} />
                      <span className="min-w-0 flex-1 truncate text-left">{r.task || r.identity}</span>
                      <span className="shrink-0 truncate text-[10px] text-muted-foreground">
                        {baseName(r.repo_cwd)}
                      </span>
                    </button>
                  );
                })}
            </>
          )}
        </CollapsibleSection>

        <CollapsibleSection
          icon={Icons.apps}
          label="Apps"
          count={apps.length}
          action={
            <Button
              variant="ghost"
              size="icon-sm"
              className="h-5 w-5"
              title="Add app"
              onClick={onOpenAddApp}
            >
              <Icon icon={Icons.fontPlus} size={13} />
            </Button>
          }
        >
          {apps.length === 0 && (
            <button
              onClick={onOpenAddApp}
              className="flex w-full items-center gap-2 px-3 py-1.5 text-xs text-muted-foreground hover:text-foreground"
            >
              <Icon icon={Icons.apps} size={13} /> Add an app
            </button>
          )}
          {apps.map((a) => {
            const active = a.id === activeAppId;
            return (
              <div
                key={a.id}
                className={cn(
                  "group/app flex items-center gap-2 px-2.5 py-1 text-sm transition-colors",
                  active ? "bg-accent text-accent-foreground" : "text-foreground/80 hover:bg-accent/50"
                )}
              >
                <button
                  onClick={() => onOpenApp(a.id)}
                  title={a.url}
                  className="flex flex-1 items-center gap-2 overflow-hidden text-left"
                >
                  <Favicon
                    url={a.url}
                    size={14}
                    fallback={Icons.apps}
                    className={active ? "text-primary" : "text-muted-foreground"}
                  />
                  <span className="truncate">{a.name}</span>
                </button>
                <button
                  onClick={() => onRemoveApp(a.id)}
                  title="Remove app"
                  className="shrink-0 rounded p-0.5 text-muted-foreground opacity-0 hover:bg-accent hover:text-foreground group-hover/app:opacity-100"
                >
                  <Icon icon={Icons.close} size={12} />
                </button>
              </div>
            );
          })}
        </CollapsibleSection>

        <ManageSections
          manage={manage}
          onOpenSkillDoc={onOpenSkillDoc}
          onAddMcp={onAddMcp}
          onAddSkill={onAddSkill}
        />

        <IntegrationsSection agents={manage.agents} />

        <ConnectSection />

        <DockerSection />

        <LlmsSection />

        <ComputersSection />

        <EvenAgentsSection onOpenChat={onOpenAgentChat} />

        <ConnectKeyDialog />

        <CollapsibleSection icon={Icons.todo} label="To-do" defaultOpen={false}>
          <TodoList folder={selected} />
        </CollapsibleSection>
      </div>

      {hover &&
        createPortal(
          <div
            ref={cardRef}
            onMouseEnter={() => window.clearTimeout(hideTimer.current)}
            onMouseLeave={onLeave}
            style={{ top: hover.top, left: hover.left, width: POP_W }}
            className="fixed z-50 border border-l-0 border-border bg-popover p-3 text-popover-foreground shadow-2xl duration-150 animate-in fade-in-0 slide-in-from-left-2"
          >
            <SessionDetail s={hover.s} />
          </div>,
          document.body
        )}

      {finderOpen && (
        <Finder
          pinned={pins.map((p) => p.path)}
          onClose={() => setFinderOpen(false)}
          onPin={(path) => {
            pin(path);
            onSelect(path);
          }}
        />
      )}

      {ctx && <ContextMenu x={ctx.x} y={ctx.y} items={ctx.items} onClose={() => setCtx(null)} />}

      {/* Centered folder-color picker, opened from a pin's right-click → Color…. */}
      {colorTarget && (
        <FolderColorPopover
          name={colorTarget.name}
          current={colorTarget.color}
          onPick={(hex) => {
            setColor(colorTarget.path, hex);
            setColorTarget(null);
          }}
          onReset={() => {
            setColor(colorTarget.path, undefined);
            setColorTarget(null);
          }}
          onClose={() => setColorTarget(null)}
        />
      )}
    </div>
  );
}
