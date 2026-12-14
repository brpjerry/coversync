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
            (None, Some(release)) => Some(crate::suggest::chosen_or_fetched_art(s, release)?),
            (art, _) => art,
        };
        import::plan(&s.lib, &album_id, &edits, art.as_ref())
    })
    .await
}

/// Execute importing an Inbox album into the Library.
///
/// When `fetch_mb_art` is true, a `musicbrainz_art` release ID not yet in cache
/// is downloaded automatically from Cover Art Archive.
pub async fn execute_import(
    state: &Shared,
    album_id: String,
    edits: import::Edits,
    art_base64: Option<String>,
    musicbrainz_art: Option<String>,
    fetch_mb_art: bool,
) -> ApiResult<ImportResult> {
    let result = exclusively(state, move |s| {
        if !s.lib.recorded_moves()?.is_empty() {
            let _files = s.tag_files.write().unwrap_or_else(|e| e.into_inner());
            moves_put_back(s, "imported")?;
        }
        let progress = Progress::default();
        let art = decode_art(art_base64)?;
        let art = match (art, musicbrainz_art.as_deref()) {
            (None, Some(release)) if fetch_mb_art => {
                Some(crate::suggest::chosen_or_fetched_art(s, release)?)
            }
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
    art_base64: Option<String>,
) -> ApiResult<ImportResult> {
    let id_c = album_id.clone();
    let edits = blocking(state, move |s| {
        let detail = s.lib.album(&id_c)?.ok_or(coversync_core::Error::NotFound)?;
        let ids: Vec<i64> = detail.tracks.iter().map(|t| t.id).collect();
        expand_unified_kinds(&ids, &album_tags, &track_tags)
    })
    .await?;
    execute_import(state, album_id, edits, art_base64, musicbrainz_art, true).await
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
