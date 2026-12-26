//! Shared import planning, execution, and undo helpers.

use std::collections::HashMap;

use base64::Engine;
use coversync_core::art::Art;
use coversync_core::import::{self, ImportPlan, ImportResult, Undone};
use coversync_core::scan::Progress;
use schemars::JsonSchema;
use serde::Deserialize;

use crate::api::{ApiResult, blocking, exclusively, moves_put_back};
use crate::events::Notice;
use crate::ops::tags::expand_unified_kinds;
use crate::{AppState, Shared};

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

/// An Inbox album to import, and the tags and cover to give it.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ImportParams {
    /// Inbox album ID to import into the Library.
    pub album_id: String,
    /// Tag values applied to every track of the album (catalog or custom tag kind -> value;
    /// empty string removes a tag).
    #[serde(default)]
    pub album_tags: HashMap<String, String>,
    /// Per-track tag overrides keyed by integer track ID as a string (e.g. "42": {"title": "..."}).
    #[serde(default)]
    #[schemars(with = "HashMap<String, HashMap<String, String>>")]
    pub track_tags: HashMap<i64, HashMap<String, String>>,
    /// Optional MusicBrainz release MBID whose Cover Art Archive front cover should be used.
    #[serde(default)]
    pub musicbrainz_art: Option<String>,
    /// Optional MusicBrainz release-group MBID fallback when the release has no front cover.
    #[serde(default)]
    pub musicbrainz_release_group: Option<String>,
    /// Optional base64-encoded JPEG, PNG, or WebP cover image to use on import.
    #[serde(default)]
    pub art_base64: Option<String>,
}

/// The edits `p` asks for, on each of its album's tracks.
fn unified_edits(s: &AppState, p: &ImportParams) -> coversync_core::Result<import::Edits> {
    let detail = s
        .lib
        .album(&p.album_id)?
        .ok_or(coversync_core::Error::NotFound)?;
    let ids: Vec<i64> = detail.tracks.iter().map(|t| t.id).collect();
    expand_unified_kinds(&ids, &p.album_tags, &p.track_tags)
}

/// Plan importing an Inbox album with unified `album_tags` + `track_tags`.
pub async fn plan_import_unified(state: &Shared, p: ImportParams) -> ApiResult<ImportPlan> {
    blocking(state, move |s| {
        let edits = unified_edits(s, &p)?;
        let art = decode_art(p.art_base64)?;
        let art = match (art, p.musicbrainz_art.as_deref()) {
            (None, Some(release)) => Some(crate::suggest::chosen_or_fetched_art(
                s,
                release,
                p.musicbrainz_release_group.as_deref(),
            )?),
            (art, _) => art,
        };
        import::plan(&s.lib, &p.album_id, &edits, art.as_ref())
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
        // Tracks a save that stopped left part way go back first, so the import
        // won't write onto a path one of them has to come back to. (Not while
        // the tag editor reads a file there.) The jobs lock keeps a save from
        // recording moves meanwhile.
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
pub async fn execute_import_unified(state: &Shared, p: ImportParams) -> ApiResult<ImportResult> {
    let (p, edits) = blocking(state, move |s| {
        let edits = unified_edits(s, &p)?;
        // Cached before the import takes the jobs lock: a download can be slow.
        if let (None, Some(release)) = (&p.art_base64, &p.musicbrainz_art) {
            crate::suggest::chosen_or_fetched_art(
                s,
                release,
                p.musicbrainz_release_group.as_deref(),
            )?;
        }
        Ok((p, edits))
    })
    .await?;
    execute_import(state, p.album_id, edits, p.art_base64, p.musicbrainz_art).await
}

/// Undo the import of a Library album, guarded by its `version`.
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
