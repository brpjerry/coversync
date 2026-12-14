//! Shared maintenance operations: restructure preview/apply and guarded album
//! deletion.

#![allow(dead_code)] // MCP-03 wires these entrypoints.

use std::path::Path as FsPath;

use coversync_core::{Collection, relocate, tags};
use serde::Serialize;

use crate::Shared;
use crate::api::{ApiResult, Restructured, Unmoved, blocking, moves_put_back, restructure_all};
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
    let _jobs = state.jobs.lock().await;
    blocking(state, |s| {
        let root = s
            .lib
            .library_folder()?
            .filter(|root| root.is_dir())
            .ok_or_else(|| {
                coversync_core::Error::Invalid("The Library folder isn't available.".into())
            })?;
        if !s.lib.recorded_moves()?.is_empty() {
            let _files = s.tag_files.write().unwrap_or_else(|e| e.into_inner());
            moves_put_back(s, "checked")?;
        }
        let lib_setup = s.lib.library_setup()?;
        let template = lib_setup.template()?;
        let custom = &lib_setup.rules.custom_tags;
        let splitter = coversync_core::split::Splitter::default();
        let mut albums = Vec::new();
        let mut blocked = Vec::new();
        for album in s
            .lib
            .albums(Collection::Library, &[], &[], &splitter, &[], None)?
        {
            let Some(detail) = s.lib.album(&album.id)? else {
                continue;
            };
            let placed = detail
                .tracks
                .iter()
                .map(|t| {
                    let (path, _) = s
                        .lib
                        .track_root(t.id)?
                        .ok_or(coversync_core::Error::NotFound)?;
                    let values = tags::read_kinds_with_custom(&path, false, custom)?.values;
                    Ok((path, values))
                })
                .collect::<coversync_core::Result<Vec<_>>>();
            let dir = FsPath::new(&detail.dir)
                .strip_prefix(&root)
                .map_or_else(|_| detail.dir.clone(), |d| d.display().to_string());
            match placed
                .and_then(|placed| relocate::plan_keeping_album(&template, &root, &placed, custom))
            {
                Ok(plan) if plan.is_empty() => {}
                Ok(plan) => {
                    let all_moves = format_plan_moves(&root, &plan);
                    let moves_count = all_moves.len();
                    let sample_moves = all_moves.into_iter().take(5).collect();
                    albums.push(MisplacedAlbumPreview {
                        album_id: detail.album.id,
                        title: detail.album.title,
                        current_dir: dir,
                        moves_count,
                        sample_moves,
                    });
                }
                Err(e) => blocked.push(Unmoved {
                    title: detail.album.title,
                    dir,
                    error: e.to_string(),
                }),
            }
        }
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
