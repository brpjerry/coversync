//! Undoing tag saves, and moves to fit the folder structure, which are saves
//! that change no tags. A save is undone as it was made: the files as they
//! were are put in place and moved by `api::put_in_place`, so devices and
//! open pages see one more change to the album.

use std::path::PathBuf;

use coversync_core::{Error, kept, relocate, scan};
use serde::Serialize;

use crate::Shared;
use crate::api::{
    ApiResult, Placing, exclusively, moves_put_back, named, put_in_place, reclaim_copies,
    record_copy,
};

#[derive(Debug, Serialize)]
pub struct UndoneSave {
    pub save_id: i64,
    /// The album its tracks are in now (the first's).
    pub album_id: String,
    /// The files restored, and moved back.
    pub files_written: usize,
    pub files_moved: usize,
    /// Restored, but the files couldn't all be moved back: why.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct NotUndone {
    pub save_id: i64,
    pub error: String,
}

#[derive(Debug, Default, Serialize)]
pub struct Undone {
    pub undone: Vec<UndoneSave>,
    /// Saves left as they were, each with why.
    pub failed: Vec<NotUndone>,
}

/// Undo saves, the last first, so an album saved more than once steps back
/// through them. Each on its own: one that can't be undone is listed with
/// why; when none could, the first one's error is the answer. Once begun, it
/// goes on if the request is dropped.
pub async fn undo_saves(state: &Shared, mut saves: Vec<i64>) -> ApiResult<Undone> {
    saves.sort_unstable_by_key(|id| std::cmp::Reverse(*id));
    saves.dedup();
    let state = state.clone();
    tokio::spawn(async move {
        let mut done = Undone::default();
        let mut first_error = None;
        for id in saves {
            match exclusively(&state, move |s| undo_save(s, id)).await {
                Ok(undone) => done.undone.push(undone),
                Err(e) => {
                    done.failed.push(NotUndone {
                        save_id: id,
                        error: e.1.clone(),
                    });
                    first_error.get_or_insert(e);
                }
            }
        }
        crate::release_memory();
        match first_error {
            Some(e) if done.undone.is_empty() => Err(e),
            _ => Ok(done),
        }
    })
    .await?
}

fn undo_save(s: &crate::AppState, id: i64) -> coversync_core::Result<UndoneSave> {
    let files = s.tag_files.write().unwrap_or_else(|e| e.into_inner());
    reclaim_copies(&s.lib)?;
    moves_put_back(s, "undone")?;
    let saved = s.lib.saved_files(id)?;
    let root = s.lib.library_folder()?.ok_or(Error::NotFound)?;
    let first = s.lib.track_album(saved[0].0)?.ok_or(Error::NotFound)?;
    let current = s.lib.album(&first)?.ok_or(Error::NotFound)?;
    // As the index has them on disk, too: a file changed since the last scan
    // isn't the one the save made.
    let indexed = s
        .lib
        .track_stats(&saved.iter().map(|(t, _)| *t).collect::<Vec<_>>())?;
    for ((_, file), (size, mtime_ns)) in saved.iter().zip(indexed) {
        let same = scan::stat(file.to.clone(), &root, coversync_core::Collection::Library)
            .is_some_and(|now| now.size == size && now.mtime_ns == mtime_ns);
        if !same {
            return Err(Error::Conflict(format!(
                "{} has changed since this save, so it wasn't undone.",
                file.to.display()
            )));
        }
    }
    let pairs: Vec<(PathBuf, PathBuf)> = saved
        .iter()
        .map(|(_, f)| (f.to.clone(), f.from.clone()))
        .collect();
    let plan = relocate::plan_back(&root, &pairs)?;
    let mut prepared = Vec::new();
    let mut recorded = Vec::new();
    for (track, file) in &saved {
        let Some(kept) = &file.kept else { continue };
        let copy = kept::restore(&file.to, kept, |copy, file| {
            record_copy(&s.lib, copy, file)?;
            recorded.extend(copy.to_str().map(String::from));
            Ok(())
        })
        .map_err(|e| named(&file.to, e))?;
        prepared.push((*track, root.clone(), copy));
    }
    let done = put_in_place(
        s,
        files,
        Placing {
            current,
            tracks: saved.iter().map(|(track, _)| *track).collect(),
            prepared,
            recorded,
            plan: Some(plan),
            kept: None,
            done: "Tags restored",
        },
    )?;
    s.lib.forget_save(id)?;
    Ok(UndoneSave {
        save_id: id,
        album_id: done.album_id,
        files_written: done.files_written,
        files_moved: done.files_moved,
        warning: done.warning,
    })
}
