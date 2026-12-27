//! The upload API: albums sent into the Inbox in resumable chunks.
//!
//! - `POST /api/uploads` starts one, from its folder name and each file's
//!   path and size, and answers with its id.
//! - `PUT /api/uploads/{id}/files/{index}?offset=N` writes the request body
//!   into file `index` from byte `N`. Chunks of any size, in any order,
//!   several at once.
//! - `GET /api/uploads/{id}` tells how far each file got, as the byte ranges
//!   written so far, to send the rest after a dropped connection. A chunk
//!   cut short keeps the bytes that arrived. An upload doesn't outlive a
//!   restart of coversyncd: it answers 404 then.
//! - `POST /api/uploads/{id}/finish` moves the files into the uploads folder
//!   and starts a scan, so the album shows up in the Inbox.
//!   `DELETE /api/uploads/{id}` cancels.
//! - `GET /api/uploads/albums?path=PATH` names the Inbox albums with files
//!   in the folder a finished upload went into, once a scan has found them:
//!   the albums it became.
//!
//! Uploads take no lock that other uploads, scans or imports wait on, and
//! never the jobs lock: chunks stream from the network to their file at
//! their offset, the disk writes overlapping the network reads.

use std::path::{Component, PathBuf};
use std::time::Duration;

use axum::Json;
use axum::Router;
use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use coversync_core::upload::{self, FileStatus, Finished, NewUpload, UploadStatus};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use crate::api::{ApiError, ApiResult, FolderStatus, blocking, folder_status};
use crate::{Shared, spawn_scan};

/// Bytes handed to the disk at a time.
const BUFFER: usize = 1 << 20;
/// Pieces of a chunk read from the network that may wait for the disk.
const QUEUED: usize = 16;
/// How often abandoned uploads are looked for.
const EXPIRE_EVERY: Duration = Duration::from_secs(60);

pub fn router() -> Router<Shared> {
    Router::new()
        .route(
            "/api/uploads",
            // Room for the paths of many files.
            get(info).post(start).layer(DefaultBodyLimit::max(8 << 20)),
        )
        .route("/api/uploads/albums", get(albums))
        .route("/api/uploads/{id}", get(status).delete(cancel))
        // The body streams to disk, bounded by the file's size, not
        // collected: no body limit applies.
        .route("/api/uploads/{id}/files/{index}", put(chunk))
        .route("/api/uploads/{id}/finish", post(finish))
}

#[derive(Serialize)]
struct UploadsInfo {
    /// Where uploads go, as coversyncd sees it; null without an Inbox folder.
    folder: Option<FolderStatus>,
    chunk_size: u64,
    /// The file extensions uploads take.
    extensions: Vec<&'static str>,
}

async fn info(State(state): State<Shared>) -> ApiResult<Json<UploadsInfo>> {
    blocking(&state, |s| {
        Ok(UploadsInfo {
            folder: s
                .uploads
                .folder()
                .map(|f| folder_status(&f.display().to_string())),
            chunk_size: upload::CHUNK_SIZE,
            extensions: upload::extensions(),
        })
    })
    .await
    .map(Json)
}

async fn start(
    State(state): State<Shared>,
    Json(new): Json<NewUpload>,
) -> ApiResult<(StatusCode, Json<UploadStatus>)> {
    let upload = blocking(&state, move |s| s.uploads.start(new)).await?;
    tracing::info!(upload = upload.id(), "upload started");
    Ok((StatusCode::CREATED, Json(upload.status())))
}

async fn status(
    State(state): State<Shared>,
    Path(id): Path<String>,
) -> ApiResult<Json<UploadStatus>> {
    Ok(Json(state.uploads.get(&id)?.status()))
}

#[derive(Deserialize)]
struct AlbumsQuery {
    /// Where an upload went, as finishing answered: it stays that folder
    /// after the uploads folder changes.
    path: PathBuf,
}

#[derive(Serialize)]
struct AlbumsResponse {
    albums: Vec<String>,
}

/// The Inbox albums with files in the folder a finished upload went into, as
/// the last scan found them.
async fn albums(
    State(state): State<Shared>,
    Query(q): Query<AlbumsQuery>,
) -> ApiResult<Json<AlbumsResponse>> {
    blocking(&state, move |s| {
        let dir = q.path;
        if !dir.is_absolute() || dir.components().any(|c| c == Component::ParentDir) {
            return Err(coversync_core::Error::Invalid(format!(
                "\"{}\" isn't a valid upload path (expected an absolute path without '..').",
                dir.display()
            )));
        }
        // As the scan found it: links followed.
        let dir = dir.canonicalize().unwrap_or(dir);
        Ok(AlbumsResponse {
            albums: s.lib.inbox_albums_under(&dir)?,
        })
    })
    .await
    .map(Json)
}

#[derive(Deserialize)]
struct ChunkQuery {
    offset: u64,
}

/// Write one chunk: the body, from `offset`. What arrived before the connection
/// broke is kept.
async fn chunk(
    State(state): State<Shared>,
    Path((id, index)): Path<(String, usize)>,
    Query(q): Query<ChunkQuery>,
    body: Body,
) -> ApiResult<Json<FileStatus>> {
    let upload = state.uploads.get(&id)?;
    let (pieces, mut arrived) = mpsc::channel::<Bytes>(QUEUED);
    let writer = tokio::task::spawn_blocking(move || {
        let mut w = upload.writer(index, q.offset)?;
        let mut buf = Vec::with_capacity(BUFFER);
        while let Some(piece) = arrived.blocking_recv() {
            let mut piece = &piece[..];
            while !piece.is_empty() {
                let n = (BUFFER - buf.len()).min(piece.len());
                buf.extend_from_slice(&piece[..n]);
                piece = &piece[n..];
                if buf.len() == BUFFER {
                    w.write(&buf)?;
                    buf.clear();
                }
            }
        }
        if !buf.is_empty() {
            w.write(&buf)?;
        }
        w.close()
    });
    let mut cut = None;
    let mut body = body.into_data_stream();
    while let Some(piece) = body.next().await {
        match piece {
            Ok(piece) => {
                if pieces.send(piece).await.is_err() {
                    // The writer stopped; its error says why.
                    break;
                }
            }
            Err(e) => {
                cut = Some(e);
                break;
            }
        }
    }
    drop(pieces);
    let written = writer.await??;
    if let Some(e) = cut {
        // Nobody is left to read this.
        tracing::debug!(upload = id, index, "chunk cut short: {e}");
        return Err(ApiError(
            StatusCode::BAD_REQUEST,
            "Upload chunk was interrupted. Check upload status and resend the remaining bytes."
                .into(),
        ));
    }
    Ok(Json(written))
}

/// Finish an upload, then scan. That goes on even if the client hangs up,
/// so the album still appears; asking again gives the same answer.
async fn finish(State(state): State<Shared>, Path(id): Path<String>) -> ApiResult<Json<Finished>> {
    let task = tokio::spawn(async move {
        let done = blocking(&state, move |s| s.uploads.finish(&id)).await?;
        spawn_scan(state);
        tracing::info!(path = done.path, "upload finished");
        Ok(done)
    });
    task.await?.map(Json)
}

async fn cancel(State(state): State<Shared>, Path(id): Path<String>) -> ApiResult<StatusCode> {
    blocking(&state, move |s| s.uploads.cancel(&id)).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Remove abandoned uploads.
pub async fn housekeeping(state: Shared) {
    let mut tick = tokio::time::interval(EXPIRE_EVERY);
    loop {
        tick.tick().await;
        let s = state.clone();
        let _ = tokio::task::spawn_blocking(move || s.uploads.expire(coversync_core::now())).await;
    }
}

/// Follow Inbox setup to the uploads folder. Uploads into the one it was
/// are cancelled.
pub fn follow_folder(state: &crate::AppState) {
    let folder = match state.lib.inbox_setup() {
        Ok(setup) => setup.uploads_folder(),
        Err(e) => {
            tracing::error!("couldn't read the uploads folder's setting: {e}");
            return;
        }
    };
    let cancelled = state.uploads.set_folder(folder.clone());
    if cancelled > 0 {
        tracing::info!(
            cancelled,
            "uploads folder changed; in-progress uploads were canceled"
        );
    }
    tracing::debug!(folder = ?folder, "uploads folder");
}

#[cfg(test)]
mod tests;
