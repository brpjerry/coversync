//! Sync: the sidebar's Sync setting, and what each paired device gets.
//!
//! Every device gets the whole Library. coversyncd keeps each device's
//! [`DeviceSettings`] with the device, and works out where each Library
//! file goes on it ([`device_paths`]). The settings never say where the
//! device keeps its copy: that is the device's own business. The Library's
//! own database folder (`db::LIBRARY_DB`) isn't a track, so it never syncs.

use std::collections::{HashMap, HashSet};
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::model::LibraryVersion;
use crate::rules::Rules;
use crate::template::{self, Template};
use crate::{Error, Result, art};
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
    /// The device's own structure, if it has one. An error if it can't be
    /// read, as when it uses a custom tag the Library no longer has.
    pub fn template(&self, rules: &Rules) -> Result<Option<Template>> {
        let Some(structure) = &self.structure else {
            return Ok(None);
        };
        let template = Template::parse_stored_with_custom(structure, &rules.custom_tags)?;
        Ok(Some(template.with_separator(&rules.separator)))
    }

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
/// go (see [`crate::Library::sync_catalog`]).
pub struct Catalog {
    pub library: LibraryVersion,
    /// The Library folder.
    pub root: PathBuf,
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
    /// Tracks with no value for a variable of the device's own folder
    /// structure, which was left empty.
    pub incomplete: usize,
    /// Tracks numbered to keep them apart from another at the same path.
    pub renamed: usize,
    pub files: Vec<DeviceFile>,
}

/// Where each Library track in `catalog` goes on a device with the settings
/// `sync` and their `template`, in one pass, without touching the files or
/// the database.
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
    sync: &DeviceSync,
    template: Option<Template>,
) -> DevicePaths {
    let settings = &sync.settings;
    let mut incomplete = 0;
    let mut files = Vec::with_capacity(catalog.tracks.len());
    for track in catalog.tracks {
        let opus = track.flac && settings.audio.format == AudioFormat::Opus;
        let path = match &template {
            None if opus => with_extension(&track.path, "opus"),
            None => track.path.clone(),
            Some(template) => {
                let values: HashMap<String, String> =
                    serde_json::from_str(&track.values).unwrap_or_default();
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
    DevicePaths {
        library: catalog.library,
        root: catalog.root,
        settings_version: sync.version,
        incomplete,
        renamed,
        files,
    }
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

#[cfg(test)]
mod tests {
    use super::*;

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
        let sync = DeviceSync {
            version: 1,
            settings: settings.normalize().unwrap(),
        };
        let template = sync.settings.template(&Rules::default()).unwrap();
        let p = device_paths(catalog, &sync, template);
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
    fn on_unless_turned_off() {
        assert!(SyncSetup::default().enabled);
        let empty: SyncSetup = serde_json::from_str("{}").unwrap();
        assert!(empty.enabled);
        let off: SyncSetup = serde_json::from_str(r#"{"enabled":false}"#).unwrap();
        assert!(!off.enabled);
    }
}
