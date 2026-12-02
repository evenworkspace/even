//! Even LLMs integration: run local AI models on the user's machine via a
//! managed llama.cpp `llama-server` (OpenAI-compatible HTTP), with hardware-aware
//! model recommendations and agent access. Same shape as the Docker integration:
//! manage a local server, talk to it over a localhost API.
//!
//! Phase 1 (this file, to start): cross-OS hardware detection + integration
//! status. The engine runtime (download/verify/run), the model catalog +
//! recommendation algorithm, and the `even_llm_*` agent tools land in later
//! slices (see docs/integrations-llms.md).

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::Duration;
use tauri::{AppHandle, Emitter};

/// llama.cpp prebuilt release we target. Pinned (no stable channel upstream;
/// rolling `b####` builds); bumped deliberately after testing the catalog.
pub const LLAMA_CPP_BUILD: &str = "b9802";

// ---------- paths ----------

fn even_home() -> PathBuf {
    crate::home_os()
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".even")
        .join("llms")
}
fn models_dir() -> PathBuf {
    even_home().join("models")
}
fn engine_dir() -> PathBuf {
    even_home().join("bin").join(LLAMA_CPP_BUILD)
}
fn engine_binary() -> PathBuf {
    let exe = if std::env::consts::OS == "windows" {
        "llama-server.exe"
    } else {
        "llama-server"
    };
    engine_dir().join(exe)
}

// ---------- hardware detection ----------

#[derive(Serialize, Clone, Default)]
pub struct GpuInfo {
    /// "Apple" | "NVIDIA" | "AMD" | "Intel" | "GPU"
    pub vendor: String,
    pub name: String,
    /// Dedicated VRAM in MB. None for Apple unified memory (see `gpu_budget_mb`)
    /// or when the platform can't report it reliably.
    pub vram_mb: Option<u64>,
}

#[derive(Serialize, Clone, Default)]
pub struct HardwareSpecs {
    pub os: String,
    pub arch: String,
    pub ram_total_mb: u64,
    pub ram_avail_mb: u64,
    pub cpu_model: String,
    pub cpu_physical_cores: usize,
    pub cpu_logical_cores: usize,
    pub gpus: Vec<GpuInfo>,
    /// Apple unified-memory only: usable GPU budget in MB (~65% of total RAM),
    /// since there is no discrete VRAM to offload into.
    pub gpu_budget_mb: Option<u64>,
    /// Inference backends available, best-effort: metal | cuda | vulkan | rocm | cpu
    pub backends: Vec<String>,
}

/// Run a command and return stdout if it exits 0. Used for GPU probes that have
/// no lightweight Rust crate (nvidia-smi, PowerShell CIM). Missing binary → None.
fn run_out(cmd: &str, args: &[&str]) -> Option<String> {
    let out = crate::proc::command(cmd).args(args).output().ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).to_string())
}

/// NVIDIA GPUs + VRAM via the driver's `nvidia-smi` (present on any OS with an
/// NVIDIA driver). The most reliable VRAM signal without an FFI crate.
fn nvidia_gpus() -> Vec<GpuInfo> {
    let Some(out) = run_out(
        "nvidia-smi",
        &["--query-gpu=name,memory.total", "--format=csv,noheader,nounits"],
    ) else {
        return vec![];
    };
    out.lines()
        .filter_map(|l| {
            let mut parts = l.splitn(2, ',');
            let name = parts.next()?.trim().to_string();
            if name.is_empty() {
                return None;
            }
            let vram = parts.next().and_then(|v| v.trim().parse::<u64>().ok());
            Some(GpuInfo {
                vendor: "NVIDIA".into(),
                name,
                vram_mb: vram,
            })
        })
        .collect()
}

/// AMD/Intel (and NVIDIA-via-nouveau) GPUs on Linux via sysfs. VRAM from
/// `mem_info_vram_total` (amdgpu/i915), vendor from the PCI `vendor` id.
fn linux_drm_gpus() -> Vec<GpuInfo> {
    let mut out = vec![];
    let Ok(rd) = std::fs::read_dir("/sys/class/drm") else {
        return out;
    };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        // cardN only (skip card0-DP-1 connectors and renderD* nodes).
        if !name.starts_with("card") || name.contains('-') {
            continue;
        }
        let dev = e.path().join("device");
        let vram = std::fs::read_to_string(dev.join("mem_info_vram_total"))
            .ok()
            .and_then(|s| s.trim().parse::<u64>().ok())
            .map(|b| b / 1_048_576);
        let vendor = match std::fs::read_to_string(dev.join("vendor"))
            .ok()
            .map(|s| s.trim().to_lowercase())
            .as_deref()
        {
            Some("0x1002") => "AMD",
            Some("0x8086") => "Intel",
            Some("0x10de") => "NVIDIA",
            _ => continue, // not a known dGPU/iGPU vendor
        };
        out.push(GpuInfo {
            vendor: vendor.into(),
            name: format!("{vendor} GPU"),
            vram_mb: vram,
        });
    }
    out
}

/// GPU names on Windows via PowerShell CIM. VRAM is intentionally None: the
/// Win32_VideoController.AdapterRAM field is a 32-bit value capped at 4 GB and
/// lies on modern cards. DXGI (a later slice) is the accurate path.
fn windows_gpus() -> Vec<GpuInfo> {
    let Some(out) = run_out(
        "powershell",
        &[
            "-NoProfile",
            "-Command",
            "Get-CimInstance Win32_VideoController | Select-Object -ExpandProperty Name",
        ],
    ) else {
        return vec![];
    };
    out.lines()
        .filter_map(|l| {
            let n = l.trim();
            if n.is_empty() {
                return None;
            }
            let vendor = if n.contains("NVIDIA") {
                "NVIDIA"
            } else if n.contains("AMD") || n.contains("Radeon") {
                "AMD"
            } else if n.contains("Intel") {
                "Intel"
            } else {
                "GPU"
            };
            Some(GpuInfo {
                vendor: vendor.into(),
                name: n.to_string(),
                vram_mb: None,
            })
        })
        .collect()
}

/// Detect the host's compute resources, cross-OS. Lightweight: `sysinfo` for
/// RAM/CPU; subprocess/sysfs probes for GPUs. Blocking, so call via spawn_blocking.
pub fn detect_hardware() -> HardwareSpecs {
    use sysinfo::System;
    let mut sys = System::new_all();
    sys.refresh_memory();

    let os = std::env::consts::OS.to_string();
    let arch = std::env::consts::ARCH.to_string();
    let ram_total_mb = sys.total_memory() / 1_048_576;
    let ram_avail_mb = sys.available_memory() / 1_048_576;
    let cpu_model = sys
        .cpus()
        .first()
        .map(|c| c.brand().trim().to_string())
        .unwrap_or_default();
    let cpu_logical_cores = sys.cpus().len().max(1);
    let cpu_physical_cores = sys.physical_core_count().unwrap_or(cpu_logical_cores);

    // GPUs: NVIDIA first (has the real VRAM number), then platform-native probes,
    // de-duplicating an NVIDIA card already found via nvidia-smi.
    let mut gpus = nvidia_gpus();
    let have_nvidia = !gpus.is_empty();
    let extra = match os.as_str() {
        "linux" => linux_drm_gpus(),
        "windows" => windows_gpus(),
        _ => vec![],
    };
    for g in extra {
        if g.vendor == "NVIDIA" && have_nvidia {
            continue;
        }
        if !gpus.iter().any(|x| x.name == g.name) {
            gpus.push(g);
        }
    }

    // Apple: Metal is always present; unified memory means no discrete VRAM, so
    // we budget a fraction of RAM as the offload pool.
    let mut gpu_budget_mb = None;
    if os == "macos" {
        let name = if cpu_model.is_empty() {
            "Apple GPU".to_string()
        } else {
            cpu_model.clone()
        };
        gpus.insert(
            0,
            GpuInfo {
                vendor: "Apple".into(),
                name,
                vram_mb: None,
            },
        );
        if arch == "aarch64" {
            gpu_budget_mb = Some((ram_total_mb as f64 * 0.65) as u64);
        }
    }

    // Backends, best-effort.
    let mut backends = vec![];
    if os == "macos" {
        backends.push("metal".to_string());
    }
    if gpus.iter().any(|g| g.vendor == "NVIDIA") {
        backends.push("cuda".to_string());
    }
    let has_discrete = gpus
        .iter()
        .any(|g| matches!(g.vendor.as_str(), "NVIDIA" | "AMD" | "Intel"));
    if (os == "windows" || os == "linux") && has_discrete {
        backends.push("vulkan".to_string());
    }
    if os == "linux"
        && gpus.iter().any(|g| g.vendor == "AMD")
        && std::path::Path::new("/opt/rocm").exists()
    {
        backends.push("rocm".to_string());
    }
    backends.push("cpu".to_string());

    HardwareSpecs {
        os,
        arch,
        ram_total_mb,
        ram_avail_mb,
        cpu_model,
        cpu_physical_cores,
        cpu_logical_cores,
        gpus,
        gpu_budget_mb,
        backends,
    }
}

// ---------- status ----------

#[derive(Serialize, Default)]
pub struct LlmsStatus {
    /// The Even LLMs integration is turned on in Even.
    enabled: bool,
    /// The llama.cpp engine binary has been downloaded for this machine.
    engine_downloaded: bool,
    engine_build: String,
    /// Number of models downloaded under ~/.even/llms/models.
    models_installed: usize,
    /// Currently-running model servers (empty until the runtime slice lands).
    running: Vec<serde_json::Value>,
}

/// Integration status for the panel + agent tools. `enabled:false` → tell the
/// user to enable Even LLMs in Even (or enable it for them).
#[tauri::command]
pub async fn llms_status() -> LlmsStatus {
    let enabled = crate::integrations::is_enabled("llms");
    let engine_downloaded = engine_binary().exists();
    let models_installed = installed_model_ids().len();
    LlmsStatus {
        enabled,
        engine_downloaded,
        engine_build: LLAMA_CPP_BUILD.to_string(),
        models_installed,
        running: running_list(),
    }
}

/// Detect the host hardware (RAM/CPU/GPU/VRAM/backends) for recommendations.
#[tauri::command]
pub async fn llms_hardware() -> HardwareSpecs {
    tauri::async_runtime::spawn_blocking(detect_hardware)
        .await
        .unwrap_or_default()
}

// ---------- catalog ----------

const CATALOG_JSON: &str = include_str!("llms-catalog.json");

/// A curated GGUF model the user can run locally. Sizing fields (n_layers /
/// n_kv_heads / head_dim) drive the KV-cache math in the recommender.
#[derive(Clone, Serialize, Deserialize)]
pub struct CatalogModel {
    pub id: String,
    pub name: String,
    pub params: String,
    pub quant: String,
    pub file: String,
    pub repo: String,
    pub size_gb: f64,
    pub ctx: u64,
    pub n_layers: u64,
    pub n_kv_heads: u64,
    pub head_dim: u64,
    pub min_ram_gb: f64,
    pub min_vram_gb: f64,
    pub tools: bool,
    #[serde(rename = "use")]
    pub use_: String,
    #[serde(default)]
    pub desc: String,
    #[serde(default)]
    pub agent: String,
}

fn catalog() -> Vec<CatalogModel> {
    serde_json::from_str(CATALOG_JSON).unwrap_or_default()
}

fn find_model(id: &str) -> Option<CatalogModel> {
    if let Some(m) = catalog().into_iter().find(|m| m.id == id) {
        return Some(m);
    }
    // Custom models (downloaded via Hugging Face search) reuse the same path by
    // presenting as a CatalogModel with safe generic arch defaults.
    find_custom(id).map(|c| CatalogModel {
        id: c.id,
        name: c.name,
        params: String::new(),
        quant: c.quant,
        file: c.file,
        repo: c.repo,
        size_gb: c.size_gb,
        ctx: 8192,
        n_layers: 32,
        n_kv_heads: 8,
        head_dim: 128,
        min_ram_gb: 0.0,
        min_vram_gb: 0.0,
        tools: c.tools,
        use_: "custom".into(),
        desc: String::new(),
        agent: String::new(),
    })
}

fn model_dir(id: &str) -> PathBuf {
    models_dir().join(id)
}

/// Strip a trailing `-NNNNN-of-MMMMM` shard suffix from a GGUF stem, leaving the
/// logical base (e.g. `qwen2.5-7b-instruct-q4_k_m-00001-of-00002` -> `...q4_k_m`).
fn shard_base(stem: &str) -> String {
    let parts: Vec<&str> = stem.rsplitn(4, '-').collect();
    if parts.len() == 4
        && parts[1] == "of"
        && parts[0].chars().all(|c| c.is_ascii_digit())
        && parts[2].chars().all(|c| c.is_ascii_digit())
    {
        return parts[3].to_string();
    }
    stem.to_string()
}

/// The on-disk file llama.cpp should load for a model: the single GGUF if present,
/// else the first shard (`...-00001-of-...gguf`), which auto-loads the rest. None
/// if nothing is downloaded. `file` is the logical/single filename from the catalog.
fn primary_model_file(dir: &Path, file: &str) -> Option<PathBuf> {
    let single = dir.join(file);
    if single.exists() {
        return Some(single);
    }
    let mut shards: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.extension().map(|x| x.eq_ignore_ascii_case("gguf")).unwrap_or(false)
                && p.to_string_lossy().contains("-of-")
        })
        .collect();
    shards.sort();
    shards.into_iter().next()
}

/// Total size on disk of a model's GGUF file(s) (sums shards).
fn model_total_size(id: &str) -> u64 {
    std::fs::read_dir(model_dir(id))
        .map(|rd| {
            rd.flatten()
                .filter(|e| {
                    e.path().extension().map(|x| x.eq_ignore_ascii_case("gguf")).unwrap_or(false)
                })
                .filter_map(|e| e.metadata().ok().map(|m| m.len()))
                .sum()
        })
        .unwrap_or(0)
}

/// Resolve a desired GGUF (a single-file name, a logical base name, or a shard
/// name) into the actual file(s) to download from a repo, with each file's
/// sha256. Prefers a single file; otherwise returns the full shard set in order.
fn resolve_gguf_files(repo: &str, file: &str) -> Result<Vec<(String, Option<String>)>, String> {
    let ggufs: Vec<(String, Option<String>)> = hf_tree(repo)
        .iter()
        .filter_map(|e| {
            let path = e.get("path").and_then(|p| p.as_str())?.to_string();
            if !path.to_lowercase().ends_with(".gguf") {
                return None;
            }
            let sha = e
                .get("lfs")
                .and_then(|l| l.get("oid"))
                .and_then(|o| o.as_str())
                .map(|s| s.to_string());
            Some((path, sha))
        })
        .collect();
    // A single file with the exact name wins.
    if let Some(f) = ggufs.iter().find(|(p, _)| p == file) {
        return Ok(vec![f.clone()]);
    }
    // Otherwise gather the shard set for this base stem.
    let base = shard_base(file.trim_end_matches(".gguf").trim_end_matches(".GGUF"));
    let mut shards: Vec<(String, Option<String>)> = ggufs
        .into_iter()
        .filter(|(p, _)| {
            let stem = p.trim_end_matches(".gguf").trim_end_matches(".GGUF");
            stem != base && shard_base(stem) == base
        })
        .collect();
    if shards.is_empty() {
        return Err(format!("'{file}' not found in {repo} (no single file or shard set)"));
    }
    shards.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(shards)
}

/// Ids of catalog models that have their GGUF (single or sharded) on disk.
fn installed_model_ids() -> Vec<String> {
    catalog()
        .into_iter()
        .filter(|m| primary_model_file(&model_dir(&m.id), &m.file).is_some())
        .map(|m| m.id)
        .collect()
}

// ---------- recommendation ----------

#[derive(Serialize, Clone)]
pub struct Recommendation {
    /// "gpu" | "gpu-partial" | "cpu" | "no"
    pub runnable: String,
    pub quant: String,
    pub ctx: u64,
    pub ngl: i64, // 999 = all layers, 0 = CPU
    pub threads: usize,
    /// "fast" | "ok" | "slow" | "no"
    pub tag: String,
    /// Rough expected generation speed in tokens/sec (0 if not runnable).
    pub tps: u32,
    pub note: String,
}

/// Very rough tokens/sec estimate. Decode is memory-bandwidth bound, so it
/// scales inversely with model size; the constant is calibrated per backend
/// from observed llama.cpp throughput (Apple Metal / NVIDIA / partial / CPU).
fn estimate_tps(size_gb: f64, hw: &HardwareSpecs, runnable: &str) -> u32 {
    let size = size_gb.max(0.1);
    let t = match runnable {
        "gpu" => {
            if hw.gpus.iter().any(|g| g.vendor == "Apple") {
                280.0 / size
            } else if hw.gpus.iter().any(|g| g.vendor == "NVIDIA") {
                450.0 / size
            } else {
                300.0 / size // AMD/Intel via Vulkan/ROCm
            }
        }
        "gpu-partial" => 10.0,
        "cpu" => 35.0 / size,
        _ => 0.0,
    };
    t.round().clamp(0.0, 200.0) as u32
}

const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

fn kv_cache_gb(m: &CatalogModel, ctx: u64, elem_bytes: f64) -> f64 {
    (2.0 * m.n_layers as f64 * m.n_kv_heads as f64 * m.head_dim as f64 * ctx as f64 * elem_bytes)
        / GIB
}

/// Largest context (<= native) whose q8_0 KV cache fits ~half the leftover budget.
fn pick_ctx(m: &CatalogModel, budget_gb: f64) -> u64 {
    let kv_budget = (budget_gb - m.size_gb - 0.5).max(0.0) * 0.5;
    for &ctx in &[32768u64, 16384, 8192, 4096, 2048] {
        if ctx > m.ctx {
            continue;
        }
        if kv_cache_gb(m, ctx, 1.0) <= kv_budget {
            return ctx;
        }
    }
    2048
}

/// Usable GPU memory budget in GB: Apple unified (~65% RAM) or the largest
/// discrete VRAM (minus driver overhead).
fn usable_vram_gb(hw: &HardwareSpecs) -> f64 {
    if hw.gpus.iter().any(|g| g.vendor == "Apple") {
        return hw
            .gpu_budget_mb
            .map(|m| m as f64 / 1024.0)
            .unwrap_or(hw.ram_total_mb as f64 / 1024.0 * 0.65);
    }
    hw.gpus
        .iter()
        .filter_map(|g| g.vram_mb)
        .max()
        .map(|m| (m as f64 / 1024.0 - 0.5).max(0.0))
        .unwrap_or(0.0)
}

/// Hardware specs detected once and cached. The fields that drive recommendations
/// (RAM total, CPU, GPU budget) are static for a session, so the per-poll callers
/// reuse this instead of re-running the heavy probe. ram_avail goes stale, which
/// is fine: it isn't read by any recommendation.
fn hw_cached() -> &'static HardwareSpecs {
    static HW: std::sync::OnceLock<HardwareSpecs> = std::sync::OnceLock::new();
    HW.get_or_init(detect_hardware)
}

/// Decide whether (and how) a model runs on this machine.
fn recommend(m: &CatalogModel, hw: &HardwareSpecs) -> Recommendation {
    let ram_gb = hw.ram_total_mb as f64 / 1024.0;
    let has_gpu = hw.backends.iter().any(|b| b != "cpu");
    let usable_vram = usable_vram_gb(hw);
    let ctx = pick_ctx(m, usable_vram.max(ram_gb * 0.75));
    let kv = kv_cache_gb(m, ctx, 1.0);
    let total = m.size_gb + kv + 0.5;

    if has_gpu && total * 1.2 <= usable_vram {
        return Recommendation {
            runnable: "gpu".into(),
            quant: m.quant.clone(),
            ctx,
            ngl: 999,
            threads: 4,
            tag: if m.size_gb <= 14.0 { "fast" } else { "ok" }.into(),
            tps: estimate_tps(m.size_gb, hw, "gpu"),
            note: format!("Runs fully on the GPU ({:.0} GB available).", usable_vram),
        };
    }

    let cpu_budget = ram_gb * 0.75;
    let threads = hw.cpu_physical_cores.clamp(1, 8);
    if cpu_budget >= total {
        let per_layer = m.size_gb / m.n_layers.max(1) as f64;
        let avail = (usable_vram - kv - 0.5).max(0.0);
        let mut ngl = if per_layer > 0.0 { (avail / per_layer) as i64 } else { 0 };
        if (ngl as f64) < m.n_layers as f64 * 0.3 {
            ngl = 0; // partial offload below 30% is not worth the PCIe penalty
        }
        ngl = ngl.min(m.n_layers as i64);
        let partial = has_gpu && ngl > 0;
        return Recommendation {
            runnable: if partial { "gpu-partial" } else { "cpu" }.into(),
            quant: m.quant.clone(),
            ctx: pick_ctx(m, cpu_budget).min(4096),
            ngl: if partial { ngl } else { 0 },
            threads,
            tag: if partial && ngl >= m.n_layers as i64 / 2 { "ok" } else { "slow" }.into(),
            tps: estimate_tps(m.size_gb, hw, if partial { "gpu-partial" } else { "cpu" }),
            note: if partial {
                format!("Partial GPU offload ({} of {} layers).", ngl, m.n_layers)
            } else {
                "Runs on CPU; expect slower output.".into()
            },
        };
    }

    Recommendation {
        runnable: "no".into(),
        quant: m.quant.clone(),
        ctx: 0,
        ngl: 0,
        threads: 0,
        tag: "no".into(),
        tps: 0,
        note: format!("Needs about {:.0} GB; this machine has {:.0} GB.", total, ram_gb),
    }
}

/// A catalog model plus its per-machine verdict and whether it is downloaded.
#[derive(Serialize)]
pub struct RecommendedModel {
    #[serde(flatten)]
    model: CatalogModel,
    downloaded: bool,
    recommendation: Recommendation,
}

/// The full curated catalog (no per-machine verdict).
#[tauri::command]
pub async fn llms_catalog() -> Vec<CatalogModel> {
    tauri::async_runtime::spawn_blocking(catalog)
        .await
        .unwrap_or_default()
}

/// The catalog scored for this machine: each model with runnable/quant/ctx/ngl
/// and a fast/ok/slow tag, plus whether its GGUF is already downloaded.
#[tauri::command]
pub async fn llms_recommended() -> Vec<RecommendedModel> {
    tauri::async_runtime::spawn_blocking(|| {
        let hw = detect_hardware();
        catalog()
            .into_iter()
            .map(|m| {
                let recommendation = recommend(&m, &hw);
                let downloaded = primary_model_file(&model_dir(&m.id), &m.file).is_some();
                RecommendedModel {
                    downloaded,
                    recommendation,
                    model: m,
                }
            })
            .collect()
    })
    .await
    .unwrap_or_default()
}

/// Installed (downloaded) models, with their on-disk size.
#[tauri::command]
pub async fn llms_models() -> Vec<Value> {
    tauri::async_runtime::spawn_blocking(|| {
        let hw = hw_cached();
        let mut out: Vec<Value> = catalog()
            .into_iter()
            .filter_map(|m| {
                primary_model_file(&model_dir(&m.id), &m.file)?;
                let size = model_total_size(&m.id);
                let ctx = recommend(&m, hw).ctx;
                Some(json!({ "id": m.id, "name": m.name, "file": m.file, "size": size, "custom": false, "ctx": ctx }))
            })
            .collect();
        for c in read_custom_registry() {
            if primary_model_file(&model_dir(&c.id), &c.file).is_some() {
                let size = model_total_size(&c.id);
                // Same size-based estimate the run path uses, so the badge matches.
                let ctx = size_recommend(size as f64 / GIB, hw).ctx;
                out.push(json!({ "id": c.id, "name": c.name, "file": c.file, "size": size, "custom": true, "ctx": ctx }));
            }
        }
        out
    })
    .await
    .unwrap_or_default()
}

// ---------- downloads (engine + models) ----------

/// Stream a URL to `dest`, emitting `llms-progress` events as it goes. Writes to
/// a .part file and renames on success so a partial download is never mistaken
/// for a complete one.
/// sha256 of a file, streamed (so multi-GB shards don't load into memory).
fn sha256_file(path: &Path) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    let mut f = std::fs::File::open(path).map_err(|e| e.to_string())?;
    let mut h = Sha256::new();
    let mut buf = [0u8; 1 << 16];
    loop {
        let n = f.read(&mut buf).map_err(|e| e.to_string())?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(format!("{:x}", h.finalize()))
}

/// Stream a URL to `dest`, emitting `llms-progress` events. Resilient for the
/// multi-GB downloads model files require: on a dropped connection it retries and
/// RESUMES via an HTTP Range request from the partial `.part` file rather than
/// starting over. Verifies sha256 (if known) over the final file, then renames.
fn download_to(
    app: &AppHandle,
    url: &str,
    dest: &Path,
    kind: &str,
    id: &str,
    expect_sha: Option<&str>,
) -> Result<(), String> {
    use std::io::Write;
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let tmp = dest.with_extension("part");
    let mut last_err = String::from("download failed");
    let mut completed = false;

    for attempt in 0..6u32 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(700 * attempt as u64));
        }
        let have: u64 = std::fs::metadata(&tmp).map(|m| m.len()).unwrap_or(0);
        let mut req = ureq::get(url);
        if have > 0 {
            req = req.set("Range", &format!("bytes={have}-"));
        }
        let resp = match req.call() {
            Ok(r) => r,
            Err(e) => {
                last_err = e.to_string();
                continue;
            }
        };
        let status = resp.status();
        if status == 416 {
            completed = true; // we already have the whole file
            break;
        }
        // The server honored our Range only on 206; otherwise restart from 0.
        let resuming = have > 0 && status == 206;
        let base = if resuming { have } else { 0 };
        let remaining: u64 = resp
            .header("Content-Length")
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let total = base + remaining;
        let mut file = match if resuming {
            std::fs::OpenOptions::new().append(true).open(&tmp)
        } else {
            std::fs::File::create(&tmp)
        } {
            Ok(f) => f,
            Err(e) => {
                last_err = e.to_string();
                continue;
            }
        };
        let mut reader = resp.into_reader();
        let mut buf = [0u8; 1 << 16];
        let mut received = base;
        let mut last = received;
        let mut errored = false;
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    if file.write_all(&buf[..n]).is_err() {
                        errored = true;
                        break;
                    }
                    received += n as u64;
                    if received - last > 3_000_000 {
                        last = received;
                        let _ = app.emit(
                            "llms-progress",
                            json!({ "id": id, "kind": kind, "received": received, "total": total }),
                        );
                    }
                }
                Err(e) => {
                    last_err = e.to_string();
                    errored = true;
                    break;
                }
            }
        }
        let _ = file.flush();
        drop(file);
        if !errored {
            completed = true;
            break;
        }
    }

    if !completed {
        return Err(last_err);
    }

    // Integrity check over the final file (resume means we can't hash inline).
    if let Some(want) = expect_sha {
        if !want.is_empty() {
            let got = sha256_file(&tmp)?;
            if got != want.to_lowercase() {
                let _ = std::fs::remove_file(&tmp);
                return Err(format!(
                    "checksum mismatch (expected {}…, got {}…); download discarded",
                    &want[..want.len().min(12)],
                    &got[..12]
                ));
            }
        }
    }

    std::fs::rename(&tmp, dest).map_err(|e| e.to_string())?;
    let _ = app.emit(
        "llms-progress",
        json!({ "id": id, "kind": kind, "done": true }),
    );
    Ok(())
}

fn engine_assets(hw: &HardwareSpecs) -> (String, Option<String>) {
    let b = LLAMA_CPP_BUILD;
    match hw.os.as_str() {
        "macos" => (
            format!(
                "llama-{b}-bin-macos-{}.tar.gz",
                if hw.arch == "aarch64" { "arm64" } else { "x64" }
            ),
            None,
        ),
        "windows" => {
            if hw.backends.iter().any(|x| x == "cuda") {
                (
                    format!("llama-{b}-bin-win-cuda-12.4-x64.zip"),
                    Some("cudart-llama-bin-win-cuda-12.4-x64.zip".to_string()),
                )
            } else if hw.backends.iter().any(|x| x == "vulkan") {
                (format!("llama-{b}-bin-win-vulkan-x64.zip"), None)
            } else {
                (format!("llama-{b}-bin-win-cpu-x64.zip"), None)
            }
        }
        "linux" => {
            if hw.backends.iter().any(|x| x == "vulkan") {
                (format!("llama-{b}-bin-ubuntu-vulkan-x64.tar.gz"), None)
            } else {
                (format!("llama-{b}-bin-ubuntu-x64.tar.gz"), None)
            }
        }
        _ => (format!("llama-{b}-bin-ubuntu-x64.tar.gz"), None),
    }
}

/// Extract a llama.cpp archive. `strip` drops the top-level `llama-<build>/`
/// wrapper dir so binaries land directly in `dest`. Shells out to `tar`, which
/// on Windows 10+ (bsdtar) also extracts .zip.
fn extract_archive(archive: &Path, dest: &Path, strip: bool) -> Result<(), String> {
    std::fs::create_dir_all(dest).map_err(|e| e.to_string())?;
    let is_zip = archive
        .extension()
        .map(|e| e.eq_ignore_ascii_case("zip"))
        .unwrap_or(false);
    let mut cmd = crate::proc::command("tar");
    if is_zip {
        cmd.arg("-xf");
    } else {
        cmd.arg("-xzf");
    }
    cmd.arg(archive).arg("-C").arg(dest);
    if strip {
        cmd.arg("--strip-components=1");
    }
    let status = cmd.status().map_err(|e| e.to_string())?;
    if !status.success() {
        return Err("failed to extract archive".into());
    }
    Ok(())
}

/// If the binary ended up one directory deep (no top-level wrapper to strip),
/// flatten that directory's contents up into `dir`.
fn flatten_engine(dir: &Path) {
    if engine_binary().exists() {
        return;
    }
    let exe = if std::env::consts::OS == "windows" {
        "llama-server.exe"
    } else {
        "llama-server"
    };
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() && p.join(exe).exists() {
                if let Ok(inner) = std::fs::read_dir(&p) {
                    for f in inner.flatten() {
                        let _ = std::fs::rename(f.path(), dir.join(f.file_name()));
                    }
                }
                return;
            }
        }
    }
}

fn engine_ensure_impl(app: &AppHandle) -> Result<(), String> {
    if engine_binary().exists() {
        return Ok(());
    }
    let hw = detect_hardware();
    let (asset, cudart) = engine_assets(&hw);
    let base = format!(
        "https://github.com/ggml-org/llama.cpp/releases/download/{}",
        LLAMA_CPP_BUILD
    );
    let dir = engine_dir();
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;

    let tmp = dir.join(&asset);
    download_to(app, &format!("{base}/{asset}"), &tmp, "engine", "engine", None)?;
    extract_archive(&tmp, &dir, true)?;
    let _ = std::fs::remove_file(&tmp);
    flatten_engine(&dir);

    // NVIDIA on Windows needs the CUDA runtime DLLs alongside the binary.
    if let Some(c) = cudart {
        let ctmp = dir.join(&c);
        if download_to(app, &format!("{base}/{c}"), &ctmp, "engine", "engine", None).is_ok() {
            let _ = extract_archive(&ctmp, &dir, false);
            let _ = std::fs::remove_file(&ctmp);
        }
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let bin = engine_binary();
        if let Ok(meta) = std::fs::metadata(&bin) {
            let mut perm = meta.permissions();
            perm.set_mode(0o755);
            let _ = std::fs::set_permissions(&bin, perm);
        }
    }
    #[cfg(target_os = "macos")]
    {
        let _ = crate::proc::command("xattr")
            .arg("-dr")
            .arg("com.apple.quarantine")
            .arg(&dir)
            .status();
    }

    if !engine_binary().exists() {
        return Err("engine binary missing after extract".into());
    }
    Ok(())
}

/// Download the right llama.cpp engine for this machine (idempotent).
#[tauri::command]
pub async fn llms_engine_ensure(app: AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || engine_ensure_impl(&app))
        .await
        .map_err(|e| e.to_string())?
}

/// Download a catalog model's GGUF from Hugging Face (idempotent). Handles
/// multi-part (sharded) models by downloading every shard into the model dir.
#[tauri::command]
pub async fn llms_download(app: AppHandle, id: String) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let m = find_model(&id).ok_or("unknown model")?;
        let dir = model_dir(&m.id);
        // The catalog `file` may be a single file or the logical name of a shard
        // set; resolve to the actual file(s) on the repo and fetch any missing.
        let files = resolve_gguf_files(&m.repo, &m.file)?;
        for (fname, sha) in files {
            let dest = dir.join(&fname);
            if dest.exists() {
                continue;
            }
            let url = format!("https://huggingface.co/{}/resolve/main/{}", m.repo, fname);
            download_to(&app, &url, &dest, "model", &m.id, sha.as_deref())?;
        }
        crate::telemetry::track("llm.model_downloaded", json!({ "model": m.id, "size_gb": m.size_gb }));
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Delete a downloaded model and free its disk.
#[tauri::command]
pub async fn llms_remove(id: String) -> Result<(), String> {
    {
        // Stop it first if running.
        let mut map = running().lock().unwrap();
        if let Some(mut s) = map.remove(&id) {
            let _ = s.child.kill();
        }
    }
    let dir = model_dir(&id);
    if dir.exists() {
        std::fs::remove_dir_all(&dir).map_err(|e| e.to_string())?;
    }
    let mut reg = read_custom_registry();
    let before = reg.len();
    reg.retain(|c| c.id != id);
    if reg.len() != before {
        write_custom_registry(&reg);
    }
    Ok(())
}

// ---------- run / stop / chat ----------

struct RunningServer {
    child: Child,
    port: u16,
    api_key: String,
    #[allow(dead_code)]
    model: String,
    embedding: bool,
    /// The `-c` context window the server was started with. Callers that build
    /// prompts (Even Memory tier-2) size their input to this.
    #[allow(dead_code)]
    ctx: u64,
}

fn running() -> &'static Mutex<HashMap<String, RunningServer>> {
    static R: OnceLock<Mutex<HashMap<String, RunningServer>>> = OnceLock::new();
    R.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Snapshot of running servers for status (id + port), pruning any that died.
fn running_list() -> Vec<Value> {
    let mut map = running().lock().unwrap();
    let mut dead = vec![];
    let mut out = vec![];
    for (id, s) in map.iter_mut() {
        match s.child.try_wait() {
            Ok(Some(_)) => dead.push(id.clone()), // exited
            _ => out.push(json!({ "id": id, "port": s.port })),
        }
    }
    for id in dead {
        map.remove(&id);
    }
    out
}

/// Id of a currently-running embedding-capable model server, if any. Used by
/// the Even Memory pipeline (WP5) to decide whether to embed new episodes/facts
/// — the pipeline skips silently when no embedding model is running.
#[allow(dead_code)] // was used by the old memory's embeddings
pub(crate) fn running_embedding_model_id() -> Option<String> {
    let map = running().lock().unwrap();
    map.iter().find(|(_, s)| s.embedding).map(|(id, _)| id.clone())
}

/// The `-c` window a model's server is running with, or — when it is not
/// running — the window it WOULD get on this machine. Lets Even Memory size
/// tier-2 prompts and embedding inputs before (or without) starting a server.
#[allow(dead_code)] // was used by the old memory's embeddings
pub(crate) fn planned_ctx(id: &str) -> Option<u64> {
    if let Some(s) = running().lock().unwrap().get(id) {
        return Some(s.ctx);
    }
    let m = find_model(id)?;
    let rec = if catalog().iter().any(|c| c.id == id) {
        recommend(&m, hw_cached())
    } else {
        size_recommend(m.size_gb, hw_cached())
    };
    (rec.runnable != "no").then_some(rec.ctx.max(2048))
}

/// The best downloaded embedding model, for Even Memory's semantic index:
/// catalog order is preference order, so the first downloaded `use=embedding`
/// entry wins (Qwen3 Embedding before EmbeddingGemma).
#[allow(dead_code)] // was used by the old memory's embeddings
pub(crate) fn downloaded_embedding_model_id() -> Option<String> {
    catalog()
        .into_iter()
        .filter(|m| m.use_ == "embedding")
        .find(|m| primary_model_file(&model_dir(&m.id), &m.file).is_some())
        .map(|m| m.id)
}

/// Start `id` if it is not already running in the wanted mode. Blocking; safe
/// from any thread. This is the Even Memory pipeline's entry point: it runs on
/// a plain scheduler thread with no `AppHandle`, so unlike `llms_run` it cannot
/// install the engine or emit UI events — it only uses what is already there.
#[allow(dead_code)] // was used by the old memory's embeddings
pub(crate) fn ensure_running_blocking(id: &str, embedding: bool) -> Result<(), String> {
    start_server_blocking(None, id, embedding).map(|_| ())
}

fn free_port() -> u16 {
    for p in 11500u16..11600 {
        if std::net::TcpListener::bind(("127.0.0.1", p)).is_ok() {
            return p;
        }
    }
    11500
}

fn gen_key() -> String {
    let mut b = [0u8; 16];
    let _ = getrandom::getrandom(&mut b);
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[derive(Serialize, Clone)]
pub struct RunInfo {
    id: String,
    port: u16,
    base_url: String,
    model: String,
}

/// The llama-server command-line flags for a model run. Pure (no I/O) so tests
/// can assert the exact arg list without spawning a server.
fn server_args(rec: &Recommendation, model_path: &Path, port: u16, key: &str, embedding: bool) -> Vec<String> {
    let mut args = vec![
        "-m".into(),
        model_path.to_string_lossy().into_owned(),
        "-c".into(),
        rec.ctx.max(2048).to_string(),
        "-ngl".into(),
        rec.ngl.to_string(),
        "-t".into(),
        rec.threads.max(1).to_string(),
        "--host".into(),
        "127.0.0.1".into(),
        "--port".into(),
        port.to_string(),
        "--api-key".into(),
        key.into(),
        "--jinja".into(),
    ];
    if embedding {
        args.push("--embedding".into());
        // Non-causal embedding models process the whole input in ONE batch:
        // llama-server rejects any input longer than the ubatch size. Sizing
        // both batches to the context window means "fits the window" is the
        // only limit, instead of the 512-token default silently failing
        // every real-world episode.
        let batch = rec.ctx.max(2048).to_string();
        args.extend(["-b".into(), batch.clone(), "-ub".into(), batch]);
    }
    args
}

/// Start a llama-server for `id` with the recommended flags for this machine,
/// and wait until it answers /health. Returns the local endpoint. Idempotent:
/// returns the existing endpoint if already running in the same mode; a mode
/// mismatch (chat vs embedding) errors, since llama-server started with
/// `--embedding` serves only /v1/embeddings, not chat.
#[tauri::command]
pub async fn llms_run(app: AppHandle, id: String, embedding: Option<bool>) -> Result<RunInfo, String> {
    tauri::async_runtime::spawn_blocking(move || {
        start_server_blocking(Some(&app), &id, embedding.unwrap_or(false))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// The actual start path behind `llms_run` and `ensure_running_blocking`.
/// `app` is only needed for first-time engine install and the UI change event;
/// headless callers (the memory pipeline's scheduler thread) pass `None` and
/// get an error if the engine was never installed.
fn start_server_blocking(app: Option<&AppHandle>, id: &str, want_embedding: bool) -> Result<RunInfo, String> {
    // Already running?
    if let Some(s) = running().lock().unwrap().get(id) {
        if s.embedding != want_embedding {
            return Err(format!(
                "{} is already running in {} mode; stop it first (even_llm_stop) to switch modes",
                id,
                if s.embedding { "embedding" } else { "chat" }
            ));
        }
        return Ok(RunInfo {
            id: id.to_string(),
            port: s.port,
            base_url: format!("http://127.0.0.1:{}", s.port),
            model: id.to_string(),
        });
    }
    let m = find_model(id).ok_or("unknown model")?;
    if !engine_binary().exists() {
        match app {
            Some(app) => engine_ensure_impl(app)?,
            None => return Err("the inference engine is not installed yet; run a model from Even LLMs once to install it".into()),
        }
    }
    // Load the single GGUF, or the first shard (llama.cpp pulls in the rest).
    let mpath = primary_model_file(&model_dir(&m.id), &m.file)
        .ok_or_else(|| format!("model {} is not downloaded yet", m.id))?;
    let hw = detect_hardware();
    // Catalog models carry real architecture fields; custom (searched) models do
    // not, so the generic-arch path misjudges their KV cache and caps ctx at the
    // 8k placeholder find_model assigns. Size-based estimation is what actually
    // sizes a custom model's context (the same estimator the search UI shows).
    let rec = if catalog().iter().any(|c| c.id == id) {
        recommend(&m, &hw)
    } else {
        size_recommend(m.size_gb, &hw)
    };
    if rec.runnable == "no" {
        return Err(rec.note);
    }
    let port = free_port();
    let key = gen_key();
    let mut cmd = crate::proc::command(engine_binary());
    for a in server_args(&rec, &mpath, port, &key, want_embedding) {
        cmd.arg(a);
    }
    cmd.stdout(Stdio::null()).stderr(Stdio::null());
    let child = cmd.spawn().map_err(|e| e.to_string())?;
    running().lock().unwrap().insert(
        id.to_string(),
        RunningServer {
            child,
            port,
            api_key: key.clone(),
            model: id.to_string(),
            embedding: want_embedding,
            ctx: rec.ctx.max(2048),
        },
    );

    // Wait for /health to report ok (model load can take a while).
    let health = format!("http://127.0.0.1:{port}/health");
    let mut ready = false;
    for _ in 0..120 {
        if let Ok(resp) = ureq::get(&health)
            .set("Authorization", &format!("Bearer {key}"))
            .timeout(Duration::from_secs(2))
            .call()
        {
            if resp.status() == 200 {
                ready = true;
                break;
            }
        }
        // Bail early if the child already exited (bad flags / OOM).
        if let Some(s) = running().lock().unwrap().get_mut(id) {
            if matches!(s.child.try_wait(), Ok(Some(_))) {
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    if !ready {
        if let Some(mut s) = running().lock().unwrap().remove(id) {
            let _ = s.child.kill();
        }
        return Err("the model server did not become ready in time".into());
    }
    crate::telemetry::track(
        "llm.model_run",
        json!({ "model": id, "tier": rec.runnable, "tps_est": rec.tps }),
    );
    if let Some(app) = app {
        let _ = app.emit("llms-running-changed", json!({ "id": id }));
    }
    Ok(RunInfo {
        id: id.to_string(),
        port,
        base_url: format!("http://127.0.0.1:{port}"),
        model: id.to_string(),
    })
}

/// Stop a running model server.
#[tauri::command]
pub async fn llms_stop(app: AppHandle, id: String) -> Result<(), String> {
    let existed = {
        let mut map = running().lock().unwrap();
        map.remove(&id).map(|mut s| {
            let _ = s.child.kill();
        })
    };
    if existed.is_some() {
        let _ = app.emit("llms-running-changed", json!({ "id": id }));
    }
    Ok(())
}

/// The local OpenAI-compatible endpoint for a running model (for wiring a CLI).
#[tauri::command]
pub async fn llms_endpoint(id: String) -> Result<Value, String> {
    let map = running().lock().unwrap();
    let s = map.get(&id).ok_or("model is not running")?;
    Ok(json!({
        "base_url": format!("http://127.0.0.1:{}/v1", s.port),
        "api_key": s.api_key,
        "model": s.model,
    }))
}

/// Build the /v1/chat/completions request body. Pure (no I/O) so tests can
/// assert the exact wire shape without a running server. `response_format` is
/// passed through verbatim (e.g. `{"type":"json_schema","json_schema":{...}}`),
/// and `grammar` is a GBNF string; either being absent keeps the current shape.
fn build_chat_body(
    id: &str,
    messages: &Value,
    tools: Option<&Value>,
    temperature: Option<f64>,
    max_tokens: Option<u64>,
    response_format: Option<&Value>,
    grammar: Option<&str>,
) -> Value {
    let mut body = json!({
        "model": id,
        "messages": messages,
        "temperature": temperature.unwrap_or(0.2),
        "max_tokens": max_tokens.unwrap_or(1024),
        "stream": false,
    });
    if let Some(t) = tools {
        body["tools"] = t.clone();
    }
    if let Some(rf) = response_format {
        body["response_format"] = rf.clone();
    }
    if let Some(g) = grammar {
        body["grammar"] = json!(g);
    }
    body
}

/// Send a chat to a running local model (proxies /v1/chat/completions). Returns
/// the assistant message object so a caller can handle text or tool_calls. This
/// is how a paid agent delegates a subtask to a local model.
#[tauri::command]
pub async fn llms_chat(
    id: String,
    messages: Value,
    tools: Option<Value>,
    temperature: Option<f64>,
    max_tokens: Option<u64>,
    response_format: Option<Value>,
    grammar: Option<String>,
) -> Result<Value, String> {
    let (port, key) = {
        let map = running().lock().unwrap();
        let s = map.get(&id).ok_or("model is not running; start it first")?;
        (s.port, s.api_key.clone())
    };
    tauri::async_runtime::spawn_blocking(move || {
        let body = build_chat_body(
            &id,
            &messages,
            tools.as_ref(),
            temperature,
            max_tokens,
            response_format.as_ref(),
            grammar.as_deref(),
        );
        let resp = ureq::post(&format!("http://127.0.0.1:{port}/v1/chat/completions"))
            .set("Authorization", &format!("Bearer {key}"))
            .timeout(Duration::from_secs(180))
            .send_json(body)
            .map_err(|e| e.to_string())?;
        let v: Value = resp.into_json().map_err(|e| e.to_string())?;
        // Return the assistant message (text or tool_calls), or the raw value.
        Ok(v
            .get("choices")
            .and_then(|c| c.get(0))
            .and_then(|c| c.get("message"))
            .cloned()
            .unwrap_or(v))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Build the /v1/embeddings request body for a set of texts. Pure, so tests can
/// assert the shape without a running server.
fn build_embed_body(id: &str, texts: &[String]) -> Value {
    json!({ "model": id, "input": texts })
}

/// Embed a batch of texts with a running local embedding model (proxies
/// /v1/embeddings). Returns one f32 vector per input, in input order. The model
/// must have been started with `llms_run(..., embedding=true)`.
#[tauri::command]
pub async fn llms_embed(model_id: String, texts: Vec<String>) -> Result<Vec<Vec<f32>>, String> {
    let (port, key) = {
        let map = running().lock().unwrap();
        let s = map.get(&model_id).ok_or("model is not running; start it first")?;
        (s.port, s.api_key.clone())
    };
    tauri::async_runtime::spawn_blocking(move || {
        if texts.is_empty() {
            return Ok(vec![]);
        }
        let body = build_embed_body(&model_id, &texts);
        let resp = ureq::post(&format!("http://127.0.0.1:{port}/v1/embeddings"))
            .set("Authorization", &format!("Bearer {key}"))
            .timeout(Duration::from_secs(180))
            .send_json(body)
            .map_err(|e| e.to_string())?;
        let v: Value = resp.into_json().map_err(|e| e.to_string())?;
        let data = v.get("data").and_then(|d| d.as_array()).cloned().unwrap_or_default();
        // Reorder by `index` so results always match the input order, no matter
        // what order the server returns them in.
        let mut out: Vec<Vec<f32>> = vec![Vec::new(); data.len()];
        for item in data {
            let idx = item.get("index").and_then(|i| i.as_u64()).unwrap_or(0) as usize;
            if let Some(embedding) = item.get("embedding").and_then(|e| e.as_array()) {
                if idx < out.len() {
                    out[idx] = embedding
                        .iter()
                        .filter_map(|x| x.as_f64().map(|f| f as f32))
                        .collect();
                }
            }
        }
        Ok(out)
    })
    .await
    .map_err(|e| e.to_string())?
}

// ---------- Hugging Face model search (browse beyond the curated catalog) ----------

fn hf_get_json(url: &str) -> Option<Value> {
    ureq::get(url)
        .timeout(Duration::from_secs(20))
        .call()
        .ok()?
        .into_json()
        .ok()
}

/// The repo's file tree (LFS entries carry size + the sha256 in `lfs.oid`).
fn hf_tree(repo: &str) -> Vec<Value> {
    let url = format!("https://huggingface.co/api/models/{repo}/tree/main?recursive=true");
    hf_get_json(&url)
        .and_then(|v| v.as_array().cloned())
        .unwrap_or_default()
}

/// Parse the quantization label out of a GGUF filename (Q4_K_M, Q8_0, IQ4_XS…).
fn parse_quant(file: &str) -> String {
    let up = file.to_uppercase();
    const Q: &[&str] = &[
        "Q2_K", "Q3_K_S", "Q3_K_M", "Q3_K_L", "Q4_K_S", "Q4_K_M", "Q4_0", "Q4_1", "Q5_K_S",
        "Q5_K_M", "Q5_0", "Q5_1", "Q6_K", "Q8_0", "IQ1_S", "IQ2_XXS", "IQ2_XS", "IQ2_S", "IQ2_M",
        "IQ1_M", "IQ3_XXS", "IQ3_XS", "IQ3_S", "IQ3_M", "IQ4_XS", "IQ4_NL", "BF16", "F16", "F32",
    ];
    for q in Q {
        if up.contains(q) {
            return q.to_string();
        }
    }
    "GGUF".to_string()
}

/// Runnability + tps from file SIZE alone (search results / custom models, where
/// we don't have the architecture fields the catalog provides).
fn size_recommend(size_gb: f64, hw: &HardwareSpecs) -> Recommendation {
    let ram_gb = hw.ram_total_mb as f64 / 1024.0;
    let has_gpu = hw.backends.iter().any(|b| b != "cpu");
    let usable_vram = usable_vram_gb(hw);
    let cpu_budget = ram_gb * 0.75;
    // KV cache grows ~linearly with the context window; estimate it from the file
    // size (we lack the architecture fields the catalog has). Then pick the LARGEST
    // context that still fits the budget with headroom. A flat 8k window can't host
    // an agent: Goose's base system prompt + tools alone is ~12k tokens, so the
    // first turn 400s with "request exceeds the available context size". Prefer a
    // roomy window where memory allows, stepping down on tight machines.
    // KV at 8k ~= size*0.10 + 0.5 GB (GQA models are light); scale linearly with
    // the window. The 1.1x leaves headroom for compute buffers without pinning the
    // window so small that an agent can't run (the unified-memory budget is already
    // the conservative 0.65 of RAM, so a second big multiplier would force 8k).
    let kv_at = |ctx: u64| (size_gb * 0.10 + 0.5) * (ctx as f64 / 8192.0);
    let fits = |ctx: u64, budget: f64| (size_gb + kv_at(ctx) + 0.5) * 1.1 <= budget;
    let pick = |budget: f64, cap: u64| -> Option<u64> {
        [32768u64, 16384, 8192, 4096]
            .into_iter()
            .find(|&c| c <= cap && fits(c, budget))
    };
    if has_gpu {
        if let Some(ctx) = pick(usable_vram, 32768) {
            return Recommendation {
                runnable: "gpu".into(),
                quant: String::new(),
                ctx,
                ngl: 999,
                threads: 4,
                tag: if size_gb <= 14.0 { "fast" } else { "ok" }.into(),
                tps: estimate_tps(size_gb, hw, "gpu"),
                note: "Fits on the GPU.".into(),
            };
        }
    }
    // CPU is slow at long context, so cap it lower, but still high enough to host
    // an agent rather than overflow on the first turn.
    if let Some(ctx) = pick(cpu_budget, 16384) {
        return Recommendation {
            runnable: "cpu".into(),
            quant: String::new(),
            ctx,
            ngl: 0,
            threads: hw.cpu_physical_cores.clamp(1, 8),
            tag: "slow".into(),
            tps: estimate_tps(size_gb, hw, "cpu"),
            note: "Runs on CPU; expect slower output.".into(),
        };
    }
    let total = size_gb + kv_at(4096) + 0.5;
    Recommendation {
        runnable: "no".into(),
        quant: String::new(),
        ctx: 0,
        ngl: 0,
        threads: 0,
        tag: "no".into(),
        tps: 0,
        note: format!("Needs about {:.0} GB; this machine has {:.0} GB.", total, ram_gb),
    }
}

#[derive(Serialize)]
pub struct HfModel {
    repo: String,
    downloads: u64,
    likes: u64,
}

/// Search Hugging Face for GGUF model repos (by name/keyword), most-downloaded
/// first. The user can then pick a quantization to download and run.
#[tauri::command]
pub async fn llms_search(query: String) -> Result<Vec<HfModel>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let q = query.trim().replace(' ', "+");
        if q.is_empty() {
            return Ok(vec![]);
        }
        let url = format!(
            "https://huggingface.co/api/models?search={q}&filter=gguf&sort=downloads&direction=-1&limit=25"
        );
        let v = hf_get_json(&url).ok_or("Hugging Face search failed")?;
        let arr = v.as_array().cloned().unwrap_or_default();
        Ok(arr
            .into_iter()
            .filter_map(|m| {
                let repo = m.get("id")?.as_str()?.to_string();
                Some(HfModel {
                    repo,
                    downloads: m.get("downloads").and_then(|d| d.as_u64()).unwrap_or(0),
                    likes: m.get("likes").and_then(|d| d.as_u64()).unwrap_or(0),
                })
            })
            .collect())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[derive(Serialize)]
pub struct HfFile {
    file: String,
    quant: String,
    size: u64,
    size_gb: f64,
    sha256: Option<String>,
    downloaded: bool,
    recommendation: Recommendation,
}

/// List the GGUF quantizations in a repo, each with size, sha256, and a
/// size-based "will it run + tokens/sec" verdict for this machine. Multi-part
/// (sharded) quantizations are grouped into one entry (total size; all shards
/// download together). A single file is preferred when both exist.
#[tauri::command]
pub async fn llms_repo_files(repo: String) -> Result<Vec<HfFile>, String> {
    tauri::async_runtime::spawn_blocking(move || {
        let hw = detect_hardware();
        #[derive(Default)]
        struct Grp {
            single: Option<(String, u64, Option<String>)>,
            shard_size: u64,
        }
        let mut groups: std::collections::BTreeMap<String, Grp> = std::collections::BTreeMap::new();
        for e in hf_tree(&repo) {
            let Some(path) = e.get("path").and_then(|p| p.as_str()).map(|s| s.to_string()) else {
                continue;
            };
            if !path.to_lowercase().ends_with(".gguf") {
                continue;
            }
            let size = e
                .get("size")
                .and_then(|s| s.as_u64())
                .or_else(|| e.get("lfs").and_then(|l| l.get("size")).and_then(|s| s.as_u64()))
                .unwrap_or(0);
            let sha = e
                .get("lfs")
                .and_then(|l| l.get("oid"))
                .and_then(|o| o.as_str())
                .map(|s| s.to_string());
            let stem = path.trim_end_matches(".gguf").trim_end_matches(".GGUF");
            let base = shard_base(stem);
            let g = groups.entry(base.clone()).or_default();
            if base != stem {
                g.shard_size += size; // a shard
            } else {
                g.single = Some((path, size, sha)); // the single file
            }
        }
        let mut out: Vec<HfFile> = groups
            .into_iter()
            .map(|(base, g)| {
                let (file, size, sha) = match g.single {
                    Some((p, sz, sha)) => (p, sz, sha),
                    None => (format!("{base}.gguf"), g.shard_size, None),
                };
                let size_gb = size as f64 / GIB;
                let id = sanitize_id(&base);
                HfFile {
                    downloaded: primary_model_file(&model_dir(&id), &file).is_some(),
                    quant: parse_quant(&base),
                    recommendation: size_recommend(size_gb, &hw),
                    size,
                    size_gb,
                    sha256: sha,
                    file,
                }
            })
            .collect();
        out.sort_by(|a, b| a.size.cmp(&b.size));
        Ok(out)
    })
    .await
    .map_err(|e| e.to_string())?
}

// ---------- custom (searched) models registry ----------

fn custom_registry_path() -> PathBuf {
    even_home().join("custom.json")
}

#[derive(Serialize, Deserialize, Clone)]
struct CustomModel {
    id: String,
    repo: String,
    file: String,
    name: String,
    quant: String,
    size_gb: f64,
    tools: bool,
}

fn read_custom_registry() -> Vec<CustomModel> {
    std::fs::read_to_string(custom_registry_path())
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}
fn write_custom_registry(v: &[CustomModel]) {
    if let Some(parent) = custom_registry_path().parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(s) = serde_json::to_string_pretty(v) {
        let _ = std::fs::write(custom_registry_path(), s);
    }
}
fn find_custom(id: &str) -> Option<CustomModel> {
    read_custom_registry().into_iter().find(|c| c.id == id)
}

/// kebab-case an arbitrary string into a stable id (filenames, repos).
fn sanitize_id(s: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for ch in s.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            dash = false;
        } else if !dash && !out.is_empty() {
            out.push('-');
            dash = true;
        }
    }
    out.trim_matches('-').chars().take(64).collect()
}

/// Download a specific GGUF file from a Hugging Face repo (sha256-verified) and
/// register it so it can be run/chatted like a catalog model. Returns its id.
#[tauri::command]
pub async fn llms_download_file(app: AppHandle, repo: String, file: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || {
        if !file.to_lowercase().ends_with(".gguf") {
            return Err("not a .gguf file".into());
        }
        // Logical base id (strip any shard suffix the caller passed).
        let base = shard_base(file.trim_end_matches(".gguf").trim_end_matches(".GGUF"));
        let id = sanitize_id(&base);
        let dir = model_dir(&id);
        // Download the single file, or every shard of the set.
        let files = resolve_gguf_files(&repo, &file)?;
        let multi = files.len() > 1;
        for (fname, sha) in &files {
            let dest = dir.join(fname);
            if dest.exists() {
                continue;
            }
            let url = format!("https://huggingface.co/{}/resolve/main/{}", repo, fname);
            download_to(&app, &url, &dest, "model", &id, sha.as_deref())?;
        }
        // For a shard set, store the logical base name so the runtime resolves the
        // first shard; for a single file, store its real name.
        let logical = if multi {
            format!("{base}.gguf")
        } else {
            files.first().map(|(f, _)| f.clone()).unwrap_or(file.clone())
        };
        let mut reg = read_custom_registry();
        reg.retain(|c| c.id != id);
        reg.push(CustomModel {
            id: id.clone(),
            name: base.clone(),
            quant: parse_quant(&base),
            repo,
            file: logical,
            size_gb: model_total_size(&id) as f64 / GIB,
            tools: true,
        });
        write_custom_registry(&reg);
        Ok(id)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msgs() -> Value {
        json!([{ "role": "user", "content": "hi" }])
    }

    #[test]
    fn chat_body_defaults_preserve_legacy_shape() {
        let body = build_chat_body("qwen3-4b", &msgs(), None, None, None, None, None);
        assert_eq!(body["model"], "qwen3-4b");
        assert_eq!(body["messages"], msgs());
        assert_eq!(body["temperature"], 0.2);
        assert_eq!(body["max_tokens"], 1024);
        assert_eq!(body["stream"], false);
        // Backward compat: absent constraints add no keys.
        assert!(body.get("tools").is_none());
        assert!(body.get("response_format").is_none());
        assert!(body.get("grammar").is_none());
    }

    #[test]
    fn chat_body_forwards_json_schema() {
        let schema = json!({
            "type": "json_schema",
            "json_schema": {
                "name": "fact",
                "schema": {
                    "type": "object",
                    "properties": { "subject": { "type": "string" } },
                    "required": ["subject"]
                }
            }
        });
        let body = build_chat_body("qwen3-4b", &msgs(), None, None, None, Some(&schema), None);
        assert_eq!(body["response_format"], schema);
        assert!(body.get("grammar").is_none());
    }

    #[test]
    fn chat_body_forwards_grammar() {
        let gbnf = "root ::= \"{\" ws \"\\\"subject\\\"\" \":\" ws string ws \"}\"";
        let body = build_chat_body("qwen3-4b", &msgs(), None, Some(0.1), Some(512), None, Some(gbnf));
        assert_eq!(body["grammar"], gbnf);
        assert_eq!(body["temperature"], 0.1);
        assert_eq!(body["max_tokens"], 512);
        assert!(body.get("response_format").is_none());
    }

    #[test]
    fn chat_body_keeps_tools_when_present() {
        let tools = json!([{ "type": "function", "function": { "name": "f" } }]);
        let body = build_chat_body("qwen3-4b", &msgs(), Some(&tools), None, None, None, None);
        assert_eq!(body["tools"], tools);
    }

    #[test]
    fn embed_body_is_model_plus_input_array() {
        let texts = vec!["hello".to_string(), "world".to_string()];
        let body = build_embed_body("embeddinggemma-300m", &texts);
        assert_eq!(body["model"], "embeddinggemma-300m");
        assert_eq!(body["input"], json!(["hello", "world"]));
    }

    #[test]
    fn embed_body_handles_single_text() {
        let body = build_embed_body("embeddinggemma-300m", &["only".to_string()]);
        assert_eq!(body["input"], json!(["only"]));
    }

    #[test]
    fn server_args_have_base_flags_and_no_embedding_by_default() {
        let rec = Recommendation {
            runnable: "gpu".into(),
            quant: "Q4_K_M".into(),
            ctx: 8192,
            ngl: 999,
            threads: 4,
            tag: "fast".into(),
            tps: 120,
            note: String::new(),
        };
        let args = server_args(&rec, Path::new("/m.gguf"), 11500, "k", false);
        assert!(args.iter().any(|a| a == "-m"));
        assert!(args.iter().any(|a| a == "/m.gguf"));
        assert!(args.iter().any(|a| a == "-c"));
        assert!(args.iter().any(|a| a == "8192"));
        assert!(args.iter().any(|a| a == "--host"));
        assert!(args.iter().any(|a| a == "--port"));
        assert!(args.iter().any(|a| a == "11500"));
        assert!(args.iter().any(|a| a == "--api-key"));
        assert!(args.iter().any(|a| a == "k"));
        assert!(!args.iter().any(|a| a == "--embedding"));
    }

    #[test]
    fn server_args_append_embedding_flag_when_requested() {
        let rec = Recommendation {
            runnable: "cpu".into(),
            quant: "Q8_0".into(),
            ctx: 2048,
            ngl: 0,
            threads: 2,
            tag: "slow".into(),
            tps: 10,
            note: String::new(),
        };
        let args = server_args(&rec, Path::new("/e.gguf"), 11501, "k2", true);
        assert!(args.iter().any(|a| a == "--embedding"));
        // Still carries the base run flags.
        assert!(args.iter().any(|a| a == "-m"));
        assert!(args.iter().any(|a| a == "/e.gguf"));
        // Non-causal embedding needs the batch sizes to cover the whole window,
        // or every input past the 512-token default errors out.
        let b = args.iter().position(|a| a == "-b").expect("-b flag");
        assert_eq!(args[b + 1], "2048");
        let ub = args.iter().position(|a| a == "-ub").expect("-ub flag");
        assert_eq!(args[ub + 1], "2048");
    }

    #[test]
    fn chat_server_args_do_not_carry_embedding_batch_flags() {
        let rec = Recommendation {
            runnable: "gpu".into(),
            quant: "Q4_K_M".into(),
            ctx: 32768,
            ngl: 999,
            threads: 4,
            tag: "fast".into(),
            tps: 60,
            note: String::new(),
        };
        let args = server_args(&rec, Path::new("/m.gguf"), 11500, "k", false);
        assert!(!args.iter().any(|a| a == "-b"));
        assert!(!args.iter().any(|a| a == "-ub"));
    }

    #[test]
    fn catalog_parses_and_keeps_the_memory_defaults() {
        let models = catalog();
        assert!(models.len() >= 24, "catalog must parse fully, got {}", models.len());
        let extractor = models.iter().find(|m| m.id == "qwen3-4b").expect("tier-2 extractor default");
        assert!(extractor.tools);
        let embedder = models
            .iter()
            .find(|m| m.id == "qwen3-embedding-0.6b")
            .expect("preferred embedding model");
        assert_eq!(embedder.use_, "embedding");
        assert!(embedder.ctx >= 32768, "the embedder must cover real episodes, not 2k");
        // Preference order: Qwen3 Embedding is listed before EmbeddingGemma.
        let qpos = models.iter().position(|m| m.id == "qwen3-embedding-0.6b").unwrap();
        let gpos = models.iter().position(|m| m.id == "embeddinggemma-300m").unwrap();
        assert!(qpos < gpos, "downloaded_embedding_model_id prefers catalog order");
    }
}
