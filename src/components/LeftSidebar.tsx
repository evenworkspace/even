import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { Icon, Icons } from "@/components/icons";
import { Button } from "@/components/ui/button";
import { CollapsibleSection } from "@/components/CollapsibleSection";
import { NavGroup } from "@/components/NavGroup";
import { TodoList } from "@/components/TodoList";
import { FileTree } from "@/components/FileTree";
import { Finder } from "@/components/Finder";
import { ManageSections } from "@/components/ManageSections";
import { ConnectSection } from "@/components/ConnectSection";
import { ConnectKeyDialog } from "@/components/ConnectKeyDialog";
import { EvenAgentsSection } from "@/components/EvenAgentsSection";
import { DockerSection } from "@/components/DockerSection";
import { LlmsSection } from "@/components/LlmsSection";
import { ComputersSection } from "@/components/ComputersSection";
import type { SkillEntry, useAgentItems } from "@/lib/agents";
import { AgentsDot } from "@/components/PaneArea";
import { GitPanel } from "@/components/GitPanel";
import { Favicon } from "@/components/Favicon";
import { usePins } from "@/lib/pins";
import { ContextMenu, type ContextMenuItem } from "@/components/ContextMenu";
import { FolderColorPopover } from "@/components/FolderColorPopover";
import { pushOverlay, type OverlayHandle } from "@/lib/overlay";
import { cn } from "@/lib/utils";
import { listen } from "@tauri-apps/api/event";
import { api, type SessionDto } from "@/lib/api";
import type { AppItem } from "@/lib/apps";
import type { Dir } from "@/lib/paneTree";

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
        <span className="bg-muted px-1.5 py-0.5 text-foreground/80">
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
  terminalsOf,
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
  /** The terminals of a project: its dot says what the agents in them do. */
  terminalsOf: (folder: string) => string[];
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
  useEffect(() => {
    if (!selected) {
      setSessions([]);
      return;
    }
    let live = true;
    const load = () => api
      .sessions(selected)
      // `agent-*` ids are Claude subagent transcripts (Task-tool spawns), not
      // resumable conversations — exclude them from the resume list.
      .then((s) => live && setSessions(s.filter((x) => !x.id.startsWith("agent-"))))
      .catch(() => {});
    void load();
    // Each load re-reads the session files behind it; this says they changed.
    const un = listen("sessions-changed", load);
    window.addEventListener("focus", load);
    return () => {
      live = false;
      void un.then((f) => f()).catch(() => {});
      window.removeEventListener("focus", load);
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
      <div className="h-full overflow-y-auto overflow-x-hidden pb-4">
        <NavGroup id="project" label="Project">
          <CollapsibleSection
            icon={Icons.pin}
            tint="pinned"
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
                  data-even-selected={active ? "" : undefined}
                  className={cn(
                    "group/pin flex rounded-md select-none items-center gap-2 px-2.5 py-1 text-[13px] transition-colors",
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
                  <AgentsDot ids={terminalsOf(p.path)} />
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

          <CollapsibleSection icon={Icons.folder} tint="files" label="Files">
            {!selected ? (
              <p className="px-3 py-1 text-xs text-muted-foreground">Pin a folder to see its files here</p>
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

          <CollapsibleSection icon={Icons.sessions} tint="sessions" label="Sessions" count={sessions.length} defaultOpen={false}>
            {sessions.length === 0 && (
              <p className="px-3 py-1 text-xs text-muted-foreground">{selected ? "No agent chats in this folder yet" : "Your agent chats will show here"}</p>
            )}
            {sessions.slice(0, 80).map((s) => (
              <div
                key={s.id}
                onMouseEnter={(e) => onEnter(s, e)}
                onMouseLeave={onLeave}
                className="group/sess flex rounded-md items-center gap-2 px-2.5 py-1 text-xs text-foreground/70 hover:bg-accent/40"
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

          <CollapsibleSection icon={Icons.todo} tint="todo" label="To-do" defaultOpen={false}>
            <TodoList folder={selected} />
          </CollapsibleSection>
        </NavGroup>

        <NavGroup id="agents" label="Agents">
          <EvenAgentsSection onOpenChat={onOpenAgentChat} />

          <ManageSections
            manage={manage}
            onOpenSkillDoc={onOpenSkillDoc}
            onAddMcp={onAddMcp}
            onAddSkill={onAddSkill}
          />
        </NavGroup>

        <NavGroup id="connections" label="Connections">
          <ConnectSection />

          <CollapsibleSection
            icon={Icons.apps}
            tint="apps"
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
                  data-even-selected={active ? "" : undefined}
                  className={cn(
                    "group/app flex rounded-md items-center gap-2 px-2.5 py-1 text-[13px] transition-colors",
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
        </NavGroup>

        <NavGroup id="computer" label="On this computer">
          <DockerSection />

          <LlmsSection />

          <ComputersSection />
        </NavGroup>

        <ConnectKeyDialog />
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

      {/* A helper's permissions, opened from the line under its row. */}
    </div>
  );
}
