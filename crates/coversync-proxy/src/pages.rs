//! The proxy's own answers.

use axum::body::Body;
use axum::http::StatusCode;
use axum::http::header::{CACHE_CONTROL, CONTENT_TYPE, LOCATION, REFERRER_POLICY, SET_COOKIE};
use axum::response::{IntoResponse, Response};
use serde_json::Value;

pub(crate) fn text(status: StatusCode, message: impl Into<Body>) -> Response {
    answer(status, "text/plain; charset=utf-8", message)
}

pub(crate) fn json(status: StatusCode, value: &Value) -> Response {
    answer(status, "application/json", value.to_string())
}

fn answer(status: StatusCode, content_type: &str, body: impl Into<Body>) -> Response {
    let headers = [(CONTENT_TYPE, content_type), (CACHE_CONTROL, "no-store")];
    (status, headers, body.into()).into_response()
}

pub(crate) fn forbidden() -> Response {
    text(StatusCode::FORBIDDEN, "Internal coversync desktop proxy.")
}

pub(crate) fn see_other(to: &str) -> Response {
    let headers = [(LOCATION, to), (CACHE_CONTROL, "no-store")];
    (StatusCode::SEE_OTHER, headers).into_response()
}

/// The answer to the entry URL: the proxy's cookie, and a page that moves on
/// to `to`, leaving the secret out of the address and the history.
///
/// It isn't a 303. The window may have come from the app's bundled page, a
/// different site, and a browser may then hold back a SameSite=Strict cookie
/// on the redirect that follows. A navigation this page starts is same-site.
pub(crate) fn enter(cookie_name: &str, cookie: &str, to: &str) -> Response {
    let body = format!(
        "<!doctype html><meta charset=\"utf-8\"><title>coversync</title>\
         <script>location.replace({})</script>\n",
        // Nothing in it can end the script.
        Value::from(to).to_string().replace('<', "\\u003c")
    );
    let cookie = format!("{cookie_name}={cookie}; Path=/; HttpOnly; SameSite=Strict");
    Response::builder()
        .header(SET_COOKIE, cookie)
        .header(CONTENT_TYPE, "text/html; charset=utf-8")
        .header(CACHE_CONTROL, "no-store")
        .header(REFERRER_POLICY, "no-referrer")
        .body(Body::from(body))
        .expect("a valid response")
}
