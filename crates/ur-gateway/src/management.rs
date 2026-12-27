//! Complete Management REST & SSE API (`/api/v1/*`) + embedded Kumo Web Console (`/ui`).
//!
//! Serves both the zero-dependency embedded Kumo Web Console (`assets/console.html`) and the
//! native Rune Desktop App / CLI management clients with secret redaction, live provider testing,
//! OAuth PKCE & Device Code initiation, local credential discovery, routing dry-run simulation,
//! CCR config import, 42-agent detection & setup patching, FTS5 Context Archive search,
//! real-time SSE telemetry streaming, and manual circuit-breaker resets.

use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::path::PathBuf;
use std::str::FromStr;
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, post};
use chrono::{DateTime, Utc};
use futures::stream::{self, Stream, StreamExt};
use indexmap::IndexMap;
use rand::Rng;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio_stream::wrappers::BroadcastStream;
use ur_agents::{
    apply_agent_config, apply_preset_to_config, builtin_presets,
    detect_installed_agents_for_gateway, find_agent, generate_agent_snippet,
};
use ur_core::{
    ApiKeyPolicy, AuthKind, CanonicalMessage, CanonicalRequest, CanonicalRole, CanonicalTool,
    Capability, CircuitState, ComboConfig, ComboStrategy, ComboTarget, ContentPart, LiveEvent,
    ProfileConfig, ProviderAccountConfig, ProviderCategory, RoutingRule, ScenarioRoutingConfig,
    UltimateConfig, UrError, WireFormat, import_ccr_config,
};
use ur_providers::{
    LocalCredentialDiscovery, OAuthLoginFlow, ProviderSpec, build_pkce_authorize_url,
    default_redirect_uri, start_device_code_flow,
};
use ur_routing::{ExecutionMode, RouteInput};
use ur_storage::{redact_config_secrets, redact_provider_account, redact_secret};
use uuid::Uuid;

use crate::state::GatewayState;

/// Embedded Kumo Web Console HTML asset (`crates/ur-gateway/assets/console.html`).
const CONSOLE_HTML: &str = include_str!("../assets/console.html");

/// Build the Axum router covering `/ui` and all `/api/v1/*` management endpoints.
pub fn management_router() -> Router<GatewayState> {
    Router::new()
        // Embedded Kumo Web Console
        .route("/ui", get(handle_ui))
        .route("/ui/provider-icons.svg", get(handle_provider_icons))
        .route("/ui/brand.png", get(|| async { ([(header::CONTENT_TYPE, "image/png")], &include_bytes!("../../../docs/assets/logo-mark.png")[..]) }))
        // Gateway live status
        .route("/api/v1/status", get(handle_status))
        // Providers catalog, accounts, testing, custom nodes, OAuth, discovery
        .route("/api/v1/providers", get(handle_list_providers))
        .route("/api/v1/providers/accounts", post(handle_upsert_account))
        .route(
            "/api/v1/providers/accounts/{id}",
            delete(handle_delete_account),
        )
        .route(
            "/api/v1/providers/accounts/{id}/test",
            post(handle_test_account),
        )
        .route("/api/v1/providers/{id}/refresh-models", post(handle_refresh_models))
        .route("/api/v1/providers/custom", post(handle_register_custom))
        .route("/api/v1/providers/oauth/start", post(handle_oauth_start))
        .route("/api/v1/providers/discover", get(handle_discover_providers))
        // Config management + CCR import
        .route(
            "/api/v1/config",
            get(handle_get_config).put(handle_put_config),
        )
        .route("/api/v1/config/import-ccr", post(handle_import_ccr))
        // Routing scenarios, rules, simulation
        .route(
            "/api/v1/routing/scenarios",
            get(handle_get_scenarios).put(handle_put_scenarios),
        )
        .route(
            "/api/v1/routing/rules",
            get(handle_list_rules).post(handle_upsert_rule),
        )
        .route("/api/v1/routing/rules/{id}", delete(handle_delete_rule))
        .route("/api/v1/routing/simulate", post(handle_simulate_route))
        // Combos
        .route(
            "/api/v1/combos",
            get(handle_list_combos).post(handle_upsert_combo),
        )
        .route("/api/v1/combos/{id}", delete(handle_delete_combo))
        // Profiles
        .route(
            "/api/v1/profiles",
            get(handle_list_profiles).post(handle_upsert_profile),
        )
        .route("/api/v1/profiles/{id}", delete(handle_delete_profile))
        // Presets
        .route("/api/v1/presets", get(handle_list_presets))
        .route("/api/v1/presets/{id}/apply", post(handle_apply_preset))
        // Coding agents detection & patching
        .route("/api/v1/agents", get(handle_list_agents))
        .route("/api/v1/agents/{id}/setup", post(handle_setup_agent))
        // Request logs & inspection
        .route("/api/v1/logs", get(handle_list_logs))
        .route("/api/v1/logs/{id}", get(handle_get_log_detail))
        // Usage analytics & timeseries
        .route("/api/v1/usage", get(handle_usage))
        // Client API keys
        .route(
            "/api/v1/keys",
            get(handle_list_keys).post(handle_create_key),
        )
        .route("/api/v1/keys/{id}", delete(handle_delete_key))
        // FTS5 Context Archive search
        .route("/api/v1/archive/search", get(handle_archive_search))
        // Real-time SSE telemetry stream
        .route("/api/v1/events", get(handle_events_sse))
        // Manual circuit breaker reset
        .route(
            "/api/v1/circuits/{provider_id}/reset",
            post(handle_reset_circuit),
        )
}

// ── Embedded Kumo Web Console ──────────────────────────────────────────────────

async fn handle_ui() -> Response {
    let mut resp = CONSOLE_HTML.into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    resp
}

async fn handle_provider_icons() -> Response {
    (
        [
            (header::CONTENT_TYPE, "image/svg+xml"),
            (header::CACHE_CONTROL, "no-cache"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        ur_providers::icons::provider_icon_sprite(),
    )
        .into_response()
}

// ── Gateway Status ─────────────────────────────────────────────────────────────

async fn handle_status(State(state): State<GatewayState>) -> Response {
    let status = state.status_snapshot();
    let cfg = state.current_config();
    let usage = state.storage.get_usage_summary(30).ok();

    let mut seen_providers: HashSet<String> = HashSet::new();
    let mut circuit_breakers = Vec::new();
    let now = Utc::now();

    for acc in &cfg.providers {
        let canonical = state
            .providers
            .get(&acc.provider_id)
            .map(|s| s.id)
            .unwrap_or_else(|| acc.provider_id.clone());
        if !seen_providers.insert(canonical.clone()) {
            continue;
        }
        let info = state.routing.resilience().provider_circuit_info(&canonical);
        let cooldown_secs = cfg
            .providers
            .iter()
            .filter(|a| {
                let c = state
                    .providers
                    .get(&a.provider_id)
                    .map(|s| s.id)
                    .unwrap_or_else(|| a.provider_id.clone());
                c == canonical
            })
            .filter_map(|a| state.routing.resilience().account_cooldown_until(&a.id))
            .map(|until| until.signed_duration_since(now).num_seconds().max(0))
            .max()
            .unwrap_or(0);

        circuit_breakers.push(json!({
            "provider": canonical,
            "provider_id": canonical,
            "state": info.state.as_str(),
            "circuit_state": info.state.as_str(),
            "consecutive_failures": info.consecutive_failures,
            "failures": info.consecutive_failures,
            "consecutive_successes": info.consecutive_successes,
            "rolling_error_rate": info.rolling_error_rate,
            "cooldown_secs": cooldown_secs,
            "last_error": info.last_error,
            "latency_ewma_ms": info.latency_ewma_ms,
        }));
    }

    let mut body = serde_json::to_value(&status).unwrap_or_else(|_| json!({}));
    if let Some(obj) = body.as_object_mut() {
        obj.insert(
            "configured_providers".to_string(),
            json!(cfg.providers.len()),
        );
        obj.insert(
            "total_providers_catalog".to_string(),
            json!(state.providers.len()),
        );
        obj.insert(
            "active_combos".to_string(),
            json!(cfg.combos.iter().filter(|c| c.enabled).count()),
        );
        obj.insert(
            "active_rules".to_string(),
            json!(cfg.rules.iter().filter(|r| r.enabled).count()),
        );
        obj.insert("circuit_breakers".to_string(), json!(circuit_breakers));
        if let Some(u) = usage {
            obj.insert("total_tokens".to_string(), json!(u.total_tokens));
            obj.insert("total_cost_usd".to_string(), json!(u.total_cost_usd));
            obj.insert("avg_latency_ms".to_string(), json!(u.avg_latency_ms));
        }
    }

    ok_json(body)
}

// ── Providers Catalog, Accounts, Testing, Custom Nodes, OAuth, Discovery ──────

#[derive(Debug, Default, Deserialize)]
struct ProvidersQuery {
    #[serde(default)]
    q: Option<String>,
    #[serde(default)]
    category: Option<String>,
    #[serde(default)]
    auth_kind: Option<String>,
    #[serde(default)]
    free_only: Option<bool>,
    #[serde(default)]
    configured: Option<bool>,
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    offset: Option<usize>,
}

async fn handle_list_providers(
    State(state): State<GatewayState>,
    Query(query): Query<ProvidersQuery>,
) -> Response {
    let cfg = state.current_config();

    // Parse optional category & auth_kind filters cleanly
    let category_filter = match query
        .category
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("all"))
    {
        Some(raw) => match ProviderCategory::from_str(raw) {
            Ok(cat) => Some(cat),
            Err(err) => return err_response(err),
        },
        None => None,
    };

    let auth_filter = match query
        .auth_kind
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("all"))
    {
        Some(raw) => match parse_auth_kind(raw) {
            Some(ak) => Some(ak),
            None => {
                return err_response(UrError::validation(format!(
                    "unknown auth_kind filter: '{raw}'"
                )));
            }
        },
        None => None,
    };

    let free_only = query.free_only.unwrap_or(false);
    let q = query.q.as_deref().unwrap_or("");

    // Map configured canonical provider IDs -> redacted accounts
    let mut configured_provider_ids: HashSet<String> = HashSet::new();
    let mut accounts_by_provider: HashMap<String, Vec<Value>> = HashMap::new();
    let mut redacted_accounts = Vec::with_capacity(cfg.providers.len());

    for acc in &cfg.providers {
        let spec = state.providers.get(&acc.provider_id);
        let provider_name = spec
            .as_ref()
            .map_or(acc.provider_id.as_str(), |s| s.name.as_str());
        let canonical_lower = spec
            .as_ref()
            .map_or(acc.provider_id.as_str(), |s| s.id.as_str())
            .to_ascii_lowercase();
        configured_provider_ids.insert(canonical_lower.clone());

        let redacted = redact_provider_account(acc);
        let auth_type = if redacted.oauth_access_token.is_some() {
            "oauth"
        } else if redacted.cookie.is_some() {
            "cookie"
        } else if redacted.api_key.is_some() {
            "api_key"
        } else {
            "none"
        };

        let mut acc_val = serde_json::to_value(&redacted).unwrap_or_else(|_| json!({}));
        if let Some(obj) = acc_val.as_object_mut() {
            obj.insert("name".to_string(), json!(redacted.label));
            obj.insert("provider_name".to_string(), json!(provider_name));
            obj.insert(
                "icon_key".to_string(),
                json!(
                    spec.as_ref()
                        .and_then(ur_providers::icons::provider_icon_key)
                ),
            );
            obj.insert("auth_type".to_string(), json!(auth_type));
            if let Some(base) = &redacted.base_url_override {
                obj.insert("base_url".to_string(), json!(base));
            }
        }
        accounts_by_provider
            .entry(canonical_lower)
            .or_default()
            .push(acc_val.clone());
        redacted_accounts.push(acc_val);
    }

    let mut matched = state
        .providers
        .search(q, category_filter, auth_filter, free_only);

    if let Some(only_configured) = query.configured {
        matched.retain(|spec| {
            let is_cfg = configured_provider_ids.contains(&spec.id.to_ascii_lowercase());
            if only_configured { is_cfg } else { !is_cfg }
        });
    }

    let total = matched.len();
    let offset = query.offset.unwrap_or(0);
    let limit = query.limit.unwrap_or(1_000).clamp(1, 2_000);

    let items: Vec<Value> = matched
        .into_iter()
        .skip(offset)
        .take(limit)
        .map(|spec| {
            let key = spec.id.to_ascii_lowercase();
            let is_configured = configured_provider_ids.contains(&key);
            let spec_accounts = accounts_by_provider.get(&key).cloned().unwrap_or_default();
            let model_count = spec.default_models.len();
            let protocol = spec.wire_format.as_str().to_string();
            let models_clone = spec.default_models.clone();

            let mut v = serde_json::to_value(&spec).unwrap_or_else(|_| json!({}));
            if let Some(obj) = v.as_object_mut() {
                obj.insert("configured".to_string(), json!(is_configured));
                obj.insert(
                    "icon_key".to_string(),
                    json!(ur_providers::icons::provider_icon_key(&spec)),
                );
                obj.insert("protocol".to_string(), json!(protocol));
                obj.insert("model_count".to_string(), json!(model_count));
                obj.insert("models".to_string(), json!(models_clone));
                obj.insert("accounts".to_string(), json!(spec_accounts));
            }
            v
        })
        .collect();

    let categories: IndexMap<String, usize> = state
        .providers
        .category_counts()
        .into_iter()
        .map(|(cat, count)| (cat.as_str().to_string(), count))
        .collect();

    ok_json(json!({
        "total": total,
        "catalog_total": state.providers.len(),
        "configured_count": cfg.providers.len(),
        "categories": categories,
        "items": items,
        "accounts": redacted_accounts,
    }))
}

#[derive(Debug, Deserialize)]
struct UpsertAccountPayload {
    #[serde(default)]
    refresh_models: Option<bool>,
    reasoning_effort: Option<String>,
    #[serde(default)]
    id: Option<String>,
    provider_id: String,
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    priority: Option<i32>,
    #[serde(default)]
    weight: Option<u32>,
    #[serde(default)]
    api_key: Option<String>,
    #[serde(default)]
    base_url_override: Option<String>,
    #[serde(default)]
    base_url: Option<String>,
    #[serde(default)]
    wire_format_override: Option<WireFormat>,
    #[serde(default)]
    extra_headers: IndexMap<String, String>,
    #[serde(default)]
    oauth_access_token: Option<String>,
    #[serde(default)]
    oauth_refresh_token: Option<String>,
    #[serde(default)]
    oauth_expires_at: Option<DateTime<Utc>>,
    #[serde(default)]
    cookie: Option<String>,
    #[serde(default)]
    models: Option<Vec<String>>,
    #[serde(default)]
    custom_transformers: Vec<String>,
    #[serde(default)]
    quota_rpm: Option<u32>,
    #[serde(default)]
    quota_tpm: Option<u64>,
    #[serde(default)]
    daily_budget_usd: Option<f64>,
}

async fn handle_upsert_account(State(state): State<GatewayState>, body: Bytes) -> Response {
    let payload: UpsertAccountPayload = match serde_json::from_slice(&body) {
        Ok(p) => p,
        Err(err) => {
            return err_response(UrError::validation(format!(
                "invalid provider account payload: {err}"
            )));
        }
    };

    let provider_id = payload.provider_id.trim().to_string();
    if provider_id.is_empty() {
        return err_response(UrError::validation("provider_id must not be empty"));
    }

    let id = payload
        .id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| {
            let short = &Uuid::new_v4().simple().to_string()[..8];
            format!("{provider_id}-{short}")
        });

    let existing = state.storage.get_provider_account(&id).ok().flatten();

    let label = payload
        .label
        .or(payload.name)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| existing.as_ref().map(|e| e.label.clone()))
        .unwrap_or_else(|| provider_id.clone());

    let base_url_override = payload
        .base_url_override
        .or(payload.base_url)
        .or_else(|| existing.as_ref().and_then(|e| e.base_url_override.clone()))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let api_key = preserve_redacted_secret(
        clean_opt_string(payload.api_key),
        existing.as_ref().and_then(|e| e.api_key.as_deref()),
    );
    let oauth_access_token = preserve_redacted_secret(
        clean_opt_string(payload.oauth_access_token),
        existing
            .as_ref()
            .and_then(|e| e.oauth_access_token.as_deref()),
    );
    let oauth_refresh_token = preserve_redacted_secret(
        clean_opt_string(payload.oauth_refresh_token),
        existing
            .as_ref()
            .and_then(|e| e.oauth_refresh_token.as_deref()),
    );
    let cookie = preserve_redacted_secret(
        clean_opt_string(payload.cookie),
        existing.as_ref().and_then(|e| e.cookie.as_deref()),
    );

    let account = ProviderAccountConfig {
        id: id.clone(),
        provider_id,
        label,
        enabled: payload
            .enabled
            .unwrap_or_else(|| existing.as_ref().map(|e| e.enabled).unwrap_or(true)),
        priority: payload
            .priority
            .unwrap_or_else(|| existing.as_ref().map(|e| e.priority).unwrap_or(100)),
        weight: payload
            .weight
            .unwrap_or_else(|| existing.as_ref().map(|e| e.weight).unwrap_or(1))
            .max(1),
        api_key,
        base_url_override,
        wire_format_override: payload
            .wire_format_override
            .or_else(|| existing.as_ref().and_then(|e| e.wire_format_override)),
        extra_headers: if payload.extra_headers.is_empty() {
            existing
                .as_ref()
                .map(|e| e.extra_headers.clone())
                .unwrap_or_default()
        } else {
            payload.extra_headers
        },
        oauth_access_token,
        oauth_refresh_token,
        oauth_expires_at: payload
            .oauth_expires_at
            .or_else(|| existing.as_ref().and_then(|e| e.oauth_expires_at)),
        cookie,
        models: payload.models.unwrap_or_else(|| {
            existing
                .as_ref()
                .map(|e| e.models.clone())
                .unwrap_or_default()
        }),
        custom_transformers: if payload.custom_transformers.is_empty() {
            existing
                .as_ref()
                .map(|e| e.custom_transformers.clone())
                .unwrap_or_default()
        } else {
            payload.custom_transformers
        },
        quota_rpm: payload
            .quota_rpm
            .or_else(|| existing.as_ref().and_then(|e| e.quota_rpm)),
        quota_tpm: payload
            .quota_tpm
            .or_else(|| existing.as_ref().and_then(|e| e.quota_tpm)),
        daily_budget_usd: payload
            .daily_budget_usd
            .or_else(|| existing.as_ref().and_then(|e| e.daily_budget_usd)),
    };

    if payload.reasoning_effort.as_deref().is_some_and(|s| {
        !matches!(
            s,
            "default" | "none" | "low" | "medium" | "high" | "xhigh" | "max" | "ultra"
        )
    }) {
        return err_response(UrError::validation("Invalid reasoning effort"));
    }
    if let Err(err) = state.storage.upsert_provider_account(&account) {
        return err_response(err);
    }
    if let Some(level) = payload.reasoning_effort {
        let key = format!("reasoning.account.{}", account.id);
        let result = if level == "default" {
            state.storage.kv_delete(&key).map(|_| ())
        } else {
            state.storage.kv_set(&key, &level)
        };
        if let Err(err) = result {
            return err_response(err);
        }
    }
    if let Err(err) = state.reload_config() {
        return err_response(err);
    }
    if account.enabled && payload.refresh_models.unwrap_or(true) {
        let state = state.clone();
        let account = account.clone();
        tokio::spawn(async move {
            state.refresh_provider_models(&account).await;
        });
    }

    let redacted = redact_provider_account(&account);
    ok_json(json!({
        "ok": true,
        "id": account.id,
        "account": redacted,
    }))
}

async fn handle_delete_account(
    State(state): State<GatewayState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match state.storage.delete_provider_account(&id) {
        Ok(true) => {
            let _ = state.reload_config();
            ok_json(json!({ "ok": true, "deleted": true, "id": id }))
        }
        Ok(false) => not_found_response(format!("provider account '{id}' not found")),
        Err(err) => err_response(err),
    }
}

async fn handle_test_account(
    State(state): State<GatewayState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let account = match state.storage.get_provider_account(&id) {
        Ok(Some(acc)) => acc,
        Ok(None) => {
            return not_found_response(format!("provider account '{id}' not found"));
        }
        Err(err) => return err_response(err),
    };

    let result = state.refresh_provider_models(&account).await;
    ok_json(result)
}

async fn handle_refresh_models(
    State(state): State<GatewayState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let accounts = state
        .current_config()
        .providers
        .into_iter()
        .filter(|account| {
            account.enabled
                && state
                    .providers
                    .get(&account.provider_id)
                    .map_or_else(|| account.provider_id == id, |spec| spec.id == id)
        });
    let mut results = Vec::new();
    for account in accounts {
        results.push(state.refresh_provider_models(&account).await);
    }
    if results.is_empty() {
        return not_found_response("No enabled accounts for this provider");
    }
    ok_json(json!({ "results": results }))
}

#[derive(Debug, Deserialize)]
struct RegisterCustomProviderPayload {
    #[serde(default)]
    id: Option<String>,
    name: String,
    base_url: String,
    #[serde(default)]
    wire_format: Option<WireFormat>,
    #[serde(default)]
    protocol: Option<String>,
    #[serde(default)]
    api_key_header: Option<String>,
    #[serde(default)]
    api_key: Option<String>,
    #[serde(default)]
    models: Vec<String>,
    #[serde(default)]
    extra_headers: IndexMap<String, String>,
    #[serde(default)]
    create_account: Option<bool>,
    #[serde(default)]
    account_id: Option<String>,
    #[serde(default)]
    priority: Option<i32>,
}

async fn handle_register_custom(State(state): State<GatewayState>, body: Bytes) -> Response {
    let payload: RegisterCustomProviderPayload = match serde_json::from_slice(&body) {
        Ok(p) => p,
        Err(err) => {
            return err_response(UrError::validation(format!(
                "invalid custom provider payload: {err}"
            )));
        }
    };

    let name = payload.name.trim().to_string();
    let base_url = payload.base_url.trim().to_string();
    if name.is_empty() || base_url.is_empty() {
        return err_response(UrError::validation(
            "custom provider requires non-empty 'name' and 'base_url'",
        ));
    }

    let wire_format = match payload.wire_format {
        Some(wf) => wf,
        None => match payload.protocol.as_deref().map(str::trim) {
            Some(p) if !p.is_empty() => match WireFormat::from_str(p) {
                Ok(wf) => wf,
                Err(err) => return err_response(err),
            },
            _ => WireFormat::OpenAiChat,
        },
    };

    let spec: ProviderSpec = if let Some(explicit_id) = payload
        .id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let auth_header = payload.api_key_header.clone().or_else(|| {
            if wire_format == WireFormat::AnthropicMessages {
                Some("x-api-key".to_string())
            } else {
                Some("Authorization".to_string())
            }
        });
        let auth_kind = match auth_header.as_deref() {
            None => AuthKind::NoAuth,
            Some(h) if h.eq_ignore_ascii_case("x-api-key") => AuthKind::XApiKey,
            Some(h) if h.eq_ignore_ascii_case("authorization") => AuthKind::Bearer,
            Some(_) => AuthKind::CustomHeader,
        };
        let mut extra_headers = payload.extra_headers.clone();
        if wire_format == WireFormat::AnthropicMessages
            && !extra_headers.contains_key("anthropic-version")
        {
            extra_headers.insert("anthropic-version".to_string(), "2023-06-01".to_string());
        }
        state.providers.register_custom(ProviderSpec {
            id: explicit_id.to_string(),
            name: name.clone(),
            aliases: Vec::new(),
            category: ProviderCategory::Custom,
            auth_kind,
            wire_format,
            base_url: base_url.clone(),
            models_url: None,
            default_models: payload.models.clone(),
            capabilities: vec![Capability::Chat, Capability::Streaming, Capability::Tools],
            auth_header,
            extra_headers,
            oauth: None,
            icon_slug: "custom".to_string(),
            website: None,
            sources: vec!["custom".to_string()],
            free_tier: false,
            description: format!("Custom {wire_format} compatible node ({name})"),
        })
    } else {
        match wire_format {
            WireFormat::OpenAiChat => state.providers.register_custom_openai_compatible(
                name.clone(),
                base_url.clone(),
                payload.api_key_header.clone(),
                payload.models.clone(),
            ),
            WireFormat::OpenAiResponses => {
                state.providers.register_custom_openai_responses_compatible(
                    name.clone(),
                    base_url.clone(),
                    payload.api_key_header.clone(),
                    payload.models.clone(),
                )
            }
            WireFormat::AnthropicMessages => state.providers.register_custom_anthropic_compatible(
                name.clone(),
                base_url.clone(),
                payload.models.clone(),
            ),
            other => {
                let auth_kind = match payload.api_key_header.as_deref() {
                    None => AuthKind::Bearer,
                    Some(h) if h.eq_ignore_ascii_case("x-api-key") => AuthKind::XApiKey,
                    Some(h) if h.eq_ignore_ascii_case("authorization") => AuthKind::Bearer,
                    Some(_) => AuthKind::CustomHeader,
                };
                state.providers.register_custom_compatible(
                    name.clone(),
                    base_url.clone(),
                    other,
                    auth_kind,
                    payload.api_key_header.clone(),
                    payload.extra_headers.clone(),
                    payload.models.clone(),
                )
            }
        }
    };

    let should_create_account = payload.create_account.unwrap_or_else(|| {
        payload
            .api_key
            .as_deref()
            .is_some_and(|k| !k.trim().is_empty())
    });

    let mut created_account = None;
    if should_create_account {
        let acc_id = payload
            .account_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| format!("{}-default", spec.id));
        let acc = ProviderAccountConfig {
            id: acc_id,
            provider_id: spec.id.clone(),
            label: name,
            enabled: true,
            priority: payload.priority.unwrap_or(100),
            weight: 1,
            api_key: clean_opt_string(payload.api_key),
            base_url_override: Some(base_url),
            wire_format_override: Some(wire_format),
            extra_headers: payload.extra_headers,
            oauth_access_token: None,
            oauth_refresh_token: None,
            oauth_expires_at: None,
            cookie: None,
            models: payload.models,
            custom_transformers: Vec::new(),
            quota_rpm: None,
            quota_tpm: None,
            daily_budget_usd: None,
        };
        if let Err(err) = state.storage.upsert_provider_account(&acc) {
            return err_response(err);
        }
        let _ = state.reload_config();
        created_account = Some(redact_provider_account(&acc));
        let state = state.clone();
        tokio::spawn(async move { state.refresh_provider_models(&acc).await });
    }

    ok_json(json!({
        "ok": true,
        "provider": spec,
        "account": created_account,
    }))
}

#[derive(Debug, Deserialize)]
struct OAuthStartPayload {
    provider_id: String,
    #[serde(default)]
    redirect_uri: Option<String>,
    #[serde(default)]
    flow: Option<String>,
}

async fn handle_oauth_start(State(state): State<GatewayState>, body: Bytes) -> Response {
    let payload: OAuthStartPayload = match serde_json::from_slice(&body) {
        Ok(p) => p,
        Err(err) => {
            return err_response(UrError::validation(format!(
                "invalid OAuth start payload: {err}"
            )));
        }
    };

    let Some(spec) = state.providers.get(payload.provider_id.trim()) else {
        return err_response(UrError::provider_not_found(payload.provider_id.trim()));
    };

    let requested_flow = payload
        .flow
        .as_deref()
        .map(str::trim)
        .map(str::to_ascii_lowercase);

    let use_device_code = match requested_flow.as_deref() {
        Some("device") | Some("device_code") | Some("device-code") => true,
        Some("pkce") | Some("authorization_code") => false,
        _ => OAuthLoginFlow::for_provider(&spec).is_some_and(OAuthLoginFlow::uses_polling),
    };

    if use_device_code {
        match start_device_code_flow(&state.http_client, &spec).await {
            Ok(device) => ok_json(json!({
                "ok": true,
                "provider_id": spec.id,
                "flow": if OAuthLoginFlow::for_provider(&spec) == Some(OAuthLoginFlow::BrowserPolling) { "browser_polling" } else { "device_code" },
                "device": device,
            })),
            Err(err) => err_response(err),
        }
    } else if spec.supports_oauth_pkce() {
        let redirect_uri = payload
            .redirect_uri
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| default_redirect_uri(&spec));
        match build_pkce_authorize_url(&spec, &redirect_uri) {
            Ok(pkce) => ok_json(json!({
                "ok": true,
                "provider_id": spec.id,
                "flow": "pkce",
                "redirect_uri": redirect_uri,
                "authorize_url": pkce.authorize_url,
                "state": pkce.state,
                "verifier": pkce.verifier,
                "challenge": pkce.challenge,
            })),
            Err(err) => err_response(err),
        }
    } else {
        err_response(UrError::auth(format!(
            "provider '{}' does not support OAuth PKCE or Device Code login",
            spec.id
        )))
    }
}

#[derive(Debug, Default, Deserialize)]
struct DiscoverQuery {
    #[serde(default)]
    probe_local: Option<bool>,
}

async fn handle_discover_providers(
    State(state): State<GatewayState>,
    Query(query): Query<DiscoverQuery>,
) -> Response {
    let probe_local = query.probe_local.unwrap_or(true);
    let discovered = LocalCredentialDiscovery::discover_all(&state.http_client, probe_local).await;
    let items: Vec<Value> = discovered
        .into_iter()
        .map(|mut item| {
            item.api_key = item.api_key.as_deref().map(redact_secret);
            serde_json::to_value(item).unwrap_or_else(|_| json!({}))
        })
        .collect();

    ok_json(json!({
        "total": items.len(),
        "probe_local": probe_local,
        "items": items,
    }))
}

// ── Config Management & CCR Import ─────────────────────────────────────────────

#[derive(Debug, Default, Deserialize)]
struct ConfigQuery {
    #[serde(default)]
    raw: Option<bool>,
}

async fn handle_get_config(
    State(state): State<GatewayState>,
    Query(query): Query<ConfigQuery>,
) -> Response {
    let cfg = state.current_config();
    if query.raw.unwrap_or(false) {
        ok_json(cfg)
    } else {
        ok_json(redact_config_secrets(&cfg))
    }
}

async fn handle_put_config(State(state): State<GatewayState>, body: Bytes) -> Response {
    let mut incoming: UltimateConfig = match serde_json::from_slice(&body) {
        Ok(c) => c,
        Err(err) => {
            return err_response(UrError::validation(format!(
                "invalid UltimateConfig JSON: {err}"
            )));
        }
    };

    // Preserve stored secrets whenever a caller submits back redacted values from GET /api/v1/config
    let existing = state.current_config();
    restore_redacted_config_secrets(&mut incoming, &existing);

    match state.storage.save_config(&incoming, None) {
        Ok(revision) => {
            let reloaded = state.reload_config().unwrap_or(incoming);
            ok_json(json!({
                "ok": true,
                "revision": revision,
                "config": redact_config_secrets(&reloaded),
            }))
        }
        Err(err) => err_response(err),
    }
}

async fn handle_import_ccr(State(state): State<GatewayState>, body: Bytes) -> Response {
    let raw_str = String::from_utf8_lossy(&body).trim().to_string();

    let (source_label, json_to_import) = if raw_str.is_empty() || raw_str == "{}" {
        let default_path = default_ccr_config_path();
        match std::fs::read_to_string(&default_path) {
            Ok(contents) => (default_path.display().to_string(), contents),
            Err(err) => {
                return not_found_response(format!(
                    "could not read default CCR config at '{}': {err}",
                    default_path.display()
                ));
            }
        }
    } else {
        let parsed: Value = match serde_json::from_str(&raw_str) {
            Ok(v) => v,
            Err(err) => {
                return err_response(UrError::validation(format!(
                    "invalid CCR import JSON: {err}"
                )));
            }
        };

        if let Some(path_str) = parsed
            .get("path")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let expanded = expand_tilde(path_str);
            match std::fs::read_to_string(&expanded) {
                Ok(contents) => (expanded.display().to_string(), contents),
                Err(err) => {
                    return not_found_response(format!(
                        "could not read CCR config at '{}': {err}",
                        expanded.display()
                    ));
                }
            }
        } else if let Some(inner_json) = parsed.get("config").filter(|v| v.is_object()) {
            (
                "inline JSON".to_string(),
                serde_json::to_string(inner_json).unwrap_or_default(),
            )
        } else {
            ("inline JSON".to_string(), raw_str)
        }
    };

    let imported = match import_ccr_config(&json_to_import) {
        Ok(cfg) => cfg,
        Err(err) => return err_response(err),
    };

    // Merge imported providers, scenarios, rules, and proxy/timeout settings cleanly into current config
    let mut merged = state.current_config();
    let imported_providers_count = imported.providers.len();
    for acc in imported.providers {
        if let Some(pos) = merged.providers.iter().position(|p| p.id == acc.id) {
            merged.providers[pos] = acc;
        } else {
            merged.providers.push(acc);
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
    if imported.scenarios.long_context_threshold != 60_000 {
        merged.scenarios.long_context_threshold = imported.scenarios.long_context_threshold;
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
    for rule in imported.rules {
        if let Some(pos) = merged.rules.iter().position(|r| r.id == rule.id) {
            merged.rules[pos] = rule;
        } else {
            merged.rules.push(rule);
        }
    }
    if imported.server.proxy_url.is_some() {
        merged.server.proxy_url = imported.server.proxy_url;
    }
    if imported.server.api_timeout_ms != 600_000 {
        merged.server.api_timeout_ms = imported.server.api_timeout_ms;
    }

    if let Err(err) = state.storage.save_config(&merged, None) {
        return err_response(err);
    }
    let reloaded = state.reload_config().unwrap_or(merged);

    ok_json(json!({
        "ok": true,
        "source": source_label,
        "imported_providers": imported_providers_count,
        "message": format!("Imported {imported_providers_count} provider(s) and routing scenarios from {source_label}"),
        "config": redact_config_secrets(&reloaded),
    }))
}

// ── Routing Scenarios, Rules & Dry-Run Simulation ──────────────────────────────

async fn handle_get_scenarios(State(state): State<GatewayState>) -> Response {
    ok_json(state.current_config().scenarios)
}

async fn handle_put_scenarios(State(state): State<GatewayState>, body: Bytes) -> Response {
    let scenarios: ScenarioRoutingConfig = match serde_json::from_slice(&body) {
        Ok(s) => s,
        Err(err) => {
            return err_response(UrError::validation(format!(
                "invalid ScenarioRoutingConfig payload: {err}"
            )));
        }
    };

    let mut cfg = state.current_config();
    cfg.scenarios = scenarios.clone();
    if let Err(err) = state.storage.save_config(&cfg, None) {
        return err_response(err);
    }
    let _ = state.reload_config();
    ok_json(scenarios)
}

async fn handle_list_rules(State(state): State<GatewayState>) -> Response {
    match state.storage.list_routing_rules() {
        Ok(items) => ok_json(json!({
            "total": items.len(),
            "items": items,
        })),
        Err(err) => err_response(err),
    }
}

async fn handle_upsert_rule(State(state): State<GatewayState>, body: Bytes) -> Response {
    let mut rule: RoutingRule = match serde_json::from_slice(&body) {
        Ok(r) => r,
        Err(err) => {
            return err_response(UrError::validation(format!(
                "invalid RoutingRule payload: {err}"
            )));
        }
    };
    if rule.id.trim().is_empty() {
        rule.id = format!("rule-{}", &Uuid::new_v4().simple().to_string()[..8]);
    }
    if rule.name.trim().is_empty() {
        rule.name = rule.id.clone();
    }

    if let Err(err) = state.storage.upsert_routing_rule(&rule) {
        return err_response(err);
    }
    let _ = state.reload_config();
    ok_json(json!({ "ok": true, "rule": rule }))
}

async fn handle_delete_rule(
    State(state): State<GatewayState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match state.storage.delete_routing_rule(&id) {
        Ok(true) => {
            let _ = state.reload_config();
            ok_json(json!({ "ok": true, "deleted": true, "id": id }))
        }
        Ok(false) => not_found_response(format!("routing rule '{id}' not found")),
        Err(err) => err_response(err),
    }
}

#[derive(Debug, Default, Deserialize)]
struct SimulateRoutePayload {
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    prompt: Option<String>,
    #[serde(default)]
    system: Option<String>,
    #[serde(default)]
    token_count: Option<u64>,
    #[serde(default)]
    estimated_tokens: Option<u64>,
    #[serde(default)]
    has_images: Option<bool>,
    #[serde(default)]
    has_tools: Option<bool>,
    #[serde(default)]
    thinking: Option<bool>,
    #[serde(default)]
    has_thinking: Option<bool>,
    #[serde(default)]
    is_web_search: Option<bool>,
    #[serde(default)]
    is_background: Option<bool>,
    #[serde(default)]
    profile_name: Option<String>,
    #[serde(default)]
    session_id: Option<String>,
    #[serde(default)]
    client_format: Option<WireFormat>,
    #[serde(default)]
    headers: HashMap<String, String>,
}

async fn handle_simulate_route(State(state): State<GatewayState>, body: Bytes) -> Response {
    let payload: SimulateRoutePayload = if body.is_empty() {
        SimulateRoutePayload::default()
    } else {
        match serde_json::from_slice(&body) {
            Ok(p) => p,
            Err(err) => {
                return err_response(UrError::validation(format!(
                    "invalid simulation payload: {err}"
                )));
            }
        }
    };

    let model = payload
        .model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("auto")
        .to_string();
    let prompt = payload.prompt.unwrap_or_default();
    let has_images = payload.has_images.unwrap_or(false);
    let has_tools = payload.has_tools.unwrap_or(false);
    let has_thinking = payload.thinking.or(payload.has_thinking).unwrap_or(false);

    let mut content = Vec::new();
    if !prompt.is_empty() {
        content.push(ContentPart::text(prompt.clone()));
    }
    if has_images {
        content.push(ContentPart::image_url(
            "https://example.invalid/simulated-image.png",
            None,
        ));
    }
    if content.is_empty() {
        content.push(ContentPart::text("Hello"));
    }

    let mut req = CanonicalRequest {
        model: model.clone(),
        system: payload.system,
        ..CanonicalRequest::default()
    };
    req.messages.push(CanonicalMessage {
        role: CanonicalRole::User,
        content,
        name: None,
        tool_call_id: None,
    });
    if has_thinking {
        req.thinking = Some(ur_core::ThinkingConfig {
            enabled: true,
            budget_tokens: Some(8_192),
            effort: None,
        });
    }
    if has_tools {
        req.tools.push(CanonicalTool {
            name: "simulated_tool".to_string(),
            description: Some("Simulated tool for route dry-run".to_string()),
            input_schema: json!({"type": "object", "properties": {}}),
            tool_type: None,
            cache_control: None,
        });
    }

    let token_override = payload
        .token_count
        .or(payload.estimated_tokens)
        .filter(|&t| t > 0);
    let client_format = payload.client_format.unwrap_or(WireFormat::OpenAiChat);
    let mut input = RouteInput::from_canonical_request(&req, client_format, payload.headers);
    input.session_id = payload.session_id;
    input.profile_name = payload.profile_name;
    if let Some(tokens) = token_override {
        input.estimated_tokens = tokens;
    }
    if let Some(ws) = payload.is_web_search {
        input.is_web_search = ws;
    }
    if let Some(bg) = payload.is_background {
        input.is_background = bg;
    }

    let cfg = state.current_config();
    let decision = state.routing.route_async(&input, &cfg).await;

    let resolved_provider = decision
        .candidates
        .first()
        .map(|c| c.provider_id.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| decision.trace.resolved_provider.clone());
    let resolved_model = decision
        .candidates
        .first()
        .map(|c| c.model.clone())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| decision.trace.resolved_model.clone());
    let resolved_account_id = decision
        .candidates
        .first()
        .and_then(|c| c.account_id.clone())
        .or_else(|| decision.trace.resolved_account_id.clone());
    let thinking_label = decision
        .thinking
        .as_ref()
        .map(|t| t.raw_suffix.clone())
        .or_else(|| decision.trace.thinking_level.map(|lvl| lvl.to_string()));

    // Build human-readable trace steps for console.html AND include full structured trace
    let mut trace_steps = Vec::new();
    trace_steps.push(format!("Ingress model: {model}"));
    if !decision.scenario.is_empty() {
        trace_steps.push(format!("Matched scenario: {}", decision.scenario));
    }
    if let Some(ref rn) = decision
        .trace
        .matched_rule_name
        .as_ref()
        .or(decision.matched_rule.as_ref())
    {
        trace_steps.push(format!("Matched rule: {rn}"));
    }
    if let Some(ref cn) = decision.combo_name {
        let strat = decision
            .trace
            .combo_strategy
            .map(|s| s.as_str())
            .unwrap_or("priority");
        trace_steps.push(format!("Expanded combo '{cn}' using strategy '{strat}'"));
    }
    if let Some(ref tl) = thinking_label {
        trace_steps.push(format!("Thinking level: {tl}"));
    }
    let mode_label = match &decision.execution_mode {
        ExecutionMode::Single => "single".to_string(),
        ExecutionMode::Fusion { panel, judge } => format!(
            "fusion ({} panel models -> judge {}:{})",
            panel.len(),
            judge.provider_id,
            judge.model
        ),
        ExecutionMode::Pipeline { stages } => format!("pipeline ({} stages)", stages.len()),
    };
    trace_steps.push(format!(
        "Resolved target: {resolved_provider} / {resolved_model} (mode: {mode_label}, {} candidate(s))",
        decision.candidates.len()
    ));

    let candidates_json: Vec<Value> = decision
        .candidates
        .iter()
        .map(|c| {
            json!({
                "provider_id": c.provider_id,
                "account_id": c.account_id,
                "model": c.model,
                "thinking": c.thinking.as_ref().map(|t| t.raw_suffix.as_str()),
                "score": c.score,
                "reason": c.reason,
            })
        })
        .collect();

    ok_json(json!({
        "requested_model": model,
        "provider_id": resolved_provider,
        "target_provider": resolved_provider,
        "resolved_model": resolved_model,
        "target_model": resolved_model,
        "account_id": resolved_account_id,
        "scenario": decision.scenario,
        "matched_rule_id": decision.trace.matched_rule_id,
        "matched_rule": decision.trace.matched_rule_name.clone().or(decision.matched_rule.clone()),
        "combo_name": decision.combo_name,
        "combo_strategy": decision.trace.combo_strategy.map(|s| s.as_str()),
        "thinking": thinking_label,
        "estimated_tokens": decision.trace.estimated_input_tokens,
        "execution_mode": mode_label,
        "candidates": candidates_json,
        "trace": trace_steps,
        "route_trace": decision.trace,
    }))
}

// ── Combos CRUD ────────────────────────────────────────────────────────────────

async fn handle_list_combos(State(state): State<GatewayState>) -> Response {
    match state.storage.list_combos() {
        Ok(items) => ok_json(json!({
            "total": items.len(),
            "items": items,
        })),
        Err(err) => err_response(err),
    }
}

#[derive(Debug, Deserialize)]
struct ComboTargetPayload {
    #[serde(default)]
    target: Option<String>,
    #[serde(default)]
    provider: Option<String>,
    #[serde(default)]
    account_id: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    weight: Option<u32>,
    #[serde(default)]
    priority: Option<i32>,
    #[serde(default)]
    enabled: Option<bool>,
    #[serde(default)]
    role: Option<String>,
}

#[derive(Debug, Deserialize)]
struct UpsertComboPayload {
    #[serde(default)]
    id: Option<String>,
    name: String,
    #[serde(default)]
    strategy: Option<String>,
    #[serde(default)]
    targets: Vec<ComboTargetPayload>,
    #[serde(default)]
    judge_model: Option<String>,
    #[serde(default)]
    sticky_limit: Option<u32>,
    #[serde(default)]
    max_retries: Option<u32>,
    #[serde(default)]
    enabled: Option<bool>,
}

async fn handle_upsert_combo(State(state): State<GatewayState>, body: Bytes) -> Response {
    let payload: UpsertComboPayload = match serde_json::from_slice(&body) {
        Ok(p) => p,
        Err(err) => {
            return err_response(UrError::validation(format!("invalid combo payload: {err}")));
        }
    };

    let name = payload.name.trim().to_string();
    if name.is_empty() {
        return err_response(UrError::validation("combo name must not be empty"));
    }

    let id = payload
        .id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| name.clone());

    let strategy = match payload
        .strategy
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(raw) => match ComboStrategy::from_str(raw) {
            Ok(s) => s,
            Err(err) => return err_response(err),
        },
        None => ComboStrategy::Priority,
    };

    let mut targets = Vec::with_capacity(payload.targets.len());
    for (idx, t) in payload.targets.into_iter().enumerate() {
        let target_str = t
            .target
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| {
                let prov = t
                    .provider
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                let mod_name = t.model.as_deref().map(str::trim).filter(|s| !s.is_empty());
                match (prov, mod_name) {
                    (Some(p), Some(m)) => Some(format!("{p},{m}")),
                    (Some(p), None) => Some(p.to_string()),
                    (None, Some(m)) => Some(m.to_string()),
                    (None, None) => None,
                }
            });

        let Some(target) = target_str else {
            continue;
        };
        targets.push(ComboTarget {
            target,
            account_id: clean_opt_string(t.account_id),
            model: clean_opt_string(t.model),
            weight: t.weight.unwrap_or(1).max(1),
            priority: t.priority.unwrap_or((idx + 1) as i32),
            enabled: t.enabled.unwrap_or(true),
            role: clean_opt_string(t.role),
        });
    }

    let combo = ComboConfig {
        id,
        name,
        strategy,
        targets,
        judge_model: clean_opt_string(payload.judge_model),
        sticky_limit: payload.sticky_limit.unwrap_or(0),
        max_retries: payload.max_retries.unwrap_or(3),
        enabled: payload.enabled.unwrap_or(true),
    };

    if let Err(err) = state.storage.upsert_combo(&combo) {
        return err_response(err);
    }
    let _ = state.reload_config();
    ok_json(json!({ "ok": true, "combo": combo }))
}

async fn handle_delete_combo(
    State(state): State<GatewayState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match state.storage.delete_combo(&id) {
        Ok(true) => {
            let _ = state.reload_config();
            ok_json(json!({ "ok": true, "deleted": true, "id": id }))
        }
        Ok(false) => not_found_response(format!("combo '{id}' not found")),
        Err(err) => err_response(err),
    }
}

// ── Profiles CRUD ──────────────────────────────────────────────────────────────

async fn handle_list_profiles(State(state): State<GatewayState>) -> Response {
    match state.storage.list_profiles() {
        Ok(items) => ok_json(json!({
            "total": items.len(),
            "active_profile_id": state.current_config().active_profile_id,
            "items": items,
        })),
        Err(err) => err_response(err),
    }
}

async fn handle_upsert_profile(State(state): State<GatewayState>, body: Bytes) -> Response {
    let mut profile: ProfileConfig = match serde_json::from_slice(&body) {
        Ok(p) => p,
        Err(err) => {
            return err_response(UrError::validation(format!(
                "invalid ProfileConfig payload: {err}"
            )));
        }
    };
    if profile.id.trim().is_empty() {
        profile.id = profile.name.trim().to_ascii_lowercase().replace(' ', "-");
    }
    if let Err(err) = state.storage.upsert_profile(&profile) {
        return err_response(err);
    }
    let _ = state.reload_config();
    ok_json(json!({ "ok": true, "profile": profile }))
}

async fn handle_delete_profile(
    State(state): State<GatewayState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match state.storage.delete_profile(&id) {
        Ok(true) => {
            let _ = state.reload_config();
            ok_json(json!({ "ok": true, "deleted": true, "id": id }))
        }
        Ok(false) => not_found_response(format!("profile '{id}' not found")),
        Err(err) => err_response(err),
    }
}

// ── Presets ────────────────────────────────────────────────────────────────────

async fn handle_list_presets() -> Response {
    let items = builtin_presets();
    ok_json(json!({
        "total": items.len(),
        "items": items,
    }))
}

async fn handle_apply_preset(
    State(state): State<GatewayState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    let mut cfg = state.current_config();
    let preset = match apply_preset_to_config(&mut cfg, &id) {
        Ok(p) => p,
        Err(err) => return err_response(err),
    };
    if let Err(err) = state.storage.save_config(&cfg, None) {
        return err_response(err);
    }
    let reloaded = state.reload_config().unwrap_or(cfg);
    ok_json(json!({
        "ok": true,
        "preset": preset,
        "config": redact_config_secrets(&reloaded),
    }))
}

// ── Coding Agents Detection & One-Click Setup ──────────────────────────────────

async fn handle_list_agents(State(state): State<GatewayState>) -> Response {
    let base_url = state.gateway_base_url();
    let detected = detect_installed_agents_for_gateway(&base_url);
    let cfg = state.current_config();
    let model_providers = ur_providers::configured_model_providers(&cfg.providers, |account| {
        state.discovered_models(account)
    });
    let default_key = if cfg.server.api_key.is_some() {
        "YOUR_GATEWAY_KEY"
    } else {
        "ur-local"
    };

    let items: Vec<Value> = detected
        .into_iter()
        .map(|det| {
            let spec = find_agent(&det.id);
            let snippet = generate_agent_snippet(&det.id, &base_url, default_key, None).ok();
            let mut val = serde_json::to_value(&det).unwrap_or_else(|_| json!({}));
            if let Some(obj) = val.as_object_mut() {
                // External agent URLs may contain credentials in the path or query.
                obj.remove("detected_base_url");
                obj.insert("configured".to_string(), json!(det.pointed_at_router));
                if let Some(s) = spec {
                    obj.insert(
                        "protocol".to_string(),
                        json!(s.preferred_wire_format.as_str()),
                    );
                    obj.insert("description".to_string(), json!(s.description));
                    obj.insert("auto_patchable".to_string(), json!(s.supports_auto_patch));
                    obj.insert("acp_capable".to_string(), json!(s.supports_acp));
                    obj.insert(
                        "setup_instructions".to_string(),
                        json!(s.setup_instructions),
                    );
                    if let Some(cfg_path) = s.config_path_template {
                        obj.insert("default_config_path".to_string(), json!(cfg_path));
                    }
                }
                if let Some(sn) = snippet {
                    obj.insert("env_snippet".to_string(), json!(sn.shell_exports));
                    obj.insert("launch_command".to_string(), json!(sn.launch_command));
                }
            }
            val
        })
        .collect();

    ok_json(json!({
        "total": items.len(),
        "gateway_url": base_url,
        "model_providers": model_providers,
        "items": items,
    }))
}

#[derive(Debug, Default, Deserialize)]
struct AgentSetupPayload {
    #[serde(default)]
    live: bool,
    #[serde(default)]
    dry_run: Option<bool>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    api_key: Option<String>,
}

async fn handle_setup_agent(
    State(state): State<GatewayState>,
    AxumPath(id): AxumPath<String>,
    body: Bytes,
) -> Response {
    let payload: AgentSetupPayload = if body.is_empty() {
        AgentSetupPayload::default()
    } else {
        match serde_json::from_slice(&body) {
            Ok(p) => p,
            Err(err) => {
                return err_response(UrError::validation(format!(
                    "invalid agent setup payload: {err}"
                )));
            }
        }
    };

    let Some(spec) = find_agent(&id) else {
        return not_found_response(format!("unknown coding agent '{id}'"));
    };

    let base_url = state.gateway_base_url();
    let cfg = state.current_config();
    let preview_key = if payload.api_key.is_some() || cfg.server.api_key.is_some() {
        "YOUR_GATEWAY_KEY"
    } else {
        "ur-local"
    };
    let api_key = payload
        .api_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .or(cfg.server.api_key)
        .unwrap_or_else(|| "ur-local".to_string());
    let model = payload
        .model
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let dry_run = payload.dry_run.unwrap_or(false);
    let live = payload.live
        && model.is_some_and(|m| m.contains('/'))
        && matches!(spec.id, "pi" | "opencode" | "codex" | "claude-code");
    let base_url = if live {
        format!("{base_url}/agent/{}", spec.id)
    } else {
        base_url
    };

    let snippet = match generate_agent_snippet(spec.id, &base_url, preview_key, model) {
        Ok(s) => s,
        Err(err) => return err_response(err),
    };

    if !spec.supports_auto_patch {
        return ok_json(json!({
            "ok": true,
            "agent_id": spec.id,
            "auto_patched": false,
            "patch": Value::Null,
            "snippet": snippet,
            "message": format!("{} requires manual configuration; follow the returned setup instructions.", spec.name),
        }));
    }

    match apply_agent_config(spec.id, &base_url, &api_key, model, dry_run) {
        Ok(patch) => {
            if !dry_run
                && let Some(target) = model
                && let Err(err) = state
                    .storage
                    .kv_set(&format!("desktop.agent-target.{}", spec.id), target)
                    .and_then(|_| {
                        state.storage.kv_set(
                            &format!("desktop.live-route.{}", spec.id),
                            if live { "scoped" } else { "off" },
                        )
                    })
            {
                return err_response(err);
            }
            let target_path = patch.target_path.display().to_string();
            let msg = if dry_run {
                format!("Dry-run preview generated for {target_path}")
            } else if patch.changed {
                format!("Patched {} at {target_path}", spec.name)
            } else {
                format!("{} is already configured at {target_path}", spec.name)
            };
            ok_json(json!({
                "ok": true,
                "agent_id": spec.id,
                "auto_patched": !dry_run,
                "config_path": target_path,
                "patch": {
                    "agent_id": patch.agent_id, "format":patch.format,
                    "target_path":target_path, "backup_path":patch.backup_path,
                    "dry_run":patch.dry_run,"created_new":patch.created_new,"changed":patch.changed
                },
                "snippet": snippet,
                "message": msg,
            }))
        }
        Err(err) => err_response(err),
    }
}

// ── Request Logs & Inspection ──────────────────────────────────────────────────

#[derive(Debug, Default, Deserialize)]
struct LogsQuery {
    #[serde(default)]
    limit: Option<usize>,
    #[serde(default)]
    offset: Option<usize>,
    #[serde(default)]
    provider: Option<String>,
    #[serde(default)]
    q: Option<String>,
}

async fn handle_list_logs(
    State(state): State<GatewayState>,
    Query(query): Query<LogsQuery>,
) -> Response {
    let limit = query.limit.unwrap_or(100).clamp(1, 1_000);
    let offset = query.offset.unwrap_or(0);
    let provider = query
        .provider
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let search = query.q.as_deref().map(str::trim).filter(|s| !s.is_empty());

    let items = match state
        .storage
        .list_request_logs(limit, offset, provider, search)
    {
        Ok(rows) => rows,
        Err(err) => return err_response(err),
    };
    let total = state
        .storage
        .count_request_logs(provider, search)
        .unwrap_or(items.len() as u64);

    ok_json(json!({
        "total": total,
        "limit": limit,
        "offset": offset,
        "items": items,
    }))
}

async fn handle_get_log_detail(
    State(state): State<GatewayState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match state.storage.get_request_log_detail(&id) {
        Ok(Some(detail)) => ok_json(detail),
        Ok(None) => not_found_response(format!("request log '{id}' not found")),
        Err(err) => err_response(err),
    }
}

// ── Usage Analytics & Timeseries ───────────────────────────────────────────────

#[derive(Debug, Default, Deserialize)]
struct UsageQuery {
    #[serde(default)]
    days: Option<u32>,
    #[serde(default)]
    hours: Option<u32>,
}

async fn handle_usage(
    State(state): State<GatewayState>,
    Query(query): Query<UsageQuery>,
) -> Response {
    let days = query.days.unwrap_or(30).clamp(1, 365);
    let hours = query.hours.unwrap_or(24).clamp(1, 24 * 90);

    let summary = match state.storage.get_usage_summary(days) {
        Ok(s) => s,
        Err(err) => return err_response(err),
    };
    let timeseries = match state.storage.get_timeseries_buckets(hours) {
        Ok(ts) => ts,
        Err(err) => return err_response(err),
    };

    // Flatten UsageSummary fields at top level for console.html AND nest `summary` + `timeseries`
    let mut body = serde_json::to_value(&summary).unwrap_or_else(|_| json!({}));
    if let Some(obj) = body.as_object_mut() {
        obj.insert("days".to_string(), json!(days));
        obj.insert("hours".to_string(), json!(hours));
        obj.insert(
            "summary".to_string(),
            serde_json::to_value(&summary).unwrap_or_default(),
        );
        obj.insert(
            "timeseries".to_string(),
            serde_json::to_value(&timeseries).unwrap_or_default(),
        );
    }

    ok_json(body)
}

// ── Gateway Client API Keys ────────────────────────────────────────────────────

async fn handle_list_keys(State(state): State<GatewayState>) -> Response {
    let records = match state.storage.list_api_keys() {
        Ok(r) => r,
        Err(err) => return err_response(err),
    };

    let items: Vec<Value> = records
        .into_iter()
        .map(|rec| {
            json!({
                "id": rec.policy.id,
                "name": rec.policy.name,
                "key_prefix": rec.policy.key_prefix,
                "enabled": rec.policy.enabled,
                "allowed_models": rec.policy.allowed_models,
                "allowed_providers": rec.policy.allowed_providers,
                "rpm_limit": rec.policy.rpm_limit,
                "daily_budget_usd": rec.policy.daily_budget_usd,
                "created_at": rec.policy.created_at,
                "requests": rec.total_requests,
                "total_requests": rec.total_requests,
                "total_cost_usd": rec.total_cost_usd,
                "last_used_at": rec.last_used_at,
                "policy": rec.policy,
            })
        })
        .collect();

    ok_json(json!({
        "total": items.len(),
        "items": items,
    }))
}

#[derive(Debug, Deserialize)]
struct CreateKeyPayload {
    name: String,
    #[serde(default)]
    allowed_models: Vec<String>,
    #[serde(default)]
    allowed_providers: Vec<String>,
    #[serde(default)]
    rpm_limit: Option<u32>,
    #[serde(default)]
    daily_budget_usd: Option<f64>,
    #[serde(default)]
    enabled: Option<bool>,
}

async fn handle_create_key(State(state): State<GatewayState>, body: Bytes) -> Response {
    let payload: CreateKeyPayload = match serde_json::from_slice(&body) {
        Ok(p) => p,
        Err(err) => {
            return err_response(UrError::validation(format!(
                "invalid create API key payload: {err}"
            )));
        }
    };

    let name = payload.name.trim().to_string();
    if name.is_empty() {
        return err_response(UrError::validation("API key name must not be empty"));
    }

    let plaintext = generate_client_api_key();
    let mut policy = ApiKeyPolicy::new_from_secret(name, &plaintext);
    policy.enabled = payload.enabled.unwrap_or(true);
    policy.allowed_models = payload.allowed_models;
    policy.allowed_providers = payload.allowed_providers;
    policy.rpm_limit = payload.rpm_limit;
    policy.daily_budget_usd = payload.daily_budget_usd;

    if let Err(err) = state.storage.upsert_api_key(&policy) {
        return err_response(err);
    }
    let _ = state.reload_config();

    ok_json(json!({
        "ok": true,
        "id": policy.id,
        "key": plaintext,
        "api_key": plaintext,
        "policy": policy,
    }))
}

async fn handle_delete_key(
    State(state): State<GatewayState>,
    AxumPath(id): AxumPath<String>,
) -> Response {
    match state.storage.delete_api_key(&id) {
        Ok(true) => {
            let _ = state.reload_config();
            ok_json(json!({ "ok": true, "deleted": true, "id": id }))
        }
        Ok(false) => not_found_response(format!("API key '{id}' not found")),
        Err(err) => err_response(err),
    }
}

// ── FTS5 Context Archive Search ────────────────────────────────────────────────

#[derive(Debug, Default, Deserialize)]
struct ArchiveSearchQuery {
    #[serde(default)]
    q: Option<String>,
    #[serde(default)]
    limit: Option<usize>,
}

async fn handle_archive_search(
    State(state): State<GatewayState>,
    Query(query): Query<ArchiveSearchQuery>,
) -> Response {
    let q = query.q.as_deref().unwrap_or("").trim();
    let limit = query.limit.unwrap_or(20).clamp(1, 200);

    match state.storage.search_context_archive(q, limit) {
        Ok(hits) => ok_json(json!({
            "query": q,
            "total": hits.len(),
            "hits": hits,
            "items": hits,
        })),
        Err(err) => err_response(err),
    }
}

// ── Real-Time SSE Telemetry Stream ─────────────────────────────────────────────

async fn handle_events_sse(
    State(state): State<GatewayState>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let rx = state.events_tx.subscribe();
    let shutdown_rx = state.shutdown_tx.as_ref().map(|tx| tx.subscribe());
    let initial = LiveEvent::GatewayStatusUpdate {
        status: Box::new(state.status_snapshot()),
    };

    let initial_stream =
        stream::once(async move { Ok::<Event, Infallible>(live_event_to_sse(&initial)) });

    let live_stream = BroadcastStream::new(rx).filter_map(|item| async move {
        match item {
            Ok(ev) => Some(Ok::<Event, Infallible>(live_event_to_sse(&ev))),
            Err(_) => None,
        }
    });

    let shutdown_signal = async move {
        match shutdown_rx {
            Some(mut rx) => loop {
                if *rx.borrow() {
                    break;
                }
                if rx.changed().await.is_err() {
                    break;
                }
            },
            None => std::future::pending::<()>().await,
        }
    };

    Sse::new(
        initial_stream
            .chain(live_stream)
            .take_until(shutdown_signal),
    )
    .keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(10))
            .text("keep-alive"),
    )
}

fn live_event_to_sse(event: &LiveEvent) -> Event {
    let event_name = match event {
        LiveEvent::RequestStarted { .. } => "request-started",
        LiveEvent::RequestCompleted { .. } => "request-completed",
        LiveEvent::RouteDecision { .. } => "route-decision",
        LiveEvent::ProviderHealthChanged { .. } => "provider-health-changed",
        LiveEvent::CircuitStateChanged { .. } => "circuit-state-changed",
        LiveEvent::ConfigReloaded { .. } => "config-reloaded",
        LiveEvent::QuotaWarning { .. } => "quota-warning",
        LiveEvent::GatewayStatusUpdate { .. } => "gateway-status-update",
    };

    let data = serde_json::to_string(event).unwrap_or_else(|_| "{}".to_string());
    Event::default().event(event_name).data(data)
}

// ── Circuit Breaker Reset ──────────────────────────────────────────────────────

async fn handle_reset_circuit(
    State(state): State<GatewayState>,
    AxumPath(provider_id): AxumPath<String>,
) -> Response {
    let canonical = state
        .providers
        .get(&provider_id)
        .map(|s| s.id)
        .unwrap_or_else(|| provider_id.clone());

    let prev = state
        .routing
        .resilience()
        .provider_circuit_state(&canonical);
    state.routing.resilience().reset_circuit(&canonical);

    // Also clear cooldowns & model lockouts for all accounts belonging to this provider
    let cfg = state.current_config();
    let mut reset_accounts = Vec::new();
    for acc in &cfg.providers {
        let acc_canon = state
            .providers
            .get(&acc.provider_id)
            .map(|s| s.id)
            .unwrap_or_else(|| acc.provider_id.clone());
        if acc_canon.eq_ignore_ascii_case(&canonical) {
            state.routing.resilience().reset_account(&acc.id);
            reset_accounts.push(acc.id.clone());
        }
    }

    let prev_core = CircuitState::from(prev);
    if prev_core != CircuitState::Closed {
        state.emit_event(LiveEvent::CircuitStateChanged {
            account_id: reset_accounts.first().cloned().unwrap_or_default(),
            provider_id: canonical.clone(),
            from: prev_core,
            to: CircuitState::Closed,
            reason: Some("manual circuit breaker reset via management API".to_string()),
            timestamp: Utc::now(),
        });
    }

    let info = state.routing.resilience().provider_circuit_info(&canonical);
    ok_json(json!({
        "ok": true,
        "provider_id": canonical,
        "previous_state": prev.as_str(),
        "state": info.state.as_str(),
        "reset_accounts": reset_accounts,
    }))
}

// ── Helpers ────────────────────────────────────────────────────────────────────

fn ok_json<T: Serialize>(value: T) -> Response {
    (StatusCode::OK, axum::Json(value)).into_response()
}

fn err_response(err: UrError) -> Response {
    let status =
        StatusCode::from_u16(err.status_code()).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    (
        status,
        axum::Json(json!({
            "ok": false,
            "error": {
                "code": err.error_code(),
                "message": err.to_string(),
            }
        })),
    )
        .into_response()
}

fn not_found_response(message: impl Into<String>) -> Response {
    (
        StatusCode::NOT_FOUND,
        axum::Json(json!({
            "ok": false,
            "error": {
                "code": "not_found",
                "message": message.into(),
            }
        })),
    )
        .into_response()
}

fn clean_opt_string(input: Option<String>) -> Option<String> {
    input
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Preserve an existing stored secret if the submitted value matches its redacted preview.
fn preserve_redacted_secret(incoming: Option<String>, existing: Option<&str>) -> Option<String> {
    match (incoming, existing) {
        (Some(val), Some(old)) if val == redact_secret(old) => Some(old.to_string()),
        (Some(val), _) => Some(val),
        (None, Some(old)) => Some(old.to_string()),
        (None, None) => None,
    }
}

/// Preserve redacted secrets across an entire `PUT /api/v1/config` submission.
fn restore_redacted_config_secrets(incoming: &mut UltimateConfig, existing: &UltimateConfig) {
    if let (Some(new_key), Some(old_key)) = (
        incoming.server.api_key.as_deref(),
        existing.server.api_key.as_deref(),
    ) && new_key == redact_secret(old_key)
    {
        incoming.server.api_key = Some(old_key.to_string());
    }

    if let (Some(new_key), Some(old_key)) = (
        incoming.virtual_models.web_search_api_key.as_deref(),
        existing.virtual_models.web_search_api_key.as_deref(),
    ) && new_key == redact_secret(old_key)
    {
        incoming.virtual_models.web_search_api_key = Some(old_key.to_string());
    }

    let existing_by_id: HashMap<&str, &ProviderAccountConfig> = existing
        .providers
        .iter()
        .map(|p| (p.id.as_str(), p))
        .collect();

    for acc in &mut incoming.providers {
        if let Some(old) = existing_by_id.get(acc.id.as_str()) {
            if let (Some(new_v), Some(old_v)) = (acc.api_key.as_deref(), old.api_key.as_deref())
                && new_v == redact_secret(old_v)
            {
                acc.api_key = Some(old_v.to_string());
            }
            if let (Some(new_v), Some(old_v)) = (
                acc.oauth_access_token.as_deref(),
                old.oauth_access_token.as_deref(),
            ) && new_v == redact_secret(old_v)
            {
                acc.oauth_access_token = Some(old_v.to_string());
            }
            if let (Some(new_v), Some(old_v)) = (
                acc.oauth_refresh_token.as_deref(),
                old.oauth_refresh_token.as_deref(),
            ) && new_v == redact_secret(old_v)
            {
                acc.oauth_refresh_token = Some(old_v.to_string());
            }
            if let (Some(new_v), Some(old_v)) = (acc.cookie.as_deref(), old.cookie.as_deref())
                && new_v == redact_secret(old_v)
            {
                acc.cookie = Some(old_v.to_string());
            }
        }
    }
}

fn parse_auth_kind(raw: &str) -> Option<AuthKind> {
    if let Ok(parsed) = AuthKind::from_str(raw) {
        return Some(parsed);
    }
    let norm = raw.trim().to_ascii_lowercase().replace('_', "-");
    match norm.as_str() {
        "oauth" | "pkce" => Some(AuthKind::OAuthPkce),
        "device-code" => Some(AuthKind::OAuthDeviceCode),
        _ => None,
    }
}

fn generate_client_api_key() -> String {
    let mut bytes = [0u8; 24];
    rand::rng().fill_bytes(&mut bytes);
    format!("ur-sk-{}", hex::encode(bytes))
}

fn default_ccr_config_path() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".claude-code-router")
        .join("config.json")
}

fn expand_tilde(path: &str) -> PathBuf {
    if let Some(stripped) = path.strip_prefix("~/") {
        return dirs::home_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join(stripped);
    }
    PathBuf::from(path)
}
