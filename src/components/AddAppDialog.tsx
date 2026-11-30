import { useState } from "react";
import { Icon, Icons } from "@/components/icons";
import { Button } from "@/components/ui/button";
import { useOverlay } from "@/lib/overlay";

export function AddAppDialog({
  onClose,
  onAdd,
}: {
  onClose: () => void;
  onAdd: (name: string, url: string) => void;
}) {
  const [name, setName] = useState("");
  const [url, setUrl] = useState("");

  // Show over every native webview.
  useOverlay(true);

  const submit = () => {
    if (!url.trim()) return;
    onAdd(name, url);
    onClose();
  };

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 backdrop-blur-sm"
      onMouseDown={onClose}
    >
      <div
        className="flex w-[460px] flex-col overflow-hidden rounded-xl border border-border bg-popover shadow-2xl"
        onMouseDown={(e) => e.stopPropagation()}
      >
        <div className="flex items-center gap-2 border-b border-border px-3 py-2.5">
          <Icon icon={Icons.apps} size={16} className="text-primary" />
          <span className="text-sm font-medium text-foreground">Add app</span>
          <button
            onClick={onClose}
            className="ml-auto rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground"
          >
            <Icon icon={Icons.close} size={14} />
          </button>
        </div>

        <div className="flex flex-col gap-3 p-4">
          <label className="flex flex-col gap-1 text-[11px] text-muted-foreground">
            Name
            <input
              autoFocus
              value={name}
              onChange={(e) => setName(e.target.value)}
              placeholder="e.g. fsa"
              className="h-8 rounded border border-border bg-background px-2 text-sm text-foreground outline-none focus:border-primary"
            />
          </label>
          <label className="flex flex-col gap-1 text-[11px] text-muted-foreground">
            URL
            <input
              value={url}
              onChange={(e) => setUrl(e.target.value)}
              onKeyDown={(e) => {
                if (e.key === "Enter") submit();
              }}
              placeholder="https://..."
              spellCheck={false}
              className="h-8 rounded border border-border bg-background px-2 text-sm text-foreground outline-none focus:border-primary"
            />
          </label>
          <p className="text-[11px] leading-relaxed text-muted-foreground">
            The app loads as a webview with the Even bridge injected, so it can drive the in-app browser.
          </p>
        </div>

        <div className="flex items-center justify-end gap-2 border-t border-border px-3 py-2.5">
          <Button variant="ghost" size="sm" onClick={onClose}>
            Cancel
          </Button>
          <Button size="sm" onClick={submit} disabled={!url.trim()}>
            <Icon icon={Icons.apps} size={13} /> Add app
          </Button>
        </div>
      </div>
    </div>
  );
}
