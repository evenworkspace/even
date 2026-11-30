import { Icon, Icons } from "@/components/icons";
import { CodeView } from "@/components/CodeView";
import { cn } from "@/lib/utils";
import { basename } from "@/lib/paths";

// The Code column: a thin filename bar (with the in-folder dot + a close button)
// over the file viewer/editor. Detached from the browser and Even-Agents panes so
// all three can be open side by side.
export function CodePane({
  openFile,
  editable = false,
  isDefault = false,
  repoCwd,
  onClose,
}: {
  openFile?: string;
  editable?: boolean;
  isDefault?: boolean;
  repoCwd?: string;
  onClose: () => void;
}) {
  const name = openFile ? basename(openFile) : "Code";
  // Whether the open file lives inside the folder currently selected in the
  // sidebar. Green dot = same folder; red dot = a file from a different folder.
  const base = repoCwd?.replace(/\/+$/, "");
  const inFolder = !!openFile && !!base && (openFile === base || openFile.startsWith(base + "/"));

  return (
    <div className="flex h-full flex-col bg-card">
      <div
        data-tour="code"
        className="flex h-7 shrink-0 items-center gap-2 border-b border-border px-3"
      >
        <Icon icon={Icons.fileCode} size={13} className="text-muted-foreground" />
        <span className="truncate text-[11px] text-foreground/70">{name}</span>
        {openFile && (
          <span
            title={inFolder ? "File is in the selected folder" : "File is from a different folder"}
            className={cn(
              "ml-auto h-2 w-2 shrink-0 rounded-full",
              inFolder ? "bg-success" : "bg-destructive"
            )}
          />
        )}
        <button
          onClick={onClose}
          title="Close code panel"
          className={cn(
            "rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground",
            !openFile && "ml-auto"
          )}
        >
          <Icon icon={Icons.close} size={13} />
        </button>
      </div>
      <div className="min-h-0 flex-1">
        <CodeView path={openFile} editable={editable} isDefault={isDefault} repoCwd={repoCwd} />
      </div>
    </div>
  );
}
