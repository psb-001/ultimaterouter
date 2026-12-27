//! Stateful bidirectional streaming SSE & NDJSON translator (`SseStreamTranslator`)
//! plus CCR-compatible `sse-terminal` protocol-native error frames.
//!
//! Translates live upstream byte chunks from any supported `WireFormat` (OpenAI Chat,
//! Anthropic Messages, OpenAI Responses/Codex, Gemini, Ollama) through
//! `ur_core::CanonicalStreamEvent` into properly framed SSE/NDJSON frames for any client
//! `WireFormat`, while tracking block indices, tool-call arguments, reasoning/thinking blocks,
//! signatures, and normalized token usage.

use std::collections::HashMap;

use bytes::Bytes;
use chrono::Utc;
use serde_json::{Map, Value, json};
use ur_core::{CanonicalStreamEvent, FinishReason, TokenUsage, UrResult, WireFormat};
use uuid::Uuid;

use crate::response::{
    map_anthropic_stop_reason, map_gemini_finish_reason, map_openai_finish_reason,
    parse_anthropic_usage, parse_gemini_usage, parse_openai_usage, parse_responses_usage,
};

/// Accumulated tool call captured during a streaming response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccumulatedToolCall {
    pub upstream_index: usize,
    pub client_tool_index: usize,
    pub id: String,
    pub name: String,
    pub arguments: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum UpstreamAnthropicBlock {
    Text,
    Thinking,
    ToolUse { id: String, name: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ActiveClientBlockKind {
    Thinking,
    Text,
    ToolUse { upstream_index: usize },
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ActiveClientBlock {
    client_index: usize,
    kind: ActiveClientBlockKind,
}

/// Stateful streaming SSE / NDJSON translator between an upstream `WireFormat` and a client `WireFormat`.
#[derive(Debug)]
pub struct SseStreamTranslator {
    upstream_format: WireFormat,
    client_format: WireFormat,
    client_model: String,
    response_id: String,
    created_at: i64,

    // Raw line/SSE framing buffers
    byte_buf: Vec<u8>,
    pending_sse_event: Option<String>,
    pending_sse_data: Vec<String>,

    // Upstream parser state
    upstream_started: bool,
    upstream_tool_meta: HashMap<usize, (String, String)>,
    upstream_anthropic_blocks: HashMap<usize, UpstreamAnthropicBlock>,
    upstream_responses_calls: HashMap<usize, (String, String)>,
    upstream_next_synthetic_tool_idx: usize,

    // Client encoder state
    client_started: bool,
    client_finished: bool,
    client_errored: bool,
    upstream_error_code: Option<String>,
    active_block: Option<ActiveClientBlock>,
    next_block_index: usize,
    client_tool_index_map: HashMap<usize, usize>,
    next_client_tool_index: usize,
    responses_text_output_index: Option<usize>,

    // Accumulated telemetry & response content
    usage: TokenUsage,
    finish_reason: Option<FinishReason>,
    accumulated_text: String,
    accumulated_thinking: String,
    accumulated_thinking_signature: Option<String>,
    accumulated_tool_calls: Vec<AccumulatedToolCall>,
}

impl SseStreamTranslator {
    /// Create a new stateful stream translator.
    ///
    /// `client_model` is stamped onto outgoing frames (CCR response-model rewriting).
    pub fn new(
        upstream_format: WireFormat,
        client_format: WireFormat,
        client_model: impl Into<String>,
    ) -> Self {
        let prefix = match client_format {
            WireFormat::AnthropicMessages => "msg",
            WireFormat::OpenAiResponses | WireFormat::Codex => "resp",
            _ => "chatcmpl",
        };
        Self {
            upstream_format,
            client_format,
            client_model: client_model.into(),
            response_id: format!("{prefix}_{}", Uuid::new_v4().simple()),
            created_at: Utc::now().timestamp(),
            byte_buf: Vec::new(),
            pending_sse_event: None,
            pending_sse_data: Vec::new(),
            upstream_started: false,
            upstream_tool_meta: HashMap::new(),
            upstream_anthropic_blocks: HashMap::new(),
            upstream_responses_calls: HashMap::new(),
            upstream_next_synthetic_tool_idx: 0,
            client_started: false,
            client_finished: false,
            client_errored: false,
            upstream_error_code: None,
            active_block: None,
            next_block_index: 0,
            client_tool_index_map: HashMap::new(),
            next_client_tool_index: 0,
            responses_text_output_index: None,
            usage: TokenUsage::default(),
            finish_reason: None,
            accumulated_text: String::new(),
            accumulated_thinking: String::new(),
            accumulated_thinking_signature: None,
            accumulated_tool_calls: Vec::new(),
        }
    }

    /// Override the initial response ID emitted to the client.
    pub fn with_response_id(mut self, id: impl Into<String>) -> Self {
        self.response_id = id.into();
        self
    }

    /// Feed a raw upstream byte chunk and receive translated client SSE/NDJSON frames as `String`s.
    pub fn feed_chunk(&mut self, chunk: &[u8]) -> UrResult<Vec<String>> {
        let events = self.parse_upstream_chunk(chunk)?;
        let mut out = Vec::new();
        for ev in &events {
            out.extend(self.encode_event(ev));
        }
        Ok(out)
    }

    /// Feed a raw upstream byte chunk and receive translated client frames as `bytes::Bytes`.
    pub fn feed_chunk_bytes(&mut self, chunk: &[u8]) -> UrResult<Vec<Bytes>> {
        Ok(self
            .feed_chunk(chunk)?
            .into_iter()
            .map(Bytes::from)
            .collect())
    }

    /// Flush any remaining buffered upstream bytes and guarantee proper protocol termination.
    pub fn finish(&mut self) -> Vec<String> {
        let mut out = Vec::new();

        // Drain any remaining unterminated line in byte_buf
        if !self.byte_buf.is_empty() {
            let leftover = std::mem::take(&mut self.byte_buf);
            let line = String::from_utf8_lossy(&leftover)
                .trim_end_matches(['\r', '\n'])
                .to_string();
            let mut events = Vec::new();
            if !line.is_empty() {
                self.process_line(&line, &mut events);
            }
            self.flush_pending_sse(&mut events);
            for ev in &events {
                out.extend(self.encode_event(ev));
            }
        } else if !self.pending_sse_data.is_empty() {
            let mut events = Vec::new();
            self.flush_pending_sse(&mut events);
            for ev in &events {
                out.extend(self.encode_event(ev));
            }
        }

        // Guarantee clean client termination if not already finalized or errored
        if !self.client_finished && !self.client_errored {
            out.extend(self.encode_event(&CanonicalStreamEvent::Done));
        }

        out
    }

    /// Same as `finish()`, returning `Vec<bytes::Bytes>`.
    pub fn finish_bytes(&mut self) -> Vec<Bytes> {
        self.finish().into_iter().map(Bytes::from).collect()
    }

    /// Parse raw upstream bytes into canonical stream events without encoding client frames yet.
    pub fn parse_upstream_chunk(&mut self, chunk: &[u8]) -> UrResult<Vec<CanonicalStreamEvent>> {
        let mut events = Vec::new();
        // Scan only fresh bytes. Borrow complete lines directly and buffer just
        // the fragments that straddle chunks (including split UTF-8 sequences).
        for part in chunk.split_inclusive(|&b| b == b'\n') {
            if !part.ends_with(b"\n") {
                self.byte_buf.extend_from_slice(part);
                break;
            }
            let mut partial = std::mem::take(&mut self.byte_buf);
            let raw = if partial.is_empty() {
                part
            } else {
                partial.extend_from_slice(part);
                partial.as_slice()
            };
            let line = String::from_utf8_lossy(raw);
            self.process_line(line.trim_end_matches(['\r', '\n']), &mut events);
            partial.clear();
            self.byte_buf = partial;
        }

        Ok(events)
    }

    /// Encode a single `CanonicalStreamEvent` into zero or more formatted client SSE/NDJSON frames,
    /// updating internal state and telemetry counters.
    pub fn encode_event(&mut self, event: &CanonicalStreamEvent) -> Vec<String> {
        if self.client_finished || self.client_errored {
            return Vec::new();
        }

        // Track accumulated telemetry & content first
        match event {
            CanonicalStreamEvent::MessageStart { id, usage, .. } => {
                if !id.is_empty() && !self.client_started {
                    // Keep client-protocol-appropriate prefix if upstream id is empty
                    self.response_id = id.clone();
                }
                if let Some(u) = usage {
                    self.merge_usage(u);
                }
            }
            CanonicalStreamEvent::ContentDelta { text, .. } => {
                self.accumulated_text.push_str(text);
            }
            CanonicalStreamEvent::ThinkingDelta {
                text, signature, ..
            } => {
                self.accumulated_thinking.push_str(text);
                if let Some(sig) = signature {
                    match &mut self.accumulated_thinking_signature {
                        Some(existing) => existing.push_str(sig),
                        None => self.accumulated_thinking_signature = Some(sig.clone()),
                    }
                }
            }
            CanonicalStreamEvent::ToolCallStart { index, id, name } => {
                let client_idx = self.ensure_client_tool_index(*index);
                if let Some(existing) = self
                    .accumulated_tool_calls
                    .iter_mut()
                    .find(|tc| tc.upstream_index == *index)
                {
                    if !id.is_empty() {
                        existing.id = id.clone();
                    }
                    if !name.is_empty() {
                        existing.name = name.clone();
                    }
                } else {
                    self.accumulated_tool_calls.push(AccumulatedToolCall {
                        upstream_index: *index,
                        client_tool_index: client_idx,
                        id: id.clone(),
                        name: name.clone(),
                        arguments: String::new(),
                    });
                }
            }
            CanonicalStreamEvent::ToolCallDelta {
                index,
                id,
                arguments_delta,
            } => {
                let client_idx = self.ensure_client_tool_index(*index);
                if let Some(existing) = self
                    .accumulated_tool_calls
                    .iter_mut()
                    .find(|tc| tc.upstream_index == *index)
                {
                    existing.arguments.push_str(arguments_delta);
                } else {
                    self.accumulated_tool_calls.push(AccumulatedToolCall {
                        upstream_index: *index,
                        client_tool_index: client_idx,
                        id: id.clone().unwrap_or_else(|| format!("call_{client_idx}")),
                        name: String::new(),
                        arguments: arguments_delta.clone(),
                    });
                }
            }
            CanonicalStreamEvent::Usage { usage } => {
                self.merge_usage(usage);
            }
            CanonicalStreamEvent::MessageStop { finish_reason } => {
                if let Some(fr) = finish_reason {
                    self.finish_reason = Some(*fr);
                }
            }
            CanonicalStreamEvent::Error { code, .. } => self.upstream_error_code = code.clone(),
            CanonicalStreamEvent::Done => {}
        }

        // Dispatch encoding to target client format
        match self.client_format {
            WireFormat::AnthropicMessages => self.encode_anthropic_event(event),
            WireFormat::OpenAiResponses | WireFormat::Codex => self.encode_responses_event(event),
            WireFormat::Gemini
            | WireFormat::GeminiCli
            | WireFormat::Vertex
            | WireFormat::Antigravity => self.encode_gemini_event(event),
            WireFormat::Ollama => self.encode_ollama_event(event),
            WireFormat::OpenAiChat
            | WireFormat::Kiro
            | WireFormat::Cursor
            | WireFormat::Clova
            | WireFormat::WebSession
            | WireFormat::CustomJson => self.encode_openai_chat_event(event),
        }
    }

    /// Running token usage accumulated across the stream.
    pub fn usage(&self) -> TokenUsage {
        self.usage
    }

    /// Final or latest finish reason observed on the stream.
    pub fn finish_reason(&self) -> Option<FinishReason> {
        self.finish_reason
    }

    /// Accumulated assistant text output across the stream.
    pub fn accumulated_text(&self) -> &str {
        &self.accumulated_text
    }

    /// Accumulated thinking/reasoning output across the stream.
    pub fn accumulated_thinking(&self) -> &str {
        &self.accumulated_thinking
    }

    /// Accumulated thinking signature (if emitted by upstream such as Anthropic/Gemini).
    pub fn accumulated_thinking_signature(&self) -> Option<&str> {
        self.accumulated_thinking_signature.as_deref()
    }

    /// Accumulated tool calls observed during the stream.
    pub fn accumulated_tool_calls(&self) -> &[AccumulatedToolCall] {
        &self.accumulated_tool_calls
    }

    /// Returns `true` if any text, thinking, or tool call content has been emitted.
    pub fn has_emitted_content(&self) -> bool {
        !self.accumulated_text.is_empty()
            || !self.accumulated_thinking.is_empty()
            || !self.accumulated_tool_calls.is_empty()
    }

    /// A terminal error is not a successful end of stream, even after content.
    pub fn upstream_error(&self) -> Option<ur_core::UrError> {
        self.client_errored
            .then(|| crate::response::provider_failure(self.upstream_error_code.as_deref()))
    }

    /// Returns `true` once a terminal stop/done/error frame has been emitted.
    pub fn is_finished(&self) -> bool {
        self.client_finished || self.client_errored
    }

    // ── Upstream Line / SSE Framing ───────────────────────────────────────────

    fn process_line(&mut self, line: &str, out: &mut Vec<CanonicalStreamEvent>) {
        if self.upstream_format == WireFormat::Ollama {
            let trimmed = line.trim();
            if !trimmed.is_empty() {
                self.parse_ollama_line(trimmed, out);
            }
            return;
        }

        // Standard SSE framing
        if line.is_empty() {
            self.flush_pending_sse(out);
            return;
        }
        if line.starts_with(':') {
            // SSE keepalive/comment (e.g. `: OPENROUTER PROCESSING`)
            return;
        }
        if let Some(ev) = line.strip_prefix("event:") {
            self.pending_sse_event = Some(ev.trim().to_string());
            return;
        }
        if let Some(data) = line.strip_prefix("data:") {
            let payload = data.strip_prefix(' ').unwrap_or(data);
            self.pending_sse_data.push(payload.to_string());
            return;
        }
        if line.starts_with("id:") || line.starts_with("retry:") {
            return;
        }

        // Defensive: handle bare JSON lines emitted without `data:` prefix
        let trimmed = line.trim();
        if trimmed.starts_with('{') && self.pending_sse_data.is_empty() {
            self.dispatch_sse_payload(None, trimmed, out);
        }
    }

    fn flush_pending_sse(&mut self, out: &mut Vec<CanonicalStreamEvent>) {
        if self.pending_sse_data.is_empty() {
            self.pending_sse_event = None;
            return;
        }
        let event_name = self.pending_sse_event.take();
        let data = self.pending_sse_data.join("\n");
        self.pending_sse_data.clear();

        let trimmed = data.trim();
        if trimmed.is_empty() {
            return;
        }
        self.dispatch_sse_payload(event_name.as_deref(), trimmed, out);
    }

    fn dispatch_sse_payload(
        &mut self,
        event_name: Option<&str>,
        data: &str,
        out: &mut Vec<CanonicalStreamEvent>,
    ) {
        if data == "[DONE]" {
            out.push(CanonicalStreamEvent::Done);
            return;
        }

        let val = match serde_json::from_str::<Value>(data) {
            Ok(v) => v,
            Err(err) => {
                tracing::debug!(
                    upstream = %self.upstream_format,
                    error = %err,
                    "skipping non-JSON SSE data payload"
                );
                return;
            }
        };

        match self.upstream_format {
            WireFormat::AnthropicMessages => self.parse_anthropic_sse(event_name, &val, out),
            WireFormat::OpenAiResponses | WireFormat::Codex => {
                self.parse_responses_sse(event_name, &val, out)
            }
            WireFormat::Gemini
            | WireFormat::GeminiCli
            | WireFormat::Vertex
            | WireFormat::Antigravity => self.parse_gemini_sse(&val, out),
            WireFormat::Ollama => self.parse_ollama_value(&val, out),
            WireFormat::OpenAiChat
            | WireFormat::Kiro
            | WireFormat::Cursor
            | WireFormat::Clova
            | WireFormat::WebSession
            | WireFormat::CustomJson => self.parse_openai_chat_sse(&val, out),
        }
    }

    // ── Upstream Format Parsers ───────────────────────────────────────────────

    fn parse_openai_chat_sse(&mut self, val: &Value, out: &mut Vec<CanonicalStreamEvent>) {
        if let Some(err) = val.get("error").and_then(Value::as_object) {
            let msg = err
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("upstream stream error")
                .to_string();
            let code = err
                .get("code")
                .or_else(|| err.get("type"))
                .and_then(Value::as_str)
                .map(ToString::to_string);
            out.push(CanonicalStreamEvent::Error { message: msg, code });
            return;
        }

        if !self.upstream_started {
            self.upstream_started = true;
            let id = val
                .get("id")
                .and_then(Value::as_str)
                .map(ToString::to_string)
                .unwrap_or_else(|| self.response_id.clone());
            let model = val
                .get("model")
                .and_then(Value::as_str)
                .filter(|m| !m.is_empty())
                .unwrap_or(&self.client_model)
                .to_string();
            out.push(CanonicalStreamEvent::MessageStart {
                id,
                model,
                usage: None,
            });
        }

        if let Some(usage_val) = val.get("usage").filter(|v| v.is_object()) {
            let usage = parse_openai_usage(usage_val);
            out.push(CanonicalStreamEvent::Usage { usage });
        }

        if let Some(choice) = val
            .get("choices")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .and_then(Value::as_object)
        {
            if let Some(delta) = choice.get("delta").and_then(Value::as_object) {
                // Reasoning / thinking deltas (DeepSeek / OpenRouter / Qwen / GLM / MiniMax)
                if let Some(reasoning) = delta
                    .get("reasoning_content")
                    .or_else(|| delta.get("reasoning"))
                    .and_then(Value::as_str)
                    && !reasoning.is_empty()
                {
                    out.push(CanonicalStreamEvent::ThinkingDelta {
                        index: 0,
                        text: reasoning.to_string(),
                        signature: None,
                    });
                }

                // Content text delta
                if let Some(content) = delta.get("content").and_then(Value::as_str)
                    && !content.is_empty()
                {
                    out.push(CanonicalStreamEvent::ContentDelta {
                        index: 0,
                        text: content.to_string(),
                    });
                }

                // Tool calls delta
                if let Some(tool_calls) = delta.get("tool_calls").and_then(Value::as_array) {
                    for tc in tool_calls {
                        let Some(tcobj) = tc.as_object() else {
                            continue;
                        };
                        let tc_idx =
                            tcobj.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                        let incoming_id = tcobj.get("id").and_then(Value::as_str);
                        let func = tcobj.get("function").and_then(Value::as_object);
                        let incoming_name =
                            func.and_then(|f| f.get("name")).and_then(Value::as_str);
                        let incoming_args = func
                            .and_then(|f| f.get("arguments"))
                            .and_then(Value::as_str);

                        if let std::collections::hash_map::Entry::Vacant(entry) =
                            self.upstream_tool_meta.entry(tc_idx)
                        {
                            let id = incoming_id
                                .filter(|s| !s.is_empty())
                                .map(ToString::to_string)
                                .unwrap_or_else(|| format!("call_{tc_idx}"));
                            let name = incoming_name.unwrap_or_default().to_string();
                            entry.insert((id.clone(), name.clone()));
                            out.push(CanonicalStreamEvent::ToolCallStart {
                                index: tc_idx,
                                id,
                                name,
                            });
                        }

                        if let Some(args) = incoming_args
                            && !args.is_empty()
                        {
                            let stored_id = self
                                .upstream_tool_meta
                                .get(&tc_idx)
                                .map(|(id, _)| id.clone());
                            out.push(CanonicalStreamEvent::ToolCallDelta {
                                index: tc_idx,
                                id: stored_id,
                                arguments_delta: args.to_string(),
                            });
                        }
                    }
                }
            }

            if let Some(reason) = choice.get("finish_reason").and_then(Value::as_str)
                && !reason.trim().is_empty()
            {
                out.push(CanonicalStreamEvent::MessageStop {
                    finish_reason: Some(map_openai_finish_reason(reason)),
                });
            }
        }
    }

    fn parse_anthropic_sse(
        &mut self,
        event_name: Option<&str>,
        val: &Value,
        out: &mut Vec<CanonicalStreamEvent>,
    ) {
        let ev_type = val
            .get("type")
            .and_then(Value::as_str)
            .or(event_name)
            .unwrap_or("");

        match ev_type {
            "message_start" => {
                self.upstream_started = true;
                let msg = val.get("message").and_then(Value::as_object);
                let id = msg
                    .and_then(|m| m.get("id"))
                    .and_then(Value::as_str)
                    .map(ToString::to_string)
                    .unwrap_or_else(|| self.response_id.clone());
                let model = msg
                    .and_then(|m| m.get("model"))
                    .and_then(Value::as_str)
                    .unwrap_or(&self.client_model)
                    .to_string();
                let usage = msg.and_then(|m| m.get("usage")).map(parse_anthropic_usage);
                out.push(CanonicalStreamEvent::MessageStart { id, model, usage });
            }
            "content_block_start" => {
                let idx = val.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                if let Some(cb) = val.get("content_block").and_then(Value::as_object) {
                    match cb.get("type").and_then(Value::as_str).unwrap_or("") {
                        "tool_use" => {
                            let id = cb
                                .get("id")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_string();
                            let name = cb
                                .get("name")
                                .and_then(Value::as_str)
                                .unwrap_or_default()
                                .to_string();
                            self.upstream_anthropic_blocks.insert(
                                idx,
                                UpstreamAnthropicBlock::ToolUse {
                                    id: id.clone(),
                                    name: name.clone(),
                                },
                            );
                            out.push(CanonicalStreamEvent::ToolCallStart {
                                index: idx,
                                id,
                                name,
                            });
                        }
                        "thinking" => {
                            self.upstream_anthropic_blocks
                                .insert(idx, UpstreamAnthropicBlock::Thinking);
                            if let Some(t) = cb.get("thinking").and_then(Value::as_str)
                                && !t.is_empty()
                            {
                                out.push(CanonicalStreamEvent::ThinkingDelta {
                                    index: idx,
                                    text: t.to_string(),
                                    signature: cb
                                        .get("signature")
                                        .and_then(Value::as_str)
                                        .map(ToString::to_string),
                                });
                            }
                        }
                        "text" => {
                            self.upstream_anthropic_blocks
                                .insert(idx, UpstreamAnthropicBlock::Text);
                            if let Some(t) = cb.get("text").and_then(Value::as_str)
                                && !t.is_empty()
                            {
                                out.push(CanonicalStreamEvent::ContentDelta {
                                    index: idx,
                                    text: t.to_string(),
                                });
                            }
                        }
                        _ => {}
                    }
                }
            }
            "content_block_delta" => {
                let idx = val.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                if let Some(delta) = val.get("delta").and_then(Value::as_object) {
                    match delta.get("type").and_then(Value::as_str).unwrap_or("") {
                        "text_delta" => {
                            if let Some(t) = delta.get("text").and_then(Value::as_str)
                                && !t.is_empty()
                            {
                                out.push(CanonicalStreamEvent::ContentDelta {
                                    index: idx,
                                    text: t.to_string(),
                                });
                            }
                        }
                        "thinking_delta" => {
                            if let Some(t) = delta.get("thinking").and_then(Value::as_str)
                                && !t.is_empty()
                            {
                                out.push(CanonicalStreamEvent::ThinkingDelta {
                                    index: idx,
                                    text: t.to_string(),
                                    signature: None,
                                });
                            }
                        }
                        "signature_delta" => {
                            if let Some(sig) = delta.get("signature").and_then(Value::as_str)
                                && !sig.is_empty()
                            {
                                out.push(CanonicalStreamEvent::ThinkingDelta {
                                    index: idx,
                                    text: String::new(),
                                    signature: Some(sig.to_string()),
                                });
                            }
                        }
                        "input_json_delta" => {
                            if let Some(pj) = delta.get("partial_json").and_then(Value::as_str)
                                && !pj.is_empty()
                            {
                                let tool_id = match self.upstream_anthropic_blocks.get(&idx) {
                                    Some(UpstreamAnthropicBlock::ToolUse { id, .. }) => {
                                        Some(id.clone())
                                    }
                                    _ => None,
                                };
                                out.push(CanonicalStreamEvent::ToolCallDelta {
                                    index: idx,
                                    id: tool_id,
                                    arguments_delta: pj.to_string(),
                                });
                            }
                        }
                        _ => {}
                    }
                }
            }
            "content_block_stop" => {
                let idx = val.get("index").and_then(Value::as_u64).unwrap_or(0) as usize;
                self.upstream_anthropic_blocks.remove(&idx);
            }
            "message_delta" => {
                if let Some(usage_val) = val.get("usage").filter(|v| v.is_object()) {
                    let usage = parse_anthropic_usage(usage_val);
                    out.push(CanonicalStreamEvent::Usage { usage });
                }
                if let Some(reason) = val
                    .get("delta")
                    .and_then(|d| d.get("stop_reason"))
                    .and_then(Value::as_str)
                {
                    out.push(CanonicalStreamEvent::MessageStop {
                        finish_reason: Some(map_anthropic_stop_reason(reason)),
                    });
                }
            }
            "message_stop" => {
                out.push(CanonicalStreamEvent::Done);
            }
            "error" => {
                let err = val.get("error").and_then(Value::as_object);
                let message = err
                    .and_then(|e| e.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("Anthropic stream error")
                    .to_string();
                let code = err
                    .and_then(|e| e.get("type"))
                    .and_then(Value::as_str)
                    .map(ToString::to_string);
                out.push(CanonicalStreamEvent::Error { message, code });
            }
            _ => {}
        }
    }

    fn parse_responses_sse(
        &mut self,
        event_name: Option<&str>,
        val: &Value,
        out: &mut Vec<CanonicalStreamEvent>,
    ) {
        let ev_type = val
            .get("type")
            .and_then(Value::as_str)
            .or(event_name)
            .unwrap_or("");

        match ev_type {
            "response.created" | "response.in_progress" => {
                if !self.upstream_started {
                    self.upstream_started = true;
                    let resp = val.get("response").and_then(Value::as_object);
                    let id = resp
                        .and_then(|r| r.get("id"))
                        .and_then(Value::as_str)
                        .map(ToString::to_string)
                        .unwrap_or_else(|| self.response_id.clone());
                    let model = resp
                        .and_then(|r| r.get("model"))
                        .and_then(Value::as_str)
                        .unwrap_or(&self.client_model)
                        .to_string();
                    out.push(CanonicalStreamEvent::MessageStart {
                        id,
                        model,
                        usage: None,
                    });
                }
            }
            "response.output_text.delta" => {
                let idx = val.get("output_index").and_then(Value::as_u64).unwrap_or(0) as usize;
                if let Some(delta) = val.get("delta").and_then(Value::as_str)
                    && !delta.is_empty()
                {
                    out.push(CanonicalStreamEvent::ContentDelta {
                        index: idx,
                        text: delta.to_string(),
                    });
                }
            }
            "response.reasoning_summary_text.delta" | "response.reasoning_text.delta" => {
                let idx = val.get("output_index").and_then(Value::as_u64).unwrap_or(0) as usize;
                if let Some(delta) = val.get("delta").and_then(Value::as_str)
                    && !delta.is_empty()
                {
                    out.push(CanonicalStreamEvent::ThinkingDelta {
                        index: idx,
                        text: delta.to_string(),
                        signature: None,
                    });
                }
            }
            "response.output_item.added" => {
                let idx = val.get("output_index").and_then(Value::as_u64).unwrap_or(0) as usize;
                if let Some(item) = val.get("item").and_then(Value::as_object)
                    && item.get("type").and_then(Value::as_str) == Some("function_call")
                {
                    let id = item
                        .get("call_id")
                        .or_else(|| item.get("id"))
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    let name = item
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_string();
                    self.upstream_responses_calls
                        .insert(idx, (id.clone(), name.clone()));
                    out.push(CanonicalStreamEvent::ToolCallStart {
                        index: idx,
                        id,
                        name,
                    });
                }
            }
            "response.function_call_arguments.delta" => {
                let idx = val.get("output_index").and_then(Value::as_u64).unwrap_or(0) as usize;
                if let Some(delta) = val.get("delta").and_then(Value::as_str)
                    && !delta.is_empty()
                {
                    let id = self
                        .upstream_responses_calls
                        .get(&idx)
                        .map(|(id, _)| id.clone());
                    out.push(CanonicalStreamEvent::ToolCallDelta {
                        index: idx,
                        id,
                        arguments_delta: delta.to_string(),
                    });
                }
            }
            "response.completed" | "response.incomplete" => {
                let resp = val.get("response").and_then(Value::as_object);
                if let Some(u) = resp.and_then(|r| r.get("usage")) {
                    out.push(CanonicalStreamEvent::Usage {
                        usage: parse_responses_usage(u),
                    });
                }
                let reason = if ev_type == "response.incomplete" {
                    FinishReason::Length
                } else if !self.upstream_responses_calls.is_empty() {
                    FinishReason::ToolCalls
                } else {
                    FinishReason::Stop
                };
                out.push(CanonicalStreamEvent::MessageStop {
                    finish_reason: Some(reason),
                });
                out.push(CanonicalStreamEvent::Done);
            }
            "response.failed" | "error" => {
                let err = val
                    .get("response")
                    .and_then(|r| r.get("error"))
                    .or_else(|| val.get("error"))
                    .and_then(Value::as_object);
                let message = err
                    .and_then(|e| e.get("message"))
                    .or_else(|| val.get("message"))
                    .and_then(Value::as_str)
                    .unwrap_or("Responses stream error")
                    .to_string();
                let code = err
                    .and_then(|e| e.get("code"))
                    .or_else(|| val.get("code"))
                    .and_then(Value::as_str)
                    .map(ToString::to_string);
                out.push(CanonicalStreamEvent::Error { message, code });
            }
            _ => {}
        }
    }

    fn parse_gemini_sse(&mut self, val: &Value, out: &mut Vec<CanonicalStreamEvent>) {
        let obj = val
            .get("response")
            .and_then(Value::as_object)
            .or_else(|| val.as_object());
        let Some(obj) = obj else {
            return;
        };

        if let Some(err) = obj.get("error").and_then(Value::as_object) {
            let message = err
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or("Gemini stream error")
                .to_string();
            let code = err
                .get("status")
                .and_then(Value::as_str)
                .map(ToString::to_string);
            out.push(CanonicalStreamEvent::Error { message, code });
            return;
        }

        if !self.upstream_started {
            self.upstream_started = true;
            let id = obj
                .get("responseId")
                .and_then(Value::as_str)
                .map(ToString::to_string)
                .unwrap_or_else(|| self.response_id.clone());
            let model = obj
                .get("modelVersion")
                .and_then(Value::as_str)
                .unwrap_or(&self.client_model)
                .to_string();
            out.push(CanonicalStreamEvent::MessageStart {
                id,
                model,
                usage: None,
            });
        }

        let mut saw_tool_call = false;
        let mut finish_reason: Option<FinishReason> = None;

        if let Some(cand) = obj
            .get("candidates")
            .and_then(Value::as_array)
            .and_then(|a| a.first())
            .and_then(Value::as_object)
        {
            if let Some(parts) = cand
                .get("content")
                .and_then(|c| c.get("parts"))
                .and_then(Value::as_array)
            {
                for part in parts {
                    let Some(pobj) = part.as_object() else {
                        continue;
                    };
                    if let Some(fc) = pobj
                        .get("functionCall")
                        .or_else(|| pobj.get("function_call"))
                        .and_then(Value::as_object)
                    {
                        saw_tool_call = true;
                        let idx = self.upstream_next_synthetic_tool_idx;
                        self.upstream_next_synthetic_tool_idx += 1;
                        let name = fc
                            .get("name")
                            .and_then(Value::as_str)
                            .unwrap_or_default()
                            .to_string();
                        let id = fc
                            .get("id")
                            .and_then(Value::as_str)
                            .map(ToString::to_string)
                            .unwrap_or_else(|| format!("call_{name}_{idx}"));
                        let args_str = fc
                            .get("args")
                            .map(|a| serde_json::to_string(a).unwrap_or_else(|_| "{}".to_string()))
                            .unwrap_or_else(|| "{}".to_string());
                        out.push(CanonicalStreamEvent::ToolCallStart {
                            index: idx,
                            id: id.clone(),
                            name,
                        });
                        out.push(CanonicalStreamEvent::ToolCallDelta {
                            index: idx,
                            id: Some(id),
                            arguments_delta: args_str,
                        });
                    } else if let Some(text) = pobj.get("text").and_then(Value::as_str) {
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
                            out.push(CanonicalStreamEvent::ThinkingDelta {
                                index: 0,
                                text: text.to_string(),
                                signature: sig,
                            });
                        } else if !text.is_empty() {
                            out.push(CanonicalStreamEvent::ContentDelta {
                                index: 0,
                                text: text.to_string(),
                            });
                        }
                    }
                }
            }

            if let Some(reason) = cand.get("finishReason").and_then(Value::as_str) {
                finish_reason = Some(
                    if saw_tool_call || !self.accumulated_tool_calls.is_empty() {
                        FinishReason::ToolCalls
                    } else {
                        map_gemini_finish_reason(reason)
                    },
                );
            }
        }

        if let Some(u) = obj
            .get("usageMetadata")
            .or_else(|| obj.get("usage_metadata"))
        {
            out.push(CanonicalStreamEvent::Usage {
                usage: parse_gemini_usage(u),
            });
        }

        if let Some(fr) = finish_reason {
            out.push(CanonicalStreamEvent::MessageStop {
                finish_reason: Some(fr),
            });
            out.push(CanonicalStreamEvent::Done);
        }
    }

    fn parse_ollama_line(&mut self, line: &str, out: &mut Vec<CanonicalStreamEvent>) {
        if let Ok(val) = serde_json::from_str::<Value>(line) {
            self.parse_ollama_value(&val, out);
        }
    }

    fn parse_ollama_value(&mut self, val: &Value, out: &mut Vec<CanonicalStreamEvent>) {
        if let Some(err) = val.get("error").and_then(Value::as_str) {
            out.push(CanonicalStreamEvent::Error {
                message: err.to_string(),
                code: Some("ollama_error".to_string()),
            });
            return;
        }

        if !self.upstream_started {
            self.upstream_started = true;
            let model = val
                .get("model")
                .and_then(Value::as_str)
                .unwrap_or(&self.client_model)
                .to_string();
            out.push(CanonicalStreamEvent::MessageStart {
                id: self.response_id.clone(),
                model,
                usage: None,
            });
        }

        let mut saw_tool_call = false;
        if let Some(msg) = val.get("message").and_then(Value::as_object) {
            if let Some(thinking) = msg.get("thinking").and_then(Value::as_str)
                && !thinking.is_empty()
            {
                out.push(CanonicalStreamEvent::ThinkingDelta {
                    index: 0,
                    text: thinking.to_string(),
                    signature: None,
                });
            }
            if let Some(content) = msg.get("content").and_then(Value::as_str)
                && !content.is_empty()
            {
                out.push(CanonicalStreamEvent::ContentDelta {
                    index: 0,
                    text: content.to_string(),
                });
            }
            if let Some(tcs) = msg.get("tool_calls").and_then(Value::as_array) {
                for tc in tcs {
                    if let Some(func) = tc.get("function").and_then(Value::as_object) {
                        saw_tool_call = true;
                        let idx = self.upstream_next_synthetic_tool_idx;
                        self.upstream_next_synthetic_tool_idx += 1;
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
                        let args_str = func
                            .get("arguments")
                            .map(|a| serde_json::to_string(a).unwrap_or_else(|_| "{}".to_string()))
                            .unwrap_or_else(|| "{}".to_string());
                        out.push(CanonicalStreamEvent::ToolCallStart {
                            index: idx,
                            id: id.clone(),
                            name,
                        });
                        out.push(CanonicalStreamEvent::ToolCallDelta {
                            index: idx,
                            id: Some(id),
                            arguments_delta: args_str,
                        });
                    }
                }
            }
        }

        if val.get("done").and_then(Value::as_bool).unwrap_or(false) {
            let input_tokens = val
                .get("prompt_eval_count")
                .and_then(Value::as_u64)
                .unwrap_or(0);
            let output_tokens = val.get("eval_count").and_then(Value::as_u64).unwrap_or(0);
            if input_tokens > 0 || output_tokens > 0 {
                out.push(CanonicalStreamEvent::Usage {
                    usage: TokenUsage {
                        input_tokens,
                        output_tokens,
                        total_tokens: input_tokens.saturating_add(output_tokens),
                        ..Default::default()
                    },
                });
            }
            let fr = if saw_tool_call || !self.accumulated_tool_calls.is_empty() {
                FinishReason::ToolCalls
            } else if val.get("done_reason").and_then(Value::as_str) == Some("length") {
                FinishReason::Length
            } else {
                FinishReason::Stop
            };
            out.push(CanonicalStreamEvent::MessageStop {
                finish_reason: Some(fr),
            });
            out.push(CanonicalStreamEvent::Done);
        }
    }

    // ── Client Format Encoders ────────────────────────────────────────────────

    fn ensure_client_tool_index(&mut self, upstream_index: usize) -> usize {
        if let Some(&idx) = self.client_tool_index_map.get(&upstream_index) {
            idx
        } else {
            let idx = self.next_client_tool_index;
            self.next_client_tool_index += 1;
            self.client_tool_index_map.insert(upstream_index, idx);
            idx
        }
    }

    fn merge_usage(&mut self, other: &TokenUsage) {
        self.usage.merge_stream_snapshot(other);
        let floor_total = if self.upstream_format == WireFormat::AnthropicMessages {
            self.usage
                .input_tokens
                .saturating_add(self.usage.output_tokens)
                .saturating_add(self.usage.cache_read_tokens)
                .saturating_add(self.usage.cache_write_tokens)
        } else {
            self.usage
                .input_tokens
                .saturating_add(self.usage.output_tokens)
        };
        if self.usage.total_tokens < floor_total {
            self.usage.total_tokens = floor_total;
        }
    }

    fn ensure_anthropic_started(&mut self, frames: &mut Vec<String>) {
        if !self.client_started {
            self.client_started = true;
            let mut usage = json!({
                "input_tokens": self.usage.input_tokens,
                "output_tokens": 0,
            });
            if self.usage.cache_read_tokens > 0 {
                usage["cache_read_input_tokens"] = json!(self.usage.cache_read_tokens);
            }
            if self.usage.cache_write_tokens > 0 {
                usage["cache_creation_input_tokens"] = json!(self.usage.cache_write_tokens);
            }
            let payload = json!({
                "type": "message_start",
                "message": {
                    "id": self.response_id,
                    "type": "message",
                    "role": "assistant",
                    "model": self.client_model,
                    "content": [],
                    "stop_reason": Value::Null,
                    "stop_sequence": Value::Null,
                    "usage": usage,
                }
            });
            frames.push(format_sse("message_start", &payload));
        }
    }

    fn close_anthropic_block(&mut self, frames: &mut Vec<String>) {
        if let Some(block) = self.active_block.take() {
            let payload = json!({
                "type": "content_block_stop",
                "index": block.client_index
            });
            frames.push(format_sse("content_block_stop", &payload));
        }
    }

    fn encode_anthropic_event(&mut self, event: &CanonicalStreamEvent) -> Vec<String> {
        let mut frames = Vec::new();
        match event {
            CanonicalStreamEvent::MessageStart { .. } => {
                self.ensure_anthropic_started(&mut frames);
            }
            CanonicalStreamEvent::ThinkingDelta {
                text, signature, ..
            } => {
                self.ensure_anthropic_started(&mut frames);
                let need_new = !matches!(
                    self.active_block,
                    Some(ActiveClientBlock {
                        kind: ActiveClientBlockKind::Thinking,
                        ..
                    })
                );
                if need_new {
                    self.close_anthropic_block(&mut frames);
                    let idx = self.next_block_index;
                    self.next_block_index += 1;
                    self.active_block = Some(ActiveClientBlock {
                        client_index: idx,
                        kind: ActiveClientBlockKind::Thinking,
                    });
                    frames.push(format_sse(
                        "content_block_start",
                        &json!({
                            "type": "content_block_start",
                            "index": idx,
                            "content_block": { "type": "thinking", "thinking": "" }
                        }),
                    ));
                }
                let block_idx = self
                    .active_block
                    .as_ref()
                    .map(|b| b.client_index)
                    .unwrap_or(0);
                if !text.is_empty() {
                    frames.push(format_sse(
                        "content_block_delta",
                        &json!({
                            "type": "content_block_delta",
                            "index": block_idx,
                            "delta": { "type": "thinking_delta", "thinking": text }
                        }),
                    ));
                }
                if let Some(sig) = signature
                    && !sig.is_empty()
                {
                    frames.push(format_sse(
                        "content_block_delta",
                        &json!({
                            "type": "content_block_delta",
                            "index": block_idx,
                            "delta": { "type": "signature_delta", "signature": sig }
                        }),
                    ));
                }
            }
            CanonicalStreamEvent::ContentDelta { text, .. } => {
                if text.is_empty() {
                    return frames;
                }
                self.ensure_anthropic_started(&mut frames);
                let need_new = !matches!(
                    self.active_block,
                    Some(ActiveClientBlock {
                        kind: ActiveClientBlockKind::Text,
                        ..
                    })
                );
                if need_new {
                    self.close_anthropic_block(&mut frames);
                    let idx = self.next_block_index;
                    self.next_block_index += 1;
                    self.active_block = Some(ActiveClientBlock {
                        client_index: idx,
                        kind: ActiveClientBlockKind::Text,
                    });
                    frames.push(format_sse(
                        "content_block_start",
                        &json!({
                            "type": "content_block_start",
                            "index": idx,
                            "content_block": { "type": "text", "text": "" }
                        }),
                    ));
                }
                let block_idx = self
                    .active_block
                    .as_ref()
                    .map(|b| b.client_index)
                    .unwrap_or(0);
                frames.push(format_sse(
                    "content_block_delta",
                    &json!({
                        "type": "content_block_delta",
                        "index": block_idx,
                        "delta": { "type": "text_delta", "text": text }
                    }),
                ));
            }
            CanonicalStreamEvent::ToolCallStart { index, id, name } => {
                self.ensure_anthropic_started(&mut frames);
                self.close_anthropic_block(&mut frames);
                let block_idx = self.next_block_index;
                self.next_block_index += 1;
                self.active_block = Some(ActiveClientBlock {
                    client_index: block_idx,
                    kind: ActiveClientBlockKind::ToolUse {
                        upstream_index: *index,
                    },
                });
                frames.push(format_sse(
                    "content_block_start",
                    &json!({
                        "type": "content_block_start",
                        "index": block_idx,
                        "content_block": {
                            "type": "tool_use",
                            "id": id,
                            "name": name,
                            "input": {}
                        }
                    }),
                ));
            }
            CanonicalStreamEvent::ToolCallDelta {
                index,
                id,
                arguments_delta,
            } => {
                if arguments_delta.is_empty() {
                    return frames;
                }
                self.ensure_anthropic_started(&mut frames);
                let matches_active = matches!(
                    self.active_block,
                    Some(ActiveClientBlock {
                        kind: ActiveClientBlockKind::ToolUse { upstream_index },
                        ..
                    }) if upstream_index == *index
                );
                if !matches_active {
                    self.close_anthropic_block(&mut frames);
                    let block_idx = self.next_block_index;
                    self.next_block_index += 1;
                    let (tc_id, tc_name) = self
                        .accumulated_tool_calls
                        .iter()
                        .find(|tc| tc.upstream_index == *index)
                        .map(|tc| (tc.id.clone(), tc.name.clone()))
                        .unwrap_or_else(|| {
                            (
                                id.clone().unwrap_or_else(|| format!("call_{block_idx}")),
                                String::new(),
                            )
                        });
                    self.active_block = Some(ActiveClientBlock {
                        client_index: block_idx,
                        kind: ActiveClientBlockKind::ToolUse {
                            upstream_index: *index,
                        },
                    });
                    frames.push(format_sse(
                        "content_block_start",
                        &json!({
                            "type": "content_block_start",
                            "index": block_idx,
                            "content_block": {
                                "type": "tool_use",
                                "id": tc_id,
                                "name": tc_name,
                                "input": {}
                            }
                        }),
                    ));
                }
                let block_idx = self
                    .active_block
                    .as_ref()
                    .map(|b| b.client_index)
                    .unwrap_or(0);
                frames.push(format_sse(
                    "content_block_delta",
                    &json!({
                        "type": "content_block_delta",
                        "index": block_idx,
                        "delta": {
                            "type": "input_json_delta",
                            "partial_json": arguments_delta
                        }
                    }),
                ));
            }
            CanonicalStreamEvent::Usage { .. } => {
                // Usage is folded into `message_delta` when finalizing so trailing OpenAI usage chunks are captured.
            }
            CanonicalStreamEvent::MessageStop { .. } => {
                self.close_anthropic_block(&mut frames);
            }
            CanonicalStreamEvent::Error { message, .. } => {
                self.client_errored = true;
                frames.push(emit_terminal_error(WireFormat::AnthropicMessages, message));
            }
            CanonicalStreamEvent::Done => {
                self.ensure_anthropic_started(&mut frames);
                self.close_anthropic_block(&mut frames);
                let stop_reason = self.anthropic_stop_reason();
                let mut usage = json!({
                    "input_tokens": self.usage.input_tokens,
                    "output_tokens": self.usage.output_tokens,
                });
                if self.usage.cache_read_tokens > 0 {
                    usage["cache_read_input_tokens"] = json!(self.usage.cache_read_tokens);
                }
                if self.usage.cache_write_tokens > 0 {
                    usage["cache_creation_input_tokens"] = json!(self.usage.cache_write_tokens);
                }
                frames.push(format_sse(
                    "message_delta",
                    &json!({
                        "type": "message_delta",
                        "delta": {
                            "stop_reason": stop_reason,
                            "stop_sequence": Value::Null
                        },
                        "usage": usage
                    }),
                ));
                frames.push(format_sse(
                    "message_stop",
                    &json!({ "type": "message_stop" }),
                ));
                self.client_finished = true;
            }
        }
        frames
    }

    fn encode_openai_chat_event(&mut self, event: &CanonicalStreamEvent) -> Vec<String> {
        let mut frames = Vec::new();
        match event {
            CanonicalStreamEvent::MessageStart { .. } => {
                if !self.client_started {
                    self.client_started = true;
                    let chunk = json!({
                        "id": self.response_id,
                        "object": "chat.completion.chunk",
                        "created": self.created_at,
                        "model": self.client_model,
                        "choices": [{
                            "index": 0,
                            "delta": { "role": "assistant", "content": "" },
                            "finish_reason": Value::Null
                        }]
                    });
                    frames.push(format_sse_data(&chunk));
                }
            }
            CanonicalStreamEvent::ThinkingDelta { text, .. } => {
                if text.is_empty() {
                    return frames;
                }
                self.ensure_openai_chat_started(&mut frames);
                let chunk = json!({
                    "id": self.response_id,
                    "object": "chat.completion.chunk",
                    "created": self.created_at,
                    "model": self.client_model,
                    "choices": [{
                        "index": 0,
                        "delta": { "reasoning_content": text },
                        "finish_reason": Value::Null
                    }]
                });
                frames.push(format_sse_data(&chunk));
            }
            CanonicalStreamEvent::ContentDelta { text, .. } => {
                if text.is_empty() {
                    return frames;
                }
                self.ensure_openai_chat_started(&mut frames);
                let chunk = json!({
                    "id": self.response_id,
                    "object": "chat.completion.chunk",
                    "created": self.created_at,
                    "model": self.client_model,
                    "choices": [{
                        "index": 0,
                        "delta": { "content": text },
                        "finish_reason": Value::Null
                    }]
                });
                frames.push(format_sse_data(&chunk));
            }
            CanonicalStreamEvent::ToolCallStart { index, id, name } => {
                self.ensure_openai_chat_started(&mut frames);
                let tc_idx = self.ensure_client_tool_index(*index);
                let chunk = json!({
                    "id": self.response_id,
                    "object": "chat.completion.chunk",
                    "created": self.created_at,
                    "model": self.client_model,
                    "choices": [{
                        "index": 0,
                        "delta": {
                            "tool_calls": [{
                                "index": tc_idx,
                                "id": id,
                                "type": "function",
                                "function": {
                                    "name": name,
                                    "arguments": ""
                                }
                            }]
                        },
                        "finish_reason": Value::Null
                    }]
                });
                frames.push(format_sse_data(&chunk));
            }
            CanonicalStreamEvent::ToolCallDelta {
                index,
                arguments_delta,
                ..
            } => {
                if arguments_delta.is_empty() {
                    return frames;
                }
                self.ensure_openai_chat_started(&mut frames);
                let tc_idx = self.ensure_client_tool_index(*index);
                let chunk = json!({
                    "id": self.response_id,
                    "object": "chat.completion.chunk",
                    "created": self.created_at,
                    "model": self.client_model,
                    "choices": [{
                        "index": 0,
                        "delta": {
                            "tool_calls": [{
                                "index": tc_idx,
                                "function": {
                                    "arguments": arguments_delta
                                }
                            }]
                        },
                        "finish_reason": Value::Null
                    }]
                });
                frames.push(format_sse_data(&chunk));
            }
            CanonicalStreamEvent::Usage { .. } | CanonicalStreamEvent::MessageStop { .. } => {}
            CanonicalStreamEvent::Error { message, .. } => {
                self.client_errored = true;
                frames.push(emit_terminal_error(WireFormat::OpenAiChat, message));
            }
            CanonicalStreamEvent::Done => {
                self.ensure_openai_chat_started(&mut frames);
                let finish = self.openai_finish_reason();
                let final_chunk = json!({
                    "id": self.response_id,
                    "object": "chat.completion.chunk",
                    "created": self.created_at,
                    "model": self.client_model,
                    "choices": [{
                        "index": 0,
                        "delta": {},
                        "finish_reason": finish
                    }]
                });
                frames.push(format_sse_data(&final_chunk));

                if self.usage.effective_total() > 0 {
                    let mut u = json!({
                        "prompt_tokens": self.usage.input_tokens,
                        "completion_tokens": self.usage.output_tokens,
                        "total_tokens": self.usage.effective_total(),
                    });
                    if self.usage.cache_read_tokens > 0 {
                        u["prompt_tokens_details"] =
                            json!({ "cached_tokens": self.usage.cache_read_tokens });
                    }
                    if self.usage.reasoning_tokens > 0 {
                        u["completion_tokens_details"] =
                            json!({ "reasoning_tokens": self.usage.reasoning_tokens });
                    }
                    let usage_chunk = json!({
                        "id": self.response_id,
                        "object": "chat.completion.chunk",
                        "created": self.created_at,
                        "model": self.client_model,
                        "choices": [],
                        "usage": u
                    });
                    frames.push(format_sse_data(&usage_chunk));
                }

                frames.push("data: [DONE]\n\n".to_string());
                self.client_finished = true;
            }
        }
        frames
    }

    fn ensure_openai_chat_started(&mut self, frames: &mut Vec<String>) {
        if !self.client_started {
            self.client_started = true;
            let chunk = json!({
                "id": self.response_id,
                "object": "chat.completion.chunk",
                "created": self.created_at,
                "model": self.client_model,
                "choices": [{
                    "index": 0,
                    "delta": { "role": "assistant", "content": "" },
                    "finish_reason": Value::Null
                }]
            });
            frames.push(format_sse_data(&chunk));
        }
    }

    fn encode_responses_event(&mut self, event: &CanonicalStreamEvent) -> Vec<String> {
        let mut frames = Vec::new();
        match event {
            CanonicalStreamEvent::MessageStart { .. } => {
                self.ensure_responses_created(&mut frames);
            }
            CanonicalStreamEvent::ThinkingDelta { text, .. } => {
                if text.is_empty() {
                    return frames;
                }
                self.ensure_responses_created(&mut frames);
                frames.push(format_sse(
                    "response.reasoning_summary_text.delta",
                    &json!({
                        "type": "response.reasoning_summary_text.delta",
                        "output_index": 0,
                        "summary_index": 0,
                        "delta": text
                    }),
                ));
            }
            CanonicalStreamEvent::ContentDelta { text, .. } => {
                if text.is_empty() {
                    return frames;
                }
                self.ensure_responses_created(&mut frames);
                let out_idx = match self.responses_text_output_index {
                    Some(i) => i,
                    None => {
                        let i = self.next_block_index;
                        self.next_block_index += 1;
                        self.responses_text_output_index = Some(i);
                        frames.push(format_sse(
                            "response.output_item.added",
                            &json!({
                                "type": "response.output_item.added",
                                "output_index": i,
                                "item": {
                                    "type": "message",
                                    "role": "assistant",
                                    "status": "in_progress",
                                    "content": []
                                }
                            }),
                        ));
                        i
                    }
                };
                frames.push(format_sse(
                    "response.output_text.delta",
                    &json!({
                        "type": "response.output_text.delta",
                        "output_index": out_idx,
                        "content_index": 0,
                        "delta": text
                    }),
                ));
            }
            CanonicalStreamEvent::ToolCallStart { index, id, name } => {
                self.ensure_responses_created(&mut frames);
                let out_idx = self.next_block_index;
                self.next_block_index += 1;
                self.client_tool_index_map.insert(*index, out_idx);
                frames.push(format_sse(
                    "response.output_item.added",
                    &json!({
                        "type": "response.output_item.added",
                        "output_index": out_idx,
                        "item": {
                            "type": "function_call",
                            "id": id,
                            "call_id": id,
                            "name": name,
                            "arguments": "",
                            "status": "in_progress"
                        }
                    }),
                ));
            }
            CanonicalStreamEvent::ToolCallDelta {
                index,
                arguments_delta,
                ..
            } => {
                if arguments_delta.is_empty() {
                    return frames;
                }
                self.ensure_responses_created(&mut frames);
                let out_idx = *self.client_tool_index_map.get(index).unwrap_or(&0);
                frames.push(format_sse(
                    "response.function_call_arguments.delta",
                    &json!({
                        "type": "response.function_call_arguments.delta",
                        "output_index": out_idx,
                        "delta": arguments_delta
                    }),
                ));
            }
            CanonicalStreamEvent::Usage { .. } | CanonicalStreamEvent::MessageStop { .. } => {}
            CanonicalStreamEvent::Error { message, .. } => {
                self.client_errored = true;
                frames.push(emit_terminal_error(WireFormat::OpenAiResponses, message));
            }
            CanonicalStreamEvent::Done => {
                self.ensure_responses_created(&mut frames);
                let mut output = Vec::new();
                if !self.accumulated_thinking.is_empty() {
                    output.push(json!({
                        "type": "reasoning",
                        "summary": [{ "type": "summary_text", "text": self.accumulated_thinking }]
                    }));
                }
                if !self.accumulated_text.is_empty() {
                    output.push(json!({
                        "type": "message",
                        "role": "assistant",
                        "status": "completed",
                        "content": [{
                            "type": "output_text",
                            "text": self.accumulated_text,
                            "annotations": []
                        }]
                    }));
                }
                for tc in &self.accumulated_tool_calls {
                    output.push(json!({
                        "type": "function_call",
                        "id": tc.id,
                        "call_id": tc.id,
                        "name": tc.name,
                        "arguments": tc.arguments,
                        "status": "completed"
                    }));
                }

                let mut usage = json!({
                    "input_tokens": self.usage.input_tokens,
                    "output_tokens": self.usage.output_tokens,
                    "total_tokens": self.usage.effective_total(),
                });
                if self.usage.cache_read_tokens > 0 {
                    usage["input_tokens_details"] =
                        json!({ "cached_tokens": self.usage.cache_read_tokens });
                }
                if self.usage.reasoning_tokens > 0 {
                    usage["output_tokens_details"] =
                        json!({ "reasoning_tokens": self.usage.reasoning_tokens });
                }

                frames.push(format_sse(
                    "response.completed",
                    &json!({
                        "type": "response.completed",
                        "response": {
                            "id": self.response_id,
                            "object": "response",
                            "created_at": self.created_at,
                            "status": "completed",
                            "model": self.client_model,
                            "output": output,
                            "usage": usage
                        }
                    }),
                ));
                self.client_finished = true;
            }
        }
        frames
    }

    fn ensure_responses_created(&mut self, frames: &mut Vec<String>) {
        if !self.client_started {
            self.client_started = true;
            frames.push(format_sse(
                "response.created",
                &json!({
                    "type": "response.created",
                    "response": {
                        "id": self.response_id,
                        "object": "response",
                        "created_at": self.created_at,
                        "status": "in_progress",
                        "model": self.client_model,
                        "output": []
                    }
                }),
            ));
        }
    }

    fn encode_gemini_event(&mut self, event: &CanonicalStreamEvent) -> Vec<String> {
        let mut frames = Vec::new();
        match event {
            CanonicalStreamEvent::MessageStart { .. } => {
                self.client_started = true;
            }
            CanonicalStreamEvent::ThinkingDelta {
                text, signature, ..
            } => {
                if text.is_empty() && signature.is_none() {
                    return frames;
                }
                self.client_started = true;
                let mut part = json!({ "text": text, "thought": true });
                if let Some(sig) = signature {
                    part["thoughtSignature"] = json!(sig);
                }
                frames.push(format_sse_data(&json!({
                    "candidates": [{
                        "content": { "role": "model", "parts": [part] },
                        "index": 0
                    }],
                    "modelVersion": self.client_model
                })));
            }
            CanonicalStreamEvent::ContentDelta { text, .. } => {
                if text.is_empty() {
                    return frames;
                }
                self.client_started = true;
                frames.push(format_sse_data(&json!({
                    "candidates": [{
                        "content": { "role": "model", "parts": [{ "text": text }] },
                        "index": 0
                    }],
                    "modelVersion": self.client_model
                })));
            }
            CanonicalStreamEvent::ToolCallStart { .. }
            | CanonicalStreamEvent::ToolCallDelta { .. }
            | CanonicalStreamEvent::Usage { .. }
            | CanonicalStreamEvent::MessageStop { .. } => {}
            CanonicalStreamEvent::Error { message, .. } => {
                self.client_errored = true;
                frames.push(emit_terminal_error(WireFormat::Gemini, message));
            }
            CanonicalStreamEvent::Done => {
                let mut parts = Vec::new();
                for tc in &self.accumulated_tool_calls {
                    let args: Value =
                        serde_json::from_str(&tc.arguments).unwrap_or_else(|_| json!({}));
                    parts.push(json!({
                        "functionCall": {
                            "id": tc.id,
                            "name": tc.name,
                            "args": args
                        }
                    }));
                }
                let finish_reason = match self.finish_reason {
                    Some(FinishReason::Length) => "MAX_TOKENS",
                    Some(FinishReason::ContentFilter) => "SAFETY",
                    _ => "STOP",
                };
                let mut usage = json!({
                    "promptTokenCount": self.usage.input_tokens,
                    "candidatesTokenCount": self.usage.output_tokens,
                    "totalTokenCount": self.usage.effective_total(),
                });
                if self.usage.cache_read_tokens > 0 {
                    usage["cachedContentTokenCount"] = json!(self.usage.cache_read_tokens);
                }
                if self.usage.reasoning_tokens > 0 {
                    usage["thoughtsTokenCount"] = json!(self.usage.reasoning_tokens);
                }
                frames.push(format_sse_data(&json!({
                    "candidates": [{
                        "content": { "role": "model", "parts": parts },
                        "finishReason": finish_reason,
                        "index": 0
                    }],
                    "usageMetadata": usage,
                    "modelVersion": self.client_model
                })));
                self.client_finished = true;
            }
        }
        frames
    }

    fn encode_ollama_event(&mut self, event: &CanonicalStreamEvent) -> Vec<String> {
        let mut frames = Vec::new();
        let now = Utc::now().to_rfc3339();
        match event {
            CanonicalStreamEvent::MessageStart { .. } => {
                self.client_started = true;
            }
            CanonicalStreamEvent::ThinkingDelta { text, .. } => {
                if text.is_empty() {
                    return frames;
                }
                self.client_started = true;
                let line = json!({
                    "model": self.client_model,
                    "created_at": now,
                    "message": { "role": "assistant", "content": "", "thinking": text },
                    "done": false
                });
                frames.push(format!("{line}\n"));
            }
            CanonicalStreamEvent::ContentDelta { text, .. } => {
                if text.is_empty() {
                    return frames;
                }
                self.client_started = true;
                let line = json!({
                    "model": self.client_model,
                    "created_at": now,
                    "message": { "role": "assistant", "content": text },
                    "done": false
                });
                frames.push(format!("{line}\n"));
            }
            CanonicalStreamEvent::ToolCallStart { .. }
            | CanonicalStreamEvent::ToolCallDelta { .. }
            | CanonicalStreamEvent::Usage { .. }
            | CanonicalStreamEvent::MessageStop { .. } => {}
            CanonicalStreamEvent::Error { message, .. } => {
                self.client_errored = true;
                frames.push(emit_terminal_error(WireFormat::Ollama, message));
            }
            CanonicalStreamEvent::Done => {
                let mut msg = Map::new();
                msg.insert("role".to_string(), json!("assistant"));
                msg.insert("content".to_string(), json!(""));
                if !self.accumulated_tool_calls.is_empty() {
                    let tcs: Vec<Value> = self
                        .accumulated_tool_calls
                        .iter()
                        .map(|tc| {
                            let args: Value =
                                serde_json::from_str(&tc.arguments).unwrap_or_else(|_| json!({}));
                            json!({
                                "id": tc.id,
                                "function": { "name": tc.name, "arguments": args }
                            })
                        })
                        .collect();
                    msg.insert("tool_calls".to_string(), Value::Array(tcs));
                }
                let done_reason = match self.finish_reason {
                    Some(FinishReason::Length) => "length",
                    _ => "stop",
                };
                let line = json!({
                    "model": self.client_model,
                    "created_at": now,
                    "message": Value::Object(msg),
                    "done": true,
                    "done_reason": done_reason,
                    "prompt_eval_count": self.usage.input_tokens,
                    "eval_count": self.usage.output_tokens,
                });
                frames.push(format!("{line}\n"));
                self.client_finished = true;
            }
        }
        frames
    }

    fn anthropic_stop_reason(&self) -> &'static str {
        match self.finish_reason {
            Some(FinishReason::ToolCalls) => "tool_use",
            Some(FinishReason::Length) => "max_tokens",
            Some(FinishReason::ContentFilter) => "refusal",
            _ => {
                if !self.accumulated_tool_calls.is_empty() {
                    "tool_use"
                } else {
                    "end_turn"
                }
            }
        }
    }

    fn openai_finish_reason(&self) -> &'static str {
        match self.finish_reason {
            Some(FinishReason::ToolCalls) => "tool_calls",
            Some(FinishReason::Length) => "length",
            Some(FinishReason::ContentFilter) => "content_filter",
            _ => {
                if !self.accumulated_tool_calls.is_empty() {
                    "tool_calls"
                } else {
                    "stop"
                }
            }
        }
    }
}

// ── CCR `sse-terminal` Error Frame Emitter ───────────────────────────────────

/// Emit a protocol-native terminal SSE/NDJSON error frame so streaming clients
/// cleanly abort instead of hanging when an upstream error occurs mid-stream.
pub fn emit_terminal_error(client_format: WireFormat, message: &str) -> String {
    match client_format {
        WireFormat::AnthropicMessages => {
            let payload = json!({
                "type": "error",
                "error": {
                    "type": "api_error",
                    "message": message
                }
            });
            format_sse("error", &payload)
        }
        WireFormat::OpenAiResponses | WireFormat::Codex => {
            let err_frame = format_sse(
                "error",
                &json!({
                    "type": "error",
                    "code": "stream_error",
                    "message": message
                }),
            );
            let fail_frame = format_sse(
                "response.failed",
                &json!({
                    "type": "response.failed",
                    "response": {
                        "status": "failed",
                        "error": {
                            "code": "stream_error",
                            "message": message
                        }
                    }
                }),
            );
            format!("{err_frame}{fail_frame}")
        }
        WireFormat::Gemini
        | WireFormat::GeminiCli
        | WireFormat::Vertex
        | WireFormat::Antigravity => {
            let payload = json!({
                "error": {
                    "code": 502,
                    "message": message,
                    "status": "INTERNAL"
                }
            });
            format_sse_data(&payload)
        }
        WireFormat::Ollama => {
            let payload = json!({
                "error": message,
                "done": true
            });
            format!("{payload}\n")
        }
        WireFormat::OpenAiChat
        | WireFormat::Kiro
        | WireFormat::Cursor
        | WireFormat::Clova
        | WireFormat::WebSession
        | WireFormat::CustomJson => {
            let err_frame = format_sse_data(&json!({
                "error": {
                    "message": message,
                    "type": "server_error",
                    "code": "stream_error"
                }
            }));
            format!("{err_frame}data: [DONE]\n\n")
        }
    }
}

/// Same as `emit_terminal_error()`, returning `bytes::Bytes`.
pub fn emit_terminal_error_bytes(client_format: WireFormat, message: &str) -> Bytes {
    Bytes::from(emit_terminal_error(client_format, message))
}

fn format_sse(event: &str, payload: &Value) -> String {
    format!("event: {event}\ndata: {payload}\n\n")
}

fn format_sse_data(payload: &Value) -> String {
    format!("data: {payload}\n\n")
}
