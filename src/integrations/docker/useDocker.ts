import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";

// Docker integration — talks to the bollard-backed Tauri commands.

export type DockerStatus = {
  installed: boolean; // docker CLI present
  running: boolean; // daemon reachable
  version?: string | null;
  containers_running: number;
  containers_total: number;
  reason?: string | null;
};

export type Container = {
  id: string;
  name: string;
  image?: string;
  state?: string; // running | exited | created | paused | restarting | dead
  status?: string; // "Up 3 minutes", "Exited (0) 1 hour ago"
  ports?: string; // "8080:80, 443:443"
  managed?: boolean; // launched by Even (even.managed=true)
  project?: string | null; // compose stack (com.docker.compose.project), groups related
  service?: string | null; // compose service name
  template?: string | null; // even.template=<id> for one-click launches
  kind?: string | null; // web | db | kv | broker | tool (from the template)
  ui?: string | null; // web UI url, when kind == web
};

export type ServiceAuth = { user?: string; password?: string; note?: string };
export type Inspect = {
  id: string;
  name: string;
  image?: string;
  status?: string;
  health?: string | null;
  env?: string[] | null;
  mounts?: { name?: string; type?: string; source?: string; destination?: string; rw?: boolean }[];
  project?: string | null;
  template?: string | null;
  tplName?: string | null;
  kind?: string | null;
  ui?: string | null;
  connect?: string | null;
  auth?: ServiceAuth | null;
  agent?: string | null;
  tplEnv?: string[] | null; // the template's declared, user-configurable env (KEY=DEFAULT)
};
export const dockerInspect = (id: string) => invoke<Inspect>("docker_inspect", { id });
export const dockerRecreate = (id: string, env: string[]) =>
  invoke<string>("docker_recreate", { id, env });

export type Template = {
  id: string;
  name: string;
  category: string;
  image: string;
  ports?: string[];
  env?: string[];
  volumes?: string[];
  ui?: string;
  blurb?: string;
  /** Logo URL published with the catalog entry (wins over the built-in map). */
  logo?: string;
  desc?: string; // longer description (detail view)
  site?: string; // official project URL (detail view)
  repo?: string; // source repo URL (detail view)
};

// ---- Even Stacks HTTPS proxy (managed Caddy + local CA) ----
export type StacksHttps = {
  installed: boolean; // caddy binary downloaded
  running: boolean; // proxy serving
  enabled: boolean; // user turned it on (auto-resumes on launch)
  trusted: boolean; // local CA installed in the OS trust store
  ca_present: boolean;
  port: number; // shared HTTPS port (default 7443)
  version: string;
};
export const stacksHttpsStatus = () => invoke<StacksHttps>("stacks_https_status");
export const stacksHttpsEnable = () => invoke<StacksHttps>("stacks_https_enable");
export const stacksHttpsDisable = () => invoke<StacksHttps>("stacks_https_disable");
export const stacksHttpsSync = () => invoke<StacksHttps>("stacks_https_sync");
export const stacksHttpsTrust = () => invoke<{ command: string; trusted: boolean }>("stacks_https_trust");

// The HTTPS subdomain a service is routed under: its container name minus Even's
// `even-` prefix, sanitized to a DNS-safe label. Must match the Rust side.
export function subdomainFor(name: string): string {
  return name
    .replace(/^even-/, "")
    .toLowerCase()
    .replace(/[^a-z0-9-]/g, "-")
    .replace(/^-+|-+$/g, "");
}
// The trusted HTTPS URL for a web service, when the proxy is up.
export function httpsUrlFor(name: string, https: StacksHttps | null): string | null {
  if (!https?.running) return null;
  const sub = subdomainFor(name);
  return sub ? `https://${sub}.localhost:${https.port}` : null;
}

export const dockerStatus = () => invoke<DockerStatus>("docker_status");
export const dockerPs = (all: boolean) => invoke<Container[]>("docker_ps", { all });
export const dockerStart = (id: string) => invoke<void>("docker_start", { id });
export const dockerStop = (id: string) => invoke<void>("docker_stop", { id });
export const dockerRestart = (id: string) => invoke<void>("docker_restart", { id });
export const dockerRemove = (id: string, volumes = false, images = false) =>
  invoke<void>("docker_remove", { id, volumes, images });
export type Image = { id: string; tag: string; size: number; created: number };
export const dockerImages = () => invoke<Image[]>("docker_images");
export const dockerImageRemove = (id: string) => invoke<void>("docker_image_remove", { id });
export const dockerTemplates = () => invoke<Template[]>("docker_templates");
export const dockerRefreshCatalog = () => invoke<number>("docker_refresh_catalog");
export const dockerLaunchTemplate = (id: string, name?: string) =>
  invoke<string>("docker_launch_template", { id, name });
export const dockerPull = (image: string) => invoke<string>("docker_pull", { image });

// First published host port from a "8080:80, 443:443" string, for an "Open" link.
export function firstPublishedPort(ports?: string): number | null {
  if (!ports) return null;
  for (const part of ports.split(",")) {
    const host = part.trim().split(":")[0];
    const n = parseInt(host, 10);
    if (Number.isFinite(n) && n > 0) return n;
  }
  return null;
}

// Poll docker status + containers while `enabled`; faster while the daemon is up.
// Returns a manual `refresh()` for after an action.
export function useDocker(enabled: boolean, all: boolean) {
  const [status, setStatus] = useState<DockerStatus | null>(null);
  const [containers, setContainers] = useState<Container[]>([]);
  // Bumping this re-runs the polling effect immediately (used by refresh()).
  const [nonce, setNonce] = useState(0);
  const refresh = useCallback(() => setNonce((n) => n + 1), []);

  useEffect(() => {
    if (!enabled) {
      setStatus(null);
      setContainers([]);
      return;
    }
    // Each effect instance owns its own cancel flag + timer, so a stale run (e.g.
    // after `all` toggles mid-fetch) can never set state or schedule another tick.
    // Without this, two polling chains with different `all` would fight → flicker.
    let cancelled = false;
    let timer: number | undefined;

    const schedule = (ms: number) => {
      if (!cancelled) timer = window.setTimeout(tick, ms);
    };
    const tick = () => {
      dockerStatus()
        .then((s) => {
          if (cancelled) return;
          setStatus(s);
          if (s.running) {
            dockerPs(all)
              .then((c) => !cancelled && setContainers(c))
              .catch(() => !cancelled && setContainers([]))
              .finally(() => schedule(4000));
          } else {
            setContainers([]);
            schedule(12000);
          }
        })
        .catch(() => schedule(12000));
    };
    tick();
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [enabled, all, nonce]);

  return { status, containers, refresh };
}
