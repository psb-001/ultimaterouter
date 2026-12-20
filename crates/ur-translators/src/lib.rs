//! Bidirectional LLM protocol translation engine, stateful SSE/NDJSON stream translator,
//! 17-format unified thinking emitter, `claude-code-router` & `9router` compatibility bridges,
//! fail-open token savers, and opt-in reversible PII redaction vault for **Ultimate Router**.

pub mod bridges;
pub mod compress;
pub mod inbound;
pub mod outbound;
pub mod pii;
pub mod response;
pub mod sse;

// Flat convenience re-exports
pub use bridges::{
    BridgeOptions, BridgeReport, ThinkingSignatureCache, anchor_cache_control, apply_bridges,
    coalesce_anthropic_reasoning, extract_subagent_model, hoist_tool_result_images,
    inject_system_prompt,
};
pub use compress::{CompressionStats, compress_request};
pub use inbound::{
    parse_anthropic_messages, parse_gemini, parse_inbound, parse_ollama_chat, parse_openai_chat,
    parse_openai_responses,
};
pub use outbound::{
    ThinkingFormat, apply_thinking_to_payload, detect_thinking_format, emit_anthropic_messages,
    emit_gemini, emit_ollama_chat, emit_openai_chat, emit_openai_responses, emit_outbound,
    resolve_openai_effort, resolve_thinking_budget,
};
pub use pii::{PiiConfig, PiiRedactionStats, PiiVault};
pub use response::{emit_client_response, parse_upstream_response};
pub use sse::{
    AccumulatedToolCall, SseStreamTranslator, emit_terminal_error, emit_terminal_error_bytes,
};
