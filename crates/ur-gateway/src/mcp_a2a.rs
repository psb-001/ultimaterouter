//! ToolHub MCP Server (`POST /mcp`, `GET /mcp/sse`) and Agent-to-Agent (A2A) protocol
//! endpoints (`GET /.well-known/agent.json`, `POST /a2a`).

use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::str::FromStr;
use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use chrono::Utc;
use futures::stream::Stream;
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::broadcast::error::RecvError;
use ur_agents::{AgentCategory, detect_installed_agents_for_gateway};
use ur_core::{ProviderCategory, WireFormat};
use ur_routing::RouteInput;
use ur_storage::redact_config_secrets;
use uuid::Uuid;

use crate::state::GatewayState;

const MCP_PROTOCOL_VERSION: &str = "2024-11-05";

/// Build the Axum sub-router for MCP and A2A protocol endpoints.
pub fn mcp_a2a_router() -> Router<GatewayState> {
    Router::new()
        .route("/mcp", post(handle_mcp_rpc))
        .route("/mcp/sse", get(handle_mcp_sse))
        .route("/.well-known/agent.json", get(handle_a2a_agent_card))
        .route("/a2a", post(handle_a2a_rpc))
}

#[derive(Debug, Deserialize)]
struct JsonRpcRequest {
    #[allow(dead_code)]
    #[serde(default)]
    jsonrpc: Option<String>,
    #[serde(default)]
    id: Option<Value>,
    method: String,
    #[serde(default)]
    params: Value,
}

fn rpc_ok(id: Value, result: Value) -> Response {
    (
        StatusCode::OK,
        Json(json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": result,
        })),
    )
        .into_response()
}

fn rpc_err(id: Value, code: i64, message: impl Into<String>) -> Response {
    (
        StatusCode::OK,
        Json(json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": {
                "code": code,
                "message": message.into(),
            },
        })),
    )
        .into_response()
}

// ── MCP JSON-RPC 2.0 Streamable HTTP (`POST /mcp`) ────────────────────────────

async fn handle_mcp_rpc(
    State(state): State<GatewayState>,
    Json(req): Json<JsonRpcRequest>,
) -> Response {
    if !state.current_config().server.enable_mcp {
        return (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({
                "jsonrpc": "2.0",
                "id": req.id.unwrap_or(Value::Null),
                "error": {
                    "code": -32000,
                    "message": "MCP server is disabled in server configuration (server.enable_mcp = false)"
                }
            })),
        )
            .into_response();
    }

    // JSON-RPC notifications have no `id` or start with `notifications/`
    if req.method == "notifications/initialized"
        || (req.method.starts_with("notifications/") && req.id.is_none())
    {
        return StatusCode::ACCEPTED.into_response();
    }

    let id = req.id.unwrap_or(Value::Null);

    match req.method.as_str() {
        "initialize" => rpc_ok(
            id,
            json!({
                "protocolVersion": MCP_PROTOCOL_VERSION,
                "capabilities": {
                    "tools": { "listChanged": false },
                    "resources": { "subscribe": false, "listChanged": false }
                },
                "serverInfo": {
                    "name": "ultimate-router",
                    "version": env!("CARGO_PKG_VERSION"),
                },
                "instructions": "Ultimate Router MCP ToolHub provides live gateway telemetry, 574-provider catalog search, model discovery, dry-run route simulation, FTS5 context archive retrieval, 42-agent detection, usage analytics, and circuit breaker diagnostics."
            }),
        ),
        "ping" => rpc_ok(id, json!({})),
        "tools/list" => rpc_ok(id, json!({ "tools": mcp_tool_definitions() })),
        "tools/call" => handle_mcp_tool_call(&state, id, &req.params).await,
        "resources/list" => rpc_ok(id, json!({ "resources": mcp_resource_definitions() })),
        "resources/read" => handle_mcp_resource_read(&state, id, &req.params),
        other => rpc_err(id, -32601, format!("Method not found: '{other}'")),
    }
}

async fn handle_mcp_sse(
    State(state): State<GatewayState>,
) -> Sse<impl Stream<Item = Result<Event, Infallible>>> {
    let mut rx = state.events_tx.subscribe();
    let mut shutdown_rx = state.shutdown_tx.as_ref().map(|tx| tx.subscribe());
    let stream = async_stream_events(move |tx| async move {
        // Advertise JSON-RPC POST endpoint per MCP SSE transport convention
        let _ = tx
            .send(Ok(Event::default().event("endpoint").data("/mcp")))
            .await;

        loop {
            if shutdown_rx.as_ref().is_some_and(|s| *s.borrow()) {
                break;
            }
            tokio::select! {
                _ = async {
                    if let Some(ref mut srx) = shutdown_rx {
                        let _ = srx.wait_for(|v| *v).await;
                    } else {
                        std::future::pending::<()>().await;
                    }
                } => {
                    break;
                }
                recv = rx.recv() => {
                    match recv {
                        Ok(ev) => {
                            if let Ok(payload) = serde_json::to_string(&json!({
                                "jsonrpc": "2.0",
                                "method": "notifications/message",
                                "params": {
                                    "level": "info",
                                    "logger": "ultimate-router",
                                    "data": ev,
                                }
                            })) && tx
                                .send(Ok(Event::default().event("message").data(payload)))
                                .await
                                .is_err()
                            {
                                break;
                            }
                        }
                        Err(RecvError::Lagged(_)) => continue,
                        Err(RecvError::Closed) => break,
                    }
                }
            }
        }
    });

    Sse::new(stream).keep_alive(
        KeepAlive::new()
            .interval(Duration::from_secs(10))
            .text("keep-alive"),
    )
}

fn async_stream_events<F, Fut>(producer: F) -> impl Stream<Item = Result<Event, Infallible>>
where
    F: FnOnce(tokio::sync::mpsc::Sender<Result<Event, Infallible>>) -> Fut,
    Fut: std::future::Future<Output = ()> + Send + 'static,
{
    let (tx, rx) = tokio::sync::mpsc::channel(64);
    tokio::spawn(producer(tx));
    tokio_stream::wrappers::ReceiverStream::new(rx)
}

fn mcp_tool_definitions() -> Value {
    json!([
        {
            "name": "ur_status",
            "description": "Return live Ultimate Router gateway health, uptime, request & cost summary, active combos/rules, and provider circuit breaker states.",
            "inputSchema": {
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }
        },
        {
            "name": "ur_search_providers",
            "description": "Search the built-in 574-provider catalog (plus custom compatible nodes) by keyword, category, or free-tier availability.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Keyword, provider ID, alias, or model name to search for." },
                    "category": { "type": "string", "description": "Optional provider category filter (e.g. api-key, oauth, free, free-tier, local, search, embedding)." },
                    "free_only": { "type": "boolean", "description": "When true, return only providers offering a free tier." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100, "description": "Maximum number of results (default 20)." }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "ur_list_models",
            "description": "Search and list models available across configured provider accounts, combos, and the built-in 5,540+ model catalog.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Optional case-insensitive model ID substring filter." },
                    "provider_id": { "type": "string", "description": "Optional provider ID or alias filter." },
                    "configured_only": { "type": "boolean", "description": "When true, return only models from configured provider accounts and combos." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 200, "description": "Maximum number of models to return (default 50)." }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "ur_simulate_route",
            "description": "Run a side-effect-free dry-run route simulation showing the resolved provider, account, model, scenario, rule, thinking directive, and failover candidates.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "model": { "type": "string", "description": "Requested model ID, combo alias, or provider,model target." },
                    "prompt": { "type": "string", "description": "Optional sample user prompt." },
                    "token_count": { "type": "integer", "minimum": 0, "description": "Estimated input token count." },
                    "has_images": { "type": "boolean", "description": "Whether the simulated request contains images." },
                    "has_tools": { "type": "boolean", "description": "Whether the simulated request declares tools." },
                    "thinking": { "type": "boolean", "description": "Whether extended thinking/reasoning is enabled." },
                    "profile_name": { "type": "string", "description": "Optional routing profile override." }
                },
                "required": ["model"],
                "additionalProperties": false
            }
        },
        {
            "name": "ur_search_context_archive",
            "description": "Query the local SQLite FTS5 Context Archive (BM25 ranked) for past conversations and archived assistant responses.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": { "type": "string", "description": "Full-text search query (supports keywords, phrases, boolean operators)." },
                    "limit": { "type": "integer", "minimum": 1, "maximum": 100, "description": "Maximum number of hits (default 10)." }
                },
                "required": ["query"],
                "additionalProperties": false
            }
        },
        {
            "name": "ur_list_agents",
            "description": "List all 42 supported coding agents, CLIs, IDE extensions, and ACP backends along with local installation and router-pointing detection status.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "installed_only": { "type": "boolean", "description": "When true, return only agents detected as installed locally." },
                    "category": { "type": "string", "description": "Optional agent category filter." }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "ur_usage_summary",
            "description": "Return aggregated token usage, request counts, error rate, average latency, and USD cost breakdown by provider and model.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "days": { "type": "integer", "minimum": 1, "maximum": 365, "description": "Lookback window in calendar days (default 30)." }
                },
                "additionalProperties": false
            }
        },
        {
            "name": "ur_health_check",
            "description": "Inspect live provider circuit breaker states, account cooldowns, EWMA latencies, active per-model lockouts, and quota remaining percentages.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "provider_id": { "type": "string", "description": "Optional provider ID to inspect specifically." }
                },
                "additionalProperties": false
            }
        }
    ])
}

async fn handle_mcp_tool_call(state: &GatewayState, id: Value, params: &Value) -> Response {
    let Some(tool_name) = params.get("name").and_then(Value::as_str) else {
        return rpc_err(id, -32602, "missing required parameter 'name'");
    };
    let args = params
        .get("arguments")
        .cloned()
        .unwrap_or_else(|| json!({}));

    let result = match tool_name {
        "ur_status" => tool_ur_status(state),
        "ur_search_providers" => tool_ur_search_providers(state, &args),
        "ur_list_models" => tool_ur_list_models(state, &args),
        "ur_simulate_route" => tool_ur_simulate_route(state, &args),
        "ur_search_context_archive" => tool_ur_search_context_archive(state, &args),
        "ur_list_agents" => tool_ur_list_agents(state, &args),
        "ur_usage_summary" => tool_ur_usage_summary(state, &args),
        "ur_health_check" => tool_ur_health_check(state, &args),
        other => {
            return rpc_err(id, -32602, format!("unknown tool '{other}'"));
        }
    };

    match result {
        Ok(value) => {
            let text = serde_json::to_string_pretty(&value).unwrap_or_else(|_| value.to_string());
            rpc_ok(
                id,
                json!({
                    "content": [{ "type": "text", "text": text }],
                    "structuredContent": value,
                    "isError": false,
                }),
            )
        }
        Err(msg) => rpc_ok(
            id,
            json!({
                "content": [{ "type": "text", "text": msg }],
                "isError": true,
            }),
        ),
    }
}

fn tool_ur_status(state: &GatewayState) -> Result<Value, String> {
    let status = state.status_snapshot();
    let cfg = state.current_config();
    let usage = state.storage.get_usage_summary(30).ok();
    let health = state.routing.resilience().health_snapshots(&cfg.providers);

    Ok(json!({
        "status": status,
        "configured_providers": cfg.providers.len(),
        "total_providers_catalog": state.providers.len(),
        "active_combos": cfg.combos.iter().filter(|c| c.enabled).count(),
        "active_rules": cfg.rules.iter().filter(|r| r.enabled).count(),
        "total_tokens_30d": usage.as_ref().map(|u| u.total_tokens).unwrap_or(0),
        "total_cost_usd_30d": usage.as_ref().map(|u| u.total_cost_usd).unwrap_or(0.0),
        "circuit_breakers": health,
    }))
}

fn tool_ur_search_providers(state: &GatewayState, args: &Value) -> Result<Value, String> {
    let query = args.get("query").and_then(Value::as_str).unwrap_or("");
    let category = args
        .get("category")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(ProviderCategory::from_str)
        .transpose()
        .map_err(|e| e.to_string())?;
    let free_only = args
        .get("free_only")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(20)
        .clamp(1, 100) as usize;

    let matches = state.providers.search(query, category, None, free_only);
    let total = matches.len();
    let items: Vec<Value> = matches
        .into_iter()
        .take(limit)
        .map(|spec| {
            json!({
                "id": spec.id,
                "name": spec.name,
                "category": spec.category,
                "auth_kind": spec.auth_kind,
                "wire_format": spec.wire_format,
                "base_url": spec.base_url,
                "free_tier": spec.free_tier,
                "default_models": spec.default_models.into_iter().take(8).collect::<Vec<_>>(),
                "description": spec.description,
            })
        })
        .collect();

    Ok(json!({
        "total_catalog": state.providers.len(),
        "total_matches": total,
        "returned": items.len(),
        "providers": items,
    }))
}

fn tool_ur_list_models(state: &GatewayState, args: &Value) -> Result<Value, String> {
    let query = args
        .get("query")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let provider_filter = args
        .get("provider_id")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    let configured_only = args
        .get("configured_only")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(50)
        .clamp(1, 200) as usize;

    let cfg = state.current_config();
    let mut seen = HashSet::new();
    let mut results = Vec::new();

    if configured_only {
        for combo in &cfg.combos {
            if !combo.enabled {
                continue;
            }
            if !query.is_empty() && !combo.name.to_ascii_lowercase().contains(&query) {
                continue;
            }
            if provider_filter.is_some() {
                continue;
            }
            if seen.insert(format!("combo:{}", combo.name)) {
                results.push(json!({
                    "provider_id": "combo",
                    "model_id": combo.name,
                    "strategy": combo.strategy,
                    "configured": true,
                }));
            }
        }
        for acc in &cfg.providers {
            if !acc.enabled {
                continue;
            }
            if let Some(pf) = &provider_filter
                && !acc.provider_id.eq_ignore_ascii_case(pf)
            {
                continue;
            }
            let mut models = acc.models.clone();
            if let Some(spec) = state.resolve_provider_spec(&acc.provider_id, Some(acc)) {
                models.extend(spec.default_models);
            }
            for m in models {
                if !query.is_empty() && !m.to_ascii_lowercase().contains(&query) {
                    continue;
                }
                if seen.insert(format!("{}:{}", acc.provider_id, m)) {
                    results.push(json!({
                        "provider_id": acc.provider_id,
                        "model_id": m,
                        "configured": true,
                    }));
                }
            }
        }
    } else {
        for entry in state.providers.all_models() {
            if let Some(pf) = &provider_filter
                && !entry.provider_id.eq_ignore_ascii_case(pf)
            {
                continue;
            }
            if !query.is_empty()
                && !entry.model_id.to_ascii_lowercase().contains(&query)
                && !entry.provider_id.to_ascii_lowercase().contains(&query)
            {
                continue;
            }
            if seen.insert(format!("{}:{}", entry.provider_id, entry.model_id)) {
                results.push(json!({
                    "provider_id": entry.provider_id,
                    "provider_name": entry.provider_name,
                    "model_id": entry.model_id,
                    "wire_format": entry.wire_format,
                    "free_tier": entry.free_tier,
                }));
            }
        }
    }

    let total = results.len();
    results.truncate(limit);

    Ok(json!({
        "total_matches": total,
        "returned": results.len(),
        "models": results,
    }))
}

fn tool_ur_simulate_route(state: &GatewayState, args: &Value) -> Result<Value, String> {
    let model = args
        .get("model")
        .and_then(Value::as_str)
        .unwrap_or("auto")
        .to_string();
    let prompt = args
        .get("prompt")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let estimated_tokens = args
        .get("token_count")
        .or_else(|| args.get("estimated_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or_else(|| ur_core::estimate_text_tokens(&prompt));

    let input = RouteInput {
        model,
        client_format: WireFormat::OpenAiChat,
        estimated_tokens,
        has_images: args
            .get("has_images")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        has_tools: args
            .get("has_tools")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        has_thinking: args
            .get("thinking")
            .or_else(|| args.get("has_thinking"))
            .and_then(Value::as_bool)
            .unwrap_or(false),
        prompt_preview: prompt,
        profile_name: args
            .get("profile_name")
            .and_then(Value::as_str)
            .map(ToString::to_string),
        headers: HashMap::new(),
        ..RouteInput::default()
    };

    let cfg = state.current_config();
    let decision = state.routing.simulate(&input, &cfg);
    let primary = decision.candidates.first();

    Ok(json!({
        "target_provider": primary.map(|c| c.provider_id.clone()),
        "target_model": primary.map(|c| c.model.clone()),
        "account_id": primary.and_then(|c| c.account_id.clone()),
        "scenario": decision.scenario,
        "matched_rule": decision.matched_rule,
        "combo_name": decision.combo_name,
        "thinking": decision.thinking,
        "estimated_tokens": estimated_tokens,
        "execution_mode": decision.execution_mode,
        "candidates": decision.candidates,
        "trace": decision.trace,
    }))
}

fn tool_ur_search_context_archive(state: &GatewayState, args: &Value) -> Result<Value, String> {
    let query = args
        .get("query")
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim();
    if query.is_empty() {
        return Err("parameter 'query' must not be empty".to_string());
    }
    let limit = args
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(10)
        .clamp(1, 100) as usize;

    let hits = state
        .storage
        .search_context_archive(query, limit)
        .map_err(|e| e.to_string())?;
    Ok(json!({
        "query": query,
        "total": hits.len(),
        "hits": hits,
    }))
}

fn tool_ur_list_agents(state: &GatewayState, args: &Value) -> Result<Value, String> {
    let installed_only = args
        .get("installed_only")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let category = args
        .get("category")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(AgentCategory::from_str)
        .transpose()
        .map_err(|e| e.to_string())?;

    let base_url = state.gateway_base_url();
    let mut agents = detect_installed_agents_for_gateway(&base_url);
    if installed_only {
        agents.retain(|a| a.installed);
    }
    if let Some(cat) = category {
        agents.retain(|a| a.category == cat);
    }

    Ok(json!({
        "total": agents.len(),
        "installed_count": agents.iter().filter(|a| a.installed).count(),
        "configured_count": agents.iter().filter(|a| a.pointed_at_router).count(),
        "agents": agents,
    }))
}

fn tool_ur_usage_summary(state: &GatewayState, args: &Value) -> Result<Value, String> {
    let days = args
        .get("days")
        .and_then(Value::as_u64)
        .unwrap_or(30)
        .clamp(1, 365) as u32;
    let summary = state
        .storage
        .get_usage_summary(days)
        .map_err(|e| e.to_string())?;
    serde_json::to_value(summary).map_err(|e| e.to_string())
}

fn tool_ur_health_check(state: &GatewayState, args: &Value) -> Result<Value, String> {
    let cfg = state.current_config();
    let filter_provider = args
        .get("provider_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let resilience = state.routing.resilience();
    let mut snapshots = resilience.health_snapshots(&cfg.providers);
    let mut lockouts = resilience.active_model_lockouts();

    if let Some(pid) = filter_provider {
        snapshots.retain(|s| s.provider_id.eq_ignore_ascii_case(pid));
        let circuit = resilience.provider_circuit_info(pid);
        return Ok(json!({
            "provider_id": pid,
            "circuit": circuit,
            "accounts": snapshots,
            "active_model_lockouts": lockouts,
        }));
    }

    let mut seen_providers = HashSet::new();
    let mut circuits = Vec::new();
    for acc in &cfg.providers {
        if seen_providers.insert(acc.provider_id.to_ascii_lowercase()) {
            circuits.push(resilience.provider_circuit_info(&acc.provider_id));
        }
    }
    lockouts.truncate(50);

    Ok(json!({
        "circuits": circuits,
        "accounts": snapshots,
        "active_model_lockouts": lockouts,
    }))
}

fn mcp_resource_definitions() -> Value {
    json!([
        {
            "uri": "ur://status",
            "name": "Gateway Status",
            "description": "Live Ultimate Router gateway health, uptime, and telemetry counters",
            "mimeType": "application/json"
        },
        {
            "uri": "ur://config",
            "name": "Active Configuration (Redacted)",
            "description": "Current Ultimate Router configuration with secrets redacted",
            "mimeType": "application/json"
        },
        {
            "uri": "ur://providers",
            "name": "Provider Catalog Summary",
            "description": "Category counts and configured accounts across the 574-provider catalog",
            "mimeType": "application/json"
        },
        {
            "uri": "ur://usage",
            "name": "30-Day Usage Summary",
            "description": "Aggregated request counts, tokens, and estimated USD spend",
            "mimeType": "application/json"
        }
    ])
}

fn handle_mcp_resource_read(state: &GatewayState, id: Value, params: &Value) -> Response {
    let Some(uri) = params.get("uri").and_then(Value::as_str) else {
        return rpc_err(id, -32602, "missing required parameter 'uri'");
    };

    let data = match uri {
        "ur://status" => serde_json::to_value(state.status_snapshot()).unwrap_or_default(),
        "ur://config" => {
            serde_json::to_value(redact_config_secrets(&state.current_config())).unwrap_or_default()
        }
        "ur://providers" => json!({
            "total_catalog": state.providers.len(),
            "categories": state.providers.category_counts(),
            "configured_accounts": state.current_config().providers.len(),
        }),
        "ur://usage" => state
            .storage
            .get_usage_summary(30)
            .ok()
            .and_then(|u| serde_json::to_value(u).ok())
            .unwrap_or_else(|| json!({})),
        other => {
            return rpc_err(id, -32602, format!("unknown resource URI '{other}'"));
        }
    };

    let text = serde_json::to_string_pretty(&data).unwrap_or_else(|_| data.to_string());
    rpc_ok(
        id,
        json!({
            "contents": [{
                "uri": uri,
                "mimeType": "application/json",
                "text": text,
            }]
        }),
    )
}

// ── A2A Protocol (`GET /.well-known/agent.json` & `POST /a2a`) ────────────────

fn build_agent_card(state: &GatewayState, extended: bool) -> Value {
    let base_url = state.gateway_base_url();
    let cfg = state.current_config();
    let status = state.status_snapshot();

    let mut card = json!({
        "name": "Ultimate Router",
        "description": "Unified multi-provider LLM routing gateway supporting 574 AI providers, bidirectional Anthropic/OpenAI/Gemini/Ollama protocol translation, 22 combo strategies, 3-layer resilience, FTS5 context archive, and 42 coding-agent integrations.",
        "url": format!("{base_url}/a2a"),
        "version": status.version,
        "protocolVersion": "0.2.0",
        "provider": {
            "organization": "Ultimate Router",
            "url": base_url,
        },
        "capabilities": {
            "streaming": true,
            "pushNotifications": false,
            "stateTransitionHistory": true,
        },
        "defaultInputModes": ["text", "application/json"],
        "defaultOutputModes": ["text", "application/json"],
        "skills": [
            {
                "id": "multi-provider-routing",
                "name": "Multi-Provider LLM Routing",
                "description": "Route prompts intelligently across 574 configured providers using CCR scenarios, composable rules, and 22 combo load-balancing strategies.",
                "tags": ["routing", "llm", "failover", "combos"],
                "examples": ["Simulate routing for claude-opus-4-6(high)", "Route a long-context prompt"]
            },
            {
                "id": "model-discovery",
                "name": "Provider & Model Catalog Discovery",
                "description": "Search 574 AI providers and 5,540+ models by capability, wire format, or free-tier availability.",
                "tags": ["providers", "models", "catalog"],
                "examples": ["Find free-tier reasoning providers", "List configured Anthropic models"]
            },
            {
                "id": "context-archive",
                "name": "FTS5 Context Archive Search",
                "description": "Search archived multi-provider conversation history with SQLite FTS5 BM25 relevance ranking.",
                "tags": ["memory", "search", "fts5", "archive"],
                "examples": ["Search past sessions for authentication refactor notes"]
            },
            {
                "id": "gateway-telemetry",
                "name": "Gateway Health & Cost Analytics",
                "description": "Inspect live circuit breaker states, latency metrics, token usage, and USD spend across providers.",
                "tags": ["health", "circuit-breaker", "usage", "cost"],
                "examples": ["Check gateway status and circuit breakers"]
            }
        ]
    });

    if extended && let Some(obj) = card.as_object_mut() {
        obj.insert(
            "metadata".to_string(),
            json!({
                "configured_providers": cfg.providers.len(),
                "total_providers_catalog": state.providers.len(),
                "active_combos": cfg.combos.iter().filter(|c| c.enabled).count(),
                "mcp_endpoint": format!("{base_url}/mcp"),
                "management_api": format!("{base_url}/api/v1/status"),
                "a2a_enabled": cfg.server.enable_a2a,
            }),
        );
    }

    card
}

async fn handle_a2a_agent_card(State(state): State<GatewayState>) -> impl IntoResponse {
    Json(build_agent_card(&state, false))
}

async fn handle_a2a_rpc(
    State(state): State<GatewayState>,
    Json(req): Json<JsonRpcRequest>,
) -> Response {
    let id = req.id.unwrap_or(Value::Null);

    match req.method.as_str() {
        "agent/authenticatedExtendedCard" => rpc_ok(id, build_agent_card(&state, true)),
        "tasks/send" | "message/send" => handle_a2a_task_send(&state, id, &req.params),
        "tasks/get" => {
            let Some(task_id) = req.params.get("id").and_then(Value::as_str) else {
                return rpc_err(id, -32602, "missing required parameter 'id'");
            };
            match state.get_a2a_task(task_id) {
                Some(task) => rpc_ok(id, task),
                None => rpc_err(id, -32001, format!("task '{task_id}' not found")),
            }
        }
        other => rpc_err(id, -32601, format!("A2A method not found: '{other}'")),
    }
}

fn handle_a2a_task_send(state: &GatewayState, rpc_id: Value, params: &Value) -> Response {
    let task_id = params
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(ToString::to_string)
        .unwrap_or_else(|| format!("task_{}", Uuid::new_v4().simple()));

    let user_text = extract_a2a_message_text(params);
    let lower = user_text.to_ascii_lowercase();

    // Execute a genuine live gateway skill action based on intent
    let (skill_used, artifact_data) = if lower.contains("archive") || lower.contains("history") {
        let query = user_text
            .replace("search archive", "")
            .replace("archive", "")
            .trim()
            .to_string();
        let data = tool_ur_search_context_archive(
            state,
            &json!({ "query": if query.is_empty() { "*" } else { &query }, "limit": 5 }),
        )
        .unwrap_or_else(|e| json!({ "error": e }));
        ("context-archive", data)
    } else if lower.contains("provider") || lower.contains("catalog") {
        let data = tool_ur_search_providers(state, &json!({ "query": "", "limit": 10 }))
            .unwrap_or_else(|e| json!({ "error": e }));
        ("model-discovery", data)
    } else if lower.contains("status") || lower.contains("health") {
        let data = tool_ur_status(state).unwrap_or_else(|e| json!({ "error": e }));
        ("gateway-telemetry", data)
    } else {
        let model = params
            .pointer("/metadata/model")
            .and_then(Value::as_str)
            .unwrap_or("auto");
        let data = tool_ur_simulate_route(state, &json!({ "model": model, "prompt": user_text }))
            .unwrap_or_else(|e| json!({ "error": e }));
        ("multi-provider-routing", data)
    };

    let summary_text =
        serde_json::to_string_pretty(&artifact_data).unwrap_or_else(|_| artifact_data.to_string());
    let now = Utc::now().to_rfc3339();

    let task = json!({
        "id": task_id,
        "status": {
            "state": "completed",
            "timestamp": now,
            "message": {
                "role": "agent",
                "parts": [{ "type": "text", "text": summary_text }]
            }
        },
        "artifacts": [{
            "name": skill_used,
            "parts": [
                { "type": "data", "data": artifact_data }
            ]
        }]
    });

    state.store_a2a_task(task_id, task.clone());
    rpc_ok(rpc_id, task)
}

fn extract_a2a_message_text(params: &Value) -> String {
    let mut parts_text = Vec::new();
    if let Some(parts) = params.pointer("/message/parts").and_then(Value::as_array) {
        for part in parts {
            if let Some(t) = part.get("text").and_then(Value::as_str)
                && !t.trim().is_empty()
            {
                parts_text.push(t.trim().to_string());
            }
        }
    }
    if parts_text.is_empty()
        && let Some(t) = params.get("text").and_then(Value::as_str)
    {
        parts_text.push(t.trim().to_string());
    }
    parts_text.join("\n")
}
