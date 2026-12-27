//! The servers' session cookies, which the proxy keeps apart for each server.

mod common;

use std::os::unix::fs::PermissionsExt;

use axum::Router;
use axum::body::Body;
use axum::extract::Request;
use axum::http::header::{COOKIE, SET_COOKIE};
use axum::http::{Method, Response};
use common::{Log, Window, serve, upstream};
use coversync_proxy::{Cookies, Options};

/// A server that records each request, sets the session `/coversync/login/…`
/// names, as coversyncd does, and ends it at `/coversync/logout`.
fn login_server(log: Log) -> Router {
    Router::new().fallback(move |req: Request| {
        let log = log.clone();
        async move {
            log.record(&req);
            let path = req.uri().path().strip_prefix("/coversync/").unwrap();
            let (session, age) = match path.strip_prefix("login/") {
                Some(session) => (session, 3600),
                None => ("", 0),
            };
            let mut res = Response::builder().header(SET_COOKIE, "theme=dark; Path=/");
            if age > 0 || path == "logout" {
                let set = format!(
                    "coversync_session={session}; Path=/coversync/; Max-Age={age}; HttpOnly; SameSite=Lax"
                );
                res = res.header(SET_COOKIE, set);
            }
            res.body(Body::empty()).unwrap()
        }
    })
}

/// The `Cookie` header the server got last, if any.
fn last_cookies(log: &Log) -> Option<String> {
    log.last()
        .headers
        .get(COOKIE)
        .map(|c| c.to_str().unwrap().to_owned())
}

#[tokio::test]
async fn the_proxy_keeps_the_servers_session() {
    let log = Log::default();
    let addr = serve(login_server(log.clone())).await;
    let window = Window::open(addr, "/coversync/").await;

    let res = window.get("/coversync/login/abc").await;
    assert!(
        !res.headers().contains_key(SET_COOKIE),
        "the webview never sees the server's cookies"
    );

    // The webview sends its own cookie and one it shouldn't have; the server
    // gets its session, and no other cookie it set.
    let req = window
        .request(Method::GET, "/coversync/api/status")
        .header(COOKIE, format!("{}; stray=1", window.cookie))
        .body(Body::empty())
        .unwrap();
    window.send(req).await;
    assert_eq!(last_cookies(&log).as_deref(), Some("coversync_session=abc"));

    window.get("/coversync/logout").await;
    window.get("/coversync/api/status").await;
    assert_eq!(last_cookies(&log), None);
}

#[tokio::test]
async fn servers_never_see_each_others_sessions() {
    // The app runs a proxy for each server, all with one jar. The servers
    // are on one host, told apart by their ports, as browsers don't.
    let (log_a, log_b) = (Log::default(), Log::default());
    let jar = Cookies::default();
    let open = async |log: &Log| {
        let addr = serve(login_server(log.clone())).await;
        Window::open_with(Options {
            upstream: Some(upstream(addr, "/coversync/")),
            cookies: jar.clone(),
            ..Options::default()
        })
        .await
    };
    let (a, b) = (open(&log_a).await, open(&log_b).await);

    a.get("/coversync/login/a").await;
    b.get("/coversync/api/status").await;
    assert_eq!(last_cookies(&log_b), None, "B never gets A's session");
    b.get("/coversync/login/b").await;
    a.get("/coversync/api/status").await;
    assert_eq!(last_cookies(&log_a).as_deref(), Some("coversync_session=a"));
    b.get("/coversync/api/status").await;
    assert_eq!(last_cookies(&log_b).as_deref(), Some("coversync_session=b"));
}

#[tokio::test]
async fn a_session_lasts_across_restarts_until_it_ends() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("cookies.json");
    let log = Log::default();
    let addr = serve(login_server(log.clone())).await;
    // A new proxy each time, as after the app restarts.
    let open = || {
        Window::open_with(Options {
            upstream: Some(upstream(addr, "/coversync/")),
            cookies: Cookies::open(file.clone()),
            ..Options::default()
        })
    };

    open().await.get("/coversync/login/kept").await;
    let mode = std::fs::metadata(&file).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600, "only the user can read it");

    let second = open().await;
    second.get("/coversync/api/status").await;
    assert_eq!(
        last_cookies(&log).as_deref(),
        Some("coversync_session=kept")
    );

    second.get("/coversync/logout").await;
    open().await.get("/coversync/api/status").await;
    assert_eq!(last_cookies(&log), None);
}
