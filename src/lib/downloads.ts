import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

// Browser downloads: the backend (src-tauri/src/download.rs) decides where each
// file goes (asking via a native Save panel by default, remembering the folder)
// and emits `browser-download` events as a download starts and finishes. This
// module keeps a small live list of them for the toolbar DownloadsMenu.

export type DownloadItem = {
  id: number;
  url: string;
  path: string;
  name: string;
  status: "active" | "done" | "failed" | "cancelled";
  received: number;
  total: number | null;
};

export type DownloadSettings = { dir: string; ask: boolean };

let items: DownloadItem[] = []; // newest first
const subs = new Set<() => void>();
let started = false;

// Per-download speed, derived from successive `received` samples over wall-clock
// time (the backend doesn't send a rate). Smoothed so the read-out is stable.
const speed = new Map<number, number>(); // id -> bytes/sec
const lastSample = new Map<number, { bytes: number; t: number }>();

/** Current smoothed download speed (bytes/sec) for an active download, or 0. */
export const downloadSpeed = (id: number) => speed.get(id) ?? 0;

/** True while any download is in flight (used to defer tab discarding). */
export const hasActiveDownloads = () => items.some((d) => d.status === "active");

/** Human-readable bytes, e.g. 12.3 MB. */
export function formatBytes(n: number): string {
  if (!n || n < 1) return "0 B";
  const u = ["B", "KB", "MB", "GB", "TB"];
  const i = Math.min(u.length - 1, Math.floor(Math.log(n) / Math.log(1024)));
  return `${(n / 1024 ** i).toFixed(i === 0 ? 0 : 1)} ${u[i]}`;
}

function emit() {
  subs.forEach((f) => f());
}

function upsert(it: DownloadItem) {
  if (it.status === "active") {
    const prev = lastSample.get(it.id);
    const now = performance.now();
    if (prev && now > prev.t && it.received >= prev.bytes) {
      const inst = ((it.received - prev.bytes) * 1000) / (now - prev.t);
      const sm = speed.get(it.id) ?? inst;
      speed.set(it.id, sm * 0.6 + inst * 0.4); // EMA
    }
    lastSample.set(it.id, { bytes: it.received, t: now });
  } else {
    speed.delete(it.id);
    lastSample.delete(it.id);
  }
  const i = items.findIndex((x) => x.id === it.id);
  if (i >= 0) {
    const next = items.slice();
    next[i] = it;
    items = next;
  } else {
    items = [it, ...items].slice(0, 50);
  }
  emit();
}

// Seed from the backend once, then track live updates. The `started` flag (set
// synchronously) prevents a double listener if the hook mounts twice.
async function ensureStarted() {
  if (started) return;
  started = true;
  try {
    items = await invoke<DownloadItem[]>("downloads_list");
    emit();
  } catch {
    /* backend not ready */
  }
  void listen<DownloadItem>("browser-download", (e) => upsert(e.payload));
}

export function useDownloads(): DownloadItem[] {
  const [, force] = useState(0);
  useEffect(() => {
    void ensureStarted();
    const cb = () => force((n) => n + 1);
    subs.add(cb);
    return () => {
      subs.delete(cb);
    };
  }, []);
  return items;
}

export const activeCount = (list: DownloadItem[]) =>
  list.filter((d) => d.status === "active").length;

/** Cancel an in-flight download (Rust streams http/https downloads, so they stop
 *  promptly and the partial file is removed). */
export const cancelDownload = (id: number) => invoke<void>("download_cancel", { id });

export const downloadSettings = () => invoke<DownloadSettings>("download_settings");
export const setDownloadAsk = (ask: boolean) => invoke<void>("download_set_ask", { ask });
export const chooseDownloadDir = () => invoke<string | null>("download_choose_dir");
export const revealDownload = (path: string) => invoke<void>("download_reveal", { path });
export const openDownload = (path: string) => invoke<void>("download_open", { path });
export const clearDownloads = async () => {
  await invoke<void>("downloads_clear").catch(() => {});
  items = [];
  speed.clear();
  lastSample.clear();
  emit();
};
