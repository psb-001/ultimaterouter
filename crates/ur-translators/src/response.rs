//! Non-streaming response bidirectional translation between upstream wire JSON,
//! `ur_core::CanonicalResponse`, and client wire JSON (including CCR response-model rewriting
//! and normalized cache/reasoning token accounting).

use chrono::{TimeZone, Utc};
use indexmap::IndexMap;
use serde_json::{Map, Value, json};
use ur_core::{
    CanonicalResponse, ContentPart, FinishReason, TokenUsage, UrError, UrResult, WireFormat,
};
use uuid::Uuid;

use crate::inbound::parse_json_arguments;

// ── Parse Upstream Response -> CanonicalResponse ──────────────────────────────

/// Parse a non-streaming upstream provider JSON response into `CanonicalResponse`.
pub fn parse_upstream_response(
    format: WireFormat,
    body: &Value,
    model: &str,
) -> UrResult<CanonicalResponse> {
    // Providers can return a protocol-level failure with HTTP 200. Never turn
    // one into an empty assistant message or copy arbitrary error text into logs.
    if body
        .get("error")
        .is_some_and(|error| !error.is_null() && error != false)
        || matches!(body["type"].as_str(), Some("response.failed" | "error"))
        || body["status"] == "failed"
    {
        let code = body["error"]["code"]
            .as_str()
            .or_else(|| body["response"]["error"]["code"].as_str())
            .or_else(|| body["code"].as_str());
        return Err(provider_failure(code));
    }
    match format {
        WireFormat::AnthropicMessages => parse_anthropic_response(body, model),
        WireFormat::OpenAiResponses | WireFormat::Codex => {
            parse_openai_responses_response(body, model)
        }
        WireFormat::Gemini
        | WireFormat::GeminiCli
        | WireFormat::Vertex
        | WireFormat::Antigravity => parse_gemini_response(body, model),
        WireFormat::Ollama => parse_ollama_response(body, model),
        WireFormat::OpenAiChat
        | WireFormat::Kiro
        | WireFormat::Cursor
        | WireFormat::Clova
        | WireFormat::WebSession
        | WireFormat::CustomJson => parse_openai_chat_response(body, model),
    }
}

pub(crate) fn provider_failure(code: Option<&str>) -> UrError {
    match code {
        Some(
            code @ ("cyber_policy"
            | "content_policy_violation"
            | "context_length_exceeded"
            | "invalid_request_error"),
        ) => UrError::upstream(400, format!("Provider rejected request: {code}")),
        Some("rate_limit_exceeded") => UrError::rate_limited("Provider rate limit exceeded", None),
        _ => UrError::upstream(502, "Provider reported a failed response"),
    }
}

fn parse_anthropic_response(body: &Value, fallback_model: &str) -> UrResult<CanonicalResponse> {
    let obj = body
        .as_object()
        .ok_or_else(|| UrError::translation("Anthropic response must be a JSON object"))?;

    let id = obj
        .get("id")
        .and_then(Value::as_str)
        .map(ToString::to_string)
        .unwrap_or_else(|| format!("msg_{}", Uuid::new_v4().simple()));
    let model = obj
        .get("model")
        .and_then(Value::as_str)
        .filter(|m| !m.is_empty())
        .unwrap_or(fallback_model)
        .to_string();

    let mut content = Vec::new();
    if let Some(blocks) = obj.get("content").and_then(Value::as_array) {
        for block in blocks {
            let Some(bobj) = block.as_object() else {
                continue;
            };
            match bobj.get("type").and_then(Value::as_str).unwrap_or("") {
                "text" => {
                    let text = bobj
                        .get("text")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    content.push(ContentPart::text(text));
                }
                "thinking" => {
                    let text = bobj
                        .get("thinking")
                        .or_else(|| bobj.get("text"))
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    let signature = bobj
                        .get("signature")
                        .and_then(Value::as_str)
                        .map(ToString::to_string);
                    content.push(ContentPart::Thinking { text, signature });
                }
                "redacted_thinking" => {
                    let signature = bobj
                        .get("data")
                        .and_then(Value::as_str)
                        .map(ToString::to_string);
                    content.push(ContentPart::Thinking {
                        text: String::new(),
                        signature,
                    });
                }
                "tool_use" => {
                    let tc_id = bobj
                        .get("id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    let name = bobj
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    let input = bobj.get("input").cloned().unwrap_or_else(|| json!({}));
                    content.push(ContentPart::ToolUse {
                        id: tc_id,
                        name,
                        input,
                    });
                }
                _ => {}
            }
        }
    }

    let finish_reason = obj
        .get("stop_reason")
        .and_then(Value::as_str)
        .map(map_anthropic_stop_reason);

    let usage = obj
        .get("usage")
        .map(parse_anthropic_usage)
        .unwrap_or_default();

    Ok(CanonicalResponse {
        id,
        model,
        content,
        finish_reason,
        usage,
        created_at: Some(Utc::now().timestamp()),
        extra: IndexMap::new(),
    })
}

fn parse_openai_chat_response(body: &Value, fallback_model: &str) -> UrResult<CanonicalResponse> {
    let obj = body
        .as_object()
        .ok_or_else(|| UrError::translation("OpenAI Chat response must be a JSON object"))?;

    let id = obj
        .get("id")
        .and_then(Value::as_str)
        .map(ToString::to_string)
        .unwrap_or_else(|| format!("chatcmpl-{}", Uuid::new_v4().simple()));
    let model = obj
        .get("model")
        .and_then(Value::as_str)
        .filter(|m| !m.is_empty())
        .unwrap_or(fallback_model)
        .to_string();
    let created_at = obj.get("created").and_then(Value::as_i64);

    let mut content = Vec::new();
    let mut finish_reason = None;

    if let Some(choice) = obj
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|arr| arr.first())
        .and_then(Value::as_object)
    {
        if let Some(msg) = choice.get("message").and_then(Value::as_object) {
            // Reasoning content (DeepSeek / OpenRouter / Qwen / GLM / MiniMax)
            if let Some(reasoning) = msg
                .get("reasoning_content")
                .or_else(|| msg.get("reasoning"))
                .and_then(Value::as_str)
                && !reasoning.is_empty()
            {
                content.push(ContentPart::thinking(reasoning, None));
            } else if let Some(details) = msg.get("reasoning_details").and_then(Value::as_array) {
                let mut texts = Vec::new();
                for d in details {
                    if let Some(t) = d
                        .get("text")
                        .or_else(|| d.get("summary"))
                        .and_then(Value::as_str)
                    {
                        texts.push(t);
                    }
                }
                if !texts.is_empty() {
                    content.push(ContentPart::thinking(texts.join("\n"), None));
                }
            }

            if let Some(text) = msg.get("content").and_then(Value::as_str)
                && !text.is_empty()
            {
                content.push(ContentPart::text(text));
            }

            if let Some(tcs) = msg.get("tool_calls").and_then(Value::as_array) {
                for (idx, tc) in tcs.iter().enumerate() {
                    let Some(tcobj) = tc.as_object() else {
                        continue;
                    };
                    let tc_id = tcobj
                        .get("id")
                        .and_then(Value::as_str)
                        .map(ToString::to_string)
                        .unwrap_or_else(|| format!("call_{idx}"));
                    if let Some(func) = tcobj.get("function").and_then(Value::as_object) {
                        let name = func
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string();
                        let input = parse_json_arguments(func.get("arguments"));
                        content.push(ContentPart::ToolUse {
                            id: tc_id,
                            name,
                            input,
                        });
                    }
                }
            }
        }

        finish_reason = choice
            .get("finish_reason")
            .and_then(Value::as_str)
            .map(map_openai_finish_reason);
    }

    let usage = obj.get("usage").map(parse_openai_usage).unwrap_or_default();

    Ok(CanonicalResponse {
        id,
        model,
        content,
        finish_reason,
        usage,
        created_at,
        extra: IndexMap::new(),
    })
}

fn parse_openai_responses_response(
    body: &Value,
    fallback_model: &str,
) -> UrResult<CanonicalResponse> {
    let obj = body
        .as_object()
        .ok_or_else(|| UrError::translation("OpenAI Responses payload must be a JSON object"))?;

    let id = obj
        .get("id")
        .and_then(Value::as_str)
        .map(ToString::to_string)
        .unwrap_or_else(|| format!("resp_{}", Uuid::new_v4().simple()));
    let model = obj
        .get("model")
        .and_then(Value::as_str)
        .filter(|m| !m.is_empty())
        .unwrap_or(fallback_model)
        .to_string();
    let created_at = obj.get("created_at").and_then(Value::as_i64);

    let mut content = Vec::new();
    let mut has_tool_calls = false;

    if let Some(output) = obj.get("output").and_then(Value::as_array) {
        for item in output {
            let Some(iobj) = item.as_object() else {
                continue;
            };
            match iobj.get("type").and_then(Value::as_str).unwrap_or("") {
                "reasoning" => {
                    let mut texts = Vec::new();
                    for field in ["summary", "content"] {
                        if let Some(arr) = iobj.get(field).and_then(Value::as_array) {
                            for entry in arr {
                                if let Some(t) = entry.get("text").and_then(Value::as_str) {
                                    texts.push(t);
                                }
                            }
                        }
                    }
                    let signature = iobj
                        .get("encrypted_content")
                        .and_then(Value::as_str)
                        .map(ToString::to_string);
                    if !texts.is_empty() || signature.is_some() {
                        content.push(ContentPart::Thinking {
                            text: texts.join("\n"),
                            signature,
                        });
                    }
                }
                "message" => {
                    if let Some(parts) = iobj.get("content").and_then(Value::as_array) {
                        for p in parts {
                            if let Some(t) = p
                                .get("text")
                                .or_else(|| p.get("refusal"))
                                .and_then(Value::as_str)
                            {
                                content.push(ContentPart::text(t));
                            }
                        }
                    }
                }
                "function_call" => {
                    has_tool_calls = true;
                    let tc_id = iobj
                        .get("call_id")
                        .or_else(|| iobj.get("id"))
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    let name = iobj
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    let input = parse_json_arguments(iobj.get("arguments"));
                    content.push(ContentPart::ToolUse {
                        id: tc_id,
                        name,
                        input,
                    });
                }
                _ => {}
            }
        }
    }

    let status = obj
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("completed");
    let finish_reason = if has_tool_calls {
        Some(FinishReason::ToolCalls)
    } else {
        match status {
            "completed" => Some(FinishReason::Stop),
            "incomplete" => {
                let reason = obj
                    .get("incomplete_details")
                    .and_then(|d| d.get("reason"))
                    .and_then(Value::as_str)
                    .unwrap_or("max_output_tokens");
                if reason == "content_filter" {
                    Some(FinishReason::ContentFilter)
                } else {
                    Some(FinishReason::Length)
                }
            }
            "failed" => Some(FinishReason::Error),
            _ => Some(FinishReason::Unknown),
        }
    };

    let usage = obj
        .get("usage")
        .map(parse_responses_usage)
        .unwrap_or_default();

    Ok(CanonicalResponse {
        id,
        model,
        content,
        finish_reason,
        usage,
        created_at,
        extra: IndexMap::new(),
    })
}

fn parse_gemini_response(body: &Value, fallback_model: &str) -> UrResult<CanonicalResponse> {
    let outer = body
        .as_object()
        .ok_or_else(|| UrError::translation("Gemini response must be a JSON object"))?;
    let obj = outer
        .get("response")
        .and_then(Value::as_object)
        .unwrap_or(outer);

    let id = obj
        .get("responseId")
        .and_then(Value::as_str)
        .map(ToString::to_string)
        .unwrap_or_else(|| format!("gem_{}", Uuid::new_v4().simple()));
    let model = obj
        .get("modelVersion")
        .and_then(Value::as_str)
        .filter(|m| !m.is_empty())
        .unwrap_or(fallback_model)
        .to_string();

    let mut content = Vec::new();
    let mut finish_reason = None;
    let mut has_tool_calls = false;

    if let Some(candidate) = obj
        .get("candidates")
        .and_then(Value::as_array)
        .and_then(|a| a.first())
        .and_then(Value::as_object)
    {
        if let Some(parts) = candidate
            .get("content")
            .and_then(|c| c.get("parts"))
            .and_then(Value::as_array)
        {
            for (idx, part) in parts.iter().enumerate() {
                let Some(pobj) = part.as_object() else {
                    continue;
                };
                if let Some(fc) = pobj
                    .get("functionCall")
                    .or_else(|| pobj.get("function_call"))
                    .and_then(Value::as_object)
                {
                    has_tool_calls = true;
                    let name = fc
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    let tc_id = fc
                        .get("id")
                        .and_then(Value::as_str)
                        .map(ToString::to_string)
                        .unwrap_or_else(|| format!("call_{name}_{idx}"));
                    let input = fc.get("args").cloned().unwrap_or_else(|| json!({}));
                    content.push(ContentPart::ToolUse {
                        id: tc_id,
                        name,
                        input,
                    });
                    continue;
                }

                if let Some(text) = pobj.get("text").and_then(Value::as_str) {
                    if pobj
                        .get("thought")
                        .and_then(Value::as_bool)
                        .unwrap_or(false)
                    {
                        let sig = pobj
                            .get("thoughtSignature")
                            .or_else(|| pobj.get("thought_signature"))
                            .and_then(Value::as_str)
                            .map(ToString::to_string);
                        content.push(ContentPart::Thinking {
                            text: text.to_string(),
                            signature: sig,
                        });
                    } else if !text.is_empty() {
                        content.push(ContentPart::text(text));
                    }
                }
            }
        }

        finish_reason = if has_tool_calls {
            Some(FinishReason::ToolCalls)
        } else {
            candidate
                .get("finishReason")
                .and_then(Value::as_str)
                .map(map_gemini_finish_reason)
        };
    }

    let usage = obj
        .get("usageMetadata")
        .or_else(|| obj.get("usage_metadata"))
        .map(parse_gemini_usage)
        .unwrap_or_default();

    Ok(CanonicalResponse {
        id,
        model,
        content,
        finish_reason,
        usage,
        created_at: Some(Utc::now().timestamp()),
        extra: IndexMap::new(),
    })
}

fn parse_ollama_response(body: &Value, fallback_model: &str) -> UrResult<CanonicalResponse> {
    let obj = body
        .as_object()
        .ok_or_else(|| UrError::translation("Ollama response must be a JSON object"))?;

    let model = obj
        .get("model")
        .and_then(Value::as_str)
        .filter(|m| !m.is_empty())
        .unwrap_or(fallback_model)
        .to_string();

    let mut content = Vec::new();
    let mut has_tool_calls = false;

    if let Some(msg) = obj.get("message").and_then(Value::as_object) {
        if let Some(thinking) = msg.get("thinking").and_then(Value::as_str)
            && !thinking.is_empty()
        {
            content.push(ContentPart::thinking(thinking, None));
        }
        if let Some(text) = msg.get("content").and_then(Value::as_str)
            && !text.is_empty()
        {
            content.push(ContentPart::text(text));
        }
        if let Some(tcs) = msg.get("tool_calls").and_then(Value::as_array) {
            for (idx, tc) in tcs.iter().enumerate() {
                if let Some(func) = tc.get("function").and_then(Value::as_object) {
                    has_tool_calls = true;
                    let name = func
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    let id = tc
                        .get("id")
                        .and_then(Value::as_str)
                        .map(ToString::to_string)
                        .unwrap_or_else(|| format!("call_ollama_{idx}"));
                    let input = parse_json_arguments(func.get("arguments"));
                    content.push(ContentPart::ToolUse { id, name, input });
                }
            }
        }
    }

    let finish_reason = if has_tool_calls {
        Some(FinishReason::ToolCalls)
    } else {
        match obj.get("done_reason").and_then(Value::as_str) {
            Some("length") => Some(FinishReason::Length),
            Some("stop") | None => Some(FinishReason::Stop),
            Some(_) => Some(FinishReason::Unknown),
        }
    };

    let input_tokens = obj
        .get("prompt_eval_count")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let output_tokens = obj.get("eval_count").and_then(Value::as_u64).unwrap_or(0);
    let usage = TokenUsage {
        input_tokens,
        output_tokens,
        total_tokens: input_tokens.saturating_add(output_tokens),
        ..Default::default()
    };

    Ok(CanonicalResponse {
        id: format!("ollama_{}", Uuid::new_v4().simple()),
        model,
        content,
        finish_reason,
        usage,
        created_at: Some(Utc::now().timestamp()),
        extra: IndexMap::new(),
    })
}

// ── Emit Client Response ──────────────────────────────────────────────────────

/// Emit a `CanonicalResponse` as client-native JSON, applying optional CCR response-model rewriting.
pub fn emit_client_response(
    format: WireFormat,
    resp: &CanonicalResponse,
    client_model_override: Option<&str>,
) -> UrResult<Value> {
    let model = client_model_override
        .filter(|m| !m.is_empty())
        .unwrap_or(&resp.model);

    match format {
        WireFormat::AnthropicMessages => Ok(emit_anthropic_response(resp, model)),
        WireFormat::OpenAiResponses | WireFormat::Codex => Ok(emit_responses_response(resp, model)),
        WireFormat::Gemini
        | WireFormat::GeminiCli
        | WireFormat::Vertex
        | WireFormat::Antigravity => Ok(emit_gemini_response(resp, model)),
        WireFormat::Ollama => Ok(emit_ollama_response(resp, model)),
        WireFormat::OpenAiChat
        | WireFormat::Kiro
        | WireFormat::Cursor
        | WireFormat::Clova
        | WireFormat::WebSession
        | WireFormat::CustomJson => Ok(emit_openai_chat_response(resp, model)),
    }
}

fn emit_anthropic_response(resp: &CanonicalResponse, model: &str) -> Value {
    let mut blocks = Vec::new();
    for part in &resp.content {
        match part {
            ContentPart::Thinking { text, signature } => {
                if text.is_empty()
                    && let Some(sig) = signature
                {
                    blocks.push(json!({ "type": "redacted_thinking", "data": sig }));
                } else {
                    let mut b = json!({ "type": "thinking", "thinking": text });
                    if let Some(sig) = signature {
                        b["signature"] = json!(sig);
                    }
                    blocks.push(b);
                }
            }
            ContentPart::Text { text, .. } => {
                blocks.push(json!({ "type": "text", "text": text }));
            }
            ContentPart::ToolUse { id, name, input } => {
                blocks.push(json!({
                    "type": "tool_use",
                    "id": id,
                    "name": name,
                    "input": input
                }));
            }
            _ => {}
        }
    }

    let stop_reason = match resp.finish_reason {
        Some(FinishReason::ToolCalls) => "tool_use",
        Some(FinishReason::Length) => "max_tokens",
        Some(FinishReason::ContentFilter) => "refusal",
        _ => {
            if resp.has_tool_calls() {
                "tool_use"
            } else {
                "end_turn"
            }
        }
    };

    let mut usage = json!({
        "input_tokens": resp.usage.input_tokens,
        "output_tokens": resp.usage.output_tokens,
    });
    if resp.usage.cache_read_tokens > 0 {
        usage["cache_read_input_tokens"] = json!(resp.usage.cache_read_tokens);
    }
    if resp.usage.cache_write_tokens > 0 {
        usage["cache_creation_input_tokens"] = json!(resp.usage.cache_write_tokens);
    }

    json!({
        "id": resp.id,
        "type": "message",
        "role": "assistant",
        "model": model,
        "content": blocks,
        "stop_reason": stop_reason,
        "stop_sequence": Value::Null,
        "usage": usage,
    })
}

fn emit_openai_chat_response(resp: &CanonicalResponse, model: &str) -> Value {
    let mut message = Map::new();
    message.insert("role".to_string(), json!("assistant"));

    let text = resp.text();
    let thinking = resp.thinking_text();

    let mut tool_calls = Vec::new();
    for part in &resp.content {
        if let ContentPart::ToolUse { id, name, input } = part {
            let args_str = if let Some(s) = input.as_str() {
                s.to_string()
            } else {
                serde_json::to_string(input).unwrap_or_else(|_| "{}".to_string())
            };
            tool_calls.push(json!({
                "id": id,
                "type": "function",
                "function": {
                    "name": name,
                    "arguments": args_str
                }
            }));
        }
    }

    if text.is_empty() && !tool_calls.is_empty() {
        message.insert("content".to_string(), Value::Null);
    } else {
        message.insert("content".to_string(), json!(text));
    }

    if let Some(thought) = thinking {
        message.insert("reasoning_content".to_string(), json!(thought));
    }

    if !tool_calls.is_empty() {
        message.insert("tool_calls".to_string(), Value::Array(tool_calls));
    }

    let finish_reason = match resp.finish_reason {
        Some(FinishReason::Length) => "length",
        Some(FinishReason::ToolCalls) => "tool_calls",
        Some(FinishReason::ContentFilter) => "content_filter",
        _ => {
            if resp.has_tool_calls() {
                "tool_calls"
            } else {
                "stop"
            }
        }
    };

    let mut usage = json!({
        "prompt_tokens": resp.usage.input_tokens,
        "completion_tokens": resp.usage.output_tokens,
        "total_tokens": resp.usage.effective_total(),
    });
    if resp.usage.cache_read_tokens > 0 {
        usage["prompt_tokens_details"] = json!({
            "cached_tokens": resp.usage.cache_read_tokens
        });
    }
    if resp.usage.reasoning_tokens > 0 {
        usage["completion_tokens_details"] = json!({
            "reasoning_tokens": resp.usage.reasoning_tokens
        });
    }

    json!({
        "id": resp.id,
        "object": "chat.completion",
        "created": resp.created_at.unwrap_or_else(|| Utc::now().timestamp()),
        "model": model,
        "choices": [
            {
                "index": 0,
                "message": Value::Object(message),
                "finish_reason": finish_reason
            }
        ],
        "usage": usage,
    })
}

fn emit_responses_response(resp: &CanonicalResponse, model: &str) -> Value {
    let mut output = Vec::new();
    let mut text_parts = Vec::new();

    for part in &resp.content {
        match part {
            ContentPart::Thinking { text, signature } => {
                let mut r = Map::new();
                r.insert("type".to_string(), json!("reasoning"));
                r.insert(
                    "summary".to_string(),
                    json!([{ "type": "summary_text", "text": text }]),
                );
                if let Some(sig) = signature {
                    r.insert("encrypted_content".to_string(), json!(sig));
                }
                output.push(Value::Object(r));
            }
            ContentPart::Text { text, .. } => {
                text_parts.push(json!({
                    "type": "output_text",
                    "text": text,
                    "annotations": []
                }));
            }
            ContentPart::ToolUse { id, name, input } => {
                if !text_parts.is_empty() {
                    output.push(json!({
                        "type": "message",
                        "role": "assistant",
                        "status": "completed",
                        "content": std::mem::take(&mut text_parts)
                    }));
                }
                let args = if let Some(s) = input.as_str() {
                    s.to_string()
                } else {
                    serde_json::to_string(input).unwrap_or_else(|_| "{}".to_string())
                };
                output.push(json!({
                    "type": "function_call",
                    "id": id,
                    "call_id": id,
                    "name": name,
                    "arguments": args,
                    "status": "completed"
                }));
            }
            _ => {}
        }
    }

    if !text_parts.is_empty() {
        output.push(json!({
            "type": "message",
            "role": "assistant",
            "status": "completed",
            "content": text_parts
        }));
    }

    let status = match resp.finish_reason {
        Some(FinishReason::Length | FinishReason::ContentFilter) => "incomplete",
        Some(FinishReason::Error) => "failed",
        _ => "completed",
    };

    let mut usage = json!({
        "input_tokens": resp.usage.input_tokens,
        "output_tokens": resp.usage.output_tokens,
        "total_tokens": resp.usage.effective_total(),
    });
    if resp.usage.cache_read_tokens > 0 {
        usage["input_tokens_details"] = json!({ "cached_tokens": resp.usage.cache_read_tokens });
    }
    if resp.usage.reasoning_tokens > 0 {
        usage["output_tokens_details"] = json!({ "reasoning_tokens": resp.usage.reasoning_tokens });
    }

    json!({
        "id": resp.id,
        "object": "response",
        "created_at": resp.created_at.unwrap_or_else(|| Utc::now().timestamp()),
        "status": status,
        "model": model,
        "output": output,
        "usage": usage,
    })
}

fn emit_gemini_response(resp: &CanonicalResponse, model: &str) -> Value {
    let mut parts = Vec::new();
    for part in &resp.content {
        match part {
            ContentPart::Thinking { text, signature } => {
                let mut p = json!({ "text": text, "thought": true });
                if let Some(sig) = signature {
                    p["thoughtSignature"] = json!(sig);
                }
                parts.push(p);
            }
            ContentPart::Text { text, .. } => {
                parts.push(json!({ "text": text }));
            }
            ContentPart::ToolUse { id, name, input } => {
                let mut fc = json!({ "name": name, "args": input });
                if !id.is_empty() {
                    fc["id"] = json!(id);
                }
                parts.push(json!({ "functionCall": fc }));
            }
            _ => {}
        }
    }

    let finish_reason = match resp.finish_reason {
        Some(FinishReason::Length) => "MAX_TOKENS",
        Some(FinishReason::ContentFilter) => "SAFETY",
        _ => "STOP",
    };

    let mut usage = json!({
        "promptTokenCount": resp.usage.input_tokens,
        "candidatesTokenCount": resp.usage.output_tokens,
        "totalTokenCount": resp.usage.effective_total(),
    });
    if resp.usage.cache_read_tokens > 0 {
        usage["cachedContentTokenCount"] = json!(resp.usage.cache_read_tokens);
    }
    if resp.usage.reasoning_tokens > 0 {
        usage["thoughtsTokenCount"] = json!(resp.usage.reasoning_tokens);
    }

    json!({
        "responseId": resp.id,
        "modelVersion": model,
        "candidates": [
            {
                "content": {
                    "role": "model",
                    "parts": parts
                },
                "finishReason": finish_reason,
                "index": 0
            }
        ],
        "usageMetadata": usage,
    })
}

fn emit_ollama_response(resp: &CanonicalResponse, model: &str) -> Value {
    let created = resp
        .created_at
        .and_then(|ts| Utc.timestamp_opt(ts, 0).single())
        .unwrap_or_else(Utc::now)
        .to_rfc3339();

    let mut msg = Map::new();
    msg.insert("role".to_string(), json!("assistant"));
    msg.insert("content".to_string(), json!(resp.text()));
    if let Some(thought) = resp.thinking_text() {
        msg.insert("thinking".to_string(), json!(thought));
    }

    let tool_calls: Vec<Value> = resp
        .content
        .iter()
        .filter_map(|p| match p {
            ContentPart::ToolUse { id, name, input } => Some(json!({
                "id": id,
                "function": {
                    "name": name,
                    "arguments": input
                }
            })),
            _ => None,
        })
        .collect();
    if !tool_calls.is_empty() {
        msg.insert("tool_calls".to_string(), Value::Array(tool_calls));
    }

    let done_reason = match resp.finish_reason {
        Some(FinishReason::Length) => "length",
        _ => "stop",
    };

    json!({
        "model": model,
        "created_at": created,
        "message": Value::Object(msg),
        "done": true,
        "done_reason": done_reason,
        "prompt_eval_count": resp.usage.input_tokens,
        "eval_count": resp.usage.output_tokens,
    })
}

// ── Shared Usage & Finish-Reason Normalizers (reused by sse.rs) ──────────────

pub(crate) fn parse_anthropic_usage(val: &Value) -> TokenUsage {
    let Some(obj) = val.as_object() else {
        return TokenUsage::default();
    };
    let input_tokens = obj.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
    let output_tokens = obj
        .get("output_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cache_read_tokens = obj
        .get("cache_read_input_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cache_write_tokens = obj
        .get("cache_creation_input_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let total_tokens = input_tokens
        .saturating_add(output_tokens)
        .saturating_add(cache_read_tokens)
        .saturating_add(cache_write_tokens);
    TokenUsage {
        input_tokens,
        output_tokens,
        cache_read_tokens,
        cache_write_tokens,
        reasoning_tokens: 0,
        total_tokens,
    }
}

pub(crate) fn parse_openai_usage(val: &Value) -> TokenUsage {
    let Some(obj) = val.as_object() else {
        return TokenUsage::default();
    };
    let input_tokens = obj
        .get("prompt_tokens")
        .or_else(|| obj.get("input_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let output_tokens = obj
        .get("completion_tokens")
        .or_else(|| obj.get("output_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);

    // Normalize DeepSeek `prompt_cache_hit_tokens`, OpenAI `prompt_tokens_details.cached_tokens`,
    // and Anthropic-style `cache_read_input_tokens`.
    let deepseek_cache_hit = obj
        .get("prompt_cache_hit_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let openai_cached = obj
        .get("prompt_tokens_details")
        .and_then(|d| d.get("cached_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let anthropic_cached = obj
        .get("cache_read_input_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cache_read_tokens = deepseek_cache_hit.max(openai_cached).max(anthropic_cached);

    let cache_write_tokens = obj
        .get("cache_creation_input_tokens")
        .or_else(|| {
            obj.get("prompt_tokens_details")
                .and_then(|d| d.get("cache_write_tokens"))
        })
        .and_then(Value::as_u64)
        .unwrap_or(0);

    let reasoning_tokens = obj
        .get("completion_tokens_details")
        .and_then(|d| d.get("reasoning_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);

    let total_tokens = obj
        .get("total_tokens")
        .and_then(Value::as_u64)
        .unwrap_or_else(|| input_tokens.saturating_add(output_tokens));

    TokenUsage {
        input_tokens,
        output_tokens,
        cache_read_tokens,
        cache_write_tokens,
        reasoning_tokens,
        total_tokens,
    }
}

pub(crate) fn parse_responses_usage(val: &Value) -> TokenUsage {
    let Some(obj) = val.as_object() else {
        return TokenUsage::default();
    };
    let input_tokens = obj.get("input_tokens").and_then(Value::as_u64).unwrap_or(0);
    let output_tokens = obj
        .get("output_tokens")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cache_read_tokens = obj
        .get("input_tokens_details")
        .and_then(|d| d.get("cached_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let reasoning_tokens = obj
        .get("output_tokens_details")
        .and_then(|d| d.get("reasoning_tokens"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let total_tokens = obj
        .get("total_tokens")
        .and_then(Value::as_u64)
        .unwrap_or_else(|| input_tokens.saturating_add(output_tokens));

    TokenUsage {
        input_tokens,
        output_tokens,
        cache_read_tokens,
        cache_write_tokens: 0,
        reasoning_tokens,
        total_tokens,
    }
}

pub(crate) fn parse_gemini_usage(val: &Value) -> TokenUsage {
    let Some(obj) = val.as_object() else {
        return TokenUsage::default();
    };
    let input_tokens = obj
        .get("promptTokenCount")
        .or_else(|| obj.get("prompt_token_count"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let output_tokens = obj
        .get("candidatesTokenCount")
        .or_else(|| obj.get("candidates_token_count"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let cache_read_tokens = obj
        .get("cachedContentTokenCount")
        .or_else(|| obj.get("cached_content_token_count"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let reasoning_tokens = obj
        .get("thoughtsTokenCount")
        .or_else(|| obj.get("thoughts_token_count"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let total_tokens = obj
        .get("totalTokenCount")
        .or_else(|| obj.get("total_token_count"))
        .and_then(Value::as_u64)
        .unwrap_or_else(|| input_tokens.saturating_add(output_tokens));

    TokenUsage {
        input_tokens,
        output_tokens,
        cache_read_tokens,
        cache_write_tokens: 0,
        reasoning_tokens,
        total_tokens,
    }
}

pub(crate) fn map_anthropic_stop_reason(reason: &str) -> FinishReason {
    match reason {
        "end_turn" | "stop_sequence" => FinishReason::Stop,
        "max_tokens" | "model_context_window_exceeded" => FinishReason::Length,
        "tool_use" => FinishReason::ToolCalls,
        "refusal" => FinishReason::ContentFilter,
        _ => FinishReason::Unknown,
    }
}

pub(crate) fn map_openai_finish_reason(reason: &str) -> FinishReason {
    match reason {
        "stop" => FinishReason::Stop,
        "length" => FinishReason::Length,
        "tool_calls" | "function_call" => FinishReason::ToolCalls,
        "content_filter" => FinishReason::ContentFilter,
        _ => FinishReason::Unknown,
    }
}

pub(crate) fn map_gemini_finish_reason(reason: &str) -> FinishReason {
    match reason {
        "STOP" => FinishReason::Stop,
        "MAX_TOKENS" => FinishReason::Length,
        "SAFETY" | "RECITATION" | "PROHIBITED_CONTENT" | "BLOCKLIST" | "SPII" => {
            FinishReason::ContentFilter
        }
        _ => FinishReason::Unknown,
    }
}
