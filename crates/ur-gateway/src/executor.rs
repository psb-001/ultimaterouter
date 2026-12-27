//! Real upstream streaming & non-streaming execution engine.
//!
//! Orchestrates the full Ultimate Router inference pipeline:
//! 1. Inbound wire-format parsing (`parse_inbound`)
//! 2. `<CCR-SUBAGENT-MODEL>` / `<UR-SUBAGENT-MODEL>` extraction & tag stripping
//! 3. Routing via `RoutingEngine::route_async` (Single / Fusion / Pipeline modes)
//! 4. Rule `RewriteOp` application & API key policy checks
//! 5. Fail-open Token Saver compression (`compress_request`)
//! 6. Optional reversible PII redaction (`PiiVault`)
//! 7. Per-candidate compatibility bridges (`apply_bridges`), automatic OAuth refresh,
//!    outbound emission (`emit_outbound`), and upstream HTTP dispatch (`resolve_upstream_request`)
//! 8. Stateful SSE/NDJSON translation (`SseStreamTranslator`) with empty-stream failover
//!    and CCR `sse-terminal` error frames, or non-streaming response translation with
//!    CCR response-model rewriting
//! 9. Atomic telemetry persistence (`RequestLogEntry`), FTS5 Context Archive ingestion,
//!    circuit-breaker state-transition broadcasting, and live SSE event dispatch.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Body;
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use chrono::Utc;
use futures::{StreamExt, future::join_all};
use serde_json::Value;
use tokio::sync::mpsc;
use tokio_stream::wrappers::ReceiverStream;
use ur_core::{
    ApiKeyPolicy, CanonicalMessage, CanonicalRequest, CanonicalResponse, CanonicalRole,
    CanonicalStreamEvent, CircuitState, ContentPart, LiveEvent, ProviderAccountConfig,
    RequestLogEntry, RouteAttempt, RouteTrace, TokenUsage, UltimateConfig, UrError, UrResult,
    WireFormat, estimate_cost_usd,
};
use ur_providers::{
    ProviderSpec, apply_token_to_account, is_token_expiring_soon, refresh_oauth_token,
    resolve_upstream_request,
};
use ur_routing::{
    ExecutionMode, ResolvedCandidate, RouteDecision, RouteInput, apply_rewrite_ops,
    parse_retry_after_header,
};
use ur_translators::{
    BridgeOptions, PiiVault, SseStreamTranslator, apply_bridges, compress_request,
    emit_client_response, emit_outbound, emit_terminal_error_bytes, extract_subagent_model,
    parse_inbound, parse_upstream_response,
};

use crate::state::{GatewayState, InflightRequestGuard};

/// Margin in seconds before OAuth expiry when proactive token refresh is triggered.
const OAUTH_REFRESH_MARGIN_SECS: i64 = 120;

/// Maximum preview character length stored in `request_logs` previews.
const MAX_PREVIEW_CHARS: usize = 512;

/// Input descriptor for executing a single inbound inference request.
#[derive(Debug, Clone)]
pub struct InferenceRequest {
    pub ingress_format: WireFormat,
    pub method: String,
    pub path: String,
    pub body: Value,
    pub model_hint: Option<String>,
    pub stream_override: Option<bool>,
    pub headers: HashMap<String, String>,
    pub api_key_policy: Option<ApiKeyPolicy>,
}

/// Result of a non-streaming upstream candidate invocation.
struct NonStreamingOutcome {
    mel_model: Option<String>,
    response: CanonicalResponse,
    egress_format: WireFormat,
    resolved_account_id: Option<String>,
    latency_ms: u64,
    cost_usd: f64,
}

/// Execute an inbound inference request end-to-end and return an Axum HTTP/SSE [`Response`].
pub async fn execute_inference(state: GatewayState, req: InferenceRequest) -> UrResult<Response> {
    let request_start = Instant::now();
    let inflight_guard = state.begin_request();
    let config = state.current_config();

    // 1. Parse inbound payload into CanonicalRequest
    let mut canonical = parse_inbound(req.ingress_format, &req.body, req.model_hint.as_deref())?;
    if let Some(stream_flag) = req.stream_override {
        canonical.stream = stream_flag;
    }

    let requested_model = canonical.model.clone();
    // Resolve on every request, including requests from already-running clients.
    let scoped = req
        .path
        .strip_prefix("/agent/")
        .and_then(|path| path.split_once('/'))
        .map(|(agent, _)| agent);
    if let Some(agent) = scoped.or_else(|| requested_model.strip_prefix("ur-live-")) {
        if agent.is_empty()
            || !agent
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Err(UrError::validation("Invalid live agent route"));
        }
        // Clients may cache their scoped URL after returning to model selection.
        let use_client_model = scoped.is_some()
            && requested_model.contains('/')
            && state
                .storage
                .kv_get(&format!("desktop.live-route.{agent}"))?
                .as_deref()
                == Some("off");
        if !use_client_model {
            canonical.model = state
                .storage
                .kv_get(&format!("desktop.agent-target.{agent}"))?
                .filter(|target| target.contains('/'))
                .ok_or_else(|| {
                    UrError::validation("Save this agent's setup before using its live route")
                })?;
        }
    }

    // 2. Extract and strip <CCR-SUBAGENT-MODEL> / <UR-SUBAGENT-MODEL> tags BEFORE routing
    let extracted_subagent = if config.scenarios.subagent_tag_enabled {
        extract_subagent_model(&mut canonical)
    } else {
        None
    };

    // Build RouteInput from canonical request (re-attaching stripped subagent tag for routing)
    let mut req_headers = req.headers.clone();
    let mut route_input =
        RouteInput::from_canonical_request(&canonical, req.ingress_format, req_headers.clone());
    if extracted_subagent.is_some() {
        route_input.subagent_model_tag = extracted_subagent;
    }

    let request_preview = build_request_preview(&canonical);
    let archive_session_id = route_input.session_id.clone();
    let user_prompt_for_archive = last_user_prompt(&canonical);

    // 3. Route decision
    let mut decision = state.routing.route_async(&route_input, &config).await;
    let request_id = decision.trace.request_id.clone();

    state.emit_event(LiveEvent::RequestStarted {
        request_id: request_id.clone(),
        model: requested_model.clone(),
        ingress_format: req.ingress_format,
        timestamp: Utc::now(),
    });
    state.emit_event(LiveEvent::RouteDecision {
        trace: Box::new(decision.trace.clone()),
    });

    // Apply declarative rule rewrites
    if !decision.rewrites.is_empty() {
        apply_rewrite_ops(&mut canonical, &mut req_headers, &decision.rewrites);
    }
    if let Some(dir) = &decision.thinking {
        canonical.thinking = Some(dir.to_thinking_config());
    }

    // 4. Enforce API key policy against requested/resolved model & provider
    if let Some(policy) = &req.api_key_policy {
        // Validate all destinations before any upstream call, but debit RPM only once.
        let authorize = |candidate: &ResolvedCandidate| {
            state.check_destination(policy, &candidate.model, Some(&candidate.provider_id))
        };
        match &decision.execution_mode {
            ExecutionMode::Single => decision.candidates.iter().try_for_each(authorize)?,
            ExecutionMode::Fusion { panel, judge } => {
                panel.iter().try_for_each(authorize)?;
                authorize(judge)?;
            }
            ExecutionMode::Pipeline { stages } => stages.iter().try_for_each(authorize)?,
        }
        state.check_request_limits(policy)?;
    }

    // 5. Fail-open Token Saver compression
    let compression = compress_request(&mut canonical, config.resilience.token_saver_mode);
    decision.trace.token_saver_applied = compression.modified;
    decision.trace.tokens_saved = compression.tokens_saved;

    // 6. Optional opt-in reversible PII redaction
    let pii_vault = if config.resilience.pii_redaction_enabled {
        let vault = Arc::new(PiiVault::new());
        let _stats = vault.redact_request(&mut canonical);
        Some(vault)
    } else {
        None
    };

    let ctx = ExecutionContext {
        state: state.clone(),
        config,
        ingress_format: req.ingress_format,
        method: req.method,
        path: req.path,
        requested_model,
        request_headers: req_headers,
        api_key_id: req.api_key_policy.as_ref().map(|p| p.id.clone()),
        decision: decision.clone(),
        pii_vault,
        request_preview,
        archive_session_id,
        user_prompt_for_archive,
        request_start,
    };

    // 7. Dispatch based on ExecutionMode (Single / Fusion / Pipeline)
    match decision.execution_mode.clone() {
        ExecutionMode::Single => {
            execute_single_mode(ctx, canonical, decision.candidates, inflight_guard).await
        }
        ExecutionMode::Fusion { panel, judge } => {
            execute_fusion_mode(ctx, canonical, panel, judge, inflight_guard).await
        }
        ExecutionMode::Pipeline { stages } => {
            execute_pipeline_mode(ctx, canonical, stages, inflight_guard).await
        }
    }
}

/// Shared execution metadata carried through Single, Fusion, and Pipeline handlers.
#[derive(Clone)]
struct ExecutionContext {
    state: GatewayState,
    config: UltimateConfig,
    ingress_format: WireFormat,
    method: String,
    path: String,
    requested_model: String,
    request_headers: HashMap<String, String>,
    api_key_id: Option<String>,
    decision: RouteDecision,
    pii_vault: Option<Arc<PiiVault>>,
    request_preview: Option<String>,
    archive_session_id: Option<String>,
    user_prompt_for_archive: Option<String>,
    request_start: Instant,
}

// ── Mode 1: Single (Ordered Failover) ─────────────────────────────────────────

async fn execute_single_mode(
    ctx: ExecutionContext,
    canonical: CanonicalRequest,
    candidates: Vec<ResolvedCandidate>,
    inflight_guard: InflightRequestGuard,
) -> UrResult<Response> {
    if candidates.is_empty() {
        let err = UrError::routing(format!(
            "no healthy upstream provider candidate available for model '{}'",
            ctx.requested_model
        ));
        record_failed_request(&ctx, &[], None, WireFormat::OpenAiChat, &err);
        return Err(err);
    }

    let mut attempts: Vec<RouteAttempt> = Vec::new();
    let mut last_error: Option<UrError> = None;
    let mut last_candidate: Option<ResolvedCandidate> = None;
    let mut last_egress_format = WireFormat::OpenAiChat;

    let total_candidates = candidates.len();
    for (idx, candidate) in candidates.into_iter().enumerate() {
        let has_more = idx + 1 < total_candidates;
        last_candidate = Some(candidate.clone());

        if canonical.stream {
            match try_candidate_streaming(
                &ctx,
                &canonical,
                &candidate,
                &mut attempts,
                has_more,
                &mut last_egress_format,
            )
            .await
            {
                Ok(StreamStartResult::Committed(stream_ctx)) => {
                    return Ok(build_streaming_response(
                        ctx,
                        candidate,
                        stream_ctx,
                        attempts,
                        inflight_guard,
                    ));
                }
                Ok(StreamStartResult::RetryableFailure(err)) => {
                    last_error = Some(err);
                    if has_more {
                        continue;
                    }
                    break;
                }
                Err(err) => {
                    let retryable = err.is_retryable();
                    last_error = Some(err);
                    if retryable && has_more {
                        continue;
                    }
                    break;
                }
            }
        } else {
            match execute_candidate_non_streaming(&ctx, &canonical, &candidate, &mut attempts).await
            {
                Ok(mut outcome) => {
                    cache_response_thinking_signatures(&ctx.state, &outcome.response);
                    if let Some(vault) = &ctx.pii_vault {
                        vault.detokenize_response(&mut outcome.response);
                    }

                    let client_json = emit_client_response(
                        ctx.ingress_format,
                        &outcome.response,
                        Some(&ctx.requested_model),
                    )?;

                    let resp_text = outcome.response.text();
                    let resp_preview = truncate_preview(&resp_text);

                    record_completed_request(
                        &ctx,
                        &candidate,
                        outcome.resolved_account_id.clone(),
                        outcome.egress_format,
                        200,
                        ctx.request_start.elapsed().as_millis() as u64,
                        None,
                        false,
                        outcome.response.usage,
                        outcome.cost_usd,
                        None,
                        attempts,
                        resp_preview.as_deref(),
                        Some(resp_text.as_str()),
                    );

                    drop(inflight_guard);
                    let mut response =
                        build_json_inference_response(&ctx, &candidate, &client_json);
                    if let Some(model) = outcome
                        .mel_model
                        .and_then(|m| HeaderValue::from_str(&m).ok())
                    {
                        response.headers_mut().insert("x-ur-mel-model", model);
                    }
                    return Ok(response);
                }
                Err((err, egress_fmt)) => {
                    last_egress_format = egress_fmt;
                    let retryable = err.is_retryable();
                    last_error = Some(err);
                    if retryable && has_more {
                        continue;
                    }
                    break;
                }
            }
        }
    }

    let final_err = last_error.unwrap_or_else(|| {
        UrError::routing(format!(
            "all upstream candidates failed for model '{}'",
            ctx.requested_model
        ))
    });
    record_failed_request(
        &ctx,
        &attempts,
        last_candidate.as_ref(),
        last_egress_format,
        &final_err,
    );
    drop(inflight_guard);
    Err(final_err)
}

// ── Mode 2: Fusion (Parallel Panel -> Judge Synthesis) ────────────────────────

async fn execute_fusion_mode(
    ctx: ExecutionContext,
    canonical: CanonicalRequest,
    panel: Vec<ResolvedCandidate>,
    judge: ResolvedCandidate,
    inflight_guard: InflightRequestGuard,
) -> UrResult<Response> {
    if panel.is_empty() {
        return execute_single_mode(ctx, canonical, vec![judge], inflight_guard).await;
    }

    let mut panel_req = canonical.clone();
    panel_req.stream = false;

    let futures_vec: Vec<_> = panel
        .iter()
        .cloned()
        .map(|cand| {
            let ctx_clone = ctx.clone();
            let req_clone = panel_req.clone();
            async move {
                let mut local_attempts = Vec::new();
                let res = execute_candidate_non_streaming(
                    &ctx_clone,
                    &req_clone,
                    &cand,
                    &mut local_attempts,
                )
                .await;
                (cand, local_attempts, res)
            }
        })
        .collect();

    let panel_results = join_all(futures_vec).await;

    let mut all_attempts = Vec::new();
    let mut panel_responses: Vec<(ResolvedCandidate, NonStreamingOutcome)> = Vec::new();
    let mut last_error: Option<UrError> = None;

    for (cand, mut local_attempts, res) in panel_results {
        all_attempts.append(&mut local_attempts);
        match res {
            Ok(outcome) => panel_responses.push((cand, outcome)),
            Err((err, _)) => last_error = Some(err),
        }
    }

    if panel_responses.is_empty() {
        let final_err = last_error
            .unwrap_or_else(|| UrError::routing("all fusion panel models failed to respond"));
        record_failed_request(
            &ctx,
            &all_attempts,
            Some(&judge),
            WireFormat::OpenAiChat,
            &final_err,
        );
        drop(inflight_guard);
        return Err(final_err);
    }

    // Build structured synthesis prompt for the Judge model
    let original_user_prompt = last_user_prompt(&canonical).unwrap_or_default();
    let mut synthesis_prompt = String::new();
    synthesis_prompt.push_str("Original user request:\n");
    synthesis_prompt.push_str(&original_user_prompt);
    synthesis_prompt.push_str("\n\nBelow are anonymized candidate responses from independent models. Synthesize the single most accurate, thorough, and clear final answer for the user without referring to the candidate labels.\n");

    for (i, (_, outcome)) in panel_responses.iter().enumerate() {
        let label = char::from(b'A' + (i as u8 % 26));
        synthesis_prompt.push_str(&format!("\n--- Candidate Response {label} ---\n"));
        synthesis_prompt.push_str(&outcome.response.text());
        synthesis_prompt.push('\n');
    }

    let mut judge_req = CanonicalRequest {
        model: judge.model.clone(),
        system: Some(
            "You are an expert synthesis judge. Combine the strongest insights, factual accuracy, and clarity from the candidate responses into one cohesive final answer."
                .to_string(),
        ),
        messages: vec![CanonicalMessage::user(synthesis_prompt)],
        max_tokens: canonical.max_tokens,
        temperature: canonical.temperature,
        stream: canonical.stream,
        thinking: judge.thinking.as_ref().map(|d| d.to_thinking_config()),
        ..Default::default()
    };
    if judge_req.thinking.is_none() {
        judge_req.thinking = canonical.thinking.clone();
    }

    // Execute the judge (streaming or non-streaming), falling back to best panelist if judge fails
    if judge_req.stream {
        let mut last_egress = WireFormat::OpenAiChat;
        match try_candidate_streaming(
            &ctx,
            &judge_req,
            &judge,
            &mut all_attempts,
            false,
            &mut last_egress,
        )
        .await
        {
            Ok(StreamStartResult::Committed(stream_ctx)) => Ok(build_streaming_response(
                ctx,
                judge,
                stream_ctx,
                all_attempts,
                inflight_guard,
            )),
            Ok(StreamStartResult::RetryableFailure(_)) | Err(_) => {
                // Fall back to emitting the best panelist response as SSE
                let (fallback_cand, mut fallback_outcome) = panel_responses.remove(0);
                if let Some(vault) = &ctx.pii_vault {
                    vault.detokenize_response(&mut fallback_outcome.response);
                }
                Ok(emit_synthetic_stream_from_canonical(
                    ctx,
                    fallback_cand,
                    fallback_outcome,
                    all_attempts,
                    inflight_guard,
                ))
            }
        }
    } else {
        match execute_candidate_non_streaming(&ctx, &judge_req, &judge, &mut all_attempts).await {
            Ok(mut outcome) => {
                cache_response_thinking_signatures(&ctx.state, &outcome.response);
                if let Some(vault) = &ctx.pii_vault {
                    vault.detokenize_response(&mut outcome.response);
                }
                let client_json = emit_client_response(
                    ctx.ingress_format,
                    &outcome.response,
                    Some(&ctx.requested_model),
                )?;
                let resp_text = outcome.response.text();
                let resp_preview = truncate_preview(&resp_text);
                let total_cost =
                    outcome.cost_usd + panel_responses.iter().map(|(_, o)| o.cost_usd).sum::<f64>();
                record_completed_request(
                    &ctx,
                    &judge,
                    outcome.resolved_account_id.clone(),
                    outcome.egress_format,
                    200,
                    ctx.request_start.elapsed().as_millis() as u64,
                    None,
                    false,
                    outcome.response.usage,
                    total_cost,
                    None,
                    all_attempts,
                    resp_preview.as_deref(),
                    Some(resp_text.as_str()),
                );
                drop(inflight_guard);
                Ok(build_json_inference_response(&ctx, &judge, &client_json))
            }
            Err(_) => {
                // Graceful fallback to first successful panelist
                let (fallback_cand, mut fallback_outcome) = panel_responses.remove(0);
                if let Some(vault) = &ctx.pii_vault {
                    vault.detokenize_response(&mut fallback_outcome.response);
                }
                let client_json = emit_client_response(
                    ctx.ingress_format,
                    &fallback_outcome.response,
                    Some(&ctx.requested_model),
                )?;
                let resp_text = fallback_outcome.response.text();
                let resp_preview = truncate_preview(&resp_text);
                record_completed_request(
                    &ctx,
                    &fallback_cand,
                    fallback_outcome.resolved_account_id.clone(),
                    fallback_outcome.egress_format,
                    200,
                    ctx.request_start.elapsed().as_millis() as u64,
                    None,
                    false,
                    fallback_outcome.response.usage,
                    fallback_outcome.cost_usd,
                    None,
                    all_attempts,
                    resp_preview.as_deref(),
                    Some(resp_text.as_str()),
                );
                drop(inflight_guard);
                Ok(build_json_inference_response(
                    &ctx,
                    &fallback_cand,
                    &client_json,
                ))
            }
        }
    }
}

// ── Mode 3: Pipeline (Sequential Stage Chaining) ──────────────────────────────

async fn execute_pipeline_mode(
    ctx: ExecutionContext,
    mut canonical: CanonicalRequest,
    stages: Vec<ResolvedCandidate>,
    inflight_guard: InflightRequestGuard,
) -> UrResult<Response> {
    if stages.is_empty() {
        let err = UrError::routing("pipeline combo resolved with zero stages");
        record_failed_request(&ctx, &[], None, WireFormat::OpenAiChat, &err);
        drop(inflight_guard);
        return Err(err);
    }

    if stages.len() == 1 {
        return execute_single_mode(ctx, canonical, stages, inflight_guard).await;
    }

    let final_stream = canonical.stream;
    let mut attempts = Vec::new();
    let mut accumulated_cost = 0.0f64;

    // Execute intermediate stages 0..stages.len()-1 sequentially
    let stage_count = stages.len();
    for (i, stage) in stages.iter().take(stage_count - 1).enumerate() {
        let mut stage_req = canonical.clone();
        stage_req.stream = false;
        match execute_candidate_non_streaming(&ctx, &stage_req, stage, &mut attempts).await {
            Ok(outcome) => {
                accumulated_cost += outcome.cost_usd;
                let stage_text = outcome.response.text();
                canonical
                    .messages
                    .push(CanonicalMessage::assistant(stage_text));
                canonical.messages.push(CanonicalMessage::user(format!(
                    "Pipeline stage {} of {} complete. Review, refine, and produce the improved response for the original task.",
                    i + 1,
                    stage_count
                )));
            }
            Err((err, egress_fmt)) => {
                record_failed_request(&ctx, &attempts, Some(stage), egress_fmt, &err);
                drop(inflight_guard);
                return Err(err);
            }
        }
    }

    // Final stage honors client stream flag
    let final_stage = stages.into_iter().last().expect("stages is non-empty");
    canonical.stream = final_stream;

    if final_stream {
        let mut last_egress = WireFormat::OpenAiChat;
        match try_candidate_streaming(
            &ctx,
            &canonical,
            &final_stage,
            &mut attempts,
            false,
            &mut last_egress,
        )
        .await
        {
            Ok(StreamStartResult::Committed(stream_ctx)) => Ok(build_streaming_response(
                ctx,
                final_stage,
                stream_ctx,
                attempts,
                inflight_guard,
            )),
            Ok(StreamStartResult::RetryableFailure(err)) | Err(err) => {
                record_failed_request(&ctx, &attempts, Some(&final_stage), last_egress, &err);
                drop(inflight_guard);
                Err(err)
            }
        }
    } else {
        match execute_candidate_non_streaming(&ctx, &canonical, &final_stage, &mut attempts).await {
            Ok(mut outcome) => {
                cache_response_thinking_signatures(&ctx.state, &outcome.response);
                if let Some(vault) = &ctx.pii_vault {
                    vault.detokenize_response(&mut outcome.response);
                }
                let client_json = emit_client_response(
                    ctx.ingress_format,
                    &outcome.response,
                    Some(&ctx.requested_model),
                )?;
                let resp_text = outcome.response.text();
                let resp_preview = truncate_preview(&resp_text);
                record_completed_request(
                    &ctx,
                    &final_stage,
                    outcome.resolved_account_id.clone(),
                    outcome.egress_format,
                    200,
                    ctx.request_start.elapsed().as_millis() as u64,
                    None,
                    false,
                    outcome.response.usage,
                    accumulated_cost + outcome.cost_usd,
                    None,
                    attempts,
                    resp_preview.as_deref(),
                    Some(resp_text.as_str()),
                );
                drop(inflight_guard);
                Ok(build_json_inference_response(
                    &ctx,
                    &final_stage,
                    &client_json,
                ))
            }
            Err((err, egress_fmt)) => {
                record_failed_request(&ctx, &attempts, Some(&final_stage), egress_fmt, &err);
                drop(inflight_guard);
                Err(err)
            }
        }
    }
}

// ── Per-Candidate Non-Streaming Execution ─────────────────────────────────────

async fn execute_candidate_non_streaming(
    ctx: &ExecutionContext,
    base_canonical: &CanonicalRequest,
    candidate: &ResolvedCandidate,
    attempts: &mut Vec<RouteAttempt>,
) -> Result<NonStreamingOutcome, (UrError, WireFormat)> {
    let attempt_start = Instant::now();
    let (spec, mut account) = resolve_candidate_account(&ctx.state, &ctx.config, candidate)
        .map_err(|e| (e, WireFormat::OpenAiChat))?;
    let account_id_str = account.id.clone();
    let resolved_account_id = (!account_id_str.is_empty()).then_some(account_id_str.clone());

    // Automatic OAuth token refresh check before calling upstream
    maybe_refresh_oauth(&ctx.state, &spec, &mut account).await;

    let egress_format = account.wire_format_override.unwrap_or(spec.wire_format);
    let mut attempt_req = base_canonical.clone();
    attempt_req.model = candidate.model.clone();
    attempt_req.stream = false;
    apply_account_effort(&ctx.state, &account.id, &mut attempt_req);
    if let Some(dir) = &candidate.thinking {
        attempt_req.thinking = Some(dir.to_thinking_config());
    }

    apply_target_bridges(&ctx.state, &ctx.config, &mut attempt_req, egress_format);

    let outbound_body =
        emit_outbound(egress_format, &attempt_req, &spec.id).map_err(|e| (e, egress_format))?;
    let outbound_body = if spec.id == "mel" {
        crate::mel::request(
            outbound_body,
            &ctx.state.storage,
            &ctx.decision.trace.request_id,
            attempt_req
                .thinking
                .as_ref()
                .and_then(|t| t.effort.as_deref()),
        )
        .map_err(|e| (e, egress_format))?
    } else {
        outbound_body
    };
    let resolved_http = resolve_upstream_request(
        &spec,
        &account,
        &candidate.model,
        egress_format == WireFormat::Codex,
    )
    .map_err(|e| (e, egress_format))?;

    let prev_circuit: CircuitState = ctx
        .state
        .routing
        .resilience()
        .provider_circuit_state(&candidate.provider_id)
        .into();

    ctx.state
        .routing
        .resilience()
        .record_inflight_start(&account_id_str);

    let send_res = dispatch_upstream_post(
        &ctx.state.http_client,
        &resolved_http.url,
        &resolved_http.headers,
        &ctx.request_headers,
        &outbound_body,
        ctx.config.server.api_timeout_ms,
    )
    .await;

    ctx.state
        .routing
        .resilience()
        .record_inflight_end(&account_id_str);

    let resp = match send_res {
        Ok(r) => r,
        Err(err) => {
            let latency_ms = attempt_start.elapsed().as_millis() as u64;
            let err_msg = format!("upstream transport error: {err}");
            record_failure_and_emit_circuit(
                &ctx.state,
                &candidate.provider_id,
                &account_id_str,
                &candidate.model,
                None,
                None,
                &err_msg,
                prev_circuit,
            );
            attempts.push(RouteAttempt {
                provider_id: candidate.provider_id.clone(),
                account_id: resolved_account_id,
                model: candidate.model.clone(),
                status_code: None,
                latency_ms,
                succeeded: false,
                error: Some(err_msg.clone()),
            });
            return Err((UrError::upstream(502, err_msg), egress_format));
        }
    };

    let status = resp.status();
    let retry_after = extract_retry_after(resp.headers());
    let body_text = resp.text().await.unwrap_or_default();
    let latency_ms = attempt_start.elapsed().as_millis() as u64;

    if !status.is_success() {
        let code = status.as_u16();
        let snippet = truncate_str(&body_text, 400);
        record_failure_and_emit_circuit(
            &ctx.state,
            &candidate.provider_id,
            &account_id_str,
            &candidate.model,
            Some(code),
            retry_after,
            &snippet,
            prev_circuit,
        );
        attempts.push(RouteAttempt {
            provider_id: candidate.provider_id.clone(),
            account_id: resolved_account_id,
            model: candidate.model.clone(),
            status_code: Some(code),
            latency_ms,
            succeeded: false,
            error: Some(snippet.clone()),
        });
        let err = if code == 429 {
            UrError::rate_limited(snippet, retry_after)
        } else {
            UrError::upstream(code, snippet)
        };
        return Err((err, egress_format));
    }

    // Codex streams even when the downstream caller expects a single JSON response.
    let decoded = if spec.id == "mel" {
        crate::mel::collect(&body_text)
    } else if egress_format == WireFormat::Codex && !body_text.trim_start().starts_with('{') {
        body_text
            .lines()
            .filter_map(|line| line.strip_prefix("data:"))
            .filter_map(|data| serde_json::from_str::<Value>(data.trim()).ok())
            .find_map(|mut event| match event["type"].as_str()? {
                "response.completed" | "response.incomplete" if event["response"].is_object() => {
                    Some(Ok(event["response"].take()))
                }
                "error" | "response.failed" => Some(Ok(event)),
                _ => None,
            })
            .unwrap_or_else(|| Err("Codex stream ended before completion".to_owned()))
    } else {
        serde_json::from_str(&body_text).map_err(|e| e.to_string())
    };
    let (upstream_json, canonical_resp) = decoded
        .map_err(|e| {
            UrError::translation(format!(
                "invalid JSON from upstream provider '{}': {e}",
                spec.id
            ))
        })
        .and_then(|json| {
            let response = parse_upstream_response(egress_format, &json, &candidate.model)?;
            Ok((json, response))
        })
        .map_err(|err| {
            let msg = err.to_string();
            let status = err.status_code();
            record_failure_and_emit_circuit(
                &ctx.state,
                &candidate.provider_id,
                &account_id_str,
                &candidate.model,
                Some(status),
                None,
                &msg,
                prev_circuit,
            );
            attempts.push(RouteAttempt {
                provider_id: candidate.provider_id.clone(),
                account_id: resolved_account_id.clone(),
                model: candidate.model.clone(),
                status_code: Some(status),
                latency_ms,
                succeeded: false,
                error: Some(msg),
            });
            (err, egress_format)
        })?;

    let cost_usd = estimate_cost_usd(&candidate.model, &canonical_resp.usage);
    let total_tokens = canonical_resp.usage.effective_total();

    record_success_and_emit_circuit(
        &ctx.state,
        &candidate.provider_id,
        &account_id_str,
        &candidate.model,
        latency_ms,
        total_tokens,
        cost_usd,
        ctx.decision.trace.matched_combo_id.as_deref(),
        prev_circuit,
    );

    attempts.push(RouteAttempt {
        provider_id: candidate.provider_id.clone(),
        account_id: resolved_account_id.clone(),
        model: candidate.model.clone(),
        status_code: Some(status.as_u16()),
        latency_ms,
        succeeded: true,
        error: None,
    });

    Ok(NonStreamingOutcome {
        mel_model: if spec.id == "mel" {
            upstream_json["model"].as_str().map(str::to_owned)
        } else {
            None
        },
        response: canonical_resp,
        egress_format,
        resolved_account_id,
        latency_ms,
        cost_usd,
    })
}

// ── Per-Candidate Streaming Execution (with Empty-Stream Failover) ────────────

type UpstreamByteStream =
    std::pin::Pin<Box<dyn futures::Stream<Item = Result<Bytes, reqwest::Error>> + Send + 'static>>;

struct CommittedStream {
    egress_format: WireFormat,
    resolved_account_id: Option<String>,
    account_id_str: String,
    prev_circuit: CircuitState,
    attempt_start: Instant,
    ttft_ms: u64,
    translator: SseStreamTranslator,
    initial_frames: Vec<Bytes>,
    remaining_stream: Option<UpstreamByteStream>,
    pii_pending_text: String,
    pii_pending_thinking: String,
}

enum StreamStartResult {
    Committed(Box<CommittedStream>),
    RetryableFailure(UrError),
}

async fn try_candidate_streaming(
    ctx: &ExecutionContext,
    base_canonical: &CanonicalRequest,
    candidate: &ResolvedCandidate,
    attempts: &mut Vec<RouteAttempt>,
    has_more_candidates: bool,
    last_egress_format: &mut WireFormat,
) -> UrResult<StreamStartResult> {
    let attempt_start = Instant::now();
    let (spec, mut account) = resolve_candidate_account(&ctx.state, &ctx.config, candidate)?;
    let account_id_str = account.id.clone();
    let resolved_account_id = (!account_id_str.is_empty()).then_some(account_id_str.clone());

    maybe_refresh_oauth(&ctx.state, &spec, &mut account).await;

    let egress_format = account.wire_format_override.unwrap_or(spec.wire_format);
    *last_egress_format = egress_format;

    let mut attempt_req = base_canonical.clone();
    attempt_req.model = candidate.model.clone();
    attempt_req.stream = true;
    apply_account_effort(&ctx.state, &account.id, &mut attempt_req);
    if let Some(dir) = &candidate.thinking {
        attempt_req.thinking = Some(dir.to_thinking_config());
    }

    apply_target_bridges(&ctx.state, &ctx.config, &mut attempt_req, egress_format);

    let outbound_body = emit_outbound(egress_format, &attempt_req, &spec.id)?;
    let outbound_body = if spec.id == "mel" {
        crate::mel::request(
            outbound_body,
            &ctx.state.storage,
            &ctx.decision.trace.request_id,
            attempt_req
                .thinking
                .as_ref()
                .and_then(|t| t.effort.as_deref()),
        )?
    } else {
        outbound_body
    };
    let resolved_http = resolve_upstream_request(&spec, &account, &candidate.model, true)?;

    let prev_circuit: CircuitState = ctx
        .state
        .routing
        .resilience()
        .provider_circuit_state(&candidate.provider_id)
        .into();

    ctx.state
        .routing
        .resilience()
        .record_inflight_start(&account_id_str);

    let resp = match dispatch_upstream_post(
        &ctx.state.http_client,
        &resolved_http.url,
        &resolved_http.headers,
        &ctx.request_headers,
        &outbound_body,
        ctx.config.server.api_timeout_ms,
    )
    .await
    {
        Ok(r) => r,
        Err(err) => {
            ctx.state
                .routing
                .resilience()
                .record_inflight_end(&account_id_str);
            let latency_ms = attempt_start.elapsed().as_millis() as u64;
            let err_msg = format!("upstream stream connect error: {err}");
            record_failure_and_emit_circuit(
                &ctx.state,
                &candidate.provider_id,
                &account_id_str,
                &candidate.model,
                None,
                None,
                &err_msg,
                prev_circuit,
            );
            attempts.push(RouteAttempt {
                provider_id: candidate.provider_id.clone(),
                account_id: resolved_account_id,
                model: candidate.model.clone(),
                status_code: None,
                latency_ms,
                succeeded: false,
                error: Some(err_msg.clone()),
            });
            return Ok(StreamStartResult::RetryableFailure(UrError::upstream(
                502, err_msg,
            )));
        }
    };

    let status = resp.status();
    if !status.is_success() {
        ctx.state
            .routing
            .resilience()
            .record_inflight_end(&account_id_str);
        let code = status.as_u16();
        let retry_after = extract_retry_after(resp.headers());
        let body_text = resp.text().await.unwrap_or_default();
        let snippet = truncate_str(&body_text, 400);
        let latency_ms = attempt_start.elapsed().as_millis() as u64;

        record_failure_and_emit_circuit(
            &ctx.state,
            &candidate.provider_id,
            &account_id_str,
            &candidate.model,
            Some(code),
            retry_after,
            &snippet,
            prev_circuit,
        );
        attempts.push(RouteAttempt {
            provider_id: candidate.provider_id.clone(),
            account_id: resolved_account_id,
            model: candidate.model.clone(),
            status_code: Some(code),
            latency_ms,
            succeeded: false,
            error: Some(snippet.clone()),
        });
        let err = if code == 429 {
            UrError::rate_limited(snippet, retry_after)
        } else {
            UrError::upstream(code, snippet)
        };
        if err.is_retryable() {
            return Ok(StreamStartResult::RetryableFailure(err));
        }
        return Err(err);
    }

    // Peek until the first meaningful content/frame arrives so we can detect & retry empty streams
    // before committing HTTP 200 SSE headers to the client.
    let mut translator =
        SseStreamTranslator::new(egress_format, ctx.ingress_format, &ctx.requested_model);
    let mut byte_stream: UpstreamByteStream = if spec.id == "mel" {
        Box::pin(crate::mel::stream(resp.bytes_stream()))
    } else {
        Box::pin(resp.bytes_stream())
    };
    let mut initial_frames: Vec<Bytes> = Vec::new();
    let mut pii_pending_text = String::new();
    let mut pii_pending_thinking = String::new();
    let mut reached_eof = false;
    let mut early_err: Option<String> = None;

    loop {
        match byte_stream.next().await {
            Some(Ok(chunk)) => {
                let frames = feed_translator(
                    &mut translator,
                    &chunk,
                    ctx.pii_vault.as_deref(),
                    &mut pii_pending_text,
                    &mut pii_pending_thinking,
                )?;
                if !frames.is_empty() {
                    initial_frames.extend(frames);
                }
                if translator.has_emitted_content() || translator.is_finished() {
                    break;
                }
            }
            Some(Err(e)) => {
                early_err = Some(format!("upstream stream read error: {e}"));
                break;
            }
            None => {
                reached_eof = true;
                break;
            }
        }
    }

    if reached_eof {
        let tail = finish_translator(
            &mut translator,
            ctx.pii_vault.as_deref(),
            &mut pii_pending_text,
            &mut pii_pending_thinking,
        );
        initial_frames.extend(tail);
    }

    // Check for pre-content failure or empty stream
    if !translator.has_emitted_content()
        && let Some(err) = translator
            .upstream_error()
            .or_else(|| early_err.map(|msg| UrError::upstream(502, msg)))
    {
        let err_msg = err.to_string();
        let status = err.status_code();
        ctx.state
            .routing
            .resilience()
            .record_inflight_end(&account_id_str);
        let latency_ms = attempt_start.elapsed().as_millis() as u64;
        record_failure_and_emit_circuit(
            &ctx.state,
            &candidate.provider_id,
            &account_id_str,
            &candidate.model,
            Some(status),
            None,
            &err_msg,
            prev_circuit,
        );
        attempts.push(RouteAttempt {
            provider_id: candidate.provider_id.clone(),
            account_id: resolved_account_id,
            model: candidate.model.clone(),
            status_code: Some(status),
            latency_ms,
            succeeded: false,
            error: Some(err_msg),
        });
        if err.is_retryable() {
            return Ok(StreamStartResult::RetryableFailure(err));
        }
        return Err(err);
    }

    if !translator.has_emitted_content()
        && ctx.config.resilience.empty_stream_retry
        && (has_more_candidates || initial_frames.is_empty())
    {
        ctx.state
            .routing
            .resilience()
            .record_inflight_end(&account_id_str);
        let latency_ms = attempt_start.elapsed().as_millis() as u64;
        let err_msg = format!(
            "upstream provider '{}' returned an empty stream with no content",
            candidate.provider_id
        );
        record_failure_and_emit_circuit(
            &ctx.state,
            &candidate.provider_id,
            &account_id_str,
            &candidate.model,
            Some(502),
            None,
            &err_msg,
            prev_circuit,
        );
        attempts.push(RouteAttempt {
            provider_id: candidate.provider_id.clone(),
            account_id: resolved_account_id,
            model: candidate.model.clone(),
            status_code: Some(502),
            latency_ms,
            succeeded: false,
            error: Some(err_msg.clone()),
        });
        return Ok(StreamStartResult::RetryableFailure(UrError::upstream(
            502, err_msg,
        )));
    }

    let ttft_ms = attempt_start.elapsed().as_millis() as u64;
    Ok(StreamStartResult::Committed(Box::new(CommittedStream {
        egress_format,
        resolved_account_id,
        account_id_str,
        prev_circuit,
        attempt_start,
        ttft_ms,
        translator,
        initial_frames,
        remaining_stream: if reached_eof { None } else { Some(byte_stream) },
        pii_pending_text,
        pii_pending_thinking,
    })))
}

fn build_streaming_response(
    ctx: ExecutionContext,
    candidate: ResolvedCandidate,
    mut committed: Box<CommittedStream>,
    mut attempts: Vec<RouteAttempt>,
    inflight_guard: InflightRequestGuard,
) -> Response {
    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(32);
    let ingress_format = ctx.ingress_format;
    let request_id = ctx.decision.trace.request_id.clone();
    let provider_id = candidate.provider_id.clone();
    let model = candidate.model.clone();
    let scenario = ctx.decision.scenario.clone();

    tokio::spawn(async move {
        let _guard = inflight_guard;
        let mut mid_stream_error: Option<String> = None;

        // 1. Flush already-buffered initial frames
        for frame in std::mem::take(&mut committed.initial_frames) {
            if tx.send(Ok(frame)).await.is_err() {
                break;
            }
        }

        // 2. Stream remaining upstream chunks
        if let Some(mut stream) = committed.remaining_stream.take() {
            while !committed.translator.is_finished()
                && let Some(item) = stream.next().await
            {
                match item {
                    Ok(chunk) => {
                        match feed_translator(
                            &mut committed.translator,
                            &chunk,
                            ctx.pii_vault.as_deref(),
                            &mut committed.pii_pending_text,
                            &mut committed.pii_pending_thinking,
                        ) {
                            Ok(frames) => {
                                for frame in frames {
                                    if tx.send(Ok(frame)).await.is_err() {
                                        break;
                                    }
                                }
                            }
                            Err(err) => {
                                let msg = format!("stream translation error: {err}");
                                mid_stream_error = Some(msg.clone());
                                let err_frame = emit_terminal_error_bytes(ingress_format, &msg);
                                let _ = tx.send(Ok(err_frame)).await;
                                break;
                            }
                        }
                    }
                    Err(err) => {
                        let msg = format!("upstream stream disconnected: {err}");
                        mid_stream_error = Some(msg.clone());
                        let err_frame = emit_terminal_error_bytes(ingress_format, &msg);
                        let _ = tx.send(Ok(err_frame)).await;
                        break;
                    }
                }
            }

            if mid_stream_error.is_none() {
                let tail = finish_translator(
                    &mut committed.translator,
                    ctx.pii_vault.as_deref(),
                    &mut committed.pii_pending_text,
                    &mut committed.pii_pending_thinking,
                );
                for frame in tail {
                    if tx.send(Ok(frame)).await.is_err() {
                        break;
                    }
                }
            }
        }

        ctx.state
            .routing
            .resilience()
            .record_inflight_end(&committed.account_id_str);

        // Cache thinking signature if upstream emitted one
        if let Some(sig) = committed.translator.accumulated_thinking_signature() {
            ctx.state
                .thinking_cache
                .store(committed.translator.accumulated_thinking(), sig);
        }

        let latency_ms = committed.attempt_start.elapsed().as_millis() as u64;
        let total_latency_ms = ctx.request_start.elapsed().as_millis() as u64;
        let usage = committed.translator.usage();
        let cost_usd = estimate_cost_usd(&candidate.model, &usage);
        let resp_text = committed.translator.accumulated_text().to_string();
        let resp_preview = truncate_preview(&resp_text);

        if let Some(err) = committed
            .translator
            .upstream_error()
            .or_else(|| mid_stream_error.map(|msg| UrError::upstream(502, msg)))
        {
            let status = err.status_code();
            let err_msg = err.to_string();
            record_failure_and_emit_circuit(
                &ctx.state,
                &candidate.provider_id,
                &committed.account_id_str,
                &candidate.model,
                Some(status),
                None,
                &err_msg,
                committed.prev_circuit,
            );
            attempts.push(RouteAttempt {
                provider_id: candidate.provider_id.clone(),
                account_id: committed.resolved_account_id.clone(),
                model: candidate.model.clone(),
                status_code: Some(status),
                latency_ms,
                succeeded: false,
                error: Some(err_msg.clone()),
            });
            record_completed_request(
                &ctx,
                &candidate,
                committed.resolved_account_id,
                committed.egress_format,
                status,
                total_latency_ms,
                Some(committed.ttft_ms),
                true,
                usage,
                cost_usd,
                Some(err_msg),
                attempts,
                resp_preview.as_deref(),
                Some(resp_text.as_str()),
            );
        } else {
            record_success_and_emit_circuit(
                &ctx.state,
                &candidate.provider_id,
                &committed.account_id_str,
                &candidate.model,
                latency_ms,
                usage.effective_total(),
                cost_usd,
                ctx.decision.trace.matched_combo_id.as_deref(),
                committed.prev_circuit,
            );
            attempts.push(RouteAttempt {
                provider_id: candidate.provider_id.clone(),
                account_id: committed.resolved_account_id.clone(),
                model: candidate.model.clone(),
                status_code: Some(200),
                latency_ms,
                succeeded: true,
                error: None,
            });
            record_completed_request(
                &ctx,
                &candidate,
                committed.resolved_account_id,
                committed.egress_format,
                200,
                total_latency_ms,
                Some(committed.ttft_ms),
                true,
                usage,
                cost_usd,
                None,
                attempts,
                resp_preview.as_deref(),
                Some(resp_text.as_str()),
            );
        }
    });

    let body = Body::from_stream(ReceiverStream::new(rx));
    let content_type = if ingress_format == WireFormat::Ollama {
        "application/x-ndjson; charset=utf-8"
    } else {
        "text/event-stream; charset=utf-8"
    };

    let mut headers = HeaderMap::new();
    headers.insert(
        axum::http::header::CONTENT_TYPE,
        HeaderValue::from_static(content_type),
    );
    headers.insert(
        axum::http::header::CACHE_CONTROL,
        HeaderValue::from_static("no-cache"),
    );
    headers.insert(
        HeaderName::from_static("x-accel-buffering"),
        HeaderValue::from_static("no"),
    );
    attach_ur_headers(&mut headers, &request_id, &provider_id, &model, &scenario);

    (StatusCode::OK, headers, body).into_response()
}

fn emit_synthetic_stream_from_canonical(
    ctx: ExecutionContext,
    candidate: ResolvedCandidate,
    outcome: NonStreamingOutcome,
    attempts: Vec<RouteAttempt>,
    inflight_guard: InflightRequestGuard,
) -> Response {
    let mut translator = SseStreamTranslator::new(
        outcome.egress_format,
        ctx.ingress_format,
        &ctx.requested_model,
    );
    let mut frames: Vec<Bytes> = Vec::new();
    frames.extend(
        translator
            .encode_event(&CanonicalStreamEvent::MessageStart {
                id: outcome.response.id.clone(),
                model: ctx.requested_model.clone(),
                usage: Some(outcome.response.usage),
            })
            .into_iter()
            .map(Bytes::from),
    );
    let text = outcome.response.text();
    if !text.is_empty() {
        frames.extend(
            translator
                .encode_event(&CanonicalStreamEvent::ContentDelta {
                    index: 0,
                    text: text.clone(),
                })
                .into_iter()
                .map(Bytes::from),
        );
    }
    frames.extend(
        translator
            .encode_event(&CanonicalStreamEvent::MessageStop {
                finish_reason: outcome.response.finish_reason,
            })
            .into_iter()
            .map(Bytes::from),
    );
    frames.extend(translator.finish_bytes());

    let resp_preview = truncate_preview(&text);
    record_completed_request(
        &ctx,
        &candidate,
        outcome.resolved_account_id,
        outcome.egress_format,
        200,
        ctx.request_start.elapsed().as_millis() as u64,
        Some(outcome.latency_ms),
        true,
        outcome.response.usage,
        outcome.cost_usd,
        None,
        attempts,
        resp_preview.as_deref(),
        Some(text.as_str()),
    );
    drop(inflight_guard);

    let (tx, rx) = mpsc::channel::<Result<Bytes, std::io::Error>>(16);
    tokio::spawn(async move {
        for frame in frames {
            if tx.send(Ok(frame)).await.is_err() {
                break;
            }
        }
    });

    let mut headers = HeaderMap::new();
    let content_type = if ctx.ingress_format == WireFormat::Ollama {
        "application/x-ndjson; charset=utf-8"
    } else {
        "text/event-stream; charset=utf-8"
    };
    headers.insert(
        axum::http::header::CONTENT_TYPE,
        HeaderValue::from_static(content_type),
    );
    headers.insert(
        axum::http::header::CACHE_CONTROL,
        HeaderValue::from_static("no-cache"),
    );
    attach_ur_headers(
        &mut headers,
        &ctx.decision.trace.request_id,
        &candidate.provider_id,
        &candidate.model,
        &ctx.decision.scenario,
    );
    (
        StatusCode::OK,
        headers,
        Body::from_stream(ReceiverStream::new(rx)),
    )
        .into_response()
}

// ── Translator + PII Stream Helpers ───────────────────────────────────────────

fn feed_translator(
    translator: &mut SseStreamTranslator,
    chunk: &[u8],
    pii_vault: Option<&PiiVault>,
    pending_text: &mut String,
    pending_thinking: &mut String,
) -> UrResult<Vec<Bytes>> {
    let Some(vault) = pii_vault else {
        return translator.feed_chunk_bytes(chunk);
    };
    if vault.entry_count() == 0 && pending_text.is_empty() && pending_thinking.is_empty() {
        return translator.feed_chunk_bytes(chunk);
    }

    let events = translator.parse_upstream_chunk(chunk)?;
    let mut out = Vec::new();
    for ev in events {
        match ev {
            CanonicalStreamEvent::ContentDelta { index, text } => {
                let clean = vault.detokenize_stream_chunk(pending_text, &text);
                if !clean.is_empty() {
                    out.extend(
                        translator
                            .encode_event(&CanonicalStreamEvent::ContentDelta {
                                index,
                                text: clean,
                            })
                            .into_iter()
                            .map(Bytes::from),
                    );
                }
            }
            CanonicalStreamEvent::ThinkingDelta {
                index,
                text,
                signature,
            } => {
                let clean = vault.detokenize_stream_chunk(pending_thinking, &text);
                if !clean.is_empty() || signature.is_some() {
                    out.extend(
                        translator
                            .encode_event(&CanonicalStreamEvent::ThinkingDelta {
                                index,
                                text: clean,
                                signature,
                            })
                            .into_iter()
                            .map(Bytes::from),
                    );
                }
            }
            CanonicalStreamEvent::MessageStop { finish_reason } => {
                flush_pii_buffers(translator, vault, pending_text, pending_thinking, &mut out);
                out.extend(
                    translator
                        .encode_event(&CanonicalStreamEvent::MessageStop { finish_reason })
                        .into_iter()
                        .map(Bytes::from),
                );
            }
            CanonicalStreamEvent::Done => {
                flush_pii_buffers(translator, vault, pending_text, pending_thinking, &mut out);
                out.extend(
                    translator
                        .encode_event(&CanonicalStreamEvent::Done)
                        .into_iter()
                        .map(Bytes::from),
                );
            }
            other => {
                out.extend(translator.encode_event(&other).into_iter().map(Bytes::from));
            }
        }
    }
    Ok(out)
}

fn finish_translator(
    translator: &mut SseStreamTranslator,
    pii_vault: Option<&PiiVault>,
    pending_text: &mut String,
    pending_thinking: &mut String,
) -> Vec<Bytes> {
    let mut out = Vec::new();
    if let Some(vault) = pii_vault
        && !translator.is_finished()
    {
        flush_pii_buffers(translator, vault, pending_text, pending_thinking, &mut out);
    }
    out.extend(translator.finish_bytes());
    out
}

fn flush_pii_buffers(
    translator: &mut SseStreamTranslator,
    vault: &PiiVault,
    pending_text: &mut String,
    pending_thinking: &mut String,
    out: &mut Vec<Bytes>,
) {
    let leftover_thinking = vault.flush_stream_detokenizer(pending_thinking);
    if !leftover_thinking.is_empty() {
        out.extend(
            translator
                .encode_event(&CanonicalStreamEvent::ThinkingDelta {
                    index: 0,
                    text: leftover_thinking,
                    signature: None,
                })
                .into_iter()
                .map(Bytes::from),
        );
    }
    let leftover_text = vault.flush_stream_detokenizer(pending_text);
    if !leftover_text.is_empty() {
        out.extend(
            translator
                .encode_event(&CanonicalStreamEvent::ContentDelta {
                    index: 0,
                    text: leftover_text,
                })
                .into_iter()
                .map(Bytes::from),
        );
    }
}

// ── Upstream Account, OAuth Refresh, Bridges & HTTP Helpers ───────────────────

fn resolve_candidate_account(
    state: &GatewayState,
    config: &UltimateConfig,
    candidate: &ResolvedCandidate,
) -> UrResult<(ProviderSpec, ProviderAccountConfig)> {
    let account = if let Some(aid) = &candidate.account_id {
        config.providers.iter().find(|a| a.id == *aid).cloned()
    } else {
        let target_canon = state
            .providers
            .get(&candidate.provider_id)
            .map(|s| s.id)
            .unwrap_or_else(|| candidate.provider_id.clone());
        config
            .providers
            .iter()
            .find(|a| {
                a.enabled
                    && (a.provider_id.eq_ignore_ascii_case(&candidate.provider_id)
                        || a.provider_id.eq_ignore_ascii_case(&target_canon))
            })
            .cloned()
    };

    let spec = state
        .resolve_provider_spec(&candidate.provider_id, account.as_ref())
        .ok_or_else(|| UrError::provider_not_found(candidate.provider_id.clone()))?;

    let effective_account = account.unwrap_or_else(|| ProviderAccountConfig {
        id: String::new(),
        provider_id: spec.id.clone(),
        label: spec.name.clone(),
        enabled: true,
        ..ProviderAccountConfig::default()
    });

    Ok((spec, effective_account))
}

async fn maybe_refresh_oauth(
    state: &GatewayState,
    spec: &ProviderSpec,
    account: &mut ProviderAccountConfig,
) {
    let Some(refresh_token) = account
        .oauth_refresh_token
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
    else {
        return;
    };

    if !is_token_expiring_soon(account.oauth_expires_at, OAUTH_REFRESH_MARGIN_SECS) {
        return;
    }

    tracing::info!(
        provider_id = %spec.id,
        account_id = %account.id,
        "OAuth token expiring soon; refreshing proactively"
    );

    match refresh_oauth_token(&state.http_client, spec, &refresh_token).await {
        Ok(new_token) => {
            apply_token_to_account(account, &new_token);
            if !account.id.is_empty() {
                if let Err(err) = state.storage.upsert_provider_account(account) {
                    tracing::warn!(error = %err, "failed to persist refreshed OAuth token");
                } else {
                    let _ = state.reload_config();
                }
            }
        }
        Err(err) => {
            tracing::warn!(
                provider_id = %spec.id,
                account_id = %account.id,
                error = %err,
                "proactive OAuth refresh failed; proceeding with existing credential"
            );
        }
    }
}

fn apply_account_effort(state: &GatewayState, id: &str, request: &mut CanonicalRequest) {
    if request.thinking.is_none()
        && let Ok(Some(raw)) = state.storage.kv_get(&format!("reasoning.account.{id}"))
        && let Ok(level) = raw.parse::<ur_core::ThinkingLevel>()
    {
        request.thinking = Some(level.into_directive(raw).to_thinking_config());
    }
}

fn apply_target_bridges(
    state: &GatewayState,
    config: &UltimateConfig,
    req: &mut CanonicalRequest,
    egress_format: WireFormat,
) {
    let mut opts =
        BridgeOptions::for_target(egress_format).with_signature_cache(state.thinking_cache.clone());
    opts.cache_control_anchoring =
        egress_format == WireFormat::AnthropicMessages && config.resilience.cache_control_anchoring;
    opts.extract_subagent_tag = false;
    let _report = apply_bridges(req, &opts);
}

async fn dispatch_upstream_post(
    client: &reqwest::Client,
    url: &str,
    upstream_headers: &[(String, String)],
    rewrite_headers: &HashMap<String, String>,
    body: &Value,
    timeout_ms: u64,
) -> Result<reqwest::Response, reqwest::Error> {
    let mut builder = client
        .post(url)
        .timeout(Duration::from_millis(timeout_ms.max(1_000)));

    for (name, value) in upstream_headers {
        builder = builder.header(name.as_str(), value.as_str());
    }

    // Forward explicit custom `x-` headers added via RewriteOp::SetHeader (avoid leaking gateway auth)
    for (name, value) in rewrite_headers {
        let lower = name.to_ascii_lowercase();
        if lower.starts_with("x-ur-custom-") || lower == "anthropic-beta" {
            let already_set = upstream_headers
                .iter()
                .any(|(k, _)| k.eq_ignore_ascii_case(name));
            if !already_set {
                builder = builder.header(name.as_str(), value.as_str());
            }
        }
    }

    builder.json(body).send().await
}

fn extract_retry_after(headers: &reqwest::header::HeaderMap) -> Option<u64> {
    headers
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| parse_retry_after_header(s, Utc::now()))
}

fn cache_response_thinking_signatures(state: &GatewayState, resp: &CanonicalResponse) {
    for part in &resp.content {
        if let ContentPart::Thinking {
            text,
            signature: Some(sig),
        } = part
        {
            state.thinking_cache.store(text, sig);
        }
    }
}

// ── Resilience + Circuit Event Helpers ────────────────────────────────────────

#[allow(clippy::too_many_arguments)]
fn record_success_and_emit_circuit(
    state: &GatewayState,
    provider_id: &str,
    account_id: &str,
    model: &str,
    latency_ms: u64,
    tokens: u64,
    cost_usd: f64,
    combo_id: Option<&str>,
    prev_circuit: CircuitState,
) {
    state.routing.record_success(
        provider_id,
        account_id,
        model,
        latency_ms,
        tokens,
        cost_usd,
        combo_id,
    );
    let next_circuit: CircuitState = state
        .routing
        .resilience()
        .provider_circuit_state(provider_id)
        .into();
    if next_circuit != prev_circuit {
        state.emit_event(LiveEvent::CircuitStateChanged {
            account_id: account_id.to_string(),
            provider_id: provider_id.to_string(),
            from: prev_circuit,
            to: next_circuit,
            reason: Some("upstream probe succeeded".to_string()),
            timestamp: Utc::now(),
        });
    }
}

#[allow(clippy::too_many_arguments)]
fn record_failure_and_emit_circuit(
    state: &GatewayState,
    provider_id: &str,
    account_id: &str,
    model: &str,
    status_code: Option<u16>,
    retry_after_secs: Option<u64>,
    error_msg: &str,
    prev_circuit: CircuitState,
) {
    state.routing.record_failure(
        provider_id,
        account_id,
        model,
        status_code,
        retry_after_secs,
        error_msg,
    );
    let next_circuit: CircuitState = state
        .routing
        .resilience()
        .provider_circuit_state(provider_id)
        .into();
    if next_circuit != prev_circuit {
        state.emit_event(LiveEvent::CircuitStateChanged {
            account_id: account_id.to_string(),
            provider_id: provider_id.to_string(),
            from: prev_circuit,
            to: next_circuit,
            reason: Some(error_msg.to_string()),
            timestamp: Utc::now(),
        });
    }
}

// ── Telemetry, Logging & Context Archive Helpers ──────────────────────────────

#[allow(clippy::too_many_arguments)]
fn record_completed_request(
    ctx: &ExecutionContext,
    candidate: &ResolvedCandidate,
    account_id: Option<String>,
    egress_format: WireFormat,
    status_code: u16,
    latency_ms: u64,
    ttft_ms: Option<u64>,
    stream: bool,
    usage: TokenUsage,
    cost_usd: f64,
    error: Option<String>,
    attempts: Vec<RouteAttempt>,
    response_preview: Option<&str>,
    full_response_text: Option<&str>,
) {
    let mut trace: RouteTrace = ctx.decision.trace.clone();
    trace.resolved_provider = candidate.provider_id.clone();
    trace.resolved_account_id = account_id.clone();
    trace.resolved_model = candidate.model.clone();
    trace.attempts = attempts;

    let entry = RequestLogEntry {
        id: trace.request_id.clone(),
        timestamp: Utc::now(),
        method: ctx.method.clone(),
        path: ctx.path.clone(),
        ingress_format: ctx.ingress_format,
        egress_format,
        provider_id: candidate.provider_id.clone(),
        account_id,
        requested_model: ctx.requested_model.clone(),
        resolved_model: candidate.model.clone(),
        api_key_id: ctx.api_key_id.clone(),
        status_code,
        latency_ms,
        ttft_ms,
        stream,
        usage,
        cost_usd,
        scenario: Some(ctx.decision.scenario.clone()),
        rule_id: trace.matched_rule_id.clone(),
        combo_id: trace.matched_combo_id.clone(),
        error,
        trace: Some(trace),
    };

    if let Some(key_id) = &ctx.api_key_id {
        ctx.state.record_api_key_spend(key_id, cost_usd);
    }

    if let Err(err) = ctx.state.storage.record_request_with_previews(
        &entry,
        ctx.request_preview.as_deref(),
        response_preview,
    ) {
        tracing::warn!(error = %err, request_id = %entry.id, "failed to persist request log");
    }

    // Archive conversation turn into FTS5 Context Archive when enabled
    if ctx.config.virtual_models.context_archive_enabled && status_code < 400 {
        let session_id = ctx
            .archive_session_id
            .as_deref()
            .filter(|s| !s.is_empty())
            .unwrap_or(&entry.id);
        if let Some(prompt) = ctx.user_prompt_for_archive.as_deref()
            && !prompt.trim().is_empty()
        {
            let _ = ctx.state.storage.archive_turn(
                session_id,
                &candidate.provider_id,
                &candidate.model,
                "user",
                prompt,
                None,
            );
        }
        if let Some(resp_txt) = full_response_text
            && !resp_txt.trim().is_empty()
        {
            let _ = ctx.state.storage.archive_turn(
                session_id,
                &candidate.provider_id,
                &candidate.model,
                "assistant",
                resp_txt,
                response_preview,
            );
        }
    }

    ctx.state.emit_event(LiveEvent::RequestCompleted {
        entry: Box::new(entry),
    });
}

fn record_failed_request(
    ctx: &ExecutionContext,
    attempts: &[RouteAttempt],
    last_candidate: Option<&ResolvedCandidate>,
    egress_format: WireFormat,
    err: &UrError,
) {
    let provider_id = last_candidate
        .map(|c| c.provider_id.clone())
        .unwrap_or_else(|| ctx.decision.trace.resolved_provider.clone());
    let resolved_model = last_candidate
        .map(|c| c.model.clone())
        .unwrap_or_else(|| ctx.decision.trace.resolved_model.clone());
    let account_id = last_candidate.and_then(|c| c.account_id.clone());

    let mut trace = ctx.decision.trace.clone();
    trace.attempts = attempts.to_vec();

    let entry = RequestLogEntry {
        id: trace.request_id.clone(),
        timestamp: Utc::now(),
        method: ctx.method.clone(),
        path: ctx.path.clone(),
        ingress_format: ctx.ingress_format,
        egress_format,
        provider_id,
        account_id,
        requested_model: ctx.requested_model.clone(),
        resolved_model,
        api_key_id: ctx.api_key_id.clone(),
        status_code: err.status_code(),
        latency_ms: ctx.request_start.elapsed().as_millis() as u64,
        ttft_ms: None,
        stream: false,
        usage: TokenUsage::default(),
        cost_usd: 0.0,
        scenario: Some(ctx.decision.scenario.clone()),
        rule_id: trace.matched_rule_id.clone(),
        combo_id: trace.matched_combo_id.clone(),
        error: Some(err.to_string()),
        trace: Some(trace),
    };

    let _ = ctx.state.storage.record_request_with_previews(
        &entry,
        ctx.request_preview.as_deref(),
        None,
    );
    ctx.state.emit_event(LiveEvent::RequestCompleted {
        entry: Box::new(entry),
    });
}

// ── Response & Text Formatting Helpers ────────────────────────────────────────

fn build_json_inference_response(
    ctx: &ExecutionContext,
    candidate: &ResolvedCandidate,
    body: &Value,
) -> Response {
    let mut headers = HeaderMap::new();
    headers.insert(
        axum::http::header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    attach_ur_headers(
        &mut headers,
        &ctx.decision.trace.request_id,
        &candidate.provider_id,
        &candidate.model,
        &ctx.decision.scenario,
    );
    let payload = serde_json::to_vec(body).unwrap_or_else(|_| b"{}".to_vec());
    (StatusCode::OK, headers, payload).into_response()
}

fn attach_ur_headers(
    headers: &mut HeaderMap,
    request_id: &str,
    provider_id: &str,
    model: &str,
    scenario: &str,
) {
    if let Ok(val) = HeaderValue::from_str(request_id) {
        headers.insert(HeaderName::from_static("x-ur-request-id"), val);
    }
    if let Ok(val) = HeaderValue::from_str(provider_id) {
        headers.insert(HeaderName::from_static("x-ur-provider"), val);
    }
    if let Ok(val) = HeaderValue::from_str(model) {
        headers.insert(HeaderName::from_static("x-ur-model"), val);
    }
    if let Ok(val) = HeaderValue::from_str(scenario) {
        headers.insert(HeaderName::from_static("x-ur-scenario"), val);
    }
}

fn last_user_prompt(req: &CanonicalRequest) -> Option<String> {
    req.messages
        .iter()
        .rev()
        .find(|m| m.role == CanonicalRole::User)
        .map(|m| m.text_content())
        .filter(|s| !s.trim().is_empty())
}

fn build_request_preview(req: &CanonicalRequest) -> Option<String> {
    last_user_prompt(req).and_then(|s| truncate_preview(&s))
}

fn truncate_preview(text: &str) -> Option<String> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(truncate_str(trimmed, MAX_PREVIEW_CHARS))
}

fn truncate_str(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max_chars {
        trimmed.to_string()
    } else {
        let mut s: String = trimmed.chars().take(max_chars).collect();
        s.push_str("...");
        s
    }
}
