//! Embedded DAP binary streaming sync routes (`/api/sync/embedded_v1/`).
//!
//! Completely separate wire layer from `/api/sync/v1/` (used by desktop and
//! Android), sharing the server's device registration, target builder,
//! planner, and SQLite inventory. Designed for low-RAM, weak-CPU, sequential
//! microSD/exFAT players: zero per-file HTTP round-trips, zero hot-path JSON,
//! zero-disk-read fast reconcile, single-stream sequential batch pulls, and
//! O(1)-RAM full-BLAKE3 integrity verification on demand.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fs::File;
use std::io::{self, Seek, SeekFrom};
use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router};
use coversync_core::random_id;
use coversync_core::scan::is_gone;
use coversync_protocol::embedded::{
    EmbeddedSessionStart, InvalidateReply, InvalidateRequest, PLAN_PAGE_BYTES, PLAN_PAGE_OPS,
    PULL_RES_MAGIC, PULL_STATUS_END, PULL_STATUS_GONE, PULL_STATUS_OK, PULL_STATUS_RESET_OFFSET,
    ReconcileMode, ReconcileReply, decode_hex_hash, encode_hex_hash, read_listed_all,
    read_pull_request, read_reconcile_hashes_all, write_plan_page, write_reconcile_reply,
    write_verify_end, write_verify_entry, write_verify_header,
};
use coversync_protocol::{Listed, SessionStarted, valid_path};
use futures_util::{StreamExt, stream};
use serde::Deserialize;
use tokio::io::AsyncReadExt;

use super::api::{self, bad, commit_reconcile, device, no_session, source_file, work_out};
use super::target::{Source, Target};
use super::{ranges, target};
use crate::Shared;
use crate::auth::{Access, Answer, Refusal, blocking};
use crate::events::Notice;

/// Most files an embedded reconcile listing may contain.
const MAX_LISTED: usize = 4_000_000;
/// Chunk size streamed per read inside `POST /pull`.
const PULL_READ_CHUNK: usize = 512 * 1024;
/// SQLite rows fetched per chunk inside `GET /verify`.
const VERIFY_PAGE_ROWS: usize = 2048;

pub fn router() -> Router<Shared> {
    Router::new()
        .route("/api/sync/embedded_v1/status", get(api::status))
        .route("/api/sync/embedded_v1/sessions", post(start))
        .route(
            "/api/sync/embedded_v1/sessions/{s}/reconcile",
            post(reconcile),
        )
        .route(
            "/api/sync/embedded_v1/sessions/{s}/reconcile/hashes",
            post(reconcile_hashes),
        )
        .route("/api/sync/embedded_v1/sessions/{s}/plan", get(plan_page))
        .route("/api/sync/embedded_v1/sessions/{s}/pull", post(pull))
        .route("/api/sync/embedded_v1/sessions/{s}/facts", post(api::facts))
        .route(
            "/api/sync/embedded_v1/sessions/{s}/invalidate",
            post(invalidate),
        )
        .route("/api/sync/embedded_v1/sessions/{s}/end", post(api::end))
        .route("/api/sync/embedded_v1/verify", get(verify))
        .layer(DefaultBodyLimit::max(64 << 20))
}

fn octet_stream(body: Vec<u8>) -> Response {
    let mut res = ([(header::CONTENT_TYPE, "application/octet-stream")], body).into_response();
    res.headers_mut().insert(
        HeaderName::from_static("x-accel-buffering"),
        HeaderValue::from_static("no"),
    );
    res
}

fn streaming_octet_response(body: Body) -> Response {
    let mut res = Response::new(body);
    let h = res.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/octet-stream"),
    );
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    h.insert(
        HeaderName::from_static("x-accel-buffering"),
        HeaderValue::from_static("no"),
    );
    res
}

pub(super) struct EmbeddedReconcile {
    known: bool,
    mode: ReconcileMode,
    fold_case: bool,
    listing: Vec<Listed>,
    target: Option<Arc<Target>>,
    /// Files waiting for a sample match, keyed by listing index.
    sample_wanted: HashMap<u32, Arc<SampleGroup>>,
    /// Files waiting for a full-hash match, keyed by listing index.
    hash_wanted: HashSet<u32>,
    /// Files matched so far, by listed path -> hex hash.
    matched: HashMap<String, String>,
}

struct SampleGroup {
    ranges: Vec<[u64; 2]>,
    contents: HashMap<String, String>,
}

/// `POST /api/sync/embedded_v1/sessions`
async fn start(
    State(state): State<Shared>,
    Extension(access): Extension<Access>,
    Json(req): Json<EmbeddedSessionStart>,
) -> Answer<Json<SessionStarted>> {
    let device = device(&access)?;
    let s = state.clone();
    let mode = req.reconcile_mode;
    let fold_case = req.capabilities.case_insensitive;
    let (target, check) = blocking(move || {
        s.sync.store.session_started(device, &req.capabilities)?;
        s.sync.take_made(device);
        let target = target(&s, device)?;
        s.sync
            .store
            .set_flag(device, super::store::Flag::Sync, false)?;
        let st = s.sync.store.device(device)?;
        let marked = req
            .marker
            .as_ref()
            .is_some_and(|m| m.device == device && Some(&m.epoch) == st.epoch.as_ref());
        let reconcile = !marked || req.check || st.check_requested;
        let mode = if mode == ReconcileMode::Fast
            && (st.check_requested || (!marked && (st.epoch.is_some() || req.marker.is_some())))
        {
            ReconcileMode::FullHash
        } else {
            mode
        };
        let check = reconcile.then(|| EmbeddedReconcile {
            known: marked,
            mode,
            fold_case,
            listing: Vec::new(),
            target: None,
            sample_wanted: HashMap::new(),
            hash_wanted: HashSet::new(),
            matched: HashMap::new(),
        });
        Ok((target, (check, req.reason, req.free_bytes)))
    })
    .await?;
    let (check, reason, free_bytes) = check;
    let mode = check.as_ref().map_or(mode, |r| r.mode);
    let reconcile = check.is_some();
    let id = format!("s_{}", random_id());
    state
        .sync
        .sessions
        .insert_embedded(device, id.clone(), reason, free_bytes, check);
    state.events.publish(Notice::DeviceSync { device });
    tracing::info!(
        device,
        session = id,
        ?reason,
        ?mode,
        reconcile,
        "embedded sync session started"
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

/// `POST /api/sync/embedded_v1/sessions/{s}/reconcile`: binary listing chunks.
async fn reconcile(
    State(state): State<Shared>,
    Extension(access): Extension<Access>,
    Path(id): Path<String>,
    Query(part): Query<Part>,
    body: Bytes,
) -> Answer {
    let device = device(&access)?;
    let listed = read_listed_all(&body).map_err(|e| bad(format!("Invalid binary listing: {e}")))?;
    // Reject invalid paths instead of silently dropping them so client and
    // server u32 listing indices remain strictly identical.
    for item in &listed {
        if !valid_path(&item.path) {
            return Err(bad(format!("Invalid path in listing: {:?}", item.path)));
        }
    }
    let last = part.last == Some(1);
    let ready = state.sync.sessions.with(&id, device, |s| {
        let r = s
            .embedded_reconcile
            .as_mut()
            .ok_or_else(|| bad("This session doesn't require reconciliation."))?;
        if r.target.is_some() {
            return Err(bad("File listing was already completed."));
        }
        if r.listing.len().saturating_add(listed.len()) > MAX_LISTED {
            return Err(Refusal::new(
                StatusCode::PAYLOAD_TOO_LARGE,
                "too_many_files",
                format!("Sync folder exceeds the limit of {MAX_LISTED} files."),
            ));
        }
        r.listing.extend(listed.into_iter().map(|l| Listed {
            path: l.path,
            size: l.size,
        }));
        Ok(last.then(|| (r.listing.clone(), r.known, r.mode, r.fold_case)))
    })??;
    let Some((listing, known, mode, fold_case)) = ready else {
        return Ok(octet_stream(Vec::new()));
    };

    let s = state.clone();
    let moving = state.moving.read().await;
    let computed = blocking(move || {
        let mut seen = HashSet::new();
        if !listing.iter().all(|l| seen.insert(l.path.as_str())) {
            return Err(bad("Duplicate path in listing. Start a new session."));
        }
        drop(seen);
        let target = target(&s, device)?;
        if !known
            && super::preparing_now(&s)
            && listing
                .iter()
                .any(|l| target.might_be_waiting(&l.path, l.size))
        {
            return Err(Refusal::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "preparing",
                "Server is still preparing files. Start a new session shortly and resend the listing.",
            ));
        }
        let previous = (known && mode == ReconcileMode::Fast)
            .then(|| s.sync.store.files(device))
            .transpose()?;
        Ok(compute_reconcile(
            &target,
            &listing,
            mode,
            fold_case,
            previous.as_ref(),
        ))
    })
    .await?;
    drop(moving);

    let (target, pre_matched, sample_wanted, hash_wanted, reply) = computed;
    if matches!(reply, ReconcileReply::Done(_)) {
        // Fast/FullHash/Sample needed zero follow-up hashes: finish in one RTT.
        let r = state
            .sync
            .sessions
            .with(&id, device, |s| s.embedded_reconcile.take())?
            .ok_or_else(no_session)?;
        let done =
            commit_reconcile(&state, device, r.known, r.listing, &pre_matched, &target).await?;
        let mut out = Vec::new();
        write_reconcile_reply(&mut out, &ReconcileReply::Done(done)).map_err(Refusal::failed)?;
        return Ok(octet_stream(out));
    }

    state.sync.sessions.with(&id, device, |s| {
        if let Some(r) = s.embedded_reconcile.as_mut() {
            r.target = Some(target);
            r.matched = pre_matched;
            r.sample_wanted = sample_wanted;
            r.hash_wanted = hash_wanted;
        }
    })?;
    let mut out = Vec::new();
    write_reconcile_reply(&mut out, &reply).map_err(Refusal::failed)?;
    Ok(octet_stream(out))
}

#[allow(clippy::type_complexity)]
fn compute_reconcile(
    target: &Arc<Target>,
    listing: &[Listed],
    mode: ReconcileMode,
    fold_case: bool,
    previous: Option<&super::store::DeviceFiles>,
) -> (
    Arc<Target>,
    HashMap<String, String>,
    HashMap<u32, Arc<SampleGroup>>,
    HashSet<u32>,
    ReconcileReply,
) {
    let mut by_size: HashMap<u64, BTreeSet<&str>> = HashMap::new();
    for e in &target.entries {
        by_size.entry(e.size).or_default().insert(&e.hash);
    }

    match mode {
        ReconcileMode::Fast => {
            let key = |p: &str| {
                if fold_case {
                    coversync_core::sync::case_key(p)
                } else {
                    p.to_string()
                }
            };
            let by_path: HashMap<String, (&str, u64)> = target
                .entries
                .iter()
                .map(|e| (key(&e.path), (e.hash.as_str(), e.size)))
                .collect();
            let mut listed_counts = HashMap::<u64, usize>::new();
            for item in listing {
                *listed_counts.entry(item.size).or_default() += 1;
            }
            let mut matched = HashMap::new();
            let mut need_hashes = Vec::new();
            let mut hash_wanted = HashSet::new();
            for (idx, l) in listing.iter().enumerate() {
                let idx_u32 = idx as u32;
                if let Some(previous) = previous
                    && let Some(candidates) = by_size.get(&l.size)
                    && previous.inventory.get(&l.path).is_none_or(|held| {
                        !candidates.contains(held.hash.as_str())
                            || by_path
                                .get(&key(&l.path))
                                .is_some_and(|&(hash, size)| size == l.size && hash != held.hash)
                    })
                {
                    need_hashes.push(idx_u32);
                    hash_wanted.insert(idx_u32);
                    continue;
                }
                if let Some(&(hash, size)) = by_path.get(&key(&l.path))
                    && size == l.size
                {
                    matched.insert(l.path.clone(), hash.to_string());
                    continue;
                }
                if let Some(candidates) = by_size.get(&l.size) {
                    if candidates.len() == 1
                        && listed_counts[&l.size] == 1
                        && previous.is_some_and(|p| p.inventory.contains_key(&l.path))
                    {
                        if let Some(&only) = candidates.iter().next() {
                            matched.insert(l.path.clone(), only.to_string());
                        }
                    } else {
                        need_hashes.push(idx_u32);
                        hash_wanted.insert(idx_u32);
                    }
                }
            }
            let reply = if need_hashes.is_empty() {
                // Placeholder Done; caller commits and replaces with real epoch.
                ReconcileReply::Done(coversync_protocol::ReconcileDone {
                    epoch: String::new(),
                    adopted: 0,
                    moves: 0,
                    other: Default::default(),
                })
            } else {
                ReconcileReply::NeedHashes(need_hashes)
            };
            (target.clone(), matched, HashMap::new(), hash_wanted, reply)
        }
        ReconcileMode::FullHash => {
            let mut need_hashes = Vec::new();
            let mut hash_wanted = HashSet::new();
            for (idx, l) in listing.iter().enumerate() {
                if by_size.contains_key(&l.size) {
                    let idx_u32 = idx as u32;
                    need_hashes.push(idx_u32);
                    hash_wanted.insert(idx_u32);
                }
            }
            let reply = if need_hashes.is_empty() {
                ReconcileReply::Done(coversync_protocol::ReconcileDone {
                    epoch: String::new(),
                    adopted: 0,
                    moves: 0,
                    other: Default::default(),
                })
            } else {
                ReconcileReply::NeedHashes(need_hashes)
            };
            (
                target.clone(),
                HashMap::new(),
                HashMap::new(),
                hash_wanted,
                reply,
            )
        }
        ReconcileMode::Sample => {
            use rayon::prelude::*;
            let listed_sizes: HashSet<u64> = listing.iter().map(|l| l.size).collect();
            let groups: HashMap<u64, Arc<SampleGroup>> = by_size
                .into_par_iter()
                .filter(|(size, _)| listed_sizes.contains(size))
                .filter_map(|(size, hashes)| {
                    let read: Vec<(&str, Vec<[u64; 2]>)> = hashes
                        .into_iter()
                        .filter_map(|hash| {
                            let mut file = source_file(target, hash)?;
                            Some((hash, ranges::ranges(&mut file, size).ok()?))
                        })
                        .collect();
                    let areas = read.iter().flat_map(|(_, a)| a);
                    let merged = ranges::merge(areas.copied().collect(), size);
                    let contents: HashMap<String, String> = read
                        .iter()
                        .rev()
                        .filter_map(|(hash, _)| {
                            let mut file = source_file(target, hash)?;
                            let sample =
                                coversync_protocol::sample(&mut file, size, &merged).ok()?;
                            Some((sample, hash.to_string()))
                        })
                        .collect();
                    (!contents.is_empty()).then(|| {
                        (
                            size,
                            Arc::new(SampleGroup {
                                ranges: merged,
                                contents,
                            }),
                        )
                    })
                })
                .collect();

            let mut sample_wanted = HashMap::new();
            let mut need_samples = Vec::new();
            for (idx, l) in listing.iter().enumerate() {
                if let Some(group) = groups.get(&l.size) {
                    let idx_u32 = idx as u32;
                    sample_wanted.insert(idx_u32, group.clone());
                    need_samples.push((idx_u32, group.ranges.clone()));
                }
            }
            let reply = if need_samples.is_empty() {
                ReconcileReply::Done(coversync_protocol::ReconcileDone {
                    epoch: String::new(),
                    adopted: 0,
                    moves: 0,
                    other: Default::default(),
                })
            } else {
                ReconcileReply::NeedSamples(need_samples)
            };
            (
                target.clone(),
                HashMap::new(),
                sample_wanted,
                HashSet::new(),
                reply,
            )
        }
    }
}

/// `POST /api/sync/embedded_v1/sessions/{s}/reconcile/hashes`: binary hash/sample chunks.
async fn reconcile_hashes(
    State(state): State<Shared>,
    Extension(access): Extension<Access>,
    Path(id): Path<String>,
    Query(part): Query<Part>,
    body: Bytes,
) -> Answer {
    let device = device(&access)?;
    let entries = read_reconcile_hashes_all(&body)
        .map_err(|e| bad(format!("Invalid reconcile hash chunk: {e}")))?;
    let finished = state.sync.sessions.with(&id, device, |s| {
        let incomplete = || bad("Complete the file listing first.");
        let r = s.embedded_reconcile.as_mut().ok_or_else(incomplete)?;
        let target = r.target.clone().ok_or_else(incomplete)?;
        for entry in entries {
            let Some(listed) = r.listing.get(entry.index as usize) else {
                continue;
            };
            let digest_hex = encode_hex_hash(&entry.digest);
            let found = if entry.full_hash {
                if !r.hash_wanted.contains(&entry.index)
                    && !r.sample_wanted.contains_key(&entry.index)
                {
                    None
                } else {
                    target.source(&digest_hex).and_then(|src| {
                        let (Source::Library { size, .. } | Source::Made { size, .. }) = src;
                        (*size == listed.size).then_some(digest_hex)
                    })
                }
            } else {
                r.sample_wanted
                    .get(&entry.index)
                    .and_then(|g| g.contents.get(&digest_hex).cloned())
            };
            if let Some(hash) = found {
                r.matched.insert(listed.path.clone(), hash);
            }
        }
        let last = part.last == Some(1);
        Ok::<_, Refusal>(s.embedded_reconcile.take_if(|_| last).map(|r| (r, target)))
    })??;
    let Some((r, target)) = finished else {
        return Ok(octet_stream(Vec::new()));
    };
    let done = commit_reconcile(&state, device, r.known, r.listing, &r.matched, &target).await?;
    let mut out = Vec::new();
    write_reconcile_reply(&mut out, &ReconcileReply::Done(done)).map_err(Refusal::failed)?;
    Ok(octet_stream(out))
}

#[derive(Deserialize)]
struct PlanCursor {
    after: Option<u64>,
}

/// `GET /api/sync/embedded_v1/sessions/{s}/plan?after=N`: binary plan page.
async fn plan_page(
    State(state): State<Shared>,
    Extension(access): Extension<Access>,
    Path(id): Path<String>,
    Query(cursor): Query<PlanCursor>,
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
    let start = match cursor.after {
        None => 0usize,
        Some(n) => usize::try_from(n).map_err(|_| bad("Invalid plan cursor."))?,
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

    let start = start.min(snapshot.ops.len());
    let (end, est_bytes) = plan_page_bounds(&snapshot.ops, start, PLAN_PAGE_OPS, PLAN_PAGE_BYTES);
    let next = (end < snapshot.ops.len()).then_some(end as u64);
    let mut out = Vec::with_capacity(est_bytes);
    write_plan_page(&mut out, &snapshot.header, &snapshot.ops[start..end], next)
        .map_err(Refusal::failed)?;
    Ok(octet_stream(out))
}

pub(super) fn plan_page_bounds(
    ops: &[coversync_protocol::Op],
    start: usize,
    max_ops: usize,
    max_bytes: usize,
) -> (usize, usize) {
    let mut end = start;
    let mut est_bytes = 128usize;
    while end < ops.len() && end - start < max_ops {
        let op = &ops[end];
        let from_len = match op {
            coversync_protocol::Op::Move { from, .. } => from.len(),
            _ => 0,
        };
        let bytes = 48 + op.path().len() + from_len;
        if end > start && est_bytes + bytes > max_bytes {
            break;
        }
        est_bytes += bytes;
        end += 1;
    }
    (end, est_bytes)
}

/// Open a target file for streaming inside `/pull`, holding `state.moving`
/// only long enough to open the fd.
async fn open_pull_source(
    state: &Shared,
    device: i64,
    target: &Arc<Target>,
    hash_hex: &str,
) -> Answer<Option<(File, u64)>> {
    let s = state.clone();
    let t = target.clone();
    let h = hash_hex.to_string();
    let moving = state.moving.read().await;
    let opened = blocking(move || {
        let Some(source) = t.source(&h) else {
            return Ok(None);
        };
        let (Source::Library { path, size, .. } | Source::Made { path, size }) = source;
        if let Some(file) = source_file(&t, &h) {
            return Ok(Some((file, *size)));
        }
        match source {
            Source::Library { .. } => {
                if File::open(path).map_or_else(|e| is_gone(&e), |_| true) {
                    crate::spawn_scan(s.clone());
                }
            }
            Source::Made { .. } => s.sync.forget(device),
        }
        Ok(None)
    })
    .await?;
    drop(moving);
    Ok(opened)
}

/// `POST /api/sync/embedded_v1/sessions/{s}/pull`: stream multiple files back
/// to back over a single HTTP response with compact binary framing.
async fn pull(
    State(state): State<Shared>,
    Extension(access): Extension<Access>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Answer {
    let device = device(&access)?;
    let items = read_pull_request(&body).map_err(|e| bad(format!("Invalid pull request: {e}")))?;
    state.sync.sessions.with(&id, device, |_| ())?;
    let changes = state.sync.changes.subscribe();
    let s = state.clone();
    let current = blocking(move || Ok(target(&s, device)?)).await?;

    enum PullState {
        Magic,
        NextItem,
        Streaming {
            file: tokio::fs::File,
            remaining: u64,
        },
        Done,
    }

    struct PullStream {
        state: Shared,
        device: i64,
        session_id: String,
        target: Arc<Target>,
        changes: tokio::sync::watch::Receiver<u64>,
        items: std::vec::IntoIter<coversync_protocol::embedded::PullRequestItem>,
        phase: PullState,
    }

    let runner = PullStream {
        state: state.clone(),
        device,
        session_id: id,
        target: current,
        changes,
        items: items.into_iter(),
        phase: PullState::Magic,
    };

    let body_stream = stream::unfold(runner, |mut r| async move {
        match std::mem::replace(&mut r.phase, PullState::Done) {
            PullState::Magic => {
                r.phase = PullState::NextItem;
                Some((
                    Ok::<Bytes, io::Error>(Bytes::from_static(PULL_RES_MAGIC)),
                    r,
                ))
            }
            PullState::NextItem => {
                r.state
                    .sync
                    .sessions
                    .with(&r.session_id, r.device, |_| ())
                    .ok()?;
                let Some(item) = r.items.next() else {
                    r.phase = PullState::Done;
                    return Some((Ok(Bytes::from_static(&[PULL_STATUS_END])), r));
                };
                if r.changes.has_changed().unwrap_or(false) {
                    r.changes.mark_unchanged();
                    let s = r.state.clone();
                    let device = r.device;
                    match blocking(move || Ok(target(&s, device)?)).await {
                        Ok(current) => r.target = current,
                        Err(e) => return Some((Err(io::Error::other(e.2)), r)),
                    }
                }
                let hash_hex = encode_hex_hash(&item.hash);
                match open_pull_source(&r.state, r.device, &r.target, &hash_hex).await {
                    Ok(Some((mut std_file, size))) => {
                        let (status, actual_offset, remaining) = if item.offset <= size {
                            (PULL_STATUS_OK, item.offset, size - item.offset)
                        } else {
                            (PULL_STATUS_RESET_OFFSET, 0, size)
                        };
                        if actual_offset > 0
                            && let Err(e) = std_file.seek(SeekFrom::Start(actual_offset))
                        {
                            return Some((Err(e), r));
                        }
                        let mut hdr = [0u8; 9];
                        hdr[0] = status;
                        hdr[1..9].copy_from_slice(&remaining.to_le_bytes());
                        if remaining > 0 {
                            r.phase = PullState::Streaming {
                                file: tokio::fs::File::from_std(std_file),
                                remaining,
                            };
                        } else {
                            r.phase = PullState::NextItem;
                        }
                        Some((Ok(Bytes::copy_from_slice(&hdr)), r))
                    }
                    Ok(None) => {
                        let mut hdr = [0u8; 9];
                        hdr[0] = PULL_STATUS_GONE;
                        r.phase = PullState::NextItem;
                        Some((Ok(Bytes::copy_from_slice(&hdr)), r))
                    }
                    Err(refusal) => Some((Err(io::Error::other(refusal.2)), r)),
                }
            }
            PullState::Streaming {
                mut file,
                remaining,
            } => {
                let to_read = remaining.min(PULL_READ_CHUNK as u64) as usize;
                let mut buf = vec![0u8; to_read];
                match file.read(&mut buf).await {
                    Ok(0) => Some((
                        Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            "source file truncated during pull",
                        )),
                        r,
                    )),
                    Ok(n) => {
                        buf.truncate(n);
                        let left = remaining - n as u64;
                        if left > 0 {
                            r.phase = PullState::Streaming {
                                file,
                                remaining: left,
                            };
                        } else {
                            r.phase = PullState::NextItem;
                        }
                        Some((Ok(Bytes::from(buf)), r))
                    }
                    Err(e) => Some((Err(e), r)),
                }
            }
            PullState::Done => None,
        }
    });

    let ended = crate::events::signed_out(state, headers, move |a| a.device == Some(device));
    Ok(streaming_octet_response(Body::from_stream(
        body_stream.take_until(ended),
    )))
}

/// `POST /api/sync/embedded_v1/sessions/{s}/invalidate`: mark locally verified
/// missing/corrupted paths for re-download without a full reconcile.
async fn invalidate(
    State(state): State<Shared>,
    Extension(access): Extension<Access>,
    Path(id): Path<String>,
    Json(req): Json<InvalidateRequest>,
) -> Answer<Json<InvalidateReply>> {
    let device = device(&access)?;
    for (path, _) in &req.paths {
        if !valid_path(path) {
            return Err(bad(format!("Invalid path to invalidate: {path:?}")));
        }
    }
    state.sync.sessions.with(&id, device, |s| {
        s.plan = None;
    })?;
    let s = state.clone();
    let paths = req.paths;
    let invalidated = blocking(move || Ok(s.sync.store.invalidate_paths(device, &paths)?)).await?;
    if invalidated > 0 {
        state.sync.changed();
        state.events.publish(Notice::DeviceSync { device });
    }
    Ok(Json(InvalidateReply { invalidated }))
}

/// `GET /api/sync/embedded_v1/verify`: O(1)-RAM binary stream of the device's
/// expected inventory `(path, size, raw_blake3)` straight from SQLite.
async fn verify(
    State(state): State<Shared>,
    Extension(access): Extension<Access>,
    headers: HeaderMap,
) -> Answer {
    let device = device(&access)?;
    let ended =
        crate::events::signed_out(state.clone(), headers, move |a| a.device == Some(device));
    let s = state.clone();
    let totals = blocking(move || Ok(s.sync.store.inventory_totals(device)?)).await?;

    struct VerifyStream {
        state: Shared,
        device: i64,
        totals: coversync_protocol::Count,
        after: Option<String>,
        sent_header: bool,
        done: bool,
    }

    let runner = VerifyStream {
        state,
        device,
        totals,
        after: None,
        sent_header: false,
        done: false,
    };

    let body_stream = stream::unfold(runner, |mut r| async move {
        if r.done {
            return None;
        }
        let mut buf = Vec::with_capacity(64 * 1024);
        if !r.sent_header {
            r.sent_header = true;
            if let Err(e) = write_verify_header(
                &mut buf,
                coversync_protocol::embedded::VerifyHeader {
                    total_files: r.totals.files,
                    total_bytes: r.totals.bytes,
                },
            ) {
                r.done = true;
                return Some((Err(e), r));
            }
        }
        let s = r.state.clone();
        let dev = r.device;
        let after = r.after.clone();
        let page = tokio::task::spawn_blocking(move || {
            s.sync
                .store
                .inventory_page(dev, after.as_deref(), VERIFY_PAGE_ROWS)
        })
        .await;
        let rows = match page {
            Ok(Ok(rows)) => rows,
            Ok(Err(e)) => {
                r.done = true;
                return Some((Err(io::Error::other(e)), r));
            }
            Err(e) => {
                r.done = true;
                return Some((Err(io::Error::other(e)), r));
            }
        };
        if rows.is_empty() {
            r.done = true;
            if let Err(e) = write_verify_end(&mut buf) {
                return Some((Err(e), r));
            }
            return Some((Ok(Bytes::from(buf)), r));
        }
        let last_path = rows.last().map(|(p, _)| p.clone());
        let more = rows.len() == VERIFY_PAGE_ROWS;
        for (path, held) in rows {
            if let Ok(raw_hash) = decode_hex_hash(&held.hash)
                && let Err(e) = write_verify_entry(&mut buf, &path, held.size, &raw_hash)
            {
                r.done = true;
                return Some((Err(e), r));
            }
        }
        if !more {
            r.done = true;
            if let Err(e) = write_verify_end(&mut buf) {
                return Some((Err(e), r));
            }
        } else {
            r.after = last_path;
        }
        Some((Ok::<Bytes, io::Error>(Bytes::from(buf)), r))
    });

    Ok(streaming_octet_response(Body::from_stream(
        body_stream.take_until(ended),
    )))
}
