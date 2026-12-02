import { useState } from "react";
import { CollapsibleSection } from "@/components/CollapsibleSection";
import { Icon, Icons } from "@/components/icons";
import { Button } from "@/components/ui/button";
import { IntegrationLogo } from "@/integrations/logos";
import { LlmSearchDialog } from "@/components/LlmSearchDialog";
import { ConfirmDialog } from "@/components/ConfirmDialog";
import { cn } from "@/lib/utils";
import { runInNewTerminal } from "@/lib/terminal";
import { useIntegrations } from "@/lib/integrations";
import {
  useLlms,
  fmtGb,
  llmsRun,
  llmsStop,
  llmsDownload,
  llmsEndpoint,
  type HardwareSpecs,
  type RecommendedModel,
} from "@/integrations/llms/useLlms";

// Path to the bundled even MCP (written by the app on first run) so a local
// model driving a terminal can use Even's tools.
const EVEN_MCP = "$HOME/.even/even-browser/even-browser.mjs";

const GOOSE_INSTALL =
  'echo "Goose is not installed. Install it once: curl -fsSL https://github.com/block/goose/releases/download/stable/download_cli.sh | bash"; echo "then click the terminal button again."; exec $SHELL';

// Build the one-liner that opens a Goose session driven by the local model.
// `clear` runs on the success path so the pane lands straight on the session,
// not the long launch line + prompt the interactive shell echoes. Even's MCP is
// attached only for capable models: it injects ~15k tokens of tool schemas, which
// buries a small model's context (a tiny model then just parrots the prompt). If
// Goose isn't installed, the install path runs first (exec $SHELL), so its message
// stays visible and the clear never runs.
function gooseCommand(env: string, attachMcp: boolean): string {
  // --no-profile: skip the user's own Goose extensions. With them loaded the base
  // prompt alone can pass 32k tokens and every request fails with a context error.
  const ext = ` --no-profile --with-builtin developer${attachMcp ? ` --with-extension "node ${EVEN_MCP}"` : ""}`;
  return `command -v goose >/dev/null 2>&1 || { ${GOOSE_INSTALL}; }; clear; ${env} goose session${ext}`;
}

const BACKEND_LABEL: Record<string, string> = {
  metal: "Metal",
  cuda: "CUDA",
  vulkan: "Vulkan",
  rocm: "ROCm",
  cpu: "CPU",
};

const TAG_CLASS: Record<string, string> = {
  fast: "border-success/40 text-success",
  ok: "border-warning/40 text-warning",
  slow: "border-border text-muted-foreground",
};

// Context window as a compact token count: 8192 -> "8k", 32768 -> "32k".
const fmtCtx = (n?: number): string => (n && n > 0 ? `${Math.round(n / 1024)}k` : "");

function SpecRow({ label, value }: { label: string; value?: string }) {
  return (
    <div className="flex items-center justify-between gap-2 px-1 text-[11px]">
      <span className="min-w-0 truncate text-foreground/80">{label}</span>
      {value && <span className="shrink-0 text-muted-foreground">{value}</span>}
    </div>
  );
}

function gpuMemory(g: HardwareSpecs["gpus"][number], hw: HardwareSpecs): string {
  if (g.vram_mb) return `${fmtGb(g.vram_mb)} VRAM`;
  if (g.vendor === "Apple" && hw.gpu_budget_mb) return `~${fmtGb(hw.gpu_budget_mb)} usable`;
  return g.vendor;
}

// Native Even LLMs surface in the left sidebar (mounts only when the integration
// is enabled): host hardware summary, available backends, engine status, and the
// models recommended for this machine with download / run / stop.
export function LlmsSection() {
  const { items } = useIntegrations();
  const enabled = items.some((i) => i.id === "llms" && i.enabled);
  const { status, hardware, models, custom, progress, runningIds, refresh } = useLlms(enabled);
  const [busy, setBusy] = useState<string | null>(null);
  const [searchOpen, setSearchOpen] = useState(false);
  const [gooseWarn, setGooseWarn] = useState<{ name: string; launch: () => void } | null>(null);
  if (!enabled) return null;

  const logo = <IntegrationLogo id="llms" size={14} className="shrink-0" />;

  const act = async (id: string, fn: () => Promise<unknown>) => {
    setBusy(id);
    try {
      await fn();
    } catch {
      /* surfaces on next refresh */
    } finally {
      setBusy(null);
      refresh();
    }
  };

  // Size/capability of a model id (catalog or custom), for the agent-terminal guard.
  const modelMeta = (id: string) => {
    const m = models.find((x) => x.id === id);
    if (m) return { paramsB: parseFloat(m.params) || 0, ctx: m.recommendation.ctx, tools: m.tools, name: m.name };
    const c = custom.find((x) => x.id === id);
    // Custom (searched) model: estimate billions of params from its Q4-ish file
    // size; ctx is the real per-machine window the backend will run it with.
    if (c) return { paramsB: c.size / 1e9 / 0.55, ctx: c.ctx ?? 8192, tools: true, name: c.name };
    return { paramsB: 0, ctx: 0, tools: false, name: id };
  };

  // Open a Goose terminal driven by a local model. Warn for models too small to
  // act as an agent, and only attach Even's MCP to capable, long-context models
  // (the tool schemas would otherwise bury a small model's context).
  const openGooseTerminal = async (id: string) => {
    const meta = modelMeta(id);
    // Only genuinely capable, long-context models get Even's full toolset. Even's
    // MCP injects ~15k tokens of tool schemas, and Goose's own base prompt is ~12k,
    // so a ~32k window is the floor for leaving any room for the conversation.
    const attachMcp = meta.tools && meta.paramsB >= 7 && meta.ctx > 32768; // at exactly 32k, Even's tools made a 7B take ~2 min per reply
    const launch = async () => {
      const run = await llmsRun(id); // ensure running; base_url has no /v1 (Goose adds it)
      const ep = await llmsEndpoint(id);
      const env = `GOOSE_PROVIDER=openai GOOSE_MODEL=${id} OPENAI_HOST=${run.base_url} OPENAI_API_KEY=${ep.api_key}`;
      runInNewTerminal(gooseCommand(env, attachMcp));
    };
    if (!meta.tools || meta.paramsB < 3) {
      setGooseWarn({ name: meta.name, launch });
      return;
    }
    await launch();
  };

  // Which models to show: running + downloaded always, plus the best few
  // not-yet-downloaded runnable ones. Keeps the panel from listing all 22.
  const runnable = models.filter((m) => m.recommendation.runnable !== "no");
  const tagRank: Record<string, number> = { fast: 0, ok: 1, slow: 2, no: 3 };
  const score = (m: RecommendedModel) =>
    (m.downloaded || runningIds.has(m.id) ? -10 : 0) + tagRank[m.recommendation.tag];
  const shown = [...runnable]
    .sort((a, b) => score(a) - score(b) || a.size_gb - b.size_gb)
    .filter((m, i) => m.downloaded || runningIds.has(m.id) || i < 8);

  const modelRow = (m: RecommendedModel) => {
    const running = runningIds.has(m.id);
    const prog = progress[m.id];
    // Show progress from the live event stream, not just while our own click is
    // in flight (`busy`), so a download keeps showing its % across re-renders.
    const downloading = !m.downloaded && !running && (busy === m.id || (!!prog && !prog.done));
    const pct = prog && prog.total > 0 ? Math.round((prog.received / prog.total) * 100) : null;
    const tag = m.recommendation.tag;

    let action: React.ReactNode;
    if (running) {
      action = (
        <div className="flex items-center gap-1">
          <button
            title="Open a terminal agent driven by this model"
            onClick={() => act(m.id, () => openGooseTerminal(m.id))}
            disabled={busy === m.id}
            className="rounded border border-border p-0.5 text-muted-foreground hover:text-foreground disabled:opacity-50"
          >
            <Icon icon={Icons.terminal} size={11} />
          </button>
          <button
            onClick={() => act(m.id, () => llmsStop(m.id))}
            disabled={busy === m.id}
            className="rounded border border-border px-1.5 py-0.5 text-[9px] text-muted-foreground hover:text-foreground disabled:opacity-50"
          >
            Stop
          </button>
        </div>
      );
    } else if (m.downloaded) {
      action = (
        <button
          onClick={() => act(m.id, () => llmsRun(m.id))}
          disabled={busy === m.id}
          className="rounded border border-primary/50 bg-primary/10 px-1.5 py-0.5 text-[9px] font-medium text-primary hover:bg-primary/20 disabled:opacity-50"
        >
          {busy === m.id ? "…" : "Run"}
        </button>
      );
    } else {
      action = (
        <button
          onClick={() => act(m.id, () => llmsDownload(m.id))}
          disabled={busy === m.id}
          className="rounded border border-border px-1.5 py-0.5 text-[9px] text-muted-foreground hover:text-foreground disabled:opacity-50"
        >
          {downloading ? (pct != null ? `${pct}%` : "…") : `Get ${m.size_gb.toFixed(1)}G`}
        </button>
      );
    }

    return (
      <div key={m.id} className="flex items-center gap-1.5 px-1 py-0.5 text-[11px]">
        <span
          className={cn(
            "h-1.5 w-1.5 shrink-0 rounded-full",
            running ? "bg-success" : m.downloaded ? "bg-primary/60" : "bg-muted-foreground/30"
          )}
        />
        <span className="min-w-0 flex-1 truncate text-foreground/80" title={m.desc || m.name}>
          {m.name}
        </span>
        {m.tools && (
          <span className="shrink-0 rounded bg-muted px-1 text-[8px] uppercase text-muted-foreground" title="Supports tool calling">
            tools
          </span>
        )}
        {m.recommendation.ctx > 0 && (
          <span
            className="shrink-0 tabular-nums text-[8px] text-muted-foreground"
            title={`Runs with a ${m.recommendation.ctx.toLocaleString()}-token context window`}
          >
            {fmtCtx(m.recommendation.ctx)}
          </span>
        )}
        <span
          className={cn(
            "shrink-0 rounded border px-1 text-[8px] font-medium uppercase leading-[14px]",
            TAG_CLASS[tag] ?? "border-border text-muted-foreground"
          )}
          title={m.recommendation.note}
        >
          {tag}
        </span>
        {action}
      </div>
    );
  };

  // Downloaded custom (searched) models not already in the recommended list.
  const shownIds = new Set(shown.map((m) => m.id));
  const customShown = custom.filter((c) => !shownIds.has(c.id));

  // Active downloads not yet represented by a recommended/installed row: a model
  // still downloading, e.g. one started from the search dialog which the user has
  // since closed. Progress is keyed by the sanitized file id the backend emits.
  // (The engine has its own status line below, so exclude it.)
  const customIds = new Set(custom.map((c) => c.id));
  const pending = Object.entries(progress)
    .filter(
      ([id, p]) =>
        p && !p.done && id !== "engine" && !shownIds.has(id) && !customIds.has(id) && !runningIds.has(id)
    )
    .map(([id, p]) => ({ id, pct: p.total > 0 ? Math.round((p.received / p.total) * 100) : null }));

  // Engine (llama.cpp) download progress, shown inline on its status row.
  const engineProg = progress["engine"];
  const enginePct =
    engineProg && !engineProg.done && engineProg.total > 0
      ? Math.round((engineProg.received / engineProg.total) * 100)
      : null;
  const engineDownloading = !!engineProg && !engineProg.done && !status?.engine_downloaded;

  return (
    <>
    <CollapsibleSection
      icon={Icons.globe}
      iconNode={logo}
      label="LLMs"
      defaultOpen={false}
      action={
        <Button
          variant="ghost"
          size="icon-sm"
          className="h-5 w-5"
          title="Search Hugging Face for more models"
          onClick={() => setSearchOpen(true)}
        >
          <Icon icon={Icons.search} size={13} />
        </Button>
      }
    >
      {!hardware ? (
        <div className="px-1 py-1.5 text-[11px] text-muted-foreground">Detecting hardware…</div>
      ) : (
        <div className="flex flex-col gap-2 py-1">
          <div className="flex flex-col gap-0.5">
            <SpecRow label={hardware.cpu_model || "Processor"} value={`${hardware.cpu_physical_cores} cores`} />
            <SpecRow label="Memory" value={fmtGb(hardware.ram_total_mb)} />
            {hardware.gpus.map((g, i) => (
              <SpecRow key={`${g.name}-${i}`} label={g.name} value={gpuMemory(g, hardware)} />
            ))}
          </div>

          <div className="flex flex-wrap items-center gap-1 px-1">
            {hardware.backends.map((b) => (
              <span
                key={b}
                className={cn(
                  "rounded border px-1 text-[9px] font-medium leading-[14px]",
                  b !== "cpu"
                    ? "border-primary/50 bg-primary/10 text-primary"
                    : "border-border text-muted-foreground"
                )}
              >
                {BACKEND_LABEL[b] ?? b}
              </span>
            ))}
          </div>

          <div className="flex items-center gap-1.5 px-1 text-[11px]">
            <span
              className={cn(
                "h-1.5 w-1.5 shrink-0 rounded-full",
                status?.engine_downloaded
                  ? "bg-success"
                  : engineDownloading
                    ? "animate-pulse bg-warning"
                    : "bg-muted-foreground/40"
              )}
            />
            <span className="min-w-0 flex-1 truncate text-muted-foreground">
              {status?.engine_downloaded
                ? "Engine ready"
                : engineDownloading
                  ? "Downloading inference engine…"
                  : "Inference engine installs on first run"}
            </span>
            {engineDownloading && (
              <span className="shrink-0 tabular-nums text-[9px] text-muted-foreground">
                {enginePct != null ? `${enginePct}%` : "…"}
              </span>
            )}
          </div>

          {/* Recommended models for this machine. */}
          <div className="mt-0.5 flex flex-col">
            <div className="px-1 pb-0.5 text-[9px] font-semibold uppercase tracking-wide text-muted-foreground/70">
              Recommended for you
            </div>
            {shown.length === 0 ? (
              <div className="px-1 py-1 text-[11px] text-muted-foreground">No models fit this machine.</div>
            ) : (
              shown.map(modelRow)
            )}
          </div>

          {/* Active downloads (e.g. started from the search dialog, still running
              after it was closed) that aren't yet an installed/recommended row. */}
          {pending.length > 0 && (
            <div className="mt-0.5 flex flex-col">
              <div className="px-1 pb-0.5 text-[9px] font-semibold uppercase tracking-wide text-muted-foreground/70">
                Downloading
              </div>
              {pending.map((d) => (
                <div key={d.id} className="flex items-center gap-1.5 px-1 py-0.5 text-[11px]">
                  <span className="h-1.5 w-1.5 shrink-0 animate-pulse rounded-full bg-warning" />
                  <span className="min-w-0 flex-1 truncate text-foreground/80" title={d.id}>
                    {d.id}
                  </span>
                  <span className="shrink-0 tabular-nums text-[9px] text-muted-foreground">
                    {d.pct != null ? `${d.pct}%` : "…"}
                  </span>
                </div>
              ))}
            </div>
          )}

          {/* Custom models the user downloaded via search. */}
          {customShown.length > 0 && (
            <div className="mt-0.5 flex flex-col">
              <div className="px-1 pb-0.5 text-[9px] font-semibold uppercase tracking-wide text-muted-foreground/70">
                Your downloads
              </div>
              {customShown.map((c) => {
                const running = runningIds.has(c.id);
                return (
                  <div key={c.id} className="flex items-center gap-1.5 px-1 py-0.5 text-[11px]">
                    <span
                      className={cn(
                        "h-1.5 w-1.5 shrink-0 rounded-full",
                        running ? "bg-success" : "bg-primary/60"
                      )}
                    />
                    <span className="min-w-0 flex-1 truncate text-foreground/80" title={c.file}>
                      {c.name}
                    </span>
                    {!!c.ctx && c.ctx > 0 && (
                      <span
                        className="shrink-0 tabular-nums text-[8px] text-muted-foreground"
                        title={`Runs with a ${c.ctx.toLocaleString()}-token context window`}
                      >
                        {fmtCtx(c.ctx)}
                      </span>
                    )}
                    {running && (
                      <button
                        title="Open a terminal agent driven by this model"
                        onClick={() => act(c.id, () => openGooseTerminal(c.id))}
                        disabled={busy === c.id}
                        className="rounded border border-border p-0.5 text-muted-foreground hover:text-foreground disabled:opacity-50"
                      >
                        <Icon icon={Icons.terminal} size={11} />
                      </button>
                    )}
                    <button
                      onClick={() =>
                        act(c.id, () => (running ? llmsStop(c.id) : llmsRun(c.id)))
                      }
                      disabled={busy === c.id}
                      className={cn(
                        "rounded border px-1.5 py-0.5 text-[9px] disabled:opacity-50",
                        running
                          ? "border-border text-muted-foreground hover:text-foreground"
                          : "border-primary/50 bg-primary/10 font-medium text-primary hover:bg-primary/20"
                      )}
                    >
                      {busy === c.id ? "…" : running ? "Stop" : "Run"}
                    </button>
                  </div>
                );
              })}
            </div>
          )}
        </div>
      )}
    </CollapsibleSection>
    {searchOpen && (
      <LlmSearchDialog
        onClose={() => setSearchOpen(false)}
        progress={progress}
        runningIds={runningIds}
        onChanged={refresh}
      />
    )}
    {gooseWarn && (
      <ConfirmDialog
        title="Small model for an agent"
        message={`${gooseWarn.name} is small to drive an agent terminal. Models under about 3B, or without tool calling, tend to parrot the prompt and run out of context once tools load. For good results use a 7B or larger model (the recommended list marks these). Open a terminal with it anyway? It will start without Even's tools attached, to save context.`}
        confirmLabel="Open anyway"
        destructive={false}
        onConfirm={() => gooseWarn.launch()}
        onClose={() => setGooseWarn(null)}
      />
    )}
    </>
  );
}
