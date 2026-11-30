import { useSyncExternalStore } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

// Tor routing for browser Spaces (src-tauri/src/tor.rs). The daemon is shared by
// every Tor tab in every browser pane, so its status lives in one small external
// store fed by the backend's "tor-status" events.

export type TorStatus = {
  state: "off" | "downloading" | "starting" | "bootstrapping" | "ready" | "error";
  progress: number;
  summary: string;
  socksPort: number | null;
  error: string | null;
  supported: boolean;
  // What "New circuit" renews: this tab only, or every Tor tab (Windows, where a
  // tab's own browser process keeps the proxy it started with).
  circuitScope: "tab" | "all";
};

const OFF: TorStatus = {
  state: "off",
  progress: 0,
  summary: "",
  socksPort: null,
  error: null,
  supported: true,
  circuitScope: "tab",
};

let cache: TorStatus = OFF;
const subs = new Set<() => void>();
let wired = false;

function set(st: TorStatus) {
  cache = st;
  subs.forEach((f) => f());
}

// Subscribe to the backend once, on first use, and seed from tor_status.
function wire() {
  if (wired) return;
  wired = true;
  void listen<TorStatus>("tor-status", (e) => set(e.payload)).catch(() => {});
  void invoke<TorStatus>("tor_status").then(set).catch(() => {});
}

export function torStatusNow(): TorStatus {
  wire();
  return cache;
}

export function useTorStatus(): TorStatus {
  wire();
  return useSyncExternalStore(
    (f) => {
      subs.add(f);
      return () => subs.delete(f);
    },
    () => cache
  );
}

// Lazy start: called when a Tor tab needs the daemon. Idempotent in the backend.
export const torStart = () =>
  invoke<TorStatus>("tor_start")
    .then(set)
    .catch(() => {});
export const torNewCircuit = (label: string) => invoke<void>("tor_new_circuit", { label });
export const torNewIdentity = () => invoke<void>("tor_new_identity");

// The store id a Space hands its tabs; BrowserPane turns it into "tor:<label>"
// so every Tor tab gets its own ephemeral store and its own circuit.
export const TOR_STORE = "tor";
export const isTorStore = (s?: string | null) => !!s && (s === TOR_STORE || s.startsWith("tor:"));

// Tor's brand purple, used for every Tor indicator.
export const TOR_PURPLE = "#7d4698";

export const torStatusText = (st: TorStatus): string => {
  switch (st.state) {
    case "ready":
      return "Connected";
    case "downloading":
      return `Downloading Tor ${st.progress}%`;
    case "starting":
      return "Starting Tor";
    case "bootstrapping":
      return `Connecting ${st.progress}%${st.summary ? `: ${st.summary}` : ""}`;
    case "error":
      return st.error || "Tor could not start";
    default:
      return "Off";
  }
};
