//! Pairing devices, and managing them.
//!
//! A logged-in browser's Add device makes a code (`POST /api/pairings`) and
//! watches it (`GET /api/pairings/{id}`) while the device trades it for its
//! own token at `POST /api/pair`, which is open without a login. Sync setup
//! lists the devices, renames, re-scopes and removes them, and holds the
//! pairing setup: whether plain http may carry a token.
//!
//! Only a password login may change any of it: an app's token can list the
//! devices but not add, change or remove them, so a lost phone can't add
//! devices or lock out the others.
//!
//! Each device also has sync settings, and the paths its Library
//! files take under them. A password login reads and changes any device's;
//! an app may only read its own, even with a `sync` token.

use std::net::IpAddr;

use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Extension, Json, Router};
use coversync_core::now;
use coversync_core::sync::{DeviceSettings, DeviceSync, device_paths};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::pairing::{self, Refused};
use super::store::{DeviceInfo, NewDevice, PairingSetup, Store};
use super::{Access, ClientAddr, Scope, error, limit, no_store};
use crate::Shared;
use crate::events::{self, Notice};

/// Longest device name.
const MAX_NAME: usize = 64;
/// The longest pairing request read, in bytes: far more than any app sends.
const MAX_PAIR_BODY: usize = 4 * 1024;

pub fn router() -> Router<Shared> {
    Router::new()
        .route("/api/devices", get(list))
        .route("/api/devices/{id}", put(update).delete(remove))
        .route(
            "/api/devices/{id}/sync/settings",
            get(sync_settings).put(save_sync_settings),
        )
        .route("/api/devices/{id}/sync/paths", get(sync_paths))
        .route("/api/pairings", post(create))
        .route("/api/pairings/{id}", get(status).delete(close))
        .route("/api/pairing/setup", get(setup).put(save_setup))
        // Open to all, so no more is read than a real request could need.
        .route(
            "/api/pair",
            post(pair).layer(DefaultBodyLimit::max(MAX_PAIR_BODY)),
        )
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

/// Run `f` off the async runtime.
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
        "Managing devices requires a password login. App tokens can't add, edit, or remove devices.",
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

/// Something a device says about itself: trimmed, or left out when empty.
fn about(value: Option<&str>) -> Option<&str> {
    value.map(str::trim).filter(|v| !v.is_empty())
}

/// The app version a request names in `Coversync-App-Version`, if any.
pub(super) fn app_version(headers: &HeaderMap) -> Option<String> {
    let version = headers.get("coversync-app-version")?.to_str().ok();
    about(version).map(str::to_owned)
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
/// password login may read any device's, and an app only its own.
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
/// handlers allow for its own device only, and an album's cover, by the
/// album's id.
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
/// version.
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
    let settings = settings.normalize(&custom).map_err(bad_settings)?;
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

fn bad_settings(e: coversync_core::Error) -> Refusal {
    let status = StatusCode::UNPROCESSABLE_ENTITY;
    Refusal::new(status, "bad_settings", e.to_string())
}

/// Where every Library file goes on a device (see
/// `coversync_core::sync::device_paths`).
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
        let rules = s.lib.library_setup().map_err(Refusal::failed)?.rules;
        let template = sync.settings.template(&rules).map_err(bad_settings)?;
        let catalog = s
            .lib
            .sync_catalog(template.is_some())
            .map_err(Refusal::failed)?;
        let body = match catalog {
            Some(catalog) => serde_json::to_vec(&device_paths(catalog, &sync, template)),
            // No Library folder: nothing to sync.
            None => serde_json::to_vec(&json!({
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
    name: Option<String>,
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

/// Forget a device: its token gets 401 from its next request.
async fn remove(
    State(state): State<Shared>,
    Extension(access): Extension<Access>,
    Path(id): Path<i64>,
) -> Answer {
    password_only(&access)?;
    if !db(&state, move |s| s.remove_device(id)).await? {
        return Err(Refusal::no_device());
    }
    state.sync.forget(id);
    tracing::info!(device = id, "removed a device");
    Ok(StatusCode::NO_CONTENT.into_response())
}

#[derive(Deserialize)]
struct NewPairing {
    name: String,
    scope: Scope,
    /// The device to replace (Replace an existing device).
    replace: Option<i64>,
}

#[derive(Serialize)]
struct Created {
    id: String,
    /// 8 characters, shown as two groups of four.
    code: String,
    expires_in: u64,
    /// Pairing over plain http is allowed.
    allow_http: bool,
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
    let at = state.auth.instant();
    let (id, code) = state.auth.pairings().create(name, req.scope, replace, at);
    tracing::info!(scope = req.scope.as_str(), replace, "made a pairing code");
    Ok(secret(Created {
        id,
        code,
        expires_in: pairing::LIFETIME.as_secs(),
        allow_http: setup.allow_http,
    }))
}

async fn status(
    State(state): State<Shared>,
    Extension(access): Extension<Access>,
    Path(id): Path<String>,
) -> Answer {
    password_only(&access)?;
    let at = state.auth.instant();
    let status = state.auth.pairings().status(&id, at);
    let status = status.ok_or_else(|| {
        Refusal::new(
            StatusCode::NOT_FOUND,
            "no_pairing",
            "Pairing code has expired. Generate a new one.",
        )
    })?;
    if let pairing::Status::Paired { device } = status {
        // Its details; null if it has since been removed.
        let device = db(&state, move |s| s.device_info(device)).await?;
        return Ok(Json(json!({ "state": "paired", "device": device })).into_response());
    }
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
struct SetupResponse {
    setup: PairingSetup,
}

async fn setup(State(state): State<Shared>) -> Answer {
    let setup = db(&state, |s| s.pairing_setup()).await?;
    Ok(Json(SetupResponse { setup }).into_response())
}

async fn save_setup(
    State(state): State<Shared>,
    Extension(access): Extension<Access>,
    Json(setup): Json<PairingSetup>,
) -> Answer {
    password_only(&access)?;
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
    tracing::info!(allow_http = setup.allow_http, "saved the pairing setup");
    Ok(Json(SetupResponse { setup }).into_response())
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

#[derive(Deserialize)]
struct PairRequest {
    code: String,
    /// What the device runs on, such as "android" or "linux".
    platform: Option<String>,
    app_version: Option<String>,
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

/// Open to all: a device trades a pairing code for its own token. It creates
/// nothing without a waiting code, and is rate-limited like logins.
async fn pair(
    State(state): State<Shared>,
    ClientAddr { peer, client }: ClientAddr,
    headers: HeaderMap,
    Json(req): Json<PairRequest>,
) -> Answer {
    let code = pairing::normalize(&req.code).ok_or_else(|| {
        Refusal::bad(
            "bad_code",
            "Invalid pairing code format. Expected 8 letters and digits (for example, K7QM-4ZTD).",
        )
    })?;
    let allow_http = db(&state, |s| s.pairing_setup()).await?.allow_http;
    if !allow_http && !private_transport(peer, &headers) {
        // Whoever saw the code on the way mustn't get to use it over HTTPS.
        state.auth.pairings().cancel(&code);
        tracing::warn!(client = ?client, "pairing refused: plain http");
        return Err(Refusal::new(
            StatusCode::FORBIDDEN,
            "https_required",
            "Pairing over plain HTTP isn't allowed because the token would be sent unencrypted, \
             so this code has been canceled. Use the server's HTTPS address, or enable plain HTTP \
             in Sync setup if the network is already encrypted.",
        ));
    }
    let limited = limit::Client::new(client);
    if let Err(wait) = state.auth.pair_try(limited) {
        tracing::info!(client = ?client, "pairing refused: too many failed attempts");
        return Ok(super::too_many(wait));
    }
    let at = state.auth.instant();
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
        let new = NewDevice {
            name: &name,
            scope,
            replace,
            platform: about(req.platform.as_deref()),
            hostname: about(req.hostname.as_deref()),
            app_version: about(req.app_version.as_deref()),
            ip: ip.as_deref(),
        };
        let issued = s.auth.store.pair_device(&new, now());
        let state = match &issued {
            Ok(Some((device, _))) => pairing::State::Paired(*device),
            _ => pairing::State::Failed,
        };
        s.auth.pairings().set_state(&id, state);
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
    let library_id = blocking(move || s.lib.library_version())
        .await
        .ok()
        .and_then(Result::ok)
        .flatten()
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
