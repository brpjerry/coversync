//! Shared maintenance operations: restructure preview/apply and guarded album
//! deletion.

#![allow(dead_code)] // MCP-03 wires these entrypoints.

use serde::Serialize;

use crate::Shared;
use crate::api::{ApiResult, Restructured, Unmoved, exclusively, misplaced, restructure_all};
use crate::ops::tags::{PlannedMove, format_plan_moves};
use crate::trash::{self, DeleteOutcome};

#[derive(Debug, Clone, Serialize)]
pub struct MisplacedAlbumPreview {
    pub album_id: String,
    pub title: String,
    pub current_dir: String,
    pub moves_count: usize,
    pub sample_moves: Vec<PlannedMove>,
}

#[derive(Debug, Clone, Serialize)]
pub struct RestructurePreview {
    pub misplaced_count: usize,
    pub albums: Vec<MisplacedAlbumPreview>,
    pub blocked: Vec<Unmoved>,
}

/// Preview which Library albums do not match the current folder structure and
/// which albums are blocked from moving, without modifying any files on disk.
pub async fn preview_restructure(state: &Shared) -> ApiResult<RestructurePreview> {
    exclusively(state, |s| {
        let (found, blocked) = misplaced(s)?;
        let root = s.lib.library_folder()?.unwrap_or_default();
        let albums: Vec<_> = found
            .into_iter()
            .map(|(detail, current_dir, plan)| {
                let moves = format_plan_moves(&root, &plan);
                MisplacedAlbumPreview {
                    album_id: detail.album.id,
                    title: detail.album.title,
                    current_dir,
                    moves_count: moves.len(),
                    sample_moves: moves.into_iter().take(5).collect(),
                }
            })
            .collect();
        Ok(RestructurePreview {
            misplaced_count: albums.len(),
            albums,
            blocked,
        })
    })
    .await
}

/// Apply library restructuring (relocate all misplaced Library albums).
pub async fn apply_restructure(state: &Shared) -> ApiResult<Restructured> {
    tokio::spawn(restructure_all(state.clone())).await?
}

/// Delete albums using trash if configured; refuses permanent deletion unless
/// `confirm_permanent` is true.
pub async fn delete_albums(
    state: &Shared,
    album_ids: Vec<String>,
    confirm_permanent: bool,
) -> ApiResult<DeleteOutcome> {
    if album_ids.is_empty() {
        return Err(coversync_core::Error::Invalid(
            "Provide at least one album_id in album_ids.".into(),
        )
        .into());
    }
    trash::delete_albums(state, album_ids, confirm_permanent).await
}
