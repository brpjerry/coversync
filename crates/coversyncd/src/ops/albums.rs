//! Album discovery, server-side filtering/sorting/pagination, tag faceting,
//! status counts, and compacted album tag views.

use std::collections::{BTreeMap, HashMap, HashSet};

use coversync_core::model::{Attention, Incomplete};
use coversync_core::{Album, AlbumDetail, Collection, Track, appearance, art, import, rules, tags};
use serde::{Deserialize, Serialize};

use crate::api::{ApiResult, blocking};
use crate::{AppState, Shared};

/// Sentinel value matching albums that have no value for a filtered tag kind.
pub const NONE_VALUE: &str = "__none__";
pub const DEFAULT_ALBUM_LIMIT: usize = 25;
pub const MAX_ALBUM_LIMIT: usize = 100;
pub const DEFAULT_TAG_VALUE_LIMIT: usize = 100;
pub const MAX_TAG_VALUE_LIMIT: usize = 500;

/// Load raw `Album` summaries by the current Library/Inbox setup rules.
pub fn load_albums(
    s: &AppState,
    collection: Collection,
    sort_keys: &[String],
    filter_keys: &[String],
) -> coversync_core::Result<Vec<Album>> {
    let albums = load_albums_and_tracks(s, collection, sort_keys, filter_keys)?;
    Ok(albums.into_iter().map(|(album, _)| album).collect())
}

/// [`load_albums`], each with its tracks in order, hidden ones left out.
pub fn load_albums_and_tracks(
    s: &AppState,
    collection: Collection,
    sort_keys: &[String],
    filter_keys: &[String],
) -> coversync_core::Result<Vec<(Album, Vec<Track>)>> {
    let setup = s.lib.library_setup()?;
    let mut required = import::required_kinds(&setup);
    if setup.rules.art.required {
        required.push(art::ART.to_string());
    }
    let required_refs: Vec<&str> = required.iter().map(String::as_str).collect();
    // Autofill only applies to Inbox albums, the ones still to be imported.
    let autofill = (collection == Collection::Inbox)
        .then(|| s.lib.inbox_setup().map(|i| i.autofill))
        .transpose()?;
    let template = setup.template().ok();
    let sort_refs: Vec<&str> = sort_keys.iter().map(String::as_str).collect();
    let filter_refs: Vec<&str> = filter_keys.iter().map(String::as_str).collect();
    s.lib.albums_and_tracks(
        collection,
        &sort_refs,
        &filter_refs,
        &setup.rules.splitter(),
        &required_refs,
        autofill.as_ref(),
        template.as_ref(),
    )
}

#[derive(Debug, Clone, Serialize)]
pub struct StatusCounts {
    pub inbox_albums: usize,
    pub library_albums: usize,
    pub inbox_needs_attention: usize,
    pub library_needs_attention: usize,
}

pub async fn status_counts(state: &Shared) -> ApiResult<StatusCounts> {
    blocking(state, |s| {
        let attention_key = vec![appearance::ATTENTION.to_string()];
        let inbox = load_albums(s, Collection::Inbox, &[], &attention_key)?;
        let library = load_albums(s, Collection::Library, &[], &attention_key)?;
        let needs = |a: &Album| a.attention.is_some() || a.incomplete.is_some();
        Ok(StatusCounts {
            inbox_albums: inbox.len(),
            library_albums: library.len(),
            inbox_needs_attention: inbox.iter().filter(|a| needs(a)).count(),
            library_needs_attention: library.iter().filter(|a| needs(a)).count(),
        })
    })
    .await
}

#[derive(Debug, Clone, Default)]
pub struct ListAlbumsParams {
    pub collection: Collection,
    pub query: Option<String>,
    /// Map of tag kind (or `"attention"` / `"needs_attention"`) -> accepted values.
    /// Values within a kind are ORed; multiple kinds are ANDed.
    /// Use `NONE_VALUE` (`"__none__"`) to match albums without a value for that kind.
    pub filters: HashMap<String, Vec<String>>,
    /// `Some(true)` = any album needing attention or incomplete;
    /// `Some(false)` = albums with nothing missing and not incomplete.
    pub needs_attention: Option<bool>,
    /// Match albums needing any of these specific attention labels/kinds
    /// (e.g. `"genre"`, `"Genre"`, `"Album art"`, `"Incomplete"`).
    pub attention_kinds: Vec<String>,
    pub incomplete_only: bool,
    pub missing_cover: bool,
    pub sort: Option<String>,
    /// When left out: newest first for `recent`/`added`, ascending otherwise.
    pub order: Option<SortOrder>,
    pub limit: Option<usize>,
    pub offset: usize,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum SortOrder {
    #[default]
    Asc,
    Desc,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

#[derive(Debug, Clone, Serialize)]
pub struct CompactAlbum {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub year: Option<i32>,
    pub genre: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub collection_tag: Option<String>,
    pub track_count: u32,
    #[serde(skip_serializing_if = "is_zero")]
    pub hidden_tracks: u32,
    pub duration_ms: u64,
    pub format: String,
    pub has_cover: bool,
    pub added_at: i64,
    pub collection: Collection,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub attention: Option<Attention>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub incomplete: Option<Incomplete>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ListAlbumsResult {
    pub total: usize,
    pub offset: usize,
    pub limit: usize,
    pub albums: Vec<CompactAlbum>,
}

fn normalize_filter_key(key: &str) -> &str {
    match key {
        "needs_attention" => appearance::ATTENTION,
        "year" => "date",
        other => other,
    }
}

fn normalize_sort_key(key: &str) -> &str {
    match key {
        "recent" | "added_at" => appearance::ADDED,
        "title" => "album",
        "artist" => "album_artist",
        "year" => "date",
        other => other,
    }
}

pub async fn list_albums(state: &Shared, params: ListAlbumsParams) -> ApiResult<ListAlbumsResult> {
    blocking(state, move |s| list_albums_sync(s, params)).await
}

fn list_albums_sync(
    s: &AppState,
    params: ListAlbumsParams,
) -> coversync_core::Result<ListAlbumsResult> {
    let limit = params
        .limit
        .unwrap_or(DEFAULT_ALBUM_LIMIT)
        .clamp(1, MAX_ALBUM_LIMIT);

    let setup = s.lib.library_setup()?;
    let custom = &setup.rules.custom_tags;

    let mut filter_keys: Vec<String> = vec![
        rules::COLLECTION.to_string(),
        appearance::ATTENTION.to_string(),
    ];
    for raw_key in params.filters.keys() {
        let key = normalize_filter_key(raw_key);
        if key != appearance::ATTENTION && !rules::is_known(key, custom) {
            return Err(coversync_core::Error::Invalid(format!(
                "Unknown filter tag kind '{raw_key}'."
            )));
        }
        if !filter_keys.iter().any(|k| k == key) {
            filter_keys.push(key.to_string());
        }
    }

    let sort_key = params
        .sort
        .as_deref()
        .map(normalize_sort_key)
        .unwrap_or("album_artist");
    let built_in_sort = matches!(
        sort_key,
        "album_artist" | "album" | "date" | "genre" | "added"
    );
    let mut sort_keys: Vec<String> = Vec::new();
    if !built_in_sort {
        if !rules::is_known(sort_key, custom) {
            return Err(coversync_core::Error::Invalid(format!(
                "Unknown sort key '{}'.",
                params.sort.as_deref().unwrap_or(sort_key)
            )));
        }
        sort_keys.push(sort_key.to_string());
    }

    let query_hits: Option<HashSet<String>> = match params.query.as_deref().map(str::trim) {
        Some(q) if !q.is_empty() => Some(s.lib.search_album_ids(params.collection, q)?),
        _ => None,
    };

    let mut albums = load_albums(s, params.collection, &sort_keys, &filter_keys)?;

    albums.retain(|album| {
        if let Some(hits) = &query_hits
            && !hits.contains(&album.id)
        {
            return false;
        }
        if params.incomplete_only && album.incomplete.is_none() {
            return false;
        }
        if params.missing_cover && album.has_cover {
            return false;
        }
        let has_attention = album.attention.is_some() || album.incomplete.is_some();
        if let Some(want) = params.needs_attention
            && has_attention != want
        {
            return false;
        }
        if !params.attention_kinds.is_empty() {
            let labels = album
                .filter_values
                .get(appearance::ATTENTION)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let missing_ids = album
                .attention
                .as_ref()
                .map(|a| a.missing.as_slice())
                .unwrap_or(&[]);
            let matched = params.attention_kinds.iter().any(|wanted| {
                if wanted == NONE_VALUE {
                    return labels.is_empty();
                }
                let w = wanted.trim().to_lowercase();
                labels.iter().any(|l| l.to_lowercase() == w)
                    || missing_ids.iter().any(|id| id.to_lowercase() == w)
                    || (w == "incomplete" && album.incomplete.is_some())
            });
            if !matched {
                return false;
            }
        }
        for (raw_key, wanted_values) in &params.filters {
            if wanted_values.is_empty() {
                continue;
            }
            let key = normalize_filter_key(raw_key);
            let present = album
                .filter_values
                .get(key)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let matched = wanted_values.iter().any(|wanted| {
                if wanted == NONE_VALUE {
                    present.is_empty()
                } else {
                    let wanted = wanted.to_lowercase();
                    present.iter().any(|v| v.to_lowercase() == wanted)
                }
            });
            if !matched {
                return false;
            }
        }
        true
    });

    let order = params.order.unwrap_or(if sort_key == appearance::ADDED {
        SortOrder::Desc
    } else {
        SortOrder::Asc
    });
    albums.sort_by(|a, b| {
        let ord = match sort_key {
            "added" => a
                .added_at
                .cmp(&b.added_at)
                .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase())),
            "album" => a
                .title
                .to_lowercase()
                .cmp(&b.title.to_lowercase())
                .then_with(|| a.artist.to_lowercase().cmp(&b.artist.to_lowercase())),
            "date" => a
                .year
                .cmp(&b.year)
                .then_with(|| a.artist.to_lowercase().cmp(&b.artist.to_lowercase()))
                .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase())),
            "genre" => a
                .genre
                .as_deref()
                .unwrap_or("")
                .to_lowercase()
                .cmp(&b.genre.as_deref().unwrap_or("").to_lowercase())
                .then_with(|| a.artist.to_lowercase().cmp(&b.artist.to_lowercase()))
                .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase())),
            "album_artist" => a
                .artist
                .to_lowercase()
                .cmp(&b.artist.to_lowercase())
                .then_with(|| a.year.cmp(&b.year))
                .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase())),
            extra => a
                .sort_values
                .get(extra)
                .map(|v| v.to_lowercase())
                .cmp(&b.sort_values.get(extra).map(|v| v.to_lowercase()))
                .then_with(|| a.artist.to_lowercase().cmp(&b.artist.to_lowercase()))
                .then_with(|| a.title.to_lowercase().cmp(&b.title.to_lowercase())),
        };
        match order {
            SortOrder::Asc => ord,
            SortOrder::Desc => ord.reverse(),
        }
    });

    let total = albums.len();
    let page = albums
        .into_iter()
        .skip(params.offset)
        .take(limit)
        .map(|a| {
            let collection_tag = a
                .filter_values
                .get(rules::COLLECTION)
                .and_then(|v| v.first())
                .cloned();
            CompactAlbum {
                id: a.id,
                title: a.title,
                artist: a.artist,
                year: a.year,
                genre: a.genre,
                collection_tag,
                track_count: a.track_count,
                hidden_tracks: a.hidden_tracks,
                duration_ms: a.duration_ms,
                format: a.format,
                has_cover: a.has_cover,
                added_at: a.added_at,
                collection: a.collection,
                attention: a.attention,
                incomplete: a.incomplete,
            }
        })
        .collect();

    Ok(ListAlbumsResult {
        total,
        offset: params.offset,
        limit,
        albums: page,
    })
}

#[derive(Debug, Clone, Serialize)]
pub struct TagValueCount {
    pub value: String,
    pub album_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct TagValuesResult {
    pub kind: String,
    pub total_distinct: usize,
    pub none_count: usize,
    pub values: Vec<TagValueCount>,
}

pub async fn list_tag_values(
    state: &Shared,
    collection: Collection,
    kind: String,
    query: Option<String>,
    limit: Option<usize>,
) -> ApiResult<TagValuesResult> {
    blocking(state, move |s| {
        let setup = s.lib.library_setup()?;
        let custom = &setup.rules.custom_tags;
        let normalized = normalize_filter_key(&kind);
        if normalized != appearance::ATTENTION && !rules::is_known(normalized, custom) {
            return Err(coversync_core::Error::Invalid(format!(
                "Unknown tag kind '{kind}'."
            )));
        }
        let limit = limit
            .unwrap_or(DEFAULT_TAG_VALUE_LIMIT)
            .clamp(1, MAX_TAG_VALUE_LIMIT);
        let albums = load_albums(s, collection, &[], &[normalized.to_string()])?;
        let mut counts: HashMap<String, usize> = HashMap::new();
        let mut none_count = 0usize;
        for album in &albums {
            let vals = album
                .filter_values
                .get(normalized)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            if vals.is_empty() {
                none_count += 1;
            } else {
                for v in vals {
                    *counts.entry(v.clone()).or_insert(0) += 1;
                }
            }
        }
        let needle = query.as_deref().map(|q| q.trim().to_lowercase());
        let mut values: Vec<TagValueCount> = counts
            .into_iter()
            .filter(|(v, _)| match needle.as_deref() {
                Some(q) if !q.is_empty() => v.to_lowercase().contains(q),
                _ => true,
            })
            .map(|(value, album_count)| TagValueCount { value, album_count })
            .collect();
        values.sort_by(|a, b| {
            b.album_count
                .cmp(&a.album_count)
                .then_with(|| a.value.to_lowercase().cmp(&b.value.to_lowercase()))
        });
        let total_distinct = values.len();
        values.truncate(limit);
        Ok(TagValuesResult {
            kind: normalized.to_string(),
            total_distinct,
            none_count,
            values,
        })
    })
    .await
}

/// Compact tag representation for an album: shared tags appear once, while
/// per-track fields (`title`, `track_number`, `disc_number`) and tags that
/// differ across tracks appear on each track.
#[derive(Debug, Clone, Serialize)]
pub struct CompactAlbumTags {
    pub shared_tags: BTreeMap<String, String>,
    pub mixed_tags: Vec<String>,
    pub tracks: Vec<CompactTrackTags>,
}

#[derive(Debug, Clone, Serialize)]
pub struct CompactTrackTags {
    pub id: i64,
    pub rel_path: String,
    pub tags: BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub readonly_tags: Option<Vec<(String, String)>>,
}

#[derive(Debug, Clone, Serialize)]
pub struct AlbumView {
    #[serde(flatten)]
    pub detail: AlbumDetail,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tags: Option<CompactAlbumTags>,
}

/// Tag kinds that are always shown per track in `CompactAlbumTags`.
const ALWAYS_PER_TRACK: &[&str] = &["title", "track_number", "disc_number"];

pub async fn get_album_view(
    state: &Shared,
    album_id: String,
    include_tags: bool,
    include_readonly_tags: bool,
) -> ApiResult<AlbumView> {
    blocking(state, move |s| {
        if !include_tags {
            let detail = s
                .lib
                .album(&album_id)?
                .ok_or(coversync_core::Error::NotFound)?;
            return Ok(AlbumView { detail, tags: None });
        }
        let _files = s.tag_files.read().unwrap_or_else(|e| e.into_inner());
        let lib_setup = s.lib.library_setup()?;
        let separator = &lib_setup.rules.separator;
        let custom = &lib_setup.rules.custom_tags;
        for _ in 0..3 {
            let detail = s
                .lib
                .album(&album_id)?
                .ok_or(coversync_core::Error::NotFound)?;
            let mut raw_tracks = Vec::with_capacity(detail.tracks.len());
            for t in &detail.tracks {
                let (path, _) = s
                    .lib
                    .track_root(t.id)?
                    .ok_or(coversync_core::Error::NotFound)?;
                let ft = tags::file_tags_with_custom(&path, separator, custom)?;
                raw_tracks.push((t.id, t.rel_path.clone(), ft));
            }
            let now = s.lib.album(&album_id)?.map(|d| d.version);
            if now.as_ref() == Some(&detail.version) {
                let compact = compact_tags(raw_tracks, include_readonly_tags);
                return Ok(AlbumView {
                    detail,
                    tags: Some(compact),
                });
            }
        }
        Err(coversync_core::Error::Invalid(
            "The album changed while reading its tags. Try again.".into(),
        ))
    })
    .await
}

fn compact_tags(
    raw: Vec<(i64, String, tags::FileTags)>,
    include_readonly: bool,
) -> CompactAlbumTags {
    let mut all_keys: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for (_, _, ft) in &raw {
        for k in ft.values.keys() {
            all_keys.insert(k.clone());
        }
    }
    let mut shared_tags = BTreeMap::new();
    let mut mixed_tags = Vec::new();
    for key in &all_keys {
        if ALWAYS_PER_TRACK.contains(&key.as_str()) {
            continue;
        }
        let first = raw.first().and_then(|(_, _, ft)| ft.values.get(key));
        let identical = first.is_some() && raw.iter().all(|(_, _, ft)| ft.values.get(key) == first);
        if identical {
            if let Some(val) = first {
                shared_tags.insert(key.clone(), val.clone());
            }
        } else {
            mixed_tags.push(key.clone());
        }
    }
    let tracks = raw
        .into_iter()
        .map(|(id, rel_path, ft)| {
            let mut per_track = BTreeMap::new();
            for (k, v) in ft.values {
                if !shared_tags.contains_key(&k) {
                    per_track.insert(k, v);
                }
            }
            CompactTrackTags {
                id,
                rel_path,
                tags: per_track,
                readonly_tags: include_readonly.then_some(ft.other),
            }
        })
        .collect();
    CompactAlbumTags {
        shared_tags,
        mixed_tags,
        tracks,
    }
}
