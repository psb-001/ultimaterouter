//! Production Axum HTTP/SSE gateway server for **Ultimate Router** (`ur-gateway`).
//!
//! Provides:
//! - [`state`] — Thread-safe [`GatewayState`], lifecycle constructors (`open`, `in_memory`),
//!   live config reload, API key policy enforcement, and [`start_server`] with graceful shutdown.
//! - [`executor`] — Real upstream streaming & non-streaming execution engine (`Single` with
//!   automatic failover & 3-layer circuit breaker tracking, `Fusion` multi-model panel + judge,
//!   and `Pipeline` sequential chaining) running the full `ur-translators` bridge/compression/PII
//!   pipeline.
//! - [`inference`] — Multi-protocol inbound inference endpoints (Anthropic Messages &
//!   `count_tokens`, OpenAI Chat / Completions / Responses, Gemini `generateContent` /
//!   `streamGenerateContent`, Ollama `/api/chat` & `/api/tags`, `/v1/models`, specialty
//!   pass-through routes, `/health`, `/`).
//! - [`mcp_a2a`] — ToolHub MCP Streamable HTTP + SSE server (8 live router tools) and
//!   standards-compliant A2A Agent Card (`/.well-known/agent.json`) + JSON-RPC endpoint (`/a2a`).
//! - [`management`] — Complete `/api/v1/*` Management REST & SSE API + embedded Kumo Web Console
//!   at `/ui`.
//! - [`router`] — Unified Axum router assembly ([`build_router`]).

pub mod executor;
pub mod inference;
pub mod management;
pub mod mcp_a2a;
mod mel;
pub mod oauth;
pub mod router;
pub mod state;

pub use executor::{InferenceRequest, execute_inference};
pub use inference::{
    InferenceQuery, authenticate_request, error_response_for_format, inference_router,
};
pub use management::management_router;
pub use mcp_a2a::mcp_a2a_router;
pub use router::{MAX_REQUEST_BODY_BYTES, build_router};
pub use state::{GatewayState, InflightRequestGuard, RunningServer, start_server};
