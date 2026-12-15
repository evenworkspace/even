import { useEffect, useState } from "react";
import { Icon, Icons } from "@/components/icons";
import { Button } from "@/components/ui/button";
import { useEscape, useOverlay } from "@/lib/overlay";
import { agentCan, agentLabel } from "@/lib/codingAgents";
import type { AgentRunDto } from "@/lib/agentRuns";
import {
  ANYWHERE,
  folderLabel,
  helperPermsCatalog,
  helperPermsSet,
  toggleGroup,
  toRequest,
  type HelperPerms,
  type HelperPresetId,
  type PermsCatalog,
  type PermsRequest,
} from "@/lib/helperPerms";
import { plainError } from "@/lib/plainError";

// Widen or narrow what a running helper may touch. Every change is saved at
// once (the backend validates it and relabels the preset). Claude Code
// follows on its next tool call; Codex and OpenCode set their sandbox when
// they start, so for them a change lands on the next resume.
export function HelperPermsDialog({ run, onClose }: { run: AgentRunDto; onClose: () => void }) {
  useOverlay(true);
  useEscape(onClose);
  const [perms, setPerms] = useState<HelperPerms | null>(run.perms ?? null);
  const [catalog, setCatalog] = useState<PermsCatalog | null>(null);
  const [folder, setFolder] = useState("");
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    void helperPermsCatalog().then(setCatalog).catch(() => {});
  }, []);

  const save = async (req: PermsRequest) => {
    setBusy(true);
    setError("");
    try {
      setPerms(await helperPermsSet(run.run_id, req));
    } catch (e) {
      setError(plainError(e));
    } finally {
      setBusy(false);
    }
  };

  if (!perms) return null;
  const change = (c: Partial<PermsRequest>) => void save(toRequest(perms, c));
  const asksInPane = !agentCan(run.agent_id, "chat");
  const restartNote = run.agent_id === "codex" || run.agent_id === "opencode";
  const label = (f: string) => folderLabel(f, run.cwd);
  const addFolder = (kind: "read" | "write") => {
    const f = folder.trim();
    if (!f) return;
    setFolder("");
    if (kind === "read") change({ read: [...perms.read, f] });
    else change({ write: [...perms.write, f], read: [...perms.read, f] });
  };
  const removeFolder = (kind: "read" | "write", f: string) =>
    change(kind === "read" ? { read: perms.read.filter((x) => x !== f) } : { write: perms.write.filter((x) => x !== f) });

  const chips = (kind: "read" | "write", list: string[]) =>
    list.length === 0 ? (
      <span className="text-[11px] text-muted-foreground">{kind === "write" ? "Nothing (read only)" : "Nothing"}</span>
    ) : (
      list.map((f) => (
        <span
          key={kind + f}
          title={f === ANYWHERE ? "Anywhere on disk, except credential files" : f}
          className="flex max-w-full items-center gap-1 rounded-md border border-border bg-muted/40 px-1.5 py-0.5 text-[11px] text-foreground"
        >
          <span className="truncate">{label(f)}</span>
          <button
            onClick={() => removeFolder(kind, f)}
            disabled={busy}
            title="Remove"
            className="rounded text-muted-foreground hover:text-destructive"
          >
            <Icon icon={Icons.close} size={10} />
          </button>
        </span>
      ))
    );

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 backdrop-blur-sm"
      onMouseDown={onClose}
    >
      <div
        data-even-private="helper-permissions"
        className="flex w-[460px] max-w-[92vw] flex-col overflow-hidden rounded-xl border border-border bg-popover shadow-2xl"
        onMouseDown={(e) => e.stopPropagation()}
      >
        <div className="flex items-center gap-2 border-b border-border px-3 py-2.5">
          <span className="text-sm font-medium text-foreground">Permissions</span>
          <span className="min-w-0 truncate text-[11px] text-muted-foreground" title={run.task}>
            {run.task || run.identity}
          </span>
          <button
            onClick={onClose}
            className="ml-auto rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground"
          >
            <Icon icon={Icons.close} size={14} />
          </button>
        </div>

        <div className="flex max-h-[70vh] flex-col gap-3 overflow-y-auto p-4 text-[11px] text-muted-foreground">
          <div className="flex flex-col gap-1.5">
            Preset
            <div className="flex flex-wrap gap-1.5">
              {(catalog?.presets ?? []).map((p) => (
                <button
                  key={p.id}
                  title={p.description}
                  disabled={busy}
                  onClick={() => void save({ preset: p.id as HelperPresetId })}
                  className={
                    "rounded-md border px-2.5 py-1 text-xs font-medium transition-colors " +
                    (perms.preset === p.id
                      ? "border-primary bg-primary/10 text-foreground"
                      : "border-border text-muted-foreground hover:bg-accent hover:text-accent-foreground")
                  }
                >
                  {p.label}
                </button>
              ))}
              {perms.preset === "custom" && (
                <span className="self-center rounded-md bg-muted px-2 py-1 text-xs text-foreground">Custom</span>
              )}
            </div>
          </div>

          <div className="flex flex-col gap-1.5">
            Can edit
            <div className="flex flex-wrap gap-1">{chips("write", perms.write)}</div>
          </div>
          <div className="flex flex-col gap-1.5">
            Can read
            <div className="flex flex-wrap gap-1">{chips("read", perms.read)}</div>
          </div>
          <div className="flex items-center gap-1.5">
            <input
              value={folder}
              onChange={(e) => setFolder(e.target.value)}
              placeholder="Folder path, or * for anywhere"
              className="min-w-0 flex-1 rounded border border-border bg-background px-2 py-1 text-xs text-foreground outline-none"
            />
            <Button variant="outline" size="sm" disabled={busy || !folder.trim()} onClick={() => addFolder("read")}>
              Add to read
            </Button>
            <Button variant="outline" size="sm" disabled={busy || !folder.trim()} onClick={() => addFolder("write")}>
              Add to edit
            </Button>
          </div>

          <div className="flex flex-wrap gap-x-4 gap-y-1.5">
            <label className="flex items-center gap-1.5 text-foreground/90">
              <input
                type="checkbox"
                checked={perms.network}
                disabled={busy}
                onChange={(e) => change({ network: e.target.checked })}
                className="h-3.5 w-3.5 accent-primary"
              />
              Web access
            </label>
            <label className="flex items-center gap-1.5 text-foreground/90">
              <input
                type="checkbox"
                checked={perms.shell}
                disabled={busy}
                onChange={(e) => change({ shell: e.target.checked })}
                className="h-3.5 w-3.5 accent-primary"
              />
              Shell commands
            </label>
          </div>

          <div className="flex flex-col gap-1.5">
            Even tools
            <div className="grid grid-cols-2 gap-x-4 gap-y-1">
              {(catalog?.groups ?? []).map((g) => (
                <label key={g.id} className="flex items-center gap-1.5 text-foreground/90">
                  <input
                    type="checkbox"
                    checked={perms.tools.includes(g.id)}
                    disabled={busy}
                    onChange={() => change({ tools: toggleGroup(perms.tools, g.id) })}
                    className="h-3.5 w-3.5 accent-primary"
                  />
                  <span className="first-letter:uppercase">{g.label}</span>
                </label>
              ))}
            </div>
          </div>

          <p className="leading-relaxed">
            Anything outside these asks you first. Saved keys and passwords stay in Even either way:
            the agent can use them through Even but never sees them.
            {restartNote && " This agent picks up changes the next time it is resumed."}
            {asksInPane &&
              ` Even can only enforce the Even tools for ${agentLabel(run.agent_id)}. It asks in its own pane before it edits or runs commands.`}
          </p>
          {error && <p className="text-destructive">{error}</p>}
        </div>
      </div>
    </div>
  );
}
