//! Library rules: the conditions every file coversync manages must meet.
//!
//! Tag kinds use coversync's own stable ids, each mapped to one or more lofty
//! keys so the same requirement works across FLAC, MP3, MP4 and the rest.

use std::collections::HashSet;

use lofty::tag::{ItemKey, Tag, TagType};
use serde::{Deserialize, Serialize};

use crate::{Error, Result};

/// Group id for user-defined custom tags (shown right below `core` in Rules).
pub const CUSTOM_GROUP: &str = "custom";
pub const MAX_CUSTOM_TAGS: usize = 64;
const MAX_CUSTOM_LABEL: usize = 64;
const MAX_CUSTOM_ID: usize = 64;

/// Whether a custom tag is normally edited once per album or per track.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
#[serde(rename_all = "lowercase")]
pub enum CustomTagScope {
    #[default]
    Album,
    Track,
}

/// A user-defined free-text tag configured in Custom tags setup.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schemars", derive(schemars::JsonSchema))]
pub struct CustomTag {
    /// Stable catalog id and folder-structure variable name (`[a-z][a-z0-9_]*`).
    /// Derived from `label` when left empty.
    #[serde(default)]
    pub id: String,
    /// Display name shown in Setup, Rules, Tag editor, Import, Filters, etc.
    pub label: String,
    /// Whether this tag is normally edited once per album or per track.
    #[serde(default)]
    pub scope: CustomTagScope,
}

impl CustomTag {
    /// Tag field name stored in audio files: Vorbis comment name, ID3v2 `TXXX`
    /// description, and MP4 `----:com.apple.iTunes:` atom name.
    pub fn file_key(&self) -> String {
        self.id.to_ascii_uppercase()
    }
}

/// Owned tag group descriptor returned to API clients (built-in + optional Custom).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct GroupInfo {
    pub id: String,
    pub label: String,
}

/// Owned tag kind descriptor returned to API clients (built-in + Custom).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct KindInfo {
    pub id: String,
    pub label: String,
    pub group: String,
}

#[derive(Debug, Serialize)]
pub struct TagGroup {
    pub id: &'static str,
    pub label: &'static str,
}

#[derive(Debug, Serialize)]
pub struct TagKind {
    pub id: &'static str,
    pub label: &'static str,
    pub group: &'static str,
    /// Present when the file has any of these keys with a non-empty value.
    #[serde(skip)]
    pub keys: &'static [ItemKey],
}

pub const GROUPS: &[TagGroup] = &[
    TagGroup {
        id: "core",
        label: "Core",
    },
    TagGroup {
        id: "release",
        label: "Release",
    },
    TagGroup {
        id: "credits",
        label: "Credits",
    },
    TagGroup {
        id: "work",
        label: "Work & style",
    },
    TagGroup {
        id: "sorting",
        label: "Sorting",
    },
    TagGroup {
        id: "ids",
        label: "Identifiers",
    },
    TagGroup {
        id: "loudness",
        label: "Loudness",
    },
    TagGroup {
        id: "technical",
        label: "Technical",
    },
    TagGroup {
        id: "links",
        label: "Links",
    },
];

macro_rules! kinds {
    ($($group:literal => [$($id:literal, $label:literal, [$($key:ident),*];)+])+) => {
        &[$($(TagKind { id: $id, label: $label, group: $group, keys: &[$(ItemKey::$key),*] },)+)+]
    };
}

/// Every tag kind a rule can refer to, in display order. Podcast, internet
/// radio, TV show and Apple-internal keys are left out. [`COLLECTION`] is
/// coversync's own, which lofty has no key for (see `tags`).
pub const CATALOG: &[TagKind] = kinds! {
    "core" => [
        "title", "Title", [TrackTitle];
        "artist", "Artist", [TrackArtist];
        "album", "Album", [AlbumTitle];
        "album_artist", "Album artist", [AlbumArtist];
        "track_number", "Track number", [TrackNumber];
        "track_total", "Track total", [TrackTotal];
        "disc_number", "Disc number", [DiscNumber];
        "disc_total", "Disc total", [DiscTotal];
        "date", "Year", [RecordingDate, Year];
        "genre", "Genre", [Genre];
    ]
    "release" => [
        "release_date", "Release date", [ReleaseDate];
        "original_date", "Original release date", [OriginalReleaseDate];
        "label", "Label", [Label];
        "publisher", "Publisher", [Publisher];
        "catalog_number", "Catalog number", [CatalogNumber];
        "barcode", "Barcode", [Barcode];
        "release_country", "Release country", [ReleaseCountry];
        "release_type", "Release type", [MusicBrainzReleaseType];
        "media", "Media", [OriginalMediaType];
        "compilation", "Compilation flag", [FlagCompilation];
        "disc_subtitle", "Disc subtitle", [SetSubtitle];
        "copyright", "Copyright", [CopyrightMessage];
        "license", "License", [License];
    ]
    "credits" => [
        "artists", "Artists (multi-value)", [TrackArtists];
        "album_artists", "Album artists (multi-value)", [AlbumArtists];
        "composer", "Composer", [Composer];
        "lyricist", "Lyricist", [Lyricist];
        "writer", "Writer", [Writer];
        "arranger", "Arranger", [Arranger];
        "conductor", "Conductor", [Conductor];
        "performer", "Performer", [Performer];
        "producer", "Producer", [Producer];
        "engineer", "Engineer", [Engineer];
        "mix_engineer", "Mix engineer", [MixEngineer];
        "mix_dj", "Mix DJ", [MixDj];
        "remixer", "Remixer", [Remixer];
        "director", "Director", [Director];
        "original_artist", "Original artist", [OriginalArtist];
        "original_lyricist", "Original lyricist", [OriginalLyricist];
        "original_album", "Original album", [OriginalAlbumTitle];
    ]
    "work" => [
        "subtitle", "Subtitle", [TrackSubtitle];
        "grouping", "Grouping", [ContentGroup];
        "collection", "Collection", [];
        "work", "Work", [Work];
        "movement", "Movement", [Movement];
        "movement_number", "Movement number", [MovementNumber];
        "movement_total", "Movement total", [MovementTotal];
        "mood", "Mood", [Mood];
        "bpm", "BPM", [Bpm, IntegerBpm];
        "key", "Initial key", [InitialKey];
        "language", "Language", [Language];
        "script", "Script", [Script];
        "lyrics", "Lyrics", [Lyrics, UnsyncLyrics];
        "comment", "Comment", [Comment];
        "description", "Description", [Description];
        "rating", "Rating", [Popularimeter];
        "advisory", "Parental advisory", [ParentalAdvisory];
    ]
    "sorting" => [
        "title_sort", "Title sort", [TrackTitleSortOrder];
        "artist_sort", "Artist sort", [TrackArtistSortOrder];
        "album_sort", "Album sort", [AlbumTitleSortOrder];
        "album_artist_sort", "Album artist sort", [AlbumArtistSortOrder];
        "composer_sort", "Composer sort", [ComposerSortOrder];
    ]
    "ids" => [
        "isrc", "ISRC", [Isrc];
        "mb_recording_id", "MusicBrainz recording ID", [MusicBrainzRecordingId];
        "mb_track_id", "MusicBrainz track ID", [MusicBrainzTrackId];
        "mb_release_id", "MusicBrainz release ID", [MusicBrainzReleaseId];
        "mb_release_group_id", "MusicBrainz release group ID", [MusicBrainzReleaseGroupId];
        "mb_artist_id", "MusicBrainz artist ID", [MusicBrainzArtistId];
        "mb_release_artist_id", "MusicBrainz release artist ID", [MusicBrainzReleaseArtistId];
        "mb_work_id", "MusicBrainz work ID", [MusicBrainzWorkId];
        "acoustid", "AcoustID", [AcoustId];
        "acoustid_fingerprint", "AcoustID fingerprint", [AcoustIdFingerprint];
    ]
    "loudness" => [
        "rg_track_gain", "ReplayGain track gain", [ReplayGainTrackGain];
        "rg_track_peak", "ReplayGain track peak", [ReplayGainTrackPeak];
        "rg_album_gain", "ReplayGain album gain", [ReplayGainAlbumGain];
        "rg_album_peak", "ReplayGain album peak", [ReplayGainAlbumPeak];
        "r128_track_gain", "R128 track gain", [R128TrackGain];
        "r128_album_gain", "R128 album gain", [R128AlbumGain];
    ]
    "technical" => [
        "encoded_by", "Encoded by", [EncodedBy];
        "encoder", "Encoder", [EncoderSoftware];
        "encoder_settings", "Encoder settings", [EncoderSettings];
        "encoding_time", "Encoding time", [EncodingTime];
        "tagging_time", "Tagging time", [TaggingTime];
        "length", "Length", [Length];
        "original_filename", "Original filename", [OriginalFileName];
        "file_owner", "File owner", [FileOwner];
    ]
    "links" => [
        "artist_url", "Artist URL", [TrackArtistUrl];
        "audio_file_url", "Audio file URL", [AudioFileUrl];
        "audio_source_url", "Audio source URL", [AudioSourceUrl];
        "commercial_url", "Commercial info URL", [CommercialInformationUrl];
        "copyright_url", "Copyright URL", [CopyrightUrl];
        "payment_url", "Payment URL", [PaymentUrl];
        "publisher_url", "Publisher URL", [PublisherUrl];
    ]
};

/// Groups albums, of a franchise say, for the folder structure: one of
/// Library setup's [`Rules::collections`], picked on import.
pub const COLLECTION: &str = "collection";

/// A sensible starting point for "require tags".
pub const ESSENTIALS: &[&str] = &[
    "title",
    "artist",
    "album",
    "album_artist",
    "track_number",
    "date",
    "genre",
];

/// Derive a lowercase ASCII identifier from a custom tag display label
/// (e.g. `"Anime Series"` -> `"anime_series"`).
pub fn derive_custom_id(label: &str) -> String {
    let mut out = String::new();
    let mut prev_sep = false;
    for ch in label.chars() {
        if ch.is_ascii_alphanumeric() {
            if prev_sep && !out.is_empty() {
                out.push('_');
            }
            out.push(ch.to_ascii_lowercase());
            prev_sep = false;
        } else {
            prev_sep = true;
        }
    }
    out
}

/// Reserved identifiers that a custom tag id cannot take (template keywords,
/// virtual variables, or browser sort/filter keys).
const RESERVED_CUSTOM_IDS: &[&str] = &[
    "year",
    "multi_disc",
    "single",
    "if",
    "elif",
    "else",
    "endif",
    "and",
    "or",
    "not",
    "in",
    "added",
    "attention",
    crate::art::ART,
    "custom",
    COLLECTION,
];

fn validate_custom_id(id: &str, label: &str) -> Result<()> {
    if id.is_empty() {
        return Err(Error::Invalid(format!(
            "Custom tag '{label}' needs an ASCII name (letters and digits) so it can be used as a variable and file tag."
        )));
    }
    if id.len() > MAX_CUSTOM_ID {
        return Err(Error::Invalid(format!(
            "Custom tag '{label}' produces a variable name longer than {MAX_CUSTOM_ID} characters."
        )));
    }
    let bytes = id.as_bytes();
    if !bytes[0].is_ascii_lowercase()
        || !bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_')
    {
        return Err(Error::Invalid(format!(
            "Custom tag ID '{id}' must start with a letter and use only lowercase letters, digits, and underscores."
        )));
    }
    if RESERVED_CUSTOM_IDS.contains(&id) || kind(id).is_some() {
        return Err(Error::Invalid(format!(
            "Custom tag '{label}' conflicts with the built-in name '{id}'."
        )));
    }
    let key = id.to_ascii_uppercase();
    if ItemKey::from_key(TagType::VorbisComments, &key).is_some()
        || ItemKey::from_key(TagType::Id3v2, &key).is_some()
        || ItemKey::from_key(TagType::Id3v2, &format!("TXXX:{key}")).is_some()
        || ItemKey::from_key(TagType::Mp4Ilst, &format!("----:com.apple.iTunes:{key}")).is_some()
    {
        return Err(Error::Invalid(format!(
            "Custom tag '{label}' conflicts with the standard audio tag '{key}'."
        )));
    }
    Ok(())
}

/// Validate and normalize configured custom tags, dropping completely blank rows.
pub fn normalize_custom_tags(tags: Vec<CustomTag>) -> Result<Vec<CustomTag>> {
    let mut out = Vec::new();
    let mut seen_ids = HashSet::new();
    let mut seen_labels = HashSet::new();
    for tag in tags {
        let label = tag.label.trim().to_string();
        let raw_id = tag.id.trim().to_string();
        if label.is_empty() && raw_id.is_empty() {
            continue;
        }
        if label.is_empty() {
            return Err(Error::Invalid(format!(
                "Custom tag '{raw_id}' needs a name."
            )));
        }
        if label.chars().count() > MAX_CUSTOM_LABEL || label.chars().any(char::is_control) {
            return Err(Error::Invalid(format!(
                "Custom tag '{label}' can have at most {MAX_CUSTOM_LABEL} characters and no control characters."
            )));
        }
        let id = if raw_id.is_empty() {
            derive_custom_id(&label)
        } else {
            raw_id
        };
        validate_custom_id(&id, &label)?;
        if let Some(built_in) = CATALOG
            .iter()
            .find(|k| k.label.eq_ignore_ascii_case(&label))
        {
            return Err(Error::Invalid(format!(
                "Custom tag '{label}' conflicts with the built-in tag '{}'.",
                built_in.label
            )));
        }
        if !seen_ids.insert(id.clone()) {
            return Err(Error::Invalid(format!(
                "Two custom tags share the variable name '{{{id}}}'."
            )));
        }
        if !seen_labels.insert(label.to_lowercase()) {
            return Err(Error::Invalid(format!(
                "Two custom tags are both named '{label}'."
            )));
        }
        out.push(CustomTag {
            id,
            label,
            scope: tag.scope,
        });
    }
    if out.len() > MAX_CUSTOM_TAGS {
        return Err(Error::Invalid(format!(
            "Library setup can have up to {MAX_CUSTOM_TAGS} custom tags."
        )));
    }
    Ok(out)
}

pub fn custom_tag<'a>(id: &str, custom: &'a [CustomTag]) -> Option<&'a CustomTag> {
    custom.iter().find(|c| c.id == id)
}

pub fn is_known(id: &str, custom: &[CustomTag]) -> bool {
    kind(id).is_some() || custom_tag(id, custom).is_some()
}

pub fn is_album_kind(id: &str, custom: &[CustomTag]) -> bool {
    ALBUM_KINDS.contains(&id)
        || custom_tag(id, custom).is_some_and(|c| c.scope == CustomTagScope::Album)
}

/// Tag groups in display order, with `Custom` right below `Core` when custom tags exist.
pub fn all_groups(custom: &[CustomTag]) -> Vec<GroupInfo> {
    let mut out = Vec::with_capacity(GROUPS.len() + usize::from(!custom.is_empty()));
    for g in GROUPS {
        out.push(GroupInfo {
            id: g.id.to_string(),
            label: g.label.to_string(),
        });
        if g.id == "core" && !custom.is_empty() {
            out.push(GroupInfo {
                id: CUSTOM_GROUP.to_string(),
                label: "Custom".to_string(),
            });
        }
    }
    out
}

/// All tag kinds in display order: `Core`, then `Custom`, then the remaining built-in groups.
pub fn all_kinds(custom: &[CustomTag]) -> Vec<KindInfo> {
    let mut out = Vec::with_capacity(CATALOG.len() + custom.len());
    for k in CATALOG.iter().filter(|k| k.group == "core") {
        out.push(KindInfo {
            id: k.id.to_string(),
            label: k.label.to_string(),
            group: k.group.to_string(),
        });
    }
    for c in custom {
        out.push(KindInfo {
            id: c.id.clone(),
            label: c.label.clone(),
            group: CUSTOM_GROUP.to_string(),
        });
    }
    for k in CATALOG.iter().filter(|k| k.group != "core") {
        out.push(KindInfo {
            id: k.id.to_string(),
            label: k.label.to_string(),
            group: k.group.to_string(),
        });
    }
    out
}

/// Album-wide tag kind ids: built-in [`ALBUM_KINDS`] plus album-scoped custom tags.
pub fn all_album_kinds(custom: &[CustomTag]) -> Vec<String> {
    ALBUM_KINDS
        .iter()
        .map(|s| (*s).to_string())
        .chain(
            custom
                .iter()
                .filter(|c| c.scope == CustomTagScope::Album)
                .map(|c| c.id.clone()),
        )
        .collect()
}

pub fn kind(id: &str) -> Option<&'static TagKind> {
    CATALOG.iter().find(|k| k.id == id)
}

/// Catalog ids of the tag kinds `tag` has a non-empty value for.
pub fn present(tag: &Tag) -> Vec<&'static str> {
    let keys: HashSet<ItemKey> = tag
        .items()
        .filter(|i| i.value().text().is_none_or(|t| !t.trim().is_empty()))
        // An ID3v2 comment with a description (iTunNORM) isn't the comment.
        .filter(|i| i.description().is_empty())
        .map(|i| i.key())
        .collect();
    CATALOG
        .iter()
        .filter(|k| k.keys.iter().any(|key| keys.contains(key)))
        .map(|k| k.id)
        .collect()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rules {
    /// Catalog ids every managed file must have a value for.
    #[serde(default)]
    pub required_tags: Vec<String>,
    #[serde(default)]
    pub art: crate::art::ArtRules,
    /// Joins the values of a tag that holds several (artists, genres…) in
    /// what MusicBrainz suggests.
    #[serde(default = "default_separator")]
    pub separator: String,
    /// Phrases that join names in tags naming people, like "feat.": the
    /// import and MusicBrainz's suggestions put the separator there
    /// instead, and filters split at them (see [`crate::split`]).
    #[serde(default = "default_split_at")]
    pub split_at: Vec<String>,
    /// Regular expressions the import and MusicBrainz's suggestions run on
    /// tags, after names are split (see [`crate::substitute`]).
    #[serde(default)]
    pub substitutions: Vec<crate::substitute::Substitution>,
    /// The collections the import offers for an album's [`COLLECTION`].
    #[serde(default)]
    pub collections: Vec<String>,
    /// User-defined free-text tags stored in audio files and usable across
    /// rules, folder structures, tag editors, filters, and substitutions.
    #[serde(default)]
    pub custom_tags: Vec<CustomTag>,
    /// Case-insensitive title patterns for automatically hiding tracks
    /// (such as off-vocal or instrumental versions) in the Library.
    #[serde(default)]
    pub hide_tracks: crate::hide::HideTracks,
}

impl Rules {
    /// Compiled matcher for hiding matching Library tracks.
    pub fn track_hider(&self) -> crate::hide::TrackHider {
        self.hide_tracks.matcher()
    }

    /// How these rules split tags that hold several values, and substitute
    /// in them. A substitution that no longer compiles (all did when saved)
    /// is left out.
    pub fn splitter(&self) -> crate::split::Splitter {
        let substitutions = self
            .substitutions
            .iter()
            .filter_map(|s| crate::substitute::Substitute::new(s).ok())
            .collect();
        crate::split::Splitter::new(&self.separator, &self.split_at).substituting(substitutions)
    }
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            required_tags: Vec::new(),
            art: Default::default(),
            separator: default_separator(),
            split_at: default_split_at(),
            substitutions: Vec::new(),
            collections: Vec::new(),
            custom_tags: Vec::new(),
            hide_tracks: crate::hide::HideTracks::default(),
        }
    }
}

fn default_split_at() -> Vec<String> {
    crate::split::DEFAULT_PHRASES
        .iter()
        .map(|p| p.to_string())
        .collect()
}

/// The separator for multiple values unless Library setup says otherwise.
pub const DEFAULT_SEPARATOR: &str = ";";

fn default_separator() -> String {
    DEFAULT_SEPARATOR.to_string()
}

/// Kinds that normally hold one value for a whole album; the import editor
/// asks for these once rather than per track.
pub const ALBUM_KINDS: &[&str] = &[
    "album",
    "album_artist",
    "album_artists",
    "track_total",
    "disc_total",
    "date",
    "genre",
    "release_date",
    "original_date",
    "label",
    "publisher",
    "catalog_number",
    "barcode",
    "release_country",
    "release_type",
    "media",
    "compilation",
    "copyright",
    "license",
    "album_sort",
    "album_artist_sort",
    "mb_release_id",
    "mb_release_group_id",
    "mb_release_artist_id",
    "rg_album_gain",
    "rg_album_peak",
    "r128_album_gain",
    "original_album",
    COLLECTION,
];

/// Kinds that can't be typed in as text (ratings are binary frames).
pub const NOT_EDITABLE: &[&str] = &["rating"];

fn default_structure() -> String {
    crate::template::DEFAULT.to_string()
}

/// How files in the Library are managed. Stored by the daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibrarySetup {
    #[serde(default)]
    pub rules: Rules,
    /// Absolute path of the folder coversync manages.
    #[serde(default)]
    pub folder: Option<String>,
    /// Where files go inside `folder`; see `template`.
    #[serde(default = "default_structure")]
    pub structure: String,
}

impl Default for LibrarySetup {
    fn default() -> Self {
        Self {
            rules: Rules::default(),
            folder: None,
            structure: default_structure(),
        }
    }
}

/// An absolute folder path from a setting, or None when left empty.
pub fn folder_setting(value: Option<String>, what: &str) -> Result<Option<String>> {
    let Some(v) = value.map(|v| v.trim().trim_end_matches('/').to_string()) else {
        return Ok(None);
    };
    if v.is_empty() {
        return Ok(None);
    }
    if !v.starts_with('/') {
        return Err(Error::Invalid(format!(
            "The {what} must be an absolute path (for example, /data/Music)."
        )));
    }
    if v.split('/').any(|c| c == ".." || c == ".") {
        return Err(Error::Invalid(format!(
            "The {what} can't contain . or .. components."
        )));
    }
    Ok(Some(v))
}

impl LibrarySetup {
    /// The folder structure, naming folders by the first of a tag's values.
    pub fn template(&self) -> Result<crate::template::Template> {
        Ok(crate::template::Template::parse_stored_with_custom(
            &self.structure,
            &self.rules.custom_tags,
        )?
        .with_separator(&self.rules.separator))
    }

    /// Validate, and store tag ids once, in catalog order.
    pub fn normalize(mut self) -> Result<Self> {
        self.folder = folder_setting(self.folder, "library folder")?;
        self.rules.custom_tags =
            normalize_custom_tags(std::mem::take(&mut self.rules.custom_tags))?;
        self.structure = self.structure.trim().to_string();
        crate::template::Template::parse_with_custom(&self.structure, &self.rules.custom_tags)?;
        self.rules.art = self.rules.art.normalize()?;
        // Kept as typed: "; " and ";" are different separators.
        let separator = &self.rules.separator;
        if separator.trim().is_empty()
            || separator.chars().count() > 8
            || separator.chars().any(char::is_control)
        {
            return Err(Error::Invalid(
                "Multi-value separator must contain at least one non-space character and be at most 8 characters long."
                    .into(),
            ));
        }
        self.rules.split_at =
            crate::split::normalize_phrases(std::mem::take(&mut self.rules.split_at))?;
        self.rules.substitutions = crate::substitute::normalize_with_custom(
            std::mem::take(&mut self.rules.substitutions),
            &self.rules.custom_tags,
        )?;
        self.rules.hide_tracks = std::mem::take(&mut self.rules.hide_tracks).normalize()?;
        let names = std::mem::take(&mut self.rules.collections);
        let mut seen = HashSet::new();
        for name in &names {
            let name = name.trim();
            if !name.is_empty() && seen.insert(name) {
                self.rules.collections.push(name.to_string());
            }
        }
        if let Some(bad) = self
            .rules
            .required_tags
            .iter()
            .find(|id| !is_known(id, &self.rules.custom_tags))
        {
            return Err(Error::Invalid(format!("unknown tag kind '{bad}'")));
        }
        let wanted: HashSet<String> = self.rules.required_tags.drain(..).collect();
        self.rules.required_tags = all_kinds(&self.rules.custom_tags)
            .into_iter()
            .filter(|k| wanted.contains(&k.id))
            .map(|k| k.id)
            .collect();
        Ok(self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use lofty::tag::TagType;

    #[test]
    fn catalog_ids_are_unique_and_grouped() {
        let ids: HashSet<_> = CATALOG.iter().map(|k| k.id).collect();
        assert_eq!(ids.len(), CATALOG.len());
        assert!(
            CATALOG
                .iter()
                .all(|k| GROUPS.iter().any(|g| g.id == k.group))
        );
        assert!(ESSENTIALS.iter().all(|id| kind(id).is_some()));
    }

    #[test]
    fn present_ignores_blank_values_and_merges_aliases() {
        let mut tag = Tag::new(TagType::VorbisComments);
        tag.insert_text(ItemKey::TrackTitle, "Song".into());
        tag.insert_text(ItemKey::Year, "2003".into());
        tag.insert_text(ItemKey::Genre, "  ".into());
        let p = present(&tag);
        assert!(p.contains(&"title"));
        assert!(p.contains(&"date"));
        assert!(!p.contains(&"genre"));
    }

    #[test]
    fn setups_saved_before_phrases_split_at_the_defaults() {
        let old: LibrarySetup =
            serde_json::from_str(r#"{"rules":{"required_tags":[],"separator":"; "}}"#).unwrap();
        assert_eq!(old.rules.split_at, crate::split::DEFAULT_PHRASES);
        let cleared: LibrarySetup = serde_json::from_str(r#"{"rules":{"split_at":[]}}"#).unwrap();
        assert!(cleared.rules.split_at.is_empty());
        assert!(cleared.normalize().unwrap().rules.split_at.is_empty());
    }

    #[test]
    fn normalize_orders_dedupes_and_rejects_unknown() {
        let setup = LibrarySetup {
            rules: Rules {
                required_tags: vec!["genre".into(), "title".into(), "genre".into()],
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(
            setup.normalize().unwrap().rules.required_tags,
            ["title", "genre"]
        );
        let bad = LibrarySetup {
            rules: Rules {
                required_tags: vec!["nope".into()],
                ..Default::default()
            },
            ..Default::default()
        };
        assert!(bad.normalize().is_err());
    }

    #[test]
    fn separators_are_kept_as_typed_but_never_blank() {
        let with = |separator: &str| LibrarySetup {
            rules: Rules {
                separator: separator.into(),
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(LibrarySetup::default().rules.separator, ";");
        // Saved before there was a separator: the default.
        let old: Rules = serde_json::from_str(r#"{"required_tags": []}"#).unwrap();
        assert_eq!(old.separator, ";");
        assert_eq!(with("; ").normalize().unwrap().rules.separator, "; ");
        assert_eq!(with(" / ").normalize().unwrap().rules.separator, " / ");
        for bad in ["", "  ", "\t", "123456789"] {
            assert!(with(bad).normalize().is_err(), "{bad:?}");
        }
    }

    // Bugs caught: 1, False positives: 0
    #[test]
    fn custom_tags_normalize_validate_and_group_after_core() {
        let setup = LibrarySetup {
            rules: Rules {
                custom_tags: vec![
                    CustomTag {
                        id: String::new(),
                        label: "  Anime Series ".into(),
                        scope: CustomTagScope::Album,
                    },
                    CustomTag {
                        id: String::new(),
                        label: "   ".into(),
                        scope: CustomTagScope::Album,
                    },
                    CustomTag {
                        id: "mood_note".into(),
                        label: "Mood / Vibe".into(),
                        scope: CustomTagScope::Track,
                    },
                ],
                required_tags: vec!["mood_note".into(), "anime_series".into(), "title".into()],
                substitutions: vec![crate::substitute::Substitution {
                    expression: "s/foo/bar/".into(),
                    tags: vec!["anime_series".into()],
                }],
                ..Default::default()
            },
            structure: "{% if anime_series %}{anime_series}/{% endif %}{album}/{title}".into(),
            ..Default::default()
        };
        let norm = setup.normalize().unwrap();
        assert_eq!(norm.rules.custom_tags.len(), 2);
        assert_eq!(norm.rules.custom_tags[0].id, "anime_series");
        assert_eq!(norm.rules.custom_tags[0].label, "Anime Series");
        assert_eq!(norm.rules.custom_tags[0].file_key(), "ANIME_SERIES");
        // Existing id stays stable when the label is renamed.
        assert_eq!(norm.rules.custom_tags[1].id, "mood_note");
        assert_eq!(norm.rules.custom_tags[1].label, "Mood / Vibe");
        assert_eq!(
            norm.rules.required_tags,
            ["title", "anime_series", "mood_note"]
        );

        // Groups place Custom right after Core.
        let groups = all_groups(&norm.rules.custom_tags);
        assert_eq!(groups[0].id, "core");
        assert_eq!(groups[1].id, CUSTOM_GROUP);
        assert_eq!(groups[1].label, "Custom");
        assert!(all_album_kinds(&norm.rules.custom_tags).contains(&"anime_series".to_string()));
        assert!(!all_album_kinds(&norm.rules.custom_tags).contains(&"mood_note".to_string()));

        // Reject reserved (including `album_art`), catalog, built-in labels,
        // lofty-mapped keys, and duplicates.
        for bad in [
            CustomTag {
                id: String::new(),
                label: "Collection".into(),
                scope: CustomTagScope::Album,
            },
            CustomTag {
                id: String::new(),
                label: "Album art".into(),
                scope: CustomTagScope::Album,
            },
            CustomTag {
                id: String::new(),
                label: "Initial key".into(),
                scope: CustomTagScope::Track,
            },
            CustomTag {
                id: String::new(),
                label: "single".into(),
                scope: CustomTagScope::Album,
            },
            CustomTag {
                id: String::new(),
                label: "TrackNumber".into(),
                scope: CustomTagScope::Track,
            },
            CustomTag {
                id: String::new(),
                label: "Organization".into(),
                scope: CustomTagScope::Album,
            },
            CustomTag {
                id: String::new(),
                label: "!!!".into(),
                scope: CustomTagScope::Album,
            },
            CustomTag {
                id: "1bad".into(),
                label: "Bad".into(),
                scope: CustomTagScope::Album,
            },
        ] {
            assert!(normalize_custom_tags(vec![bad.clone()]).is_err(), "{bad:?}");
        }
        assert!(
            normalize_custom_tags(vec![
                CustomTag {
                    id: String::new(),
                    label: "Series".into(),
                    scope: CustomTagScope::Album,
                },
                CustomTag {
                    id: String::new(),
                    label: "series!".into(),
                    scope: CustomTagScope::Track,
                },
            ])
            .is_err()
        );

        // Removing a custom tag still used by structure is rejected.
        let mut broken = norm.clone();
        broken.rules.custom_tags.remove(0);
        broken.rules.required_tags.retain(|t| t != "anime_series");
        broken.rules.substitutions.clear();
        assert!(broken.normalize().is_err());
    }
}
