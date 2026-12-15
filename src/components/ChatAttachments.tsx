import { useCallback, useEffect, useState, type ClipboardEvent } from "react";
import { Icon, Icons } from "@/components/icons";
import { pickAttachments, savePasted } from "@/lib/agentPackages";
import { cn } from "@/lib/utils";

// Files for the next chat message: picked with the paperclip, dropped on the
// chat (termDrop hands the paths over as an "even-chat-files" event naming the
// chat it landed on), or pasted (saved to ~/.even/attachments first). Images
// reach Claude inline; every file is listed for the agent to read.

const fileName = (p: string) => p.split(/[\\/]/).pop() || p;

export function useChatAttachments(target: string) {
  const [attachments, setAttachments] = useState<string[]>([]);
  const add = useCallback((paths: string[]) => {
    if (paths.length) setAttachments((a) => [...new Set([...a, ...paths])]);
  }, []);

  useEffect(() => {
    const onFiles = (e: Event) => {
      const d = (e as CustomEvent<{ paths: string[]; target?: string }>).detail;
      if ((d?.target ?? "") === target) add(d?.paths ?? []);
    };
    window.addEventListener("even-chat-files", onFiles);
    return () => window.removeEventListener("even-chat-files", onFiles);
  }, [target, add]);

  const pick = useCallback(() => {
    void pickAttachments().then(add).catch(() => {});
  }, [add]);

  /** Pasted files (screenshots, copied files) become attachments; pasted text
   *  is left to the textarea. */
  const onPaste = useCallback(
    (e: ClipboardEvent) => {
      const files = Array.from(e.clipboardData?.items ?? [])
        .filter((i) => i.kind === "file")
        .map((i) => i.getAsFile())
        .filter((f): f is File => !!f);
      if (!files.length) return;
      e.preventDefault();
      for (const file of files) {
        const fromName = /\.([a-z0-9]{1,8})$/i.exec(file.name)?.[1];
        const ext = (fromName || file.type.split("/")[1] || "png").replace(/[^a-z0-9]/gi, "");
        void file
          .arrayBuffer()
          .then((buf) => savePasted(toBase64(new Uint8Array(buf)), ext))
          .then((path) => add([path]))
          .catch(() => {});
      }
    },
    [add],
  );

  const remove = useCallback((p: string) => setAttachments((a) => a.filter((x) => x !== p)), []);
  const clear = useCallback(() => setAttachments([]), []);
  return { attachments, add, remove, clear, pick, onPaste };
}

export function toBase64(bytes: Uint8Array): string {
  let bin = "";
  for (let i = 0; i < bytes.length; i += 0x8000) bin += String.fromCharCode(...bytes.subarray(i, i + 0x8000));
  return btoa(bin);
}

/** One removable chip per attached file (or read-only, in a sent message). */
export function AttachmentChips({
  paths,
  onRemove,
  className,
}: {
  paths: string[];
  onRemove?: (p: string) => void;
  className?: string;
}) {
  if (!paths.length) return null;
  return (
    <div className={cn("flex flex-wrap gap-1.5", className)}>
      {paths.map((p) => (
        <span
          key={p}
          title={p}
          className="flex max-w-60 items-center gap-1.5 rounded-full border border-border bg-muted/40 py-0.5 pl-2 pr-1.5 text-[12px] text-foreground/80"
        >
          <Icon icon={Icons.attach} size={11} className="shrink-0 text-muted-foreground" />
          <span className="truncate">{fileName(p)}</span>
          {onRemove && (
            <button
              type="button"
              aria-label={`Remove ${fileName(p)}`}
              onClick={() => onRemove(p)}
              className="shrink-0 rounded-full p-0.5 text-muted-foreground/60 hover:bg-muted hover:text-foreground"
            >
              <Icon icon={Icons.close} size={9} />
            </button>
          )}
        </span>
      ))}
    </div>
  );
}
