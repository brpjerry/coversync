//! Stateless Streamable HTTP MCP server mounted at `/api/mcp`.
//!
//! Authentication (`Scope::Manage` bearer token or browser session) is
//! enforced by `auth::guard` on `/api/*`. On top of that, this module refuses
//! cross-origin browser requests and sets `X-Accel-Buffering: no` +
//! `Cache-Control: private, no-store`.

mod prompts;
mod resources;
mod server;
mod tools;

#[cfg(test)]
mod tests;

use std::sync::Arc;

use axum::Router;
use axum::extract::Request;
use axum::http::{HeaderValue, StatusCode, Uri, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use coversync_core::art;
use rmcp::transport::streamable_http_server::session::never::NeverSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use serde_json::json;

use crate::Shared;
use server::CoversyncMcp;

/// Maximum MCP POST body size: room for base64-encoded cover art on import.
const MAX_BODY_BYTES: usize = art::MAX_BYTES / 3 * 4 + (1 << 20);

pub fn router(state: Shared) -> Router<Shared> {
    let tool_router = Arc::new(CoversyncMcp::build_tool_router());
    let config = StreamableHttpServerConfig::default()
        .with_legacy_session_mode(false)
        .with_json_response(true)
        .disable_allowed_hosts()
        .with_max_request_body_bytes(MAX_BODY_BYTES);

    let service = StreamableHttpService::new(
        {
            let state = state.clone();
            let tool_router = tool_router.clone();
            move || Ok(CoversyncMcp::new(state.clone(), tool_router.clone()))
        },
        Arc::new(NeverSessionManager::default()),
        config,
    );

    Router::new()
        .route_service("/api/mcp", service)
        .layer(middleware::from_fn(response_headers))
        .layer(middleware::from_fn(validate_origin))
}

/// Reject browser requests whose `Origin` authority does not match the
/// request's `Host`. Non-browser MCP clients do not send `Origin` and pass
/// normally. A DNS-rebound page passes too (its `Origin` and `Host` match),
/// but has no session cookie for that name, so `auth::guard` refuses it.
async fn validate_origin(req: Request, next: Next) -> Response {
    if let Some(origin) = req.headers().get(header::ORIGIN) {
        let expected_https = req
            .headers()
            .get_all("x-forwarded-proto")
            .iter()
            .next_back()
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.rsplit(',').next())
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("https"));
        let allowed = origin
            .to_str()
            .ok()
            .and_then(|o| origin_matches_host(o, req.headers().get(header::HOST), expected_https))
            .unwrap_or(false);
        if !allowed {
            let mut res = (
                StatusCode::FORBIDDEN,
                axum::Json(json!({
                    "error": "Origin not allowed for /api/mcp.",
                    "code": "invalid_origin",
                })),
            )
                .into_response();
            res.headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            return res;
        }
    }
    next.run(req).await
}

fn origin_matches_host(
    origin: &str,
    host_header: Option<&HeaderValue>,
    expected_https: bool,
) -> Option<bool> {
    let host_raw = host_header?.to_str().ok()?.trim();
    if host_raw.is_empty() || host_raw.contains(['/', '?', '#', '@']) {
        return Some(false);
    }
    let (scheme, rest) = if let Some(rest) = origin.strip_prefix("https://") {
        ("https", rest)
    } else if let Some(rest) = origin.strip_prefix("http://") {
        ("http", rest)
    } else {
        return Some(false);
    };
    if expected_https && scheme != "https" {
        return Some(false);
    }
    if rest.is_empty() || rest.contains(['/', '?', '#', '@']) {
        return Some(false);
    }
    let uri: Uri = origin.parse().ok()?;
    let origin_auth = uri.authority()?;
    let host_uri: Uri = format!("{scheme}://{host_raw}").parse().ok()?;
    let host_auth = host_uri.authority()?;

    let default_port = if scheme == "https" { 443 } else { 80 };
    let origin_port = origin_auth.port_u16().unwrap_or(default_port);
    let host_port = host_auth.port_u16().unwrap_or(default_port);

    Some(origin_auth.host().eq_ignore_ascii_case(host_auth.host()) && origin_port == host_port)
}

/// Ensure reverse proxies stream SSE progress frames without buffering and
/// never cache MCP responses.
async fn response_headers(req: Request, next: Next) -> Response {
    let mut res = next.run(req).await;
    res.headers_mut()
        .insert("x-accel-buffering", HeaderValue::from_static("no"));
    res.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    res
}
