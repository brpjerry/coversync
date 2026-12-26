//! Stateless Streamable HTTP MCP server mounted at `/api/mcp`.
//!
//! Authentication (`Scope::Manage` bearer token or browser session) is
//! enforced by `auth::guard` on `/api/*`.

mod prompts;
mod resources;
mod server;
mod tools;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use axum::Router;
use coversync_core::art;
use rmcp::transport::streamable_http_server::session::never::NeverSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};

use crate::Shared;
use server::CoversyncMcp;

/// Maximum MCP POST body size: room for base64-encoded cover art on import.
const MAX_BODY_BYTES: usize = art::MAX_BYTES / 3 * 4 + (1 << 20);

pub fn router(state: Shared) -> Router<Shared> {
    let config = StreamableHttpServerConfig::default()
        .with_legacy_session_mode(false)
        .with_json_response(true)
        .disable_allowed_hosts()
        // No web page calls MCP, coversync's own included: a request that
        // names one in `Origin` is refused.
        .enforce_origin_validation()
        .with_max_request_body_bytes(MAX_BODY_BYTES);

    let mcp = CoversyncMcp::new(state);
    let service = StreamableHttpService::new(
        move || Ok(mcp.clone()),
        Arc::new(NeverSessionManager::default()),
        config,
    );

    Router::new().route_service("/api/mcp", service)
}
