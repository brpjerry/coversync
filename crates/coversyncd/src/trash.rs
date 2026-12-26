//! Deleting albums (`POST /api/albums/delete`, see `coversync_core::trash`),
//! and emptying the trash folder of those kept their days, along with the
//! saves kept as long to be undone (see `ops::saves`).

use std::path::{Path, PathBuf};
use std::time::Duration;

use axum::Json;
use axum::extract::State;
use coversync_core::inbox::resolved;
use coversync_core::scan::{self, Progress};
use coversync_core::trash::{self, Deleted};
use coversync_core::{InboxSetup, upload};
use serde::{Deserialize, Serialize};

use crate::Shared;
use crate::api::{ApiResult, exclusively, moves_put_back};
use crate::events::Notice;

/// How often the trash folder is emptied of albums kept their days.
const EMPTY_EVERY: Duration = Duration::from_secs(60 * 60);

#[derive(Deserialize)]
pub struct DeleteRequest {
    /// The albums' ids, from the Inbox or the Library.
    albums: Vec<String>,
}

#[derive(Serialize)]
pub struct NotDeleted {
    pub album_id: String,
    pub error: String,
}

#[derive(Serialize)]
pub struct DeleteResult {
    pub deleted: Vec<Deleted>,
    /// Albums that weren't, or not whole, and why.
    pub failed: Vec<NotDeleted>,
}

/// Outcome returned to callers (like MCP) that also want trash metadata.
#[derive(Serialize)]
pub struct DeleteOutcome {
    pub trashed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trash_days: Option<u32>,
    pub deleted: Vec<Deleted>,
    pub failed: Vec<NotDeleted>,
}

/// The folders deleting never takes with an album, nor leaves out once
/// empty, as the index has them: the Inbox, uploads, Library and trash
/// folders.
fn kept_folders(s: &crate::AppState, setup: &InboxSetup) -> coversync_core::Result<Vec<PathBuf>> {
    let library = s.lib.library_setup()?.folder;
    let mut keep: Vec<PathBuf> = [
        setup.folder.as_deref(),
        library.as_deref(),
        setup.trash.as_deref(),
    ]
    .into_iter()
    .flatten()
    .map(Path::new)
    .chain(setup.uploads_folder().as_deref())
    .map(resolved)
    .collect();
    keep.extend(s.lib.library_folder()?);
    Ok(keep)
}

/// Delete albums, one after another: into the trash folder set in Inbox
/// setup, or outright without one. Runs exclusively with scans, imports
/// and tag writes. Albums that can't be deleted are listed with why; when
/// none could, the first one's error is the answer.
pub async fn delete(
    State(state): State<Shared>,
    Json(req): Json<DeleteRequest>,
) -> ApiResult<Json<DeleteResult>> {
    let outcome = delete_albums(&state, req.albums, true).await?;
    Ok(Json(DeleteResult {
        deleted: outcome.deleted,
        failed: outcome.failed,
    }))
}

/// Shared deletion helper. When `allow_permanent` is false and no trash folder
/// is configured in Inbox setup, refuses before modifying anything.
pub async fn delete_albums(
    state: &Shared,
    albums: Vec<String>,
    allow_permanent: bool,
) -> ApiResult<DeleteOutcome> {
    exclusively(state, move |s| {
        // The albums' files are where the index says: none left part way
        // by a save that stopped (as an import makes sure).
        if !s.lib.recorded_moves()?.is_empty() {
            let _files = s.tag_files.write().unwrap_or_else(|e| e.into_inner());
            moves_put_back(s, "deleted")?;
        }
        let setup = s.lib.inbox_setup()?;
        let trash = setup.trash.as_deref().map(Path::new);
        if trash.is_none() && !allow_permanent {
            return Err(coversync_core::Error::Invalid(
                "No trash folder is configured in Inbox setup, so deleting albums would be permanent. Pass confirm_permanent: true to delete permanently, or configure a trash folder first.".into(),
            ));
        }
        let trashed = trash.is_some();
        let trash_days = trashed.then_some(setup.trash_days);
        let keep = kept_folders(s, &setup)?;
        let now = upload::now();
        let mut ids = albums;
        let mut seen = std::collections::HashSet::new();
        ids.retain(|id| seen.insert(id.clone()));
        let mut deleted = Vec::new();
        let mut failed = Vec::new();
        let mut first_error = None;
        for id in ids {
            match trash::delete_album(&s.lib, &id, trash, &keep, now) {
                Ok(d) => {
                    s.identify.forget(&id);
                    deleted.push(d);
                }
                Err(e) => {
                    tracing::warn!(album = id, "album not deleted: {e}");
                    failed.push(NotDeleted {
                        album_id: id,
                        error: e.to_string(),
                    });
                    first_error.get_or_insert(e);
                }
            }
        }
        if !failed.is_empty() {
            // What's left of an album may have lost the file its cover came
            // from: refreshed before clients hear of it and reload.
            if let Err(e) = scan::refresh_covers(&s.lib, &s.covers, &Progress::default()) {
                tracing::warn!("covers not refreshed after a failed delete: {e}");
            }
        }
        // Clients reload them; one that failed may have lost some files.
        let changed: Vec<String> = deleted
            .iter()
            .map(|d| d.album_id.clone())
            .chain(failed.iter().map(|f| f.album_id.clone()))
            .collect();
        if !changed.is_empty() {
            s.events.publish(Notice::Deleted { album_ids: changed });
        }
        match first_error {
            Some(e) if deleted.is_empty() => Err(e),
            _ => Ok(DeleteOutcome {
                trashed,
                trash_days,
                deleted,
                failed,
            }),
        }
    })
    .await
}

/// Empty the trash folder set in Inbox setup of the albums kept their days.
fn empty_trash(s: &crate::AppState) {
    let Ok(setup) = s.lib.inbox_setup() else {
        return;
    };
    let Some(folder) = setup.trash else {
        return;
    };
    match trash::empty(Path::new(&folder), setup.trash_days, upload::now()) {
        Ok(emptied) if emptied.is_empty() => {}
        Ok(emptied) => {
            tracing::info!(
                emptied = emptied.len(),
                folder,
                "albums emptied from the trash folder"
            );
            if let Err(e) = s.lib.forget_trashed(&emptied) {
                tracing::warn!("couldn't forget the originals emptied from the trash folder: {e}");
            }
        }
        Err(e) => tracing::warn!(folder, "couldn't empty the trash folder: {e}"),
    }
}

/// Forget the tag saves kept their days: they can't be undone any more.
fn forget_saves(s: &crate::AppState) {
    let forgotten = s.lib.inbox_setup().and_then(|setup| {
        let days = i64::from(setup.trash_days);
        s.lib
            .forget_saves_before(upload::now() - days * 24 * 60 * 60)
    });
    if let Err(e) = forgotten {
        tracing::warn!("couldn't forget old saves: {e}");
    }
}

/// Empty the trash folder now, and every [`EMPTY_EVERY`] after.
pub async fn housekeeping(state: Shared) {
    let mut tick = tokio::time::interval(EMPTY_EVERY);
    // A machine waking from sleep empties once, not once an hour missed.
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tick.tick().await;
        // Not while an undo takes an import's originals from there.
        let _jobs = state.jobs.lock().await;
        let s = state.clone();
        let _ = tokio::task::spawn_blocking(move || {
            empty_trash(&s);
            forget_saves(&s);
        })
        .await;
    }
}
