//! Top-level Axum router assembly combining inference endpoints, MCP/A2A protocols,
//! Management REST + SSE API, embedded Kumo Web Console, CORS, body limits, and HTTP tracing.

use axum::Router;
use axum::extract::DefaultBodyLimit;
use tower_http::cors::CorsLayer;
use tower_http::trace::TraceLayer;

use crate::inference::inference_router;
use crate::management::management_router;
use crate::mcp_a2a::mcp_a2a_router;
use crate::state::GatewayState;

/// Maximum accepted HTTP request body size (50 MiB for large coding contexts & vision images).
pub const MAX_REQUEST_BODY_BYTES: usize = 50 * 1024 * 1024;

/// Assemble the complete Ultimate Router Axum [`Router`] wired to `state`.
pub fn build_router(state: GatewayState) -> Router {
    Router::new()
        .merge(inference_router())
        .merge(mcp_a2a_router())
        .merge(management_router())
        .with_state(state)
        .layer(DefaultBodyLimit::max(MAX_REQUEST_BODY_BYTES))
        .layer(CorsLayer::permissive())
        .layer(TraceLayer::new_for_http())
}
