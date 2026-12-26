//! Bringing an Inbox album into the Library.
//!
//! `plan` reports what an import would do and what stands in its way: tags
//! the rules or the folder structure need but the files lack, and problems
//! such as a missing library folder. `execute` re-plans with the user's edits
//! and, if nothing is missing, copies each file into place with the new tags,
//! then places the album art as Library setup's art rule says.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};

use rayon::prelude::*;
use serde::Serialize;

use crate::art::{Art, Placement};
use crate::cover::CoverCache;
use crate::db::{CoverSource, FileStat, ImportLink, Trashed};
use crate::inbox::IngestMode;
use crate::model::Collection;
use crate::scan::{self, Progress};
use crate::split::Splitter;
use crate::template::{self, Template};
use crate::{Error, Library, Result, autofill, relocate, rules, tags, trash};

/// Tag values typed in by the user: track id -> kind id -> value.
pub type Edits = HashMap<i64, HashMap<String, String>>;

#[derive(Debug, Clone, Serialize)]
pub struct ImportTrack {
    pub id: i64,
    pub title: String,
    pub file_name: String,
    /// Current values (with edits applied) for the kinds the import needs.
    pub values: HashMap<String, String>,
    /// Needed kinds this track still has no value for.
    pub missing: Vec<String>,
    /// Where the file would land, once every folder-structure variable has a value.
    pub dest: Option<String>,
    /// What the import sets by itself, by kind: empty tags Inbox setup's
    /// autofill fills, names split at Library setup's phrases, and its
    /// substitutions (edits override these).
    pub autofilled: HashMap<String, String>,
    /// Kinds the file has a value for that can't be read. A value given for
    /// one replaces it, so nothing but the user's own choice should.
    pub unreadable: Vec<&'static str>,
    /// Lossless audio that isn't FLAC: the import converts it to FLAC.
    pub to_flac: bool,
}

/// What happens to the album art on import.
#[derive(Debug, Clone, Serialize)]
pub struct ArtPlan {
    pub required: bool,
    pub placement: Placement,
    /// Where the album's art comes from, e.g. "folder.jpg"; None if it has none.
    pub source: Option<String>,
    /// The art's size in pixels.
    pub width: Option<u32>,
    pub height: Option<u32>,
    /// The cover file the import writes beside the tracks, e.g. "cover.jpg".
    pub file: Option<String>,
    /// The rule's cover file name, without extension.
    pub file_name: String,
    /// Tracks without embedded art that get the album's; every track for a
    /// chosen image, which replaces what they have.
    pub embed: u32,
    /// The rules require art and the album has none: the import needs an image.
    pub missing: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ImportPlan {
    pub album_id: String,
    pub mode: IngestMode,
    pub library_folder: Option<String>,
    /// Kinds every file needs: required by the rules or used by the folder structure.
    pub kinds: Vec<String>,
    /// Kinds at least one track is missing.
    pub failing: Vec<String>,
    /// Album-wide kinds the folder structure uses that differ between
    /// tracks, so the album would be split across folders.
    pub disagree: Vec<String>,
    pub tracks: Vec<ImportTrack>,
    /// Things blocking the import other than missing tags.
    pub problems: Vec<String>,
    /// Kinds autofill sets on at least one track, in catalog order.
    pub autofilled: Vec<String>,
    /// Kinds naming people that the import splits into one name each, at
    /// Library setup's phrases, on at least one track; in catalog order.
    pub split: Vec<String>,
    /// Kinds Library setup's substitutions change on at least one track, in
    /// catalog order.
    pub substituted: Vec<String>,
    pub art: ArtPlan,
    /// Smart suggestions are on: the import dialog looks the album up.
    pub suggest: bool,
    /// With Inbox setup's Preserve modification date: the date added (Unix
    /// seconds) the album keeps in the Library, its date in the Inbox. None:
    /// the import time.
    pub added: Option<i64>,
}

impl ImportPlan {
    pub fn ready(&self) -> bool {
        self.failing.is_empty()
            && self.disagree.is_empty()
            && self.problems.is_empty()
            && !self.art.missing
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ImportResult {
    /// The album's id in the Library.
    pub album_id: String,
    pub files: usize,
    pub dest_dir: String,
    /// What was done with the originals: Copy, whatever the setting, when
    /// `not_moved` says why.
    pub mode: IngestMode,
    /// Why the originals were kept (and hidden, as in Copy mode) by an
    /// import that was to move them: they leave the Inbox only once the
    /// copies are on disk (a filesystem that can't sync folders moves them
    /// anyway), and if there's a trash folder, only for there.
    pub not_moved: Option<String>,
    /// What happened to the album art, e.g. "cover.jpg" or "embedded in 12 files".
    pub art: Option<String>,
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// Adds a problem unless it's listed already: tracks that share one give one
/// line, as the import dialog can't show two equal ones.
fn add_problem(problems: &mut Vec<String>, problem: String) {
    if !problems.contains(&problem) {
        problems.push(problem);
    }
}

/// The album's art as the cover pass found it, and where it came from.
fn found_art(lib: &Library, album_id: &str) -> Option<(Art, String)> {
    let source = lib.cover_source(album_id).ok()??;
    let (data, from) = match &source {
        CoverSource::File(p) => (fs::read(p).ok()?, file_name(p)),
        CoverSource::Embedded(p) => (
            tags::embedded_cover(p).ok()??,
            format!("embedded art in {}", file_name(p)),
        ),
    };
    match Art::new(data) {
        Ok(art) => Some((art, from)),
        Err(e) => {
            tracing::warn!(album = album_id, "album art unusable: {e}");
            None
        }
    }
}

/// Whether this process may create files at `path`, judged by the nearest
/// existing ancestor (missing folders are created on import).
pub fn creatable(path: &Path) -> bool {
    let mut p = Some(path);
    while let Some(dir) = p {
        if dir.exists() {
            return writable(dir);
        }
        p = dir.parent();
    }
    false
}

/// `access(2)` rather than mode bits, so read-only mounts count as not writable.
#[cfg(unix)]
pub fn writable(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    std::ffi::CString::new(path.as_os_str().as_bytes())
        // SAFETY: a valid NUL-terminated path; access only reads it.
        .is_ok_and(|c| unsafe { libc::access(c.as_ptr(), libc::W_OK) } == 0)
}

/// Without `access(2)`, the read-only attribute is all there is to go by.
#[cfg(not(unix))]
pub fn writable(path: &Path) -> bool {
    fs::metadata(path).is_ok_and(|m| !m.permissions().readonly())
}

/// Tag kinds every file must have before it can be imported: the rules'
/// required tags plus whatever the folder structure uses.
pub fn required_kinds(setup: &crate::LibrarySetup) -> Vec<String> {
    match Template::parse_stored_with_custom(&setup.structure, &setup.rules.custom_tags) {
        Ok(t) => needed_kinds(&setup.rules.required_tags, &setup.rules.custom_tags, &t),
        Err(_) => needed_kinds(
            &setup.rules.required_tags,
            &setup.rules.custom_tags,
            &Template::parse(crate::template::DEFAULT).expect("default parses"),
        ),
    }
}

fn needed_kinds(
    required: &[String],
    custom: &[rules::CustomTag],
    template: &Template,
) -> Vec<String> {
    let template_kinds = template.required_kinds();
    rules::all_kinds(custom)
        .into_iter()
        .map(|k| k.id)
        .filter(|id| required.contains(id) || template_kinds.contains(id))
        .collect()
}

/// A track's tags as an import would start from them.
pub struct ReadTrack {
    pub path: PathBuf,
    /// The file's values with autofill's assumptions added.
    pub values: HashMap<String, String>,
    /// Kinds autofill set.
    pub autofilled: Vec<&'static str>,
    /// Kinds the file has a value for that can't be read.
    pub unreadable: Vec<&'static str>,
    /// Embedded art (only looked for when asked).
    pub has_art: bool,
    /// The tag type values are written to: Vorbis comments for a file
    /// converted to FLAC.
    pub tag_type: lofty::tag::TagType,
    /// Lossless audio that isn't FLAC (see [`crate::transcode`]).
    pub to_flac: bool,
}

/// Read every track of `detail`, in order, and apply `autofill`, which
/// looks across the whole album. Names a file holds several times are read
/// together where `split` would split one (see [`tags::read_kinds_split`]).
pub fn read_album(
    lib: &Library,
    detail: &crate::AlbumDetail,
    autofill: &autofill::Autofill,
    pictures: bool,
    split: &Splitter,
) -> Result<Vec<ReadTrack>> {
    let custom = lib.library_setup()?.rules.custom_tags;
    let mut paths = Vec::new();
    let mut infos = Vec::new();
    let mut extra = Vec::new();
    for track in &detail.tracks {
        let (path, _) = lib.track_root(track.id)?.ok_or(Error::NotFound)?;
        let read = tags::read_kinds_split_with_custom(&path, pictures, split, &custom)?;
        infos.push(autofill::TrackInfo {
            stem: path
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default(),
            folder: path
                .parent()
                .and_then(Path::file_name)
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_default(),
            values: read.values,
            unreadable: tags::unreadable_kinds(&path)?,
        });
        let to_flac = crate::transcode::converts(&path)?;
        let tag_type = match to_flac {
            true => lofty::tag::TagType::VorbisComments,
            false => read.tag_type,
        };
        extra.push((read.has_art, tag_type, to_flac));
        paths.push(path);
    }
    let album_folder = Path::new(&detail.dir)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let filled = autofill::fill(autofill, &album_folder, &mut infos);
    Ok(paths
        .into_iter()
        .zip(infos)
        .zip(filled)
        .zip(extra)
        .map(
            |(((path, info), autofilled), (has_art, tag_type, to_flac))| ReadTrack {
                path,
                values: info.values,
                autofilled,
                unreadable: info.unreadable,
                has_art,
                tag_type,
                to_flac,
            },
        )
        .collect())
}

/// What to change so tracks stop sharing a file name, given the kinds the
/// folder structure `uses` and whether the clashing tracks are on different discs.
fn clash_fix(uses: &[String], discs_differ: bool) -> &'static str {
    if !uses.iter().any(|u| u == "track_number") {
        "add {track_number} to the folder structure"
    } else if discs_differ && !uses.iter().any(|u| u == "disc_number") {
        "they're on different discs; add {disc_number} to the folder structure (for example, <{disc_number}->{track_number} - {title})"
    } else {
        "add a distinguishing tag to the folder structure"
    }
}

/// The tags a track's copy is written with: autofilled ones first, then the
/// user's edits on top (an emptied value removes the tag from the copy, as
/// the plan assumed).
fn written_values(
    autofilled: &HashMap<String, String>,
    edits: Option<&HashMap<String, String>>,
    custom: &[rules::CustomTag],
) -> Vec<(String, String)> {
    let mut values: Vec<(String, String)> = autofilled
        .iter()
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    for (k, v) in edits.into_iter().flatten() {
        if rules::is_known(k, custom) {
            values.retain(|(x, _)| x != k);
            values.push((k.clone(), v.trim().to_string()));
        }
    }
    values
}

/// What importing `album_id` would do, with `edits` applied and `upload` as
/// the album art (instead of what the album has).
pub fn plan(
    lib: &Library,
    album_id: &str,
    edits: &Edits,
    upload: Option<&Art>,
) -> Result<ImportPlan> {
    let setup = lib.library_setup()?;
    let custom = &setup.rules.custom_tags;
    let inbox = lib.inbox_setup()?;
    let detail = lib.album(album_id)?.ok_or(Error::NotFound)?;
    let template = setup.template()?;
    let mut kinds = needed_kinds(&setup.rules.required_tags, custom, &template);
    let reads = template.value_kinds();
    // Extra kinds required by a conditional branch this album actually took.
    let mut extra_kinds: Vec<String> = Vec::new();
    let folder = setup.folder.clone();
    let mut problems = Vec::new();

    if detail.album.collection == Collection::Library {
        problems.push("This album is already in the Library.".into());
    }
    match &folder {
        None => problems.push("Choose a library folder in Library setup first.".into()),
        Some(f) if !creatable(Path::new(f)) => {
            problems.push(format!("coversyncd can't write to the library folder {f}."))
        }
        // A Library database that couldn't be opened is tried again by the
        // import itself (`prepare_library`), before anything is copied.
        _ => {}
    }

    let art_rules = &setup.rules.art;
    let splitter = setup.rules.splitter();
    let read = read_album(
        lib,
        &detail,
        &inbox.autofill,
        art_rules.placement.embedded(),
        &splitter,
    )?;
    // Their APE tags can't be written safely (see `tags::apply_kinds`);
    // WavPack and Monkey's Audio are converted to FLAC instead, but for
    // hybrid WavPack (see `transcode::converts`).
    let has_ape = read.iter().any(|t| t.tag_type == lofty::tag::TagType::Ape);
    if has_ape {
        problems.push(
            "Musepack and hybrid WavPack files can't be imported: coversync can't safely write their APE tags."
                .into(),
        );
    }
    if read.iter().any(|t| t.to_flac) && !crate::transcode::available() {
        problems.push(
            "Converting WAV, AIFF, WavPack, Monkey's Audio, and ALAC files to FLAC requires ffmpeg and ffprobe, which aren't available on the server."
                .into(),
        );
    }
    let gets_art = if upload.is_some() {
        read.len()
    } else {
        read.iter().filter(|t| !t.has_art).count()
    } as u32;

    let mut tracks = Vec::new();
    // Each track's disc, to tell why file names clash.
    let mut discs = Vec::new();
    // Per track, the kinds autofill filled, split at phrases and
    // substitutions changed, while no edit replaces them.
    let mut filled_by = Vec::new();
    let mut split_by = Vec::new();
    let mut substituted_by = Vec::new();
    for (track, read) in detail.tracks.iter().zip(read) {
        let path = read.path;
        let to_flac = read.to_flac;
        let mut values = read.values;
        // After autofill, so an album artist filled from the artist is split too.
        let (split, substituted) = splitter.rewrite_all(&mut values);
        let mut autofilled: HashMap<String, String> = read
            .autofilled
            .iter()
            .map(|k| (*k).to_string())
            .chain(split.iter().cloned())
            .chain(substituted.iter().cloned())
            .map(|k| {
                let v = values.get(&k).cloned().unwrap_or_default();
                (k, v)
            })
            .collect();
        let on_track = |e: Error| match track.track_no {
            Some(n) => format!("Track {n}: {e}"),
            None => format!("{}: {e}", file_name(&path)),
        };
        let mut typed_ok = true;
        for (kind, value) in edits.get(&track.id).into_iter().flatten() {
            if !rules::is_known(kind, custom) {
                return Err(Error::Invalid(format!("unknown tag kind '{kind}'")));
            }
            if let Err(e) = tags::validate_kind(kind, value) {
                let problem = match rules::is_album_kind(kind, custom) {
                    true => e.to_string(),
                    false => on_track(e),
                };
                add_problem(&mut problems, problem);
                typed_ok = false;
            }
            let value = value.trim();
            // What the user typed (or cleared) wins over any assumption.
            autofilled.remove(kind);
            if value.is_empty() {
                values.remove(kind);
            } else {
                values.insert(kind.clone(), value.to_string());
            }
        }
        // What the copy will be written with, checked against the file as it
        // is: a value its format can't hold makes the plan unready, rather
        // than fail the import part way through the copies.
        let to_write = written_values(&autofilled, edits.get(&track.id), custom);
        let to_write_refs: Vec<(&str, String)> = to_write
            .iter()
            .map(|(k, v)| (k.as_str(), v.clone()))
            .collect();
        // A converted file's are checked as a FLAC's; an APE tag isn't written.
        if typed_ok && read.tag_type != lofty::tag::TagType::Ape && !to_write_refs.is_empty() {
            let checked = match to_flac {
                true => tags::check_flac_kinds_with_custom(&to_write_refs, custom),
                false => tags::check_kinds_with_custom(
                    &path,
                    &crate::model::TagEdit::default(),
                    &to_write_refs,
                    custom,
                ),
            };
            if let Err(e) = checked {
                add_problem(&mut problems, on_track(e));
            }
        }
        filled_by.push(
            read.autofilled
                .iter()
                .filter(|k| autofilled.contains_key(**k))
                .map(|k| (*k).to_string())
                .collect::<Vec<_>>(),
        );
        let kept = |ks: Vec<String>| -> Vec<String> {
            ks.into_iter()
                .filter(|k| autofilled.contains_key(k))
                .collect()
        };
        split_by.push(kept(split));
        substituted_by.push(kept(substituted));
        let mut missing: Vec<String> = kinds
            .iter()
            .filter(|k| !values.contains_key(*k))
            .cloned()
            .collect();
        let extension = match to_flac {
            true => "flac".to_string(),
            false => path
                .extension()
                .map(|e| e.to_string_lossy().into_owned())
                .unwrap_or_default(),
        };
        let dest = match template.render(&values, &extension) {
            Ok(rel) => folder.as_ref().map(|f| Path::new(f).join(rel)),
            // Tags a taken branch needs that aren't in the static `kinds` list
            // (or tags it has that give the structure nothing, like a date with
            // no year for {year}): surface missing tags as editable fields, and
            // anything else as a problem. Not ready, with no place.
            Err(vars) => {
                for v in &vars {
                    let k = if v == template::YEAR {
                        "date"
                    } else {
                        v.as_str()
                    };
                    if !values.contains_key(k) {
                        if !missing.iter().any(|x| x == k) {
                            missing.push(k.to_string());
                        }
                        if !kinds.iter().any(|x| x == k) && !extra_kinds.iter().any(|x| x == k) {
                            extra_kinds.push(k.to_string());
                        }
                    }
                }
                let problem = match values.get("date") {
                    Some(date) if vars.iter().any(|v| v == template::YEAR) => {
                        if !missing.iter().any(|x| x == "date") {
                            missing.push("date".to_string());
                        }
                        if !kinds.iter().any(|x| x == "date")
                            && !extra_kinds.iter().any(|x| x == "date")
                        {
                            extra_kinds.push("date".to_string());
                        }
                        Some(format!(
                            "Date \"{date}\" doesn't contain a 4-digit year for {{year}} in the folder structure."
                        ))
                    }
                    _ if missing.is_empty() => Some(format!(
                        "{}: can't resolve {{{}}} in the folder structure from its tags.",
                        file_name(&path),
                        vars.join("}, {")
                    )),
                    _ => None,
                };
                if let Some(problem) = problem {
                    add_problem(&mut problems, problem);
                }
                None
            }
        };
        discs.push(values.get("disc_number").map(|v| {
            let n = v.split('/').next().unwrap_or(v).trim();
            n.trim_start_matches('0').to_string()
        }));
        // What's required, what the structure reads (so album-wide agreement can
        // be checked), the collection, and every configured custom tag so the
        // import dialog can display and edit custom tags even when optional.
        let shown: HashMap<String, String> = values
            .into_iter()
            .filter(|(k, _)| {
                kinds.contains(k)
                    || reads.contains(k)
                    || k == rules::COLLECTION
                    || custom.iter().any(|c| c.id == *k)
            })
            .collect();
        tracks.push((
            path,
            ImportTrack {
                id: track.id,
                title: track.title.clone(),
                file_name: track
                    .rel_path
                    .rsplit('/')
                    .next()
                    .unwrap_or(&track.rel_path)
                    .to_string(),
                values: shown,
                missing,
                dest: dest.map(|d| d.display().to_string()),
                autofilled,
                unreadable: read.unreadable.clone(),
                to_flac,
            },
        ));
    }

    if inbox.ingest == IngestMode::Move
        && let Some((path, _)) = tracks.first()
        && !path.parent().is_some_and(writable)
    {
        problems.push("Move mode requires deleting original files, but the Inbox folder is read-only. Switch to Copy mode in Inbox setup.".into());
    }
    // The first track at each file name, and its disc.
    let mut first: HashMap<&str, Option<&str>> = HashMap::new();
    let (mut clashes, mut discs_differ) = (0, false);
    for ((_, t), disc) in tracks.iter().zip(&discs) {
        let Some(dest) = t.dest.as_deref() else {
            continue;
        };
        match first.get(dest) {
            None => {
                first.insert(dest, disc.as_deref());
            }
            Some(other) => {
                clashes += 1;
                discs_differ |= *other != disc.as_deref();
            }
        }
    }
    if clashes > 0 {
        problems.push(format!(
            "{clashes} {} would have duplicate file names; {}.",
            if clashes == 1 { "track" } else { "tracks" },
            clash_fix(&template.variables(), discs_differ)
        ));
    }
    let existing = tracks
        .iter()
        .filter_map(|(_, t)| t.dest.as_ref())
        .filter(|d| Path::new(d).exists())
        .count();
    if existing > 0 {
        problems.push(format!(
            "{existing} {} in the Library.",
            if existing == 1 {
                "file already exists"
            } else {
                "files already exist"
            }
        ));
    }

    let all_catalog = rules::all_kinds(custom);
    if !extra_kinds.is_empty() {
        kinds = all_catalog
            .iter()
            .map(|k| k.id.clone())
            .filter(|id| kinds.contains(id) || extra_kinds.contains(id))
            .collect();
    }
    let failing: Vec<String> = kinds
        .iter()
        .filter(|k| tracks.iter().any(|(_, t)| t.missing.contains(*k)))
        .cloned()
        .collect();
    let values: Vec<_> = tracks.iter().map(|(_, t)| &t.values).collect();
    let mut disagree = template.disagreeing(&values);
    // Missing on some tracks already; that says what to fill in.
    disagree.retain(|k| !failing.contains(k));
    if disagree.is_empty() {
        let dest_dirs: std::collections::BTreeSet<PathBuf> = tracks
            .iter()
            .filter_map(|(_, t)| t.dest.as_deref())
            .map(|d| scan::album_dir(Path::new(d)))
            .collect();
        if dest_dirs.len() > 1 {
            problems.push(format!(
                "The folder structure would split this album across {} folders. All tracks in an album must share one folder.",
                dest_dirs.len()
            ));
        }
    }
    let in_order = |per_track: &[Vec<String>]| -> Vec<String> {
        all_catalog
            .iter()
            .map(|k| k.id.clone())
            .filter(|k| per_track.iter().any(|t| t.contains(k)))
            .collect()
    };
    let autofilled = in_order(&filled_by);
    let split = in_order(&split_by);
    let substituted = in_order(&substituted_by);

    let found = upload.is_none().then(|| found_art(lib, album_id)).flatten();
    let art = upload
        .map(|a| (a, "selected image".to_string()))
        .or_else(|| found.as_ref().map(|(a, from)| (a, from.clone())));
    let art = ArtPlan {
        required: art_rules.required,
        placement: art_rules.placement,
        file_name: art_rules.file_name.clone(),
        file: art
            .as_ref()
            .filter(|_| art_rules.placement.file())
            .map(|(a, _)| art_rules.file_for(a)),
        embed: if art.is_some() && art_rules.placement.embedded() {
            gets_art
        } else {
            0
        },
        missing: art_rules.required && art.is_none(),
        width: art.as_ref().map(|(a, _)| a.width),
        height: art.as_ref().map(|(a, _)| a.height),
        source: art.map(|(_, from)| from),
    };
    Ok(ImportPlan {
        art,
        autofilled,
        split,
        substituted,
        added: (inbox.keep_added && detail.album.added_at > 0).then_some(detail.album.added_at),
        suggest: inbox.suggestions.enabled && !has_ape,
        album_id: album_id.to_string(),
        mode: inbox.ingest,
        library_folder: folder,
        kinds,
        failing,
        disagree,
        tracks: tracks.into_iter().map(|(_, t)| t).collect(),
        problems,
    })
}

/// Import `album_id` with `edits`, and `upload` as its art if given (an
/// uploaded image or MusicBrainz's, in place of the album's own). Fails
/// without changing anything if the plan isn't ready; a failure part-way
/// removes the files already written.
pub fn execute(
    lib: &Library,
    covers: &CoverCache,
    album_id: &str,
    edits: &Edits,
    upload: Option<Art>,
    progress: &Progress,
) -> Result<ImportResult> {
    // The Library folder may hold its own database (with its own rules) that
    // isn't open yet.
    lib.refresh_library()?;
    let setup = lib.library_setup()?;
    let custom = &setup.rules.custom_tags;
    let label_of = |k: &str| -> String {
        rules::kind(k)
            .map(|x| x.label.to_string())
            .or_else(|| rules::custom_tag(k, custom).map(|c| c.label.clone()))
            .unwrap_or_else(|| k.to_string())
    };
    let plan = plan(lib, album_id, edits, upload.as_ref())?;
    if !plan.ready() {
        let mut reasons = plan.problems.clone();
        if !plan.failing.is_empty() {
            let labels: Vec<String> = plan.failing.iter().map(|k| label_of(k)).collect();
            reasons.push(format!("Missing tags: {}.", labels.join(", ")));
        }
        if !plan.disagree.is_empty() {
            let labels: Vec<String> = plan.disagree.iter().map(|k| label_of(k)).collect();
            reasons.push(format!(
                "Tracks have different values for {}, which the folder structure requires to match across the album.",
                labels.join(", ")
            ));
        }
        if plan.art.missing {
            reasons.push("Library rules require album art. Choose an image.".into());
        }
        return Err(Error::Invalid(reasons.join(" ")));
    }
    let art_rules = setup.rules.art;
    // An image chosen for the import replaces the art the tracks have.
    let replace = upload.is_some();
    let art = upload.or_else(|| found_art(lib, album_id).map(|(a, _)| a));
    let picture = match &art {
        Some(a) if plan.art.placement.embedded() => Some(a.picture()?),
        _ => None,
    };
    let folder = PathBuf::from(
        plan.library_folder
            .as_deref()
            .expect("ready plans have a folder"),
    );
    // Where the folders the import creates start, for `sync_folders`.
    let base = folder
        .ancestors()
        .find(|p| p.is_dir())
        .unwrap_or(&folder)
        .to_path_buf();
    // The first import creates the Library folder and its database; nothing
    // is copied, hidden or deleted unless the database is there to index it.
    lib.prepare_library(&folder)?;
    let root = lib.library_folder()?.ok_or(Error::NotFound)?;

    let mut sources = Vec::new();
    let mut written: Vec<PathBuf> = Vec::new();
    let mut hashes = HashMap::new();
    let mut art_files: Vec<PathBuf> = Vec::new();
    let mut embedded = 0;
    let copied = (|| -> Result<()> {
        let copies: Vec<_> = plan
            .tracks
            .par_iter()
            .map(|track| -> Result<_> {
                let (src, _) = lib.track_root(track.id)?.ok_or(Error::NotFound)?;
                let dest = PathBuf::from(
                    track
                        .dest
                        .as_deref()
                        .expect("ready plans have destinations"),
                );
                let values = written_values(&track.autofilled, edits.get(&track.id), custom);
                let value_refs: Vec<(&str, String)> = values
                    .iter()
                    .map(|(k, v)| (k.as_str(), v.clone()))
                    .collect();
                let copy = |from: &Path| {
                    tags::copy_with_tags_hashed_with_custom(
                        from,
                        &dest,
                        &value_refs,
                        custom,
                        picture.as_ref(),
                        replace,
                    )
                };
                let (added, hash) = if track.to_flac {
                    // Converted beside its place, then copied in as any file is.
                    let flac = crate::transcode::to_flac_with_custom(&src, &dest, custom)?;
                    let copied = copy(&flac);
                    let _ = fs::remove_file(&flac);
                    copied?
                } else {
                    copy(&src)?
                };
                Ok((src, dest, added, hash))
            })
            .collect();
        // Join every copy before rolling back: another worker must never
        // publish a file after failure cleanup has already visited it.
        let mut failed = None;
        for copy in copies {
            match copy {
                Ok((src, dest, added, hash)) => {
                    hashes.insert(dest.clone(), hash);
                    embedded += usize::from(added);
                    written.push(dest);
                    sources.push(src);
                }
                Err(e) => {
                    if failed.is_none() {
                        failed = Some(e);
                    }
                }
            }
        }
        if let Some(e) = failed {
            return Err(e);
        }
        // The cover file goes in every folder the tracks landed in (one per
        // disc, say), under the rule's name, unless one is already there.
        if let Some(art) = art.as_ref().filter(|_| plan.art.placement.file()) {
            let bytes = art.file_bytes()?;
            let mut dirs: Vec<&Path> = written.iter().filter_map(|p| p.parent()).collect();
            dirs.sort();
            dirs.dedup();
            for dir in dirs {
                let has_cover = fs::read_dir(dir)?
                    .filter_map(|e| e.ok())
                    .any(|e| art_rules.is_cover_file(&e.file_name().to_string_lossy()));
                if has_cover {
                    continue;
                }
                let target = dir.join(art_rules.file_for(art));
                let tmp = dir.join(format!(".coversync-tmp-{}", file_name(&target)));
                // On disk before it has its name, as the audio files are.
                fs::write(&tmp, &bytes)
                    .and_then(|_| fs::File::open(&tmp)?.sync_all())
                    .and_then(|_| fs::rename(&tmp, &target))
                    .inspect_err(|_| {
                        let _ = fs::remove_file(&tmp);
                    })?;
                art_files.push(target);
            }
        }
        Ok(())
    })();
    if let Err(e) = copied {
        for f in written.iter().chain(&art_files) {
            let _ = fs::remove_file(f);
        }
        return Err(e);
    }
    let dest_dir = written[0].parent().unwrap_or(&folder).to_path_buf();
    // As the index keeps them: under the resolved Library folder, each by
    // its path under it as written (folders below it aren't resolved).
    let copies: Vec<PathBuf> = written
        .iter()
        .map(|p| {
            p.strip_prefix(&folder)
                .map_or_else(|_| p.clone(), |rel| root.join(rel))
        })
        .collect();

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    // Index the copies before the originals leave the Inbox, so a failure
    // here leaves them where they were, and takes the copies back out. They
    // count as added now, or at the album's Inbox date (Preserve
    // modification date).
    let stats = imported_stats(&written, &folder, plan.added.unwrap_or(now))
        .into_iter()
        .map(|mut stat| {
            stat.hash = hashes.remove(&stat.path);
            stat
        })
        .collect();
    if let Err(e) = scan::index_written_files(lib, stats, progress) {
        let _ = lib.remove_paths(&copies);
        for f in written.iter().chain(&art_files) {
            let _ = fs::remove_file(f);
        }
        return Err(e);
    }
    // The files are on disk, but their names may not be yet: were the power
    // to go once the originals are deleted, neither might be left.
    let not_moved = match plan.mode {
        IngestMode::Copy => None,
        IngestMode::Move => sync_folders(&written, &base).err().map(|e| {
            tracing::warn!("originals kept, the Library's folders can't be written to disk: {e}");
            format!("Couldn't confirm the new files are safely on disk ({e}).")
        }),
    };
    // Into the trash folder, if there's one, from where the import can be
    // undone; one that can't take them all takes none.
    let trash = match (plan.mode, &not_moved) {
        (IngestMode::Move, None) => lib.inbox_setup()?.trash,
        _ => None,
    };
    let mut links = Vec::new();
    let not_moved = match trash {
        None => not_moved,
        Some(trash) => match trash_originals(lib, album_id, &sources, &copies, &trash, now) {
            Ok(trashed) => {
                links = trashed;
                None
            }
            Err(e) => {
                tracing::warn!("originals kept, they can't go to the trash folder: {e}");
                let why = e.to_string();
                Some(format!(
                    "Couldn't move the originals to the trash folder: {}.",
                    why.trim_end_matches('.')
                ))
            }
        },
    };
    let mode = match not_moved {
        Some(_) => IngestMode::Copy,
        None => plan.mode,
    };
    match mode {
        IngestMode::Copy => {
            let copied: Vec<(PathBuf, PathBuf)> = sources.iter().cloned().zip(copies).collect();
            lib.hide_copied(&copied, now)?
        }
        IngestMode::Move if !links.is_empty() => lib.trash_copied(&links)?,
        IngestMode::Move => {
            for src in &sources {
                if let Err(e) = fs::remove_file(src) {
                    tracing::warn!(path = %src.display(), "original not removed: {e}");
                }
            }
            lib.remove_paths(&sources)?;
        }
    }
    scan::refresh_covers(lib, covers, progress)?;

    let first = &written[0];
    let album = tags::read(first)?.album;
    Ok(ImportResult {
        album_id: scan::album_id_in(
            Collection::Library,
            &folder,
            &scan::album_dir_in(Collection::Library, &folder, first),
            album.as_deref(),
        ),
        files: written.len(),
        dest_dir: dest_dir.display().to_string(),
        mode,
        not_moved,
        art: art_summary(art_files.first(), embedded),
    })
}

/// Move the `originals` of Inbox album `album_id` to the trash folder
/// `trash`, each linked to its copy.
fn trash_originals(
    lib: &Library,
    album_id: &str,
    originals: &[PathBuf],
    copies: &[PathBuf],
    trash: &str,
    now: i64,
) -> Result<Vec<ImportLink>> {
    let album = lib.album(album_id)?.ok_or(Error::NotFound)?;
    let first = album.tracks.first().ok_or(Error::NotFound)?;
    let (_, root) = lib.track_root(first.id)?.ok_or(Error::NotFound)?;
    let trash = Path::new(trash);
    let went = trash::put(originals, &root, &album.album.title, trash, now)?;
    Ok(originals
        .iter()
        .zip(copies)
        .zip(went)
        .map(|((original, copy), path)| ImportLink {
            original: original.clone(),
            copy: copy.clone(),
            inbox_album: album_id.to_string(),
            trashed: Some(Trashed {
                path,
                root: root.clone(),
            }),
        })
        .collect())
}

/// Write the folders holding `files` to disk, and each above them down from
/// `base` (some may be new too), so the files' names are there should the
/// power go. A filesystem without a way to (some network ones say so) has
/// done all it can.
fn sync_folders(files: &[PathBuf], base: &Path) -> std::io::Result<()> {
    use std::io::ErrorKind::{InvalidInput, Unsupported};
    let folders: BTreeSet<&Path> = files
        .iter()
        .filter_map(|f| f.parent())
        .flat_map(|dir| dir.ancestors().take_while(|d| d.starts_with(base)))
        .collect();
    for dir in folders {
        match fs::File::open(dir).and_then(|d| d.sync_all()) {
            Err(e) if matches!(e.kind(), InvalidInput | Unsupported) => {
                tracing::debug!(dir = %dir.display(), "can't sync folders here: {e}");
            }
            Err(e) => {
                let what = format!("{}: {e}", dir.display());
                return Err(std::io::Error::new(e.kind(), what));
            }
            Ok(()) => {}
        }
    }
    Ok(())
}

/// The files an import wrote into `folder`, ready to index as added at
/// `added`: the import time, or the album's Inbox date.
fn imported_stats(written: &[PathBuf], folder: &Path, added: i64) -> Vec<FileStat> {
    written
        .iter()
        .filter_map(|p| scan::stat(p.clone(), folder, Collection::Library))
        .map(|s| FileStat {
            added: Some(added),
            ..s
        })
        .collect()
}

fn art_summary(file: Option<&PathBuf>, embedded: usize) -> Option<String> {
    let file = file.map(|f| file_name(f));
    let embedded = (embedded > 0).then(|| {
        format!(
            "art embedded in {embedded} {}",
            if embedded == 1 { "file" } else { "files" }
        )
    });
    match (file, embedded) {
        (Some(f), Some(e)) => Some(format!("{f}, {e}")),
        (f, e) => f.or(e),
    }
}

/// What undoing an import did (see [`undo`]).
#[derive(Debug, Clone, Serialize)]
pub struct Undone {
    /// The Inbox album shown again: the first, should the Library album
    /// have held more than one import.
    pub inbox_id: String,
    /// The Library files deleted.
    pub files: usize,
}

/// Undo the import of Library album `album_id`: its files leave the Library,
/// and the Inbox files they were copied from, never changed, show again. A
/// Move import's come back from the trash folder first. Only for an album
/// every track of which is such a copy (see [`Library::import_links`]), and
/// refused, with nothing changed, while any original is missing from the
/// Inbox or trash folder. Edits made to the album in the Library go with it,
/// and so does its cover file (the art rule's) from a folder left with
/// nothing else.
pub fn undo(
    lib: &Library,
    covers: &CoverCache,
    album_id: &str,
    progress: &Progress,
) -> Result<Undone> {
    let links = lib.import_links(album_id)?.ok_or_else(|| {
        Error::Invalid(
            "This album has no originals in the Inbox or the trash folder (or its Inbox files are already visible again), so the import can't be undone."
                .into(),
        )
    })?;
    for link in &links {
        let (path, folder) = match &link.trashed {
            Some(t) => (&t.path, "trash"),
            None => (&link.original, "Inbox"),
        };
        if !fs::metadata(path).is_ok_and(|m| m.is_file()) {
            return Err(Error::Invalid(format!(
                "{} is no longer in the {folder} folder, so the import wasn't undone (the Library has the only copy).",
                path.display()
            )));
        }
        if link.trashed.is_some() && fs::symlink_metadata(&link.original).is_ok() {
            return Err(Error::Invalid(format!(
                "The Inbox has another {}, so the import wasn't undone. Move that file away and try again.",
                link.original.display()
            )));
        }
    }
    restore_originals(lib, covers, &links, progress)?;
    let root = lib.library_folder()?.ok_or(Error::NotFound)?;
    let art = lib.library_setup()?.rules.art;
    let copies: Vec<PathBuf> = links.iter().map(|l| l.copy.clone()).collect();
    // Each original shows again once its copy is deleted, whatever stops the rest.
    let (deleted, failed) = relocate::remove(&root, &copies, |name| art.is_cover_file(name));
    lib.unimport(&links[..deleted])?;
    if let Some(e) = failed {
        // What's left of the album may have lost the file its cover came from.
        if deleted > 0
            && let Err(err) = scan::refresh_covers(lib, covers, progress)
        {
            tracing::warn!(
                album = album_id,
                "covers not refreshed after a partial undo: {err}"
            );
        }
        return Err(Error::Invalid(format!(
            "Import undone for {deleted} of {} files: {e}",
            links.len()
        )));
    }
    Ok(Undone {
        inbox_id: links[0].inbox_album.clone(),
        files: deleted,
    })
}

/// Take those of `links`' originals that are in the trash folder back to the
/// Inbox, still hidden there: the import is then a Copy one, all of it or,
/// if one can't come back, those that did, and can be undone as such.
fn restore_originals(
    lib: &Library,
    covers: &CoverCache,
    links: &[ImportLink],
    progress: &Progress,
) -> Result<()> {
    let mut back = Vec::new();
    let mut failed = None;
    for link in links {
        let Some(t) = &link.trashed else { continue };
        if let Err(e) = trash::take_back(&t.path, &link.original) {
            failed = Some(e);
            break;
        }
        back.push(link.clone());
    }
    if !back.is_empty() {
        lib.restore_trashed(&back, crate::upload::now())?;
        let trashed = back.iter().filter_map(|l| l.trashed.as_ref());
        let stats = back
            .iter()
            .zip(trashed.clone())
            .filter_map(|(l, t)| scan::stat(l.original.clone(), &t.root, Collection::Inbox))
            .collect();
        scan::index_files(lib, stats, progress)?;
        // Its cover was forgotten with its tracks.
        scan::refresh_covers(lib, covers, progress)?;
        trash::tidy(&trashed.map(|t| t.path.clone()).collect::<Vec<_>>());
    }
    match failed {
        Some(e) => Err(Error::Invalid(format!(
            "The originals couldn't be moved back to the Inbox, so the import wasn't undone: {e}"
        ))),
        None => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn imported_files_are_indexed_as_added_at_the_import() {
        let dir = std::env::temp_dir().join(format!("coversync-imported-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("A")).unwrap();
        let file = dir.join("A/1.flac");
        fs::write(&file, b"").unwrap();
        let stats = imported_stats(std::slice::from_ref(&file), &dir, 1234);
        assert_eq!(stats.len(), 1);
        assert_eq!(stats[0].added, Some(1234));
        assert_eq!(stats[0].collection, Collection::Library);
        assert_eq!(stats[0].root, dir);
    }

    // Bugs caught: 0, False positives: 1
    #[test]
    fn album_wide_values_that_differ_would_split_the_album() {
        let track = |pairs: &[(&str, &str)]| -> HashMap<String, String> {
            pairs
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect()
        };
        let disagreeing = |vars: &[&str], tracks: &[&HashMap<String, String>], sep: &str| {
            let src = vars
                .iter()
                .map(|v| format!("{{{v}}}"))
                .collect::<Vec<_>>()
                .join(" - ");
            template::Template::parse(&src)
                .unwrap()
                .with_separator(sep)
                .disagreeing(tracks)
        };
        let a = track(&[
            ("album", "chiptune collection 1"),
            ("date", "2017-03-08"),
            ("title", "a"),
        ]);
        let b = track(&[
            ("album", "Chiptune collection 1"),
            ("date", "2017"),
            ("title", "b"),
        ]);
        let c = track(&[("album", "chiptune collection 1"), ("title", "c")]);
        let vars = ["album_artist", "album", "year", "track_number", "title"];
        // Case alone makes another name; one year is one name.
        assert_eq!(disagreeing(&vars, &[&a, &b], ";"), ["album"]);
        // A track without a date differs from those with one.
        assert_eq!(disagreeing(&vars, &[&a, &b, &c], ";"), ["album", "date"]);
        // None has an album artist: that's alike.
        assert!(
            !disagreeing(&vars, &[&a, &c], ";")
                .iter()
                .any(|k| k == "album_artist")
        );
        // The full date, when the structure shows it.
        assert_eq!(disagreeing(&["date"], &[&a, &b], ";"), ["date"]);
        // Titles are per track.
        assert!(disagreeing(&["title"], &[&a, &b], ";").is_empty());
        // Names show a tag's first value: only that has to agree.
        let ado = |credit: &str| track(&[("album_artist", credit)]);
        let (eve, rin, first_eve) = (ado("Ado;Eve"), ado("Ado; Rin"), ado("Eve;Ado"));
        assert!(disagreeing(&["album_artist"], &[&eve, &rin], ";").is_empty());
        assert_eq!(
            disagreeing(&["album_artist"], &[&eve, &first_eve], ";"),
            ["album_artist"]
        );
    }

    #[test]
    fn clash_advice_names_what_is_missing() {
        let fix = |uses: &[&str], discs| {
            let owned: Vec<String> = uses.iter().map(|s| (*s).to_string()).collect();
            clash_fix(&owned, discs)
        };
        assert!(fix(&["album", "title"], false).contains("{track_number}"));
        // The structure has track numbers; the discs repeat them.
        let per_disc = fix(&["album", "track_number", "title"], true);
        assert!(per_disc.contains("add {disc_number}"), "{per_disc}");
        let both = fix(&["disc_number", "track_number", "title"], true);
        assert!(!both.contains("add {"), "{both}");
        assert!(!fix(&["track_number", "title"], false).contains("{disc_number}"));
    }
}
