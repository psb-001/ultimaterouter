//! End-to-end HTTP & SSE integration tests for `ur-gateway`.
//!
//! Spins up BOTH a real local mock upstream Axum server (OpenAI Chat JSON/SSE, Anthropic Messages
//! JSON/SSE, controllable 500 failover endpoint, and full request capture) AND a real `ur-gateway`
//! Axum server bound to ephemeral port `0` (`127.0.0.1:0`).

use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Bytes;
use axum::extract::State as AxumState;
use axum::http::{HeaderMap, StatusCode};
use axum::response::sse::{Event, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use futures::stream;
use indexmap::IndexMap;
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::sync::watch;
use ur_core::{
    ComboConfig, ComboStrategy, ComboTarget, ProviderAccountConfig, UltimateConfig, WireFormat,
};
use ur_gateway::{GatewayState, RunningServer, start_server};

// ── Local Mock Upstream Server ─────────────────────────────────────────────────

#[derive(Debug, Clone)]
struct CapturedRequest {
    path: String,
    headers: Vec<(String, String)>,
    body: Value,
}

#[derive(Clone, Default)]
struct MockUpstreamState {
    captured: Arc<Mutex<Vec<CapturedRequest>>>,
}

impl MockUpstreamState {
    fn record(&self, path: &str, headers: &HeaderMap, body: &Value) {
        let hdrs = headers
            .iter()
            .filter_map(|(k, v)| {
                v.to_str()
                    .ok()
                    .map(|vs| (k.as_str().to_string(), vs.to_string()))
            })
            .collect();
        self.captured.lock().unwrap().push(CapturedRequest {
            path: path.to_string(),
            headers: hdrs,
            body: body.clone(),
        });
    }

    fn take_captured(&self) -> Vec<CapturedRequest> {
        std::mem::take(&mut *self.captured.lock().unwrap())
    }
}

struct RunningMockUpstream {
    addr: SocketAddr,
    state: MockUpstreamState,
    shutdown: watch::Sender<bool>,
}

impl RunningMockUpstream {
    fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    fn stop(self) {
        let _ = self.shutdown.send(true);
    }
}

async fn start_mock_upstream() -> RunningMockUpstream {
    let state = MockUpstreamState::default();

    let app = Router::new()
        .route("/v1/chat/completions", post(mock_openai_chat))
        .route("/v1/messages", post(mock_anthropic_messages))
        .route("/v1/models", get(mock_models_list))
        .route("/v1/me", get(|| async { axum::Json(json!({"auth":true})) }))
        .route("/v1/agent/stream", post(|headers: HeaderMap, axum::Json(body): axum::Json<Value>| async move {
            assert_eq!(headers["authorization"], "Bearer test-session");
            assert_eq!(headers["accept"], "application/x-ndjson");
            assert!(matches!(body["model"].as_str(), Some("auto" | "fixture-model" | "gpt-6.2-sol")));
            if body["model"] == "gpt-6.2-sol" { assert_eq!(body["reasoning"], "xhigh"); }
            else { assert_eq!(body["reasoning"], "medium"); }
            if body["model"] == "auto" { assert_eq!(body["bias"], "genius"); }
            assert_eq!(body["messages"][0]["content"], "hello");
            assert_eq!(body["tools"][0]["name"], "sample");
            assert_eq!(body["autonomous"], false);
            ([("content-type", "application/x-ndjson")], "{\"event\":\"meta\",\"model\":\"fixture-model\"}\n{\"event\":\"token\",\"text\":\"Mel reply\"}\n{\"event\":\"done\",\"usage\":{\"prompt_tokens\":4,\"completion_tokens\":2}}\n")
        }))
        .route("/codex/responses", post(|headers: HeaderMap, axum::Json(body): axum::Json<Value>| async move {
            assert_eq!(headers["accept"], "text/event-stream");
            assert_eq!(headers["authorization"], "Bearer fixture");
            assert_eq!(body["stream"], true);
            assert_eq!(body["store"], false);
            assert!(body["instructions"].is_string());
            assert!(body.get("max_output_tokens").is_none());
            if body.to_string().contains("policy-fixture") {
                return ([("content-type", "text/event-stream")], "event: error\ndata: {\"type\":\"error\",\"code\":\"cyber_policy\",\"message\":\"private fixture text\"}\n\nevent: response.failed\ndata: {\"type\":\"response.failed\",\"response\":{\"output\":[]}}\n\n".to_owned());
            }
            let event = json!({"type":"response.completed","response":{"id":"resp_1","status":"completed","model":"gpt-5.4","output":[{"type":"message","role":"assistant","content":[{"type":"output_text","text":"OK"}]}]}});
            ([("content-type", "text/event-stream")], format!("event: response.completed\ndata: {event}\n\n"))
        }))
        .route("/fail/v1/chat/completions", post(mock_fail_500))
        .route("/healthy/v1/chat/completions", post(mock_healthy_secondary))
        .route("/panel-a/v1/chat/completions", post(mock_panel_a))
        .route("/panel-b/v1/chat/completions", post(mock_panel_b))
        .route("/judge/v1/chat/completions", post(mock_judge))
        .route("/stage1/v1/chat/completions", post(mock_stage_1))
        .route("/stage2/v1/chat/completions", post(mock_stage_2))
        .with_state(state.clone());

    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock upstream");
    let addr = listener.local_addr().expect("mock upstream local addr");
    let (shutdown, mut shutdown_rx) = watch::channel(false);

    tokio::spawn(async move {
        let _ = axum::serve(listener, app)
            .with_graceful_shutdown(async move {
                while !*shutdown_rx.borrow() {
                    if shutdown_rx.changed().await.is_err() {
                        break;
                    }
                }
            })
            .await;
    });

    RunningMockUpstream {
        addr,
        state,
        shutdown,
    }
}

async fn mock_models_list() -> Response {
    (
        StatusCode::OK,
        axum::Json(json!({
            "object": "list",
            "data": [{ "id": "gpt-4o-mock", "object": "model" }]
        })),
    )
        .into_response()
}

async fn mock_openai_chat(
    AxumState(state): AxumState<MockUpstreamState>,
    headers: HeaderMap,
    body_bytes: Bytes,
) -> Response {
    let body: Value = serde_json::from_slice(&body_bytes).unwrap_or_else(|_| json!({}));
    state.record("/v1/chat/completions", &headers, &body);

    let model = body
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("gpt-4o-mock")
        .to_string();
    let is_stream = body.get("stream").and_then(Value::as_bool).unwrap_or(false);

    if model == "stream-error-fixture" {
        return ([("content-type", "text/event-stream")], "data: {\"choices\":[{\"delta\":{\"content\":\"partial\"}}]}\n\ndata: {\"error\":{\"message\":\"fixture failure\"}}\n\n").into_response();
    }
    if is_stream {
        let chunk1 = json!({
            "id": "chatcmpl-mock-1",
            "object": "chat.completion.chunk",
            "created": 1730000000,
            "model": model,
            "choices": [{
                "index": 0,
                "delta": { "role": "assistant", "content": "Hello " },
                "finish_reason": null
            }]
        });
        let chunk2 = json!({
            "id": "chatcmpl-mock-1",
            "object": "chat.completion.chunk",
            "created": 1730000000,
            "model": model,
            "choices": [{
                "index": 0,
                "delta": { "content": "from OpenAI stream!" },
                "finish_reason": null
            }]
        });
        let chunk3 = json!({
            "id": "chatcmpl-mock-1",
            "object": "chat.completion.chunk",
            "created": 1730000000,
            "model": model,
            "choices": [{
                "index": 0,
                "delta": {},
                "finish_reason": "stop"
            }],
            "usage": {
                "prompt_tokens": 12,
                "completion_tokens": 6,
                "total_tokens": 18
            }
        });

        let events = vec![
            Ok::<Event, Infallible>(Event::default().data(chunk1.to_string())),
            Ok(Event::default().data(chunk2.to_string())),
            Ok(Event::default().data(chunk3.to_string())),
            Ok(Event::default().data("[DONE]")),
        ];
        Sse::new(stream::iter(events)).into_response()
    } else {
        (
            StatusCode::OK,
            axum::Json(json!({
                "id": "chatcmpl-mock-json",
                "object": "chat.completion",
                "created": 1730000000,
                "model": model,
                "choices": [{
                    "index": 0,
                    "message": {
                        "role": "assistant",
                        "content": format!("Hello from mock OpenAI ({model})!")
                    },
                    "finish_reason": "stop"
                }],
                "usage": {
                    "prompt_tokens": 15,
                    "completion_tokens": 9,
                    "total_tokens": 24
                }
            })),
        )
            .into_response()
    }
}

async fn mock_anthropic_messages(
    AxumState(state): AxumState<MockUpstreamState>,
    headers: HeaderMap,
    body_bytes: Bytes,
) -> Response {
    let body: Value = serde_json::from_slice(&body_bytes).unwrap_or_else(|_| json!({}));
    state.record("/v1/messages", &headers, &body);

    let model = body
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("claude-sonnet-4-6")
        .to_string();
    let is_stream = body.get("stream").and_then(Value::as_bool).unwrap_or(false);

    if is_stream {
        let ev1 = json!({
            "type": "message_start",
            "message": {
                "id": "msg_mock_stream_1",
                "type": "message",
                "role": "assistant",
                "model": model,
                "content": [],
                "stop_reason": null,
                "usage": { "input_tokens": 21, "output_tokens": 0 }
            }
        });
        let ev2 = json!({
            "type": "content_block_start",
            "index": 0,
            "content_block": { "type": "text", "text": "" }
        });
        let ev3 = json!({
            "type": "content_block_delta",
            "index": 0,
            "delta": { "type": "text_delta", "text": "Streaming " }
        });
        let ev4 = json!({
            "type": "content_block_delta",
            "index": 0,
            "delta": { "type": "text_delta", "text": "from Anthropic!" }
        });
        let ev5 = json!({
            "type": "content_block_stop",
            "index": 0
        });
        let ev6 = json!({
            "type": "message_delta",
            "delta": { "stop_reason": "end_turn", "stop_sequence": null },
            "usage": { "output_tokens": 7 }
        });
        let ev7 = json!({ "type": "message_stop" });

        let events = vec![
            Ok::<Event, Infallible>(
                Event::default()
                    .event("message_start")
                    .data(ev1.to_string()),
            ),
            Ok(Event::default()
                .event("content_block_start")
                .data(ev2.to_string())),
            Ok(Event::default()
                .event("content_block_delta")
                .data(ev3.to_string())),
            Ok(Event::default()
                .event("content_block_delta")
                .data(ev4.to_string())),
            Ok(Event::default()
                .event("content_block_stop")
                .data(ev5.to_string())),
            Ok(Event::default()
                .event("message_delta")
                .data(ev6.to_string())),
            Ok(Event::default().event("message_stop").data(ev7.to_string())),
        ];
        Sse::new(stream::iter(events)).into_response()
    } else {
        (
            StatusCode::OK,
            axum::Json(json!({
                "id": "msg_mock_json_1",
                "type": "message",
                "role": "assistant",
                "model": model,
                "content": [{ "type": "text", "text": "Hello from mock Anthropic!" }],
                "stop_reason": "end_turn",
                "usage": { "input_tokens": 14, "output_tokens": 8 }
            })),
        )
            .into_response()
    }
}

async fn mock_fail_500(
    AxumState(state): AxumState<MockUpstreamState>,
    headers: HeaderMap,
    body_bytes: Bytes,
) -> Response {
    let body: Value = serde_json::from_slice(&body_bytes).unwrap_or_else(|_| json!({}));
    state.record("/fail/v1/chat/completions", &headers, &body);
    (
        StatusCode::INTERNAL_SERVER_ERROR,
        axum::Json(json!({
            "error": { "message": "simulated primary upstream 500 outage", "type": "server_error" }
        })),
    )
        .into_response()
}

async fn mock_healthy_secondary(
    AxumState(state): AxumState<MockUpstreamState>,
    headers: HeaderMap,
    body_bytes: Bytes,
) -> Response {
    let body: Value = serde_json::from_slice(&body_bytes).unwrap_or_else(|_| json!({}));
    state.record("/healthy/v1/chat/completions", &headers, &body);
    (
        StatusCode::OK,
        axum::Json(json!({
            "id": "chatcmpl-secondary-ok",
            "object": "chat.completion",
            "created": 1730000001,
            "model": body.get("model").and_then(Value::as_str).unwrap_or("secondary-model"),
            "choices": [{
                "index": 0,
                "message": {
                    "role": "assistant",
                    "content": "Hello from secondary healthy upstream!"
                },
                "finish_reason": "stop"
            }],
            "usage": { "prompt_tokens": 10, "completion_tokens": 6, "total_tokens": 16 }
        })),
    )
        .into_response()
}

async fn mock_panel_a(
    AxumState(state): AxumState<MockUpstreamState>,
    headers: HeaderMap,
    body_bytes: Bytes,
) -> Response {
    let body: Value = serde_json::from_slice(&body_bytes).unwrap_or_else(|_| json!({}));
    state.record("/panel-a/v1/chat/completions", &headers, &body);
    simple_openai_reply("panel-a-model", "Insight Alpha from Panel A")
}

async fn mock_panel_b(
    AxumState(state): AxumState<MockUpstreamState>,
    headers: HeaderMap,
    body_bytes: Bytes,
) -> Response {
    let body: Value = serde_json::from_slice(&body_bytes).unwrap_or_else(|_| json!({}));
    state.record("/panel-b/v1/chat/completions", &headers, &body);
    simple_openai_reply("panel-b-model", "Insight Beta from Panel B")
}

async fn mock_judge(
    AxumState(state): AxumState<MockUpstreamState>,
    headers: HeaderMap,
    body_bytes: Bytes,
) -> Response {
    let body: Value = serde_json::from_slice(&body_bytes).unwrap_or_else(|_| json!({}));
    state.record("/judge/v1/chat/completions", &headers, &body);
    simple_openai_reply(
        "judge-model",
        "Synthesized Judge Answer combining Alpha and Beta",
    )
}

async fn mock_stage_1(
    AxumState(state): AxumState<MockUpstreamState>,
    headers: HeaderMap,
    body_bytes: Bytes,
) -> Response {
    let body: Value = serde_json::from_slice(&body_bytes).unwrap_or_else(|_| json!({}));
    state.record("/stage1/v1/chat/completions", &headers, &body);
    simple_openai_reply("stage1-model", "STAGE_1_INTERMEDIATE_PLAN")
}

async fn mock_stage_2(
    AxumState(state): AxumState<MockUpstreamState>,
    headers: HeaderMap,
    body_bytes: Bytes,
) -> Response {
    let body: Value = serde_json::from_slice(&body_bytes).unwrap_or_else(|_| json!({}));
    state.record("/stage2/v1/chat/completions", &headers, &body);
    simple_openai_reply("stage2-model", "STAGE_2_FINAL_IMPLEMENTATION")
}

fn simple_openai_reply(model: &str, text: &str) -> Response {
    (
        StatusCode::OK,
        axum::Json(json!({
            "id": format!("chatcmpl-{model}"),
            "object": "chat.completion",
            "created": 1730000002,
            "model": model,
            "choices": [{
                "index": 0,
                "message": { "role": "assistant", "content": text },
                "finish_reason": "stop"
            }],
            "usage": { "prompt_tokens": 11, "completion_tokens": 7, "total_tokens": 18 }
        })),
    )
        .into_response()
}

// ── Test Harness Helpers ───────────────────────────────────────────────────────

fn make_account(
    id: &str,
    provider_id: &str,
    base_url: &str,
    wire_format: WireFormat,
    api_key: &str,
    models: Vec<&str>,
) -> ProviderAccountConfig {
    ProviderAccountConfig {
        id: id.to_string(),
        provider_id: provider_id.to_string(),
        label: id.to_string(),
        enabled: true,
        priority: 1,
        weight: 1,
        api_key: Some(api_key.to_string()),
        base_url_override: Some(base_url.to_string()),
        wire_format_override: Some(wire_format),
        extra_headers: IndexMap::new(),
        oauth_access_token: None,
        oauth_refresh_token: None,
        oauth_expires_at: None,
        cookie: None,
        models: models.into_iter().map(str::to_string).collect(),
        custom_transformers: Vec::new(),
        quota_rpm: None,
        quota_tpm: None,
        daily_budget_usd: None,
    }
}

async fn spawn_gateway(config: UltimateConfig) -> (RunningServer, GatewayState, String) {
    let state = GatewayState::in_memory(config).expect("init in-memory GatewayState");
    let server = start_server(state.clone(), "127.0.0.1", 0)
        .await
        .expect("start gateway server on ephemeral port");
    let base_url = format!("http://{}", server.addr);
    (server, state, base_url)
}

#[tokio::test]
async fn mel_auto_and_pinned_model_support_streaming_and_json() {
    let upstream = start_mock_upstream().await;
    let mut cfg = UltimateConfig::default();
    cfg.providers.push(make_account(
        "mel-test",
        "mel",
        &upstream.base_url(),
        WireFormat::CustomJson,
        "test-session",
        vec![],
    ));
    let (server, state, url) = spawn_gateway(cfg).await;
    let probe = state
        .refresh_provider_models(&state.current_config().providers[0])
        .await;
    assert!(probe.ok, "{}", probe.message);
    state
        .storage
        .kv_set("reasoning.account.mel-test", "medium")
        .unwrap();
    for (model, stream) in [
        ("mel/auto-genius", false),
        ("mel/fixture-model", true),
        ("mel/gpt-6.2-sol(xhigh)", false),
    ] {
        let response = reqwest::Client::new().post(format!("{url}/v1/chat/completions")).json(&json!({"model":model,"stream":stream,"messages":[{"role":"user","content":"hello"}],"tools":[{"type":"function","function":{"name":"sample","parameters":{"type":"object"}}}]})).send().await.unwrap();
        let text = response.text().await.unwrap();
        assert!(text.contains("Mel reply"), "{text}");
        assert_eq!(text.contains("[DONE]"), stream);
    }
    server.stop().await.unwrap();
    upstream.stop();
}

#[tokio::test]
async fn agent_can_switch_providers_even_with_an_old_live_target() {
    let upstream = start_mock_upstream().await;
    let mut cfg = UltimateConfig::default();
    for provider in ["openai", "groq"] {
        cfg.providers.push(make_account(
            &format!("{provider}-test"),
            provider,
            &format!("{}/v1", upstream.base_url()),
            WireFormat::OpenAiChat,
            "fixture",
            vec![],
        ));
    }
    let (server, state, url) = spawn_gateway(cfg).await;
    state
        .storage
        .kv_set("desktop.agent-target.pi", "openai/old")
        .unwrap();
    let client = reqwest::Client::new();
    state
        .storage
        .kv_set("desktop.live-route.pi", "off")
        .unwrap();
    for (prefix, provider) in [
        ("", "openai"),
        ("", "groq"),
        ("/agent/pi", "openai"),
        ("/agent/pi", "groq"),
    ] {
        let response = client.post(format!("{url}{prefix}/v1/chat/completions"))
            .json(&json!({"model":format!("{provider}/shared"),"messages":[{"role":"user","content":"hello"}]}))
            .send().await.unwrap();
        assert_eq!(response.headers()["x-ur-provider"], provider);
        assert_eq!(response.headers()["x-ur-model"], "shared");
    }
    server.stop().await.unwrap();
    upstream.stop();
}

#[tokio::test]
async fn live_agent_switches_upstream_without_restarting() {
    let upstream = start_mock_upstream().await;
    let mut cfg = UltimateConfig::default();
    cfg.providers.push(make_account(
        "openai-test",
        "openai",
        &format!("{}/v1", upstream.base_url()),
        WireFormat::OpenAiChat,
        "fixture",
        vec![],
    ));
    let (server, state, url) = spawn_gateway(cfg).await;
    let client = reqwest::Client::new();
    for model in ["first-model", "second-model"] {
        state
            .storage
            .kv_set("desktop.agent-target.pi", &format!("openai/{model}"))
            .unwrap();
        let r = client
            .post(format!("{url}/agent/pi/v1/chat/completions"))
            .json(&json!({"model":"openai/first-model","messages":[{"role":"user","content":"hello"}]}))
            .send()
            .await
            .unwrap();
        assert_eq!(r.headers()["x-ur-model"], model);
        assert!(r.text().await.unwrap().contains(model));
    }
    server.stop().await.unwrap();
    upstream.stop();
}

#[tokio::test]
async fn codex_stream_is_collected_for_nonstreaming_chat() {
    let upstream = start_mock_upstream().await;
    let mut cfg = UltimateConfig::default();
    let mut account = make_account(
        "test-codex",
        "codex",
        &format!("{}/codex", upstream.base_url()),
        WireFormat::Codex,
        "unused",
        vec!["gpt-5.4"],
    );
    account.oauth_access_token = Some("fixture".into());
    cfg.providers.push(account);
    let (server, _, url) = spawn_gateway(cfg).await;
    let response = reqwest::Client::new().post(format!("{url}/v1/chat/completions")).json(&json!({"model":"codex/gpt-5.4", "messages":[{"role":"user","content":"hello"}], "max_tokens":32})).send().await.unwrap();
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["choices"][0]["message"]["content"], "OK", "{body}");
    for stream in [false, true] {
        let blocked = reqwest::Client::new().post(format!("{url}/v1/chat/completions")).json(&json!({"model":"codex/gpt-5.4", "stream":stream, "messages":[{"role":"user","content":"policy-fixture"}]})).send().await.unwrap();
        assert_eq!(blocked.status(), StatusCode::BAD_REQUEST);
        let error = blocked.text().await.unwrap();
        assert!(error.contains("cyber_policy"), "{error}");
        assert!(!error.contains("private fixture text"));
    }
    server.stop().await.unwrap();
    upstream.stop();
}

// ── Test 1: Anthropic Messages -> OpenAI Chat Upstream (Non-Streaming & SSE) ──

#[tokio::test]
async fn anthropic_messages_to_openai_chat_non_streaming_and_sse() {
    let upstream = start_mock_upstream().await;
    let mut cfg = UltimateConfig::default();
    cfg.providers.push(make_account(
        "openai-mock",
        "openai",
        &format!("{}/v1", upstream.base_url()),
        WireFormat::OpenAiChat,
        "sk-mock-openai-secret",
        vec!["gpt-4o-mock"],
    ));
    cfg.scenarios.default = Some("openai,gpt-4o-mock".to_string());

    let (server, _state, gw_url) = spawn_gateway(cfg).await;
    let client = reqwest::Client::new();

    // 1A. Non-streaming Anthropic Messages -> OpenAI Chat JSON
    let resp = client
        .post(format!("{gw_url}/v1/messages"))
        .header("anthropic-version", "2023-06-01")
        .json(&json!({
            "model": "claude-sonnet-4-6",
            "max_tokens": 256,
            "system": "You are concise.",
            "messages": [
                { "role": "user", "content": "Say hello!" }
            ]
        }))
        .send()
        .await
        .expect("POST /v1/messages non-streaming");

    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value = resp.json().await.expect("parse Anthropic JSON");
    assert_eq!(body["type"], "message");
    assert_eq!(body["role"], "assistant");
    // CCR response-model rewriting preserves requested model name!
    assert_eq!(body["model"], "claude-sonnet-4-6");
    assert_eq!(
        body["content"][0]["text"],
        "Hello from mock OpenAI (gpt-4o-mock)!"
    );

    let captured = upstream.state.take_captured();
    assert_eq!(captured.len(), 1);
    assert_eq!(captured[0].path, "/v1/chat/completions");
    assert_eq!(captured[0].body["model"], "gpt-4o-mock");
    assert_eq!(captured[0].body["stream"], false);

    // 1B. Streaming Anthropic Messages -> OpenAI Chat SSE -> Anthropic SSE events
    let sse_resp = client
        .post(format!("{gw_url}/v1/messages"))
        .header("anthropic-version", "2023-06-01")
        .json(&json!({
            "model": "claude-sonnet-4-6",
            "max_tokens": 256,
            "stream": true,
            "messages": [
                { "role": "user", "content": "Stream hello!" }
            ]
        }))
        .send()
        .await
        .expect("POST /v1/messages streaming");

    assert_eq!(sse_resp.status(), StatusCode::OK);
    let content_type = sse_resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(
        content_type.contains("text/event-stream"),
        "expected text/event-stream, got '{content_type}'"
    );

    let sse_text = sse_resp.text().await.expect("read SSE stream body");
    assert!(
        sse_text.contains("event: message_start"),
        "body: {sse_text}"
    );
    assert!(
        sse_text.contains("event: content_block_delta"),
        "body: {sse_text}"
    );
    assert!(sse_text.contains("event: message_stop"), "body: {sse_text}");
    assert!(
        sse_text.contains("\"claude-sonnet-4-6\""),
        "expected rewritten model in Anthropic SSE stream: {sse_text}"
    );
    assert!(sse_text.contains("Hello "), "body: {sse_text}");
    assert!(sse_text.contains("from OpenAI stream!"), "body: {sse_text}");

    // Verify request logs were recorded cleanly
    let logs: Value = client
        .get(format!("{gw_url}/api/v1/logs?limit=10"))
        .send()
        .await
        .expect("GET /api/v1/logs")
        .json()
        .await
        .expect("parse logs");
    assert!(logs["total"].as_u64().unwrap_or(0) >= 2);

    server.stop().await.expect("stop gateway");
    upstream.stop();
}

// ── Test 2: OpenAI Chat -> Anthropic Messages Upstream (Streaming SSE) ────────

#[tokio::test]
async fn openai_chat_to_anthropic_messages_streaming_sse() {
    let upstream = start_mock_upstream().await;
    let mut cfg = UltimateConfig::default();
    cfg.providers.push(make_account(
        "anthropic-mock",
        "anthropic",
        &upstream.base_url(),
        WireFormat::AnthropicMessages,
        "sk-ant-mock-secret",
        vec!["claude-sonnet-4-6"],
    ));

    let (server, _state, gw_url) = spawn_gateway(cfg).await;
    let client = reqwest::Client::new();

    let resp = client
        .post(format!("{gw_url}/v1/chat/completions"))
        .json(&json!({
            "model": "anthropic,claude-sonnet-4-6",
            "stream": true,
            "messages": [
                { "role": "system", "content": "Be brief." },
                { "role": "user", "content": "Hello Claude!" }
            ]
        }))
        .send()
        .await
        .expect("POST /v1/chat/completions streaming");

    assert_eq!(resp.status(), StatusCode::OK);
    let ct = resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(ct.contains("text/event-stream"), "content-type: {ct}");

    let sse_text = resp.text().await.expect("read OpenAI SSE");
    assert!(
        sse_text.contains("\"chat.completion.chunk\""),
        "expected OpenAI chunks: {sse_text}"
    );
    assert!(sse_text.contains("Streaming "), "body: {sse_text}");
    assert!(sse_text.contains("from Anthropic!"), "body: {sse_text}");
    assert!(
        sse_text.contains("data: [DONE]"),
        "expected [DONE] sentinel: {sse_text}"
    );

    let captured = upstream.state.take_captured();
    assert_eq!(captured.len(), 1);
    assert_eq!(captured[0].path, "/v1/messages");
    assert_eq!(captured[0].body["model"], "claude-sonnet-4-6");
    assert_eq!(captured[0].body["stream"], true);
    assert!(
        captured[0]
            .headers
            .iter()
            .any(|(k, v)| k.eq_ignore_ascii_case("x-api-key") && v == "sk-ant-mock-secret"),
        "expected x-api-key header sent to Anthropic upstream: {:?}",
        captured[0].headers
    );

    server.stop().await.expect("stop gateway");
    upstream.stop();
}

// ── Test 3: <CCR-SUBAGENT-MODEL> Override & Tag Stripping ─────────────────────

#[tokio::test]
async fn ccr_subagent_model_routing_override_and_tag_stripping() {
    let upstream = start_mock_upstream().await;
    let mut cfg = UltimateConfig::default();
    cfg.providers.push(make_account(
        "openai-default",
        "openai",
        &format!("{}/v1", upstream.base_url()),
        WireFormat::OpenAiChat,
        "sk-openai",
        vec!["gpt-default"],
    ));
    cfg.providers.push(make_account(
        "deepseek-subagent",
        "deepseek",
        &format!("{}/v1", upstream.base_url()),
        WireFormat::OpenAiChat,
        "sk-deepseek",
        vec!["deepseek-reasoner"],
    ));
    cfg.scenarios.default = Some("openai,gpt-default".to_string());
    cfg.scenarios.subagent_tag_enabled = true;

    let (server, _state, gw_url) = spawn_gateway(cfg).await;
    let client = reqwest::Client::new();

    let resp = client
        .post(format!("{gw_url}/v1/messages"))
        .json(&json!({
            "model": "claude-sonnet-4-6",
            "max_tokens": 128,
            "messages": [{
                "role": "user",
                "content": "<CCR-SUBAGENT-MODEL>deepseek,deepseek-reasoner</CCR-SUBAGENT-MODEL>\nAnalyze this algorithm carefully."
            }]
        }))
        .send()
        .await
        .expect("POST /v1/messages with subagent tag");

    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value = resp.json().await.expect("parse response");
    assert!(
        body["content"][0]["text"]
            .as_str()
            .unwrap_or("")
            .contains("deepseek-reasoner"),
        "expected reply from deepseek-reasoner, got: {body}"
    );

    let captured = upstream.state.take_captured();
    assert_eq!(captured.len(), 1);
    assert_eq!(captured[0].body["model"], "deepseek-reasoner");
    // Verify <CCR-SUBAGENT-MODEL> tag was completely stripped before sending upstream!
    let serialized = captured[0].body.to_string();
    assert!(
        !serialized.contains("CCR-SUBAGENT-MODEL"),
        "subagent tag must be stripped before upstream call: {serialized}"
    );
    assert!(
        serialized.contains("Analyze this algorithm carefully."),
        "user prompt text must remain intact: {serialized}"
    );

    server.stop().await.expect("stop gateway");
    upstream.stop();
}

// ── Test 4: Combo Failover (Primary 500 -> Secondary 200) & Circuit Reset ─────

#[tokio::test]
async fn combo_failover_primary_500_to_healthy_secondary() {
    let upstream = start_mock_upstream().await;
    let mut cfg = UltimateConfig::default();
    cfg.providers.push(make_account(
        "primary-broken",
        "primary-broken",
        &format!("{}/fail/v1", upstream.base_url()),
        WireFormat::OpenAiChat,
        "sk-fail",
        vec!["broken-model"],
    ));
    cfg.providers.push(make_account(
        "secondary-ok",
        "secondary-ok",
        &format!("{}/healthy/v1", upstream.base_url()),
        WireFormat::OpenAiChat,
        "sk-ok",
        vec!["healthy-model"],
    ));
    cfg.combos.push(ComboConfig {
        id: "resilient-combo".to_string(),
        name: "resilient-combo".to_string(),
        strategy: ComboStrategy::Priority,
        targets: vec![
            ComboTarget {
                target: "primary-broken,broken-model".to_string(),
                account_id: Some("primary-broken".to_string()),
                model: Some("broken-model".to_string()),
                weight: 1,
                priority: 1,
                enabled: true,
                role: None,
            },
            ComboTarget {
                target: "secondary-ok,healthy-model".to_string(),
                account_id: Some("secondary-ok".to_string()),
                model: Some("healthy-model".to_string()),
                weight: 1,
                priority: 2,
                enabled: true,
                role: None,
            },
        ],
        judge_model: None,
        sticky_limit: 0,
        max_retries: 3,
        enabled: true,
    });

    let (server, state, gw_url) = spawn_gateway(cfg).await;
    let client = reqwest::Client::new();

    let key = "fixture-primary-only";
    let mut policy = ur_core::ApiKeyPolicy::new_from_secret("test", key);
    policy.allowed_providers = vec!["primary-broken".into()];
    state.storage.upsert_api_key(&policy).unwrap();
    let denied = client
        .post(format!("{gw_url}/v1/chat/completions"))
        .bearer_auth(key)
        .json(&json!({"model":"resilient-combo","messages":[{"role":"user","content":"test"}]}))
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), StatusCode::UNAUTHORIZED);
    assert!(upstream.state.take_captured().is_empty());
    policy.allowed_providers.push("secondary-ok".into());
    policy.rpm_limit = Some(1);
    state.storage.upsert_api_key(&policy).unwrap();
    let resp = client
        .post(format!("{gw_url}/v1/chat/completions"))
        .bearer_auth(key)
        .json(&json!({
            "model": "resilient-combo",
            "messages": [{ "role": "user", "content": "Trigger failover" }]
        }))
        .send()
        .await
        .expect("POST /v1/chat/completions combo failover");

    assert_eq!(resp.status(), StatusCode::OK);
    let body: Value = resp.json().await.expect("parse failover JSON");
    assert_eq!(
        body["choices"][0]["message"]["content"],
        "Hello from secondary healthy upstream!"
    );

    let captured = upstream.state.take_captured();
    assert_eq!(captured.len(), 2, "should attempt primary then secondary");
    assert_eq!(captured[0].path, "/fail/v1/chat/completions");
    assert_eq!(captured[1].path, "/healthy/v1/chat/completions");

    // Verify failure was recorded in ResilienceTracker
    let cb_info = state
        .routing
        .resilience()
        .provider_circuit_info("primary-broken");
    assert!(
        cb_info.consecutive_failures >= 1,
        "expected failure tracked on primary-broken: {cb_info:?}"
    );

    // Verify manual circuit reset endpoint clears consecutive failures
    let reset_resp: Value = client
        .post(format!("{gw_url}/api/v1/circuits/primary-broken/reset"))
        .send()
        .await
        .expect("POST reset circuit")
        .json()
        .await
        .expect("parse reset response");
    assert_eq!(reset_resp["ok"], true);
    assert_eq!(reset_resp["state"], "closed");
    assert_eq!(
        state
            .routing
            .resilience()
            .provider_circuit_info("primary-broken")
            .consecutive_failures,
        0
    );

    server.stop().await.expect("stop gateway");
    upstream.stop();
}

// ── Test 5: count_tokens, /v1/models, /api/tags, /health, /ui ─────────────────

#[tokio::test]
async fn utility_models_count_tokens_health_and_embedded_console_ui() {
    let mut cfg = UltimateConfig::default();
    cfg.providers.push(make_account(
        "openai-acc",
        "openai",
        "http://127.0.0.1:9/v1",
        WireFormat::OpenAiChat,
        "sk-test",
        vec!["gpt-4o", "gpt-4o-mini"],
    ));
    cfg.combos.push(ComboConfig {
        id: "fast-combo".to_string(),
        name: "fast-combo".to_string(),
        strategy: ComboStrategy::Priority,
        targets: vec![ComboTarget {
            target: "openai,gpt-4o-mini".to_string(),
            account_id: None,
            model: Some("gpt-4o-mini".to_string()),
            weight: 1,
            priority: 1,
            enabled: true,
            role: None,
        }],
        judge_model: None,
        sticky_limit: 0,
        max_retries: 2,
        enabled: true,
    });

    let (server, _state, gw_url) = spawn_gateway(cfg).await;
    let client = reqwest::Client::new();

    // POST /v1/messages/count_tokens
    let ct_resp = client
        .post(format!("{gw_url}/v1/messages/count_tokens"))
        .json(&json!({
            "model": "claude-sonnet-4-6",
            "system": "You are a helpful Rust assistant.",
            "messages": [
                { "role": "user", "content": "Explain borrow checking in three paragraphs." }
            ]
        }))
        .send()
        .await
        .expect("POST /v1/messages/count_tokens");
    assert_eq!(ct_resp.status(), StatusCode::OK);
    let ct_json: Value = ct_resp.json().await.expect("parse count_tokens");
    assert!(ct_json["input_tokens"].as_u64().unwrap_or(0) > 0);

    // GET /v1/models
    let models_json: Value = client
        .get(format!("{gw_url}/v1/models"))
        .send()
        .await
        .expect("GET /v1/models")
        .json()
        .await
        .expect("parse /v1/models");
    assert_eq!(models_json["object"], "list");
    let ids: Vec<&str> = models_json["data"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|m| m["id"].as_str())
        .collect();
    assert!(ids.contains(&"gpt-4o"), "models: {ids:?}");
    assert!(ids.contains(&"fast-combo"), "models: {ids:?}");

    // GET /api/tags (Ollama)
    let tags_json: Value = client
        .get(format!("{gw_url}/api/tags"))
        .send()
        .await
        .expect("GET /api/tags")
        .json()
        .await
        .expect("parse /api/tags");
    assert!(
        tags_json["models"]
            .as_array()
            .is_some_and(|a| !a.is_empty())
    );

    // GET /health
    let health_json: Value = client
        .get(format!("{gw_url}/health"))
        .send()
        .await
        .expect("GET /health")
        .json()
        .await
        .expect("parse /health");
    assert_eq!(health_json["status"], "ok");

    // GET /ui -> embedded Kumo Web Console HTML
    let ui_resp = client
        .get(format!("{gw_url}/ui"))
        .send()
        .await
        .expect("GET /ui");
    assert_eq!(ui_resp.status(), StatusCode::OK);
    let ui_ct = ui_resp
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    assert!(ui_ct.contains("text/html"), "ui content-type: {ui_ct}");
    let ui_html = ui_resp.text().await.expect("read /ui HTML");
    assert!(ui_html.contains("Ultimate Router"));
    assert!(ui_html.contains("/api/v1/status"));
    let icons = client
        .get(format!("{gw_url}/ui/provider-icons.svg"))
        .send()
        .await
        .unwrap();
    assert_eq!(icons.status(), StatusCode::OK);
    assert_eq!(icons.headers()["content-type"], "image/svg+xml");
    assert!(
        icons
            .text()
            .await
            .unwrap()
            .contains("id=\"provider-openai\"")
    );

    server.stop().await.expect("stop gateway");
}

#[tokio::test]
async fn connecting_a_provider_updates_the_shared_agent_model_picker() {
    let upstream = start_mock_upstream().await;
    let (server, state, gw_url) = spawn_gateway(UltimateConfig::default()).await;
    let client = reqwest::Client::new();
    client
        .post(format!("{gw_url}/api/v1/providers/accounts"))
        .json(&json!({
            "id": "new-openai",
            "provider_id": "openai",
            "base_url_override": format!("{}/v1", upstream.base_url()),
            "api_key": "sk-test",
        }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();

    // Discovery is asynchronous on connect. Wait for the inventory, not a fixed delay.
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let accounts = state.current_config().providers;
            let account = accounts.iter().find(|a| a.id == "new-openai").unwrap();
            assert!(
                account.models.is_empty(),
                "discovery must not create an allowlist"
            );
            if state.discovered_models(account).is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();

    let agents: Value = client
        .get(format!("{gw_url}/api/v1/agents"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let provider = agents["model_providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "openai")
        .unwrap();
    assert_eq!(provider["models"], json!(["gpt-4o-mock"]));
    let models: Value = client
        .get(format!("{gw_url}/v1/models"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        models["data"]
            .as_array()
            .unwrap()
            .iter()
            .any(|model| model["id"] == "openai/gpt-4o-mock")
    );
    let refreshed: Value = client
        .post(format!("{gw_url}/api/v1/providers/openai/refresh-models"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(
        refreshed["results"][0]["discovered_models"],
        json!(["gpt-4o-mock"])
    );
    for agent in ["opencode", "codex", "claude-code"] {
        let preview: Value = client
            .post(format!("{gw_url}/api/v1/agents/{agent}/setup"))
            .json(&json!({
                "model": "openai/gpt-4o-mock", "dry_run": true,
            }))
            .send()
            .await
            .unwrap()
            .error_for_status()
            .unwrap()
            .json()
            .await
            .unwrap();
        assert!(
            preview["snippet"]
                .to_string()
                .contains("openai/gpt-4o-mock"),
            "{preview}"
        );
    }
    server.stop().await.unwrap();
    upstream.stop();
}

// ── Test 6: Management API, API Key Auth Enforcement, CCR Import, Archive, SSE ─

#[tokio::test]
async fn management_api_keys_auth_ccr_import_simulate_archive_and_sse() {
    let upstream = start_mock_upstream().await;
    let mut cfg = UltimateConfig::default();
    cfg.providers.push(make_account(
        "openai-live",
        "openai",
        &format!("{}/v1", upstream.base_url()),
        WireFormat::OpenAiChat,
        "sk-super-secret-value-123456",
        vec!["gpt-4o-mock"],
    ));
    cfg.scenarios.default = Some("openai,gpt-4o-mock".to_string());
    cfg.scenarios.long_context = Some("anthropic,claude-opus-4-6".to_string());
    cfg.scenarios.long_context_threshold = 50_000;
    cfg.virtual_models.context_archive_enabled = true;

    let (server, _state, gw_url) = spawn_gateway(cfg).await;
    let client = reqwest::Client::new();

    // 6A. GET /api/v1/status
    let status: Value = client
        .get(format!("{gw_url}/api/v1/status"))
        .send()
        .await
        .expect("GET /api/v1/status")
        .json()
        .await
        .expect("parse status");
    assert_eq!(status["running"], true);
    assert!(status["total_providers_catalog"].as_u64().unwrap_or(0) >= 574);
    assert_eq!(status["configured_providers"], 1);
    assert!(status["circuit_breakers"].is_array());

    // 6B. GET /api/v1/providers?q=anthropic + secret redaction check
    let provs: Value = client
        .get(format!("{gw_url}/api/v1/providers?q=anthropic"))
        .send()
        .await
        .expect("GET /api/v1/providers")
        .json()
        .await
        .expect("parse providers");
    let items = provs["items"].as_array().expect("items array");
    assert!(
        items.iter().any(|p| p["id"] == "anthropic"),
        "expected anthropic in search results"
    );
    let accounts_str = provs["accounts"].to_string();
    assert!(
        !accounts_str.contains("sk-super-secret-value-123456"),
        "plaintext secret must never leak from /api/v1/providers: {accounts_str}"
    );

    // 6C. POST /api/v1/routing/simulate
    let sim: Value = client
        .post(format!("{gw_url}/api/v1/routing/simulate"))
        .json(&json!({
            "model": "auto",
            "prompt": "Summarize this giant codebase",
            "token_count": 75000,
            "has_images": false,
            "has_tools": false,
            "thinking": false
        }))
        .send()
        .await
        .expect("POST /api/v1/routing/simulate")
        .json()
        .await
        .expect("parse simulate");
    assert_eq!(sim["target_provider"], "anthropic");
    assert_eq!(sim["target_model"], "claude-opus-4-6");
    assert_eq!(sim["scenario"], "longContext");
    assert!(sim["trace"].as_array().is_some_and(|t| !t.is_empty()));

    // 6D. Create API key via POST /api/v1/keys and enforce 401 vs 200 on inference
    let key_resp: Value = client
        .post(format!("{gw_url}/api/v1/keys"))
        .json(&json!({ "name": "ci-integration-key" }))
        .send()
        .await
        .expect("POST /api/v1/keys")
        .json()
        .await
        .expect("parse create key");
    let issued_key = key_resp["key"]
        .as_str()
        .expect("plaintext key returned once")
        .to_string();
    assert!(issued_key.starts_with("ur-sk-"));

    // Request WITHOUT API key must now fail with 401
    let unauth = client
        .post(format!("{gw_url}/v1/chat/completions"))
        .json(&json!({
            "model": "gpt-4o-mock",
            "messages": [{ "role": "user", "content": "Unauthorized call" }]
        }))
        .send()
        .await
        .expect("POST without key");
    assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

    // Request WITH invalid API key must fail with 401
    let bad_auth = client
        .post(format!("{gw_url}/v1/chat/completions"))
        .header("Authorization", "Bearer ur-sk-invalid-key")
        .json(&json!({
            "model": "gpt-4o-mock",
            "messages": [{ "role": "user", "content": "Bad key call" }]
        }))
        .send()
        .await
        .expect("POST with wrong key");
    assert_eq!(bad_auth.status(), StatusCode::UNAUTHORIZED);

    // Request WITH valid API key succeeds (200) AND archives turn into FTS5 Context Archive!
    let authed = client
        .post(format!("{gw_url}/v1/chat/completions"))
        .header("Authorization", format!("Bearer {issued_key}"))
        .header("x-session-id", "sess-quantum-test")
        .json(&json!({
            "model": "gpt-4o-mock",
            "messages": [{ "role": "user", "content": "Explain quantum entanglement photon pairs" }]
        }))
        .send()
        .await
        .expect("POST with valid key");
    assert_eq!(authed.status(), StatusCode::OK);

    // 6E. FTS5 Context Archive search finds the archived prompt!
    let archive: Value = client
        .get(format!(
            "{gw_url}/api/v1/archive/search?q=entanglement&limit=5"
        ))
        .send()
        .await
        .expect("GET /api/v1/archive/search")
        .json()
        .await
        .expect("parse archive");
    assert!(
        archive["total"].as_u64().unwrap_or(0) >= 1,
        "expected archived turn match: {archive}"
    );

    // 6F. Import CCR config JSON via POST /api/v1/config/import-ccr
    let ccr_import: Value = client
        .post(format!("{gw_url}/api/v1/config/import-ccr"))
        .json(&json!({
            "Providers": [
                {
                    "name": "openrouter",
                    "api_base_url": "https://openrouter.ai/api/v1/chat/completions",
                    "api_key": "sk-or-v1-imported",
                    "models": ["anthropic/claude-sonnet-4"]
                }
            ],
            "Router": {
                "default": "openrouter,anthropic/claude-sonnet-4",
                "think": "openrouter,anthropic/claude-sonnet-4"
            }
        }))
        .send()
        .await
        .expect("POST /api/v1/config/import-ccr")
        .json()
        .await
        .expect("parse import-ccr");
    assert_eq!(ccr_import["ok"], true);
    assert_eq!(ccr_import["imported_providers"], 1);

    let scenarios_after: Value = client
        .get(format!("{gw_url}/api/v1/routing/scenarios"))
        .send()
        .await
        .expect("GET scenarios")
        .json()
        .await
        .expect("parse scenarios");
    assert_eq!(
        scenarios_after["default"],
        "openrouter,anthropic/claude-sonnet-4"
    );

    // 6G. Real-time SSE /api/v1/events immediately emits gateway-status-update
    let mut sse_resp = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        client.get(format!("{gw_url}/api/v1/events")).send(),
    )
    .await
    .expect("timeout connecting to /api/v1/events")
    .expect("GET /api/v1/events");
    assert_eq!(sse_resp.status(), StatusCode::OK);

    let mut sse_buf = String::new();
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while !(sse_buf.contains("gateway-status-update") && sse_buf.contains("\n\n")) {
            let chunk = sse_resp
                .chunk()
                .await
                .expect("read SSE chunk")
                .expect("non-empty initial SSE chunk");
            sse_buf.push_str(&String::from_utf8_lossy(&chunk));
        }
    })
    .await
    .expect("timeout waiting for initial gateway-status-update SSE event");

    // Verify graceful shutdown terminates active /api/v1/events SSE streams cleanly without hanging
    tokio::time::timeout(std::time::Duration::from_secs(3), server.stop())
        .await
        .expect("timeout waiting for gateway graceful shutdown with active SSE client")
        .expect("stop gateway");

    // Client should observe clean EOF once the server shuts down
    tokio::time::timeout(std::time::Duration::from_secs(3), async {
        while let Some(_chunk) = sse_resp.chunk().await.expect("read SSE chunk until EOF") {}
    })
    .await
    .expect("timeout waiting for SSE stream EOF after shutdown");
    drop(sse_resp);
    upstream.stop();
}

// ── Test 7: MCP (POST /mcp) & A2A (GET /.well-known/agent.json, POST /a2a) ────

#[tokio::test]
async fn mcp_protocol_and_a2a_agent_card_endpoints() {
    let cfg = UltimateConfig::default();
    let (server, _state, gw_url) = spawn_gateway(cfg).await;
    let client = reqwest::Client::new();

    // 7A. MCP initialize
    let init: Value = client
        .post(format!("{gw_url}/mcp"))
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2024-11-05",
                "clientInfo": { "name": "test-client", "version": "1.0.0" }
            }
        }))
        .send()
        .await
        .expect("POST /mcp initialize")
        .json()
        .await
        .expect("parse MCP initialize");
    assert_eq!(init["jsonrpc"], "2.0");
    assert_eq!(init["id"], 1);
    assert_eq!(init["result"]["serverInfo"]["name"], "ultimate-router");

    // 7B. MCP tools/list -> all 8 live router tools
    let list: Value = client
        .post(format!("{gw_url}/mcp"))
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/list"
        }))
        .send()
        .await
        .expect("POST /mcp tools/list")
        .json()
        .await
        .expect("parse MCP tools/list");
    let tool_names: Vec<&str> = list["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["name"].as_str())
        .collect();
    assert_eq!(tool_names.len(), 8);
    for expected in [
        "ur_status",
        "ur_search_providers",
        "ur_list_models",
        "ur_simulate_route",
        "ur_search_context_archive",
        "ur_list_agents",
        "ur_usage_summary",
        "ur_health_check",
    ] {
        assert!(
            tool_names.contains(&expected),
            "missing MCP tool {expected}"
        );
    }

    // 7C. MCP tools/call ur_status
    let status_call: Value = client
        .post(format!("{gw_url}/mcp"))
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": { "name": "ur_status", "arguments": {} }
        }))
        .send()
        .await
        .expect("POST /mcp tools/call ur_status")
        .json()
        .await
        .expect("parse ur_status call");
    assert_eq!(status_call["result"]["isError"], false);
    let status_text = status_call["result"]["content"][0]["text"]
        .as_str()
        .expect("text content");
    assert!(status_text.contains("\"running\": true"));

    // 7D. MCP tools/call ur_search_providers
    let search_call: Value = client
        .post(format!("{gw_url}/mcp"))
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "tools/call",
            "params": {
                "name": "ur_search_providers",
                "arguments": { "query": "anthropic", "limit": 5 }
            }
        }))
        .send()
        .await
        .expect("POST /mcp tools/call ur_search_providers")
        .json()
        .await
        .expect("parse ur_search_providers call");
    assert_eq!(search_call["result"]["isError"], false);
    let search_text = search_call["result"]["content"][0]["text"]
        .as_str()
        .expect("text content");
    assert!(search_text.contains("anthropic"));

    // 7E. A2A Agent Card GET /.well-known/agent.json
    let card: Value = client
        .get(format!("{gw_url}/.well-known/agent.json"))
        .send()
        .await
        .expect("GET /.well-known/agent.json")
        .json()
        .await
        .expect("parse A2A Agent Card");
    assert_eq!(card["name"], "Ultimate Router");
    assert!(card["skills"].as_array().is_some_and(|s| s.len() >= 3));

    // 7F. A2A JSON-RPC POST /a2a tasks/send
    let a2a_res: Value = client
        .post(format!("{gw_url}/a2a"))
        .json(&json!({
            "jsonrpc": "2.0",
            "id": "task-1",
            "method": "tasks/send",
            "params": {
                "id": "a2a-status-task",
                "message": {
                    "role": "user",
                    "parts": [{ "type": "text", "text": "check status" }]
                }
            }
        }))
        .send()
        .await
        .expect("POST /a2a tasks/send")
        .json()
        .await
        .expect("parse A2A response");
    assert_eq!(a2a_res["result"]["id"], "a2a-status-task");
    assert_eq!(a2a_res["result"]["status"]["state"], "completed");

    server.stop().await.expect("stop gateway");
}

// ── Test 8: Fusion (Parallel Panel + Judge) & Pipeline (Sequential Chaining) ─

#[tokio::test]
async fn fusion_panel_judge_and_pipeline_stage_chaining() {
    let upstream = start_mock_upstream().await;
    let mut cfg = UltimateConfig::default();

    cfg.providers.push(make_account(
        "panel-a",
        "panel-a",
        &format!("{}/panel-a/v1", upstream.base_url()),
        WireFormat::OpenAiChat,
        "sk-a",
        vec!["panel-a-model"],
    ));
    cfg.providers.push(make_account(
        "panel-b",
        "panel-b",
        &format!("{}/panel-b/v1", upstream.base_url()),
        WireFormat::OpenAiChat,
        "sk-b",
        vec!["panel-b-model"],
    ));
    cfg.providers.push(make_account(
        "judge",
        "judge",
        &format!("{}/judge/v1", upstream.base_url()),
        WireFormat::OpenAiChat,
        "sk-j",
        vec!["judge-model"],
    ));
    cfg.providers.push(make_account(
        "stage1",
        "stage1",
        &format!("{}/stage1/v1", upstream.base_url()),
        WireFormat::OpenAiChat,
        "sk-1",
        vec!["stage1-model"],
    ));
    cfg.providers.push(make_account(
        "stage2",
        "stage2",
        &format!("{}/stage2/v1", upstream.base_url()),
        WireFormat::OpenAiChat,
        "sk-2",
        vec!["stage2-model"],
    ));

    cfg.combos.push(ComboConfig {
        id: "council-fusion".to_string(),
        name: "council-fusion".to_string(),
        strategy: ComboStrategy::Fusion,
        targets: vec![
            ComboTarget {
                target: "panel-a,panel-a-model".to_string(),
                account_id: Some("panel-a".to_string()),
                model: Some("panel-a-model".to_string()),
                weight: 1,
                priority: 1,
                enabled: true,
                role: None,
            },
            ComboTarget {
                target: "panel-b,panel-b-model".to_string(),
                account_id: Some("panel-b".to_string()),
                model: Some("panel-b-model".to_string()),
                weight: 1,
                priority: 2,
                enabled: true,
                role: None,
            },
        ],
        judge_model: Some("judge,judge-model".to_string()),
        sticky_limit: 0,
        max_retries: 2,
        enabled: true,
    });

    cfg.combos.push(ComboConfig {
        id: "plan-then-code".to_string(),
        name: "plan-then-code".to_string(),
        strategy: ComboStrategy::Pipeline,
        targets: vec![
            ComboTarget {
                target: "stage1,stage1-model".to_string(),
                account_id: Some("stage1".to_string()),
                model: Some("stage1-model".to_string()),
                weight: 1,
                priority: 1,
                enabled: true,
                role: Some("planner".to_string()),
            },
            ComboTarget {
                target: "stage2,stage2-model".to_string(),
                account_id: Some("stage2".to_string()),
                model: Some("stage2-model".to_string()),
                weight: 1,
                priority: 2,
                enabled: true,
                role: Some("coder".to_string()),
            },
        ],
        judge_model: None,
        sticky_limit: 0,
        max_retries: 2,
        enabled: true,
    });

    let (server, _state, gw_url) = spawn_gateway(cfg).await;
    let client = reqwest::Client::new();

    // 8A. Fusion mode
    let fusion_resp: Value = client
        .post(format!("{gw_url}/v1/chat/completions"))
        .json(&json!({
            "model": "council-fusion",
            "messages": [{ "role": "user", "content": "What is the best architecture?" }]
        }))
        .send()
        .await
        .expect("POST fusion combo")
        .json()
        .await
        .expect("parse fusion response");
    assert_eq!(
        fusion_resp["choices"][0]["message"]["content"],
        "Synthesized Judge Answer combining Alpha and Beta"
    );

    let fusion_captured = upstream.state.take_captured();
    assert_eq!(
        fusion_captured.len(),
        3,
        "expected 2 panel calls + 1 judge call"
    );
    let judge_req = fusion_captured
        .iter()
        .find(|r| r.path == "/judge/v1/chat/completions")
        .expect("judge request captured");
    let judge_body_str = judge_req.body.to_string();
    assert!(judge_body_str.contains("Insight Alpha from Panel A"));
    assert!(judge_body_str.contains("Insight Beta from Panel B"));

    // 8B. Pipeline mode
    let pipe_resp: Value = client
        .post(format!("{gw_url}/v1/chat/completions"))
        .json(&json!({
            "model": "plan-then-code",
            "messages": [{ "role": "user", "content": "Build a binary heap" }]
        }))
        .send()
        .await
        .expect("POST pipeline combo")
        .json()
        .await
        .expect("parse pipeline response");
    assert_eq!(
        pipe_resp["choices"][0]["message"]["content"],
        "STAGE_2_FINAL_IMPLEMENTATION"
    );

    let pipe_captured = upstream.state.take_captured();
    assert_eq!(pipe_captured.len(), 2, "expected stage1 then stage2");
    assert_eq!(pipe_captured[0].path, "/stage1/v1/chat/completions");
    assert_eq!(pipe_captured[1].path, "/stage2/v1/chat/completions");
    assert!(
        pipe_captured[1]
            .body
            .to_string()
            .contains("STAGE_1_INTERMEDIATE_PLAN"),
        "stage 2 must receive stage 1 output: {}",
        pipe_captured[1].body
    );

    server.stop().await.expect("stop gateway");
    upstream.stop();
}

#[tokio::test]
async fn release_agent_responses_only_return_public_metadata() {
    let mut config = UltimateConfig::default();
    let marker = "fixture-private-agent-secret";
    config.server.api_key = Some(marker.into());
    let (server, _, url) = spawn_gateway(config).await;
    let client = reqwest::Client::new();
    let agents = client
        .get(format!("{url}/api/v1/agents"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(!agents.contains(marker));
    assert!(!agents.contains("detected_base_url"));
    let setup: Value = client
        .post(format!("{url}/api/v1/agents/pi/setup"))
        .json(&json!({"dry_run":true,"model":"mel/auto"}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(!setup.to_string().contains(marker));
    assert_eq!(setup["patch"]["dry_run"], true);
    for field in ["new_content", "previous_content"] {
        assert!(setup["patch"].get(field).is_none());
    }
    server.stop().await.unwrap();
}

#[tokio::test]
async fn release_local_console_enforces_same_origin() {
    let (server, _, url) = spawn_gateway(UltimateConfig::default()).await;
    let client = reqwest::Client::new();
    for (origin, expected) in [
        (&url[..], StatusCode::OK),
        ("https://other.invalid", StatusCode::FORBIDDEN),
        ("null", StatusCode::FORBIDDEN),
    ] {
        let r = client
            .get(format!("{url}/api/v1/status"))
            .header("origin", origin)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), expected);
    }
    server.stop().await.unwrap();
}

#[tokio::test]
async fn release_disabled_key_does_not_open_gateway() {
    let (server, state, url) = spawn_gateway(UltimateConfig::default()).await;
    let mut policy = ur_core::ApiKeyPolicy::new_from_secret("test", "fixture-test-secret");
    policy.enabled = false;
    state.storage.upsert_api_key(&policy).unwrap();
    let response = reqwest::get(format!("{url}/v1/models")).await.unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
    server.stop().await.unwrap();
}

#[test]
fn release_daily_budget_excludes_prior_days() {
    let state = GatewayState::in_memory(UltimateConfig::default()).unwrap();
    let mut key = ur_core::ApiKeyPolicy::new_from_secret("budget", "fixture-test");
    key.daily_budget_usd = Some(1.0);
    state.storage.upsert_api_key(&key).unwrap();
    let mut log = ur_core::RequestLogEntry {
        timestamp: chrono::Utc::now() - chrono::Duration::days(1),
        api_key_id: Some(key.id.clone()),
        cost_usd: 2.0,
        id: "old".into(),
        method: "POST".into(),
        path: "/v1/messages".into(),
        ingress_format: WireFormat::OpenAiChat,
        egress_format: WireFormat::OpenAiChat,
        provider_id: "demo".into(),
        account_id: None,
        requested_model: "demo".into(),
        resolved_model: "demo".into(),
        status_code: 200,
        latency_ms: 30,
        ttft_ms: None,
        stream: false,
        usage: Default::default(),
        scenario: None,
        rule_id: None,
        combo_id: None,
        error: None,
        trace: None,
    };
    state.storage.record_request(&log).unwrap();
    assert!(
        state
            .check_api_key_policy(&key, "demo", Some("demo"))
            .is_ok()
    );
    log.id = "today".into();
    log.timestamp = chrono::Utc::now();
    state.storage.record_request(&log).unwrap();
    assert!(
        state
            .check_api_key_policy(&key, "demo", Some("demo"))
            .is_err()
    );
}

#[tokio::test]
async fn upstream_stream_error_after_content_is_logged_as_failure() {
    let upstream = start_mock_upstream().await;
    let mut cfg = UltimateConfig::default();
    cfg.providers.push(make_account(
        "openai-mock",
        "openai",
        &format!("{}/v1", upstream.base_url()),
        WireFormat::OpenAiChat,
        "fixture",
        vec!["stream-error-fixture"],
    ));
    let (server, state, url) = spawn_gateway(cfg).await;
    let response = reqwest::Client::new().post(format!("{url}/v1/chat/completions")).json(&json!({"model":"openai/stream-error-fixture", "stream":true,"messages":[{"role":"user","content":"hi"}]})).send().await.unwrap();
    let body = response.text().await.unwrap();
    assert!(
        body.contains("partial") && body.contains("fixture failure"),
        "{body}"
    );
    server.stop().await.unwrap();
    assert_eq!(
        state.storage.get_usage_summary(1).unwrap().failed_requests,
        1
    );
    upstream.stop();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_streams_and_json_finish_and_log_once() {
    use futures::StreamExt;
    let upstream = start_mock_upstream().await;
    let mut cfg = UltimateConfig::default();
    cfg.providers.push(make_account(
        "openai-mock",
        "openai",
        &format!("{}/v1", upstream.base_url()),
        WireFormat::OpenAiChat,
        "fixture",
        vec!["gpt-4o-mock"],
    ));
    let (server, state, url) = spawn_gateway(cfg).await;
    let client = reqwest::Client::new();
    futures::stream::iter(0..256).for_each_concurrent(32, |n| {
        let stream = n%2 == 0;
        let request=client.post(format!("{url}/v1/chat/completions"))
          .timeout(std::time::Duration::from_secs(15))
          .json(&json!({"model":"openai/gpt-4o-mock","stream":stream,"messages":[{"role":"user","content":"hi"}]}));
        async move {
            let body=request.send().await.unwrap().error_for_status().unwrap().text().await.unwrap();
            if stream {
                assert!(body.contains("from OpenAI stream!"));
                assert_eq!(body.matches("[DONE]").count(),1);
            } else {
                let result:Value=serde_json::from_str(&body).unwrap();
                assert_eq!(result["choices"][0]["message"]["content"],"Hello from mock OpenAI (gpt-4o-mock)!");
            }
        }
    }).await;
    server.stop().await.unwrap();
    assert_eq!(upstream.state.take_captured().len(), 256);
    assert_eq!(state.storage.count_request_logs(None, None).unwrap(), 256);
    assert_eq!(state.status_snapshot().active_requests, 0);
    upstream.stop();
}

#[test]
fn gateway_base_url_brackets_ipv6_loopback_for_agent_setup() {
    let mut config = UltimateConfig::default();
    config.server.host = "::1".into();
    config.server.port = 3456;
    let state = GatewayState::in_memory(config).unwrap();
    assert_eq!(state.gateway_base_url(), "http://[::1]:3456");
}
