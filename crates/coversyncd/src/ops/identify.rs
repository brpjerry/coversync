//! Awaitable wrappers for Smart suggestions identification, MusicBrainz cover
//! art, and library rescans with streaming progress callbacks.

#![allow(dead_code)] // MCP-02/03 wires these entrypoints.

use std::future::Future;
use std::time::Duration;

use coversync_core::{ScanProgress, art, identify::Stage};
use tokio::sync::broadcast::error::RecvError;

use crate::api::{ApiResult, blocking};
use crate::events::Notice;
use crate::suggest::{self, IdentifyRequest, MbArt, Snapshot};
use crate::{Shared, spawn_scan};

pub const DEFAULT_IDENTIFY_TIMEOUT_SECS: u64 = 60;
pub const MAX_IDENTIFY_TIMEOUT_SECS: u64 = 120;
pub const DEFAULT_RESCAN_TIMEOUT_SECS: u64 = 120;
pub const MAX_RESCAN_TIMEOUT_SECS: u64 = 300;

/// Start or reuse an identification job and await completion up to `timeout`,
/// awaiting `on_progress` on each running step transition so progress frames
/// are delivered strictly in order before the final result returns.
pub async fn identify_and_wait<F, Fut>(
    state: &Shared,
    req: IdentifyRequest,
    timeout: Duration,
    mut on_progress: F,
) -> ApiResult<Snapshot>
where
    F: FnMut(Stage, u32, u32) -> Fut,
    Fut: Future<Output = ()>,
{
    let (initial, rx) = suggest::start_job(state, req)?;
    let Some(mut rx) = rx else {
        return Ok(initial);
    };
    let deadline = tokio::time::Instant::now() + timeout;
    loop {
        let current = rx.borrow_and_update().clone();
        match current {
            Snapshot::Done { .. } | Snapshot::Failed { .. } => return Ok(current),
            Snapshot::Running { stage, done, total } => {
                on_progress(stage, done, total).await;
            }
        }
        match tokio::time::timeout_at(deadline, rx.changed()).await {
            Ok(Ok(())) => continue,
            Ok(Err(_)) => {
                return Err(coversync_core::Error::Conflict(
                    "This lookup was replaced by a newer one, or the album left the Inbox.".into(),
                )
                .into());
            }
            Err(_) => {
                return Err(coversync_core::Error::Invalid(format!(
                    "Identification timed out after {} seconds (still running in the background; ask again without refresh or fresh to wait for it).",
                    timeout.as_secs()
                ))
                .into());
            }
        }
    }
}

/// MusicBrainz cover art metadata + raw image bytes and MIME type.
pub struct MbCoverBytes {
    pub meta: MbArt,
    pub mime_type: &'static str,
    pub bytes: Vec<u8>,
}

pub async fn fetch_mb_cover_bytes(
    state: &Shared,
    release_id: String,
    group_id: Option<String>,
    front: bool,
) -> ApiResult<Option<MbCoverBytes>> {
    blocking(state, move |s| {
        let Some((meta, path)) =
            suggest::fetch_or_cached_art(s, &release_id, group_id.as_deref(), front)?
        else {
            return Ok(None);
        };
        let bytes = std::fs::read(&path)?;
        let mime_type = art::media_type(&bytes);
        Ok(Some(MbCoverBytes {
            meta,
            mime_type,
            bytes,
        }))
    })
    .await
}

/// Trigger a rescan; when `wait` is true, forward scan progress notices until
/// `ScanFinished` (or `timeout`).
pub async fn rescan_and_wait<F, Fut>(
    state: &Shared,
    wait: bool,
    timeout: Duration,
    mut on_progress: F,
) -> ApiResult<ScanProgress>
where
    F: FnMut(ScanProgress) -> Fut,
    Fut: Future<Output = ()>,
{
    if !wait {
        spawn_scan(state.clone());
        let current = state
            .progress
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        return Ok(current);
    }
    let deadline = tokio::time::Instant::now() + timeout;
    // A scan under way tells of its end before it lets go of the jobs lock:
    // subscribed with the lock held, the next ScanFinished heard is the
    // requested scan's. Run in a task of its own so the scan is still queued
    // even if the caller disconnects or times out.
    let s = state.clone();
    let asked = tokio::spawn(async move {
        let _idle = s.jobs.lock().await;
        let rx = s.events.subscribe();
        spawn_scan(s.clone());
        rx
    });
    let mut rx = match tokio::time::timeout_at(deadline, asked).await {
        Ok(rx) => rx?,
        Err(_) => {
            return Err(coversync_core::Error::Invalid(format!(
                "Rescan timed out after {} seconds (still queued in the background).",
                timeout.as_secs()
            ))
            .into());
        }
    };
    loop {
        match tokio::time::timeout_at(deadline, rx.recv()).await {
            Ok(Ok(Notice::Scan(p))) => on_progress(p).await,
            Ok(Ok(Notice::ScanFinished(p))) => return Ok(p),
            Ok(Ok(_)) => continue,
            Ok(Err(RecvError::Lagged(_))) => {
                let current = state
                    .progress
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                if !current.running {
                    return Ok(current);
                }
            }
            Ok(Err(RecvError::Closed)) => {
                let current = state
                    .progress
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .clone();
                return Ok(current);
            }
            Err(_) => {
                return Err(coversync_core::Error::Invalid(format!(
                    "Rescan timed out after {} seconds (still running in the background).",
                    timeout.as_secs()
                ))
                .into());
            }
        }
    }
}
