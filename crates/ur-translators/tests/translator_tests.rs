use std::sync::Arc;

use serde_json::{Value, json};
use ur_core::{
    CacheControl, CanonicalMessage, CanonicalRequest, CanonicalResponse, CanonicalRole,
    CanonicalTool, ContentPart, FinishReason, ResponseFormat, ThinkingConfig, TokenSaverMode,
    TokenUsage, ToolChoice, WireFormat,
};
use ur_translators::{
    BridgeOptions, PiiVault, SseStreamTranslator, ThinkingFormat, ThinkingSignatureCache,
    anchor_cache_control, apply_bridges, apply_thinking_to_payload, coalesce_anthropic_reasoning,
    compress_request, detect_thinking_format, emit_anthropic_messages, emit_client_response,
    emit_gemini, emit_ollama_chat, emit_openai_chat, emit_openai_responses, emit_outbound,
    emit_terminal_error, extract_subagent_model, hoist_tool_result_images,
    parse_anthropic_messages, parse_gemini, parse_inbound, parse_ollama_chat, parse_openai_chat,
    parse_openai_responses, parse_upstream_response,
};

// ── 1. Bidirectional Protocol Roundtrips ──────────────────────────────────────

#[test]
fn anthropic_full_parse_and_roundtrip_including_nested_tool_images() {
    let anthropic_req = json!({
        "model": "claude-opus-4-6",
        "system": [
            { "type": "text", "text": "You are an expert Rust systems engineer.", "cache_control": { "type": "ephemeral" } }
        ],
        "messages": [
            {
                "role": "user",
                "content": [
                    { "type": "text", "text": "Inspect this UI screenshot and check the file." },
                    { "type": "image", "source": { "type": "base64", "media_type": "image/png", "data": "iVBORw0KGgo=" } },
                    { "type": "image", "source": { "type": "url", "url": "https://example.com/diagram.webp" } }
                ]
            },
            {
                "role": "assistant",
                "content": [
                    { "type": "thinking", "thinking": "I should capture the latest screenshot via tool.", "signature": "sig_abc123" },
                    { "type": "text", "text": "Let me inspect that." },
                    { "type": "tool_use", "id": "toolu_01", "name": "capture_screen", "input": { "region": "top" } }
                ]
            },
            {
                "role": "user",
                "content": [
                    {
                        "type": "tool_result",
                        "tool_use_id": "toolu_01",
                        "content": [
                            { "type": "text", "text": "Captured region top." },
                            { "type": "image", "source": { "type": "base64", "media_type": "image/jpeg", "data": "/9j/4AAQ" } }
                        ]
                    }
                ]
            }
        ],
        "tools": [
            {
                "name": "capture_screen",
                "description": "Capture a screen region",
                "input_schema": {
                    "type": "object",
                    "properties": { "region": { "type": "string" } },
                    "required": ["region"]
                },
                "cache_control": { "type": "ephemeral" }
            }
        ],
        "tool_choice": { "type": "auto" },
        "thinking": { "type": "enabled", "budget_tokens": 8192 },
        "max_tokens": 4096,
        "temperature": 0.5,
        "stop_sequences": ["DONE"],
        "stream": true,
        "metadata": { "user_id": "user_42" }
    });

    let canon = parse_anthropic_messages(&anthropic_req).expect("parse anthropic");
    assert_eq!(canon.model, "claude-opus-4-6");
    assert_eq!(canon.system_parts.len(), 1);
    assert!(canon.has_images());
    assert!(canon.is_thinking_enabled());
    assert_eq!(canon.thinking.as_ref().unwrap().budget_tokens, Some(8192));
    assert_eq!(canon.user.as_deref(), Some("user_42"));
    assert_eq!(canon.messages.len(), 3);
    assert_eq!(canon.messages[2].role, CanonicalRole::Tool);
    // Tool message carries BOTH the ToolResult and the nested ImageBase64!
    assert_eq!(canon.messages[2].content.len(), 2);
    assert!(matches!(
        &canon.messages[2].content[0],
        ContentPart::ToolResult { tool_use_id, content, is_error: false }
            if tool_use_id == "toolu_01" && content == "Captured region top."
    ));
    assert!(matches!(
        &canon.messages[2].content[1],
        ContentPart::ImageBase64 { media_type, data }
            if media_type == "image/jpeg" && data == "/9j/4AAQ"
    ));

    // Re-emit back to Anthropic Messages:
    // - preserves cache_control on system & tools
    // - guarantees max_tokens > budget_tokens (4096 bumped to 8192 + 4096 = 12288)
    // - strips incompatible temperature (0.5 != 1.0) when thinking enabled
    // - re-nests the JPEG image inside tool_result.content[]
    let re_emitted = emit_anthropic_messages(&canon).expect("emit anthropic");
    assert_eq!(
        re_emitted["system"][0]["cache_control"]["type"],
        "ephemeral"
    );
    assert_eq!(re_emitted["tools"][0]["cache_control"]["type"], "ephemeral");
    assert_eq!(re_emitted["thinking"]["type"], "enabled");
    assert_eq!(re_emitted["thinking"]["budget_tokens"], 8192);
    assert!(re_emitted["max_tokens"].as_u64().unwrap() > 8192);
    assert!(re_emitted.get("temperature").is_none());

    let tool_msg = &re_emitted["messages"][2];
    assert_eq!(tool_msg["role"], "user");
    let tr = &tool_msg["content"][0];
    assert_eq!(tr["type"], "tool_result");
    assert_eq!(tr["tool_use_id"], "toolu_01");
    assert_eq!(tr["content"][0]["text"], "Captured region top.");
    assert_eq!(tr["content"][1]["type"], "image");
    assert_eq!(tr["content"][1]["source"]["media_type"], "image/jpeg");

    // Translate same CanonicalRequest -> OpenAI Chat -> CanonicalRequest
    let oai_json = emit_openai_chat(&canon, "openai").expect("emit openai chat");
    // OpenAI cannot accept images in role:"tool" -> must be hoisted into adjacent role:"user"!
    let oai_msgs = oai_json["messages"].as_array().unwrap();
    let tool_idx = oai_msgs.iter().position(|m| m["role"] == "tool").unwrap();
    assert_eq!(oai_msgs[tool_idx]["tool_call_id"], "toolu_01");
    assert_eq!(oai_msgs[tool_idx + 1]["role"], "user");
    assert!(
        oai_msgs[tool_idx + 1]["content"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p["type"] == "image_url")
    );

    let oai_roundtrip = parse_openai_chat(&oai_json).expect("parse emitted openai");
    assert!(oai_roundtrip.has_images());
    assert_eq!(oai_roundtrip.tools.len(), 1);
    assert_eq!(oai_roundtrip.tools[0].name, "capture_screen");

    // Translate CanonicalRequest -> OpenAI Responses (verifying strict: false stamping!)
    let resp_json = emit_openai_responses(&canon).expect("emit openai responses");
    assert_eq!(resp_json["tools"][0]["strict"], false);
    assert_eq!(resp_json["tools"][0]["name"], "capture_screen");
    assert_eq!(resp_json["reasoning"]["effort"], "medium");
    assert_eq!(resp_json["max_output_tokens"], 4096);
    assert!(
        resp_json["instructions"]
            .as_str()
            .unwrap()
            .contains("expert Rust")
    );

    let resp_roundtrip = parse_openai_responses(&resp_json).expect("parse emitted responses");
    assert_eq!(resp_roundtrip.tools.len(), 1);
    assert!(resp_roundtrip.is_thinking_enabled());
    assert!(resp_roundtrip.has_images());

    // Translate CanonicalRequest -> Gemini -> CanonicalRequest
    let gem_json = emit_gemini(&canon).expect("emit gemini");
    assert_eq!(
        gem_json["generationConfig"]["thinkingConfig"]["thinkingBudget"],
        8192
    );
    assert_eq!(
        gem_json["tools"][0]["functionDeclarations"][0]["name"],
        "capture_screen"
    );
    // Verify Gemini resolved `functionResponse.name` from the prior Assistant `ToolUse`!
    let gem_contents = gem_json["contents"].as_array().unwrap();
    let fr = &gem_contents[2]["parts"][0]["functionResponse"];
    assert_eq!(fr["name"], "capture_screen");
    assert_eq!(fr["response"]["result"], "Captured region top.");

    let gem_roundtrip = parse_gemini(&gem_json, "gemini-2.5-pro").expect("parse emitted gemini");
    assert_eq!(gem_roundtrip.model, "gemini-2.5-pro");
    assert_eq!(gem_roundtrip.tools[0].name, "capture_screen");
    assert_eq!(
        gem_roundtrip.thinking.as_ref().unwrap().budget_tokens,
        Some(8192)
    );
    assert!(gem_roundtrip.has_images());

    // Verify all ToolChoice variants translate cleanly across formats
    let mut tc_req = canon.clone();
    tc_req.tool_choice = Some(ToolChoice::Tool {
        name: "capture_screen".into(),
    });
    assert_eq!(
        emit_anthropic_messages(&tc_req).unwrap()["tool_choice"],
        json!({ "type": "tool", "name": "capture_screen" })
    );
    assert_eq!(
        emit_openai_chat(&tc_req, "openai").unwrap()["tool_choice"],
        json!({ "type": "function", "function": { "name": "capture_screen" } })
    );
    assert_eq!(
        emit_openai_responses(&tc_req).unwrap()["tool_choice"],
        json!({ "type": "function", "name": "capture_screen" })
    );
    assert_eq!(
        emit_gemini(&tc_req).unwrap()["toolConfig"]["functionCallingConfig"],
        json!({ "mode": "ANY", "allowedFunctionNames": ["capture_screen"] })
    );
}

#[test]
fn openai_chat_responses_gemini_ollama_inbound_features() {
    // OpenAI Chat with developer role, max_completion_tokens, json_schema, stream_options
    let oai = json!({
        "model": "o3",
        "messages": [
            { "role": "system", "content": "System rule" },
            { "role": "developer", "content": "Developer constraint" },
            { "role": "user", "content": [
                { "type": "text", "text": "Analyze" },
                { "type": "image_url", "image_url": { "url": "data:image/png;base64,AAAA" } }
            ]}
        ],
        "reasoning_effort": "high",
        "max_completion_tokens": 2048,
        "response_format": {
            "type": "json_schema",
            "json_schema": {
                "name": "answer",
                "schema": { "type": "object", "properties": { "ok": { "type": "boolean" } } },
                "strict": true
            }
        },
        "stream": true,
        "stream_options": { "include_usage": true }
    });
    let req = parse_inbound(WireFormat::OpenAiChat, &oai, None).unwrap();
    assert_eq!(req.system.as_deref(), Some("System rule"));
    assert_eq!(req.messages[0].role, CanonicalRole::Developer);
    assert_eq!(req.max_tokens, Some(2048));
    assert!(matches!(
        req.response_format,
        Some(ResponseFormat::JsonSchema { strict: true, .. })
    ));
    assert_eq!(
        req.thinking.as_ref().unwrap().effort.as_deref(),
        Some("high")
    );

    // Emitting back to OpenAI for `o3` uses `max_completion_tokens` and omits `temperature`
    let mut o3_req = req.clone();
    o3_req.temperature = Some(0.3);
    let emitted_o3 = emit_openai_chat(&o3_req, "openai").unwrap();
    assert_eq!(emitted_o3["max_completion_tokens"], 2048);
    assert!(emitted_o3.get("max_tokens").is_none());
    assert!(emitted_o3.get("temperature").is_none());
    assert_eq!(emitted_o3["reasoning_effort"], "high");

    // OpenAI Responses with previous_response_id + string input
    let resp_in = json!({
        "model": "gpt-5-codex",
        "instructions": "Be terse",
        "input": "Write fibonacci in Rust",
        "previous_response_id": "resp_prev_99",
        "reasoning": { "effort": "xhigh" },
        "max_output_tokens": 1024
    });
    let r_canon = parse_openai_responses(&resp_in).unwrap();
    assert_eq!(
        r_canon.extra_params.get("previous_response_id").unwrap(),
        "resp_prev_99"
    );
    assert_eq!(
        r_canon.messages[0].text_content(),
        "Write fibonacci in Rust"
    );
    let r_out = emit_openai_responses(&r_canon).unwrap();
    assert_eq!(r_out["previous_response_id"], "resp_prev_99");
    assert_eq!(r_out["reasoning"]["effort"], "xhigh");

    // Gemini CLI wrapped envelope
    let gem_cli = json!({
        "model": "gemini-2.5-flash",
        "request": {
            "systemInstruction": { "parts": [{ "text": "Act fast" }] },
            "contents": [{ "role": "user", "parts": [{ "text": "Hi!" }] }],
            "generationConfig": {
                "thinkingConfig": { "thinkingBudget": 0 }
            }
        }
    });
    let g_canon = parse_inbound(WireFormat::GeminiCli, &gem_cli, None).unwrap();
    assert_eq!(g_canon.model, "gemini-2.5-flash");
    assert!(!g_canon.is_thinking_enabled());

    // Ollama Chat roundtrip
    let ollama_in = json!({
        "model": "qwen3:32b",
        "messages": [
            { "role": "system", "content": "Local helper" },
            { "role": "user", "content": "Solve 2+2", "images": ["iVBORw0KGgo="] }
        ],
        "think": true,
        "format": "json",
        "options": { "temperature": 0.1, "num_predict": 512, "top_k": 40 },
        "stream": false
    });
    let ol_canon = parse_ollama_chat(&ollama_in).unwrap();
    assert_eq!(ol_canon.model, "qwen3:32b");
    assert!(!ol_canon.stream);
    assert!(ol_canon.is_thinking_enabled());
    assert!(ol_canon.has_images());
    assert_eq!(ol_canon.max_tokens, Some(512));
    assert_eq!(ol_canon.top_k, Some(40));
    let ol_out = emit_ollama_chat(&ol_canon).unwrap();
    assert_eq!(ol_out["think"], true);
    assert_eq!(ol_out["format"], "json");
    assert_eq!(ol_out["options"]["num_predict"], 512);
}

#[test]
fn anthropic_guarantees_non_empty_user_first_alternation() {
    let req = CanonicalRequest {
        model: "claude-sonnet-4-6".into(),
        messages: vec![
            CanonicalMessage::assistant("Starting directly as assistant"),
            CanonicalMessage::user("First user"),
            CanonicalMessage::user("Second adjacent user"),
        ],
        ..Default::default()
    };
    let emitted = emit_anthropic_messages(&req).unwrap();
    let msgs = emitted["messages"].as_array().unwrap();
    // Prepended synthetic user -> assistant -> coalesced user
    assert_eq!(msgs.len(), 3);
    assert_eq!(msgs[0]["role"], "user");
    assert_eq!(msgs[1]["role"], "assistant");
    assert_eq!(msgs[2]["role"], "user");
    assert_eq!(msgs[2]["content"].as_array().unwrap().len(), 2);

    // Empty messages list also gets a non-empty user message
    let empty_req = CanonicalRequest {
        model: "claude-sonnet-4-6".into(),
        ..Default::default()
    };
    let empty_emitted = emit_anthropic_messages(&empty_req).unwrap();
    assert_eq!(empty_emitted["messages"][0]["role"], "user");
}

#[test]
fn unified_thinking_emitter_all_17_formats_and_provider_quirks() {
    assert_eq!(ThinkingFormat::all().len(), 17);

    let thinking = ThinkingConfig {
        enabled: true,
        budget_tokens: Some(12_000),
        effort: Some("high".to_string()),
    };

    // Exercise every single one of the 17 formats
    for &tf in ThinkingFormat::all() {
        let mut obj = serde_json::Map::new();
        obj.insert("max_tokens".into(), json!(4096));
        apply_thinking_to_payload(&mut obj, &thinking, tf, "siliconflow", "deepseek-r1");
        assert!(
            !obj.is_empty(),
            "thinking format {tf:?} produced empty payload"
        );
    }

    // Verify provider-specific emitted keys via `emit_outbound`
    let base_req = CanonicalRequest {
        model: "test-model".into(),
        messages: vec![CanonicalMessage::user("Think hard")],
        temperature: Some(0.0),
        thinking: Some(ThinkingConfig {
            enabled: true,
            budget_tokens: Some(16_384),
            effort: Some("medium".into()),
        }),
        ..Default::default()
    };

    for level in ["max", "ultra"] {
        let mut codex = base_req.clone();
        codex.model = "gpt-6.2-astra".into();
        codex.thinking.as_mut().unwrap().effort = Some(level.into());
        let body = emit_outbound(WireFormat::Codex, &codex, "codex").unwrap();
        assert_eq!(body["reasoning"]["effort"], level);
    }

    let ds = emit_outbound(WireFormat::OpenAiChat, &base_req, "deepseek").unwrap();
    assert_eq!(ds["thinking"]["type"], "enabled");

    let or = emit_outbound(WireFormat::OpenAiChat, &base_req, "openrouter").unwrap();
    assert_eq!(or["reasoning"]["effort"], "medium");
    assert_eq!(or["reasoning"]["max_tokens"], 16_384);

    let qwen = emit_outbound(WireFormat::OpenAiChat, &base_req, "qwen").unwrap();
    assert_eq!(qwen["enable_thinking"], true);
    assert_eq!(qwen["thinking_budget"], 16_384);

    let glm = emit_outbound(WireFormat::OpenAiChat, &base_req, "glm").unwrap();
    assert_eq!(glm["thinking"]["type"], "enabled");

    let mm = emit_outbound(WireFormat::OpenAiChat, &base_req, "minimax").unwrap();
    assert_eq!(mm["reasoning_split"], true);
    // MiniMax clamps temperature 0.0 -> 0.01
    assert!(mm["temperature"].as_f64().unwrap() > 0.0);

    let xai = emit_outbound(WireFormat::OpenAiChat, &base_req, "xai").unwrap();
    // xAI clamps "medium" to "high" (only supports "low" | "high")
    assert_eq!(xai["reasoning_effort"], "high");

    let groq_req = CanonicalRequest {
        model: "deepseek-r1-distill-llama-70b".into(),
        ..base_req.clone()
    };
    let groq = emit_outbound(WireFormat::OpenAiChat, &groq_req, "groq").unwrap();
    assert_eq!(groq["reasoning_effort"], "medium");
    assert_eq!(groq["reasoning_format"], "parsed");

    let cerebras_off = CanonicalRequest {
        thinking: Some(ThinkingConfig {
            enabled: false,
            budget_tokens: None,
            effort: Some("none".into()),
        }),
        ..base_req.clone()
    };
    let cb = emit_outbound(WireFormat::OpenAiChat, &cerebras_off, "cerebras").unwrap();
    assert_eq!(cb["disable_reasoning"], true);

    assert_eq!(
        detect_thinking_format(WireFormat::Gemini, "gemini", "gemini-3-pro"),
        ThinkingFormat::GeminiThinkingLevel
    );
    assert_eq!(
        detect_thinking_format(WireFormat::Gemini, "gemini", "gemini-2.5-pro"),
        ThinkingFormat::GeminiThinkingBudget
    );
}

// ── 2. Non-Streaming Response Translation & Usage Normalization ───────────────

#[test]
fn response_usage_normalization_and_ccr_model_rewriting() {
    // DeepSeek response with `prompt_cache_hit_tokens` + `reasoning_content` + `reasoning_tokens`
    let deepseek_resp = json!({
        "id": "chatcmpl-ds-1",
        "object": "chat.completion",
        "created": 1730000000,
        "model": "deepseek-reasoner",
        "choices": [{
            "index": 0,
            "message": {
                "role": "assistant",
                "reasoning_content": "Step 1: verify math.",
                "content": "The answer is 42."
            },
            "finish_reason": "stop"
        }],
        "usage": {
            "prompt_tokens": 1000,
            "completion_tokens": 250,
            "total_tokens": 1250,
            "prompt_cache_hit_tokens": 800,
            "prompt_cache_miss_tokens": 200,
            "completion_tokens_details": { "reasoning_tokens": 180 }
        }
    });

    let canon =
        parse_upstream_response(WireFormat::OpenAiChat, &deepseek_resp, "deepseek-reasoner")
            .unwrap();
    assert_eq!(canon.usage.input_tokens, 1000);
    assert_eq!(canon.usage.output_tokens, 250);
    assert_eq!(canon.usage.cache_read_tokens, 800);
    assert_eq!(canon.usage.reasoning_tokens, 180);
    assert_eq!(
        canon.thinking_text().as_deref(),
        Some("Step 1: verify math.")
    );
    assert_eq!(canon.text(), "The answer is 42.");

    // Emit back to Anthropic client with CCR model rewrite (`claude-sonnet-4-6`)
    let client_anth = emit_client_response(
        WireFormat::AnthropicMessages,
        &canon,
        Some("claude-sonnet-4-6"),
    )
    .unwrap();
    assert_eq!(client_anth["model"], "claude-sonnet-4-6");
    assert_eq!(client_anth["stop_reason"], "end_turn");
    assert_eq!(client_anth["content"][0]["type"], "thinking");
    assert_eq!(client_anth["content"][1]["type"], "text");
    assert_eq!(client_anth["usage"]["cache_read_input_tokens"], 800);

    // OpenAI `prompt_tokens_details.cached_tokens` normalization
    let oai_resp = json!({
        "id": "chatcmpl-oai-2",
        "model": "gpt-4o",
        "choices": [{
            "index": 0,
            "message": { "role": "assistant", "content": "OK" },
            "finish_reason": "stop"
        }],
        "usage": {
            "prompt_tokens": 500,
            "completion_tokens": 50,
            "total_tokens": 550,
            "prompt_tokens_details": { "cached_tokens": 350 },
            "completion_tokens_details": { "reasoning_tokens": 12 }
        }
    });
    let oai_canon = parse_upstream_response(WireFormat::OpenAiChat, &oai_resp, "gpt-4o").unwrap();
    assert_eq!(oai_canon.usage.cache_read_tokens, 350);
    assert_eq!(oai_canon.usage.reasoning_tokens, 12);

    // Anthropic response with cache_creation + cache_read -> emit as OpenAI Responses
    let anth_resp = json!({
        "id": "msg_123",
        "type": "message",
        "role": "assistant",
        "model": "claude-opus-4-6",
        "content": [
            { "type": "thinking", "thinking": "Checking...", "signature": "sig_xyz" },
            { "type": "tool_use", "id": "toolu_7", "name": "read_file", "input": { "path": "Cargo.toml" } }
        ],
        "stop_reason": "tool_use",
        "usage": {
            "input_tokens": 400,
            "output_tokens": 120,
            "cache_read_input_tokens": 2000,
            "cache_creation_input_tokens": 500
        }
    });
    let anth_canon =
        parse_upstream_response(WireFormat::AnthropicMessages, &anth_resp, "claude-opus-4-6")
            .unwrap();
    assert_eq!(anth_canon.usage.cache_read_tokens, 2000);
    assert_eq!(anth_canon.usage.cache_write_tokens, 500);
    assert_eq!(anth_canon.finish_reason, Some(FinishReason::ToolCalls));

    let resp_out =
        emit_client_response(WireFormat::OpenAiResponses, &anth_canon, Some("gpt-5")).unwrap();
    assert_eq!(resp_out["model"], "gpt-5");
    assert_eq!(resp_out["output"][0]["type"], "reasoning");
    assert_eq!(resp_out["output"][1]["type"], "function_call");
    assert_eq!(resp_out["output"][1]["name"], "read_file");

    // Gemini response -> Ollama response
    let gem_resp = json!({
        "responseId": "gem_1",
        "modelVersion": "gemini-2.5-pro",
        "candidates": [{
            "content": {
                "role": "model",
                "parts": [
                    { "text": "Thinking about it", "thought": true, "thoughtSignature": "tsig_1" },
                    { "text": "Done!" }
                ]
            },
            "finishReason": "STOP"
        }],
        "usageMetadata": {
            "promptTokenCount": 300,
            "candidatesTokenCount": 40,
            "cachedContentTokenCount": 100,
            "thoughtsTokenCount": 25,
            "totalTokenCount": 365
        }
    });
    let gem_canon =
        parse_upstream_response(WireFormat::Gemini, &gem_resp, "gemini-2.5-pro").unwrap();
    assert_eq!(gem_canon.usage.cache_read_tokens, 100);
    assert_eq!(gem_canon.usage.reasoning_tokens, 25);
    let ol_out = emit_client_response(WireFormat::Ollama, &gem_canon, Some("local-gem")).unwrap();
    assert_eq!(ol_out["model"], "local-gem");
    assert_eq!(ol_out["message"]["content"], "Done!");
    assert_eq!(ol_out["message"]["thinking"], "Thinking about it");
}

// ── 3. Stateful SSE Stream Translation ────────────────────────────────────────

fn parse_sse_events(raw: &str) -> Vec<(Option<String>, String)> {
    let mut events = Vec::new();
    let mut cur_ev: Option<String> = None;
    let mut cur_data: Vec<String> = Vec::new();
    for line in raw.lines() {
        if line.is_empty() {
            if !cur_data.is_empty() {
                events.push((cur_ev.take(), cur_data.join("\n")));
                cur_data.clear();
            }
        } else if let Some(ev) = line.strip_prefix("event:") {
            cur_ev = Some(ev.trim().to_string());
        } else if let Some(d) = line.strip_prefix("data:") {
            cur_data.push(d.strip_prefix(' ').unwrap_or(d).to_string());
        }
    }
    if !cur_data.is_empty() {
        events.push((cur_ev.take(), cur_data.join("\n")));
    }
    events
}

#[test]
fn upstream_workbuddy_empty_finish_reason_is_not_a_stop() {
    let mut stream = SseStreamTranslator::new(
        WireFormat::OpenAiChat,
        WireFormat::AnthropicMessages,
        "test",
    );
    stream
        .feed_chunk(
            b"data: {\"choices\":[{\"delta\":{\"content\":\"hello\"},\"finish_reason\":\"\"}]}\n\n",
        )
        .unwrap();
    assert_eq!(stream.finish_reason(), None);
    stream.feed_chunk(b"data: {\"choices\":[{\"delta\":{},\"finish_reason\":\"length\"}]}\n\ndata: [DONE]\n\n").unwrap();
    assert_eq!(stream.finish_reason(), Some(FinishReason::Length));
}

#[test]
fn upstream_error_envelopes_are_not_successful_completions() {
    for (format, body) in [
        (
            WireFormat::Codex,
            json!({"status":"failed","output":[],"error":{"message":"failure"}}),
        ),
        (
            WireFormat::OpenAiResponses,
            json!({"type":"response.failed","response":{"status":"failed"}}),
        ),
        (
            WireFormat::OpenAiChat,
            json!({"error":{"message":"failure"}}),
        ),
    ] {
        assert!(
            parse_upstream_response(format, &body, "test").is_err(),
            "{format:?}"
        );
    }
}

#[test]
fn upstream_tool_stop_and_reasoning_survive_json_translation() {
    let tool = parse_upstream_response(WireFormat::OpenAiResponses, &json!({"status":"completed","error":null,"output":[{"type":"function_call","call_id":"abc","name":"read","arguments":"{}"}]}), "test").unwrap();
    let msg = emit_client_response(WireFormat::AnthropicMessages, &tool, None).unwrap();
    assert_eq!(msg["stop_reason"], "tool_use");
    let chat = parse_upstream_response(WireFormat::OpenAiChat, &json!({"choices":[{"message":{"content":"answer","reasoning_content":"thought"},"finish_reason":"stop"}]}), "test").unwrap();
    let out = emit_client_response(WireFormat::OpenAiChat, &chat, None).unwrap();
    assert_eq!(out["choices"][0]["message"]["reasoning_content"], "thought");
    assert_eq!(out["choices"][0]["message"]["content"], "answer");
}

#[test]
fn sse_openai_to_anthropic_with_thinking_text_tools_usage_and_tiny_chunks() {
    let upstream_stream = concat!(
        ": OPENROUTER PROCESSING\n\n",
        "data: {\"id\":\"chatcmpl-99\",\"object\":\"chat.completion.chunk\",\"model\":\"deepseek-r1\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"reasoning_content\":\"Let me think \"},\"finish_reason\":null}]}\n\n",
        "data: {\"id\":\"chatcmpl-99\",\"object\":\"chat.completion.chunk\",\"model\":\"deepseek-r1\",\"choices\":[{\"index\":0,\"delta\":{\"reasoning_content\":\"carefully.\"},\"finish_reason\":null}]}\n\n",
        "data: {\"id\":\"chatcmpl-99\",\"object\":\"chat.completion.chunk\",\"model\":\"deepseek-r1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Checking \"},\"finish_reason\":null}]}\n\n",
        "data: {\"id\":\"chatcmpl-99\",\"object\":\"chat.completion.chunk\",\"model\":\"deepseek-r1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"weather now.\"},\"finish_reason\":null}]}\n\n",
        "data: {\"id\":\"chatcmpl-99\",\"object\":\"chat.completion.chunk\",\"model\":\"deepseek-r1\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_w1\",\"type\":\"function\",\"function\":{\"name\":\"get_weather\",\"arguments\":\"{\\\"city\\\":\"}}]},\"finish_reason\":null}]}\n\n",
        "data: {\"id\":\"chatcmpl-99\",\"object\":\"chat.completion.chunk\",\"model\":\"deepseek-r1\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"function\":{\"arguments\":\"\\\"Tokyo\\\"}\"}}]},\"finish_reason\":null}]}\n\n",
        "data: {\"id\":\"chatcmpl-99\",\"object\":\"chat.completion.chunk\",\"model\":\"deepseek-r1\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: {\"id\":\"chatcmpl-99\",\"object\":\"chat.completion.chunk\",\"model\":\"deepseek-r1\",\"choices\":[],\"usage\":{\"prompt_tokens\":320,\"completion_tokens\":85,\"total_tokens\":405,\"prompt_cache_hit_tokens\":200}}\n\n",
        "data: [DONE]\n\n",
    );

    let mut translator = SseStreamTranslator::new(
        WireFormat::OpenAiChat,
        WireFormat::AnthropicMessages,
        "claude-sonnet-4-6",
    );

    // Feed stream in tiny 7-byte chunks to stress-test cross-chunk SSE buffering!
    let mut output = String::new();
    for chunk in upstream_stream.as_bytes().chunks(7) {
        for frame in translator.feed_chunk(chunk).unwrap() {
            output.push_str(&frame);
        }
    }
    for frame in translator.finish() {
        output.push_str(&frame);
    }

    assert!(translator.is_finished());
    assert!(translator.has_emitted_content());
    assert_eq!(translator.accumulated_thinking(), "Let me think carefully.");
    assert_eq!(translator.accumulated_text(), "Checking weather now.");
    assert_eq!(translator.accumulated_tool_calls().len(), 1);
    assert_eq!(translator.accumulated_tool_calls()[0].id, "call_w1");
    assert_eq!(translator.accumulated_tool_calls()[0].name, "get_weather");
    assert_eq!(
        translator.accumulated_tool_calls()[0].arguments,
        "{\"city\":\"Tokyo\"}"
    );
    assert_eq!(translator.usage().input_tokens, 320);
    assert_eq!(translator.usage().output_tokens, 85);
    assert_eq!(translator.usage().cache_read_tokens, 200);
    assert_eq!(translator.finish_reason(), Some(FinishReason::ToolCalls));

    let events = parse_sse_events(&output);
    let event_names: Vec<&str> = events.iter().filter_map(|(ev, _)| ev.as_deref()).collect();

    assert_eq!(
        event_names,
        vec![
            "message_start",
            "content_block_start", // 0: thinking
            "content_block_delta", // thinking_delta 1
            "content_block_delta", // thinking_delta 2
            "content_block_stop",  // stop 0
            "content_block_start", // 1: text
            "content_block_delta", // text_delta 1
            "content_block_delta", // text_delta 2
            "content_block_stop",  // stop 1
            "content_block_start", // 2: tool_use
            "content_block_delta", // input_json_delta 1
            "content_block_delta", // input_json_delta 2
            "content_block_stop",  // stop 2
            "message_delta",       // stop_reason: tool_use + usage
            "message_stop",
        ]
    );

    // Verify client model override in message_start
    let msg_start: Value = serde_json::from_str(&events[0].1).unwrap();
    assert_eq!(msg_start["message"]["model"], "claude-sonnet-4-6");

    // Verify monotonically increasing content block indices 0, 1, 2
    let b0: Value = serde_json::from_str(&events[1].1).unwrap();
    let b1: Value = serde_json::from_str(&events[5].1).unwrap();
    let b2: Value = serde_json::from_str(&events[9].1).unwrap();
    assert_eq!(b0["index"], 0);
    assert_eq!(b0["content_block"]["type"], "thinking");
    assert_eq!(b1["index"], 1);
    assert_eq!(b1["content_block"]["type"], "text");
    assert_eq!(b2["index"], 2);
    assert_eq!(b2["content_block"]["type"], "tool_use");
    assert_eq!(b2["content_block"]["id"], "call_w1");

    // Verify message_delta carries stop_reason = "tool_use" and normalized cache usage
    let msg_delta: Value = serde_json::from_str(&events[13].1).unwrap();
    assert_eq!(msg_delta["delta"]["stop_reason"], "tool_use");
    assert_eq!(msg_delta["usage"]["output_tokens"], 85);
    assert_eq!(msg_delta["usage"]["cache_read_input_tokens"], 200);
}

#[test]
fn sse_anthropic_to_openai_chat_with_thinking_signature_and_tool_calls() {
    let anth_sse = concat!(
        "event: message_start\n",
        "data: {\"type\":\"message_start\",\"message\":{\"id\":\"msg_a1\",\"type\":\"message\",\"role\":\"assistant\",\"model\":\"claude-opus-4-6\",\"content\":[],\"usage\":{\"input_tokens\":120,\"output_tokens\":1,\"cache_read_input_tokens\":500}}}\n\n",
        "event: content_block_start\n",
        "data: {\"type\":\"content_block_start\",\"index\":0,\"content_block\":{\"type\":\"thinking\",\"thinking\":\"\"}}\n\n",
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"thinking_delta\",\"thinking\":\"Planning tool call.\"}}\n\n",
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":0,\"delta\":{\"type\":\"signature_delta\",\"signature\":\"sig_full_999\"}}\n\n",
        "event: content_block_stop\n",
        "data: {\"type\":\"content_block_stop\",\"index\":0}\n\n",
        "event: content_block_start\n",
        "data: {\"type\":\"content_block_start\",\"index\":1,\"content_block\":{\"type\":\"text\",\"text\":\"\"}}\n\n",
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":1,\"delta\":{\"type\":\"text_delta\",\"text\":\"Running search.\"}}\n\n",
        "event: content_block_stop\n",
        "data: {\"type\":\"content_block_stop\",\"index\":1}\n\n",
        "event: content_block_start\n",
        "data: {\"type\":\"content_block_start\",\"index\":2,\"content_block\":{\"type\":\"tool_use\",\"id\":\"toolu_42\",\"name\":\"grep\",\"input\":{}}}\n\n",
        "event: content_block_delta\n",
        "data: {\"type\":\"content_block_delta\",\"index\":2,\"delta\":{\"type\":\"input_json_delta\",\"partial_json\":\"{\\\"pattern\\\":\\\"fn main\\\"}\"}}\n\n",
        "event: content_block_stop\n",
        "data: {\"type\":\"content_block_stop\",\"index\":2}\n\n",
        "event: message_delta\n",
        "data: {\"type\":\"message_delta\",\"delta\":{\"stop_reason\":\"tool_use\"},\"usage\":{\"output_tokens\":60}}\n\n",
        "event: message_stop\n",
        "data: {\"type\":\"message_stop\"}\n\n",
    );

    let mut translator = SseStreamTranslator::new(
        WireFormat::AnthropicMessages,
        WireFormat::OpenAiChat,
        "gpt-4o-compat",
    );

    let frames = translator.feed_chunk_bytes(anth_sse.as_bytes()).unwrap();
    let full: String = frames
        .iter()
        .map(|b| std::str::from_utf8(b).unwrap())
        .collect();

    assert!(translator.is_finished());
    assert_eq!(
        translator.accumulated_thinking_signature(),
        Some("sig_full_999")
    );
    assert_eq!(translator.usage().input_tokens, 120);
    assert_eq!(translator.usage().output_tokens, 60);
    assert_eq!(translator.usage().cache_read_tokens, 500);
    assert_eq!(translator.usage().total_tokens, 680);

    let events = parse_sse_events(&full);
    assert_eq!(events.last().unwrap().1, "[DONE]");

    // Parse all JSON data frames before [DONE]
    let chunks: Vec<Value> = events
        .iter()
        .filter(|(_, d)| d != "[DONE]")
        .map(|(_, d)| serde_json::from_str(d).unwrap())
        .collect();

    assert_eq!(chunks[0]["model"], "gpt-4o-compat");
    assert_eq!(chunks[0]["choices"][0]["delta"]["role"], "assistant");
    assert!(
        chunks
            .iter()
            .any(|c| c["choices"][0]["delta"]["reasoning_content"] == "Planning tool call.")
    );
    assert!(
        chunks
            .iter()
            .any(|c| c["choices"][0]["delta"]["content"] == "Running search.")
    );
    // Anthropic block index 2 MUST be re-indexed to OpenAI 0-based tool_calls index 0!
    assert!(
        chunks
            .iter()
            .any(|c| c["choices"][0]["delta"]["tool_calls"][0]["index"] == 0
                && c["choices"][0]["delta"]["tool_calls"][0]["id"] == "toolu_42")
    );
    assert!(
        chunks
            .iter()
            .any(|c| c["choices"][0]["finish_reason"] == "tool_calls")
    );
    assert!(
        chunks
            .iter()
            .any(|c| c["usage"]["prompt_tokens_details"]["cached_tokens"] == 500)
    );
}

#[test]
fn sse_responses_gemini_ollama_and_terminal_error_frames() {
    // OpenAI Responses -> Anthropic
    let responses_sse = concat!(
        "event: response.created\n",
        "data: {\"type\":\"response.created\",\"response\":{\"id\":\"resp_1\",\"model\":\"gpt-5\"}}\n\n",
        "event: response.output_text.delta\n",
        "data: {\"type\":\"response.output_text.delta\",\"output_index\":0,\"delta\":\"Hello from Codex!\"}\n\n",
        "event: response.completed\n",
        "data: {\"type\":\"response.completed\",\"response\":{\"id\":\"resp_1\",\"usage\":{\"input_tokens\":10,\"output_tokens\":5,\"total_tokens\":15}}}\n\n",
    );
    let mut t1 = SseStreamTranslator::new(
        WireFormat::OpenAiResponses,
        WireFormat::AnthropicMessages,
        "claude-sonnet-4-6",
    );
    let out1 = t1.feed_chunk(responses_sse.as_bytes()).unwrap().join("");
    assert!(out1.contains("event: message_start"));
    assert!(out1.contains("Hello from Codex!"));
    assert!(out1.contains("event: message_stop"));

    // Ollama NDJSON -> OpenAI Responses
    let ollama_ndjson = concat!(
        "{\"model\":\"llama3.3\",\"message\":{\"role\":\"assistant\",\"content\":\"Hi \"},\"done\":false}\n",
        "{\"model\":\"llama3.3\",\"message\":{\"role\":\"assistant\",\"content\":\"there!\"},\"done\":false}\n",
        "{\"model\":\"llama3.3\",\"message\":{\"role\":\"assistant\",\"content\":\"\"},\"done\":true,\"done_reason\":\"stop\",\"prompt_eval_count\":12,\"eval_count\":4}\n",
    );
    let mut t2 = SseStreamTranslator::new(
        WireFormat::Ollama,
        WireFormat::OpenAiResponses,
        "gpt-5-mini",
    );
    let out2 = t2.feed_chunk(ollama_ndjson.as_bytes()).unwrap().join("");
    assert!(out2.contains("event: response.created"));
    assert!(out2.contains("event: response.output_text.delta"));
    assert!(out2.contains("event: response.completed"));
    assert_eq!(t2.accumulated_text(), "Hi there!");
    assert_eq!(t2.usage().input_tokens, 12);
    assert_eq!(t2.usage().output_tokens, 4);

    // Gemini SSE -> OpenAI Chat
    let gemini_sse = "data: {\"candidates\":[{\"content\":{\"role\":\"model\",\"parts\":[{\"text\":\"Gemini reply\"}]},\"finishReason\":\"STOP\"}],\"usageMetadata\":{\"promptTokenCount\":20,\"candidatesTokenCount\":8,\"totalTokenCount\":28}}\n\n";
    let mut t3 = SseStreamTranslator::new(WireFormat::Gemini, WireFormat::OpenAiChat, "gpt-4o");
    let out3 = t3.feed_chunk(gemini_sse.as_bytes()).unwrap().join("");
    assert!(out3.contains("Gemini reply"));
    assert!(out3.contains("data: [DONE]"));

    // CCR `sse-terminal` error frames across every protocol
    let err_anth = emit_terminal_error(WireFormat::AnthropicMessages, "upstream timeout");
    assert!(err_anth.starts_with("event: error\n"));
    assert!(err_anth.contains("upstream timeout"));

    let err_oai = emit_terminal_error(WireFormat::OpenAiChat, "rate limited");
    assert!(err_oai.contains("rate limited"));
    assert!(err_oai.ends_with("data: [DONE]\n\n"));

    let err_resp = emit_terminal_error(WireFormat::OpenAiResponses, "socket reset");
    assert!(err_resp.contains("event: error"));
    assert!(err_resp.contains("event: response.failed"));

    let err_gem = emit_terminal_error(WireFormat::Gemini, "503 unavailable");
    assert!(err_gem.contains("503 unavailable"));

    let err_ol = emit_terminal_error(WireFormat::Ollama, "model crashed");
    let ol_val: Value = serde_json::from_str(err_ol.trim()).unwrap();
    assert_eq!(ol_val["error"], "model crashed");
    assert_eq!(ol_val["done"], true);
}

// ── 4. Compatibility Bridges (CCR + 9router) ──────────────────────────────────

#[test]
fn bridges_tool_image_hoisting_subagent_extraction_cache_control_and_signature_cache() {
    let sig_cache = Arc::new(ThinkingSignatureCache::new(16));
    sig_cache.store("Plan A\nPlan B", "cached_sig_007");

    let mut req = CanonicalRequest {
        model: "claude-opus-4-6".into(),
        system: Some(
            "<CCR-SUBAGENT-MODEL>deepseek,deepseek-chat</CCR-SUBAGENT-MODEL>\nYou are a coder."
                .into(),
        ),
        messages: vec![
            CanonicalMessage::user("Take two screenshots."),
            CanonicalMessage {
                role: CanonicalRole::Assistant,
                content: vec![
                    ContentPart::thinking("Plan A", None),
                    ContentPart::thinking("Plan B", None),
                    ContentPart::tool_use("tc_1", "snap", json!({ "n": 1 })),
                    ContentPart::tool_use("tc_2", "snap", json!({ "n": 2 })),
                ],
                name: None,
                tool_call_id: None,
            },
            CanonicalMessage {
                role: CanonicalRole::Tool,
                content: vec![
                    ContentPart::tool_result("tc_1", "", false),
                    ContentPart::image_base64("image/png", "PNG1"),
                ],
                name: Some("snap".into()),
                tool_call_id: Some("tc_1".into()),
            },
            CanonicalMessage {
                role: CanonicalRole::Tool,
                content: vec![
                    ContentPart::tool_result("tc_2", "Second ok", false),
                    ContentPart::image_url("https://example.com/2.png", None),
                ],
                name: Some("snap".into()),
                tool_call_id: Some("tc_2".into()),
            },
        ],
        tools: vec![CanonicalTool {
            name: "snap".into(),
            description: Some("Take screenshot".into()),
            input_schema: json!({ "type": "object" }),
            tool_type: Some("function".into()),
            cache_control: None,
        }],
        ..Default::default()
    };

    let opts = BridgeOptions {
        target_format: WireFormat::OpenAiChat,
        coalesce_reasoning: true,
        signature_cache: Some(Arc::clone(&sig_cache)),
        hoist_tool_result_images: true,
        cache_control_anchoring: false,
        extract_subagent_tag: true,
        prepend_system: Some("Global prefix.".into()),
        append_system: Some("Global suffix.".into()),
    };

    let report = apply_bridges(&mut req, &opts);
    assert_eq!(
        report.subagent_model.as_deref(),
        Some("deepseek,deepseek-chat")
    );
    assert_eq!(report.coalesced_thinking_blocks, 1);
    assert_eq!(report.restored_signatures, 1);
    assert_eq!(report.hoisted_images, 2);

    // Subagent tag cleanly stripped and prepend/append injected
    let sys = req.combined_system_text().unwrap();
    assert!(!sys.contains("CCR-SUBAGENT-MODEL"));
    assert!(sys.starts_with("Global prefix."));
    assert!(sys.contains("You are a coder."));
    assert!(sys.ends_with("Global suffix."));

    // Coalesced thinking block received restored signature from ThinkingSignatureCache
    assert!(matches!(
        &req.messages[1].content[0],
        ContentPart::Thinking { text, signature }
            if text == "Plan A\nPlan B" && signature.as_deref() == Some("cached_sig_007")
    ));

    // Both Tool messages stay contiguous right after Assistant, and hoisted images live in the User message AFTER both Tool messages!
    assert_eq!(req.messages.len(), 5);
    assert_eq!(req.messages[2].role, CanonicalRole::Tool);
    assert_eq!(req.messages[3].role, CanonicalRole::Tool);
    assert!(!req.messages[2].has_images());
    assert!(!req.messages[3].has_images());
    assert_eq!(req.messages[4].role, CanonicalRole::User);
    assert!(req.messages[4].has_images());
    assert_eq!(req.messages[4].content.len(), 3); // caption + 2 hoisted images

    // Test `<UR-SUBAGENT-MODEL>` extraction from first user message
    let mut ur_req = CanonicalRequest {
        model: "auto".into(),
        messages: vec![CanonicalMessage::user(
            "<UR-SUBAGENT-MODEL>openrouter,anthropic/claude-haiku-4-5</UR-SUBAGENT-MODEL> Summarize this",
        )],
        ..Default::default()
    };
    assert_eq!(
        extract_subagent_model(&mut ur_req).as_deref(),
        Some("openrouter,anthropic/claude-haiku-4-5")
    );
    assert_eq!(ur_req.messages[0].text_content(), "Summarize this");

    // Test 4-marker Anthropic `cache_control` anchoring (strictly capped at 4)
    let mut anth_req = CanonicalRequest {
        model: "claude-opus-4-6".into(),
        system: Some("Long coding system prompt".into()),
        tools: vec![
            CanonicalTool {
                name: "t1".into(),
                description: None,
                input_schema: json!({ "type": "object" }),
                tool_type: None,
                cache_control: None,
            },
            CanonicalTool {
                name: "t2".into(),
                description: None,
                input_schema: json!({ "type": "object" }),
                tool_type: None,
                cache_control: None,
            },
        ],
        messages: vec![
            CanonicalMessage::user("Turn 1"),
            CanonicalMessage::assistant("Reply 1"),
            CanonicalMessage::user("Turn 2"),
            CanonicalMessage::assistant("Reply 2"),
            CanonicalMessage::user("Turn 3"),
        ],
        ..Default::default()
    };
    let added = anchor_cache_control(&mut anth_req);
    assert_eq!(added, 4);
    // Calling a second time must be idempotent and never exceed 4!
    assert_eq!(anchor_cache_control(&mut anth_req), 0);
    assert!(matches!(
        anth_req.system_parts.last(),
        Some(ContentPart::Text {
            cache_control: Some(CacheControl { .. }),
            ..
        })
    ));
    assert!(anth_req.tools[0].cache_control.is_none());
    assert!(anth_req.tools[1].cache_control.is_some());

    // Direct standalone hoist + coalesce check
    let mut empty_sig_req = CanonicalRequest::default();
    assert_eq!(
        coalesce_anthropic_reasoning(&mut empty_sig_req, None),
        (0, 0)
    );
    assert_eq!(hoist_tool_result_images(&mut empty_sig_req), 0);
}

// ── 5. Token Savers & Context Compression ─────────────────────────────────────

#[test]
fn compress_all_modes_save_tokens_and_preserve_tool_pairing() {
    // 1. Off mode is a strict no-op
    let mut off_req = CanonicalRequest {
        model: "gpt-4o".into(),
        system: Some("Hello\n\n\n\nWorld".into()),
        messages: vec![CanonicalMessage::user("Hi   ")],
        ..Default::default()
    };
    let off_stats = compress_request(&mut off_req, TokenSaverMode::Off);
    assert!(!off_stats.modified);
    assert_eq!(off_stats.tokens_saved, 0);

    // 2. Lite mode deduplicates repeated system blocks & trims whitespace
    let mut lite_req = CanonicalRequest {
        model: "gpt-4o".into(),
        system: Some(
            "Follow all coding rules carefully.\n\nFollow all coding rules carefully.\n\n\n\nBe accurate.   "
                .into(),
        ),
        messages: vec![CanonicalMessage::user("Line 1   \n\n\n\nLine 2   ")],
        ..Default::default()
    };
    let lite_stats = compress_request(&mut lite_req, TokenSaverMode::Lite);
    assert!(lite_stats.modified);
    assert!(lite_stats.tokens_saved > 0);
    assert_eq!(
        lite_req.system.as_deref(),
        Some("Follow all coding rules carefully.\n\nBe accurate.")
    );

    // 3. RTK mode strips ANSI escape codes, spinners, build noise, and passing tests while preserving failures!
    let mut rtk_output = String::new();
    rtk_output.push_str("\x1b[32m   Compiling serde v1.0.200\x1b[0m\n");
    rtk_output.push_str("\x1b[32m   Compiling tokio v1.40.0\x1b[0m\n");
    rtk_output.push_str("\x1b[32m   Compiling axum v0.8.0\x1b[0m\n");
    rtk_output.push_str("\x1b[32m   Compiling ur-core v1.0.0\x1b[0m\n");
    for i in 0..15 {
        rtk_output.push_str(&format!("test suite::test_case_{i} ... ok\n"));
    }
    rtk_output.push_str("test suite::test_critical_bug ... FAILED\n");
    rtk_output.push_str("error[E0308]: mismatched types\n");
    rtk_output.push_str("========================================\n");

    let mut rtk_req = CanonicalRequest {
        model: "claude-sonnet-4-6".into(),
        messages: vec![
            CanonicalMessage::user("Run cargo test"),
            CanonicalMessage {
                role: CanonicalRole::Tool,
                content: vec![ContentPart::tool_result("tc_test", rtk_output, true)],
                name: Some("bash".into()),
                tool_call_id: Some("tc_test".into()),
            },
        ],
        ..Default::default()
    };
    let rtk_stats = compress_request(&mut rtk_req, TokenSaverMode::Rtk);
    assert!(rtk_stats.modified);
    assert!(rtk_stats.tokens_saved > 0);
    assert_eq!(rtk_stats.tool_outputs_trimmed, 1);
    let cleaned = match &rtk_req.messages[1].content[0] {
        ContentPart::ToolResult { content, .. } => content.as_str(),
        _ => panic!("expected tool result"),
    };
    assert!(!cleaned.contains("\x1b["));
    assert!(cleaned.contains("test suite::test_critical_bug ... FAILED"));
    assert!(cleaned.contains("error[E0308]: mismatched types"));
    assert!(cleaned.contains("omitted"));

    // 4. Caveman mode injects concise guidance & truncates huge multi-byte UTF-8 tool output safely
    let huge_cjk = "测试数据日志内容".repeat(500);
    let mut caveman_req = CanonicalRequest {
        model: "gpt-4o".into(),
        messages: vec![
            CanonicalMessage::user("Summarize logs"),
            CanonicalMessage {
                role: CanonicalRole::Tool,
                content: vec![ContentPart::tool_result("tc_log", huge_cjk, false)],
                name: None,
                tool_call_id: Some("tc_log".into()),
            },
        ],
        ..Default::default()
    };
    let caveman_stats = compress_request(&mut caveman_req, TokenSaverMode::Caveman);
    assert!(caveman_stats.modified);
    assert!(caveman_stats.tokens_saved > 0);
    assert!(
        caveman_req
            .combined_system_text()
            .unwrap()
            .contains("Respond concisely")
    );
    let trunc_content = match &caveman_req.messages[1].content[0] {
        ContentPart::ToolResult { content, .. } => content.as_str(),
        _ => panic!("expected tool result"),
    };
    assert!(trunc_content.contains("truncated"));

    // 5. CcrTrim & Aggressive trim middle history while preserving first user turn, latest turns, and atomic ToolUse+ToolResult groups
    let mut long_msgs = vec![CanonicalMessage::user(
        "Initial project goal: build Ultimate Router.",
    )];
    for turn in 0..12 {
        long_msgs.push(CanonicalMessage {
            role: CanonicalRole::Assistant,
            content: vec![ContentPart::tool_use(
                format!("call_{turn}"),
                "read_file",
                json!({ "turn": turn }),
            )],
            name: None,
            tool_call_id: None,
        });
        long_msgs.push(CanonicalMessage {
            role: CanonicalRole::Tool,
            content: vec![ContentPart::tool_result(
                format!("call_{turn}"),
                format!("Long file contents for turn {turn} with extra words to consume tokens."),
                false,
            )],
            name: Some("read_file".into()),
            tool_call_id: Some(format!("call_{turn}")),
        });
    }
    long_msgs.push(CanonicalMessage::user("Final question about deployment."));

    let mut trim_req = CanonicalRequest {
        model: "claude-opus-4-6".into(),
        system: Some("System prompt preserved.".into()),
        messages: long_msgs.clone(),
        ..Default::default()
    };
    let trim_stats = compress_request(&mut trim_req, TokenSaverMode::CcrTrim);
    assert!(trim_stats.modified);
    assert!(trim_stats.messages_removed > 0);
    assert!(trim_stats.tokens_saved > 0);
    assert!(trim_stats.savings_pct > 20.0);
    // First user turn and final user turn preserved!
    assert_eq!(
        trim_req.messages[0].text_content(),
        "Initial project goal: build Ultimate Router."
    );
    assert_eq!(
        trim_req.messages.last().unwrap().text_content(),
        "Final question about deployment."
    );
    // Verify NO orphaned Tool message without preceding Assistant ToolUse!
    for (idx, msg) in trim_req.messages.iter().enumerate() {
        if msg.role == CanonicalRole::Tool {
            assert!(idx > 0);
            assert_eq!(trim_req.messages[idx - 1].role, CanonicalRole::Assistant);
        }
    }

    let mut agg_req = CanonicalRequest {
        model: "claude-opus-4-6".into(),
        system: Some("System prompt.\n\nSystem prompt.".into()),
        messages: long_msgs,
        ..Default::default()
    };
    let agg_stats = compress_request(&mut agg_req, TokenSaverMode::Aggressive);
    assert!(agg_stats.modified);
    assert!(agg_stats.tokens_saved > 0);
}

// ── 6. Opt-in PII Redaction Vault & Reversible Detokenizer ────────────────────

#[test]
fn pii_vault_redacts_and_restores_requests_responses_and_split_streams() {
    let vault = PiiVault::new();

    let mut req = CanonicalRequest {
        model: "gpt-4o".into(),
        system: Some(
            "Support ticket for alice@example.com on host 192.168.1.42 (DNS 8.8.8.8).".into(),
        ),
        messages: vec![
            CanonicalMessage::user(
                "Contact alice@example.com or bob@corp.io.\n\
                 OpenAI key: sk-proj-abcdefghijklmnopqrstuvwxyz123456\n\
                 GitHub token: ghp_ABCDEFGHIJKLMNOPQRSTUVWXYZ1234567890\n\
                 AWS key: AKIAIOSFODNN7EXAMPLE\n\
                 SSN: 123-45-6789 (invalid: 000-12-3456)\n\
                 Card: 4532-0151-1283-0366 (non-luhn: 4532-0151-1283-0367)\n\
                 Internal IP: 10.24.0.8 and 172.16.5.9",
            ),
            CanonicalMessage {
                role: CanonicalRole::Assistant,
                content: vec![ContentPart::tool_use(
                    "call_1",
                    "send_mail",
                    json!({ "to": "alice@example.com" }),
                )],
                name: None,
                tool_call_id: None,
            },
        ],
        ..Default::default()
    };

    let stats = vault.redact_request(&mut req);
    assert_eq!(stats.total_replacements, 12);
    assert_eq!(stats.unique_entries, 10);

    let sys = req.system.as_deref().unwrap();
    assert!(!sys.contains("alice@example.com"));
    assert!(!sys.contains("192.168.1.42"));
    // Public IPv4 8.8.8.8 must NOT be redacted
    assert!(sys.contains("8.8.8.8"));
    assert!(sys.contains("<PII_EMAIL_1>"));
    assert!(sys.contains("<PII_IP_1>"));

    let user_text = req.messages[0].text_content();
    // Deterministic session token reuse: alice@example.com maps to the SAME <PII_EMAIL_1>
    assert!(user_text.contains("<PII_EMAIL_1>"));
    assert!(user_text.contains("<PII_EMAIL_2>"));
    assert!(user_text.contains("<PII_SECRET_1>"));
    assert!(user_text.contains("<PII_SECRET_2>"));
    assert!(user_text.contains("<PII_SECRET_3>"));
    assert!(user_text.contains("<PII_SSN_1>"));
    assert!(user_text.contains("000-12-3456")); // invalid SSN untouched
    assert!(user_text.contains("<PII_CC_1>"));
    assert!(user_text.contains("4532-0151-1283-0367")); // non-Luhn untouched
    assert!(!user_text.contains("sk-proj-"));
    assert!(!user_text.contains("ghp_"));
    assert!(!user_text.contains("AKIAIOSFODNN7EXAMPLE"));
    assert!(!user_text.contains("10.24.0.8"));
    assert!(!user_text.contains("172.16.5.9"));

    // ToolUse JSON string leaf also deterministically mapped to <PII_EMAIL_1>
    assert!(matches!(
        &req.messages[1].content[0],
        ContentPart::ToolUse { input, .. } if input["to"] == "<PII_EMAIL_1>"
    ));

    // Non-streaming response detokenization
    let mut resp = CanonicalResponse {
        id: "resp_pii".into(),
        model: "gpt-4o".into(),
        content: vec![
            ContentPart::text(
                "Emailed <PII_EMAIL_1> using <PII_SECRET_1> from <PII_IP_1> regarding <PII_SSN_1> and <PII_CC_1>.",
            ),
            ContentPart::tool_use("call_2", "notify", json!({ "recipient": "<PII_EMAIL_2>" })),
        ],
        finish_reason: Some(FinishReason::Stop),
        usage: TokenUsage::default(),
        created_at: None,
        extra: Default::default(),
    };
    vault.detokenize_response(&mut resp);
    assert_eq!(
        resp.text(),
        "Emailed alice@example.com using sk-proj-abcdefghijklmnopqrstuvwxyz123456 from 192.168.1.42 regarding 123-45-6789 and 4532-0151-1283-0366."
    );
    assert!(matches!(
        &resp.content[1],
        ContentPart::ToolUse { input, .. } if input["recipient"] == "bob@corp.io"
    ));

    // Streaming detokenization across awkward split boundaries!
    let mut pending = String::new();
    let stream_pieces = [
        "Hello <",
        "PII_EM",
        "AIL_1>, your key ",
        "<PII_SECRET_3>",
        " is on <PII_I",
        "P_2> and <div>html</div> stays intact.",
    ];
    let mut reconstructed = String::new();
    for piece in stream_pieces {
        reconstructed.push_str(&vault.detokenize_stream_chunk(&mut pending, piece));
    }
    reconstructed.push_str(&vault.flush_stream_detokenizer(&mut pending));
    assert_eq!(
        reconstructed,
        "Hello alice@example.com, your key AKIAIOSFODNN7EXAMPLE is on 10.24.0.8 and <div>html</div> stays intact."
    );
}

#[test]
fn sse_handles_premature_eof_midstream_errors_and_parallel_tools() {
    // 1. Premature EOF (no `[DONE]` frame): `finish()` must cleanly close blocks & terminate!
    let truncated_oai = "data: {\"id\":\"c1\",\"choices\":[{\"index\":0,\"delta\":{\"content\":\"Partial answer\"},\"finish_reason\":null}]}\n\n";
    let mut t = SseStreamTranslator::new(
        WireFormat::OpenAiChat,
        WireFormat::AnthropicMessages,
        "claude-sonnet-4-6",
    );
    let mut out = t.feed_chunk(truncated_oai.as_bytes()).unwrap().join("");
    assert!(!t.is_finished());
    out.push_str(&t.finish().join(""));
    assert!(t.is_finished());
    assert!(out.contains("event: content_block_stop"));
    assert!(out.contains("event: message_delta"));
    assert!(out.contains("event: message_stop"));

    // 2. Mid-stream upstream error produces protocol-native terminal error and stops accepting events
    let err_stream =
        "data: {\"error\":{\"message\":\"overloaded_error\",\"code\":\"overloaded\"}}\n\n";
    let mut t_err = SseStreamTranslator::new(
        WireFormat::OpenAiChat,
        WireFormat::AnthropicMessages,
        "claude-sonnet-4-6",
    );
    let err_out = t_err.feed_chunk(err_stream.as_bytes()).unwrap().join("");
    assert!(t_err.is_finished());
    assert!(err_out.contains("event: error"));
    assert!(err_out.contains("overloaded_error"));
    // Subsequent finish() emits nothing after terminal error
    assert!(t_err.finish().is_empty());

    // 3. Parallel tool calls from OpenAI -> Anthropic produce distinct sequential blocks
    let parallel_oai = concat!(
        "data: {\"id\":\"c2\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":0,\"id\":\"call_a\",\"type\":\"function\",\"function\":{\"name\":\"read\",\"arguments\":\"{\\\"f\\\":\\\"a\\\"}\"}}]},\"finish_reason\":null}]}\n\n",
        "data: {\"id\":\"c2\",\"choices\":[{\"index\":0,\"delta\":{\"tool_calls\":[{\"index\":1,\"id\":\"call_b\",\"type\":\"function\",\"function\":{\"name\":\"read\",\"arguments\":\"{\\\"f\\\":\\\"b\\\"}\"}}]},\"finish_reason\":null}]}\n\n",
        "data: {\"id\":\"c2\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"tool_calls\"}]}\n\n",
        "data: [DONE]\n\n"
    );
    let mut t_par = SseStreamTranslator::new(
        WireFormat::OpenAiChat,
        WireFormat::AnthropicMessages,
        "claude-opus-4-6",
    );
    let par_out = t_par.feed_chunk(parallel_oai.as_bytes()).unwrap().join("");
    assert_eq!(t_par.accumulated_tool_calls().len(), 2);
    assert_eq!(t_par.accumulated_tool_calls()[0].id, "call_a");
    assert_eq!(t_par.accumulated_tool_calls()[1].id, "call_b");
    assert!(par_out.contains("\"id\":\"call_a\""));
    assert!(par_out.contains("\"id\":\"call_b\""));
}

#[test]
fn signature_cache_eviction_and_bridge_defaults() {
    let cache = ThinkingSignatureCache::new(2);
    cache.store("thought 1", "sig1");
    cache.store("thought 2", "sig2");
    assert_eq!(cache.len(), 2);
    // Adding 3rd entry evicts oldest ("thought 1")
    cache.store("thought 3", "sig3");
    assert_eq!(cache.len(), 2);
    assert_eq!(cache.lookup("thought 1"), None);
    assert_eq!(cache.lookup("thought 2").as_deref(), Some("sig2"));
    assert_eq!(cache.lookup("thought 3").as_deref(), Some("sig3"));

    let anth_opts = BridgeOptions::for_target(WireFormat::AnthropicMessages);
    assert!(!anth_opts.hoist_tool_result_images);
    assert!(anth_opts.cache_control_anchoring);

    let oai_opts = BridgeOptions::for_target(WireFormat::OpenAiChat);
    assert!(oai_opts.hoist_tool_result_images);
    assert!(!oai_opts.cache_control_anchoring);
}

#[test]
fn stream_framing_preserves_split_unicode_crlf_and_unterminated_lines() {
    for (format, data) in [
        (
            WireFormat::OpenAiChat,
            ": ping\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"🌱\"}}]}\r\n\r\ndata: {\"choices\":[{\"delta\":{\"content\":\"雪\"}}]}",
        ),
        (
            WireFormat::Ollama,
            "{\"message\":{\"content\":\"🌱\"}}\r\n{\"message\":{\"content\":\"雪\"}}",
        ),
    ] {
        for cut in 0..=data.len() {
            let mut translator = SseStreamTranslator::new(format, WireFormat::OpenAiChat, "demo");
            let (head, tail) = data.as_bytes().split_at(cut);
            for part in [head, &[], tail] {
                translator.feed_chunk(part).unwrap();
            }
            translator.finish();
            assert_eq!(
                translator.accumulated_text(),
                "🌱雪",
                "{format:?} split at {cut}"
            );
        }
    }
}
