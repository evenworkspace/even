//! Even Agent MCP launch IPC (S2c-3b-3 secrets transport) — wire protocol + dispatch.
//!
//! Codex design: docs/even-control-plane/_codex-s2c3b3-socket.md. The wrapper
//! (`~/.even/bin/even-mcp-launch`) connects to an app-owned local socket and asks
//! Even for the materialized secret env of one (install, component). Even verifies
//! the peer (same uid + exe path + sha256 of the official wrapper) BEFORE answering.
//!
//! THREAT BOUNDARY (document, do not over-claim): this protects secrets from OTHER
//! users and from non-wrapper local clients. It does NOT defend against the same
//! logged-in user / same-user malware (ptrace, env inspection, connect-then-exec
//! races, replacing the wrapper under a user-writable home). Env-delivered secrets
//! are inherently visible to the same user.
//!
//! This module is the transport- and peer-verification-AGNOSTIC core: the wire
//! protocol (length-prefixed JSON, strict size limits) and request dispatch, fully
//! unit-testable with an in-memory stream. The platform socket server + peer
//! credential checks + exe attestation land in the next sub-slice (transport-B).
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

pub const PROTOCOL_VERSION: u32 = 1;
/// Max request frame (Codex: 4 KiB) and response frame (128 KiB).
pub const MAX_REQUEST: usize = 4096;
pub const MAX_RESPONSE: usize = 128 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct LaunchEnvRequest {
    pub v: u32,
    pub install_id: String,
    pub component_id: String,
    /// Audit-correlation id only (no security role).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub request_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct LaunchEnvResponse {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub env: Option<BTreeMap<String, String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

impl LaunchEnvResponse {
    pub fn ok(env: BTreeMap<String, String>) -> Self {
        Self { ok: true, env: Some(env), code: None, message: None }
    }
    pub fn err(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self { ok: false, env: None, code: Some(code.into()), message: Some(message.into()) }
    }
    /// Client-side: collapse to the env map or a human error.
    pub fn into_result(self) -> Result<BTreeMap<String, String>, String> {
        if self.ok {
            Ok(self.env.unwrap_or_default())
        } else {
            Err(format!(
                "{}: {}",
                self.code.unwrap_or_else(|| "error".into()),
                self.message.unwrap_or_default()
            ))
        }
    }
}

/// Read a u32-LE length-prefixed JSON frame, rejecting empty/oversized frames.
pub fn read_json_frame<T: for<'de> Deserialize<'de>, R: Read>(r: &mut R, max: usize) -> std::io::Result<T> {
    let mut len_buf = [0u8; 4];
    r.read_exact(&mut len_buf)?;
    let len = u32::from_le_bytes(len_buf) as usize;
    if len == 0 || len > max {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("frame length {len} out of bounds (max {max})"),
        ));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf)?;
    serde_json::from_slice(&buf).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

/// Write a u32-LE length-prefixed JSON frame, rejecting oversized payloads.
pub fn write_json_frame<T: Serialize, W: Write>(w: &mut W, max: usize, value: &T) -> std::io::Result<()> {
    let bytes = serde_json::to_vec(value).map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    if bytes.len() > max {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("frame {} exceeds max {max}", bytes.len()),
        ));
    }
    w.write_all(&(bytes.len() as u32).to_le_bytes())?;
    w.write_all(&bytes)?;
    w.flush()
}

/// Handle one request on an ALREADY peer-verified stream: read the request, run the
/// resolver, write the response. The resolver does the disk lookup + broker
/// materialization; on failure it returns (code, message) — never a secret value.
/// Transport- and peer-verification-agnostic so it is unit-testable end to end.
pub fn handle_stream<S: Read + Write>(
    stream: &mut S,
    resolve: impl FnOnce(&str, &str) -> Result<BTreeMap<String, String>, (String, String)>,
) -> std::io::Result<()> {
    let req: LaunchEnvRequest = match read_json_frame(stream, MAX_REQUEST) {
        Ok(r) => r,
        Err(e) => {
            let _ = write_json_frame(stream, MAX_RESPONSE, &LaunchEnvResponse::err("bad_request", e.to_string()));
            return Err(e);
        }
    };
    if req.v != PROTOCOL_VERSION {
        return write_json_frame(
            stream,
            MAX_RESPONSE,
            &LaunchEnvResponse::err("bad_version", "unsupported protocol version"),
        );
    }
    let resp = match resolve(&req.install_id, &req.component_id) {
        Ok(env) => LaunchEnvResponse::ok(env),
        Err((code, message)) => LaunchEnvResponse::err(code, message),
    };
    write_json_frame(stream, MAX_RESPONSE, &resp)
}

// ---------------- socket location + helpers ----------------

/// `~/.even/run/mcp-launch.sock` (unix) — the app-owned launch socket.
pub fn socket_path() -> Result<PathBuf, String> {
    let home = crate::home_var().map_err(|e| format!("HOME: {e}"))?;
    Ok(PathBuf::from(home).join(".even").join("run").join("mcp-launch.sock"))
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    Ok(crate::even_agents::canonical::sha256_hex(&bytes))
}

fn now_unix() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// The resolver the server runs once a peer is verified: load the install record +
/// its LaunchSpec for (install_id, component_id), then materialize the secret env
/// via the S3 broker (purpose=mcp_launch). Returns (code, message) on failure —
/// never a secret value.
fn resolve_launch_env_for(
    install_id: &str,
    component_id: &str,
) -> Result<BTreeMap<String, String>, (String, String)> {
    use crate::even_agents::{installer, launcher, secrets};
    let records = installer::list_install_records().map_err(|e| ("internal".to_string(), e))?;
    let rec = records
        .into_iter()
        .find(|r| {
            r.install_id == install_id
                && !matches!(
                    r.state,
                    installer::InstallState::Removed | installer::InstallState::Superseded
                )
        })
        .ok_or_else(|| ("not_found".to_string(), "no such active install".to_string()))?;
    let launch_dir = installer::root()
        .map_err(|e| ("internal".to_string(), e))?
        .join("runs")
        .join(install_id)
        .join("launch");
    let spec = launcher::read_launch_spec(&launch_dir, component_id)
        .map_err(|e| ("not_found".to_string(), e))?;
    launcher::resolve_launch_secret_env(
        secrets::broker(),
        &spec,
        "agent",
        &rec.package_id,
        install_id,
        now_unix(),
    )
    .map_err(|e| ("resolve_failed".to_string(), e))
}

/// Start the launch-socket server on a background thread (best-effort; logs on
/// failure). Called from app setup(). On non-unix it is a no-op for now (Windows
/// named pipe is a follow-up); secret-bearing MCPs simply fail closed there.
pub fn start_server() {
    #[cfg(unix)]
    {
        let sock = match socket_path() {
            Ok(p) => p,
            Err(e) => {
                eprintln!("mcp-launch socket path: {e}");
                return;
            }
        };
        let wrapper = match crate::even_agents::launcher::wrapper_path() {
            Ok(p) => p,
            Err(e) => {
                eprintln!("mcp-launch wrapper path: {e}");
                return;
            }
        };
        let expected_hash = match std::env::current_exe().ok().and_then(|p| sha256_file(&p).ok()) {
            Some(h) => h,
            None => {
                eprintln!("mcp-launch: cannot hash current_exe; not starting socket");
                return;
            }
        };
        std::thread::Builder::new()
            .name("even-mcp-launch-ipc".into())
            .spawn(move || {
                if let Err(e) = platform::run_server(&sock, wrapper, expected_hash) {
                    eprintln!("mcp-launch IPC stopped: {e}");
                }
            })
            .ok();
    }
    #[cfg(all(windows, feature = "win_launch_pipe"))]
    {
        let wrapper = match crate::even_agents::launcher::wrapper_path() {
            Ok(p) => p,
            Err(e) => {
                eprintln!("mcp-launch wrapper path: {e}");
                return;
            }
        };
        let expected_hash = match std::env::current_exe().ok().and_then(|p| sha256_file(&p).ok()) {
            Some(h) => h,
            None => {
                eprintln!("mcp-launch: cannot hash current_exe; not starting pipe");
                return;
            }
        };
        let name = match pipe_name() {
            Ok(n) => n,
            Err(e) => {
                eprintln!("mcp-launch pipe name: {e}");
                return;
            }
        };
        std::thread::Builder::new()
            .name("even-mcp-launch-ipc".into())
            .spawn(move || {
                if let Err(e) = platform_windows::run_server(&name, wrapper, expected_hash) {
                    eprintln!("mcp-launch IPC stopped: {e}");
                }
            })
            .ok();
    }
    #[cfg(not(any(unix, all(windows, feature = "win_launch_pipe"))))]
    {
        // Fail-closed: secret-bearing MCP launch simply does not start here. On Windows,
        // enable the `win_launch_pipe` feature (and build on Windows) for the named-pipe transport.
        eprintln!("mcp-launch IPC: brokered-secret launch not enabled on this platform (fail-closed)");
    }
}

/// Client (the wrapper): fetch the materialized env for one (install, component).
#[cfg(unix)]
pub fn client_request_env(install_id: &str, component_id: &str) -> Result<BTreeMap<String, String>, String> {
    let sock = socket_path()?;
    client_request_env_at(&sock, install_id, component_id)
}

#[cfg(unix)]
fn client_request_env_at(
    sock: &Path,
    install_id: &str,
    component_id: &str,
) -> Result<BTreeMap<String, String>, String> {
    use std::os::unix::net::UnixStream;
    let mut stream = UnixStream::connect(sock).map_err(|e| format!("connect {}: {e}", sock.display()))?;
    // The server attests the caller by SHA-256'ing its executable before it
    // replies, so the read must outlast that hash. In production the wrapper is
    // tiny (instant); the timeout is only a ceiling against a hung server. Kept
    // generous so a large caller binary on a loaded machine (e.g. CI, where the
    // "caller" is the whole test binary) can't spuriously time out mid-request.
    stream.set_read_timeout(Some(Duration::from_secs(60))).ok();
    stream.set_write_timeout(Some(Duration::from_secs(5))).ok();
    write_json_frame(
        &mut stream,
        MAX_REQUEST,
        &LaunchEnvRequest {
            v: PROTOCOL_VERSION,
            install_id: install_id.to_string(),
            component_id: component_id.to_string(),
            request_id: None,
        },
    )
    .map_err(|e| e.to_string())?;
    let resp: LaunchEnvResponse = read_json_frame(&mut stream, MAX_RESPONSE).map_err(|e| e.to_string())?;
    resp.into_result()
}

#[cfg(all(windows, feature = "win_launch_pipe"))]
pub fn client_request_env(install_id: &str, component_id: &str) -> Result<BTreeMap<String, String>, String> {
    let name = pipe_name()?;
    platform_windows::client_request_env_at(&name, install_id, component_id)
}

#[cfg(not(any(unix, all(windows, feature = "win_launch_pipe"))))]
pub fn client_request_env(_install_id: &str, _component_id: &str) -> Result<BTreeMap<String, String>, String> {
    Err("brokered-secret MCP launch is not enabled on this platform".into())
}

/// Per-user Windows pipe name (GAP-4). Per-user isolation via the sanitized USERNAME.
#[cfg(all(windows, feature = "win_launch_pipe"))]
fn pipe_name() -> Result<String, String> {
    let user = std::env::var("USERNAME").unwrap_or_else(|_| "user".into());
    let user: String = user.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    let user = if user.is_empty() { "user".to_string() } else { user };
    Ok(format!(r"\\.\pipe\even-mcp-launch-{user}"))
}

// ---------------- unix platform: UDS server + peer-cred + exe attestation ----------------

#[cfg(unix)]
mod platform {
    use super::*;
    use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
    use std::os::unix::io::AsRawFd;
    use std::os::unix::net::{UnixListener, UnixStream};

    pub fn run_server(sock_path: &Path, expected_wrapper: PathBuf, expected_hash: String) -> std::io::Result<()> {
        if let Some(dir) = sock_path.parent() {
            std::fs::create_dir_all(dir)?;
            let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
        }
        remove_stale_socket(sock_path);
        let listener = UnixListener::bind(sock_path)?;
        let _ = std::fs::set_permissions(sock_path, std::fs::Permissions::from_mode(0o600));
        for conn in listener.incoming() {
            let mut stream = match conn {
                Ok(s) => s,
                Err(_) => continue,
            };
            // One bad client must never kill the server.
            let _ = handle_one(&mut stream, &expected_wrapper, &expected_hash);
        }
        Ok(())
    }

    /// Only unlink a stale socket if it really is a socket owned by us.
    fn remove_stale_socket(p: &Path) {
        if let Ok(md) = std::fs::symlink_metadata(p) {
            if md.file_type().is_socket() && md.uid() == unsafe { libc::geteuid() } {
                let _ = std::fs::remove_file(p);
            }
        }
    }

    fn reject(stream: &mut UnixStream, code: &str, msg: &str) -> std::io::Result<()> {
        write_json_frame(stream, MAX_RESPONSE, &LaunchEnvResponse::err(code, msg))
    }

    fn handle_one(stream: &mut UnixStream, expected_wrapper: &Path, expected_hash: &str) -> std::io::Result<()> {
        stream.set_read_timeout(Some(Duration::from_secs(2)))?;
        stream.set_write_timeout(Some(Duration::from_secs(2)))?;

        let fd = stream.as_raw_fd();
        let (uid, pid) = match peer_uid_pid(fd) {
            Ok(v) => v,
            Err(e) => return reject(stream, "peer", &e),
        };
        if uid != unsafe { libc::geteuid() } {
            return reject(stream, "peer_uid", "peer uid does not match this user");
        }
        // Attestation: the caller must be the official even-mcp-launch wrapper.
        let exe = match peer_exe(pid) {
            Ok(p) => p,
            Err(e) => return reject(stream, "attestation", &e),
        };
        let exe_canon = std::fs::canonicalize(&exe).unwrap_or(exe);
        let want_canon =
            std::fs::canonicalize(expected_wrapper).unwrap_or_else(|_| expected_wrapper.to_path_buf());
        if exe_canon != want_canon {
            return reject(stream, "attestation", "caller is not the even-mcp-launch wrapper");
        }
        match sha256_file(&exe_canon) {
            Ok(h) if h == expected_hash => {}
            Ok(_) => return reject(stream, "attestation", "wrapper binary hash mismatch"),
            Err(e) => return reject(stream, "attestation", &e),
        }

        // Peer verified — dispatch (resolver materializes via the broker; audited inside).
        handle_stream(stream, resolve_launch_env_for)
    }

    #[cfg(target_os = "linux")]
    fn peer_uid_pid(fd: i32) -> Result<(u32, i32), String> {
        let mut cred: libc::ucred = unsafe { std::mem::zeroed() };
        let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        let rc = unsafe {
            libc::getsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                &mut cred as *mut _ as *mut libc::c_void,
                &mut len,
            )
        };
        if rc != 0 {
            return Err("SO_PEERCRED failed".into());
        }
        Ok((cred.uid, cred.pid))
    }

    #[cfg(target_os = "macos")]
    fn peer_uid_pid(fd: i32) -> Result<(u32, i32), String> {
        // SOL_LOCAL / LOCAL_PEERPID are not always exposed by libc; use the stable values.
        const SOL_LOCAL: libc::c_int = 0;
        const LOCAL_PEERPID: libc::c_int = 0x002;
        let mut uid: libc::uid_t = 0;
        let mut gid: libc::gid_t = 0;
        if unsafe { libc::getpeereid(fd, &mut uid, &mut gid) } != 0 {
            return Err("getpeereid failed".into());
        }
        let mut pid: libc::pid_t = 0;
        let mut len = std::mem::size_of::<libc::pid_t>() as libc::socklen_t;
        if unsafe {
            libc::getsockopt(fd, SOL_LOCAL, LOCAL_PEERPID, &mut pid as *mut _ as *mut libc::c_void, &mut len)
        } != 0
        {
            return Err("LOCAL_PEERPID failed".into());
        }
        Ok((uid as u32, pid))
    }

    #[cfg(target_os = "linux")]
    fn peer_exe(pid: i32) -> Result<PathBuf, String> {
        std::fs::read_link(format!("/proc/{pid}/exe")).map_err(|e| format!("read /proc/{pid}/exe: {e}"))
    }

    #[cfg(target_os = "macos")]
    fn peer_exe(pid: i32) -> Result<PathBuf, String> {
        let mut buf = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
        let n = unsafe {
            libc::proc_pidpath(pid, buf.as_mut_ptr() as *mut libc::c_void, buf.len() as u32)
        };
        if n <= 0 {
            return Err("proc_pidpath failed".into());
        }
        buf.truncate(n as usize);
        Ok(PathBuf::from(String::from_utf8_lossy(&buf).into_owned()))
    }

    // Other unix (e.g. BSD): no peer-exe resolution yet -> fail closed.
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    fn peer_uid_pid(_fd: i32) -> Result<(u32, i32), String> {
        Err("peer credentials unsupported on this OS".into())
    }
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    fn peer_exe(_pid: i32) -> Result<PathBuf, String> {
        Err("peer exe resolution unsupported on this OS".into())
    }
}

// ---------------- windows platform: named pipe + peer-pid + exe attestation (GAP-4) ----------------
//
// COMPILE-VERIFIED-ON-WINDOWS-ONLY. This module compiles only on Windows with the
// `win_launch_pipe` feature; it could NOT be built on the macOS dev host where it was written.
// It mirrors the unix UDS server: per-user named pipe, verify the peer process (id ->
// full image path + sha256 == the official even-mcp-launch wrapper) BEFORE answering, then run
// the shared transport-agnostic `handle_stream`. A Windows build is required to verify it.
#[cfg(all(windows, feature = "win_launch_pipe"))]
mod platform_windows {
    use super::*;
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, INVALID_HANDLE_VALUE};
    // PIPE_ACCESS_DUPLEX is a FILE_FLAGS_AND_ATTRIBUTES constant, so windows-sys
    // puts it under Storage::FileSystem, not System::Pipes.
    use windows_sys::Win32::Storage::FileSystem::{
        CreateFileW, ReadFile, WriteFile, OPEN_EXISTING, PIPE_ACCESS_DUPLEX,
    };
    use windows_sys::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId,
        PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
    };
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;

    fn to_wide(s: &str) -> Vec<u16> {
        std::ffi::OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
    }

    /// A Read+Write wrapper over a pipe HANDLE so `handle_stream` works unchanged.
    struct PipeStream {
        handle: HANDLE,
    }
    impl Read for PipeStream {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            let mut read: u32 = 0;
            let ok = unsafe {
                ReadFile(self.handle, buf.as_mut_ptr(), buf.len() as u32, &mut read, std::ptr::null_mut())
            };
            if ok == 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(read as usize)
        }
    }
    impl Write for PipeStream {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            let mut wrote: u32 = 0;
            let ok = unsafe {
                WriteFile(self.handle, buf.as_ptr(), buf.len() as u32, &mut wrote, std::ptr::null_mut())
            };
            if ok == 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(wrote as usize)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    impl Drop for PipeStream {
        fn drop(&mut self) {
            unsafe { CloseHandle(self.handle) };
        }
    }

    pub fn run_server(name: &str, expected_wrapper: PathBuf, expected_hash: String) -> std::io::Result<()> {
        let wname = to_wide(name);
        loop {
            // One pipe instance per connection (standard CreateNamedPipe accept loop).
            let handle = unsafe {
                CreateNamedPipeW(
                    wname.as_ptr(),
                    PIPE_ACCESS_DUPLEX,
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                    255, // max instances
                    (MAX_RESPONSE as u32).max(4096),
                    (MAX_REQUEST as u32).max(4096),
                    2000, // default timeout ms
                    std::ptr::null(),
                )
            };
            if handle == INVALID_HANDLE_VALUE {
                return Err(std::io::Error::last_os_error());
            }
            // Block until a client connects.
            let connected = unsafe { ConnectNamedPipe(handle, std::ptr::null_mut()) };
            // ERROR_PIPE_CONNECTED (535) means the client connected between create + connect.
            if connected == 0 && unsafe { GetLastError() } != 535 {
                unsafe { CloseHandle(handle) };
                continue;
            }
            // One bad client must never kill the server.
            let _ = handle_one(handle, &expected_wrapper, &expected_hash);
            unsafe {
                DisconnectNamedPipe(handle);
                CloseHandle(handle);
            }
        }
    }

    fn reject(stream: &mut PipeStream, code: &str, msg: &str) -> std::io::Result<()> {
        write_json_frame(stream, MAX_RESPONSE, &LaunchEnvResponse::err(code, msg))
    }

    fn handle_one(handle: HANDLE, expected_wrapper: &Path, expected_hash: &str) -> std::io::Result<()> {
        // Peer attestation BEFORE constructing the stream wrapper (which owns + closes the handle).
        let mut pid: u32 = 0;
        if unsafe { GetNamedPipeClientProcessId(handle, &mut pid) } == 0 {
            let mut s = PipeStream { handle };
            let r = reject(&mut s, "peer", "cannot get client process id");
            std::mem::forget(s); // the caller closes the handle
            return r;
        }
        let exe = match peer_exe(pid) {
            Ok(p) => p,
            Err(e) => {
                let mut s = PipeStream { handle };
                let r = reject(&mut s, "attestation", &e);
                std::mem::forget(s);
                return r;
            }
        };
        let exe_canon = std::fs::canonicalize(&exe).unwrap_or(exe);
        let want_canon =
            std::fs::canonicalize(expected_wrapper).unwrap_or_else(|_| expected_wrapper.to_path_buf());
        let attest_ok = exe_canon == want_canon
            && matches!(sha256_file(&exe_canon), Ok(h) if h == expected_hash);

        let mut stream = PipeStream { handle };
        let result = if attest_ok {
            handle_stream(&mut stream, resolve_launch_env_for)
        } else {
            reject(&mut stream, "attestation", "caller is not the even-mcp-launch wrapper")
        };
        std::mem::forget(stream); // run_server owns the handle and closes it
        result
    }

    fn peer_exe(pid: u32) -> Result<PathBuf, String> {
        let proc = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if proc == 0 || proc == INVALID_HANDLE_VALUE {
            return Err("OpenProcess failed".into());
        }
        let mut buf = vec![0u16; 32768];
        let mut size = buf.len() as u32;
        let ok = unsafe { QueryFullProcessImageNameW(proc, 0, buf.as_mut_ptr(), &mut size) };
        unsafe { CloseHandle(proc) };
        if ok == 0 {
            return Err("QueryFullProcessImageNameW failed".into());
        }
        buf.truncate(size as usize);
        Ok(PathBuf::from(String::from_utf16_lossy(&buf)))
    }

    pub fn client_request_env_at(
        name: &str,
        install_id: &str,
        component_id: &str,
    ) -> Result<BTreeMap<String, String>, String> {
        let wname = to_wide(name);
        let handle = unsafe {
            CreateFileW(
                wname.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                0,
                std::ptr::null(),
                OPEN_EXISTING,
                0, // dwFlagsAndAttributes (windows-sys uses raw u32, not a newtype)
                0 as HANDLE,
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(format!("connect {name}: {}", std::io::Error::last_os_error()));
        }
        let mut stream = PipeStream { handle };
        write_json_frame(
            &mut stream,
            MAX_REQUEST,
            &LaunchEnvRequest {
                v: PROTOCOL_VERSION,
                install_id: install_id.to_string(),
                component_id: component_id.to_string(),
                request_id: None,
            },
        )
        .map_err(|e| e.to_string())?;
        let resp: LaunchEnvResponse = read_json_frame(&mut stream, MAX_RESPONSE).map_err(|e| e.to_string())?;
        resp.into_result()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    /// In-memory duplex: reads requests from `input`, captures responses in `output`.
    struct TestStream {
        input: Cursor<Vec<u8>>,
        output: Vec<u8>,
    }
    impl Read for TestStream {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            self.input.read(buf)
        }
    }
    impl Write for TestStream {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.output.write(buf)
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn framed_request(req: &LaunchEnvRequest) -> Vec<u8> {
        let mut buf = Vec::new();
        write_json_frame(&mut buf, MAX_REQUEST, req).unwrap();
        buf
    }

    #[test]
    fn frame_roundtrips() {
        let req = LaunchEnvRequest {
            v: 1,
            install_id: "i".into(),
            component_id: "c".into(),
            request_id: Some("r1".into()),
        };
        let mut buf = Vec::new();
        write_json_frame(&mut buf, MAX_REQUEST, &req).unwrap();
        let mut cur = Cursor::new(buf);
        let back: LaunchEnvRequest = read_json_frame(&mut cur, MAX_REQUEST).unwrap();
        assert_eq!(back, req);
    }

    #[test]
    fn read_frame_rejects_oversize() {
        // A 5-byte payload but a max of 4 → rejected.
        let mut buf = Vec::new();
        buf.extend_from_slice(&5u32.to_le_bytes());
        buf.extend_from_slice(b"hello");
        let mut cur = Cursor::new(buf);
        let r: std::io::Result<LaunchEnvRequest> = read_json_frame(&mut cur, 4);
        assert!(r.is_err());
    }

    #[test]
    fn write_frame_rejects_oversize() {
        let mut out = Vec::new();
        let big = LaunchEnvResponse::ok(BTreeMap::from([("K".into(), "x".repeat(100))]));
        assert!(write_json_frame(&mut out, 16, &big).is_err());
    }

    #[test]
    fn handle_stream_ok_returns_env() {
        let req = LaunchEnvRequest { v: 1, install_id: "i".into(), component_id: "c".into(), request_id: None };
        let mut s = TestStream { input: Cursor::new(framed_request(&req)), output: Vec::new() };
        handle_stream(&mut s, |i, c| {
            assert_eq!((i, c), ("i", "c"));
            Ok(BTreeMap::from([("GITHUB_TOKEN".to_string(), "ghp_x".to_string())]))
        })
        .unwrap();
        let resp: LaunchEnvResponse = read_json_frame(&mut Cursor::new(s.output), MAX_RESPONSE).unwrap();
        assert!(resp.ok);
        assert_eq!(resp.env.unwrap().get("GITHUB_TOKEN").unwrap(), "ghp_x");
    }

    #[test]
    fn handle_stream_err_returns_code() {
        let req = LaunchEnvRequest { v: 1, install_id: "i".into(), component_id: "c".into(), request_id: None };
        let mut s = TestStream { input: Cursor::new(framed_request(&req)), output: Vec::new() };
        handle_stream(&mut s, |_, _| Err(("denied".into(), "policy".into()))).unwrap();
        let resp: LaunchEnvResponse = read_json_frame(&mut Cursor::new(s.output), MAX_RESPONSE).unwrap();
        assert!(!resp.ok);
        assert_eq!(resp.code.as_deref(), Some("denied"));
        assert!(resp.env.is_none());
    }

    #[test]
    fn handle_stream_rejects_bad_version() {
        let req = LaunchEnvRequest { v: 2, install_id: "i".into(), component_id: "c".into(), request_id: None };
        let mut s = TestStream { input: Cursor::new(framed_request(&req)), output: Vec::new() };
        handle_stream(&mut s, |_, _| panic!("resolver must not run on bad version")).unwrap();
        let resp: LaunchEnvResponse = read_json_frame(&mut Cursor::new(s.output), MAX_RESPONSE).unwrap();
        assert_eq!(resp.code.as_deref(), Some("bad_version"));
    }

    #[test]
    fn response_into_result() {
        assert!(LaunchEnvResponse::ok(BTreeMap::new()).into_result().is_ok());
        assert!(LaunchEnvResponse::err("x", "y").into_result().is_err());
    }

    // Integration: exercises the real UDS server + peer-cred + exe attestation on
    // this host (temp socket; never touches ~/.even or real secrets).
    #[cfg(unix)]
    fn wait_for(path: &std::path::Path) {
        for _ in 0..100 {
            if path.exists() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    #[cfg(unix)]
    #[test]
    fn server_rejects_non_wrapper_peer() {
        let sock = std::env::temp_dir().join(format!("even-mcp-rej-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&sock);
        let s = sock.clone();
        // Expected wrapper is a path that is NOT this test binary -> attestation fails.
        let bogus = std::env::temp_dir().join("definitely-not-even-mcp-launch");
        std::thread::spawn(move || {
            let _ = super::platform::run_server(&s, bogus, "sha256:00".into());
        });
        wait_for(&sock);
        let r = super::client_request_env_at(&sock, "i", "c");
        assert!(r.is_err(), "non-wrapper peer must be rejected");
        let _ = std::fs::remove_file(&sock);
    }

    #[cfg(unix)]
    #[test]
    fn server_accepts_wrapper_then_resolver_errors() {
        // Make THIS test binary the "expected wrapper" so peer uid + exe path + hash
        // attestation all pass; the resolver then fails not_found (no such install),
        // proving the verified path reaches dispatch without touching real secrets.
        let me = std::env::current_exe().unwrap();
        let hash = super::sha256_file(&me).unwrap();
        let sock = std::env::temp_dir().join(format!("even-mcp-acc-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&sock);
        let s = sock.clone();
        std::thread::spawn(move || {
            let _ = super::platform::run_server(&s, me, hash);
        });
        wait_for(&sock);
        let err = super::client_request_env_at(&sock, "nonexistent-install-xyz", "c").unwrap_err();
        assert!(err.contains("not_found"), "expected not_found from resolver, got: {err}");
        let _ = std::fs::remove_file(&sock);
    }
}
