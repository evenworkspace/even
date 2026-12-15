import { useEffect, useMemo, useState } from "react";
import { Icon, Icons } from "@/components/icons";
import { useEscape, useOverlay } from "@/lib/overlay";
import { openInEvenBrowser } from "@/lib/openInBrowser";
import { MinimizedPill } from "@/components/MinimizedPill";
import { templateLogo, monogram } from "@/integrations/docker/logo";
import { IntegrationLogo } from "@/integrations/logos";
import { giveTask } from "@/lib/starts";
import {
  dockerTemplates,
  dockerRefreshCatalog,
  dockerLaunchTemplate,
  dockerPs,
  dockerStart,
  type Template,
  type Container,
} from "@/integrations/docker/useDocker";
import { plainError } from "@/lib/plainError";

// Service logo (dashboard-icons / selfh.st), falling back to a generic glyph.
function TemplateLogo({ id, name, logo, size = 22 }: { id: string; name?: string; logo?: string; size?: number }) {
  const [err, setErr] = useState(false);
  if (err) {
    const m = monogram(id, name);
    return (
      <span
        style={{
          display: "flex",
          width: size,
          height: size,
          alignItems: "center",
          justifyContent: "center",
          background: m.color + "22",
          color: m.color,
          fontWeight: 700,
          fontSize: Math.round(size * 0.62),
          borderRadius: 5,
        }}
      >
        {m.ch}
      </span>
    );
  }
  return (
    <img
      src={logo || templateLogo(id)}
      alt=""
      loading="lazy"
      referrerPolicy="no-referrer"
      onError={() => setErr(true)}
      style={{ width: size, height: size, objectFit: "contain" }}
    />
  );
}

// One labelled row in the detail modal (image / ports / env / volumes / url).
function DetailRow({ k, v }: { k: string; v: string }) {
  return (
    <div className="flex gap-3">
      <span className="w-16 shrink-0 font-mono text-[11px] text-muted-foreground/70">{k}</span>
      <span className="min-w-0 flex-1 whitespace-pre-wrap break-all font-mono text-[11px] text-foreground/80">{v}</span>
    </div>
  );
}

// One-click service launcher: a grid of curated templates; clicking Launch pulls
// (if needed) + runs the container via the backend, tagged even.managed.
export function DockerLaunchDialog({
  onClose,
  onLaunched,
}: {
  onClose: () => void;
  onLaunched: () => void;
}) {
  const [templates, setTemplates] = useState<Template[]>([]);
  const [busy, setBusy] = useState<string | null>(null);
  const [err, setErr] = useState("");
  const [done, setDone] = useState<Template | null>(null);
  const [desc, setDesc] = useState("");
  const [containers, setContainers] = useState<Container[]>([]);
  const [detail, setDetail] = useState<Template | null>(null);
  // Minimized to a pill so the user can read a service's website in the browser
  // without losing their place (search + open detail) in this launcher.
  const [minimized, setMinimized] = useState(false);

  const reloadContainers = () => dockerPs(true).then(setContainers).catch(() => {});
  // The container (if any) Even launched for this template, by id.
  const instOf = (t: Template) =>
    containers.find((c) => c.template === t.id || c.name === `even-${t.id}`);

  // Describe any service → hand a docker task to a headless agent (it has the
  // even_docker_* tools). Opens the + menu with the task, so picking the
  // agent is the user's confirm step.
  const findAndLaunch = () => {
    const d = desc.trim();
    if (!d) return;
    giveTask(
      `Find and launch a self-hosted Docker service for: "${d}".\n\n` +
        `1. Run even_docker_status, if the daemon isn't running, tell me to start Docker, then stop.\n` +
        `2. Check even_docker_templates for an existing match; if there is one, use even_docker_launch.\n` +
        `3. Otherwise pick a well-known, official/popular Docker image (or a docker-compose) for it ` +
        `(research briefly if unsure; prefer official images, avoid anything sketchy).\n` +
        `4. Launch it with even_docker_run (name "even-<service>", sensible ports/env/volumes, ` +
        `restart unless-stopped) or even_docker_compose_up.\n` +
        `5. Report what you launched, the published port, and the URL to open in Even's browser.`
    );
    onClose();
  };

  // Hide the native browser webview while the modal is up; when minimized,
  // release it so the user can read the page. State survives either way.
  useOverlay(!minimized);
  useEscape(() => (detail ? setDetail(null) : onClose()), !minimized);
  useEffect(() => {
    dockerTemplates().then(setTemplates).catch(() => {}); // cached, instant
    void reloadContainers(); // to mark already-launched services
    // Pull the latest curated catalog in the background, then refresh the list.
    dockerRefreshCatalog()
      .then(() => dockerTemplates().then(setTemplates))
      .catch(() => {});
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, []);

  // Instant filter over the library (no agent involved). Only when nothing
  // matches do we offer the agent fallback.
  const q = desc.trim().toLowerCase();
  const filtered = useMemo(
    () =>
      q
        ? templates.filter((t) =>
            `${t.name} ${t.blurb ?? ""} ${t.id} ${t.category}`.toLowerCase().includes(q)
          )
        : templates,
    [templates, q]
  );
  const groups = useMemo(() => {
    const m = new Map<string, Template[]>();
    for (const t of filtered) {
      const arr = m.get(t.category) ?? [];
      arr.push(t);
      m.set(t.category, arr);
    }
    return [...m.entries()];
  }, [filtered]);

  const launch = async (t: Template) => {
    setBusy(t.id);
    setErr("");
    try {
      await dockerLaunchTemplate(t.id);
      onLaunched();
      void reloadContainers();
      setDone(t);
    } catch (e) {
      setErr(plainError(e));
    } finally {
      setBusy(null);
    }
  };
  const startExisting = async (t: Template, id: string) => {
    setBusy(t.id);
    setErr("");
    try {
      await dockerStart(id);
      onLaunched();
      void reloadContainers();
      setDone(t);
    } catch (e) {
      setErr(plainError(e));
    } finally {
      setBusy(null);
    }
  };

  if (minimized) {
    return (
      <MinimizedPill
        label="Even Stacks"
        sub={detail ? detail.name : "Browse services"}
        logo={<IntegrationLogo id="stacks" size={14} />}
        onResume={() => setMinimized(false)}
        onClose={onClose}
      />
    );
  }

  return (
    <>
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/50 backdrop-blur-sm"
      onMouseDown={onClose}
    >
      <div
        className="flex max-h-[80vh] w-[560px] flex-col overflow-hidden rounded-xl border border-border bg-popover shadow-2xl"
        onMouseDown={(e) => e.stopPropagation()}
      >
        <div className="flex items-center gap-2 border-b border-border px-4 py-3">
          <IntegrationLogo id="stacks" size={18} className="shrink-0" />
          <div className="flex-1">
            <div className="text-sm font-semibold">Even Templates</div>
            <div className="text-[11px] text-muted-foreground">
              Launch a one-click service or stack.
            </div>
          </div>
          <button
            onClick={() => setMinimized(true)}
            title="Minimize to read the browser"
            className="rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground"
          >
            <Icon icon={Icons.minimize} size={15} />
          </button>
          <button
            onClick={onClose}
            className="rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground"
          >
            <Icon icon={Icons.close} size={15} />
          </button>
        </div>

        {done ? (
          <div className="flex flex-col items-center gap-3 px-6 py-8 text-center">
            <Icon icon={Icons.check} size={28} className="text-primary" />
            <div className="text-sm">
              Launched <span className="font-semibold">{done.name}</span>.
            </div>
            <div className="flex flex-wrap justify-center gap-2">
              {done.ui && (
                <button
                  onClick={() => {
                    openInEvenBrowser(done.ui!);
                    onClose();
                  }}
                  className="rounded bg-primary/15 px-3 py-1.5 text-[12px] hover:bg-primary/25"
                >
                  Open {done.name}
                </button>
              )}
              <button
                onClick={() => setDone(null)}
                className="rounded border border-border px-3 py-1.5 text-[12px] hover:bg-accent"
              >
                Launch another
              </button>
              <button
                onClick={onClose}
                className="rounded px-3 py-1.5 text-[12px] text-muted-foreground hover:bg-accent"
              >
                Close
              </button>
            </div>
          </div>
        ) : (
          <div className="min-h-0 flex-1 overflow-auto p-3">
            {/* Instant search over the library */}
            <input
              value={desc}
              onChange={(e) => setDesc(e.target.value)}
              placeholder="Search services… e.g. analytics, postgres, redis"
              className="mb-3 h-8 w-full rounded border border-border bg-background px-2 text-[12px] text-foreground outline-none"
            />

            {err && (
              <p className="mb-2 rounded border border-destructive/40 bg-destructive/10 px-2 py-1 text-[11px] text-destructive">
                {err}
              </p>
            )}
            {busy && (
              <p className="mb-2 px-1 text-[11px] text-muted-foreground">
                Pulling + starting… (first launch may take a moment)
              </p>
            )}
            {groups.map(([cat, list]) => (
              <div key={cat} className="mb-3">
                <div className="mb-1 px-1 text-[11px] font-semibold text-muted-foreground">
                  {cat}
                </div>
                <div className="grid grid-cols-2 gap-2">
                  {list.map((t) => (
                    <div
                      key={t.id}
                      className="flex items-center gap-2 rounded-lg border border-border bg-background/40 p-2"
                    >
                      <button
                        type="button"
                        onClick={() => setDetail(t)}
                        title="Details"
                        className="flex min-w-0 flex-1 items-center gap-2 text-left"
                      >
                        <span className="grid h-9 w-9 shrink-0 place-items-center overflow-hidden rounded-md border border-border bg-white/5">
                          <TemplateLogo id={t.id} name={t.name} logo={t.logo} size={22} />
                        </span>
                        <span className="min-w-0 flex-1">
                          <span className="block truncate text-[12px] font-medium text-foreground/90">{t.name}</span>
                          <span className="block truncate text-[10px] text-muted-foreground">{t.blurb}</span>
                        </span>
                      </button>
                      {(() => {
                        const inst = instOf(t);
                        if (inst?.state === "running") {
                          return (
                            <div className="flex shrink-0 items-center gap-1.5">
                              <span className="flex items-center gap-1 text-[10px] text-success">
                                <span className="h-1.5 w-1.5 rounded-full bg-success" /> running
                              </span>
                              {t.ui && (
                                <button
                                  onClick={() => {
                                    openInEvenBrowser(t.ui!);
                                    onClose();
                                  }}
                                  className="rounded bg-primary/15 px-2 py-1 text-[11px] hover:bg-primary/25"
                                >
                                  Open
                                </button>
                              )}
                            </div>
                          );
                        }
                        if (inst) {
                          return (
                            <button
                              disabled={!!busy}
                              onClick={() => void startExisting(t, inst.id)}
                              className="shrink-0 rounded border border-border px-2 py-1 text-[11px] hover:bg-accent disabled:opacity-50"
                            >
                              {busy === t.id ? "…" : "Start"}
                            </button>
                          );
                        }
                        return (
                          <button
                            disabled={!!busy}
                            onClick={() => void launch(t)}
                            className="shrink-0 rounded bg-primary/15 px-2 py-1 text-[11px] text-foreground hover:bg-primary/25 disabled:opacity-50"
                          >
                            {busy === t.id ? "…" : "Launch"}
                          </button>
                        );
                      })()}
                    </div>
                  ))}
                </div>
              </div>
            ))}
            {templates.length === 0 ? (
              <p className="px-2 py-4 text-center text-[11px] text-muted-foreground">Loading…</p>
            ) : q && groups.length === 0 ? (
              <div className="flex flex-col items-center gap-2 px-2 py-5 text-center">
                <p className="text-[11px] text-muted-foreground">
                  Nothing in the library matches “{desc.trim()}”.
                </p>
                <button
                  onClick={findAndLaunch}
                  className="rounded bg-primary/15 px-3 py-1.5 text-[12px] hover:bg-primary/25"
                >
                  Find one with an agent
                </button>
              </div>
            ) : null}
          </div>
        )}
      </div>
    </div>

    {detail && (
      <div
        className="fixed inset-0 z-[60] flex items-center justify-center bg-black/60 backdrop-blur-sm"
        onMouseDown={() => setDetail(null)}
      >
        <div
          className="flex max-h-[82vh] w-[460px] flex-col overflow-hidden rounded-xl border border-border bg-popover shadow-2xl"
          onMouseDown={(e) => e.stopPropagation()}
        >
          <div className="flex items-start gap-3 border-b border-border p-4">
            <span className="grid h-12 w-12 shrink-0 place-items-center overflow-hidden rounded-lg border border-border bg-white/5">
              <TemplateLogo id={detail.id} name={detail.name} logo={detail.logo} size={30} />
            </span>
            <div className="min-w-0 flex-1">
              <div className="text-sm font-semibold text-foreground">{detail.name}</div>
              <div className="text-[11px] text-muted-foreground">
                {detail.category}
                {detail.ui ? " · has a web UI" : ""}
              </div>
            </div>
            <button
              onClick={() => setDetail(null)}
              className="rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground"
            >
              <Icon icon={Icons.close} size={15} />
            </button>
          </div>

          <div className="min-h-0 flex-1 overflow-auto p-4">
            {(detail.desc || detail.blurb) && (
              <p className="text-[12.5px] leading-relaxed text-foreground/80">{detail.desc || detail.blurb}</p>
            )}
            <div className="mt-3 space-y-1.5">
              <DetailRow k="Image" v={detail.image} />
              {detail.ports?.length ? <DetailRow k="Ports" v={detail.ports.join(", ")} /> : null}
              {detail.env?.length ? <DetailRow k="Env" v={detail.env.join("\n")} /> : null}
              {detail.volumes?.length ? <DetailRow k="Volumes" v={detail.volumes.join("\n")} /> : null}
              {detail.ui ? <DetailRow k="Local URL" v={detail.ui} /> : null}
            </div>
          </div>

          <div className="flex items-center gap-2 border-t border-border p-3">
            {detail.site && (
              <button
                onClick={() => {
                  openInEvenBrowser(detail.site!);
                  setMinimized(true);
                }}
                className="rounded border border-border px-3 py-1.5 text-[12px] text-muted-foreground hover:bg-accent hover:text-foreground"
              >
                Website
              </button>
            )}
            <div className="ml-auto">
              {(() => {
                const inst = instOf(detail);
                if (inst?.state === "running") {
                  return detail.ui ? (
                    <button
                      onClick={() => {
                        openInEvenBrowser(detail.ui!);
                        onClose();
                      }}
                      className="rounded bg-primary/15 px-3 py-1.5 text-[12px] hover:bg-primary/25"
                    >
                      Open
                    </button>
                  ) : (
                    <span className="text-[11px] text-success">running</span>
                  );
                }
                if (inst) {
                  return (
                    <button
                      disabled={!!busy}
                      onClick={() => {
                        setDetail(null);
                        void startExisting(detail, inst.id);
                      }}
                      className="rounded border border-border px-3 py-1.5 text-[12px] hover:bg-accent disabled:opacity-50"
                    >
                      {busy === detail.id ? "…" : "Start"}
                    </button>
                  );
                }
                return (
                  <button
                    disabled={!!busy}
                    onClick={() => {
                      setDetail(null);
                      void launch(detail);
                    }}
                    className="rounded bg-primary px-3 py-1.5 text-[12px] font-medium text-primary-foreground hover:bg-primary/90 disabled:opacity-50"
                  >
                    {busy === detail.id ? "Launching…" : "Launch"}
                  </button>
                );
              })()}
            </div>
          </div>
        </div>
      </div>
    )}
    </>
  );
}
