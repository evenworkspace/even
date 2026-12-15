import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

// Even Computer: local virtual machines (QEMU) driven by the computers_* Tauri
// commands. Agents reach the same machines through the bridge (/computers/*).

export type ComputersStatus = {
  enabled: boolean;
  qemu_installed: boolean;
  qemu_path?: string | null;
  qemu_version?: string | null;
  qemu_img: boolean;
  accel: string;
  arch: string;
  install_hint: string;
  images: string[];
  ios: { available: boolean; reason?: string; idb?: boolean };
  android: { available: boolean; reason?: string; emulator?: boolean; image?: boolean };
  windows_iso: { ready: boolean; path?: string; stage?: string; received?: number; total?: number; error?: string | null };
};

export type ComputerTemplate = {
  id: string;
  name: string;
  version: string;
  summary: string;
  user: string;
  password: string;
  defaults: { cpus: number; memoryMb: number; diskGb: number };
  agent?: string;
  kind?: string;
};

export type Computer = {
  id: string;
  name: string;
  template: string;
  arch: string;
  cpus: number;
  memory_mb: number;
  disk_gb: number;
  desktop: boolean;
  user: string;
  password: string;
  created_at: number;
  provisioned: boolean;
  running: boolean;
  kind?: string;
  // "paused": running, but asleep or stopped on an error; `step` says which.
  phase: "preparing" | "failed" | "stopped" | "booting" | "provisioning" | "ready" | "paused";
  step?: string | null;
  ssh_port?: number | null;
  disk_used_mb: number;
  /** Pane zoom (1 = native; 0 = never set). */
  zoom: number;
  /** Phones: "portrait" (or ""), "landscape_left", "landscape_right". */
  orientation?: string;
};

export type ImageProgress = {
  template: string;
  stage: "download" | "verify" | "extract" | "convert" | "done" | "error";
  received: number;
  total: number;
  error?: string | null;
};

export type CreateSpec = {
  name?: string;
  template?: string;
  cpus?: number;
  memory_mb?: number;
  disk_gb?: number;
  desktop?: boolean;
};

export const computersStatus = () => invoke<ComputersStatus>("computers_status");
export const computersTemplates = () => invoke<ComputerTemplate[]>("computers_templates");
export const computersList = () => invoke<Computer[]>("computers_list");
export const computersCreate = (spec: CreateSpec) => invoke<Computer>("computers_create", { spec });
export const computersStart = (id: string) => invoke<Computer>("computers_start", { id });
export const computersStop = (id: string, force = false) => invoke<void>("computers_stop", { id, force });
export const computersRestart = (id: string) => invoke<void>("computers_restart", { id });
export const computersDelete = (id: string) => invoke<void>("computers_delete", { id });
export const computersRename = (id: string, name: string) => invoke<Computer>("computers_rename", { id, name });
export const computersDisplay = (id: string) =>
  invoke<{ url: string; password: string; kind: "vnc" | "mjpeg" }>("computers_display", { id });
export const computersShellCommand = (id: string) => invoke<string>("computers_shell_command", { id });
export const computersSetScale = (id: string, scale: number) =>
  invoke<string>("computers_set_scale", { id, scale });
export const computersGetWindows = () => invoke<string>("computers_get_windows");
export const computersFitDisplay = (id: string, width: number, height: number) =>
  invoke<string>("computers_fit_display", { id, width, height });
export const computersSetZoom = (id: string, zoom: number) =>
  invoke<number>("computers_set_zoom", { id, zoom });
export const computersRotate = (id: string, orientation: string) =>
  invoke<string>("computers_rotate", { id, orientation });
export const computersInput = (id: string, spec: Record<string, unknown>) =>
  invoke<string>("computers_input", { id, spec });

/** Human label for a provisioning step the guest reports. */
export function stepLabel(step?: string | null): string {
  switch (step) {
    case "updating":
      return "Updating packages";
    case "installing-kernel":
      return "Installing the kernel";
    case "installing-desktop":
      return "Installing the desktop";
    case "finishing":
      return "Finishing setup";
    case "android":
      return "Installing the Android emulator";
    case "installing-windows":
      return "Installing Windows";
    case "installing-ssh":
      return "Setting up remote access";
    case "configuring":
      return "Configuring Windows";
    case "failed":
      return "Setup failed";
    default:
      return "Setting up";
  }
}

/** Open a computer's screen in the Computer column. */
export function openComputer(id: string) {
  window.dispatchEvent(new CustomEvent("even-open-computer", { detail: { id } }));
}

// One shared poller for every mounted surface (sidebar + column), so they show
// the same state and the backend sees one status call per tick, not one each.
type Snapshot = { status: ComputersStatus | null; computers: Computer[]; progress: Record<string, ImageProgress> };
let snap: Snapshot = { status: null, computers: [], progress: {} };
const subs = new Set<(s: Snapshot) => void>();
let timer: number | undefined;
let unlisten: Array<Promise<() => void>> = [];

function publish(next: Partial<Snapshot>) {
  snap = { ...snap, ...next };
  subs.forEach((f) => f(snap));
}

function tick() {
  // Nobody is looking: the next tick after they come back catches up.
  if (document.hidden) return;
  computersStatus()
    .then((status) => publish({ status }))
    .catch(() => {});
  computersList()
    .then((computers) => publish({ computers }))
    .catch(() => {});
}

function startPolling() {
  if (timer !== undefined) return;
  tick();
  timer = window.setInterval(tick, 4000);
  unlisten = [
    listen<ImageProgress>("computers://progress", (e) =>
      publish({ progress: { ...snap.progress, [e.payload.template]: e.payload } })
    ),
    listen("computers://changed", () => tick()),
  ];
}

function stopPolling() {
  if (timer !== undefined) window.clearInterval(timer);
  timer = undefined;
  unlisten.forEach((u) => u.then((f) => f()).catch(() => {}));
  unlisten = [];
}

/** Ask every mounted surface to refresh now (after an action). */
export function refreshComputers() {
  if (timer !== undefined) tick();
}

export function useComputers(enabled: boolean) {
  const [state, setState] = useState<Snapshot>(snap);
  const refresh = useCallback(() => refreshComputers(), []);
  useEffect(() => {
    if (!enabled) return;
    subs.add(setState);
    setState(snap);
    startPolling();
    return () => {
      subs.delete(setState);
      if (subs.size === 0) stopPolling();
    };
  }, [enabled]);
  if (!enabled) return { status: null, computers: [] as Computer[], progress: {}, refresh };
  return { ...state, refresh };
}
