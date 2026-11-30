import { useEffect, useRef, useState, type ReactNode } from "react";
import { cn } from "@/lib/utils";
import { Icon, Icons } from "@/components/icons";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Separator } from "@/components/ui/separator";
import {
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
} from "@/components/ui/select";
import {
  KEEP_EVERYTHING_DAYS,
  SOURCE_NAMES,
  addDomain,
  agentModelCatalog,
  cleanupApply,
  cleanupDryRun,
  getSettings,
  memorySyncEndpoint,
  normalizeDomain,
  parseMemorySettings,
  relativeTime,
  removeDomain,
  exportMemory,
  setSetting,
  summarizeSync,
  syncForget,
  syncKeyReady,
  syncPull,
  syncPush,
  syncStatus,
  tier2Support,
  toggleSource,
  wipeMemory,
  type AgentModelCatalog,
  type BrowserMode,
  type CleanupProposal,
  type MemorySettings,
  type MemorySyncEndpoint,
  type MemorySyncRun,
  type MemorySyncStatus,
  type SourceName,
  type Tier2AgentSupport,
} from "@/lib/memory";

// Capture controls for Even Memory. Every control reads the loaded settings on
// mount and writes through immediately: optimistic local state, then the call,
// reverting on failure with a small inline error. Nothing is recorded unless a
// source is on.

const SOURCE_LABELS: Record<SourceName, { title: string; note: string }> = {
  terminal: { title: "Terminals", note: "Commands and output from your panes." },
  agent: { title: "Agents", note: "Prompts and replies from your coding agents." },
  todo: { title: "To-dos", note: "Items added or changed on your to-do lists." },
  browser: { title: "Browser", note: "Text from sites you visit, plus when you visit them." },
  folder: { title: "Folders", note: "Files created or changed in your workspaces." },
};

const RETENTION_OPTIONS = [
  { days: 30, label: "30 days" },
  { days: 90, label: "90 days" },
  { days: 365, label: "365 days" },
  { days: KEEP_EVERYTHING_DAYS, label: "Keep everything" },
];

function SectionLabel({ className, children }: { className?: string; children: ReactNode }) {
  return (
    <div className={cn("text-[10px] font-semibold uppercase tracking-wide text-muted-foreground", className)}>
      {children}
    </div>
  );
}

// The codebase has no ui/switch primitive; this matches the one SettingsMenu
// hand-rolls so the two settings surfaces look identical.
function Toggle({
  checked,
  onChange,
  uiId,
  label,
  disabled = false,
}: {
  checked: boolean;
  onChange: (v: boolean) => void;
  uiId: string;
  label: string;
  /** Unavailable rather than merely unset: the caller says why underneath. */
  disabled?: boolean;
}) {
  return (
    <button
      type="button"
      role="switch"
      data-even-ui={uiId}
      aria-checked={checked}
      aria-label={label}
      disabled={disabled}
      onClick={() => onChange(!checked)}
      className={cn(
        "inline-flex h-[18px] w-8 shrink-0 items-center rounded-full transition-colors",
        checked ? "bg-primary" : "bg-muted-foreground/40",
        disabled && "cursor-not-allowed opacity-50",
      )}
    >
      <span
        className={cn(
          "inline-block h-3.5 w-3.5 transform rounded-full bg-white shadow-sm ring-1 ring-black/5 transition-transform",
          checked ? "translate-x-[15px]" : "translate-x-0.5",
        )}
      />
    </button>
  );
}

/** "3 blobs, 40 facts, 5 episodes, 2h ago" for a run that worked, or the plain
 *  reason it did not. Returns null when this half has never run. */
function describeRun(run: MemorySyncRun | null, now: number): string | null {
  if (!run) return null;
  const when = relativeTime(run.at, now);
  if (!run.ok) return `failed ${when}: ${run.error ?? "no reason recorded"}`;
  const what =
    run.blobs === 0
      ? "nothing to send"
      : `${run.facts} fact${run.facts === 1 ? "" : "s"}, ${run.episodes} episode${run.episodes === 1 ? "" : "s"}`;
  return `${when}, ${what}${run.more ? ", more waiting" : ""}`;
}

/** Device ids are uuids and the pane is narrow; the first block is enough to
 *  tell two of the user's machines apart. */
function shortDevice(id: string): string {
  return id.split("-")[0] || id;
}

export default function MemorySettings({ className }: { className?: string }) {
  const [settings, setSettings] = useState<MemorySettings | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [domainDraft, setDomainDraft] = useState("");
  const [domainHint, setDomainHint] = useState<string | null>(null);
  const [forgetOpen, setForgetOpen] = useState(false);
  const [forgetText, setForgetText] = useState("");
  const [forgetBusy, setForgetBusy] = useState(false);
  const [exportBusy, setExportBusy] = useState(false);
  const [exported, setExported] = useState<string | null>(null);

  // ── sync ──────────────────────────────────────────────────────────────────
  const [sync, setSync] = useState<MemorySyncStatus | null>(null);
  const [endpoint, setEndpoint] = useState<MemorySyncEndpoint | null>(null);
  const [keyReady, setKeyReady] = useState(true);
  const [syncBusy, setSyncBusy] = useState(false);
  const [syncNote, setSyncNote] = useState<{ ok: boolean; text: string } | null>(null);
  const [removeOpen, setRemoveOpen] = useState(false);
  const [removeText, setRemoveText] = useState("");
  const [removeBusy, setRemoveBusy] = useState(false);

  // ── distillation executor (WP21) ─────────────────────────────────────────
  const [tier2Agents, setTier2Agents] = useState<Tier2AgentSupport[]>([]);
  const [modelCatalog, setModelCatalog] = useState<AgentModelCatalog[]>([]);
  const [cleanupBusy, setCleanupBusy] = useState(false);
  const [applyBusy, setApplyBusy] = useState(false);
  const [proposal, setProposal] = useState<CleanupProposal | null>(null);
  const [cleanupNote, setCleanupNote] = useState<{ ok: boolean; text: string } | null>(null);

  useEffect(() => {
    let live = true;
    void Promise.all([tier2Support(), agentModelCatalog()]).then(([support, catalog]) => {
      if (!live) return;
      setTier2Agents(support);
      setModelCatalog(catalog);
    });
    return () => {
      live = false;
    };
  }, []);

  const refreshSync = async () => {
    const [status, session] = await Promise.all([syncStatus(), memorySyncEndpoint()]);
    setSync(status);
    setEndpoint(session);
    setKeyReady(session ? await syncKeyReady(session.user_id) : true);
  };

  useEffect(() => {
    let live = true;
    void (async () => {
      const [status, session] = await Promise.all([syncStatus(), memorySyncEndpoint()]);
      const unlocked = session ? await syncKeyReady(session.user_id) : true;
      if (!live) return;
      setSync(status);
      setEndpoint(session);
      setKeyReady(unlocked);
    })();
    return () => {
      live = false;
    };
  }, []);

  // Latest settings for optimistic writers, so two quick changes merge instead
  // of clobbering each other.
  const settingsRef = useRef<MemorySettings | null>(null);
  useEffect(() => {
    settingsRef.current = settings;
  }, [settings]);

  useEffect(() => {
    let live = true;
    void getSettings().then((raw) => {
      if (live) setSettings(parseMemorySettings(raw));
    });
    return () => {
      live = false;
    };
  }, []);

  // Optimistic write: apply locally, persist, and roll back with an inline
  // error if the backend rejects it.
  const apply = async (
    mutate: (s: MemorySettings) => MemorySettings,
    write: (s: MemorySettings) => Promise<boolean>,
  ) => {
    const prev = settingsRef.current;
    if (!prev) return;
    const next = mutate(prev);
    settingsRef.current = next;
    setSettings(next);
    const ok = await write(next);
    if (ok) {
      setError(null);
    } else {
      settingsRef.current = prev;
      setSettings(prev);
      setError("That change did not save. Try again.");
    }
  };

  if (!settings) {
    return <div className={cn("p-3 text-[12px] text-muted-foreground", className)}>Reading your settings...</div>;
  }

  const { sources, browser, retentionDays, pipelineEnabled, terminalAccess, encryptAtRest } =
    settings;
  const activeList = browser.mode === "all_except" ? browser.blocklist : browser.allowlist;

  const retentionOptions = [...RETENTION_OPTIONS];
  if (!RETENTION_OPTIONS.some((o) => o.days === retentionDays)) {
    retentionOptions.push({ days: retentionDays, label: `${retentionDays} days` });
  }

  const onAddDomain = async () => {
    const host = normalizeDomain(domainDraft);
    if (!host) {
      setDomainHint("That does not look like a site. Try example.com.");
      return;
    }
    setDomainDraft("");
    setDomainHint(null);
    await apply(
      (s) => ({
        ...s,
        browser: {
          ...s.browser,
          ...(s.browser.mode === "all_except"
            ? { blocklist: addDomain(s.browser.blocklist, host) }
            : { allowlist: addDomain(s.browser.allowlist, host) }),
        },
      }),
      async (s) => setSetting("browser", s.browser),
    );
  };

  // Push then pull, in that order: publish what this device knows before
  // merging what the others do, so a first sync on a fresh machine does not
  // look like it invented everything it just received.
  const onSyncNow = async () => {
    if (!endpoint) return;
    setSyncBusy(true);
    setSyncNote(null);
    const pushed = await syncPush(endpoint);
    const pulled = await syncPull(endpoint);
    setSyncNote(summarizeSync(pushed, pulled));
    await refreshSync();
    setSyncBusy(false);
  };

  const onRemoveSyncedCopy = async () => {
    if (!endpoint) return;
    setRemoveBusy(true);
    const res = await syncForget(endpoint);
    setRemoveBusy(false);
    if (!res.ok) {
      setSyncNote({ ok: false, text: `The synced copy is still there: ${res.error}` });
      return;
    }
    if (!res.report.cloudCleared) {
      // Local bookkeeping was reset but the blobs are still on the server. Say
      // exactly that; a wipe reported as done when it is not is the failure
      // this whole path exists to avoid.
      setSyncNote({
        ok: false,
        text: `This device stopped tracking the copy, but the server still holds it: ${
          res.report.error ?? "no reason given"
        }. Reconnect and try again.`,
      });
      return;
    }
    setSyncNote({
      ok: true,
      text:
        res.report.blobsDeleted === 0
          ? "There was nothing stored in the cloud."
          : `Deleted ${res.report.blobsDeleted} encrypted blob${res.report.blobsDeleted === 1 ? "" : "s"} from the server. This machine keeps everything it has.`,
    });
    setRemoveOpen(false);
    setRemoveText("");
    await refreshSync();
  };

  const onForget = async () => {
    setForgetBusy(true);
    // The endpoint goes with it when there is one: clearing the local graph
    // while a complete encrypted copy sits in the cloud, openable by a key this
    // machine still holds, is not forgetting anything. Signed out, the result
    // reports the cloud copy as untouched rather than assuming it is gone.
    const res = await wipeMemory(endpoint ?? undefined);
    setForgetBusy(false);
    if (res.ok) {
      setForgetOpen(false);
      setForgetText("");
      setError(null);
    } else if (res.cloud.error) {
      setError(
        "This device was cleared, but the synced copy could not be deleted. Reconnect and try again.",
      );
    } else {
      setError("Nothing was cleared. Try again.");
    }
  };

  return (
    <div className={cn("flex h-full min-h-0 flex-col overflow-y-auto p-3", className)}>
      <div className="text-[13px] font-medium text-foreground">Memory settings</div>
      <p className="mt-0.5 text-[11px] leading-relaxed text-muted-foreground">
        Nothing is recorded unless you turn a source on.
      </p>

      {error && (
        <div
          data-even-ui="memory-setting-error"
          className="mt-2 rounded-md border border-destructive/40 bg-destructive/5 px-3 py-2 text-[11px] text-destructive"
        >
          {error}
        </div>
      )}

      <Separator className="my-3" />

      <SectionLabel>Sources</SectionLabel>
      <div className="mt-2 space-y-2.5">
        {SOURCE_NAMES.map((name) => {
          const meta = SOURCE_LABELS[name];
          return (
            <div key={name} className="flex items-start justify-between gap-3">
              <div className="min-w-0">
                <div className="text-[12px] font-medium text-foreground/90">{meta.title}</div>
                <p className="mt-0.5 text-[11px] leading-relaxed text-muted-foreground">{meta.note}</p>
              </div>
              <Toggle
                checked={sources[name]}
                onChange={(on) =>
                  void apply(
                    (s) => ({ ...s, sources: toggleSource(s.sources, name, on) }),
                    async (s) => setSetting("sources", s.sources),
                  )
                }
                uiId={`memory-setting-source-${name}`}
                label={`${meta.title} capture`}
              />
            </div>
          );
        })}
      </div>

      {sources.browser && (
        <>
          <Separator className="my-3" />
          <SectionLabel>Browser rules</SectionLabel>
          <div className="mt-2 space-y-2.5">
            <div>
              <div className="text-[12px] font-medium text-foreground/90">Capture sites by</div>
              <Select
                value={browser.mode}
                onValueChange={(m) =>
                  void apply(
                    (s) => ({ ...s, browser: { ...s.browser, mode: m as BrowserMode } }),
                    async (s) => setSetting("browser", s.browser),
                  )
                }
              >
                <SelectTrigger
                  data-even-ui="memory-setting-browser-mode"
                  aria-label="Browser capture mode"
                  className="mt-1.5 h-8 text-[12px]"
                >
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="allowlist">Only sites I list</SelectItem>
                  <SelectItem value="all_except">Everything except sites I list</SelectItem>
                </SelectContent>
              </Select>
            </div>

            <div>
              <div className="text-[12px] font-medium text-foreground/90">
                {browser.mode === "all_except" ? "Sites I never capture" : "Sites I allow"}
              </div>
              <div className="mt-1.5 flex flex-wrap items-center gap-1">
                {activeList.length === 0 && (
                  <span className="text-[11px] text-muted-foreground/70">
                    {browser.mode === "all_except"
                      ? "Every site is captured except the built-in protected list."
                      : "No sites listed. Nothing is captured until you add one."}
                  </span>
                )}
                {activeList.map((d) => (
                  <span
                    key={d}
                    className="inline-flex items-center gap-1 rounded-full border border-border/60 px-2 py-0.5 text-[11px] text-foreground/90"
                  >
                    {d}
                    <button
                      type="button"
                      onClick={() =>
                        void apply(
                          (s) => ({
                            ...s,
                            browser: {
                              ...s.browser,
                              ...(s.browser.mode === "all_except"
                                ? { blocklist: removeDomain(s.browser.blocklist, d) }
                                : { allowlist: removeDomain(s.browser.allowlist, d) }),
                            },
                          }),
                          async (s) => setSetting("browser", s.browser),
                        )
                      }
                      data-even-ui={`memory-setting-browser-domain-${d}`}
                      aria-label={`Remove ${d}`}
                      className="text-muted-foreground hover:text-foreground"
                    >
                      <Icon icon={Icons.close} className="size-3" />
                    </button>
                  </span>
                ))}
              </div>

              <form
                className="mt-1.5 flex gap-1.5"
                onSubmit={(e) => {
                  e.preventDefault();
                  void onAddDomain();
                }}
              >
                <Input
                  value={domainDraft}
                  onChange={(e) => setDomainDraft(e.target.value)}
                  placeholder={browser.mode === "all_except" ? "Add a site to exclude" : "Add a site to allow"}
                  data-even-ui="memory-setting-browser-add"
                  className="h-8 flex-1 text-[12px]"
                />
                <Button type="submit" size="sm" className="h-8" data-even-ui="memory-setting-browser-submit">
                  Add
                </Button>
              </form>
              {domainHint && (
                <div className="mt-1 text-[11px] text-amber-600/90 dark:text-amber-400/80">{domainHint}</div>
              )}
              <p className="mt-1.5 text-[11px] leading-relaxed text-muted-foreground">
                Banking, health, government, and password sites on a built-in list are never captured in either
                mode, and cannot be turned off.
              </p>
            </div>
          </div>
        </>
      )}

      <Separator className="my-3" />

      <div className="flex items-start justify-between gap-3">
        <div className="min-w-0">
          <div className="text-[12px] font-medium text-foreground/90">Distillation</div>
          <p className="mt-0.5 text-[11px] leading-relaxed text-muted-foreground">
            Turns what Even records into searchable memories. When off, Even records but does not interpret. It
            only runs while the machine is idle.
          </p>
        </div>
        <Toggle
          checked={pipelineEnabled}
          onChange={(on) =>
            void apply(
              (s) => ({ ...s, pipelineEnabled: on }),
              async (s) => setSetting("pipeline.enabled", s.pipelineEnabled),
            )
          }
          uiId="memory-setting-pipeline"
          label="Distillation"
        />
      </div>

      <Separator className="my-3" />

      {(() => {
        const tier2 = settings.tier2;
        const mode = tier2.mode ?? "off";
        const chosenAgent = tier2.agent ?? "";
        const agentSupport = tier2Agents.find((a) => a.agent === chosenAgent);
        const models = modelCatalog.find((c) => c.agent === chosenAgent)?.models ?? [];
        const refused = tier2Agents.filter((a) => a.installed && !a.supported);
        const cleanupReady = mode !== "off" && (mode !== "agent" || (agentSupport?.supported ?? false));
        const counts = proposal
          ? `${proposal.merges.length} merge${proposal.merges.length === 1 ? "" : "s"}, ${proposal.rewrites.length} rewrite${proposal.rewrites.length === 1 ? "" : "s"}, ${proposal.drops.length} drop${proposal.drops.length === 1 ? "" : "s"}`
          : null;
        const userStatedTouched = proposal
          ? proposal.rewrites.filter((r) => r.user_stated).length + proposal.drops.filter((d) => d.user_stated).length
          : 0;
        return (
          <div>
            <SectionLabel>How memories are distilled</SectionLabel>
            <p className="mt-1.5 text-[11px] leading-relaxed text-muted-foreground">
              By default Even distills with built-in heuristics: nothing captured leaves this machine. Picking a
              coding agent&apos;s model sends captured text, including pages you read and mail you open, to that
              model&apos;s provider. The model runs one-shot with every tool and MCP server disabled, so it can
              read the text and answer, never act.
            </p>
            <div className="mt-2 space-y-2">
              <Select
                value={mode}
                onValueChange={(v) =>
                  void apply(
                    (s) => ({ ...s, tier2: { ...s.tier2, mode: v === "off" ? null : v } }),
                    async (s) => setSetting("tier2.mode", s.tier2.mode),
                  )
                }
              >
                <SelectTrigger
                  data-even-ui="memory-setting-tier2-mode"
                  aria-label="Distillation executor"
                  className="h-8 text-[12px]"
                >
                  <SelectValue />
                </SelectTrigger>
                <SelectContent>
                  <SelectItem value="off">Built-in heuristics only (nothing is sent anywhere)</SelectItem>
                  <SelectItem value="agent">A coding agent&apos;s model</SelectItem>
                  {mode === "local" && <SelectItem value="local">Local model (set up elsewhere)</SelectItem>}
                  {mode === "endpoint" && <SelectItem value="endpoint">Custom endpoint (set up elsewhere)</SelectItem>}
                </SelectContent>
              </Select>

              {mode === "agent" && (
                <>
                  <div className="flex items-center gap-2">
                    <Select
                      value={chosenAgent || undefined}
                      onValueChange={(v) =>
                        void apply(
                          (s) => ({ ...s, tier2: { ...s.tier2, agent: v, model: null } }),
                          async (s) => {
                            const ok = await setSetting("tier2.agent", s.tier2.agent);
                            return ok && (await setSetting("tier2.model", null));
                          },
                        )
                      }
                    >
                      <SelectTrigger
                        data-even-ui="memory-setting-tier2-agent"
                        aria-label="Distillation agent"
                        className="h-8 flex-1 text-[12px]"
                      >
                        <SelectValue placeholder="Choose an agent" />
                      </SelectTrigger>
                      <SelectContent>
                        {tier2Agents
                          .filter((a) => a.supported && a.installed)
                          .map((a) => (
                            <SelectItem key={a.agent} value={a.agent}>
                              {a.agent}
                            </SelectItem>
                          ))}
                      </SelectContent>
                    </Select>
                    <Select
                      value={tier2.model ?? "__auto__"}
                      onValueChange={(v) =>
                        void apply(
                          (s) => ({ ...s, tier2: { ...s.tier2, model: v === "__auto__" ? null : v } }),
                          async (s) => setSetting("tier2.model", s.tier2.model),
                        )
                      }
                    >
                      <SelectTrigger
                        data-even-ui="memory-setting-tier2-model"
                        aria-label="Distillation model"
                        className="h-8 flex-1 text-[12px]"
                        disabled={!chosenAgent}
                      >
                        <SelectValue placeholder="Model" />
                      </SelectTrigger>
                      <SelectContent>
                        {models.map((m) => (
                          <SelectItem key={m.id || "__auto__"} value={m.id || "__auto__"}>
                            {m.label}
                          </SelectItem>
                        ))}
                      </SelectContent>
                    </Select>
                  </div>
                  {refused.length > 0 && (
                    <p
                      data-even-ui="memory-setting-tier2-refused"
                      className="text-[11px] leading-relaxed text-muted-foreground"
                    >
                      {refused.map((a) => `${a.agent} is installed but not offered: ${a.reason ?? "its CLI cannot run with tools disabled"}`).join(" ")}
                    </p>
                  )}
                </>
              )}
            </div>

            <div className="mt-3">
              <div className="text-[12px] font-medium text-foreground/90">Clean up my memory</div>
              <p className="mt-0.5 text-[11px] leading-relaxed text-muted-foreground">
                Asks the model above to review what is already in your memory: entities that are the same thing,
                facts that are page chrome or fragments, and pure noise. You see the full proposal first; nothing
                changes until you apply it, and applied changes mark facts invalid rather than deleting them.
              </p>
              <div className="mt-2 flex items-center gap-2">
                <Button
                  size="sm"
                  variant="outline"
                  className="h-7 text-[11px]"
                  data-even-ui="memory-cleanup-run"
                  disabled={!cleanupReady || cleanupBusy}
                  onClick={() => {
                    setCleanupBusy(true);
                    setCleanupNote(null);
                    setProposal(null);
                    void cleanupDryRun().then((r) => {
                      setCleanupBusy(false);
                      if (r.ok) {
                        setProposal(r.proposal);
                      } else {
                        setCleanupNote({ ok: false, text: r.error });
                      }
                    });
                  }}
                >
                  {cleanupBusy ? "Reviewing your memory..." : "Clean up my memory"}
                </Button>
                {!cleanupReady && (
                  <span className="text-[10.5px] text-muted-foreground">Pick a distillation model first.</span>
                )}
              </div>

              {proposal && (
                <div
                  data-even-ui="memory-cleanup-proposal"
                  className="mt-2 space-y-1.5 rounded-md border border-border/60 px-3 py-2 text-[11px] text-muted-foreground"
                >
                  <div className="text-foreground/90">
                    Proposed: {counts} (scanned {proposal.scanned_entities} entities, {proposal.scanned_facts} facts)
                  </div>
                  {proposal.merges.slice(0, 3).map((m) => (
                    <div key={`${m.from_id}-${m.into_id}`} className="truncate" title={m.reason}>
                      merge &quot;{m.from_name}&quot; into &quot;{m.into_name}&quot;
                    </div>
                  ))}
                  {proposal.rewrites.slice(0, 3).map((r) => (
                    <div key={r.fact_id} className="truncate" title={`${r.old_statement} -> ${r.new_statement}`}>
                      rewrite: {r.old_statement.slice(0, 60)} → {r.new_statement.slice(0, 60)}
                    </div>
                  ))}
                  {proposal.drops.slice(0, 3).map((d) => (
                    <div key={d.fact_id} className="truncate" title={d.reason}>
                      drop: {d.statement.slice(0, 80)}
                    </div>
                  ))}
                  {proposal.merges.length + proposal.rewrites.length + proposal.drops.length > 9 && (
                    <div>...and more.</div>
                  )}
                  {userStatedTouched > 0 && (
                    <div className="text-amber-600/90 dark:text-amber-400/80">
                      {userStatedTouched} suggestion{userStatedTouched === 1 ? "" : "s"} touch things you said
                      yourself. Even never applies those automatically; edit them in the Memory pane if you agree.
                    </div>
                  )}
                  {proposal.note && <div>{proposal.note}</div>}
                  <div className="flex items-center gap-2 pt-1">
                    <Button
                      size="sm"
                      className="h-7 text-[11px]"
                      data-even-ui="memory-cleanup-apply"
                      disabled={applyBusy || proposal.merges.length + proposal.rewrites.length + proposal.drops.length === 0}
                      onClick={() => {
                        setApplyBusy(true);
                        void cleanupApply(proposal).then((r) => {
                          setApplyBusy(false);
                          if (r.ok) {
                            setProposal(null);
                            setCleanupNote({
                              ok: true,
                              text: `Applied: ${r.applied.merged} merged, ${r.applied.rewritten} rewritten, ${r.applied.dropped} dropped${r.applied.skipped > 0 ? `, ${r.applied.skipped} left alone` : ""}. Nothing was deleted; invalidated facts stay recoverable.`,
                            });
                          } else {
                            setCleanupNote({ ok: false, text: r.error });
                          }
                        });
                      }}
                    >
                      {applyBusy ? "Applying..." : "Apply"}
                    </Button>
                    <Button
                      size="sm"
                      variant="ghost"
                      className="h-7 text-[11px]"
                      data-even-ui="memory-cleanup-dismiss"
                      onClick={() => setProposal(null)}
                    >
                      Dismiss
                    </Button>
                  </div>
                </div>
              )}
              {cleanupNote && (
                <p
                  data-even-ui="memory-cleanup-result"
                  className={cn(
                    "mt-1.5 text-[11px] leading-relaxed",
                    cleanupNote.ok ? "text-muted-foreground" : "text-amber-600/90 dark:text-amber-400/80",
                  )}
                >
                  {cleanupNote.text}
                </p>
              )}
            </div>
          </div>
        );
      })()}

      <Separator className="my-3" />

      <div className="flex items-start justify-between gap-3">
        <div className="min-w-0">
          <div className="text-[12px] font-medium text-foreground/90">Read from your terminals</div>
          <p className="mt-0.5 text-[11px] leading-relaxed text-muted-foreground">
            Lets agents you run in your own terminals, like Claude Code or opencode, read this memory.
            Reading only, they can never change or delete it. Anything running as you on this machine
            can read the graph while this is on.
          </p>
        </div>
        <Toggle
          checked={terminalAccess}
          onChange={(on) =>
            void apply(
              (s) => ({ ...s, terminalAccess: on }),
              async (s) => setSetting("terminal_access", s.terminalAccess),
            )
          }
          uiId="memory-setting-terminal-access"
          label="Read from your terminals"
        />
      </div>

      <Separator className="my-3" />

      <div className="flex items-center justify-between gap-3">
        <div className="min-w-0">
          <div className="text-[12px] font-medium text-foreground/90">Retention</div>
          <p className="mt-0.5 text-[11px] leading-relaxed text-muted-foreground">
            How long Even keeps what it records before older episodes are forgotten.
          </p>
        </div>
        <Select
          value={String(retentionDays)}
          onValueChange={(v) =>
            void apply(
              (s) => ({ ...s, retentionDays: Number(v) }),
              async (s) => setSetting("retention_days", s.retentionDays),
            )
          }
        >
          <SelectTrigger
            data-even-ui="memory-setting-retention"
            aria-label="Retention period"
            className="h-8 text-[12px]"
          >
            <SelectValue placeholder="Choose a period" />
          </SelectTrigger>
          <SelectContent>
            {retentionOptions.map((o) => (
              <SelectItem key={o.days} value={String(o.days)}>
                {o.label}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </div>

      <Separator className="my-3" />

      <div className="flex items-start justify-between gap-3">
        <div className="min-w-0">
          <div className="text-[12px] font-medium text-foreground/90">Encrypt on this disk</div>
          <p className="mt-0.5 text-[11px] leading-relaxed text-muted-foreground">
            Locks the whole memory database with a key held in your keychain. Someone with the file
            but not your keychain gets nothing but its size. Search and everything else work exactly
            the same. Turning this off later needs an export and re-import, so it is not a switch you
            can simply flip back.
          </p>
        </div>
        <Toggle
          checked={encryptAtRest}
          onChange={(on) =>
            void apply(
              (s) => ({ ...s, encryptAtRest: on }),
              async (s) => setSetting("encrypt_at_rest", s.encryptAtRest),
            )
          }
          uiId="memory-setting-encrypt"
          label="Encrypt on this disk"
        />
      </div>

      <Separator className="my-3" />

      {(() => {
        const now = Date.now();
        const policyAllows = sync?.policyAllows !== false;
        const signedIn = endpoint !== null;
        // The two conditions that make the switch unavailable, in the order the
        // user should hear about them: an admin ban outranks anything personal.
        const blocked = !policyAllows
          ? "Your organization does not allow memory to leave this machine."
          : !signedIn
            ? "Sign in to your Even account first. Until then there is nowhere for this to go."
            : null;
        const lastPush = describeRun(sync?.lastPush ?? null, now);
        const lastPull = describeRun(sync?.lastPull ?? null, now);
        const minutes = Math.round((sync?.intervalSecs ?? 900) / 60);
        return (
          <div>
            <div className="flex items-start justify-between gap-3">
              <div className="min-w-0">
                <div className="text-[12px] font-medium text-foreground/90">
                  Sync across your devices
                </div>
                <p className="mt-0.5 text-[11px] leading-relaxed text-muted-foreground">
                  What leaves this machine is an encrypted blob. The server stores it and cannot
                  read it: the key stays on your devices and is never sent. What syncs is your
                  facts, the entities and links between them, and this device&apos;s own record of
                  what it saw. Suggestions still waiting for your review never leave.
                </p>
                <p className="mt-1 text-[11px] leading-relaxed text-muted-foreground">
                  A device that pulls only ever adds. It never deletes or overwrites what this one
                  holds, so a bad copy elsewhere cannot damage this graph. The cost of that rule:
                  deleting a fact only affects the device you delete it on, while marking one wrong
                  travels everywhere and sticks.
                </p>
              </div>
              <Toggle
                checked={settings.syncEnabled}
                onChange={(on) =>
                  void apply(
                    (s) => ({ ...s, syncEnabled: on }),
                    async (s) => {
                      const saved = await setSetting("sync.enabled", s.syncEnabled);
                      if (saved) await refreshSync();
                      return saved;
                    },
                  )
                }
                uiId="memory-setting-sync"
                label="Sync across your devices"
                disabled={blocked !== null && !settings.syncEnabled}
              />
            </div>

            {blocked && (
              <p
                data-even-ui="memory-setting-sync-blocked"
                className="mt-1.5 text-[11px] leading-relaxed text-amber-600/90 dark:text-amber-400/80"
              >
                {blocked}
              </p>
            )}

            {settings.syncEnabled && !blocked && !keyReady && (
              <p
                data-even-ui="memory-setting-sync-locked"
                className="mt-1.5 text-[11px] leading-relaxed text-amber-600/90 dark:text-amber-400/80"
              >
                Sync is on but locked on this machine. Open Settings, then Cloud, and enter your
                sync passphrase. It unlocks the key that encrypts this, and nothing is published
                until you do.
              </p>
            )}

            {settings.syncEnabled && (
              <div
                data-even-ui="memory-setting-sync-status"
                className="mt-2 space-y-1 rounded-md border border-border/60 px-3 py-2 text-[11px] text-muted-foreground"
              >
                <div>
                  <span className="text-foreground/80">This device: </span>
                  {sync?.deviceId ? (
                    <span title={sync.deviceId}>{shortDevice(sync.deviceId)}</span>
                  ) : (
                    "not syncing yet. This machine takes an identity the first time it publishes."
                  )}
                </div>
                <div>
                  <span className="text-foreground/80">Last push: </span>
                  {lastPush ?? "never"}
                </div>
                <div>
                  <span className="text-foreground/80">Last pull: </span>
                  {lastPull ?? "never"}
                </div>
                {sync && sync.cursors.length > 0 && (
                  <div>
                    <span className="text-foreground/80">Merged from other devices: </span>
                    {sync.cursors
                      .map((c) => `${shortDevice(c.device)} ${c.stream} to ${c.seq}`)
                      .join(", ")}
                  </div>
                )}
                <div>
                  Runs on its own every {minutes} minutes while this machine is idle
                  {sync?.endpointReady === false && ", once you are signed in"}.
                </div>
              </div>
            )}

            <div className="mt-2 flex items-center gap-2">
              <Button
                size="sm"
                variant="outline"
                className="h-7 text-[11px]"
                data-even-ui="memory-setting-sync-now"
                disabled={!settings.syncEnabled || !signedIn || syncBusy}
                onClick={() => void onSyncNow()}
              >
                {syncBusy ? "Syncing..." : "Sync now"}
              </Button>
            </div>
            {syncNote && (
              <p
                data-even-ui="memory-setting-sync-result"
                className={cn(
                  "mt-1.5 text-[11px] leading-relaxed",
                  syncNote.ok ? "text-muted-foreground" : "text-amber-600/90 dark:text-amber-400/80",
                )}
              >
                {syncNote.text}
              </p>
            )}
          </div>
        );
      })()}

      <Separator className="my-3" />

      <div>
        <SectionLabel>Your copy</SectionLabel>
        <p className="mt-1.5 text-[11px] leading-relaxed text-muted-foreground">
          Writes everything Even remembers to a folder of plain files: readable markdown plus lossless
          JSON. No tool is needed to read it, and it stays readable if you stop using Even. The export is
          unencrypted, so keep it somewhere you trust.
        </p>
        <div className="mt-2 flex items-center gap-2">
          <Button
            size="sm"
            variant="outline"
            className="h-7 text-[11px]"
            data-even-ui="memory-setting-export"
            disabled={exportBusy}
            onClick={() => {
              setExportBusy(true);
              void exportMemory().then((r) => {
                setExportBusy(false);
                setExported(r ? r.path : "Export failed. Nothing was written.");
              });
            }}
          >
            {exportBusy ? "Exporting..." : "Export everything"}
          </Button>
          {exported && (
            <span className="min-w-0 truncate text-[10.5px] text-muted-foreground" title={exported}>
              {exported}
            </span>
          )}
        </div>
      </div>

      <Separator className="my-3" />

      <div className="rounded-md border border-destructive/30 p-3">
        <SectionLabel className="text-destructive/90">Danger zone</SectionLabel>
        <p className="mt-1.5 text-[11px] leading-relaxed text-muted-foreground">
          Permanently deletes every episode, fact, and entity Even has recorded, plus anything waiting to be
          processed. Your capture settings stay as they are.
        </p>
        {forgetOpen ? (
          <div className="mt-2">
            <p className="text-[11px] text-muted-foreground">
              Type <span className="font-medium text-foreground">forget</span> to confirm.
            </p>
            <Input
              value={forgetText}
              onChange={(e) => setForgetText(e.target.value)}
              placeholder="forget"
              data-even-ui="memory-setting-forget-type"
              className="mt-1.5 h-8 text-[12px]"
            />
            <div className="mt-2 flex items-center gap-2">
              <Button
                variant="destructive"
                size="sm"
                disabled={forgetText.trim().toLowerCase() !== "forget" || forgetBusy}
                data-even-ui="memory-setting-forget"
                onClick={() => void onForget()}
              >
                {forgetBusy ? "Clearing..." : "Forget everything"}
              </Button>
              <Button
                variant="ghost"
                size="sm"
                onClick={() => {
                  setForgetOpen(false);
                  setForgetText("");
                }}
                data-even-ui="memory-setting-forget-cancel"
              >
                Cancel
              </Button>
            </div>
          </div>
        ) : (
          <Button
            variant="outline"
            size="sm"
            className="mt-2 border-destructive/40 text-destructive hover:bg-destructive/10 hover:text-destructive"
            onClick={() => setForgetOpen(true)}
            data-even-ui="memory-setting-forget-open"
          >
            Forget everything
          </Button>
        )}

        <Separator className="my-3" />

        <p className="text-[11px] leading-relaxed text-muted-foreground">
          Deletes the encrypted copy stored for your account, on every device that published one.
          This machine keeps everything it has, and your other devices keep theirs. Turning sync
          back on later starts from scratch.
        </p>
        {removeOpen ? (
          <div className="mt-2">
            <p className="text-[11px] text-muted-foreground">
              Type <span className="font-medium text-foreground">remove</span> to confirm.
            </p>
            <Input
              value={removeText}
              onChange={(e) => setRemoveText(e.target.value)}
              placeholder="remove"
              data-even-ui="memory-setting-sync-forget-type"
              className="mt-1.5 h-8 text-[12px]"
            />
            <div className="mt-2 flex items-center gap-2">
              <Button
                variant="destructive"
                size="sm"
                disabled={removeText.trim().toLowerCase() !== "remove" || removeBusy}
                data-even-ui="memory-setting-sync-forget"
                onClick={() => void onRemoveSyncedCopy()}
              >
                {removeBusy ? "Removing..." : "Remove my synced copy"}
              </Button>
              <Button
                variant="ghost"
                size="sm"
                onClick={() => {
                  setRemoveOpen(false);
                  setRemoveText("");
                }}
                data-even-ui="memory-setting-sync-forget-cancel"
              >
                Cancel
              </Button>
            </div>
          </div>
        ) : (
          <>
            <Button
              variant="outline"
              size="sm"
              className="mt-2 border-destructive/40 text-destructive hover:bg-destructive/10 hover:text-destructive"
              onClick={() => setRemoveOpen(true)}
              disabled={!endpoint}
              data-even-ui="memory-setting-sync-forget-open"
            >
              Remove my synced copy
            </Button>
            {!endpoint && (
              <p className="mt-1 text-[11px] text-muted-foreground">
                Sign in to your Even account to delete a synced copy. Nobody else can: the server
                cannot read it, and only your account can delete it.
              </p>
            )}
          </>
        )}
      </div>
    </div>
  );
}
