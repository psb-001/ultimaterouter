//! Outbound wire-format emitters converting `ur_core::CanonicalRequest` into provider-native JSON,
//! including the 17-format unified thinking/reasoning emitter and provider-specific quirk handlers.

use std::collections::HashMap;
use std::str::FromStr;

use serde_json::{Map, Value, json};
use ur_core::{
    CacheControl, CanonicalMessage, CanonicalRequest, CanonicalRole, ContentPart, ResponseFormat,
    ThinkingConfig, ThinkingLevel, ToolChoice, UrResult, WireFormat,
};

use crate::inbound::parse_data_uri;

// ── 17-Format Unified Thinking Emitter ────────────────────────────────────────

/// The 17 distinct provider thinking/reasoning wire parameter formats supported by Ultimate Router.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ThinkingFormat {
    /// 1. Anthropic Messages API explicit token budget (`thinking: { type: "enabled", budget_tokens }`).
    AnthropicBudget,
    /// 2. Anthropic Claude 4.6 adaptive thinking (`thinking: { type: "adaptive" }`, `output_config.effort`).
    AnthropicAdaptive,
    /// 3. OpenAI Chat Completions (`reasoning_effort: "low" | "medium" | "high" | "xhigh"`).
    OpenAiReasoningEffort,
    /// 4. OpenAI Responses / Codex (`reasoning: { effort, summary? }`).
    OpenAiResponsesReasoning,
    /// 5. Google Gemini 2.5 / Vertex (`generationConfig.thinkingConfig.thinkingBudget`).
    GeminiThinkingBudget,
    /// 6. Google Gemini 3.x level mode (`generationConfig.thinkingConfig.thinkingLevel`).
    GeminiThinkingLevel,
    /// 7. DeepSeek v3.2+ (`thinking: { type: "enabled" | "disabled" }`).
    DeepSeekThinking,
    /// 8. OpenRouter unified reasoning (`reasoning: { effort, max_tokens? }` / `{ enabled: false }`).
    OpenRouterReasoning,
    /// 9. Qwen / DashScope / Alibaba (`enable_thinking: bool`, optional `thinking_budget`).
    QwenEnableThinking,
    /// 10. Zhipu / GLM (`thinking: { type: "enabled" | "disabled" }`).
    GlmThinking,
    /// 11. MiniMax M1/M2 OpenAI-compat (`reasoning_split: bool`).
    MiniMaxReasoningSplit,
    /// 12. xAI / Grok (`reasoning_effort: "low" | "high"`, clamped to xAI's 2-level enum).
    XaiReasoningEffort,
    /// 13. Groq (`reasoning_effort` + `reasoning_format: "parsed"` for DeepSeek/QwQ).
    GroqReasoning,
    /// 14. Cerebras (`reasoning_effort` or `disable_reasoning: true`).
    CerebrasReasoning,
    /// 15. SiliconFlow / Novita / DeepInfra / Fireworks / Together (`enable_thinking` or `reasoning_effort`).
    SiliconFlowThinking,
    /// 16. Volcengine / Doubao / Ark / Moonshot / Kimi (`thinking: { type: "enabled" | "disabled" | "auto" }`).
    VolcengineThinking,
    /// 17. Ollama / LM Studio / local (`think: bool | effort`).
    OllamaThink,
}

impl ThinkingFormat {
    /// All 17 supported thinking wire formats.
    pub fn all() -> &'static [ThinkingFormat] {
        &[
            Self::AnthropicBudget,
            Self::AnthropicAdaptive,
            Self::OpenAiReasoningEffort,
            Self::OpenAiResponsesReasoning,
            Self::GeminiThinkingBudget,
            Self::GeminiThinkingLevel,
            Self::DeepSeekThinking,
            Self::OpenRouterReasoning,
            Self::QwenEnableThinking,
            Self::GlmThinking,
            Self::MiniMaxReasoningSplit,
            Self::XaiReasoningEffort,
            Self::GroqReasoning,
            Self::CerebrasReasoning,
            Self::SiliconFlowThinking,
            Self::VolcengineThinking,
            Self::OllamaThink,
        ]
    }
}

/// Detect the appropriate thinking parameter format from wire format, provider ID, and model name.
pub fn detect_thinking_format(
    format: WireFormat,
    provider_id: &str,
    model: &str,
) -> ThinkingFormat {
    let p = provider_id.trim().to_ascii_lowercase();
    let m = model.trim().to_ascii_lowercase();

    match format {
        WireFormat::AnthropicMessages => {
            if (m.contains("claude-opus-4-6") || m.contains("claude-sonnet-4-6"))
                && p == "anthropic-adaptive"
            {
                ThinkingFormat::AnthropicAdaptive
            } else {
                ThinkingFormat::AnthropicBudget
            }
        }
        WireFormat::OpenAiResponses | WireFormat::Codex => ThinkingFormat::OpenAiResponsesReasoning,
        WireFormat::Gemini
        | WireFormat::GeminiCli
        | WireFormat::Vertex
        | WireFormat::Antigravity => {
            if m.contains("gemini-3") {
                ThinkingFormat::GeminiThinkingLevel
            } else {
                ThinkingFormat::GeminiThinkingBudget
            }
        }
        WireFormat::Ollama => ThinkingFormat::OllamaThink,
        _ => match p.as_str() {
            "deepseek" => ThinkingFormat::DeepSeekThinking,
            "openrouter" => ThinkingFormat::OpenRouterReasoning,
            "qwen" | "qwen-code" | "dashscope" | "alibaba" | "modelscope" => {
                ThinkingFormat::QwenEnableThinking
            }
            "zhipu" | "glm" => ThinkingFormat::GlmThinking,
            "minimax" => ThinkingFormat::MiniMaxReasoningSplit,
            "xai" | "grok" => ThinkingFormat::XaiReasoningEffort,
            "groq" => ThinkingFormat::GroqReasoning,
            "cerebras" => ThinkingFormat::CerebrasReasoning,
            "siliconflow" | "novita" | "deepinfra" | "fireworks" | "together" | "togetherai" => {
                ThinkingFormat::SiliconFlowThinking
            }
            "volcengine" | "doubao" | "ark" | "moonshot" | "kimi" => {
                ThinkingFormat::VolcengineThinking
            }
            "ollama" | "lmstudio" | "lm-studio" | "vllm" | "llamacpp" => {
                ThinkingFormat::OllamaThink
            }
            "anthropic" | "claude" | "claude-code" | "bedrock" | "aws-bedrock" => {
                ThinkingFormat::AnthropicBudget
            }
            _ => {
                // Model-name fallback when provider_id is generic/custom
                if m.starts_with("deepseek") {
                    ThinkingFormat::DeepSeekThinking
                } else if m.starts_with("qwen") {
                    ThinkingFormat::QwenEnableThinking
                } else if m.starts_with("glm") {
                    ThinkingFormat::GlmThinking
                } else if m.starts_with("minimax") {
                    ThinkingFormat::MiniMaxReasoningSplit
                } else if m.starts_with("grok") {
                    ThinkingFormat::XaiReasoningEffort
                } else {
                    ThinkingFormat::OpenAiReasoningEffort
                }
            }
        },
    }
}

/// Apply unified thinking configuration to a JSON request object according to `ThinkingFormat`.
pub fn apply_thinking_to_payload(
    obj: &mut Map<String, Value>,
    thinking: &ThinkingConfig,
    thinking_format: ThinkingFormat,
    provider_id: &str,
    model: &str,
) {
    let m = model.to_ascii_lowercase();
    let p = provider_id.to_ascii_lowercase();

    match thinking_format {
        ThinkingFormat::AnthropicBudget => {
            if thinking.enabled {
                let budget = resolve_thinking_budget(thinking).max(1_024);
                obj.insert(
                    "thinking".to_string(),
                    json!({ "type": "enabled", "budget_tokens": budget }),
                );
                let current_max = obj
                    .get("max_tokens")
                    .and_then(Value::as_u64)
                    .unwrap_or(4096) as u32;
                if current_max <= budget {
                    obj.insert(
                        "max_tokens".to_string(),
                        json!(budget.saturating_add(4_096)),
                    );
                }
                // Anthropic rejects temperature != 1.0 and top_p when extended thinking is enabled
                if obj
                    .get("temperature")
                    .and_then(Value::as_f64)
                    .is_some_and(|t| (t - 1.0).abs() > f64::EPSILON)
                {
                    obj.remove("temperature");
                }
                obj.remove("top_p");
                obj.remove("top_k");
            } else {
                obj.insert("thinking".to_string(), json!({ "type": "disabled" }));
            }
        }
        ThinkingFormat::AnthropicAdaptive => {
            if thinking.enabled {
                obj.insert("thinking".to_string(), json!({ "type": "adaptive" }));
                if let Some(eff) = resolve_anthropic_adaptive_effort(thinking) {
                    obj.insert("output_config".to_string(), json!({ "effort": eff }));
                }
            } else {
                obj.insert("thinking".to_string(), json!({ "type": "disabled" }));
            }
        }
        ThinkingFormat::OpenAiReasoningEffort => {
            if thinking.enabled {
                if let Some(effort) = resolve_openai_effort(thinking) {
                    obj.insert("reasoning_effort".to_string(), json!(effort));
                }
            } else if is_gpt5_or_o_series(&m) {
                obj.insert("reasoning_effort".to_string(), json!("none"));
            }
        }
        ThinkingFormat::OpenAiResponsesReasoning => {
            let mut r = Map::new();
            if thinking.enabled {
                let effort = resolve_openai_effort(thinking).unwrap_or("medium");
                r.insert("effort".to_string(), json!(effort));
            } else {
                r.insert("effort".to_string(), json!("none"));
            }
            obj.insert("reasoning".to_string(), Value::Object(r));
        }
        ThinkingFormat::GeminiThinkingBudget => {
            let gen_cfg = ensure_object_field(obj, "generationConfig");
            let mut tc = Map::new();
            if thinking.enabled {
                if thinking.budget_tokens.is_none()
                    && thinking
                        .effort
                        .as_deref()
                        .is_some_and(|e| e.eq_ignore_ascii_case("auto"))
                {
                    tc.insert("thinkingBudget".to_string(), json!(-1));
                } else {
                    let budget = resolve_thinking_budget(thinking);
                    tc.insert("thinkingBudget".to_string(), json!(budget));
                }
                tc.insert("includeThoughts".to_string(), json!(true));
            } else {
                tc.insert("thinkingBudget".to_string(), json!(0));
            }
            gen_cfg.insert("thinkingConfig".to_string(), Value::Object(tc));
        }
        ThinkingFormat::GeminiThinkingLevel => {
            let gen_cfg = ensure_object_field(obj, "generationConfig");
            let mut tc = Map::new();
            if thinking.enabled {
                if let Some(budget) = thinking.budget_tokens {
                    tc.insert("thinkingBudget".to_string(), json!(budget));
                }
                let level = match resolve_openai_effort(thinking).unwrap_or("medium") {
                    "low" => "LOW",
                    "high" | "xhigh" => "HIGH",
                    _ => "MEDIUM",
                };
                tc.insert("thinkingLevel".to_string(), json!(level));
                tc.insert("includeThoughts".to_string(), json!(true));
            } else {
                tc.insert("thinkingBudget".to_string(), json!(0));
            }
            gen_cfg.insert("thinkingConfig".to_string(), Value::Object(tc));
        }
        ThinkingFormat::DeepSeekThinking => {
            obj.insert(
                "thinking".to_string(),
                json!({ "type": if thinking.enabled { "enabled" } else { "disabled" } }),
            );
        }
        ThinkingFormat::OpenRouterReasoning => {
            if thinking.enabled {
                let mut r = Map::new();
                if let Some(eff) = resolve_openai_effort(thinking) {
                    r.insert("effort".to_string(), json!(eff));
                }
                if let Some(budget) = thinking.budget_tokens {
                    r.insert("max_tokens".to_string(), json!(budget));
                }
                if r.is_empty() {
                    r.insert("enabled".to_string(), json!(true));
                }
                obj.insert("reasoning".to_string(), Value::Object(r));
            } else {
                obj.insert("reasoning".to_string(), json!({ "enabled": false }));
            }
        }
        ThinkingFormat::QwenEnableThinking => {
            obj.insert("enable_thinking".to_string(), json!(thinking.enabled));
            if thinking.enabled
                && let Some(budget) = thinking.budget_tokens
            {
                obj.insert("thinking_budget".to_string(), json!(budget));
            }
        }
        ThinkingFormat::GlmThinking => {
            obj.insert(
                "thinking".to_string(),
                json!({ "type": if thinking.enabled { "enabled" } else { "disabled" } }),
            );
        }
        ThinkingFormat::MiniMaxReasoningSplit => {
            obj.insert("reasoning_split".to_string(), json!(thinking.enabled));
        }
        ThinkingFormat::XaiReasoningEffort => {
            if thinking.enabled {
                let xai_effort = match resolve_openai_effort(thinking).unwrap_or("high") {
                    "low" => "low",
                    _ => "high",
                };
                obj.insert("reasoning_effort".to_string(), json!(xai_effort));
            }
        }
        ThinkingFormat::GroqReasoning => {
            if thinking.enabled {
                let eff = match resolve_openai_effort(thinking).unwrap_or("medium") {
                    "low" => "low",
                    "high" | "xhigh" => "high",
                    _ => "medium",
                };
                obj.insert("reasoning_effort".to_string(), json!(eff));
                if m.contains("deepseek") || m.contains("qwq") {
                    obj.insert("reasoning_format".to_string(), json!("parsed"));
                }
            } else if m.contains("qwen") || m.contains("gpt-oss") {
                obj.insert("reasoning_effort".to_string(), json!("none"));
            }
        }
        ThinkingFormat::CerebrasReasoning => {
            if thinking.enabled {
                let eff = match resolve_openai_effort(thinking).unwrap_or("medium") {
                    "low" => "low",
                    "high" | "xhigh" => "high",
                    _ => "medium",
                };
                obj.insert("reasoning_effort".to_string(), json!(eff));
            } else {
                obj.insert("disable_reasoning".to_string(), json!(true));
            }
        }
        ThinkingFormat::SiliconFlowThinking => {
            if matches!(p.as_str(), "siliconflow" | "novita") {
                obj.insert("enable_thinking".to_string(), json!(thinking.enabled));
                if thinking.enabled
                    && let Some(budget) = thinking.budget_tokens
                {
                    obj.insert("thinking_budget".to_string(), json!(budget));
                }
            } else if thinking.enabled {
                let eff = resolve_openai_effort(thinking).unwrap_or("medium");
                obj.insert("reasoning_effort".to_string(), json!(eff));
            }
        }
        ThinkingFormat::VolcengineThinking => {
            let mode = if !thinking.enabled {
                "disabled"
            } else if thinking
                .effort
                .as_deref()
                .is_some_and(|e| e.eq_ignore_ascii_case("auto"))
            {
                "auto"
            } else {
                "enabled"
            };
            obj.insert("thinking".to_string(), json!({ "type": mode }));
        }
        ThinkingFormat::OllamaThink => {
            if thinking.enabled {
                if m.contains("gpt-oss")
                    && let Some(eff) = resolve_openai_effort(thinking)
                {
                    let clamped = if eff == "xhigh" { "high" } else { eff };
                    obj.insert("think".to_string(), json!(clamped));
                } else {
                    obj.insert("think".to_string(), json!(true));
                }
            } else {
                obj.insert("think".to_string(), json!(false));
            }
        }
    }
}

fn ensure_object_field<'a>(
    parent: &'a mut Map<String, Value>,
    key: &str,
) -> &'a mut Map<String, Value> {
    parent
        .entry(key.to_string())
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .expect("newly inserted object must be an object")
}

/// Resolve an explicit or effort-derived token budget from a `ThinkingConfig`.
pub fn resolve_thinking_budget(thinking: &ThinkingConfig) -> u32 {
    if let Some(budget) = thinking.budget_tokens
        && budget > 0
    {
        return budget;
    }
    if let Some(eff) = &thinking.effort
        && let Ok(level) = ThinkingLevel::from_str(eff)
        && let Some(budget) = level.default_budget_tokens()
    {
        return budget;
    }
    8_192
}

/// Resolve an OpenAI-compatible effort string (`low` | `medium` | `high` | `xhigh`).
pub fn resolve_openai_effort(thinking: &ThinkingConfig) -> Option<&'static str> {
    if !thinking.enabled {
        return None;
    }
    if let Some(eff) = &thinking.effort
        && let Ok(level) = ThinkingLevel::from_str(eff)
        && let Some(oai) = level.openai_reasoning_effort()
    {
        return Some(oai);
    }
    if let Some(budget) = thinking.budget_tokens {
        return ThinkingLevel::Budget(budget).openai_reasoning_effort();
    }
    Some("medium")
}

fn resolve_anthropic_adaptive_effort(thinking: &ThinkingConfig) -> Option<&'static str> {
    if let Some(eff) = &thinking.effort
        && let Ok(level) = ThinkingLevel::from_str(eff)
    {
        return match level {
            ThinkingLevel::Low => Some("low"),
            ThinkingLevel::Medium | ThinkingLevel::Auto => Some("medium"),
            ThinkingLevel::High => Some("high"),
            ThinkingLevel::XHigh | ThinkingLevel::Max | ThinkingLevel::Ultra => Some("max"),
            ThinkingLevel::Budget(b) => match b {
                0 => None,
                1..=4_096 => Some("low"),
                4_097..=16_384 => Some("medium"),
                16_385..=32_768 => Some("high"),
                _ => Some("max"),
            },
            ThinkingLevel::Off | ThinkingLevel::None => None,
        };
    }
    thinking.budget_tokens.map(|b| match b {
        0..=4_096 => "low",
        4_097..=16_384 => "medium",
        16_385..=32_768 => "high",
        _ => "max",
    })
}

fn is_gpt5_or_o_series(model_lower: &str) -> bool {
    let bare = model_lower.rsplit('/').next().unwrap_or(model_lower);
    bare.starts_with("o1")
        || bare.starts_with("o3")
        || bare.starts_with("o4")
        || bare.starts_with("gpt-5")
}

fn is_openai_o_reasoning_no_temp(model_lower: &str) -> bool {
    let bare = model_lower.rsplit('/').next().unwrap_or(model_lower);
    bare.starts_with("o1") || bare.starts_with("o3") || bare.starts_with("o4")
}

// ── Top-Level Dispatcher ──────────────────────────────────────────────────────

/// Emit a `CanonicalRequest` into the target upstream wire format JSON payload.
pub fn emit_outbound(
    format: WireFormat,
    req: &CanonicalRequest,
    provider_id: &str,
) -> UrResult<Value> {
    match format {
        WireFormat::AnthropicMessages => emit_anthropic_messages(req),
        WireFormat::Codex => {
            let mut payload = emit_openai_responses(req)?;
            payload["store"] = json!(false);
            payload["stream"] = json!(true);
            if let Some(obj) = payload.as_object_mut() {
                obj.entry("instructions").or_insert(json!(""));
                for key in ["temperature", "top_p", "max_output_tokens"] {
                    obj.remove(key);
                }
            }
            if let Some(thinking) = req.thinking.as_ref().filter(|t| t.enabled)
                && let Some(level @ ("max" | "ultra")) = thinking.effort.as_deref()
                && let Some(reasoning) = payload.get_mut("reasoning").and_then(Value::as_object_mut)
            {
                reasoning.insert("effort".into(), json!(level));
            }
            Ok(payload)
        }
        WireFormat::OpenAiResponses => emit_openai_responses(req),
        WireFormat::Gemini
        | WireFormat::GeminiCli
        | WireFormat::Vertex
        | WireFormat::Antigravity => emit_gemini(req),
        WireFormat::Ollama => emit_ollama_chat(req),
        WireFormat::OpenAiChat
        | WireFormat::Kiro
        | WireFormat::Cursor
        | WireFormat::Clova
        | WireFormat::WebSession
        | WireFormat::CustomJson => emit_openai_chat(req, provider_id),
    }
}

// ── OpenAI Chat Completions Emitter ───────────────────────────────────────────

/// Emit `CanonicalRequest` as an OpenAI `/v1/chat/completions` payload with provider-specific quirks.
pub fn emit_openai_chat(req: &CanonicalRequest, provider_id: &str) -> UrResult<Value> {
    let p = provider_id.trim().to_ascii_lowercase();
    let m = req.model.trim().to_ascii_lowercase();
    let mut obj = Map::new();

    obj.insert("model".to_string(), json!(req.model));

    // Preserve Anthropic cache_control only when routing to Anthropic models over OpenRouter
    let preserve_cache_control = p == "openrouter" && m.contains("claude");
    let emit_assistant_reasoning = matches!(
        p.as_str(),
        "deepseek" | "openrouter" | "qwen" | "dashscope" | "zhipu" | "glm" | "moonshot" | "kimi"
    ) || m.contains("deepseek");

    let mut out_messages: Vec<Value> = Vec::new();

    // Emit system prompt
    if !req.system_parts.is_empty() {
        if preserve_cache_control {
            let blocks: Vec<Value> = req
                .system_parts
                .iter()
                .filter_map(|part| match part {
                    ContentPart::Text {
                        text,
                        cache_control,
                    } => {
                        let mut b = json!({ "type": "text", "text": text });
                        if let Some(cc) = cache_control {
                            b["cache_control"] = serialize_cache_control(cc);
                        }
                        Some(b)
                    }
                    _ => None,
                })
                .collect();
            if !blocks.is_empty() {
                out_messages.push(json!({ "role": "system", "content": blocks }));
            }
        } else if let Some(combined) = req.combined_system_text() {
            out_messages.push(json!({ "role": "system", "content": combined }));
        }
    } else if let Some(sys) = &req.system
        && !sys.is_empty()
    {
        out_messages.push(json!({ "role": "system", "content": sys }));
    }

    // Emit conversation messages, safely hoisting any un-hoisted tool-role images after tool runs
    let mut deferred_tool_images: Vec<(String, ContentPart)> = Vec::new();

    for msg in &req.messages {
        if msg.role != CanonicalRole::Tool && !deferred_tool_images.is_empty() {
            out_messages.push(build_hoisted_openai_user_image_msg(&deferred_tool_images));
            deferred_tool_images.clear();
        }

        match msg.role {
            CanonicalRole::System => {
                let text = msg.text_content();
                if !text.is_empty() {
                    out_messages.push(json!({ "role": "system", "content": text }));
                }
            }
            CanonicalRole::Developer => {
                // Only OpenAI / Azure / OpenRouter support `developer` role; fallback to `system` elsewhere
                let role_name = if matches!(
                    p.as_str(),
                    "openai" | "azure" | "azure-openai" | "openrouter" | ""
                ) {
                    "developer"
                } else {
                    "system"
                };
                let text = msg.text_content();
                if !text.is_empty() {
                    out_messages.push(json!({ "role": role_name, "content": text }));
                }
            }
            CanonicalRole::User => {
                let content_val = emit_openai_user_content(&msg.content, preserve_cache_control);
                let mut m_obj = Map::new();
                m_obj.insert("role".to_string(), json!("user"));
                m_obj.insert("content".to_string(), content_val);
                if let Some(name) = &msg.name {
                    m_obj.insert("name".to_string(), json!(name));
                }
                out_messages.push(Value::Object(m_obj));
            }
            CanonicalRole::Assistant => {
                let mut m_obj = Map::new();
                m_obj.insert("role".to_string(), json!("assistant"));

                let mut texts = Vec::new();
                let mut thoughts = Vec::new();
                let mut tool_calls = Vec::new();

                for part in &msg.content {
                    match part {
                        ContentPart::Text { text, .. } if !text.is_empty() => {
                            texts.push(text.as_str());
                        }
                        ContentPart::Thinking { text, .. } if !text.is_empty() => {
                            thoughts.push(text.as_str());
                        }
                        ContentPart::ToolUse { id, name, input } => {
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
                                    "arguments": args_str,
                                }
                            }));
                        }
                        _ => {}
                    }
                }

                if emit_assistant_reasoning && !thoughts.is_empty() {
                    m_obj.insert("reasoning_content".to_string(), json!(thoughts.join("\n")));
                }

                if texts.is_empty() && !tool_calls.is_empty() {
                    m_obj.insert("content".to_string(), Value::Null);
                } else {
                    m_obj.insert("content".to_string(), json!(texts.join("\n")));
                }

                if !tool_calls.is_empty() {
                    m_obj.insert("tool_calls".to_string(), Value::Array(tool_calls));
                }
                if let Some(name) = &msg.name {
                    m_obj.insert("name".to_string(), json!(name));
                }

                out_messages.push(Value::Object(m_obj));
            }
            CanonicalRole::Tool => {
                let mut tool_id = msg.tool_call_id.clone().unwrap_or_default();
                let mut text_content = String::new();
                let mut is_error = false;

                for part in &msg.content {
                    match part {
                        ContentPart::ToolResult {
                            tool_use_id,
                            content,
                            is_error: err,
                        } => {
                            if tool_id.is_empty() {
                                tool_id = tool_use_id.clone();
                            }
                            if !text_content.is_empty() && !content.is_empty() {
                                text_content.push('\n');
                            }
                            text_content.push_str(content);
                            is_error = is_error || *err;
                        }
                        ContentPart::Text { text, .. } => {
                            if !text_content.is_empty() && !text.is_empty() {
                                text_content.push('\n');
                            }
                            text_content.push_str(text);
                        }
                        ContentPart::ImageBase64 { .. } | ContentPart::ImageUrl { .. } => {
                            deferred_tool_images.push((tool_id.clone(), part.clone()));
                        }
                        _ => {}
                    }
                }

                if text_content.is_empty() && !deferred_tool_images.is_empty() {
                    text_content = "[Image attached in following user message]".to_string();
                } else if is_error && !text_content.starts_with("Error:") {
                    text_content = format!("Error: {text_content}");
                }

                let mut m_obj = Map::new();
                m_obj.insert("role".to_string(), json!("tool"));
                m_obj.insert("tool_call_id".to_string(), json!(tool_id));
                m_obj.insert("content".to_string(), json!(text_content));
                if let Some(name) = &msg.name {
                    m_obj.insert("name".to_string(), json!(name));
                }
                out_messages.push(Value::Object(m_obj));
            }
        }
    }

    if !deferred_tool_images.is_empty() {
        out_messages.push(build_hoisted_openai_user_image_msg(&deferred_tool_images));
    }

    obj.insert("messages".to_string(), Value::Array(out_messages));

    // Tools
    if !req.tools.is_empty() {
        let mut out_tools = Vec::with_capacity(req.tools.len());
        for tool in &req.tools {
            // Skip non-function Anthropic built-in tools that OpenAI endpoints reject
            if let Some(tt) = &tool.tool_type
                && tt != "function"
                && !tt.is_empty()
                && tt.contains('_')
                && tt.chars().any(|c| c.is_ascii_digit())
            {
                continue;
            }
            let mut func = Map::new();
            func.insert("name".to_string(), json!(tool.name));
            if let Some(desc) = &tool.description {
                func.insert("description".to_string(), json!(desc));
            }
            func.insert("parameters".to_string(), tool.input_schema.clone());

            let mut t_obj = Map::new();
            t_obj.insert("type".to_string(), json!("function"));
            t_obj.insert("function".to_string(), Value::Object(func));
            if preserve_cache_control && let Some(cc) = &tool.cache_control {
                t_obj.insert("cache_control".to_string(), serialize_cache_control(cc));
            }
            out_tools.push(Value::Object(t_obj));
        }

        if !out_tools.is_empty() {
            obj.insert("tools".to_string(), Value::Array(out_tools));
            if let Some(tc) = &req.tool_choice {
                obj.insert("tool_choice".to_string(), serialize_openai_tool_choice(tc));
            }
        }
    }

    // Token limit: o1/o3/o4/gpt-5 on OpenAI/Azure expect `max_completion_tokens`
    if let Some(max_tok) = req.max_tokens {
        let use_max_completion = matches!(p.as_str(), "openai" | "azure" | "azure-openai" | "")
            && is_gpt5_or_o_series(&m);
        if use_max_completion {
            obj.insert("max_completion_tokens".to_string(), json!(max_tok));
        } else {
            obj.insert("max_tokens".to_string(), json!(max_tok));
        }
    }

    // Sampling parameters with provider quirk guards
    let is_deepseek_r1 =
        (p == "deepseek" || m.contains("deepseek-reasoner") || m.contains("deepseek-r1"))
            && (m.contains("reasoner") || m.contains("r1"));
    let is_o_series_no_temp = matches!(p.as_str(), "openai" | "azure" | "azure-openai" | "")
        && is_openai_o_reasoning_no_temp(&m);

    if let Some(mut temp) = req.temperature
        && !is_deepseek_r1
        && !is_o_series_no_temp
    {
        // MiniMax rejects temperature <= 0.0
        if p == "minimax" {
            temp = temp.clamp(0.01, 1.0);
        }
        obj.insert("temperature".to_string(), json!(temp));
    }

    if let Some(top_p) = req.top_p
        && !is_deepseek_r1
        && !is_o_series_no_temp
    {
        obj.insert("top_p".to_string(), json!(top_p));
    }

    if !req.stop_sequences.is_empty() && !(p == "xai" && m.contains("grok-3-mini")) {
        obj.insert("stop".to_string(), json!(req.stop_sequences));
    }

    if let Some(seed) = req.seed
        && !matches!(p.as_str(), "zhipu" | "glm" | "minimax")
    {
        obj.insert("seed".to_string(), json!(seed));
    }

    if let Some(user) = &req.user
        && !matches!(p.as_str(), "cerebras" | "groq")
    {
        obj.insert("user".to_string(), json!(user));
    }

    obj.insert("stream".to_string(), json!(req.stream));
    if req.stream {
        if let Some(so) = req.extra_params.get("stream_options") {
            obj.insert("stream_options".to_string(), so.clone());
        } else if !matches!(p.as_str(), "minimax" | "cerebras") {
            obj.insert(
                "stream_options".to_string(),
                json!({ "include_usage": true }),
            );
        }
    }

    // Response format
    if let Some(rf) = &req.response_format {
        obj.insert(
            "response_format".to_string(),
            serialize_openai_response_format(rf),
        );
    }

    // Unified Thinking Emitter
    if let Some(thinking) = &req.thinking {
        let tf = detect_thinking_format(WireFormat::OpenAiChat, provider_id, &req.model);
        apply_thinking_to_payload(&mut obj, thinking, tf, provider_id, &req.model);
    }

    // Selective safe extra_params pass-through (stripping unsupported fields per provider)
    let stripped_for_provider: &[&str] = match p.as_str() {
        "cerebras" => &[
            "presence_penalty",
            "frequency_penalty",
            "logit_bias",
            "logprobs",
            "top_logprobs",
        ],
        "groq" => &["logprobs", "top_logprobs", "service_tier"],
        "xai" | "grok" => &["presence_penalty", "frequency_penalty", "service_tier"],
        "deepseek" if is_deepseek_r1 => &[
            "presence_penalty",
            "frequency_penalty",
            "logprobs",
            "top_logprobs",
            "service_tier",
        ],
        "minimax" | "zhipu" | "glm" => &["logprobs", "top_logprobs", "service_tier", "store"],
        _ => &[],
    };

    for key in [
        "presence_penalty",
        "frequency_penalty",
        "parallel_tool_calls",
        "logprobs",
        "top_logprobs",
        "n",
        "service_tier",
    ] {
        if !stripped_for_provider.contains(&key)
            && let Some(v) = req.extra_params.get(key)
        {
            obj.insert(key.to_string(), v.clone());
        }
    }

    Ok(Value::Object(obj))
}

fn emit_openai_user_content(parts: &[ContentPart], preserve_cache_control: bool) -> Value {
    let is_plain_single_text = parts.len() == 1
        && matches!(
            &parts[0],
            ContentPart::Text { cache_control, .. }
                if !preserve_cache_control || cache_control.is_none()
        );
    if is_plain_single_text && let ContentPart::Text { text, .. } = &parts[0] {
        return Value::String(text.clone());
    }

    let mut arr = Vec::with_capacity(parts.len());
    for part in parts {
        match part {
            ContentPart::Text {
                text,
                cache_control,
            } => {
                let mut b = json!({ "type": "text", "text": text });
                if preserve_cache_control && let Some(cc) = cache_control {
                    b["cache_control"] = serialize_cache_control(cc);
                }
                arr.push(b);
            }
            ContentPart::ImageBase64 { media_type, data } => {
                let data_uri = format!("data:{media_type};base64,{data}");
                arr.push(json!({
                    "type": "image_url",
                    "image_url": { "url": data_uri }
                }));
            }
            ContentPart::ImageUrl { url, detail } => {
                let mut iu = json!({ "url": url });
                if let Some(d) = detail {
                    iu["detail"] = json!(d);
                }
                arr.push(json!({
                    "type": "image_url",
                    "image_url": iu
                }));
            }
            _ => {}
        }
    }

    if arr.is_empty() {
        Value::String(String::new())
    } else {
        Value::Array(arr)
    }
}

fn build_hoisted_openai_user_image_msg(images: &[(String, ContentPart)]) -> Value {
    let mut parts = Vec::with_capacity(images.len() + 1);
    let ids: Vec<&str> = images
        .iter()
        .map(|(id, _)| id.as_str())
        .filter(|id| !id.is_empty())
        .collect();
    let caption = if ids.is_empty() {
        "[Hoisted image(s) from preceding tool result]".to_string()
    } else {
        format!("[Hoisted image(s) from tool result(s): {}]", ids.join(", "))
    };
    parts.push(json!({ "type": "text", "text": caption }));
    for (_, img) in images {
        match img {
            ContentPart::ImageBase64 { media_type, data } => {
                parts.push(json!({
                    "type": "image_url",
                    "image_url": { "url": format!("data:{media_type};base64,{data}") }
                }));
            }
            ContentPart::ImageUrl { url, detail } => {
                let mut iu = json!({ "url": url });
                if let Some(d) = detail {
                    iu["detail"] = json!(d);
                }
                parts.push(json!({
                    "type": "image_url",
                    "image_url": iu
                }));
            }
            _ => {}
        }
    }
    json!({ "role": "user", "content": parts })
}

fn serialize_openai_tool_choice(tc: &ToolChoice) -> Value {
    match tc {
        ToolChoice::Auto => json!("auto"),
        ToolChoice::None => json!("none"),
        ToolChoice::Required => json!("required"),
        ToolChoice::Tool { name } => json!({
            "type": "function",
            "function": { "name": name }
        }),
    }
}

fn serialize_openai_response_format(rf: &ResponseFormat) -> Value {
    match rf {
        ResponseFormat::Text => json!({ "type": "text" }),
        ResponseFormat::JsonObject => json!({ "type": "json_object" }),
        ResponseFormat::JsonSchema {
            name,
            description,
            schema,
            strict,
        } => {
            let mut js = Map::new();
            js.insert("name".to_string(), json!(name));
            if let Some(desc) = description {
                js.insert("description".to_string(), json!(desc));
            }
            js.insert("schema".to_string(), schema.clone());
            js.insert("strict".to_string(), json!(strict));
            json!({
                "type": "json_schema",
                "json_schema": Value::Object(js)
            })
        }
    }
}

// ── Anthropic Messages API Emitter ────────────────────────────────────────────

/// Emit `CanonicalRequest` as an Anthropic `/v1/messages` payload.
///
/// Guarantees:
/// - `system` preserves `cache_control` breakpoints when present.
/// - `thinking: { type: "enabled", budget_tokens }` with `max_tokens > budget_tokens`.
/// - Nested images inside `CanonicalRole::Tool` messages are embedded inside `tool_result.content[]`.
/// - Strict non-empty alternating `user` / `assistant` message sequence starting with `user`.
pub fn emit_anthropic_messages(req: &CanonicalRequest) -> UrResult<Value> {
    let mut obj = Map::new();
    obj.insert("model".to_string(), json!(req.model));

    // 1. Collect system prompt blocks (from req.system, req.system_parts, and System/Developer messages)
    let mut sys_blocks: Vec<Value> = Vec::new();
    let mut any_sys_cache_control = false;

    if let Some(sys) = &req.system
        && !sys.is_empty()
    {
        sys_blocks.push(json!({ "type": "text", "text": sys }));
    }
    for part in &req.system_parts {
        if let ContentPart::Text {
            text,
            cache_control,
        } = part
            && !text.is_empty()
        {
            let mut b = json!({ "type": "text", "text": text });
            if let Some(cc) = cache_control {
                any_sys_cache_control = true;
                b["cache_control"] = serialize_cache_control(cc);
            }
            sys_blocks.push(b);
        }
    }
    for msg in &req.messages {
        if matches!(msg.role, CanonicalRole::System | CanonicalRole::Developer) {
            for part in &msg.content {
                if let ContentPart::Text {
                    text,
                    cache_control,
                } = part
                    && !text.is_empty()
                {
                    let mut b = json!({ "type": "text", "text": text });
                    if let Some(cc) = cache_control {
                        any_sys_cache_control = true;
                        b["cache_control"] = serialize_cache_control(cc);
                    }
                    sys_blocks.push(b);
                }
            }
        }
    }

    if !sys_blocks.is_empty() {
        if sys_blocks.len() == 1 && !any_sys_cache_control {
            if let Some(t) = sys_blocks[0].get("text").and_then(Value::as_str) {
                obj.insert("system".to_string(), json!(t));
            }
        } else {
            obj.insert("system".to_string(), Value::Array(sys_blocks));
        }
    }

    // 2. Build Anthropic messages with strict role alternation and coalescing
    let mut raw_turns: Vec<(&'static str, Vec<Value>)> = Vec::new();

    for msg in &req.messages {
        if matches!(msg.role, CanonicalRole::System | CanonicalRole::Developer) {
            continue;
        }

        let (anth_role, blocks) = convert_message_to_anthropic_blocks(msg);
        if blocks.is_empty() {
            continue;
        }

        if let Some((last_role, last_blocks)) = raw_turns.last_mut()
            && *last_role == anth_role
        {
            last_blocks.extend(blocks);
        } else {
            raw_turns.push((anth_role, blocks));
        }
    }

    // Ensure assistant messages always place thinking blocks before text/tool_use blocks
    for (role, blocks) in &mut raw_turns {
        if *role == "assistant" {
            blocks.sort_by_key(|b| match b.get("type").and_then(Value::as_str) {
                Some("thinking" | "redacted_thinking") => 0u8,
                Some("text") => 1u8,
                Some("tool_use") => 2u8,
                _ => 3u8,
            });
        }
    }

    // Guarantee non-empty conversation starting with a "user" message
    if raw_turns.is_empty() {
        raw_turns.push(("user", vec![json!({ "type": "text", "text": "Hello" })]));
    } else if raw_turns[0].0 != "user" {
        raw_turns.insert(
            0,
            ("user", vec![json!({ "type": "text", "text": "Continue." })]),
        );
    }

    let messages_json: Vec<Value> = raw_turns
        .into_iter()
        .map(|(role, blocks)| {
            json!({
                "role": role,
                "content": blocks
            })
        })
        .collect();
    obj.insert("messages".to_string(), Value::Array(messages_json));

    // 3. Tools
    if !req.tools.is_empty() {
        let mut out_tools = Vec::with_capacity(req.tools.len());
        for tool in &req.tools {
            let mut tobj = Map::new();
            let is_builtin = tool
                .tool_type
                .as_deref()
                .is_some_and(|t| !t.is_empty() && t != "function");
            if is_builtin && let Some(tt) = &tool.tool_type {
                tobj.insert("type".to_string(), json!(tt));
                tobj.insert("name".to_string(), json!(tool.name));
            } else {
                tobj.insert("name".to_string(), json!(tool.name));
                if let Some(desc) = &tool.description {
                    tobj.insert("description".to_string(), json!(desc));
                }
                tobj.insert("input_schema".to_string(), tool.input_schema.clone());
            }
            if let Some(cc) = &tool.cache_control {
                tobj.insert("cache_control".to_string(), serialize_cache_control(cc));
            }
            out_tools.push(Value::Object(tobj));
        }
        obj.insert("tools".to_string(), Value::Array(out_tools));

        if let Some(tc) = &req.tool_choice {
            let mut tc_obj = match tc {
                ToolChoice::Auto => json!({ "type": "auto" }),
                ToolChoice::Required => json!({ "type": "any" }),
                ToolChoice::None => json!({ "type": "none" }),
                ToolChoice::Tool { name } => json!({ "type": "tool", "name": name }),
            };
            if let Some(disable_parallel) = req.extra_params.get("disable_parallel_tool_use")
                && let Some(m) = tc_obj.as_object_mut()
            {
                m.insert(
                    "disable_parallel_tool_use".to_string(),
                    disable_parallel.clone(),
                );
            }
            obj.insert("tool_choice".to_string(), tc_obj);
        }
    }

    // 4. max_tokens (mandatory in Anthropic API)
    let max_tokens = req.max_tokens.unwrap_or(4_096);
    obj.insert("max_tokens".to_string(), json!(max_tokens));

    // 5. Sampling params (applied before thinking so thinking guard can strip incompatible params)
    if let Some(temp) = req.temperature {
        obj.insert("temperature".to_string(), json!(temp));
    }
    if let Some(top_p) = req.top_p {
        obj.insert("top_p".to_string(), json!(top_p));
    }
    if let Some(top_k) = req.top_k {
        obj.insert("top_k".to_string(), json!(top_k));
    }

    // 6. Thinking config (guarantees max_tokens > budget_tokens)
    if let Some(thinking) = &req.thinking {
        apply_thinking_to_payload(
            &mut obj,
            thinking,
            ThinkingFormat::AnthropicBudget,
            "anthropic",
            &req.model,
        );
    }

    if !req.stop_sequences.is_empty() {
        obj.insert("stop_sequences".to_string(), json!(req.stop_sequences));
    }

    obj.insert("stream".to_string(), json!(req.stream));

    // Metadata
    if !req.metadata.is_empty() || req.user.is_some() {
        let mut meta = Map::new();
        for (k, v) in &req.metadata {
            meta.insert(k.clone(), v.clone());
        }
        if !meta.contains_key("user_id")
            && let Some(user) = &req.user
        {
            meta.insert("user_id".to_string(), json!(user));
        }
        obj.insert("metadata".to_string(), Value::Object(meta));
    }

    Ok(Value::Object(obj))
}

fn convert_message_to_anthropic_blocks(msg: &CanonicalMessage) -> (&'static str, Vec<Value>) {
    match msg.role {
        CanonicalRole::Tool => {
            let mut tool_use_id = msg.tool_call_id.clone().unwrap_or_default();
            let mut text_content = String::new();
            let mut is_error = false;
            let mut nested_images: Vec<Value> = Vec::new();
            let mut cache_control: Option<&CacheControl> = None;

            for part in &msg.content {
                match part {
                    ContentPart::ToolResult {
                        tool_use_id: id,
                        content,
                        is_error: err,
                    } => {
                        if tool_use_id.is_empty() {
                            tool_use_id = id.clone();
                        }
                        if !text_content.is_empty() && !content.is_empty() {
                            text_content.push('\n');
                        }
                        text_content.push_str(content);
                        is_error = is_error || *err;
                    }
                    ContentPart::Text { text, .. } => {
                        if !text_content.is_empty() && !text.is_empty() {
                            text_content.push('\n');
                        }
                        text_content.push_str(text);
                    }
                    ContentPart::ImageBase64 { media_type, data } => {
                        nested_images.push(json!({
                            "type": "image",
                            "source": {
                                "type": "base64",
                                "media_type": media_type,
                                "data": data
                            }
                        }));
                    }
                    ContentPart::ImageUrl { url, .. } => {
                        nested_images.push(anthropic_image_from_url(url));
                    }
                    ContentPart::CacheControl { control } => {
                        cache_control = Some(control);
                    }
                    _ => {}
                }
            }

            let mut block = Map::new();
            block.insert("type".to_string(), json!("tool_result"));
            block.insert("tool_use_id".to_string(), json!(tool_use_id));
            if nested_images.is_empty() {
                block.insert("content".to_string(), json!(text_content));
            } else {
                let mut inner = Vec::with_capacity(nested_images.len() + 1);
                if !text_content.is_empty() {
                    inner.push(json!({ "type": "text", "text": text_content }));
                }
                inner.extend(nested_images);
                block.insert("content".to_string(), Value::Array(inner));
            }
            if is_error {
                block.insert("is_error".to_string(), json!(true));
            }
            if let Some(cc) = cache_control {
                block.insert("cache_control".to_string(), serialize_cache_control(cc));
            }

            ("user", vec![Value::Object(block)])
        }
        CanonicalRole::Assistant => {
            let mut blocks = Vec::new();
            for part in &msg.content {
                match part {
                    ContentPart::Thinking { text, signature } => {
                        if text.is_empty()
                            && let Some(sig) = signature
                        {
                            blocks.push(json!({
                                "type": "redacted_thinking",
                                "data": sig
                            }));
                        } else {
                            let mut b = json!({
                                "type": "thinking",
                                "thinking": text
                            });
                            if let Some(sig) = signature {
                                b["signature"] = json!(sig);
                            }
                            blocks.push(b);
                        }
                    }
                    ContentPart::Text {
                        text,
                        cache_control,
                    } => {
                        if text.is_empty() && cache_control.is_none() {
                            continue;
                        }
                        let mut b = json!({ "type": "text", "text": text });
                        if let Some(cc) = cache_control {
                            b["cache_control"] = serialize_cache_control(cc);
                        }
                        blocks.push(b);
                    }
                    ContentPart::ToolUse { id, name, input } => {
                        let normalized_input = if input.is_object() {
                            input.clone()
                        } else {
                            json!({ "value": input })
                        };
                        blocks.push(json!({
                            "type": "tool_use",
                            "id": id,
                            "name": name,
                            "input": normalized_input
                        }));
                    }
                    _ => {}
                }
            }
            ("assistant", blocks)
        }
        _ => {
            let mut blocks = Vec::new();
            for part in &msg.content {
                match part {
                    ContentPart::Text {
                        text,
                        cache_control,
                    } => {
                        let mut b = json!({ "type": "text", "text": text });
                        if let Some(cc) = cache_control {
                            b["cache_control"] = serialize_cache_control(cc);
                        }
                        blocks.push(b);
                    }
                    ContentPart::ImageBase64 { media_type, data } => {
                        blocks.push(json!({
                            "type": "image",
                            "source": {
                                "type": "base64",
                                "media_type": media_type,
                                "data": data
                            }
                        }));
                    }
                    ContentPart::ImageUrl { url, .. } => {
                        blocks.push(anthropic_image_from_url(url));
                    }
                    ContentPart::ToolResult {
                        tool_use_id,
                        content,
                        is_error,
                    } => {
                        let mut b = json!({
                            "type": "tool_result",
                            "tool_use_id": tool_use_id,
                            "content": content
                        });
                        if *is_error {
                            b["is_error"] = json!(true);
                        }
                        blocks.push(b);
                    }
                    _ => {}
                }
            }
            ("user", blocks)
        }
    }
}

fn anthropic_image_from_url(url: &str) -> Value {
    if let Some((media_type, data)) = parse_data_uri(url) {
        json!({
            "type": "image",
            "source": {
                "type": "base64",
                "media_type": media_type,
                "data": data
            }
        })
    } else {
        json!({
            "type": "image",
            "source": {
                "type": "url",
                "url": url
            }
        })
    }
}

fn serialize_cache_control(cc: &CacheControl) -> Value {
    let mut obj = Map::new();
    obj.insert("type".to_string(), json!(cc.cache_type));
    if let Some(ttl) = &cc.ttl {
        obj.insert("ttl".to_string(), json!(ttl));
    }
    Value::Object(obj)
}

// ── OpenAI Responses / Codex API Emitter ──────────────────────────────────────

/// Emit `CanonicalRequest` as an OpenAI `/v1/responses` (and Codex) payload.
///
/// Stamps `strict: false` on all function tools for CCR / Codex compatibility.
pub fn emit_openai_responses(req: &CanonicalRequest) -> UrResult<Value> {
    let mut obj = Map::new();
    obj.insert("model".to_string(), json!(req.model));

    // Instructions from system + system_parts + System messages
    let mut sys_chunks = Vec::new();
    if let Some(sys) = req.combined_system_text() {
        sys_chunks.push(sys);
    }
    for msg in &req.messages {
        if msg.role == CanonicalRole::System {
            let t = msg.text_content();
            if !t.is_empty() {
                sys_chunks.push(t);
            }
        }
    }
    if !sys_chunks.is_empty() {
        obj.insert("instructions".to_string(), json!(sys_chunks.join("\n\n")));
    }

    // Input items
    let mut input_items: Vec<Value> = Vec::new();
    let mut deferred_tool_images: Vec<(String, ContentPart)> = Vec::new();

    for msg in &req.messages {
        if msg.role == CanonicalRole::System {
            continue;
        }
        if msg.role != CanonicalRole::Tool && !deferred_tool_images.is_empty() {
            input_items.push(build_hoisted_responses_image_item(&deferred_tool_images));
            deferred_tool_images.clear();
        }

        match msg.role {
            CanonicalRole::Developer => {
                let text = msg.text_content();
                if !text.is_empty() {
                    input_items.push(json!({
                        "type": "message",
                        "role": "developer",
                        "content": [{ "type": "input_text", "text": text }]
                    }));
                }
            }
            CanonicalRole::User => {
                let mut content = Vec::new();
                for part in &msg.content {
                    match part {
                        ContentPart::Text { text, .. } => {
                            content.push(json!({ "type": "input_text", "text": text }));
                        }
                        ContentPart::ImageBase64 { media_type, data } => {
                            content.push(json!({
                                "type": "input_image",
                                "image_url": format!("data:{media_type};base64,{data}")
                            }));
                        }
                        ContentPart::ImageUrl { url, detail } => {
                            let mut item = json!({
                                "type": "input_image",
                                "image_url": url
                            });
                            if let Some(d) = detail {
                                item["detail"] = json!(d);
                            }
                            content.push(item);
                        }
                        _ => {}
                    }
                }
                if !content.is_empty() {
                    input_items.push(json!({
                        "type": "message",
                        "role": "user",
                        "content": content
                    }));
                }
            }
            CanonicalRole::Assistant => {
                let mut text_items = Vec::new();
                for part in &msg.content {
                    match part {
                        ContentPart::Thinking { text, signature } => {
                            let mut r = Map::new();
                            r.insert("type".to_string(), json!("reasoning"));
                            if !text.is_empty() {
                                r.insert(
                                    "summary".to_string(),
                                    json!([{ "type": "summary_text", "text": text }]),
                                );
                            }
                            if let Some(sig) = signature {
                                r.insert("encrypted_content".to_string(), json!(sig));
                            }
                            input_items.push(Value::Object(r));
                        }
                        ContentPart::Text { text, .. } => {
                            if !text.is_empty() {
                                text_items.push(json!({ "type": "output_text", "text": text }));
                            }
                        }
                        ContentPart::ToolUse { id, name, input } => {
                            if !text_items.is_empty() {
                                input_items.push(json!({
                                    "type": "message",
                                    "role": "assistant",
                                    "content": std::mem::take(&mut text_items)
                                }));
                            }
                            let args_str = if let Some(s) = input.as_str() {
                                s.to_string()
                            } else {
                                serde_json::to_string(input).unwrap_or_else(|_| "{}".to_string())
                            };
                            input_items.push(json!({
                                "type": "function_call",
                                "call_id": id,
                                "name": name,
                                "arguments": args_str
                            }));
                        }
                        _ => {}
                    }
                }
                if !text_items.is_empty() {
                    input_items.push(json!({
                        "type": "message",
                        "role": "assistant",
                        "content": text_items
                    }));
                }
            }
            CanonicalRole::Tool => {
                let mut call_id = msg.tool_call_id.clone().unwrap_or_default();
                let mut output_text = String::new();
                for part in &msg.content {
                    match part {
                        ContentPart::ToolResult {
                            tool_use_id,
                            content,
                            ..
                        } => {
                            if call_id.is_empty() {
                                call_id = tool_use_id.clone();
                            }
                            if !output_text.is_empty() && !content.is_empty() {
                                output_text.push('\n');
                            }
                            output_text.push_str(content);
                        }
                        ContentPart::Text { text, .. } => {
                            if !output_text.is_empty() && !text.is_empty() {
                                output_text.push('\n');
                            }
                            output_text.push_str(text);
                        }
                        ContentPart::ImageBase64 { .. } | ContentPart::ImageUrl { .. } => {
                            deferred_tool_images.push((call_id.clone(), part.clone()));
                        }
                        _ => {}
                    }
                }
                if output_text.is_empty() && !deferred_tool_images.is_empty() {
                    output_text = "[Image attached in following user message]".to_string();
                }
                input_items.push(json!({
                    "type": "function_call_output",
                    "call_id": call_id,
                    "output": output_text
                }));
            }
            CanonicalRole::System => {}
        }
    }

    if !deferred_tool_images.is_empty() {
        input_items.push(build_hoisted_responses_image_item(&deferred_tool_images));
    }

    obj.insert("input".to_string(), Value::Array(input_items));

    // Tools with CCR Codex `strict: false` stamping
    if !req.tools.is_empty() {
        let mut out_tools = Vec::with_capacity(req.tools.len());
        for tool in &req.tools {
            let is_builtin = tool.tool_type.as_deref().is_some_and(|t| {
                matches!(
                    t,
                    "web_search"
                        | "web_search_preview"
                        | "file_search"
                        | "code_interpreter"
                        | "computer_use_preview"
                )
            });
            if is_builtin && let Some(tt) = &tool.tool_type {
                out_tools.push(json!({ "type": tt }));
            } else {
                let mut t = Map::new();
                t.insert("type".to_string(), json!("function"));
                t.insert("name".to_string(), json!(tool.name));
                if let Some(desc) = &tool.description {
                    t.insert("description".to_string(), json!(desc));
                }
                t.insert("parameters".to_string(), tool.input_schema.clone());
                // CCR / Codex compatibility: explicitly stamp `strict: false`
                t.insert("strict".to_string(), json!(false));
                out_tools.push(Value::Object(t));
            }
        }
        obj.insert("tools".to_string(), Value::Array(out_tools));

        if let Some(tc) = &req.tool_choice {
            let tc_val = match tc {
                ToolChoice::Auto => json!("auto"),
                ToolChoice::None => json!("none"),
                ToolChoice::Required => json!("required"),
                ToolChoice::Tool { name } => json!({ "type": "function", "name": name }),
            };
            obj.insert("tool_choice".to_string(), tc_val);
        }
    }

    // Reasoning
    if let Some(thinking) = &req.thinking {
        apply_thinking_to_payload(
            &mut obj,
            thinking,
            ThinkingFormat::OpenAiResponsesReasoning,
            "openai",
            &req.model,
        );
        if let Some(summary) = req.extra_params.get("reasoning_summary")
            && let Some(r_obj) = obj.get_mut("reasoning").and_then(Value::as_object_mut)
        {
            r_obj.insert("summary".to_string(), summary.clone());
        }
    }

    if let Some(max_tok) = req.max_tokens {
        obj.insert("max_output_tokens".to_string(), json!(max_tok));
    }
    if let Some(temp) = req.temperature {
        obj.insert("temperature".to_string(), json!(temp));
    }
    if let Some(top_p) = req.top_p {
        obj.insert("top_p".to_string(), json!(top_p));
    }
    obj.insert("stream".to_string(), json!(req.stream));

    if let Some(rf) = &req.response_format {
        let fmt_val = match rf {
            ResponseFormat::Text => json!({ "type": "text" }),
            ResponseFormat::JsonObject => json!({ "type": "json_object" }),
            ResponseFormat::JsonSchema {
                name,
                description,
                schema,
                strict,
            } => {
                let mut f = Map::new();
                f.insert("type".to_string(), json!("json_schema"));
                f.insert("name".to_string(), json!(name));
                if let Some(desc) = description {
                    f.insert("description".to_string(), json!(desc));
                }
                f.insert("schema".to_string(), schema.clone());
                f.insert("strict".to_string(), json!(strict));
                Value::Object(f)
            }
        };
        obj.insert("text".to_string(), json!({ "format": fmt_val }));
    }

    if let Some(user) = &req.user {
        obj.insert("user".to_string(), json!(user));
    }
    if !req.metadata.is_empty() {
        let meta: Map<String, Value> = req
            .metadata
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        obj.insert("metadata".to_string(), Value::Object(meta));
    }

    for key in [
        "previous_response_id",
        "truncation",
        "store",
        "include",
        "parallel_tool_calls",
        "service_tier",
        "prompt_cache_key",
    ] {
        if let Some(v) = req.extra_params.get(key) {
            obj.insert(key.to_string(), v.clone());
        }
    }

    Ok(Value::Object(obj))
}

fn build_hoisted_responses_image_item(images: &[(String, ContentPart)]) -> Value {
    let mut content = Vec::with_capacity(images.len() + 1);
    content.push(json!({
        "type": "input_text",
        "text": "[Hoisted image(s) from preceding tool result]"
    }));
    for (_, img) in images {
        match img {
            ContentPart::ImageBase64 { media_type, data } => {
                content.push(json!({
                    "type": "input_image",
                    "image_url": format!("data:{media_type};base64,{data}")
                }));
            }
            ContentPart::ImageUrl { url, detail } => {
                let mut item = json!({
                    "type": "input_image",
                    "image_url": url
                });
                if let Some(d) = detail {
                    item["detail"] = json!(d);
                }
                content.push(item);
            }
            _ => {}
        }
    }
    json!({
        "type": "message",
        "role": "user",
        "content": content
    })
}

// ── Google Gemini API Emitter ─────────────────────────────────────────────────

/// Emit `CanonicalRequest` as a Google Gemini `generateContent` payload.
pub fn emit_gemini(req: &CanonicalRequest) -> UrResult<Value> {
    let mut obj = Map::new();

    // 1. systemInstruction
    let mut sys_parts = Vec::new();
    if let Some(sys) = req.combined_system_text() {
        sys_parts.push(json!({ "text": sys }));
    }
    for msg in &req.messages {
        if matches!(msg.role, CanonicalRole::System | CanonicalRole::Developer) {
            let t = msg.text_content();
            if !t.is_empty() {
                sys_parts.push(json!({ "text": t }));
            }
        }
    }
    if !sys_parts.is_empty() {
        obj.insert(
            "systemInstruction".to_string(),
            json!({ "parts": sys_parts }),
        );
    }

    // Build tool_use_id -> function name index so Gemini `functionResponse.name` always matches `functionCall.name`
    let mut tool_id_to_name: HashMap<String, String> = HashMap::new();
    for msg in &req.messages {
        for part in &msg.content {
            if let ContentPart::ToolUse { id, name, .. } = part {
                tool_id_to_name.insert(id.clone(), name.clone());
            }
        }
    }

    // 2. contents (coalescing adjacent same-role turns)
    let mut turns: Vec<(&'static str, Vec<Value>)> = Vec::new();
    for msg in &req.messages {
        if matches!(msg.role, CanonicalRole::System | CanonicalRole::Developer) {
            continue;
        }
        let gem_role = match msg.role {
            CanonicalRole::Assistant => "model",
            CanonicalRole::User | CanonicalRole::Tool => "user",
            CanonicalRole::System | CanonicalRole::Developer => continue,
        };

        let mut parts = Vec::new();
        for part in &msg.content {
            match part {
                ContentPart::Text { text, .. } => {
                    if !text.is_empty() {
                        parts.push(json!({ "text": text }));
                    }
                }
                ContentPart::Thinking { text, signature } => {
                    let mut p = json!({ "text": text, "thought": true });
                    if let Some(sig) = signature {
                        p["thoughtSignature"] = json!(sig);
                    }
                    parts.push(p);
                }
                ContentPart::ImageBase64 { media_type, data } => {
                    parts.push(json!({
                        "inlineData": {
                            "mimeType": media_type,
                            "data": data
                        }
                    }));
                }
                ContentPart::ImageUrl { url, .. } => {
                    if let Some((media_type, data)) = parse_data_uri(url) {
                        parts.push(json!({
                            "inlineData": {
                                "mimeType": media_type,
                                "data": data
                            }
                        }));
                    } else {
                        parts.push(json!({
                            "fileData": {
                                "mimeType": guess_mime_from_url(url),
                                "fileUri": url
                            }
                        }));
                    }
                }
                ContentPart::ToolUse { id, name, input } => {
                    let args = if input.is_object() {
                        input.clone()
                    } else {
                        json!({ "value": input })
                    };
                    let mut fc = json!({
                        "name": name,
                        "args": args
                    });
                    if !id.is_empty() {
                        fc["id"] = json!(id);
                    }
                    parts.push(json!({ "functionCall": fc }));
                }
                ContentPart::ToolResult {
                    tool_use_id,
                    content,
                    is_error,
                } => {
                    let fn_name = msg
                        .name
                        .clone()
                        .or_else(|| tool_id_to_name.get(tool_use_id).cloned())
                        .unwrap_or_else(|| "tool".to_string());
                    let resp_payload = if *is_error {
                        json!({ "error": content })
                    } else {
                        json!({ "result": content })
                    };
                    let mut fr = json!({
                        "name": fn_name,
                        "response": resp_payload
                    });
                    if !tool_use_id.is_empty() {
                        fr["id"] = json!(tool_use_id);
                    }
                    parts.push(json!({ "functionResponse": fr }));
                }
                ContentPart::CacheControl { .. } => {}
            }
        }

        if parts.is_empty() {
            continue;
        }
        if let Some((last_role, last_parts)) = turns.last_mut()
            && *last_role == gem_role
        {
            last_parts.extend(parts);
        } else {
            turns.push((gem_role, parts));
        }
    }

    let contents: Vec<Value> = turns
        .into_iter()
        .map(|(role, parts)| json!({ "role": role, "parts": parts }))
        .collect();
    obj.insert("contents".to_string(), Value::Array(contents));

    // 3. generationConfig
    let mut gen_cfg = Map::new();
    if let Some(max_tok) = req.max_tokens {
        gen_cfg.insert("maxOutputTokens".to_string(), json!(max_tok));
    }
    if let Some(temp) = req.temperature {
        gen_cfg.insert("temperature".to_string(), json!(temp));
    }
    if let Some(top_p) = req.top_p {
        gen_cfg.insert("topP".to_string(), json!(top_p));
    }
    if let Some(top_k) = req.top_k {
        gen_cfg.insert("topK".to_string(), json!(top_k));
    }
    if !req.stop_sequences.is_empty() {
        gen_cfg.insert("stopSequences".to_string(), json!(req.stop_sequences));
    }
    if let Some(seed) = req.seed {
        gen_cfg.insert("seed".to_string(), json!(seed));
    }
    if let Some(rf) = &req.response_format {
        match rf {
            ResponseFormat::Text => {}
            ResponseFormat::JsonObject => {
                gen_cfg.insert("responseMimeType".to_string(), json!("application/json"));
            }
            ResponseFormat::JsonSchema { schema, .. } => {
                gen_cfg.insert("responseMimeType".to_string(), json!("application/json"));
                gen_cfg.insert("responseSchema".to_string(), sanitize_gemini_schema(schema));
            }
        }
    }

    if !gen_cfg.is_empty() {
        obj.insert("generationConfig".to_string(), Value::Object(gen_cfg));
    }

    // Apply Gemini thinkingConfig via unified thinking emitter
    if let Some(thinking) = &req.thinking {
        let tf = detect_thinking_format(WireFormat::Gemini, "gemini", &req.model);
        apply_thinking_to_payload(&mut obj, thinking, tf, "gemini", &req.model);
    }

    // 4. tools.functionDeclarations
    if !req.tools.is_empty() {
        let mut fn_decls = Vec::new();
        let mut has_google_search = false;
        for tool in &req.tools {
            if tool.tool_type.as_deref() == Some("google_search") || tool.name == "google_search" {
                has_google_search = true;
                continue;
            }
            let mut decl = Map::new();
            decl.insert("name".to_string(), json!(tool.name));
            if let Some(desc) = &tool.description {
                decl.insert("description".to_string(), json!(desc));
            }
            decl.insert(
                "parameters".to_string(),
                sanitize_gemini_schema(&tool.input_schema),
            );
            fn_decls.push(Value::Object(decl));
        }

        let mut gemini_tools = Vec::new();
        if !fn_decls.is_empty() {
            gemini_tools.push(json!({ "functionDeclarations": fn_decls }));
        }
        if has_google_search {
            gemini_tools.push(json!({ "googleSearch": {} }));
        }
        if !gemini_tools.is_empty() {
            obj.insert("tools".to_string(), Value::Array(gemini_tools));
        }

        if let Some(tc) = &req.tool_choice {
            let fcc = match tc {
                ToolChoice::Auto => json!({ "mode": "AUTO" }),
                ToolChoice::None => json!({ "mode": "NONE" }),
                ToolChoice::Required => json!({ "mode": "ANY" }),
                ToolChoice::Tool { name } => {
                    json!({ "mode": "ANY", "allowedFunctionNames": [name] })
                }
            };
            obj.insert(
                "toolConfig".to_string(),
                json!({ "functionCallingConfig": fcc }),
            );
        }
    }

    Ok(Value::Object(obj))
}

fn sanitize_gemini_schema(schema: &Value) -> Value {
    match schema {
        Value::Object(map) => {
            let mut clean = Map::new();
            for (k, v) in map {
                if matches!(
                    k.as_str(),
                    "$schema" | "$id" | "$defs" | "additionalProperties" | "default" | "title"
                ) {
                    continue;
                }
                clean.insert(k.clone(), sanitize_gemini_schema(v));
            }
            Value::Object(clean)
        }
        Value::Array(items) => Value::Array(items.iter().map(sanitize_gemini_schema).collect()),
        other => other.clone(),
    }
}

fn guess_mime_from_url(url: &str) -> &'static str {
    let lower = url.to_ascii_lowercase();
    if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        "image/jpeg"
    } else if lower.ends_with(".webp") {
        "image/webp"
    } else if lower.ends_with(".gif") {
        "image/gif"
    } else if lower.ends_with(".pdf") {
        "application/pdf"
    } else {
        "image/png"
    }
}

// ── Ollama Chat API Emitter ───────────────────────────────────────────────────

/// Emit `CanonicalRequest` as an Ollama `/api/chat` payload.
pub fn emit_ollama_chat(req: &CanonicalRequest) -> UrResult<Value> {
    let mut obj = Map::new();
    obj.insert("model".to_string(), json!(req.model));

    let mut messages = Vec::new();
    if let Some(sys) = req.combined_system_text() {
        messages.push(json!({ "role": "system", "content": sys }));
    }

    for msg in &req.messages {
        match msg.role {
            CanonicalRole::System | CanonicalRole::Developer => {
                let text = msg.text_content();
                if !text.is_empty() {
                    messages.push(json!({ "role": "system", "content": text }));
                }
            }
            CanonicalRole::User => {
                let mut texts = Vec::new();
                let mut images = Vec::new();
                for part in &msg.content {
                    match part {
                        ContentPart::Text { text, .. } => texts.push(text.as_str()),
                        ContentPart::ImageBase64 { data, .. } => images.push(json!(data)),
                        ContentPart::ImageUrl { url, .. } => {
                            if let Some((_, data)) = parse_data_uri(url) {
                                images.push(json!(data));
                            } else {
                                images.push(json!(url));
                            }
                        }
                        _ => {}
                    }
                }
                let mut m = Map::new();
                m.insert("role".to_string(), json!("user"));
                m.insert("content".to_string(), json!(texts.join("\n")));
                if !images.is_empty() {
                    m.insert("images".to_string(), Value::Array(images));
                }
                messages.push(Value::Object(m));
            }
            CanonicalRole::Assistant => {
                let mut texts = Vec::new();
                let mut thinking_chunks = Vec::new();
                let mut tool_calls = Vec::new();
                for part in &msg.content {
                    match part {
                        ContentPart::Text { text, .. } => texts.push(text.as_str()),
                        ContentPart::Thinking { text, .. } => thinking_chunks.push(text.as_str()),
                        ContentPart::ToolUse { name, input, .. } => {
                            tool_calls.push(json!({
                                "function": {
                                    "name": name,
                                    "arguments": input
                                }
                            }));
                        }
                        _ => {}
                    }
                }
                let mut m = Map::new();
                m.insert("role".to_string(), json!("assistant"));
                m.insert("content".to_string(), json!(texts.join("\n")));
                if !thinking_chunks.is_empty() {
                    m.insert("thinking".to_string(), json!(thinking_chunks.join("\n")));
                }
                if !tool_calls.is_empty() {
                    m.insert("tool_calls".to_string(), Value::Array(tool_calls));
                }
                messages.push(Value::Object(m));
            }
            CanonicalRole::Tool => {
                let mut content = String::new();
                for part in &msg.content {
                    if let ContentPart::ToolResult { content: c, .. } = part {
                        if !content.is_empty() && !c.is_empty() {
                            content.push('\n');
                        }
                        content.push_str(c);
                    }
                }
                let mut m = Map::new();
                m.insert("role".to_string(), json!("tool"));
                m.insert("content".to_string(), json!(content));
                if let Some(name) = &msg.name {
                    m.insert("tool_name".to_string(), json!(name));
                }
                messages.push(Value::Object(m));
            }
        }
    }

    obj.insert("messages".to_string(), Value::Array(messages));
    obj.insert("stream".to_string(), json!(req.stream));

    if !req.tools.is_empty() {
        let tools: Vec<Value> = req
            .tools
            .iter()
            .map(|t| {
                let mut f = Map::new();
                f.insert("name".to_string(), json!(t.name));
                if let Some(desc) = &t.description {
                    f.insert("description".to_string(), json!(desc));
                }
                f.insert("parameters".to_string(), t.input_schema.clone());
                json!({ "type": "function", "function": Value::Object(f) })
            })
            .collect();
        obj.insert("tools".to_string(), Value::Array(tools));
    }

    if let Some(thinking) = &req.thinking {
        apply_thinking_to_payload(
            &mut obj,
            thinking,
            ThinkingFormat::OllamaThink,
            "ollama",
            &req.model,
        );
    }

    if let Some(rf) = &req.response_format {
        match rf {
            ResponseFormat::Text => {}
            ResponseFormat::JsonObject => {
                obj.insert("format".to_string(), json!("json"));
            }
            ResponseFormat::JsonSchema { schema, .. } => {
                obj.insert("format".to_string(), schema.clone());
            }
        }
    }

    let mut options = Map::new();
    if let Some(temp) = req.temperature {
        options.insert("temperature".to_string(), json!(temp));
    }
    if let Some(top_p) = req.top_p {
        options.insert("top_p".to_string(), json!(top_p));
    }
    if let Some(top_k) = req.top_k {
        options.insert("top_k".to_string(), json!(top_k));
    }
    if let Some(max_tok) = req.max_tokens {
        options.insert("num_predict".to_string(), json!(max_tok));
    }
    if let Some(seed) = req.seed {
        options.insert("seed".to_string(), json!(seed));
    }
    if !req.stop_sequences.is_empty() {
        options.insert("stop".to_string(), json!(req.stop_sequences));
    }
    if !options.is_empty() {
        obj.insert("options".to_string(), Value::Object(options));
    }

    if let Some(keep_alive) = req.extra_params.get("keep_alive") {
        obj.insert("keep_alive".to_string(), keep_alive.clone());
    }

    Ok(Value::Object(obj))
}
