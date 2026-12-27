//! Shared tag editing, dry-run validation + relocation preview, and batch
//! album updates.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::Path as FsPath;

use coversync_core::{Collection, relocate, rules, tags};
use serde::Serialize;

use crate::Shared;
use crate::api::{
    ApiResult, TagWrite, TagWriteError, TagWriteResult, blocking, exclusively, find_edits, named,
    plan_moves, write_tags_inner,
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

/// Validate unified tag edits and compute the moves in memory without
/// modifying any files on disk. A cover listed may turn out not to move (see
/// [`relocate::apply`]).
pub async fn dry_run_album_tags(
    state: &Shared,
    id: String,
    version: String,
    album_tags: HashMap<String, String>,
    track_tags: HashMap<i64, HashMap<String, String>>,
) -> Result<DryRunTagResult, TagWriteError> {
    let body = TagWrite {
        version,
        base_tracks: None,
        album_kinds: album_tags,
        kinds: track_tags,
    };
    let checked = exclusively(state, move |s| {
        let (album, edits) = match find_edits(s, &id, &body)? {
            Ok(found) => found,
            Err(refused) => return Ok(Err(refused)),
        };
        let ids: Vec<i64> = album.tracks.iter().map(|t| t.id).collect();
        let lib_setup = s.lib.library_setup()?;
        let custom = &lib_setup.rules.custom_tags;
        let template = lib_setup.template()?;
        let root = s
            .lib
            .library_folder()?
            .ok_or(coversync_core::Error::NotFound)?;
        let mut edited = HashMap::new();
        for (track, kinds) in &edits {
            let path = s.lib.track_file(*track)?;
            let kinds: Vec<_> = kinds.iter().map(|(k, v)| (k.as_str(), v.clone())).collect();
            let values = tags::check_kinds(&path, &kinds, custom).map_err(|e| named(&path, e))?;
            edited.insert(*track, values);
        }
        let closing = "Nothing would be saved.";
        let plan = plan_moves(s, &template, &root, custom, &ids, edited, closing)?;
        Ok(Ok(DryRunTagResult {
            album_id: album.album.id,
            version: album.version,
            files_to_write: edits.len(),
            planned_moves: format_plan_moves(&root, &plan),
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
    album_tags: HashMap<String, String>,
    track_tags: HashMap<i64, HashMap<String, String>>,
) -> Result<TagWriteResult, TagWriteError> {
    let body = TagWrite {
        version,
        base_tracks: None,
        album_kinds: album_tags,
        kinds: track_tags,
    };
    write_tags_inner(state, id, body).await
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BatchItemStatus {
    Updated,
    WouldUpdate,
    Unchanged,
    #[default]
    Failed,
}

#[derive(Debug, Clone, Default, Serialize)]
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
/// Calls `on_progress` before each album. rmcp runs a tool call in a task of its
/// own, so a client that disconnects doesn't stop a batch part way.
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

    let total = ids.len();
    let mut results = Vec::with_capacity(total);
    for (done, album_id) in ids.into_iter().enumerate() {
        on_progress(done, total, album_id.clone()).await;
        let outcome = match update_batch_album(state, &album_id, &album_tags, dry_run).await {
            Ok(outcome) => outcome,
            Err(e) => BatchAlbumOutcome {
                error: Some(match e {
                    TagWriteError::Api(e) => e.1,
                    TagWriteError::Conflict(c) => c.error.into(),
                }),
                ..Default::default()
            },
        };
        results.push(BatchAlbumOutcome {
            album_id,
            ..outcome
        });
    }
    let count = |status| results.iter().filter(|r| r.status == status).count();
    Ok(BatchUpdateResult {
        dry_run,
        total,
        updated: count(BatchItemStatus::Updated) + count(BatchItemStatus::WouldUpdate),
        unchanged: count(BatchItemStatus::Unchanged),
        failed: count(BatchItemStatus::Failed),
        results,
    })
}

/// Give one album of a batch `album_tags`, unless its files have them already.
/// The caller fills in the outcome's `album_id`.
async fn update_batch_album(
    state: &Shared,
    album_id: &str,
    album_tags: &HashMap<String, String>,
    dry_run: bool,
) -> Result<BatchAlbumOutcome, TagWriteError> {
    let (id, tags) = (album_id.to_string(), album_tags.clone());
    let (version, unchanged) = blocking(state, move |s| {
        let detail = s
            .lib
            .album(&id)?
            .ok_or_else(|| coversync_core::Error::Invalid("Album not found.".into()))?;
        if detail.album.collection == Collection::Inbox {
            return Err(coversync_core::Error::ReadOnly(
                "Inbox files are read-only. Import the album to edit its Library copy.".into(),
            ));
        }
        let rules = s.lib.library_setup()?.rules;
        for t in &detail.tracks {
            let path = s.lib.track_file(t.id)?;
            let has = tags::file_tags(&path, &rules.separator, &rules.custom_tags)?;
            let differs = |(kind, value): (&String, &String)| {
                has.values.get(kind).map_or("", |v| v.trim()) != value.trim()
            };
            if tags.iter().any(differs) {
                return Ok((detail.version, false));
            }
        }
        Ok((detail.version, true))
    })
    .await?;
    if unchanged {
        return Ok(BatchAlbumOutcome {
            status: BatchItemStatus::Unchanged,
            ..Default::default()
        });
    }
    let (id, tags) = (album_id.to_string(), album_tags.clone());
    if dry_run {
        let plan = dry_run_album_tags(state, id, version, tags, HashMap::new()).await?;
        return Ok(BatchAlbumOutcome {
            status: BatchItemStatus::WouldUpdate,
            files_written: plan.files_to_write,
            files_moved: plan.planned_moves.len(),
            planned_moves: plan.planned_moves,
            ..Default::default()
        });
    }
    let saved = update_album_tags(state, id, version, tags, HashMap::new()).await?;
    Ok(BatchAlbumOutcome {
        new_album_id: Some(saved.album_id).filter(|new| new != album_id),
        status: BatchItemStatus::Updated,
        files_written: saved.files_written,
        files_moved: saved.files_moved,
        warning: saved.warning,
        save_id: saved.save_id,
        ..Default::default()
    })
}
