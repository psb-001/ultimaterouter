//! Full JSON-RPC 2.0 **stdio MCP server** (`ur mcp`) for **Ultimate Router**.
//!
//! Reads newline-delimited JSON-RPC 2.0 messages from stdin, forwards to a live
//! Ultimate Router daemon when reachable (falling back seamlessly to an embedded
//! local [`GatewayState`]), and writes JSON-RPC 2.0 responses cleanly to stdout.
//!
//! Supports:
//! - `initialize`, `notifications/initialized`, `ping`
//! - `tools/list`, `tools/call` across all 8 Ultimate Router MCP tools:
//!   `ur_status`, `ur_search_providers`, `ur_list_models`, `ur_simulate_route`,
//!   `ur_search_context_archive`, `ur_list_agents`, `ur_usage_summary`, `ur_health_check`
//! - `resources/list`, `resources/read`

use std::collections::{HashMap, HashSet};
use std::str::FromStr;
use std::time::Duration;

use anyhow::{Context, Result};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use ur_agents::{AgentCategory, detect_installed_agents_for_gateway};
use ur_core::{ProviderCategory, WireFormat, db_path};
use ur_gateway::GatewayState;
use ur_routing::RouteInput;
use ur_storage::redact_config_secrets;

use crate::daemon::{detect_live_gateway_url, local_http_client};

/// Supported MCP protocol version matching `ur-gateway`'s Streamable HTTP MCP server.
pub const MCP_PROTOCOL_VERSION: &str = "2024-11-05";

/// All 8 canonical MCP tool names exposed by Ultimate Router.
pub const MCP_TOOL_NAMES: &[&str] = &[
    "ur_status",
    "ur_search_providers",
    "ur_list_models",
    "ur_simulate_route",
    "ur_search_context_archive",
    "ur_list_agents",
    "ur_usage_summary",
    "ur_health_check",
];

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

/// Entry point for `ur mcp`: opens local `GatewayState`, detects any live daemon,
/// and serves JSON-RPC 2.0 over stdin/stdout until EOF.
pub async fn run_mcp_stdio() -> Result<()> {
    let db = db_path();
    let state = GatewayState::open(&db)
        .with_context(|| format!("failed to open gateway state at '{}'", db.display()))?;
    let live_daemon_url = detect_live_gateway_url().await;

    let stdin = BufReader::new(tokio::io::stdin());
    let stdout = tokio::io::stdout();
    serve_mcp_io(state, live_daemon_url, stdin, stdout).await
}

/// Serve newline-delimited JSON-RPC 2.0 MCP traffic over arbitrary async `reader` and `writer`.
pub async fn serve_mcp_io<R, W>(
    state: GatewayState,
    live_daemon_url: Option<String>,
    mut reader: R,
    mut writer: W,
) -> Result<()>
where
    R: AsyncBufRead + Unpin,
    W: AsyncWrite + Unpin,
{
    let http_client = local_http_client(Duration::from_secs(5));
    let mut line = String::new();

    loop {
        line.clear();
        let bytes_read = reader
            .read_line(&mut line)
            .await
            .context("failed to read JSON-RPC line from stdin")?;
        if bytes_read == 0 {
            break; // EOF
        }

        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }

        if let Some(response) =
            dispatch_jsonrpc_line(&state, live_daemon_url.as_deref(), &http_client, trimmed).await
        {
            let serialized = serde_json::to_string(&response)
                .context("failed to serialize JSON-RPC response")?;
            writer
                .write_all(serialized.as_bytes())
                .await
                .context("failed to write JSON-RPC response to stdout")?;
            writer
                .write_all(b"\n")
                .await
                .context("failed to write newline to stdout")?;
            writer.flush().await.context("failed to flush MCP stdout")?;
        }
    }

    Ok(())
}

/// Dispatch a single JSON-RPC 2.0 message line, returning `None` for notifications.
pub async fn dispatch_jsonrpc_line(
    state: &GatewayState,
    live_daemon_url: Option<&str>,
    http_client: &reqwest::Client,
    raw_line: &str,
) -> Option<Value> {
    let raw_value: Value = match serde_json::from_str(raw_line) {
        Ok(v) => v,
        Err(err) => {
            return Some(rpc_err(Value::Null, -32700, format!("Parse error: {err}")));
        }
    };

    let req: JsonRpcRequest = match serde_json::from_value(raw_value.clone()) {
        Ok(r) => r,
        Err(err) => {
            let id = raw_value.get("id").cloned().unwrap_or(Value::Null);
            return Some(rpc_err(id, -32600, format!("Invalid Request: {err}")));
        }
    };

    // JSON-RPC 2.0 notifications (e.g. `notifications/initialized`) produce no stdout output
    if req.method == "notifications/initialized"
        || (req.method.starts_with("notifications/") && req.id.is_none())
    {
        return None;
    }

    // When a live daemon is reachable, forward dynamic telemetry/tool/resource requests to
    // `POST <daemon>/mcp` so live circuit-breaker and in-flight stats stay accurate.
    if let Some(base_url) = live_daemon_url
        && matches!(
            req.method.as_str(),
            "tools/call" | "resources/read" | "tools/list" | "resources/list"
        )
        && let Some(forwarded) = try_forward_to_daemon(http_client, base_url, &raw_value).await
    {
        return Some(forwarded);
    }

    let id = req.id.unwrap_or(Value::Null);

    let resp = match req.method.as_str() {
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
        "tools/call" => handle_tool_call(state, id, &req.params),
        "resources/list" => rpc_ok(id, json!({ "resources": mcp_resource_definitions() })),
        "resources/read" => handle_resource_read(state, id, &req.params),
        other => rpc_err(id, -32601, format!("Method not found: '{other}'")),
    };

    Some(resp)
}

async fn try_forward_to_daemon(
    client: &reqwest::Client,
    base_url: &str,
    payload: &Value,
) -> Option<Value> {
    let url = format!("{}/mcp", base_url.trim_end_matches('/'));
    let resp = client.post(&url).json(payload).send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let body = resp.json::<Value>().await.ok()?;
    // Verify well-formed JSON-RPC 2.0 reply
    if body.get("jsonrpc").and_then(Value::as_str) == Some("2.0")
        && (body.get("result").is_some() || body.get("error").is_some())
    {
        Some(body)
    } else {
        None
    }
}

fn rpc_ok(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
}

fn rpc_err(id: Value, code: i64, message: impl Into<String>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {
            "code": code,
            "message": message.into(),
        },
    })
}

/// JSON Schema definitions for all 8 Ultimate Router MCP tools.
pub fn mcp_tool_definitions() -> Value {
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

/// Resource descriptors returned by `resources/list`.
pub fn mcp_resource_definitions() -> Value {
    json!([
        {
            "uri": "ur://status",
            "name": "Gateway Status",
            "description": "Ultimate Router gateway health, uptime, and telemetry counters",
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

fn handle_tool_call(state: &GatewayState, id: Value, params: &Value) -> Value {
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
        other => return rpc_err(id, -32602, format!("unknown tool '{other}'")),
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

fn handle_resource_read(state: &GatewayState, id: Value, params: &Value) -> Value {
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
        other => return rpc_err(id, -32602, format!("unknown resource URI '{other}'")),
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
            if !combo.enabled || provider_filter.is_some() {
                continue;
            }
            if !query.is_empty() && !combo.name.to_ascii_lowercase().contains(&query) {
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

#[cfg(test)]
mod tests {
    use ur_core::UltimateConfig;

    use super::*;

    #[tokio::test]
    async fn stdio_mcp_handles_full_session_lifecycle() {
        let state = GatewayState::in_memory(UltimateConfig::default()).expect("in-memory state");
        let input = [
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"test","version":"1.0"}}}"#,
            r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"ping"}"#,
            r#"{"jsonrpc":"2.0","id":3,"method":"tools/list"}"#,
            r#"{"jsonrpc":"2.0","id":4,"method":"tools/call","params":{"name":"ur_search_providers","arguments":{"query":"anthropic","limit":5}}}"#,
            r#"{"jsonrpc":"2.0","id":5,"method":"resources/list"}"#,
            r#"{"jsonrpc":"2.0","id":6,"method":"resources/read","params":{"uri":"ur://providers"}}"#,
        ]
        .join("\n")
            + "\n";

        let mut output = Vec::new();
        serve_mcp_io(state, None, input.as_bytes(), &mut output)
            .await
            .expect("serve_mcp_io");

        let out_str = String::from_utf8(output).expect("valid utf8");
        let lines: Vec<Value> = out_str
            .lines()
            .map(|l| serde_json::from_str(l).expect("valid json line"))
            .collect();

        // 7 input lines, 1 notification -> 6 JSON-RPC response lines
        assert_eq!(lines.len(), 6);
        assert_eq!(lines[0]["id"], 1);
        assert_eq!(lines[0]["result"]["protocolVersion"], MCP_PROTOCOL_VERSION);
        assert_eq!(lines[0]["result"]["serverInfo"]["name"], "ultimate-router");

        assert_eq!(lines[1]["id"], 2);
        assert_eq!(lines[1]["result"], json!({}));

        assert_eq!(lines[2]["id"], 3);
        let tools = lines[2]["result"]["tools"].as_array().expect("tools array");
        assert_eq!(tools.len(), 8);
        for name in MCP_TOOL_NAMES {
            assert!(
                tools.iter().any(|t| t["name"] == *name),
                "missing MCP tool {name}"
            );
        }

        assert_eq!(lines[3]["id"], 4);
        assert_eq!(lines[3]["result"]["isError"], false);
        assert!(
            lines[3]["result"]["structuredContent"]["total_matches"]
                .as_u64()
                .unwrap_or(0)
                >= 1
        );

        assert_eq!(lines[4]["id"], 5);
        assert_eq!(
            lines[4]["result"]["resources"]
                .as_array()
                .expect("resources")
                .len(),
            4
        );

        assert_eq!(lines[5]["id"], 6);
        assert!(
            lines[5]["result"]["contents"][0]["text"]
                .as_str()
                .unwrap()
                .contains("total_catalog")
        );
    }
}
