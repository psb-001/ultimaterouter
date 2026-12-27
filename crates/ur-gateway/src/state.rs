//! Shared thread-safe gateway runtime state, lifecycle management, API key policy
//! enforcement, and Axum HTTP server startup/graceful shutdown (`start_server`).

use std::collections::{HashMap, VecDeque};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::net::SocketAddr;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use chrono::{DateTime, NaiveDate, Utc};
use indexmap::IndexMap;
use parking_lot::RwLock;
use tokio::net::TcpListener;
use tokio::sync::{broadcast, watch};
use tokio::task::JoinHandle;
use ur_core::{
    ApiKeyPolicy, AuthKind, Capability, CircuitState, GatewayStatus, LiveEvent,
    ProviderAccountConfig, ProviderCategory, UltimateConfig, UrError, UrResult, WireFormat,
};
use ur_providers::{
    ConnectionTestResult, DynamicProviderRegistry, ProviderSpec, infer_custom_provider_spec,
    test_provider_connection,
};
use ur_routing::RoutingEngine;
use ur_storage::Storage;
use ur_translators::ThinkingSignatureCache;

use crate::router::build_router;

/// Default capacity of the real-time `LiveEvent` broadcast channel.
const EVENT_CHANNEL_CAPACITY: usize = 512;

/// Maximum number of recent A2A tasks retained in memory.
const MAX_A2A_TASKS: usize = 512;

/// RAII guard tracking active in-flight requests on [`GatewayState`].
#[derive(Debug)]
pub struct InflightRequestGuard {
    active_requests: Arc<AtomicU64>,
}

impl Drop for InflightRequestGuard {
    fn drop(&mut self) {
        self.active_requests.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Shared, cheaply-cloneable (`Clone + Send + Sync`) state for the Ultimate Router gateway.
#[derive(Clone)]
pub struct GatewayState {
    pub storage: Storage,
    pub config: Arc<RwLock<UltimateConfig>>,
    pub providers: Arc<DynamicProviderRegistry>,
    pub routing: Arc<RoutingEngine>,
    pub http_client: reqwest::Client,
    pub events_tx: broadcast::Sender<LiveEvent>,
    pub thinking_cache: Arc<ThinkingSignatureCache>,
    pub started_at: DateTime<Utc>,
    pub shutdown_tx: Option<watch::Sender<bool>>,

    // Runtime counters & policy tracking
    active_requests: Arc<AtomicU64>,
    total_requests: Arc<AtomicU64>,
    bound_addr: Arc<RwLock<Option<SocketAddr>>>,
    api_key_rpm: Arc<RwLock<HashMap<String, VecDeque<DateTime<Utc>>>>>,
    api_key_daily_spend: Arc<RwLock<HashMap<String, (NaiveDate, f64)>>>,
    a2a_tasks: Arc<RwLock<HashMap<String, serde_json::Value>>>,
}

impl std::fmt::Debug for GatewayState {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GatewayState")
            .field("storage", &self.storage)
            .field("started_at", &self.started_at)
            .field(
                "active_requests",
                &self.active_requests.load(Ordering::Relaxed),
            )
            .field(
                "total_requests",
                &self.total_requests.load(Ordering::Relaxed),
            )
            .finish()
    }
}

impl GatewayState {
    /// Open a persistent file-backed SQLite database at `db_path`, hydrate configuration,
    /// initialize the routing engine, provider catalog, and HTTP client.
    pub fn open(db_path: &Path) -> UrResult<Self> {
        let storage = Storage::open(db_path)?;
        let mut config = storage.load_config()?;
        migrate_opencode_free_defaults(&storage, &mut config)?;
        Self::from_storage(storage, config)
    }

    /// Create an isolated in-memory [`GatewayState`] pre-populated with `config`
    /// (synchronizing accounts, combos, rules, profiles, and API keys cleanly into storage).
    pub fn in_memory(config: UltimateConfig) -> UrResult<Self> {
        let storage = Storage::open_in_memory()?;
        storage.save_config(&config, None)?;
        let hydrated = storage.load_config()?;
        Self::from_storage(storage, hydrated)
    }

    /// Assemble a [`GatewayState`] from an already-opened [`Storage`] and loaded [`UltimateConfig`].
    pub fn from_storage(storage: Storage, config: UltimateConfig) -> UrResult<Self> {
        let http_client = build_http_client(&config)?;
        let providers = Arc::new(DynamicProviderRegistry::new());
        let routing = Arc::new(RoutingEngine::new(config.resilience.clone()));
        let (events_tx, _) = broadcast::channel(EVENT_CHANNEL_CAPACITY);
        let thinking_cache = Arc::new(ThinkingSignatureCache::default());
        let persisted_total = storage.count_request_logs(None, None).unwrap_or(0);

        let state = Self {
            storage,
            config: Arc::new(RwLock::new(config.clone())),
            providers,
            routing,
            http_client,
            events_tx,
            thinking_cache,
            started_at: Utc::now(),
            shutdown_tx: None,
            active_requests: Arc::new(AtomicU64::new(0)),
            total_requests: Arc::new(AtomicU64::new(persisted_total)),
            bound_addr: Arc::new(RwLock::new(None)),
            api_key_rpm: Arc::new(RwLock::new(HashMap::new())),
            api_key_daily_spend: Arc::new(RwLock::new(HashMap::new())),
            a2a_tasks: Arc::new(RwLock::new(HashMap::new())),
        };

        state.sync_custom_providers_from_config(&config);
        Ok(state)
    }

    /// Reload configuration from persistent [`Storage`], update resilience thresholds and
    /// custom provider registrations, and broadcast [`LiveEvent::ConfigReloaded`].
    pub fn reload_config(&self) -> UrResult<UltimateConfig> {
        let fresh = self.storage.load_config()?;
        *self.config.write() = fresh.clone();
        self.routing
            .resilience()
            .update_config(fresh.resilience.clone());
        self.sync_custom_providers_from_config(&fresh);
        self.emit_event(LiveEvent::ConfigReloaded {
            timestamp: Utc::now(),
        });
        Ok(fresh)
    }

    /// Return a cloned snapshot of the currently active [`UltimateConfig`].
    pub fn current_config(&self) -> UltimateConfig {
        self.config.read().clone()
    }

    /// Build a live [`GatewayStatus`] snapshot reflecting current uptime, request counts,
    /// active/healthy provider counts, and enabled protocol endpoints.
    pub fn status_snapshot(&self) -> GatewayStatus {
        let cfg = self.current_config();
        let now = Utc::now();
        let uptime_secs = now
            .signed_duration_since(self.started_at)
            .num_seconds()
            .max(0) as u64;

        let enabled_accounts: Vec<ProviderAccountConfig> = cfg
            .providers
            .iter()
            .filter(|acc| acc.enabled)
            .cloned()
            .collect();
        let health = self
            .routing
            .resilience()
            .health_snapshots(&enabled_accounts);
        let active_providers = health.len();
        let healthy_providers = health
            .iter()
            .filter(|h| h.circuit_state != CircuitState::Open && h.cooldown_until.is_none())
            .count();

        let (host, port) = if let Some(addr) = *self.bound_addr.read() {
            (addr.ip().to_string(), addr.port())
        } else {
            (cfg.server.host.clone(), cfg.server.port)
        };

        GatewayStatus {
            running: true,
            version: env!("CARGO_PKG_VERSION").to_string(),
            host,
            port,
            uptime_secs,
            started_at: self.started_at,
            active_requests: self.active_requests.load(Ordering::Relaxed),
            total_requests: self.total_requests.load(Ordering::Relaxed),
            active_providers,
            healthy_providers,
            active_profile_id: cfg.active_profile_id,
            mcp_enabled: cfg.server.enable_mcp,
            a2a_enabled: cfg.server.enable_a2a,
        }
    }

    /// Broadcast a [`LiveEvent`] to all connected SSE / UI subscribers.
    pub fn emit_event(&self, event: LiveEvent) {
        let _ = self.events_tx.send(event);
    }

    /// Increment active & total request counters, returning an RAII guard that decrements
    /// `active_requests` when dropped.
    pub fn begin_request(&self) -> InflightRequestGuard {
        self.active_requests.fetch_add(1, Ordering::Relaxed);
        self.total_requests.fetch_add(1, Ordering::Relaxed);
        InflightRequestGuard {
            active_requests: self.active_requests.clone(),
        }
    }

    pub(crate) fn local_listener(&self) -> bool {
        self.bound_addr
            .read()
            .is_some_and(|addr| addr.ip().is_loopback())
    }

    /// Return the effective HTTP base URL for this gateway (e.g., `http://127.0.0.1:3456`).
    pub fn gateway_base_url(&self) -> String {
        if let Some(addr) = *self.bound_addr.read() {
            if addr.ip().is_unspecified() {
                return format!("http://127.0.0.1:{}", addr.port());
            }
            format!("http://{addr}")
        } else {
            let cfg = self.current_config();
            let host = if cfg.server.host == "0.0.0.0" || cfg.server.host == "::" {
                "127.0.0.1"
            } else {
                cfg.server.host.as_str()
            };
            if let Ok(ip) = host.parse::<std::net::Ipv6Addr>() {
                return format!("http://[{ip}]:{}", cfg.server.port);
            }
            format!("http://{host}:{}", cfg.server.port)
        }
    }

    /// Register any custom or unknown provider IDs referenced in `cfg.providers` into the
    /// dynamic provider registry so upstream URL/header resolution always succeeds.
    pub fn sync_custom_providers_from_config(&self, cfg: &UltimateConfig) {
        for acc in &cfg.providers {
            if self.providers.get(&acc.provider_id).is_some() {
                continue;
            }
            if let Some(spec) = synthesize_custom_spec(&acc.provider_id, Some(acc)) {
                self.providers.register_custom(spec);
            }
        }
    }

    /// Resolve a [`ProviderSpec`] from the built-in/custom registry, falling back to inferring
    /// or synthesizing a compatible spec when an account provides a `base_url_override`.
    pub fn resolve_provider_spec(
        &self,
        provider_id: &str,
        account: Option<&ProviderAccountConfig>,
    ) -> Option<ProviderSpec> {
        if let Some(spec) = self.providers.get(provider_id) {
            return Some(spec);
        }
        synthesize_custom_spec(provider_id, account)
    }

    /// Keep discovered inventory separate from the account's explicit model allowlist.
    pub fn discovered_models(&self, account: &ProviderAccountConfig) -> Option<Vec<String>> {
        let value = self.storage.kv_get(&provider_models_key(account)).ok()??;
        serde_json::from_str(&value).ok()
    }

    pub async fn refresh_provider_models(
        &self,
        account: &ProviderAccountConfig,
    ) -> ConnectionTestResult {
        let Some(spec) = self.resolve_provider_spec(&account.provider_id, Some(account)) else {
            return ConnectionTestResult {
                ok: false,
                latency_ms: 0,
                status_code: None,
                discovered_models: Vec::new(),
                message: format!("No endpoint is configured for {}", account.label),
            };
        };
        let mut result = test_provider_connection(&self.http_client, &spec, account).await;
        let authoritative_empty = result.ok
            && spec.id == "opencode"
            && account
                .base_url_override
                .as_deref()
                .is_none_or(|url| url.trim().is_empty());
        if (!result.discovered_models.is_empty() || authoritative_empty)
            && self.discovered_models(account).as_ref() != Some(&result.discovered_models)
            && self
                .storage
                .get_provider_account(&account.id)
                .ok()
                .flatten()
                .as_ref()
                == Some(account)
        {
            let models =
                serde_json::to_string(&result.discovered_models).expect("model IDs serialize");
            if let Err(err) = self.storage.kv_set(&provider_models_key(account), &models) {
                result.ok = false;
                result.message = format!("Could not save discovered models: {err}");
            } else {
                self.emit_event(LiveEvent::ConfigReloaded {
                    timestamp: Utc::now(),
                });
            }
        }
        result
    }

    /// Enforce an issued [`ApiKeyPolicy`]'s allowed models, allowed providers, RPM limit,
    /// and daily USD budget cap.
    pub(crate) fn check_destination(
        &self,
        policy: &ApiKeyPolicy,
        model: &str,
        provider: Option<&str>,
    ) -> UrResult<()> {
        if !policy.enabled {
            return Err(UrError::unauthorized("API key is disabled"));
        }

        // 1. Allowed models check
        if !policy.allowed_models.is_empty() && !model.trim().is_empty() {
            let allowed = policy
                .allowed_models
                .iter()
                .any(|pattern| model_pattern_matches(pattern, model));
            if !allowed {
                return Err(UrError::unauthorized(format!(
                    "API key '{}' is not permitted to use model '{}'",
                    policy.name, model
                )));
            }
        }

        // 2. Allowed providers check
        if !policy.allowed_providers.is_empty()
            && let Some(prov) = provider
            && !prov.trim().is_empty()
        {
            let target_canon = self
                .providers
                .get(prov)
                .map(|s| s.id)
                .unwrap_or_else(|| prov.to_string());
            let allowed = policy.allowed_providers.iter().any(|p| {
                let p_trim = p.trim();
                p_trim == "*"
                    || p_trim.eq_ignore_ascii_case(prov)
                    || p_trim.eq_ignore_ascii_case(&target_canon)
            });
            if !allowed {
                return Err(UrError::unauthorized(format!(
                    "API key '{}' is not permitted to route to provider '{}'",
                    policy.name, prov
                )));
            }
        }

        Ok(())
    }

    pub fn check_api_key_policy(
        &self,
        policy: &ApiKeyPolicy,
        model: &str,
        provider: Option<&str>,
    ) -> UrResult<()> {
        self.check_destination(policy, model, provider)?;
        self.check_request_limits(policy)
    }

    pub(crate) fn check_request_limits(&self, policy: &ApiKeyPolicy) -> UrResult<()> {
        // Per-key RPM limit check (sliding 60-second window)
        if let Some(rpm_limit) = policy.rpm_limit
            && rpm_limit > 0
        {
            let now = Utc::now();
            let cutoff = now - chrono::Duration::seconds(60);
            let mut guard = self.api_key_rpm.write();
            let window = guard.entry(policy.id.clone()).or_default();
            while let Some(&ts) = window.front() {
                if ts < cutoff {
                    window.pop_front();
                } else {
                    break;
                }
            }
            if window.len() >= rpm_limit as usize {
                let retry_after = window
                    .front()
                    .map(|oldest| {
                        let elapsed = now.signed_duration_since(*oldest).num_seconds().max(0);
                        (60 - elapsed).max(1) as u64
                    })
                    .unwrap_or(60);
                return Err(UrError::rate_limited(
                    format!(
                        "API key '{}' exceeded RPM limit of {rpm_limit} requests/minute",
                        policy.name
                    ),
                    Some(retry_after),
                ));
            }
            window.push_back(now);
        }

        // 4. Daily USD budget cap check
        if let Some(daily_cap) = policy.daily_budget_usd
            && daily_cap >= 0.0
        {
            let today = Utc::now().date_naive();
            let in_mem_spend = {
                let guard = self.api_key_daily_spend.read();
                guard
                    .get(&policy.id)
                    .filter(|(d, _)| *d == today)
                    .map(|(_, s)| *s)
                    .unwrap_or(0.0)
            };
            let stored_spend = self.storage.api_key_spend_today(&policy.id)?;
            let effective_spend = in_mem_spend.max(stored_spend);
            if effective_spend >= daily_cap {
                return Err(UrError::quota_exceeded(format!(
                    "API key '{}' reached its daily budget cap of ${daily_cap:.4}",
                    policy.name
                )));
            }
        }

        Ok(())
    }

    /// Accrue spend in memory for an API key's daily budget tracker.
    pub fn record_api_key_spend(&self, api_key_id: &str, cost_usd: f64) {
        if cost_usd <= 0.0 {
            return;
        }
        let today = Utc::now().date_naive();
        let mut guard = self.api_key_daily_spend.write();
        let entry = guard
            .entry(api_key_id.to_string())
            .or_insert_with(|| (today, 0.0));
        if entry.0 != today {
            *entry = (today, cost_usd);
        } else {
            entry.1 += cost_usd;
        }
    }

    /// Store an A2A task record in the bounded in-memory task map.
    pub fn store_a2a_task(&self, id: String, task: serde_json::Value) {
        let mut guard = self.a2a_tasks.write();
        if guard.len() >= MAX_A2A_TASKS {
            guard.clear();
        }
        guard.insert(id, task);
    }

    /// Retrieve an A2A task record by ID.
    pub fn get_a2a_task(&self, id: &str) -> Option<serde_json::Value> {
        self.a2a_tasks.read().get(id).cloned()
    }
}

/// Handle to a running Axum HTTP gateway server spawned by [`start_server`].
pub struct RunningServer {
    pub addr: SocketAddr,
    pub shutdown: watch::Sender<bool>,
    pub join_handle: JoinHandle<UrResult<()>>,
}

impl RunningServer {
    /// Signal graceful shutdown and await server task termination.
    pub async fn stop(self) -> UrResult<()> {
        let _ = self.shutdown.send(true);
        self.join_handle
            .await
            .map_err(|e| UrError::internal(format!("gateway server task join error: {e}")))?
    }
}

/// Bind and launch the Ultimate Router Axum HTTP/SSE gateway server on `host:port`.
///
/// Passing `port = 0` binds an OS-assigned ephemeral port (ideal for integration tests).
/// Graceful shutdown is triggered by sending `true` on the returned `shutdown` watch channel
/// or calling [`RunningServer::stop`].
pub async fn start_server(
    mut state: GatewayState,
    host: &str,
    port: u16,
) -> UrResult<RunningServer> {
    let bind_addr = format!("{host}:{port}");
    let listener = TcpListener::bind((host.trim_matches(['[', ']']), port))
        .await
        .map_err(|e| UrError::config(format!("failed to bind gateway to '{bind_addr}': {e}")))?;

    let addr = listener
        .local_addr()
        .map_err(|e| UrError::internal(format!("failed to determine bound socket addr: {e}")))?;

    *state.bound_addr.write() = Some(addr);

    let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
    state.shutdown_tx = Some(shutdown_tx.clone());

    let app = build_router(state.clone());

    tracing::info!(%addr, "Ultimate Router gateway listening");

    let join_handle = tokio::spawn(async move {
        let serve_res = axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .with_graceful_shutdown(async move {
            while !*shutdown_rx.borrow() {
                if shutdown_rx.changed().await.is_err() {
                    break;
                }
            }
        })
        .await;

        serve_res.map_err(|e| UrError::internal(format!("gateway HTTP server error: {e}")))
    });

    Ok(RunningServer {
        addr,
        shutdown: shutdown_tx,
        join_handle,
    })
}

fn build_http_client(config: &UltimateConfig) -> UrResult<reqwest::Client> {
    let timeout_ms = config.server.api_timeout_ms.max(1_000);
    let mut builder = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(30))
        .timeout(Duration::from_millis(timeout_ms))
        .pool_max_idle_per_host(16)
        .user_agent(format!("ultimate-router/{}", env!("CARGO_PKG_VERSION")));

    if let Some(proxy_url) = config
        .server
        .proxy_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let proxy = reqwest::Proxy::all(proxy_url)
            .map_err(|e| UrError::config(format!("invalid server.proxy_url '{proxy_url}': {e}")))?;
        builder = builder.proxy(proxy);
    }

    builder
        .build()
        .map_err(|e| UrError::internal(format!("failed to build HTTP client: {e}")))
}

fn migrate_opencode_free_defaults(storage: &Storage, config: &mut UltimateConfig) -> UrResult<()> {
    // Early desktop builds saved this exact default list as if the user had set an allowlist.
    // Leave custom accounts, endpoints and edited lists untouched.
    for account in &mut config.providers {
        if account.provider_id == "opencode"
            && account.id == "acct-opencode-opencode-free"
            && account
                .base_url_override
                .as_deref()
                .is_none_or(|url| url == "https://opencode.ai")
            && account.models
                == [
                    "muse-spark-1.2-contributor-free",
                    "muse-spark-1.3-contributor-free",
                    "union-alpha",
                    "jev-1.13-free",
                ]
        {
            account.models.clear();
            account.base_url_override = None;
            storage.upsert_provider_account(account)?;
        }
    }
    Ok(())
}

#[cfg(test)]
#[test]
fn legacy_opencode_seed_does_not_block_live_models_but_edited_lists_survive() {
    let storage = Storage::open_in_memory().unwrap();
    let mut seed = ProviderAccountConfig {
        id: "acct-opencode-opencode-free".into(),
        provider_id: "opencode".into(),
        models: [
            "muse-spark-1.2-contributor-free",
            "muse-spark-1.3-contributor-free",
            "union-alpha",
            "jev-1.13-free",
        ]
        .map(str::to_owned)
        .to_vec(),
        ..Default::default()
    };
    let mut edited = seed.clone();
    edited.id = "another-opencode".into();
    let mut config = UltimateConfig {
        providers: vec![seed.clone(), edited.clone()],
        ..Default::default()
    };
    storage.save_config(&config, None).unwrap();
    migrate_opencode_free_defaults(&storage, &mut config).unwrap();
    assert!(config.providers[0].models.is_empty());
    assert_eq!(config.providers[1], edited);
    assert!(
        storage
            .get_provider_account(&seed.id)
            .unwrap()
            .unwrap()
            .models
            .is_empty()
    );
    seed.models.push("manually-added".into());
    config.providers[0] = seed.clone();
    migrate_opencode_free_defaults(&storage, &mut config).unwrap();
    assert_eq!(config.providers[0], seed);
}

fn provider_models_key(account: &ProviderAccountConfig) -> String {
    // The endpoint can contain credentials. Keep identifying URL bytes out of KV keys.
    let mut hasher = DefaultHasher::new();
    (
        &account.provider_id,
        &account.base_url_override,
        account.wire_format_override,
    )
        .hash(&mut hasher);
    format!("provider-models:{}:{:016x}", account.id, hasher.finish())
}

fn synthesize_custom_spec(
    provider_id: &str,
    account: Option<&ProviderAccountConfig>,
) -> Option<ProviderSpec> {
    let base_url = account
        .and_then(|a| a.base_url_override.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())?;
    let wire_override = account.and_then(|a| a.wire_format_override);
    let models = account.map(|a| a.models.clone()).unwrap_or_default();

    if let Some(inferred) =
        infer_custom_provider_spec(provider_id, base_url, wire_override, models.clone())
    {
        return Some(inferred);
    }

    let wire_format = wire_override.unwrap_or(WireFormat::OpenAiChat);
    let (auth_kind, auth_header) = if let Some(acc) = account {
        if acc.api_key.as_deref().is_some_and(|k| !k.trim().is_empty()) {
            if wire_format == WireFormat::AnthropicMessages {
                (AuthKind::XApiKey, Some("x-api-key".to_string()))
            } else {
                (AuthKind::Bearer, Some("Authorization".to_string()))
            }
        } else if acc
            .oauth_access_token
            .as_deref()
            .is_some_and(|t| !t.trim().is_empty())
        {
            (AuthKind::OAuthPkce, Some("Authorization".to_string()))
        } else if acc.cookie.as_deref().is_some_and(|c| !c.trim().is_empty()) {
            (AuthKind::WebCookie, Some("Cookie".to_string()))
        } else {
            (AuthKind::NoAuth, None)
        }
    } else {
        (AuthKind::NoAuth, None)
    };

    let mut extra_headers = IndexMap::new();
    if wire_format == WireFormat::AnthropicMessages {
        extra_headers.insert("anthropic-version".to_string(), "2023-06-01".to_string());
    }

    Some(ProviderSpec {
        id: provider_id.to_string(),
        name: account
            .map(|a| a.label.clone())
            .filter(|l| !l.trim().is_empty())
            .unwrap_or_else(|| provider_id.to_string()),
        aliases: Vec::new(),
        category: ProviderCategory::Custom,
        auth_kind,
        wire_format,
        base_url: base_url.to_string(),
        models_url: None,
        default_models: models,
        capabilities: vec![Capability::Chat, Capability::Streaming, Capability::Tools],
        auth_header,
        extra_headers,
        oauth: None,
        icon_slug: "custom".to_string(),
        website: None,
        sources: vec!["custom".to_string()],
        free_tier: false,
        description: format!("Custom configured provider ({provider_id})"),
    })
}

fn model_pattern_matches(pattern: &str, model: &str) -> bool {
    let p = pattern.trim();
    let m = model.trim();
    if p == "*" {
        return true;
    }
    if let Some(prefix) = p.strip_suffix('*') {
        return m
            .to_ascii_lowercase()
            .starts_with(&prefix.to_ascii_lowercase());
    }
    p.eq_ignore_ascii_case(m)
}
