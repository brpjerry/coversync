//! MCP tool definitions and handlers (discovery, cover art, Smart suggestions
//! identification, import, tag editing, setup, and maintenance).

use std::collections::HashMap;
use std::time::Duration;

use base64::Engine;
use coversync_core::art::{Art, Placement};
use coversync_core::db::CoverSource;
use coversync_core::inbox::IngestMode;
use coversync_core::rules::{CustomTag, CustomTagScope};
use coversync_core::substitute::Substitution;
use coversync_core::{Collection, identify};
use rmcp::ErrorData as McpError;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{CallToolResult, ContentBlock, ProgressNotificationParam};
use rmcp::service::{RequestContext, RoleServer};
use rmcp::{tool, tool_router};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::resources;
use super::server::CoversyncMcp;
use crate::api::{ApiError, BaseTrack, PreviewQuery, TagWriteError, blocking, preview_structure};
use crate::ops::albums::{
    ListAlbumsParams, SortOrder, get_album_view, list_albums, list_tag_values,
};
use crate::ops::identify::{
    DEFAULT_IDENTIFY_TIMEOUT_SECS, DEFAULT_RESCAN_TIMEOUT_SECS, MAX_IDENTIFY_TIMEOUT_SECS,
    MAX_RESCAN_TIMEOUT_SECS, fetch_mb_cover_bytes, identify_and_wait, rescan_and_wait,
};
use crate::ops::import::{execute_import_unified, plan_import_unified, undo_import};
use crate::ops::maintenance::{apply_restructure, delete_albums, preview_restructure};
use crate::ops::saves::undo_saves;
use crate::ops::setup::{
    ArtRulesPatch, AutofillPatch, HideTracksPatch, InboxSetupPatch, LibrarySetupPatch,
    SuggestionsPatch, patch_inbox_setup, patch_library_setup,
};
use crate::ops::tags::{batch_update_albums_with_progress, dry_run_album_tags, update_album_tags};
use crate::suggest::{IdentifyRequest, Snapshot};

pub(crate) fn json_ok<T: Serialize>(value: &T) -> Result<CallToolResult, McpError> {
    let text = serde_json::to_string_pretty(value)
        .map_err(|e| McpError::internal_error(format!("JSON serialization failed: {e}"), None))?;
    Ok(CallToolResult::success(vec![ContentBlock::text(text)]))
}

pub(crate) fn tool_err(message: impl Into<String>) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(message.into())])
}

pub(crate) fn api_err_result(err: ApiError) -> CallToolResult {
    tool_err(err.1)
}

fn tag_write_err_result(err: TagWriteError) -> Result<CallToolResult, McpError> {
    match err {
        TagWriteError::Api(e) => Ok(api_err_result(e)),
        TagWriteError::Conflict(c) => {
            let text = serde_json::to_string_pretty(&json!({
                "conflict": true,
                "error": c.error,
                "album": c.album,
            }))
            .map_err(|e| {
                McpError::internal_error(format!("JSON serialization failed: {e}"), None)
            })?;
            Ok(CallToolResult::error(vec![ContentBlock::text(text)]))
        }
    }
}

fn parse_track_tags(
    raw: HashMap<String, HashMap<String, String>>,
) -> Result<HashMap<i64, HashMap<String, String>>, String> {
    let mut out = HashMap::with_capacity(raw.len());
    for (k, v) in raw {
        let id = k.trim().parse::<i64>().map_err(|_| {
            format!(
                "Invalid track_id '{k}' in track_tags: expected an integer track ID from get_album."
            )
        })?;
        if out.insert(id, v).is_some() {
            return Err(format!("Duplicate track_id {id} in track_tags."));
        }
    }
    Ok(out)
}

fn parse_collection(value: &str) -> Result<Collection, String> {
    match value.trim().to_ascii_lowercase().as_str() {
        "inbox" => Ok(Collection::Inbox),
        "library" => Ok(Collection::Library),
        other => Err(format!(
            "Invalid collection '{other}': expected 'inbox' or 'library'."
        )),
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct GetSetupParams {
    /// Which section to return: "all" (default), "library", "inbox", or "catalog".
    #[serde(default)]
    pub section: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListAlbumsToolParams {
    /// Which collection to query: "inbox" or "library".
    pub collection: String,
    /// Optional case-insensitive text search across album title, artist, album artist,
    /// track titles, genre, relative paths, and indexed tag values. Each word has to
    /// match somewhere on the album.
    #[serde(default)]
    pub query: Option<String>,
    /// Optional tag filters: map of tag kind id (e.g. "genre", "album_artist",
    /// "collection", custom tag id, or "needs_attention") to accepted values.
    /// Values within one tag are ORed; multiple tags are ANDed. Use "__none__"
    /// to match albums with no value for that tag.
    #[serde(default)]
    pub filters: HashMap<String, Vec<String>>,
    /// Filter by whether an album needs attention (missing required tags, art, or
    /// incomplete numbering). True = needs attention, false = clean.
    #[serde(default)]
    pub needs_attention: Option<bool>,
    /// Match albums needing any of these specific attention labels or tag kind IDs
    /// (e.g. ["genre", "Album art", "Incomplete"]).
    #[serde(default)]
    pub attention_kinds: Vec<String>,
    /// If true, return only albums with gaps in their track or disc numbering.
    #[serde(default)]
    pub incomplete_only: bool,
    /// If true, return only albums with no cover art.
    #[serde(default)]
    pub missing_cover: bool,
    /// Sort field: "recent" (newest first by default), "title", "artist", "year",
    /// "genre", or any catalog/custom tag kind id.
    #[serde(default)]
    pub sort: Option<String>,
    /// Sort direction: "asc" or "desc". Defaults to "desc" for "recent", "asc" otherwise.
    #[serde(default)]
    pub order: Option<String>,
    /// Page size (1–100, default 25).
    #[serde(default)]
    pub limit: Option<usize>,
    /// Zero-based pagination offset (default 0).
    #[serde(default)]
    pub offset: usize,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListTagValuesToolParams {
    /// Which collection to inspect: "inbox" or "library".
    pub collection: String,
    /// Tag kind id to facet (e.g. "genre", "album_artist", "collection",
    /// "date", any custom tag id, or "needs_attention").
    pub kind: String,
    /// Optional case-insensitive substring filter on returned values.
    #[serde(default)]
    pub query: Option<String>,
    /// Maximum distinct values to return (1–500, default 100).
    #[serde(default)]
    pub limit: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct GetAlbumToolParams {
    /// The album ID (from `list_albums`).
    pub album_id: String,
    /// Include compacted file tags (`shared_tags`, `mixed_tags`, per-track tags). Defaults to true.
    #[serde(default = "default_true")]
    pub include_tags: bool,
    /// Include unrecognized/secondary read-only tags on each track. Defaults to false.
    #[serde(default)]
    pub include_readonly_tags: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct GetAlbumCoverToolParams {
    /// The album ID (from `list_albums`).
    pub album_id: String,
    /// Target thumbnail size in pixels (256, 512, or 1024; default 512).
    #[serde(default)]
    pub size: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct IdentifyAlbumToolParams {
    /// Inbox album ID to identify via AcoustID fingerprints and MusicBrainz.
    pub album_id: String,
    /// Optional MusicBrainz release MBID to switch to using cached identification evidence.
    #[serde(default)]
    pub release_id: Option<String>,
    /// Override Inbox setup's Prefer English / romanization toggle for this lookup.
    #[serde(default)]
    pub romanize: Option<bool>,
    /// Re-run identification even if a recent result is cached in memory.
    #[serde(default)]
    pub refresh: bool,
    /// Query AcoustID and MusicBrainz fresh instead of using saved lookup cache (implies refresh).
    #[serde(default)]
    pub fresh: bool,
    /// Maximum seconds to wait for completion (5–120, default 60).
    #[serde(default)]
    pub timeout_secs: Option<u64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct GetMusicBrainzCoverToolParams {
    /// MusicBrainz release MBID (from `identify_album`).
    pub release_id: String,
    /// Optional MusicBrainz release-group MBID used as a fallback if the release has no cover.
    #[serde(default)]
    pub release_group_id: Option<String>,
    /// Whether MusicBrainz reported front art on the release itself (default true).
    #[serde(default = "default_true")]
    pub front: bool,
    /// Maximum image width in pixels returned to the client (256–1024, default 512).
    #[serde(default)]
    pub max_width: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct PreviewFolderStructureToolParams {
    /// Folder structure template to validate and preview (e.g. "{album_artist}/{year} - {album}/{track_number} - {title}").
    pub structure: String,
    /// Optional multi-value separator override; defaults to Library setup's separator.
    #[serde(default)]
    pub separator: Option<String>,
    /// Optional collection override for preview ("" simulates no collection).
    #[serde(default)]
    pub collection: Option<String>,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct PlanImportToolParams {
    /// Inbox album ID to plan importing into the Library.
    pub album_id: String,
    /// Tag values applied to every track of the album (catalog or custom tag kind -> value;
    /// empty string removes a tag).
    #[serde(default)]
    pub album_tags: HashMap<String, String>,
    /// Per-track tag overrides keyed by integer track ID as a string (e.g. "42": {"title": "..."}).
    #[serde(default)]
    pub track_tags: HashMap<String, HashMap<String, String>>,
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

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ImportAlbumToolParams {
    /// Inbox album ID to import into the Library.
    pub album_id: String,
    /// Tag values applied to every track of the album (catalog or custom tag kind -> value;
    /// empty string removes a tag).
    #[serde(default)]
    pub album_tags: HashMap<String, String>,
    /// Per-track tag overrides keyed by integer track ID as a string (e.g. "42": {"title": "..."}).
    #[serde(default)]
    pub track_tags: HashMap<String, HashMap<String, String>>,
    /// Optional MusicBrainz release MBID whose Cover Art Archive front cover should be applied.
    #[serde(default)]
    pub musicbrainz_art: Option<String>,
    /// Optional MusicBrainz release-group MBID fallback when the release has no front cover.
    #[serde(default)]
    pub musicbrainz_release_group: Option<String>,
    /// Optional base64-encoded JPEG, PNG, or WebP cover image to apply on import.
    #[serde(default)]
    pub art_base64: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UndoImportToolParams {
    /// Library album ID whose import should be undone.
    pub album_id: String,
    /// The album's `version` from `get_album` (required to prevent clobbering concurrent edits).
    pub version: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UndoSavesToolParams {
    /// Save IDs: `save_id` from `update_album_tags`, each result's `save_id`
    /// from `batch_update_albums`, `restructured.saves` from
    /// `restructure_library`, or `undo_save.id` from `get_album`.
    pub save_ids: Vec<i64>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct BaseTrackInput {
    /// Track ID from `get_album`.
    pub id: i64,
    /// Track `rel_path` from `get_album`.
    pub rel_path: String,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdateAlbumTagsToolParams {
    /// Library album ID to edit.
    pub album_id: String,
    /// The album's `version` from `get_album` (required for optimistic concurrency).
    pub version: String,
    /// Optional track snapshot (`id` and `rel_path` from `get_album`) for conflict detection
    /// even if a concurrent edit renamed the album and changed its ID.
    #[serde(default)]
    pub base_tracks: Option<Vec<BaseTrackInput>>,
    /// Tag values applied to every track (catalog or custom tag kind -> value;
    /// empty string "" removes the tag). Leave both `album_tags` and `track_tags`
    /// empty to relocate the album to match the current folder structure without editing tags.
    #[serde(default)]
    pub album_tags: HashMap<String, String>,
    /// Per-track tag overrides keyed by integer track ID as a string (e.g. "42": {"title": "..."}).
    #[serde(default)]
    pub track_tags: HashMap<String, HashMap<String, String>>,
    /// If true, validate tags and preview exact file relocations without modifying disk.
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct BatchUpdateAlbumsToolParams {
    /// Library album IDs to update (1–50 albums per call).
    pub album_ids: Vec<String>,
    /// Tag values applied to every track of each listed album (catalog or custom tag kind -> value;
    /// empty string "" removes the tag).
    pub album_tags: HashMap<String, String>,
    /// If true, validate and preview which albums would update, remain unchanged, or fail
    /// without modifying disk.
    #[serde(default)]
    pub dry_run: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DeleteAlbumsToolParams {
    /// Album IDs (Inbox or Library) to delete. Moves to the configured trash folder when set.
    pub album_ids: Vec<String>,
    /// Required (set to true) ONLY when no trash folder is configured in Inbox setup,
    /// confirming that files should be permanently deleted. Ignored when a trash folder is set.
    #[serde(default)]
    pub confirm_permanent: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ArtRulesInput {
    /// Whether cover art is required before an album can be imported.
    #[serde(default)]
    pub required: Option<bool>,
    /// Where imported albums store cover art: "file", "embedded", or "both".
    #[serde(default)]
    pub placement: Option<String>,
    /// Cover filename without extension (e.g. "cover", "folder", "front").
    #[serde(default)]
    pub file_name: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SubstitutionInput {
    /// Vim-style regex substitution `s/pattern/replacement/flags` (flags: `g`, `i`).
    pub expression: String,
    /// Catalog or custom tag kind IDs this substitution applies to.
    pub tags: Vec<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct CustomTagInput {
    /// Stable catalog ID / template variable (`[a-z][a-z0-9_]*`). Leave empty when adding
    /// a new tag to derive it automatically from `label`.
    #[serde(default)]
    pub id: String,
    /// Display name shown in setup, tag editor, filters, etc.
    pub label: String,
    /// Scope: "album" (default) or "track".
    #[serde(default)]
    pub scope: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdateLibrarySetupToolParams {
    /// Absolute path to the managed Library folder ("" clears it).
    #[serde(default)]
    pub folder: Option<String>,
    /// Folder structure template (test with `preview_folder_structure` first).
    #[serde(default)]
    pub structure: Option<String>,
    /// Full list of required tag kind IDs.
    #[serde(default)]
    pub required_tags: Option<Vec<String>>,
    /// Partial patch to album art rules (omitted fields stay unchanged).
    #[serde(default)]
    pub art: Option<ArtRulesInput>,
    /// Multi-value tag separator (default ";").
    #[serde(default)]
    pub separator: Option<String>,
    /// Phrases that split person names on import and in suggestions (e.g. ["feat.", "ft."]).
    #[serde(default)]
    pub split_at: Option<Vec<String>>,
    /// Full list of regex substitution rules.
    #[serde(default)]
    pub substitutions: Option<Vec<SubstitutionInput>>,
    /// Full replacement list of collection names (cannot be combined with add/remove_collections).
    #[serde(default)]
    pub collections: Option<Vec<String>>,
    /// Incrementally add collection names without overwriting existing ones.
    #[serde(default)]
    pub add_collections: Option<Vec<String>>,
    /// Incrementally remove collection names (case-insensitive).
    #[serde(default)]
    pub remove_collections: Option<Vec<String>>,
    /// Full replacement list of custom tags (cannot be combined with add/remove_custom_tag_ids).
    #[serde(default)]
    pub custom_tags: Option<Vec<CustomTagInput>>,
    /// Incrementally add custom tags without overwriting existing ones.
    #[serde(default)]
    pub add_custom_tags: Option<Vec<CustomTagInput>>,
    /// Incrementally remove custom tags by ID.
    #[serde(default)]
    pub remove_custom_tag_ids: Option<Vec<String>>,
    /// Partial patch to hide-tracks rules (enabled toggle and/or regex patterns).
    #[serde(default)]
    pub hide_tracks: Option<HideTracksInput>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HideTracksInput {
    /// Enable or disable hiding matching tracks in the Library (and excluding them from sync).
    #[serde(default)]
    pub enabled: Option<bool>,
    /// Full replacement list of case-insensitive regular expressions matched against track titles.
    #[serde(default)]
    pub patterns: Option<Vec<String>>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AutofillInput {
    #[serde(default)]
    pub album_artist_from_artist: Option<bool>,
    #[serde(default)]
    pub various_artists: Option<bool>,
    #[serde(default)]
    pub artist_from_album_artist: Option<bool>,
    #[serde(default)]
    pub album_tags_from_tracks: Option<bool>,
    #[serde(default)]
    pub single_track: Option<bool>,
    #[serde(default)]
    pub single_disc: Option<bool>,
    #[serde(default)]
    pub disc_from_folder: Option<bool>,
    #[serde(default)]
    pub totals: Option<bool>,
    #[serde(default)]
    pub track_from_file_name: Option<bool>,
    #[serde(default)]
    pub title_from_file_name: Option<bool>,
    #[serde(default)]
    pub album_from_folder: Option<bool>,
    #[serde(default)]
    pub year_from_folder: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SuggestionsInput {
    /// Enable Smart suggestions during import.
    #[serde(default)]
    pub enabled: Option<bool>,
    /// Suggest romanized or English titles/names for non-Latin scripts.
    #[serde(default)]
    pub prefer_english: Option<bool>,
    /// Format CJK person names family-name first when romanizing.
    #[serde(default)]
    pub family_name_first: Option<bool>,
    /// Cache AcoustID and MusicBrainz lookups on disk.
    #[serde(default)]
    pub save_lookups: Option<bool>,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdateInboxSetupToolParams {
    /// Ingest mode: "copy" or "move".
    #[serde(default)]
    pub ingest: Option<String>,
    /// Absolute path to the Inbox folder ("" clears it).
    #[serde(default)]
    pub folder: Option<String>,
    /// Absolute path to the uploads folder ("" resets to Inbox/Uploads).
    #[serde(default)]
    pub uploads: Option<String>,
    /// Partial patch to Inbox autofill rules (omitted fields stay unchanged).
    #[serde(default)]
    pub autofill: Option<AutofillInput>,
    /// Partial patch to Smart suggestions toggles (omitted fields stay unchanged;
    /// the AcoustID API key is never exposed or modified via MCP).
    #[serde(default)]
    pub suggestions: Option<SuggestionsInput>,
    /// Preserve Inbox file modification time as Library date added.
    #[serde(default)]
    pub keep_added: Option<bool>,
    /// Absolute path to the trash folder for deleted albums and the originals
    /// of Move imports ("" disables trash).
    #[serde(default)]
    pub trash: Option<String>,
    /// Days the trash folder keeps files, and tag saves can be undone (1–3650).
    #[serde(default)]
    pub trash_days: Option<u32>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct RestructureLibraryToolParams {
    /// If true (default), list misplaced and blocked albums without moving files.
    /// Set to false to relocate all misplaced Library albums to match the current folder structure.
    #[serde(default = "default_true")]
    pub dry_run: bool,
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TriggerRescanToolParams {
    /// If true, wait for the scan to finish and emit progress notifications when a
    /// progressToken is supplied. Defaults to false (returns immediately after queueing).
    #[serde(default)]
    pub wait: bool,
    /// Maximum seconds to wait when `wait` is true (5–300, default 120).
    #[serde(default)]
    pub timeout_secs: Option<u64>,
}

fn parse_placement(s: &str) -> Result<Placement, String> {
    match s.trim().to_ascii_lowercase().as_str() {
        "file" => Ok(Placement::File),
        "embedded" => Ok(Placement::Embedded),
        "both" => Ok(Placement::Both),
        other => Err(format!(
            "Invalid art placement '{other}': expected 'file', 'embedded', or 'both'."
        )),
    }
}

fn parse_ingest_mode(s: &str) -> Result<IngestMode, String> {
    match s.trim().to_ascii_lowercase().as_str() {
        "copy" => Ok(IngestMode::Copy),
        "move" => Ok(IngestMode::Move),
        other => Err(format!(
            "Invalid ingest mode '{other}': expected 'copy' or 'move'."
        )),
    }
}

fn convert_custom_tags(items: Vec<CustomTagInput>) -> Result<Vec<CustomTag>, String> {
    items
        .into_iter()
        .map(|c| {
            let scope = match c.scope.as_deref().map(str::trim) {
                None | Some("") => CustomTagScope::Album,
                Some(s) if s.eq_ignore_ascii_case("album") => CustomTagScope::Album,
                Some(s) if s.eq_ignore_ascii_case("track") => CustomTagScope::Track,
                Some(other) => {
                    return Err(format!(
                        "Invalid custom tag scope '{other}': expected 'album' or 'track'."
                    ));
                }
            };
            Ok(CustomTag {
                id: c.id,
                label: c.label,
                scope,
            })
        })
        .collect()
}

/// Compact identification view: pulls suggestions shared across all paired tracks
/// into `album_suggestions` so multi-track releases stay concise for LLM context.
#[derive(Serialize)]
pub(super) struct CompactIdentification {
    pub(super) method: identify::Method,
    pub(super) release: Option<identify::ReleaseSummary>,
    pub(super) candidates: Vec<identify::Candidate>,
    pub(super) fingerprinted: u32,
    pub(super) recognized: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) romanization: Option<identify::Romanization>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) other_artist: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) notes: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) saved: Option<i64>,
    pub(super) album_suggestions: Vec<identify::Suggestion>,
    pub(super) tracks: Vec<identify::TrackSuggestions>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) missing_tracks: Vec<identify::ReleaseTrack>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(super) missing_discs: Vec<identify::ReleaseDisc>,
}

pub(super) fn compact_identification(id: identify::Identification) -> CompactIdentification {
    let mut album_suggestions = Vec::new();
    let mut tracks = id.tracks;
    if tracks.len() > 1 {
        let first = &tracks[0].suggestions;
        for cand in first {
            let shared = tracks[1..].iter().all(|t| {
                t.suggestions.iter().any(|s| {
                    s.kind == cand.kind
                        && s.value == cand.value
                        && s.current == cand.current
                        && s.original == cand.original
                        && s.romanizes == cand.romanizes
                        && s.follows_artist == cand.follows_artist
                })
            });
            if shared {
                album_suggestions.push(cand.clone());
            }
        }
        if !album_suggestions.is_empty() {
            let shared_kinds: std::collections::HashSet<&str> =
                album_suggestions.iter().map(|s| s.kind).collect();
            for t in &mut tracks {
                t.suggestions.retain(|s| !shared_kinds.contains(s.kind));
            }
        }
    }
    CompactIdentification {
        method: id.method,
        release: id.release,
        candidates: id.candidates,
        fingerprinted: id.fingerprinted,
        recognized: id.recognized,
        romanization: id.romanization,
        other_artist: id.other_artist,
        notes: id.notes,
        saved: id.saved,
        album_suggestions,
        tracks,
        missing_tracks: id.missing,
        missing_discs: id.missing_discs,
    }
}

#[tool_router(vis = "pub(crate)")]
impl CoversyncMcp {
    /// Get coversync daemon status, scan and hash progress, index generations,
    /// and Inbox/Library album counts (including how many need attention).
    #[tool(annotations(
        title = "Get server status",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false
    ))]
    async fn get_status(&self) -> Result<CallToolResult, McpError> {
        let status = resources::status_json(&self.state).await?;
        json_ok(&status)
    }

    /// Get coversync Library setup (rules, folder structure, collections, custom
    /// tags, splitter, substitutions), Inbox setup (ingest mode, autofill, trash,
    /// suggestions — secrets redacted), and the recognized tag catalog.
    #[tool(annotations(
        title = "Get setup and tag catalog",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false
    ))]
    async fn get_setup(
        &self,
        Parameters(params): Parameters<GetSetupParams>,
    ) -> Result<CallToolResult, McpError> {
        let section = params.section.as_deref().unwrap_or("all").trim();
        let value = match section {
            "all" | "" => json!({
                "library": resources::library_setup_json(&self.state).await?,
                "inbox": resources::inbox_setup_json(&self.state).await?,
            }),
            "library" => resources::library_setup_json(&self.state).await?,
            "inbox" => resources::inbox_setup_json(&self.state).await?,
            "catalog" => resources::catalog_json(&self.state).await?,
            other => {
                return Ok(tool_err(format!(
                    "Invalid section '{other}': expected 'all', 'library', 'inbox', or 'catalog'."
                )));
            }
        };
        json_ok(&value)
    }

    /// Search, filter, sort, and paginate albums in the Inbox or Library.
    /// Filters given together are ANDed.
    #[tool(annotations(
        title = "List and search albums",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false
    ))]
    async fn list_albums(
        &self,
        Parameters(p): Parameters<ListAlbumsToolParams>,
    ) -> Result<CallToolResult, McpError> {
        let collection = match parse_collection(&p.collection) {
            Ok(c) => c,
            Err(msg) => return Ok(tool_err(msg)),
        };
        let order = match p.order.as_deref().map(str::trim) {
            None | Some("") => None,
            Some(s) if s.eq_ignore_ascii_case("asc") => Some(SortOrder::Asc),
            Some(s) if s.eq_ignore_ascii_case("desc") => Some(SortOrder::Desc),
            Some(other) => {
                return Ok(tool_err(format!(
                    "Invalid order '{other}': expected 'asc' or 'desc'."
                )));
            }
        };
        let params = ListAlbumsParams {
            collection,
            query: p.query,
            filters: p.filters,
            needs_attention: p.needs_attention,
            attention_kinds: p.attention_kinds,
            incomplete_only: p.incomplete_only,
            missing_cover: p.missing_cover,
            sort: p.sort,
            order,
            limit: p.limit,
            offset: p.offset,
        };
        match list_albums(&self.state, params).await {
            Ok(res) => json_ok(&res),
            Err(e) => Ok(api_err_result(e)),
        }
    }

    /// List distinct values and album counts for any tag kind (or "needs_attention")
    /// in the Inbox or Library. Useful for auditing genre casing, artist variants,
    /// collections, custom tags, or missing requirements.
    #[tool(annotations(
        title = "List tag values and counts",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false
    ))]
    async fn list_tag_values(
        &self,
        Parameters(p): Parameters<ListTagValuesToolParams>,
    ) -> Result<CallToolResult, McpError> {
        let collection = match parse_collection(&p.collection) {
            Ok(c) => c,
            Err(msg) => return Ok(tool_err(msg)),
        };
        match list_tag_values(&self.state, collection, p.kind, p.query, p.limit).await {
            Ok(res) => json_ok(&res),
            Err(e) => Ok(api_err_result(e)),
        }
    }

    /// Get full details for a single album: tracks, audio properties, folder,
    /// `version` (for optimistic concurrency on tag edits and `undo_import`),
    /// `undo_import`, `undo_save` (for `undo_saves`), `incomplete`, and compacted file tags (`shared_tags`, `mixed_tags`, and
    /// per-track tags). Missing required tags (`attention`) are only reported
    /// by `list_albums`.
    #[tool(annotations(
        title = "Get album details and tags",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false
    ))]
    async fn get_album(
        &self,
        Parameters(p): Parameters<GetAlbumToolParams>,
    ) -> Result<CallToolResult, McpError> {
        match get_album_view(
            &self.state,
            p.album_id,
            p.include_tags,
            p.include_readonly_tags,
        )
        .await
        {
            Ok(view) => json_ok(&view),
            Err(e) => Ok(api_err_result(e)),
        }
    }

    /// Visually inspect an album's cover art thumbnail (returns MCP image content
    /// alongside cover source and version metadata).
    #[tool(annotations(
        title = "Get album cover image",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false
    ))]
    async fn get_album_cover(
        &self,
        Parameters(p): Parameters<GetAlbumCoverToolParams>,
    ) -> Result<CallToolResult, McpError> {
        let size = p.size.unwrap_or(512).clamp(256, 1024);
        let album_id = p.album_id;
        let _moving = self.state.moving.read().await;
        let id_c = album_id.clone();
        let fetched = blocking(&self.state, move |s| {
            let detail = s.lib.album(&id_c)?.ok_or(coversync_core::Error::NotFound)?;
            let source_desc = s
                .lib
                .cover_source(&id_c)?
                .map(|src| match src {
                    CoverSource::File(p) => format!(
                        "file: {}",
                        p.file_name().unwrap_or_default().to_string_lossy()
                    ),
                    CoverSource::Embedded(p) => format!(
                        "embedded: {}",
                        p.file_name().unwrap_or_default().to_string_lossy()
                    ),
                })
                .ok_or_else(|| {
                    coversync_core::Error::Invalid("This album has no cover art.".into())
                })?;
            let (thumb_path, _) =
                s.covers
                    .thumbnail(&s.lib, &id_c, size, detail.album.cover_version.as_deref())?;
            let bytes = std::fs::read(&thumb_path)?;
            let art = Art::new(bytes)?;
            let out_bytes = art.file_bytes()?;
            let mime = coversync_core::art::media_type(&out_bytes);
            Ok((
                detail.album.title,
                detail.album.cover_version,
                source_desc,
                art.width,
                art.height,
                mime,
                out_bytes,
            ))
        })
        .await;
        let (title, cover_version, source, width, height, mime, bytes) = match fetched {
            Ok(v) => v,
            Err(e) => return Ok(api_err_result(e)),
        };
        let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
        let meta = serde_json::to_string_pretty(&json!({
            "album_id": album_id,
            "title": title,
            "source": source,
            "cover_version": cover_version,
            "width": width,
            "height": height,
            "mime_type": mime,
        }))
        .map_err(|e| McpError::internal_error(format!("JSON serialization failed: {e}"), None))?;
        Ok(CallToolResult::success(vec![
            ContentBlock::text(meta),
            ContentBlock::image(b64, mime),
        ]))
    }

    /// Get tag and cover art completeness coverage across all Inbox albums
    /// (evaluated after Inbox autofill).
    #[tool(annotations(
        title = "Get Inbox tag coverage",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false
    ))]
    async fn get_inbox_coverage(&self) -> Result<CallToolResult, McpError> {
        let coverage = blocking(&self.state, |s| {
            let autofill = s.lib.inbox_setup()?.autofill;
            s.lib.tag_coverage(Some(&autofill))
        })
        .await;
        match coverage {
            Ok(c) => json_ok(&c),
            Err(e) => Ok(api_err_result(e)),
        }
    }

    /// Identify an Inbox album on MusicBrainz (via Chromaprint/AcoustID when
    /// available, falling back to barcode/ISRCs or title/artist) and wait for
    /// Smart suggestions to complete. Streams MCP progress notifications when
    /// the client provides a progressToken.
    #[tool(annotations(
        title = "Identify Inbox album on MusicBrainz",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = true
    ))]
    async fn identify_album(
        &self,
        ctx: RequestContext<RoleServer>,
        Parameters(p): Parameters<IdentifyAlbumToolParams>,
    ) -> Result<CallToolResult, McpError> {
        let timeout_secs = p
            .timeout_secs
            .unwrap_or(DEFAULT_IDENTIFY_TIMEOUT_SECS)
            .clamp(5, MAX_IDENTIFY_TIMEOUT_SECS);
        let req = IdentifyRequest {
            album_id: p.album_id,
            release_id: p.release_id,
            romanize: p.romanize,
            refresh: p.refresh,
            fresh: p.fresh,
        };
        let progress_token = ctx.meta.get_progress_token();
        let peer = ctx.peer.clone();
        // MCP progress has to keep increasing, but each stage counts from 0.
        let mut step = 0u32;
        let snap = identify_and_wait(
            &self.state,
            req,
            Duration::from_secs(timeout_secs),
            move |stage, done, total| {
                let token = progress_token.clone();
                let peer = peer.clone();
                step += 1;
                async move {
                    if let Some(token) = token {
                        let param = ProgressNotificationParam::new(token, f64::from(step))
                            .with_message(format!("identify: {stage:?} ({done}/{total})"));
                        let _ = peer.notify_progress(param).await;
                    }
                }
            },
        )
        .await;
        match snap {
            Ok(Snapshot::Done { result }) => json_ok(&compact_identification(*result)),
            Ok(Snapshot::Failed { error }) => Ok(tool_err(error)),
            Ok(Snapshot::Running { stage, done, total }) => Ok(tool_err(format!(
                "Identification is still running ({stage:?}, {done}/{total})."
            ))),
            Err(e) => Ok(api_err_result(e)),
        }
    }

    /// Fetch and visually inspect a MusicBrainz release's front cover from the
    /// Cover Art Archive (cached on the server and scaled for LLM inspection).
    #[tool(annotations(
        title = "Get MusicBrainz cover image",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = true
    ))]
    async fn get_musicbrainz_cover(
        &self,
        Parameters(p): Parameters<GetMusicBrainzCoverToolParams>,
    ) -> Result<CallToolResult, McpError> {
        let max_width = p.max_width.unwrap_or(512).clamp(256, 1024);
        let fetched = fetch_mb_cover_bytes(
            &self.state,
            p.release_id.clone(),
            p.release_group_id,
            p.front,
        )
        .await;
        let cover = match fetched {
            Ok(Some(c)) => c,
            Ok(None) => {
                return Ok(tool_err(format!(
                    "Cover Art Archive has no front cover for release '{}'.",
                    p.release_id
                )));
            }
            Err(e) => return Ok(api_err_result(e)),
        };
        let scaled = blocking(&self.state, move |_| {
            let art = Art::new(cover.bytes)?;
            let (bytes, _) = art.device_file(Some(max_width))?;
            let mime = coversync_core::art::media_type(&bytes);
            Ok((cover.meta, bytes, mime))
        })
        .await;
        let (meta, bytes, mime) = match scaled {
            Ok(v) => v,
            Err(e) => return Ok(api_err_result(e)),
        };
        let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
        let summary = serde_json::to_string_pretty(&json!({
            "release_id": p.release_id,
            "from": meta.from,
            "original_width": meta.width,
            "original_height": meta.height,
            "returned_max_width": max_width,
            "mime_type": mime,
        }))
        .map_err(|e| McpError::internal_error(format!("JSON serialization failed: {e}"), None))?;
        Ok(CallToolResult::success(vec![
            ContentBlock::text(summary),
            ContentBlock::image(b64, mime),
        ]))
    }

    /// Validate a folder structure template and preview rendered paths against
    /// real indexed albums, including any album-splitting warnings and required tags.
    #[tool(annotations(
        title = "Preview folder structure template",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false
    ))]
    async fn preview_folder_structure(
        &self,
        Parameters(p): Parameters<PreviewFolderStructureToolParams>,
    ) -> Result<CallToolResult, McpError> {
        let q = PreviewQuery {
            structure: p.structure,
            separator: p.separator,
            collection: p.collection,
            device: false,
        };
        match preview_structure(&self.state, q).await {
            Ok(preview) => json_ok(&preview),
            Err(e) => Ok(api_err_result(e)),
        }
    }

    /// Dry-run importing an Inbox album into the Library with proposed tag edits
    /// and optional cover art. Returns whether the import is ready, missing
    /// required tags, autofilled/split/substituted previews, FLAC conversions,
    /// art plan, and destination paths without modifying disk.
    #[tool(annotations(
        title = "Plan Inbox album import",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = true
    ))]
    async fn plan_import(
        &self,
        Parameters(p): Parameters<PlanImportToolParams>,
    ) -> Result<CallToolResult, McpError> {
        let track_tags = match parse_track_tags(p.track_tags) {
            Ok(t) => t,
            Err(msg) => return Ok(tool_err(msg)),
        };
        match plan_import_unified(
            &self.state,
            p.album_id,
            p.album_tags,
            track_tags,
            p.musicbrainz_art,
            p.musicbrainz_release_group,
            p.art_base64,
        )
        .await
        {
            Ok(plan) => {
                let ready = plan.ready();
                let mut val = serde_json::to_value(plan).map_err(|e| {
                    McpError::internal_error(format!("JSON serialization failed: {e}"), None)
                })?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("ready".into(), json!(ready));
                }
                json_ok(&val)
            }
            Err(e) => Ok(api_err_result(e)),
        }
    }

    /// Import an Inbox album into the Library with tag edits and optional cover
    /// art (`musicbrainz_art` release MBID or `art_base64`). Call `plan_import`
    /// first to verify no required tags or art are missing.
    #[tool(annotations(
        title = "Import Inbox album into Library",
        read_only_hint = false,
        destructive_hint = false,
        idempotent_hint = false,
        open_world_hint = true
    ))]
    async fn import_album(
        &self,
        Parameters(p): Parameters<ImportAlbumToolParams>,
    ) -> Result<CallToolResult, McpError> {
        let track_tags = match parse_track_tags(p.track_tags) {
            Ok(t) => t,
            Err(msg) => return Ok(tool_err(msg)),
        };
        match execute_import_unified(
            &self.state,
            p.album_id,
            p.album_tags,
            track_tags,
            p.musicbrainz_art,
            p.musicbrainz_release_group,
            p.art_base64,
        )
        .await
        {
            Ok(res) => json_ok(&res),
            Err(e) => Ok(api_err_result(e)),
        }
    }

    /// Undo the import of a Library album: deletes the Library copy (and any
    /// edits made there) and restores the untouched originals in the Inbox,
    /// from the trash folder if a Move import put them there. Possible when
    /// `get_album` says `undo_import`; requires its `version`.
    #[tool(annotations(
        title = "Undo album import",
        read_only_hint = false,
        destructive_hint = true,
        idempotent_hint = false,
        open_world_hint = false
    ))]
    async fn undo_import(
        &self,
        Parameters(p): Parameters<UndoImportToolParams>,
    ) -> Result<CallToolResult, McpError> {
        match undo_import(&self.state, p.album_id, p.version).await {
            Ok(undone) => json_ok(&undone),
            Err(e) => Ok(api_err_result(e)),
        }
    }

    /// Undo tag saves and folder restructuring: puts the files back as they were
    /// before each save (tags, embedded art, paths), latest save first. Saves are
    /// kept for Inbox setup's `trash_days`. One whose files have changed since is
    /// left alone: undo the later save first. If some are undone, the others are
    /// listed in `failed`; if none are, that's an error. An undo can't itself be
    /// undone.
    #[tool(annotations(
        title = "Undo tag saves and file moves",
        read_only_hint = false,
        destructive_hint = true,
        idempotent_hint = false,
        open_world_hint = false
    ))]
    async fn undo_saves(
        &self,
        Parameters(p): Parameters<UndoSavesToolParams>,
    ) -> Result<CallToolResult, McpError> {
        match undo_saves(&self.state, p.save_ids).await {
            Ok(undone) => json_ok(&undone),
            Err(e) => Ok(api_err_result(e)),
        }
    }

    /// Edit tags on a Library album (any catalog or custom tag kind; empty string
    /// removes a tag) and relocate files to match the current folder structure.
    /// Requires `version` from `get_album` for optimistic concurrency; supports
    /// `dry_run: true` to validate and preview file moves without touching disk.
    #[tool(annotations(
        title = "Update Library album tags",
        read_only_hint = false,
        destructive_hint = true,
        idempotent_hint = true,
        open_world_hint = false
    ))]
    async fn update_album_tags(
        &self,
        Parameters(p): Parameters<UpdateAlbumTagsToolParams>,
    ) -> Result<CallToolResult, McpError> {
        let track_tags = match parse_track_tags(p.track_tags) {
            Ok(t) => t,
            Err(msg) => return Ok(tool_err(msg)),
        };
        let base_tracks = p.base_tracks.map(|tracks| {
            tracks
                .into_iter()
                .map(|t| BaseTrack {
                    id: t.id,
                    rel_path: t.rel_path,
                })
                .collect()
        });
        if p.dry_run {
            match dry_run_album_tags(
                &self.state,
                p.album_id,
                p.version,
                base_tracks,
                p.album_tags,
                track_tags,
            )
            .await
            {
                Ok(res) => json_ok(&res),
                Err(e) => tag_write_err_result(e),
            }
        } else {
            match update_album_tags(
                &self.state,
                p.album_id,
                p.version,
                base_tracks,
                p.album_tags,
                track_tags,
            )
            .await
            {
                Ok(res) => json_ok(&res),
                Err(e) => tag_write_err_result(e),
            }
        }
    }

    /// Apply album-wide tag updates (e.g. `collection`, `genre`, `album_artist`,
    /// or custom tags) across up to 50 Library albums. Albums that already match
    /// are skipped; supports `dry_run: true` to preview changes first and streams
    /// progress notifications when a progressToken is supplied.
    #[tool(annotations(
        title = "Batch update Library album tags",
        read_only_hint = false,
        destructive_hint = true,
        idempotent_hint = true,
        open_world_hint = false
    ))]
    async fn batch_update_albums(
        &self,
        ctx: RequestContext<RoleServer>,
        Parameters(p): Parameters<BatchUpdateAlbumsToolParams>,
    ) -> Result<CallToolResult, McpError> {
        let progress_token = ctx.meta.get_progress_token();
        let peer = ctx.peer.clone();
        match batch_update_albums_with_progress(
            &self.state,
            p.album_ids,
            p.album_tags,
            p.dry_run,
            move |done, total, album_id| {
                let token = progress_token.clone();
                let peer = peer.clone();
                async move {
                    if let Some(token) = token {
                        let param = ProgressNotificationParam::new(token, done as f64)
                            .with_total(total as f64)
                            .with_message(format!(
                                "batch_update_albums: {done}/{total} ({album_id})"
                            ));
                        let _ = peer.notify_progress(param).await;
                    }
                }
            },
        )
        .await
        {
            Ok(res) => json_ok(&res),
            Err(e) => Ok(api_err_result(e)),
        }
    }

    /// Delete Inbox or Library albums. Moves deleted albums into the configured
    /// trash folder when set; if no trash folder is configured, refuses unless
    /// `confirm_permanent: true` is explicitly passed.
    #[tool(annotations(
        title = "Delete albums",
        read_only_hint = false,
        destructive_hint = true,
        idempotent_hint = false,
        open_world_hint = false
    ))]
    async fn delete_albums(
        &self,
        Parameters(p): Parameters<DeleteAlbumsToolParams>,
    ) -> Result<CallToolResult, McpError> {
        match delete_albums(&self.state, p.album_ids, p.confirm_permanent).await {
            Ok(outcome) => json_ok(&outcome),
            Err(e) => Ok(api_err_result(e)),
        }
    }

    /// Patch Library setup rules, folder structure, collections, custom tags,
    /// splitter, substitutions, art rules, or Library folder. Only supplied
    /// fields are modified; omitted fields stay unchanged.
    #[tool(annotations(
        title = "Update Library setup",
        read_only_hint = false,
        destructive_hint = true,
        idempotent_hint = true,
        open_world_hint = false
    ))]
    async fn update_library_setup(
        &self,
        Parameters(p): Parameters<UpdateLibrarySetupToolParams>,
    ) -> Result<CallToolResult, McpError> {
        let art = match p.art {
            Some(a) => {
                let placement = match a.placement.as_deref() {
                    Some(s) => match parse_placement(s) {
                        Ok(pl) => Some(pl),
                        Err(msg) => return Ok(tool_err(msg)),
                    },
                    None => None,
                };
                Some(ArtRulesPatch {
                    required: a.required,
                    placement,
                    file_name: a.file_name,
                })
            }
            None => None,
        };
        let substitutions = p.substitutions.map(|subs| {
            subs.into_iter()
                .map(|s| Substitution {
                    expression: s.expression,
                    tags: s.tags,
                })
                .collect()
        });
        let custom_tags = match p.custom_tags {
            Some(ct) => match convert_custom_tags(ct) {
                Ok(v) => Some(v),
                Err(msg) => return Ok(tool_err(msg)),
            },
            None => None,
        };
        let add_custom_tags = match p.add_custom_tags {
            Some(ct) => match convert_custom_tags(ct) {
                Ok(v) => Some(v),
                Err(msg) => return Ok(tool_err(msg)),
            },
            None => None,
        };
        let hide_tracks = p.hide_tracks.map(|h| HideTracksPatch {
            enabled: h.enabled,
            patterns: h.patterns,
        });
        let patch = LibrarySetupPatch {
            folder: p.folder,
            structure: p.structure,
            required_tags: p.required_tags,
            art,
            separator: p.separator,
            split_at: p.split_at,
            substitutions,
            collections: p.collections,
            add_collections: p.add_collections,
            remove_collections: p.remove_collections,
            custom_tags,
            add_custom_tags,
            remove_custom_tag_ids: p.remove_custom_tag_ids,
            hide_tracks,
        };
        match patch_library_setup(&self.state, patch).await {
            Ok((resp, rescan_triggered)) => {
                let mut val = serde_json::to_value(resp).map_err(|e| {
                    McpError::internal_error(format!("JSON serialization failed: {e}"), None)
                })?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("rescan_triggered".into(), json!(rescan_triggered));
                }
                json_ok(&val)
            }
            Err(e) => Ok(api_err_result(e)),
        }
    }

    /// Patch Inbox setup (ingest mode, autofill rules, Smart suggestion toggles,
    /// `keep_added`, trash folder/retention, Inbox/uploads folders). Only supplied
    /// fields are modified; the AcoustID API key is never exposed or changed.
    #[tool(annotations(
        title = "Update Inbox setup",
        read_only_hint = false,
        destructive_hint = true,
        idempotent_hint = true,
        open_world_hint = false
    ))]
    async fn update_inbox_setup(
        &self,
        Parameters(p): Parameters<UpdateInboxSetupToolParams>,
    ) -> Result<CallToolResult, McpError> {
        let ingest = match p.ingest.as_deref() {
            Some(s) => match parse_ingest_mode(s) {
                Ok(m) => Some(m),
                Err(msg) => return Ok(tool_err(msg)),
            },
            None => None,
        };
        let autofill = p.autofill.map(|a| AutofillPatch {
            album_artist_from_artist: a.album_artist_from_artist,
            various_artists: a.various_artists,
            artist_from_album_artist: a.artist_from_album_artist,
            album_tags_from_tracks: a.album_tags_from_tracks,
            single_track: a.single_track,
            single_disc: a.single_disc,
            disc_from_folder: a.disc_from_folder,
            totals: a.totals,
            track_from_file_name: a.track_from_file_name,
            title_from_file_name: a.title_from_file_name,
            album_from_folder: a.album_from_folder,
            year_from_folder: a.year_from_folder,
        });
        let suggestions = p.suggestions.map(|s| SuggestionsPatch {
            enabled: s.enabled,
            prefer_english: s.prefer_english,
            family_name_first: s.family_name_first,
            save_lookups: s.save_lookups,
        });
        let patch = InboxSetupPatch {
            ingest,
            folder: p.folder,
            uploads: p.uploads,
            autofill,
            suggestions,
            keep_added: p.keep_added,
            trash: p.trash,
            trash_days: p.trash_days,
        };
        match patch_inbox_setup(&self.state, patch).await {
            Ok((resp, rescan_triggered)) => {
                let mut val = serde_json::to_value(resp).map_err(|e| {
                    McpError::internal_error(format!("JSON serialization failed: {e}"), None)
                })?;
                if let Some(obj) = val.as_object_mut() {
                    obj.insert("rescan_triggered".into(), json!(rescan_triggered));
                }
                json_ok(&val)
            }
            Err(e) => Ok(api_err_result(e)),
        }
    }

    /// Preview (`dry_run: true`, default) or apply (`dry_run: false`) relocating
    /// every Library album that does not match the current folder structure.
    #[tool(annotations(
        title = "Restructure Library folders",
        read_only_hint = false,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false
    ))]
    async fn restructure_library(
        &self,
        Parameters(p): Parameters<RestructureLibraryToolParams>,
    ) -> Result<CallToolResult, McpError> {
        if p.dry_run {
            match preview_restructure(&self.state).await {
                Ok(preview) => json_ok(&json!({
                    "dry_run": true,
                    "preview": preview,
                })),
                Err(e) => Ok(api_err_result(e)),
            }
        } else {
            match apply_restructure(&self.state).await {
                Ok(done) => json_ok(&json!({
                    "dry_run": false,
                    "restructured": done,
                })),
                Err(e) => Ok(api_err_result(e)),
            }
        }
    }

    /// Trigger a full rescan of the Inbox and Library folders. Set `wait: true`
    /// to wait for the scan to finish (streaming MCP progress notifications when
    /// a progressToken is provided).
    #[tool(annotations(
        title = "Trigger Inbox and Library rescan",
        read_only_hint = false,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false
    ))]
    async fn trigger_rescan(
        &self,
        ctx: RequestContext<RoleServer>,
        Parameters(p): Parameters<TriggerRescanToolParams>,
    ) -> Result<CallToolResult, McpError> {
        let timeout_secs = p
            .timeout_secs
            .unwrap_or(DEFAULT_RESCAN_TIMEOUT_SECS)
            .clamp(5, MAX_RESCAN_TIMEOUT_SECS);
        let progress_token = ctx.meta.get_progress_token();
        let peer = ctx.peer.clone();
        let mut step = 0u32;
        let result = rescan_and_wait(
            &self.state,
            p.wait,
            Duration::from_secs(timeout_secs),
            move |progress| {
                let token = progress_token.clone();
                let peer = peer.clone();
                step += 1;
                async move {
                    if let Some(token) = token {
                        let param = ProgressNotificationParam::new(token, f64::from(step))
                            .with_message(format!(
                                "scan: {} ({} files read, {} albums)",
                                progress.phase, progress.files_read, progress.albums
                            ));
                        let _ = peer.notify_progress(param).await;
                    }
                }
            },
        )
        .await;
        match result {
            Ok(_) if !p.wait => json_ok(&json!({ "queued": true })),
            Ok(progress) => json_ok(&progress),
            Err(e) => Ok(api_err_result(e)),
        }
    }
}
