//! Inbound LLM inference routes covering Anthropic Messages, OpenAI Chat & Completions,
//! OpenAI Responses, Google Gemini, Ollama, OpenAI `/v1/models`, specialty pass-through
//! endpoints (embeddings, images, audio TTS/STT, rerank, web search), `/health`, and `/`.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, Uri};
use axum::response::{IntoResponse, Redirect, Response};
use axum::routing::{get, post};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{Map, Value, json};
use ur_core::{
    ApiKeyPolicy, Capability, ProviderAccountConfig, UrError, UrResult, WireFormat,
    estimate_request_tokens, parse_model_spec_with_providers,
};
use ur_providers::{ProviderSpec, resolve_upstream_request};

use crate::executor::{InferenceRequest, execute_inference};
use crate::state::GatewayState;

/// Optional query parameters extracted on inbound inference routes (e.g. Gemini `?key=...&alt=sse`).
#[derive(Debug, Default, Deserialize)]
pub struct InferenceQuery {
    #[serde(default)]
    pub key: Option<String>,
    #[serde(default)]
    pub alt: Option<String>,
}

/// Build the Axum sub-router containing all inbound inference, models, specialty, and health routes.
pub fn inference_router() -> Router<GatewayState> {
    Router::new()
        // Root & health
        .route("/", get(handle_root))
        .route("/health", get(handle_health))
        // Anthropic Messages API
        .route("/agent/{agent}/v1/messages", post(handle_anthropic_messages))
        .route("/agent/{agent}/v1/messages/count_tokens", post(handle_anthropic_count_tokens))
        .route("/agent/{agent}/v1/chat/completions", post(handle_openai_chat))
        .route("/agent/{agent}/v1/responses", post(handle_openai_responses))
        .route("/agent/{agent}/v1/models", get(handle_list_models))
        .route("/v1/messages", post(handle_anthropic_messages))
        .route("/messages", post(handle_anthropic_messages))
        .route(
            "/v1/messages/count_tokens",
            post(handle_anthropic_count_tokens),
        )
        .route(
            "/messages/count_tokens",
            post(handle_anthropic_count_tokens),
        )
        // OpenAI Chat & legacy Completions API
        .route("/v1/chat/completions", post(handle_openai_chat))
        .route("/chat/completions", post(handle_openai_chat))
        .route("/v1/completions", post(handle_openai_completions))
        // OpenAI Responses API
        .route("/v1/responses", post(handle_openai_responses))
        .route("/responses", post(handle_openai_responses))
        // Google Gemini API
        .route("/v1beta/models/{*model_action}", post(handle_gemini))
        .route("/v1/models/{*model_action}", post(handle_gemini))
        // Ollama API
        .route("/api/chat", post(handle_ollama_chat))
        .route("/v1/api/chat", post(handle_ollama_chat))
        .route("/api/tags", get(handle_ollama_tags))
        .route("/v1/api/tags", get(handle_ollama_tags))
        // OpenAI Models catalog
        .route("/v1/models", get(handle_list_models))
        .route("/models", get(handle_list_models))
        // Specialty pass-through / proxied endpoints
        .route("/v1/embeddings", post(handle_embeddings))
        .route("/v1/images/generations", post(handle_images_generations))
        .route("/v1/audio/speech", post(handle_audio_speech))
        .route(
            "/v1/audio/transcriptions",
            post(handle_audio_transcriptions),
        )
        .route("/v1/rerank", post(handle_rerank))
        .route("/v1/search", post(handle_search))
}

// ── Authentication & Error Formatting ─────────────────────────────────────────

/// Authenticate an inbound inference request against `config.server.api_key` or
/// `storage.verify_api_key(...)`.
///
/// When neither `server.api_key` nor any active client API keys are configured, local
/// requests are allowed seamlessly (matching CCR / 9router UX).
pub fn authenticate_request(
    state: &GatewayState,
    headers: &HeaderMap,
    query_key: Option<&str>,
) -> UrResult<Option<ApiKeyPolicy>> {
    let cfg = state.current_config();
    let server_key = cfg
        .server
        .api_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    // A disabled key must not turn off authentication. Never fail open on a storage error.
    if server_key.is_none() && state.local_listener() && !state.storage.has_client_keys()? {
        return Ok(None);
    }

    let provided = extract_inbound_api_key(headers, query_key).ok_or_else(|| {
        UrError::unauthorized(
            "missing API key (supply Authorization: Bearer <key>, x-api-key header, or ?key= query param)",
        )
    })?;

    if let Some(master) = server_key
        && constant_time_eq(master.as_bytes(), provided.as_bytes())
    {
        return Ok(None);
    }

    if let Some(policy) = state.storage.verify_api_key(&provided)? {
        return Ok(Some(policy));
    }

    Err(UrError::unauthorized("invalid or revoked API key"))
}

fn extract_inbound_api_key(headers: &HeaderMap, query_key: Option<&str>) -> Option<String> {
    if let Some(auth) = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    {
        let trimmed = auth.trim();
        if let Some(rest) = trimmed
            .strip_prefix("Bearer ")
            .or_else(|| trimmed.strip_prefix("bearer "))
        {
            let tok = rest.trim();
            if !tok.is_empty() {
                return Some(tok.to_string());
            }
        } else if !trimmed.is_empty() && !trimmed.contains(' ') {
            return Some(trimmed.to_string());
        }
    }

    for header_name in ["x-api-key", "x-goog-api-key", "api-key"] {
        if let Some(val) = headers.get(header_name).and_then(|v| v.to_str().ok()) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }

    query_key
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Format a [`UrError`] into the appropriate client wire-format JSON error response.
pub fn error_response_for_format(format: WireFormat, err: UrError) -> Response {
    let status = StatusCode::from_u16(err.status_code()).unwrap_or(StatusCode::BAD_GATEWAY);
    let body = match format {
        WireFormat::AnthropicMessages => err.to_anthropic_error_json(),
        WireFormat::Gemini
        | WireFormat::GeminiCli
        | WireFormat::Vertex
        | WireFormat::Antigravity => json!({
            "error": {
                "code": err.status_code(),
                "message": err.to_string(),
                "status": err.error_code().to_ascii_uppercase(),
            }
        }),
        WireFormat::Ollama => json!({
            "error": err.to_string(),
        }),
        _ => err.to_openai_error_json(),
    };

    let mut resp = (status, Json(body)).into_response();
    if let Some(retry_after) = err.retry_after_secs()
        && let Ok(hv) = HeaderValue::from_str(&retry_after.to_string())
    {
        resp.headers_mut()
            .insert(axum::http::header::RETRY_AFTER, hv);
    }
    resp
}

fn headers_to_map(headers: &HeaderMap) -> HashMap<String, String> {
    let mut map = HashMap::with_capacity(headers.len());
    for (name, value) in headers {
        if let Ok(val_str) = value.to_str() {
            map.insert(name.as_str().to_string(), val_str.to_string());
        }
    }
    map
}

// ── Root & Health ─────────────────────────────────────────────────────────────

async fn handle_root(State(state): State<GatewayState>, headers: HeaderMap) -> Response {
    let accept = headers
        .get(axum::http::header::ACCEPT)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    let prefers_json = accept.contains("application/json") && !accept.contains("text/html");

    if prefers_json {
        let status = state.status_snapshot();
        return Json(json!({
            "name": "Ultimate Router",
            "version": status.version,
            "running": status.running,
            "host": status.host,
            "port": status.port,
            "uptime_secs": status.uptime_secs,
            "ui_url": "/ui",
            "endpoints": {
                "anthropic": "/v1/messages",
                "openai_chat": "/v1/chat/completions",
                "openai_responses": "/v1/responses",
                "gemini": "/v1beta/models/{model}:generateContent",
                "ollama": "/api/chat",
                "models": "/v1/models",
                "mcp": "/mcp",
                "a2a": "/.well-known/agent.json",
                "management": "/api/v1/status",
                "events": "/api/v1/events",
            }
        }))
        .into_response();
    }

    Redirect::temporary("/ui").into_response()
}

async fn handle_health(State(state): State<GatewayState>) -> impl IntoResponse {
    let status = state.status_snapshot();
    Json(json!({
        "status": "ok",
        "running": status.running,
        "version": status.version,
        "uptime_secs": status.uptime_secs,
        "active_requests": status.active_requests,
        "total_requests": status.total_requests,
        "active_providers": status.active_providers,
        "healthy_providers": status.healthy_providers,
    }))
}

// ── Core Inference Handlers ───────────────────────────────────────────────────

struct DispatchInput {
    format: WireFormat,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    query: InferenceQuery,
    model_hint: Option<String>,
    stream_override: Option<bool>,
    body: Value,
}

async fn dispatch_inference(state: GatewayState, input: DispatchInput) -> Response {
    let DispatchInput {
        format,
        method,
        uri,
        headers,
        query,
        model_hint,
        stream_override,
        body,
    } = input;

    let api_key_policy = match authenticate_request(&state, &headers, query.key.as_deref()) {
        Ok(policy) => policy,
        Err(err) => return error_response_for_format(format, err),
    };

    let req = InferenceRequest {
        ingress_format: format,
        method: method.to_string(),
        path: uri.path().to_string(),
        body,
        model_hint,
        stream_override,
        headers: headers_to_map(&headers),
        api_key_policy,
    };

    match execute_inference(state, req).await {
        Ok(resp) => resp,
        Err(err) => error_response_for_format(format, err),
    }
}

async fn handle_anthropic_messages(
    State(state): State<GatewayState>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    Query(query): Query<InferenceQuery>,
    Json(body): Json<Value>,
) -> Response {
    dispatch_inference(
        state,
        DispatchInput {
            format: WireFormat::AnthropicMessages,
            method,
            uri,
            headers,
            query,
            model_hint: None,
            stream_override: None,
            body,
        },
    )
    .await
}

async fn handle_anthropic_count_tokens(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Query(query): Query<InferenceQuery>,
    Json(body): Json<Value>,
) -> Response {
    if let Err(err) = authenticate_request(&state, &headers, query.key.as_deref()) {
        return error_response_for_format(WireFormat::AnthropicMessages, err);
    }
    let input_tokens = estimate_request_tokens(&body);
    Json(json!({ "input_tokens": input_tokens })).into_response()
}

async fn handle_openai_chat(
    State(state): State<GatewayState>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    Query(query): Query<InferenceQuery>,
    Json(body): Json<Value>,
) -> Response {
    dispatch_inference(
        state,
        DispatchInput {
            format: WireFormat::OpenAiChat,
            method,
            uri,
            headers,
            query,
            model_hint: None,
            stream_override: None,
            body,
        },
    )
    .await
}

async fn handle_openai_completions(
    State(state): State<GatewayState>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    Query(query): Query<InferenceQuery>,
    Json(body): Json<Value>,
) -> Response {
    let api_key_policy = match authenticate_request(&state, &headers, query.key.as_deref()) {
        Ok(policy) => policy,
        Err(err) => return error_response_for_format(WireFormat::OpenAiChat, err),
    };

    let Some(obj) = body.as_object() else {
        return error_response_for_format(
            WireFormat::OpenAiChat,
            UrError::validation("completions request body must be a JSON object"),
        );
    };

    let prompt_text = match obj.get("prompt") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(arr)) => arr
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("\n"),
        _ => String::new(),
    };

    let is_stream = obj.get("stream").and_then(Value::as_bool).unwrap_or(false);
    let mut chat_body = obj.clone();
    chat_body.remove("prompt");
    chat_body.insert(
        "messages".to_string(),
        json!([{ "role": "user", "content": prompt_text }]),
    );

    let req = InferenceRequest {
        ingress_format: WireFormat::OpenAiChat,
        method: method.to_string(),
        path: uri.path().to_string(),
        body: Value::Object(chat_body),
        model_hint: None,
        stream_override: Some(is_stream),
        headers: headers_to_map(&headers),
        api_key_policy,
    };

    let resp = match execute_inference(state, req).await {
        Ok(r) => r,
        Err(err) => return error_response_for_format(WireFormat::OpenAiChat, err),
    };

    if is_stream || !resp.status().is_success() {
        return resp;
    }

    // Transform OpenAI Chat JSON into legacy `text_completion` JSON format
    let (parts, resp_body) = resp.into_parts();
    let Ok(bytes) = axum::body::to_bytes(resp_body, 16 * 1024 * 1024).await else {
        return error_response_for_format(
            WireFormat::OpenAiChat,
            UrError::internal("failed reading completion body"),
        );
    };
    let Ok(chat_json) = serde_json::from_slice::<Value>(&bytes) else {
        return Response::from_parts(parts, axum::body::Body::from(bytes));
    };

    let text = chat_json
        .pointer("/choices/0/message/content")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_string();
    let finish_reason = chat_json
        .pointer("/choices/0/finish_reason")
        .cloned()
        .unwrap_or_else(|| json!("stop"));
    let legacy = json!({
        "id": chat_json.get("id").cloned().unwrap_or_else(|| json!("cmpl-ur")),
        "object": "text_completion",
        "created": chat_json.get("created").cloned().unwrap_or_else(|| json!(Utc::now().timestamp())),
        "model": chat_json.get("model").cloned().unwrap_or_else(|| json!("")),
        "choices": [{
            "text": text,
            "index": 0,
            "logprobs": null,
            "finish_reason": finish_reason,
        }],
        "usage": chat_json.get("usage").cloned().unwrap_or_else(|| json!({})),
    });

    let mut out = (StatusCode::OK, Json(legacy)).into_response();
    for header_name in [
        "x-ur-request-id",
        "x-ur-provider",
        "x-ur-model",
        "x-ur-scenario",
    ] {
        if let Some(val) = parts.headers.get(header_name) {
            out.headers_mut().insert(
                axum::http::HeaderName::from_static(header_name),
                val.clone(),
            );
        }
    }
    out
}

async fn handle_openai_responses(
    State(state): State<GatewayState>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    Query(query): Query<InferenceQuery>,
    Json(body): Json<Value>,
) -> Response {
    dispatch_inference(
        state,
        DispatchInput {
            format: WireFormat::OpenAiResponses,
            method,
            uri,
            headers,
            query,
            model_hint: None,
            stream_override: None,
            body,
        },
    )
    .await
}

async fn handle_gemini(
    State(state): State<GatewayState>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    Path(model_action): Path<String>,
    Query(query): Query<InferenceQuery>,
    Json(body): Json<Value>,
) -> Response {
    let cleaned = model_action.trim_start_matches('/');
    let (model_part, action) = match cleaned.rsplit_once(':') {
        Some((m, a)) => (m, Some(a)),
        None => (cleaned, None),
    };
    let model = model_part
        .strip_prefix("models/")
        .unwrap_or(model_part)
        .trim()
        .to_string();

    let stream_override = match action {
        Some("streamGenerateContent") => Some(true),
        Some("generateContent") => Some(false),
        Some("countTokens") => {
            if let Err(err) = authenticate_request(&state, &headers, query.key.as_deref()) {
                return error_response_for_format(WireFormat::Gemini, err);
            }
            let tokens = estimate_request_tokens(&body);
            return Json(json!({ "totalTokens": tokens })).into_response();
        }
        Some(other) => {
            return error_response_for_format(
                WireFormat::Gemini,
                UrError::validation(format!("unsupported Gemini model action ':{other}'")),
            );
        }
        None => query.alt.as_deref().map(|a| a.eq_ignore_ascii_case("sse")),
    };

    dispatch_inference(
        state,
        DispatchInput {
            format: WireFormat::Gemini,
            method,
            uri,
            headers,
            query,
            model_hint: (!model.is_empty()).then_some(model),
            stream_override,
            body,
        },
    )
    .await
}

async fn handle_ollama_chat(
    State(state): State<GatewayState>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    Query(query): Query<InferenceQuery>,
    Json(body): Json<Value>,
) -> Response {
    dispatch_inference(
        state,
        DispatchInput {
            format: WireFormat::Ollama,
            method,
            uri,
            headers,
            query,
            model_hint: None,
            stream_override: None,
            body,
        },
    )
    .await
}

// ── Models & Ollama Tags Listing ──────────────────────────────────────────────

async fn handle_list_models(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Query(query): Query<InferenceQuery>,
) -> Response {
    if let Err(err) = authenticate_request(&state, &headers, query.key.as_deref()) {
        return error_response_for_format(WireFormat::OpenAiChat, err);
    }

    let entries = collect_available_models(&state);
    let created = state.started_at.timestamp();
    let data: Vec<Value> = entries
        .into_iter()
        .map(|(id, owned_by)| {
            json!({
                "id": id,
                "object": "model",
                "created": created,
                "owned_by": owned_by,
            })
        })
        .collect();

    Json(json!({
        "object": "list",
        "data": data,
    }))
    .into_response()
}

async fn handle_ollama_tags(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Query(query): Query<InferenceQuery>,
) -> Response {
    if let Err(err) = authenticate_request(&state, &headers, query.key.as_deref()) {
        return error_response_for_format(WireFormat::Ollama, err);
    }

    let entries = collect_available_models(&state);
    let modified_at = state.started_at.to_rfc3339();
    let models: Vec<Value> = entries
        .into_iter()
        .map(|(id, owned_by)| {
            json!({
                "name": id,
                "model": id,
                "modified_at": modified_at,
                "size": 0,
                "digest": "",
                "details": {
                    "family": owned_by,
                    "format": "ultimate-router",
                }
            })
        })
        .collect();

    Json(json!({ "models": models })).into_response()
}

fn collect_available_models(state: &GatewayState) -> Vec<(String, String)> {
    let cfg = state.current_config();
    let mut seen = HashSet::new();
    let mut out = Vec::new();

    let mut push_model = |id: String, owner: String| {
        let trimmed = id.trim().to_string();
        if !trimmed.is_empty() && seen.insert(trimmed.clone()) {
            out.push((trimmed, owner));
        }
    };

    // 1. Virtual auto / scenario models
    push_model("auto".to_string(), "ultimate-router".to_string());
    for agent in ["pi", "opencode", "codex", "claude-code"] {
        if state
            .storage
            .kv_get(&format!("desktop.live-route.{agent}"))
            .ok()
            .flatten()
            .as_deref()
            == Some("on")
        {
            push_model(format!("ur-live-{agent}"), "ultimate-router".to_string());
        }
    }
    if cfg.virtual_models.vision_bridge_model.is_some() {
        push_model("vision-bridge".to_string(), "ultimate-router".to_string());
    }
    if cfg.virtual_models.web_search_provider.is_some() {
        push_model("web-search".to_string(), "ultimate-router".to_string());
    }

    // 2. Configured enabled Combos
    for combo in &cfg.combos {
        if combo.enabled {
            push_model(combo.name.clone(), "ultimate-router-combo".to_string());
        }
    }

    // 3. Configured enabled Provider Account models + their catalog defaults
    for acc in &cfg.providers {
        if !acc.enabled {
            continue;
        }
        let owner = acc.provider_id.clone();
        for model in &acc.models {
            push_model(model.clone(), owner.clone());
            push_model(format!("{}/{}", acc.provider_id, model), owner.clone());
        }
        if acc.models.is_empty() || acc.models.iter().any(|model| model == "*") {
            let defaults = state
                .discovered_models(acc)
                .or_else(|| {
                    state
                        .resolve_provider_spec(&acc.provider_id, Some(acc))
                        .map(|spec| spec.default_models)
                })
                .unwrap_or_default();
            for model in defaults {
                if owner != "mel" {
                    push_model(model.clone(), owner.clone());
                }
                push_model(format!("{owner}/{model}"), owner.clone());
            }
        }
    }

    // 4. Configured scenario target models (if any)
    for target in [
        cfg.scenarios.default.as_deref(),
        cfg.scenarios.background.as_deref(),
        cfg.scenarios.think.as_deref(),
        cfg.scenarios.long_context.as_deref(),
        cfg.scenarios.web_search.as_deref(),
        cfg.scenarios.image.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        let t = target.trim();
        if !t.is_empty() {
            push_model(t.to_string(), "ultimate-router-scenario".to_string());
        }
    }

    out
}

// ── Specialty Pass-Through / Proxied Endpoints ────────────────────────────────

async fn handle_embeddings(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Query(query): Query<InferenceQuery>,
    Json(body): Json<Value>,
) -> Response {
    proxy_specialty_json(
        state,
        headers,
        query,
        body,
        Capability::Embeddings,
        "/embeddings",
        &[
            "openai",
            "voyage-ai",
            "cohere",
            "openrouter",
            "mistral",
            "ollama-local",
        ],
    )
    .await
}

async fn handle_images_generations(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Query(query): Query<InferenceQuery>,
    Json(body): Json<Value>,
) -> Response {
    proxy_specialty_json(
        state,
        headers,
        query,
        body,
        Capability::ImageGen,
        "/images/generations",
        &["openai", "together", "fireworks", "xai", "fal", "replicate"],
    )
    .await
}

fn specialty_policy(
    state: &GatewayState,
    policy: Option<&ApiKeyPolicy>,
    provider: &str,
    model: &str,
) -> UrResult<()> {
    if let Some(key) = policy {
        if key.daily_budget_usd.is_some() || (model.is_empty() && !key.allowed_models.is_empty()) {
            return Err(UrError::unauthorized(
                "Cannot enforce this key's limits for this endpoint",
            ));
        }
        state.check_api_key_policy(key, model, Some(provider))?;
    }
    Ok(())
}

async fn handle_audio_speech(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Query(query): Query<InferenceQuery>,
    Json(body): Json<Value>,
) -> Response {
    let policy = match authenticate_request(&state, &headers, query.key.as_deref()) {
        Ok(policy) => policy,
        Err(err) => return error_response_for_format(WireFormat::OpenAiChat, err),
    };

    let model_str = body.get("model").and_then(Value::as_str).unwrap_or("");
    let (spec, account, clean_model) = match select_specialty_provider(
        &state,
        model_str,
        Capability::AudioTts,
        &["openai", "elevenlabs", "groq", "deepgram"],
    ) {
        Ok(found) => found,
        Err(err) => return error_response_for_format(WireFormat::OpenAiChat, err),
    };

    if let Err(err) = specialty_policy(&state, policy.as_ref(), &spec.id, &clean_model) {
        return error_response_for_format(WireFormat::OpenAiChat, err);
    }

    let mut outbound = body;
    if let Some(obj) = outbound.as_object_mut()
        && !clean_model.is_empty()
    {
        obj.insert("model".to_string(), Value::String(clean_model));
    }

    let url = match build_specialty_url(&spec, &account, "/audio/speech") {
        Ok(u) => u,
        Err(err) => return error_response_for_format(WireFormat::OpenAiChat, err),
    };
    let resolved_headers = match resolve_specialty_headers(&spec, &account) {
        Ok(h) => h,
        Err(err) => return error_response_for_format(WireFormat::OpenAiChat, err),
    };

    let timeout_ms = state.current_config().server.api_timeout_ms.max(1_000);
    let mut req = state
        .http_client
        .post(&url)
        .timeout(Duration::from_millis(timeout_ms));
    for (k, v) in resolved_headers {
        if !k.eq_ignore_ascii_case("accept") {
            req = req.header(k, v);
        }
    }

    match req.json(&outbound).send().await {
        Ok(resp) => forward_raw_reqwest_response(resp).await,
        Err(err) => error_response_for_format(
            WireFormat::OpenAiChat,
            UrError::upstream(502, format!("audio/speech proxy failed: {err}")),
        ),
    }
}

async fn handle_audio_transcriptions(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Query(query): Query<InferenceQuery>,
    body_bytes: Bytes,
) -> Response {
    let policy = match authenticate_request(&state, &headers, query.key.as_deref()) {
        Ok(policy) => policy,
        Err(err) => return error_response_for_format(WireFormat::OpenAiChat, err),
    };

    let (spec, account, _) = match select_specialty_provider(
        &state,
        "",
        Capability::AudioStt,
        &["openai", "groq", "deepgram", "fireworks"],
    ) {
        Ok(found) => found,
        Err(err) => return error_response_for_format(WireFormat::OpenAiChat, err),
    };

    if let Err(err) = specialty_policy(&state, policy.as_ref(), &spec.id, "") {
        return error_response_for_format(WireFormat::OpenAiChat, err);
    }

    let url = match build_specialty_url(&spec, &account, "/audio/transcriptions") {
        Ok(u) => u,
        Err(err) => return error_response_for_format(WireFormat::OpenAiChat, err),
    };
    let resolved_headers = match resolve_specialty_headers(&spec, &account) {
        Ok(h) => h,
        Err(err) => return error_response_for_format(WireFormat::OpenAiChat, err),
    };

    let timeout_ms = state.current_config().server.api_timeout_ms.max(1_000);
    let mut req = state
        .http_client
        .post(&url)
        .timeout(Duration::from_millis(timeout_ms));
    for (k, v) in resolved_headers {
        if !k.eq_ignore_ascii_case("content-type") {
            req = req.header(k, v);
        }
    }
    if let Some(ct) = headers.get(axum::http::header::CONTENT_TYPE)
        && let Ok(ct_str) = ct.to_str()
    {
        req = req.header(reqwest::header::CONTENT_TYPE, ct_str);
    }

    match req.body(body_bytes).send().await {
        Ok(resp) => forward_raw_reqwest_response(resp).await,
        Err(err) => error_response_for_format(
            WireFormat::OpenAiChat,
            UrError::upstream(502, format!("audio/transcriptions proxy failed: {err}")),
        ),
    }
}

async fn handle_rerank(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Query(query): Query<InferenceQuery>,
    Json(body): Json<Value>,
) -> Response {
    proxy_specialty_json(
        state,
        headers,
        query,
        body,
        Capability::Rerank,
        "/rerank",
        &["cohere", "jina", "voyage-ai", "siliconflow", "together"],
    )
    .await
}

async fn handle_search(
    State(state): State<GatewayState>,
    headers: HeaderMap,
    Query(query): Query<InferenceQuery>,
    Json(body): Json<Value>,
) -> Response {
    let policy = match authenticate_request(&state, &headers, query.key.as_deref()) {
        Ok(policy) => policy,
        Err(err) => return error_response_for_format(WireFormat::OpenAiChat, err),
    };

    let cfg = state.current_config();
    let preferred_provider = body
        .get("provider")
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| cfg.virtual_models.web_search_provider.clone());

    let (spec, mut account, _) = if let Some(pref) = preferred_provider {
        match select_specialty_provider(
            &state,
            &format!("{pref},search"),
            Capability::WebSearch,
            &[],
        ) {
            Ok(found) => found,
            Err(_) => {
                // Allow virtual_models.web_search_provider + web_search_api_key without an account row
                if let Some(spec) = state.providers.get(&pref) {
                    let acc = ProviderAccountConfig {
                        id: format!("virtual-search-{}", spec.id),
                        provider_id: spec.id.clone(),
                        label: spec.name.clone(),
                        enabled: true,
                        api_key: cfg.virtual_models.web_search_api_key.clone(),
                        ..ProviderAccountConfig::default()
                    };
                    (spec, acc, String::new())
                } else {
                    return error_response_for_format(
                        WireFormat::OpenAiChat,
                        UrError::routing(format!(
                            "configured web search provider '{pref}' not found in provider catalog"
                        )),
                    );
                }
            }
        }
    } else {
        match select_specialty_provider(
            &state,
            "",
            Capability::WebSearch,
            &["tavily-search", "exa-search", "brave-search", "perplexity"],
        ) {
            Ok(found) => found,
            Err(err) => return error_response_for_format(WireFormat::OpenAiChat, err),
        }
    };

    if let Err(err) = specialty_policy(&state, policy.as_ref(), &spec.id, "search") {
        return error_response_for_format(WireFormat::OpenAiChat, err);
    }

    if account.api_key.is_none() && cfg.virtual_models.web_search_api_key.is_some() {
        account.api_key = cfg.virtual_models.web_search_api_key.clone();
    }

    let url = account
        .base_url_override
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| spec.base_url.trim())
        .to_string();
    let resolved_headers = match resolve_specialty_headers(&spec, &account) {
        Ok(h) => h,
        Err(err) => return error_response_for_format(WireFormat::OpenAiChat, err),
    };

    let timeout_ms = cfg.server.api_timeout_ms.max(1_000);
    let mut req = state
        .http_client
        .post(&url)
        .timeout(Duration::from_millis(timeout_ms));
    for (k, v) in resolved_headers {
        req = req.header(k, v);
    }

    match req.json(&body).send().await {
        Ok(resp) => forward_raw_reqwest_response(resp).await,
        Err(err) => error_response_for_format(
            WireFormat::OpenAiChat,
            UrError::upstream(502, format!("web search proxy failed: {err}")),
        ),
    }
}

async fn proxy_specialty_json(
    state: GatewayState,
    headers: HeaderMap,
    query: InferenceQuery,
    mut body: Value,
    capability: Capability,
    endpoint_suffix: &str,
    fallback_providers: &[&str],
) -> Response {
    let policy = match authenticate_request(&state, &headers, query.key.as_deref()) {
        Ok(policy) => policy,
        Err(err) => return error_response_for_format(WireFormat::OpenAiChat, err),
    };

    let model_str = body
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();

    let (spec, account, clean_model) =
        match select_specialty_provider(&state, &model_str, capability, fallback_providers) {
            Ok(found) => found,
            Err(err) => return error_response_for_format(WireFormat::OpenAiChat, err),
        };

    if let Err(err) = specialty_policy(&state, policy.as_ref(), &spec.id, &clean_model) {
        return error_response_for_format(WireFormat::OpenAiChat, err);
    }

    if let Some(obj) = body.as_object_mut()
        && !clean_model.is_empty()
    {
        obj.insert("model".to_string(), Value::String(clean_model));
    }

    let url = match build_specialty_url(&spec, &account, endpoint_suffix) {
        Ok(u) => u,
        Err(err) => return error_response_for_format(WireFormat::OpenAiChat, err),
    };
    let resolved_headers = match resolve_specialty_headers(&spec, &account) {
        Ok(h) => h,
        Err(err) => return error_response_for_format(WireFormat::OpenAiChat, err),
    };

    let timeout_ms = state.current_config().server.api_timeout_ms.max(1_000);
    let mut req = state
        .http_client
        .post(&url)
        .timeout(Duration::from_millis(timeout_ms));
    for (k, v) in resolved_headers {
        req = req.header(k, v);
    }

    match req.json(&body).send().await {
        Ok(resp) => forward_raw_reqwest_response(resp).await,
        Err(err) => error_response_for_format(
            WireFormat::OpenAiChat,
            UrError::upstream(
                502,
                format!("upstream proxy to {endpoint_suffix} failed: {err}"),
            ),
        ),
    }
}

fn select_specialty_provider(
    state: &GatewayState,
    model_str: &str,
    capability: Capability,
    preferred_ids: &[&str],
) -> UrResult<(ProviderSpec, ProviderAccountConfig, String)> {
    let cfg = state.current_config();
    let extra_providers: Vec<&str> = cfg
        .providers
        .iter()
        .map(|p| p.provider_id.as_str())
        .collect();
    let parsed = parse_model_spec_with_providers(model_str, &extra_providers);

    // 1. Explicit `provider,model` or `provider/model` in request body
    if let Some(explicit_prov) = parsed.provider.as_deref() {
        let target_canon = state
            .providers
            .get(explicit_prov)
            .map(|s| s.id)
            .unwrap_or_else(|| explicit_prov.to_string());
        if let Some(acc) = cfg.providers.iter().find(|a| {
            a.enabled
                && (a.provider_id.eq_ignore_ascii_case(explicit_prov)
                    || a.provider_id.eq_ignore_ascii_case(&target_canon))
        }) && let Some(spec) = state.resolve_provider_spec(&acc.provider_id, Some(acc))
        {
            return Ok((spec, acc.clone(), parsed.model));
        }
    }

    // 2. Any enabled account whose ProviderSpec advertises the requested capability
    let mut enabled_accounts: Vec<&ProviderAccountConfig> =
        cfg.providers.iter().filter(|a| a.enabled).collect();
    enabled_accounts.sort_by_key(|a| a.priority);

    for acc in &enabled_accounts {
        if let Some(spec) = state.resolve_provider_spec(&acc.provider_id, Some(acc))
            && spec.has_capability(capability)
        {
            return Ok((spec, (*acc).clone(), parsed.model));
        }
    }

    // 3. Preferred well-known providers for this capability
    for pref in preferred_ids {
        if let Some(acc) = enabled_accounts
            .iter()
            .find(|a| a.provider_id.eq_ignore_ascii_case(pref))
            && let Some(spec) = state.resolve_provider_spec(&acc.provider_id, Some(acc))
        {
            return Ok((spec, (*acc).clone(), parsed.model));
        }
    }

    Err(UrError::routing(format!(
        "no configured provider account supports capability '{capability}'; add a compatible provider account in Ultimate Router"
    )))
}

fn build_specialty_url(
    spec: &ProviderSpec,
    account: &ProviderAccountConfig,
    suffix: &str,
) -> UrResult<String> {
    let raw_base = account
        .base_url_override
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| spec.base_url.trim());
    if raw_base.is_empty() {
        return Err(UrError::config(format!(
            "provider '{}' has an empty base_url",
            spec.id
        )));
    }
    let trimmed = raw_base.trim_end_matches('/');
    if trimmed.ends_with(suffix) {
        Ok(trimmed.to_string())
    } else {
        Ok(format!("{trimmed}{suffix}"))
    }
}

fn resolve_specialty_headers(
    spec: &ProviderSpec,
    account: &ProviderAccountConfig,
) -> UrResult<Vec<(String, String)>> {
    let resolved = resolve_upstream_request(spec, account, "", false)?;
    Ok(resolved.headers)
}

async fn forward_raw_reqwest_response(resp: reqwest::Response) -> Response {
    let status = StatusCode::from_u16(resp.status().as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    let content_type = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("application/json")
        .to_string();

    let bytes = resp.bytes().await.unwrap_or_default();
    let mut headers = HeaderMap::new();
    if let Ok(val) = HeaderValue::from_str(&content_type) {
        headers.insert(axum::http::header::CONTENT_TYPE, val);
    }

    // Ensure JSON error bodies remain valid JSON if upstream returned empty body on error
    if !status.is_success() && bytes.is_empty() {
        let fallback = Value::Object(Map::from_iter([(
            "error".to_string(),
            json!({ "message": format!("upstream returned HTTP {}", status.as_u16()) }),
        )]));
        return (status, Json(fallback)).into_response();
    }

    (status, headers, bytes).into_response()
}
