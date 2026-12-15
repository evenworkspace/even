import { useCallback, useEffect, useState } from "react";
import { CollapsibleSection } from "@/components/CollapsibleSection";
import { DockerLaunchDialog } from "@/components/DockerLaunchDialog";
import { ServiceInfoDialog } from "@/components/ServiceInfoDialog";
import { ConfirmDialog } from "@/components/ConfirmDialog";
import { Icon, Icons } from "@/components/icons";
import { IntegrationLogo } from "@/integrations/logos";
import { cn } from "@/lib/utils";
import { openInEvenBrowser } from "@/lib/openInBrowser";
import { runInNewTerminal } from "@/lib/terminal";
import { EngineSetup } from "@/components/EngineSetup";
import { installCmdForOs, useIntegrations } from "@/lib/integrations";
import {
  useDocker,
  dockerStart,
  dockerStop,
  dockerRestart,
  dockerRemove,
  dockerImages,
  dockerImageRemove,
  firstPublishedPort,
  stacksHttpsStatus,
  stacksHttpsEnable,
  stacksHttpsDisable,
  stacksHttpsSync,
  stacksHttpsTrust,
  httpsUrlFor,
  type Image,
  type Container,
  type StacksHttps,
} from "@/integrations/docker/useDocker";

function fmtSize(bytes: number): string {
  if (bytes >= 1e9) return `${(bytes / 1e9).toFixed(1)} GB`;
  if (bytes >= 1e6) return `${Math.round(bytes / 1e6)} MB`;
  if (bytes >= 1e3) return `${Math.round(bytes / 1e3)} KB`;
  return `${bytes} B`;
}

function stateDot(state?: string): string {
  switch (state) {
    case "running":
      return "bg-success";
    case "paused":
      return "bg-warning";
    case "restarting":
      return "bg-warning animate-pulse";
    case "dead":
      return "bg-destructive";
    default:
      return "bg-muted-foreground/40"; // exited / created
  }
}

const ACT = "rounded p-1 text-muted-foreground hover:bg-accent hover:text-foreground disabled:opacity-40";

// Native Docker surface in the left sidebar (mounts only when the Docker
// integration is enabled): daemon status, a one-click service launcher, and the
// container list grouped by compose stack, plus the local images.
export function DockerSection() {
  const { items } = useIntegrations();
  const enabled = items.some((i) => i.id === "docker" && i.enabled);
  const cli = items.find((i) => i.id === "docker")?.auth.cli;
  const [showStopped, setShowStopped] = useState(true);
  const [busy, setBusy] = useState<string | null>(null);
  const [launchOpen, setLaunchOpen] = useState(false);
  const [imagesOpen, setImagesOpen] = useState(false);
  const [images, setImages] = useState<Image[]>([]);
  const [openGroups, setOpenGroups] = useState<Record<string, boolean>>({});
  const [confirmState, setConfirmState] = useState<{
    title: string;
    message: string;
    confirmLabel?: string;
    checkboxes?: { label: string; defaultChecked?: boolean }[];
    onConfirm: (checked: boolean[]) => void;
  } | null>(null);
  const [infoContainer, setInfoContainer] = useState<Container | null>(null);
  const [https, setHttps] = useState<StacksHttps | null>(null);
  const [httpsBusy, setHttpsBusy] = useState(false);
  const { status, containers, refresh } = useDocker(enabled, showStopped);

  const refreshHttps = useCallback(() => {
    stacksHttpsStatus().then(setHttps).catch(() => setHttps(null));
  }, []);
  useEffect(() => {
    if (!enabled) return;
    refreshHttps();
  }, [enabled, refreshHttps]);

  // Turn HTTPS on/off. Enabling downloads Caddy on first use and routes every
  // running web service; both can take a moment.
  const toggleHttps = async () => {
    setHttpsBusy(true);
    try {
      const next = https?.enabled ? await stacksHttpsDisable() : await stacksHttpsEnable();
      setHttps(next);
    } catch {
      refreshHttps();
    } finally {
      setHttpsBusy(false);
    }
  };
  // Install the local CA: caddy trust needs an interactive sudo/UAC prompt, so we
  // run it in a terminal where the user can authenticate, then re-check status.
  const trustHttps = async () => {
    try {
      const { command } = await stacksHttpsTrust();
      runInNewTerminal(command);
    } catch {
      /* surfaced on next status */
    }
    setTimeout(refreshHttps, 8000);
  };

  if (!enabled) return null;

  const toggleImages = () => {
    const next = !imagesOpen;
    setImagesOpen(next);
    if (next) dockerImages().then(setImages).catch(() => setImages([]));
  };

  const act = async (id: string, fn: (id: string) => Promise<void>) => {
    setBusy(id);
    try {
      await fn(id);
    } catch {
      /* surfaces on next refresh */
    } finally {
      setBusy(null);
      refresh();
      syncHttps(); // a started/stopped service may add or drop an HTTPS route
    }
  };

  // Re-route the HTTPS proxy after the service set changes (no-op unless on).
  const syncHttps = () => {
    if (https?.enabled) stacksHttpsSync().then(setHttps).catch(() => {});
  };

  // Remove a whole compose stack at once (force-removes every member), optionally
  // deleting each member's named volumes and source images.
  const actGroup = async (
    project: string,
    members: Container[],
    volumes: boolean,
    images: boolean
  ) => {
    setBusy(`grp-${project}`);
    try {
      await Promise.all(members.map((m) => dockerRemove(m.id, volumes, images).catch(() => {})));
    } finally {
      setBusy(null);
      refresh();
    }
  };

  const dockerLogo = <IntegrationLogo id="stacks" size={15} className="shrink-0" />;
  const running = status?.containers_running ?? 0;
  const live = !!status?.running;

  // Group "related" containers by compose stack; standalone ones stay loose.
  const groups = new Map<string, Container[]>();
  const loose: Container[] = [];
  for (const c of containers) {
    if (c.project) (groups.get(c.project) ?? groups.set(c.project, []).get(c.project)!).push(c);
    else loose.push(c);
  }

  // One container row, leading state dot, name + image·ports, hover actions.
  const row = (c: Container, nested = false) => {
    const port = firstPublishedPort(c.ports);
    const isRunning = c.state === "running";
    return (
      <div
        key={c.id}
        className={cn(
          "group/dc flex items-start gap-1.5 rounded py-1 text-[11px] hover:bg-accent/40",
          nested ? "pl-3 pr-1" : "px-1"
        )}
      >
        {/* loose containers put their status dot in the same 11px column as the
            stack chevrons, so their names line up with stack names. mt aligns the
            dot with the (top) name line now that the row stacks vertically. */}
        {nested ? (
          <span className={cn("mt-[5px] h-2 w-2 shrink-0 rounded-full", stateDot(c.state))} title={c.state} />
        ) : (
          <span className="mt-[5px] flex w-[11px] shrink-0 justify-center" title={c.state}>
            <span className={cn("h-2 w-2 rounded-full", stateDot(c.state))} />
          </span>
        )}
        {/* name + source take the full remaining width (no action column stealing
            space), so long container names read clearly. Actions sit BELOW and
            expand on hover (zero reserved height when idle). */}
        <div className="min-w-0 flex-1 leading-tight">
          <div className="flex items-center gap-1.5">
            <span className="truncate text-foreground/90">{c.name}</span>
            {c.managed && (
              <span className="shrink-0 rounded-sm bg-primary/15 px-1 text-[8px] font-medium text-primary">
                even
              </span>
            )}
          </div>
          <div className="truncate text-[10px] text-muted-foreground/70">
            {c.image}
            {c.ports ? ` · ${c.ports}` : ""}
          </div>
          <div className="grid grid-rows-[0fr] transition-[grid-template-rows] duration-150 group-hover/dc:grid-rows-[1fr]">
            <div className="overflow-hidden">
              <div className="flex flex-wrap items-center gap-0.5 pt-1">
                {/* Open only web services in the browser (a DB port returns
                    garbage); prefer the trusted HTTPS URL when the proxy is up. */}
                {(c.kind === "web" || c.ui) && isRunning && (c.ui || port) && (
                  <button
                    onClick={() =>
                      openInEvenBrowser(httpsUrlFor(c.name, https) || c.ui || `http://localhost:${port}`)
                    }
                    title="Open"
                    className={ACT}
                  >
                    <Icon icon={Icons.external} size={12} />
                  </button>
                )}
                <button onClick={() => setInfoContainer(c)} title="Details, credentials, env" className={ACT}>
                  <Icon icon={Icons.info} size={12} />
                </button>
                <button
                  onClick={() => runInNewTerminal(`docker logs -f --tail 200 ${c.name || c.id}`)}
                  title="Logs"
                  className={ACT}
                >
                  <Icon icon={Icons.board} size={12} />
                </button>
                {isRunning && (
                  <button
                    onClick={() => runInNewTerminal(`docker exec -it ${c.name || c.id} sh`)}
                    title="Shell"
                    className={ACT}
                  >
                    <Icon icon={Icons.terminal} size={12} />
                  </button>
                )}
                <button
                  disabled={busy === c.id}
                  onClick={() => void act(c.id, isRunning ? dockerStop : dockerStart)}
                  title={isRunning ? "Stop" : "Start"}
                  className={cn(ACT, "font-mono text-[10px] leading-none")}
                >
                  {isRunning ? "■" : "▶"}
                </button>
                <button disabled={busy === c.id} onClick={() => void act(c.id, dockerRestart)} title="Restart" className={ACT}>
                  <Icon icon={Icons.reload} size={11} />
                </button>
                <button
                  disabled={busy === c.id}
                  onClick={() =>
                    setConfirmState({
                      title: "Remove container",
                      message: `Remove container “${c.name}”? This deletes the container.`,
                      checkboxes: [
                        { label: "Also delete its volumes (data)", defaultChecked: true },
                        { label: "Also delete its image", defaultChecked: true },
                      ],
                      onConfirm: ([vol, img]) => void act(c.id, (id) => dockerRemove(id, vol, img)),
                    })
                  }
                  title="Remove"
                  className={cn(ACT, "hover:text-destructive")}
                >
                  <Icon icon={Icons.trash} size={12} />
                </button>
              </div>
            </div>
          </div>
        </div>
      </div>
    );
  };

  return (
    <>
      <CollapsibleSection iconNode={dockerLogo} icon={Icons.apps} label="Stacks" count={live ? running : undefined}>
        {/* status + primary action, dot sits in the same 11px leading column as
            the container chevrons/dots so "Running…" lines up with the list */}
        <div className="flex items-center gap-1.5 px-1 py-1">
          <span className="flex w-[11px] shrink-0 items-center justify-center">
            <span className={cn("h-2 w-2 rounded-full", live ? "bg-success" : "bg-muted-foreground/40")} />
          </span>
          <span className="min-w-0 flex-1 truncate text-[11px] text-muted-foreground">
            {live
              ? `Engine running${status?.version ? ` · ${status.version}` : ""}`
              : status?.installed
                ? "Engine stopped, start Docker / OrbStack"
                : "Engine not installed"}
          </span>
          {live && (
            <button
              onClick={() => setLaunchOpen(true)}
              className="shrink-0 rounded bg-primary/15 px-2 py-0.5 text-[10.5px] font-medium text-foreground hover:bg-primary/25"
            >
              + Service
            </button>
          )}
        </div>

        {status && !status.installed && (
          <EngineSetup
            about="Stacks runs apps like databases and websites on this computer, each in its own box. It needs Docker."
            ask="Please install Docker on this computer so I can use Stacks in Even, and tell me if you need anything from me."
            command={cli ? installCmdForOs(cli) : undefined}
            hint={cli?.installHint}
          />
        )}

        {/* HTTPS: load services over trusted https://<service>.localhost so secure
            cookies, Safari/WebViews, and modern apps work. When it's on and the
            certificate is trusted, it collapses to a green dot (turn-off on hover);
            otherwise it surfaces the one action needed (Enable, or Trust). */}
        {live &&
          (() => {
            const active = !!(https?.running && https?.trusted);
            return (
              <div className="group/https flex items-center gap-1.5 px-1 pb-1">
                <span className="flex w-[11px] shrink-0 items-center justify-center" title={active ? "HTTPS active" : undefined}>
                  <span
                    className={cn(
                      "h-2 w-2 rounded-full",
                      active ? "bg-success" : https?.running ? "bg-warning" : "bg-muted-foreground/40"
                    )}
                  />
                </span>
                <span className="min-w-0 flex-1 truncate text-[11px] text-muted-foreground">
                  {active
                    ? "HTTPS active"
                    : https?.running
                      ? "HTTPS on · trust the certificate to finish"
                      : "HTTPS off"}
                </span>
                {https?.running && !https?.trusted && (
                  <button
                    onClick={trustHttps}
                    title="Install the local certificate (one-time admin prompt)"
                    className="shrink-0 rounded bg-warning/15 px-2 py-0.5 text-[10.5px] font-medium text-warning hover:bg-warning/25 dark:text-warning"
                  >
                    Trust
                  </button>
                )}
                {!https?.enabled && (
                  <button
                    onClick={toggleHttps}
                    disabled={httpsBusy}
                    className="shrink-0 rounded bg-primary/10 px-2 py-0.5 text-[10.5px] font-medium text-foreground hover:bg-primary/20 disabled:opacity-50"
                  >
                    {httpsBusy ? "…" : "Enable"}
                  </button>
                )}
                {https?.enabled && (
                  <button
                    onClick={toggleHttps}
                    disabled={httpsBusy}
                    title="Turn off HTTPS"
                    className="shrink-0 rounded px-1.5 py-0.5 text-[10px] text-muted-foreground/70 opacity-0 hover:bg-accent hover:text-foreground group-hover/https:opacity-100 disabled:opacity-50"
                  >
                    {httpsBusy ? "…" : "Turn off"}
                  </button>
                )}
              </div>
            );
          })()}

        {live && (
          <>
            {/* containers subheader, "Containers" aligns with the names below */}
            <div className="mt-1 flex items-center gap-1.5 px-1 pt-0.5">
              <span className="w-[11px] shrink-0" />
              <span className="text-[11px] font-semibold text-muted-foreground/70">
                Containers
              </span>
              <span className="text-[9px] text-muted-foreground/60">{containers.length}</span>
              <button
                onClick={() => setShowStopped((v) => !v)}
                title={showStopped ? "Hide stopped containers" : "Show stopped containers"}
                className="ml-auto rounded p-0.5 text-muted-foreground/70 hover:bg-accent hover:text-foreground"
              >
                <Icon icon={showStopped ? Icons.eye : Icons.eyeOff} size={13} />
              </button>
            </div>

            {containers.length === 0 ? (
              <p className="py-1 text-[11px] text-muted-foreground/70">
                No containers yet, launch a service to get started.
              </p>
            ) : (
              <div className="mt-0.5">
                {/* compose stacks */}
                {[...groups.entries()].map(([project, members]) => {
                  const open = openGroups[project] ?? false;
                  const runCount = members.filter((m) => m.state === "running").length;
                  return (
                    <div key={`grp-${project}`} className="group/grp">
                      <div className="flex items-center gap-1.5 rounded px-1 py-1 text-[11px] hover:bg-accent/40">
                        <button
                          onClick={() => setOpenGroups((g) => ({ ...g, [project]: !open }))}
                          className="flex min-w-0 flex-1 items-center gap-1.5 text-left"
                        >
                          <Icon
                            icon={Icons.chevron}
                            size={11}
                            className={cn("shrink-0 text-muted-foreground transition-transform", open && "rotate-90")}
                          />
                          <span className="min-w-0 flex-1 truncate font-medium text-foreground/90">{project}</span>
                        </button>
                        <span
                          className={cn(
                            "h-1.5 w-1.5 shrink-0 rounded-full",
                            runCount > 0 ? "bg-success" : "bg-muted-foreground/40"
                          )}
                        />
                        <span className="shrink-0 text-[9px] text-muted-foreground/70">
                          {runCount}/{members.length}
                        </span>
                        <button
                          disabled={!!busy}
                          onClick={() =>
                            setConfirmState({
                              title: "Remove stack",
                              message: `Remove the “${project}” stack (${members.length} container${
                                members.length === 1 ? "" : "s"
                              })?`,
                              checkboxes: [
                                { label: "Also delete its volumes (data)", defaultChecked: true },
                                { label: "Also delete its images", defaultChecked: true },
                              ],
                              onConfirm: ([vol, img]) => void actGroup(project, members, vol, img),
                            })
                          }
                          title="Remove stack"
                          className={cn(ACT, "opacity-0 group-hover/grp:opacity-100 hover:text-destructive")}
                        >
                          <Icon icon={Icons.trash} size={12} />
                        </button>
                      </div>
                      {open && (
                        <div className="ml-2 border-l border-border/40">{members.map((m) => row(m, true))}</div>
                      )}
                    </div>
                  );
                })}
                {/* standalone containers */}
                {loose.map((c) => row(c))}
              </div>
            )}

            {/* images */}
            <div className="mt-1.5 border-t border-border/40 pt-1.5">
              <button
                onClick={toggleImages}
                className="flex w-full items-center gap-1.5 text-left text-[11px] font-semibold text-muted-foreground/70 hover:text-foreground"
              >
                <Icon
                  icon={Icons.chevron}
                  size={11}
                  className={cn("shrink-0 transition-transform", imagesOpen && "rotate-90")}
                />
                Images
                {images.length ? <span className="text-[9px] text-muted-foreground/60">{images.length}</span> : null}
              </button>
              {imagesOpen && (
                <div className="mt-0.5 max-h-40 space-y-0.5 overflow-y-auto">
                  {images.length === 0 ? (
                    <p className="px-1 py-1 text-[10px] text-muted-foreground/70">No images.</p>
                  ) : (
                    images.map((im) => (
                      <div
                        key={im.id}
                        className="group/im flex items-center gap-2 rounded px-1 py-0.5 text-[11px] hover:bg-accent/40"
                      >
                        <span className="min-w-0 flex-1 truncate font-mono text-[10px] text-foreground/80">
                          {im.tag}
                        </span>
                        <span className="shrink-0 text-[9px] text-muted-foreground/70">{fmtSize(im.size)}</span>
                        <button
                          onClick={() =>
                            setConfirmState({
                              title: "Remove image",
                              message: `Remove image ${im.tag}?`,
                              onConfirm: () =>
                                void dockerImageRemove(im.id)
                                  .then(() => dockerImages().then(setImages))
                                  .catch(() => {}),
                            })
                          }
                          title="Remove image"
                          className={cn(ACT, "opacity-0 hover:text-destructive group-hover/im:opacity-100")}
                        >
                          <Icon icon={Icons.trash} size={11} />
                        </button>
                      </div>
                    ))
                  )}
                </div>
              )}
            </div>
          </>
        )}
      </CollapsibleSection>

      {launchOpen && (
        <DockerLaunchDialog
          onClose={() => setLaunchOpen(false)}
          onLaunched={() => {
            refresh();
            syncHttps();
          }}
        />
      )}
      {infoContainer && (
        <ServiceInfoDialog
          container={infoContainer}
          onClose={() => setInfoContainer(null)}
          onChanged={() => {
            refresh();
            syncHttps();
          }}
        />
      )}
      {confirmState && (
        <ConfirmDialog
          title={confirmState.title}
          message={confirmState.message}
          confirmLabel={confirmState.confirmLabel}
          checkboxes={confirmState.checkboxes}
          onConfirm={confirmState.onConfirm}
          onClose={() => setConfirmState(null)}
        />
      )}
    </>
  );
}
