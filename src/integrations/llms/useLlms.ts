import { useCallback, useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

// Even LLMs integration: talks to the llms_* Tauri commands.

export type GpuInfo = {
  vendor: string; // Apple | NVIDIA | AMD | Intel | GPU
  name: string;
  vram_mb?: number | null; // null for Apple unified memory (see gpu_budget_mb)
};

export type HardwareSpecs = {
  os: string;
  arch: string;
  ram_total_mb: number;
  ram_avail_mb: number;
  cpu_model: string;
  cpu_physical_cores: number;
  cpu_logical_cores: number;
  gpus: GpuInfo[];
  gpu_budget_mb?: number | null; // Apple unified: usable GPU offload budget
  backends: string[]; // metal | cuda | vulkan | rocm | cpu
};

export type Recommendation = {
  runnable: "gpu" | "gpu-partial" | "cpu" | "no";
  quant: string;
  ctx: number;
  ngl: number;
  threads: number;
  tag: "fast" | "ok" | "slow" | "no";
  tps: number;
  note: string;
};

export type HfModel = { repo: string; downloads: number; likes: number };
export type HfFile = {
  file: string;
  quant: string;
  size: number;
  size_gb: number;
  sha256: string | null;
  downloaded: boolean;
  recommendation: Recommendation;
};
export type InstalledModel = { id: string; name: string; file: string; size: number; custom: boolean; ctx?: number };

export type RecommendedModel = {
  id: string;
  name: string;
  params: string;
  use: string;
  tools: boolean;
  size_gb: number;
  desc?: string;
  agent?: string;
  downloaded: boolean;
  recommendation: Recommendation;
};

export type LlmsStatus = {
  enabled: boolean;
  engine_downloaded: boolean;
  engine_build: string;
  models_installed: number;
  running: { id: string; port: number }[];
};

export type Progress = { received: number; total: number; done?: boolean };

export const llmsStatus = () => invoke<LlmsStatus>("llms_status");
export const llmsHardware = () => invoke<HardwareSpecs>("llms_hardware");
export const llmsRecommended = () => invoke<RecommendedModel[]>("llms_recommended");
export const llmsDownload = (id: string) => invoke<void>("llms_download", { id });
export const llmsRun = (id: string) =>
  invoke<{ id: string; port: number; base_url: string }>("llms_run", { id });
export const llmsStop = (id: string) => invoke<void>("llms_stop", { id });
export const llmsRemove = (id: string) => invoke<void>("llms_remove", { id });
export const llmsEndpoint = (id: string) =>
  invoke<{ base_url: string; api_key: string; model: string }>("llms_endpoint", { id });
export const llmsModels = () => invoke<InstalledModel[]>("llms_models");
export const llmsSearch = (query: string) => invoke<HfModel[]>("llms_search", { query });
export const llmsRepoFiles = (repo: string) => invoke<HfFile[]>("llms_repo_files", { repo });
export const llmsDownloadFile = (repo: string, file: string) =>
  invoke<string>("llms_download_file", { repo, file });

// Format a megabyte count as a friendly GB string ("36 GB", "23.5 GB").
export function fmtGb(mb?: number | null): string {
  if (!mb || mb <= 0) return "";
  const gb = mb / 1024;
  return gb >= 10 ? `${Math.round(gb)} GB` : `${gb.toFixed(1)} GB`;
}

export function useLlms(enabled: boolean) {
  const [status, setStatus] = useState<LlmsStatus | null>(null);
  const [hardware, setHardware] = useState<HardwareSpecs | null>(null);
  const [models, setModels] = useState<RecommendedModel[]>([]);
  const [custom, setCustom] = useState<InstalledModel[]>([]);
  const [progress, setProgress] = useState<Record<string, Progress>>({});
  const [nonce, setNonce] = useState(0);
  const refresh = useCallback(() => setNonce((n) => n + 1), []);

  // Poll status; refresh the recommended list alongside it (cheap, reflects
  // download/run state changes).
  useEffect(() => {
    if (!enabled) {
      setStatus(null);
      setModels([]);
      return;
    }
    let cancelled = false;
    const tick = () => {
      if (document.hidden) return;
      llmsStatus()
        .then((s) => !cancelled && setStatus(s))
        .catch(() => {});
      llmsRecommended()
        .then((m) => !cancelled && setModels(m))
        .catch(() => {});
      llmsModels()
        .then((m) => !cancelled && setCustom(m.filter((x) => x.custom)))
        .catch(() => {});
    };
    tick();
    const timer = window.setInterval(tick, 4000);
    return () => {
      cancelled = true;
      window.clearInterval(timer);
    };
  }, [enabled, nonce]);

  // Hardware is detected once.
  useEffect(() => {
    if (!enabled) {
      setHardware(null);
      return;
    }
    let cancelled = false;
    llmsHardware()
      .then((h) => !cancelled && setHardware(h))
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [enabled]);

  // Live download progress, keyed by model/engine id.
  useEffect(() => {
    if (!enabled) return;
    const un = listen<{ id: string; received: number; total: number; done?: boolean }>(
      "llms-progress",
      (e) => {
        const p = e.payload;
        setProgress((prev) => ({
          ...prev,
          [p.id]: { received: p.received, total: p.total, done: p.done },
        }));
        if (p.done) refresh();
      }
    );
    return () => {
      un.then((f) => f());
    };
  }, [enabled, refresh]);

  const runningIds = new Set((status?.running ?? []).map((r) => r.id));

  return { status, hardware, models, custom, progress, runningIds, refresh };
}
