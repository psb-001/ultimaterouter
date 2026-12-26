//! Upstream URL resolution, authentication & header assembly, and live connection probing.

use std::collections::HashSet;
use std::time::{Duration, Instant};

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use ur_core::{AuthKind, ProviderAccountConfig, UrError, UrResult, WireFormat};

use crate::catalog::{ProviderSpec, derive_models_url};

/// Default HTTP timeout applied when probing provider connectivity.
const CONNECTION_TEST_TIMEOUT: Duration = Duration::from_secs(10);

/// Fully resolved upstream HTTP target ready to be dispatched by the gateway.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedUpstreamRequest {
    pub url: String,
    pub wire_format: WireFormat,
    pub headers: Vec<(String, String)>,
}

/// Outcome of probing a provider's models / health endpoint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectionTestResult {
    pub ok: bool,
    pub latency_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_code: Option<u16>,
    #[serde(default)]
    pub discovered_models: Vec<String>,
    pub message: String,
}

/// Resolve the exact upstream URL, effective wire format, and complete HTTP header set
/// for calling `spec` using `account` credentials.
///
/// Precedence rules:
/// - `account.wire_format_override` overrides `spec.wire_format`.
/// - `account.base_url_override` overrides `spec.base_url`.
/// - Headers are merged case-insensitively in increasing precedence:
///   defaults -> `spec.extra_headers` -> auth header -> `account.extra_headers`.
pub fn resolve_upstream_request(
    spec: &ProviderSpec,
    account: &ProviderAccountConfig,
    model: &str,
    stream: bool,
) -> UrResult<ResolvedUpstreamRequest> {
    let wire_format = account.wire_format_override.unwrap_or(spec.wire_format);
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

    let clean_model = model.trim();
    let api_key_for_query = if matches!(spec.auth_kind, AuthKind::ApiKey | AuthKind::CustomHeader) {
        non_empty(account.api_key.as_deref())
    } else {
        None
    };

    let url = resolve_endpoint_url(
        raw_base,
        wire_format,
        clean_model,
        stream,
        api_key_for_query,
        spec.auth_kind == AuthKind::ApiKey && spec.auth_header.is_none(),
    )?;

    let url = if spec.id == "mel" {
        format!(
            "{}/v1/agent/stream",
            url.trim_end_matches('/')
                .trim_end_matches("/v1/agent/stream")
                .trim_end_matches("/v1")
        )
    } else {
        url
    };
    let headers = build_request_headers(spec, account, wire_format, stream, false)?;

    Ok(ResolvedUpstreamRequest {
        url,
        wire_format,
        headers,
    })
}

/// Probe a provider's models endpoint (or fallback base URL) with a 10-second timeout
/// and return latency, HTTP status, discovered model IDs, and a diagnostic message.
pub async fn test_provider_connection(
    client: &reqwest::Client,
    spec: &ProviderSpec,
    account: &ProviderAccountConfig,
) -> ConnectionTestResult {
    let start = Instant::now();
    let wire_format = account.wire_format_override.unwrap_or(spec.wire_format);

    let probe_url = match resolve_probe_url(spec, account, wire_format) {
        Ok(url) => url,
        Err(err) => {
            return ConnectionTestResult {
                ok: false,
                latency_ms: start.elapsed().as_millis() as u64,
                status_code: None,
                discovered_models: Vec::new(),
                message: err.to_string(),
            };
        }
    };

    let headers = match build_request_headers(spec, account, wire_format, false, true) {
        Ok(h) => h,
        Err(err) => {
            return ConnectionTestResult {
                ok: false,
                latency_ms: start.elapsed().as_millis() as u64,
                status_code: None,
                discovered_models: Vec::new(),
                message: err.to_string(),
            };
        }
    };

    let mut req = client.get(&probe_url).timeout(CONNECTION_TEST_TIMEOUT);
    for (name, value) in &headers {
        req = req.header(name.as_str(), value.as_str());
    }

    let resp = match req.send().await {
        Ok(r) => r,
        Err(err) => {
            return ConnectionTestResult {
                ok: false,
                latency_ms: start.elapsed().as_millis() as u64,
                status_code: None,
                discovered_models: Vec::new(),
                message: format!("Connection failed: {}", err.without_url()),
            };
        }
    };

    let status_code = resp.status().as_u16();
    let is_success = resp.status().is_success();
    let html = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.to_ascii_lowercase().starts_with("text/html"));
    let body = resp.text().await.unwrap_or_default();
    let latency_ms = start.elapsed().as_millis() as u64;

    if !is_success {
        let snippet = if html {
            String::new()
        } else {
            truncate_snippet(&body, 280)
        };
        let message = if snippet.is_empty() {
            format!("HTTP {status_code}")
        } else {
            format!("HTTP {status_code}: {snippet}")
        };
        return ConnectionTestResult {
            ok: false,
            latency_ms,
            status_code: Some(status_code),
            discovered_models: Vec::new(),
            message,
        };
    }

    if html || body.trim_start().starts_with('<') {
        return ConnectionTestResult {
            ok: false,
            latency_ms,
            status_code: Some(status_code),
            discovered_models: vec![],
            message:
                "The model endpoint returned a web page, not a model list. Check the provider URL."
                    .into(),
        };
    }
    if serde_json::from_str::<serde_json::Value>(&body).is_ok_and(|v| {
        v.get("error")
            .is_some_and(|e| !e.is_null() && e != false && e != "")
    }) {
        return ConnectionTestResult {
            ok: false,
            latency_ms,
            status_code: Some(status_code),
            discovered_models: vec![],
            message: "The model endpoint reported an error despite HTTP success.".into(),
        };
    }
    if spec.id == "mel" {
        let ok = serde_json::from_str::<serde_json::Value>(&body).is_ok_and(|v| v["auth"] == true);
        return ConnectionTestResult {
            ok,
            latency_ms,
            status_code: Some(status_code),
            discovered_models: vec![],
            message: if ok {
                "Mel session verified. Use auto or enter a Mel model ID. Inference not tested."
            } else {
                "Mel session not authenticated. Use a relay session token."
            }
            .into(),
        };
    }
    let opencode_catalog =
        spec.id == "opencode" && non_empty(account.base_url_override.as_deref()).is_none();
    let discovered_models = if opencode_catalog {
        let Some(models) = opencode_free_chat_models(&body) else {
            return ConnectionTestResult {
                ok: false,
                latency_ms,
                status_code: Some(status_code),
                discovered_models: vec![],
                message: "OpenCode returned an invalid model catalog.".into(),
            };
        };
        models
    } else if non_empty(account.base_url_override.as_deref()).is_none()
        && matches!(spec.id.as_str(), "workbuddy" | "codebuddy-cn")
    {
        tencent_config_models(&body)
    } else {
        extract_models_from_body(&body)
    };
    let message = if opencode_catalog {
        format!(
            "Found {} free chat models. OpenCode limits inference separately.",
            discovered_models.len()
        )
    } else if discovered_models.is_empty() {
        return ConnectionTestResult {
            ok: false,
            latency_ms,
            status_code: Some(status_code),
            discovered_models,
            message: "No models found. Inference not tested.".into(),
        };
    } else if spec.id == "workbuddy" {
        format!(
            "Found {} models. Inference not tested. WorkBuddy may require its official client.",
            discovered_models.len()
        )
    } else {
        format!(
            "Found {} models. Inference not tested.",
            discovered_models.len()
        )
    };

    ConnectionTestResult {
        ok: true,
        latency_ms,
        status_code: Some(status_code),
        discovered_models,
        message,
    }
}

// ── URL resolution ─────────────────────────────────────────────────────────────

fn resolve_endpoint_url(
    raw_base: &str,
    wire_format: WireFormat,
    model: &str,
    stream: bool,
    gemini_api_key: Option<&str>,
    attach_query_api_key: bool,
) -> UrResult<String> {
    let substituted = substitute_model_placeholders(raw_base, model);
    let mut parsed = match url::Url::parse(&substituted) {
        Ok(u) => u,
        Err(_) => {
            // Preserve custom/template non-URL endpoints (e.g. `{region}` placeholders) verbatim.
            return Ok(substituted);
        }
    };

    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return Ok(substituted);
    }

    let path = parsed.path().trim_end_matches('/').to_string();

    match wire_format {
        WireFormat::OpenAiChat => {
            let new_path = if path.ends_with("/chat/completions") {
                path
            } else if path.is_empty() {
                "/v1/chat/completions".to_string()
            } else {
                format!("{path}/chat/completions")
            };
            parsed.set_path(&new_path);
        }
        WireFormat::OpenAiResponses | WireFormat::Codex => {
            let new_path = if path.ends_with("/responses") {
                path
            } else if path.is_empty() {
                "/v1/responses".to_string()
            } else {
                format!("{path}/responses")
            };
            parsed.set_path(&new_path);
        }
        WireFormat::AnthropicMessages => {
            let new_path = if path.ends_with("/messages") {
                path
            } else if path.is_empty() {
                "/v1/messages".to_string()
            } else if path.ends_with("/v1") || path.ends_with("/v1beta") {
                format!("{path}/messages")
            } else {
                format!("{path}/v1/messages")
            };
            parsed.set_path(&new_path);
        }
        WireFormat::Gemini => {
            let action = if stream {
                "streamGenerateContent"
            } else {
                "generateContent"
            };
            let clean_model = model.strip_prefix("models/").unwrap_or(model);
            if !path.contains(":generateContent") && !path.contains(":streamGenerateContent") {
                let new_path = if path.ends_with("/models") {
                    format!("{path}/{clean_model}:{action}")
                } else if path.is_empty() {
                    format!("/v1beta/models/{clean_model}:{action}")
                } else {
                    format!("{path}/models/{clean_model}:{action}")
                };
                parsed.set_path(&new_path);
            }

            if stream && !has_query_param(&parsed, "alt") {
                parsed.query_pairs_mut().append_pair("alt", "sse");
            }
            if let Some(key) = gemini_api_key
                && !has_query_param(&parsed, "key")
            {
                parsed.query_pairs_mut().append_pair("key", key);
            }
        }
        WireFormat::GeminiCli | WireFormat::Antigravity => {
            let action = if stream {
                "streamGenerateContent"
            } else {
                "generateContent"
            };
            if !path.contains(":generateContent") && !path.contains(":streamGenerateContent") {
                let new_path = if path.ends_with("/v1internal") {
                    format!("{path}:{action}")
                } else if path.is_empty() {
                    format!("/v1internal:{action}")
                } else {
                    format!("{path}/v1internal:{action}")
                };
                parsed.set_path(&new_path);
            }
            if stream && !has_query_param(&parsed, "alt") {
                parsed.query_pairs_mut().append_pair("alt", "sse");
            }
        }
        WireFormat::Vertex => {
            let action = if stream {
                "streamGenerateContent"
            } else {
                "generateContent"
            };
            let clean_model = model.strip_prefix("models/").unwrap_or(model);
            if !path.contains(":generateContent")
                && !path.contains(":streamGenerateContent")
                && !path.contains(":rawPredict")
                && !path.contains(":streamRawPredict")
            {
                if path.ends_with("/models") {
                    parsed.set_path(&format!("{path}/{clean_model}:{action}"));
                } else if path.contains("/publishers/") {
                    parsed.set_path(&format!("{path}/models/{clean_model}:{action}"));
                }
            }
            if stream && !has_query_param(&parsed, "alt") {
                parsed.query_pairs_mut().append_pair("alt", "sse");
            }
        }
        WireFormat::Ollama => {
            let new_path = if path.ends_with("/api/chat") {
                path
            } else if let Some(prefix) = path.strip_suffix("/v1") {
                format!("{prefix}/api/chat")
            } else if path.ends_with("/api") {
                format!("{path}/chat")
            } else {
                format!("{path}/api/chat")
            };
            parsed.set_path(&new_path);
        }
        WireFormat::Kiro
        | WireFormat::Cursor
        | WireFormat::Clova
        | WireFormat::WebSession
        | WireFormat::CustomJson => {}
    }

    if attach_query_api_key
        && let Some(key) = gemini_api_key
        && !has_query_param(&parsed, "key")
    {
        parsed.query_pairs_mut().append_pair("key", key);
    }

    Ok(parsed.to_string())
}

fn resolve_probe_url(
    spec: &ProviderSpec,
    account: &ProviderAccountConfig,
    wire_format: WireFormat,
) -> UrResult<String> {
    let raw_url = if let Some(override_base) = non_empty(account.base_url_override.as_deref()) {
        if spec.id == "mel" {
            format!(
                "{}/v1/me",
                override_base
                    .trim_end_matches('/')
                    .trim_end_matches("/v1/agent/stream")
                    .trim_end_matches("/v1")
            )
        } else {
            derive_models_url(override_base, wire_format)
                .unwrap_or_else(|| override_base.to_string())
        }
    } else if let Some(models_url) = non_empty(spec.models_url.as_deref()) {
        models_url.to_string()
    } else {
        derive_models_url(&spec.base_url, wire_format).unwrap_or_else(|| spec.base_url.clone())
    };

    let mut parsed = url::Url::parse(raw_url.trim()).map_err(|_| {
        UrError::validation(format!(
            "provider '{}' does not have a valid HTTP probe URL ('{}')",
            spec.id, raw_url
        ))
    })?;

    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return Err(UrError::validation(format!(
            "provider '{}' uses non-HTTP scheme '{}' and cannot be probed over HTTP",
            spec.id,
            parsed.scheme()
        )));
    }

    if matches!(spec.id.as_str(), "codex" | "chatgpt")
        && !has_query_param(&parsed, "client_version")
        && let Some(version) = spec.extra_headers.get("version")
    {
        parsed
            .query_pairs_mut()
            .append_pair("client_version", version);
    }
    if wire_format == WireFormat::Gemini
        && matches!(spec.auth_kind, AuthKind::ApiKey | AuthKind::CustomHeader)
        && let Some(key) = non_empty(account.api_key.as_deref())
        && !has_query_param(&parsed, "key")
    {
        parsed.query_pairs_mut().append_pair("key", key);
    }

    Ok(parsed.to_string())
}

// ── Header construction ────────────────────────────────────────────────────────

fn build_request_headers(
    spec: &ProviderSpec,
    account: &ProviderAccountConfig,
    wire_format: WireFormat,
    stream: bool,
    is_get_probe: bool,
) -> UrResult<Vec<(String, String)>> {
    let mut headers: IndexMap<String, (String, String)> = IndexMap::new();

    // 1. Baseline protocol headers
    if !is_get_probe {
        insert_header(&mut headers, "Content-Type", "application/json");
    }
    if stream && wire_format != WireFormat::Ollama {
        insert_header(&mut headers, "Accept", "text/event-stream");
    } else {
        insert_header(&mut headers, "Accept", "application/json");
    }
    if wire_format == WireFormat::AnthropicMessages {
        insert_header(&mut headers, "anthropic-version", "2023-06-01");
    }

    if spec.id == "mel" {
        if account
            .api_key
            .as_deref()
            .is_some_and(|key| key.trim().starts_with("melk_"))
        {
            return Err(UrError::auth(
                "Mel requires a relay session token, not a melk_ task key",
            ));
        }
        if !is_get_probe {
            insert_header(&mut headers, "Accept", "application/x-ndjson");
        }
    }
    // 2. Provider catalog extra headers
    for (k, v) in &spec.extra_headers {
        insert_header(&mut headers, k, v);
    }

    if matches!(spec.id.as_str(), "codex" | "chatgpt") {
        insert_header(
            &mut headers,
            "User-Agent",
            format!(
                "ultimate-router/{} ({}; {})",
                env!("CARGO_PKG_VERSION"),
                std::env::consts::OS,
                std::env::consts::ARCH
            ),
        );
        if let Some(id) = account
            .oauth_access_token
            .as_deref()
            .and_then(crate::auth::codex_account_hint)
        {
            insert_header(&mut headers, "ChatGPT-Account-Id", id);
        }
    }
    // 3. Authentication header
    attach_auth_header(&mut headers, spec, account)?;

    // 4. Account-level extra header overrides (highest precedence)
    for (k, v) in &account.extra_headers {
        insert_header(&mut headers, k, v);
    }

    Ok(headers.into_values().collect())
}

fn attach_auth_header(
    headers: &mut IndexMap<String, (String, String)>,
    spec: &ProviderSpec,
    account: &ProviderAccountConfig,
) -> UrResult<()> {
    match spec.auth_kind {
        AuthKind::NoAuth => {
            if let Some(key) = non_empty(account.api_key.as_deref()) {
                let header_name = spec.auth_header.as_deref().unwrap_or("Authorization");
                if header_name.eq_ignore_ascii_case("authorization") {
                    insert_header(headers, header_name, format_bearer(key));
                } else {
                    insert_header(headers, header_name, key);
                }
            }
            Ok(())
        }
        AuthKind::Bearer => {
            let token = non_empty(account.api_key.as_deref())
                .or_else(|| non_empty(account.oauth_access_token.as_deref()))
                .ok_or_else(|| {
                    UrError::auth(format!(
                        "missing API key or bearer token for provider '{}'",
                        spec.id
                    ))
                })?;
            let header_name = spec.auth_header.as_deref().unwrap_or("Authorization");
            if header_name.eq_ignore_ascii_case("authorization") {
                insert_header(headers, header_name, format_bearer(token));
            } else {
                insert_header(headers, header_name, token);
            }
            Ok(())
        }
        AuthKind::XApiKey => {
            let key = non_empty(account.api_key.as_deref())
                .or_else(|| non_empty(account.oauth_access_token.as_deref()))
                .ok_or_else(|| {
                    UrError::auth(format!("missing API key for provider '{}'", spec.id))
                })?;
            let header_name = spec.auth_header.as_deref().unwrap_or("x-api-key");
            insert_header(headers, header_name, key);
            Ok(())
        }
        AuthKind::ApiKey => {
            let key = non_empty(account.api_key.as_deref())
                .or_else(|| non_empty(account.oauth_access_token.as_deref()))
                .ok_or_else(|| {
                    UrError::auth(format!("missing API key for provider '{}'", spec.id))
                })?;
            if let Some(header_name) = non_empty(spec.auth_header.as_deref()) {
                if header_name.eq_ignore_ascii_case("authorization") {
                    insert_header(headers, header_name, format_bearer(key));
                } else {
                    insert_header(headers, header_name, key);
                }
            }
            Ok(())
        }
        AuthKind::CustomHeader => {
            let key = non_empty(account.api_key.as_deref())
                .or_else(|| non_empty(account.oauth_access_token.as_deref()))
                .ok_or_else(|| {
                    UrError::auth(format!(
                        "missing credential for custom-header provider '{}'",
                        spec.id
                    ))
                })?;
            let header_name = spec.auth_header.as_deref().unwrap_or("x-api-key");
            if header_name.eq_ignore_ascii_case("authorization") {
                if key.contains(' ') {
                    insert_header(headers, header_name, key);
                } else if spec.id.eq_ignore_ascii_case("deepgram") {
                    insert_header(headers, header_name, format!("Token {key}"));
                } else {
                    insert_header(headers, header_name, format_bearer(key));
                }
            } else {
                insert_header(headers, header_name, key);
            }
            Ok(())
        }
        AuthKind::OAuthPkce | AuthKind::OAuthDeviceCode => {
            let token = non_empty(account.oauth_access_token.as_deref())
                .or_else(|| non_empty(account.api_key.as_deref()))
                .ok_or_else(|| {
                    UrError::auth(format!(
                        "missing OAuth access token for provider '{}'",
                        spec.id
                    ))
                })?;
            let header_name = spec.auth_header.as_deref().unwrap_or("Authorization");
            if header_name.eq_ignore_ascii_case("authorization") {
                insert_header(headers, header_name, format_bearer(token));
            } else {
                insert_header(headers, header_name, token);
            }
            Ok(())
        }
        AuthKind::WebCookie => {
            let cookie = non_empty(account.cookie.as_deref())
                .or_else(|| non_empty(account.api_key.as_deref()))
                .ok_or_else(|| {
                    UrError::auth(format!("missing session cookie for provider '{}'", spec.id))
                })?;
            let header_name = spec.auth_header.as_deref().unwrap_or("Cookie");
            insert_header(headers, header_name, cookie);
            Ok(())
        }
        AuthKind::GoogleAdc => {
            let token = non_empty(account.oauth_access_token.as_deref())
                .or_else(|| non_empty(account.api_key.as_deref()))
                .ok_or_else(|| {
                    UrError::auth(format!(
                        "missing Google ADC bearer token for provider '{}'",
                        spec.id
                    ))
                })?;
            let header_name = spec.auth_header.as_deref().unwrap_or("Authorization");
            insert_header(headers, header_name, format_bearer(token));
            Ok(())
        }
        AuthKind::AwsSigV4 => {
            let token = non_empty(account.oauth_access_token.as_deref())
                .or_else(|| non_empty(account.api_key.as_deref()))
                .ok_or_else(|| {
                    UrError::auth(format!(
                        "missing AWS SigV4 / Bedrock bearer credential for provider '{}'",
                        spec.id
                    ))
                })?;
            let header_name = spec.auth_header.as_deref().unwrap_or("Authorization");
            if header_name.eq_ignore_ascii_case("authorization") && !token.contains(' ') {
                insert_header(headers, header_name, format_bearer(token));
            } else {
                insert_header(headers, header_name, token);
            }
            Ok(())
        }
    }
}

// ── Model discovery parsing & misc helpers ─────────────────────────────────────

pub(crate) fn opencode_free_chat_models(body: &str) -> Option<Vec<String>> {
    let payload: serde_json::Value = serde_json::from_str(body).ok()?;
    let mut models = Vec::new();
    let mut seen = HashSet::new();
    for entry in payload.get("data")?.as_array()? {
        let zero = |pointer| entry.pointer(pointer).and_then(|v| v.as_f64()) == Some(0.0);
        let no_paid_cache = entry
            .pointer("/cost/text/input/cache")
            .and_then(|value| value.as_object())
            .is_none_or(|cache| cache.values().all(|value| value.as_f64() == Some(0.0)));
        if entry["type"] == "chat"
            && entry
                .pointer("/api/chat-completions")
                .is_some_and(|v| v.is_object())
            && zero("/cost/text/input/price")
            && zero("/cost/text/output/price")
            && no_paid_cache
            && let Some(id) = entry["id"].as_str()
        {
            push_unique_model(&mut seen, &mut models, id);
        }
    }
    Some(models)
}

pub(crate) fn tencent_config_models(body: &str) -> Vec<String> {
    let Ok(payload) = serde_json::from_str::<serde_json::Value>(body) else {
        return vec![];
    };
    if payload["code"].as_i64().is_some_and(|code| code != 0) {
        return vec![];
    }
    let list = payload
        .pointer("/data/models")
        .or_else(|| payload.get("models"));
    let mut models = Vec::new();
    let mut seen = HashSet::new();
    let mut collect = |item: &serde_json::Value, key: Option<&str>| {
        let media_only = item["tags"].as_array().is_some_and(|tags| {
            !tags.is_empty()
                && tags.iter().all(|tag| {
                    matches!(
                        tag.as_str(),
                        Some(
                            "text-to-image" | "image-to-image" | "text-to-video" | "image-to-video"
                        )
                    )
                })
        });
        if !media_only
            && let Some(id) = item["id"]
                .as_str()
                .or(key)
                .or_else(|| item["model"].as_str())
        {
            push_unique_model(&mut seen, &mut models, id);
        }
    };
    match list {
        Some(serde_json::Value::Array(items)) => items.iter().for_each(|item| collect(item, None)),
        Some(serde_json::Value::Object(items)) => items
            .iter()
            .for_each(|(key, item)| collect(item, Some(key))),
        _ => {}
    }
    models
}

pub(crate) fn extract_models_from_body(body: &str) -> Vec<String> {
    let Ok(json) = serde_json::from_str::<serde_json::Value>(body) else {
        return Vec::new();
    };

    let mut seen = HashSet::new();
    let mut models = Vec::new();

    // OpenAI / Anthropic / OpenRouter / LM Studio: { "data": [ { "id": "..." } ] }
    if let Some(arr) = json.get("data").and_then(|v| v.as_array()) {
        for item in arr {
            if let Some(id) = item
                .get("id")
                .or_else(|| item.get("name"))
                .and_then(|v| v.as_str())
            {
                push_unique_model(&mut seen, &mut models, id);
            } else if let Some(id) = item.as_str() {
                push_unique_model(&mut seen, &mut models, id);
            }
        }
    }

    // Ollama and Gemini use a models array; Codex identifies its entries by slug.
    if let Some(arr) = json.get("models").and_then(|v| v.as_array()) {
        for item in arr {
            if let Some(name) = item
                .get("name")
                .or_else(|| item.get("id"))
                .or_else(|| item.get("model"))
                .or_else(|| item.get("slug"))
                .and_then(|v| v.as_str())
            {
                push_unique_model(&mut seen, &mut models, name);
            } else if let Some(name) = item.as_str() {
                push_unique_model(&mut seen, &mut models, name);
            }
        }
    }

    // Direct JSON array fallback
    if models.is_empty()
        && let Some(arr) = json.as_array()
    {
        for item in arr {
            if let Some(id) = item
                .get("id")
                .or_else(|| item.get("name"))
                .and_then(|v| v.as_str())
            {
                push_unique_model(&mut seen, &mut models, id);
            } else if let Some(id) = item.as_str() {
                push_unique_model(&mut seen, &mut models, id);
            }
        }
    }

    models
}

fn push_unique_model(seen: &mut HashSet<String>, models: &mut Vec<String>, raw: &str) {
    let cleaned = raw.trim().strip_prefix("models/").unwrap_or(raw.trim());
    if !cleaned.is_empty() && seen.insert(cleaned.to_string()) {
        models.push(cleaned.to_string());
    }
}

fn insert_header(
    map: &mut IndexMap<String, (String, String)>,
    name: impl Into<String>,
    value: impl Into<String>,
) {
    let name = name.into();
    let value = value.into();
    let key = name.to_ascii_lowercase();
    map.insert(key, (name, value));
}

fn format_bearer(token: &str) -> String {
    let trimmed = token.trim();
    let lower = trimmed.to_ascii_lowercase();
    if lower.starts_with("bearer ") || lower.starts_with("basic ") || lower.starts_with("token ") {
        trimmed.to_string()
    } else {
        format!("Bearer {trimmed}")
    }
}

fn non_empty(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|s| !s.is_empty())
}

fn has_query_param(url: &url::Url, name: &str) -> bool {
    url.query_pairs().any(|(k, _)| k.eq_ignore_ascii_case(name))
}

fn substitute_model_placeholders(template: &str, model: &str) -> String {
    if model.is_empty() {
        return template.to_string();
    }
    template
        .replace("{model}", model)
        .replace("{deployment}", model)
}

fn truncate_snippet(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max_chars {
        trimmed.to_string()
    } else {
        let mut s: String = trimmed.chars().take(max_chars).collect();
        s.push_str("...");
        s
    }
}
