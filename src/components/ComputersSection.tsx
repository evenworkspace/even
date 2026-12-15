import { useEffect, useState } from "react";
import { CollapsibleSection } from "@/components/CollapsibleSection";
import { ConfirmDialog } from "@/components/ConfirmDialog";
import { Icon, Icons } from "@/components/icons";
import { Button } from "@/components/ui/button";
import { IntegrationLogo } from "@/integrations/logos";
import { cn } from "@/lib/utils";
import { useEscape, useOverlay } from "@/lib/overlay";
import { runInNewTerminal } from "@/lib/terminal";
import { EngineSetup } from "@/components/EngineSetup";
import { useIntegrations } from "@/lib/integrations";
import {
  useComputers,
  computersTemplates,
  computersCreate,
  computersStart,
  computersStop,
  computersDelete,
  computersShellCommand,
  computersGetWindows,
  openComputer,
  stepLabel,
  type Computer,
  type ComputerTemplate,
  type ComputersStatus,
  type ImageProgress,
} from "@/integrations/computers/useComputers";
import { plainError } from "@/lib/plainError";

const ACT = "rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground disabled:opacity-40";

function dot(c: Computer): string {
  if (c.phase === "failed") return "bg-destructive";
  if (c.phase === "preparing") return "bg-primary animate-pulse";
  if (!c.running) return "bg-muted-foreground/40";
  if (c.phase === "ready") return "bg-success";
  if (c.phase === "paused") return "bg-warning";
  if (c.step === "failed") return "bg-destructive";
  return "bg-warning animate-pulse";
}

function phaseText(c: Computer): string {
  if (c.phase === "preparing") return c.step ? c.step.charAt(0).toUpperCase() + c.step.slice(1) : "Preparing";
  if (c.phase === "failed") return "Failed to create";
  if (!c.running) return "Stopped";
  if (c.phase === "booting") return "Booting";
  if (c.phase === "paused") return "Paused";
  if (c.phase === "provisioning") return stepLabel(c.step);
  return "Running";
}

function fmtMb(mb: number): string {
  return mb >= 1024 ? `${(mb / 1024).toFixed(mb % 1024 ? 1 : 0)} GB` : `${mb} MB`;
}

function progressText(p?: ImageProgress): string | null {
  if (!p || p.stage === "done") return null;
  if (p.stage === "error") return p.error || "Download failed";
  if (p.stage === "download") {
    const pct = p.total > 0 ? Math.round((p.received / p.total) * 100) : null;
    return pct != null ? `Downloading image ${pct}%` : "Downloading image";
  }
  if (p.stage === "verify") return "Verifying image";
  if (p.stage === "extract") return "Unpacking image";
  return "Preparing disk";
}

// Native Even Computer surface in the left sidebar (mounts only when the
// integration is enabled): the user's virtual computers with start / stop /
// open / shell, and a "New computer" launcher.
export function ComputersSection() {
  const { items } = useIntegrations();
  const enabled = items.some((i) => i.id === "computers" && i.enabled);
  const { status, computers, progress, refresh } = useComputers(enabled);
  const [busy, setBusy] = useState<string | null>(null);
  const [newOpen, setNewOpen] = useState(false);
  const [confirmDel, setConfirmDel] = useState<Computer | null>(null);
  const [error, setError] = useState<string | null>(null);
  if (!enabled) return null;

  const act = async (id: string, fn: () => Promise<unknown>) => {
    setBusy(id);
    setError(null);
    try {
      await fn();
    } catch (e) {
      setError(plainError(e));
    } finally {
      setBusy(null);
      refresh();
    }
  };

  const openShell = async (c: Computer) => {
    try {
      runInNewTerminal(await computersShellCommand(c.id));
    } catch (e) {
      setError(plainError(e));
    }
  };

  const logo = <IntegrationLogo id="computers" size={15} className="shrink-0" />;
  const missing = status && !status.qemu_installed;
  const dl = Object.values(progress).find((p) => p.stage !== "done" && p.stage !== "error");

  return (
    <CollapsibleSection
      icon={Icons.apps}
      iconNode={logo}
      label="Computers"
      aliases={["Even Computer", "Computer"]}
      count={computers.length || undefined}
      defaultOpen={false}
      action={
        !missing && (
          <button title="New computer" className={ACT} onClick={() => setNewOpen(true)}>
            <Icon icon={Icons.folderPlus} size={12} />
          </button>
        )
      }
    >
      {missing && (
        <EngineSetup
          about="A whole separate computer inside Even: Linux, Windows or a phone. It needs a free program called QEMU."
          ask="Please install QEMU on this computer so I can use Computers in Even, and tell me if you need anything from me."
          command={status.install_hint}
        />
      )}
      {!missing && computers.length === 0 && !dl && (
        <button
          onClick={() => setNewOpen(true)}
          className="flex w-full items-center gap-1.5 rounded px-1 py-1 text-left text-[11px] text-muted-foreground hover:bg-accent/40 hover:text-foreground"
        >
          <Icon icon={Icons.folderPlus} size={12} />
          New computer (Kali Linux, …)
        </button>
      )}
      {dl && (
        <div className="px-1 py-1 text-[11px] text-muted-foreground">
          <div>{progressText(dl)}</div>
          {dl.stage === "download" && dl.total > 0 && (
            <div className="mt-1 h-1 overflow-hidden rounded bg-muted">
              <div className="h-full bg-primary" style={{ width: `${(dl.received / dl.total) * 100}%` }} />
            </div>
          )}
        </div>
      )}
      {computers.map((c) => (
        <div key={c.id} className="group/pc flex items-start gap-1.5 rounded px-1 py-1 text-[11px] hover:bg-accent/40">
          <span className="mt-[5px] flex w-[11px] shrink-0 justify-center" title={phaseText(c)}>
            <span className={cn("h-2 w-2 rounded-full", dot(c))} />
          </span>
          <button
            className="min-w-0 flex-1 text-left leading-tight"
            onClick={() => openComputer(c.id)}
            title="Open this computer's screen"
          >
            <div className="truncate text-foreground/90">{c.name}</div>
            <div className="truncate text-[10px] text-muted-foreground">
              {phaseText(c)}
              {c.kind === "ios" ? " · iOS Simulator" : c.kind === "android" ? " · Android Emulator" : ` · ${c.cpus} CPU · ${fmtMb(c.memory_mb)}`}
            </div>
          </button>
          <div className="flex shrink-0 items-center opacity-60 group-hover/pc:opacity-100">
            {c.phase === "preparing" || c.phase === "failed" ? null : c.running ? (
              <>
                <button title="Open a shell in this computer" className={ACT} onClick={() => openShell(c)}>
                  <Icon icon={Icons.terminal} size={12} />
                </button>
                <button
                  title="Shut down"
                  className={ACT}
                  disabled={busy === c.id}
                  onClick={() => act(c.id, () => computersStop(c.id))}
                >
                  <Icon icon={Icons.pause} size={12} />
                </button>
              </>
            ) : (
              <button
                title="Start"
                className={ACT}
                disabled={busy === c.id}
                onClick={() =>
                  act(c.id, async () => {
                    await computersStart(c.id);
                    openComputer(c.id);
                  })
                }
              >
                <Icon icon={Icons.play} size={12} />
              </button>
            )}
            <button title="Delete" className={ACT} disabled={busy === c.id} onClick={() => setConfirmDel(c)}>
              <Icon icon={Icons.trash} size={12} />
            </button>
          </div>
        </div>
      ))}
      {error && <p className="px-1 py-1 text-[10px] text-destructive">{error}</p>}
      {newOpen && (
        <NewComputerDialog
          accel={status?.accel}
          status={status}
          onClose={() => setNewOpen(false)}
          onCreated={(c) => {
            refresh();
            openComputer(c.id);
          }}
        />
      )}
      {confirmDel && (
        <ConfirmDialog
          title={`Delete ${confirmDel.name}?`}
          message="This shuts the computer down and deletes its disk. Everything inside it is lost. The downloaded base image is kept for the next computer."
          confirmLabel="Delete"
          onClose={() => setConfirmDel(null)}
          onConfirm={() => {
            const c = confirmDel;
            act(c.id, () => computersDelete(c.id));
          }}
        />
      )}
    </CollapsibleSection>
  );
}

function NewComputerDialog({
  accel,
  status,
  onClose,
  onCreated,
}: {
  accel?: string;
  status: ComputersStatus | null;
  onClose: () => void;
  onCreated: (c: Computer) => void;
}) {
  useOverlay(true);
  useEscape(() => void (!creating && onClose()));
  const [templates, setTemplates] = useState<ComputerTemplate[]>([]);
  const [tpl, setTpl] = useState("kali");
  const [name, setName] = useState("");
  const [cpus, setCpus] = useState(4);
  const [mem, setMem] = useState(4096);
  const [disk, setDisk] = useState(40);
  const [desktop, setDesktop] = useState(true);
  const [creating, setCreating] = useState(false);
  const [err, setErr] = useState<string | null>(null);

  useEffect(() => {
    computersTemplates()
      .then((t) => {
        setTemplates(t);
        const k = t.find((x) => x.id === "kali") ?? t[0];
        if (k) {
          setTpl(k.id);
          setCpus(k.defaults.cpus);
          setMem(k.defaults.memoryMb);
          setDisk(k.defaults.diskGb);
        }
      })
      .catch(() => {});
  }, []);

  const create = async () => {
    setCreating(true);
    setErr(null);
    try {
      const c = await computersCreate({
        template: tpl,
        name: name.trim() || undefined,
        cpus,
        memory_mb: mem,
        disk_gb: disk,
        desktop,
      });
      onCreated(c);
      onClose();
    } catch (e) {
      setErr(plainError(e));
      setCreating(false);
    }
  };

  const t = templates.find((x) => x.id === tpl);
  const isWindows = t?.kind === "windows";
  const isPhone = t?.kind === "ios" || t?.kind === "android";
  const unavailable =
    t?.kind === "ios" && status?.ios && !status.ios.available
      ? status.ios.reason
      : t?.kind === "android" && status?.android && !status.android.available
        ? status.android.reason
        : null;
  const win = status?.windows_iso;
  const winBusy = !!win && !win.ready && !!win.stage && win.stage !== "error" && win.stage !== "done";
  const winPct = win?.total ? Math.round(((win.received ?? 0) / win.total) * 100) : null;
  const needIso = isWindows && !win?.ready;
  const field = "w-full rounded-md border border-border bg-background px-2 py-1 text-[12px] text-foreground";

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 backdrop-blur-sm"
      onMouseDown={() => !creating && onClose()}
    >
      <div
        className="flex w-[460px] flex-col overflow-hidden rounded-xl border border-border bg-popover shadow-2xl"
        onMouseDown={(e) => e.stopPropagation()}
      >
        <div className="flex items-center gap-2 border-b border-border px-3 py-2.5">
          <IntegrationLogo id="computers" size={16} />
          <span className="text-sm font-medium text-foreground">New computer</span>
          <button
            onClick={onClose}
            disabled={creating}
            className="ml-auto rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground"
          >
            <Icon icon={Icons.close} size={14} />
          </button>
        </div>
        <div className="space-y-3 px-4 py-4 text-[12px]">
          <div className="grid gap-2">
            {templates.map((x) => (
              <button
                key={x.id}
                onClick={() => {
                  setTpl(x.id);
                  setCpus(x.defaults.cpus);
                  setMem(x.defaults.memoryMb);
                  setDisk(x.defaults.diskGb);
                }}
                className={cn(
                  "rounded-lg border px-3 py-2 text-left",
                  tpl === x.id ? "border-primary/60 bg-primary/10" : "border-border hover:bg-accent/40"
                )}
              >
                <div className="font-medium text-foreground">
                  {x.name} <span className="text-muted-foreground">{x.version}</span>
                </div>
                <div className="mt-0.5 text-[11px] leading-snug text-muted-foreground">{x.summary}</div>
              </button>
            ))}
          </div>
          <label className="block">
            <span className="mb-1 block text-[11px] text-muted-foreground">Name</span>
            <input className={field} placeholder={t?.name ?? "Computer"} value={name} onChange={(e) => setName(e.target.value)} />
          </label>
          {unavailable && <p className="text-[11px] text-destructive">{unavailable}</p>}
          {t?.kind === "android" && status?.android?.available && !status.android.image && (
            <p className="text-[11px] text-muted-foreground">
              The first Android computer installs the emulator and the open-source Android system image (about 1.5 GB).
            </p>
          )}
          {!isPhone && (
          <div className="grid grid-cols-3 gap-2">
            <label className="block">
              <span className="mb-1 block text-[11px] text-muted-foreground">CPUs</span>
              <select className={field} value={cpus} onChange={(e) => setCpus(+e.target.value)}>
                {[1, 2, 4, 6, 8].map((n) => (
                  <option key={n} value={n}>
                    {n}
                  </option>
                ))}
              </select>
            </label>
            <label className="block">
              <span className="mb-1 block text-[11px] text-muted-foreground">Memory</span>
              <select className={field} value={mem} onChange={(e) => setMem(+e.target.value)}>
                {[2048, 4096, 6144, 8192, 12288, 16384].map((n) => (
                  <option key={n} value={n}>
                    {n / 1024} GB
                  </option>
                ))}
              </select>
            </label>
            <label className="block">
              <span className="mb-1 block text-[11px] text-muted-foreground">Disk</span>
              <select className={field} value={disk} onChange={(e) => setDisk(+e.target.value)}>
                {[20, 40, 60, 80, 120].map((n) => (
                  <option key={n} value={n}>
                    {n} GB
                  </option>
                ))}
              </select>
            </label>
          </div>
          )}
          {isWindows && (
            <div className="rounded-lg border border-border px-3 py-2 text-[11.5px] leading-snug text-muted-foreground">
              {win?.ready ? (
                <span className="text-foreground/85">
                  Windows installer is ready{win.path ? `: ${win.path.split("/").pop()}` : ""}.
                </span>
              ) : winBusy ? (
                <>
                  <div className="text-foreground/85">
                    {win?.stage === "link" ? "Getting the download link from Microsoft…" : `Downloading Windows ${winPct ?? 0}%`}
                  </div>
                  {winPct != null && (
                    <div className="mt-1.5 h-1 overflow-hidden rounded bg-muted">
                      <div className="h-full bg-primary" style={{ width: `${winPct}%` }} />
                    </div>
                  )}
                </>
              ) : (
                <>
                  <div className="mb-1.5">
                    Windows needs Microsoft's official installer (about 8 GB, downloaded once). Even gets it from Microsoft's site in
                    its browser. A Windows 11 ISO you download to your Downloads folder is picked up automatically.
                  </div>
                  {win?.stage === "error" && <div className="mb-1.5 text-destructive">{win.error}</div>}
                  <Button size="sm" className="h-6 text-[11px]" onClick={() => computersGetWindows().catch((e) => setErr(plainError(e)))}>
                    Get Windows
                  </Button>
                </>
              )}
            </div>
          )}
          {!isWindows && !isPhone && (
          <label className="flex cursor-pointer items-center gap-2 text-[12px] text-foreground/85">
            <input type="checkbox" checked={desktop} onChange={(e) => setDesktop(e.target.checked)} className="h-3.5 w-3.5" />
            Install a desktop (XFCE). First boot takes a few minutes longer.
          </label>
          )}
          {t && !isPhone && (
            <p className="text-[11px] leading-snug text-muted-foreground">
              Sign in as <span className="font-mono">{t.user}</span> / <span className="font-mono">{t.password}</span>.
              {isWindows ? " Setup runs unattended (about 20-30 minutes)." : ""} Disk space is used only as the
              computer fills it. Acceleration: {accel ?? "auto"}.
            </p>
          )}
          {err && <p className="text-[11px] text-destructive">{err}</p>}
        </div>
        <div className="flex items-center justify-end gap-2 border-t border-border px-3 py-2.5">
          {creating && <span className="mr-auto text-[11px] text-muted-foreground">Creating…</span>}
          <Button variant="ghost" size="sm" onClick={onClose} disabled={creating}>
            Cancel
          </Button>
          <Button size="sm" onClick={create} disabled={creating || needIso || !!unavailable}>
            {creating ? "Creating…" : "Create"}
          </Button>
        </div>
      </div>
    </div>
  );
}
