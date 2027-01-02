//! The device routes, under `/api/sync/v1/`. Each acts for the device whose
//! token made the request; a `sync` token may use all of them. A browser's
//! login isn't a device and is turned away.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::convert::Infallible;
use std::fs::File;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use coversync_core::scan::is_gone;
use coversync_core::{now, random_id};
use coversync_protocol::{
    Count, EndReport, FactsBatch, FactsReply, HEARTBEAT_RANGE, HEARTBEAT_SECONDS, Held, LastSync,
    Listed, Op, PAGE_BYTES, PAGE_OPS, PlanEnd, PlanHeader, PlanLine, Progress, Reason,
    ReconcileDone, SampleRequest, Sampled, SessionStart, SessionStarted, Status, TargetEvent,
};
use futures_util::stream::{self, StreamExt};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use tower_http::services::ServeFile;

use super::plan::{self, Held as HeldFile};
use super::store::{DeviceFiles, LastSession};
use super::target::{Source, Target};
use super::{NoTarget, ranges, target};
use crate::Shared;
use crate::api::serve;
use crate::auth::{Access, Answer, Refusal, blocking};
use crate::events::{Notice, signed_out};

/// A session no request has touched for this long isn't shown as running:
/// its device has most likely gone without saying so.
const SESSION_QUIET: Duration = Duration::from_secs(300);
/// Browsers hear of a running sync's progress at most this often.
const PROGRESS_NOTICE: Duration = Duration::from_secs(1);

pub fn router() -> Router<Shared> {
    Router::new()
        .route("/api/sync/v1/status", get(status))
        .route("/api/sync/v1/events", get(events))
        .route("/api/sync/v1/sessions", post(start))
        .route("/api/sync/v1/sessions/{s}/reconcile", post(reconcile))
        .route("/api/sync/v1/sessions/{s}/reconcile/samples", post(samples))
        .route("/api/sync/v1/sessions/{s}/plan", get(plan_page))
        .route("/api/sync/v1/sessions/{s}/facts", post(facts))
        .route("/api/sync/v1/sessions/{s}/end", post(end))
        .route("/api/sync/v1/content/{hash}", get(content))
        // A reconcile's listing of a large folder.
        .layer(DefaultBodyLimit::max(64 << 20))
}

pub(super) fn bad(message: impl Into<String>) -> Refusal {
    Refusal::new(StatusCode::BAD_REQUEST, "bad_request", message)
}

pub(super) fn no_session() -> Refusal {
    Refusal::new(
        StatusCode::NOT_FOUND,
        "no_session",
        "Sync session not found. Start a new session.",
    )
}

impl From<NoTarget> for Refusal {
    fn from(e: NoTarget) -> Self {
        match e {
            NoTarget::NoDevice => Refusal::new(
                StatusCode::NOT_FOUND,
                "no_device",
                "This device has been removed.",
            ),
            NoTarget::NoLibrary => Refusal::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "no_library",
                "The Library folder isn't available for syncing.",
            ),
            NoTarget::BadStructure(e) => {
                Refusal::new(StatusCode::UNPROCESSABLE_ENTITY, "bad_settings", e)
            }
            NoTarget::Failed(e) => Refusal::failed(e),
        }
    }
}

pub(super) fn device(access: &Access) -> Answer<i64> {
    access.device.ok_or_else(|| {
        Refusal::new(
            StatusCode::FORBIDDEN,
            "not_a_device",
            "Only paired devices can sync; browser sessions can't.",
        )
    })
}

pub(super) use coversync_protocol::valid_path;

fn ndjson(body: String) -> Response {
    ([(header::CONTENT_TYPE, "application/x-ndjson")], body).into_response()
}

fn lines<T: serde::de::DeserializeOwned>(body: &[u8]) -> Answer<Vec<T>> {
    body.split(|&b| b == b'\n')
        .filter(|l| !l.trim_ascii().is_empty())
        .map(|l| serde_json::from_slice(l).map_err(|e| bad(format!("Invalid JSON line: {e}"))))
        .collect()
}

// Sessions

/// Sync sessions, by device: a new one ends the device's last.
#[derive(Default)]
pub struct Sessions(pub(super) Mutex<HashMap<i64, Session>>);

pub struct Session {
    pub(super) id: String,
    pub(super) reason: Reason,
    pub(super) free_bytes: Option<u64>,
    /// Set while the device's folder needs a v1 reconcile before a plan.
    reconcile: Option<Reconcile>,
    /// Set while the device's folder needs an embedded_v1 reconcile before a plan.
    pub(super) embedded_reconcile: Option<super::embedded::EmbeddedReconcile>,
    pub(super) plan: Option<Arc<Snapshot>>,
    pub progress: Progress,
    pub(super) touched: Instant,
    noticed: Option<Instant>,
}

impl Session {
    pub(super) fn pending_reconcile(&self) -> bool {
        self.reconcile.is_some() || self.embedded_reconcile.is_some()
    }
}

/// A plan as worked out at the start, served page by page.
pub struct Snapshot {
    pub target: Arc<Target>,
    pub header: PlanHeader,
    pub(super) ops: Vec<Op>,
}

#[derive(Default)]
struct Reconcile {
    /// The folder is the one the server knows, by its marker.
    known: bool,
    listing: Vec<Listed>,
    /// What the listing is compared with, once it's complete.
    target: Option<Arc<Target>>,
    /// Files to sample, each with the contents of its size.
    wanted: HashMap<String, Arc<Wanted>>,
    /// Files found to hold a content, by path.
    matched: HashMap<String, String>,
}

/// The contents of one size.
struct Wanted {
    /// The ranges whose sample tells them apart.
    ranges: Vec<[u64; 2]>,
    /// Each one's hash, by its sample.
    contents: HashMap<String, String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Running {
    pub progress: Progress,
    pub totals: Option<coversync_protocol::Totals>,
    pub reconciling: bool,
}

impl Sessions {
    pub(super) fn with<T>(
        &self,
        id: &str,
        device: i64,
        f: impl FnOnce(&mut Session) -> T,
    ) -> Answer<T> {
        let mut sessions = self.0.lock();
        let session = sessions
            .get_mut(&device)
            .filter(|s| s.id == id)
            .ok_or_else(no_session)?;
        session.touched = Instant::now();
        Ok(f(session))
    }

    pub(super) fn insert_embedded(
        &self,
        device: i64,
        id: String,
        reason: Reason,
        free_bytes: Option<u64>,
        embedded_reconcile: Option<super::embedded::EmbeddedReconcile>,
    ) {
        let session = Session {
            id,
            reason,
            free_bytes,
            reconcile: None,
            embedded_reconcile,
            plan: None,
            progress: Progress::default(),
            touched: Instant::now(),
            noticed: None,
        };
        self.0.lock().insert(device, session);
    }

    /// The session under way on a device, as Sync setup shows it.
    pub fn running(&self, device: i64) -> Option<Running> {
        self.0
            .lock()
            .get(&device)
            .filter(|s| s.touched.elapsed() < SESSION_QUIET)
            .map(|s| Running {
                progress: s.progress.clone(),
                totals: s.plan.as_ref().map(|p| p.header.totals.clone()),
                reconciling: s.pending_reconcile(),
            })
    }

    pub fn free_bytes(&self, device: i64) -> Option<u64> {
        self.0.lock().get(&device)?.free_bytes
    }
}

// Routes

async fn start(
    State(state): State<Shared>,
    Extension(access): Extension<Access>,
    Json(req): Json<SessionStart>,
) -> Answer<Json<SessionStarted>> {
    let device = device(&access)?;
    let s = state.clone();
    let (target, check) = blocking(move || {
        s.sync.store.session_started(device, &req.capabilities)?;
        s.sync.take_made(device);
        let target = target(&s, device)?;
        // A sync asked for in Sync setup is under way now, with a target to
        // sync to: one refused for want of a Library stays asked for.
        s.sync
            .store
            .set_flag(device, super::store::Flag::Sync, false)?;
        let st = s.sync.store.device(device)?;
        let marked = req
            .marker
            .as_ref()
            .is_some_and(|m| m.device == device && Some(&m.epoch) == st.epoch.as_ref());
        let reconcile = !marked || req.check || st.check_requested;
        let check = reconcile.then(|| Reconcile {
            known: marked,
            ..Default::default()
        });
        Ok((target, (check, req.reason, req.free_bytes)))
    })
    .await?;
    let (check, reason, free_bytes) = check;
    let reconcile = check.is_some();
    let id = format!("s_{}", random_id());
    let session = Session {
        id: id.clone(),
        reason,
        free_bytes,
        reconcile: check,
        embedded_reconcile: None,
        plan: None,
        progress: Progress::default(),
        touched: Instant::now(),
        noticed: None,
    };
    state.sync.sessions.0.lock().insert(device, session);
    state.events.publish(Notice::DeviceSync { device });
    tracing::info!(
        device,
        session = id,
        ?reason,
        reconcile,
        "sync session started"
    );
    Ok(Json(SessionStarted {
        session: id,
        device,
        reconcile,
        target: target.version.clone(),
    }))
}

#[derive(Deserialize)]
struct Part {
    last: Option<u8>,
}

/// `POST sessions/{s}/reconcile`: the folder's listing, in one request or
/// several, the last with `?last=1`. Its reply names the files to sample,
/// or, for a folder the server doesn't know, is `503 preparing` while it's
/// hashing or making files the listed ones might be: the device starts a
/// session again later.
async fn reconcile(
    State(state): State<Shared>,
    Extension(access): Extension<Access>,
    Path(id): Path<String>,
    Query(part): Query<Part>,
    body: Bytes,
) -> Answer {
    let device = device(&access)?;
    let mut listed: Vec<Listed> = lines(&body)?;
    listed.retain(|l| valid_path(&l.path));
    let Some((listing, known)) = state.sync.sessions.with(&id, device, |s| {
        let r = s
            .reconcile
            .as_mut()
            .ok_or_else(|| bad("This session doesn't require reconciliation."))?;
        if r.target.is_some() {
            return Err(bad("File listing was already completed."));
        }
        r.listing.extend(listed);
        Ok((part.last == Some(1)).then(|| (r.listing.clone(), r.known)))
    })??
    else {
        return Ok(ndjson(String::new()));
    };
    let s = state.clone();
    let moving = state.moving.read().await;
    let (target, wanted) = blocking(move || {
        let target = target(&s, device)?;
        // A file that might be content being hashed or made right now is worth
        // waiting for: it's adopted then rather than downloaded again. In a
        // folder the server knows, what can't be matched keeps its record, and
        // stays until its new content is ready.
        if !known
            && super::preparing_now(&s)
            && listing
                .iter()
                .any(|l| target.might_be_waiting(&l.path, l.size))
        {
            return Err(Refusal::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "preparing",
                "Server is still preparing files. Try again shortly.",
            ));
        }
        Ok((target.clone(), to_sample(&target, &listing)))
    })
    .await?;
    drop(moving);
    let mut body = String::new();
    for (path, w) in &wanted {
        body.push_str(
            &serde_json::to_string(&SampleRequest {
                path: path.clone(),
                ranges: w.ranges.clone(),
            })
            .expect("requests serialize"),
        );
        body.push('\n');
    }
    state.sync.sessions.with(&id, device, |s| {
        if let Some(r) = s.reconcile.as_mut() {
            r.wanted = wanted.into_iter().collect();
            r.target = Some(target);
        }
    })?;
    Ok(ndjson(body))
}

/// The listed files worth sampling: those of a size some target content
/// has. The ranges for a size are the union of every such content's tag
/// areas and ends, so the sample tells the file apart from any of them.
fn to_sample(target: &Target, listing: &[Listed]) -> Vec<(String, Arc<Wanted>)> {
    use rayon::prelude::*;
    let listed: HashSet<u64> = listing.iter().map(|l| l.size).collect();
    let mut by_size: HashMap<u64, BTreeSet<&str>> = HashMap::new();
    for e in target.entries.iter().filter(|e| listed.contains(&e.size)) {
        by_size.entry(e.size).or_default().insert(&e.hash);
    }
    let by_size: HashMap<u64, Arc<Wanted>> = by_size
        .into_par_iter()
        .filter_map(|(size, hashes)| {
            let read: Vec<(&str, Vec<_>)> = hashes
                .into_iter()
                .filter_map(|hash| {
                    let mut file = source_file(target, hash)?;
                    Some((hash, ranges::ranges(&mut file, size).ok()?))
                })
                .collect();
            let areas = read.iter().flat_map(|(_, areas)| areas);
            let ranges = ranges::merge(areas.copied().collect(), size);
            // The first of two contents with one sample wins.
            let contents: HashMap<_, _> = read
                .iter()
                .rev()
                .filter_map(|(hash, _)| {
                    let mut file = source_file(target, hash)?;
                    let sample = coversync_protocol::sample(&mut file, size, &ranges).ok()?;
                    Some((sample, hash.to_string()))
                })
                .collect();
            (!contents.is_empty()).then(|| (size, Arc::new(Wanted { ranges, contents })))
        })
        .collect();
    // Every file of a size shares its size's contents: a folder of many
    // files the same size mustn't cost their number squared.
    let mut out: Vec<(String, Arc<Wanted>)> = listing
        .iter()
        .filter_map(|l| Some((l.path.clone(), by_size.get(&l.size)?.clone())))
        .collect();
    out.sort_unstable_by(|a, b| a.0.cmp(&b.0));
    out
}

/// A content's file, open, while it still holds the content.
pub(super) fn source_file(target: &Target, hash: &str) -> Option<File> {
    let source = target.source(hash)?;
    let (Source::Library { path, size, .. } | Source::Made { path, size }) = source;
    let file = File::open(path).ok()?;
    let meta = file.metadata().ok()?;
    let same = match source {
        Source::Library { mtime_ns, .. } => {
            coversync_core::hashes::mtime_ns(&meta).ok() == Some(*mtime_ns)
        }
        Source::Made { .. } => true,
    };
    (meta.len() == *size && same).then_some(file)
}

/// `POST sessions/{s}/reconcile/samples`: the samples, in one request or
/// several, the last with `?last=1` (sent even when there was nothing to
/// sample). The last reply ends the reconcile with the new epoch.
async fn samples(
    State(state): State<Shared>,
    Extension(access): Extension<Access>,
    Path(id): Path<String>,
    Query(part): Query<Part>,
    body: Bytes,
) -> Answer {
    let device = device(&access)?;
    let sampled: Vec<Sampled> = lines(&body)?;
    let finished = state.sync.sessions.with(&id, device, |s| {
        let incomplete = || bad("Complete the file listing first.");
        let r = s.reconcile.as_mut().ok_or_else(incomplete)?;
        let target = r.target.clone().ok_or_else(incomplete)?;
        for x in sampled {
            let Some(wanted) = r.wanted.get(&x.path) else {
                continue;
            };
            let found = match (x.hash, x.sample) {
                (Some(hash), _) => target.source(&hash).map(|_| hash),
                (None, Some(sample)) => wanted.contents.get(&sample).cloned(),
                (None, None) => None,
            };
            if let Some(hash) = found {
                r.matched.insert(x.path, hash);
            }
        }
        let last = part.last == Some(1);
        Ok::<_, Refusal>(s.reconcile.take_if(|_| last).map(|r| (r, target)))
    })??;
    let Some((r, target)) = finished else {
        return Ok(ndjson(String::new()));
    };
    let done = commit_reconcile(&state, device, r.known, r.listing, &r.matched, &target).await?;
    Ok(Json(done).into_response())
}

/// Persist reconciled inventory, other files, and fresh epoch; shared by v1
/// and embedded_v1 so both protocols maintain identical inventory semantics.
pub(super) async fn commit_reconcile(
    state: &Shared,
    device: i64,
    known: bool,
    listing: Vec<Listed>,
    matched: &HashMap<String, String>,
    target: &Target,
) -> Answer<ReconcileDone> {
    let epoch = format!("e_{}", random_id());
    let mut before = HashMap::new();
    if known {
        let s = state.clone();
        before = blocking(move || Ok(s.sync.store.files(device)?.inventory)).await?;
    }
    let mut inventory = HashMap::new();
    let mut other = HashMap::new();
    let (mut adopted, mut moves, mut others) = (0, 0, Count::default());
    // What each content is of, for the files found to hold it.
    let mut owners: HashMap<&str, &plan::Entry> = HashMap::new();
    for e in &target.entries {
        owners.entry(e.hash.as_str()).or_insert(e);
    }
    for l in listing {
        match matched.get(&l.path) {
            Some(hash) => {
                let here = target.at(&l.path).filter(|e| &e.hash == hash);
                if here.is_some() {
                    adopted += 1;
                } else {
                    moves += 1;
                }
                let owner = here.or_else(|| owners.get(hash.as_str()).copied());
                inventory.insert(
                    l.path,
                    HeldFile {
                        hash: hash.clone(),
                        size: l.size,
                        track: owner.and_then(|e| e.track),
                        album: owner.map(|e| e.album.clone()),
                    },
                );
            }
            None => {
                // A synced copy the device has no use for any more, like its
                // FLACs once it takes Opus, is still the server's to remove.
                // One of content it does want isn't what it was.
                let old = before
                    .remove(&l.path)
                    .filter(|h| h.size == l.size && !owners.contains_key(h.hash.as_str()));
                if let Some(held) = old {
                    inventory.insert(l.path, held);
                    continue;
                }
                others.files += 1;
                others.bytes += l.size;
                other.insert(l.path, l.size);
            }
        }
    }
    let s = state.clone();
    let e = epoch.clone();
    blocking(move || Ok(s.sync.store.reconciled(device, &inventory, &other, &e)?)).await?;
    state.sync.changed();
    state.events.publish(Notice::DeviceSync { device });
    tracing::info!(
        device,
        adopted,
        moves,
        other = others.files,
        "reconciled a device's folder"
    );
    Ok(ReconcileDone {
        epoch,
        adopted,
        moves,
        other: others,
    })
}

#[derive(Deserialize)]
pub(super) struct Cursor {
    after: Option<String>,
}

/// `GET sessions/{s}/plan`: a page of the plan. Without a cursor the plan
/// is worked out afresh, from the inventory as the device's facts left it.
async fn plan_page(
    State(state): State<Shared>,
    Extension(access): Extension<Access>,
    Path(id): Path<String>,
    Query(cursor): Query<Cursor>,
) -> Answer {
    let device = device(&access)?;
    let (pending_reconcile, snapshot, free_bytes) = state.sync.sessions.with(&id, device, |s| {
        (s.pending_reconcile(), s.plan.clone(), s.free_bytes)
    })?;
    if pending_reconcile {
        return Err(Refusal::new(
            StatusCode::CONFLICT,
            "reconcile_first",
            "Send the folder listing first.",
        ));
    }
    let start = match cursor.after.as_deref() {
        None => 0,
        Some(c) => c
            .strip_prefix('c')
            .and_then(|n| n.parse::<usize>().ok())
            .ok_or_else(|| bad("Invalid plan cursor."))?,
    };
    let snapshot = match (cursor.after, snapshot) {
        (Some(_), Some(snapshot)) => snapshot,
        (Some(_), None) => return Err(no_session()),
        (None, _) => {
            let s = state.clone();
            let snapshot = blocking(move || {
                s.sync.take_made(device);
                Ok(work_out(&s, device, free_bytes)?.0)
            })
            .await?;
            let snapshot = Arc::new(snapshot);
            state
                .sync
                .sessions
                .with(&id, device, |s| s.plan = Some(snapshot.clone()))?;
            state.events.publish(Notice::DeviceSync { device });
            snapshot
        }
    };
    let mut body = PlanLine::Header(snapshot.header.clone()).to_line();
    body.push('\n');
    let mut end = start.min(snapshot.ops.len());
    while end < snapshot.ops.len() && end - start < PAGE_OPS && body.len() < PAGE_BYTES {
        body.push_str(&PlanLine::Op(snapshot.ops[end].clone()).to_line());
        body.push('\n');
        end += 1;
    }
    let next = (end < snapshot.ops.len()).then(|| format!("c{end}"));
    body.push_str(&PlanLine::End(PlanEnd { next }).to_line());
    body.push('\n');
    Ok(ndjson(body))
}

/// A device's plan from its target and its files as the server knows them,
/// and those files.
pub(super) fn work_out(
    state: &Shared,
    device: i64,
    free_bytes: Option<u64>,
) -> Answer<(Snapshot, DeviceFiles)> {
    // Asked before the target is worked out: a scan that ends in between
    // completes the target too.
    let partly_indexed = state.lib.partly_indexed()?;
    let target = target(state, device)?;
    let files = state.sync.store.files(device)?;
    let holds_files = !files.inventory.is_empty();
    let st = state.sync.store.device(device)?;
    // A file already where it should be takes the owner the target gives
    // it now: an album retagged keeps its cover's path and bytes, but not
    // its id, which waiting for a new cover goes by.
    let owners: Vec<(String, HeldFile, Option<i64>, String)> = files
        .inventory
        .iter()
        .filter_map(|(path, held)| {
            let e = target.at(path).filter(|e| e.hash == held.hash)?;
            (held.track != e.track || held.album.as_deref() != Some(e.album.as_str()))
                .then(|| (path.clone(), held.clone(), e.track, e.album.clone()))
        })
        .collect();
    if !owners.is_empty() {
        state.sync.store.set_owners(device, &owners)?;
    }
    // A Library with nothing in it, nothing on its way and a device holding
    // files is far likelier a mistake (an empty folder chosen, a disk not
    // mounted) than a wish to empty the device: plan nothing.
    let empty = target.entries.is_empty() && target.preparing == 0 && holds_files;
    if empty {
        tracing::warn!(
            device,
            "the Library is empty: planning nothing rather than emptying the device"
        );
    }
    let plan = if empty {
        plan::Plan::default()
    } else {
        plan::plan(
            &target.entries,
            target.preparing,
            &plan::Device {
                inventory: &files.inventory,
                other: &files.other,
                held_back: &files.held_back,
                remove_other: st.remove_other,
                free_bytes,
                // A file the target lacks may be one the index doesn't have
                // yet.
                keep: &|path, held| partly_indexed || target.waits(path, held),
                fold_case: st.capabilities.case_insensitive,
            },
        )
    };
    let snapshot = Snapshot {
        header: PlanHeader {
            target: target.version.clone(),
            totals: plan.totals,
        },
        target,
        ops: plan.ops,
    };
    Ok((snapshot, files))
}

/// `POST sessions/{s}/facts`: what the device did. Accepted from a device's
/// earlier session too: facts are facts.
pub(super) async fn facts(
    State(state): State<Shared>,
    Extension(access): Extension<Access>,
    Path(id): Path<String>,
    Json(batch): Json<FactsBatch>,
) -> Answer<Json<FactsReply>> {
    let device = device(&access)?;
    let paths_ok = batch.done.iter().all(|f| match f {
        coversync_protocol::Fact::Put { path, .. }
        | coversync_protocol::Fact::Delete { path, .. } => valid_path(path),
        coversync_protocol::Fact::Move { from, path, .. } => valid_path(from) && valid_path(path),
    });
    if !paths_ok {
        return Err(bad("Sync fact references a path outside the sync folder."));
    }
    let (snapshot, notice) = state
        .sync
        .sessions
        .with(&id, device, |s| {
            if let Some(p) = &batch.progress {
                s.progress = p.clone();
            }
            if batch.free_bytes.is_some() {
                s.free_bytes = batch.free_bytes;
            }
            let notice = s.noticed.is_none_or(|t| t.elapsed() >= PROGRESS_NOTICE);
            if notice {
                s.noticed = Some(Instant::now());
            }
            (s.plan.clone(), notice)
        })
        .unwrap_or_default();
    let planned_target = snapshot.as_ref().map(|p| p.target.version.clone());
    let s = state.clone();
    let target = blocking(move || {
        // What each put's content is of: from the target now, or the one
        // the plan was made from.
        let target = target(&s, device);
        let of = |path: &str, hash: &str| {
            let now = target.as_ref().ok().and_then(|t| t.of(path, hash));
            now.or_else(|| snapshot.as_ref()?.target.of(path, hash))
        };
        s.sync
            .store
            .apply_facts(device, &batch.done, &batch.failed, of, now())?;
        Ok(target?)
    })
    .await?;
    if notice {
        state.events.publish(Notice::DeviceSync { device });
    }
    Ok(Json(FactsReply {
        changed: planned_target.as_deref() != Some(target.version.as_str()),
        target: target.version.clone(),
    }))
}

pub(super) async fn end(
    State(state): State<Shared>,
    Extension(access): Extension<Access>,
    Path(id): Path<String>,
    Json(report): Json<EndReport>,
) -> Answer<StatusCode> {
    let device = device(&access)?;
    let session = {
        let mut sessions = state.sync.sessions.0.lock();
        match sessions.get(&device) {
            Some(s) if s.id == id => sessions.remove(&device),
            _ => None,
        }
    }
    .ok_or_else(no_session)?;
    let last = LastSession {
        ended_at: now(),
        reason: session.reason,
        report,
    };
    tracing::info!(device, session = id, result = ?last.report.result, files = last.report.files,
        bytes = last.report.bytes, "sync session ended");
    let s = state.clone();
    blocking(move || Ok(s.sync.store.set_last(device, &last)?)).await?;
    state.events.publish(Notice::DeviceSync { device });
    Ok(StatusCode::NO_CONTENT)
}

/// `GET status`: whether there's anything to sync, cheaply: 304 when
/// nothing changed since the device last asked.
pub(super) async fn status(
    State(state): State<Shared>,
    Extension(access): Extension<Access>,
    headers: HeaderMap,
) -> Answer {
    let device = device(&access)?;
    let s = state.clone();
    let status = blocking(move || {
        let (snapshot, _) = work_out(&s, device, None)?;
        let st = s.sync.store.device(device)?;
        let auto = s
            .auth
            .store
            .device_sync(device)?
            .map(|d| d.settings.auto)
            .unwrap_or_default();
        let t = &snapshot.header.totals;
        Ok(Status {
            target: snapshot.target.version.clone(),
            changed_at: st.changed_at,
            pending: Count {
                files: t.put + t.moves + t.delete,
                bytes: t.put_bytes,
            },
            preparing: t.preparing,
            requested: st.sync_requested,
            auto,
            last: st.last.map(|l| LastSync {
                at: l.ended_at,
                result: l.report.result,
            }),
        })
    })
    .await?;
    let body = serde_json::to_vec(&status).expect("status serializes");
    Ok(json_or_unchanged(&headers, body))
}

/// `body`, or 304 to a device that has it already, by an ETag that is a
/// digest of it.
pub(super) fn json_or_unchanged(headers: &HeaderMap, body: Vec<u8>) -> Response {
    let etag = format!("\"{}\"", &blake3::hash(&body).to_hex()[..32]);
    let unchanged = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.split(',').any(|t| t.trim() == etag));
    let mut res = if unchanged {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        ([(header::CONTENT_TYPE, "application/json")], body).into_response()
    };
    res.headers_mut().insert(
        header::ETAG,
        HeaderValue::from_str(&etag).expect("etags are ascii"),
    );
    res
}

#[derive(Deserialize)]
struct Heartbeat {
    heartbeat: Option<u32>,
}

/// `GET events`: `target` when the device's target changes (and once at
/// the start), `sync` when someone asks for a sync in Sync setup, and
/// `settings` (an `AutoSync`) when its automatic-sync settings change; it
/// gets them at first from `GET status`. It ends once the token no longer
/// names the device: it was removed, or paired again with a new token.
async fn events(
    State(state): State<Shared>,
    Extension(access): Extension<Access>,
    Query(q): Query<Heartbeat>,
    headers: HeaderMap,
) -> Answer {
    let device = device(&access)?;
    let heartbeat = q
        .heartbeat
        .unwrap_or(HEARTBEAT_SECONDS)
        .clamp(*HEARTBEAT_RANGE.start(), *HEARTBEAT_RANGE.end());
    let mut changes = state.sync.changes.subscribe();
    // The first round tells of the target as it is.
    changes.mark_changed();
    let requests = state.sync.requests.subscribe();
    let mut closed = state.events.closed();
    let signed_out = signed_out(state.clone(), headers, move |a| a.device == Some(device));
    let ended = async move {
        tokio::select! {
            _ = signed_out => {}
            _ = closed.wait_for(|closed| *closed) => {}
        }
    };
    let listening = (changes, requests, None, None);
    let events = stream::unfold(
        listening,
        move |(mut changes, mut requests, mut sent, mut auto)| {
            let s = state.clone();
            async move {
                let mut events = Vec::new();
                tokio::select! {
                    biased;
                    _ = changes.changed() => {
                        let found = blocking(move || {
                            let target = target(&s, device)?.version.clone();
                            let changed_at = s.sync.store.device(device)?.changed_at;
                            let sync = s.auth.store.device_sync(device)?.ok_or(NoTarget::NoDevice)?;
                            Ok((TargetEvent { target, changed_at }, sync.settings.auto))
                        });
                        if let Ok((found, auto_now)) = found.await {
                            if sent.as_ref() != Some(&found.target) {
                                events.push(event("target", &found));
                                sent = Some(found.target);
                            }
                            // When the device syncs by itself can change while
                            // its files don't.
                            if auto.is_some_and(|a| a != auto_now) {
                                events.push(event("settings", &auto_now));
                            }
                            auto = Some(auto_now);
                        }
                    }
                    asked = requests.recv() => {
                        if asked == Ok(device) {
                            events.push(Event::default().event("sync").data("{}"));
                        }
                    }
                }
                Some((stream::iter(events), (changes, requests, sent, auto)))
            }
        },
    );
    let events = events.flatten().take_until(ended).map(Ok::<_, Infallible>);
    Ok((
        [(header::HeaderName::from_static("x-accel-buffering"), "no")],
        Sse::new(events).keep_alive(
            KeepAlive::new()
                .interval(Duration::from_secs(heartbeat.into()))
                .text("heartbeat"),
        ),
    )
        .into_response())
}

fn event(name: &str, data: &impl Serialize) -> Event {
    let data = serde_json::to_string(data).expect("events serialize");
    Event::default().event(name).data(data)
}

/// `GET content/{hash}`: a content's bytes, with `Range`. Served only while
/// the hash is in the device's target and the file still holds it.
async fn content(
    State(state): State<Shared>,
    Extension(access): Extension<Access>,
    Path(hash): Path<String>,
    req: Request,
) -> Answer {
    let device = device(&access)?;
    let (s, h) = (state.clone(), hash.clone());
    let moving = state.moving.read().await;
    let found = blocking(move || {
        let target = target(&s, device)?;
        let Some(source) = target.source(&h) else {
            return Ok(None);
        };
        let (Source::Library { path, size, .. } | Source::Made { path, size }) = source;
        if source_file(&target, &h).is_some() {
            return Ok(Some((path.clone(), *size)));
        }
        match source {
            // The file changed since it was indexed: a scan reads it again,
            // and the hash pass after it hashes it. One that can't be read
            // would only be kept as it is.
            Source::Library { .. } => {
                if File::open(path).map_or_else(|e| is_gone(&e), |_| true) {
                    crate::spawn_scan(s.clone());
                }
            }
            // The file has gone from the cache: it's made again once the
            // target is worked out afresh.
            Source::Made { .. } => s.sync.forget(device),
        }
        Ok(None)
    });
    let (path, size) = found.await?.ok_or_else(|| {
        Refusal::new(
            StatusCode::GONE,
            "gone",
            "Content is no longer part of this device's target. Request a new sync plan.",
        )
    })?;
    // Bigger reads than its own 64 KiB, for a fast network, but no bigger than
    // the file: every read takes a buffer of that size.
    let read = size.min(512 << 10) as usize;
    let file = ServeFile::new(path).with_buf_chunk_size(read);
    let mut res = serve(file, req, "private, max-age=31536000, immutable").await;
    drop(moving);
    res.headers_mut()
        .insert(header::ETAG, HeaderValue::from_str(&format!("\"{hash}\""))?);
    Ok(res)
}

/// `GET inventory`: what the server believes the device holds, in pages of
/// NDJSON, the last line a [`PlanEnd`] with the next cursor.
pub(super) async fn inventory(
    State(state): State<Shared>,
    Extension(access): Extension<Access>,
    Query(cursor): Query<Cursor>,
) -> Answer {
    let device = device(&access)?;
    let s = state.clone();
    blocking(move || {
        // One row past the page says whether there's another.
        let mut page =
            s.sync
                .store
                .inventory_page(device, cursor.after.as_deref(), PAGE_OPS + 1)?;
        let more = page.len() > PAGE_OPS;
        page.truncate(PAGE_OPS);
        let mut body = String::new();
        for (path, h) in &page {
            let line = Held {
                path: path.clone(),
                hash: h.hash.clone(),
                size: h.size,
                track: h.track,
                album: h.album.clone(),
            };
            body.push_str(&serde_json::to_string(&line).expect("inventory serializes"));
            body.push('\n');
        }
        let next = more.then(|| page.last().map(|(p, _)| p.clone())).flatten();
        body.push_str(&PlanLine::End(PlanEnd { next }).to_line());
        body.push('\n');
        Ok(ndjson(body))
    })
    .await
}
