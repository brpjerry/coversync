//! Pairing devices, and managing them.
//!
//! A logged-in browser's Add device makes a code (`POST /api/pairings`) and
//! watches it (`GET /api/pairings/{id}`) while the device trades it for its
//! own token at `POST /api/pair`, which is open without a login. Sync setup
//! lists the devices, renames, re-scopes and revokes them, and holds the
//! pairing setup: the CA certificate for apps, served at `/api/hello/ca`,
//! and whether plain http may carry a token.
//!
//! Only a password login may change any of it: an app's token, or a cookie
//! traded for one, can list the devices but not add, change or revoke them,
//! so a lost phone can't add devices or lock out the others.
//!
//! Each device also has sync settings (SYN-03), and the paths its Library
//! files take under them. A password login reads and changes any device's;
//! an app may only read its own, even with a `sync` token.

use std::net::IpAddr;

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Extension, Json, Router};
use coversync_core::sync::{DeviceSettings, DeviceSync};
use serde::{Deserialize, Serialize};

use super::pairing::{self, Cancelled, Refused};
use super::store::{DeviceInfo, NewDevice, PairingSetup, Store};
use super::{Access, ClientAddr, Scope, ca, error, limit, no_store, now};
use crate::Shared;
use crate::events::{self, Notice};

/// Longest device name.
const MAX_NAME: usize = 64;
/// Longest app version a device may report.
const MAX_APP_VERSION: usize = 64;
/// Longest platform name a device may report ("android", "linux", …).
const MAX_PLATFORM: usize = 32;
/// Longest host name a device may report, as DNS allows.
const MAX_HOSTNAME: usize = 253;
/// The longest pairing request read, in bytes. The clients send at most about
/// 1.5 KB, with every field at its longest and no character escaped. A longer
/// one is refused before a code sent over plain HTTP can be cancelled.
const MAX_PAIR_BODY: usize = 4 * 1024;

pub fn router() -> Router<Shared> {
    Router::new()
        .route("/api/devices", get(list))
        .route("/api/devices/{id}", put(update).delete(remove))
        .route("/api/devices/{id}/revoke", post(revoke))
        .route(
            "/api/devices/{id}/sync/settings",
            get(sync_settings).put(save_sync_settings),
        )
        .route("/api/devices/{id}/sync/paths", get(sync_paths))
        .route("/api/pairings", post(create))
        .route("/api/pairings/{id}", get(status).delete(close))
        .route("/api/pairing/setup", get(setup).put(save_setup))
        .route("/api/pairing/check-ca", get(check_ca))
        // Open to all, so no more is read than a real request could need.
        .route(
            "/api/pair",
            post(pair).layer(DefaultBodyLimit::max(MAX_PAIR_BODY)),
        )
        .route("/api/hello/ca", get(serve_ca))
}

/// A request turned away: the status, the API's `code` and what to tell
/// the user.
struct Refusal(StatusCode, &'static str, String);

impl IntoResponse for Refusal {
    fn into_response(self) -> Response {
        error(self.0, self.1, &self.2)
    }
}

impl Refusal {
    fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Refusal(status, code, message.into())
    }

    fn bad(code: &'static str, message: impl Into<String>) -> Self {
        Refusal::new(StatusCode::BAD_REQUEST, code, message)
    }

    /// Something went wrong on the server; the log says what.
    fn failed(e: impl std::fmt::Display) -> Self {
        tracing::error!("devices: {e}");
        Refusal::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            "Server error. Check coversyncd logs.",
        )
    }

    fn no_device() -> Self {
        Refusal::new(
            StatusCode::NOT_FOUND,
            "no_device",
            "Device not found; it may have been removed.",
        )
    }

    fn bad_ca(why: String) -> Self {
        Refusal::new(StatusCode::UNPROCESSABLE_ENTITY, "bad_ca", why)
    }
}

type Answer = Result<Response, Refusal>;

/// Run `f` on the login store, off the async runtime.
async fn db<T: Send + 'static>(
    state: &Shared,
    f: impl FnOnce(&Store) -> rusqlite::Result<T> + Send + 'static,
) -> Result<T, Refusal> {
    let s = state.clone();
    match tokio::task::spawn_blocking(move || f(&s.auth.store)).await {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(e)) => Err(Refusal::failed(e)),
        Err(e) => Err(Refusal::failed(e)),
    }
}

/// Run `f` off the async runtime: file reads.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T, Refusal> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(Refusal::failed)
}

/// A response that holds a secret (a code or a token): never kept anywhere.
fn secret(body: impl Serialize) -> Response {
    let mut res = Json(body).into_response();
    no_store(&mut res);
    res
}

/// Only a password login may change devices or how they pair.
fn password_only(access: &Access) -> Result<(), Refusal> {
    if access.password_login() {
        return Ok(());
    }
    Err(Refusal::new(
        StatusCode::FORBIDDEN,
        "password_required",
        "Managing devices requires a password login. App tokens can't add, edit, or revoke devices.",
    ))
}

/// A device's name, as the browser typed it.
fn device_name(name: &str) -> Result<String, Refusal> {
    let name = name.trim();
    let wrong = if name.is_empty() {
        "Enter a device name."
    } else if name.chars().count() > MAX_NAME {
        "Device name can be at most 64 characters."
    } else if name.chars().any(char::is_control) {
        "Device name can't contain control characters."
    } else {
        return Ok(name.to_owned());
    };
    Err(Refusal::bad("bad_name", wrong))
}

/// Something a device says about itself: trimmed, short and printable, or
/// left out when empty.
fn about(value: Option<&str>, max: usize, what: &str) -> Result<Option<String>, Refusal> {
    let Some(value) = value.map(str::trim).filter(|v| !v.is_empty()) else {
        return Ok(None);
    };
    if value.chars().count() > max || value.chars().any(char::is_control) {
        return Err(Refusal::bad(
            "bad_request",
            format!("The {what} must be at most {max} printable characters."),
        ));
    }
    Ok(Some(value.to_owned()))
}

/// The app version a request names in `Coversync-App-Version`, if any.
/// Checked as `/api/pair` checks the field, but one that fails is ignored:
/// it's no reason to refuse the request.
pub(super) fn app_version(headers: &HeaderMap) -> Option<String> {
    let v = headers.get("coversync-app-version")?.to_str().ok()?;
    about(Some(v), MAX_APP_VERSION, "app version")
        .ok()
        .flatten()
}

/// A device as Sync setup lists it.
#[derive(Serialize)]
struct Listed {
    #[serde(flatten)]
    info: DeviceInfo,
    /// Its sync settings, if this request may read them (see [`may_read`]).
    sync: Option<DeviceSync>,
}

#[derive(Serialize)]
struct Devices {
    devices: Vec<Listed>,
    /// The device this request comes from, for an app's token.
    this_device: Option<i64>,
    /// This request may change devices: it comes from a password login.
    can_manage: bool,
}

async fn list(State(state): State<Shared>, Extension(access): Extension<Access>) -> Answer {
    let (devices, mut syncs) = db(&state, |s| Ok((s.devices()?, s.device_syncs()?))).await?;
    let devices = devices
        .into_iter()
        .map(|info| Listed {
            // One added since has no settings saved yet.
            sync: may_read(&access, info.id).then(|| syncs.remove(&info.id).unwrap_or_default()),
            info,
        })
        .collect();
    Ok(Json(Devices {
        devices,
        this_device: access.device,
        can_manage: access.password_login(),
    })
    .into_response())
}

/// Whether this request may read device `id`'s sync settings and paths: a
/// password login may read any device's, and an app (its token, or a
/// session traded for it) only its own.
fn may_read(access: &Access, id: i64) -> bool {
    access.password_login() || access.device == Some(id)
}

fn own_device_only(access: &Access, id: i64) -> Result<(), Refusal> {
    if may_read(access, id) {
        return Ok(());
    }
    Err(Refusal::new(
        StatusCode::FORBIDDEN,
        "other_device",
        "An app can only read its own sync settings and paths.",
    ))
}

/// Routes a `sync` token may use besides [`super::SYNC_OPEN`] and the sync
/// API: reading a device's sync settings, paths and state, which their
/// handlers allow for its own device only, and an album's cover, by the id
/// the sync API's catalog has it under.
pub(super) fn sync_readable(method: &Method, path: &str) -> bool {
    if let Some(cover) = path.strip_prefix("/api/albums/") {
        return method == Method::GET && cover.split_once('/').is_some_and(|(_, w)| w == "cover");
    }
    let Some((id, what)) = path
        .strip_prefix("/api/devices/")
        .and_then(|rest| rest.split_once('/'))
    else {
        return false;
    };
    method == Method::GET
        && id.parse::<i64>().is_ok()
        && matches!(what, "sync/settings" | "sync/paths" | "sync/state")
}

/// A device's sync settings and their version.
async fn sync_settings(
    State(state): State<Shared>,
    Extension(access): Extension<Access>,
    Path(id): Path<i64>,
) -> Answer {
    own_device_only(&access, id)?;
    let sync = db(&state, move |s| s.device_sync(id))
        .await?
        .ok_or_else(Refusal::no_device)?;
    Ok(Json(sync).into_response())
}

/// Change a device's sync settings. Saving them unchanged keeps their
/// version, and with it the paths worked out for them.
async fn save_sync_settings(
    State(state): State<Shared>,
    Extension(access): Extension<Access>,
    Path(id): Path<i64>,
    Json(settings): Json<DeviceSettings>,
) -> Answer {
    password_only(&access)?;
    let s = state.clone();
    let custom = blocking(move || s.lib.library_setup().map(|l| l.rules.custom_tags))
        .await?
        .map_err(Refusal::failed)?;
    let settings = settings.normalize_with_custom(&custom).map_err(|e| {
        Refusal::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "bad_settings",
            e.to_string(),
        )
    })?;
    let s = state.clone();
    let sync = blocking(move || {
        let saved = s.auth.store.set_device_sync(id, &settings)?;
        if saved.is_some() {
            // Other browsers showing Sync setup read it again, and the
            // device, if it's listening, hears its target may have changed.
            s.events.publish(Notice::SetupSaved {
                setup: events::Setup::Sync,
            });
            s.sync.changed();
        }
        Ok::<_, rusqlite::Error>(saved)
    })
    .await?
    .map_err(Refusal::failed)?
    .ok_or_else(Refusal::no_device)?;
    tracing::info!(
        device = id,
        version = sync.version,
        "saved a device's sync settings"
    );
    Ok(Json(sync).into_response())
}

/// Where every Library file goes on a device: worked out once per version
/// of its settings and of the Library (see `coversync_core::sync`).
async fn sync_paths(
    State(state): State<Shared>,
    Extension(access): Extension<Access>,
    Path(id): Path<i64>,
) -> Answer {
    own_device_only(&access, id)?;
    let s = state.clone();
    let body = blocking(move || -> Result<Vec<u8>, Refusal> {
        let sync = s
            .auth
            .store
            .device_sync(id)
            .map_err(Refusal::failed)?
            .ok_or_else(Refusal::no_device)?;
        let paths = s
            .device_paths
            .paths(&s.lib, id, &sync)
            .map_err(Refusal::failed)?;
        let body = match paths {
            Some(paths) => serde_json::to_vec(&*paths),
            // No Library folder: nothing to sync.
            None => serde_json::to_vec(&serde_json::json!({
                "library": null,
                "settings_version": sync.version,
                "incomplete": 0,
                "renamed": 0,
                "files": [],
            })),
        };
        body.map_err(Refusal::failed)
    })
    .await??;
    Ok(([(header::CONTENT_TYPE, "application/json")], body).into_response())
}

#[derive(Deserialize)]
struct DeviceChange {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    scope: Option<Scope>,
}

/// Rename or re-scope a device.
async fn update(
    State(state): State<Shared>,
    Extension(access): Extension<Access>,
    Path(id): Path<i64>,
    Json(change): Json<DeviceChange>,
) -> Answer {
    password_only(&access)?;
    let name = change.name.as_deref().map(device_name).transpose()?;
    let scope = change.scope;
    let device = db(&state, move |s| {
        match s.update_device(id, name.as_deref(), scope)? {
            true => s.device_info(id),
            false => Ok(None),
        }
    })
    .await?
    .ok_or_else(Refusal::no_device)?;
    tracing::info!(
        device = id,
        scope = device.scope.as_str(),
        "changed a device"
    );
    Ok(Json(device).into_response())
}

/// Revoke a device: its token gets 401 from its next request.
async fn revoke(
    State(state): State<Shared>,
    Extension(access): Extension<Access>,
    Path(id): Path<i64>,
) -> Answer {
    password_only(&access)?;
    let at = now();
    let device = db(&state, move |s| match s.revoke_device(id, at)? {
        true => s.device_info(id),
        false => Ok(None),
    })
    .await?
    .ok_or_else(Refusal::no_device)?;
    tracing::info!(device = id, "revoked a device");
    Ok(Json(device).into_response())
}

/// Forget a device, revoking it if it wasn't.
async fn remove(
    State(state): State<Shared>,
    Extension(access): Extension<Access>,
    Path(id): Path<i64>,
) -> Answer {
    password_only(&access)?;
    if !db(&state, move |s| s.remove_device(id)).await? {
        return Err(Refusal::no_device());
    }
    // A code that would have brought it back goes too, as do its paths.
    state.auth.pairings().forget_device(id);
    state.device_paths.forget(id);
    state.sync.forget(id);
    tracing::info!(device = id, "removed a device");
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[derive(Deserialize)]
struct NewPairing {
    name: String,
    scope: Scope,
    /// The device to replace (Replace an existing device).
    #[serde(default)]
    replace: Option<i64>,
}

#[derive(Serialize)]
struct Created {
    id: String,
    /// 8 characters, shown as two groups of four.
    code: String,
    expires_in: u64,
    /// The CA certificate's SHA-256 in hex, for the QR code's `ca=`; null
    /// without one.
    ca: Option<String>,
    /// Why the CA setting can't be used, if it can't.
    ca_problem: Option<String>,
    /// Pairing over plain http is allowed.
    allow_http: bool,
}

/// What the CA setting gives, or what's wrong with it: read afresh each
/// time, as the file can change under it.
async fn ca_state(
    setup: &PairingSetup,
) -> Result<Option<Result<ca::Certificate, String>>, Refusal> {
    let Some(path) = setup.ca_path.clone() else {
        return Ok(None);
    };
    blocking(move || Some(ca::load(std::path::Path::new(&path)))).await
}

/// Add device: a code for a device to pair with.
async fn create(
    State(state): State<Shared>,
    Extension(access): Extension<Access>,
    Json(req): Json<NewPairing>,
) -> Answer {
    password_only(&access)?;
    let name = device_name(&req.name)?;
    let replace = req.replace;
    let (there, setup) = db(&state, move |s| {
        let there = match replace {
            Some(id) => s.device_info(id)?.is_some(),
            None => true,
        };
        Ok((there, s.pairing_setup()?))
    })
    .await?;
    if !there {
        return Err(Refusal::no_device());
    }
    // Before the code is made: one made for an answer that then fails
    // would wait with nobody to show it.
    let ca = ca_state(&setup).await?;
    let at = state.auth.instant();
    let made = state.auth.pairings().create(name, req.scope, replace, at);
    let Some((id, code)) = made.map_err(Refusal::failed)? else {
        return Err(Refusal::new(
            StatusCode::TOO_MANY_REQUESTS,
            "too_many_codes",
            "Too many active pairing codes. Close other Add device dialogs first.",
        ));
    };
    tracing::info!(scope = req.scope.as_str(), replace, "made a pairing code");
    Ok(secret(Created {
        id,
        code,
        expires_in: pairing::LIFETIME.as_secs(),
        ca: ca
            .as_ref()
            .and_then(|c| c.as_ref().ok())
            .map(|c| c.fingerprint()),
        ca_problem: ca.and_then(Result::err),
        allow_http: setup.allow_http,
    }))
}

/// A pairing code's state, as the Add device dialog shows it.
#[derive(Serialize)]
#[serde(tag = "state", rename_all = "snake_case")]
enum PairingStatus {
    Waiting {
        expires_in: u64,
    },
    /// A device redeemed it, and its token is being issued.
    Pairing,
    /// The device that redeemed it; null if it has since been removed.
    Paired {
        device: Option<DeviceInfo>,
    },
    Expired,
    Cancelled {
        why: Cancelled,
    },
    /// The token couldn't be issued.
    Failed,
}

async fn status(
    State(state): State<Shared>,
    Extension(access): Extension<Access>,
    Path(id): Path<String>,
) -> Answer {
    password_only(&access)?;
    let at = state.auth.instant();
    let found = state.auth.pairings().status(&id, at);
    let status = match found {
        None => {
            return Err(Refusal::new(
                StatusCode::NOT_FOUND,
                "no_pairing",
                "Pairing code has expired. Generate a new one.",
            ));
        }
        Some(pairing::Status::Waiting { expires_in }) => PairingStatus::Waiting { expires_in },
        Some(pairing::Status::Pairing) => PairingStatus::Pairing,
        Some(pairing::Status::Paired { device }) => PairingStatus::Paired {
            device: db(&state, move |s| s.device_info(device)).await?,
        },
        Some(pairing::Status::Expired) => PairingStatus::Expired,
        Some(pairing::Status::Cancelled { why }) => PairingStatus::Cancelled { why },
        Some(pairing::Status::Failed) => PairingStatus::Failed,
    };
    Ok(Json(status).into_response())
}

/// The dialog closed: its code stops working, if it hadn't been used.
async fn close(
    State(state): State<Shared>,
    Extension(access): Extension<Access>,
    Path(id): Path<String>,
) -> Answer {
    password_only(&access)?;
    state.auth.pairings().close(&id);
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[derive(Serialize)]
struct CaInfo {
    /// SHA-256, lowercase hex, as in the QR code.
    fingerprint: String,
    /// The same as `openssl x509 -noout -fingerprint -sha256` prints it.
    sha256: String,
}

impl From<&ca::Certificate> for CaInfo {
    fn from(cert: &ca::Certificate) -> Self {
        CaInfo {
            fingerprint: cert.fingerprint(),
            sha256: cert.fingerprint_colons(),
        }
    }
}

#[derive(Serialize)]
struct SetupResponse {
    setup: PairingSetup,
    /// The CA certificate the setting names, when it can be used.
    ca: Option<CaInfo>,
    /// Why it can't, when it can't.
    ca_problem: Option<String>,
}

async fn setup_response(setup: PairingSetup) -> Answer {
    let ca = ca_state(&setup).await?;
    Ok(Json(SetupResponse {
        setup,
        ca: ca.as_ref().and_then(|c| c.as_ref().ok()).map(CaInfo::from),
        ca_problem: ca.and_then(Result::err),
    })
    .into_response())
}

async fn setup(State(state): State<Shared>) -> Answer {
    let setup = db(&state, |s| s.pairing_setup()).await?;
    setup_response(setup).await
}

/// Save the pairing setup. A CA certificate is checked first: one that
/// can't be read, or a file that holds a private key, is refused.
async fn save_setup(
    State(state): State<Shared>,
    Extension(access): Extension<Access>,
    Json(setup): Json<PairingSetup>,
) -> Answer {
    password_only(&access)?;
    let path = ca::setting(setup.ca_path.as_deref())
        .map_err(Refusal::bad_ca)?
        .map(|p| p.to_string_lossy().into_owned());
    // Only a new path is checked here. The saved one is checked wherever
    // it's used, and the answer's `ca_problem` says if it has gone bad, so
    // a broken file doesn't stop the rest of the setup from being saved.
    let saved = db(&state, |s| s.pairing_setup()).await?.ca_path;
    if let Some(new) = path.clone().filter(|p| saved.as_ref() != Some(p)) {
        blocking(move || ca::load(std::path::Path::new(&new)))
            .await?
            .map_err(Refusal::bad_ca)?;
    }
    let setup = PairingSetup {
        ca_path: path,
        allow_http: setup.allow_http,
    };
    let (saved, s) = (setup.clone(), state.clone());
    // Announced as Sync setup's save, which shows these: other browsers
    // read it again.
    blocking(move || {
        s.auth.store.set_pairing_setup(&saved)?;
        s.events.publish(Notice::SetupSaved {
            setup: events::Setup::Sync,
        });
        Ok::<_, rusqlite::Error>(())
    })
    .await?
    .map_err(Refusal::failed)?;
    tracing::info!(ca = ?setup.ca_path, allow_http = setup.allow_http, "saved the pairing setup");
    setup_response(setup).await
}

#[derive(Deserialize)]
struct CheckQuery {
    #[serde(default)]
    path: Option<String>,
}

/// Sync setup checks the CA certificate path as it's typed.
async fn check_ca(Extension(access): Extension<Access>, Query(q): Query<CheckQuery>) -> Answer {
    password_only(&access)?;
    let typed = q
        .path
        .ok_or_else(|| Refusal::bad("bad_request", "Missing required 'path' query parameter."))?;
    let Some(path) = ca::setting(Some(&typed)).map_err(Refusal::bad_ca)? else {
        return Ok(Json(None::<CaInfo>).into_response());
    };
    let cert = blocking(move || ca::load(&path))
        .await?
        .map_err(Refusal::bad_ca)?;
    Ok(Json(Some(CaInfo::from(&cert))).into_response())
}

/// Open to all: the CA certificate for apps, alone, in PEM. The app checks
/// it against the fingerprint in the QR code before trusting it.
async fn serve_ca(State(state): State<Shared>) -> Answer {
    let setup = db(&state, |s| s.pairing_setup()).await?;
    match ca_state(&setup).await? {
        None => Err(Refusal::new(
            StatusCode::NOT_FOUND,
            "no_ca",
            "No custom CA certificate is configured; this server uses a publicly trusted certificate.",
        )),
        Some(Ok(cert)) => Ok((
            [
                (
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("application/x-pem-file"),
                ),
                (header::CACHE_CONTROL, HeaderValue::from_static("no-cache")),
            ],
            cert.pem(),
        )
            .into_response()),
        Some(Err(why)) => {
            tracing::error!(path = ?setup.ca_path, "the CA certificate for apps can't be served: {why}");
            Err(Refusal::new(
                StatusCode::INTERNAL_SERVER_ERROR,
                "ca_unusable",
                "The configured CA certificate can't be used. Check Sync setup for details.",
            ))
        }
    }
}

/// Whether a token handed over in answer to this request stays off the
/// network unencrypted. Only two kinds of request qualify, both from a peer
/// on this machine (coversyncd itself speaks plain http):
///
/// - one the proxy here received over HTTPS (`X-Forwarded-Proto: https`);
/// - one that came straight from this machine, with no sign of a proxy.
///
/// A request a proxy forwarded over plain http is refused, whatever client
/// it names: it came over a network.
fn private_transport(peer: Option<IpAddr>, headers: &HeaderMap) -> bool {
    if !peer.is_some_and(|ip| ip.to_canonical().is_loopback()) {
        return false;
    }
    if super::over_https(headers) {
        return true;
    }
    ![
        "x-forwarded-for",
        "x-forwarded-proto",
        "x-forwarded-host",
        "forwarded",
        "via",
    ]
    .iter()
    .any(|h| headers.contains_key(*h))
}

/// What a device says about itself at `/api/pair`, besides its code. It's
/// read only after the transport check, so that a code sent in the clear is
/// cancelled however wrong the rest of the request is.
#[derive(Deserialize)]
struct AboutDevice {
    /// What the device runs on, such as "android" or "linux".
    #[serde(default)]
    platform: Option<String>,
    #[serde(default)]
    app_version: Option<String>,
    #[serde(default)]
    hostname: Option<String>,
}

#[derive(Serialize)]
struct Server {
    /// The server's host name.
    name: String,
    version: &'static str,
}

#[derive(Serialize)]
struct Paired {
    device_id: i64,
    token: String,
    name: String,
    scope: Scope,
    server: Server,
    /// The Library's id; null while there's no Library folder.
    library_id: Option<String>,
}

impl From<Refused> for Refusal {
    fn from(why: Refused) -> Self {
        match why {
            Refused::Wrong => Refusal::bad(
                "wrong_code",
                "Incorrect pairing code. Check the code or generate a new one in Add device.",
            ),
            Refused::Expired => Refusal::new(
                StatusCode::GONE,
                "code_expired",
                "Pairing code has expired or was canceled. Generate a new one in Add device.",
            ),
            Refused::Used => Refusal::new(
                StatusCode::GONE,
                "code_used",
                "Pairing code has already been used. Generate a new one in Add device.",
            ),
        }
    }
}

/// How much of a body refused for plain http is searched for code-shaped
/// words. A real request is far shorter, and its JSON `code` is found
/// wherever it is.
const SEARCHED: usize = 4 * 1024;

/// The JSON `code` of a body, if it parses and has one.
fn json_code(body: &[u8]) -> Option<String> {
    serde_json::from_slice::<serde_json::Value>(body)
        .ok()?
        .get("code")?
        .as_str()
        .and_then(pairing::normalize)
}

/// Codes a refused request may have carried, found however its body is
/// written: the JSON `code` if it parses, and every code-shaped word (8
/// letters and digits, perhaps with a hyphen) in its first [`SEARCHED`]
/// bytes. Ordinary words can be code-shaped too ("platform", "hostname"),
/// so none is left out: that could leave out the real code. That's a few
/// hundred guesses at most per request, against 40-bit codes; such
/// requests also count against the pairing limits like failed ones.
///
/// Sorted, without repeats, for [`pairing::Pairings::cancel_codes`]: found
/// all at once and sorted once.
pub(super) fn codes_in(body: &[u8]) -> Vec<String> {
    let mut codes: Vec<String> = json_code(body).into_iter().collect();
    let text = String::from_utf8_lossy(&body[..body.len().min(SEARCHED)]);
    codes.extend(
        text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
            .filter_map(pairing::normalize),
    );
    codes.sort_unstable();
    codes.dedup();
    codes
}

/// Whether the request says its body is JSON, as axum's `Json` would check.
fn json_type(headers: &HeaderMap) -> bool {
    let Some(kind) = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
    else {
        return false;
    };
    let kind = kind.trim().to_ascii_lowercase();
    kind == "application/json" || (kind.starts_with("application/") && kind.ends_with("+json"))
}

/// Marks a claimed code failed unless what became of it was noted first: a
/// panic while its token is issued doesn't leave it claimed.
struct Unsettled<'a> {
    state: &'a Shared,
    id: &'a str,
    settled: bool,
}

impl Drop for Unsettled<'_> {
    fn drop(&mut self) {
        if !self.settled {
            self.state.auth.pairings().failed(self.id);
        }
    }
}

/// Open to all: a device trades a pairing code for its own token. It creates
/// nothing without a waiting code, and is rate-limited like logins; after
/// [`pairing::FAILURES`] failures every waiting code is cancelled.
async fn pair(
    State(state): State<Shared>,
    ClientAddr { peer, client }: ClientAddr,
    headers: HeaderMap,
    body: Bytes,
) -> Answer {
    // The body is taken as it came, and the transport checked first: a code
    // sent in the clear is cancelled however the rest of the request is
    // written, its type and JSON included.
    let allow_http = db(&state, |s| s.pairing_setup()).await?.allow_http;
    let at = state.auth.instant();
    let limited = limit::Client::new(client);
    if !allow_http && !private_transport(peer, &headers) {
        // Whoever saw the code on the way mustn't get to use it over HTTPS,
        // however many attempts its client has made: the codes are looked
        // for even past the limits, in the first 4 KiB of the body (and its
        // JSON code), which holds a few hundred guesses at most. Each such
        // request counts as a failed attempt too. Found before the lock is
        // taken, which is held only to cancel.
        if state.auth.pair_try(limited).is_ok() {
            state.auth.pair_failed(limited);
        }
        let codes = codes_in(&body);
        state
            .auth
            .pairings()
            .cancel_codes(&codes, Cancelled::Insecure, at);
        tracing::warn!(client = ?client, "pairing refused: plain http");
        return Err(Refusal::new(
            StatusCode::FORBIDDEN,
            "https_required",
            "Pairing over plain HTTP isn't allowed because the token would be sent unencrypted, \
             so this code has been canceled. Use the server's HTTPS address, or enable plain HTTP \
             in Sync setup if the network is already encrypted.",
        ));
    }
    // Now strictly: `{"code", "platform"?, "app_version"?, "hostname"?}`.
    if !json_type(&headers) {
        return Err(Refusal::new(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "bad_request",
            "Request must be JSON with Content-Type: application/json.",
        ));
    }
    let body: serde_json::Value = serde_json::from_slice(&body)
        .map_err(|e| Refusal::bad("bad_request", format!("Invalid JSON request: {e}.")))?;
    let code = body
        .get("code")
        .and_then(serde_json::Value::as_str)
        .and_then(pairing::normalize)
        .ok_or_else(|| {
            Refusal::bad(
                "bad_code",
                "Invalid pairing code format. Expected 8 letters and digits (for example, K7QM-4ZTD).",
            )
        })?;
    let req: AboutDevice = serde_json::from_value(body).map_err(|e| {
        Refusal::bad(
            "bad_request",
            format!("Platform, app version, and hostname must be strings: {e}."),
        )
    })?;
    let platform = about(req.platform.as_deref(), MAX_PLATFORM, "platform")?;
    let hostname = about(req.hostname.as_deref(), MAX_HOSTNAME, "host name")?;
    let app_version = about(req.app_version.as_deref(), MAX_APP_VERSION, "app version")?;
    if let Err(wait) = state.auth.pair_try(limited) {
        tracing::info!(client = ?client, "pairing refused: too many failed attempts");
        return Ok(super::too_many(wait));
    }
    let redeemed = state.auth.pairings().redeem(&code, at);
    let claim = redeemed.inspect_err(|why| {
        state.auth.pair_failed(limited);
        tracing::warn!(client = ?client, "failed pairing: {why:?}");
    })?;
    let ip = client.map(|ip| ip.to_canonical().to_string());
    let name = claim.name.clone();
    let (scope, replace) = (claim.scope, claim.replace);
    let (s, id) = (state.clone(), claim.id.clone());
    // The token is issued, and the code's state noted, in one task that runs
    // to its end even if the device hangs up meanwhile: a claimed code always
    // ends, as paired or failed, and the dialog shows what became of it.
    let issued = blocking(move || {
        let mut unsettled = Unsettled {
            state: &s,
            id: &id,
            settled: false,
        };
        #[cfg(test)]
        {
            std::thread::sleep(*s.auth.probe.issue_delay.lock().unwrap());
            if s.auth
                .probe
                .issue_panics
                .load(std::sync::atomic::Ordering::SeqCst)
            {
                panic!("a test's panic while a token is issued");
            }
        }
        let new = NewDevice {
            name: &name,
            scope,
            replace,
            platform: platform.as_deref(),
            hostname: hostname.as_deref(),
            app_version: app_version.as_deref(),
            ip: ip.as_deref(),
        };
        let issued = s.auth.store.pair_device(&new, now());
        let mut pairings = s.auth.pairings();
        match &issued {
            Ok(Some((device, _))) => pairings.paired(&id, *device),
            // The device to replace was removed while this one paired: it
            // doesn't come back.
            Ok(None) => pairings.replaced_gone(&id),
            Err(_) => pairings.failed(&id),
        }
        unsettled.settled = true;
        issued
    })
    .await?
    .map_err(Refusal::failed)?;
    let Some((device, token)) = issued else {
        state.auth.pair_give_back(limited);
        tracing::warn!(client = ?client, replace, "pairing refused: the device to replace was removed");
        return Err(Refusal::new(
            StatusCode::NOT_FOUND,
            "no_device",
            "The device this code would replace was removed. Make a new code in Add device.",
        ));
    };
    state.auth.pair_give_back(limited);
    let s = state.clone();
    let library_id = blocking(move || s.lib.index_versions())
        .await
        .ok()
        .and_then(Result::ok)
        .and_then(|v| v.library)
        .map(|l| l.id);
    tracing::info!(client = ?client, device, replaced = replace.is_some(), "paired a device");
    Ok(secret(Paired {
        device_id: device,
        token,
        name: claim.name,
        scope,
        server: Server {
            name: super::host_name(),
            version: env!("CARGO_PKG_VERSION"),
        },
        library_id,
    }))
}
