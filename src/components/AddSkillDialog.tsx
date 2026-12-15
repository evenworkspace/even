import { useState } from "react";
import { Icon, Icons } from "@/components/icons";
import { Button } from "@/components/ui/button";
import { Finder } from "@/components/Finder";
import { useEscape, useOverlay } from "@/lib/overlay";
import type { AgentInfo } from "@/lib/agents";
import { AgentChecks } from "@/components/AddMcpDialog";
import { plainError } from "@/lib/plainError";

const inputCls =
  "h-8 rounded border border-border bg-background px-2 text-sm text-foreground outline-none";

export function AddSkillDialog({
  agents,
  onClose,
  onCreate,
  onImport,
  onOpenDoc,
}: {
  agents: AgentInfo[];
  onClose: () => void;
  onCreate: (name: string, agentIds: string[]) => Promise<string>;
  onImport: (dir: string, agentIds: string[]) => Promise<string>;
  onOpenDoc: (docPath: string) => void;
}) {
  const [mode, setMode] = useState<"create" | "import">("create");
  const [name, setName] = useState("");
  const [dir, setDir] = useState("");
  const [picking, setPicking] = useState(false);
  const [sel, setSel] = useState<Record<string, boolean>>(
    Object.fromEntries(agents.filter((a) => a.present).map((a) => [a.id, true]))
  );
  const [err, setErr] = useState("");
  const [busy, setBusy] = useState(false);

  useOverlay(true);
  useEscape(onClose);

  const canSubmit = mode === "create" ? !!name.trim() : !!dir.trim();

  const submit = async () => {
    if (!canSubmit) return;
    const agentIds = Object.keys(sel).filter((k) => sel[k]);
    setBusy(true);
    setErr("");
    try {
      const doc =
        mode === "create" ? await onCreate(name.trim(), agentIds) : await onImport(dir.trim(), agentIds);
      onClose();
      if (doc) onOpenDoc(doc);
    } catch (e) {
      setErr(plainError(e));
      setBusy(false);
    }
  };

  if (picking)
    return (
      <Finder
        onClose={() => setPicking(false)}
        onPin={(p) => {
          setDir(p);
          setPicking(false);
        }}
      />
    );

  const TabBtn = ({ id, label }: { id: "create" | "import"; label: string }) => (
    <button
      onClick={() => setMode(id)}
      className={
        "flex-1 rounded px-2 py-1 text-[12px] transition " +
        (mode === id ? "bg-primary/10 text-foreground" : "text-muted-foreground hover:text-foreground")
      }
    >
      {label}
    </button>
  );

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
          <Icon icon={Icons.skill} size={16} className="text-primary" />
          <span className="text-sm font-medium text-foreground">Add skill</span>
          <button
            onClick={onClose}
            className="ml-auto rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground"
          >
            <Icon icon={Icons.close} size={14} />
          </button>
        </div>

        <div className="flex flex-col gap-3 p-4">
          <div className="flex gap-1 rounded-md border border-border p-0.5">
            <TabBtn id="create" label="Create new" />
            <TabBtn id="import" label="Import existing" />
          </div>

          {mode === "create" ? (
            <label className="flex flex-col gap-1 text-[11px] text-muted-foreground">
              Name
              <input
                autoFocus
                value={name}
                onChange={(e) => setName(e.target.value)}
                placeholder="e.g. my-skill"
                spellCheck={false}
                className={inputCls}
              />
              <span className="text-[11px] text-muted-foreground">
                Scaffolds a SKILL.md you can edit in the panel. Letters, numbers, - and _ only.
              </span>
            </label>
          ) : (
            <div className="flex flex-col gap-1 text-[11px] text-muted-foreground">
              Skill folder (must contain SKILL.md)
              <div className="flex items-center gap-2">
                <input
                  value={dir}
                  onChange={(e) => setDir(e.target.value)}
                  placeholder="/path/to/skill"
                  spellCheck={false}
                  className={inputCls + " flex-1"}
                />
                <Button variant="outline" size="sm" onClick={() => setPicking(true)}>
                  <Icon icon={Icons.folder} size={13} /> Browse
                </Button>
              </div>
            </div>
          )}

          <div className="flex flex-col gap-1.5">
            <span className="text-[11px] text-muted-foreground">Connect to</span>
            <AgentChecks
              agents={agents}
              selected={sel}
              onToggle={(id) => setSel((s) => ({ ...s, [id]: !s[id] }))}
            />
          </div>
          {err && <p className="text-[11px] leading-relaxed text-destructive">{err}</p>}
        </div>

        <div className="flex items-center justify-end gap-2 border-t border-border px-3 py-2.5">
          <Button variant="ghost" size="sm" onClick={onClose}>
            Cancel
          </Button>
          <Button size="sm" onClick={submit} disabled={busy || !canSubmit}>
            <Icon icon={Icons.skill} size={13} /> {mode === "create" ? "Create" : "Import"}
          </Button>
        </div>
      </div>
    </div>
  );
}
