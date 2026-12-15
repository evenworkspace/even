import { useCallback, useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import { CollapsibleSection } from "@/components/CollapsibleSection";
import { AgentMarketplace } from "@/components/AgentMarketplace";
import { EvenAgentsDialog } from "@/components/EvenAgentsDialog";
import { EvenAgentsGovernance } from "@/components/EvenAgentsGovernance";
import { Icon, Icons } from "@/components/icons";
import { IntegrationLogo } from "@/integrations/logos";
import { cn } from "@/lib/utils";
import { removePackage, useAgentPackages, type InstallRecord } from "@/lib/agentPackages";
import { agentBgTaskCount, agentUnread, isStreaming, subscribe } from "@/lib/agentChatStore";
import { takePendingDeepLink } from "@/lib/agentMarket";
import { plainError } from "@/lib/plainError";

// User-defined folders for organizing installed agents. Assignment is keyed by
// package_id (stable across updates; install_id changes when a package is
// superseded). Deleting a folder never deletes agents; they become folderless.
type FolderState = {
  folders: { id: string; name: string }[];
  assign: Record<string, string>;
  collapsed: string[];
};

const FOLDERS_KEY = "even.agents.folders.v1";

function loadFolders(): FolderState {
  try {
    const raw = localStorage.getItem(FOLDERS_KEY);
    if (raw) {
      const v = JSON.parse(raw) as Partial<FolderState>;
      return {
        folders: Array.isArray(v.folders) ? v.folders : [],
        assign: v.assign && typeof v.assign === "object" ? v.assign : {},
        collapsed: Array.isArray(v.collapsed) ? v.collapsed : [],
      };
    }
  } catch {
    // fall through to empty
  }
  return { folders: [], assign: {}, collapsed: [] };
}

// Even Agents: installed curated agent packages (signed bundles of official
// components) + a tools dialog to validate manifests, verify signed envelopes
// (fail-closed), and install packages into the chosen coding agents.
export function EvenAgentsSection({ onOpenChat }: { onOpenChat?: (installId: string) => void }) {
  const { records, refresh } = useAgentPackages();
  const [open, setOpen] = useState(false);
  // A package to preload into the install dialog: an even:// deep link ("Open in
  // Even" on an agent's page) or an in-app marketplace install. Cleared on close so
  // the next manual open starts empty.
  const [pendingSource, setPendingSource] = useState<string | undefined>(undefined);
  const [browseOpen, setBrowseOpen] = useState(false);

  // Deep links arrive two ways: as an event while Even is running, and as a buffered
  // link when the click LAUNCHED Even (the UI was not listening yet). Handle both, or
  // installing from a cold start silently does nothing.
  useEffect(() => {
    let alive = true;
    let un: (() => void) | undefined;
    const openWith = (src: string) => {
      if (!alive || !src) return;
      setPendingSource(src);
      setOpen(true);
    };
    void takePendingDeepLink()
      .then((p) => p && openWith(p.src))
      .catch(() => undefined);
    void listen<{ src: string }>("even://deep-link", (e) => openWith(e.payload?.src)).then(
      (f) => (alive ? (un = f) : f())
    );
    return () => {
      alive = false;
      un?.();
    };
  }, []);
  const [removing, setRemoving] = useState<string | null>(null);
  // Two-click confirm (window.confirm is unreliable in the Tauri webview).
  const [confirmId, setConfirmId] = useState<string | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [fs, setFs] = useState<FolderState>(loadFolders);
  const [renaming, setRenaming] = useState<string | null>(null);
  const [dropTarget, setDropTarget] = useState<string | null>(null);
  // Re-render when any agent's streaming status changes.
  const [, force] = useState(0);
  useEffect(() => {
    const unsub = subscribe(() => force((n) => n + 1));
    return () => unsub();
  }, []);

  useEffect(() => {
    try {
      localStorage.setItem(FOLDERS_KEY, JSON.stringify(fs));
    } catch {
      // best-effort persistence
    }
  }, [fs]);

  // Tombstoned (removed) and superseded installs stay on disk as an audit
  // trail; don't list them. Superseded rows in particular made every update
  // look like a duplicate agent.
  const visible = records.filter((r) => r.state !== "removed" && r.state !== "superseded");

  const armOrRemove = (installId: string) => {
    if (removing) return;
    if (confirmId !== installId) {
      setConfirmId(installId);
      window.setTimeout(() => setConfirmId((c) => (c === installId ? null : c)), 3000);
      return;
    }
    setConfirmId(null);
    setRemoving(installId);
    setError(null);
    void removePackage({ installId })
      .then(() => refresh())
      .catch((e) => setError(plainError(e)))
      .finally(() => setRemoving(null));
  };

  const addFolder = () => {
    const id = `f-${Date.now().toString(36)}`;
    setFs((s) => ({ ...s, folders: [...s.folders, { id, name: "New folder" }] }));
    setRenaming(id);
  };

  const renameFolder = (id: string, name: string) => {
    const trimmed = name.trim();
    setFs((s) => ({
      ...s,
      folders: s.folders.map((f) => (f.id === id ? { ...f, name: trimmed || f.name } : f)),
    }));
    setRenaming(null);
  };

  // Deleting a folder unassigns its agents; it never deletes them.
  const deleteFolder = (id: string) => {
    setFs((s) => ({
      folders: s.folders.filter((f) => f.id !== id),
      assign: Object.fromEntries(Object.entries(s.assign).filter(([, v]) => v !== id)),
      collapsed: s.collapsed.filter((c) => c !== id),
    }));
  };

  const toggleCollapsed = (id: string) => {
    setFs((s) => ({
      ...s,
      collapsed: s.collapsed.includes(id)
        ? s.collapsed.filter((c) => c !== id)
        : [...s.collapsed, id],
    }));
  };

  const assignTo = useCallback((packageId: string, folderId: string | null) => {
    setFs((s) => {
      const assign = { ...s.assign };
      if (folderId) assign[packageId] = folderId;
      else delete assign[packageId];
      return { ...s, assign };
    });
  }, []);

  // Pointer-event drag: HTML5 drag and drop never fires inside the wry
  // webview (Tauri's native drag-drop interception, which file-drop onto
  // terminals depends on, swallows the in-page dragover/drop events). So rows
  // drag via pointer events: a press arms a candidate, moving 5px starts the
  // drag, elementFromPoint finds the [data-drop-folder] under the cursor, and
  // release files the agent there. A real click still opens the chat.
  const dragRef = useRef<{ pkg: string; x: number; y: number; active: boolean } | null>(null);
  const dropTargetRef = useRef<string | null>(null);
  const suppressClickRef = useRef(false);
  const [draggingPkg, setDraggingPkg] = useState<string | null>(null);

  const setDrop = useCallback((t: string | null) => {
    dropTargetRef.current = t;
    setDropTarget(t);
  }, []);

  const beginDrag = (pkg: string) => (e: React.PointerEvent) => {
    if (e.button !== 0) return;
    if ((e.target as HTMLElement).closest("button")) return;
    dragRef.current = { pkg, x: e.clientX, y: e.clientY, active: false };
  };

  useEffect(() => {
    const move = (e: PointerEvent) => {
      const d = dragRef.current;
      if (!d) return;
      if (!d.active) {
        if (Math.abs(e.clientX - d.x) + Math.abs(e.clientY - d.y) < 5) return;
        d.active = true;
        setDraggingPkg(d.pkg);
      }
      e.preventDefault();
      const el = document.elementFromPoint(e.clientX, e.clientY);
      const t = (el?.closest?.("[data-drop-folder]") as HTMLElement | null)?.dataset.dropFolder;
      setDrop(t ?? null);
    };
    const up = () => {
      const d = dragRef.current;
      dragRef.current = null;
      if (!d?.active) return;
      const t = dropTargetRef.current;
      if (t) assignTo(d.pkg, t === "root" ? null : t);
      setDrop(null);
      setDraggingPkg(null);
      // The click event fires after pointerup; don't let it open the chat.
      suppressClickRef.current = true;
      window.setTimeout(() => (suppressClickRef.current = false), 0);
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
    return () => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
    };
  }, [assignTo, setDrop]);

  const agentRow = (r: InstallRecord) => {
    const count = r.components.length || r.registered_names.length;
    return (
      <div
        key={r.install_id}
        role="button"
        tabIndex={0}
        data-even-ui={`agent-${r.package_id}`}
        onPointerDown={beginDrag(r.package_id)}
        onClick={() => {
          if (suppressClickRef.current) return;
          onOpenChat?.(r.install_id);
        }}
        onKeyDown={(e) => {
          if (e.key === "Enter" || e.key === " ") {
            e.preventDefault();
            onOpenChat?.(r.install_id);
          }
        }}
        title="Open agent panel · drag onto a folder to organize"
        className={cn(
          "group flex cursor-pointer select-none items-center gap-1.5 rounded px-1 py-1 text-[11px] hover:bg-accent/40",
          draggingPkg === r.package_id && "opacity-50"
        )}
      >
        <span
          className={cn(
            "h-2 w-2 shrink-0 rounded-full",
            r.state === "active" && (isStreaming(r.install_id) || agentBgTaskCount(r.install_id) > 0)
              ? "bg-primary animate-pulse"
              : r.state === "active" && agentUnread(r.install_id)
                ? "bg-primary"
                : r.state === "active"
                  ? "bg-success"
                  : "bg-muted-foreground/40"
          )}
          title={
            isStreaming(r.install_id)
              ? "streaming"
              : agentBgTaskCount(r.install_id) > 0
                ? "background task running"
                : agentUnread(r.install_id)
                  ? "new since you looked"
                  : r.state
          }
        />
        <div className="min-w-0 flex-1 leading-tight">
          <div className="flex items-center gap-1.5">
            <span className="truncate text-foreground/90">{r.package_id}</span>
            {r.builtin ? (
              <span className="shrink-0 rounded-sm bg-primary/15 px-1 text-[8px] font-medium text-primary dark:text-primary">
                built-in
              </span>
            ) : r.unsigned_local_dev && (
              <span className="shrink-0 rounded-sm bg-warning/15 px-1 text-[8px] font-medium text-warning dark:text-warning">
                unsigned
              </span>
            )}
          </div>
          <div className="truncate text-[10px] text-muted-foreground/70">
            v{r.version} · {count} component{count === 1 ? "" : "s"}
          </div>
        </div>
        <button
          onClick={(e) => {
            e.stopPropagation();
            armOrRemove(r.install_id);
          }}
          disabled={removing === r.install_id}
          title={confirmId === r.install_id ? "Click again to remove" : "Remove package"}
          className={cn(
            "shrink-0 rounded p-0.5 transition disabled:opacity-40",
            confirmId === r.install_id
              ? "bg-destructive/15 text-destructive opacity-100"
              : "text-muted-foreground/50 opacity-0 hover:bg-destructive/15 hover:text-destructive group-hover:opacity-100"
          )}
        >
          {removing === r.install_id ? (
            <span className="block h-3 w-3 animate-spin rounded-full border border-current border-t-transparent" />
          ) : (
            <Icon icon={confirmId === r.install_id ? Icons.check : Icons.trash} size={12} />
          )}
        </button>
      </div>
    );
  };

  const inFolder = (folderId: string) => visible.filter((r) => fs.assign[r.package_id] === folderId);
  const folderless = visible.filter((r) => {
    const f = fs.assign[r.package_id];
    return !f || !fs.folders.some((x) => x.id === f);
  });

  const action = (
    <span className="flex items-center gap-1">
      <button
        onClick={(e) => {
          e.stopPropagation();
          addFolder();
        }}
        title="New folder"
        className="rounded p-0.5 text-muted-foreground/60 hover:bg-accent/50 hover:text-foreground"
      >
        <Icon icon={Icons.folderPlus} size={13} />
      </button>
      <button
        onClick={(e) => {
          e.stopPropagation();
          setBrowseOpen(true);
        }}
        title="Explore agents"
        aria-label="Explore agents"
        className="rounded p-0.5 text-muted-foreground/60 hover:bg-accent/50 hover:text-foreground"
      >
        <Icon icon={Icons.globe} size={13} />
      </button>
      <button
        onClick={(e) => {
          e.stopPropagation();
          setOpen(true);
        }}
        title="Add package"
        aria-label="Add package"
        className="rounded p-0.5 text-muted-foreground/60 hover:bg-accent/50 hover:text-foreground"
      >
        <Icon icon={Icons.fontPlus} size={13} />
      </button>
    </span>
  );

  return (
    <>
      <CollapsibleSection
        icon={Icons.agents}
        iconNode={<IntegrationLogo id="agents" size={15} className="shrink-0" />}
        label="Even agents"
        tourKey="agents"
        aliases={["agents"]}
        storeId="Agents"
        count={visible.length || undefined}
        action={action}
      >
        {visible.length === 0 && fs.folders.length === 0 ? (
          <p className="px-1 py-1 text-[11px] text-muted-foreground/70">
            No agent packages installed. Use the <span className="font-medium">+</span> button to validate, verify, or install one.
          </p>
        ) : (
          <div
            data-drop-folder="root"
            className={cn(
              "space-y-0.5 rounded",
              draggingPkg && dropTarget === "root" && "bg-accent/30"
            )}
          >
            {fs.folders.map((f) => {
              const members = inFolder(f.id);
              const isCollapsed = fs.collapsed.includes(f.id);
              return (
                <div key={f.id}>
                  <div
                    data-drop-folder={f.id}
                    onClick={() => toggleCollapsed(f.id)}
                    className={cn(
                      "group flex cursor-pointer items-center gap-1 rounded px-1 py-1 text-[11px] text-muted-foreground hover:bg-accent/40",
                      dropTarget === f.id && "bg-primary/10 text-foreground"
                    )}
                  >
                    <Icon
                      icon={isCollapsed ? Icons.chevronRight : Icons.chevronDown}
                      size={11}
                      className="shrink-0 text-muted-foreground/60"
                    />
                    <Icon icon={Icons.folder} size={12} className="shrink-0 text-muted-foreground/70" />
                    {renaming === f.id ? (
                      <input
                        autoFocus
                        defaultValue={f.name}
                        onClick={(e) => e.stopPropagation()}
                        onKeyDown={(e) => {
                          if (e.key === "Enter") renameFolder(f.id, (e.target as HTMLInputElement).value);
                          if (e.key === "Escape") {
                            // Revert before unmount: blur fires on unmount and
                            // commits whatever the input holds.
                            (e.target as HTMLInputElement).value = f.name;
                            setRenaming(null);
                          }
                        }}
                        onBlur={(e) => renameFolder(f.id, e.target.value)}
                        className="min-w-0 flex-1 rounded border border-border bg-background px-1 py-0 text-[11px] text-foreground outline-none"
                      />
                    ) : (
                      <span className="min-w-0 flex-1 truncate font-medium">
                        {f.name}
                        <span className="pl-1 font-normal text-muted-foreground/50">{members.length}</span>
                      </span>
                    )}
                    <button
                      onClick={(e) => {
                        e.stopPropagation();
                        setRenaming(f.id);
                      }}
                      title="Rename folder"
                      className="shrink-0 rounded p-0.5 text-muted-foreground/50 opacity-0 hover:bg-accent/50 hover:text-foreground group-hover:opacity-100"
                    >
                      <Icon icon={Icons.edit} size={11} />
                    </button>
                    <button
                      onClick={(e) => {
                        e.stopPropagation();
                        deleteFolder(f.id);
                      }}
                      title="Delete folder (agents are kept)"
                      className="shrink-0 rounded p-0.5 text-muted-foreground/50 opacity-0 hover:bg-destructive/15 hover:text-destructive group-hover:opacity-100"
                    >
                      <Icon icon={Icons.trash} size={11} />
                    </button>
                  </div>
                  {!isCollapsed && (
                    <div
                      className="ml-3 border-l border-border/60 pl-1.5"
                      data-drop-folder={f.id}
                    >
                      {members.length === 0 ? (
                        <p className="px-1 py-0.5 text-[10px] text-muted-foreground/50">Drop agents here</p>
                      ) : (
                        members.map(agentRow)
                      )}
                    </div>
                  )}
                </div>
              );
            })}
            {folderless.map(agentRow)}
          </div>
        )}
        {error && <p className="px-1 pt-1 text-[10px] text-destructive">Remove failed: {error}</p>}
        <EvenAgentsGovernance />
      </CollapsibleSection>

      {browseOpen && (
        <AgentMarketplace
          onClose={() => setBrowseOpen(false)}
          onInstall={(source) => {
            // Hand off to the same install dialog a pasted URL uses, so the
            // marketplace has no privileged install path of its own.
            setBrowseOpen(false);
            setPendingSource(source);
            setOpen(true);
          }}
        />
      )}

      {open && (
        <EvenAgentsDialog
          initialSource={pendingSource}
          onClose={() => {
            setOpen(false);
            setPendingSource(undefined);
          }}
          onChanged={refresh}
        />
      )}
    </>
  );
}
