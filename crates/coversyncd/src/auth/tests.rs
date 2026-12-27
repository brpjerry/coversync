//! The guard and the login routes, through the whole app as it is served.

use std::net::SocketAddr;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Request, StatusCode, header};
use axum::response::Response;
use serde_json::{Value, json};
use tower::ServiceExt;

use super::*;

const PASSWORD: &str = "correct horse battery";
const LAN: &str = "192.168.1.20:50000";

struct App {
    router: Router,
    state: Shared,
    _dir: tempfile::TempDir,
}

fn app() -> App {
    let dir = tempfile::tempdir().unwrap();
    let state = crate::test_state(dir.path());
    // However slow the password checks, no try comes back mid-test.
    state.auth.stop_clock();
    App {
        router: crate::app(state.clone()),
        state,
        _dir: dir,
    }
}

impl App {
    fn with_password() -> App {
        let app = app();
        app.set_password(PASSWORD);
        app
    }

    fn set_password(&self, password: &str) {
        let hash = store::hash_password(password).unwrap();
        self.state
            .auth
            .store
            .set_password_hash(&hash, now())
            .unwrap();
    }

    fn device(&self, scope: Scope) -> (i64, String) {
        self.state
            .auth
            .store
            .add_device("Test device", scope, now())
            .unwrap()
    }

    /// Send a request as if from `peer`.
    async fn send_from(&self, peer: &str, mut req: Request<Body>) -> Response {
        let peer: SocketAddr = peer.parse().unwrap();
        req.extensions_mut().insert(ConnectInfo(peer));
        self.router.clone().oneshot(req).await.unwrap()
    }

    async fn send(&self, req: Request<Body>) -> Response {
        self.send_from(LAN, req).await
    }

    /// A request signed in with `auth`: a cookie, or a `cst_` token.
    async fn call(&self, method: &str, path: &str, auth: &str, body: Option<Value>) -> Response {
        self.send(request(method, path, Some(auth), body)).await
    }

    async fn get(&self, path: &str, auth: Option<&str>) -> Response {
        self.send(request("GET", path, auth, None)).await
    }

    async fn login_from(&self, peer: &str, password: &str) -> Response {
        self.send_from(peer, login_request(password, "/coversync/"))
            .await
    }

    /// Log in, and return the cookie to send back.
    async fn cookie(&self) -> String {
        let res = self.login_from(LAN, PASSWORD).await;
        assert_eq!(res.status(), StatusCode::NO_CONTENT);
        cookie_of(&res)
    }
}

fn request(method: &str, path: &str, auth: Option<&str>, body: Option<Value>) -> Request<Body> {
    let mut req = Request::builder().method(method).uri(path);
    match auth {
        Some(t) if t.starts_with("cst_") => {
            req = req.header(header::AUTHORIZATION, format!("Bearer {t}"))
        }
        Some(cookie) => req = req.header(header::COOKIE, cookie),
        None => {}
    }
    let body = match body {
        Some(b) => {
            req = req.header(header::CONTENT_TYPE, "application/json");
            Body::from(b.to_string())
        }
        None => Body::empty(),
    };
    req.body(body).unwrap()
}

fn login_request(password: &str, path: &str) -> Request<Body> {
    let body = json!({ "password": password, "path": path });
    request("POST", "/api/login", None, Some(body))
}

fn set_cookie(res: &Response) -> &str {
    res.headers()[header::SET_COOKIE].to_str().unwrap()
}

/// The `name=value` part of the response's cookie.
fn cookie_of(res: &Response) -> String {
    set_cookie(res).split(';').next().unwrap().to_owned()
}

async fn body(res: Response) -> Value {
    let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    serde_json::from_slice(&bytes).unwrap_or(Value::Null)
}

async fn code(res: Response) -> (StatusCode, String) {
    let status = res.status();
    let b = body(res).await;
    (status, b["code"].as_str().unwrap_or_default().to_owned())
}

#[tokio::test]
async fn nothing_is_reachable_before_a_password_is_set() {
    let app = app();
    let res = app.get("/api/status", None).await;
    assert!(res.headers().contains_key(header::WWW_AUTHENTICATE));
    let (status, code_) = code(res).await;
    assert_eq!(
        (status, code_.as_str()),
        (StatusCode::UNAUTHORIZED, "no_password")
    );
    let res = app.login_from(LAN, PASSWORD).await;
    assert_eq!(
        code(res).await,
        (StatusCode::UNAUTHORIZED, "no_password".into())
    );
    assert_eq!(app.get("/api/hello", None).await.status(), StatusCode::OK);

    // Once it's set, without a restart, the same login works.
    app.set_password(PASSWORD);
    let res = app.get("/api/status", None).await;
    assert_eq!(
        code(res).await,
        (StatusCode::UNAUTHORIZED, "login_required".into())
    );
    let cookie = app.cookie().await;
    assert_eq!(
        app.get("/api/status", Some(&cookie)).await.status(),
        StatusCode::OK
    );
}

/// Every path the routers in `api.rs` and here register, with 1 for each
/// `{param}`. axum can't list a router's routes, so they're read from the
/// source: a route added there is checked here without being listed.
fn registered_paths() -> Vec<String> {
    let mut paths = Vec::new();
    for source in [
        include_str!("../api.rs"),
        include_str!("mod.rs"),
        include_str!("devices.rs"),
        include_str!("../mcp/mod.rs"),
        include_str!("../uploads.rs"),
        include_str!("../sync/api.rs"),
        include_str!("../sync/catalog.rs"),
        include_str!("../sync/setup.rs"),
    ] {
        let calls = source
            .match_indices(".route(")
            .chain(source.match_indices(".route_service("));
        for (at, call) in calls {
            let Some(rest) = source[at + call.len()..].trim_start().strip_prefix('"') else {
                continue;
            };
            let path = &rest[..rest.find('"').unwrap()];
            let filled: Vec<&str> = path
                .split('/')
                .map(|seg| if seg.starts_with('{') { "1" } else { seg })
                .collect();
            paths.push(filled.join("/"));
        }
    }
    paths
}

/// Paths the API doesn't have, which must not be open either.
const UNKNOWN: &[&str] = &[
    "/api",
    "/api/",
    "/api/no-such-route",
    "/api/hello/",
    "/api/login/other",
    "/api/pair/",
];

#[tokio::test]
async fn every_api_route_needs_a_login() {
    let app = App::with_password();
    let registered = registered_paths();
    assert!(registered.len() >= 25, "{registered:?}");
    assert!(registered.contains(&"/api/tracks/1/stream".to_owned()));
    assert!(registered.contains(&"/api/mcp".to_owned()));
    let guarded: Vec<&str> = registered
        .iter()
        .map(String::as_str)
        .filter(|p| !OPEN.contains(p))
        .chain(UNKNOWN.iter().copied())
        .collect();
    for path in guarded {
        for method in ["GET", "POST", "PUT", "DELETE"] {
            let res = app.send(request(method, path, None, Some(json!({})))).await;
            let (status, c) = code(res).await;
            assert_eq!(
                (status, c.as_str()),
                (StatusCode::UNAUTHORIZED, "login_required"),
                "{method} {path}"
            );
        }
    }
    // Only these are open.
    assert_eq!(
        OPEN,
        ["/api/hello", "/api/login", "/api/logout", "/api/pair"]
    );
    // The UI's own files are open: it shows its login view on a 401.
    for path in ["/", "/index.html", "/?view=library"] {
        let status = app.get(path, None).await.status();
        assert_ne!(status, StatusCode::UNAUTHORIZED, "{path}");
    }
}

#[tokio::test]
async fn a_login_sets_a_cookie_for_the_ui_path_only() {
    let app = App::with_password();
    let res = app.login_from(LAN, "wrong password").await;
    assert_eq!(
        code(res).await,
        (StatusCode::UNAUTHORIZED, "wrong_password".into())
    );

    let res = app.login_from(LAN, PASSWORD).await;
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    let set = set_cookie(&res);
    assert!(set.starts_with("coversync_session="), "{set}");
    for part in ["Path=/coversync/", "HttpOnly", "SameSite=Lax", "Max-Age="] {
        assert!(set.contains(part), "{set} lacks {part}");
    }
    // Plain HTTP (a direct connection, or the dev server): not Secure.
    assert!(!set.contains("Secure"), "{set}");
    let cookie = cookie_of(&res);
    assert_eq!(cookie.len(), "coversync_session=".len() + 43);

    let res = app.get("/api/session", Some(&cookie)).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        body(res).await,
        json!({ "via": "password", "scope": "manage", "device": null })
    );
    // Covers and streams too: they're loaded with the cookie alone.
    for path in [
        "/api/albums?collection=inbox",
        "/api/albums/a1/cover",
        "/api/tracks/1/stream",
    ] {
        let status = app.get(path, Some(&cookie)).await.status();
        assert_ne!(status, StatusCode::UNAUTHORIZED, "{path}");
    }
    // Other cookies alongside, and a stale one of ours for another path.
    let mixed = format!("theme=dark; coversync_session=stale; {cookie}");
    assert_eq!(
        app.get("/api/status", Some(&mixed)).await.status(),
        StatusCode::OK
    );

    // Behind Caddy, over HTTPS.
    let mut req = login_request(PASSWORD, "/");
    req.headers_mut()
        .insert("x-forwarded-proto", "https".parse().unwrap());
    let res = app.send_from("127.0.0.1:40000", req).await;
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    let set = set_cookie(&res);
    assert!(set.contains("; Secure") && set.contains("Path=/;"), "{set}");
}

#[tokio::test]
async fn cookie_paths_are_checked() {
    let app = App::with_password();
    for path in [
        "coversync/",
        "",
        "/a;b",
        "/a,b",
        "/a b",
        "/a\nb",
        "/a\u{7f}",
        "/ä",
    ] {
        let res = app.send(login_request(PASSWORD, path)).await;
        assert_eq!(
            code(res).await,
            (StatusCode::BAD_REQUEST, "bad_path".into()),
            "{path:?}"
        );
    }
    let res = app.send(login_request(PASSWORD, "/music/coversync")).await;
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    assert!(set_cookie(&res).contains("Path=/music/coversync;"));
    // Other characters come percent-encoded, as in the URL.
    let res = app.send(login_request(PASSWORD, "/m%C3%BCsik/")).await;
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    assert!(set_cookie(&res).contains("Path=/m%C3%BCsik/;"));
}

#[tokio::test]
async fn another_sites_page_cant_act_with_the_cookie() {
    let app = App::with_password();
    let cookie = app.cookie().await;
    let rescan = |site: Option<&str>| {
        let mut req = Request::post("/api/rescan").header(header::COOKIE, &cookie);
        if let Some(site) = site {
            req = req.header("sec-fetch-site", site);
        }
        req.body(Body::empty()).unwrap()
    };
    // Another site, or another origin of this one (a service on another port).
    for site in ["cross-site", "same-site"] {
        assert_eq!(
            code(app.send(rescan(Some(site))).await).await,
            (StatusCode::FORBIDDEN, "cross_site".into()),
            "{site}"
        );
    }
    // Its own pages, what's typed, and clients that aren't browsers.
    for site in [Some("same-origin"), Some("none"), None] {
        assert_eq!(
            app.send(rescan(site)).await.status(),
            StatusCode::ACCEPTED,
            "{site:?}"
        );
    }
    // Reading is fine from anywhere: a link to the app, say.
    let req = Request::get("/api/status")
        .header(header::COOKIE, &cookie)
        .header("sec-fetch-site", "cross-site")
        .body(Body::empty())
        .unwrap();
    assert_eq!(app.send(req).await.status(), StatusCode::OK);
}

#[tokio::test]
async fn logging_out_ends_the_session() {
    let app = App::with_password();
    let cookie = app.cookie().await;
    let other = app.cookie().await;
    let path = json!({ "path": "/coversync/" });
    let res = app.call("POST", "/api/logout", &cookie, Some(path)).await;
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    let set = set_cookie(&res);
    assert!(
        set.starts_with("coversync_session=;") && set.contains("Max-Age=0"),
        "{set}"
    );
    assert!(set.contains("Path=/coversync/"), "{set}");
    let res = app.get("/api/status", Some(&cookie)).await;
    assert_eq!(
        code(res).await,
        (StatusCode::UNAUTHORIZED, "session_expired".into())
    );
    // Another browser stays signed in.
    assert_eq!(
        app.get("/api/status", Some(&other)).await.status(),
        StatusCode::OK
    );
    // Logging out again, or without a session, is fine.
    let res = app.send(request("POST", "/api/logout", None, None)).await;
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn app_tokens_open_the_api_by_scope() {
    let app = App::with_password();
    let (id, token) = app.device(Scope::Manage);
    for path in registered_paths()
        .iter()
        .filter(|p| !OPEN.contains(&p.as_str()))
    {
        let res = app.get(path, Some(&token)).await;
        let status = res.status();
        assert_ne!(status, StatusCode::UNAUTHORIZED, "{path}");
        // Only managing devices is refused to a token. (Only a refusal's
        // body is read: /api/events never ends.)
        if status == StatusCode::FORBIDDEN {
            assert_eq!(code(res).await.1, "password_required", "{path}");
            assert!(path.starts_with("/api/pairing"), "{path}");
        }
    }
    let res = app.get("/api/session", Some(&token)).await;
    assert_eq!(
        body(res).await,
        json!({ "via": "token", "scope": "manage", "device": id })
    );
    let authorized = |value: &str| {
        Request::get("/api/status")
            .header(header::AUTHORIZATION, value)
            .body(Body::empty())
            .unwrap()
    };
    // The scheme's case doesn't matter.
    let res = app.send(authorized(&format!("bearer {token}"))).await;
    assert_eq!(res.status(), StatusCode::OK);

    // A sync-only one opens the sync API, and little else.
    let store = &app.state.auth.store;
    store.update_device(id, None, Some(Scope::Sync)).unwrap();
    let res = app.get("/api/session", Some(&token)).await;
    assert_eq!(
        body(res).await,
        json!({ "via": "token", "scope": "sync", "device": id })
    );
    let readable = [
        "/api/albums/1/cover",
        "/api/devices/1/sync/settings",
        "/api/devices/1/sync/paths",
        "/api/devices/1/sync/state",
    ];
    for path in registered_paths()
        .iter()
        .filter(|p| !OPEN.contains(&p.as_str()))
    {
        for method in ["GET", "POST", "PUT", "DELETE"] {
            let res = app.call(method, path, &token, Some(json!({}))).await;
            assert_ne!(res.status(), StatusCode::UNAUTHORIZED, "{method} {path}");
            let refused = res.status() == StatusCode::FORBIDDEN;
            let open = path == "/api/session"
                || path.starts_with("/api/sync/v1/")
                || (method == "GET" && readable.contains(&path.as_str()));
            assert_eq!(refused, !open, "{method} {path}");
            if refused {
                assert_eq!(code(res).await.1, "sync_only", "{method} {path}");
            }
        }
    }

    for bad in ["Bearer cst_unknown", "Bearer not-ours", "Bearer "] {
        let res = app.send(authorized(bad)).await;
        assert_eq!(
            code(res).await,
            (StatusCode::UNAUTHORIZED, "invalid_token".into()),
            "{bad:?}"
        );
    }
}

/// The apps take the error in the header for a device that was removed.
// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn the_header_tells_a_refused_token_from_other_refusals() {
    let app = App::with_password();
    let challenge = |res: Response| {
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
        let value = &res.headers()[header::WWW_AUTHENTICATE];
        value.to_str().unwrap().to_owned()
    };
    let refused = app.get("/api/status", Some("cst_unknown")).await;
    assert_eq!(
        challenge(refused),
        r#"Bearer realm="coversync", error="invalid_token""#
    );
    for other in [
        app.get("/api/status", None).await,
        app.login_from(LAN, "wrong password").await,
    ] {
        assert_eq!(challenge(other), r#"Bearer realm="coversync""#);
    }
}

#[tokio::test]
async fn the_event_stream_needs_a_login_and_ends_with_it() {
    let app = App::with_password();
    let res = app.get("/api/events", None).await;
    assert_eq!(
        code(res).await,
        (StatusCode::UNAUTHORIZED, "login_required".into())
    );
    let cookie = app.cookie().await;
    let res = app.get("/api/events", Some(&cookie)).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()[header::CONTENT_TYPE], "text/event-stream");
    drop(res);
    let headers = |auth: &str| request("GET", "/", Some(auth), None).headers().clone();
    // Whether an open stream still goes on after a few pings, in no time.
    tokio::time::pause();
    let goes_on = async |headers: HeaderMap| {
        let res = crate::events::stream(State(app.state.clone()), headers).await;
        let end = axum::body::to_bytes(res.into_body(), usize::MAX);
        let minute = Duration::from_secs(60);
        tokio::time::timeout(minute, end).await.is_err()
    };
    assert!(goes_on(headers(&cookie)).await);
    let other = app.cookie().await;
    app.call("POST", "/api/logout", &cookie, None).await;
    assert!(!goes_on(headers(&cookie)).await);
    assert!(goes_on(headers(&other)).await);
    let replacement = "a brand new password";
    app.set_password(replacement);
    assert!(!goes_on(headers(&other)).await);
    let res = app.login_from(LAN, PASSWORD).await;
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    let res = app.login_from(LAN, replacement).await;
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    assert!(!goes_on(HeaderMap::new()).await);
    // An app made sync-only may no longer listen.
    let (device, token) = app.device(Scope::Manage);
    assert!(goes_on(headers(&token)).await);
    let store = &app.state.auth.store;
    store
        .update_device(device, None, Some(Scope::Sync))
        .unwrap();
    assert!(!goes_on(headers(&token)).await);
}

#[tokio::test]
async fn failed_logins_are_limited_per_client() {
    let app = App::with_password();
    let me = "192.168.1.30:1000";
    for _ in 0..5 {
        let res = app.login_from(me, "guess").await;
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    }
    // Even the right password waits now.
    let res = app.login_from(me, PASSWORD).await;
    assert_eq!(res.status(), StatusCode::TOO_MANY_REQUESTS);
    let retry: u64 = res.headers()[header::RETRY_AFTER]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert_eq!(retry, 60);
    let b = body(res).await;
    assert_eq!(b["code"], "too_many_attempts");
    assert_eq!(b["retry_after"], retry);
    // Someone else on the LAN isn't held up.
    let res = app.login_from("192.168.1.31:1000", PASSWORD).await;
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn behind_the_proxy_each_client_is_limited_on_its_own() {
    let app = App::with_password();
    let login = |client: &str, password: &str| {
        let mut req = login_request(password, "/");
        // A client's own header, then the one Caddy adds.
        let forwarded = format!("10.9.9.9, {client}");
        req.headers_mut()
            .insert("x-forwarded-for", forwarded.parse().unwrap());
        app.send_from("127.0.0.1:41000", req)
    };
    for _ in 0..5 {
        let res = login("192.168.1.40", "guess").await;
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    }
    let res = login("192.168.1.40", PASSWORD).await;
    assert_eq!(res.status(), StatusCode::TOO_MANY_REQUESTS);
    // Loopback is no pass: another client through the same proxy is its own.
    let res = login("192.168.1.41", PASSWORD).await;
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
}

#[tokio::test]
async fn failed_logins_are_limited_overall() {
    let app = App::with_password();
    for i in 0..20 {
        let res = app.login_from(&format!("10.0.3.{i}:1000"), "guess").await;
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED, "attempt {i}");
    }
    // The overall bucket is empty, but the right password from a client with
    // tries left still gets in.
    let res = app.login_from("10.0.4.1:1000", PASSWORD).await;
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    // A wrong one now costs its client every try it had left.
    let res = app.login_from("10.0.4.2:1000", "guess").await;
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    let res = app.login_from("10.0.4.2:1000", PASSWORD).await;
    assert_eq!(res.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(res.headers()[header::RETRY_AFTER], "60");
}

#[tokio::test]
async fn what_a_login_is_served_stays_in_the_browser() {
    let app = App::with_password();
    let cookie = app.cookie().await;
    for path in [
        "/api/status",
        "/api/session",
        "/api/albums",
        "/api/appearance",
    ] {
        let res = app.get(path, Some(&cookie)).await;
        assert_eq!(res.status(), StatusCode::OK, "{path}");
        assert_eq!(
            res.headers()[header::CACHE_CONTROL],
            "private, no-cache",
            "{path}"
        );
    }
}

#[tokio::test]
async fn hello_needs_no_login() {
    let app = App::with_password();
    let res = app.get("/api/hello", None).await;
    assert_eq!(res.status(), StatusCode::OK);
    let b = body(res).await;
    assert_eq!(b["app"], "coversync");
    assert_eq!(b["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(b["api"], json!(["1"]));
    assert_eq!(b["sync"], json!(["1"]));
}

#[test]
fn the_client_address_comes_from_the_proxy_only_on_loopback() {
    let headers = |xff: &[&str]| {
        let mut h = HeaderMap::new();
        for v in xff {
            h.append("x-forwarded-for", v.parse().unwrap());
        }
        h
    };
    let ip = |s: &str| Some(s.parse::<IpAddr>().unwrap());
    let caddy = ip("127.0.0.1");
    assert_eq!(
        client_ip(caddy, &headers(&["192.168.1.5"])),
        ip("192.168.1.5")
    );
    assert_eq!(
        client_ip(caddy, &headers(&["1.2.3.4, 192.168.1.5"])),
        ip("192.168.1.5")
    );
    assert_eq!(
        client_ip(caddy, &headers(&["1.2.3.4", "192.168.1.6"])),
        ip("192.168.1.6")
    );
    assert_eq!(client_ip(ip("::1"), &headers(&["fd00::5"])), ip("fd00::5"));
    assert_eq!(
        client_ip(ip("::ffff:127.0.0.1"), &headers(&["192.168.1.7"])),
        ip("192.168.1.7")
    );
    assert_eq!(client_ip(caddy, &headers(&["garbage"])), caddy);
    assert_eq!(client_ip(caddy, &headers(&[])), caddy);
    let lan = ip("192.168.1.8");
    assert_eq!(client_ip(lan, &headers(&["192.168.1.5"])), lan);
    assert_eq!(client_ip(None, &headers(&["192.168.1.5"])), None);
}

#[test]
fn the_forwarded_scheme_is_the_nearest_proxys() {
    let https = |lines: &[&str]| {
        let mut h = HeaderMap::new();
        for v in lines {
            h.append("x-forwarded-proto", v.parse().unwrap());
        }
        over_https(&h)
    };
    assert!(https(&["https"]));
    assert!(https(&[" HTTPS "]));
    assert!(!https(&[]));
    assert!(!https(&["http"]));
    // A proxy that adds its own value leaves the client's before it.
    assert!(!https(&["https", "http"]));
    assert!(https(&["http", "https"]));
    assert!(!https(&["https, http"]));
    assert!(https(&["http, https"]));
    assert!(!https(&["https", "https, http"]));
}

#[test]
fn a_password_from_standard_input() {
    let read = |s: &str| password_line(std::io::Cursor::new(s.as_bytes().to_vec()));
    assert_eq!(read("hunter2 hunter2\n").unwrap(), "hunter2 hunter2");
    assert_eq!(read("hunter2 hunter2\r\n").unwrap(), "hunter2 hunter2");
    assert_eq!(
        read(" spaces kept \nsecond line\n").unwrap(),
        " spaces kept "
    );
    assert_eq!(read("no newline at all").unwrap(), "no newline at all");
    assert!(read("").is_err());
    assert!(read("\n").is_err());
    assert!(read("short\n").is_err());
    assert!(read(&"x".repeat(MAX_PASSWORD + 1)).is_err());
}

mod devices;

#[test]
fn set_password_works_on_a_new_state_directory() {
    let dir = tempfile::tempdir().unwrap();
    let dir = dir.path().join("new");
    // What the command does after reading the password.
    let db = dir.join(coversync_core::db::LOCAL_DB);
    coversync_core::Library::open_in(&dir).unwrap();
    let store = Store::open(&db).unwrap();
    let hash = store::hash_password(PASSWORD).unwrap();
    assert!(!store.set_password_hash(&hash, now()).unwrap());
    // The service, started afterwards, finds it.
    let auth = Auth::open(&dir).unwrap();
    let stored = auth.store.password_hash().unwrap().unwrap();
    assert!(store::verify_password(PASSWORD, &stored));
}
