//! Inbound wire-format parsers converting client JSON payloads into `ur_core::CanonicalRequest`.
//!
//! Supports Anthropic Messages, OpenAI Chat Completions, OpenAI Responses (and Codex),
//! Google Gemini (including Gemini CLI / Vertex / Antigravity wrappers), and Ollama Chat.

use std::str::FromStr;

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD};
use serde_json::{Map, Value, json};
use ur_core::{
    CacheControl, CanonicalMessage, CanonicalRequest, CanonicalRole, CanonicalTool, ContentPart,
    ResponseFormat, ThinkingConfig, ThinkingLevel, ToolChoice, UrError, UrResult, WireFormat,
};

/// Dispatch an incoming client JSON payload to the appropriate wire-format parser.
pub fn parse_inbound(
    format: WireFormat,
    body: &Value,
    model_hint: Option<&str>,
) -> UrResult<CanonicalRequest> {
    let mut req = match format {
        WireFormat::AnthropicMessages => parse_anthropic_messages(body)?,
        WireFormat::OpenAiChat
        | WireFormat::Kiro
        | WireFormat::Cursor
        | WireFormat::Clova
        | WireFormat::WebSession => parse_openai_chat(body)?,
        WireFormat::OpenAiResponses | WireFormat::Codex => parse_openai_responses(body)?,
        WireFormat::Gemini
        | WireFormat::GeminiCli
        | WireFormat::Vertex
        | WireFormat::Antigravity => {
            let model = model_hint
                .filter(|m| !m.is_empty())
                .or_else(|| body.get("model").and_then(Value::as_str))
                .unwrap_or("");
            parse_gemini(body, model)?
        }
        WireFormat::Ollama => parse_ollama_chat(body)?,
        WireFormat::CustomJson => auto_detect_and_parse(body, model_hint)?,
    };

    if req.model.is_empty()
        && let Some(hint) = model_hint.filter(|m| !m.is_empty())
    {
        req.model = hint.to_string();
    }

    Ok(req)
}

fn auto_detect_and_parse(body: &Value, model_hint: Option<&str>) -> UrResult<CanonicalRequest> {
    let Some(obj) = body.as_object() else {
        return Err(UrError::validation("request body must be a JSON object"));
    };

    if obj.contains_key("contents")
        || obj.contains_key("systemInstruction")
        || obj.get("request").and_then(|v| v.get("contents")).is_some()
    {
        let model = model_hint
            .filter(|m| !m.is_empty())
            .or_else(|| obj.get("model").and_then(Value::as_str))
            .unwrap_or("");
        return parse_gemini(body, model);
    }

    if obj.contains_key("input") && !obj.contains_key("messages") {
        return parse_openai_responses(body);
    }

    if obj.contains_key("system") || obj.contains_key("anthropic_version") {
        return parse_anthropic_messages(body);
    }

    if obj.contains_key("options") && obj.contains_key("messages") {
        return parse_ollama_chat(body);
    }

    parse_openai_chat(body)
}

// ── Anthropic Messages API ────────────────────────────────────────────────────

/// Parse an Anthropic `/v1/messages` request payload into `CanonicalRequest`.
pub fn parse_anthropic_messages(body: &Value) -> UrResult<CanonicalRequest> {
    let obj = body
        .as_object()
        .ok_or_else(|| UrError::validation("Anthropic request body must be a JSON object"))?;

    let mut req = CanonicalRequest {
        model: extract_optional_str(obj, "model")?.unwrap_or_default(),
        max_tokens: extract_u32(obj, "max_tokens"),
        temperature: obj.get("temperature").and_then(Value::as_f64),
        top_p: obj.get("top_p").and_then(Value::as_f64),
        top_k: extract_u32(obj, "top_k"),
        stream: obj.get("stream").and_then(Value::as_bool).unwrap_or(false),
        ..Default::default()
    };

    if let Some(stops) = obj.get("stop_sequences").and_then(Value::as_array) {
        req.stop_sequences = stops
            .iter()
            .filter_map(Value::as_str)
            .map(ToString::to_string)
            .collect();
    }

    // System prompt: string or array of text content blocks (with optional cache_control)
    if let Some(sys) = obj.get("system") {
        match sys {
            Value::String(s) if !s.is_empty() => {
                req.system = Some(s.clone());
            }
            Value::Array(blocks) => {
                let mut parts = Vec::with_capacity(blocks.len());
                for block in blocks {
                    if let Some(s) = block.as_str() {
                        parts.push(ContentPart::text(s));
                    } else if let Some(bobj) = block.as_object() {
                        let text = bobj
                            .get("text")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string();
                        let cache_control = parse_cache_control(bobj.get("cache_control"));
                        parts.push(ContentPart::Text {
                            text,
                            cache_control,
                        });
                    }
                }
                if !parts.is_empty() {
                    req.system_parts = parts;
                }
            }
            _ => {}
        }
    }

    // Messages
    if let Some(messages) = obj.get("messages").and_then(Value::as_array) {
        for raw_msg in messages {
            parse_anthropic_message(raw_msg, &mut req.messages)?;
        }
    }

    // Tools
    if let Some(tools) = obj.get("tools").and_then(Value::as_array) {
        for raw_tool in tools {
            let Some(tobj) = raw_tool.as_object() else {
                continue;
            };
            let tool_type = tobj
                .get("type")
                .and_then(Value::as_str)
                .map(ToString::to_string);
            let name = tobj
                .get("name")
                .and_then(Value::as_str)
                .or(tool_type.as_deref())
                .unwrap_or("tool")
                .to_string();
            let description = tobj
                .get("description")
                .and_then(Value::as_str)
                .map(ToString::to_string);
            let input_schema = tobj
                .get("input_schema")
                .cloned()
                .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
            let cache_control = parse_cache_control(tobj.get("cache_control"));

            req.tools.push(CanonicalTool {
                name,
                description,
                input_schema,
                tool_type,
                cache_control,
            });
        }
    }

    // Tool choice
    if let Some(tc) = obj.get("tool_choice").and_then(Value::as_object) {
        let tc_type = tc.get("type").and_then(Value::as_str).unwrap_or("auto");
        req.tool_choice = match tc_type {
            "auto" => Some(ToolChoice::Auto),
            "any" => Some(ToolChoice::Required),
            "none" => Some(ToolChoice::None),
            "tool" => tc
                .get("name")
                .and_then(Value::as_str)
                .map(|n| ToolChoice::Tool {
                    name: n.to_string(),
                }),
            _ => None,
        };
        if let Some(disable_parallel) = tc.get("disable_parallel_tool_use") {
            req.extra_params.insert(
                "disable_parallel_tool_use".to_string(),
                disable_parallel.clone(),
            );
        }
    }

    // Thinking config (+ Claude 4.6 output_config.effort)
    let output_effort = obj
        .get("output_config")
        .and_then(|v| v.get("effort"))
        .and_then(Value::as_str)
        .map(ToString::to_string);

    if let Some(thinking_val) = obj.get("thinking").and_then(Value::as_object) {
        let t_type = thinking_val
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("enabled");
        let budget_tokens = extract_u32(thinking_val, "budget_tokens");
        req.thinking = match t_type {
            "disabled" => Some(ThinkingConfig {
                enabled: false,
                budget_tokens: None,
                effort: Some("none".to_string()),
            }),
            "adaptive" => Some(ThinkingConfig {
                enabled: true,
                budget_tokens,
                effort: output_effort.clone().or_else(|| Some("auto".to_string())),
            }),
            _ => Some(ThinkingConfig {
                enabled: true,
                budget_tokens,
                effort: output_effort.clone().or_else(|| {
                    budget_tokens.and_then(|b| {
                        ThinkingLevel::Budget(b)
                            .effort_str()
                            .map(ToString::to_string)
                    })
                }),
            }),
        };
    } else if let Some(effort) = output_effort {
        let enabled = !effort.eq_ignore_ascii_case("none") && !effort.eq_ignore_ascii_case("off");
        req.thinking = Some(ThinkingConfig {
            enabled,
            budget_tokens: effort_to_default_budget(&effort),
            effort: Some(effort),
        });
    }

    // Metadata
    if let Some(meta) = obj.get("metadata").and_then(Value::as_object) {
        for (k, v) in meta {
            if k == "user_id"
                && req.user.is_none()
                && let Some(uid) = v.as_str()
            {
                req.user = Some(uid.to_string());
            }
            req.metadata.insert(k.clone(), v.clone());
        }
    }

    // Preserve extra known Anthropic fields if present
    for key in ["service_tier", "container", "context_management"] {
        if let Some(v) = obj.get(key) {
            req.extra_params.insert(key.to_string(), v.clone());
        }
    }

    Ok(req)
}

fn parse_anthropic_message(raw: &Value, out: &mut Vec<CanonicalMessage>) -> UrResult<()> {
    let Some(obj) = raw.as_object() else {
        return Err(UrError::validation(
            "Anthropic message must be a JSON object",
        ));
    };

    let role_str = obj.get("role").and_then(Value::as_str).unwrap_or("user");
    let role = match role_str {
        "user" => CanonicalRole::User,
        "assistant" => CanonicalRole::Assistant,
        "system" => CanonicalRole::System,
        "developer" => CanonicalRole::Developer,
        other => {
            return Err(UrError::validation(format!(
                "unsupported Anthropic message role: '{other}'"
            )));
        }
    };

    let Some(content) = obj.get("content") else {
        out.push(CanonicalMessage {
            role,
            content: Vec::new(),
            name: None,
            tool_call_id: None,
        });
        return Ok(());
    };

    if let Some(text) = content.as_str() {
        out.push(CanonicalMessage {
            role,
            content: vec![ContentPart::text(text)],
            name: None,
            tool_call_id: None,
        });
        return Ok(());
    }

    let Some(blocks) = content.as_array() else {
        return Err(UrError::validation(
            "Anthropic message content must be a string or array",
        ));
    };

    let mut current_parts: Vec<ContentPart> = Vec::new();

    for block in blocks {
        if let Some(s) = block.as_str() {
            current_parts.push(ContentPart::text(s));
            continue;
        }
        let Some(bobj) = block.as_object() else {
            continue;
        };
        let btype = bobj.get("type").and_then(Value::as_str).unwrap_or("");
        match btype {
            "text" => {
                let text = bobj
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let cache_control = parse_cache_control(bobj.get("cache_control"));
                current_parts.push(ContentPart::Text {
                    text,
                    cache_control,
                });
            }
            "image" => {
                if let Some(img) = parse_anthropic_image_block(bobj) {
                    current_parts.push(img);
                }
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
                current_parts.push(ContentPart::Thinking { text, signature });
            }
            "redacted_thinking" => {
                let sig = bobj
                    .get("data")
                    .and_then(Value::as_str)
                    .map(ToString::to_string);
                current_parts.push(ContentPart::Thinking {
                    text: String::new(),
                    signature: sig,
                });
            }
            "tool_use" => {
                let id = bobj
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
                current_parts.push(ContentPart::ToolUse { id, name, input });
            }
            "tool_result" => {
                // Flush any preceding non-tool-result user content parts before emitting Tool message
                if !current_parts.is_empty() {
                    out.push(CanonicalMessage {
                        role,
                        content: std::mem::take(&mut current_parts),
                        name: None,
                        tool_call_id: None,
                    });
                }

                let tool_use_id = bobj
                    .get("tool_use_id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let is_error = bobj
                    .get("is_error")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);

                let (text_content, nested_images) =
                    parse_anthropic_tool_result_content(bobj.get("content"));

                let mut tool_parts = Vec::with_capacity(1 + nested_images.len() + 1);
                tool_parts.push(ContentPart::ToolResult {
                    tool_use_id: tool_use_id.clone(),
                    content: text_content,
                    is_error,
                });
                tool_parts.extend(nested_images);
                if let Some(cc) = parse_cache_control(bobj.get("cache_control")) {
                    tool_parts.push(ContentPart::CacheControl { control: cc });
                }

                out.push(CanonicalMessage {
                    role: CanonicalRole::Tool,
                    content: tool_parts,
                    name: None,
                    tool_call_id: Some(tool_use_id),
                });
            }
            "document" => {
                if let Some(source) = bobj.get("source").and_then(Value::as_object)
                    && source.get("type").and_then(Value::as_str) == Some("text")
                    && let Some(data) = source.get("data").and_then(Value::as_str)
                {
                    current_parts.push(ContentPart::text(data));
                }
            }
            _ => {
                if let Some(text) = bobj.get("text").and_then(Value::as_str) {
                    current_parts.push(ContentPart::text(text));
                }
            }
        }
    }

    if !current_parts.is_empty() {
        out.push(CanonicalMessage {
            role,
            content: current_parts,
            name: None,
            tool_call_id: None,
        });
    }

    Ok(())
}

fn parse_anthropic_image_block(bobj: &Map<String, Value>) -> Option<ContentPart> {
    let source = bobj.get("source").and_then(Value::as_object)?;
    match source.get("type").and_then(Value::as_str).unwrap_or("") {
        "base64" => {
            let media_type = source
                .get("media_type")
                .and_then(Value::as_str)
                .unwrap_or("image/png")
                .to_string();
            let data = source.get("data").and_then(Value::as_str)?.to_string();
            Some(ContentPart::ImageBase64 { media_type, data })
        }
        "url" => {
            let url = source.get("url").and_then(Value::as_str)?.to_string();
            Some(ContentPart::ImageUrl { url, detail: None })
        }
        _ => None,
    }
}

fn parse_anthropic_tool_result_content(val: Option<&Value>) -> (String, Vec<ContentPart>) {
    let Some(v) = val else {
        return (String::new(), Vec::new());
    };
    if let Some(s) = v.as_str() {
        return (s.to_string(), Vec::new());
    }
    let Some(items) = v.as_array() else {
        return (v.to_string(), Vec::new());
    };

    let mut texts = Vec::new();
    let mut images = Vec::new();

    for item in items {
        if let Some(s) = item.as_str() {
            texts.push(s.to_string());
            continue;
        }
        let Some(iobj) = item.as_object() else {
            continue;
        };
        match iobj.get("type").and_then(Value::as_str).unwrap_or("") {
            "text" => {
                if let Some(t) = iobj.get("text").and_then(Value::as_str) {
                    texts.push(t.to_string());
                }
            }
            "image" => {
                if let Some(img) = parse_anthropic_image_block(iobj) {
                    images.push(img);
                }
            }
            "image_url" => {
                if let Some(img) = parse_openai_image_url(iobj.get("image_url")) {
                    images.push(img);
                }
            }
            _ => {
                if let Some(t) = iobj.get("text").and_then(Value::as_str) {
                    texts.push(t.to_string());
                }
            }
        }
    }

    (texts.join("\n"), images)
}

// ── OpenAI Chat Completions API ───────────────────────────────────────────────

/// Parse an OpenAI `/v1/chat/completions` request payload into `CanonicalRequest`.
pub fn parse_openai_chat(body: &Value) -> UrResult<CanonicalRequest> {
    let obj = body
        .as_object()
        .ok_or_else(|| UrError::validation("OpenAI Chat request body must be a JSON object"))?;

    let mut req = CanonicalRequest {
        model: extract_optional_str(obj, "model")?.unwrap_or_default(),
        max_tokens: extract_u32(obj, "max_completion_tokens")
            .or_else(|| extract_u32(obj, "max_tokens")),
        temperature: obj.get("temperature").and_then(Value::as_f64),
        top_p: obj.get("top_p").and_then(Value::as_f64),
        top_k: extract_u32(obj, "top_k"),
        seed: obj.get("seed").and_then(Value::as_i64),
        user: obj
            .get("user")
            .and_then(Value::as_str)
            .map(ToString::to_string),
        stream: obj.get("stream").and_then(Value::as_bool).unwrap_or(false),
        ..Default::default()
    };

    // Stop sequences: string or string[]
    if let Some(stop) = obj.get("stop") {
        match stop {
            Value::String(s) => req.stop_sequences.push(s.clone()),
            Value::Array(arr) => {
                req.stop_sequences = arr
                    .iter()
                    .filter_map(Value::as_str)
                    .map(ToString::to_string)
                    .collect();
            }
            _ => {}
        }
    }

    // Messages
    if let Some(messages) = obj.get("messages").and_then(Value::as_array) {
        let mut seen_non_system = false;
        let mut leading_system_texts: Vec<String> = Vec::new();
        let mut leading_system_parts: Vec<ContentPart> = Vec::new();
        let mut leading_has_cache_control = false;

        for raw_msg in messages {
            let Some(mobj) = raw_msg.as_object() else {
                return Err(UrError::validation("OpenAI message must be a JSON object"));
            };
            let role_str = mobj.get("role").and_then(Value::as_str).unwrap_or("user");
            match role_str {
                "system" if !seen_non_system => {
                    let parts = parse_openai_content_parts(mobj.get("content"));
                    let has_cc = parts.iter().any(|p| {
                        matches!(
                            p,
                            ContentPart::Text {
                                cache_control: Some(_),
                                ..
                            }
                        )
                    });
                    if has_cc {
                        leading_has_cache_control = true;
                    }
                    for p in &parts {
                        if let ContentPart::Text { text, .. } = p {
                            leading_system_texts.push(text.clone());
                        }
                    }
                    leading_system_parts.extend(parts);
                }
                "system" => {
                    let parts = parse_openai_content_parts(mobj.get("content"));
                    req.messages.push(CanonicalMessage {
                        role: CanonicalRole::System,
                        content: parts,
                        name: mobj
                            .get("name")
                            .and_then(Value::as_str)
                            .map(ToString::to_string),
                        tool_call_id: None,
                    });
                }
                "developer" => {
                    seen_non_system = true;
                    let parts = parse_openai_content_parts(mobj.get("content"));
                    req.messages.push(CanonicalMessage {
                        role: CanonicalRole::Developer,
                        content: parts,
                        name: mobj
                            .get("name")
                            .and_then(Value::as_str)
                            .map(ToString::to_string),
                        tool_call_id: None,
                    });
                }
                "user" => {
                    seen_non_system = true;
                    let parts = parse_openai_content_parts(mobj.get("content"));
                    req.messages.push(CanonicalMessage {
                        role: CanonicalRole::User,
                        content: parts,
                        name: mobj
                            .get("name")
                            .and_then(Value::as_str)
                            .map(ToString::to_string),
                        tool_call_id: None,
                    });
                }
                "assistant" => {
                    seen_non_system = true;
                    let mut parts = Vec::new();

                    // Reasoning content (DeepSeek / OpenRouter / Qwen / GLM)
                    if let Some(reasoning) = mobj
                        .get("reasoning_content")
                        .or_else(|| mobj.get("reasoning"))
                        .and_then(Value::as_str)
                        && !reasoning.is_empty()
                    {
                        parts.push(ContentPart::thinking(reasoning, None));
                    }

                    parts.extend(parse_openai_content_parts(mobj.get("content")));

                    // Tool calls
                    if let Some(tcs) = mobj.get("tool_calls").and_then(Value::as_array) {
                        for (idx, tc) in tcs.iter().enumerate() {
                            let Some(tcobj) = tc.as_object() else {
                                continue;
                            };
                            let id = tcobj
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
                                parts.push(ContentPart::ToolUse { id, name, input });
                            }
                        }
                    } else if let Some(func) = mobj.get("function_call").and_then(Value::as_object)
                    {
                        let name = func
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string();
                        let input = parse_json_arguments(func.get("arguments"));
                        parts.push(ContentPart::ToolUse {
                            id: "call_legacy_0".to_string(),
                            name,
                            input,
                        });
                    }

                    req.messages.push(CanonicalMessage {
                        role: CanonicalRole::Assistant,
                        content: parts,
                        name: mobj
                            .get("name")
                            .and_then(Value::as_str)
                            .map(ToString::to_string),
                        tool_call_id: None,
                    });
                }
                "tool" | "function" => {
                    seen_non_system = true;
                    let tool_call_id = mobj
                        .get("tool_call_id")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    let name = mobj
                        .get("name")
                        .and_then(Value::as_str)
                        .map(ToString::to_string);

                    let raw_parts = parse_openai_content_parts(mobj.get("content"));
                    let mut text_chunks = Vec::new();
                    let mut extra_parts = Vec::new();
                    for p in raw_parts {
                        match p {
                            ContentPart::Text { text, .. } => text_chunks.push(text),
                            other => extra_parts.push(other),
                        }
                    }

                    let mut content = Vec::with_capacity(1 + extra_parts.len());
                    content.push(ContentPart::ToolResult {
                        tool_use_id: tool_call_id.clone(),
                        content: text_chunks.join("\n"),
                        is_error: false,
                    });
                    content.extend(extra_parts);

                    req.messages.push(CanonicalMessage {
                        role: CanonicalRole::Tool,
                        content,
                        name,
                        tool_call_id: if tool_call_id.is_empty() {
                            None
                        } else {
                            Some(tool_call_id)
                        },
                    });
                }
                other => {
                    return Err(UrError::validation(format!(
                        "unsupported OpenAI message role: '{other}'"
                    )));
                }
            }
        }

        if leading_has_cache_control || leading_system_parts.len() > 1 {
            req.system_parts = leading_system_parts;
        } else if !leading_system_texts.is_empty() {
            req.system = Some(leading_system_texts.join("\n\n"));
        }
    }

    // Tools
    if let Some(tools) = obj.get("tools").and_then(Value::as_array) {
        for raw_tool in tools {
            let Some(tobj) = raw_tool.as_object() else {
                continue;
            };
            let tool_type = tobj
                .get("type")
                .and_then(Value::as_str)
                .map(ToString::to_string);
            let cache_control = parse_cache_control(tobj.get("cache_control"));

            if let Some(func) = tobj.get("function").and_then(Value::as_object) {
                let name = func
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let description = func
                    .get("description")
                    .and_then(Value::as_str)
                    .map(ToString::to_string);
                let input_schema = func
                    .get("parameters")
                    .cloned()
                    .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
                req.tools.push(CanonicalTool {
                    name,
                    description,
                    input_schema,
                    tool_type: tool_type.or_else(|| Some("function".to_string())),
                    cache_control,
                });
            } else if let Some(name) = tobj.get("name").and_then(Value::as_str) {
                req.tools.push(CanonicalTool {
                    name: name.to_string(),
                    description: tobj
                        .get("description")
                        .and_then(Value::as_str)
                        .map(ToString::to_string),
                    input_schema: tobj
                        .get("parameters")
                        .or_else(|| tobj.get("input_schema"))
                        .cloned()
                        .unwrap_or_else(|| json!({ "type": "object", "properties": {} })),
                    tool_type,
                    cache_control,
                });
            }
        }
    }

    // Tool choice
    if let Some(tc) = obj.get("tool_choice") {
        req.tool_choice = parse_openai_tool_choice(tc);
    }

    // Thinking / reasoning parameters across OpenAI, OpenRouter, DeepSeek, Qwen, GLM
    req.thinking = parse_openai_thinking(obj);

    // Response format
    if let Some(rf) = obj.get("response_format").and_then(Value::as_object) {
        req.response_format = parse_openai_response_format(rf);
    }

    // Metadata
    if let Some(meta) = obj.get("metadata").and_then(Value::as_object) {
        for (k, v) in meta {
            req.metadata.insert(k.clone(), v.clone());
        }
    }

    // Preserve extra OpenAI Chat parameters
    for key in [
        "stream_options",
        "presence_penalty",
        "frequency_penalty",
        "logit_bias",
        "logprobs",
        "top_logprobs",
        "parallel_tool_calls",
        "service_tier",
        "n",
        "modalities",
        "prediction",
        "store",
        "web_search_options",
    ] {
        if let Some(v) = obj.get(key) {
            req.extra_params.insert(key.to_string(), v.clone());
        }
    }

    Ok(req)
}

fn parse_openai_content_parts(content: Option<&Value>) -> Vec<ContentPart> {
    let Some(val) = content else {
        return Vec::new();
    };
    if val.is_null() {
        return Vec::new();
    }
    if let Some(s) = val.as_str() {
        return if s.is_empty() {
            Vec::new()
        } else {
            vec![ContentPart::text(s)]
        };
    }
    let Some(arr) = val.as_array() else {
        return Vec::new();
    };

    let mut parts = Vec::with_capacity(arr.len());
    for item in arr {
        if let Some(s) = item.as_str() {
            parts.push(ContentPart::text(s));
            continue;
        }
        let Some(iobj) = item.as_object() else {
            continue;
        };
        let itype = iobj.get("type").and_then(Value::as_str).unwrap_or("");
        match itype {
            "text" | "input_text" | "output_text" => {
                let text = iobj
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let cache_control = parse_cache_control(iobj.get("cache_control"));
                parts.push(ContentPart::Text {
                    text,
                    cache_control,
                });
            }
            "image_url" | "input_image" => {
                if let Some(img) =
                    parse_openai_image_url(iobj.get("image_url").or_else(|| iobj.get("url")))
                {
                    parts.push(img);
                }
            }
            "thinking" => {
                let text = iobj
                    .get("thinking")
                    .or_else(|| iobj.get("text"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let signature = iobj
                    .get("signature")
                    .and_then(Value::as_str)
                    .map(ToString::to_string);
                parts.push(ContentPart::Thinking { text, signature });
            }
            "refusal" => {
                if let Some(r) = iobj.get("refusal").and_then(Value::as_str) {
                    parts.push(ContentPart::text(r));
                }
            }
            _ => {
                if let Some(t) = iobj.get("text").and_then(Value::as_str) {
                    parts.push(ContentPart::text(t));
                }
            }
        }
    }
    parts
}

fn parse_openai_image_url(val: Option<&Value>) -> Option<ContentPart> {
    let v = val?;
    let (url, detail) = match v {
        Value::String(s) => (s.as_str(), None),
        Value::Object(obj) => {
            let url = obj.get("url").and_then(Value::as_str)?;
            let detail = obj
                .get("detail")
                .and_then(Value::as_str)
                .map(ToString::to_string);
            (url, detail)
        }
        _ => return None,
    };

    if detail.is_none()
        && let Some((media_type, data)) = parse_data_uri(url)
    {
        return Some(ContentPart::ImageBase64 { media_type, data });
    }

    Some(ContentPart::ImageUrl {
        url: url.to_string(),
        detail,
    })
}

fn parse_openai_tool_choice(val: &Value) -> Option<ToolChoice> {
    if let Some(s) = val.as_str() {
        return match s {
            "auto" => Some(ToolChoice::Auto),
            "none" => Some(ToolChoice::None),
            "required" => Some(ToolChoice::Required),
            _ => None,
        };
    }
    let obj = val.as_object()?;
    if let Some(name) = obj
        .get("function")
        .and_then(|f| f.get("name"))
        .and_then(Value::as_str)
        .or_else(|| obj.get("name").and_then(Value::as_str))
    {
        return Some(ToolChoice::Tool {
            name: name.to_string(),
        });
    }
    None
}

fn parse_openai_thinking(obj: &Map<String, Value>) -> Option<ThinkingConfig> {
    if let Some(effort) = obj.get("reasoning_effort").and_then(Value::as_str) {
        let enabled = !effort.eq_ignore_ascii_case("none") && !effort.eq_ignore_ascii_case("off");
        return Some(ThinkingConfig {
            enabled,
            budget_tokens: effort_to_default_budget(effort),
            effort: Some(effort.to_string()),
        });
    }

    if let Some(reasoning) = obj.get("reasoning").and_then(Value::as_object) {
        let effort = reasoning
            .get("effort")
            .and_then(Value::as_str)
            .map(ToString::to_string);
        let budget = extract_u32(reasoning, "max_tokens");
        let explicit_enabled = reasoning.get("enabled").and_then(Value::as_bool);
        let enabled = explicit_enabled.unwrap_or_else(|| {
            effort
                .as_deref()
                .map(|e| !e.eq_ignore_ascii_case("none") && !e.eq_ignore_ascii_case("off"))
                .unwrap_or(budget.is_some_and(|b| b > 0))
        });
        return Some(ThinkingConfig {
            enabled,
            budget_tokens: budget.or_else(|| effort.as_deref().and_then(effort_to_default_budget)),
            effort,
        });
    }

    if let Some(thinking) = obj.get("thinking").and_then(Value::as_object) {
        let t_type = thinking
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("enabled");
        let enabled = t_type != "disabled";
        let budget = extract_u32(thinking, "budget_tokens");
        return Some(ThinkingConfig {
            enabled,
            budget_tokens: budget,
            effort: if enabled {
                budget.and_then(|b| {
                    ThinkingLevel::Budget(b)
                        .effort_str()
                        .map(ToString::to_string)
                })
            } else {
                Some("none".to_string())
            },
        });
    }

    if let Some(enabled) = obj.get("enable_thinking").and_then(Value::as_bool) {
        let budget = extract_u32(obj, "thinking_budget");
        return Some(ThinkingConfig {
            enabled,
            budget_tokens: budget,
            effort: if enabled {
                budget.and_then(|b| {
                    ThinkingLevel::Budget(b)
                        .effort_str()
                        .map(ToString::to_string)
                })
            } else {
                Some("none".to_string())
            },
        });
    }

    None
}

fn parse_openai_response_format(rf: &Map<String, Value>) -> Option<ResponseFormat> {
    match rf.get("type").and_then(Value::as_str).unwrap_or("") {
        "text" => Some(ResponseFormat::Text),
        "json_object" => Some(ResponseFormat::JsonObject),
        "json_schema" => {
            let js = rf
                .get("json_schema")
                .and_then(Value::as_object)
                .unwrap_or(rf);
            let name = js
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or("response")
                .to_string();
            let description = js
                .get("description")
                .and_then(Value::as_str)
                .map(ToString::to_string);
            let schema = js.get("schema").cloned().unwrap_or_else(|| json!({}));
            let strict = js.get("strict").and_then(Value::as_bool).unwrap_or(false);
            Some(ResponseFormat::JsonSchema {
                name,
                description,
                schema,
                strict,
            })
        }
        _ => None,
    }
}

// ── OpenAI Responses API ──────────────────────────────────────────────────────

/// Parse an OpenAI `/v1/responses` (and Codex) request payload into `CanonicalRequest`.
pub fn parse_openai_responses(body: &Value) -> UrResult<CanonicalRequest> {
    let obj = body
        .as_object()
        .ok_or_else(|| UrError::validation("OpenAI Responses body must be a JSON object"))?;

    let mut req = CanonicalRequest {
        model: extract_optional_str(obj, "model")?.unwrap_or_default(),
        system: obj
            .get("instructions")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string),
        max_tokens: extract_u32(obj, "max_output_tokens")
            .or_else(|| extract_u32(obj, "max_tokens")),
        temperature: obj.get("temperature").and_then(Value::as_f64),
        top_p: obj.get("top_p").and_then(Value::as_f64),
        user: obj
            .get("user")
            .and_then(Value::as_str)
            .map(ToString::to_string),
        stream: obj.get("stream").and_then(Value::as_bool).unwrap_or(false),
        ..Default::default()
    };

    // Input: string or array of items (message / reasoning / function_call / function_call_output)
    if let Some(input) = obj.get("input") {
        match input {
            Value::String(s) => {
                req.messages.push(CanonicalMessage::user(s));
            }
            Value::Array(items) => {
                for item in items {
                    parse_responses_input_item(item, &mut req)?;
                }
            }
            _ => {
                return Err(UrError::validation(
                    "OpenAI Responses 'input' must be a string or array",
                ));
            }
        }
    }

    // Reasoning config
    if let Some(reasoning) = obj.get("reasoning").and_then(Value::as_object) {
        let effort = reasoning
            .get("effort")
            .and_then(Value::as_str)
            .map(ToString::to_string);
        if let Some(summary) = reasoning.get("summary") {
            req.extra_params
                .insert("reasoning_summary".to_string(), summary.clone());
        }
        if let Some(eff) = effort {
            let enabled = !eff.eq_ignore_ascii_case("none") && !eff.eq_ignore_ascii_case("off");
            req.thinking = Some(ThinkingConfig {
                enabled,
                budget_tokens: effort_to_default_budget(&eff),
                effort: Some(eff),
            });
        }
    }

    // Tools (Responses API uses flat `{ type: "function", name, description, parameters, strict }`)
    if let Some(tools) = obj.get("tools").and_then(Value::as_array) {
        for raw_tool in tools {
            let Some(tobj) = raw_tool.as_object() else {
                continue;
            };
            let tool_type = tobj
                .get("type")
                .and_then(Value::as_str)
                .map(ToString::to_string);
            let func_obj = tobj
                .get("function")
                .and_then(Value::as_object)
                .unwrap_or(tobj);
            let name = func_obj
                .get("name")
                .and_then(Value::as_str)
                .or(tool_type.as_deref())
                .unwrap_or("tool")
                .to_string();
            let description = func_obj
                .get("description")
                .and_then(Value::as_str)
                .map(ToString::to_string);
            let input_schema = func_obj
                .get("parameters")
                .cloned()
                .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));

            req.tools.push(CanonicalTool {
                name,
                description,
                input_schema,
                tool_type,
                cache_control: None,
            });
        }
    }

    // Tool choice
    if let Some(tc) = obj.get("tool_choice") {
        req.tool_choice = parse_openai_tool_choice(tc);
    }

    // Structured output: `text.format`
    if let Some(fmt) = obj
        .get("text")
        .and_then(|t| t.get("format"))
        .and_then(Value::as_object)
    {
        req.response_format = parse_openai_response_format(fmt);
    }

    // Metadata
    if let Some(meta) = obj.get("metadata").and_then(Value::as_object) {
        for (k, v) in meta {
            req.metadata.insert(k.clone(), v.clone());
        }
    }

    // Extra params (including previous_response_id)
    for key in [
        "previous_response_id",
        "truncation",
        "store",
        "include",
        "parallel_tool_calls",
        "service_tier",
        "prompt_cache_key",
    ] {
        if let Some(v) = obj.get(key) {
            req.extra_params.insert(key.to_string(), v.clone());
        }
    }

    Ok(req)
}

fn parse_responses_input_item(item: &Value, req: &mut CanonicalRequest) -> UrResult<()> {
    if let Some(s) = item.as_str() {
        req.messages.push(CanonicalMessage::user(s));
        return Ok(());
    }
    let Some(obj) = item.as_object() else {
        return Ok(());
    };

    let item_type = obj.get("type").and_then(Value::as_str).unwrap_or("message");
    match item_type {
        "message" => {
            let role_str = obj.get("role").and_then(Value::as_str).unwrap_or("user");
            let parts = parse_responses_content(obj.get("content"));
            match role_str {
                "system" => {
                    let text: String = parts
                        .iter()
                        .filter_map(|p| match p {
                            ContentPart::Text { text, .. } => Some(text.as_str()),
                            _ => None,
                        })
                        .collect::<Vec<_>>()
                        .join("\n");
                    if !text.is_empty() {
                        match &mut req.system {
                            Some(existing) => {
                                existing.push_str("\n\n");
                                existing.push_str(&text);
                            }
                            None => req.system = Some(text),
                        }
                    }
                }
                "developer" => req.messages.push(CanonicalMessage {
                    role: CanonicalRole::Developer,
                    content: parts,
                    name: None,
                    tool_call_id: None,
                }),
                "assistant" => {
                    if let Some(last) = req.messages.last_mut()
                        && last.role == CanonicalRole::Assistant
                    {
                        last.content.extend(parts);
                    } else {
                        req.messages.push(CanonicalMessage {
                            role: CanonicalRole::Assistant,
                            content: parts,
                            name: None,
                            tool_call_id: None,
                        });
                    }
                }
                _ => req.messages.push(CanonicalMessage {
                    role: CanonicalRole::User,
                    content: parts,
                    name: None,
                    tool_call_id: None,
                }),
            }
        }
        "reasoning" => {
            let mut texts = Vec::new();
            for field in ["summary", "content"] {
                if let Some(arr) = obj.get(field).and_then(Value::as_array) {
                    for entry in arr {
                        if let Some(t) = entry.get("text").and_then(Value::as_str) {
                            texts.push(t.to_string());
                        }
                    }
                }
            }
            let signature = obj
                .get("encrypted_content")
                .and_then(Value::as_str)
                .map(ToString::to_string);
            let part = ContentPart::Thinking {
                text: texts.join("\n"),
                signature,
            };
            if let Some(last) = req.messages.last_mut()
                && last.role == CanonicalRole::Assistant
            {
                last.content.push(part);
            } else {
                req.messages.push(CanonicalMessage {
                    role: CanonicalRole::Assistant,
                    content: vec![part],
                    name: None,
                    tool_call_id: None,
                });
            }
        }
        "function_call" => {
            let id = obj
                .get("call_id")
                .or_else(|| obj.get("id"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let name = obj
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let input = parse_json_arguments(obj.get("arguments"));
            let part = ContentPart::ToolUse { id, name, input };
            if let Some(last) = req.messages.last_mut()
                && last.role == CanonicalRole::Assistant
            {
                last.content.push(part);
            } else {
                req.messages.push(CanonicalMessage {
                    role: CanonicalRole::Assistant,
                    content: vec![part],
                    name: None,
                    tool_call_id: None,
                });
            }
        }
        "function_call_output" => {
            let call_id = obj
                .get("call_id")
                .or_else(|| obj.get("id"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let (text, nested_images) = match obj.get("output") {
                Some(Value::String(s)) => (s.clone(), Vec::new()),
                Some(Value::Array(_)) => {
                    let parsed = parse_responses_content(obj.get("output"));
                    let mut texts = Vec::new();
                    let mut imgs = Vec::new();
                    for p in parsed {
                        match p {
                            ContentPart::Text { text, .. } => texts.push(text),
                            ContentPart::ImageBase64 { .. } | ContentPart::ImageUrl { .. } => {
                                imgs.push(p);
                            }
                            _ => {}
                        }
                    }
                    (texts.join("\n"), imgs)
                }
                Some(other) => (other.to_string(), Vec::new()),
                None => (String::new(), Vec::new()),
            };

            let mut content = Vec::with_capacity(1 + nested_images.len());
            content.push(ContentPart::ToolResult {
                tool_use_id: call_id.clone(),
                content: text,
                is_error: false,
            });
            content.extend(nested_images);

            req.messages.push(CanonicalMessage {
                role: CanonicalRole::Tool,
                content,
                name: None,
                tool_call_id: Some(call_id),
            });
        }
        _ => {
            // Fallback: treat objects with a `role` field as messages
            if obj.contains_key("role") {
                let parts = parse_responses_content(obj.get("content"));
                let role = match obj.get("role").and_then(Value::as_str).unwrap_or("user") {
                    "assistant" => CanonicalRole::Assistant,
                    "developer" => CanonicalRole::Developer,
                    "system" => CanonicalRole::System,
                    _ => CanonicalRole::User,
                };
                req.messages.push(CanonicalMessage {
                    role,
                    content: parts,
                    name: None,
                    tool_call_id: None,
                });
            }
        }
    }

    Ok(())
}

fn parse_responses_content(val: Option<&Value>) -> Vec<ContentPart> {
    let Some(v) = val else {
        return Vec::new();
    };
    if let Some(s) = v.as_str() {
        return vec![ContentPart::text(s)];
    }
    let Some(arr) = v.as_array() else {
        return Vec::new();
    };
    let mut parts = Vec::with_capacity(arr.len());
    for item in arr {
        let Some(iobj) = item.as_object() else {
            if let Some(s) = item.as_str() {
                parts.push(ContentPart::text(s));
            }
            continue;
        };
        let itype = iobj.get("type").and_then(Value::as_str).unwrap_or("");
        match itype {
            "input_text" | "output_text" | "text" => {
                let text = iobj
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                parts.push(ContentPart::text(text));
            }
            "input_image" | "image_url" => {
                let detail = iobj
                    .get("detail")
                    .and_then(Value::as_str)
                    .map(ToString::to_string);
                if let Some(url_val) = iobj.get("image_url").or_else(|| iobj.get("url")) {
                    if let Some(url) = url_val.as_str() {
                        if detail.is_none()
                            && let Some((media_type, data)) = parse_data_uri(url)
                        {
                            parts.push(ContentPart::ImageBase64 { media_type, data });
                        } else {
                            parts.push(ContentPart::ImageUrl {
                                url: url.to_string(),
                                detail,
                            });
                        }
                    } else if let Some(img) = parse_openai_image_url(Some(url_val)) {
                        parts.push(img);
                    }
                }
            }
            "refusal" => {
                if let Some(r) = iobj.get("refusal").and_then(Value::as_str) {
                    parts.push(ContentPart::text(r));
                }
            }
            _ => {
                if let Some(t) = iobj.get("text").and_then(Value::as_str) {
                    parts.push(ContentPart::text(t));
                }
            }
        }
    }
    parts
}

// ── Google Gemini API ─────────────────────────────────────────────────────────

/// Parse a Google Gemini `generateContent` / `streamGenerateContent` payload into `CanonicalRequest`.
///
/// Transparently handles both direct Gemini payloads and wrapped Gemini CLI / Antigravity envelopes
/// (`{ "model": "...", "request": { ... } }`).
pub fn parse_gemini(body: &Value, model: &str) -> UrResult<CanonicalRequest> {
    let outer = body
        .as_object()
        .ok_or_else(|| UrError::validation("Gemini request body must be a JSON object"))?;

    let obj = outer
        .get("request")
        .and_then(Value::as_object)
        .unwrap_or(outer);

    let resolved_model = if !model.is_empty() {
        model.to_string()
    } else {
        outer
            .get("model")
            .or_else(|| obj.get("model"))
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };

    let mut req = CanonicalRequest {
        model: resolved_model,
        ..Default::default()
    };

    // systemInstruction / system_instruction
    if let Some(sys) = obj
        .get("systemInstruction")
        .or_else(|| obj.get("system_instruction"))
    {
        if let Some(parts) = sys.get("parts").and_then(Value::as_array) {
            let texts: Vec<&str> = parts
                .iter()
                .filter_map(|p| p.get("text").and_then(Value::as_str))
                .collect();
            if !texts.is_empty() {
                req.system = Some(texts.join("\n"));
            }
        } else if let Some(s) = sys.as_str() {
            req.system = Some(s.to_string());
        }
    }

    // contents
    if let Some(contents) = obj.get("contents").and_then(Value::as_array) {
        let mut synthetic_call_seq = 0usize;
        for content in contents {
            let Some(cobj) = content.as_object() else {
                continue;
            };
            let role = match cobj.get("role").and_then(Value::as_str).unwrap_or("user") {
                "model" | "assistant" => CanonicalRole::Assistant,
                "function" | "tool" => CanonicalRole::Tool,
                "system" => CanonicalRole::System,
                _ => CanonicalRole::User,
            };

            let Some(parts) = cobj.get("parts").and_then(Value::as_array) else {
                continue;
            };

            let mut msg_parts = Vec::new();
            for part in parts {
                let Some(pobj) = part.as_object() else {
                    continue;
                };

                // Function response -> CanonicalRole::Tool message
                if let Some(fr) = pobj
                    .get("functionResponse")
                    .or_else(|| pobj.get("function_response"))
                    .and_then(Value::as_object)
                {
                    if !msg_parts.is_empty() {
                        req.messages.push(CanonicalMessage {
                            role,
                            content: std::mem::take(&mut msg_parts),
                            name: None,
                            tool_call_id: None,
                        });
                    }
                    let name = fr
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    let call_id = fr
                        .get("id")
                        .and_then(Value::as_str)
                        .map(ToString::to_string)
                        .unwrap_or_else(|| {
                            synthetic_call_seq += 1;
                            format!("call_{name}_{synthetic_call_seq}")
                        });
                    let (resp_str, is_error) = match fr.get("response") {
                        Some(Value::Object(robj)) => {
                            if let Some(err) = robj.get("error") {
                                let s = err
                                    .as_str()
                                    .map(ToString::to_string)
                                    .unwrap_or_else(|| err.to_string());
                                (s, true)
                            } else if let Some(res) = robj
                                .get("result")
                                .or_else(|| robj.get("output"))
                                .or_else(|| robj.get("content"))
                            {
                                let s = res
                                    .as_str()
                                    .map(ToString::to_string)
                                    .unwrap_or_else(|| res.to_string());
                                (s, false)
                            } else {
                                (Value::Object(robj.clone()).to_string(), false)
                            }
                        }
                        Some(Value::String(s)) => (s.clone(), false),
                        Some(other) => (other.to_string(), false),
                        None => (String::new(), false),
                    };

                    req.messages.push(CanonicalMessage {
                        role: CanonicalRole::Tool,
                        content: vec![ContentPart::ToolResult {
                            tool_use_id: call_id.clone(),
                            content: resp_str,
                            is_error,
                        }],
                        name: if name.is_empty() { None } else { Some(name) },
                        tool_call_id: Some(call_id),
                    });
                    continue;
                }

                // Function call
                if let Some(fc) = pobj
                    .get("functionCall")
                    .or_else(|| pobj.get("function_call"))
                    .and_then(Value::as_object)
                {
                    let name = fc
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    let id = fc
                        .get("id")
                        .and_then(Value::as_str)
                        .map(ToString::to_string)
                        .unwrap_or_else(|| {
                            synthetic_call_seq += 1;
                            format!("call_{name}_{synthetic_call_seq}")
                        });
                    let input = fc.get("args").cloned().unwrap_or_else(|| json!({}));
                    msg_parts.push(ContentPart::ToolUse { id, name, input });
                    continue;
                }

                // Inline base64 data
                if let Some(inline) = pobj
                    .get("inlineData")
                    .or_else(|| pobj.get("inline_data"))
                    .and_then(Value::as_object)
                {
                    let media_type = inline
                        .get("mimeType")
                        .or_else(|| inline.get("mime_type"))
                        .and_then(Value::as_str)
                        .unwrap_or("image/png")
                        .to_string();
                    if let Some(data) = inline.get("data").and_then(Value::as_str) {
                        msg_parts.push(ContentPart::ImageBase64 {
                            media_type,
                            data: data.to_string(),
                        });
                    }
                    continue;
                }

                // File URI data
                if let Some(file_data) = pobj
                    .get("fileData")
                    .or_else(|| pobj.get("file_data"))
                    .and_then(Value::as_object)
                    && let Some(uri) = file_data
                        .get("fileUri")
                        .or_else(|| file_data.get("file_uri"))
                        .and_then(Value::as_str)
                {
                    msg_parts.push(ContentPart::ImageUrl {
                        url: uri.to_string(),
                        detail: None,
                    });
                    continue;
                }

                // Thought / plain text
                if let Some(text) = pobj.get("text").and_then(Value::as_str) {
                    let is_thought = pobj
                        .get("thought")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    if is_thought {
                        let sig = pobj
                            .get("thoughtSignature")
                            .or_else(|| pobj.get("thought_signature"))
                            .and_then(Value::as_str)
                            .map(ToString::to_string);
                        msg_parts.push(ContentPart::Thinking {
                            text: text.to_string(),
                            signature: sig,
                        });
                    } else {
                        msg_parts.push(ContentPart::text(text));
                    }
                }
            }

            if !msg_parts.is_empty() {
                req.messages.push(CanonicalMessage {
                    role,
                    content: msg_parts,
                    name: None,
                    tool_call_id: None,
                });
            }
        }
    }

    // generationConfig / generation_config
    if let Some(gen_cfg) = obj
        .get("generationConfig")
        .or_else(|| obj.get("generation_config"))
        .and_then(Value::as_object)
    {
        req.max_tokens = extract_u32(gen_cfg, "maxOutputTokens")
            .or_else(|| extract_u32(gen_cfg, "max_output_tokens"));
        req.temperature = gen_cfg.get("temperature").and_then(Value::as_f64);
        req.top_p = gen_cfg
            .get("topP")
            .or_else(|| gen_cfg.get("top_p"))
            .and_then(Value::as_f64);
        req.top_k = extract_u32(gen_cfg, "topK").or_else(|| extract_u32(gen_cfg, "top_k"));
        req.seed = gen_cfg.get("seed").and_then(Value::as_i64);

        if let Some(stops) = gen_cfg
            .get("stopSequences")
            .or_else(|| gen_cfg.get("stop_sequences"))
            .and_then(Value::as_array)
        {
            req.stop_sequences = stops
                .iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect();
        }

        // Response format
        let mime = gen_cfg
            .get("responseMimeType")
            .or_else(|| gen_cfg.get("response_mime_type"))
            .and_then(Value::as_str);
        if mime == Some("application/json") {
            if let Some(schema) = gen_cfg
                .get("responseSchema")
                .or_else(|| gen_cfg.get("response_schema"))
                .or_else(|| gen_cfg.get("responseJsonSchema"))
            {
                req.response_format = Some(ResponseFormat::JsonSchema {
                    name: "response".to_string(),
                    description: None,
                    schema: schema.clone(),
                    strict: false,
                });
            } else {
                req.response_format = Some(ResponseFormat::JsonObject);
            }
        }

        // thinkingConfig / thinking_config
        if let Some(tc) = gen_cfg
            .get("thinkingConfig")
            .or_else(|| gen_cfg.get("thinking_config"))
            .and_then(Value::as_object)
        {
            req.thinking = Some(parse_gemini_thinking_config(tc));
        }
    } else if let Some(tc) = obj
        .get("thinkingConfig")
        .or_else(|| obj.get("thinking_config"))
        .and_then(Value::as_object)
    {
        req.thinking = Some(parse_gemini_thinking_config(tc));
    }

    // tools.functionDeclarations
    if let Some(tools) = obj.get("tools").and_then(Value::as_array) {
        for tool_container in tools {
            let Some(tobj) = tool_container.as_object() else {
                continue;
            };
            if let Some(decls) = tobj
                .get("functionDeclarations")
                .or_else(|| tobj.get("function_declarations"))
                .and_then(Value::as_array)
            {
                for decl in decls {
                    let Some(dobj) = decl.as_object() else {
                        continue;
                    };
                    let name = dobj
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    let description = dobj
                        .get("description")
                        .and_then(Value::as_str)
                        .map(ToString::to_string);
                    let input_schema = dobj
                        .get("parameters")
                        .or_else(|| dobj.get("parametersJsonSchema"))
                        .cloned()
                        .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
                    req.tools.push(CanonicalTool {
                        name,
                        description,
                        input_schema,
                        tool_type: Some("function".to_string()),
                        cache_control: None,
                    });
                }
            }
            if tobj.contains_key("googleSearch") || tobj.contains_key("google_search") {
                req.tools.push(CanonicalTool {
                    name: "google_search".to_string(),
                    description: None,
                    input_schema: json!({}),
                    tool_type: Some("google_search".to_string()),
                    cache_control: None,
                });
            }
        }
    }

    // toolConfig.functionCallingConfig
    if let Some(fcc) = obj
        .get("toolConfig")
        .or_else(|| obj.get("tool_config"))
        .and_then(|v| {
            v.get("functionCallingConfig")
                .or_else(|| v.get("function_calling_config"))
        })
        .and_then(Value::as_object)
    {
        let mode = fcc
            .get("mode")
            .and_then(Value::as_str)
            .unwrap_or("AUTO")
            .to_ascii_uppercase();
        req.tool_choice = match mode.as_str() {
            "NONE" => Some(ToolChoice::None),
            "ANY" => {
                let allowed = fcc
                    .get("allowedFunctionNames")
                    .or_else(|| fcc.get("allowed_function_names"))
                    .and_then(Value::as_array);
                if let Some(names) = allowed
                    && names.len() == 1
                    && let Some(n) = names[0].as_str()
                {
                    Some(ToolChoice::Tool {
                        name: n.to_string(),
                    })
                } else {
                    Some(ToolChoice::Required)
                }
            }
            "AUTO" => Some(ToolChoice::Auto),
            _ => None,
        };
    }

    Ok(req)
}

fn parse_gemini_thinking_config(tc: &Map<String, Value>) -> ThinkingConfig {
    let raw_budget = tc
        .get("thinkingBudget")
        .or_else(|| tc.get("thinking_budget"))
        .and_then(Value::as_i64);
    let level_str = tc
        .get("thinkingLevel")
        .or_else(|| tc.get("thinking_level"))
        .and_then(Value::as_str)
        .map(|s| s.to_ascii_lowercase());

    match raw_budget {
        Some(0) => ThinkingConfig {
            enabled: false,
            budget_tokens: Some(0),
            effort: Some("none".to_string()),
        },
        Some(b) if b < 0 => ThinkingConfig {
            enabled: true,
            budget_tokens: None,
            effort: level_str.or_else(|| Some("auto".to_string())),
        },
        Some(b) => {
            let budget = b as u32;
            ThinkingConfig {
                enabled: true,
                budget_tokens: Some(budget),
                effort: level_str.or_else(|| {
                    ThinkingLevel::Budget(budget)
                        .effort_str()
                        .map(ToString::to_string)
                }),
            }
        }
        None => {
            let enabled = level_str
                .as_deref()
                .map(|l| l != "none" && l != "off")
                .unwrap_or(true);
            ThinkingConfig {
                enabled,
                budget_tokens: level_str.as_deref().and_then(effort_to_default_budget),
                effort: level_str,
            }
        }
    }
}

// ── Ollama Chat API ───────────────────────────────────────────────────────────

/// Parse an Ollama `/api/chat` request payload into `CanonicalRequest`.
pub fn parse_ollama_chat(body: &Value) -> UrResult<CanonicalRequest> {
    let obj = body
        .as_object()
        .ok_or_else(|| UrError::validation("Ollama chat request body must be a JSON object"))?;

    let mut req = CanonicalRequest {
        model: extract_optional_str(obj, "model")?.unwrap_or_default(),
        // Ollama `/api/chat` streams by default when `stream` is omitted
        stream: obj.get("stream").and_then(Value::as_bool).unwrap_or(true),
        ..Default::default()
    };

    if let Some(messages) = obj.get("messages").and_then(Value::as_array) {
        let mut call_seq = 0usize;
        for raw_msg in messages {
            let Some(mobj) = raw_msg.as_object() else {
                continue;
            };
            let role_str = mobj.get("role").and_then(Value::as_str).unwrap_or("user");
            let content_str = mobj
                .get("content")
                .and_then(Value::as_str)
                .unwrap_or_default();

            match role_str {
                "system" => match &mut req.system {
                    Some(existing) => {
                        existing.push_str("\n\n");
                        existing.push_str(content_str);
                    }
                    None if !content_str.is_empty() => req.system = Some(content_str.to_string()),
                    _ => {}
                },
                "user" => {
                    let mut parts = Vec::new();
                    if !content_str.is_empty() {
                        parts.push(ContentPart::text(content_str));
                    }
                    if let Some(images) = mobj.get("images").and_then(Value::as_array) {
                        for img in images.iter().filter_map(Value::as_str) {
                            if let Some((media_type, data)) = parse_data_uri(img) {
                                parts.push(ContentPart::ImageBase64 { media_type, data });
                            } else {
                                parts.push(ContentPart::ImageBase64 {
                                    media_type: guess_base64_image_mime(img),
                                    data: img.to_string(),
                                });
                            }
                        }
                    }
                    req.messages.push(CanonicalMessage {
                        role: CanonicalRole::User,
                        content: parts,
                        name: None,
                        tool_call_id: None,
                    });
                }
                "assistant" => {
                    let mut parts = Vec::new();
                    if let Some(thinking) = mobj.get("thinking").and_then(Value::as_str)
                        && !thinking.is_empty()
                    {
                        parts.push(ContentPart::thinking(thinking, None));
                    }
                    if !content_str.is_empty() {
                        parts.push(ContentPart::text(content_str));
                    }
                    if let Some(tcs) = mobj.get("tool_calls").and_then(Value::as_array) {
                        for tc in tcs {
                            if let Some(func) = tc.get("function").and_then(Value::as_object) {
                                call_seq += 1;
                                let id = tc
                                    .get("id")
                                    .and_then(Value::as_str)
                                    .map(ToString::to_string)
                                    .unwrap_or_else(|| format!("call_ollama_{call_seq}"));
                                let name = func
                                    .get("name")
                                    .and_then(Value::as_str)
                                    .unwrap_or_default()
                                    .to_string();
                                let input = parse_json_arguments(func.get("arguments"));
                                parts.push(ContentPart::ToolUse { id, name, input });
                            }
                        }
                    }
                    req.messages.push(CanonicalMessage {
                        role: CanonicalRole::Assistant,
                        content: parts,
                        name: None,
                        tool_call_id: None,
                    });
                }
                "tool" => {
                    call_seq += 1;
                    let tool_name = mobj
                        .get("tool_name")
                        .or_else(|| mobj.get("name"))
                        .and_then(Value::as_str)
                        .map(ToString::to_string);
                    let call_id = mobj
                        .get("tool_call_id")
                        .and_then(Value::as_str)
                        .map(ToString::to_string)
                        .unwrap_or_else(|| format!("call_ollama_{call_seq}"));
                    req.messages.push(CanonicalMessage {
                        role: CanonicalRole::Tool,
                        content: vec![ContentPart::ToolResult {
                            tool_use_id: call_id.clone(),
                            content: content_str.to_string(),
                            is_error: false,
                        }],
                        name: tool_name,
                        tool_call_id: Some(call_id),
                    });
                }
                _ => {
                    req.messages.push(CanonicalMessage::user(content_str));
                }
            }
        }
    }

    // Tools (OpenAI style)
    if let Some(tools) = obj.get("tools").and_then(Value::as_array) {
        for raw_tool in tools {
            if let Some(func) = raw_tool.get("function").and_then(Value::as_object) {
                let name = func
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let description = func
                    .get("description")
                    .and_then(Value::as_str)
                    .map(ToString::to_string);
                let input_schema = func
                    .get("parameters")
                    .cloned()
                    .unwrap_or_else(|| json!({ "type": "object", "properties": {} }));
                req.tools.push(CanonicalTool {
                    name,
                    description,
                    input_schema,
                    tool_type: Some("function".to_string()),
                    cache_control: None,
                });
            }
        }
    }

    // Thinking (`think`: bool or effort string)
    if let Some(think) = obj.get("think") {
        match think {
            Value::Bool(b) => {
                req.thinking = Some(ThinkingConfig {
                    enabled: *b,
                    budget_tokens: None,
                    effort: if *b {
                        Some("medium".to_string())
                    } else {
                        Some("none".to_string())
                    },
                });
            }
            Value::String(eff) => {
                let enabled = !eff.eq_ignore_ascii_case("none") && !eff.eq_ignore_ascii_case("off");
                req.thinking = Some(ThinkingConfig {
                    enabled,
                    budget_tokens: effort_to_default_budget(eff),
                    effort: Some(eff.clone()),
                });
            }
            _ => {}
        }
    }

    // Format (`"json"` or JSON schema object)
    if let Some(fmt) = obj.get("format") {
        match fmt {
            Value::String(s) if s.eq_ignore_ascii_case("json") => {
                req.response_format = Some(ResponseFormat::JsonObject);
            }
            Value::Object(_) => {
                req.response_format = Some(ResponseFormat::JsonSchema {
                    name: "response".to_string(),
                    description: None,
                    schema: fmt.clone(),
                    strict: false,
                });
            }
            _ => {}
        }
    }

    // Options
    if let Some(opts) = obj.get("options").and_then(Value::as_object) {
        req.temperature = opts.get("temperature").and_then(Value::as_f64);
        req.top_p = opts.get("top_p").and_then(Value::as_f64);
        req.top_k = extract_u32(opts, "top_k");
        req.max_tokens = extract_u32(opts, "num_predict");
        req.seed = opts.get("seed").and_then(Value::as_i64);
        if let Some(stop) = opts.get("stop") {
            match stop {
                Value::String(s) => req.stop_sequences.push(s.clone()),
                Value::Array(arr) => {
                    req.stop_sequences = arr
                        .iter()
                        .filter_map(Value::as_str)
                        .map(ToString::to_string)
                        .collect();
                }
                _ => {}
            }
        }
    }

    if let Some(keep_alive) = obj.get("keep_alive") {
        req.extra_params
            .insert("keep_alive".to_string(), keep_alive.clone());
    }

    Ok(req)
}

// ── Shared Parsing Helpers ────────────────────────────────────────────────────

pub(crate) fn parse_cache_control(val: Option<&Value>) -> Option<CacheControl> {
    let obj = val?.as_object()?;
    let cache_type = obj
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("ephemeral")
        .to_string();
    let ttl = obj
        .get("ttl")
        .and_then(Value::as_str)
        .map(ToString::to_string);
    Some(CacheControl { cache_type, ttl })
}

pub(crate) fn parse_data_uri(url: &str) -> Option<(String, String)> {
    let rest = url.strip_prefix("data:")?;
    let (meta, data) = rest.split_once(',')?;
    let media_type = meta.strip_suffix(";base64")?;
    if media_type.is_empty() || data.is_empty() {
        return None;
    }
    Some((media_type.to_string(), data.to_string()))
}

pub(crate) fn parse_json_arguments(val: Option<&Value>) -> Value {
    match val {
        None | Some(Value::Null) => json!({}),
        Some(Value::String(s)) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                json!({})
            } else {
                serde_json::from_str(trimmed).unwrap_or_else(|_| json!({ "_raw": s }))
            }
        }
        Some(other) => other.clone(),
    }
}

pub(crate) fn effort_to_default_budget(effort: &str) -> Option<u32> {
    ThinkingLevel::from_str(effort)
        .ok()
        .and_then(|lvl| lvl.default_budget_tokens())
}

fn extract_optional_str(obj: &Map<String, Value>, key: &str) -> UrResult<Option<String>> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.clone())),
        Some(_) => Err(UrError::validation(format!(
            "field '{key}' must be a string"
        ))),
    }
}

fn extract_u32(obj: &Map<String, Value>, key: &str) -> Option<u32> {
    obj.get(key)
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
}

fn guess_base64_image_mime(b64: &str) -> String {
    let prefix: String = b64.chars().take(32).collect();
    let decoded = STANDARD
        .decode(&prefix)
        .or_else(|_| STANDARD_NO_PAD.decode(prefix.trim_end_matches('=')))
        .ok();
    if let Some(bytes) = decoded {
        if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            return "image/png".to_string();
        }
        if bytes.starts_with(b"\xFF\xD8\xFF") {
            return "image/jpeg".to_string();
        }
        if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
            return "image/gif".to_string();
        }
        if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
            return "image/webp".to_string();
        }
    }
    "image/png".to_string()
}
