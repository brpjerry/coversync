//! Pairing devices and managing them, through the whole app as it is served.

use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use axum::response::Response;
use serde_json::{Value, json};

use super::*;

/// The server itself: a desktop app on it, or curl.
const LOCAL: &str = "127.0.0.1:50000";
const CA: &str = include_str!("../testdata/ca.pem");
/// `openssl x509 -noout -fingerprint -sha256 -in testdata/ca.pem`
const OPENSSL: &str = "26:43:AD:A5:72:9B:B0:FE:6C:D0:50:0D:65:BB:48:C9:12:02:37:66:0E:00:0B:0C:9D:84:6C:4C:7D:48:0C:D4";
/// Not a real key: only the armor matters.
const KEY: &str = "-----BEGIN PRIVATE KEY-----\nTm90IGEga2V5\n-----END PRIVATE KEY-----\n";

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

impl App {
    /// A request signed in with `auth`: a cookie, or a `cst_` token.
    async fn call(&self, method: &str, path: &str, auth: &str, body: Option<Value>) -> Response {
        self.send(request(method, path, Some(auth), body)).await
    }

    /// Add device, as the browser does: the pairing's id and its code.
    async fn new_code(&self, cookie: &str, body: Value) -> (String, String) {
        let res = self.call("POST", "/api/pairings", cookie, Some(body)).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(res.headers()[header::CACHE_CONTROL], "no-store");
        let b = super::body(res).await;
        (
            b["id"].as_str().unwrap().to_owned(),
            b["code"].as_str().unwrap().to_owned(),
        )
    }

    async fn pair_from(&self, peer: &str, req: Request<Body>) -> Response {
        self.send_from(peer, req).await
    }

    async fn pairing(&self, cookie: &str, id: &str) -> Value {
        let res = self
            .call("GET", &format!("/api/pairings/{id}"), cookie, None)
            .await;
        super::body(res).await
    }

    async fn devices(&self, auth: &str) -> Value {
        super::body(self.call("GET", "/api/devices", auth, None).await).await
    }

    async fn pairing_setup(
        &self,
        cookie: &str,
        ca_path: Option<&str>,
        allow_http: bool,
    ) -> Response {
        let body = json!({ "ca_path": ca_path, "allow_http": allow_http });
        self.call("PUT", "/api/pairing/setup", cookie, Some(body))
            .await
    }
}

fn pair(code: &str) -> Request<Body> {
    let body = json!({
        "code": code,
        "platform": "android",
        "app_version": "0.1.0",
        "hostname": "pixel-8",
    });
    request("POST", "/api/pair", None, Some(body))
}

/// Through a proxy on this machine, as Caddy sends it.
fn proxied(code: &str, scheme: &str, client: &str) -> Request<Body> {
    let mut req = pair(code);
    let h = req.headers_mut();
    h.insert("x-forwarded-proto", scheme.parse().unwrap());
    h.insert("x-forwarded-for", client.parse().unwrap());
    req
}

fn phone() -> Value {
    json!({ "name": "Pixel 8", "scope": "manage" })
}

/// "K7QM4ZTD" as Add device shows it: "K7QM-4ZTD", typed in lowercase.
fn typed(code: &str) -> String {
    format!("{}-{}", &code[..4], &code[4..]).to_lowercase()
}

async fn paired(res: Response) -> (i64, String) {
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()[header::CACHE_CONTROL], "no-store");
    let b = body(res).await;
    (
        b["device_id"].as_i64().unwrap(),
        b["token"].as_str().unwrap().to_owned(),
    )
}

#[tokio::test]
async fn pairing_by_typed_code_and_by_link() {
    let app = App::with_password("pair");
    let cookie = app.cookie().await;
    let res = app
        .call("POST", "/api/pairings", &cookie, Some(phone()))
        .await;
    let b = body(res).await;
    assert_eq!(b["expires_in"], 600);
    assert_eq!(
        (b["ca"].clone(), b["allow_http"].clone()),
        (Value::Null, json!(false))
    );
    let (id, code) = (b["id"].as_str().unwrap(), b["code"].as_str().unwrap());
    assert_eq!(code.len(), 8);
    assert_eq!(app.pairing(&cookie, id).await["state"], "waiting");

    // Typed on the desktop: grouped, in lowercase.
    let res = app.pair_from(LOCAL, pair(&typed(code))).await;
    let b = body(res).await;
    let device = b["device_id"].as_i64().unwrap();
    let token = b["token"].as_str().unwrap().to_owned();
    assert!(token.starts_with("cst_") && token.len() == 47, "{token}");
    assert_eq!(b["name"], "Pixel 8");
    assert_eq!(b["scope"], "manage");
    assert_eq!(b["server"]["version"], env!("CARGO_PKG_VERSION"));
    assert!(b["server"]["name"].is_string());
    assert_eq!(b["library_id"], Value::Null);

    // The dialog shows who it was.
    let status = app.pairing(&cookie, id).await;
    assert_eq!(status["state"], "paired");
    let d = &status["device"];
    assert_eq!(d["id"], device);
    assert_eq!(
        (
            d["platform"].clone(),
            d["app_version"].clone(),
            d["hostname"].clone()
        ),
        (json!("android"), json!("0.1.0"), json!("pixel-8"))
    );
    assert_eq!(d["last_ip"], "127.0.0.1");

    // The token works.
    assert_eq!(
        app.send(bearer("/api/status", &token)).await.status(),
        StatusCode::OK
    );
    let res = app.send(bearer("/api/session", &token)).await;
    assert_eq!(
        body(res).await,
        json!({ "via": "token", "scope": "manage", "device": device })
    );

    // From the QR code's link: the code as it is there, through Caddy.
    let (_, code) = app
        .new_code(&cookie, json!({ "name": "Laptop", "scope": "manage" }))
        .await;
    let link =
        format!("coversync://pair?server=https%3A%2F%2Fn5pro.internal%2Fcoversync%2F&code={code}");
    let from_link = link.rsplit("code=").next().unwrap();
    let (laptop, token) = paired(
        app.pair_from(LOCAL, proxied(from_link, "https", "192.168.1.30"))
            .await,
    )
    .await;
    assert_ne!(laptop, device);
    assert_eq!(
        app.send(bearer("/api/albums", &token)).await.status(),
        StatusCode::OK
    );
    let list = app.devices(&cookie).await;
    let names: Vec<&str> = list["devices"]
        .as_array()
        .unwrap()
        .iter()
        .map(|d| d["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["Pixel 8", "Laptop"]);
    assert_eq!(list["devices"][1]["last_ip"], "192.168.1.30");
    assert_eq!(list["can_manage"], true);
    assert_eq!(list["this_device"], Value::Null);
}

#[tokio::test]
async fn used_expired_and_wrong_codes_are_refused() {
    let app = App::with_password("refused");
    let cookie = app.cookie().await;

    let (_, code) = app.new_code(&cookie, phone()).await;
    paired(app.pair_from(LOCAL, pair(&code)).await).await;
    let res = app.pair_from(LOCAL, pair(&code)).await;
    assert_eq!(code_of(res).await, (StatusCode::GONE, "code_used".into()));

    let res = app.pair_from(LOCAL, pair("00000000")).await;
    assert_eq!(
        code_of(res).await,
        (StatusCode::BAD_REQUEST, "wrong_code".into())
    );
    for bad in ["", "K7QM", "K7QM-4ZTU", "K7QM-4ZTD-X"] {
        let res = app.pair_from(LOCAL, pair(bad)).await;
        assert_eq!(
            code_of(res).await,
            (StatusCode::BAD_REQUEST, "bad_code".into()),
            "{bad:?}"
        );
    }

    // Ten minutes later.
    let (id, code) = app.new_code(&cookie, phone()).await;
    app.state
        .auth
        .advance_clock(Duration::from_secs(9 * 60 + 59));
    assert_eq!(app.pairing(&cookie, &id).await["expires_in"], 1);
    app.state.auth.advance_clock(Duration::from_secs(1));
    assert_eq!(app.pairing(&cookie, &id).await["state"], "expired");
    let res = app.pair_from(LOCAL, pair(&code)).await;
    assert_eq!(
        code_of(res).await,
        (StatusCode::GONE, "code_expired".into())
    );

    // Closing the dialog cancels its code.
    let (id, code) = app
        .new_code(&cookie, json!({ "name": "Other", "scope": "sync" }))
        .await;
    let res = app
        .call("DELETE", &format!("/api/pairings/{id}"), &cookie, None)
        .await;
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    let res = app.pair_from("127.0.0.2:1", pair(&code)).await;
    assert_eq!(
        code_of(res).await,
        (StatusCode::BAD_REQUEST, "wrong_code".into())
    );
    let res = app
        .call("GET", &format!("/api/pairings/{id}"), &cookie, None)
        .await;
    assert_eq!(
        code_of(res).await,
        (StatusCode::NOT_FOUND, "no_pairing".into())
    );

    // Nothing was added by any of it.
    assert_eq!(
        app.devices(&cookie).await["devices"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

async fn code_of(res: Response) -> (StatusCode, String) {
    super::code(res).await
}

#[tokio::test]
async fn ten_failures_cancel_the_waiting_codes() {
    let app = App::with_password("failures");
    let cookie = app.cookie().await;
    let (a, code) = app.new_code(&cookie, phone()).await;
    let (b, _) = app
        .new_code(&cookie, json!({ "name": "Player", "scope": "sync" }))
        .await;
    // From many addresses, so the per-client limit doesn't stop them first.
    for i in 0..9 {
        let res = app
            .pair_from(&format!("127.0.1.{i}:1"), pair("00000000"))
            .await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST, "attempt {i}");
    }
    assert_eq!(app.pairing(&cookie, &a).await["state"], "waiting");
    app.pair_from("127.0.1.9:1", pair("00000000")).await;
    for id in [&a, &b] {
        let status = app.pairing(&cookie, id).await;
        assert_eq!(status, json!({ "state": "cancelled", "why": "failures" }));
    }
    let res = app.pair_from("127.0.2.1:1", pair(&code)).await;
    assert_eq!(
        code_of(res).await,
        (StatusCode::GONE, "code_expired".into())
    );
    // A new code works.
    let (_, code) = app.new_code(&cookie, phone()).await;
    paired(app.pair_from("127.0.2.2:1", pair(&code)).await).await;
}

#[tokio::test]
async fn pairing_attempts_are_rate_limited_per_client() {
    let app = App::with_password("pair-limit");
    let cookie = app.cookie().await;
    let (_, code) = app.new_code(&cookie, phone()).await;
    let me = "127.0.0.5:1";
    for _ in 0..5 {
        let res = app.pair_from(me, pair("00000000")).await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    }
    // Even the right code waits now.
    let res = app.pair_from(me, pair(&code)).await;
    assert_eq!(res.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(res.headers()[header::RETRY_AFTER], "60");
    // Logins are counted apart.
    assert_eq!(
        app.login_from(me, PASSWORD).await.status(),
        StatusCode::NO_CONTENT
    );
    // Another client isn't held up, and the code still works.
    paired(app.pair_from("127.0.0.6:1", pair(&code)).await).await;
}

#[tokio::test]
async fn plain_http_is_refused_except_on_loopback_or_when_allowed() {
    let app = App::with_password("http");
    let cookie = app.cookie().await;

    // Straight from the LAN: coversyncd itself only speaks plain http.
    let (id, code) = app.new_code(&cookie, phone()).await;
    let res = app.pair_from(LAN, pair(&code)).await;
    assert_eq!(
        code_of(res).await,
        (StatusCode::FORBIDDEN, "https_required".into())
    );
    // The code crossed the network in the clear, so it's cancelled.
    let status = app.pairing(&cookie, &id).await;
    assert_eq!(status, json!({ "state": "cancelled", "why": "insecure" }));
    let res = app
        .pair_from(LOCAL, proxied(&code, "https", "192.168.1.20"))
        .await;
    assert_eq!(
        code_of(res).await,
        (StatusCode::GONE, "code_expired".into())
    );

    // Claiming HTTPS doesn't help from the LAN; only the proxy here is believed.
    let (_, code) = app.new_code(&cookie, phone()).await;
    let mut claim = pair(&code);
    claim
        .headers_mut()
        .insert("x-forwarded-proto", "https".parse().unwrap());
    let res = app.pair_from(LAN, claim).await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    // Through the proxy, but over plain http from the LAN.
    let (_, code) = app.new_code(&cookie, phone()).await;
    let res = app
        .pair_from(LOCAL, proxied(&code, "http", "192.168.1.20"))
        .await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    // Anything a proxy forwarded over plain http came over a network, even
    // naming this machine, a client it couldn't parse, or none at all.
    for (proto, client) in [
        (Some("http"), Some("127.0.0.1")),
        (Some("http"), Some("not an address")),
        (Some("http"), None),
        (None, Some("192.168.1.20")),
    ] {
        let (id, code) = app.new_code(&cookie, phone()).await;
        let mut req = pair(&code);
        if let Some(p) = proto {
            req.headers_mut()
                .insert("x-forwarded-proto", p.parse().unwrap());
        }
        if let Some(c) = client {
            req.headers_mut()
                .insert("x-forwarded-for", c.parse().unwrap());
        }
        let res = app.pair_from(LOCAL, req).await;
        assert_eq!(res.status(), StatusCode::FORBIDDEN, "{proto:?} {client:?}");
        assert_eq!(app.pairing(&cookie, &id).await["why"], "insecure");
    }
    // A client's own "https" before the proxy's "http", on lines of their
    // own or joined: the proxy's, the last, is the one believed.
    for lines in [&["https", "http"][..], &["https, http"][..]] {
        let (id, code) = app.new_code(&cookie, phone()).await;
        let mut req = pair(&code);
        for v in lines {
            req.headers_mut()
                .append("x-forwarded-proto", v.parse().unwrap());
        }
        req.headers_mut()
            .insert("x-forwarded-for", "192.168.1.20".parse().unwrap());
        let res = app.pair_from(LOCAL, req).await;
        assert_eq!(res.status(), StatusCode::FORBIDDEN, "{lines:?}");
        assert_eq!(app.pairing(&cookie, &id).await["why"], "insecure");
    }
    // Through the proxy over HTTPS: fine. (Another client: each refusal so
    // far counted against 192.168.1.20's tries.)
    let (_, code) = app.new_code(&cookie, phone()).await;
    paired(
        app.pair_from(LOCAL, proxied(&code, "https", "192.168.1.21"))
            .await,
    )
    .await;
    // Straight from this machine itself, over plain http.
    let (_, code) = app.new_code(&cookie, phone()).await;
    paired(app.pair_from("[::1]:5000", pair(&code)).await).await;
    let (_, code) = app.new_code(&cookie, phone()).await;
    paired(app.pair_from(LOCAL, pair(&code)).await).await;

    // A code sent in the clear is cancelled even when the rest of the
    // request is wrong.
    for malformed in [
        json!({ "platform": "x".repeat(33) }),
        json!({ "platform": 123 }),
        json!({ "app_version": ["1"], "hostname": {} }),
    ] {
        let (id, code) = app.new_code(&cookie, phone()).await;
        let mut body = malformed.clone();
        body["code"] = json!(code);
        let res = app
            .pair_from(LAN, request("POST", "/api/pair", None, Some(body)))
            .await;
        assert_eq!(
            code_of(res).await,
            (StatusCode::FORBIDDEN, "https_required".into()),
            "{malformed}"
        );
        assert_eq!(
            app.pairing(&cookie, &id).await["why"],
            "insecure",
            "{malformed}"
        );
    }

    // With the override, for a network that's encrypted already.
    let res = app.pairing_setup(&cookie, None, true).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(body(res).await["setup"]["allow_http"], true);
    let (_, code) = app.new_code(&cookie, phone()).await;
    paired(app.pair_from("100.64.0.7:5000", pair(&code)).await).await;
}

#[tokio::test]
async fn a_code_another_origins_page_sends_in_the_clear_is_cancelled_too() {
    let app = App::with_password("http-cross-site");
    let cookie = app.cookie().await;
    let (id, code) = app.new_code(&cookie, phone()).await;
    let mut req = pair(&code);
    req.headers_mut().insert(
        "sec-fetch-site",
        axum::http::HeaderValue::from_static("same-site"),
    );
    let res = app.pair_from(LAN, req).await;
    assert_eq!(
        code_of(res).await,
        (StatusCode::FORBIDDEN, "https_required".into())
    );
    assert_eq!(app.pairing(&cookie, &id).await["why"], "insecure");
}

/// `POST /api/pair` with a body as it is, of the type given.
fn raw_pair(content_type: Option<&str>, body: String) -> Request<Body> {
    let mut req = Request::post("/api/pair");
    if let Some(t) = content_type {
        req = req.header(header::CONTENT_TYPE, t);
    }
    req.body(Body::from(body)).unwrap()
}

/// A body's content type, and the body made from a code.
type Written = (Option<&'static str>, fn(&str) -> String);

#[tokio::test]
async fn a_code_sent_in_the_clear_is_cancelled_however_the_body_is_written() {
    let app = App::with_password("http-raw");
    let cookie = app.cookie().await;
    let bodies: [Written; 7] = [
        // A form, with the code as typed.
        (Some("application/x-www-form-urlencoded"), |c| {
            format!("code={}&platform=android", typed(c))
        }),
        // JSON, but not said to be.
        (Some("text/plain"), |c| json!({ "code": c }).to_string()),
        // No type at all, and the code alone.
        (None, |c| c.to_owned()),
        // JSON cut short, with other fields first.
        (Some("application/json"), |c| {
            format!(r#"{{"platform": "android", "hostname": "pixel-8", "code": "{c}""#)
        }),
        // Not even text around it.
        (Some("application/octet-stream"), |c| {
            format!("\u{0}\u{1}{}\u{2}", typed(c))
        }),
        // Valid JSON, with the code where it belongs.
        (Some("application/json"), |c| {
            json!({ "code": c }).to_string()
        }),
        // Many code-shaped words before the code, in JSON that doesn't parse.
        (Some("application/json"), |c| {
            let words: Vec<String> = (1..=12).map(|i| format!("\"2026{i:04}\"")).collect();
            format!(
                r#"{{"platform": "releases", "x": [{}], "code": "{c}""#,
                words.join(", ")
            )
        }),
    ];
    // Each from a client of its own, with its tries left: past the limits,
    // only a JSON code is looked for.
    for (i, (kind, body)) in bodies.into_iter().enumerate() {
        let (id, code) = app.new_code(&cookie, phone()).await;
        let client = format!("192.168.2.{i}:1000");
        let res = app.pair_from(&client, raw_pair(kind, body(&code))).await;
        let what = format!("{kind:?} {:?}", body(&code));
        assert_eq!(
            code_of(res).await,
            (StatusCode::FORBIDDEN, "https_required".into()),
            "{what}"
        );
        assert_eq!(app.pairing(&cookie, &id).await["why"], "insecure", "{what}");
    }

    // Over HTTPS the same bodies are refused strictly, and leave the code be.
    let (id, code) = app.new_code(&cookie, phone()).await;
    let res = app
        .pair_from(
            LOCAL,
            raw_pair(Some("text/plain"), json!({ "code": code }).to_string()),
        )
        .await;
    assert_eq!(
        code_of(res).await,
        (StatusCode::UNSUPPORTED_MEDIA_TYPE, "bad_request".into())
    );
    let res = app
        .pair_from(
            LOCAL,
            raw_pair(Some("application/json"), format!(r#"{{"code": "{code}""#)),
        )
        .await;
    assert_eq!(
        code_of(res).await,
        (StatusCode::BAD_REQUEST, "bad_request".into())
    );
    assert_eq!(app.pairing(&cookie, &id).await["state"], "waiting");
    // A type with parameters is JSON all the same.
    let res = app
        .pair_from(
            LOCAL,
            raw_pair(
                Some("application/json; charset=utf-8"),
                json!({ "code": code }).to_string(),
            ),
        )
        .await;
    paired(res).await;
}

/// JSON that nests far past serde_json's depth limit by hiding each layer in
/// a string its `Value` parser opened again (RUSTSEC-2026-0650), which ran
/// the stack out and took the server down with it.
fn nested_out_of_sight(layers: usize) -> String {
    let mut nested = "1".to_owned();
    for _ in 0..layers {
        let text = format!("{}{nested}{}", "[".repeat(120), "]".repeat(120))
            .replace('\\', "\\u005c")
            .replace('"', "\\u0022");
        nested = format!(r#"{{"$serde_json::private::RawValue":"{text}"}}"#);
    }
    nested
}

// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn a_deeply_nested_body_is_refused_and_pairing_goes_on() {
    use super::super::devices::codes_in;
    let app = App::with_password("nested");
    let cookie = app.cookie().await;
    let json = |body: String| raw_pair(Some("application/json"), body);
    // As deep as a request may carry: refused as a bad request, or for
    // plain HTTP before it's read as one.
    let small = nested_out_of_sight(10);
    let res = app.pair_from(LOCAL, json(small.clone())).await;
    assert_eq!(res.status(), StatusCode::BAD_REQUEST);
    let res = app.pair_from("192.168.3.1:1000", json(small)).await;
    assert_eq!(
        code_of(res).await,
        (StatusCode::FORBIDDEN, "https_required".into())
    );
    // Deep enough to have overflowed the stack: too long to be read at all.
    let deep = nested_out_of_sight(400);
    for peer in [LOCAL, "192.168.3.1:1000"] {
        let res = app.pair_from(peer, json(deep.clone())).await;
        assert_eq!(res.status(), StatusCode::PAYLOAD_TOO_LARGE, "{peer}");
    }
    // Up to 4 KiB is read, and no more.
    for (length, status) in [
        (4096, StatusCode::BAD_REQUEST),
        (4097, StatusCode::PAYLOAD_TOO_LARGE),
    ] {
        let res = app.pair_from(LOCAL, json(" ".repeat(length))).await;
        assert_eq!(res.status(), status, "{length} bytes");
    }
    // The parser itself is safe too, whatever the limit.
    let deep = format!(r#"{{"code": "K7QM-4ZTD", "x": {deep}}}"#);
    assert!(codes_in(deep.as_bytes()).contains(&"K7QM4ZTD".to_owned()));
    // And a device can still pair.
    let (_, code) = app.new_code(&cookie, phone()).await;
    paired(app.pair_from(LOCAL, pair(&code)).await).await;
}

/// A body as big as is read, all of it distinct code-shaped words: found
/// at once, as they're sorted once rather than checked against each other.
#[test]
fn thousands_of_code_shaped_words_are_found_fast() {
    use super::super::devices::codes_in;
    use super::super::pairing::{Cancelled, Pairings};
    let words: Vec<String> = (0..7000).map(|i| format!("{:08}", i * 7919)).collect();
    // A 63 KiB body of them: only the first 4 KiB's are taken.
    let body = words.join(" ");
    let started = std::time::Instant::now();
    let found = codes_in(body.as_bytes());
    let took = started.elapsed();
    assert_eq!(found.len(), 4096 / 9, "the words whole in the first 4 KiB");
    assert!(
        found.windows(2).all(|w| w[0] < w[1]),
        "sorted, without repeats"
    );
    assert!(took < Duration::from_millis(100), "{took:?}");
    // Cancelling thousands looks each waiting code up once.
    let mut sorted = words.clone();
    sorted.sort();
    let mut pairings = Pairings::default();
    for _ in 0..16 {
        pairings
            .create(
                "Phone".into(),
                Scope::Manage,
                None,
                std::time::Instant::now(),
            )
            .unwrap();
    }
    let started = std::time::Instant::now();
    pairings.cancel_codes(&sorted, Cancelled::Insecure, std::time::Instant::now());
    assert!(started.elapsed() < Duration::from_millis(50));
}

#[tokio::test]
async fn event_streams_end_with_their_devices() {
    let app = App::with_password("streams");
    let cookie = app.cookie().await;
    let (_, code) = app.new_code(&cookie, phone()).await;
    let (device, token) = paired(app.pair_from(LOCAL, pair(&code)).await).await;
    let traded = cookie_of(&app.send(trade(Some(&token), Some("/"))).await);
    let bearer_of = |t: &str| {
        let mut h = HeaderMap::new();
        h.insert(
            header::AUTHORIZATION,
            format!("Bearer {t}").parse().unwrap(),
        );
        h
    };
    let cookie_header = |c: &str| {
        let mut h = HeaderMap::new();
        h.insert(header::COOKIE, c.parse().unwrap());
        h
    };
    let (by_token, by_cookie) = (bearer_of(&token), cookie_header(&traded));
    // A device's app can listen, through its token or its web view's cookie.
    let res = app.send(bearer("/api/events", &token)).await;
    assert_eq!(res.status(), StatusCode::OK);
    drop(res);
    assert!(still_valid(&app.state, &by_token).await);
    assert!(still_valid(&app.state, &by_cookie).await);
    // Made sync-only, then managing again: its streams follow.
    let path = format!("/api/devices/{device}");
    app.call("PUT", &path, &cookie, Some(json!({ "scope": "sync" })))
        .await;
    assert!(!still_valid(&app.state, &by_token).await);
    assert!(!still_valid(&app.state, &by_cookie).await);
    app.call("PUT", &path, &cookie, Some(json!({ "scope": "manage" })))
        .await;
    assert!(still_valid(&app.state, &by_cookie).await);
    // Paired again in its place: the old token's streams end, the new one's don't.
    let (_, code) = app
        .new_code(
            &cookie,
            json!({ "name": "Pixel 8", "scope": "manage", "replace": device }),
        )
        .await;
    let (_, new) = paired(app.pair_from(LOCAL, pair(&code)).await).await;
    assert!(!still_valid(&app.state, &by_token).await);
    assert!(!still_valid(&app.state, &by_cookie).await);
    let by_new = bearer_of(&new);
    assert!(still_valid(&app.state, &by_new).await);
    // Revoked: they end at the next check, as the browser's own doesn't.
    app.call("POST", &format!("{path}/revoke"), &cookie, None)
        .await;
    assert!(!still_valid(&app.state, &by_new).await);
    assert!(still_valid(&app.state, &cookie_header(&cookie)).await);
}

#[test]
fn code_shaped_words_are_found_in_any_body() {
    use super::super::devices::codes_in;
    assert_eq!(codes_in(br#"{"code": "k7qm-4ztd"}"#), ["K7QM4ZTD"]);
    assert_eq!(codes_in(b"code=K7QM-4ZTD&x=1"), ["K7QM4ZTD"]);
    assert_eq!(codes_in(b"nothing here"), Vec::<String>::new());
    // Words that look like codes don't push the real one out, however many
    // come before it.
    let form = "platform=releases&hostname=desktop1&version=20261107&channel=nightlys\
                &a=20261101&b=20261102&c=20261103&d=20261104&e=20261105&code=K7QM-4ZTD";
    let found = codes_in(form.as_bytes());
    assert!(found.len() > 8, "{found:?}");
    assert!(found.contains(&"K7QM4ZTD".to_owned()), "{found:?}");
    // Only the first 4 KiB is searched for words...
    let long = format!("{}code=K7QM-4ZTD", " ".repeat(4 * 1024));
    assert!(codes_in(long.as_bytes()).is_empty());
    let near = format!("{}code=K7QM-4ZTD", " ".repeat(4 * 1024 - 20));
    assert_eq!(codes_in(near.as_bytes()), ["K7QM4ZTD"]);
    // ...but a JSON code is found wherever it is.
    let padded = format!(
        r#"{{"x": "{}", "code": "K7QM-4ZTD"}}"#,
        " ".repeat(64 * 1024)
    );
    assert_eq!(codes_in(padded.as_bytes()), ["K7QM4ZTD"]);
}

#[tokio::test]
async fn a_panic_while_issuing_a_token_fails_the_code() {
    use std::sync::atomic::Ordering::SeqCst;
    let app = App::with_password("issue-panic");
    let cookie = app.cookie().await;
    let (id, code) = app.new_code(&cookie, phone()).await;
    app.state.auth.probe.issue_panics.store(true, SeqCst);
    let res = app.pair_from(LOCAL, pair(&code)).await;
    assert_eq!(
        code_of(res).await,
        (StatusCode::INTERNAL_SERVER_ERROR, "internal".into())
    );
    // Not left pairing: the dialog says it failed.
    assert_eq!(
        app.pairing(&cookie, &id).await,
        json!({ "state": "failed" })
    );
    app.state.auth.probe.issue_panics.store(false, SeqCst);
    assert_eq!(app.devices(&cookie).await["devices"], json!([]));
}

#[tokio::test]
async fn plain_http_requests_count_against_the_pairing_limits() {
    let app = App::with_password("http-limit");
    let cookie = app.cookie().await;
    let me = "192.168.1.50:1000";
    for _ in 0..5 {
        let (_, code) = app.new_code(&cookie, phone()).await;
        let res = app.pair_from(me, pair(&code)).await;
        assert_eq!(res.status(), StatusCode::FORBIDDEN);
    }
    // The same client through the proxy over HTTPS now waits, right code or not.
    let (_, code) = app.new_code(&cookie, phone()).await;
    let res = app
        .pair_from(LOCAL, proxied(&code, "https", "192.168.1.50"))
        .await;
    assert_eq!(res.status(), StatusCode::TOO_MANY_REQUESTS);
    // Past the limits, a code sent in the clear is still cancelled, however
    // the body is written, and nobody who saw it can use it.
    let (id, code) = app.new_code(&cookie, phone()).await;
    let res = app.pair_from(me, pair(&code)).await;
    assert_eq!(res.status(), StatusCode::FORBIDDEN);
    assert_eq!(app.pairing(&cookie, &id).await["why"], "insecure");
    let (id, code) = app.new_code(&cookie, phone()).await;
    let form = raw_pair(Some("text/plain"), format!("code={}", typed(&code)));
    assert_eq!(
        app.pair_from(me, form).await.status(),
        StatusCode::FORBIDDEN
    );
    assert_eq!(app.pairing(&cookie, &id).await["why"], "insecure");
    let res = app.pair_from(LOCAL, pair(&code)).await;
    assert_eq!(
        code_of(res).await,
        (StatusCode::GONE, "code_expired".into())
    );
    // Another client isn't held up.
    let (_, code) = app.new_code(&cookie, phone()).await;
    paired(app.pair_from(LOCAL, pair(&code)).await).await;
}

#[tokio::test]
async fn a_device_hanging_up_mid_pair_still_ends_its_code() {
    use std::sync::atomic::Ordering::SeqCst;
    let app = App::with_password("hang-up");
    let cookie = app.cookie().await;
    let (id, code) = app.new_code(&cookie, phone()).await;
    // Keep the token's issue running a while, and hang up during it.
    *app.state.auth.probe.issue_delay.lock().unwrap() = Duration::from_millis(600);
    let asked = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let device = {
        let (app, asked) = (app.clone(), asked.clone());
        tokio::spawn(async move {
            asked.store(true, SeqCst);
            app.pair_from(LOCAL, pair(&code)).await
        })
    };
    // Claimed: the dialog sees it pairing.
    for _ in 0..250 {
        if asked.load(SeqCst) && app.pairing(&cookie, &id).await["state"] == "pairing" {
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        app.pairing(&cookie, &id).await,
        json!({ "state": "pairing" })
    );
    device.abort();
    assert!(device.await.unwrap_err().is_cancelled());
    // The issue runs to its end, and the dialog learns of the device.
    for _ in 0..250 {
        let status = app.pairing(&cookie, &id).await;
        if status["state"] == "paired" {
            assert_eq!(status["device"]["name"], "Pixel 8");
            assert_eq!(
                app.devices(&cookie).await["devices"]
                    .as_array()
                    .unwrap()
                    .len(),
                1
            );
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the code stayed claimed after the device hung up");
}

#[tokio::test]
async fn a_sync_only_token_gets_403_on_management_routes() {
    let app = App::with_password("sync-scope");
    let cookie = app.cookie().await;
    let (_, code) = app
        .new_code(&cookie, json!({ "name": "AP80", "scope": "sync" }))
        .await;
    let (device, token) = paired(app.pair_from(LOCAL, pair(&code)).await).await;
    for (method, path) in [
        ("GET", "/api/status"),
        ("GET", "/api/albums"),
        ("GET", "/api/devices"),
        ("POST", "/api/pairings"),
        ("PUT", "/api/library/setup"),
        ("GET", "/api/tracks/1/stream"),
        ("PUT", "/api/pairing/setup"),
    ] {
        let res = app.call(method, path, &token, Some(json!({}))).await;
        assert_eq!(
            code_of(res).await,
            (StatusCode::FORBIDDEN, "sync_only".into()),
            "{method} {path}"
        );
    }
    // It can check its token, though.
    let res = app.send(bearer("/api/session", &token)).await;
    assert_eq!(
        body(res).await,
        json!({ "via": "token", "scope": "sync", "device": device })
    );
}

#[tokio::test]
async fn neither_a_token_nor_its_cookie_can_manage_devices() {
    let app = App::with_password("not-password");
    let cookie = app.cookie().await;
    let (_, code) = app.new_code(&cookie, phone()).await;
    let (device, token) = paired(app.pair_from(LOCAL, pair(&code)).await).await;
    let res = app.send(trade(Some(&token), Some("/"))).await;
    let traded = cookie_of(&res);
    let (pending, _) = app.new_code(&cookie, phone()).await;

    for auth in [token.as_str(), traded.as_str()] {
        let list = app.devices(auth).await;
        assert_eq!(list["can_manage"], false);
        assert_eq!(list["this_device"], device);
        for (method, path, body) in [
            ("POST", "/api/pairings".to_owned(), Some(phone())),
            (
                "PUT",
                format!("/api/devices/{device}"),
                Some(json!({ "name": "Mine now" })),
            ),
            (
                "PUT",
                format!("/api/devices/{device}"),
                Some(json!({ "scope": "sync" })),
            ),
            ("POST", format!("/api/devices/{device}/revoke"), None),
            ("DELETE", format!("/api/devices/{device}"), None),
            ("GET", format!("/api/pairings/{pending}"), None),
            ("DELETE", format!("/api/pairings/{pending}"), None),
            (
                "PUT",
                "/api/pairing/setup".to_owned(),
                Some(json!({ "ca_path": null, "allow_http": true })),
            ),
            (
                "GET",
                "/api/pairing/check-ca?path=/etc/hostname".to_owned(),
                None,
            ),
        ] {
            let res = app.call(method, &path, auth, body).await;
            assert_eq!(
                code_of(res).await,
                (StatusCode::FORBIDDEN, "password_required".into()),
                "{method} {path}"
            );
        }
    }
    // Nothing changed.
    let list = app.devices(&cookie).await;
    let d = &list["devices"][0];
    assert_eq!(
        (d["name"].clone(), d["scope"].clone()),
        (json!("Pixel 8"), json!("manage"))
    );
    assert_eq!(d["revoked_at"], Value::Null);
    assert_eq!(app.pairing(&cookie, &pending).await["state"], "waiting");
    assert_eq!(
        body(app.call("GET", "/api/pairing/setup", &cookie, None).await).await["setup"]["allow_http"],
        false
    );
}

#[tokio::test]
async fn revoking_locks_the_device_out_at_once() {
    let app = App::with_password("revoke");
    let cookie = app.cookie().await;
    let (_, code) = app.new_code(&cookie, phone()).await;
    let (device, token) = paired(app.pair_from(LOCAL, pair(&code)).await).await;
    let res = app.send(trade(Some(&token), Some("/"))).await;
    let traded = cookie_of(&res);
    assert_eq!(
        app.get("/api/status", Some(&traded)).await.status(),
        StatusCode::OK
    );

    let res = app
        .call(
            "POST",
            &format!("/api/devices/{device}/revoke"),
            &cookie,
            None,
        )
        .await;
    assert_eq!(res.status(), StatusCode::OK);
    assert!(body(res).await["revoked_at"].is_i64());
    let res = app.send(bearer("/api/status", &token)).await;
    assert_eq!(
        code_of(res).await,
        (StatusCode::UNAUTHORIZED, "invalid_token".into())
    );
    let res = app.get("/api/status", Some(&traded)).await;
    assert_eq!(
        code_of(res).await,
        (StatusCode::UNAUTHORIZED, "session_expired".into())
    );
    // It's listed as revoked until removed.
    let list = app.devices(&cookie).await;
    assert!(list["devices"][0]["revoked_at"].is_i64());
    let res = app
        .call("DELETE", &format!("/api/devices/{device}"), &cookie, None)
        .await;
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    assert_eq!(app.devices(&cookie).await["devices"], json!([]));
    for (method, path) in [
        ("DELETE", format!("/api/devices/{device}")),
        ("POST", format!("/api/devices/{device}/revoke")),
    ] {
        let res = app.call(method, &path, &cookie, None).await;
        assert_eq!(
            code_of(res).await,
            (StatusCode::NOT_FOUND, "no_device".into())
        );
    }
}

#[tokio::test]
async fn replacing_a_device_keeps_its_id() {
    let app = App::with_password("replace");
    let cookie = app.cookie().await;
    let (_, code) = app.new_code(&cookie, phone()).await;
    let (device, old) = paired(app.pair_from(LOCAL, pair(&code)).await).await;
    let created = app.devices(&cookie).await["devices"][0]["created_at"].clone();

    // Reinstalled: Replace an existing device.
    let (id, code) = app
        .new_code(
            &cookie,
            json!({ "name": "Pixel 8", "scope": "manage", "replace": device }),
        )
        .await;
    let (same, new) = paired(app.pair_from(LOCAL, pair(&code)).await).await;
    assert_eq!(same, device);
    assert_eq!(app.pairing(&cookie, &id).await["device"]["id"], device);
    let res = app.send(bearer("/api/status", &old)).await;
    assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(
        app.send(bearer("/api/status", &new)).await.status(),
        StatusCode::OK
    );
    let list = app.devices(&cookie).await;
    assert_eq!(list["devices"].as_array().unwrap().len(), 1);
    assert_eq!(list["devices"][0]["created_at"], created);

    // A revoked one comes back the same way, with the name and scope chosen.
    app.call(
        "POST",
        &format!("/api/devices/{device}/revoke"),
        &cookie,
        None,
    )
    .await;
    let (_, code) = app
        .new_code(
            &cookie,
            json!({ "name": "Pixel 9", "scope": "sync", "replace": device }),
        )
        .await;
    let (same, _) = paired(app.pair_from(LOCAL, pair(&code)).await).await;
    assert_eq!(same, device);
    let d = &app.devices(&cookie).await["devices"][0];
    assert_eq!(
        (
            d["name"].clone(),
            d["scope"].clone(),
            d["revoked_at"].clone()
        ),
        (json!("Pixel 9"), json!("sync"), Value::Null)
    );

    // There's nothing to replace.
    let res = app
        .call(
            "POST",
            "/api/pairings",
            &cookie,
            Some(json!({ "name": "X", "scope": "manage", "replace": 999 })),
        )
        .await;
    assert_eq!(
        code_of(res).await,
        (StatusCode::NOT_FOUND, "no_device".into())
    );
    // Removing the device cancels a code that would have replaced it, and
    // the dialog says why.
    let (id, code) = app
        .new_code(
            &cookie,
            json!({ "name": "Pixel 8", "scope": "manage", "replace": device }),
        )
        .await;
    app.call("DELETE", &format!("/api/devices/{device}"), &cookie, None)
        .await;
    let status = app.pairing(&cookie, &id).await;
    assert_eq!(status, json!({ "state": "cancelled", "why": "removed" }));
    let res = app.pair_from(LOCAL, pair(&code)).await;
    assert_eq!(
        code_of(res).await,
        (StatusCode::GONE, "code_expired".into())
    );
    assert_eq!(app.devices(&cookie).await["devices"], json!([]));
}

#[tokio::test]
async fn a_removed_devices_id_never_reaches_another() {
    let app = App::with_password("reuse");
    let cookie = app.cookie().await;
    let (_, code) = app.new_code(&cookie, phone()).await;
    let (first, _) = paired(app.pair_from(LOCAL, pair(&code)).await).await;
    let (_, code) = app.new_code(&cookie, phone()).await;
    let (second, _) = paired(app.pair_from(LOCAL, pair(&code)).await).await;
    // The newest goes, and another pairs: a page still showing the removed
    // one must not change the new one through its id.
    app.call("DELETE", &format!("/api/devices/{second}"), &cookie, None)
        .await;
    let (_, code) = app
        .new_code(&cookie, json!({ "name": "Laptop", "scope": "manage" }))
        .await;
    let (third, token) = paired(app.pair_from(LOCAL, pair(&code)).await).await;
    assert!(third > second && second > first);
    for (method, path, body) in [
        (
            "PUT",
            format!("/api/devices/{second}"),
            Some(json!({ "name": "stale" })),
        ),
        ("POST", format!("/api/devices/{second}/revoke"), None),
        ("DELETE", format!("/api/devices/{second}"), None),
    ] {
        let res = app.call(method, &path, &cookie, body).await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND, "{method} {path}");
    }
    assert_eq!(
        app.send(bearer("/api/status", &token)).await.status(),
        StatusCode::OK
    );
}

#[tokio::test]
async fn a_cookie_traded_for_a_sync_token_follows_its_devices_scope() {
    let app = App::with_password("promote");
    let cookie = app.cookie().await;
    let (_, code) = app
        .new_code(&cookie, json!({ "name": "Tablet", "scope": "sync" }))
        .await;
    let (device, token) = paired(app.pair_from(LOCAL, pair(&code)).await).await;
    let res = app.send(trade(Some(&token), Some("/"))).await;
    let traded = cookie_of(&res);
    let res = app.get("/api/albums", Some(&traded)).await;
    assert_eq!(
        code_of(res).await,
        (StatusCode::FORBIDDEN, "sync_only".into())
    );
    // Promoted: the cookie it already has may manage at once, and back.
    let path = format!("/api/devices/{device}");
    for (scope, status) in [("manage", StatusCode::OK), ("sync", StatusCode::FORBIDDEN)] {
        app.call("PUT", &path, &cookie, Some(json!({ "scope": scope })))
            .await;
        let res = app.get("/api/albums", Some(&traded)).await;
        assert_eq!(res.status(), status, "{scope}");
    }
}

#[tokio::test]
async fn a_token_replaced_can_no_longer_be_traded() {
    let app = App::with_password("trade-replace");
    let cookie = app.cookie().await;
    let (_, code) = app.new_code(&cookie, phone()).await;
    let (device, old) = paired(app.pair_from(LOCAL, pair(&code)).await).await;
    let (_, code) = app
        .new_code(
            &cookie,
            json!({ "name": "Pixel 8", "scope": "manage", "replace": device }),
        )
        .await;
    paired(app.pair_from(LOCAL, pair(&code)).await).await;
    let res = app.send(trade(Some(&old), Some("/"))).await;
    assert_eq!(
        code_of(res).await,
        (StatusCode::UNAUTHORIZED, "invalid_token".into())
    );
    // The trade that checked the old token just before the replacement
    // committed is the store's: `create_device_session` is tried with it.
    assert!(
        app.state
            .auth
            .store()
            .create_device_session(&old, now())
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn devices_can_be_renamed_and_rescoped() {
    let app = App::with_password("rename");
    let cookie = app.cookie().await;
    let (_, code) = app.new_code(&cookie, phone()).await;
    let (device, token) = paired(app.pair_from(LOCAL, pair(&code)).await).await;
    let path = format!("/api/devices/{device}");
    let res = app
        .call(
            "PUT",
            &path,
            &cookie,
            Some(json!({ "name": "  Jerry's phone " })),
        )
        .await;
    assert_eq!(body(res).await["name"], "Jerry's phone");
    let res = app
        .call("PUT", &path, &cookie, Some(json!({ "scope": "sync" })))
        .await;
    let b = body(res).await;
    assert_eq!(
        (b["name"].clone(), b["scope"].clone()),
        (json!("Jerry's phone"), json!("sync"))
    );
    // A narrower scope applies at once.
    let res = app.send(bearer("/api/status", &token)).await;
    assert_eq!(
        code_of(res).await,
        (StatusCode::FORBIDDEN, "sync_only".into())
    );
    for name in [
        json!(""),
        json!("   "),
        json!("x".repeat(65)),
        json!("a\nb"),
    ] {
        let res = app
            .call("PUT", &path, &cookie, Some(json!({ "name": name })))
            .await;
        assert_eq!(
            code_of(res).await,
            (StatusCode::BAD_REQUEST, "bad_name".into()),
            "{name}"
        );
        let res = app
            .call(
                "POST",
                "/api/pairings",
                &cookie,
                Some(json!({ "name": name, "scope": "sync" })),
            )
            .await;
        assert_eq!(res.status(), StatusCode::BAD_REQUEST, "{name}");
    }
    let res = app
        .call(
            "PUT",
            "/api/devices/999",
            &cookie,
            Some(json!({ "name": "x" })),
        )
        .await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
}

fn scratch(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("coversyncd-ca-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[tokio::test]
async fn the_ca_setting_refuses_private_keys_and_serves_the_certificate() {
    let app = App::with_password("ca");
    let cookie = app.cookie().await;
    let dir = scratch("setting");
    let (cert, key, both) = (
        dir.join("rootCA.pem"),
        dir.join("rootCA-key.pem"),
        dir.join("both.pem"),
    );
    std::fs::write(&cert, CA).unwrap();
    std::fs::write(&key, KEY).unwrap();
    std::fs::write(&both, format!("{CA}{KEY}")).unwrap();

    // None yet.
    let res = app.get("/api/hello/ca", None).await;
    assert_eq!(code_of(res).await, (StatusCode::NOT_FOUND, "no_ca".into()));
    // Checking nothing is answered as the API answers.
    let res = app.get("/api/pairing/check-ca", Some(&cookie)).await;
    assert_eq!(
        code_of(res).await,
        (StatusCode::BAD_REQUEST, "bad_request".into())
    );

    for path in [&key, &both] {
        let res = app.pairing_setup(&cookie, path.to_str(), false).await;
        let status = res.status();
        let b = body(res).await;
        assert_eq!(
            (status, b["code"].as_str()),
            (StatusCode::UNPROCESSABLE_ENTITY, Some("bad_ca"))
        );
        assert!(b["error"].as_str().unwrap().contains("private key"), "{b}");
        let res = app
            .call(
                "GET",
                &format!("/api/pairing/check-ca?path={}", path.display()),
                &cookie,
                None,
            )
            .await;
        assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);
    }
    for bad in ["rootCA.pem", "/nowhere/rootCA.pem"] {
        let res = app.pairing_setup(&cookie, Some(bad), false).await;
        assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
    }
    let res = app.get("/api/hello/ca", None).await;
    assert_eq!(
        res.status(),
        StatusCode::NOT_FOUND,
        "nothing refused was saved"
    );

    let res = app
        .call(
            "GET",
            &format!("/api/pairing/check-ca?path={}", cert.display()),
            &cookie,
            None,
        )
        .await;
    assert_eq!(body(res).await["sha256"], OPENSSL);
    let res = app.pairing_setup(&cookie, cert.to_str(), false).await;
    assert_eq!(res.status(), StatusCode::OK);
    let b = body(res).await;
    assert_eq!(b["ca"]["sha256"], OPENSSL);
    let hex = OPENSSL.replace(':', "").to_lowercase();
    assert_eq!(b["ca"]["fingerprint"], hex);
    assert_eq!(b["ca_problem"], Value::Null);

    // Served without a login, and its fingerprint goes in the QR code.
    let res = app.get("/api/hello/ca", None).await;
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        res.headers()[header::CONTENT_TYPE],
        "application/x-pem-file"
    );
    let served = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    assert_eq!(served, CA.as_bytes());
    let res = app
        .call("POST", "/api/pairings", &cookie, Some(phone()))
        .await;
    assert_eq!(body(res).await["ca"], hex);

    // A key put in its place later is never served.
    std::fs::write(&cert, format!("{CA}{KEY}")).unwrap();
    let res = app.get("/api/hello/ca", None).await;
    assert_eq!(res.status(), StatusCode::INTERNAL_SERVER_ERROR);
    let text = axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap();
    assert!(!String::from_utf8_lossy(&text).contains("PRIVATE"));
    let b = body(app.call("GET", "/api/pairing/setup", &cookie, None).await).await;
    assert!(b["ca_problem"].as_str().unwrap().contains("private key"));
    let b = body(
        app.call("POST", "/api/pairings", &cookie, Some(phone()))
            .await,
    )
    .await;
    assert_eq!(b["ca"], Value::Null);
    assert!(b["ca_problem"].is_string());

    // The rest of the setup can still be saved with that path unchanged;
    // the answer says what's wrong with it.
    let res = app.pairing_setup(&cookie, cert.to_str(), true).await;
    assert_eq!(res.status(), StatusCode::OK);
    let b = body(res).await;
    assert_eq!(b["setup"]["allow_http"], true);
    assert_eq!(b["setup"]["ca_path"], cert.to_str().unwrap());
    assert!(b["ca_problem"].as_str().unwrap().contains("private key"));
    assert_eq!(
        app.get("/api/hello/ca", None).await.status(),
        StatusCode::INTERNAL_SERVER_ERROR
    );
    // A new path is still checked.
    let res = app.pairing_setup(&cookie, both.to_str(), false).await;
    assert_eq!(res.status(), StatusCode::UNPROCESSABLE_ENTITY);

    // Cleared: back to none.
    let res = app.pairing_setup(&cookie, Some(""), false).await;
    assert_eq!(body(res).await["setup"]["ca_path"], Value::Null);
}

#[tokio::test]
async fn using_a_token_notes_where_from_and_the_app_version() {
    let app = App::with_password("seen");
    let cookie = app.cookie().await;
    let (_, code) = app.new_code(&cookie, phone()).await;
    let (device, token) = paired(app.pair_from(LOCAL, pair(&code)).await).await;
    app.state.auth.store().forget_last_seen(device).unwrap();
    let mut req = bearer("/api/status", &token);
    req.headers_mut()
        .insert("coversync-app-version", "0.2.0".parse().unwrap());
    assert_eq!(
        app.send_from("192.168.1.77:1000", req).await.status(),
        StatusCode::OK
    );
    // Written in the background.
    for _ in 0..250 {
        let d = app.state.auth.store().device_info(device).unwrap().unwrap();
        if d.last_seen_at.is_some() {
            assert_eq!(d.last_ip.as_deref(), Some("192.168.1.77"));
            assert_eq!(d.app_version.as_deref(), Some("0.2.0"));
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the token's use wasn't noted");
}

#[tokio::test]
async fn what_devices_say_about_themselves_is_checked() {
    let app = App::with_password("about");
    let cookie = app.cookie().await;
    let (_, code) = app.new_code(&cookie, phone()).await;
    for body in [
        json!({ "code": code, "platform": "x".repeat(33) }),
        json!({ "code": code, "app_version": "1\n2" }),
        json!({ "code": code, "hostname": "h".repeat(254) }),
        json!({ "code": code, "platform": 123 }),
        json!({ "code": code, "app_version": ["1"] }),
    ] {
        let res = app
            .pair_from(
                LOCAL,
                request("POST", "/api/pair", None, Some(body.clone())),
            )
            .await;
        assert_eq!(
            code_of(res).await,
            (StatusCode::BAD_REQUEST, "bad_request".into()),
            "{body}"
        );
    }
    // A code that isn't text, or none at all.
    for body in [json!({ "code": 12345678 }), json!({}), json!(["K7QM4ZTD"])] {
        let res = app
            .pair_from(
                LOCAL,
                request("POST", "/api/pair", None, Some(body.clone())),
            )
            .await;
        assert_eq!(
            code_of(res).await,
            (StatusCode::BAD_REQUEST, "bad_code".into()),
            "{body}"
        );
    }
    // None of that used the code; a bare one is fine, and nulls are as good
    // as leaving a field out.
    let body = json!({ "code": code, "platform": null, "hostname": null });
    let res = app
        .pair_from(LOCAL, request("POST", "/api/pair", None, Some(body)))
        .await;
    let (device, _) = paired(res).await;
    let d = app.state.auth.store().device_info(device).unwrap().unwrap();
    assert_eq!((d.platform, d.hostname, d.app_version), (None, None, None));
}

#[tokio::test]
async fn an_app_reads_only_its_own_sync_settings() {
    let app = App::with_password("sync-settings");
    let cookie = app.cookie().await;
    let (player, player_token) = app.device(Scope::Sync);
    let (phone, phone_token) = app.device(Scope::Manage);
    let url = |id: i64, what: &str| format!("/api/devices/{id}/sync/{what}");
    let settings = json!({ "art": { "cover_name": "folder.jpg", "max_width": 320 } });
    let res = app
        .call("PUT", &url(player, "settings"), &cookie, Some(settings))
        .await;
    let b = body(res).await;
    assert_eq!(
        (&b["version"], &b["settings"]["art"]["cover_name"]),
        (&json!(1), &json!("folder"))
    );
    let traded = app
        .state
        .auth
        .store()
        .create_device_session(&phone_token, now())
        .unwrap()
        .unwrap();
    let traded = format!("{COOKIE}={traded}");
    for (id, other, auth) in [
        (player, phone, player_token.as_str()),
        (phone, player, phone_token.as_str()),
        (phone, player, traded.as_str()),
    ] {
        for what in ["settings", "paths"] {
            let res = app.call("GET", &url(id, what), auth, None).await;
            assert_eq!(res.status(), StatusCode::OK, "{id} {what}");
            let res = app.call("GET", &url(other, what), auth, None).await;
            assert_eq!(
                code_of(res).await,
                (StatusCode::FORBIDDEN, "other_device".into()),
                "{id} {what}"
            );
        }
        // Nor may an app change its own.
        let res = app
            .call("PUT", &url(id, "settings"), auth, Some(json!({})))
            .await;
        assert_eq!(res.status(), StatusCode::FORBIDDEN);
    }
    let listed = app.devices(&phone_token).await;
    for d in listed["devices"].as_array().unwrap() {
        assert_eq!(d["sync"].is_null(), d["id"] != json!(phone), "{d}");
    }
    // The password login reads any device's.
    let res = app
        .call("GET", &url(player, "settings"), &cookie, None)
        .await;
    assert_eq!(body(res).await["settings"]["art"]["max_width"], json!(320));
    let listed = app.devices(&cookie).await;
    let all = listed["devices"].as_array().unwrap();
    assert!(all.iter().all(|d| d["sync"].is_object()), "{listed}");
}
