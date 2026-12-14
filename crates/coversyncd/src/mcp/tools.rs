//! MCP tool definitions and handlers (read-only discovery, cover art
//! inspection, Smart suggestions identification, and folder structure preview).

use std::collections::HashMap;
use std::time::Duration;

use base64::Engine;
use coversync_core::art::Art;
use coversync_core::db::CoverSource;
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
use crate::api::{ApiError, PreviewQuery, blocking, preview_structure};
use crate::ops::albums::{
    ListAlbumsParams, SortOrder, get_album_view, list_albums, list_tag_values,
};
use crate::ops::identify::{
    DEFAULT_IDENTIFY_TIMEOUT_SECS, MAX_IDENTIFY_TIMEOUT_SECS, fetch_mb_cover_bytes,
    identify_and_wait,
};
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
    /// track titles, genre, relative paths, and indexed tag values.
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
    /// `version` (for optimistic concurrency on edits/undo), `undo_import`,
    /// `incomplete`, and compacted file tags (`shared_tags`, `mixed_tags`, and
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
}
