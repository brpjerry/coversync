//! Header changes on the way to the server and back.

use axum::http::header::{
    ALT_SVC, AUTHORIZATION, CONNECTION, COOKIE, HOST, LOCATION, ORIGIN, REFERER,
};
use axum::http::{HeaderMap, HeaderName, HeaderValue};

use crate::upstream::Upstream;

/// The server's URL, on every answer the proxy passes on. The page's own
/// address is the proxy's, on 127.0.0.1, so the UI reads this one where it
/// gives other devices the server's address (pairing).
pub const SERVER: HeaderName = HeaderName::from_static("coversync-server");

/// The app's version, on every request with its token: Sync setup shows it.
const APP_VERSION: HeaderName = HeaderName::from_static("coversync-app-version");

/// Headers that describe one connection, not the request or response.
const HOP_BY_HOP: [&str; 9] = [
    "connection",
    "keep-alive",
    "proxy-connection",
    "proxy-authenticate",
    "proxy-authorization",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];

fn strip_hop_by_hop(headers: &mut HeaderMap) {
    let listed: Vec<HeaderName> = headers
        .get_all(CONNECTION)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|value| value.split(','))
        .filter_map(|name| HeaderName::from_bytes(name.trim().as_bytes()).ok())
        .collect();
    for name in listed {
        headers.remove(name);
    }
    for name in HOP_BY_HOP {
        headers.remove(name);
    }
}

/// Prepares the webview's request for the server.
pub(crate) fn to_upstream(headers: &mut HeaderMap, local_origin: &str, upstream: &Upstream) {
    strip_hop_by_hop(headers);
    // The client puts in the server's.
    headers.remove(HOST);
    // The proxy's own address, which means nothing there.
    headers.remove(REFERER);
    if headers.get(ORIGIN).is_some_and(|o| o == local_origin) {
        let origin = HeaderValue::from_str(upstream.origin()).expect("an origin is a valid header");
        headers.insert(ORIGIN, origin);
    }
    if let Some(authorization) = upstream.authorization() {
        headers.insert(AUTHORIZATION, authorization.clone());
        // The proxy's own version is the app's: they are released together.
        let version = HeaderValue::from_static(env!("CARGO_PKG_VERSION"));
        headers.insert(APP_VERSION, version);
    }
}

/// Prepares the server's response for the webview, which reaches it over
/// plain HTTP at `local_origin`.
pub(crate) fn from_upstream(headers: &mut HeaderMap, local_origin: &str, upstream: &Upstream) {
    strip_hop_by_hop(headers);
    headers.remove(ALT_SVC);
    let server = HeaderValue::from_str(&upstream.url()).expect("a URL is a valid header");
    headers.insert(SERVER, server);
    // Only the proxy says the app is there (on `/api/hello`).
    headers.remove(crate::app::HEADER);
    // The server's own absolute URLs ("https://n5pro.internal/…" or
    // "//n5pro.internal/…") would take the window out of the proxy.
    if let Some(location) = headers.get(LOCATION).and_then(|l| l.to_str().ok())
        && let Some(rest) = upstream.own_location(location)
        && let Ok(value) = HeaderValue::from_str(&format!("{local_origin}{rest}"))
    {
        headers.insert(LOCATION, value);
    }
}

/// Whether the request carries the proxy's cookie, `name`, with this value:
/// proof that it comes from the app's window.
pub(crate) fn has_own_cookie(headers: &HeaderMap, name: &str, value: &str) -> bool {
    headers
        .get_all(COOKIE)
        .iter()
        .filter_map(|cookies| cookies.to_str().ok())
        .flat_map(|cookies| cookies.split(';'))
        .filter_map(|cookie| cookie.trim().split_once('='))
        .any(|(n, v)| n == name && constant_time_eq(v.as_bytes(), value.as_bytes()))
}

/// Compares secrets without returning early on the first difference.
pub(crate) fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[cfg(test)]
mod tests {
    use axum::http::header::TRANSFER_ENCODING;

    use super::*;

    #[test]
    fn finds_the_own_cookie() {
        let mut headers = HeaderMap::new();
        headers.append(
            COOKIE,
            HeaderValue::from_static("session=abc; coversync-app-1=k1"),
        );
        headers.append(COOKIE, HeaderValue::from_static("coversync-app-2=k2"));
        assert!(has_own_cookie(&headers, "coversync-app-1", "k1"));
        assert!(has_own_cookie(&headers, "coversync-app-2", "k2"));
        assert!(!has_own_cookie(&headers, "coversync-app-1", "k2"));
        assert!(!has_own_cookie(&headers, "coversync-app-1", "k"));
    }

    #[test]
    fn drops_hop_by_hop_headers() {
        let mut headers = HeaderMap::new();
        headers.insert(CONNECTION, HeaderValue::from_static("keep-alive, x-hop"));
        headers.insert("x-hop", HeaderValue::from_static("1"));
        headers.insert("keep-alive", HeaderValue::from_static("timeout=5"));
        headers.insert(TRANSFER_ENCODING, HeaderValue::from_static("chunked"));
        headers.insert("x-end", HeaderValue::from_static("1"));
        strip_hop_by_hop(&mut headers);
        assert_eq!(headers.len(), 1);
        assert!(headers.contains_key("x-end"));
    }
}
