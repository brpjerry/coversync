//! Sync: the sidebar's Sync setting, and what each paired device gets.
//!
//! Every device gets the whole Library. coversyncd keeps each device's
//! [`DeviceSettings`] with the device, and works out where each Library
//! file goes on it ([`device_paths`]), cached per settings version and
//! Library version ([`PathCache`]). The settings never say where the device
//! keeps its copy: that is the device's own business. The Library's own
//! database folder (`db::LIBRARY_DB`) isn't a track, so it never syncs.

use std::collections::{HashMap, HashSet};
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};

use crate::model::LibraryVersion;
use crate::template::{self, Template};
use crate::{Error, Library, Result, art};
pub use coversync_protocol::AutoSync;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SyncSetup {
    /// Sync is on: the sidebar shows its Sync section.
    pub enabled: bool,
}

impl Default for SyncSetup {
    fn default() -> Self {
        Self { enabled: true }
    }
}

/// The art widths a device can be limited to, in pixels.
pub const ART_WIDTHS: RangeInclusive<u32> = 16..=16384;

/// The bitrates a device can take Opus files at, in kbit/s.
pub const OPUS_BITRATES: [u32; 4] = [128, 160, 192, 256];

/// How a paired device lays out its copy of the Library, which files it
/// takes, and its art.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceSettings {
    /// The device's own folder structure (see [`template`]). None: each
    /// file keeps its path in the Library.
    pub structure: Option<String>,
    pub audio: DeviceAudio,
    pub art: DeviceArt,
    /// When the device syncs by itself.
    pub auto: AutoSync,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceAudio {
    pub format: AudioFormat,
    /// Of Opus files, in kbit/s: one of [`OPUS_BITRATES`]. Kept while the
    /// device takes the originals.
    pub bitrate: u32,
}

impl Default for DeviceAudio {
    fn default() -> Self {
        Self {
            format: AudioFormat::default(),
            bitrate: 192,
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AudioFormat {
    /// Every file as it is in the Library.
    #[default]
    Original,
    /// FLACs as Opus. Lossy files stay as they are: encoding them again
    /// only loses quality.
    Opus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct DeviceArt {
    /// Write each album's cover as a file beside its tracks.
    pub cover_file: bool,
    /// That file's name without extension, as in Library setup ("cover" →
    /// cover.jpg).
    pub cover_name: String,
    /// The widest the cover file and the art inside Opus files may be, in
    /// pixels. Wider art is scaled down to it, keeping its shape. Art inside
    /// original files stays as it is. None: all art goes as it is.
    pub max_width: Option<u32>,
}

impl Default for DeviceArt {
    fn default() -> Self {
        Self {
            cover_file: true,
            cover_name: art::FILE_NAMES[0].to_string(),
            max_width: None,
        }
    }
}

impl DeviceSettings {
    /// Check settings as typed, and tidy them. A folder structure of its
    /// own must be one: a blank one is refused, not taken for the Library's.
    pub fn normalize(self) -> Result<Self> {
        self.normalize_with_custom(&[])
    }

    /// Check settings as typed, and tidy them, accepting user-defined custom tags
    /// in the folder structure.
    pub fn normalize_with_custom(mut self, custom: &[crate::rules::CustomTag]) -> Result<Self> {
        self.structure = self.structure.map(|s| s.trim().to_string());
        if let Some(structure) = &self.structure {
            Template::parse_with_custom(structure, custom)?;
        }
        self.normalize_non_structure()
    }

    /// Check stored settings when Library setup's custom tag list isn't in hand:
    /// validates art, auto-sync, and non-empty structure without rejecting
    /// custom-tag variables.
    pub fn normalize_stored(mut self) -> Result<Self> {
        self.structure = self.structure.map(|s| s.trim().to_string());
        if let Some(structure) = &self.structure
            && structure.is_empty()
        {
            return Err(Error::Invalid("The folder structure is empty.".into()));
        }
        self.normalize_non_structure()
    }

    fn normalize_non_structure(mut self) -> Result<Self> {
        self.art.cover_name = art::cover_file_name(&self.art.cover_name, self.art.cover_file)?;
        if !OPUS_BITRATES.contains(&self.audio.bitrate) {
            return Err(Error::Invalid(
                "Opus bitrate must be 128, 160, 192, or 256 kbit/s.".into(),
            ));
        }
        if !AutoSync::QUIET_RANGE.contains(&self.auto.quiet_seconds) {
            return Err(Error::Invalid(format!(
                "Auto-sync delay must be between {} and {} seconds.",
                AutoSync::QUIET_RANGE.start(),
                AutoSync::QUIET_RANGE.end()
            )));
        }
        if let Some(width) = self.art.max_width
            && !ART_WIDTHS.contains(&width)
        {
            return Err(Error::Invalid(format!(
                "Max art width must be between {} and {} pixels, or left empty for no limit.",
                ART_WIDTHS.start(),
                ART_WIDTHS.end()
            )));
        }
        Ok(self)
    }
}

/// A device's settings and their version, which goes up with each change
/// (0 until they're first saved).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct DeviceSync {
    pub version: i64,
    pub settings: DeviceSettings,
}

/// Every Library track as working out device paths needs it, read in one
/// go (see [`Library::sync_catalog`]).
pub struct Catalog {
    pub library: LibraryVersion,
    /// The Library folder.
    pub root: PathBuf,
    /// Hide-tracks rules that filtered `tracks` inside the same snapshot.
    pub hide_tracks: crate::hide::HideTracks,
    /// In order of their paths.
    pub tracks: Vec<CatalogTrack>,
}

pub struct CatalogTrack {
    /// Its public id, as `Track::id`.
    pub id: i64,
    pub album_id: String,
    /// Relative to the Library folder.
    pub path: String,
    /// Its tag values as stored (a JSON object), when they were asked for.
    pub values: String,
    pub flac: bool,
    pub content: Content,
}

/// A Library file's bytes, as indexed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Content {
    pub size: u64,
    pub mtime_ns: i64,
    /// When the file joined the Library (Unix seconds).
    pub added_at: i64,
    /// BLAKE3 of the file as 64 hex characters, while it's for this size
    /// and time. None until the hash pass reaches the file.
    pub hash: Option<String>,
}

/// Where a Library track goes on a device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DeviceFile {
    pub track_id: i64,
    pub album_id: String,
    /// Relative to wherever the device keeps the Library, `/` between names.
    pub path: String,
    /// The device takes it as Opus, which its path's extension says.
    #[serde(skip)]
    pub opus: bool,
    /// Its path in the Library folder, relative to it.
    #[serde(skip)]
    pub source: String,
    #[serde(skip)]
    pub content: Content,
}

/// Every Library track's path on a device, as of a Library version and the
/// device's settings version.
#[derive(Debug, Serialize)]
pub struct DevicePaths {
    pub library: LibraryVersion,
    /// The Library folder the tracks are in.
    #[serde(skip)]
    pub root: PathBuf,
    pub settings_version: i64,
    /// Library setup's separator, whose first value names the folders of a
    /// device's own structure; blank when it follows the Library's.
    #[serde(skip)]
    pub separator: String,
    /// Library setup's custom tag ids, when the device uses its own structure.
    #[serde(skip)]
    pub custom_tags: Vec<String>,
    /// Library setup's hide-tracks rules used to filter the catalog.
    #[serde(skip)]
    pub hide_tracks: crate::hide::HideTracks,
    /// Tracks with no value for a variable of the device's own folder
    /// structure, which was left empty.
    pub incomplete: usize,
    /// Tracks numbered to keep them apart from another at the same path.
    pub renamed: usize,
    pub files: Vec<DeviceFile>,
}

/// Where each Library track in `catalog` goes on a device with these
/// settings, in one pass, without touching the files or the database.
///
/// - Following the Library's folder structure, a track keeps its path in the
///   Library.
/// - With its own, the path comes from the track's tags. A variable the
///   track has no value for is left empty, and a name left empty is `_`, so
///   every track still goes to the device.
/// - A name that a folder structure or an import made is one a FAT32 or
///   exFAT card can hold (see [`template`]). Other names in the Library go
///   as they are, and how long a whole path may be is up to the device.
/// - A FLAC goes as `.opus` to a device that takes Opus.
/// - Tracks that would share a path, case aside (FAT, exFAT and Android's
///   shared storage ignore it), are kept apart: in order of their Library
///   paths, the first keeps it and the next get " (2)", " (3)" and so on.
pub fn device_paths(
    catalog: Catalog,
    settings_version: i64,
    settings: &DeviceSettings,
    separator: &str,
) -> Result<DevicePaths> {
    device_paths_with_custom(catalog, settings_version, settings, separator, &[])
}

pub fn device_paths_with_custom(
    catalog: Catalog,
    settings_version: i64,
    settings: &DeviceSettings,
    separator: &str,
    custom: &[crate::rules::CustomTag],
) -> Result<DevicePaths> {
    let template = settings
        .structure
        .as_deref()
        .map(|s| Template::parse_stored_with_custom(s, custom).map(|t| t.with_separator(separator)))
        .transpose()?;
    let kinds = template
        .as_ref()
        .map(Template::value_kinds)
        .unwrap_or_default();
    let mut incomplete = 0;
    let mut files = Vec::with_capacity(catalog.tracks.len());
    for track in catalog.tracks {
        let opus = track.flac && settings.audio.format == AudioFormat::Opus;
        let path = match &template {
            None if opus => with_extension(&track.path, "opus"),
            None => track.path.clone(),
            Some(template) => {
                let values = tag_values(&track.values, &kinds);
                let ext = if opus { "opus" } else { extension(&track.path) };
                let (path, missing) = template.render_partial(&values, ext);
                incomplete += usize::from(!missing.is_empty());
                path.to_string_lossy().into_owned()
            }
        };
        files.push(DeviceFile {
            track_id: track.id,
            album_id: track.album_id,
            path,
            opus,
            source: track.path,
            content: track.content,
        });
    }
    let renamed = keep_apart(&mut files);
    Ok(DevicePaths {
        library: catalog.library,
        root: catalog.root,
        settings_version,
        separator: separator.to_string(),
        custom_tags: custom.iter().map(|t| t.id.clone()).collect(),
        hide_tracks: catalog.hide_tracks,
        incomplete,
        renamed,
        files,
    })
}

/// A path's extension, or nothing.
pub fn extension(path: &str) -> &str {
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or_default()
}

/// `path` with another extension.
pub fn with_extension(path: &str, extension: &str) -> String {
    Path::new(path)
        .with_extension(extension)
        .to_string_lossy()
        .into_owned()
}

/// The values of `kinds` among a track's stored tag values.
fn tag_values(json: &str, kinds: &[String]) -> HashMap<String, String> {
    let mut all: HashMap<String, String> = serde_json::from_str(json).unwrap_or_default();
    kinds
        .iter()
        .filter_map(|k| all.remove(k).map(|v| (k.clone(), v)))
        .collect()
}

/// Number the files whose path, case aside, a folder or an earlier file
/// has. Returns how many were numbered.
fn keep_apart(files: &mut [DeviceFile]) -> usize {
    let mut taken: HashSet<String> = HashSet::with_capacity(files.len() * 2);
    // Folders first: a file can take another name, a folder holds files.
    // Once a folder is taken, so are the folders it is in.
    let mut last = "";
    for file in files.iter() {
        let mut dir = file.path.rsplit_once('/').map_or("", |(dir, _)| dir);
        if dir == last {
            continue;
        }
        last = dir;
        while !dir.is_empty() && taken.insert(case_key(dir)) {
            dir = dir.rsplit_once('/').map_or("", |(parent, _)| parent);
        }
    }
    let clashes: Vec<usize> = (0..files.len())
        .filter(|&i| !taken.insert(case_key(&files[i].path)))
        .collect();
    // The next number for each path, so files sharing one are numbered in
    // one count rather than each from 2.
    let mut next: HashMap<String, usize> = HashMap::new();
    for &i in &clashes {
        let path = std::mem::take(&mut files[i].path);
        let n = next.entry(case_key(&path)).or_insert(2);
        files[i].path = loop {
            let candidate = numbered(&path, *n);
            *n += 1;
            if taken.insert(case_key(&candidate)) {
                break candidate;
            }
        };
    }
    clashes.len()
}

/// A path as FAT, exFAT and Android's shared storage compare names, or a
/// little more strictly: in capitals, so case aside, σ and ς alike, and ᾀ
/// and ᾈ too. (ß and SS also match, which those don't: a needless number.)
fn case_key(path: &str) -> String {
    path.to_uppercase()
}

/// `path` with " (n)" after its file name's stem.
fn numbered(path: &str, n: usize) -> String {
    let (dir, name) = match path.rsplit_once('/') {
        Some((dir, name)) => (format!("{dir}/"), name),
        None => (String::new(), path),
    };
    let (stem, ext) = template::split_extension(name);
    let suffix = format!(" ({n})");
    let stem = template::cut(stem, template::MAX_NAME - suffix.len() - ext.len()).trim_end();
    format!("{dir}{stem}{suffix}{ext}")
}

/// Each device's paths, as last worked out. They're worked out again once
/// the device's settings or the Library has changed.
#[derive(Default)]
pub struct PathCache {
    devices: Mutex<HashMap<i64, Slot>>,
}

/// One device's paths, locked while they're worked out.
type Slot = Arc<Mutex<Option<Arc<DevicePaths>>>>;

impl PathCache {
    /// Where every Library track goes on `device`, whose settings are
    /// `sync`. None without a Library folder.
    pub fn paths(
        &self,
        lib: &Library,
        device: i64,
        sync: &DeviceSync,
    ) -> Result<Option<Arc<DevicePaths>>> {
        let slot = self
            .devices
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(device)
            .or_default()
            .clone();
        // Requests for one device wait for paths being worked out for it,
        // rather than each working them out too.
        let mut cached = slot.lock().unwrap_or_else(|e| e.into_inner());
        // The folder too: a Library moved elsewhere keeps its id and counter.
        let Some((library, root)) = lib.sync_location()? else {
            return Ok(None);
        };
        // Only a device's own structure names folders by tag values, while
        // hide-tracks rules always filter which Library tracks sync. If a
        // stored structure no longer parses against the current Library's
        // custom tags (e.g. after adopting another Library's rules), fall back
        // to following the Library's structure rather than failing every sync.
        let rules = lib.library_setup()?.rules;
        let hide_tracks = rules.hide_tracks;
        let mut effective = sync.settings.clone();
        let mut own = effective.structure.is_some();
        let (separator, custom) = match own {
            true => {
                if let Some(structure) = effective.structure.as_deref()
                    && Template::parse_stored_with_custom(structure, &rules.custom_tags).is_err()
                {
                    effective.structure = None;
                    own = false;
                    (String::new(), Vec::new())
                } else {
                    (rules.separator, rules.custom_tags)
                }
            }
            false => (String::new(), Vec::new()),
        };
        let custom_ids: Vec<String> = custom.iter().map(|t| t.id.clone()).collect();
        if let Some(paths) = cached.as_ref()
            && paths.settings_version == sync.version
            && paths.library == library
            && paths.root == root
            && paths.separator == separator
            && paths.custom_tags == custom_ids
            && paths.hide_tracks == hide_tracks
        {
            return Ok(Some(paths.clone()));
        }
        let Some(catalog) = lib.sync_catalog(own)? else {
            return Ok(None);
        };
        let paths = Arc::new(device_paths_with_custom(
            catalog,
            sync.version,
            &effective,
            &separator,
            &custom,
        )?);
        *cached = Some(paths.clone());
        Ok(Some(paths))
    }

    /// Let a removed device's paths go.
    pub fn forget(&self, device: i64) {
        self.devices
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&device);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::FileStat;
    use crate::tags::TrackTags;
    use crate::{Collection, LibrarySetup};

    /// The device paths of tracks given as (Library path, tag values), in
    /// path order as the catalog is read; and how many were incomplete and
    /// renamed.
    fn paths(tracks: &[(&str, &str)], settings: DeviceSettings) -> (Vec<String>, usize, usize) {
        let catalog = Catalog {
            library: LibraryVersion {
                id: "library".into(),
                generation: 1,
            },
            root: PathBuf::from("/library"),
            hide_tracks: crate::hide::HideTracks::default(),
            tracks: tracks
                .iter()
                .enumerate()
                .map(|(i, (path, values))| CatalogTrack {
                    id: -1 - i as i64,
                    album_id: "album".into(),
                    path: path.to_string(),
                    values: values.to_string(),
                    flac: path.to_lowercase().ends_with(".flac"),
                    content: Content::default(),
                })
                .collect(),
        };
        let settings = settings.normalize().unwrap();
        let p = device_paths(catalog, 1, &settings, crate::rules::DEFAULT_SEPARATOR).unwrap();
        let files = p.files.into_iter().map(|f| f.path).collect();
        (files, p.incomplete, p.renamed)
    }

    #[test]
    fn library_paths_go_as_they_are() {
        let tracks = [("A/B/01 - x.flac", ""), ("a/b/01 - X.flac", "")];
        // Only a name that differs by case alone is numbered.
        let (got, _, renamed) = paths(&tracks, DeviceSettings::default());
        assert_eq!(got, ["A/B/01 - x.flac", "a/b/01 - X (2).flac"]);
        assert_eq!(renamed, 1);
    }

    #[test]
    fn clashing_paths_are_numbered() {
        let tracks = [
            ("A.flac", ""),
            ("X.flac", ""),
            ("a.flac/1.flac", ""),
            ("x (2).flac", ""),
            ("x.flac", ""),
            ("Σ.flac", ""),
            ("ς.flac", ""),
            ("ᾀ.flac", ""),
            ("ᾈ.flac", ""),
        ];
        let (got, _, renamed) = paths(&tracks, DeviceSettings::default());
        assert_eq!(
            got,
            [
                // A folder has the name, case aside.
                "A (2).flac",
                "X.flac",
                "a.flac/1.flac",
                "x (2).flac",
                // Its first free number.
                "x (3).flac",
                "Σ.flac",
                // ς's capital is Σ, and ᾀ's and ᾈ's are alike.
                "ς (2).flac",
                "ᾀ.flac",
                "ᾈ (2).flac",
            ]
        );
        assert_eq!(renamed, 4);
    }

    // A device that takes Opus has its FLACs under that extension, told
    // apart from Opus files the Library has itself, in its own structure too.
    // Bugs caught: 0, False positives: 0
    #[test]
    fn opus_devices_name_flacs_so() {
        let tags = r#"{"title":"T"}"#;
        let tracks = [
            ("A/1. x.flac", tags),
            ("A/1. x.opus", tags),
            ("A/2.mp3", tags),
        ];
        let mut opus = DeviceSettings {
            audio: DeviceAudio {
                format: AudioFormat::Opus,
                bitrate: 160,
            },
            ..Default::default()
        };
        let (got, _, renamed) = paths(&tracks, opus.clone());
        assert_eq!(got, ["A/1. x.opus", "A/1. x (2).opus", "A/2.mp3"]);
        assert_eq!(renamed, 1);
        opus.structure = Some("{title}".into());
        let (got, _, _) = paths(&tracks, opus.clone());
        assert_eq!(got, ["T.opus", "T (2).opus", "T.mp3"]);
        opus.audio.bitrate = 100;
        assert!(opus.normalize().is_err());
    }

    #[test]
    fn an_own_structure_places_every_track() {
        let full = r#"{"album_artist":"AC/DC","date":"1979-07-27","album":"Highway to Hell",
            "track_number":"1/10","title":"Highway to Hell"}"#;
        let gaps = r#"{"album":"Highway to Hell","track_number":"2","title":"Girls Got Rhythm"}"#;
        let tracks = [("x/1.flac", full), ("x/2.FLAC", gaps), ("y/1.flac", full)];
        let own = DeviceSettings {
            structure: Some("{album_artist}/{year} - {album}/{track_number}. {title}".into()),
            ..Default::default()
        };
        let (got, incomplete, renamed) = paths(&tracks, own);
        assert_eq!(
            got,
            [
                "AC-DC/1979 - Highway to Hell/01. Highway to Hell.flac",
                // No album artist or year: those parts are left empty.
                "_/- Highway to Hell/02. Girls Got Rhythm.flac",
                "AC-DC/1979 - Highway to Hell/01. Highway to Hell (2).flac",
            ]
        );
        assert_eq!((incomplete, renamed), (1, 1));
    }

    #[test]
    fn an_own_structure_names_folders_by_the_first_value() {
        let track = r#"{"album_artist":"Ado;Eve","album":"Kyougen","title":"Usseewa"}"#;
        let own = DeviceSettings {
            structure: Some("{album_artist}/{album}/{title}".into()),
            ..Default::default()
        };
        let (got, _, _) = paths(&[("x/1.flac", track)], own);
        assert_eq!(got, ["Ado/Kyougen/Usseewa.flac"]);
    }

    #[test]
    fn an_own_structure_sees_the_totals_its_optional_parts_need() {
        let one = r#"{"album":"One","disc_number":"1","disc_total":"1",
            "track_number":"3","track_total":"9","title":"T"}"#;
        let two = r#"{"album":"Two","disc_number":"2","disc_total":"2",
            "track_number":"3","track_total":"9","title":"T"}"#;
        let single = r#"{"album":"S","disc_number":"1","disc_total":"1",
            "track_number":"1","track_total":"1","title":"T"}"#;
        let tracks = [("a.flac", one), ("b.flac", two), ("c.flac", single)];
        let own = DeviceSettings {
            structure: Some("{album}/<{disc_number}-><{track_number} - >{title}".into()),
            ..Default::default()
        };
        let (got, incomplete, _) = paths(&tracks, own);
        assert_eq!(got, ["One/03 - T.flac", "Two/2-03 - T.flac", "S/T.flac"]);
        assert_eq!(incomplete, 0);
    }

    // A device structure whose condition reads a tag not rendered in the path
    // still loads that tag from indexed values and selects the right branch.
    // Bugs caught: 0, False positives: 0
    #[test]
    fn an_own_structure_loads_tags_used_only_in_conditions() {
        let live = r#"{"album":"Show","genre":"Rock; Live","title":"Encore"}"#;
        let studio = r#"{"album":"LP","genre":"Rock","title":"Track"}"#;
        let own = DeviceSettings {
            structure: Some(
                r#"{% if genre == "Live" %}Live/{album}{% else %}Studio/{album}{% endif %}/{title}"#
                    .into(),
            ),
            ..Default::default()
        };
        let (got, incomplete, _) = paths(&[("a.flac", live), ("b.flac", studio)], own);
        assert_eq!(got, ["Live/Show/Encore.flac", "Studio/LP/Track.flac"]);
        assert_eq!(incomplete, 0);
    }

    #[test]
    fn paths_are_worked_out_again_after_settings_or_the_library_change() {
        let dir = std::env::temp_dir().join(format!("coversync-sync-paths-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Library")).unwrap();
        let root = dir.join("Library").canonicalize().unwrap();
        let lib = Library::open(&dir.join("state/inbox.sqlite3")).unwrap();
        lib.set_library_setup(LibrarySetup {
            folder: Some(root.display().to_string()),
            ..Default::default()
        })
        .unwrap();
        let add = |title: &str| {
            let stat = FileStat {
                mtime_ns: -1,
                hash: None,
                path: root.join(format!("{title}.flac")),
                root: root.clone(),
                mtime: 1,
                size: 1,
                collection: Collection::Library,
                added: None,
            };
            let tags = TrackTags {
                values: [("title".to_string(), title.to_string())].into(),
                format: "FLAC".into(),
                ..Default::default()
            };
            lib.upsert(&[(stat, "album".into(), root.clone(), tags)])
                .unwrap();
        };
        let files = |p: &DevicePaths| p.files.iter().map(|f| f.path.clone()).collect::<Vec<_>>();
        add("one");
        let cache = PathCache::default();
        let mut sync = DeviceSync {
            version: 0,
            settings: DeviceSettings::default(),
        };
        let first = cache.paths(&lib, 1, &sync).unwrap().unwrap();
        assert_eq!(files(&first), ["one.flac"]);
        let again = cache.paths(&lib, 1, &sync).unwrap().unwrap();
        assert!(Arc::ptr_eq(&first, &again));
        sync = DeviceSync {
            version: 1,
            settings: DeviceSettings {
                structure: Some("Own/{title}".into()),
                ..Default::default()
            },
        };
        let own = cache.paths(&lib, 1, &sync).unwrap().unwrap();
        assert_eq!(files(&own), ["Own/one.flac"]);
        add("two");
        let more = cache.paths(&lib, 1, &sync).unwrap().unwrap();
        assert_eq!(files(&more), ["Own/one.flac", "Own/two.flac"]);
        drop(lib);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    // Enabling, changing, or disabling hide_tracks invalidates PathCache and updates
    // which Library tracks sync to devices without needing a Library generation change.
    // Bugs caught: 0, False positives: 0
    #[test]
    fn path_cache_updates_when_hide_tracks_changes() {
        let dir = std::env::temp_dir().join(format!("coversync-sync-hide-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Library")).unwrap();
        let root = dir.join("Library").canonicalize().unwrap();
        let lib = Library::open(&dir.join("state/inbox.sqlite3")).unwrap();
        let mut setup = LibrarySetup {
            folder: Some(root.display().to_string()),
            ..Default::default()
        };
        lib.set_library_setup(setup.clone()).unwrap();
        for (file, title) in [
            ("01.flac", "Song"),
            ("02.flac", "Song (off vocal)"),
            ("03.flac", "Song (karaoke)"),
        ] {
            let stat = FileStat {
                mtime_ns: -1,
                hash: None,
                path: root.join(file),
                root: root.clone(),
                mtime: 1,
                size: 1,
                collection: Collection::Library,
                added: None,
            };
            let tags = TrackTags {
                title: Some(title.into()),
                values: [("title".to_string(), title.to_string())].into(),
                format: "FLAC".into(),
                ..Default::default()
            };
            lib.upsert(&[(stat, "album".into(), root.clone(), tags)])
                .unwrap();
        }
        let cache = PathCache::default();
        let sync = DeviceSync::default();
        let files = |p: &DevicePaths| p.files.iter().map(|f| f.path.clone()).collect::<Vec<_>>();

        let all = cache.paths(&lib, 1, &sync).unwrap().unwrap();
        assert_eq!(files(&all), ["01.flac", "02.flac", "03.flac"]);

        setup.rules.hide_tracks.enabled = true;
        lib.set_library_setup(setup.clone()).unwrap();
        let hidden = cache.paths(&lib, 1, &sync).unwrap().unwrap();
        assert_eq!(files(&hidden), ["01.flac", "03.flac"]);

        setup.rules.hide_tracks.patterns.push("karaoke".into());
        lib.set_library_setup(setup.clone()).unwrap();
        let custom = cache.paths(&lib, 1, &sync).unwrap().unwrap();
        assert_eq!(files(&custom), ["01.flac"]);

        setup.rules.hide_tracks.enabled = false;
        lib.set_library_setup(setup).unwrap();
        let restored = cache.paths(&lib, 1, &sync).unwrap().unwrap();
        assert_eq!(files(&restored), ["01.flac", "02.flac", "03.flac"]);

        drop(lib);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn on_unless_turned_off() {
        assert!(SyncSetup::default().enabled);
        let empty: SyncSetup = serde_json::from_str("{}").unwrap();
        assert!(empty.enabled);
        let off: SyncSetup = serde_json::from_str(r#"{"enabled":false}"#).unwrap();
        assert!(!off.enabled);
    }
}
