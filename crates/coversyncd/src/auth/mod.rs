//! Logging in: the password, browser sessions, app tokens, pairing devices,
//! and the guard in front of the API.
//!
//! The API is the boundary. Every `/api` route needs a session cookie or an
//! app token, except the few [`OPEN`] lists: `/api/hello`, logging in and
//! out, and pairing with a code. The UI's own files stay open (they are the
//! app's source and hold no data); it shows its login view when the API
//! answers 401. Covers and streams are loaded by `<img>` and `<audio>`, which
//! send the cookie, being same-origin.
//!
//! The password is set on the server with `coversyncd set-password`, never
//! from the web. Until it is, the API answers 401 with the code
//! `no_password`.

mod devices;
mod limit;
mod pairing;
pub mod store;

use std::collections::HashSet;
use std::convert::Infallible;
use std::io::{BufRead, IsTerminal};
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use axum::extract::{ConnectInfo, FromRequestParts, Request, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use coversync_core::now;
use serde::{Deserialize, Serialize};
use tokio::sync::Semaphore;

use crate::Shared;
use limit::Limiter;
pub use store::{Access, Scope};
use store::{Store, Via};

/// The session cookie's name.
pub const COOKIE: &str = "coversync_session";
/// How long browsers keep the cookie (400 days, the most Chrome allows). The
/// session itself ends sooner once idle ([`store::SESSION_IDLE`]).
const COOKIE_MAX_AGE: u64 = 400 * 24 * 3600;
/// Longer passwords are refused before hashing.
const MAX_PASSWORD: usize = 1024;
const MIN_PASSWORD: usize = 8;
/// How many password checks may run at once; each takes 19 MiB for argon2.
const HASHING: usize = 2;

/// API versions this server speaks, for clients checking a URL.
const API_VERSIONS: &[&str] = &["1"];

/// Routes open without a login. Everything else under `/api` is guarded.
const OPEN: &[&str] = &["/api/hello", "/api/login", "/api/logout", "/api/pair"];

/// Routes a `sync` token may use besides the sync API: checking how it's signed
/// in. It may also read its own sync settings and paths, and albums' covers
/// (see [`devices::sync_readable`]).
const SYNC_OPEN: &[&str] = &["/api/session"];

pub struct Auth {
    pub(crate) store: Store,
    /// Failed logins.
    logins: Mutex<Limiter>,
    /// Pairing codes waiting for their device.
    pairings: Mutex<pairing::Pairings>,
    /// Failed pairing attempts, limited like logins but counted apart.
    pair_tries: Mutex<Limiter>,
    /// Slots for password checks. A check holds its slot until argon2 is
    /// done, even if its client has given up.
    hashing: Arc<Semaphore>,
    /// Sessions and devices whose last use is being written.
    touching: Mutex<HashSet<Touch>>,
    /// A stopped clock for the rate limits and pairing codes, so tests don't
    /// depend on how fast password checks run.
    #[cfg(test)]
    stopped: Mutex<Option<Instant>>,
}

impl Auth {
    /// The login tables in the local database in `state_dir`, which
    /// [`coversync_core::Library::open_in`] has set up.
    pub fn open(state_dir: &Path) -> anyhow::Result<Self> {
        Ok(Auth {
            store: Store::open(&state_dir.join(coversync_core::db::LOCAL_DB))?,
            logins: Mutex::new(Limiter::new(Instant::now())),
            pairings: Mutex::new(pairing::Pairings::default()),
            pair_tries: Mutex::new(Limiter::new(Instant::now())),
            hashing: Arc::new(Semaphore::new(HASHING)),
            touching: Mutex::new(HashSet::new()),
            #[cfg(test)]
            stopped: Mutex::new(None),
        })
    }

    /// The time the rate limits count by.
    fn instant(&self) -> Instant {
        #[cfg(test)]
        if let Some(at) = *self.stopped.lock().unwrap_or_else(|e| e.into_inner()) {
            return at;
        }
        Instant::now()
    }

    fn pairings(&self) -> MutexGuard<'_, pairing::Pairings> {
        lock(&self.pairings)
    }

    /// Take one of `client`'s tries (`logins` or `pair_tries`), or say how
    /// long until it may try again.
    fn take_try(
        &self,
        tries: &Mutex<Limiter>,
        client: limit::Client,
    ) -> Result<(), std::time::Duration> {
        lock(tries).take(client, self.instant())
    }

    /// Give back a try that succeeded.
    fn give_back(&self, tries: &Mutex<Limiter>, client: limit::Client) {
        lock(tries).refund(client, self.instant());
    }

    /// Count a try that failed against the overall limit.
    fn failed(&self, tries: &Mutex<Limiter>, client: limit::Client) {
        lock(tries).failed(client, self.instant());
    }

    /// Stop the clock that rate limits and pairing codes count by: no bucket
    /// refills, and no code expires, from here on.
    #[cfg(test)]
    pub fn stop_clock(&self) {
        *self.stopped.lock().unwrap() = Some(Instant::now());
    }

    /// Move the stopped clock on.
    #[cfg(test)]
    pub fn advance_clock(&self, by: std::time::Duration) {
        let mut stopped = self.stopped.lock().unwrap();
        *stopped = Some(stopped.expect("the clock is stopped first") + by);
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// Why a request was turned away; the API's `code` for it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Denied {
    /// No password has been set on the server yet.
    NoPassword,
    /// No session cookie or token.
    LoginRequired,
    /// A session cookie that has expired or been ended.
    SessionExpired,
    /// A token that isn't valid, or whose device was removed.
    InvalidToken,
    WrongPassword,
}

impl Denied {
    fn code(self) -> &'static str {
        match self {
            Denied::NoPassword => "no_password",
            Denied::LoginRequired => "login_required",
            Denied::SessionExpired => "session_expired",
            Denied::InvalidToken => "invalid_token",
            Denied::WrongPassword => "wrong_password",
        }
    }

    fn message(self) -> &'static str {
        match self {
            Denied::NoPassword => {
                "No password is set yet. Run `coversyncd set-password` on the server."
            }
            Denied::LoginRequired => "Sign in to continue.",
            Denied::SessionExpired => "Your session has expired. Sign in again.",
            Denied::InvalidToken => "Invalid app token. Pair this device again.",
            Denied::WrongPassword => "Incorrect password.",
        }
    }
}

#[derive(Serialize)]
struct ErrorBody<'a> {
    error: &'a str,
    code: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    retry_after: Option<u64>,
}

/// Refuse an API request that changes something when the browser says a
/// page of another site or origin sent it (`Sec-Fetch-Site`, which a page
/// can't set): a form or script elsewhere, another service on this host's
/// other port say, would otherwise act with the browser's session cookie.
/// The browser's own pages (`same-origin`), what's typed or bookmarked
/// (`none`) and clients that aren't browsers (no header) pass; so does
/// reading. Browsers send the header only to https (or loopback) addresses.
pub async fn refuse_cross_site(req: Request, next: Next) -> Response {
    let checked = req.uri().path().starts_with("/api/");
    let reading = matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS);
    let site = req.headers().get("sec-fetch-site");
    if checked && !reading && site.is_some_and(|site| site != "same-origin" && site != "none") {
        return error(
            StatusCode::FORBIDDEN,
            "cross_site",
            "Cross-site request blocked. Use coversync directly.",
        );
    }
    next.run(req).await
}

fn error(status: StatusCode, code: &str, message: &str) -> Response {
    let body = ErrorBody {
        error: message,
        code,
        retry_after: None,
    };
    let mut res = (status, Json(body)).into_response();
    no_store(&mut res);
    res
}

/// A request turned away: the status, the API's `code` and what to tell
/// the user.
#[derive(Debug)]
pub(crate) struct Refusal(pub StatusCode, pub &'static str, pub String);

pub(crate) type Answer<T = Response> = Result<T, Refusal>;

impl Refusal {
    pub fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Refusal(status, code, message.into())
    }

    /// Something went wrong on the server; the log says what.
    pub fn failed(e: impl std::fmt::Display) -> Self {
        tracing::error!("{e}");
        Refusal::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            "Server error. Check coversyncd logs.",
        )
    }
}

impl IntoResponse for Refusal {
    fn into_response(self) -> Response {
        error(self.0, self.1, &self.2)
    }
}

/// An error no handler answers itself is the server's.
impl<E: std::error::Error> From<E> for Refusal {
    fn from(e: E) -> Self {
        Refusal::failed(e)
    }
}

/// Run blocking work off the async runtime.
pub(crate) async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Answer<T> + Send + 'static,
) -> Answer<T> {
    tokio::task::spawn_blocking(f).await?
}

/// Run `f` on the login store, off the async runtime.
async fn db<T: Send + 'static>(
    state: &Shared,
    f: impl FnOnce(&Store) -> rusqlite::Result<T> + Send + 'static,
) -> Answer<T> {
    let s = state.clone();
    blocking(move || Ok(f(&s.auth.store)?)).await
}

/// Only a password login may change devices, how they pair and what they sync.
pub(crate) fn password_only(access: &Access) -> Answer<()> {
    if access.password_login() {
        return Ok(());
    }
    Err(Refusal::new(
        StatusCode::FORBIDDEN,
        "password_required",
        "Managing devices requires a password login. App tokens can't add, edit, or remove devices.",
    ))
}

fn denied(why: Denied) -> Response {
    let mut res = error(StatusCode::UNAUTHORIZED, why.code(), why.message());
    // The apps take the error for a device that was removed.
    let challenge = match why {
        Denied::InvalidToken => r#"Bearer realm="coversync", error="invalid_token""#,
        _ => r#"Bearer realm="coversync""#,
    };
    res.headers_mut().insert(
        header::WWW_AUTHENTICATE,
        HeaderValue::from_static(challenge),
    );
    res
}

fn too_many(wait: std::time::Duration) -> Response {
    let secs = wait.as_secs() + u64::from(wait.subsec_nanos() > 0);
    let body = ErrorBody {
        error: "Too many failed attempts. Wait a moment and try again.",
        code: "too_many_attempts",
        retry_after: Some(secs),
    };
    let mut res = (StatusCode::TOO_MANY_REQUESTS, Json(body)).into_response();
    res.headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from(secs));
    no_store(&mut res);
    res
}

fn no_store(res: &mut Response) {
    res.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
}

/// Whether `path` needs a login: all of `/api` but the [`OPEN`] routes.
fn guarded(path: &str) -> bool {
    (path == "/api" || path.starts_with("/api/")) && !OPEN.contains(&path)
}

/// What a request offers to prove who it is.
enum Credentials {
    Token(String),
    /// Session ids from every cookie of ours: one for another path may come too.
    Sessions(Vec<String>),
    None,
}

fn credentials(headers: &HeaderMap) -> Credentials {
    if let Some(auth) = headers.get(header::AUTHORIZATION)
        && let Ok(auth) = auth.to_str()
        && let Some((scheme, token)) = auth.split_once(' ')
        && scheme.eq_ignore_ascii_case("bearer")
    {
        return Credentials::Token(token.trim().to_owned());
    }
    let sessions: Vec<String> = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|c| c.trim().split_once('='))
        .filter(|(name, value)| *name == COOKIE && !value.is_empty())
        .map(|(_, value)| value.to_owned())
        .take(4)
        .collect();
    if sessions.is_empty() {
        Credentials::None
    } else {
        Credentials::Sessions(sessions)
    }
}

/// What checking credentials found, and what to write down about it.
struct Checked {
    access: Result<Access, Denied>,
    /// The session (by its hash) or device to note the use of.
    touch: Option<Touch>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Touch {
    Session([u8; 32]),
    Device(i64),
}

fn check(store: &Store, credentials: Credentials, now: i64) -> rusqlite::Result<Checked> {
    let denied = |why| Checked {
        access: Err(why),
        touch: None,
    };
    let unknown = match credentials {
        Credentials::Token(token) => {
            // Not one of ours, or absurdly long: no need to look it up.
            if !token.starts_with(store::TOKEN_PREFIX) || token.len() > 256 {
                return Ok(denied(Denied::InvalidToken));
            }
            return Ok(match store.device(&token, now)? {
                Some(d) => Checked {
                    access: Ok(Access {
                        via: Via::Token,
                        scope: d.scope,
                        device: Some(d.id),
                    }),
                    touch: d.stale.then_some(Touch::Device(d.id)),
                },
                None => denied(Denied::InvalidToken),
            });
        }
        Credentials::Sessions(ids) => {
            for id in ids {
                if let Some(s) = store.session(&id, now)? {
                    return Ok(Checked {
                        access: Ok(s.access),
                        touch: s.stale.then(|| Touch::Session(store::digest(&id))),
                    });
                }
            }
            Denied::SessionExpired
        }
        Credentials::None => Denied::LoginRequired,
    };
    Ok(denied(if store.password_hash()?.is_none() {
        Denied::NoPassword
    } else {
        unknown
    }))
}

/// What a device's use notes about where it came from.
struct Seen {
    ip: Option<String>,
    /// From the app's `Coversync-App-Version` header.
    app_version: Option<String>,
}

impl Seen {
    fn of(client: Option<IpAddr>, headers: &HeaderMap) -> Self {
        Seen {
            ip: client.map(|ip| ip.to_canonical().to_string()),
            app_version: devices::app_version(headers),
        }
    }
}

/// Note a use in the background: a request never waits for the write, which
/// can queue behind a scan's.
fn touch(state: &Shared, touch: Touch, now: i64, seen: Seen) {
    if !lock(&state.auth.touching).insert(touch) {
        return;
    }
    let state = state.clone();
    tokio::task::spawn_blocking(move || {
        let store = &state.auth.store;
        let result = match touch {
            Touch::Session(hash) => store.touch_session(&hash, now),
            Touch::Device(id) => {
                store.touch_device(id, now, seen.ip.as_deref(), seen.app_version.as_deref())
            }
        };
        if let Err(e) = result {
            tracing::debug!("couldn't note a login's use: {e}");
        }
        lock(&state.auth.touching).remove(&touch);
    });
}

/// The guard in front of the whole app: a request for a guarded path goes
/// on only with a valid session cookie or a token with the `manage` scope
/// (a `sync` one, for the few [`SYNC_OPEN`] routes), and carries its
/// [`Access`] as an extension.
pub async fn guard(
    State(state): State<Shared>,
    ClientAddr { client, .. }: ClientAddr,
    mut req: Request,
    next: Next,
) -> Answer {
    if !guarded(req.uri().path()) {
        return Ok(next.run(req).await);
    }
    let found = credentials(req.headers());
    let now = now();
    let checked = db(&state, move |s| check(s, found, now)).await?;
    if let Some(used) = checked.touch {
        touch(&state, used, now, Seen::of(client, req.headers()));
    }
    match checked.access {
        Ok(access)
            if access.scope == Scope::Sync
                && !SYNC_OPEN.contains(&req.uri().path())
                && !req.uri().path().starts_with(crate::sync::DEVICE_ROUTES)
                && !devices::sync_readable(req.method(), req.uri().path()) =>
        {
            Err(Refusal::new(
                StatusCode::FORBIDDEN,
                "sync_only",
                "This device only has sync permissions and can't access this endpoint.",
            ))
        }
        Ok(access) => {
            req.extensions_mut().insert(access);
            let mut res = next.run(req).await;
            keep_private(&mut res);
            Ok(res)
        }
        Err(why) => Ok(denied(why)),
    }
}

/// Whether the credentials a request came with would still get it past the
/// guard. A long request, such as an event stream, ends once they don't: its
/// browser signed out, the password was reset, the device was removed.
pub async fn still_valid(state: &Shared, headers: &HeaderMap) -> bool {
    still(state, headers, |a| a.scope != Scope::Sync).await
}

/// Whether a device's sync event stream may go on: its credentials still
/// name `device`, any scope. Removing the device, or pairing it again with
/// a new token, ends it.
pub async fn still_device(state: &Shared, headers: &HeaderMap, device: i64) -> bool {
    still(state, headers, |a| a.device == Some(device)).await
}

/// Whether the credentials in `headers` are good for access that `suits`.
/// When that can't be told (the database is busy, say), they're taken as
/// good.
async fn still(state: &Shared, headers: &HeaderMap, suits: impl FnOnce(Access) -> bool) -> bool {
    let (found, now) = (credentials(headers), now());
    match db(state, move |s| check(s, found, now)).await {
        Ok(checked) => checked.access.is_ok_and(suits),
        Err(_) => true,
    }
}

/// What a login was served may be kept by the browser only, never by a
/// shared cache, which would hand it to requests without one. A response
/// with no policy of its own is checked every time.
fn keep_private(res: &mut Response) {
    let own = res.headers().get(header::CACHE_CONTROL);
    if own.is_none_or(|v| v == "no-cache") {
        res.headers_mut().insert(
            header::CACHE_CONTROL,
            HeaderValue::from_static("private, no-cache"),
        );
    }
}

/// Where a request came from.
pub struct ClientAddr {
    /// The connecting peer: on this machine, a proxy (or a local client).
    peer: Option<IpAddr>,
    /// The client: the peer's address, or, when that is a proxy on this
    /// machine (Caddy), the one it forwarded. Loopback itself is never
    /// trusted: every request through the proxy comes from it.
    client: Option<IpAddr>,
}

impl<S: Send + Sync> FromRequestParts<S> for ClientAddr {
    type Rejection = Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Infallible> {
        let peer = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|c| c.0.ip());
        Ok(ClientAddr {
            peer,
            client: client_ip(peer, &parts.headers),
        })
    }
}

fn client_ip(peer: Option<IpAddr>, headers: &HeaderMap) -> Option<IpAddr> {
    let peer = peer.map(|ip| ip.to_canonical());
    if !peer.is_some_and(|ip| ip.is_loopback()) {
        return peer;
    }
    let forwarded = last_forwarded(headers, "x-forwarded-for").and_then(|ip| ip.parse().ok());
    forwarded.or(peer)
}

/// The request reached the proxy over HTTPS, so the cookie can be Secure,
/// and pairing may hand out a token (from a proxy on this machine).
fn over_https(headers: &HeaderMap) -> bool {
    last_forwarded(headers, "x-forwarded-proto").is_some_and(|v| v.eq_ignore_ascii_case("https"))
}

/// The nearest proxy's value of an `X-Forwarded-` header: the last one. A
/// proxy that adds its own rather than replacing it leaves the client's
/// before it.
fn last_forwarded<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    let last = headers.get_all(name).iter().next_back()?.to_str().ok()?;
    last.rsplit(',').next().map(str::trim)
}

/// The UI's base path, which the cookie is limited to so that other sites
/// behind the same host never get it. coversyncd doesn't know it behind a
/// proxy that strips its prefix, so the UI sends it. Like the URL it is part
/// of, it is ASCII, with anything else percent-encoded (`/m%C3%BCsik/`).
fn cookie_path(path: &str) -> Option<&str> {
    let ok = path.starts_with('/')
        && path.len() <= 512
        && path
            .bytes()
            .all(|b| b.is_ascii_graphic() && b != b';' && b != b',');
    ok.then_some(path)
}

fn set_cookie(value: &str, path: &str, max_age: u64, secure: bool) -> HeaderValue {
    let secure = if secure { "; Secure" } else { "" };
    let cookie =
        format!("{COOKIE}={value}; Path={path}; Max-Age={max_age}; HttpOnly; SameSite=Lax{secure}");
    // The value is base64url and the path visible ASCII without separators.
    HeaderValue::from_str(&cookie).expect("cookie is a valid header value")
}

fn bad_path() -> Refusal {
    Refusal::new(
        StatusCode::BAD_REQUEST,
        "bad_path",
        "Cookie path must start with / and can't contain ';', ',', spaces, or control characters.",
    )
}

/// A new session, in a 204 response that sets its cookie.
fn signed_in(id: &str, path: &str, headers: &HeaderMap) -> Response {
    let mut res = StatusCode::NO_CONTENT.into_response();
    res.headers_mut().insert(
        header::SET_COOKIE,
        set_cookie(id, path, COOKIE_MAX_AGE, over_https(headers)),
    );
    no_store(&mut res);
    res
}

pub fn router() -> Router<Shared> {
    Router::new()
        .route("/api/hello", get(hello))
        .route("/api/login", post(login))
        .route("/api/logout", post(logout))
        .route("/api/session", get(session))
        .merge(devices::router())
}

#[derive(Serialize)]
struct Hello {
    app: &'static str,
    version: &'static str,
    api: &'static [&'static str],
    /// The sync API's versions (`/api/sync/v1/`).
    sync: &'static [&'static str],
}

/// Open to all: tells a client that this URL is a coversync server, and
/// which API versions it speaks.
async fn hello() -> Json<Hello> {
    Json(Hello {
        app: "coversync",
        version: env!("CARGO_PKG_VERSION"),
        api: API_VERSIONS,
        sync: &["1"],
    })
}

/// How this request is signed in. Guarded, so a 401 says it isn't.
async fn session(Extension(access): Extension<Access>) -> Json<Access> {
    Json(access)
}

#[derive(Deserialize)]
struct LoginRequest {
    password: String,
    /// The UI's base path, for the cookie (see [`cookie_path`]).
    path: String,
}

async fn login(
    State(state): State<Shared>,
    ClientAddr { client: ip, .. }: ClientAddr,
    headers: HeaderMap,
    Json(body): Json<LoginRequest>,
) -> Answer {
    let path = cookie_path(&body.path).ok_or_else(bad_path)?;
    let Some(stored) = db(&state, |s| s.password_hash()).await? else {
        return Ok(denied(Denied::NoPassword));
    };
    let (auth, client) = (&state.auth, limit::Client::new(ip));
    if let Err(wait) = auth.take_try(&auth.logins, client) {
        tracing::info!(client = ?ip, "login refused: too many failed attempts");
        return Ok(too_many(wait));
    }
    let checked = stored.clone();
    let right = body.password.len() <= MAX_PASSWORD && {
        let slot = auth.hashing.clone().acquire_owned().await?;
        let password = body.password;
        tokio::task::spawn_blocking(move || {
            // The slot goes with the check: a client that gives up can't
            // free it while argon2 is still running.
            let _slot = slot;
            store::verify_password(&password, &stored)
        })
        .await
        .unwrap_or(false)
    };
    let now = now();
    // Only while the hash checked is still the stored one: a reset that
    // committed meanwhile makes this password wrong.
    let session = match right {
        true => db(&state, move |s| s.create_password_session(&checked, now)).await?,
        false => None,
    };
    let Some(id) = session else {
        auth.failed(&auth.logins, client);
        tracing::warn!(client = ?ip, "failed login: wrong password");
        return Ok(denied(Denied::WrongPassword));
    };
    auth.give_back(&auth.logins, client);
    tracing::info!(client = ?ip, "signed in");
    Ok(signed_in(&id, path, &headers))
}

#[derive(Deserialize)]
struct PathRequest {
    /// The UI's base path, for the cookie (see [`cookie_path`]).
    path: Option<String>,
}

/// End this browser's session and clear its cookie. Open without a login,
/// so a session that has already ended still clears its cookie.
async fn logout(
    State(state): State<Shared>,
    headers: HeaderMap,
    body: Option<Json<PathRequest>>,
) -> Answer {
    let path = body.and_then(|Json(b)| b.path);
    let path = path
        .as_deref()
        .map(|p| cookie_path(p).ok_or_else(bad_path))
        .transpose()?;
    if let Credentials::Sessions(ids) = credentials(&headers) {
        db(&state, move |s| {
            ids.iter().try_for_each(|id| s.end_session(id))
        })
        .await?;
    }
    let mut res = StatusCode::NO_CONTENT.into_response();
    if let Some(path) = path {
        res.headers_mut().insert(
            header::SET_COOKIE,
            set_cookie("", path, 0, over_https(&headers)),
        );
    }
    no_store(&mut res);
    Ok(res)
}

/// `coversyncd set-password`: set or reset the password, in the local
/// database in `state_dir`. A running service uses it from the next login.
pub fn set_password(state_dir: &Path) -> anyhow::Result<()> {
    // First, so a refused password leaves no new state directory behind.
    let password = read_password()?;
    let hash = store::hash_password(&password)?;
    let db = state_dir.join(coversync_core::db::LOCAL_DB);
    // A new state directory gets its database the way the service makes it.
    if !db.exists() {
        coversync_core::Library::open_in(state_dir)?;
    }
    let store = Store::open(&db)?;
    let replaced = store.set_password_hash(&hash, now())?;
    if replaced {
        println!(
            "Password updated in {}. Existing browser sessions have been signed out.",
            db.display()
        );
    } else {
        println!("Password set in {}.", db.display());
    }
    Ok(())
}

/// On a terminal, prompt twice without echo; otherwise read one line.
fn read_password() -> anyhow::Result<String> {
    let stdin = std::io::stdin();
    if !stdin.is_terminal() {
        return password_line(stdin.lock());
    }
    let first = rpassword::prompt_password("New password: ")?;
    acceptable(&first)?;
    let again = rpassword::prompt_password("Confirm password: ")?;
    anyhow::ensure!(
        first == again,
        "Passwords don't match; password wasn't changed."
    );
    Ok(first)
}

/// The password on the first line of `input`, without its line ending.
fn password_line(mut input: impl BufRead) -> anyhow::Result<String> {
    let mut line = String::new();
    input.read_line(&mut line)?;
    anyhow::ensure!(!line.is_empty(), "No password provided on standard input.");
    let line = line.strip_suffix('\n').unwrap_or(&line);
    let line = line.strip_suffix('\r').unwrap_or(line);
    acceptable(line)?;
    Ok(line.to_owned())
}

fn acceptable(password: &str) -> anyhow::Result<()> {
    anyhow::ensure!(
        password.chars().count() >= MIN_PASSWORD,
        "Password must be at least {MIN_PASSWORD} characters."
    );
    anyhow::ensure!(
        password.len() <= MAX_PASSWORD,
        "Password can't be longer than {MAX_PASSWORD} bytes."
    );
    Ok(())
}

#[cfg(test)]
mod tests;
