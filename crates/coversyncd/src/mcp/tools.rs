//! MCP tool definitions and handlers (discovery, cover art, Smart suggestions
//! identification, import, tag editing, setup, and maintenance).

use std::collections::HashMap;
use std::time::Duration;

use base64::Engine;
use coversync_core::Collection;
use coversync_core::art::Art;
use coversync_core::db::CoverSource;
use coversync_core::identify::{Identification, Suggestion};
use coversync_core::import::ImportPlan;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{
    CallToolResult, ContentBlock, IntoContents, ProgressNotificationParam, ProgressToken,
};
use rmcp::service::{Peer, RequestContext, RoleServer};
use rmcp::{tool, tool_router};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::resources;
use super::server::CoversyncMcp;
use crate::api::{ApiError, BaseTrack, PreviewQuery, TagWriteError, blocking, preview_structure};
use crate::ops::albums::{ListAlbumsParams, get_album_view, list_albums, list_tag_values};
use crate::ops::identify::{
    DEFAULT_IDENTIFY_TIMEOUT_SECS, DEFAULT_RESCAN_TIMEOUT_SECS, MAX_IDENTIFY_TIMEOUT_SECS,
    MAX_RESCAN_TIMEOUT_SECS, fetch_mb_cover_bytes, identify_and_wait, rescan_and_wait,
};
use crate::ops::import::{ImportParams, execute_import_unified, plan_import_unified, undo_import};
use crate::ops::maintenance::{apply_restructure, delete_albums, preview_restructure};
use crate::ops::saves::undo_saves;
use crate::ops::setup::{
    InboxSetupPatch, LibrarySetupPatch, patch_inbox_setup, patch_library_setup,
};
use crate::ops::tags::{batch_update_albums_with_progress, dry_run_album_tags, update_album_tags};
use crate::spawn_scan;
use crate::suggest::IdentifyRequest;

/// Why a tool did nothing: the text of its reply, which is marked as an error.
pub struct ToolError(String);

impl From<ApiError> for ToolError {
    fn from(e: ApiError) -> Self {
        ToolError(e.1)
    }
}

impl From<TagWriteError> for ToolError {
    fn from(e: TagWriteError) -> Self {
        match e {
            TagWriteError::Api(e) => e.into(),
            TagWriteError::Conflict(c) => {
                let conflict = json!({ "conflict": true, "error": c.error, "album": c.album });
                ToolError(conflict.to_string())
            }
        }
    }
}

impl IntoContents for ToolError {
    fn into_contents(self) -> Vec<ContentBlock> {
        vec![ContentBlock::text(self.0)]
    }
}

type ToolResult = Result<CallToolResult, ToolError>;

fn json_ok(value: &impl Serialize) -> ToolResult {
    let text = serde_json::to_string(value).expect("replies serialize");
    Ok(CallToolResult::success(vec![ContentBlock::text(text)]))
}

/// Tells the client how far a call is, if it asked for that. MCP progress has
/// to keep increasing, but the stages of an identification or a scan each count
/// from 0, so this counts the messages.
struct ProgressReporter {
    token: Option<ProgressToken>,
    peer: Peer<RoleServer>,
    sent: u32,
}

impl ProgressReporter {
    fn new(ctx: &RequestContext<RoleServer>) -> Self {
        Self {
            token: ctx.meta.get_progress_token(),
            peer: ctx.peer.clone(),
            sent: 0,
        }
    }

    fn send(&mut self, total: Option<usize>, message: String) -> impl Future<Output = ()> + use<> {
        let progress = self.token.clone().map(|token| {
            let mut p = ProgressNotificationParam::new(token, f64::from(self.sent));
            p.total = total.map(|t| t as f64);
            p.with_message(message)
        });
        self.sent += 1;
        let peer = self.peer.clone();
        async move {
            if let Some(progress) = progress {
                let _ = peer.notify_progress(progress).await;
            }
        }
    }
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct GetSetupParams {
    /// Which section to return: "all" (default), "library", or "inbox".
    #[serde(default)]
    pub section: Option<String>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListTagValuesToolParams {
    /// Which collection to inspect: "inbox" or "library".
    pub collection: Collection,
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

#[derive(Deserialize, JsonSchema)]
pub struct IdentifyAlbumToolParams {
    #[serde(flatten)]
    pub request: IdentifyRequest,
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

fn default_true() -> bool {
    true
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

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UpdateAlbumTagsToolParams {
    /// Library album ID to edit.
    pub album_id: String,
    /// The album's `version` from `get_album` (required for optimistic concurrency).
    pub version: String,
    /// Optional track snapshot (`id` and `rel_path` from `get_album`) for conflict detection
    /// even if a concurrent edit renamed the album and changed its ID.
    #[serde(default)]
    pub base_tracks: Option<Vec<BaseTrack>>,
    /// Tag values applied to every track (catalog or custom tag kind -> value;
    /// empty string "" removes the tag). Leave both `album_tags` and `track_tags`
    /// empty to relocate the album to match the current folder structure without editing tags.
    #[serde(default)]
    pub album_tags: HashMap<String, String>,
    /// Per-track tag overrides keyed by integer track ID as a string (e.g. "42": {"title": "..."}).
    #[serde(default)]
    #[schemars(with = "HashMap<String, HashMap<String, String>>")]
    pub track_tags: HashMap<i64, HashMap<String, String>>,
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

/// An identification with the suggestions that all its tracks share moved to
/// the album, so releases with many tracks stay short.
#[derive(Serialize)]
pub(super) struct IdentifyReply {
    pub(super) album_suggestions: Vec<Suggestion>,
    #[serde(flatten)]
    pub(super) found: Identification,
}

pub(super) fn identify_reply(mut found: Identification) -> IdentifyReply {
    let mut album_suggestions = Vec::new();
    if let [first, others @ ..] = found.tracks.as_slice()
        && !others.is_empty()
    {
        let shared = |s: &&Suggestion| others.iter().all(|t| t.suggestions.contains(s));
        album_suggestions = first.suggestions.iter().filter(shared).cloned().collect();
    }
    for t in &mut found.tracks {
        t.suggestions.retain(|s| !album_suggestions.contains(s));
    }
    IdentifyReply {
        album_suggestions,
        found,
    }
}

#[derive(Serialize)]
struct PlanReply {
    #[serde(flatten)]
    plan: ImportPlan,
    ready: bool,
}

#[derive(Serialize)]
struct SetupReply<T> {
    #[serde(flatten)]
    setup: T,
    rescan_triggered: bool,
}

#[tool_router(vis = "pub(crate)")]
impl CoversyncMcp {
    /// Get coversync daemon status, scan progress, whether files are being hashed,
    /// the Library's change counter, and Inbox/Library album counts (including
    /// how many need attention).
    #[tool(annotations(
        title = "Get server status",
        read_only_hint = true,
        destructive_hint = false,
        idempotent_hint = true,
        open_world_hint = false
    ))]
    async fn get_status(&self) -> ToolResult {
        json_ok(&resources::status_json(&self.state).await?)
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
    async fn get_setup(&self, Parameters(params): Parameters<GetSetupParams>) -> ToolResult {
        let section = params.section.as_deref().unwrap_or("all").trim();
        let value = match section {
            "all" | "" => json!({
                "library": resources::library_setup_json(&self.state).await?,
                "inbox": resources::inbox_setup_json(&self.state).await?,
            }),
            "library" => resources::library_setup_json(&self.state).await?,
            "inbox" => resources::inbox_setup_json(&self.state).await?,
            other => {
                return Err(ToolError(format!(
                    "Invalid section '{other}': expected 'all', 'library', or 'inbox'."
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
    async fn list_albums(&self, Parameters(p): Parameters<ListAlbumsParams>) -> ToolResult {
        json_ok(&list_albums(&self.state, p).await?)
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
    ) -> ToolResult {
        json_ok(&list_tag_values(&self.state, p.collection, p.kind, p.query, p.limit).await?)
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
    async fn get_album(&self, Parameters(p): Parameters<GetAlbumToolParams>) -> ToolResult {
        json_ok(
            &get_album_view(
                &self.state,
                p.album_id,
                p.include_tags,
                p.include_readonly_tags,
            )
            .await?,
        )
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
    ) -> ToolResult {
        let size = p.size.unwrap_or(512).clamp(256, 1024);
        let album_id = p.album_id;
        let _moving = self.state.moving.read().await;
        let id_c = album_id.clone();
        let read = blocking(&self.state, move |s| {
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
        });
        let (title, cover_version, source, width, height, mime, bytes) = read.await?;
        let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
        let meta = json!({
            "album_id": album_id,
            "title": title,
            "source": source,
            "cover_version": cover_version,
            "width": width,
            "height": height,
            "mime_type": mime,
        });
        Ok(CallToolResult::success(vec![
            ContentBlock::text(meta.to_string()),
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
    async fn get_inbox_coverage(&self) -> ToolResult {
        let coverage = blocking(&self.state, |s| {
            let autofill = s.lib.inbox_setup()?.autofill;
            s.lib.tag_coverage(Some(&autofill))
        });
        json_ok(&coverage.await?)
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
    ) -> ToolResult {
        let timeout_secs = p
            .timeout_secs
            .unwrap_or(DEFAULT_IDENTIFY_TIMEOUT_SECS)
            .clamp(5, MAX_IDENTIFY_TIMEOUT_SECS);
        let mut progress = ProgressReporter::new(&ctx);
        let found = identify_and_wait(
            &self.state,
            p.request,
            Duration::from_secs(timeout_secs),
            move |stage, done, total| {
                progress.send(None, format!("identify: {stage:?} ({done}/{total})"))
            },
        )
        .await?;
        json_ok(&identify_reply(found))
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
    ) -> ToolResult {
        let max_width = p.max_width.unwrap_or(512).clamp(256, 1024);
        let fetched = fetch_mb_cover_bytes(
            &self.state,
            p.release_id.clone(),
            p.release_group_id,
            p.front,
        )
        .await?;
        let Some(cover) = fetched else {
            return Err(ToolError(format!(
                "Cover Art Archive has no front cover for release '{}'.",
                p.release_id
            )));
        };
        let scaled = blocking(&self.state, move |_| {
            let art = Art::new(cover.bytes)?;
            let (bytes, _) = art.device_file(Some(max_width))?;
            let mime = coversync_core::art::media_type(&bytes);
            Ok((cover.meta, bytes, mime))
        });
        let (meta, bytes, mime) = scaled.await?;
        let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
        let summary = json!({
            "release_id": p.release_id,
            "from": meta.from,
            "original_width": meta.width,
            "original_height": meta.height,
            "returned_max_width": max_width,
            "mime_type": mime,
        });
        Ok(CallToolResult::success(vec![
            ContentBlock::text(summary.to_string()),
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
        Parameters(q): Parameters<PreviewQuery>,
    ) -> ToolResult {
        json_ok(&preview_structure(&self.state, q).await?)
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
    async fn plan_import(&self, Parameters(p): Parameters<ImportParams>) -> ToolResult {
        let plan = plan_import_unified(&self.state, p).await?;
        let ready = plan.ready();
        json_ok(&PlanReply { plan, ready })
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
    async fn import_album(&self, Parameters(p): Parameters<ImportParams>) -> ToolResult {
        json_ok(&execute_import_unified(&self.state, p).await?)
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
    async fn undo_import(&self, Parameters(p): Parameters<UndoImportToolParams>) -> ToolResult {
        json_ok(&undo_import(&self.state, p.album_id, p.version).await?)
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
    async fn undo_saves(&self, Parameters(p): Parameters<UndoSavesToolParams>) -> ToolResult {
        json_ok(&undo_saves(&self.state, p.save_ids).await?)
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
    ) -> ToolResult {
        if p.dry_run {
            json_ok(
                &dry_run_album_tags(
                    &self.state,
                    p.album_id,
                    p.version,
                    p.base_tracks,
                    p.album_tags,
                    p.track_tags,
                )
                .await?,
            )
        } else {
            json_ok(
                &update_album_tags(
                    &self.state,
                    p.album_id,
                    p.version,
                    p.base_tracks,
                    p.album_tags,
                    p.track_tags,
                )
                .await?,
            )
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
    ) -> ToolResult {
        let mut progress = ProgressReporter::new(&ctx);
        let done = batch_update_albums_with_progress(
            &self.state,
            p.album_ids,
            p.album_tags,
            p.dry_run,
            move |done, total, album_id| {
                progress.send(
                    Some(total),
                    format!("batch_update_albums: {done}/{total} ({album_id})"),
                )
            },
        )
        .await?;
        json_ok(&done)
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
    async fn delete_albums(&self, Parameters(p): Parameters<DeleteAlbumsToolParams>) -> ToolResult {
        json_ok(&delete_albums(&self.state, p.album_ids, p.confirm_permanent).await?)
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
        Parameters(patch): Parameters<LibrarySetupPatch>,
    ) -> ToolResult {
        let (setup, rescan_triggered) = patch_library_setup(&self.state, patch).await?;
        json_ok(&SetupReply {
            setup,
            rescan_triggered,
        })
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
        Parameters(patch): Parameters<InboxSetupPatch>,
    ) -> ToolResult {
        let (setup, rescan_triggered) = patch_inbox_setup(&self.state, patch).await?;
        json_ok(&SetupReply {
            setup,
            rescan_triggered,
        })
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
    ) -> ToolResult {
        json_ok(&if p.dry_run {
            json!({ "dry_run": true, "preview": preview_restructure(&self.state).await? })
        } else {
            json!({ "dry_run": false, "restructured": apply_restructure(&self.state).await? })
        })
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
    ) -> ToolResult {
        if !p.wait {
            spawn_scan(self.state.clone());
            return json_ok(&json!({ "queued": true }));
        }
        let timeout_secs = p
            .timeout_secs
            .unwrap_or(DEFAULT_RESCAN_TIMEOUT_SECS)
            .clamp(5, MAX_RESCAN_TIMEOUT_SECS);
        let mut progress = ProgressReporter::new(&ctx);
        let done = rescan_and_wait(
            &self.state,
            Duration::from_secs(timeout_secs),
            move |scan| {
                progress.send(
                    None,
                    format!(
                        "scan: {} ({} files read, {} albums)",
                        scan.phase, scan.files_read, scan.albums
                    ),
                )
            },
        )
        .await?;
        json_ok(&done)
    }
}
