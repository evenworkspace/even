import { useEffect, useMemo, useState } from "react";
import {
  Rocket01Icon,
  CloudServerIcon,
  HeadsetIcon,
  Database01Icon,
  ChipIcon,
  PackageIcon,
} from "@hugeicons/core-free-icons";
import { Icon, Icons } from "@/components/icons";
import { Button } from "@/components/ui/button";
import { AgentChecks } from "@/components/AddMcpDialog";
import { useEscape, useOverlay } from "@/lib/overlay";
import type { AgentInfo } from "@/lib/agents";
import { dockerLaunchTemplate } from "@/integrations/docker/useDocker";
import {
  marketList,
  marketInspect,
  marketInstall,
  marketReport,
  packList,
  packGet,
  packInstall,
  packUninstall,
  type InspectResult,
  type MarketSkill,
  type PackDetail,
  type PackInstallReport,
  type PackListItem,
} from "@/lib/market";
import { plainError } from "@/lib/plainError";

// Role-pack icons by the name each pack.json declares; anything unknown gets
// the generic package mark.
const PACK_ICONS: Record<string, unknown> = {
  rocket: Rocket01Icon,
  "cloud-server": CloudServerIcon,
  headset: HeadsetIcon,
  database: Database01Icon,
  chip: ChipIcon,
};
const packIcon = (name: string) => PACK_ICONS[name] ?? PackageIcon;

// The in-app marketplace: browse published skills, then install one. Every
// install first runs a headless safety review (an agent reads the SKILL.md) and
// the user approves the verdict here before it's written + connected.
export function SkillsMarketplace({
  agents,
  onClose,
  onInstalled,
}: {
  agents: AgentInfo[];
  onClose: () => void;
  onInstalled: () => void;
}) {
  useOverlay(true);
  useEscape(onClose);
  const present = agents.filter((a) => a.present);
  const [tab, setTab] = useState<"packs" | "skills">("packs");
  const [list, setList] = useState<MarketSkill[] | null>(null);
  const [err, setErr] = useState("");
  const [q, setQ] = useState("");
  // Install flow: inspecting a slug → showing its review → installing.
  const [inspecting, setInspecting] = useState<string | null>(null);
  const [review, setReview] = useState<InspectResult | null>(null);
  const [installing, setInstalling] = useState(false);
  const [sel, setSel] = useState<Record<string, boolean>>(
    Object.fromEntries(present.map((a) => [a.id, true]))
  );
  const [verifiedOnly, setVerifiedOnly] = useState(false);
  // Report sub-flow within the review view.
  const [reportOpen, setReportOpen] = useState(false);
  const [reportReason, setReportReason] = useState("");
  const [reported, setReported] = useState(false);
  // Role packs: the curated first-party bundles tab.
  const [packs, setPacks] = useState<PackListItem[] | null>(null);
  const [packOpening, setPackOpening] = useState<string | null>(null);
  const [pack, setPack] = useState<PackDetail | null>(null);
  const [packBusy, setPackBusy] = useState(false);
  const [packReport, setPackReport] = useState<PackInstallReport | null>(null);
  const [stackBusy, setStackBusy] = useState<string | null>(null);
  const [stackNote, setStackNote] = useState<Record<string, string>>({});

  useEffect(() => {
    marketList().then(setList).catch((e) => setErr(plainError(e)));
  }, []);

  const reloadPacks = () => packList().then(setPacks).catch((e) => setErr(plainError(e)));
  useEffect(() => {
    void reloadPacks();
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  const openPack = async (id: string) => {
    setErr("");
    setPackReport(null);
    setStackNote({});
    setPackOpening(id);
    try {
      setPack(await packGet(id));
    } catch (e) {
      setErr(plainError(e));
    } finally {
      setPackOpening(null);
    }
  };

  const installPack = async () => {
    if (!pack) return;
    setPackBusy(true);
    setErr("");
    try {
      const report = await packInstall(
        pack.pack.id,
        Object.keys(sel).filter((k) => sel[k])
      );
      setPackReport(report);
      setPack(await packGet(pack.pack.id));
      await reloadPacks();
      onInstalled();
    } catch (e) {
      setErr(plainError(e));
    } finally {
      setPackBusy(false);
    }
  };

  const uninstallPack = async () => {
    if (!pack) return;
    setPackBusy(true);
    setErr("");
    try {
      await packUninstall(pack.pack.id);
      setPackReport(null);
      setPack(await packGet(pack.pack.id));
      await reloadPacks();
      onInstalled();
    } catch (e) {
      setErr(plainError(e));
    } finally {
      setPackBusy(false);
    }
  };

  const launchStack = async (id: string) => {
    setStackBusy(id);
    setStackNote((n) => ({ ...n, [id]: "" }));
    try {
      await dockerLaunchTemplate(id);
      setStackNote((n) => ({ ...n, [id]: "running" }));
    } catch (e) {
      setStackNote((n) => ({ ...n, [id]: plainError(e) }));
    } finally {
      setStackBusy(null);
    }
  };

  const filtered = useMemo(() => {
    let items = list ?? [];
    const needle = q.trim().toLowerCase();
    if (needle) {
      items = items.filter((s) =>
        `${s.name} ${s.description} ${s.author} ${s.tags.join(" ")}`.toLowerCase().includes(needle)
      );
    }
    if (verifiedOnly) items = items.filter((s) => s.owner?.verified);
    // Verified publishers first, otherwise keep the server's download order.
    return [...items].sort(
      (a, b) => Number(b.owner?.verified ?? false) - Number(a.owner?.verified ?? false)
    );
  }, [list, q, verifiedOnly]);

  const startInstall = async (s: MarketSkill) => {
    setErr("");
    setReportOpen(false);
    setReported(false);
    setReportReason("");
    setInspecting(s.slug);
    try {
      setReview(await marketInspect(s.slug));
    } catch (e) {
      setErr(plainError(e));
    } finally {
      setInspecting(null);
    }
  };

  const submitReport = async () => {
    if (!review) return;
    setErr("");
    try {
      await marketReport(review.skill.slug, reportReason.trim());
      setReported(true);
      setReportOpen(false);
    } catch (e) {
      setErr(plainError(e));
    }
  };

  const confirmInstall = async () => {
    if (!review) return;
    setInstalling(true);
    setErr("");
    try {
      await marketInstall(
        review.skill.slug,
        review.skill.content ?? "",
        Object.keys(sel).filter((k) => sel[k])
      );
      onInstalled();
      onClose();
    } catch (e) {
      setErr(plainError(e));
      setInstalling(false);
    }
  };

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 backdrop-blur-sm"
      onMouseDown={onClose}
    >
      <div
        className="flex max-h-[80vh] w-[560px] flex-col overflow-hidden rounded-xl border border-border bg-popover shadow-2xl"
        onMouseDown={(e) => e.stopPropagation()}
      >
        <div className="flex items-center gap-2 border-b border-border px-3 py-2.5">
          <Icon icon={Icons.skill} size={16} className="text-primary" />
          <span className="text-sm font-medium text-foreground">
            {review ? "Review and install" : pack ? `${pack.pack.name} pack` : "Marketplace"}
          </span>
          {!review && !pack && (
            <div className="ml-2 flex items-center gap-0.5 rounded-md border border-border p-0.5">
              {(
                [
                  ["packs", "Role packs"],
                  ["skills", "Skills"],
                ] as const
              ).map(([id, label]) => (
                <button
                  key={id}
                  onClick={() => setTab(id)}
                  className={
                    "rounded px-2 py-0.5 text-[11px] " +
                    (tab === id
                      ? "bg-accent font-medium text-foreground"
                      : "text-muted-foreground hover:text-foreground")
                  }
                >
                  {label}
                </button>
              ))}
            </div>
          )}
          <button
            onClick={onClose}
            className="ml-auto rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground"
          >
            <Icon icon={Icons.close} size={14} />
          </button>
        </div>

        {review ? (
          // ---- review + approve view ----
          <>
            <div className="flex min-h-0 flex-col gap-3 overflow-y-auto p-4">
              <div className="flex items-center gap-2">
                <span className="text-sm font-semibold text-foreground">{review.skill.name}</span>
                <span className="font-mono text-[11px] text-muted-foreground">
                  by {review.skill.author || "anonymous"}
                  {review.skill.owner?.verified && (
                    <Icon
                      icon={Icons.check}
                      size={11}
                      className="mx-0.5 inline-block align-middle text-primary"
                    />
                  )}{" "}
                  · v{review.skill.version || "1.0.0"}
                </span>
              </div>

              <div
                className={
                  "rounded-lg border p-3 " +
                  (review.verdict.safe
                    ? "border-primary/30 bg-primary/10"
                    : "border-warning/30 bg-warning/10")
                }
              >
                <div className="flex items-center gap-2">
                  <span
                    className={
                      "rounded-full border px-2 py-0.5 text-[10px] font-semibold " +
                      (review.verdict.safe
                        ? "border-primary/40 bg-primary/15 text-primary"
                        : "border-warning/40 bg-warning/15 text-warning")
                    }
                  >
                    {review.verdict.safe ? "Looks safe" : "Review carefully"}
                  </span>
                  <span className="font-mono text-[10px] text-muted-foreground">
                    reviewed by {review.verdict.reviewer}
                  </span>
                </div>
                {review.verdict.summary && (
                  <p className="mt-2 text-[12.5px] leading-relaxed text-foreground/85">
                    {review.verdict.summary}
                  </p>
                )}
                {review.verdict.concerns.length > 0 && (
                  <ul className="mt-2 list-disc space-y-0.5 pl-4 text-[12px] text-foreground/80">
                    {review.verdict.concerns.map((c, i) => (
                      <li key={i}>{c}</li>
                    ))}
                  </ul>
                )}
              </div>

              <div className="flex flex-col gap-1">
                <span className="text-[11px] text-muted-foreground">SKILL.md</span>
                <pre className="max-h-48 overflow-auto rounded-md border border-border bg-background/60 p-3 font-mono text-[11.5px] leading-relaxed text-foreground/85 whitespace-pre-wrap">
                  {review.skill.content || "(no content)"}
                </pre>
              </div>

              <div className="flex flex-col gap-1.5">
                <span className="text-[11px] text-muted-foreground">Install on</span>
                <AgentChecks
                  agents={agents}
                  selected={sel}
                  onToggle={(id) => setSel((s) => ({ ...s, [id]: !s[id] }))}
                />
              </div>
              {reportOpen && !reported && (
                <div className="flex flex-col gap-1.5 rounded-md border border-destructive/30 bg-destructive/10 p-2.5">
                  <span className="text-[11px] text-muted-foreground">
                    Report this skill as unsafe or spam. Enough reports hide it pending review.
                  </span>
                  <textarea
                    value={reportReason}
                    onChange={(e) => setReportReason(e.target.value)}
                    placeholder="What's wrong with it? (optional)"
                    rows={2}
                    className="resize-none rounded border border-border bg-background px-2 py-1 text-[12px] text-foreground outline-none"
                  />
                  <div className="flex justify-end">
                    <Button variant="outline" size="sm" onClick={submitReport}>
                      Submit report
                    </Button>
                  </div>
                </div>
              )}
              {err && <p className="text-[11px] leading-relaxed text-destructive">{err}</p>}
            </div>
            <div className="flex items-center gap-2 border-t border-border px-3 py-2.5">
              {reported ? (
                <span className="mr-auto text-[11px] text-muted-foreground">Reported. Thank you.</span>
              ) : (
                <button
                  onClick={() => setReportOpen((v) => !v)}
                  className="mr-auto text-[11px] text-muted-foreground hover:text-destructive"
                >
                  Report
                </button>
              )}
              <Button variant="ghost" size="sm" onClick={() => setReview(null)} disabled={installing}>
                Back
              </Button>
              <Button size="sm" onClick={confirmInstall} disabled={installing}>
                <Icon icon={Icons.skill} size={13} /> {installing ? "Installing…" : "Install"}
              </Button>
            </div>
          </>
        ) : pack ? (
          // ---- pack detail + install view ----
          <>
            <div className="flex min-h-0 flex-col gap-3 overflow-y-auto p-4">
              <div className="flex items-start gap-3">
                <span className="grid h-10 w-10 shrink-0 place-items-center rounded-lg border border-primary/30 bg-primary/10 text-primary">
                  <Icon icon={packIcon(pack.pack.icon)} size={20} />
                </span>
                <div className="min-w-0 flex-1">
                  <div className="flex items-center gap-2">
                    <span className="text-sm font-semibold text-foreground">{pack.pack.name}</span>
                    <span className="font-mono text-[10px] text-muted-foreground">
                      v{pack.pack.version}
                    </span>
                    {pack.installed && (
                      <span className="rounded-full border border-primary/40 bg-primary/15 px-2 py-0.5 text-[10px] font-semibold text-primary">
                        Installed
                      </span>
                    )}
                  </div>
                  <p className="mt-0.5 text-[11px] text-muted-foreground">{pack.pack.tagline}</p>
                </div>
              </div>

              <p className="text-[12.5px] leading-relaxed text-foreground/85">
                {pack.pack.description}
              </p>

              <div className="flex flex-col gap-1.5">
                <span className="text-[11px] text-muted-foreground">Skills</span>
                <div className="flex flex-wrap gap-1">
                  {[...pack.pack.skills.map((s) => s.name), pack.briefing_skill].map((name) => (
                    <span
                      key={name}
                      className="flex items-center gap-1 rounded border border-border bg-background/60 px-1.5 py-0.5 font-mono text-[10.5px] text-foreground/80"
                    >
                      <Icon icon={Icons.skill} size={11} className="text-primary" />
                      {name}
                    </span>
                  ))}
                </div>
                <span className="text-[10.5px] leading-snug text-muted-foreground/80">
                  {pack.briefing_skill} carries the role briefing, so agents work the way this
                  role needs.
                </span>
              </div>

              {pack.connectors.length > 0 && (
                <div className="flex flex-col gap-1.5">
                  <span className="text-[11px] text-muted-foreground">
                    Recommended connectors
                  </span>
                  <div className="flex flex-wrap gap-1">
                    {pack.connectors.map((c) => (
                      <span
                        key={c.id}
                        className="flex items-center gap-1.5 rounded border border-border bg-background/60 px-1.5 py-0.5 text-[10.5px] text-foreground/80"
                      >
                        <span
                          className={
                            "h-1.5 w-1.5 rounded-full " +
                            (c.connected ? "bg-success" : "bg-muted-foreground/40")
                          }
                        />
                        {c.name}
                      </span>
                    ))}
                  </div>
                  <span className="text-[10.5px] leading-snug text-muted-foreground/80">
                    After install these appear in Even Connect under "Recommended for{" "}
                    {pack.pack.name}". Each connects with its own key.
                  </span>
                </div>
              )}

              {pack.stacks.length > 0 && (
                <div className="flex flex-col gap-1.5">
                  <span className="text-[11px] text-muted-foreground">One-click stacks</span>
                  <div className="flex flex-col gap-1">
                    {pack.stacks.map((s) => (
                      <div
                        key={s.id}
                        className="flex items-center gap-2 rounded border border-border bg-background/60 px-2 py-1.5"
                      >
                        <span className="text-[12px] text-foreground/85">{s.name}</span>
                        {stackNote[s.id] && (
                          <span
                            className={
                              "min-w-0 truncate text-[10px] " +
                              (stackNote[s.id] === "running"
                                ? "text-success"
                                : "text-destructive")
                            }
                          >
                            {stackNote[s.id]}
                          </span>
                        )}
                        <Button
                          variant="outline"
                          size="sm"
                          className="ml-auto shrink-0"
                          disabled={stackBusy === s.id}
                          onClick={() => void launchStack(s.id)}
                        >
                          {stackBusy === s.id ? "Launching…" : "Launch"}
                        </Button>
                      </div>
                    ))}
                  </div>
                  <span className="text-[10.5px] leading-snug text-muted-foreground/80">
                    Local Docker services; nothing starts until you launch it.
                  </span>
                </div>
              )}

              <div className="flex flex-col gap-1.5">
                <span className="text-[11px] text-muted-foreground">Install on</span>
                <AgentChecks
                  agents={agents}
                  selected={sel}
                  onToggle={(id) => setSel((s) => ({ ...s, [id]: !s[id] }))}
                />
              </div>

              {packReport && (
                <div className="flex flex-col gap-1 rounded-lg border border-border bg-background/60 p-2.5">
                  {packReport.steps.map((s) => (
                    <div key={s.step} className="flex items-start gap-1.5">
                      <Icon
                        icon={s.ok ? Icons.check : Icons.close}
                        size={12}
                        className={"mt-0.5 shrink-0 " + (s.ok ? "text-success" : "text-destructive")}
                      />
                      <div className="min-w-0">
                        <span className="text-[11.5px] text-foreground/90">{s.label}</span>
                        {s.detail && (
                          <span className="block text-[10.5px] leading-snug text-muted-foreground">
                            {s.detail}
                          </span>
                        )}
                      </div>
                    </div>
                  ))}
                </div>
              )}
              {err && <p className="text-[11px] leading-relaxed text-destructive">{err}</p>}
            </div>
            <div className="flex items-center gap-2 border-t border-border px-3 py-2.5">
              {pack.installed && (
                <button
                  onClick={() => void uninstallPack()}
                  disabled={packBusy}
                  className="mr-auto text-[11px] text-muted-foreground hover:text-destructive disabled:opacity-50"
                >
                  Uninstall
                </button>
              )}
              <Button
                variant="ghost"
                size="sm"
                className={pack.installed ? "" : "ml-auto"}
                onClick={() => {
                  setPack(null);
                  setPackReport(null);
                }}
                disabled={packBusy}
              >
                Back
              </Button>
              <Button size="sm" onClick={() => void installPack()} disabled={packBusy}>
                <Icon icon={packIcon(pack.pack.icon)} size={13} />{" "}
                {packBusy ? "Installing…" : pack.installed ? "Reinstall" : "Install pack"}
              </Button>
            </div>
          </>
        ) : tab === "packs" ? (
          // ---- role packs browse ----
          <>
            <div className="flex min-h-0 flex-col overflow-y-auto p-2">
              {err && <p className="px-2 py-3 text-[12px] text-destructive">{err}</p>}
              {!err && packs === null && (
                <p className="px-2 py-6 text-center text-[12px] text-muted-foreground">
                  Loading packs…
                </p>
              )}
              {packs?.map((p) => (
                <div
                  key={p.id}
                  className="flex items-start gap-3 rounded-md px-2.5 py-2.5 hover:bg-accent/40"
                >
                  <span className="grid h-9 w-9 shrink-0 place-items-center rounded-lg border border-primary/30 bg-primary/10 text-primary">
                    <Icon icon={packIcon(p.icon)} size={18} />
                  </span>
                  <div className="min-w-0 flex-1">
                    <div className="flex items-center gap-2">
                      <span className="truncate text-sm font-medium text-foreground">{p.name}</span>
                      {p.installed && (
                        <span className="shrink-0 rounded-full border border-primary/40 bg-primary/15 px-1.5 py-px text-[9px] font-semibold text-primary">
                          Installed
                        </span>
                      )}
                    </div>
                    <p className="mt-0.5 line-clamp-2 text-[12px] leading-snug text-muted-foreground">
                      {p.tagline}
                    </p>
                    <div className="mt-1 font-mono text-[10px] text-muted-foreground/70">
                      {p.skill_count} {p.skill_count === 1 ? "skill" : "skills"} ·{" "}
                      {p.connector_count} connectors · {p.stack_count}{" "}
                      {p.stack_count === 1 ? "stack" : "stacks"}
                    </div>
                  </div>
                  <Button
                    variant={p.installed ? "ghost" : "outline"}
                    size="sm"
                    className="shrink-0"
                    disabled={packOpening === p.id}
                    onClick={() => void openPack(p.id)}
                  >
                    {packOpening === p.id ? "Opening…" : p.installed ? "Open" : "Install"}
                  </Button>
                </div>
              ))}
            </div>
            <div className="flex items-center gap-2 border-t border-border px-3 py-2 text-[11px] text-muted-foreground">
              <Icon icon={PackageIcon} size={12} className="text-primary" />
              Curated by Even and bundled with the app. Connectors use your own keys; stacks run
              locally with Docker.
            </div>
          </>
        ) : (
          // ---- browse view ----
          <>
            <div className="flex items-center gap-3 border-b border-border p-3">
              <input
                autoFocus
                value={q}
                onChange={(e) => setQ(e.target.value)}
                placeholder="Search skills, tags, authors…"
                spellCheck={false}
                className="h-8 flex-1 rounded border border-border bg-background px-2.5 text-sm text-foreground outline-none"
              />
              <label className="flex shrink-0 cursor-pointer items-center gap-1.5 text-[11px] text-muted-foreground">
                <input
                  type="checkbox"
                  checked={verifiedOnly}
                  onChange={(e) => setVerifiedOnly(e.target.checked)}
                  className="accent-primary"
                />
                Verified only
              </label>
            </div>
            <div className="flex min-h-0 flex-col overflow-y-auto p-2">
              {err && <p className="px-2 py-3 text-[12px] text-destructive">{err}</p>}
              {!err && list === null && (
                <p className="px-2 py-6 text-center text-[12px] text-muted-foreground">Loading skills…</p>
              )}
              {!err && list !== null && filtered.length === 0 && (
                <p className="px-2 py-6 text-center text-[12px] text-muted-foreground">
                  {list.length ? "No skills match your search." : "No skills published yet."}
                </p>
              )}
              {filtered.map((s) => (
                <div
                  key={s.slug}
                  className="flex items-start gap-3 rounded-md px-2.5 py-2 hover:bg-accent/40"
                >
                  <div className="min-w-0 flex-1">
                    <div className="flex items-center gap-2">
                      <span className="truncate text-sm font-medium text-foreground">{s.name}</span>
                      <span className="shrink-0 font-mono text-[10px] text-muted-foreground">
                        ↓ {s.downloads}
                      </span>
                    </div>
                    <p className="mt-0.5 line-clamp-2 text-[12px] leading-snug text-muted-foreground">
                      {s.description}
                    </p>
                    <div className="mt-1 font-mono text-[10px] text-muted-foreground/70">
                      by {s.author || "anonymous"}
                      {s.owner?.verified && (
                        <Icon
                          icon={Icons.check}
                          size={10}
                          className="ml-0.5 inline-block align-middle text-primary"
                        />
                      )}
                      {s.tags.length > 0 && <> · {s.tags.slice(0, 4).join(", ")}</>}
                    </div>
                  </div>
                  <Button
                    variant="outline"
                    size="sm"
                    className="shrink-0"
                    disabled={inspecting === s.slug}
                    onClick={() => startInstall(s)}
                  >
                    {inspecting === s.slug ? "Inspecting…" : "Install"}
                  </Button>
                </div>
              ))}
            </div>
            <div className="flex items-center gap-2 border-t border-border px-3 py-2 text-[11px] text-muted-foreground">
              <Icon icon={Icons.skill} size={12} className="text-primary" />
              Every install is safety-reviewed by an agent, and you approve it before it lands.
            </div>
          </>
        )}
      </div>
    </div>
  );
}
