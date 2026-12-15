import { useEffect, useState } from "react";
import { Icon, Icons } from "@/components/icons";
import { iconForFile, colorForFile } from "@/lib/fileIcons";
import { cn } from "@/lib/utils";
import { api, type FsEntry } from "@/lib/api";

// A right-click target: the path + name of the entry, and whether it's a folder.
export type FileTreeContext = (
  e: React.MouseEvent,
  item: { path: string; name: string; isDir: boolean }
) => void;

function Entry({
  entry,
  depth,
  openFile,
  onOpenFile,
  onContext,
}: {
  entry: FsEntry;
  depth: number;
  openFile?: string;
  onOpenFile: (path: string) => void;
  onContext?: FileTreeContext;
}) {
  const [open, setOpen] = useState(false);
  const [children, setChildren] = useState<FsEntry[] | null>(null);
  const pad = 8 + depth * 12;
  const ctx = (e: React.MouseEvent) =>
    onContext?.(e, { path: entry.path, name: entry.name, isDir: entry.is_dir });

  if (entry.is_dir) {
    return (
      <div>
        <button
          style={{ paddingLeft: pad }}
          onClick={() => {
            setOpen((o) => !o);
            if (children === null) api.listDir(entry.path).then(setChildren).catch(() => setChildren([]));
          }}
          onContextMenu={ctx}
          className="flex w-full items-center gap-1.5 py-0.5 pr-2 text-left text-xs text-foreground/80 hover:bg-accent/40"
        >
          <Icon
            icon={Icons.chevron}
            size={11}
            className={cn("shrink-0 text-muted-foreground transition-transform", open && "rotate-90")}
          />
          <Icon
            icon={open ? Icons.folderOpen : Icons.folder}
            size={13}
            className="shrink-0 text-muted-foreground"
          />
          <span className="truncate">{entry.name}</span>
        </button>
        {open &&
          children?.map((c) => (
            <Entry
              key={c.path}
              entry={c}
              depth={depth + 1}
              openFile={openFile}
              onOpenFile={onOpenFile}
              onContext={onContext}
            />
          ))}
      </div>
    );
  }

  const active = openFile === entry.path;
  return (
    <button
      style={{ paddingLeft: pad + 16 }}
      onClick={() => onOpenFile(entry.path)}
      onContextMenu={ctx}
      data-even-selected={active ? "" : undefined}
      className={cn(
        "flex w-full items-center gap-1.5 py-0.5 pr-2 text-left text-xs hover:bg-accent/40",
        active ? "bg-accent text-accent-foreground" : "text-foreground/70"
      )}
    >
      <Icon icon={iconForFile(entry.name)} size={12} className={cn("shrink-0", colorForFile(entry.name))} />
      <span className="truncate">{entry.name}</span>
    </button>
  );
}

export function FileTree({
  root,
  openFile,
  onOpenFile,
  onContext,
}: {
  root: string;
  openFile?: string;
  onOpenFile: (path: string) => void;
  onContext?: FileTreeContext;
}) {
  const [entries, setEntries] = useState<FsEntry[] | null>(null);

  useEffect(() => {
    let live = true;
    setEntries(null);
    api
      .listDir(root)
      .then((e) => live && setEntries(e))
      .catch(() => live && setEntries([]));
    return () => {
      live = false;
    };
  }, [root]);

  if (entries === null) return <p className="px-3 py-1 text-xs text-muted-foreground">loading…</p>;
  if (entries.length === 0)
    return <p className="px-3 py-1 text-xs text-muted-foreground">empty folder</p>;

  return (
    <div>
      {entries.map((e) => (
        <Entry
          key={e.path}
          entry={e}
          depth={0}
          openFile={openFile}
          onOpenFile={onOpenFile}
          onContext={onContext}
        />
      ))}
    </div>
  );
}
