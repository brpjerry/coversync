//! Shared import planning, execution, and undo helpers.

#![allow(dead_code)] // MCP-03 wires the unified entrypoints.

use std::collections::HashMap;

use base64::Engine;
use coversync_core::art::Art;
use coversync_core::import::{self, ImportPlan, ImportResult, Undone};
use coversync_core::scan::Progress;

use crate::Shared;
use crate::api::{ApiResult, blocking, exclusively, moves_put_back};
use crate::events::Notice;
use crate::ops::tags::expand_unified_kinds;

fn decode_art(art_b64: Option<String>) -> coversync_core::Result<Option<Art>> {
    art_b64
        .map(|b64| {
            let bytes = base64::engine::general_purpose::STANDARD
                .decode(b64.trim())
                .map_err(|_| {
                    coversync_core::Error::Invalid("Invalid base64 album art data.".into())
                })?;
            Art::new(bytes)
        })
        .transpose()
}

/// Plan importing an Inbox album with unified `album_tags` + `track_tags`.
pub async fn plan_import_unified(
    state: &Shared,
    album_id: String,
    album_tags: HashMap<String, String>,
    track_tags: HashMap<i64, HashMap<String, String>>,
    musicbrainz_art: Option<String>,
    musicbrainz_release_group: Option<String>,
    art_base64: Option<String>,
) -> ApiResult<ImportPlan> {
    blocking(state, move |s| {
        let detail = s
            .lib
            .album(&album_id)?
            .ok_or(coversync_core::Error::NotFound)?;
        let ids: Vec<i64> = detail.tracks.iter().map(|t| t.id).collect();
        let edits = expand_unified_kinds(&ids, &album_tags, &track_tags)?;
        let art = decode_art(art_base64)?;
        let art = match (art, musicbrainz_art.as_deref()) {
            (None, Some(release)) => Some(crate::suggest::chosen_or_fetched_art(
                s,
                release,
                musicbrainz_release_group.as_deref(),
            )?),
            (art, _) => art,
        };
        import::plan(&s.lib, &album_id, &edits, art.as_ref())
    })
    .await
}

/// Execute importing an Inbox album into the Library. The cover of a
/// `musicbrainz_art` release must already be cached.
pub async fn execute_import(
    state: &Shared,
    album_id: String,
    edits: import::Edits,
    art_base64: Option<String>,
    musicbrainz_art: Option<String>,
) -> ApiResult<ImportResult> {
    let result = exclusively(state, move |s| {
        // Not onto a path a track an earlier save moved has to come back to
        // (nor while the tag editor reads a file there). The jobs lock keeps
        // a save from recording moves meanwhile.
        // The album's files are where the index says: none of them left
        // part way by a save that stopped (as an import makes sure).
        if !s.lib.recorded_moves()?.is_empty() {
            let _files = s.tag_files.write().unwrap_or_else(|e| e.into_inner());
            moves_put_back(s, "imported")?;
        }
        // Keep import bookkeeping out of the scan progress the UI shows.
        let progress = Progress::default();
        let art = decode_art(art_base64)?;
        let art = match (art, musicbrainz_art.as_deref()) {
            (None, Some(release)) => Some(crate::suggest::chosen_art(s, release)?),
            (art, _) => art,
        };
        let imported = import::execute(&s.lib, &s.covers, &album_id, &edits, art, &progress)?;
        s.identify.forget(&album_id);
        s.events.publish(Notice::Imported {
            album_id: imported.album_id.clone(),
            inbox_id: album_id,
        });
        Ok(imported)
    })
    .await;
    crate::release_memory();
    result
}

/// Execute importing an Inbox album with unified `album_tags` + `track_tags`.
pub async fn execute_import_unified(
    state: &Shared,
    album_id: String,
    album_tags: HashMap<String, String>,
    track_tags: HashMap<i64, HashMap<String, String>>,
    musicbrainz_art: Option<String>,
    musicbrainz_release_group: Option<String>,
    art_base64: Option<String>,
) -> ApiResult<ImportResult> {
    let id_c = album_id.clone();
    let release = musicbrainz_art.clone().filter(|_| art_base64.is_none());
    let edits = blocking(state, move |s| {
        let detail = s.lib.album(&id_c)?.ok_or(coversync_core::Error::NotFound)?;
        let ids: Vec<i64> = detail.tracks.iter().map(|t| t.id).collect();
        let edits = expand_unified_kinds(&ids, &album_tags, &track_tags)?;
        // Cached before the import takes the jobs lock: a download can be slow.
        if let Some(release) = release {
            crate::suggest::chosen_or_fetched_art(
                s,
                &release,
                musicbrainz_release_group.as_deref(),
            )?;
        }
        Ok(edits)
    })
    .await?;
    execute_import(state, album_id, edits, art_base64, musicbrainz_art).await
}

/// Undo a Copy-mode import on a Library album, guarded by its `version`.
pub async fn undo_import(state: &Shared, id: String, version: String) -> ApiResult<Undone> {
    exclusively(state, move |s| {
        match s.lib.album(&id)? {
            None => return Err(coversync_core::Error::NotFound),
            Some(album) if album.version != version => {
                return Err(coversync_core::Error::Conflict(
                    "This album changed since it was loaded, so the import wasn't undone. Reload the album and try again.".into(),
                ));
            }
            Some(_) => {}
        }
        // The album's files are where the index says: none of them left
        // part way by a save that stopped (as an import makes sure).
        if !s.lib.recorded_moves()?.is_empty() {
            let _files = s.tag_files.write().unwrap_or_else(|e| e.into_inner());
            moves_put_back(s, "undone")?;
        }
        let undone = import::undo(&s.lib, &s.covers, &id, &Progress::default())?;
        s.events.publish(Notice::Unimported {
            album_id: id,
            inbox_id: undone.inbox_id.clone(),
        });
        Ok(undone)
    })
    .await
}
