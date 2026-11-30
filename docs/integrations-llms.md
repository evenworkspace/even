# Even LLMs integration — design

Status: design + research complete (2026-06-26). Next: build per the
`docs/integrations-docker.md` reference pattern. This is integration #3 (after
GitHub and Docker) and the first that ships a managed native runtime.

## Vision

Run **local AI models inside Even** — our own implementation, powered behind the
scenes by **llama.cpp** (github.com/ggml-org/llama.cpp), production-grade and
fast, using the host's hardware properly (GPU acceleration when available: Metal
on Mac, CUDA/Vulkan/ROCm elsewhere; CPU fallback).

Four user-facing promises:

1. **Resource-aware recommendations.** Even detects the machine (RAM, VRAM, GPU,
   cores, available backends) and, for every catalog model, says whether it will
   run and how well — picking the quant, context, `-ngl`, and threads that make
   it run as smoothly as the hardware allows. No guessing, no OOM surprises.
2. **Models usable inside Even** with the skills + MCPs Even controls — a local
   model can carry out Even functions (browser, app, docker, todos…) via the
   same MCP surface our paid agents use.
3. **Paid LLMs can delegate to local LLMs.** Claude/Codex get tools to launch and
   query a local model and offload cheap/bulk/private/offline subtasks to it.
4. **Launch a terminal driven by a local model** — a real agent loop in a pane,
   its brain a local `llama-server`, with Even's MCP tools attached.

## Why it fits the framework

Same shape as the Docker integration (see `even-docker-integration` /
`docs/integrations-docker.md`): **manage a local server, talk to it over a
localhost API.** Docker manages containers and talks to the Engine API; Even LLMs
manages a `llama-server` process and talks to its OpenAI-compatible HTTP API.
Everything else — native panel, bridge routes, `even_<id>_*` MCP tools, curated
catalog on eventerm.com with per-item agent hints, `is_enabled` gating,
cross-platform `home_var()/home_os()` — is reused verbatim.

## Runtime — `llama-server` as a managed sidecar

**Decision: do NOT use the Rust FFI crates** (`llama-cpp-2`, `llama_cpp`). They
build llama.cpp from source at compile time (need CUDA Toolkit / ROCm / Metal SDK
on every CI runner), lock the GPU backend at compile time (can't switch at
runtime), can't cross-compile Windows-CUDA from macOS, and churn with upstream.

**Decision: JIT-download the prebuilt `llama-server` binary** from
`github.com/ggml-org/llama.cpp/releases`, pinned to a specific `b####` build,
run it as a Tauri-managed child process, and talk to it over HTTP on
`127.0.0.1`. This is the architecture Jan, Catapult, and others use. The binary
updates independently of the Even app.

llama.cpp has **no stable channel** — releases are rolling `b####` build tags,
multiple per week. We pin `LLAMA_CPP_BUILD = "b9802"` (current) in code, test
against our catalog, and bump deliberately (quarterly or for a critical fix).

### Per-OS / per-backend artifact matrix

Prebuilt artifacts are **single-backend**; we download the right one at first
run based on detected hardware.

| OS / arch | GPU detected | Artifact(s) |
|---|---|---|
| macOS arm64 | Apple (Metal, always) | `llama-<b>-bin-macos-arm64.tar.gz` |
| macOS x64 | (Metal/CPU) | `llama-<b>-bin-macos-x64.tar.gz` |
| Windows x64 | NVIDIA | `llama-<b>-bin-win-cuda-12.4-x64.zip` **+** `cudart-llama-bin-win-cuda-12.4-x64.zip` (DLLs co-located) |
| Windows x64 | AMD/Intel/none | `llama-<b>-bin-win-vulkan-x64.zip` |
| Windows arm64 | — | `llama-<b>-bin-win-cpu-arm64.zip` |
| Linux x64 | NVIDIA | **Vulkan build for v1** (`ubuntu-vulkan-x64`); no official prebuilt Linux-CUDA — CUDA build is a later CI artifact |
| Linux x64 | AMD/Intel/none | `llama-<b>-bin-ubuntu-vulkan-x64.tar.gz` |
| Linux x64 | none | `llama-<b>-bin-ubuntu-x64.tar.gz` (CPU) |

**v1 backend policy:** Metal on Mac (always). Windows: CUDA if NVIDIA else
Vulkan else CPU. Linux: Vulkan if any GPU (works on NVIDIA via its Vulkan
driver) else CPU. A native Linux-CUDA build (built in CI against
`nvidia/cuda:12.4-devel`) is a fast-follow for max NVIDIA throughput. Always
offer a **manual backend override** in settings (ROCm / custom setups).

### Backend selection at first run (Rust)

`nvidia-smi` exit-0 ⇒ NVIDIA present. Vulkan enumeration via `wgpu` ⇒ Vulkan
usable. Else CPU. Stored in app config; user-overridable.

### Process lifecycle

- Models dir: `~/.even/llms/models/<id>/<file>.gguf`; engine dir:
  `~/.even/llms/bin/<b####>/llama-server[.exe]` (use `home_var()`/`home_os()`).
- On first model run: detect → download correct engine artifact (+ CUDA DLLs) →
  verify SHA-256 against the release checksums → extract.
- Start: spawn sidecar with the recommended flags, poll `/health` until
  `{"status":"ok"}` (30s timeout, exponential backoff), expose base URL + key.
- One model per server in v1 (swap = kill + relaunch with new `-m`). The
  `--models-dir` router is a later enhancement for hot-swap.
- **Kill the child on app exit / panic** (Tauri window-event handler); guard
  against zombies on relaunch.
- **Security:** generate a random API key per session, store in Tauri secure
  store, require `Authorization: Bearer <key>` on every request — stops other
  local processes from using the server.
- Bind `127.0.0.1` only. Port: probe from `11500` upward (avoid 8080).

### Launch flags (baseline, tuned per machine by the recommender)

```
llama-server -m <model.gguf> \
  -ngl <recommended> -c <recommended-ctx> -t <threads> \
  -b 2048 -ub 512 -np 4 -cb -fa \
  --cache-type-k q8_0 --cache-type-v q8_0 \
  --jinja \
  --host 127.0.0.1 --port <port> --api-key <session-key>
```

`--jinja` is required for OpenAI tool-calling. `--cache-type-k/v q8_0` halves KV
memory; **never** `q4_0` when tool-calling reliability matters (it degrades it).
Wrap startup with a retry that drops `-fa` if the driver can't do flash-attn.

### macOS / Windows signing

Downloaded binaries are quarantined (Gatekeeper) / SmartScreen-flagged. Either
strip `com.apple.quarantine` programmatically (entitlement) or, preferably,
fetch over HTTPS + SHA-verify and document the first-run cost. Long-term: ship
the engine inside our signed bundle on Mac.

## Hardware detection — `HardwareSpecs`

Cross-platform, no required subprocess. Crates:

| Fact | Source |
|---|---|
| RAM total/avail, CPU model + cores | `sysinfo` 0.39 |
| NVIDIA VRAM (Win/Linux) | `nvml-wrapper` 0.12 (`Nvml::init()` errs cleanly if absent) → `nvidia-smi` fallback |
| AMD/Intel VRAM (Windows) | DXGI `DXGI_ADAPTER_DESC1.DedicatedVideoMemory` via `windows` crate |
| AMD/Intel VRAM (Linux) | `/sys/class/drm/card*/device/mem_info_vram_total` |
| Apple unified budget | `metal` crate `recommended_max_working_set_size()` (~65% of RAM) → else `ram*0.65` |
| GPU names / vendors / backends present | `wgpu` 0.29 adapter enumeration (directory only — no VRAM) |
| Backend availability | Metal=`cfg!(macos)`+device; CUDA=`Nvml::init().is_ok()`; Vulkan=wgpu Vulkan adapter; ROCm=`/opt/rocm` + AMD GPU; CPU=always |

```rust
pub struct GpuInfo { pub vendor: String, pub name: String, pub vram_mb: Option<u64> }
pub enum InferenceBackend { Metal, Cuda, Vulkan, Rocm, Cpu }
pub struct HardwareSpecs {
    pub ram_total_mb: u64, pub ram_avail_mb: u64,
    pub cpu_model: String, pub cpu_physical_cores: usize, pub cpu_logical_cores: usize,
    pub gpus: Vec<GpuInfo>,
    pub gpu_budget_mb: Option<u64>,     // Apple unified only
    pub backends: Vec<InferenceBackend>,
}
```

**Usable budget for fitting a model:** discrete NVIDIA/AMD ⇒ `vram_mb − ~500MB`;
Apple ⇒ `gpu_budget_mb` (≈65% RAM); CPU-only ⇒ `ram_avail_mb * 0.85`.

## Catalog + recommendation algorithm

### Catalog

Curated GGUF catalog hosted at `eventerm.com/llms/catalog.json` (deploy via the
same wrangler flow as templates), merged with a built-in
`src-tauri/src/integrations/llms-catalog.json` fallback and a user
`~/.even/llms/catalog.json`. Seed = **22 models, 0.5B→70B**, all Q4_K_M GGUF
(near-Q8 quality at ~55–65% of param-count in GB), primarily from bartowski HF
repos. Per-entry fields (from the research brief):

```json
{ "id":"qwen2.5-coder-7b", "name":"Qwen2.5-Coder 7B Instruct",
  "params":"7B", "quant":"Q4_K_M",
  "file":"Qwen2.5-Coder-7B-Instruct-Q4_K_M.gguf",
  "repo":"bartowski/Qwen2.5-Coder-7B-Instruct-GGUF",
  "size_gb":4.68, "ctx":131072,
  "n_layers":28, "n_kv_heads":4, "head_dim":128,
  "min_ram_gb":8, "min_vram_gb":6, "tools":true, "use":"coding",
  "agent":"Strong local coder; tool-calling reliable. Good delegation target for code drafts, refactors, JSON extraction." }
```

`n_layers / n_kv_heads / head_dim` drive the KV-cache math; `tools` gates
agent/delegation use; `use` ∈ {tiny, general, coding, reasoning}; `agent` is the
per-model operational hint surfaced to agents (mirrors Docker's per-template
hints). Tool-calling models in the seed: all Llama 3.x, all Qwen2.5(+Coder),
Mistral-7B/Nemo/Small, Phi-3.5. **Not** tool-callers: Gemma 2, SmolLM2,
DeepSeek-R1-Distill (reasoning-only).

### Sizing math

```
kv_cache_bytes = 2 * n_layers * n_kv_heads * head_dim * ctx * elem_bytes
                 (elem_bytes: f16=2, q8_0=1, q4_0=0.5)
total_gb       = size_gb + kv_cache_bytes/2^30 + 0.5    # 0.5 GB runtime overhead
fits_on_gpu    = total_gb * 1.2 <= usable_vram_gb        # 20% headroom
per_layer_gb   = size_gb / n_layers
```

### Recommendation (per model, given `HardwareSpecs`)

1. `usable_vram = apple ? ram*0.65 : vram`.
2. Pick the largest ctx (≤ native) whose q8_0 KV fits ~50% of the leftover
   budget (try 32768→16384→8192→4096→2048).
3. **GPU-resident** if `total*1.2 ≤ usable_vram` → `runnable:"gpu"`, `ngl:999`,
   `threads:4`, tag `fast` (≤14B) / `ok`.
4. Else if `ram*0.75 ≥ total`: compute `ngl = floor((usable_vram − kv − 0.5) /
   per_layer)`; if `ngl < 30% of layers` set `ngl:0` (partial PCIe offload is a
   5–10× penalty — full CPU is more predictable). `runnable:"cpu-only"` or
   `"gpu-partial"`, cap ctx ≤4096, `threads:min(physical,8)`, tag `ok`/`slow`.
5. Else `runnable:"no"` with the shortfall ("needs X GB, have Y").

Throughput reality to set expectations in the UI: full-VRAM 7B ≈ 50–80 tok/s;
partial offload ≈ 8–10 tok/s; CPU 7B ≈ 3–8 tok/s; Apple M3 Max 7B ≈ 70–90 tok/s.

The panel shows a **"Recommended for your Mac/PC"** list (models tagged
`fast`/`ok`, runnable, with the chosen quant + ctx), then everything else with
its verdict.

## Native UI surfaces

- `src/components/LlmsSection.tsx` — sidebar `CollapsibleSection`, `iconNode` =
  the **Even LLMs brand icon**. Shows: runtime/engine status (downloaded build,
  backend in use), a one-line **hardware summary** (e.g. "Apple M3 Pro · 36 GB ·
  Metal"), the recommended-for-you model list, and per-running-model live
  tokens/s + memory use. Actions: download / run / stop / set-default / open a
  local-model terminal.
- `src/components/LlmRunDialog.tsx` — catalog browser + per-model detail
  (params, quant, size, ctx, use, tool-calling badge, the recommendation verdict
  + chosen flags, official/HF links) + Download/Run. Mirrors
  `DockerLaunchDialog`.
- `src/integrations/llms/useLlms.ts` — polling hook (engine status, hardware,
  catalog + recommendations, running servers, download progress) +
  `src/integrations/llms/logo.ts` (model logos, shared with the website).

## Backend — `src-tauri/src/integrations/llms.rs`

Commands (sync `*_impl` + async `#[tauri::command]` wrappers that
`spawn_blocking`, exactly like docker.rs; downloads stream with progress events):

- `llms_status()` → `{ enabled, engine_build, backend, running:[…] }`
  (`enabled` from `integrations::is_enabled("llms")`).
- `llms_hardware()` → `HardwareSpecs`.
- `llms_catalog()` → merged catalog; `llms_recommended()` → catalog +
  per-model recommendation verdict for this machine.
- `llms_engine_ensure()` → download/verify/extract the right `llama-server`.
- `llms_download(id)` / `llms_download_cancel(id)` → fetch the GGUF (HF), stream
  progress; `llms_models()` → installed models.
- `llms_run(id, opts?)` → start a server with recommended (or overridden) flags;
  returns `{ id, port, base_url }`. `llms_stop(id)`.
- `llms_chat(id, messages, opts?)` → proxy to `/v1/chat/completions`
  (non-stream + SSE stream). `llms_endpoint(id)` → `{ base_url, api_key, model }`.
- `llms_remove(id)` → delete a downloaded model (+ free disk).

`bridge.rs`: `/llms/*` routes (token-gated localhost) → the sync impls /
`block_on` async, so terminal agents reach the integration.

## Agent tools (MCP) — `even-browser/even-browser.mjs` + SKILL.md

`even_llm_*`, each with a crystal-clear description:

- `even_llm_status`, `even_llm_hardware`, `even_llm_catalog`,
  `even_llm_recommended`, `even_llm_models`,
- `even_llm_download(id)`, `even_llm_run(id, opts?)`, `even_llm_stop(id)`,
  `even_llm_remove(id)`,
- `even_llm_chat({ model?, messages, tools?, response_format?, temperature?,
  max_tokens? })` — **the delegation tool**: returns the raw assistant message
  (so the parent handles text or `tool_calls`); does not run the local model's
  tool loop itself.
- `even_llm_endpoint(id)` → base URL + key + model name for wiring a CLI.

SKILL.md gets an **Even LLMs** section: enable-check guidance, a "delegate to a
local model" workflow (recommend → ensure downloaded → run → chat), when to
delegate (bulk/cheap/offline/privacy/classification/first-draft), and the
"launch a local-model terminal" workflow.

### Delegation — paid LLM → local LLM

A cloud agent calls `even_llm_chat` to offload: bulk classification, PII/sensitive
code analysis, first-pass drafts (it reviews), offline fallback, regex/JSON
extraction (deterministic via GBNF), long-context local-file summarization. Keep
the schema minimal (`messages` required, rest defaulted). If the local model
returns `tool_calls`, the parent decides whether to execute them.

### Launch a terminal driven by a local model — **Goose**

`goose` is the right CLI: native MCP client (reaches Even's `even`/browser/app/
docker MCPs), points at any OpenAI-compatible endpoint via env, runs
interactively or headless (`goose run --task`).

```
GOOSE_PROVIDER=openai  OPENAI_HOST=http://127.0.0.1:<port>  \
OPENAI_API_KEY=<session-key>  GOOSE_MODEL=<model>  goose session
```

Even registers the `even` MCP as a Goose extension and launches this in a PTY
pane (reuse the agent-launch path). Recommended driver model: **Qwen2.5-Coder
32B** (Q4_K_M, ≥24 GB) or **Qwen2.5-Coder 7B** on smaller machines — both have
native llama.cpp tool-call handlers and top 2025–26 tool-calling reliability.
(Codex CLI is a poor fit — it needs the Responses API, which llama-server doesn't
expose; would require a LiteLLM bridge. Skip for v1.)

### Local model → Even's skills/MCPs

Realistic path = the **Goose extension** above (local model in an agent loop with
Even's MCP tools). Tool-calling is made reliable by `--jinja` + auto-generated
**GBNF grammar** constraints (the model physically can't emit malformed JSON;
caveat: JSON-Schema `pattern` must avoid `\d \w \s` shorthand — use `[0-9]` etc).

## Enable gating + integration awareness

`integrations::is_enabled("llms")` surfaced in `llms_status().enabled` and every
`even_llm_*` tool. If disabled, tools return a clear "Even LLMs integration is
not enabled — enable it in Even (Integrations), or I can enable it for you" and
the agent can call `even_integration_enable("llms")` (the pattern already built
for Docker/GitHub). Same for "engine not downloaded yet" and "no model
downloaded" — actionable, self-healing messages.

## Install / first-run guidance

No external dependency to install (unlike Docker) — Even owns the engine. First
run: "Downloading the inference engine (~N MB)…" then per-model GGUF downloads
with progress + size + the recommendation. If a model won't fit, say so with the
shortfall and suggest a smaller catalog model that will.

## Cross-platform notes

- `home_var()/home_os()` for all paths (`~/.even/llms/...`); never raw `$HOME`.
- Engine artifact + CUDA DLLs co-located per `b####`.
- Backend probe is OS-branched; PTY terminal launch reuses the Windows-aware
  shell defaults already in `lib.rs`.
- Apple unified-memory budget via Metal, not a fictional VRAM number.

## Phasing

1. **Engine + hardware.** `llms.rs` skeleton, `is_enabled` gating, hardware
   detection, engine download/verify/extract + backend selection, `llms_status`/
   `llms_hardware`. Panel shows hardware + engine status.
2. **Catalog + run.** Catalog (built-in + hosted) + recommendation algorithm;
   GGUF download with progress; `llms_run`/`llms_stop`/`llms_chat`; panel
   recommended list + run/stop + live tokens/s. Bridge `/llms/*`.
3. **Agent tools.** `even_llm_*` in even-browser.mjs + SKILL.md section;
   delegation (`even_llm_chat`) usable by paid agents.
4. **Terminal agent.** Goose-driven local-model terminal in a pane with Even's
   MCP attached; "open a local-model terminal" action.
5. **Website.** An LLMs catalog page on eventerm.com (like Templates): every
   model with logo, size, requirements, use, tool-calling badge, HF/official
   links.

## Decisions (locked 2026-06-26)

- Prebuilt `llama-server` sidecar + OpenAI HTTP API. **Not** the Rust FFI crates.
- JIT-download per-OS/backend artifact; pin `b####`; SHA-verify; session API key;
  bind localhost; kill-on-exit.
- v1 backends: Metal (Mac) / CUDA→Vulkan→CPU (Win) / Vulkan→CPU (Linux); manual
  override; Linux-CUDA CI build is a fast-follow.
- Q4_K_M default quant; q8_0 KV cache; recommender picks ctx/`-ngl`/threads.
- Goose for local-model terminals; `even_llm_chat` for delegation.
- Curated catalog on eventerm.com + per-model `agent` hints; `is_enabled` gating
  with self-enable, mirroring Docker.

## Risks

- **Disk + bandwidth:** GGUFs are GBs. Show sizes, confirm before download, allow
  cancel + remove, surface free-disk.
- **OOM / partial offload:** the recommender's headroom + partial-offload guard
  are the mitigation; never silently launch something that won't fit.
- **llama.cpp churn:** pin `b####`, test catalog before bumping; GGUF v3 is
  stable for our curated models, riskier for user-supplied files.
- **Signing/AV:** downloaded engine binaries trigger Gatekeeper/SmartScreen —
  verify + (later) bundle-sign.
- **Linux NVIDIA:** Vulkan-first in v1 leaves some CUDA throughput on the table
  until the CI CUDA build lands.
- **Tool-call reliability:** varies by model; gate agent/delegation use on the
  catalog `tools` flag and prefer the native-handler families (Qwen, Llama 3.x).
