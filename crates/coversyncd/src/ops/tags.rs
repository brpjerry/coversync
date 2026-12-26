//! Shared tag editing, dry-run validation + relocation preview, and batch
//! album updates.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::future::Future;
use std::path::Path as FsPath;

use axum::http::StatusCode;
use coversync_core::{Collection, TagEdit, relocate, rules, scan, tags};
use serde::Serialize;

use crate::Shared;
use crate::api::{
    ApiError, ApiResult, BaseTrack, TagConflict, TagWrite, TagWriteError, TagWriteResult, blocking,
    exclusively, write_tags_inner,
};

pub const MAX_BATCH_ALBUMS: usize = 50;

/// Expand unified `album_tags` + per-track `track_tags` (each keyed by catalog
/// or custom tag kind) into per-track `kinds` maps. Validates that every track
/// ID in `track_tags` belongs to `track_ids`.
pub fn expand_unified_kinds(
    track_ids: &[i64],
    album_tags: &HashMap<String, String>,
    track_tags: &HashMap<i64, HashMap<String, String>>,
) -> coversync_core::Result<HashMap<i64, HashMap<String, String>>> {
    if let Some(stray) = track_tags.keys().find(|t| !track_ids.contains(t)) {
        return Err(coversync_core::Error::Tags(format!(
            "Track {stray} isn't in this album."
        )));
    }
    let mut out: HashMap<i64, HashMap<String, String>> = HashMap::new();
    for &id in track_ids {
        let mut merged = album_tags.clone();
        if let Some(overrides) = track_tags.get(&id) {
            for (k, v) in overrides {
                merged.insert(k.clone(), v.clone());
            }
        }
        if !merged.is_empty() {
            out.insert(id, merged);
        }
    }
    Ok(out)
}

#[derive(Debug, Clone, Serialize)]
pub struct PlannedMove {
    pub from: String,
    pub to: String,
    pub companion: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct DryRunTagResult {
    pub album_id: String,
    pub version: String,
    pub files_to_write: usize,
    pub planned_moves: Vec<PlannedMove>,
}

pub fn format_plan_moves(root: &FsPath, plan: &relocate::Plan) -> Vec<PlannedMove> {
    let rel = |p: &FsPath| {
        p.strip_prefix(root)
            .map_or_else(|_| p.display().to_string(), |r| r.display().to_string())
    };
    let mut moves: Vec<PlannedMove> = plan
        .tracks
        .iter()
        .map(|m| PlannedMove {
            from: rel(&m.from),
            to: rel(&m.to),
            companion: false,
        })
        .collect();
    moves.extend(plan.companions.iter().map(|m| PlannedMove {
        from: rel(&m.from),
        to: rel(&m.to),
        companion: true,
    }));
    moves
}

/// Validate unified tag edits and compute exact relocation moves in memory
/// without modifying any files on disk.
pub async fn dry_run_album_tags(
    state: &Shared,
    id: String,
    version: String,
    base_tracks: Option<Vec<BaseTrack>>,
    album_tags: HashMap<String, String>,
    track_tags: HashMap<i64, HashMap<String, String>>,
) -> Result<DryRunTagResult, TagWriteError> {
    let checked = exclusively(state, move |s| {
        let current = match &base_tracks {
            Some(tracks) => {
                let pairs: Vec<(i64, String)> =
                    tracks.iter().map(|t| (t.id, t.rel_path.clone())).collect();
                match s.lib.album_of_tracks(&pairs)? {
                    Some(album) => s.lib.album(&album)?,
                    None => s.lib.album(&id)?,
                }
            }
            None => s.lib.album(&id)?,
        };
        if current
            .as_ref()
            .is_some_and(|d| d.album.collection == Collection::Inbox)
        {
            return Ok(Err(ApiError(
                StatusCode::FORBIDDEN,
                "Inbox files are read-only. Import the album to edit its Library copy.".into(),
            )
            .into()));
        }
        if current.as_ref().map(|d| d.version.as_str()) != Some(version.as_str()) {
            return Ok(Err(TagWriteError::Conflict(Box::new(TagConflict {
                error: "This album has changed since it was loaded, so nothing was saved.",
                album: current,
            }))));
        }
        let current = current.ok_or(coversync_core::Error::NotFound)?;
        let ids: Vec<i64> = current.tracks.iter().map(|t| t.id).collect();
        let kinds_map = expand_unified_kinds(&ids, &album_tags, &track_tags)?;
        let lib_setup = s.lib.library_setup()?;
        let custom = &lib_setup.rules.custom_tags;

        let mut edits: Vec<(i64, Vec<(String, String)>)> = Vec::new();
        for &track_id in &ids {
            if let Some(kmap) = kinds_map.get(&track_id) {
                let mut pairs: Vec<(String, String)> =
                    kmap.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
                pairs.sort();
                for (kind, value) in &pairs {
                    if !rules::is_known(kind, custom) {
                        return Err(coversync_core::Error::Invalid(format!(
                            "unknown tag kind '{kind}'"
                        )));
                    }
                    tags::validate_kind(kind, value)?;
                }
                if !pairs.is_empty() {
                    edits.push((track_id, pairs));
                }
            }
        }

        let _files = s.tag_files.read().unwrap_or_else(|e| e.into_inner());
        let empty_edit = TagEdit::default();
        for (track_id, pairs) in &edits {
            let (path, _) = s
                .lib
                .track_root(*track_id)?
                .ok_or(coversync_core::Error::NotFound)?;
            let refs: Vec<(&str, String)> =
                pairs.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
            tags::check_kinds_with_custom(&path, &empty_edit, &refs, custom).map_err(|e| {
                let name = path.file_name().unwrap_or_default().to_string_lossy();
                coversync_core::Error::Invalid(format!("{name}: {e}"))
            })?;
        }

        let template = lib_setup.template()?;
        let mut planned_moves = Vec::new();
        if let Some(root) = s.lib.library_folder()? {
            let mut placed = Vec::new();
            let mut pre_edit_dirs = BTreeSet::new();
            for &track_id in &ids {
                let (path, _) = s
                    .lib
                    .track_root(track_id)?
                    .ok_or(coversync_core::Error::NotFound)?;
                let ext = path
                    .extension()
                    .map(|e| e.to_string_lossy().into_owned())
                    .unwrap_or_default();
                let mut values = tags::read_kinds_with_custom(&path, false, custom)?.values;
                if let Ok(dest) = template.render(&values, &ext) {
                    pre_edit_dirs.insert(scan::album_dir(&dest));
                }
                if let Some(kmap) = kinds_map.get(&track_id) {
                    for (k, v) in kmap {
                        let trimmed = v.trim();
                        if trimmed.is_empty() {
                            values.remove(k);
                        } else {
                            values.insert(k.clone(), trimmed.to_string());
                        }
                    }
                }
                placed.push((path, values));
            }
            let plan = if edits.is_empty() || pre_edit_dirs.len() > 1 {
                relocate::plan_keeping_album(&template, &root, &placed, custom)
            } else {
                relocate::plan_with_custom(&template, &root, &placed, custom)
            }
            .map_err(|e| match e {
                coversync_core::Error::Invalid(m) => {
                    coversync_core::Error::Invalid(format!("{m} Nothing would be saved."))
                }
                e => e,
            })?;
            if !plan.is_empty() && !s.lib.library_stored()? {
                return Err(coversync_core::Error::Invalid(
                    "Moving files to match the folder structure requires the Library database (created on first import). Nothing would be saved.".into(),
                ));
            }
            planned_moves = format_plan_moves(&root, &plan);
        }

        Ok(Ok(DryRunTagResult {
            album_id: current.album.id,
            version: current.version,
            files_to_write: edits.len(),
            planned_moves,
        }))
    })
    .await;
    checked?
}

/// Write unified `album_tags` + `track_tags` to a Library album with mandatory
/// optimistic concurrency (`version`).
pub async fn update_album_tags(
    state: &Shared,
    id: String,
    version: String,
    base_tracks: Option<Vec<BaseTrack>>,
    album_tags: HashMap<String, String>,
    track_tags: HashMap<i64, HashMap<String, String>>,
) -> Result<TagWriteResult, TagWriteError> {
    // Resolve the album's track list to expand `album_tags` onto every track.
    // Note: if `version` is stale, `write_tags_inner` detects the conflict under
    // the jobs lock and returns the current album state without writing.
    let (track_ids, resolved_base_tracks) = {
        let id_c = id.clone();
        let version_c = version.clone();
        let base_c = base_tracks.as_ref().map(|v| {
            v.iter()
                .map(|t| (t.id, t.rel_path.clone()))
                .collect::<Vec<_>>()
        });
        blocking(state, move |s| {
            let current = match base_c {
                Some(pairs) => match s.lib.album_of_tracks(&pairs)? {
                    Some(album) => s.lib.album(&album)?,
                    None => s.lib.album(&id_c)?,
                },
                None => s.lib.album(&id_c)?,
            };
            Ok(current.filter(|d| d.version == version_c).map(|d| {
                let ids: Vec<i64> = d.tracks.iter().map(|t| t.id).collect();
                let base: Vec<BaseTrack> = d
                    .tracks
                    .iter()
                    .map(|t| BaseTrack {
                        id: t.id,
                        rel_path: t.rel_path.clone(),
                    })
                    .collect();
                (ids, base)
            }))
        })
        .await?
        .unwrap_or_default()
    };

    let kinds = if track_ids.is_empty() {
        HashMap::new()
    } else {
        expand_unified_kinds(&track_ids, &album_tags, &track_tags).map_err(ApiError::from)?
    };

    let body = TagWrite {
        album: TagEdit::default(),
        tracks: HashMap::new(),
        version: Some(version),
        base_tracks: base_tracks
            .or_else(|| (!resolved_base_tracks.is_empty()).then_some(resolved_base_tracks)),
        kinds,
    };
    write_tags_inner(state, id, body).await
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BatchItemStatus {
    Updated,
    WouldUpdate,
    Unchanged,
    Failed,
}

#[derive(Debug, Clone, Serialize)]
pub struct BatchAlbumOutcome {
    pub album_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub new_album_id: Option<String>,
    pub status: BatchItemStatus,
    pub files_written: usize,
    pub files_moved: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub planned_moves: Vec<PlannedMove>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    /// The save, to undo it.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub save_id: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct BatchUpdateResult {
    pub dry_run: bool,
    pub total: usize,
    pub updated: usize,
    pub unchanged: usize,
    pub failed: usize,
    pub results: Vec<BatchAlbumOutcome>,
}

/// Apply `album_tags` across up to `MAX_BATCH_ALBUMS` Library albums,
/// skipping albums that already match every requested tag value.
/// Runs inside a detached task so a dropped HTTP request does not abort an
/// in-flight batch partway through; sends per-album progress over `on_progress`.
pub async fn batch_update_albums_with_progress<F, Fut>(
    state: &Shared,
    album_ids: Vec<String>,
    album_tags: HashMap<String, String>,
    dry_run: bool,
    mut on_progress: F,
) -> ApiResult<BatchUpdateResult>
where
    F: FnMut(usize, usize, String) -> Fut,
    Fut: Future<Output = ()>,
{
    if album_tags.is_empty() {
        return Err(coversync_core::Error::Invalid(
            "Provide at least one tag in album_tags to update.".into(),
        )
        .into());
    }
    let mut seen = HashSet::new();
    let ids: Vec<String> = album_ids
        .into_iter()
        .filter(|id| seen.insert(id.clone()))
        .collect();
    if ids.is_empty() {
        return Err(coversync_core::Error::Invalid(
            "Provide at least one album_id in album_ids.".into(),
        )
        .into());
    }
    if ids.len() > MAX_BATCH_ALBUMS {
        return Err(coversync_core::Error::Invalid(format!(
            "At most {MAX_BATCH_ALBUMS} albums can be updated in a single batch (got {}).",
            ids.len()
        ))
        .into());
    }

    // Validate tag kinds upfront before touching any album.
    {
        let tags_check = album_tags.clone();
        blocking(state, move |s| {
            let custom = s.lib.library_setup()?.rules.custom_tags;
            for (kind, value) in &tags_check {
                if !rules::is_known(kind, &custom) {
                    return Err(coversync_core::Error::Invalid(format!(
                        "unknown tag kind '{kind}'"
                    )));
                }
                tags::validate_kind(kind, value)?;
            }
            Ok(())
        })
        .await?;
    }

    let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<(usize, usize, String)>();
    let state_bg = state.clone();
    let handle = tokio::spawn(async move {
        let state = &state_bg;
        let total = ids.len();
        let mut results = Vec::with_capacity(total);
        let mut updated = 0usize;
        let mut unchanged = 0usize;
        let mut failed = 0usize;

        for (idx, album_id) in ids.into_iter().enumerate() {
            let _ = tx.send((idx, total, album_id.clone()));
            let id_c = album_id.clone();
            let tags_c = album_tags.clone();
            let inspection = blocking(state, move |s| {
                let Some(detail) = s.lib.album(&id_c)? else {
                    return Ok(None);
                };
                if detail.album.collection == Collection::Inbox {
                    return Err(coversync_core::Error::ReadOnly(
                        "Inbox files are read-only. Import the album to edit its Library copy."
                            .into(),
                    ));
                }
                let lib_setup = s.lib.library_setup()?;
                let sep = &lib_setup.rules.separator;
                let custom = &lib_setup.rules.custom_tags;
                let mut already_matches = true;
                for t in &detail.tracks {
                    let (path, _) = s
                        .lib
                        .track_root(t.id)?
                        .ok_or(coversync_core::Error::NotFound)?;
                    let ft = tags::file_tags_with_custom(&path, sep, custom)?;
                    for (k, v) in &tags_c {
                        let want = v.trim();
                        let cur = ft.values.get(k).map(|s| s.trim()).unwrap_or("");
                        if cur != want {
                            already_matches = false;
                            break;
                        }
                    }
                    if !already_matches {
                        break;
                    }
                }
                Ok(Some((detail, already_matches)))
            })
            .await;

            let (detail, already_matches) = match inspection {
                Ok(Some(v)) => v,
                Ok(None) => {
                    failed += 1;
                    results.push(BatchAlbumOutcome {
                        album_id,
                        new_album_id: None,
                        status: BatchItemStatus::Failed,
                        files_written: 0,
                        files_moved: 0,
                        planned_moves: Vec::new(),
                        warning: None,
                        save_id: None,
                        error: Some("Album not found.".into()),
                    });
                    continue;
                }
                Err(ApiError(_, e)) => {
                    failed += 1;
                    results.push(BatchAlbumOutcome {
                        album_id,
                        new_album_id: None,
                        status: BatchItemStatus::Failed,
                        files_written: 0,
                        files_moved: 0,
                        planned_moves: Vec::new(),
                        warning: None,
                        save_id: None,
                        error: Some(e),
                    });
                    continue;
                }
            };

            if already_matches {
                unchanged += 1;
                results.push(BatchAlbumOutcome {
                    album_id,
                    new_album_id: None,
                    status: BatchItemStatus::Unchanged,
                    files_written: 0,
                    files_moved: 0,
                    planned_moves: Vec::new(),
                    warning: None,
                    save_id: None,
                    error: None,
                });
                continue;
            }

            let base_tracks: Vec<BaseTrack> = detail
                .tracks
                .iter()
                .map(|t| BaseTrack {
                    id: t.id,
                    rel_path: t.rel_path.clone(),
                })
                .collect();

            if dry_run {
                match dry_run_album_tags(
                    state,
                    album_id.clone(),
                    detail.version,
                    Some(base_tracks),
                    album_tags.clone(),
                    HashMap::new(),
                )
                .await
                {
                    Ok(dr) => {
                        updated += 1;
                        results.push(BatchAlbumOutcome {
                            album_id,
                            new_album_id: None,
                            status: BatchItemStatus::WouldUpdate,
                            files_written: dr.files_to_write,
                            files_moved: dr.planned_moves.len(),
                            planned_moves: dr.planned_moves,
                            warning: None,
                            save_id: None,
                            error: None,
                        });
                    }
                    Err(TagWriteError::Api(ApiError(_, e))) => {
                        failed += 1;
                        results.push(BatchAlbumOutcome {
                            album_id,
                            new_album_id: None,
                            status: BatchItemStatus::Failed,
                            files_written: 0,
                            files_moved: 0,
                            planned_moves: Vec::new(),
                            warning: None,
                            save_id: None,
                            error: Some(e),
                        });
                    }
                    Err(TagWriteError::Conflict(c)) => {
                        failed += 1;
                        results.push(BatchAlbumOutcome {
                            album_id,
                            new_album_id: None,
                            status: BatchItemStatus::Failed,
                            files_written: 0,
                            files_moved: 0,
                            planned_moves: Vec::new(),
                            warning: None,
                            save_id: None,
                            error: Some(c.error.into()),
                        });
                    }
                }
            } else {
                match update_album_tags(
                    state,
                    album_id.clone(),
                    detail.version,
                    Some(base_tracks),
                    album_tags.clone(),
                    HashMap::new(),
                )
                .await
                {
                    Ok(saved) => {
                        updated += 1;
                        let new_id = (saved.album_id != album_id).then_some(saved.album_id);
                        results.push(BatchAlbumOutcome {
                            album_id,
                            new_album_id: new_id,
                            status: BatchItemStatus::Updated,
                            files_written: saved.files_written,
                            files_moved: saved.files_moved,
                            planned_moves: Vec::new(),
                            warning: saved.warning,
                            save_id: saved.save_id,
                            error: None,
                        });
                    }
                    Err(TagWriteError::Api(ApiError(_, e))) => {
                        failed += 1;
                        results.push(BatchAlbumOutcome {
                            album_id,
                            new_album_id: None,
                            status: BatchItemStatus::Failed,
                            files_written: 0,
                            files_moved: 0,
                            planned_moves: Vec::new(),
                            warning: None,
                            save_id: None,
                            error: Some(e),
                        });
                    }
                    Err(TagWriteError::Conflict(c)) => {
                        failed += 1;
                        results.push(BatchAlbumOutcome {
                            album_id,
                            new_album_id: None,
                            status: BatchItemStatus::Failed,
                            files_written: 0,
                            files_moved: 0,
                            planned_moves: Vec::new(),
                            warning: None,
                            save_id: None,
                            error: Some(c.error.into()),
                        });
                    }
                }
            }
        }

        BatchUpdateResult {
            dry_run,
            total: results.len(),
            updated,
            unchanged,
            failed,
            results,
        }
    });

    while let Some((done, total, id)) = rx.recv().await {
        on_progress(done, total, id).await;
    }
    Ok(handle.await?)
}

#[cfg(test)]
pub async fn batch_update_albums(
    state: &Shared,
    album_ids: Vec<String>,
    album_tags: HashMap<String, String>,
    dry_run: bool,
) -> ApiResult<BatchUpdateResult> {
    batch_update_albums_with_progress(state, album_ids, album_tags, dry_run, |_, _, _| async {})
        .await
}
