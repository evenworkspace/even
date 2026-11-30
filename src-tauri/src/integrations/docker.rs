//! Docker integration — container control via the bollard Docker Engine API
//! client (talks the daemon socket directly) for structured + live data.
//! Interactive logs/exec and `docker compose` shell out to the `docker` CLI in a
//! terminal pane (handled on the frontend); this module owns the structured ops.

use bollard::container::{ListContainersOptions, RemoveContainerOptions, StartContainerOptions};
use bollard::image::{ListImagesOptions, RemoveImageOptions};
use bollard::volume::{ListVolumesOptions, RemoveVolumeOptions};
use bollard::Docker;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::process::Command;
use std::time::Duration;

// The curated services catalog we publish + Even pulls (cached locally, with the
// built-in templates as the fallback). We generate it by converting Coolify/
// CapRover services; it's hosted static on the landing CDN.
// even.dev serves the JSON directly. The old eventerm.com host now 301-redirects
// to the even.dev root (dropping the path), so a fetch there lands on the HTML
// homepage and the JSON parse fails, leaving fresh installs with only the
// built-in templates. Point straight at the canonical host.
const REMOTE_CATALOG_URL: &str = "https://even.dev/templates/catalog.json";

/// Connect to the Docker daemon. Honors `DOCKER_HOST`, else probes the common
/// socket locations (Docker Desktop / OrbStack / colima) — the daemon socket path
/// varies by runtime and the `docker` CLI's context resolution isn't ours.
fn connect() -> Result<Docker, String> {
    if std::env::var("DOCKER_HOST").is_ok() {
        return Docker::connect_with_defaults().map_err(|e| e.to_string());
    }
    // Unix sockets (macOS / Linux): probe the common runtime locations. On Windows
    // there are no Unix sockets (Docker Desktop uses a named pipe), so connect_with_unix
    // doesn't exist there — skip straight to the platform default below.
    #[cfg(unix)]
    {
        let home = std::env::var("HOME").unwrap_or_default();
        let candidates = [
            format!("{home}/.docker/run/docker.sock"),
            "/var/run/docker.sock".to_string(),
            format!("{home}/.orbstack/run/docker.sock"),
            format!("{home}/.colima/default/docker.sock"),
        ];
        for path in candidates {
            if std::path::Path::new(&path).exists() {
                // 20s request timeout: long enough for a graceful `stop` (10s SIGTERM
                // grace), short enough that a dead/hung daemon can't stall the panel
                // for the bollard default of 120s.
                if let Ok(d) = Docker::connect_with_unix(&path, 20, bollard::API_DEFAULT_VERSION) {
                    return Ok(d);
                }
            }
        }
    }
    // Windows named pipe, or the unix fallback if no socket above matched.
    Docker::connect_with_local_defaults().map_err(|e| e.to_string())
}

/// A `Command` for the `docker` CLI with the user's full PATH applied. The app is
/// usually launched from the Dock/Finder (LaunchServices) with the minimal GUI
/// PATH (/usr/bin:/bin:/usr/sbin:/sbin), which excludes Homebrew/OrbStack dirs, so
/// a bare `Command::new("docker")` fails with ENOENT: reads (bollard over the
/// socket) work while every launch/run/pull/compose silently fails. We resolve
/// docker on the user's REAL PATH (the same resolver `gh` and the agent CLIs use);
/// `EVEN_DOCKER_BIN` overrides.
fn docker_cmd() -> Result<Command, String> {
    if let Ok(p) = std::env::var("EVEN_DOCKER_BIN") {
        if !p.is_empty() {
            return Ok(crate::proc::command(p));
        }
    }
    crate::agents::tool_command("docker").ok_or_else(|| {
        "the docker CLI isn't on Even's PATH (set EVEN_DOCKER_BIN, or relaunch Even from a terminal)"
            .to_string()
    })
}

/// Whether the `docker` CLI can be resolved + run (installed, even if the daemon
/// is down). Uses the user's real PATH so it works under the Dock's minimal PATH.
fn docker_cli_present() -> bool {
    match docker_cmd() {
        Ok(mut c) => c
            .arg("--version")
            .output()
            .map(|o| o.status.success())
            .unwrap_or(false),
        Err(_) => false,
    }
}

#[derive(Serialize, Default)]
pub struct DockerStatus {
    installed: bool, // docker CLI present
    running: bool,   // daemon reachable
    enabled: bool,   // the Docker integration is turned on in Even
    version: Option<String>,
    containers_running: i64,
    containers_total: i64,
    reason: Option<String>,
}

/// Daemon status + container counts. `enabled:false` → tell the user to enable the
/// Docker integration in Even; `running:false` (with a reason) → daemon isn't
/// reachable, guide install / "start Docker".
#[tauri::command]
pub async fn docker_status() -> DockerStatus {
    let enabled = crate::integrations::is_enabled("docker");
    let docker = match connect() {
        Ok(d) => d,
        Err(e) => {
            return DockerStatus {
                installed: docker_cli_present(),
                running: false,
                enabled,
                reason: Some(e),
                ..Default::default()
            }
        }
    };
    match docker.version().await {
        Ok(v) => {
            let all = docker
                .list_containers(Some(ListContainersOptions::<String> {
                    all: true,
                    ..Default::default()
                }))
                .await
                .unwrap_or_default();
            let running =
                all.iter().filter(|c| c.state.as_deref() == Some("running")).count() as i64;
            // Daemon reachable, but if the CLI can't be resolved on Even's PATH
            // (Dock-launched app), launches/pulls will fail. Surface it instead
            // of reporting fully healthy and failing silently.
            let cli = docker_cli_present();
            DockerStatus {
                installed: cli,
                running: true,
                enabled,
                version: v.version,
                containers_running: running,
                containers_total: all.len() as i64,
                reason: if cli {
                    None
                } else {
                    Some("Docker daemon reachable, but the docker CLI isn't on Even's PATH, so launches will fail. Set EVEN_DOCKER_BIN or relaunch Even from a terminal.".into())
                },
            }
        }
        Err(e) => DockerStatus {
            installed: docker_cli_present(),
            running: false,
            enabled,
            reason: Some(format!("daemon not reachable: {e}")),
            ..Default::default()
        },
    }
}

/// List containers (`all` = include stopped) — one row per container with the
/// fields the panel needs. Even-launched containers carry `even.managed=true`.
#[tauri::command]
pub async fn docker_ps(all: bool) -> Result<Vec<Value>, String> {
    let docker = connect()?;
    let list = docker
        .list_containers(Some(ListContainersOptions::<String> { all, ..Default::default() }))
        .await
        .map_err(|e| e.to_string())?;
    // Templates carry the service `kind` + web `ui`, so the panel knows whether a
    // container is a web app (openable in the browser) or a database (not).
    let tpls = all_templates();
    Ok(list
        .iter()
        .map(|c| {
            let name = c
                .names
                .as_ref()
                .and_then(|n| n.first())
                .map(|s| s.trim_start_matches('/').to_string())
                .unwrap_or_default();
            // Dedup published port mappings (e.g. IPv4 + IPv6 of the same port).
            let ports = c
                .ports
                .as_ref()
                .map(|ps| {
                    let mut seen = std::collections::BTreeSet::new();
                    for p in ps {
                        if let Some(pub_) = p.public_port {
                            seen.insert(format!("{}:{}", pub_, p.private_port));
                        }
                    }
                    seen.into_iter().collect::<Vec<_>>().join(", ")
                })
                .unwrap_or_default();
            let label = |k: &str| c.labels.as_ref().and_then(|l| l.get(k)).cloned();
            let managed = label("even.managed").as_deref() == Some("true");
            let tid = label("even.template");
            let tpl = tid
                .as_deref()
                .and_then(|t| tpls.iter().find(|x| x.get("id").and_then(|v| v.as_str()) == Some(t)));
            let tfield = |k: &str| tpl.and_then(|t| t.get(k).and_then(|v| v.as_str()).map(String::from));
            json!({
                "id": c.id,
                "name": name,
                "image": c.image,
                "state": c.state,
                "status": c.status,
                "ports": ports,
                "managed": managed,
                // Compose stack this container belongs to (groups "related" ones).
                "project": label("com.docker.compose.project"),
                "service": label("com.docker.compose.service"),
                "template": tid,
                "kind": tfield("kind"), // web | db | kv | broker | tool
                "ui": tfield("ui"),     // web UI url, when web
            })
        })
        .collect())
}

/// Running web services (template `kind == web`) paired with their first
/// published host port, for the HTTPS proxy to route `<sub>.localhost` ->
/// `127.0.0.1:<port>`. `sub` is the container name with Even's `even-` prefix
/// stripped and sanitized to a DNS-safe label.
pub async fn web_services() -> Result<Vec<(String, u16)>, String> {
    let docker = connect()?;
    let list = docker
        .list_containers(Some(ListContainersOptions::<String> { all: false, ..Default::default() }))
        .await
        .map_err(|e| e.to_string())?;
    let tpls = all_templates();
    let mut out = vec![];
    for c in &list {
        // A service is web (routable over HTTPS) when its template says kind=web
        // OR carries a `ui` url. Catalog services only have `ui`, so this covers
        // every installed web service, not just the builtins with an explicit kind.
        let tid = c.labels.as_ref().and_then(|l| l.get("even.template"));
        let is_web = tid
            .and_then(|t| tpls.iter().find(|x| x.get("id").and_then(|v| v.as_str()) == Some(t)))
            .map(|t| {
                t.get("kind").and_then(|v| v.as_str()) == Some("web") || t.get("ui").is_some()
            })
            .unwrap_or(false);
        if !is_web {
            continue;
        }
        let Some(port) = c.ports.as_ref().and_then(|ps| ps.iter().find_map(|p| p.public_port)) else {
            continue;
        };
        let name = c
            .names
            .as_ref()
            .and_then(|n| n.first())
            .map(|s| s.trim_start_matches('/').to_string())
            .unwrap_or_default();
        let sub = sanitize_sub(name.trim_start_matches("even-"));
        if sub.is_empty() {
            continue;
        }
        out.push((sub, port));
    }
    Ok(out)
}

/// A DNS-safe label: lowercase, only [a-z0-9-], no leading/trailing dashes.
fn sanitize_sub(s: &str) -> String {
    let mapped: String = s
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' { c.to_ascii_lowercase() } else { '-' })
        .collect();
    mapped.trim_matches('-').to_string()
}

#[tauri::command]
pub async fn docker_start(id: String) -> Result<(), String> {
    connect()?
        .start_container(&id, None::<StartContainerOptions<String>>)
        .await
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn docker_stop(id: String) -> Result<(), String> {
    connect()?.stop_container(&id, None).await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn docker_restart(id: String) -> Result<(), String> {
    connect()?.restart_container(&id, None).await.map_err(|e| e.to_string())
}

#[tauri::command]
pub async fn docker_remove(id: String, volumes: bool, images: bool) -> Result<(), String> {
    let docker = connect()?;
    // Inspect once up front (so we know the named volumes + the source image before
    // the container is gone) — only when the caller asked to also remove them.
    let inspect = if volumes || images {
        docker.inspect_container(&id, None).await.ok()
    } else {
        None
    };
    let vol_names: Vec<String> = if volumes {
        inspect
            .as_ref()
            .and_then(|c| c.mounts.clone())
            .map(|mounts| mounts.into_iter().filter_map(|m| m.name.filter(|n| !n.is_empty())).collect())
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let image_id: Option<String> = if images {
        inspect.as_ref().and_then(|c| c.image.clone())
    } else {
        None
    };
    docker
        .remove_container(&id, Some(RemoveContainerOptions { force: true, v: true, ..Default::default() }))
        .await
        .map_err(|e| e.to_string())?;
    // Best-effort: a volume or image still used by another container can't be
    // removed and is left in place (ignored), so this never errors the delete.
    for v in vol_names {
        let _ = docker.remove_volume(&v, Some(RemoveVolumeOptions { force: false })).await;
    }
    if let Some(img) = image_id {
        let _ = docker
            .remove_image(&img, Some(RemoveImageOptions { force: false, ..Default::default() }), None)
            .await;
    }
    Ok(())
}

// --- Images (bollard) -------------------------------------------------------

/// Local images — id, repo:tag, size, age.
#[tauri::command]
pub async fn docker_images() -> Result<Vec<Value>, String> {
    let docker = connect()?;
    let list = docker
        .list_images(Some(ListImagesOptions::<String> { all: false, ..Default::default() }))
        .await
        .map_err(|e| e.to_string())?;
    Ok(list
        .iter()
        .map(|i| {
            let tag = i.repo_tags.first().cloned().unwrap_or_else(|| "<none>".into());
            json!({
                "id": i.id,
                "tag": tag,
                "size": i.size,
                "created": i.created,
            })
        })
        .collect())
}

#[tauri::command]
pub async fn docker_image_remove(id: String) -> Result<(), String> {
    connect()?
        .remove_image(&id, Some(RemoveImageOptions { force: true, ..Default::default() }), None)
        .await
        .map(|_| ())
        .map_err(|e| e.to_string())
}

// --- Actions via the `docker` CLI (run / pull / compose) --------------------
//
// One-shot actions with complex args (run) or not in the Engine API (compose).
// The blocking `docker` call is the sync `*_impl` helpers below; the Tauri
// commands wrap them in spawn_blocking so a long image pull never freezes the UI
// (sync Tauri commands run on the MAIN thread). The bridge calls the sync helpers
// directly on its own thread.

fn run_docker(args: &[&str]) -> Result<String, String> {
    let out = docker_cmd()?.args(args).output().map_err(|e| e.to_string())?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
    } else {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        Err(if err.is_empty() { "docker command failed".into() } else { err })
    }
}

#[derive(Deserialize, Default)]
pub struct RunSpec {
    image: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    ports: Vec<String>, // "8080:80"
    #[serde(default)]
    env: Vec<String>, // "KEY=VALUE"
    #[serde(default)]
    volumes: Vec<String>, // "name:/path" or "/host:/container"
    #[serde(default)]
    restart: Option<String>, // "unless-stopped", "always", …
    #[serde(default)]
    labels: Vec<String>, // extra "key=value" labels
    #[serde(default)]
    cmd: Vec<String>,
}

/// Build the `docker run` args + run it (blocking). Always tagged
/// `even.managed=true`. Returns the new container id.
/// Look up an existing container by name: (id, is_running). None if absent.
fn existing_container(name: &str) -> Option<(String, bool)> {
    let mut c = docker_cmd().ok()?;
    let out = c
        .args(["inspect", "-f", "{{.Id}} {{.State.Running}}", name])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout);
    let mut it = s.split_whitespace();
    let id = it.next()?.to_string();
    let running = it.next() == Some("true");
    Some((id, running))
}

pub(crate) fn run_spec(spec: RunSpec) -> Result<String, String> {
    // Idempotency: if a container with this name already exists, start it (when
    // stopped) and return its id, rather than failing with a name conflict. This
    // makes re-launching a template a no-op / resume instead of an error.
    if let Some(n) = &spec.name {
        if let Some((id, running)) = existing_container(n) {
            if !running {
                let _ = run_docker(&["start", n]);
            }
            return Ok(id);
        }
    }
    let mut args: Vec<String> =
        vec!["run".into(), "-d".into(), "--label".into(), "even.managed=true".into()];
    for l in &spec.labels {
        args.push("--label".into());
        args.push(l.clone());
    }
    if let Some(n) = &spec.name {
        args.push("--name".into());
        args.push(n.clone());
    }
    for p in &spec.ports {
        args.push("-p".into());
        args.push(p.clone());
    }
    for e in &spec.env {
        args.push("-e".into());
        args.push(e.clone());
    }
    for v in &spec.volumes {
        args.push("-v".into());
        args.push(v.clone());
    }
    if let Some(r) = &spec.restart {
        args.push("--restart".into());
        args.push(r.clone());
    }
    args.push(spec.image.clone());
    args.extend(spec.cmd.iter().cloned());
    let refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    run_docker(&refs)
}

pub(crate) fn pull_image(image: &str) -> Result<String, String> {
    run_docker(&["pull", image])
}

pub(crate) fn compose(path: &str, up: bool) -> Result<String, String> {
    if up {
        run_docker(&["compose", "-f", path, "up", "-d"])
    } else {
        run_docker(&["compose", "-f", path, "down"])
    }
}

/// Run a detached container off the main thread (the pull can take minutes).
#[tauri::command]
pub async fn docker_run(spec: RunSpec) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || run_spec(spec))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn docker_pull(image: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || pull_image(&image))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn docker_compose_up(path: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || compose(&path, true))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn docker_compose_down(path: String) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || compose(&path, false))
        .await
        .map_err(|e| e.to_string())?
}

// --- Interactive ops: exec / logs / file copy (CLI) -------------------------
// These let an agent operate INSIDE a running service: run a command in its
// shell, read its logs, copy files in/out. Output is capped so a chatty command
// can't blow up the agent's context.

const MAX_OUT: usize = 60_000;
fn cap(mut s: String) -> String {
    if s.len() > MAX_OUT {
        s.truncate(MAX_OUT);
        s.push_str("\n…[output truncated]");
    }
    s
}

/// Like `run_docker` but returns {code, stdout, stderr} and does NOT treat a
/// non-zero exit as an error — an agent wants the output either way.
fn run_docker_full(args: &[&str]) -> Result<Value, String> {
    let out = docker_cmd()?.args(args).output().map_err(|e| e.to_string())?;
    Ok(json!({
        "code": out.status.code().unwrap_or(-1),
        "stdout": cap(String::from_utf8_lossy(&out.stdout).into_owned()),
        "stderr": cap(String::from_utf8_lossy(&out.stderr).into_owned()),
    }))
}

/// Run a shell command inside a container: `docker exec [-w dir] [-u user] <id> sh -lc "<cmd>"`.
pub(crate) fn exec_impl(
    id: &str,
    cmd: &str,
    workdir: Option<&str>,
    user: Option<&str>,
) -> Result<Value, String> {
    let mut args: Vec<String> = vec!["exec".into()];
    if let Some(w) = workdir {
        args.push("-w".into());
        args.push(w.into());
    }
    if let Some(u) = user {
        args.push("-u".into());
        args.push(u.into());
    }
    args.push(id.into());
    args.push("sh".into());
    args.push("-lc".into());
    args.push(cmd.into());
    let refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    run_docker_full(&refs)
}

/// Recent container logs (`docker logs --tail N`), stdout + stderr merged.
pub(crate) fn logs_impl(id: &str, tail: u32) -> Result<String, String> {
    let t = tail.to_string();
    let out = docker_cmd()?
        .args(["logs", "--tail", &t, id])
        .output()
        .map_err(|e| e.to_string())?;
    let mut s = String::from_utf8_lossy(&out.stdout).into_owned();
    s.push_str(&String::from_utf8_lossy(&out.stderr));
    Ok(cap(s))
}

/// Copy a file into or out of a container. `to_container` true: host `src` ->
/// `<id>:dest`; false: `<id>:src` -> host `dest`.
pub(crate) fn cp_impl(id: &str, src: &str, dest: &str, to_container: bool) -> Result<String, String> {
    if to_container {
        run_docker(&["cp", src, &format!("{id}:{dest}")])
    } else {
        run_docker(&["cp", &format!("{id}:{src}"), dest])
    }
}

#[tauri::command]
pub async fn docker_exec(
    id: String,
    cmd: String,
    workdir: Option<String>,
    user: Option<String>,
) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || {
        exec_impl(&id, &cmd, workdir.as_deref(), user.as_deref())
    })
    .await
    .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn docker_logs(id: String, tail: Option<u32>) -> Result<String, String> {
    let n = tail.unwrap_or(200);
    tauri::async_runtime::spawn_blocking(move || logs_impl(&id, n))
        .await
        .map_err(|e| e.to_string())?
}

#[tauri::command]
pub async fn docker_cp(id: String, src: String, dest: String, to_container: bool) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || cp_impl(&id, &src, &dest, to_container))
        .await
        .map_err(|e| e.to_string())?
}

// --- Inspect + volumes (bollard) --------------------------------------------

/// Full structured surface of a container: image, state/health, published ports,
/// mounts (volume name -> path), env, the compose project — plus the template's
/// `agent` hint (how to operate this service) when it was launched from one.
#[tauri::command]
pub async fn docker_inspect(id: String) -> Result<Value, String> {
    let c = connect()?.inspect_container(&id, None).await.map_err(|e| e.to_string())?;
    let full = serde_json::to_value(&c).map_err(|e| e.to_string())?;
    let cfg = &full["Config"];
    let state = &full["State"];
    let mounts: Vec<Value> = full["Mounts"]
        .as_array()
        .map(|arr| {
            arr.iter()
                .map(|m| {
                    json!({
                        "name": m["Name"], "type": m["Type"], "source": m["Source"],
                        "destination": m["Destination"], "rw": m["RW"],
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    let template = cfg["Labels"]["even.template"].as_str().map(String::from);
    // Pull the template's access metadata (how to reach + sign in to this service)
    // so the panel can show a real URL or connection string, default credentials,
    // and the agent hint, instead of guessing from a published port.
    let tpl = template.as_deref().and_then(|tid| {
        all_templates()
            .into_iter()
            .find(|t| t.get("id").and_then(|v| v.as_str()) == Some(tid))
    });
    let field = |k: &str| tpl.as_ref().and_then(|t| t.get(k).and_then(|v| v.as_str()).map(String::from));
    Ok(json!({
        "id": full["Id"],
        "name": full["Name"].as_str().map(|s| s.trim_start_matches('/')),
        "image": cfg["Image"],
        "status": state["Status"],
        "health": state["Health"]["Status"],
        "ports": full["NetworkSettings"]["Ports"],
        "env": cfg["Env"],
        "mounts": mounts,
        "project": cfg["Labels"]["com.docker.compose.project"],
        "template": template,
        "tplName": field("name"),
        "kind": field("kind"),       // web | db | kv | broker | tool
        "ui": field("ui"),           // web UI url, when kind == web
        "connect": field("connect"), // connection string template, when not web
        "auth": tpl.as_ref().and_then(|t| t.get("auth").cloned()), // default credentials
        "agent": field("agent"),
        // The template's declared env (KEY=DEFAULT) is the user-configurable set;
        // the panel edits these rather than dumping the image's internal env.
        "tplEnv": tpl.as_ref().and_then(|t| t.get("env").cloned()),
    }))
}

/// Recreate a container with a new environment. Docker can't change env on a
/// running container, so we read its config (image, ports, volumes, restart,
/// even.* labels, command) from inspect, force-remove it (named volumes persist,
/// so data survives), and run a fresh one by the same name with the new env.
fn recreate_impl(id: &str, env: Vec<String>) -> Result<String, String> {
    let c = tauri::async_runtime::block_on(connect()?.inspect_container(id, None))
        .map_err(|e| e.to_string())?;
    let v = serde_json::to_value(&c).map_err(|e| e.to_string())?;
    let cfg = &v["Config"];
    let host = &v["HostConfig"];
    let image = cfg["Image"].as_str().ok_or("container has no image")?.to_string();
    let name = v["Name"]
        .as_str()
        .map(|s| s.trim_start_matches('/').to_string())
        .ok_or("container has no name")?;

    let mut args: Vec<String> = vec!["run".into(), "-d".into(), "--name".into(), name.clone()];
    // Restart policy.
    if let Some(rp) = host["RestartPolicy"]["Name"].as_str() {
        if !rp.is_empty() && rp != "no" {
            args.push("--restart".into());
            args.push(rp.into());
        }
    }
    // Preserve Even's labels (managed flag + template link).
    if let Some(labels) = cfg["Labels"].as_object() {
        for (k, val) in labels {
            if k.starts_with("even.") {
                if let Some(s) = val.as_str() {
                    args.push("--label".into());
                    args.push(format!("{k}={s}"));
                }
            }
        }
    }
    // Published ports: {"8080/tcp":[{"HostPort":"8443",...}]} -> -p 8443:8080.
    if let Some(pb) = host["PortBindings"].as_object() {
        for (cport, binds) in pb {
            let cnum = cport.split('/').next().unwrap_or(cport);
            if let Some(arr) = binds.as_array() {
                for b in arr {
                    if let Some(hp) = b["HostPort"].as_str().filter(|s| !s.is_empty()) {
                        args.push("-p".into());
                        args.push(format!("{hp}:{cnum}"));
                    }
                }
            }
        }
    }
    // Volumes / binds (named volumes keep the data across the recreate).
    if let Some(binds) = host["Binds"].as_array() {
        for b in binds {
            if let Some(s) = b.as_str() {
                args.push("-v".into());
                args.push(s.into());
            }
        }
    }
    // The new environment.
    for e in &env {
        args.push("-e".into());
        args.push(e.clone());
    }
    args.push(image);
    // Original command.
    if let Some(cmd) = cfg["Cmd"].as_array() {
        for a in cmd {
            if let Some(s) = a.as_str() {
                args.push(s.into());
            }
        }
    }

    // Remove the old container (force-stops it); named volumes are kept.
    let _ = run_docker(&["rm", "-f", &name]);
    let refs: Vec<&str> = args.iter().map(|s| s.as_str()).collect();
    run_docker(&refs)
}

/// Recreate a container with a new environment (preserving ports/volumes/name).
#[tauri::command]
pub async fn docker_recreate(id: String, env: Vec<String>) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || recreate_impl(&id, env))
        .await
        .map_err(|e| e.to_string())?
}

/// List Docker volumes (name, driver, mountpoint, labels).
#[tauri::command]
pub async fn docker_volumes() -> Result<Vec<Value>, String> {
    let resp = connect()?
        .list_volumes(None::<ListVolumesOptions<String>>)
        .await
        .map_err(|e| e.to_string())?;
    Ok(resp
        .volumes
        .unwrap_or_default()
        .into_iter()
        .map(|v| json!({ "name": v.name, "driver": v.driver, "mountpoint": v.mountpoint, "labels": v.labels }))
        .collect())
}

/// Remove a volume (best-effort; a volume still in use can't be removed).
#[tauri::command]
pub async fn docker_volume_remove(name: String) -> Result<(), String> {
    connect()?
        .remove_volume(&name, Some(RemoveVolumeOptions { force: false }))
        .await
        .map_err(|e| e.to_string())
}

// --- Templates (one-click services) -----------------------------------------

fn str_vec(t: &Value, key: &str) -> Vec<String> {
    t.get(key)
        .and_then(|v| v.as_array())
        .map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect())
        .unwrap_or_default()
}

fn user_templates_path() -> Option<std::path::PathBuf> {
    let home = crate::home_os()?;
    Some(std::path::PathBuf::from(home).join(".even/templates.json"))
}

fn load_user_templates() -> Vec<Value> {
    user_templates_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str::<Vec<Value>>(&s).ok())
        .unwrap_or_default()
}

fn cache_path() -> Option<std::path::PathBuf> {
    let home = crate::home_os()?;
    Some(std::path::PathBuf::from(home).join(".even/catalog.cache.json"))
}

fn load_cached_remote() -> Vec<Value> {
    cache_path()
        .and_then(|p| std::fs::read_to_string(p).ok())
        .and_then(|s| serde_json::from_str::<Vec<Value>>(&s).ok())
        .unwrap_or_default()
}

/// Fetch the curated remote catalog → cache it. Returns the entry count. Called in
/// the background at startup; failures leave the previous cache (or built-in) in
/// place, so the launcher always works offline.
pub(crate) fn refresh_catalog_impl() -> Result<usize, String> {
    let txt = ureq::get(REMOTE_CATALOG_URL)
        .timeout(Duration::from_secs(15))
        .call()
        .map_err(|e| e.to_string())?
        .into_string()
        .map_err(|e| e.to_string())?;
    let list: Vec<Value> = serde_json::from_str(&txt).map_err(|e| e.to_string())?;
    // Never overwrite a good cache with an empty/garbage response (e.g. a host
    // that redirects to an HTML page that happens to parse as `[]`).
    if list.is_empty() {
        return Err("remote catalog was empty".into());
    }
    if let Some(p) = cache_path() {
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(&p, serde_json::to_string(&list).unwrap_or_default());
    }
    Ok(list.len())
}

#[tauri::command]
pub async fn docker_refresh_catalog() -> Result<usize, String> {
    tauri::async_runtime::spawn_blocking(refresh_catalog_impl).await.map_err(|e| e.to_string())?
}

/// Merge `extra` into `base` by id (an entry replaces a same-id one, else appends).
fn merge_by_id(base: &mut Vec<Value>, extra: Vec<Value>) {
    for u in extra {
        let id = u.get("id").and_then(|v| v.as_str()).map(String::from);
        match id.and_then(|id| {
            base.iter().position(|b| b.get("id").and_then(|v| v.as_str()) == Some(id.as_str()))
        }) {
            Some(i) => base[i] = u,
            None => base.push(u),
        }
    }
}

/// The full library: built-in templates, overlaid by the cached remote catalog
/// (the curated services we publish), overlaid by the user's own additions
/// (`~/.even/templates.json`). Later sources win on id collisions.
fn all_templates() -> Vec<Value> {
    let mut out: Vec<Value> = serde_json::from_str(include_str!("templates.json")).unwrap_or_default();
    merge_by_id(&mut out, load_cached_remote());
    merge_by_id(&mut out, load_user_templates());
    out
}

/// The one-click service catalog (built-in + user/agent-added).
#[tauri::command]
pub fn docker_templates() -> Vec<Value> {
    all_templates()
}

/// Add (or replace by id) a template in `~/.even/templates.json`. How agents grow
/// the library — e.g. converting a Coolify/CapRover service into an Even template.
/// Needs `id` + either `image` (single container) or `compose` (a YAML string).
pub(crate) fn add_template_impl(template: Value) -> Result<(), String> {
    let id = template
        .get("id")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .ok_or("template needs an 'id'")?
        .to_string();
    let has_image = template.get("image").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).is_some();
    let has_compose = template.get("compose").and_then(|v| v.as_str()).filter(|s| !s.is_empty()).is_some();
    if !has_image && !has_compose {
        return Err("template needs an 'image' or a 'compose' string".into());
    }
    let p = user_templates_path().ok_or("no home dir")?;
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let mut list = load_user_templates();
    list.retain(|t| t.get("id").and_then(|v| v.as_str()) != Some(id.as_str()));
    list.push(template);
    std::fs::write(&p, serde_json::to_string_pretty(&list).unwrap_or_default()).map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
pub fn docker_add_template(template: Value) -> Result<(), String> {
    add_template_impl(template)
}

/// Launch a template by id (blocking). A `compose` template (multi-container) is
/// written to `~/.even/stacks/<id>/docker-compose.yml` and brought up with
/// `docker compose up`; otherwise it's a single container tagged
/// `even.template=<id>`. Returns the container id / compose output.
pub(crate) fn launch_template_impl(id: &str, name: Option<String>) -> Result<String, String> {
    let t = all_templates()
        .into_iter()
        .find(|t| t.get("id").and_then(|v| v.as_str()) == Some(id))
        .ok_or("unknown template")?;
    let kind = t.get("kind").and_then(|v| v.as_str()).unwrap_or_default().to_string();
    // Multi-container template: write its compose + `compose up`.
    let result = if let Some(yaml) = t.get("compose").and_then(|v| v.as_str()).filter(|s| !s.is_empty()) {
        let home = crate::home_os().ok_or("no home dir")?;
        let dir = std::path::PathBuf::from(home).join(format!(".even/stacks/{id}"));
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let path = dir.join("docker-compose.yml");
        std::fs::write(&path, yaml).map_err(|e| e.to_string())?;
        let path_str = path.to_string_lossy().to_string();
        let project = format!("even-{id}");
        run_docker(&["compose", "-p", &project, "-f", &path_str, "up", "-d"])
    } else {
        // Single-container template.
        let spec = RunSpec {
            image: t.get("image").and_then(|v| v.as_str()).unwrap_or_default().to_string(),
            name: Some(name.unwrap_or_else(|| format!("even-{id}"))),
            ports: str_vec(&t, "ports"),
            env: str_vec(&t, "env"),
            volumes: str_vec(&t, "volumes"),
            restart: Some("unless-stopped".into()),
            labels: vec![format!("even.template={id}")],
            cmd: str_vec(&t, "cmd"),
        };
        run_spec(spec)
    };
    if result.is_ok() {
        crate::telemetry::track("stacks.service_launched", json!({ "template": id, "kind": kind }));
    }
    result
}

/// Launch a template off the main thread (the pull can take minutes).
#[tauri::command]
pub async fn docker_launch_template(id: String, name: Option<String>) -> Result<String, String> {
    tauri::async_runtime::spawn_blocking(move || launch_template_impl(&id, name))
        .await
        .map_err(|e| e.to_string())?
}
