//! Daemon lifecycle & service lease management for **Ultimate Router**.
//!
//! Persists the active gateway process lease at `~/.ultimate-router/service.json`
//! (overridable via `ULTIMATE_ROUTER_HOME`) with strict `0600` permissions on Unix,
//! manages background spawning, `/health` readiness polling, graceful shutdown,
//! and live `/api/v1/status` telemetry inspection.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use ur_core::{DEFAULT_HOST, DEFAULT_PORT, data_dir, db_path};
use ur_gateway::{GatewayState, start_server};
use ur_providers::ProviderRegistry;
use ur_storage::Storage;

/// Maximum time to wait for a newly spawned background daemon to answer `GET /health`.
const DAEMON_READY_TIMEOUT: Duration = Duration::from_secs(5);

/// Poll interval while waiting for daemon startup or shutdown.
const POLL_INTERVAL: Duration = Duration::from_millis(100);

/// Maximum time to wait for a graceful `SIGTERM` shutdown before escalating.
const DAEMON_STOP_TIMEOUT: Duration = Duration::from_secs(5);

/// Metadata persisted in `~/.ultimate-router/service.json` while a gateway instance runs.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ServiceLease {
    pub pid: u32,
    pub host: String,
    pub port: u16,
    pub started_at: DateTime<Utc>,
    pub version: String,
    pub db_path: PathBuf,
}

impl ServiceLease {
    /// Connectable local HTTP root URL for this service lease (e.g. `http://127.0.0.1:3456`).
    pub fn base_url(&self) -> String {
        base_url_for(&self.host, self.port)
    }
}

/// Summary returned by [`daemon_status_report`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DaemonStatusReport {
    pub running: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    pub host: String,
    pub port: u16,
    pub url: String,
    pub web_console_url: String,
    pub mcp_url: String,
    pub version: String,
    pub uptime_secs: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub started_at: Option<DateTime<Utc>>,
    pub db_path: PathBuf,
    pub service_lease_path: PathBuf,
    pub log_path: PathBuf,
    pub catalog_providers: usize,
    pub configured_providers: usize,
    pub healthy_providers: usize,
    pub active_combos: usize,
    pub active_rules: usize,
    pub active_requests: u64,
    pub total_requests: u64,
    pub total_tokens: u64,
    pub total_cost_usd: f64,
    pub circuit_breakers: Vec<Value>,
}

/// Path to `~/.ultimate-router/service.json`.
pub fn service_lease_path() -> PathBuf {
    data_dir().join("service.json")
}

/// Path to `~/.ultimate-router/gateway.log`.
pub fn gateway_log_path() -> PathBuf {
    data_dir().join("gateway.log")
}

/// Build a client-connectable HTTP URL from a bind host and port.
pub fn base_url_for(host: &str, port: u16) -> String {
    let trimmed = host.trim();
    let connect_host = if trimmed.is_empty() || trimmed == "0.0.0.0" || trimmed == "::" {
        "127.0.0.1"
    } else if trimmed.contains(':') && !trimmed.starts_with('[') {
        // Bracket bare IPv6 literals
        return format!("http://[{trimmed}]:{port}");
    } else {
        trimmed
    };
    format!("http://{connect_host}:{port}")
}

/// Read `~/.ultimate-router/service.json` if it exists.
pub fn read_service_lease() -> Result<Option<ServiceLease>> {
    read_service_lease_from(&service_lease_path())
}

/// Read a [`ServiceLease`] from an explicit path (test-friendly).
pub fn read_service_lease_from(path: &Path) -> Result<Option<ServiceLease>> {
    if !path.exists() {
        return Ok(None);
    }
    let raw = fs::read_to_string(path)
        .with_context(|| format!("failed to read service lease '{}'", path.display()))?;
    match serde_json::from_str::<ServiceLease>(&raw) {
        Ok(lease) => Ok(Some(lease)),
        Err(err) => {
            tracing::warn!(path = %path.display(), error = %err, "ignoring corrupted service.json");
            Ok(None)
        }
    }
}

/// Atomically persist a [`ServiceLease`] to `~/.ultimate-router/service.json` with `0600` permissions on Unix.
pub fn write_service_lease(lease: &ServiceLease) -> Result<()> {
    write_service_lease_to(&service_lease_path(), lease)
}

/// Atomically persist a [`ServiceLease`] to an explicit path with `0600` permissions on Unix.
pub fn write_service_lease_to(path: &Path, lease: &ServiceLease) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent).with_context(|| {
            format!(
                "failed to create service lease directory '{}'",
                parent.display()
            )
        })?;
    }

    let json = serde_json::to_string_pretty(lease).context("failed to serialize ServiceLease")?;
    let tmp_path = path.with_extension(format!("json.tmp.{}", std::process::id()));

    let mut opts = OpenOptions::new();
    opts.create(true).write(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }

    {
        let mut file = opts.open(&tmp_path).with_context(|| {
            format!(
                "failed to open temporary service lease '{}'",
                tmp_path.display()
            )
        })?;
        file.write_all(json.as_bytes())
            .and_then(|_| file.write_all(b"\n"))
            .and_then(|_| file.sync_all())
            .with_context(|| {
                format!(
                    "failed to write temporary service lease '{}'",
                    tmp_path.display()
                )
            })?;
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600)).with_context(|| {
            format!(
                "failed to enforce 0600 permissions on '{}'",
                tmp_path.display()
            )
        })?;
    }

    fs::rename(&tmp_path, path).with_context(|| {
        format!(
            "failed to move service lease '{}' -> '{}'",
            tmp_path.display(),
            path.display()
        )
    })?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }

    Ok(())
}

/// Remove `~/.ultimate-router/service.json` unconditionally if it exists.
pub fn remove_service_lease() {
    let path = service_lease_path();
    if path.exists() {
        let _ = fs::remove_file(path);
    }
}

/// Remove `~/.ultimate-router/service.json` only if it currently belongs to `expected_pid`.
pub fn remove_service_lease_if_pid(expected_pid: u32) {
    let path = service_lease_path();
    if let Ok(Some(lease)) = read_service_lease_from(&path)
        && lease.pid == expected_pid
    {
        let _ = fs::remove_file(path);
    }
}

/// Check whether an OS process with `pid` is currently alive.
pub fn is_process_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }

    #[cfg(unix)]
    {
        Command::new("kill")
            .args(["-0", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }

    #[cfg(windows)]
    {
        Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH"])
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .map(|out| {
                let text = String::from_utf8_lossy(&out.stdout);
                text.contains(&pid.to_string())
            })
            .unwrap_or(false)
    }

    #[cfg(not(any(unix, windows)))]
    {
        false
    }
}

/// Send a graceful termination signal (`SIGTERM` on Unix) to `pid`.
fn signal_terminate(pid: u32) -> bool {
    #[cfg(unix)]
    {
        Command::new("kill")
            .args(["-TERM", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }

    #[cfg(windows)]
    {
        Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }

    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
        false
    }
}

/// Send a forceful termination signal (`SIGKILL` on Unix) to `pid`.
fn signal_kill(pid: u32) -> bool {
    #[cfg(unix)]
    {
        Command::new("kill")
            .args(["-KILL", &pid.to_string()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }

    #[cfg(windows)]
    {
        Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }

    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
        false
    }
}

/// Build a lightweight HTTP client with short connection timeout for local daemon probes.
pub fn local_http_client(timeout: Duration) -> reqwest::Client {
    reqwest::Client::builder()
        .connect_timeout(timeout)
        .timeout(timeout)
        .no_proxy()
        .build()
        .unwrap_or_else(|_| reqwest::Client::new())
}

/// Probe `GET <base_url>/health`, returning the parsed JSON body on HTTP 200.
pub async fn probe_health(client: &reqwest::Client, base_url: &str) -> Option<Value> {
    let url = format!("{}/health", base_url.trim_end_matches('/'));
    let resp = client.get(&url).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    resp.json::<Value>().await.ok()
}

/// Probe `GET <base_url>/api/v1/status`, returning the parsed JSON body on HTTP 200.
pub async fn probe_status(client: &reqwest::Client, base_url: &str) -> Option<Value> {
    let url = format!("{}/api/v1/status", base_url.trim_end_matches('/'));
    let resp = client.get(&url).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    resp.json::<Value>().await.ok()
}

/// Resolve the effective `(host, port)` from optional CLI overrides, persisted config, or defaults.
pub fn resolve_host_port(host_override: Option<&str>, port_override: Option<u16>) -> (String, u16) {
    let stored = Storage::open(&db_path())
        .ok()
        .and_then(|s| s.load_config().ok());

    let host = host_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| stored.as_ref().map(|c| c.server.host.clone()))
        .unwrap_or_else(|| DEFAULT_HOST.to_string());

    let port = port_override
        .or_else(|| stored.as_ref().map(|c| c.server.port))
        .unwrap_or(DEFAULT_PORT);

    (host, port)
}

/// Resolve the best-guess gateway base URL: active `service.json` lease if alive,
/// otherwise configured/default `(host, port)`.
pub fn resolve_gateway_base_url(host_override: Option<&str>, port_override: Option<u16>) -> String {
    if host_override.is_none()
        && port_override.is_none()
        && let Ok(Some(lease)) = read_service_lease()
        && is_process_alive(lease.pid)
    {
        return lease.base_url();
    }
    let (host, port) = resolve_host_port(host_override, port_override);
    base_url_for(&host, port)
}

/// Check if a live Ultimate Router gateway is currently responding and return its base URL.
pub async fn detect_live_gateway_url() -> Option<String> {
    let client = local_http_client(Duration::from_millis(400));

    if let Ok(Some(lease)) = read_service_lease()
        && is_process_alive(lease.pid)
    {
        let url = lease.base_url();
        if probe_health(&client, &url).await.is_some() {
            return Some(url);
        }
    }

    let (host, port) = resolve_host_port(None, None);
    let url = base_url_for(&host, port);
    if probe_health(&client, &url).await.is_some() {
        return Some(url);
    }

    None
}

/// Start the Ultimate Router gateway daemon either in the foreground or detached in the background.
pub async fn start_daemon(host: &str, port: u16, foreground: bool) -> Result<()> {
    start_daemon_internal(host, port, foreground, false).await
}

/// Internal entrypoint supporting `--daemon-child` when spawned by [`start_daemon`].
pub async fn start_daemon_internal(
    host: &str,
    port: u16,
    foreground: bool,
    daemon_child: bool,
) -> Result<()> {
    let client = local_http_client(Duration::from_millis(500));

    // Check existing service lease first
    if !daemon_child {
        if let Ok(Some(lease)) = read_service_lease() {
            if is_process_alive(lease.pid) {
                let lease_url = lease.base_url();
                if probe_health(&client, &lease_url).await.is_some() {
                    println!(
                        "Ultimate Router is already running (PID {}, {}).",
                        lease.pid, lease_url
                    );
                    println!("  Web Console : {lease_url}/ui");
                    println!("  MCP Endpoint: {lease_url}/mcp");
                    println!("  Use `ur restart` to restart or `ur stop` to stop it.");
                    return Ok(());
                }
            }
            // Stale lease from an unclean exit — remove it
            remove_service_lease();
        }

        // Also check if another instance is already listening on the requested port
        let target_url = base_url_for(host, port);
        if probe_health(&client, &target_url).await.is_some() {
            println!("Ultimate Router is already listening at {target_url}.");
            println!("  Web Console : {target_url}/ui");
            return Ok(());
        }
    }

    if foreground || daemon_child {
        return run_gateway_foreground(host, port, daemon_child).await;
    }

    spawn_detached_daemon(host, port).await
}

/// Run the gateway server in the current process until `SIGINT` / `SIGTERM`, maintaining `service.json`.
pub async fn run_gateway_foreground(host: &str, port: u16, daemon_child: bool) -> Result<()> {
    let data = data_dir();
    fs::create_dir_all(&data)
        .with_context(|| format!("failed to create data directory '{}'", data.display()))?;

    let db = db_path();
    let state = GatewayState::open(&db)
        .with_context(|| format!("failed to initialize gateway state at '{}'", db.display()))?;

    let running = start_server(state.clone(), host, port)
        .await
        .with_context(|| format!("failed to start Ultimate Router gateway on {host}:{port}"))?;

    let bound_port = running.addr.port();
    let my_pid = std::process::id();
    let lease = ServiceLease {
        pid: my_pid,
        host: host.to_string(),
        port: bound_port,
        started_at: state.started_at,
        version: env!("CARGO_PKG_VERSION").to_string(),
        db_path: db.clone(),
    };
    write_service_lease(&lease)?;

    let url = base_url_for(host, bound_port);
    let cfg = state.current_config();

    if daemon_child {
        tracing::info!(
            pid = my_pid,
            url = %url,
            db = %db.display(),
            providers = state.providers.len(),
            accounts = cfg.providers.len(),
            "Ultimate Router daemon started"
        );
    } else {
        println!(
            "Ultimate Router v{} listening on {url} (PID {my_pid})",
            env!("CARGO_PKG_VERSION")
        );
        println!("  Web Console : {url}/ui");
        println!("  Anthropic   : {url}/v1/messages");
        println!("  OpenAI      : {url}/v1/chat/completions");
        println!("  Gemini      : {url}/v1beta/models/{{model}}:generateContent");
        println!("  MCP ToolHub : {url}/mcp");
        println!(
            "  Catalog     : {} providers ({} configured accounts)",
            state.providers.len(),
            cfg.providers.len()
        );
        println!("  Database    : {}", db.display());
        println!("Press Ctrl-C to stop.");
    }

    let mut join_handle = running.join_handle;
    let shutdown_tx = running.shutdown;

    let server_result: Result<()> = tokio::select! {
        _ = wait_for_shutdown_signal() => {
            if !daemon_child {
                println!("\nShutting down Ultimate Router gateway...");
            } else {
                tracing::info!("received shutdown signal, stopping gateway gracefully");
            }
            let _ = shutdown_tx.send(true);
            match tokio::time::timeout(Duration::from_secs(5), &mut join_handle).await {
                Ok(Ok(Ok(()))) => Ok(()),
                Ok(Ok(Err(err))) => Err(anyhow::anyhow!(err)),
                Ok(Err(join_err)) => Err(anyhow::anyhow!("gateway task join error: {join_err}")),
                Err(_) => {
                    tracing::warn!("timed out waiting for in-flight requests during shutdown");
                    Ok(())
                }
            }
        }
        res = &mut join_handle => {
            match res {
                Ok(Ok(())) => Ok(()),
                Ok(Err(err)) => Err(anyhow::anyhow!(err)),
                Err(join_err) => Err(anyhow::anyhow!("gateway task join error: {join_err}")),
            }
        }
    };

    remove_service_lease_if_pid(my_pid);
    server_result
}

/// Spawn a detached background child process (`<current_exe> serve --host ... --port ... --daemon-child`),
/// redirecting stdout/stderr to `~/.ultimate-router/gateway.log`, and poll `GET /health` until ready.
async fn spawn_detached_daemon(host: &str, port: u16) -> Result<()> {
    let data = data_dir();
    fs::create_dir_all(&data)
        .with_context(|| format!("failed to create data directory '{}'", data.display()))?;

    let log_path = gateway_log_path();
    let mut log_opts = OpenOptions::new();
    log_opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        log_opts.mode(0o600);
    }
    let stdout_log = log_opts
        .open(&log_path)
        .with_context(|| format!("failed to open gateway log '{}'", log_path.display()))?;
    let stderr_log = stdout_log
        .try_clone()
        .context("failed to clone gateway log handle")?;

    let exe = std::env::current_exe().context("failed to determine current executable path")?;
    let mut cmd = Command::new(&exe);
    cmd.args([
        "serve",
        "--host",
        host,
        "--port",
        &port.to_string(),
        "--daemon-child",
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::from(stdout_log))
    .stderr(Stdio::from(stderr_log));

    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        cmd.process_group(0);
    }

    let mut child = cmd
        .spawn()
        .with_context(|| format!("failed to spawn background daemon '{}'", exe.display()))?;
    let child_pid = child.id();

    let url = base_url_for(host, port);
    let client = local_http_client(Duration::from_millis(400));
    let deadline = Instant::now() + DAEMON_READY_TIMEOUT;

    let mut ready_status: Option<Value> = None;
    while Instant::now() < deadline {
        // Detect immediate crash (e.g. address already in use)
        if let Ok(Some(exit_status)) = child.try_wait() {
            let tail = read_log_tail(&log_path, 12);
            if tail.is_empty() {
                bail!(
                    "gateway daemon (PID {child_pid}) exited prematurely with {exit_status} (see {})",
                    log_path.display()
                );
            } else {
                bail!(
                    "gateway daemon (PID {child_pid}) exited prematurely with {exit_status}.\nRecent logs ({}):\n{tail}",
                    log_path.display()
                );
            }
        }

        if probe_health(&client, &url).await.is_some() {
            ready_status = probe_status(&client, &url).await;
            break;
        }

        tokio::time::sleep(POLL_INTERVAL).await;
    }

    if ready_status.is_none() && probe_health(&client, &url).await.is_none() {
        let tail = read_log_tail(&log_path, 12);
        bail!(
            "timed out waiting {}s for Ultimate Router gateway at {url}/health (PID {child_pid}).\nLog file: {}\n{tail}",
            DAEMON_READY_TIMEOUT.as_secs(),
            log_path.display()
        );
    }

    let catalog_count = ready_status
        .as_ref()
        .and_then(|v| v.get("total_providers_catalog"))
        .and_then(Value::as_u64)
        .map(|n| n as usize)
        .unwrap_or_else(|| ProviderRegistry::global().len());
    let configured_count = ready_status
        .as_ref()
        .and_then(|v| v.get("configured_providers"))
        .and_then(Value::as_u64)
        .unwrap_or(0);

    println!(
        "Ultimate Router daemon started (PID {child_pid}, v{}).",
        env!("CARGO_PKG_VERSION")
    );
    println!("  Gateway URL : {url}");
    println!("  Web Console : {url}/ui");
    println!("  MCP ToolHub : {url}/mcp");
    println!("  Providers   : {catalog_count} in catalog ({configured_count} configured accounts)");
    println!("  Log File    : {}", log_path.display());

    Ok(())
}

/// Stop the running Ultimate Router daemon gracefully and clean up `service.json`.
pub async fn stop_daemon() -> Result<bool> {
    let Some(lease) = read_service_lease()? else {
        println!("Ultimate Router daemon is not running (no service lease found).");
        return Ok(false);
    };

    let url = lease.base_url();

    if !is_process_alive(lease.pid) {
        remove_service_lease();
        println!(
            "Removed stale service lease for PID {} ({url}); daemon was not running.",
            lease.pid
        );
        return Ok(false);
    }

    // Attempt optional HTTP shutdown endpoint first (best-effort; gateway gracefully ignores if absent)
    let client = local_http_client(Duration::from_millis(300));
    let _ = client.post(format!("{url}/api/v1/shutdown")).send().await;

    // Send OS graceful termination signal (SIGTERM on Unix)
    if is_process_alive(lease.pid) {
        let _ = signal_terminate(lease.pid);
    }

    let deadline = Instant::now() + DAEMON_STOP_TIMEOUT;
    while Instant::now() < deadline {
        if !is_process_alive(lease.pid) {
            remove_service_lease();
            println!("Stopped Ultimate Router daemon (PID {}, {url}).", lease.pid);
            return Ok(true);
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }

    // Escalate to SIGKILL if process ignored SIGTERM
    if is_process_alive(lease.pid) {
        tracing::warn!(pid = lease.pid, "escalating daemon shutdown to SIGKILL");
        let _ = signal_kill(lease.pid);
        let kill_deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < kill_deadline {
            if !is_process_alive(lease.pid) {
                break;
            }
            tokio::time::sleep(POLL_INTERVAL).await;
        }
    }

    remove_service_lease();

    if is_process_alive(lease.pid) {
        bail!(
            "failed to terminate Ultimate Router daemon PID {}",
            lease.pid
        );
    }

    println!("Stopped Ultimate Router daemon (PID {}, {url}).", lease.pid);
    Ok(true)
}

/// Ensure a background Ultimate Router gateway daemon is running, starting it if needed,
/// and return its connectable base URL.
pub async fn ensure_daemon_running(
    host_override: Option<&str>,
    port_override: Option<u16>,
) -> Result<String> {
    if host_override.is_none()
        && port_override.is_none()
        && let Some(live_url) = detect_live_gateway_url().await
    {
        return Ok(live_url);
    }

    let (host, port) = resolve_host_port(host_override, port_override);
    let url = base_url_for(&host, port);
    let client = local_http_client(Duration::from_millis(400));
    if probe_health(&client, &url).await.is_some() {
        return Ok(url);
    }

    start_daemon(&host, port, false).await?;
    Ok(url)
}

/// Collect a structured [`DaemonStatusReport`] by probing live `GET /api/v1/status`
/// and falling back cleanly to local storage metadata when stopped.
pub async fn collect_daemon_status() -> Result<DaemonStatusReport> {
    let lease = read_service_lease()?;
    let (cfg_host, cfg_port) = resolve_host_port(None, None);

    let (host, port, lease_pid, lease_started, lease_db) = if let Some(ref l) = lease {
        (
            l.host.clone(),
            l.port,
            Some(l.pid),
            Some(l.started_at),
            l.db_path.clone(),
        )
    } else {
        (cfg_host, cfg_port, None, None, db_path())
    };

    let url = base_url_for(&host, port);
    let client = local_http_client(Duration::from_millis(1200));
    let live_status = probe_status(&client, &url).await;

    let catalog_default = ProviderRegistry::global().len();

    if let Some(body) = live_status {
        let running = body.get("running").and_then(Value::as_bool).unwrap_or(true);
        let pid = lease_pid.filter(|&p| is_process_alive(p));
        let version = body
            .get("version")
            .and_then(Value::as_str)
            .unwrap_or(env!("CARGO_PKG_VERSION"))
            .to_string();
        let uptime_secs = body.get("uptime_secs").and_then(Value::as_u64).unwrap_or(0);
        let started_at = body
            .get("started_at")
            .and_then(Value::as_str)
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|dt| dt.with_timezone(&Utc))
            .or(lease_started);
        let catalog_providers = body
            .get("total_providers_catalog")
            .and_then(Value::as_u64)
            .map(|n| n as usize)
            .unwrap_or(catalog_default);
        let configured_providers = body
            .get("configured_providers")
            .and_then(Value::as_u64)
            .map(|n| n as usize)
            .unwrap_or(0);
        let healthy_providers = body
            .get("healthy_providers")
            .and_then(Value::as_u64)
            .map(|n| n as usize)
            .unwrap_or(0);
        let active_combos = body
            .get("active_combos")
            .and_then(Value::as_u64)
            .map(|n| n as usize)
            .unwrap_or(0);
        let active_rules = body
            .get("active_rules")
            .and_then(Value::as_u64)
            .map(|n| n as usize)
            .unwrap_or(0);
        let active_requests = body
            .get("active_requests")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let total_requests = body
            .get("total_requests")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let total_tokens = body
            .get("total_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let total_cost_usd = body
            .get("total_cost_usd")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let circuit_breakers = body
            .get("circuit_breakers")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();

        return Ok(DaemonStatusReport {
            running,
            pid,
            host,
            port,
            web_console_url: format!("{url}/ui"),
            mcp_url: format!("{url}/mcp"),
            url,
            version,
            uptime_secs,
            started_at,
            db_path: lease_db,
            service_lease_path: service_lease_path(),
            log_path: gateway_log_path(),
            catalog_providers,
            configured_providers,
            healthy_providers,
            active_combos,
            active_rules,
            active_requests,
            total_requests,
            total_tokens,
            total_cost_usd,
            circuit_breakers,
        });
    }

    // Stopped — read local SQLite metadata without mutating anything unnecessarily
    let (
        configured_providers,
        active_combos,
        active_rules,
        total_requests,
        total_tokens,
        total_cost_usd,
    ) = if lease_db.exists() {
        match Storage::open(&lease_db) {
            Ok(store) => {
                let cfg = store.load_config().unwrap_or_default();
                let usage = store.get_usage_summary(30).ok();
                let req_count = store.count_request_logs(None, None).unwrap_or(0);
                (
                    cfg.providers.len(),
                    cfg.combos.iter().filter(|c| c.enabled).count(),
                    cfg.rules.iter().filter(|r| r.enabled).count(),
                    req_count,
                    usage.as_ref().map(|u| u.total_tokens).unwrap_or(0),
                    usage.as_ref().map(|u| u.total_cost_usd).unwrap_or(0.0),
                )
            }
            Err(_) => (0, 0, 0, 0, 0, 0.0),
        }
    } else {
        (0, 0, 0, 0, 0, 0.0)
    };

    Ok(DaemonStatusReport {
        running: false,
        pid: None,
        host,
        port,
        web_console_url: format!("{url}/ui"),
        mcp_url: format!("{url}/mcp"),
        url,
        version: env!("CARGO_PKG_VERSION").to_string(),
        uptime_secs: 0,
        started_at: None,
        db_path: lease_db,
        service_lease_path: service_lease_path(),
        log_path: gateway_log_path(),
        catalog_providers: catalog_default,
        configured_providers,
        healthy_providers: 0,
        active_combos,
        active_rules,
        active_requests: 0,
        total_requests,
        total_tokens,
        total_cost_usd,
        circuit_breakers: Vec::new(),
    })
}

/// Probe and print the gateway daemon status (human-readable or `--json`).
pub async fn daemon_status(as_json: bool) -> Result<()> {
    let report = collect_daemon_status().await?;

    if as_json {
        println!("{}", serde_json::to_string_pretty(&report)?);
        return Ok(());
    }

    let state_label = if report.running { "RUNNING" } else { "STOPPED" };
    println!("Ultimate Router Gateway — {state_label}");
    println!("  Version     : v{}", report.version);
    if let Some(pid) = report.pid {
        println!("  PID         : {pid}");
    }
    println!("  Gateway URL : {}", report.url);
    println!("  Web Console : {}", report.web_console_url);
    println!("  MCP ToolHub : {}", report.mcp_url);
    if report.running {
        println!("  Uptime      : {}", format_uptime(report.uptime_secs));
    }
    println!(
        "  Catalog     : {} providers ({} configured, {} healthy)",
        report.catalog_providers, report.configured_providers, report.healthy_providers
    );
    println!(
        "  Routing     : {} active combos, {} active rules",
        report.active_combos, report.active_rules
    );
    println!(
        "  Traffic     : {} total requests ({} in-flight), {} tokens (30d), ${:.4} est. cost (30d)",
        report.total_requests, report.active_requests, report.total_tokens, report.total_cost_usd
    );
    println!("  Database    : {}", report.db_path.display());

    if !report.circuit_breakers.is_empty() {
        println!("  Circuits    :");
        for cb in &report.circuit_breakers {
            let provider = cb
                .get("provider_id")
                .or_else(|| cb.get("provider"))
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let state = cb
                .get("state")
                .or_else(|| cb.get("circuit_state"))
                .and_then(Value::as_str)
                .unwrap_or("closed");
            let failures = cb
                .get("consecutive_failures")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let cooldown = cb.get("cooldown_secs").and_then(Value::as_u64).unwrap_or(0);
            if cooldown > 0 {
                println!(
                    "    - {provider:<20} state={state:<9} failures={failures} cooldown={cooldown}s"
                );
            } else {
                println!("    - {provider:<20} state={state:<9} failures={failures}");
            }
        }
    } else if !report.running {
        println!();
        println!("Start the gateway with `ur start` or `ur serve`.");
    }

    Ok(())
}

/// Format an uptime in seconds as a concise human-readable duration (e.g. `2h 14m 05s`).
pub fn format_uptime(secs: u64) -> String {
    let days = secs / 86_400;
    let hours = (secs % 86_400) / 3_600;
    let mins = (secs % 3_600) / 60;
    let rem = secs % 60;

    if days > 0 {
        format!("{days}d {hours}h {mins}m {rem}s")
    } else if hours > 0 {
        format!("{hours}h {mins}m {rem}s")
    } else if mins > 0 {
        format!("{mins}m {rem}s")
    } else {
        format!("{rem}s")
    }
}

/// Wait for `Ctrl-C` (`SIGINT`) or `SIGTERM` (on Unix).
async fn wait_for_shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut sigterm = signal(SignalKind::terminate()).ok();
        let ctrl_c = tokio::signal::ctrl_c();

        if let Some(ref mut term) = sigterm {
            tokio::select! {
                _ = ctrl_c => {}
                _ = term.recv() => {}
            }
        } else {
            let _ = ctrl_c.await;
        }
    }

    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

/// Read the last `max_lines` lines from a log file for diagnostic error messages.
fn read_log_tail(path: &Path, max_lines: usize) -> String {
    let Ok(contents) = fs::read_to_string(path) else {
        return String::new();
    };
    let lines: Vec<&str> = contents.lines().collect();
    let start = lines.len().saturating_sub(max_lines);
    lines[start..].join("\n")
}

/// Convenience helper for building a JSON representation of a lease (used by tests & diagnostics).
pub fn lease_to_json(lease: &ServiceLease) -> Value {
    json!(lease)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_url_normalizes_wildcard_hosts() {
        assert_eq!(base_url_for("0.0.0.0", 3456), "http://127.0.0.1:3456");
        assert_eq!(base_url_for("::", 4000), "http://127.0.0.1:4000");
        assert_eq!(base_url_for("127.0.0.1", 3456), "http://127.0.0.1:3456");
        assert_eq!(base_url_for("::1", 3456), "http://[::1]:3456");
    }

    #[test]
    fn uptime_formatting_covers_all_units() {
        assert_eq!(format_uptime(42), "42s");
        assert_eq!(format_uptime(125), "2m 5s");
        assert_eq!(format_uptime(3661), "1h 1m 1s");
        assert_eq!(format_uptime(90061), "1d 1h 1m 1s");
    }

    #[test]
    fn service_lease_roundtrip_and_permissions() {
        let dir = std::env::temp_dir().join(format!(
            "ur-cli-lease-test-{}-{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        let path = dir.join("service.json");
        let lease = ServiceLease {
            pid: std::process::id(),
            host: "127.0.0.1".to_string(),
            port: 3456,
            started_at: Utc::now(),
            version: "1.0.0".to_string(),
            db_path: dir.join("ultimate-router.db"),
        };

        write_service_lease_to(&path, &lease).expect("write lease");
        let loaded = read_service_lease_from(&path)
            .expect("read lease")
            .expect("lease present");
        assert_eq!(loaded, lease);

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).expect("metadata").permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "service.json must have 0600 permissions");
        }

        let _ = fs::remove_dir_all(&dir);
    }
}
