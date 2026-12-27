//! Embedded Tokio runtime and live `ur-gateway` backend bridge for Ultimate Router (`ur-desktop`).
//!
//! Runs exclusively inside a dedicated background OS thread spawned from `App::on_ready` so
//! headless `--snap` visual regression scenes and unit tests render Frame 1 instantaneously
//! without touching disk, SQLite, or TCP sockets.
//!
//! Responsibilities:
//! - Opens persistent `GatewayState::open(&ur_core::db_path())` (graceful fallback to in-memory)
//! - Launches the real embedded Axum HTTP/SSE gateway via `ur_gateway::start_server(...)`, or
//!   gracefully attaches to an existing external `ur start` daemon when the port is already bound
//! - Pushes Frame 1 snapshot (`config`, `status`, `health`, `usage`, `timeseries`, `logs`,
//!   `api_keys`, `agents`) using `tx.instant()` so initial hydration snaps cleanly
//! - Streams `LiveEvent` updates (`RequestCompleted`, `CircuitStateChanged`, `ProviderHealthChanged`,
//!   `ConfigReloaded`, `QuotaWarning`, `GatewayStatusUpdate`) into `AppState`
//! - Updates rolling RPS/TPS readouts via `LiveText` + `tx.live_only()` (zero `view()` rebuilds)
//! - Executes all 23 `BackendCommand` mutations with crisp Kumo toast feedback

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use rune::AppHandle;
use tokio::sync::broadcast::error::RecvError;
use tokio::sync::mpsc::UnboundedReceiver;
use ur_agents::{
    all_agents, apply_agent_config, apply_preset_to_config, detect_installed_agents_for_gateway,
};
use ur_core::{
    ApiKeyPolicy, CircuitState, GatewayStatus, LiveEvent, ProviderAccountConfig,
    ProviderHealthSnapshot, RequestLogEntry, UltimateConfig, UsageSummary, db_path,
    import_ccr_config,
};
use ur_gateway::{GatewayState, RunningServer, start_server};
use ur_providers::{
    LocalCredentialDiscovery, OAuthLoginFlow, ProviderRegistry, apply_token_to_account,
    default_redirect_uri, poll_device_code_token, start_device_code_flow,
};
use ur_storage::{RequestLogDetail, Storage, TimeseriesPoint};
use uuid::Uuid;

use crate::components::StatusTone;
use crate::state::{
    AccountTestBanner, AgentRowView, AgentSetupFeedback, AppState, BackendCommand,
    SimulatedRouteView, UiKeySummary,
};

/// Maximum number of request log rows retained live in desktop memory.
const MAX_UI_LOGS: usize = 250;

/// Rolling throughput window in seconds for `live_rps` and `live_tps`.
const TELEMETRY_WINDOW_SECS: f64 = 10.0;

/// Interval between zero-rebuild `LiveText` telemetry refreshes.
const TELEMETRY_TICK: Duration = Duration::from_secs(2);

/// Full gateway snapshot bundled for atomic transfer into Rune's `AppState`.
struct GatewaySnapshot {
    config: UltimateConfig,
    revision: String,
    status: GatewayStatus,
    health: Vec<ProviderHealthSnapshot>,
    usage: Option<UsageSummary>,
    timeseries: Vec<TimeseriesPoint>,
    logs: Vec<RequestLogEntry>,
    log_details: HashMap<String, RequestLogDetail>,
    api_keys: Vec<UiKeySummary>,
    agents: Vec<AgentRowView>,
    saved_agent_targets: Option<HashMap<String, String>>,
    last_saved_agent_target: Option<String>,
    discovered_models: HashMap<String, Vec<String>>,
    account_efforts: HashMap<String, String>,
    gateway_running: bool,
}

/// Spawn the background OS thread hosting Ultimate Router's multi-threaded Tokio runtime,
/// embedded Axum HTTP/SSE gateway, live event stream, and command processor.
pub fn spawn_backend_bridge(
    handle: AppHandle<AppState>,
    cmd_rx: UnboundedReceiver<BackendCommand>,
    #[cfg(target_os = "macos")] menu_bar: Option<crate::menu_bar::MenuBar>,
) {
    let spawn_result = std::thread::Builder::new()
        .name("ur-desktop-gateway".to_string())
        .spawn(move || {
            let runtime = match tokio::runtime::Builder::new_multi_thread()
                .worker_threads(4)
                .thread_name("ur-tokio-worker")
                .enable_all()
                .build()
            {
                Ok(rt) => rt,
                Err(err) => {
                    tracing::error!(error = %err, "failed to initialize Tokio runtime for ur-desktop");
                    let msg = err.to_string();
                    handle.update(move |s, _| {
                        s.push_toast(
                            "Background runtime failed",
                            Some(msg),
                            StatusTone::Danger,
                        );
                    });
                    return;
                }
            };

            runtime.block_on(run_bridge(
                handle,
                cmd_rx,
                #[cfg(target_os = "macos")]
                menu_bar,
            ));
        });

    if let Err(err) = spawn_result {
        tracing::error!(error = %err, "failed to spawn ur-desktop-gateway bridge thread");
    }
}

async fn run_bridge(
    handle: AppHandle<AppState>,
    mut cmd_rx: UnboundedReceiver<BackendCommand>,
    #[cfg(target_os = "macos")] mut menu_bar: Option<crate::menu_bar::MenuBar>,
) {
    // 1. Open persistent SQLite GatewayState (falling back gracefully to in-memory if locked/unavailable).
    let mut in_memory_fallback = false;
    let db_file = db_path();
    let state = match GatewayState::open(&db_file) {
        Ok(st) => st,
        Err(err) => {
            tracing::warn!(
                path = %db_file.display(),
                error = %err,
                "failed to open persistent gateway database; falling back to in-memory store"
            );
            in_memory_fallback = true;
            match GatewayState::in_memory(UltimateConfig::default()) {
                Ok(st) => st,
                Err(mem_err) => {
                    tracing::error!(error = %mem_err, "failed to create in-memory GatewayState");
                    let detail = mem_err.to_string();
                    handle.update(move |s, _| {
                        s.push_toast(
                            "Gateway initialization failed",
                            Some(detail),
                            StatusTone::Danger,
                        );
                    });
                    return;
                }
            }
        }
    };

    // 2. Start embedded Axum HTTP/SSE gateway on configured host:port (or attach cleanly if already bound).
    let cfg = state.current_config();
    let host = cfg.server.host.clone();
    let port = cfg.server.port;

    let mut running_server: Option<RunningServer> = None;
    let mut attached_external = false;
    let mut startup_notice: Option<(String, Option<String>, StatusTone)> = None;

    match start_server(state.clone(), &host, port).await {
        Ok(server) => {
            tracing::info!(addr = %server.addr, "embedded desktop gateway listening");
            running_server = Some(server);
        }
        Err(bind_err) => {
            let probe_url = health_probe_url(&host, port);
            let external_alive = probe_external_gateway(&state.http_client, &probe_url).await;
            attached_external = external_alive;
            if external_alive {
                tracing::info!(
                    host = %host,
                    port,
                    "detected running external Ultimate Router daemon; attaching cleanly"
                );
                startup_notice = Some((
                    format!("Attached to gateway on :{port}"),
                    Some("Using already-running Ultimate Router daemon on this port.".to_string()),
                    StatusTone::Info,
                ));
            } else {
                tracing::warn!(
                    host = %host,
                    port,
                    error = %bind_err,
                    "could not bind embedded gateway port"
                );
                startup_notice = Some((
                    format!("Port {port} unavailable"),
                    Some(format!(
                        "{bind_err}. Change port in Settings or stop the process using :{port}."
                    )),
                    StatusTone::Warning,
                ));
            }
        }
    }

    if in_memory_fallback && startup_notice.is_none() {
        startup_notice = Some((
            "Running in temporary memory mode".to_string(),
            Some(format!("Could not open database at {}", db_file.display())),
            StatusTone::Warning,
        ));
    }

    let gateway_running = running_server.is_some() || attached_external;

    // 3. Push initial full snapshot into Rune using `tx.instant()` (Frame 1 rule!).
    let initial = collect_snapshot(&state, gateway_running, true).await;
    handle.update(move |s, tx| {
        tx.instant();
        apply_snapshot_to_state(s, initial, true);
        if let Some((title, desc, tone)) = startup_notice {
            s.push_toast(title, desc, tone);
        }
    });

    crate::quota::refresh(&state, &handle);
    // 4. Event loop: LiveEvent broadcast stream + BackendCommand channel + 2s LiveText ticker.
    let mut events_rx = state.events_tx.subscribe();
    let mut telemetry_tick = tokio::time::interval(TELEMETRY_TICK);
    telemetry_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    let mut throughput_window: VecDeque<(Instant, u64)> = VecDeque::with_capacity(256);
    let mut last_rps_text = "0.0 req/s".to_string();
    let mut last_tps_text = "0 tok/s".to_string();
    let mut tick_count: u64 = 0;

    loop {
        tokio::select! {
            maybe_cmd = cmd_rx.recv() => {
                match maybe_cmd {
                    Some(cmd) => {
                        handle_command(
                            cmd,
                            &state,
                            &handle,
                            &mut running_server,
                            &mut attached_external,
                        ).await;
                    }
                    None => {
                        tracing::debug!("desktop command channel closed; shutting down embedded gateway");
                        break;
                    }
                }
            }

            event_res = events_rx.recv() => {
                match event_res {
                    Ok(ev) => {
                        handle_live_event(
                            ev,
                            &state,
                            &handle,
                            running_server.is_some() || attached_external,
                            &mut throughput_window,
                            &mut last_rps_text,
                            &mut last_tps_text,
                        ).await;
                    }
                    Err(RecvError::Lagged(skipped)) => {
                        tracing::debug!(skipped, "live event receiver lagged; refreshing snapshot");
                        let snap = collect_snapshot(
                            &state,
                            running_server.is_some() || attached_external,
                            false,
                        ).await;
                        handle.update(move |s, _| {
                            apply_snapshot_to_state(s, snap, false);
                        });
                    }
                    Err(RecvError::Closed) => {
                        break;
                    }
                }
            }

            _ = telemetry_tick.tick() => {
                tick_count = tick_count.wrapping_add(1);
                if tick_count.is_multiple_of(150) { crate::quota::refresh(&state, &handle); }
                let (rps_text, tps_text) = compute_throughput_labels(&mut throughput_window);

                if rps_text != last_rps_text || tps_text != last_tps_text {
                    last_rps_text = rps_text.clone();
                    last_tps_text = tps_text.clone();
                    handle.update(move |s, tx| {
                        s.live_rps.set(rps_text);
                        s.live_tps.set(tps_text);
                        tx.live_only();
                    });
                }

                // Periodically re-check external daemon liveness every 10s when attached externally.
                if attached_external && tick_count.is_multiple_of(5) {
                    let cur = state.current_config();
                    let url = health_probe_url(&cur.server.host, cur.server.port);
                    let alive = probe_external_gateway(&state.http_client, &url).await;
                    if !alive {
                        attached_external = false;
                        handle.update(|s, _| {
                            s.gateway_running = false;
                            s.status.running = false;
                            s.push_toast(
                                "External gateway disconnected",
                                Some("Click Start in the titlebar to launch the embedded gateway.".to_string()),
                                StatusTone::Warning,
                            );
                        });
                    }
                }

                // Read persisted usage for both embedded and attached gateways. The
                // attached daemon's requests don't appear on this process's event bus.
                #[cfg(target_os = "macos")]
                if tick_count % 2 == 1 && let Some(menu_bar) = &mut menu_bar {
                    menu_bar.refresh(&state.storage, running_server.is_some() || attached_external);
                }
            }
        }
    }

    if let Some(server) = running_server.take()
        && let Err(err) = server.stop().await
    {
        tracing::warn!(error = %err, "error while stopping embedded desktop gateway");
    }
}

// ── Live Event Streaming ───────────────────────────────────────────────────────

async fn handle_live_event(
    event: LiveEvent,
    state: &GatewayState,
    handle: &AppHandle<AppState>,
    gateway_running: bool,
    throughput_window: &mut VecDeque<(Instant, u64)>,
    last_rps_text: &mut String,
    last_tps_text: &mut String,
) {
    match event {
        LiveEvent::RequestCompleted { entry } => {
            let entry = *entry;
            throughput_window.push_back((Instant::now(), entry.usage.total_tokens));
            let (rps_text, tps_text) = compute_throughput_labels(throughput_window);
            *last_rps_text = rps_text.clone();
            *last_tps_text = tps_text.clone();

            let detail = state
                .storage
                .get_request_log_detail(&entry.id)
                .ok()
                .flatten()
                .unwrap_or_else(|| RequestLogDetail {
                    entry: entry.clone(),
                    request_preview: None,
                    response_preview: None,
                });

            let mut status = state.status_snapshot();
            status.running = gateway_running;
            let cfg = state.current_config();
            let health = state.routing.resilience().health_snapshots(&cfg.providers);
            let usage = state.storage.get_usage_summary(1).ok();
            let timeseries = state.storage.get_timeseries_buckets(24).ok();

            handle.update(move |s, _| {
                s.status = status;
                s.health = health;
                if let Some(u) = usage {
                    s.usage = u;
                }
                if let Some(ts) = timeseries {
                    s.timeseries = ts;
                }

                if !s.logs_paused {
                    s.log_details.insert(entry.id.clone(), detail.clone());
                    s.logs.insert(0, entry.clone());
                    if s.logs.len() > MAX_UI_LOGS {
                        let dropped = s.logs.split_off(MAX_UI_LOGS);
                        for old in dropped {
                            if s.selected_log_id.as_deref() != Some(old.id.as_str()) {
                                s.log_details.remove(&old.id);
                            }
                        }
                    }
                    if s.selected_log_id.is_none() {
                        s.selected_log_id = Some(entry.id.clone());
                        s.selected_log_detail = Some(detail);
                    }
                }

                s.live_rps.set(rps_text);
                s.live_tps.set(tps_text);
            });
        }

        LiveEvent::CircuitStateChanged {
            account_id,
            provider_id,
            from,
            to,
            reason,
            ..
        } => {
            let cfg = state.current_config();
            let health = state.routing.resilience().health_snapshots(&cfg.providers);
            let mut status = state.status_snapshot();
            status.running = gateway_running;
            let tone = match to {
                CircuitState::Open => StatusTone::Warning,
                CircuitState::HalfOpen => StatusTone::Info,
                CircuitState::Closed => StatusTone::Success,
            };
            let title = format!("Circuit {provider_id}: {from:?} → {to:?}");
            let desc = reason.or_else(|| Some(format!("Account {account_id}")));

            handle.update(move |s, _| {
                s.health = health;
                s.status = status;
                s.push_toast(title, desc, tone);
            });
        }

        LiveEvent::ProviderHealthChanged { snapshot } => {
            let snap = *snapshot;
            handle.update(move |s, _| {
                if let Some(existing) = s
                    .health
                    .iter_mut()
                    .find(|h| h.account_id == snap.account_id)
                {
                    *existing = snap;
                } else {
                    s.health.push(snap);
                }
            });
        }

        LiveEvent::ConfigReloaded { .. } => {
            let snap = collect_snapshot(state, gateway_running, false).await;
            handle.update(move |s, _| {
                apply_snapshot_to_state(s, snap, false);
            });
        }

        LiveEvent::QuotaWarning {
            provider_id,
            message,
            usage_pct,
            ..
        } => {
            handle.update(move |s, _| {
                s.push_toast(
                    format!("Quota warning: {provider_id} ({usage_pct:.0}%)"),
                    Some(message),
                    StatusTone::Warning,
                );
            });
        }

        LiveEvent::GatewayStatusUpdate { status } => {
            let mut status = *status;
            status.running = gateway_running;
            handle.update(move |s, _| {
                s.status = status;
            });
        }

        LiveEvent::RequestStarted { .. } | LiveEvent::RouteDecision { .. } => {}
    }
}

// ── Command Dispatcher (All 23 BackendCommand Variants) ────────────────────────

async fn handle_command(
    cmd: BackendCommand,
    state: &GatewayState,
    handle: &AppHandle<AppState>,
    running_server: &mut Option<RunningServer>,
    attached_external: &mut bool,
) {
    match cmd {
        BackendCommand::ToggleGateway(enable) => {
            if enable {
                if running_server.is_some() {
                    handle.update(|s, _| {
                        s.gateway_running = true;
                        s.status.running = true;
                    });
                    return;
                }
                let cfg = state.current_config();
                let host = cfg.server.host.clone();
                let port = cfg.server.port;
                match start_server(state.clone(), &host, port).await {
                    Ok(server) => {
                        let addr = server.addr;
                        *running_server = Some(server);
                        *attached_external = false;
                        let mut status = state.status_snapshot();
                        status.running = true;
                        handle.update(move |s, _| {
                            s.gateway_running = true;
                            s.status = status;
                            s.push_toast(
                                "Gateway started",
                                Some(format!("Listening on http://{addr}")),
                                StatusTone::Success,
                            );
                        });
                    }
                    Err(err) => {
                        let probe_url = health_probe_url(&host, port);
                        let external_ok =
                            probe_external_gateway(&state.http_client, &probe_url).await;
                        *attached_external = external_ok;
                        let msg = err.to_string();
                        handle.update(move |s, _| {
                            s.gateway_running = external_ok;
                            s.status.running = external_ok;
                            if external_ok {
                                s.push_toast(
                                    format!("Attached to external gateway :{port}"),
                                    Some("Another Ultimate Router daemon is already serving this port.".to_string()),
                                    StatusTone::Info,
                                );
                            } else {
                                s.push_toast(
                                    "Failed to start gateway",
                                    Some(msg),
                                    StatusTone::Danger,
                                );
                            }
                        });
                    }
                }
            } else if let Some(server) = running_server.take() {
                match server.stop().await {
                    Ok(()) => {
                        let mut status = state.status_snapshot();
                        status.running = false;
                        handle.update(move |s, _| {
                            s.gateway_running = false;
                            s.status = status;
                            s.push_toast(
                                "Gateway stopped",
                                Some("Embedded HTTP/SSE listener shut down cleanly.".to_string()),
                                StatusTone::Neutral,
                            );
                        });
                    }
                    Err(err) => {
                        let msg = err.to_string();
                        handle.update(move |s, _| {
                            s.gateway_running = false;
                            s.status.running = false;
                            s.push_toast(
                                "Gateway shutdown warning",
                                Some(msg),
                                StatusTone::Warning,
                            );
                        });
                    }
                }
            } else if *attached_external {
                handle.update(|s, _| {
                    s.push_toast(
                        "External gateway active",
                        Some(
                            "Stop the external daemon with `ur stop` in your terminal.".to_string(),
                        ),
                        StatusTone::Info,
                    );
                });
            }
        }

        BackendCommand::RefreshAll => {
            let _ = state.reload_config();
            let snap =
                collect_snapshot(state, running_server.is_some() || *attached_external, true).await;
            handle.update(move |s, _| {
                apply_snapshot_to_state(s, snap, false);
                s.push_toast("Telemetry refreshed", None, StatusTone::Success);
            });
        }

        BackendCommand::SetAccountEffort(id, level) => {
            let key = format!("reasoning.account.{id}");
            let saved = if level == "default" {
                state.storage.kv_delete(&key).map(|_| ())
            } else {
                state.storage.kv_set(&key, &level)
            };
            handle.update(move |s, _| {
                if saved.is_ok() {
                    s.account_efforts.insert(id, level);
                } else {
                    s.push_toast("Could not save reasoning effort", None, StatusTone::Danger);
                }
            });
        }
        BackendCommand::UpsertAccount(account) => {
            let label = account.label.clone();
            let saved = save_provider_account(state, &account, *attached_external).await;
            match saved {
                Ok(()) => {
                    let snap = collect_snapshot(
                        state,
                        running_server.is_some() || *attached_external,
                        false,
                    )
                    .await;
                    handle.update(move |s, _| {
                        apply_snapshot_to_state(s, snap, false);
                        if let Some(level) = s.add_provider_modal.effort.take() {
                            s.send_cmd(BackendCommand::SetAccountEffort(account.id.clone(), level));
                        }
                        s.add_provider_modal.close();
                        s.send_cmd(BackendCommand::RefreshQuotas);
                        s.push_toast(format!("Saved {label}"), None, StatusTone::Success);
                    });
                }
                Err(msg) => {
                    handle.update(move |s, _| {
                        s.add_provider_modal.saving = false;
                        s.add_provider_modal.error = Some(msg.clone());
                        s.push_toast(
                            "Failed to save provider account",
                            Some(msg),
                            StatusTone::Danger,
                        );
                    });
                }
            }
        }

        BackendCommand::DeleteAccount(account_id) => {
            match state.storage.delete_provider_account(&account_id) {
                Ok(_) => {
                    let _ = state.reload_config();
                    let snap = collect_snapshot(
                        state,
                        running_server.is_some() || *attached_external,
                        false,
                    )
                    .await;
                    handle.update(move |s, _| {
                        apply_snapshot_to_state(s, snap, false);
                        s.push_toast(
                            "Provider account removed",
                            Some(account_id),
                            StatusTone::Neutral,
                        );
                    });
                }
                Err(err) => {
                    let msg = err.to_string();
                    handle.update(move |s, _| {
                        s.push_toast("Failed to remove account", Some(msg), StatusTone::Danger);
                    });
                }
            }
        }

        BackendCommand::TestAccount(account_id) => {
            let state_cl = state.clone();
            let handle_cl = handle.clone();
            tokio::spawn(async move {
                let account = state_cl
                    .storage
                    .get_provider_account(&account_id)
                    .ok()
                    .flatten()
                    .or_else(|| {
                        state_cl
                            .current_config()
                            .providers
                            .into_iter()
                            .find(|a| a.id == account_id)
                    });

                let Some(acct) = account else {
                    handle_cl.update(move |s, _| {
                        s.last_test_result = Some(AccountTestBanner {
                            account_id: account_id.clone(),
                            ok: false,
                            latency_ms: 0,
                            message: format!("Account '{account_id}' not found in configuration."),
                        });
                        s.push_toast("Account not found", Some(account_id), StatusTone::Warning);
                    });
                    return;
                };

                let res = state_cl.refresh_provider_models(&acct).await;
                let banner = AccountTestBanner {
                    account_id: acct.id.clone(),
                    ok: res.ok,
                    latency_ms: res.latency_ms,
                    message: res.message.clone(),
                };
                let toast_title = if res.ok {
                    format!("{} model check passed", acct.label)
                } else {
                    format!("{} test failed", acct.label)
                };
                let toast_tone = if res.ok {
                    StatusTone::Success
                } else {
                    StatusTone::Danger
                };
                let toast_desc = Some(res.message);

                handle_cl.update(move |s, _| {
                    s.last_test_result = Some(banner);
                    s.push_toast(toast_title, toast_desc, toast_tone);
                });
            });
        }

        BackendCommand::ProbeModels { targets, cancel } => {
            let handle = handle.clone();
            let url = format!("{}/v1/chat/completions", state.gateway_base_url());
            let key = state.current_config().server.api_key;
            tokio::spawn(async move {
                let client = reqwest::Client::new();
                let mut limited = 0;
                let mut reason = "Finished";
                for target in targets {
                    if cancel.load(std::sync::atomic::Ordering::Relaxed) {
                        reason = "Stopped";
                        break;
                    }
                    let result =
                        crate::model_probe::probe(&client, &url, key.as_deref(), &target).await;
                    limited = if result == "Rate limited" {
                        limited + 1
                    } else {
                        0
                    };
                    handle.update(move |s, _| {
                        s.probe_results.insert(target, result);
                        s.probe_done += 1;
                        s.probe_ok += usize::from(result == "Passed");
                    });
                    if limited >= 3 || result == "Auth failed" {
                        reason = "Stopped: check quota or sign-in";
                        break;
                    }
                }
                handle.update(move |s, _| {
                    s.probe_cancel = None;
                    s.probe_status = reason;
                });
            });
        }
        BackendCommand::RefreshQuotas => crate::quota::refresh(state, handle),
        BackendCommand::RefreshProviderModels(provider_id) => {
            let state = state.clone();
            let handle = handle.clone();
            tokio::spawn(async move {
                let registry = ProviderRegistry::global();
                let mut results = Vec::new();
                for account in state.current_config().providers.into_iter().filter(|a| {
                    a.enabled
                        && registry
                            .resolve_canonical_id(&a.provider_id)
                            .unwrap_or(&a.provider_id)
                            == provider_id
                }) {
                    results.push(state.refresh_provider_models(&account).await);
                }
                handle.update(move |s, _| {
                    if results
                        .iter()
                        .any(|r| r.ok && !r.discovered_models.is_empty())
                    {
                        s.push_toast("Models refreshed", None, StatusTone::Success);
                    } else {
                        let message = results
                            .into_iter()
                            .find(|r| !r.ok)
                            .map(|r| r.message)
                            .unwrap_or_else(|| "This provider did not return a model list.".into());
                        s.push_toast(
                            "Could not refresh models",
                            Some(message),
                            StatusTone::Warning,
                        );
                    }
                });
            });
        }

        BackendCommand::DiscoverLocalProviders => {
            let state_cl = state.clone();
            let handle_cl = handle.clone();
            let external = *attached_external;
            let gw_running = running_server.is_some() || external;
            tokio::spawn(async move {
                let discovered =
                    LocalCredentialDiscovery::discover_all(&state_cl.http_client, true).await;
                let existing = state_cl.current_config().providers;
                let mut imported = 0usize;

                for item in discovered {
                    let candidate = item.to_account_config();
                    let already_present = existing.iter().any(|acc| {
                        acc.id == candidate.id
                            || (acc.provider_id.eq_ignore_ascii_case(&candidate.provider_id)
                                && acc.label.eq_ignore_ascii_case(&candidate.label))
                    });
                    if !already_present
                        && save_provider_account(&state_cl, &candidate, external)
                            .await
                            .is_ok()
                    {
                        imported += 1;
                    }
                }

                let snap = collect_snapshot(&state_cl, gw_running, false).await;
                handle_cl.update(move |s, _| {
                    apply_snapshot_to_state(s, snap, false);
                    if imported > 0 {
                        s.push_toast(
                            format!("Discovered {imported} local provider(s)"),
                            Some(
                                "Imported into configured accounts and ready for routing."
                                    .to_string(),
                            ),
                            StatusTone::Success,
                        );
                    } else {
                        s.push_toast(
                            "Local scan complete",
                            Some(
                                "No new Ollama, LM Studio, vLLM, or env credentials detected."
                                    .to_string(),
                            ),
                            StatusTone::Neutral,
                        );
                    }
                });
            });
        }

        BackendCommand::SaveScenarios(scenarios) => {
            let mut cfg = state.current_config();
            cfg.scenarios = scenarios;
            match state.storage.save_config(&cfg, None) {
                Ok(_) => {
                    let _ = state.reload_config();
                    let snap = collect_snapshot(
                        state,
                        running_server.is_some() || *attached_external,
                        false,
                    )
                    .await;
                    handle.update(move |s, _| {
                        apply_snapshot_to_state(s, snap, false);
                        s.run_local_simulation();
                        s.push_toast(
                            "Scenario routing saved",
                            Some(
                                "Updated CCR default, background, think, and long-context routes."
                                    .to_string(),
                            ),
                            StatusTone::Success,
                        );
                    });
                }
                Err(err) => {
                    let msg = err.to_string();
                    handle.update(move |s, _| {
                        s.push_toast("Failed to save scenarios", Some(msg), StatusTone::Danger);
                    });
                }
            }
        }

        BackendCommand::UpsertRule(rule) => {
            let name = rule.name.clone();
            match state.storage.upsert_routing_rule(&rule) {
                Ok(()) => {
                    let _ = state.reload_config();
                    let snap = collect_snapshot(
                        state,
                        running_server.is_some() || *attached_external,
                        false,
                    )
                    .await;
                    handle.update(move |s, _| {
                        apply_snapshot_to_state(s, snap, false);
                        s.run_local_simulation();
                        s.push_toast(format!("Saved rule '{name}'"), None, StatusTone::Success);
                    });
                }
                Err(err) => {
                    let msg = err.to_string();
                    handle.update(move |s, _| {
                        s.push_toast("Failed to save rule", Some(msg), StatusTone::Danger);
                    });
                }
            }
        }

        BackendCommand::DeleteRule(rule_id) => match state.storage.delete_routing_rule(&rule_id) {
            Ok(_) => {
                let _ = state.reload_config();
                let snap =
                    collect_snapshot(state, running_server.is_some() || *attached_external, false)
                        .await;
                handle.update(move |s, _| {
                    apply_snapshot_to_state(s, snap, false);
                    s.run_local_simulation();
                    s.push_toast("Routing rule deleted", Some(rule_id), StatusTone::Neutral);
                });
            }
            Err(err) => {
                let msg = err.to_string();
                handle.update(move |s, _| {
                    s.push_toast("Failed to delete rule", Some(msg), StatusTone::Danger);
                });
            }
        },

        BackendCommand::SimulateRoute(input) => {
            let cfg = state.current_config();
            let decision = state.routing.simulate(&input, &cfg);
            let projected = SimulatedRouteView::from_decision(&decision);
            handle.update(move |s, _| {
                s.route_sim.last_decision = Some(projected);
            });
        }

        BackendCommand::UpsertCombo(combo) => {
            let combo_id = combo.id.clone();
            let combo_name = combo.name.clone();
            match state.storage.upsert_combo(&combo) {
                Ok(()) => {
                    let _ = state.reload_config();
                    let snap = collect_snapshot(
                        state,
                        running_server.is_some() || *attached_external,
                        false,
                    )
                    .await;
                    handle.update(move |s, _| {
                        apply_snapshot_to_state(s, snap, false);
                        s.selected_combo_id = Some(combo_id);
                        s.combo_modal.close();
                        s.push_toast(
                            format!("Saved combo '{combo_name}'"),
                            None,
                            StatusTone::Success,
                        );
                    });
                }
                Err(err) => {
                    let msg = err.to_string();
                    handle.update(move |s, _| {
                        s.combo_modal.error = Some(msg.clone());
                        s.push_toast("Failed to save combo", Some(msg), StatusTone::Danger);
                    });
                }
            }
        }

        BackendCommand::DeleteCombo(combo_id) => match state.storage.delete_combo(&combo_id) {
            Ok(_) => {
                let _ = state.reload_config();
                let snap =
                    collect_snapshot(state, running_server.is_some() || *attached_external, false)
                        .await;
                handle.update(move |s, _| {
                    apply_snapshot_to_state(s, snap, false);
                    if s.selected_combo_id.as_deref() == Some(combo_id.as_str()) {
                        s.selected_combo_id = s.config.combos.first().map(|c| c.id.clone());
                    }
                    s.push_toast("Combo deleted", Some(combo_id), StatusTone::Neutral);
                });
            }
            Err(err) => {
                let msg = err.to_string();
                handle.update(move |s, _| {
                    s.push_toast("Failed to delete combo", Some(msg), StatusTone::Danger);
                });
            }
        },

        BackendCommand::ApplyPreset(preset_id) => {
            let mut cfg = state.current_config();
            match apply_preset_to_config(&mut cfg, &preset_id) {
                Ok(preset) => match state.storage.save_config(&cfg, None) {
                    Ok(_) => {
                        let _ = state.reload_config();
                        let snap = collect_snapshot(
                            state,
                            running_server.is_some() || *attached_external,
                            false,
                        )
                        .await;
                        handle.update(move |s, _| {
                            apply_snapshot_to_state(s, snap, false);
                            s.run_local_simulation();
                            s.push_toast(
                                format!("Applied preset '{}'", preset.name),
                                Some(preset.description),
                                StatusTone::Success,
                            );
                        });
                    }
                    Err(err) => {
                        let msg = err.to_string();
                        handle.update(move |s, _| {
                            s.push_toast("Failed to persist preset", Some(msg), StatusTone::Danger);
                        });
                    }
                },
                Err(err) => {
                    let msg = err.to_string();
                    handle.update(move |s, _| {
                        s.push_toast("Preset error", Some(msg), StatusTone::Danger);
                    });
                }
            }
        }

        BackendCommand::SetupAgent {
            changes,
            live,
            agent_id,
            dry_run,
            model,
        } => {
            let base_url = state.gateway_base_url();
            let cfg = state.current_config();
            let batch = !changes.is_empty();
            // All targets in one save share the same account and discovery snapshot.
            let choices = ur_providers::configured_model_providers(&cfg.providers, |a| {
                state.discovered_models(a)
            });
            let valid_target = |target: &str| {
                target.split_once('/').is_some_and(|(provider, model)| {
                    choices.iter().any(|choice| {
                        choice.id == provider
                            && crate::views::agents::setup_target(choice, model).is_some()
                    })
                })
            };
            if !changes
                .added
                .iter()
                .map(String::as_str)
                .chain(model.as_deref())
                .all(valid_target)
            {
                handle.update(move |s, _| {
                    s.agent_setup_pending = false;
                    s.agent_setup_feedback = Some(AgentSetupFeedback {
                        agent_id,
                        message: "This model is no longer available. Choose another model.".into(),
                        tone: StatusTone::Danger,
                        preview: None,
                    });
                });
                return;
            }
            let api_key = cfg
                .server
                .api_key
                .filter(|k| !k.trim().is_empty())
                .unwrap_or_else(|| "ur-local-key".to_string());
            let base_url_for_detect = base_url.clone();
            let api_key_for_detect = api_key.clone();
            let result_id = agent_id.clone();
            let result_model = model.clone();
            let base_url = if live {
                format!("{base_url}/agent/{agent_id}")
            } else {
                base_url
            };

            let res = tokio::task::spawn_blocking(move || {
                let patch = if batch && let Some(target) = model.as_deref() {
                    ur_agents::apply_model_changes(
                        &agent_id, &base_url, &api_key, target, dry_run, &changes,
                    )
                } else {
                    apply_agent_config(&agent_id, &base_url, &api_key, model.as_deref(), dry_run)
                };
                let agents = detect_agent_rows(&base_url_for_detect, &api_key_for_detect);
                (patch, agents)
            })
            .await;

            let saved_in_router = if !dry_run && matches!(&res, Ok((Ok(_), _))) {
                result_model.as_deref().map(|model| {
                    save_agent_target(&state.storage, &result_id, model)?;
                    state.storage.kv_set(
                        &format!("desktop.live-route.{result_id}"),
                        if live { "scoped" } else { "off" },
                    )
                })
            } else {
                None
            };
            handle.update(move |s, _| {
                s.agent_setup_pending = false;
                let patch = match res {
                    Ok((patch, agents)) => {
                        s.agents = agents;
                        patch.map_err(|err| err.to_string())
                    }
                    Err(err) => Err(err.to_string()),
                };
                let (message, tone, preview) = match patch {
                    Ok(patch) if dry_run => (
                        format!("Preview of {}", patch.target_path.display()),
                        StatusTone::Info,
                        Some(patch),
                    ),
                    Ok(patch) => {
                        if let Some(model) = result_model.as_deref() {
                            s.saved_agent_targets.insert(result_id.clone(), model.to_string());
                            s.remember_saved_agent_model(model);
                        }
                        let mut message = if batch {
                            s.model_changes.remove(&result_id);
                            "Reload the agent to see the updated model list.".to_string()
                        } else if live && result_model.is_some() {
                            format!("Saved {}. Reload once to connect. Later saves take effect on the next request.", result_model.as_deref().unwrap_or_default())
                        } else {
                            format!("Saved {} to {}. Start a new agent session to use it.", result_model.as_deref().unwrap_or("the configuration"), patch.target_path.display())
                        };
                        if saved_in_router.is_some_and(|result| result.is_err()) {
                            message.push_str(" The agent file was saved, but the router could not remember this selection.");
                        }
                        (
                            message,
                            StatusTone::Success,
                            None,
                        )
                    }
                    Err(err) => (err, StatusTone::Danger, None),
                };
                s.agent_setup_feedback = Some(AgentSetupFeedback {
                    agent_id: result_id,
                    message,
                    tone,
                    preview,
                });
            });
        }

        BackendCommand::SaveResilience(resilience) => {
            let mut cfg = state.current_config();
            cfg.resilience = resilience;
            match state.storage.save_config(&cfg, None) {
                Ok(_) => {
                    let _ = state.reload_config();
                    let snap = collect_snapshot(
                        state,
                        running_server.is_some() || *attached_external,
                        false,
                    )
                    .await;
                    handle.update(move |s, _| {
                        apply_snapshot_to_state(s, snap, false);
                        s.push_toast(
                            "Resilience settings saved",
                            Some(
                                "Circuit breaker, cooldown, and token-saver policies updated."
                                    .to_string(),
                            ),
                            StatusTone::Success,
                        );
                    });
                }
                Err(err) => {
                    let msg = err.to_string();
                    handle.update(move |s, _| {
                        s.push_toast("Failed to save resilience", Some(msg), StatusTone::Danger);
                    });
                }
            }
        }

        BackendCommand::SaveVirtualModels(virtual_models) => {
            let mut cfg = state.current_config();
            cfg.virtual_models = virtual_models;
            match state.storage.save_config(&cfg, None) {
                Ok(_) => {
                    let _ = state.reload_config();
                    let snap = collect_snapshot(
                        state,
                        running_server.is_some() || *attached_external,
                        false,
                    )
                    .await;
                    handle.update(move |s, _| {
                        apply_snapshot_to_state(s, snap, false);
                        s.push_toast(
                            "Virtual models updated",
                            Some(
                                "Fusion, vision bridge, search, and archive settings saved."
                                    .to_string(),
                            ),
                            StatusTone::Success,
                        );
                    });
                }
                Err(err) => {
                    let msg = err.to_string();
                    handle.update(move |s, _| {
                        s.push_toast(
                            "Failed to save virtual models",
                            Some(msg),
                            StatusTone::Danger,
                        );
                    });
                }
            }
        }

        BackendCommand::CreateApiKey {
            name,
            rpm_limit,
            daily_budget_usd,
        } => {
            let raw_b = Uuid::new_v4().simple().to_string();
            let plaintext = format!("ur_sk_{}{}", Uuid::new_v4().simple(), &raw_b[..12]);
            let mut policy = ApiKeyPolicy::new_from_secret(name.clone(), &plaintext);
            policy.rpm_limit = rpm_limit;
            policy.daily_budget_usd = daily_budget_usd;

            match state.storage.upsert_api_key(&policy) {
                Ok(()) => {
                    let _ = state.reload_config();
                    let api_keys = load_api_key_summaries(state);
                    handle.update(move |s, _| {
                        s.api_keys = api_keys;
                        s.create_key_modal.revealed_secret = Some(plaintext);
                        s.push_toast(
                            format!("Issued API key '{name}'"),
                            Some("Copy the secret now — it will only be shown once.".to_string()),
                            StatusTone::Success,
                        );
                    });
                }
                Err(err) => {
                    let msg = err.to_string();
                    handle.update(move |s, _| {
                        s.push_toast("Failed to create API key", Some(msg), StatusTone::Danger);
                    });
                }
            }
        }

        BackendCommand::DeleteApiKey(key_id) => match state.storage.delete_api_key(&key_id) {
            Ok(_) => {
                let _ = state.reload_config();
                let api_keys = load_api_key_summaries(state);
                handle.update(move |s, _| {
                    s.api_keys = api_keys;
                    s.push_toast("API key revoked", Some(key_id), StatusTone::Neutral);
                });
            }
            Err(err) => {
                let msg = err.to_string();
                handle.update(move |s, _| {
                    s.push_toast("Failed to revoke API key", Some(msg), StatusTone::Danger);
                });
            }
        },

        BackendCommand::SearchArchive(query) => {
            let storage = state.storage.clone();
            let res =
                tokio::task::spawn_blocking(move || storage.search_context_archive(&query, 50))
                    .await;
            match res {
                Ok(Ok(hits)) => {
                    handle.update(move |s, _| {
                        s.archive_hits = hits;
                    });
                }
                Ok(Err(err)) => {
                    let msg = err.to_string();
                    handle.update(move |s, _| {
                        s.push_toast("Archive search error", Some(msg), StatusTone::Warning);
                    });
                }
                Err(join_err) => {
                    let msg = join_err.to_string();
                    handle.update(move |s, _| {
                        s.push_toast("Archive search interrupted", Some(msg), StatusTone::Warning);
                    });
                }
            }
        }

        BackendCommand::SaveRawConfigJson(raw_json) => {
            let prev_cfg = state.current_config();
            match state.storage.import_config_json(&raw_json) {
                Ok(saved) => {
                    let _ = state.reload_config();
                    let endpoint_changed = prev_cfg.server.host != saved.config.server.host
                        || prev_cfg.server.port != saved.config.server.port;

                    if endpoint_changed && running_server.is_some() {
                        if let Some(old_srv) = running_server.take() {
                            let _ = old_srv.stop().await;
                        }
                        match start_server(
                            state.clone(),
                            &saved.config.server.host,
                            saved.config.server.port,
                        )
                        .await
                        {
                            Ok(new_srv) => {
                                *running_server = Some(new_srv);
                                *attached_external = false;
                            }
                            Err(err) => {
                                tracing::warn!(error = %err, "failed to rebind gateway on updated port");
                            }
                        }
                    }

                    let snap = collect_snapshot(
                        state,
                        running_server.is_some() || *attached_external,
                        endpoint_changed,
                    )
                    .await;
                    handle.update(move |s, _| {
                        apply_snapshot_to_state(s, snap, false);
                        s.settings_dirty = false;
                        s.settings_error = None;
                        s.run_local_simulation();
                        s.push_toast(
                            "Configuration saved",
                            Some(format!("Revision {}", saved.revision)),
                            StatusTone::Success,
                        );
                    });
                }
                Err(err) => {
                    let msg = err.to_string();
                    handle.update(move |s, _| {
                        s.settings_error = Some(msg.clone());
                        s.push_toast("Invalid configuration JSON", Some(msg), StatusTone::Danger);
                    });
                }
            }
        }

        BackendCommand::ImportCcrConfig(path_opt) => {
            let raw_path = path_opt
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("~/.claude-code-router/config.json")
                .to_string();
            let expanded = expand_tilde(&raw_path);

            let read_res = tokio::task::spawn_blocking(move || {
                let content = std::fs::read_to_string(&expanded)
                    .map_err(|e| format!("Could not read '{}': {e}", expanded.display()))?;
                import_ccr_config(&content)
                    .map(|cfg| (cfg, expanded))
                    .map_err(|e| e.to_string())
            })
            .await;

            match read_res {
                Ok(Ok((imported, source_path))) => {
                    let mut merged = state.current_config();
                    let mut added_providers = 0usize;
                    for acct in imported.providers {
                        if !merged.providers.iter().any(|p| p.id == acct.id) {
                            merged.providers.push(acct);
                            added_providers += 1;
                        }
                    }
                    if imported.scenarios.default.is_some() {
                        merged.scenarios.default = imported.scenarios.default;
                    }
                    if imported.scenarios.background.is_some() {
                        merged.scenarios.background = imported.scenarios.background;
                    }
                    if imported.scenarios.think.is_some() {
                        merged.scenarios.think = imported.scenarios.think;
                    }
                    if imported.scenarios.long_context.is_some() {
                        merged.scenarios.long_context = imported.scenarios.long_context;
                    }
                    if imported.scenarios.web_search.is_some() {
                        merged.scenarios.web_search = imported.scenarios.web_search;
                    }
                    if imported.scenarios.image.is_some() {
                        merged.scenarios.image = imported.scenarios.image;
                    }
                    if imported.scenarios.custom_router_path.is_some() {
                        merged.scenarios.custom_router_path = imported.scenarios.custom_router_path;
                    }

                    match state.storage.save_config(&merged, None) {
                        Ok(_) => {
                            let _ = state.reload_config();
                            let snap = collect_snapshot(
                                state,
                                running_server.is_some() || *attached_external,
                                false,
                            )
                            .await;
                            handle.update(move |s, _| {
                                apply_snapshot_to_state(s, snap, false);
                                s.run_local_simulation();
                                s.push_toast(
                                    "CCR config imported",
                                    Some(format!(
                                        "Merged {added_providers} provider(s) and scenarios from {}",
                                        source_path.display()
                                    )),
                                    StatusTone::Success,
                                );
                            });
                        }
                        Err(err) => {
                            let msg = err.to_string();
                            handle.update(move |s, _| {
                                s.push_toast("CCR save failed", Some(msg), StatusTone::Danger);
                            });
                        }
                    }
                }
                Ok(Err(err_msg)) => {
                    handle.update(move |s, _| {
                        s.push_toast("CCR import failed", Some(err_msg), StatusTone::Danger);
                    });
                }
                Err(join_err) => {
                    let msg = join_err.to_string();
                    handle.update(move |s, _| {
                        s.push_toast("CCR import error", Some(msg), StatusTone::Danger);
                    });
                }
            }
        }

        BackendCommand::ResetCircuit(target_id) => {
            let cfg = state.current_config();
            state.routing.resilience().reset_account(&target_id);
            state.routing.resilience().reset_circuit(&target_id);
            if let Some(acct) = cfg.providers.iter().find(|p| p.id == target_id) {
                state.routing.resilience().reset_circuit(&acct.provider_id);
            }
            let health = state.routing.resilience().health_snapshots(&cfg.providers);
            let mut status = state.status_snapshot();
            status.running = running_server.is_some() || *attached_external;
            handle.update(move |s, _| {
                s.health = health;
                s.status = status;
                s.push_toast(
                    "Circuit breaker reset",
                    Some(format!(
                        "Cleared failure streak and cooldown for {target_id}"
                    )),
                    StatusTone::Success,
                );
            });
        }

        BackendCommand::StartOAuth {
            provider_id,
            attempt,
            mut cancelled,
        } => {
            let handle = handle.clone();
            let client = state.http_client.clone();
            tokio::spawn(async move {
                let result = tokio::select! {
                    biased;
                    _ = cancelled.changed() => return,
                    result = async {
                        let spec = ProviderRegistry::global().get(&provider_id)
                            .ok_or_else(|| ur_core::UrError::provider_not_found(&provider_id))?;
                        match OAuthLoginFlow::for_provider(spec) {
                            Some(OAuthLoginFlow::Browser) => {
                                let redirect = default_redirect_uri(spec);
                                crate::oauth::browser_login(&client, spec, &redirect, |url| {
                                    show_oauth_url(&handle, attempt, url, None);
                                }).await
                            }
                            Some(OAuthLoginFlow::DeviceCode | OAuthLoginFlow::BrowserPolling) => {
                                let device = start_device_code_flow(&client, spec).await?;
                                let url = device.verification_uri_complete.clone()
                                    .unwrap_or_else(|| device.verification_uri.clone());
                                if !url::Url::parse(&url).is_ok_and(|u| u.scheme() == "https" && u.host_str().is_some()) {
                                    return Err(ur_core::UrError::auth("Provider returned an invalid sign-in URL"));
                                }
                                let user_code = (!device.user_code.is_empty()).then(|| device.user_code.clone());
                                show_oauth_url(&handle, attempt, url, user_code);
                                poll_device_code_token(&client, spec, &device).await
                            }
                            None => Err(ur_core::UrError::auth("This provider has no compatible desktop sign-in configuration")),
                        }
                    } => result,
                };
                handle.update(move |s, _| {
                    if !s.add_provider_modal.matches_oauth(attempt) {
                        return;
                    }
                    match result {
                        Ok(token) => {
                            let account_id = s
                                .selected_provider_id
                                .as_ref()
                                .filter(|id| {
                                    s.config
                                        .providers
                                        .iter()
                                        .any(|a| &a.id == *id && a.provider_id == provider_id)
                                })
                                .cloned();
                            s.send_cmd(BackendCommand::CompleteOAuth {
                                label: s.add_provider_modal.label_edit.text.trim().to_owned(),
                                provider_id,
                                account_id,
                                attempt,
                                cancelled,
                                token: Box::new(token),
                            });
                        }
                        Err(err) => {
                            s.add_provider_modal.clear_oauth();
                            s.add_provider_modal.error = Some(err.to_string());
                        }
                    }
                });
            });
        }

        BackendCommand::CompleteOAuth {
            label,
            provider_id,
            account_id,
            attempt,
            cancelled,
            token,
        } => {
            if *cancelled.borrow() {
                return;
            }
            let Some(spec) = ProviderRegistry::global().get(&provider_id) else {
                return;
            };
            let id = account_id.unwrap_or_else(|| format!("acct-{}-{}", spec.id, Uuid::new_v4()));
            let mut account = state
                .storage
                .get_provider_account(&id)
                .ok()
                .flatten()
                .unwrap_or_else(|| ProviderAccountConfig {
                    id,
                    provider_id: spec.id.clone(),
                    label: format!("{} (OAuth)", spec.name),
                    ..Default::default()
                });
            if !label.is_empty() {
                account.label = label;
            }
            account.oauth_expires_at = None;
            account.oauth_refresh_token = None;
            account
                .extra_headers
                .retain(|k, _| !k.eq_ignore_ascii_case("ChatGPT-Account-Id"));
            apply_token_to_account(&mut account, &token);
            let duplicate = state.current_config().providers.iter().any(|other| {
                other.id != account.id
                    && other.provider_id == provider_id
                    && (other.oauth_access_token == account.oauth_access_token
                        || account
                            .extra_headers
                            .get("ChatGPT-Account-Id")
                            .is_some_and(|id| {
                                other.extra_headers.get("ChatGPT-Account-Id") == Some(id)
                            }))
            });
            let saved = if duplicate {
                Err("This account is already connected. Choose a different account in the browser or reconnect the existing one.".to_string())
            } else {
                save_provider_account(state, &account, *attached_external).await
            };
            let name = spec.name.clone();
            let snapshot = if saved.is_ok() {
                Some(
                    collect_snapshot(state, running_server.is_some() || *attached_external, false)
                        .await,
                )
            } else {
                None
            };
            handle.update(move |s, _| {
                if let Some(snap) = snapshot {
                    apply_snapshot_to_state(s, snap, false);
                }
                if s.add_provider_modal.matches_oauth(attempt) {
                    match saved {
                        Ok(()) => {
                            if let Some(level) = s.add_provider_modal.effort.take() {
                                s.send_cmd(BackendCommand::SetAccountEffort(
                                    account.id.clone(),
                                    level,
                                ));
                            }
                            s.add_provider_modal.close();
                            s.send_cmd(BackendCommand::RefreshQuotas);
                            s.push_toast(format!("Connected {name}"), None, StatusTone::Success);
                        }
                        Err(err) => {
                            s.add_provider_modal.clear_oauth();
                            s.add_provider_modal.error = Some(err);
                        }
                    }
                }
            });
        }
    }
}

fn show_oauth_url(handle: &AppHandle<AppState>, attempt: Uuid, url: String, code: Option<String>) {
    handle.update(move |s, tx| {
        if s.add_provider_modal.matches_oauth(attempt) {
            s.add_provider_modal.oauth_url = Some(url.clone());
            s.add_provider_modal.oauth_code = code;
            let _ = tx.open_url(&url);
        }
    });
}

async fn save_provider_account(
    state: &GatewayState,
    account: &ProviderAccountConfig,
    attached_external: bool,
) -> Result<(), String> {
    if attached_external {
        // The running daemon owns its active routing config and reloads it via this API.
        let url = format!("{}/api/v1/providers/accounts", state.gateway_base_url());
        let mut payload = serde_json::json!(account);
        // An explicit empty value clears the model list or endpoint override.
        payload["models"] = serde_json::json!(account.models);
        payload["refresh_models"] = serde_json::json!(false);
        payload["base_url_override"] =
            serde_json::json!(account.base_url_override.as_deref().unwrap_or_default());
        state
            .http_client
            .post(url)
            .json(&payload)
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map(|_| ())
            .map_err(|err| err.to_string())
    } else {
        state
            .storage
            .upsert_provider_account(account)
            .map_err(|err| err.to_string())
    }?;
    state.reload_config().map_err(|err| err.to_string())?;
    if account.enabled {
        let state = state.clone();
        let account = account.clone();
        tokio::spawn(async move {
            state.refresh_provider_models(&account).await;
        });
    }
    Ok(())
}

// ── Snapshot Collection & Helpers ──────────────────────────────────────────────

async fn collect_snapshot(
    state: &GatewayState,
    gateway_running: bool,
    detect_agents: bool,
) -> GatewaySnapshot {
    let storage = state.storage.clone();
    let base_url = state.gateway_base_url();
    let cfg_fallback = state.current_config();
    let api_key_for_snippets = cfg_fallback
        .server
        .api_key
        .clone()
        .filter(|k| !k.trim().is_empty())
        .unwrap_or_else(|| "ur-local-key".to_string());

    let db_bundle = tokio::task::spawn_blocking(move || {
        let (config, revision) = match storage.load_config_with_revision() {
            Ok(snap) => (snap.config, snap.revision),
            Err(_) => (cfg_fallback, String::new()),
        };
        let usage = storage.get_usage_summary(1).ok();
        let timeseries = storage.get_timeseries_buckets(24).unwrap_or_default();
        let logs = storage
            .list_request_logs(MAX_UI_LOGS, 0, None, None)
            .unwrap_or_default();
        let mut log_details = HashMap::new();
        for entry in logs.iter().take(40) {
            if let Ok(Some(detail)) = storage.get_request_log_detail(&entry.id) {
                log_details.insert(entry.id.clone(), detail);
            }
        }
        let api_keys = storage
            .list_api_keys()
            .map(|records| records.into_iter().map(UiKeySummary::from).collect())
            .unwrap_or_default();
        let agents = if detect_agents {
            Some(detect_agent_rows(&base_url, &api_key_for_snippets))
        } else {
            None
        };
        let (saved_agent_targets, last_saved_agent_target) = if detect_agents {
            let (targets, last) = load_saved_agent_targets(&storage);
            (Some(targets), last)
        } else {
            (None, None)
        };
        (
            config,
            revision,
            usage,
            timeseries,
            logs,
            log_details,
            api_keys,
            agents,
            saved_agent_targets,
            last_saved_agent_target,
        )
    })
    .await;

    let (
        config,
        revision,
        usage_opt,
        timeseries,
        logs,
        log_details,
        api_keys,
        agents_opt,
        saved_agent_targets,
        last_saved_agent_target,
    ) = match db_bundle {
        Ok(b) => b,
        Err(_) => (
            state.current_config(),
            String::new(),
            None,
            Vec::new(),
            Vec::new(),
            HashMap::new(),
            Vec::new(),
            None,
            None,
            None,
        ),
    };

    let health = state
        .routing
        .resilience()
        .health_snapshots(&config.providers);
    let mut status = state.status_snapshot();
    status.running = gateway_running;

    let account_efforts = config
        .providers
        .iter()
        .filter_map(|a| {
            state
                .storage
                .kv_get(&format!("reasoning.account.{}", a.id))
                .ok()
                .flatten()
                .map(|level| (a.id.clone(), level))
        })
        .collect();
    let discovered_models = config
        .providers
        .iter()
        .filter_map(|account| {
            state
                .discovered_models(account)
                .map(|models| (account.id.clone(), models))
        })
        .collect();

    GatewaySnapshot {
        config,
        revision,
        status,
        health,
        usage: usage_opt,
        timeseries,
        logs,
        log_details,
        api_keys,
        agents: agents_opt.unwrap_or_default(),
        saved_agent_targets,
        last_saved_agent_target,
        discovered_models,
        account_efforts,
        gateway_running,
    }
}

fn apply_snapshot_to_state(s: &mut AppState, snap: GatewaySnapshot, initial: bool) {
    s.gateway_running = snap.gateway_running;
    s.status = snap.status;
    s.discovered_models = snap.discovered_models;
    s.account_efforts = snap.account_efforts;
    s.apply_gateway_config(snap.config, snap.revision);
    s.health = snap.health;
    if let Some(usage) = snap.usage {
        s.usage = usage;
    }
    s.timeseries = snap.timeseries;
    if !s.logs_paused || initial {
        s.logs = snap.logs;
        s.log_details.retain(|id, _| {
            s.selected_log_id.as_ref() == Some(id) || s.logs.iter().any(|log| &log.id == id)
        });
        for (k, v) in snap.log_details {
            s.log_details.insert(k, v);
        }
        if let Some(sel) = s.selected_log_id.clone() {
            s.select_log(sel);
        } else if let Some(first_id) = s.logs.first().map(|l| l.id.clone()) {
            s.select_log(first_id);
        }
    }
    s.api_keys = snap.api_keys;
    if !snap.agents.is_empty() {
        s.agents = snap.agents;
    }
    let mut should_hydrate = false;
    let mut last_target = None;
    if let Some(targets) = snap.saved_agent_targets {
        s.saved_agent_targets = targets;
        should_hydrate = true;
    }
    if let Some(last) = snap.last_saved_agent_target {
        should_hydrate = true;
        if !last.is_empty() {
            last_target = Some(last);
        }
    }
    if should_hydrate {
        s.hydrate_agent_selection(last_target.as_deref());
    }
    if initial {
        s.live_rps.set_instant("0.0 req/s");
        s.live_tps.set_instant("0 tok/s");
        if s.selected_combo_id.is_none() {
            s.selected_combo_id = s.config.combos.first().map(|c| c.id.clone());
        }
        s.run_local_simulation();
    }
}

/// KV key for the last successfully saved agent target, used to prefill the
/// model pickers on startup even when no agent is currently selected.
const LAST_AGENT_TARGET_KEY: &str = "desktop.last-agent-target";

fn agent_target_key(id: &str) -> String {
    format!("desktop.agent-target.{id}")
}

fn save_agent_target(storage: &Storage, id: &str, model: &str) -> ur_core::UrResult<()> {
    storage.kv_set(&agent_target_key(id), model)?;
    storage.kv_set(LAST_AGENT_TARGET_KEY, model)
}

fn load_saved_agent_targets(storage: &Storage) -> (HashMap<String, String>, Option<String>) {
    let targets = all_agents()
        .iter()
        .filter_map(|spec| {
            storage
                .kv_get(&agent_target_key(spec.id))
                .ok()
                .flatten()
                .map(|target| (spec.id.to_string(), target))
        })
        .collect();
    let last = storage.kv_get(LAST_AGENT_TARGET_KEY).ok().flatten();
    (targets, last)
}

fn detect_agent_rows(base_url: &str, api_key: &str) -> Vec<AgentRowView> {
    let detected = detect_installed_agents_for_gateway(base_url);
    let specs = all_agents();
    specs
        .iter()
        .map(|spec| {
            if let Some(det) = detected.iter().find(|d| d.id == spec.id) {
                AgentRowView::from_detected(spec, det, base_url, api_key)
            } else {
                AgentRowView::from_spec(spec, base_url, api_key)
            }
        })
        .collect()
}

fn load_api_key_summaries(state: &GatewayState) -> Vec<UiKeySummary> {
    state
        .storage
        .list_api_keys()
        .map(|records| records.into_iter().map(UiKeySummary::from).collect())
        .unwrap_or_default()
}

fn compute_throughput_labels(window: &mut VecDeque<(Instant, u64)>) -> (String, String) {
    let cutoff = Instant::now() - Duration::from_secs_f64(TELEMETRY_WINDOW_SECS);
    while let Some(&(ts, _)) = window.front() {
        if ts < cutoff {
            window.pop_front();
        } else {
            break;
        }
    }

    let reqs = window.len() as f64;
    let toks: u64 = window.iter().map(|(_, t)| *t).sum();
    let rps = reqs / TELEMETRY_WINDOW_SECS;
    let tps = (toks as f64) / TELEMETRY_WINDOW_SECS;

    let rps_str = format!("{rps:.1} req/s");
    let tps_str = if tps >= 1_000.0 {
        format!("{:.1}k tok/s", tps / 1_000.0)
    } else {
        format!("{tps:.0} tok/s")
    };
    (rps_str, tps_str)
}

fn health_probe_url(host: &str, port: u16) -> String {
    let probe_host = if host == "0.0.0.0" || host == "::" || host.trim().is_empty() {
        "127.0.0.1"
    } else {
        host.trim()
    };
    format!("http://{probe_host}:{port}/health")
}

async fn probe_external_gateway(client: &reqwest::Client, url: &str) -> bool {
    match client
        .get(url)
        .timeout(Duration::from_millis(800))
        .send()
        .await
    {
        Ok(resp) => resp.status().is_success(),
        Err(_) => false,
    }
}

fn expand_tilde(path: &str) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/")
        && let Some(home) = dirs::home_dir()
    {
        return home.join(rest);
    }
    PathBuf::from(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_agent_targets_round_trip_through_kv() {
        let storage = Storage::open_in_memory().expect("in-memory storage");
        save_agent_target(&storage, "pi", "workbuddy/kimi-k3.2-flash").expect("save target");

        assert_eq!(
            storage.kv_get(&agent_target_key("pi")).unwrap().as_deref(),
            Some("workbuddy/kimi-k3.2-flash")
        );
        let (targets, last) = load_saved_agent_targets(&storage);
        assert_eq!(
            targets.get("pi").map(String::as_str),
            Some("workbuddy/kimi-k3.2-flash")
        );
        assert_eq!(last.as_deref(), Some("workbuddy/kimi-k3.2-flash"));
    }

    #[test]
    fn load_saved_agent_targets_ignores_unknown_agent_keys() {
        let storage = Storage::open_in_memory().expect("in-memory storage");
        storage
            .kv_set("desktop.agent-target.not-a-real-agent", "workbuddy/ghost")
            .unwrap();

        let (targets, last) = load_saved_agent_targets(&storage);

        assert!(targets.is_empty());
        assert!(last.is_none());
    }

    #[test]
    fn apply_snapshot_hydrates_saved_setup_from_startup_data() {
        let gateway = GatewayState::in_memory(UltimateConfig::default()).expect("gateway state");
        let mut state = AppState::new();
        let spec = ur_agents::find_agent("opencode").expect("opencode spec");
        let mut row = AgentRowView::from_spec(spec, &state.gateway_base_url(), "ur-local-key");
        row.installed = true;
        row.configured_for_ur = true;
        let mut saved = HashMap::new();
        saved.insert(
            "opencode".to_string(),
            "workbuddy/kimi-k3.2-flash".to_string(),
        );
        let snap = GatewaySnapshot {
            config: UltimateConfig::default(),
            revision: String::new(),
            status: gateway.status_snapshot(),
            health: Vec::new(),
            usage: None,
            timeseries: Vec::new(),
            logs: Vec::new(),
            log_details: HashMap::new(),
            api_keys: Vec::new(),
            agents: vec![row],
            saved_agent_targets: Some(saved),
            last_saved_agent_target: Some("workbuddy/kimi-k3.2-flash".to_string()),
            discovered_models: HashMap::new(),
            account_efforts: HashMap::new(),
            gateway_running: false,
        };

        apply_snapshot_to_state(&mut state, snap, true);

        assert_eq!(
            state
                .saved_agent_targets
                .get("opencode")
                .map(String::as_str),
            Some("workbuddy/kimi-k3.2-flash")
        );
        assert_eq!(state.selected_agent_id.as_deref(), Some("opencode"));
        assert_eq!(
            state.agent_model_selection.provider_id.as_deref(),
            Some("workbuddy")
        );
        assert_eq!(
            state.agent_model_selection.model_id.as_deref(),
            Some("kimi-k3.2-flash")
        );
        assert_eq!(
            state.last_saved_agent_model.provider_id.as_deref(),
            Some("workbuddy")
        );
        assert_eq!(
            state.last_saved_agent_model.model_id.as_deref(),
            Some("kimi-k3.2-flash")
        );
    }
}
