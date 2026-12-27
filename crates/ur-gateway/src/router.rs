//! Top-level Axum router assembly combining inference endpoints, MCP/A2A protocols,
//! Management REST + SSE API, embedded Kumo Web Console, CORS, body limits, and HTTP tracing.

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::{
    extract::{ConnectInfo, Request},
    http::{StatusCode, header},
    middleware::{self, Next},
    response::Response,
};
use std::net::SocketAddr;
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
        .merge(mcp_a2a_router())
        .merge(management_router())
        .layer(middleware::from_fn(local_only))
        .merge(inference_router())
        .with_state(state)
        .layer(DefaultBodyLimit::max(MAX_REQUEST_BODY_BYTES))
        .layer(middleware::from_fn(same_origin))
        .layer(TraceLayer::new_for_http())
}

// Administrative endpoints operate on local files and are for the local console only.
async fn local_only(req: Request, next: Next) -> Result<Response, StatusCode> {
    let local = req
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .is_some_and(|peer| peer.0.ip().is_loopback());
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .and_then(|h| h.parse::<axum::http::uri::Authority>().ok());
    if !local
        || !host.is_some_and(|h| {
            h.host().eq_ignore_ascii_case("localhost")
                || h.host()
                    .trim_matches(['[', ']'])
                    .parse::<std::net::IpAddr>()
                    .is_ok_and(|ip| ip.is_loopback())
        })
    {
        return Err(StatusCode::FORBIDDEN);
    }
    Ok(next.run(req).await)
}

async fn same_origin(req: Request, next: Next) -> Result<Response, StatusCode> {
    if let Some(origin) = req.headers().get(header::ORIGIN) {
        let host = req
            .headers()
            .get(header::HOST)
            .and_then(|h| h.to_str().ok())
            .ok_or(StatusCode::FORBIDDEN)?;
        if origin != format!("http://{host}").as_str() {
            return Err(StatusCode::FORBIDDEN);
        }
    }
    Ok(next.run(req).await)
}
