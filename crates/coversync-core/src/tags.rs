//! Reading and writing audio file tags through lofty.

use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use lofty::config::{ParseOptions, ParsingMode, WriteOptions};
use lofty::file::{FileType, TaggedFile};
use lofty::ogg::tag::VorbisComments;
use lofty::picture::{Picture, PictureType};
use lofty::prelude::*;
use lofty::probe::Probe;
use lofty::tag::items::Timestamp;
use lofty::tag::{ItemValue, SplitTag, Tag, TagItem, TagType};
use serde::Serialize;

use crate::model::TagEdit;
use crate::unread::{self, Unread};
use crate::{Error, Result, rules};

pub const AUDIO_EXTENSIONS: &[&str] = &[
    "flac", "mp3", "m4a", "mp4", "aac", "ogg", "oga", "opus", "wv", "ape", "mpc", "aif", "aiff",
    "wav",
];

pub fn is_audio(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| AUDIO_EXTENSIONS.iter().any(|a| a.eq_ignore_ascii_case(e)))
}

/// Tag and stream properties for one file, as the scanner stores them.
#[derive(Debug, Clone, Default)]
pub struct TrackTags {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    pub album_artist: Option<String>,
    pub track_no: Option<u32>,
    pub track_total: Option<u32>,
    pub disc_no: Option<u32>,
    pub disc_total: Option<u32>,
    pub year: Option<i32>,
    pub genre: Option<String>,
    pub duration_ms: u64,
    pub sample_rate: Option<u32>,
    pub bit_depth: Option<u8>,
    pub channels: Option<u8>,
    pub bitrate: Option<u32>,
    pub format: String,
    /// Rule catalog ids (see `rules::CATALOG` and `rules::CustomTag`) this file has values for.
    pub tag_keys: Vec<String>,
    /// Text value of each catalog or custom tag kind the file has.
    pub values: HashMap<String, String>,
}

/// The tag reader's version, kept with each index: bumped when what reading
/// a file gives changes, so the next scan reads every file again. 1: ID3v2
/// comments and lyrics with a description (`iTunNORM`) aren't the comment,
/// or the lyrics. 2: the same for FLACs with an ID3v2 tag. 4: a FLAC or Ogg
/// file's vendor string isn't its encoder. 5: the collection, in any format.
/// 6: a date's year is its first four digits in a row ("05/2003" is 2003).
/// 7: in every date tag, not lofty's reading of the first ("05 2024" isn't
/// 52). 8: an ID3v2.3 year frame that holds a whole date (TYER=2010-08-25)
/// is the date, which lofty dropped before 0.26.
pub const READER: u32 = 8;

/// The [collection](rules::COLLECTION)'s name in a file: a Vorbis comment,
/// an ID3v2 TXXX frame or an iTunes freeform MP4 atom. Lofty
/// has no key for it, so it's read and written in each format's own way.
const COLLECTION_KEY: &str = "COLLECTION";

/// Whether `key`, an item of a `t` tag as [`unmapped_items`] names it, matches
/// the unmapped field name `file_key` (e.g. `"COLLECTION"` or `"SERIES"`).
fn matches_unmapped_key(t: TagType, key: &str, file_key: &str) -> bool {
    match t {
        // Comment names ignore case, as lofty reads them.
        TagType::VorbisComments => key.eq_ignore_ascii_case(file_key),
        TagType::Id3v2 => key
            .strip_prefix("TXXX:")
            .is_some_and(|k| k.eq_ignore_ascii_case(file_key)),
        TagType::Mp4Ilst => key
            .strip_prefix("----:com.apple.iTunes:")
            .is_some_and(|k| k.eq_ignore_ascii_case(file_key)),
        _ => false,
    }
}

/// Every unmapped-backed kind (`collection` plus any user-defined custom tags)
/// paired with its audio file key.
fn unmapped_kinds(custom: &[rules::CustomTag]) -> Vec<(&str, String)> {
    let mut out = Vec::with_capacity(1 + custom.len());
    out.push((rules::COLLECTION, COLLECTION_KEY.to_string()));
    for c in custom {
        out.push((c.id.as_str(), c.file_key()));
    }
    out
}

/// Add to `values` (those of `tag`, the tag of `file` read) the first non-blank
/// value for `collection` and every configured custom tag; returns the ids found.
fn read_unmapped_kinds(
    path: &Path,
    file: &TaggedFile,
    tag: Option<&Tag>,
    custom: &[rules::CustomTag],
    values: &mut HashMap<String, String>,
) -> Result<Vec<String>> {
    let Some(t) = tag
        .map(Tag::tag_type)
        .filter(|t| can_store(*t, rules::COLLECTION))
    else {
        return Ok(Vec::new());
    };
    let comments = vorbis_comments(path, file.file_type())?.map(|(raw, _)| raw);
    let items: Vec<(String, String)> = unmapped_items(path, file.file_type(), comments, &[t])?
        .into_iter()
        .filter(|(block, _)| *block == t)
        .flat_map(|(_, items)| items)
        .collect();
    let mut found_ids = Vec::new();
    for (id, file_key) in unmapped_kinds(custom) {
        if let Some((_, v)) = items
            .iter()
            .find(|(k, v)| matches_unmapped_key(t, k, &file_key) && !v.trim().is_empty())
        {
            values.insert(id.to_string(), v.trim().to_string());
            found_ids.push(id.to_string());
        }
    }
    Ok(found_ids)
}

/// `e` with what caused it: lofty names the tag field only there.
pub(crate) fn tag_err(e: impl std::error::Error) -> Error {
    let mut message = e.to_string();
    let mut source = e.source();
    while let Some(cause) = source {
        message.push_str(&format!(": {cause}"));
        source = cause.source();
    }
    Error::Tags(message)
}

/// The file at `path` as lofty reads it, or refuses it, by default.
fn read_whole_file(path: &Path, options: ParseOptions) -> Result<TaggedFile> {
    Probe::open(path)
        .map_err(tag_err)?
        .options(options)
        .read()
        .map_err(tag_err)
}

/// `read` with `options`. If that refuses the MP3 at `path` (over a field too
/// short for what it is, or a date it can't parse), then without what it
/// can't read, also giving the reason. Not for an edit, which would erase
/// what is left out (see [`open_to_edit`]).
fn or_in_part<T>(
    path: &Path,
    mut options: ParseOptions,
    read: impl Fn(ParseOptions) -> Result<T>,
) -> Result<(T, Option<Error>)> {
    match read(options) {
        Ok(file) => Ok((file, None)),
        Err(refused) if FileType::from_path(path) == Some(FileType::Mpeg) => {
            match read(options.parsing_mode(ParsingMode::Relaxed)) {
                Ok(file) => Ok((file, Some(refused))),
                Err(_) => Err(refused),
            }
        }
        Err(refused) => Err(refused),
    }
}

fn open(path: &Path, options: ParseOptions) -> Result<TaggedFile> {
    or_in_part(path, options, |options| read_whole_file(path, options)).map(|(file, _)| file)
}

/// An MP3 in lofty's own form.
fn open_mp3(path: &Path, options: ParseOptions) -> Result<lofty::mpeg::MpegFile> {
    use lofty::file::AudioFile;
    let read = |options| {
        let mut f = io::BufReader::new(fs::File::open(path)?);
        lofty::mpeg::MpegFile::read_from(&mut f, options).map_err(tag_err)
    };
    or_in_part(path, options, read).map(|(file, _)| file)
}

/// The file at `path`, read for an edit: with everything it has. The frames
/// of an MP3 that lofty can't read go by another name in it, and are given
/// with it for [`native`] to put back; a file refused over one that can't be
/// isn't edited.
fn open_to_edit(path: &Path, options: ParseOptions) -> Result<(TaggedFile, Vec<Unread>)> {
    let whole = read_whole_file(path, options).map(|file| (file, Vec::new()));
    if FileType::from_path(path) != Some(FileType::Mpeg) {
        return whole;
    }
    let refused = |what: &str| {
        Error::Tags(format!(
            "file contains {what}, which can't be preserved on write, so it wasn't modified"
        ))
    };
    let mut source = fs::File::open(path)?;
    let mut bytes = unread::read_tag(&mut source)?;
    let aside = match unread::frames(&bytes) {
        Ok(frames) => {
            unread::set_aside(&mut bytes, &frames, options).map_err(|what| refused(&what))?
        }
        // Not to be told apart: only lofty can say whether it read them.
        Err(what) => return whole.map_err(|_| refused(&what)),
    };
    if aside.is_empty() {
        return whole.map_err(|_| refused("unreadable tags"));
    }
    source.read_to_end(&mut bytes)?;
    let file = Probe::with_file_type(io::Cursor::new(bytes), FileType::Mpeg)
        .options(options)
        .read()
        .map_err(|_| refused("unreadable tags"))?;
    Ok((file, aside))
}

fn probe(path: &Path, cover_art: bool) -> Result<TaggedFile> {
    open(path, ParseOptions::new().read_cover_art(cover_art))
}

/// As [`probe`], without the audio stream's properties: for what only needs
/// tags (some readers, raw AAC's say, walk the audio for them).
fn probe_tags(path: &Path, cover_art: bool) -> Result<TaggedFile> {
    open(path, tags_only(cover_art))
}

fn tags_only(cover_art: bool) -> ParseOptions {
    ParseOptions::new()
        .read_cover_art(cover_art)
        .read_properties(false)
}

fn text(s: Option<std::borrow::Cow<'_, str>>) -> Option<String> {
    s.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

/// A date's year, as the folder structure's `{year}` has it.
fn year_from_str(s: &str) -> Option<i32> {
    crate::template::year(s)?.parse().ok()
}

/// The year of the first date the tag has, as `{year}` takes it (not
/// lofty's `date()`, which reads "05 2024" as 52).
fn year(tag: &Tag) -> Option<i32> {
    [
        ItemKey::RecordingDate,
        ItemKey::Year,
        ItemKey::ReleaseDate,
        ItemKey::OriginalReleaseDate,
    ]
    .into_iter()
    .find_map(|k| tag.get_string(k).and_then(year_from_str))
}

pub fn format_name(ty: FileType) -> String {
    match ty {
        FileType::Flac => "FLAC".into(),
        FileType::Mpeg => "MP3".into(),
        FileType::Mp4 => "M4A".into(),
        FileType::Aac => "AAC".into(),
        FileType::Opus => "Opus".into(),
        FileType::Vorbis => "Vorbis".into(),
        FileType::WavPack => "WavPack".into(),
        FileType::Ape => "APE".into(),
        FileType::Aiff => "AIFF".into(),
        FileType::Wav => "WAV".into(),
        other => format!("{other:?}"),
    }
}

pub fn read(path: &Path) -> Result<TrackTags> {
    read_with_custom(path, &[])
}

pub fn read_with_custom(path: &Path, custom: &[rules::CustomTag]) -> Result<TrackTags> {
    let options = ParseOptions::new().read_cover_art(false);
    let (file, refused) = or_in_part(path, options, |options| read_whole_file(path, options))?;
    if let Some(e) = refused {
        tracing::warn!(path = %path.display(), "listed without a tag field that can't be read: {e}");
    }
    let props = file.properties();
    let mut out = TrackTags {
        duration_ms: props.duration().as_millis() as u64,
        sample_rate: props.sample_rate(),
        bit_depth: props.bit_depth(),
        channels: props.channels(),
        bitrate: props.audio_bitrate().or(props.overall_bitrate()),
        format: format_name(file.file_type()),
        ..Default::default()
    };
    if let Some(tag) = file.primary_tag().or_else(|| file.first_tag()) {
        out.title = text(tag.title());
        out.artist = text(tag.artist());
        out.album = text(tag.album());
        out.album_artist = tag
            .get_string(ItemKey::AlbumArtist)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty());
        out.genre = text(tag.genre());
        out.track_no = tag.track();
        out.track_total = tag.track_total();
        out.disc_no = tag.disk();
        out.disc_total = tag.disk_total();
        out.year = year(tag);
        out.tag_keys = crate::rules::present(tag)
            .into_iter()
            .map(str::to_string)
            .collect();
        out.values = values_of(tag);
        let extra = read_unmapped_kinds(path, &file, Some(tag), custom, &mut out.values)?;
        out.tag_keys.extend(extra);
    }
    Ok(out)
}

/// The embedded front cover (or first picture) of a file, if any.
pub fn embedded_cover(path: &Path) -> Result<Option<Vec<u8>>> {
    let file = probe(path, true)?;
    let Some(tag) = file.primary_tag().or_else(|| file.first_tag()) else {
        return Ok(None);
    };
    let pics = tag.pictures();
    let pic = pics
        .iter()
        .find(|p| p.pic_type() == PictureType::CoverFront)
        .or_else(|| pics.first());
    Ok(pic.map(|p| p.data().to_vec()))
}

fn parse_number(field: &str, value: &str) -> Result<Option<u32>> {
    let v = value.trim();
    if v.is_empty() {
        return Ok(None);
    }
    // Accept "3" as well as "3/12".
    let head = v.split('/').next().unwrap_or(v).trim();
    head.parse()
        .map(Some)
        .map_err(|_| Error::Tags(format!("{field}: '{value}' is not a number")))
}

/// Check an edit's numeric and date fields without touching any file.
pub fn validate(edit: &TagEdit) -> Result<()> {
    for (id, value) in edit_values(edit) {
        validate_kind(id, &value)?;
    }
    Ok(())
}

/// `edit`'s fields as tag kinds (catalog ids) with their values: written
/// the way any kind is ([`apply_kinds`]).
fn edit_values(edit: &TagEdit) -> Vec<(&'static str, String)> {
    [
        ("title", &edit.title),
        ("artist", &edit.artist),
        ("album", &edit.album),
        ("album_artist", &edit.album_artist),
        ("track_number", &edit.track_no),
        ("disc_number", &edit.disc_no),
        ("date", &edit.year),
        ("genre", &edit.genre),
    ]
    .into_iter()
    .filter_map(|(id, value)| value.clone().map(|v| (id, v)))
    .collect()
}

/// `edit`'s fields and `kinds` as one edit: a kind given both ways takes
/// its value from `kinds` (applied after the fields), so only what's
/// written has to fit the format.
fn merged<'a>(edit: &TagEdit, kinds: &[(&'a str, String)]) -> Result<Vec<(&'a str, String)>> {
    let mut all: Vec<(&'a str, String)> = edit_values(edit).into_iter().collect();
    for (id, value) in kinds {
        let id = rules::kind(id).map_or(*id, |k| k.id);
        // A field given another way still had to be one.
        for (_, displaced) in all.iter().filter(|(x, _)| *x == id) {
            validate_kind(id, displaced)?;
        }
        all.retain(|(x, _)| *x != id);
        all.push((id, value.clone()));
    }
    Ok(all)
}

/// The Vorbis comments of a FLAC or Ogg file that lofty's generic [`Tag`]
/// leaves out, read aside before an edit. Lofty's owned conversions put back
/// what a generic tag couldn't hold for other tag types, but its Vorbis
/// conversion rewrites values its generic items don't round-trip (see
/// [`save_vorbis`]), so Vorbis comments are written here.
struct VorbisRest {
    /// The comments lofty has no key for, as read (nothing renamed or
    /// rejected), with the file's vendor string.
    rest: VorbisComments,
    /// Whether the file has a comment block (a FLAC needn't).
    had_block: bool,
    /// The file's RATING comments, provider-qualified ones (`RATING:MusicBee`)
    /// included, as written and in their order (blanked in `rest`): coversync
    /// only ever clears a rating, and lofty can't write a provider's back the
    /// way it read it.
    ratings: Vec<(String, String)>,
}

/// A FLAC or Ogg file's Vorbis comments as written, without pictures, and
/// whether the file has a comment block (a FLAC needn't); None for a file
/// whose primary tag isn't Vorbis comments.
fn vorbis_comments(path: &Path, file_type: FileType) -> Result<Option<(VorbisComments, bool)>> {
    use lofty::file::AudioFile;
    if !matches!(
        file_type,
        FileType::Flac | FileType::Vorbis | FileType::Opus | FileType::Speex
    ) {
        return Ok(None);
    }
    // Without implicit conversions: splitting TRACKNUMBER=1/10 removes a
    // TOTALTRACKS alias in a way that reorders the other comments.
    let options = ParseOptions::new()
        .read_properties(false)
        .read_cover_art(false)
        .implicit_conversions(false);
    let mut f = std::io::BufReader::new(fs::File::open(path)?);
    let tag = match file_type {
        FileType::Flac => {
            let comments = lofty::flac::FlacFile::read_from(&mut f, options)
                .map_err(tag_err)?
                .remove_vorbis_comments();
            let had = comments.is_some();
            return Ok(Some((comments.unwrap_or_default(), had)));
        }
        FileType::Vorbis => lofty::ogg::VorbisFile::read_from(&mut f, options)
            .map_err(tag_err)?
            .remove_vorbis_comments(),
        FileType::Opus => lofty::ogg::OpusFile::read_from(&mut f, options)
            .map_err(tag_err)?
            .remove_vorbis_comments(),
        FileType::Speex => lofty::ogg::SpeexFile::read_from(&mut f, options)
            .map_err(tag_err)?
            .remove_vorbis_comments(),
        _ => return Ok(None),
    };
    Ok(Some((tag, true)))
}

/// The file's [`VorbisRest`]; None for a file whose primary tag isn't
/// Vorbis comments.
fn vorbis_rest(path: &Path, file_type: FileType) -> Result<Option<VorbisRest>> {
    // Pictures go through `Tag`: not read here, so not kept twice.
    let Some((tag, had_block)) = vorbis_comments(path, file_type)? else {
        return Ok(None);
    };
    let is_rating = |k: &str| {
        let k = k.to_ascii_uppercase();
        k == "RATING" || k.starts_with("RATING:")
    };
    let ratings: Vec<(String, String)> = tag
        .items()
        .filter(|(k, _)| is_rating(k))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    let mut rest = VorbisComments::from(tag.split_tag().0);
    // Those lofty couldn't read too, so all go back in their order. The
    // ones left here are blanked rather than removed: lofty's `insert`
    // ignores the case of names, which its `remove` doesn't, and an empty
    // value isn't written.
    let keys: std::collections::HashSet<String> = rest
        .items()
        .filter(|(k, _)| is_rating(k))
        .map(|(k, _)| k.to_ascii_uppercase())
        .collect();
    for key in keys {
        rest.insert(key, String::new());
    }
    Ok(Some(VorbisRest {
        rest,
        had_block,
        ratings,
    }))
}

/// Write `tag`, a FLAC or Ogg file's primary tag after an edit, as lofty's
/// own writer does (each item under its usual key, its text as it is) over
/// `rest`. The vendor string stays as it was; ratings are the file's own,
/// unless the edit cleared them. `edited` is the tag kinds (catalog ids) the
/// edit set or cleared; `unmapped_writes`, the collection and custom tags it
/// set (or cleared, if empty), by file key.
fn save_vorbis(
    path: &Path,
    mut tag: Tag,
    rest: VorbisRest,
    edited: &[&str],
    unmapped_writes: &[(String, String)],
) -> Result<()> {
    use lofty::ogg::OggPictureStorage;
    use lofty::picture::PictureInformation;
    // A rating can't be typed in, only cleared (`validate_kind`).
    let ratings = if edited.contains(&"rating") {
        Vec::new()
    } else {
        rest.ratings
    };
    let had_block = rest.had_block;
    let mut out = rest.rest;
    for (key, value) in unmapped_writes {
        // An empty one isn't written.
        out.insert(key.clone(), value.clone());
    }
    // A number or total the file held twice over (TRACKTOTAL and its alias
    // TOTALTRACKS, or DISCTOTAL and DISCNUMBER=1/1) comes back from lofty
    // as two items of one key: each value is written once, the first way
    // it's written.
    let mut numbers: Vec<(ItemKey, &str)> = Vec::new();
    for item in tag.items() {
        if item.key() == ItemKey::Popularimeter {
            continue;
        }
        let (ItemValue::Text(value) | ItemValue::Locator(value)) = item.value() else {
            continue;
        };
        if matches!(
            item.key(),
            ItemKey::TrackNumber | ItemKey::TrackTotal | ItemKey::DiscNumber | ItemKey::DiscTotal
        ) {
            // As numbers, so "09" and " 9" are one.
            let same = |a: &str, b: &str| {
                a == b
                    || matches!((a.trim().parse::<u32>(), b.trim().parse::<u32>()), (Ok(x), Ok(y)) if x == y)
            };
            if numbers
                .iter()
                .any(|(k, v)| *k == item.key() && same(v, value))
            {
                continue;
            }
            numbers.push((item.key(), value));
        }
        if let Some(key) = item.key().map_key(TagType::VorbisComments) {
            out.push(key.to_string(), value.clone());
        }
    }
    // TRACKNUM is an older name readers fall back to for the track number:
    // blanked (so not written) when the track number is written or edited,
    // as lofty's own setter does, so a cleared number doesn't come back.
    // A canonical number that isn't one (empty, or a vinyl side like A1)
    // doesn't stand in for it.
    if out.get("TRACKNUM").is_some()
        && (lofty::tag::Accessor::track(&tag).is_some() || edited.contains(&"track_number"))
    {
        out.insert("TRACKNUM".into(), String::new());
    }
    // Ratings: the file's own as written; one from another tag (a FLAC that
    // had only ID3v2) through lofty's conversion, under its provider's key.
    if ratings.is_empty() {
        {
            // One at a time, each as lofty converts it. Lofty reads a rating
            // as "owner|stars|count" text, so it can't convert one whose
            // owner has a "|": that one goes through it under a stand-in
            // owner (an unknown provider either way, so the same scale), and
            // gets its own back in the field name. One whose owner can't
            // name a Vorbis field (it has "=") stays as lofty read it, under
            // RATING.
            for item in tag.items().filter(|i| i.key() == ItemKey::Popularimeter) {
                let ItemValue::Text(text) = item.value() else {
                    continue;
                };
                let convert = |text: String| {
                    let mut one = Tag::new(TagType::VorbisComments);
                    one.push(lofty::tag::TagItem::new(
                        ItemKey::Popularimeter,
                        ItemValue::Text(text),
                    ));
                    VorbisComments::from(one)
                };
                let converted = convert(text.clone());
                if converted.items().len() > 0 {
                    for (key, value) in converted.items() {
                        out.push(key.to_string(), value.to_string());
                    }
                    continue;
                }
                let mut parts = text.rsplitn(3, '|');
                let fields = (parts.next(), parts.next(), parts.next());
                let named = |owner: &str| {
                    !owner.is_empty()
                        && owner
                            .bytes()
                            .all(|b| (0x20..=0x7D).contains(&b) && b != b'=')
                };
                if let (Some(count), Some(stars), Some(owner)) = fields
                    && owner.contains('|')
                    && named(owner)
                    && let Some((_, value)) =
                        convert(format!("coversync|{stars}|{count}")).items().next()
                {
                    out.push(format!("RATING:{owner}"), value.to_string());
                } else {
                    out.push("RATING".into(), text.clone());
                }
            }
        }
    } else {
        for (key, value) in ratings {
            out.push(key, value);
        }
    }
    // From the end, so each move is cheap; then in their order.
    let mut pictures = Vec::with_capacity(tag.pictures().len());
    while !tag.pictures().is_empty() {
        pictures.push(tag.remove_picture(tag.pictures().len() - 1));
    }
    for picture in pictures.into_iter().rev() {
        let info = PictureInformation::from_picture(&picture).unwrap_or_default();
        // Lofty keeps one icon of each kind, as the format says; a file
        // with two isn't saved rather than lose one.
        if out
            .insert_picture(picture, Some(info))
            .map_err(tag_err)?
            .is_some()
        {
            return Err(Error::Tags(
                "file contains duplicate icon pictures (FLAC and Ogg allow only one of each type), so it wasn't modified".into(),
            ));
        }
    }
    // Lofty writes no comment block, so no vendor string, for a tag with
    // no comments (an edit that cleared them all): a blank one, which isn't
    // written itself, keeps the file's. A FLAC that had none gets none, so
    // its ID3v2 tag still shows.
    if had_block && out.items().len() == 0 {
        out.push("COMMENT".into(), String::new());
    }
    out.save_to_path(path, WriteOptions::default())
        .map_err(tag_err)
}

/// Why lofty wouldn't write the ID3v2 `frame` back as it read it, if it
/// wouldn't: an ID3v2.2 frame with no ID3v2.4 name (dropped); a
/// compressed, encrypted or length-prefixed one (it consumes the prefix on
/// reading but keeps the flag); a chapter or seek index (ASPI) located by
/// byte offsets, which a resized tag moves away from its audio; a second
/// root table of contents in one frame list (lofty writes the first);
/// or, inside a chapter or table of contents, any of those or a frame
/// flagged as unsynchronised (decoded on reading, written as it is).
/// `seen_root`: whether the frame list had a root table of contents yet.
fn unwritable(
    frame: &lofty::id3::v2::Frame<'_>,
    nested: bool,
    seen_root: &mut bool,
) -> Option<String> {
    use lofty::id3::v2::Frame;
    let id = frame.id_str();
    if frame.id().is_outdated() {
        return Some(format!("an outdated {id} frame with no ID3v2.4 equivalent"));
    }
    let flags = frame.flags();
    if flags.compression || flags.encryption.is_some() || flags.data_length_indicator.is_some() {
        return Some(format!(
            "a compressed, encrypted, or length-prefixed {id} frame"
        ));
    }
    if nested && flags.unsynchronisation {
        return Some(format!(
            "an unsynchronized {id} frame inside a chapter or table of contents"
        ));
    }
    if id == "ASPI" {
        return Some(
            "a byte-offset seek index (ASPI) that resizing the tag would invalidate".into(),
        );
    }
    let children = match frame {
        Frame::Chapter(c) => {
            if c.offsets.start != u32::MAX || c.offsets.end != u32::MAX {
                return Some(format!(
                    "a byte-offset chapter ({}) that resizing the tag would invalidate",
                    c.id
                ));
            }
            &c.children
        }
        Frame::TableOfContents(t) => {
            if t.flags.top_level && std::mem::replace(seen_root, true) {
                return Some(format!(
                    "multiple root table-of-contents frames ({}), of which only one can be written",
                    t.id
                ));
            }
            &t.children
        }
        _ => return None,
    };
    let mut seen = false;
    children.iter().find_map(|f| unwritable(f, true, &mut seen))
}

/// A tag in its own format, ready to write.
enum Native {
    Id3v2(lofty::id3::v2::Id3v2Tag),
    Ilst(lofty::mp4::Ilst),
    Other(Tag),
}

/// `tag`, a primary tag other than Vorbis comments after an edit, in its
/// format as it will be written, through lofty's owned conversion
/// (refused, as the save is, where it can't be): unlike its writer for a borrowed
/// generic tag, it puts back what the generic tag couldn't hold (unknown
/// ID3v2 frames, freeform MP4 atoms, URL frames) and joins repeated values
/// as the format wants. `unmapped_writes`: the collection and custom tags
/// set (or cleared, if empty), by file key, which it has no key for.
/// `aside`: the frames set aside by [`open_to_edit`], which go back.
fn native(tag: Tag, unmapped_writes: &[(String, String)], aside: &[Unread]) -> Result<Native> {
    let mut native = native_of(tag, aside)?;
    if unmapped_writes.is_empty() {
        return Ok(native);
    }
    match &mut native {
        Native::Id3v2(t) => {
            for (key, value) in unmapped_writes {
                t.retain(|frame| {
                    !matches!(
                        frame,
                        lofty::id3::v2::Frame::UserText(ut)
                            if ut.description.eq_ignore_ascii_case(key)
                    )
                });
                if !value.is_empty() {
                    t.insert_user_text(key.clone(), value.clone());
                }
            }
        }
        Native::Ilst(t) => {
            for (key, value) in unmapped_writes {
                // Not `remove`, which doesn't ignore case.
                t.retain(|atom| {
                    !matches!(
                        atom.ident(),
                        lofty::mp4::AtomIdent::Freeform { mean, name }
                            if mean == "com.apple.iTunes" && name.eq_ignore_ascii_case(key)
                    )
                });
                if !value.is_empty() {
                    let ident = lofty::mp4::AtomIdent::Freeform {
                        mean: "com.apple.iTunes".into(),
                        name: key.clone().into(),
                    };
                    t.insert(lofty::mp4::Atom::new(
                        ident,
                        lofty::mp4::AtomData::UTF8(value.clone()),
                    ));
                }
            }
        }
        // Refused by `apply_kinds`.
        Native::Other(_) => {}
    }
    Ok(native)
}

/// [`native`], leaving the collection as it is.
fn native_of(tag: Tag, aside: &[Unread]) -> Result<Native> {
    Ok(match tag.tag_type() {
        TagType::Id3v2 => {
            let mut id3 = lofty::id3::v2::Id3v2Tag::from(tag);
            id3.retain_mut(|frame| {
                let own = aside.iter().find(|a| a.alias == frame.id_str());
                if let Some(own) = own {
                    *frame = own.restored(frame);
                }
                own.is_none_or(|own| !own.replaced)
            });
            // A frame lofty wouldn't write back as it read it: not saved
            // rather than lost or corrupted.
            let mut seen_root = false;
            if let Some(why) = (&id3)
                .into_iter()
                .find_map(|f| unwritable(f, false, &mut seen_root))
            {
                return Err(Error::Tags(format!(
                    "file's ID3v2 tag contains {why}, which can't be preserved on write, so it wasn't modified"
                )));
            }
            // Frames lofty kept aside come flagged as unsynchronised but
            // already decoded: written as they are, unflagged, so they aren't
            // decoded twice.
            id3.retain_mut(|frame| {
                let mut flags = frame.flags();
                flags.unsynchronisation = false;
                frame.set_flags(flags);
                true
            });
            // Header flags as lofty writes them by default, as before: it
            // can't write CRC or restrictions back readably, and
            // unsynchronisation would decode its frames twice.
            id3.set_flags(lofty::id3::v2::Id3v2TagFlags::default());
            Native::Id3v2(id3)
        }
        TagType::Mp4Ilst => Native::Ilst(lofty::mp4::Ilst::from(tag)),
        // RIFF INFO, AIFF text chunks: as lofty writes them. (APE tags are
        // refused before, by `apply_kinds`.)
        _ => Native::Other(tag),
    })
}

/// The collection and custom tags `values` (tag kinds and their values) set,
/// or clear if empty, as `(file_key, trimmed_value)` pairs.
fn unmapped_writes_in(
    values: &[(&str, String)],
    custom: &[rules::CustomTag],
) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (id, value) in values {
        let key = if *id == rules::COLLECTION {
            Some(COLLECTION_KEY.to_string())
        } else {
            rules::custom_tag(id, custom).map(rules::CustomTag::file_key)
        };
        if let Some(key) = key {
            out.push((key, value.trim().to_string()));
        }
    }
    out
}

/// Write `tag`, a primary tag other than Vorbis comments after an edit, as
/// [`native`] makes it.
fn save_owned(
    path: &Path,
    tag: Tag,
    unmapped_writes: &[(String, String)],
    aside: &[Unread],
) -> Result<()> {
    let options = WriteOptions::default();
    match native(tag, unmapped_writes, aside)? {
        Native::Id3v2(t) => t.save_to_path(path, options),
        Native::Ilst(t) => t.save_to_path(path, options),
        Native::Other(t) => t.save_to_path(path, options),
    }
    .map_err(tag_err)
}

/// A tag block's items, as (key, value) text in the file's own naming.
type Block = (TagType, Vec<(String, String)>);

/// What each of the file's tag blocks holds that lofty's generic [`Tag`]
/// has no key for, as (key, value) text in the file's own naming; binary
/// ones by their size. For showing: an edit keeps them (see [`save`]).
/// `comments`: a FLAC or Ogg file's Vorbis comments, as written; `blocks`:
/// the tag blocks the file has (a FLAC is read again only for an ID3v2 one).
fn unmapped_items(
    path: &Path,
    file_type: FileType,
    comments: Option<VorbisComments>,
    blocks: &[TagType],
) -> Result<Vec<Block>> {
    use lofty::file::AudioFile;
    use lofty::id3::v2::{Frame, Id3v2Tag};
    use lofty::mp4::{AtomData, AtomIdent};
    // As the writer reads them (ID3v2.3's TYER and TDAT as the date, an MP4
    // gnre atom as the genre), so what it converts isn't listed again; FLAC
    // and Ogg comments are read as written.
    let options = ParseOptions::new()
        .read_properties(false)
        .read_cover_art(false);
    // Opened only for a native read.
    macro_rules! read {
        ($file:ty) => {
            <$file>::read_from(&mut std::io::BufReader::new(fs::File::open(path)?), options)
                .map_err(tag_err)?
        };
    }
    let bytes = |n: usize| format!("({n} bytes of data)");
    let id3v2 = |tag: &Id3v2Tag| -> Block {
        let rest = tag.clone().split_tag().0;
        let items = (&*rest)
            .into_iter()
            .map(|frame| {
                let id = frame.id_str().to_string();
                match frame {
                    Frame::Text(f) => (id, f.value.to_string()),
                    Frame::UserText(f) => {
                        (format!("{id}:{}", f.description), f.content.to_string())
                    }
                    Frame::Comment(f) => (format!("{id}:{}", f.description), f.content.to_string()),
                    Frame::UnsynchronizedText(f) => {
                        (format!("{id}:{}", f.description), f.content.to_string())
                    }
                    Frame::Url(f) => (id, f.url().to_string()),
                    Frame::UserUrl(f) => (format!("{id}:{}", f.description), f.content.to_string()),
                    Frame::UniqueFileIdentifier(f) => {
                        (format!("{id}:{}", f.owner), printable(&f.identifier))
                    }
                    Frame::Private(f) => (format!("{id}:{}", f.owner), bytes(f.private_data.len())),
                    // Involved people (TIPL, TMCL) lofty has no role for.
                    Frame::KeyValue(f) => (
                        id,
                        f.key_value_pairs
                            .iter()
                            .map(|(role, who)| format!("{role}: {who}"))
                            .collect::<Vec<_>>()
                            .join("; "),
                    ),
                    Frame::Binary(f) => (id, bytes(f.data.len())),
                    _ => (id, "(data)".to_string()),
                }
            })
            .collect();
        (TagType::Id3v2, items)
    };
    let ape = |tag: &lofty::ape::ApeTag| -> Block {
        let rest = tag.clone().split_tag().0;
        let items = (&*rest)
            .into_iter()
            .map(|item| (item.key().to_string(), value_text(item.value())))
            .collect();
        (TagType::Ape, items)
    };
    let vorbis = |tag: VorbisComments| -> Block {
        // As read: ratings lofty can't read included.
        let items = VorbisComments::from(tag.split_tag().0)
            .items()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        (TagType::VorbisComments, items)
    };
    let mut out = Vec::new();
    match file_type {
        FileType::Flac => {
            out.extend(comments.map(vorbis));
            // Only a FLAC with an ID3v2 tag is read again for it.
            if blocks.contains(&TagType::Id3v2) {
                out.extend(read!(lofty::flac::FlacFile).id3v2().map(id3v2));
            }
        }
        FileType::Vorbis | FileType::Opus | FileType::Speex => out.extend(comments.map(vorbis)),
        FileType::Mpeg => {
            let mpeg = open_mp3(path, options)?;
            out.extend(mpeg.id3v2().map(id3v2));
            out.extend(mpeg.ape().map(ape));
        }
        FileType::Aac => out.extend(read!(lofty::aac::AacFile).id3v2().map(id3v2)),
        FileType::Aiff => out.extend(read!(lofty::iff::aiff::AiffFile).id3v2().map(id3v2)),
        FileType::Wav => {
            let wav = read!(lofty::iff::wav::WavFile);
            out.extend(wav.id3v2().map(id3v2));
            if let Some(info) = wav.riff_info() {
                let items = info
                    .into_iter()
                    .filter(|(k, _)| ItemKey::from_key(TagType::RiffInfo, k).is_none())
                    .cloned()
                    .collect();
                out.push((TagType::RiffInfo, items));
            }
        }
        FileType::Ape => {
            let file = read!(lofty::ape::ApeFile);
            out.extend(file.ape().map(ape));
            out.extend(file.id3v2().map(id3v2));
        }
        FileType::WavPack => out.extend(read!(lofty::wavpack::WavPackFile).ape().map(ape)),
        FileType::Mpc => {
            let file = read!(lofty::musepack::MpcFile);
            out.extend(file.ape().map(ape));
            out.extend(file.id3v2().map(id3v2));
        }
        FileType::Mp4 => {
            if let Some(ilst) = read!(lofty::mp4::Mp4File).ilst() {
                let rest = ilst.clone().split_tag().0;
                let items = (&*rest)
                    .into_iter()
                    .map(|atom| {
                        let key = match atom.ident() {
                            // Byte codes: ©nam's first byte is 0xA9, not UTF-8.
                            AtomIdent::Fourcc(code) => code.iter().map(|b| *b as char).collect(),
                            AtomIdent::Freeform { mean, name } => format!("----:{mean}:{name}"),
                        };
                        let values: Vec<String> = atom
                            .data()
                            .map(|d| match d {
                                AtomData::UTF8(t) | AtomData::UTF16(t) => t.clone(),
                                AtomData::SignedInteger(n) => n.to_string(),
                                AtomData::UnsignedInteger(n) => n.to_string(),
                                AtomData::Bool(b) => b.to_string(),
                                AtomData::Picture(p) => bytes(p.data().len()),
                                AtomData::Unknown { data, .. } => bytes(data.len()),
                            })
                            .collect();
                        (key, values.join("; "))
                    })
                    .collect();
                out.push((TagType::Mp4Ilst, items));
            }
        }
        _ => {}
    }
    Ok(out)
}

/// Bytes as text if they are printable UTF-8, else as hex.
fn printable(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) if !text.chars().any(char::is_control) => text.to_string(),
        _ => bytes.iter().map(|b| format!("{b:02x}")).collect(),
    }
}

/// An item's value as text; binary ones by their size.
fn value_text(value: &ItemValue) -> String {
    match value {
        ItemValue::Text(t) | ItemValue::Locator(t) => t.clone(),
        ItemValue::Binary(b) => format!("({} bytes of data)", b.len()),
    }
}

/// A tag block's name, before its items in the read-only list.
fn block_name(t: TagType) -> &'static str {
    match t {
        TagType::Id3v2 => "ID3v2",
        TagType::Id3v1 => "ID3v1",
        TagType::Ape => "APE",
        TagType::VorbisComments => "Vorbis comments",
        TagType::Mp4Ilst => "MP4",
        TagType::RiffInfo => "RIFF INFO",
        TagType::AiffText => "AIFF text",
        TagType::Lyrics3 | TagType::Lyrics3v2 => "Lyrics3",
        _ => "Other tag",
    }
}

/// A file's tags as the tag editor shows them.
#[derive(Debug, Clone, Default, Serialize)]
pub struct FileTags {
    /// Every catalog or custom kind the file has, by id; one held several times has
    /// its values joined by the Library's separator, as an import writes them.
    pub values: BTreeMap<String, String>,
    /// Everything else, as (key, value) in the file's own naming, which an
    /// edit keeps but can't change: tags no kind names, ones held as data or
    /// with a description (`COMM:iTunNORM`), and the file's other tag blocks
    /// (ID3v2 in a FLAC, RIFF INFO beside ID3v2), each key after its
    /// block's name (`RIFF INFO · IXYZ`).
    pub other: Vec<(String, String)>,
}

/// The file's tags for the tag editor (see [`FileTags`]). Pictures and the
/// audio stream aren't read.
pub fn file_tags(path: &Path, separator: &str) -> Result<FileTags> {
    file_tags_with_custom(path, separator, &[])
}

/// [`file_tags`], also mapping configured custom tags into `values`.
pub fn file_tags_with_custom(
    path: &Path,
    separator: &str,
    custom: &[rules::CustomTag],
) -> Result<FileTags> {
    let file = probe_tags(path, false)?;
    let mut out = FileTags::default();
    let Some(tag) = file.primary_tag().or_else(|| file.first_tag()) else {
        return Ok(out);
    };
    let shown = tag.tag_type();
    let editable = |i: &TagItem| !described(i) && !matches!(i.value(), ItemValue::Binary(_));
    for kind in rules::CATALOG {
        let mut values: Vec<&str> = Vec::new();
        for key in kind.keys {
            let earlier = values.len();
            for item in tag.get_items(*key).filter(|i| editable(i)) {
                let (ItemValue::Text(v) | ItemValue::Locator(v)) = item.value() else {
                    continue;
                };
                let v = v.trim();
                // Under another of the kind's names too: once.
                if !v.is_empty() && !values[..earlier].contains(&v) {
                    values.push(v);
                }
            }
        }
        if !values.is_empty() {
            out.values
                .insert(kind.id.to_string(), values.join(separator));
        }
    }
    // FLAC and Ogg comments as written, read once.
    let comments = vorbis_comments(path, file.file_type())?.map(|(raw, _)| raw);
    let covered: Vec<ItemKey> = rules::CATALOG
        .iter()
        .flat_map(|k| k.keys.iter().copied())
        .collect();
    let native = |t: TagType, i: &TagItem| {
        let key = i
            .key()
            .map_key(t)
            .map_or_else(|| format!("{:?}", i.key()), str::to_string);
        if described(i) {
            format!("{key}:{}", i.description())
        } else {
            key
        }
    };
    // What lofty knows by a key no kind covers, or holds as data or with a
    // description…
    for item in tag
        .items()
        .filter(|i| !covered.contains(&i.key()) || !editable(i))
    {
        out.other
            .push((native(shown, item), value_text(item.value())));
    }
    // …and what it has no key for.
    let present: Vec<TagType> = file.tags().iter().map(|t| t.tag_type()).collect();
    let mut blocks = unmapped_items(path, file.file_type(), comments, &present)?;
    if let Some(at) = blocks.iter().position(|(t, _)| *t == shown) {
        // Collection and configured custom tags are kinds, not "other" tags.
        let kinds = unmapped_kinds(custom);
        let mut by_kind: HashMap<String, Vec<String>> = HashMap::new();
        let mut rest = Vec::new();
        for (key, value) in blocks.remove(at).1 {
            if let Some((id, _)) = kinds
                .iter()
                .find(|(_, file_key)| matches_unmapped_key(shown, &key, file_key))
            {
                let v = value.trim();
                if !v.is_empty() {
                    by_kind
                        .entry((*id).to_string())
                        .or_default()
                        .push(v.to_string());
                }
            } else {
                rest.push((key, value));
            }
        }
        for (id, vals) in by_kind {
            out.values.insert(id, vals.join(separator));
        }
        out.other.extend(rest);
    }
    // The file's other tag blocks, whole.
    for block in file.tags().iter().filter(|t| t.tag_type() != shown) {
        let t = block.tag_type();
        let name = block_name(t);
        for item in block.items() {
            out.other.push((
                format!("{name} · {}", native(t, item)),
                value_text(item.value()),
            ));
        }
        if let Some(at) = blocks.iter().position(|(b, _)| *b == t) {
            for (key, value) in blocks.remove(at).1 {
                out.other.push((format!("{name} · {key}"), value));
            }
        }
    }
    Ok(out)
}

/// Save an edit of `file`, read from `path` (`rest`, for Vorbis comments,
/// read before the edit): its primary tag, keeping what lofty's generic tag
/// couldn't hold, and of its other tags only those in `changed` (pictures
/// replaced) that the format can write. Untouched tags stay as they are on
/// disk. `values`: the tag kinds the edit set or cleared, with their values.
/// `aside`: the frames set aside by [`open_to_edit`].
fn save(
    path: &Path,
    mut file: TaggedFile,
    rest: Option<VorbisRest>,
    changed: &[TagType],
    values: &[(&str, String)],
    custom: &[rules::CustomTag],
    aside: &[Unread],
) -> Result<()> {
    let primary = file.primary_tag_type();
    for t in changed.iter().filter(|t| **t != primary) {
        if file.tag_support(*t).is_writable()
            && let Some(tag) = file.tag(*t)
        {
            tag.save_to_path(path, WriteOptions::default())
                .map_err(tag_err)?;
        }
    }
    let Some(tag) = file.remove(primary) else {
        return Ok(());
    };
    let unmapped_writes = unmapped_writes_in(values, custom);
    match rest {
        Some(rest) => {
            let edited: Vec<&str> = values.iter().map(|(id, _)| *id).collect();
            save_vorbis(path, tag, rest, &edited, &unmapped_writes)
        }
        None => save_owned(path, tag, &unmapped_writes, aside),
    }?;
    if !aside.is_empty() && !unread::all_kept(&unread::read_tag(&mut fs::File::open(path)?)?, aside)
    {
        return Err(Error::Tags(
            "file contains unreadable tags that weren't preserved on write, so it wasn't modified"
                .into(),
        ));
    }
    Ok(())
}

/// The tag kinds an edit of which replaces the ID3v2 frame `id`: one a tag
/// has once, such as the date, set or cleared as a whole. Comments and the
/// like stay beside a new one.
fn kinds_replacing(id: &str) -> impl Iterator<Item = &'static rules::TagKind> {
    let once = id.starts_with('T') && !matches!(id, "TXXX" | "TIPL" | "TMCL");
    rules::CATALOG.iter().filter(move |kind| {
        let mut frames = kind
            .keys
            .iter()
            .filter_map(|key| key.map_key(TagType::Id3v2));
        once && frames.any(|frame| frame == id)
    })
}

/// Mark those of `aside` that an edit of the tag kinds `values` replaces. A
/// number and its total share a frame, so an edit of only one is refused.
fn mark_replaced(aside: &mut [Unread], values: &[(&str, String)]) -> Result<()> {
    for frame in aside {
        let (edited, others): (Vec<_>, Vec<_>) = kinds_replacing(&frame.id)
            .partition(|kind| values.iter().any(|(id, _)| *id == kind.id));
        frame.replaced = !edited.is_empty();
        if let ("TRCK" | "TPOS", [edited, ..], [other, ..]) = (&*frame.id, &*edited, &*others) {
            return Err(Error::Tags(format!(
                "file contains an unreadable {} frame, which holds {} and {}: set both to replace it",
                frame.id, edited.label, other.label
            )));
        }
    }
    Ok(())
}

/// The tag kinds that the file at `path`, if it is an MP3, has a value for
/// that can't be read. An edit of one replaces the value, so only the user
/// can decide on it.
#[cfg(feature = "server")]
pub(crate) fn unreadable_kinds(path: &Path) -> Result<Vec<&'static str>> {
    if FileType::from_path(path) != Some(FileType::Mpeg) {
        return Ok(Vec::new());
    }
    let mut tag = unread::read_tag(&mut fs::File::open(path)?)?;
    let aside = unread::frames(&tag)
        .and_then(|frames| unread::set_aside(&mut tag, &frames, tags_only(false)))
        .unwrap_or_default();
    let kinds = aside.iter().flat_map(|frame| kinds_replacing(&frame.id));
    Ok(kinds.map(|kind| kind.id).collect())
}

/// Apply `edit` to the file's primary tag. The change is written to a copy
/// beside the file and renamed over it, so a failed write leaves the original.
pub fn write(path: &Path, edit: &TagEdit) -> Result<()> {
    write_with_kinds(path, edit, &[])
}

/// As [`write`], then set tag kinds (catalog ids) as an import does; an
/// empty value removes the kind.
pub fn write_with_kinds(path: &Path, edit: &TagEdit, kinds: &[(&str, String)]) -> Result<()> {
    write_with_kinds_and_custom(path, edit, kinds, &[])
}

/// [`write_with_kinds`], also accepting configured custom tags.
pub fn write_with_kinds_and_custom(
    path: &Path,
    edit: &TagEdit,
    kinds: &[(&str, String)],
    custom: &[rules::CustomTag],
) -> Result<()> {
    prepare_owned_with_custom(path, edit, kinds, custom, |_, _| Ok(()))?.commit()
}

/// An edited copy of a file, written beside it and not yet in its place:
/// read it (its tags as saved) before [`Prepared::commit`] puts it there.
/// Dropped uncommitted, the copy goes and the file stays as it was.
#[derive(Debug)]
pub struct Prepared {
    /// The file the edit is for.
    pub path: PathBuf,
    /// The edited copy.
    pub copy: PathBuf,
    done: bool,
}

impl Prepared {
    /// Begin one of `path`: an empty copy beside it, to fill, once `owner`
    /// has been told of it (see [`prepare_owned`]). From here a failure (a
    /// full disk, say) takes the copy away.
    pub(crate) fn begin(
        path: &Path,
        owner: impl FnOnce(&Path, &fs::File) -> Result<()>,
    ) -> Result<(Self, fs::File)> {
        let (copy, file) = new_beside(path)?;
        let prepared = Self {
            path: path.to_path_buf(),
            copy,
            done: false,
        };
        owner(&prepared.copy, &file)?;
        Ok((prepared, file))
    }

    /// Put the edited copy in the file's place (one rename).
    pub fn commit(mut self) -> Result<()> {
        fs::rename(&self.copy, &self.path)?;
        self.done = true;
        Ok(())
    }
}

impl Drop for Prepared {
    fn drop(&mut self) {
        if !self.done {
            let _ = fs::remove_file(&self.copy);
        }
    }
}

/// A new file beside `path`, under a name no file had (made so: never
/// replacing one, or following a link there), short, and keeping `path`'s
/// extension last, as lofty picks the format from it. Only its owner can
/// read it until it has the file's permissions.
pub(crate) fn new_beside(path: &Path) -> Result<(PathBuf, fs::File)> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let extension = path
        .extension()
        .map(|e| format!(".{}", e.to_string_lossy()))
        .unwrap_or_default();
    loop {
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let id = format!("{:x}-{n:x}", std::process::id());
        let copy = path.with_file_name(format!(".coversync-tmp-{id}{extension}"));
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&copy) {
            Ok(file) => return Ok((copy, file)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e.into()),
        }
    }
}

/// [`write_with_kinds`]'s edit, written to a copy beside the file (see
/// [`Prepared`]), telling `owner` the copy's name and file as soon
/// as it exists, before any of the file is copied: coversyncd records it,
/// so a copy left by a coversyncd that stopped meanwhile can be found and
/// removed (and nothing else by its name). A copy `owner` refuses goes.
pub fn prepare_owned(
    path: &Path,
    edit: &TagEdit,
    kinds: &[(&str, String)],
    owner: impl FnOnce(&Path, &fs::File) -> Result<()>,
) -> Result<Prepared> {
    prepare_owned_with_custom(path, edit, kinds, &[], owner)
}

pub fn prepare_owned_with_custom(
    path: &Path,
    edit: &TagEdit,
    kinds: &[(&str, String)],
    custom: &[rules::CustomTag],
    owner: impl FnOnce(&Path, &fs::File) -> Result<()>,
) -> Result<Prepared> {
    let mut source = fs::File::open(path)?;
    let (prepared, mut file) = Prepared::begin(path, owner)?;
    io::copy(&mut source, &mut file)?;
    file.set_permissions(source.metadata()?.permissions())?;
    drop(file);
    let tmp = &prepared.copy;
    let (mut file, mut aside) = open_to_edit(tmp, tags_only(true))?;
    let rest = vorbis_rest(tmp, file.file_type())?;
    let values = merged(edit, kinds)?;
    apply_kinds(primary_tag_mut(&mut file), &values, custom)?;
    mark_replaced(&mut aside, &values)?;
    save(tmp, file, rest, &[], &values, custom, &aside)?;
    fs::File::open(tmp)?.sync_all()?;
    Ok(prepared)
}

/// A file's tag kind values, whether it has embedded pictures (only looked
/// for when asked, since reading them costs more), and the tag type new
/// values would be written to.
pub struct KindValues {
    pub values: HashMap<String, String>,
    pub has_art: bool,
    pub tag_type: TagType,
}

pub fn read_kinds(path: &Path, pictures: bool) -> Result<KindValues> {
    read_kinds_with_custom(path, pictures, &[])
}

pub fn read_kinds_with_custom(
    path: &Path,
    pictures: bool,
    custom: &[rules::CustomTag],
) -> Result<KindValues> {
    let file = probe_tags(path, pictures)?;
    let tag = file.primary_tag().or_else(|| file.first_tag());
    let mut values = tag.map(values_of).unwrap_or_default();
    read_unmapped_kinds(path, &file, tag, custom, &mut values)?;
    Ok(KindValues {
        values,
        has_art: pictures && has_pictures(&file),
        tag_type: file.primary_tag_type(),
    })
}

/// As [`read_kinds`], but a tag that [holds several
/// values](crate::split::holds_several) and that the file holds several
/// times (Vorbis comments `ARTIST=A feat. B` and `ARTIST=C`, say) has them
/// all, joined by `split`'s separator, when `split` would rewrite them or
/// the first (at a phrase, or by a substitution): the import writes the tag
/// whole, and from the first alone would drop the others. Other tags are
/// read by their first value, and a rewrite replaces every copy, as a value
/// typed in the import dialog does.
pub fn read_kinds_split(
    path: &Path,
    pictures: bool,
    split: &crate::split::Splitter,
) -> Result<KindValues> {
    read_kinds_split_with_custom(path, pictures, split, &[])
}

pub fn read_kinds_split_with_custom(
    path: &Path,
    pictures: bool,
    split: &crate::split::Splitter,
    custom: &[rules::CustomTag],
) -> Result<KindValues> {
    let file = probe_tags(path, pictures)?;
    let tag = file.primary_tag().or_else(|| file.first_tag());
    let mut values = tag.map(values_of).unwrap_or_default();
    read_unmapped_kinds(path, &file, tag, custom, &mut values)?;
    if let Some(tag) = tag {
        for kind in rules::CATALOG
            .iter()
            .filter(|k| crate::split::holds_several(k.id))
        {
            let all: Vec<&str> = texts(tag, kind).collect();
            if all.len() < 2 {
                continue;
            }
            let joined = all.join(split.separator());
            if split.rewrite(kind.id, &joined).is_some() || split.rewrite(kind.id, all[0]).is_some()
            {
                values.insert(kind.id.to_string(), joined);
            }
        }
    }
    Ok(KindValues {
        values,
        has_art: pictures && has_pictures(&file),
        tag_type: file.primary_tag_type(),
    })
}

/// Give `flac`, a FLAC just converted from `src` and without tags, what
/// `src`'s tag holds that Vorbis comments can, written as an edit would:
/// lofty's generic items, but those with a description (`COMM:iTunNORM`),
/// pictures (an APE tag's too), the collection, and configured custom tags.
#[cfg(feature = "server")]
pub fn carry_tags(src: &Path, flac: &Path) -> Result<()> {
    carry_tags_with_custom(src, flac, &[])
}

#[cfg(feature = "server")]
pub fn carry_tags_with_custom(src: &Path, flac: &Path, custom: &[rules::CustomTag]) -> Result<()> {
    let file = probe_tags(src, true)?;
    let Some(tag) = file.primary_tag().or_else(|| file.first_tag()) else {
        return Ok(());
    };
    let mut values = HashMap::new();
    read_unmapped_kinds(src, &file, Some(tag), custom, &mut values)?;
    let mut tag = tag.clone();
    // Lofty keeps an APE tag's covers as items, not pictures.
    if tag.tag_type() == TagType::Ape {
        let ape = lofty::ape::ApeTag::from(tag.clone());
        for key in lofty::ape::APE_PICTURE_TYPES {
            if let Some(ItemValue::Binary(bytes)) = ape.get(key).map(|i| i.value()) {
                tag.push_picture(Picture::from_ape_bytes(key, bytes).map_err(tag_err)?);
            }
        }
    }
    tag.retain(|i| !described(i));
    // MP4's and ID3v2's BPM is an integer one, which Vorbis comments have
    // no name for: their BPM.
    let bpms: Vec<ItemValue> = tag
        .take(ItemKey::IntegerBpm)
        .map(TagItem::into_value)
        .collect();
    tag.re_map(TagType::VorbisComments);
    for bpm in bpms {
        tag.push(TagItem::new(ItemKey::Bpm, bpm));
    }
    let rest = vorbis_rest(flac, FileType::Flac)?.ok_or(Error::NotFound)?;
    let unmapped_writes: Vec<(String, String)> = unmapped_kinds(custom)
        .into_iter()
        .filter_map(|(id, key)| values.get(id).map(|v| (key, v.clone())))
        .collect();
    save_vorbis(flac, tag, rest, &[], &unmapped_writes)
}

/// Check, before anything is converted, that `kinds` can be set on a FLAC.
#[cfg(feature = "server")]
pub fn check_flac_kinds(kinds: &[(&str, String)]) -> Result<()> {
    check_flac_kinds_with_custom(kinds, &[])
}

#[cfg(feature = "server")]
pub fn check_flac_kinds_with_custom(
    kinds: &[(&str, String)],
    custom: &[rules::CustomTag],
) -> Result<()> {
    apply_kinds(&mut Tag::new(TagType::VorbisComments), kinds, custom)
}

/// The UPC some stores tag files with instead of a barcode, which lofty
/// leaves out of its generic tags: a Vorbis comment (FLAC, Ogg) or an ID3v2
/// TXXX frame (MP3, or an ID3v2 tag on a FLAC file).
pub fn upc(path: &Path) -> Option<String> {
    use lofty::flac::FlacFile;
    use lofty::ogg::{OpusFile, VorbisFile};
    let file_type = Probe::open(path)
        .ok()?
        .guess_file_type()
        .ok()?
        .file_type()?;
    // As written: lofty's number conversions can reorder two UPCs.
    let options = ParseOptions::new()
        .read_properties(false)
        .read_cover_art(false)
        .implicit_conversions(false);
    let mut f = fs::File::open(path).ok()?;
    let found = match file_type {
        FileType::Flac => {
            let file = FlacFile::read_from(&mut f, options).ok()?;
            let vorbis = file
                .vorbis_comments()
                .and_then(|t| t.get("UPC"))
                .filter(|v| !v.trim().is_empty());
            vorbis
                .or_else(|| file.id3v2().and_then(|t| t.get_user_text("UPC")))
                .map(str::to_string)
        }
        FileType::Vorbis => VorbisFile::read_from(&mut f, options)
            .ok()?
            .vorbis_comments()
            .get("UPC")
            .map(str::to_string),
        FileType::Opus => OpusFile::read_from(&mut f, options)
            .ok()?
            .vorbis_comments()
            .get("UPC")
            .map(str::to_string),
        FileType::Mpeg => open_mp3(path, options)
            .ok()?
            .id3v2()?
            .get_user_text("UPC")
            .map(str::to_string),
        _ => None,
    };
    found
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// Whether coversync can write `kind` as text in a `tag_type` tag: numbers
/// and dates fit any, some formats have no place for, say, MusicBrainz ids,
/// and an APE tag holds nothing, as coversync doesn't write one.
pub fn can_store(tag_type: TagType, kind: &str) -> bool {
    can_store_with_custom(tag_type, kind, &[])
}

pub fn can_store_with_custom(tag_type: TagType, kind: &str, custom: &[rules::CustomTag]) -> bool {
    if tag_type == TagType::Ape {
        return false;
    }
    if kind == rules::COLLECTION || rules::custom_tag(kind, custom).is_some() {
        return matches!(
            tag_type,
            TagType::VorbisComments | TagType::Id3v2 | TagType::Mp4Ilst
        );
    }
    let Some(k) = rules::kind(kind) else {
        return false;
    };
    matches!(
        kind,
        "track_number" | "track_total" | "disc_number" | "disc_total" | "date"
    ) || Tag::new(tag_type).insert_text(k.keys[0], "x".into())
}

/// The file's primary tag, created if missing. A new one starts as a copy of
/// the tag the file has (RIFF INFO, ID3v1…), since readers prefer the primary
/// tag and would otherwise lose every value only the old one held.
fn primary_tag_mut(file: &mut TaggedFile) -> &mut Tag {
    if file.primary_tag().is_none() {
        let mut tag = Tag::new(file.primary_tag_type());
        if let Some(existing) = file.first_tag() {
            // Every value, not the last of each key (two ratings, say).
            for item in existing.items() {
                tag.push(item.clone());
            }
            for picture in existing.pictures() {
                tag.push_picture(picture.clone());
            }
        }
        file.insert_tag(tag);
    }
    file.primary_tag_mut().expect("primary tag inserted above")
}

fn has_pictures(file: &TaggedFile) -> bool {
    file.tags().iter().any(|t| !t.pictures().is_empty())
}

fn values_of(tag: &Tag) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for kind in rules::CATALOG {
        if let Some(v) = texts(tag, kind).next() {
            out.insert(kind.id.to_string(), v.to_string());
        }
    }
    out
}

/// The text values `tag` holds for `kind`, trimmed, without blanks.
fn texts<'a>(tag: &'a Tag, kind: &rules::TagKind) -> impl Iterator<Item = &'a str> {
    kind.keys
        .iter()
        .flat_map(|k| tag.get_items(*k))
        .filter(|i| !described(i))
        .filter_map(|i| match i.value() {
            ItemValue::Text(t) | ItemValue::Locator(t) => Some(t.trim()),
            ItemValue::Binary(_) => None,
        })
        .filter(|v| !v.is_empty())
}

/// Whether `read` (lofty's reading of the date `typed`) has every part of
/// it: the numbers typed, the year first and then two digits a part where
/// they run together (20100825), are the ones read, in order.
pub(crate) fn read_whole(typed: &str, read: &Timestamp) -> bool {
    // Each part in its range: ID3v2 writes a month 13 but reads it back as
    // no date at all.
    let in_range = [
        read.month.is_none_or(|m| (1..=12).contains(&m)),
        read.day.is_none_or(|d| (1..=31).contains(&d)),
        read.hour.is_none_or(|h| h <= 23),
        read.minute.is_none_or(|m| m <= 59),
        read.second.is_none_or(|s| s <= 59),
    ];
    if in_range.contains(&false) {
        return false;
    }
    // Nothing left unfinished after the last number (2024-06-, or a time cut
    // short before its Z): a T or a Z may end it, not a separator.
    // (A space before a Z can pad the last part, as in 2024-6 Z.)
    let body = typed.trim().trim_end_matches('Z');
    if body.ends_with(['-', '.', ':'])
        || (body.ends_with(' ') && !body.trim_end().ends_with(|c: char| c.is_ascii_digit()))
    {
        return false;
    }
    // A bare T only where an hour could follow (2010-08-25T, or a padded
    // 2024-06-3 T): with 00 after it, lofty reads that hour and nothing
    // more. Not after a month (2024-06-T), nor after an hour (T12T).
    // (No hour read before it, and no longer than a whole date and its T,
    // so only that short a string is copied.)
    if body.ends_with('T')
        && !(read.hour.is_none()
            && body.len() <= "YYYY-MM-DDT".len()
            && format!("{body}00")
                .parse::<Timestamp>()
                .is_ok_and(|t| t.hour == Some(0) && t.minute.is_none()))
    {
        return false;
    }
    // Anything but numbers, separators, T and Z (a PM, say) isn't read.
    if !typed
        .trim()
        .chars()
        .all(|c| c.is_ascii_digit() || "-.: TZ".contains(c))
    {
        return false;
    }
    let mut typed_parts: Vec<u32> = Vec::new();
    let runs = typed
        .split(|c: char| !c.is_ascii_digit())
        .filter(|r| !r.is_empty());
    for (n, run) in runs.enumerate() {
        let mut rest = run;
        if n == 0 {
            let (year, after) = run.split_at(run.len().min(4));
            typed_parts.push(year.parse().unwrap_or(u32::MAX));
            rest = after;
        } else if run.len() <= 2 {
            typed_parts.push(run.parse().unwrap_or(u32::MAX));
            continue;
        }
        while !rest.is_empty() {
            let (part, after) = rest.split_at(rest.len().min(2));
            typed_parts.push(part.parse().unwrap_or(u32::MAX));
            rest = after;
        }
    }
    let read_parts: Vec<u32> = [
        Some(u32::from(read.year)),
        read.month.map(u32::from),
        read.day.map(u32::from),
        read.hour.map(u32::from),
        read.minute.map(u32::from),
        read.second.map(u32::from),
    ]
    .into_iter()
    .map_while(|part| part)
    .collect();
    typed_parts == read_parts
}

/// Check a value typed for a tag kind before anything is written.
pub fn validate_kind(id: &str, value: &str) -> Result<()> {
    let v = value.trim();
    if v.is_empty() {
        return Ok(());
    }
    let label = rules::kind(id).map_or(id, |k| k.label);
    match id {
        "track_number" | "track_total" | "disc_number" | "disc_total" => {
            parse_number(label, v)?;
        }
        "date" => {
            let wrong = || {
                Error::Tags(format!(
                    "{label}: '{v}' must be a year (e.g., 2003) or date (e.g., 2003-04-01)"
                ))
            };
            let read = v.parse::<Timestamp>().map_err(|_| wrong())?;
            // Lofty stops at what it can't read (a time after a space): a
            // date it reads only part of would lose the rest when written.
            if !read_whole(v, &read) {
                return Err(wrong());
            }
        }
        _ if rules::NOT_EDITABLE.contains(&id) => {
            return Err(Error::Tags(format!("{label} can't be edited as text")));
        }
        _ => {}
    }
    Ok(())
}

/// Whether `item` is an ID3v2 comment or lyrics with a description
/// (`iTunNORM`, say): a tag of its own, not the field's.
fn described(item: &TagItem) -> bool {
    !item.description().is_empty()
}

/// Set tag kinds (catalog ids) on `tag`; an empty value removes the kind.
/// A value goes under the name the file has the kind under, or failing
/// that the first this format holds; one the format would drop on writing
/// (an MP4 compilation flag of "yes") is refused.
fn apply_kinds(
    tag: &mut Tag,
    values: &[(&str, String)],
    custom: &[rules::CustomTag],
) -> Result<()> {
    // Lofty's APE writer can cut a file's audio (32 bytes, from a tag with
    // no header), so the Library keeps no WavPack, Monkey's Audio or
    // Musepack files, and no APE tag is written. An MP3's is left as it is.
    if tag.tag_type() == TagType::Ape {
        return Err(Error::Tags(
            "WavPack, Monkey's Audio, and Musepack files use APE tags, which coversync doesn't support writing".into(),
        ));
    }
    // Of two kinds that share a field, a new one replaces the file's other
    // one. Two new ones are left for `lost` to compare.
    for (a, b) in one_frame(tag.tag_type()) {
        let given = |key: &ItemKey| {
            values.iter().any(|(id, v)| {
                !v.trim().is_empty() && rules::kind(id).is_some_and(|k| k.keys.contains(key))
            })
        };
        match (given(a), given(b)) {
            (true, false) => tag.remove_key(*b),
            (false, true) => tag.remove_key(*a),
            _ => {}
        }
    }
    // The kinds given values, to check they're all still there as written.
    let mut set: Vec<(&'static rules::TagKind, String)> = Vec::new();
    for (id, value) in values {
        if let Some(ct) = rules::custom_tag(id, custom) {
            let v = value.trim();
            if !v.is_empty() && !can_store_with_custom(tag.tag_type(), id, custom) {
                return Err(Error::Tags(format!(
                    "{} can't be stored in this file's tag format",
                    ct.label
                )));
            }
            continue;
        }
        let kind =
            rules::kind(id).ok_or_else(|| Error::Invalid(format!("unknown tag kind '{id}'")))?;
        validate_kind(id, value)?;
        let v = value.trim();
        // Lofty has none of its own: set as the tag is written (`native`).
        if *id == rules::COLLECTION {
            if !v.is_empty() && !can_store_with_custom(tag.tag_type(), id, custom) {
                return Err(Error::Tags(format!(
                    "{} can't be stored in this file's tag format",
                    kind.label
                )));
            }
            continue;
        }
        // A value held as data (a binary APE item) isn't the field's text,
        // and isn't typed over.
        let field = |i: &TagItem| {
            kind.keys.contains(&i.key())
                && !described(i)
                && !matches!(i.value(), ItemValue::Binary(_))
        };
        if v.is_empty() {
            tag.retain(|i| !field(i));
            continue;
        }
        // Numbers and dates go through lofty's typed setters so each format
        // stores them natively (MP4 keeps track numbers as integers).
        let number = || parse_number(kind.label, v).map(|n| n.unwrap_or_default());
        // A value held as data isn't typed over (a binary APE Year).
        let data = |k: &ItemKey| {
            tag.items()
                .any(|i| i.key() == *k && matches!(i.value(), ItemValue::Binary(_)))
        };
        let held_as_data = || {
            Error::Tags(format!(
                "{}: stored as binary data in this file and can't be edited as text",
                kind.label
            ))
        };
        let typed = matches!(
            *id,
            "track_number" | "track_total" | "disc_number" | "disc_total" | "date"
        );
        if typed && kind.keys.iter().any(data) {
            return Err(held_as_data());
        }
        let unstorable = || {
            Error::Tags(format!(
                "{} can't be stored in this file's tag format",
                kind.label
            ))
        };
        match *id {
            "track_number" => tag.set_track(number()?),
            "track_total" => tag.set_track_total(number()?),
            "disc_number" => tag.set_disk(number()?),
            "disc_total" => tag.set_disk_total(number()?),
            "date" => tag.set_date(v.parse().map_err(|_| Error::Tags(format!("date: '{v}'")))?),
            _ => {
                // Plain ones in several languages (an English and a Japanese
                // comment) are more than one field can hold.
                let mut langs: Vec<[u8; 3]> = tag
                    .items()
                    .filter(|i| field(i))
                    .map(|i| *i.lang())
                    .collect();
                langs.dedup();
                if langs.len() > 1 {
                    return Err(Error::Tags(format!(
                        "{}: file has multiple language variants, which can't be edited in a single field, so it wasn't modified",
                        kind.label
                    )));
                }
                let old = tag.items().find(|i| field(i)).cloned();
                // A name the format holds and no data item uses.
                let taken = |k: ItemKey| {
                    tag.items()
                        .any(|i| i.key() == k && matches!(i.value(), ItemValue::Binary(_)))
                };
                let key = old
                    .as_ref()
                    .map(TagItem::key)
                    .or_else(|| {
                        kind.keys
                            .iter()
                            .copied()
                            .find(|k| k.map_key(tag.tag_type()).is_some() && !taken(*k))
                    })
                    .ok_or_else(|| {
                        if kind.keys.iter().any(|k| taken(*k)) {
                            held_as_data()
                        } else {
                            unstorable()
                        }
                    })?;
                tag.retain(|i| !field(i));
                // A URL stays one (ID3v2's WOAR), a comment keeps its language.
                let value = match old.as_ref().map(TagItem::value) {
                    Some(ItemValue::Locator(_)) => ItemValue::Locator(v.to_string()),
                    _ => ItemValue::Text(v.to_string()),
                };
                let mut item = TagItem::new(key, value);
                if let Some(old) = &old {
                    item.set_lang(*old.lang());
                }
                if !tag.push(item) {
                    return Err(unstorable());
                }
            }
        }
        set.push((kind, v.to_string()));
    }
    // Lofty builds ID3v2's MVIN from the movement items in order: the total
    // goes after the number, however they were set.
    if tag.tag_type() == TagType::Id3v2 {
        let totals: Vec<TagItem> = tag.take(ItemKey::MovementTotal).collect();
        for total in totals {
            tag.push(total);
        }
    }
    // Together, as they'll be written: two kinds can share one field (Label
    // and Publisher are both ID3v2's TPUB).
    if let Some((kind, v)) = lost(tag, &set) {
        return Err(Error::Tags(format!(
            "{}: '{v}' can't be stored in this file's tag format{}",
            kind.label,
            if set.len() > 1 {
                " alongside the other tags"
            } else {
                ""
            }
        )));
    }
    // One value for both of two kinds is written once.
    for (read, other) in one_frame(tag.tag_type()) {
        let values: Vec<String> = tag.get_strings(*read).map(str::to_string).collect();
        tag.retain(|i| {
            i.key() != *other
                || i.value()
                    .text()
                    .is_none_or(|v| !values.iter().any(|x| x.trim() == v.trim()))
        });
    }
    Ok(())
}

/// The kinds that share a frame in a `t` tag, each pair with the one the
/// frame is read as first: ID3v2 has one frame (TPUB) for Publisher and
/// Label, and one (TSSE) for Encoder settings and Encoder. Given both, lofty
/// writes two values there and reads two of the first kind back.
fn one_frame(t: TagType) -> &'static [(ItemKey, ItemKey)] {
    match t {
        TagType::Id3v2 => &[
            (ItemKey::Publisher, ItemKey::Label),
            (ItemKey::EncoderSettings, ItemKey::EncoderSoftware),
        ],
        _ => &[],
    }
}

/// The number kind a total kind goes with.
fn number_of(total: &str) -> Option<&'static str> {
    match total {
        "track_total" => Some("track_number"),
        "disc_total" => Some("disc_number"),
        "movement_total" => Some("movement_number"),
        _ => None,
    }
}

/// Which of `set` (kinds just given values on `tag`) isn't there once the
/// tag is converted to its format and encoded as it will be written
/// ([`native`]). Each kind's value is first converted alone: what comes back
/// is what the format makes of it (`2010.08.25` as `2010-08-25`, ID3v2's
/// genre `17` as `Rock`, Label as ID3v2's publisher frame), and nothing
/// back means the format drops it (a compilation flag that isn't 0, 1,
/// true or false; an MP4 advisory of 3; a track number past MP4's 65535; a
/// month 13 ID3v2 can't encode). Then all of them together must give each
/// of those back: two kinds can land on one field (Label and Publisher are
/// both TPUB). Vorbis comments hold any text as it is.
fn lost(
    tag: &Tag,
    set: &[(&'static rules::TagKind, String)],
) -> Option<(&'static rules::TagKind, String)> {
    if tag.tag_type() == TagType::VorbisComments || set.is_empty() {
        return None;
    }
    // A tag of these kinds' items (and `also`, more of the file's keys),
    // converted and encoded: None if refused.
    let back =
        |kinds: &[&'static rules::TagKind], also: &[ItemKey]| -> Option<Vec<(ItemKey, String)>> {
            let mut only = Tag::new(tag.tag_type());
            for item in tag.items().filter(|i| {
                kinds.iter().any(|k| k.keys.contains(&i.key())) || also.contains(&i.key())
            }) {
                only.push(item.clone());
            }
            // Two kinds in one frame: only the one it's read as counts as kept.
            for (read, other) in one_frame(tag.tag_type()) {
                if only.contains(*read) {
                    only.remove_key(*other);
                }
            }
            let mut sink = std::io::sink();
            let options = WriteOptions::default();
            let converted: Tag = match native_of(only, &[]).ok()? {
                Native::Id3v2(t) => {
                    t.dump_to(&mut sink, options).ok()?;
                    t.into()
                }
                Native::Ilst(t) => {
                    t.dump_to(&mut sink, options).ok()?;
                    t.into()
                }
                Native::Other(t) => t,
            };
            Some(
                converted
                    .items()
                    .filter_map(|i| match i.value() {
                        ItemValue::Text(t) | ItemValue::Locator(t) => {
                            Some((i.key(), t.trim().to_string()))
                        }
                        ItemValue::Binary(_) => None,
                    })
                    .collect(),
            )
        };
    let number = |kind: &rules::TagKind, t: &str| parse_number(kind.label, t).ok().flatten();
    let id3v2 = tag.tag_type() == TagType::Id3v2;
    let mut alone = Vec::new();
    for (kind, value) in set {
        // ID3v2 reads its date and time frames as timestamps: one it reads
        // only part of (a time after a space; TBD) loses the rest. Its URL
        // frames hold Latin-1 only.
        if id3v2
            && kind.id != "date"
            && kind.keys.iter().any(|k| {
                matches!(
                    k.map_key(TagType::Id3v2),
                    Some("TDRC" | "TDRL" | "TDOR" | "TDTG" | "TDEN" | "TDLY")
                )
            })
            && !value
                .parse::<Timestamp>()
                .is_ok_and(|read| read_whole(value, &read))
        {
            return Some((kind, value.clone()));
        }
        if id3v2 && kind.id.ends_with("_url") && value.chars().any(|c| u32::from(c) > 0xFF) {
            return Some((kind, value.clone()));
        }
        // A total goes with its number, as they're written (ID3v2's MVIN,
        // MP4's trkn): alone, it would land in the number's place.
        let with: Vec<&'static rules::TagKind> = std::iter::once(*kind)
            .chain(number_of(kind.id).and_then(rules::kind))
            .collect();
        let items = match back(&with, &[]) {
            Some(items) if !items.is_empty() => items,
            _ => return Some((kind, value.clone())),
        };
        let numeric = matches!(
            kind.id,
            "track_number"
                | "track_total"
                | "disc_number"
                | "disc_total"
                | "movement_number"
                | "movement_total"
        );
        if numeric
            && !items
                .iter()
                .any(|(k, t)| kind.keys.contains(k) && number(kind, t) == number(kind, value))
        {
            return Some((kind, value.clone()));
        }
        // What it came back as under its own names; under another's only
        // when the format has it there (Label as Publisher). Not the other
        // half of a pair it was converted without (a disc total's number).
        let own: Vec<(ItemKey, String)> = items
            .iter()
            .filter(|(k, _)| kind.keys.contains(k))
            .cloned()
            .collect();
        if numeric && own.is_empty() {
            return Some((kind, value.clone()));
        }
        alone.push((*kind, value, if own.is_empty() { items } else { own }));
    }
    // The file's other tags that land in the same field (ID3v2's TIPL holds
    // Producer and Arranger): together, one may push out another.
    let field = |key: ItemKey| key.map_key(tag.tag_type());
    let fields: Vec<&str> = set
        .iter()
        .flat_map(|(k, _)| k.keys.iter().filter_map(|key| field(*key)))
        .collect();
    let mut sharing: Vec<ItemKey> = Vec::new();
    for item in tag.items() {
        let key = item.key();
        if !set.iter().any(|(k, _)| k.keys.contains(&key))
            && field(key).is_some_and(|f| fields.contains(&f))
            && !sharing.contains(&key)
        {
            sharing.push(key);
        }
    }
    // One kind, alone in its field: converted alone is converted together.
    if set.len() == 1 && sharing.is_empty() {
        return None;
    }
    // Each total with its number (one the file has, if it isn't set too).
    let mut kinds: Vec<&'static rules::TagKind> = set.iter().map(|(k, _)| *k).collect();
    for number in set
        .iter()
        .filter_map(|(k, _)| number_of(k.id).and_then(rules::kind))
    {
        if !kinds.iter().any(|k| k.id == number.id) {
            kinds.push(number);
        }
    }
    let Some(together) = back(&kinds, &sharing) else {
        return set.first().cloned();
    };
    if let Some((kind, value, _)) = alone
        .into_iter()
        .find(|(_, _, items)| !items.iter().all(|item| together.contains(item)))
    {
        return Some((kind, value.clone()));
    }
    // The file's own values in a field an edit shares are kept too, each as
    // it comes back under its own name, a total with its number.
    let lost_key = sharing.iter().find(|key| {
        let number = match key {
            ItemKey::TrackTotal => Some(ItemKey::TrackNumber),
            ItemKey::DiscTotal => Some(ItemKey::DiscNumber),
            ItemKey::MovementTotal => Some(ItemKey::MovementNumber),
            _ => None,
        };
        let with: Vec<ItemKey> = std::iter::once(**key).chain(number).collect();
        !back(&[], &with).is_some_and(|items| {
            let own: Vec<&(ItemKey, String)> = items.iter().filter(|(k, _)| k == *key).collect();
            let expected = if own.is_empty() {
                items.iter().collect()
            } else {
                own
            };
            // As many times as the file has it (two Producers of one name):
            // each needed occurrence consumed from the combined conversion.
            let mut needed: HashMap<&(ItemKey, String), usize> = HashMap::new();
            for item in expected {
                *needed.entry(item).or_default() += 1;
            }
            for item in &together {
                if let Some(n) = needed.get_mut(item) {
                    *n = n.saturating_sub(1);
                }
            }
            needed.values().all(|n| *n == 0)
        })
    })?;
    // Named by the edit that pushes it out: one in the same field.
    set.iter()
        .find(|(k, _)| k.keys.iter().any(|key| field(*key) == field(*lost_key)))
        .or(set.first())
        .cloned()
}

/// Check, before anything is written, that `kinds` can be set on the file
/// at `path` as it is: everything a save would refuse (a kind its format
/// has no field for, a value it would drop, a field held as data, a frame
/// that can't be written back) is refused, so an album of mixed formats or
/// files isn't left half edited. Pictures and the audio stream aren't decoded.
pub fn check_kinds(path: &Path, edit: &TagEdit, kinds: &[(&str, String)]) -> Result<()> {
    check_kinds_with_custom(path, edit, kinds, &[])
}

pub fn check_kinds_with_custom(
    path: &Path,
    edit: &TagEdit,
    kinds: &[(&str, String)],
    custom: &[rules::CustomTag],
) -> Result<()> {
    let (mut file, mut aside) = open_to_edit(path, tags_only(false))?;
    let values = merged(edit, kinds)?;
    apply_kinds(primary_tag_mut(&mut file), &values, custom)?;
    mark_replaced(&mut aside, &values)?;
    let unmapped_writes = unmapped_writes_in(&values, custom);
    let primary = file.primary_tag_type();
    if primary != TagType::VorbisComments
        && let Some(tag) = file.remove(primary)
    {
        // Encoded whole: a frame the file already has that can't be written
        // (an ID3v2 timestamp of month 13) fails here, not on saving.
        let mut sink = std::io::sink();
        let options = WriteOptions::default();
        match native(tag, &unmapped_writes, &aside)? {
            Native::Id3v2(t) => t.dump_to(&mut sink, options),
            Native::Ilst(t) => t.dump_to(&mut sink, options),
            Native::Other(t) => t.dump_to(&mut sink, options),
        }
        .map_err(tag_err)?;
    }
    Ok(())
}

/// Copy `src` to `dest` (which must not exist), setting `values` on the copy
/// and embedding `art` if the file has no pictures yet, or with `replace` in
/// place of its front cover. Returns whether art was embedded. `src` is only
/// read. The copy is written beside `dest` and renamed into place, so a
/// failure never leaves a half-written file at `dest`.
pub fn copy_with_tags(
    src: &Path,
    dest: &Path,
    values: &[(&str, String)],
    art: Option<&Picture>,
    replace: bool,
) -> Result<bool> {
    copy_with_tags_hashed_with_custom(src, dest, values, &[], art, replace)
        .map(|(embedded, _)| embedded)
}

/// Import variant that returns the digest of the final bytes.
pub fn copy_with_tags_hashed(
    src: &Path,
    dest: &Path,
    values: &[(&str, String)],
    art: Option<&Picture>,
    replace: bool,
) -> Result<(bool, crate::hashes::FileHash)> {
    copy_with_tags_hashed_with_custom(src, dest, values, &[], art, replace)
}

pub fn copy_with_tags_hashed_with_custom(
    src: &Path,
    dest: &Path,
    values: &[(&str, String)],
    custom: &[rules::CustomTag],
    art: Option<&Picture>,
    replace: bool,
) -> Result<(bool, crate::hashes::FileHash)> {
    if dest.exists() {
        return Err(Error::Invalid(format!("{} already exists", dest.display())));
    }
    let dir = dest.parent().ok_or(Error::NotFound)?;
    fs::create_dir_all(dir)?;
    let name = dest.file_name().ok_or(Error::NotFound)?.to_string_lossy();
    let tmp = dest.with_file_name(format!(".coversync-tmp-{name}"));
    let result = (|| {
        // Shares the original's blocks where the filesystem can (btrfs, XFS).
        fs::copy(src, &tmp)?;
        // Library files are coversync's to edit: the copy is its owner's to
        // read and write, though the original (in a read-only Inbox, say)
        // isn't.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut permissions = fs::metadata(&tmp)?.permissions();
            permissions.set_mode(permissions.mode() | 0o600);
            fs::set_permissions(&tmp, permissions)?;
        }
        let mut embedded = false;
        if !values.is_empty() || art.is_some() {
            // With the audio's properties, so damaged audio isn't imported.
            let options = ParseOptions::new().read_cover_art(true);
            let (mut file, mut aside) = open_to_edit(&tmp, options)?;
            let file_type = file.file_type();
            let art = art.filter(|_| replace || !has_pictures(&file));
            if !values.is_empty() || art.is_some() {
                let rest = vorbis_rest(&tmp, file.file_type())?;
                // Other tags are only written when their pictures change.
                let mut changed = Vec::new();
                if art.is_some() && replace {
                    // Untyped pictures go too: players show them as the cover.
                    // Back covers, booklets and the like stay.
                    let types: Vec<TagType> = file.tags().iter().map(|t| t.tag_type()).collect();
                    for t in types {
                        if let Some(tag) = file.tag_mut(t) {
                            let before = tag.pictures().len();
                            tag.remove_picture_type(PictureType::CoverFront);
                            tag.remove_picture_type(PictureType::Other);
                            if tag.pictures().len() != before {
                                changed.push(t);
                            }
                        }
                    }
                }
                let tag = primary_tag_mut(&mut file);
                apply_kinds(tag, values, custom)?;
                mark_replaced(&mut aside, values)?;
                if let Some(picture) = art {
                    tag.push_picture(picture.clone());
                }
                save(&tmp, file, rest, &changed, values, custom, &aside)?;
            }
            if art.is_some() {
                // Some tag formats (RIFF INFO, say) silently drop pictures.
                if !has_pictures(&probe(&tmp, true)?) {
                    return Err(Error::Tags(format!(
                        "{} files don't support embedded album art",
                        format_name(file_type)
                    )));
                }
                embedded = true;
            }
        }
        fs::File::open(&tmp)?.sync_all()?;
        let hash = crate::hashes::file(&tmp)?;
        if dest.exists() {
            return Err(Error::Invalid(format!("{} already exists", dest.display())));
        }
        fs::rename(&tmp, dest)?;
        Ok((embedded, hash))
    })();
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_plain_copy_removes_its_staging_file() {
        let dir =
            std::env::temp_dir().join(format!("coversync-copy-failure-{}", std::process::id()));
        let src = dir.join("not-a-file");
        fs::create_dir_all(&src).unwrap();
        let dest = dir.join("failed.wav");
        fs::write(dir.join(".coversync-tmp-failed.wav"), b"partial").unwrap();
        assert!(copy_with_tags_hashed(&src, &dest, &[], None, false).is_err());
        assert!(!dest.exists());
        assert!(!dir.join(".coversync-tmp-failed.wav").exists());
    }

    #[test]
    fn years() {
        assert_eq!(year_from_str("2003-04-01"), Some(2003));
        assert_eq!(year_from_str("  1999"), Some(1999));
        assert_eq!(year_from_str("199"), None);
        assert_eq!(year_from_str(""), None);
        // Not the first four characters from the first digit ("05/2").
        assert_eq!(year_from_str("05/2003"), Some(2003));
        let mut tag = Tag::new(TagType::VorbisComments);
        tag.insert_text(ItemKey::RecordingDate, "05 2024".into());
        assert_eq!(year(&tag), Some(2024));
    }

    #[test]
    fn validate_rejects_bad_fields() {
        let ok = TagEdit {
            track_no: Some("3/12".into()),
            year: Some("2003-04-01".into()),
            ..Default::default()
        };
        assert!(validate(&ok).is_ok());
        let bad = TagEdit {
            year: Some("twenty".into()),
            ..Default::default()
        };
        assert!(validate(&bad).is_err());
    }

    /// A tiny silent WAV whose only tag is RIFF INFO (as ffmpeg writes them).
    #[cfg(feature = "server")]
    fn wav_with_info(path: &Path) {
        let samples = [0u8; 16];
        let mut b = Vec::new();
        b.extend(b"RIFF");
        b.extend(((4 + 24 + 8 + samples.len()) as u32).to_le_bytes());
        b.extend(b"WAVEfmt ");
        b.extend(16u32.to_le_bytes());
        for v in [1u16, 1] {
            b.extend(v.to_le_bytes());
        }
        b.extend(8000u32.to_le_bytes());
        b.extend(16000u32.to_le_bytes());
        for v in [2u16, 16] {
            b.extend(v.to_le_bytes());
        }
        b.extend(b"data");
        b.extend((samples.len() as u32).to_le_bytes());
        b.extend(samples);
        fs::write(path, b).unwrap();
        let mut file = probe(path, false).unwrap();
        let mut tag = Tag::new(lofty::tag::TagType::RiffInfo);
        tag.set_title("Song".into());
        tag.set_album("Record".into());
        file.insert_tag(tag);
        file.save_to_path(path, WriteOptions::default()).unwrap();
    }

    #[test]
    #[cfg(feature = "server")]
    fn a_new_primary_tag_keeps_values_from_the_old_one() {
        let dir = std::env::temp_dir().join(format!("coversync-tags-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let (src, dest) = (dir.join("in.wav"), dir.join("out.wav"));
        let _ = fs::remove_file(&dest);
        wav_with_info(&src);
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(4, 4)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let art = crate::art::Art::new(png.into_inner())
            .unwrap()
            .picture()
            .unwrap();

        let values = [("track_number", "1".to_string())];
        assert!(copy_with_tags(&src, &dest, &values, Some(&art), false).unwrap());
        let t = read(&dest).unwrap();
        assert_eq!(t.title.as_deref(), Some("Song"));
        assert_eq!(t.album.as_deref(), Some("Record"));
        assert_eq!(t.track_no, Some(1));
        assert!(embedded_cover(&dest).unwrap().is_some());
        // The source is only read.
        assert!(embedded_cover(&src).unwrap().is_none());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[cfg(feature = "server")]
    fn replaced_art_takes_the_front_covers_place() {
        let dir = std::env::temp_dir().join(format!("coversync-art-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = |name: &str| dir.join(name);
        for name in ["old.wav", "kept.wav", "new.wav"] {
            let _ = fs::remove_file(path(name));
        }
        wav_with_info(&path("in.wav"));
        let cover = |edge: u32| {
            let mut png = std::io::Cursor::new(Vec::new());
            image::DynamicImage::new_rgb8(edge, edge)
                .write_to(&mut png, image::ImageFormat::Png)
                .unwrap();
            crate::art::Art::new(png.into_inner())
                .unwrap()
                .picture()
                .unwrap()
        };
        let (old, new) = (cover(4), cover(8));
        assert!(copy_with_tags(&path("in.wav"), &path("old.wav"), &[], Some(&old), false).unwrap());
        // A back cover beside the front one.
        let mut file = probe(&path("old.wav"), true).unwrap();
        let back = Picture::unchecked(old.data().to_vec())
            .pic_type(PictureType::CoverBack)
            .mime_type(lofty::picture::MimeType::Png)
            .build();
        primary_tag_mut(&mut file).push_picture(back);
        file.save_to_path(path("old.wav"), WriteOptions::default())
            .unwrap();

        // Without `replace`, a file with art keeps it.
        let kept = copy_with_tags(&path("old.wav"), &path("kept.wav"), &[], Some(&new), false);
        assert!(!kept.unwrap());
        assert_eq!(
            embedded_cover(&path("kept.wav")).unwrap().unwrap(),
            old.data()
        );

        assert!(copy_with_tags(&path("old.wav"), &path("new.wav"), &[], Some(&new), true).unwrap());
        assert_eq!(
            embedded_cover(&path("new.wav")).unwrap().unwrap(),
            new.data()
        );
        let file = probe(&path("new.wav"), true).unwrap();
        let types: Vec<PictureType> = file
            .tags()
            .iter()
            .flat_map(|t| t.pictures())
            .map(|p| p.pic_type())
            .collect();
        let fronts = types.iter().filter(|t| **t == PictureType::CoverFront);
        assert_eq!(fronts.count(), 1);
        assert!(types.contains(&PictureType::CoverBack));
        let _ = fs::remove_dir_all(&dir);
    }

    /// A FLAC file with these Vorbis comments and a few bytes standing for
    /// its audio (lofty's writer expects some after the metadata).
    fn flac_with_comments(path: &Path, comments: &[&str]) {
        let mut b = b"fLaC".to_vec();
        // STREAMINFO: 4096-sample blocks, 44.1 kHz, stereo, 16 bits, no samples.
        b.extend([
            0x00, 0x00, 0x00, 34, 0x10, 0x00, 0x10, 0x00, 0, 0, 0, 0, 0, 0,
        ]);
        let packed: u64 = (44100 << 44) | (1 << 41) | (15 << 36);
        b.extend(packed.to_be_bytes());
        b.extend([0u8; 16]);
        let mut block = Vec::new();
        let vendor = b"coversync";
        block.extend((vendor.len() as u32).to_le_bytes());
        block.extend(vendor);
        block.extend((comments.len() as u32).to_le_bytes());
        for c in comments {
            block.extend((c.len() as u32).to_le_bytes());
            block.extend(c.as_bytes());
        }
        // The last block: VORBIS_COMMENT.
        b.push(0x80 | 4);
        b.extend(&(block.len() as u32).to_be_bytes()[1..]);
        b.extend(block);
        // A frame header's sync code, and some bytes.
        b.extend([0xFF, 0xF8, 0x69, 0x08, 0x00, 0x00, 0x00, 0x00]);
        fs::write(path, b).unwrap();
    }

    #[test]
    fn a_upc_comment_is_read_though_lofty_leaves_it_out() {
        let dir = std::env::temp_dir().join(format!("coversync-upc-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.flac");
        flac_with_comments(&path, &["TITLE=もし、", "upc= 4547366860535 "]);
        assert_eq!(upc(&path).as_deref(), Some("4547366860535"));
        // Not a barcode lofty knows, so not one read_kinds sees.
        assert!(
            !read_kinds(&path, false)
                .unwrap()
                .values
                .contains_key("barcode")
        );
        flac_with_comments(&path, &["TITLE=もし、", "UPC= "]);
        assert_eq!(upc(&path), None);
        flac_with_comments(&path, &["TITLE=もし、"]);
        assert_eq!(upc(&path), None);
        assert_eq!(upc(&dir.join("missing.flac")), None);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn names_held_several_times_are_read_together_when_one_splits() {
        let dir = std::env::temp_dir().join(format!("coversync-multi-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.flac");
        let split = crate::split::Splitter::new(";", &["feat.".into()]);
        flac_with_comments(&path, &["ARTIST=A feat. B", "ARTIST=C", "TITLE=T"]);
        let read = read_kinds_split(&path, false, &split).unwrap();
        assert_eq!(read.values["artist"], "A feat. B;C");
        assert_eq!(
            split.rewrite("artist", &read.values["artist"]).unwrap(),
            "A;B;C"
        );
        // As read_kinds sees it.
        assert_eq!(
            read_kinds(&path, false).unwrap().values["artist"],
            "A feat. B"
        );
        // Nothing to split: the first, as ever, and the file's own left alone.
        flac_with_comments(&path, &["ARTIST=A", "ARTIST=C"]);
        assert_eq!(
            read_kinds_split(&path, false, &split).unwrap().values["artist"],
            "A"
        );
        // Any tag one of them a substitution changes.
        use crate::substitute::{Substitute, Substitution};
        let genre = Substitute::new(&Substitution {
            expression: "s/Rock/Metal/".into(),
            tags: vec!["genre".into()],
        })
        .unwrap();
        let substitutes = split.substituting(vec![genre]);
        flac_with_comments(&path, &["GENRE=Rock", "GENRE=Pop"]);
        let read = read_kinds_split(&path, false, &substitutes).unwrap();
        assert_eq!(read.values["genre"], "Rock;Pop");
        assert_eq!(
            substitutes.rewrite("genre", &read.values["genre"]).unwrap(),
            "Metal;Pop"
        );
        // One that goes, wherever it is.
        let unknown = Substitute::new(&Substitution {
            expression: "s/^Unknown$//".into(),
            tags: vec!["genre".into()],
        })
        .unwrap();
        let drops = crate::split::Splitter::new(";", &[]).substituting(vec![unknown]);
        for comments in [
            ["GENRE=Rock", "GENRE=Unknown"],
            ["GENRE=Unknown", "GENRE=Rock"],
        ] {
            flac_with_comments(&path, &comments);
            let read = read_kinds_split(&path, false, &drops).unwrap();
            assert_eq!(
                drops.rewrite("genre", &read.values["genre"]).unwrap(),
                "Rock"
            );
        }
        // A list keeps its values in order, repeats and all.
        let rename = |expression: &str, tag: &str| {
            crate::split::Splitter::new(";", &[]).substituting(vec![
                Substitute::new(&Substitution {
                    expression: expression.into(),
                    tags: vec![tag.into()],
                })
                .unwrap(),
            ])
        };
        let artists = rename("s/^B$/C/", "artists");
        flac_with_comments(&path, &["ARTISTS=A", "ARTISTS=B", "ARTISTS=A"]);
        let read = read_kinds_split(&path, false, &artists).unwrap();
        assert_eq!(
            artists.rewrite("artists", &read.values["artists"]).unwrap(),
            "A;C;A"
        );
        // Other tags are read by their first value, as before: identifiers
        // stay whole, and a date beside a YEAR alias is the date.
        let isrc = rename("s/-//g", "isrc");
        flac_with_comments(&path, &["ISRC=JP-AB1-23-00001", "ISRC=JP-AB1-23-00002"]);
        let read = read_kinds_split(&path, false, &isrc).unwrap();
        assert_eq!(read.values["isrc"], "JP-AB1-23-00001");
        let month = rename("s/-05-/-06-/", "date");
        flac_with_comments(&path, &["DATE=2003-05-01", "YEAR=2003"]);
        let read = read_kinds_split(&path, false, &month).unwrap();
        assert_eq!(
            month.rewrite("date", &read.values["date"]).unwrap(),
            "2003-06-01"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// A FLAC file's own Vorbis comments: its vendor string and every
    /// comment, as lofty's generic `Tag` doesn't show them.
    fn vorbis(path: &Path) -> (String, Vec<(String, String)>) {
        let mut f = fs::File::open(path).unwrap();
        // As written: no number conversions.
        let options = ParseOptions::new().implicit_conversions(false);
        let flac = lofty::flac::FlacFile::read_from(&mut f, options).unwrap();
        let tag = flac.vorbis_comments().unwrap();
        let items = tag
            .items()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        (tag.vendor().to_string(), items)
    }

    fn has(items: &[(String, String)], key: &str, value: &str) -> bool {
        items.iter().any(|(k, v)| k == key && v == value)
    }

    fn keys<'a>(items: &'a [(String, String)], key: &'a str) -> impl Iterator<Item = &'a str> {
        items
            .iter()
            .filter(move |(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    }

    #[test]
    fn an_import_keeps_the_tags_lofty_has_no_key_for() {
        let dir = std::env::temp_dir().join(format!("coversync-keep-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let (src, dest) = (dir.join("in.flac"), dir.join("out.flac"));
        let comments = [
            "TITLE=Song",
            "ALBUM_JP=僕らのLIVE 君とのLIFE",
            "CDTOC=3+96+2D2B+6256",
            "ORGANIZATION=Lantis",
            "TOTALTRACKS=13",
        ];
        flac_with_comments(&src, &comments);
        let values = [
            ("title", "Song!".to_string()),
            ("track_number", "1".to_string()),
        ];
        copy_with_tags(&src, &dest, &values, None, false).unwrap();
        let (vendor, items) = vorbis(&dest);
        assert!(
            has(&items, "ALBUM_JP", "僕らのLIVE 君とのLIFE"),
            "{items:?}"
        );
        assert!(has(&items, "CDTOC", "3+96+2D2B+6256"), "{items:?}");
        assert!(has(&items, "TITLE", "Song!"));
        assert!(has(&items, "TRACKNUMBER", "1"));
        assert_eq!(keys(&items, "TITLE").count(), 1);
        // Tags lofty knows by another name keep their values, under its name.
        assert!(has(&items, "LABEL", "Lantis"), "{items:?}");
        assert!(has(&items, "TRACKTOTAL", "13"), "{items:?}");
        // The vendor string stays the vendor string, not also an ENCODER comment.
        assert_eq!(vendor, "coversync");
        assert_eq!(keys(&items, "ENCODER").count(), 0, "{items:?}");
        // The source is only read.
        assert_eq!(vorbis(&src).1.len(), comments.len());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_vendor_string_and_encoder_stay_apart() {
        let dir = std::env::temp_dir().join(format!("coversync-vendor-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = |name: &str| dir.join(name);
        flac_with_comments(&path("in.flac"), &["TITLE=Song", "ENCODER=EAC"]);
        let number = [("track_number", "1".to_string())];
        copy_with_tags(&path("in.flac"), &path("a.flac"), &number, None, false).unwrap();
        let (vendor, items) = vorbis(&path("a.flac"));
        assert_eq!(vendor, "coversync");
        assert_eq!(keys(&items, "ENCODER").collect::<Vec<_>>(), ["EAC"]);
        // An edit to the encoder is the ENCODER comment, the vendor string kept.
        let encoder = [("encoder", "X".to_string())];
        copy_with_tags(&path("in.flac"), &path("b.flac"), &encoder, None, false).unwrap();
        let (vendor, items) = vorbis(&path("b.flac"));
        assert_eq!(vendor, "coversync");
        assert_eq!(keys(&items, "ENCODER").collect::<Vec<_>>(), ["X"]);
        // And with no ENCODER comment before, too.
        flac_with_comments(&path("plain.flac"), &["TITLE=Song"]);
        copy_with_tags(&path("plain.flac"), &path("c.flac"), &encoder, None, false).unwrap();
        let (vendor, items) = vorbis(&path("c.flac"));
        assert_eq!(vendor, "coversync");
        assert_eq!(keys(&items, "ENCODER").collect::<Vec<_>>(), ["X"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_tag_edit_keeps_the_tags_lofty_has_no_key_for() {
        let dir = std::env::temp_dir().join(format!("coversync-edit-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.flac");
        flac_with_comments(&path, &["TITLE=Song", "TITLE_KO=노래", "ARTIST=A"]);
        let edit = TagEdit {
            title: Some("New".into()),
            ..Default::default()
        };
        write(&path, &edit).unwrap();
        let (vendor, items) = vorbis(&path);
        assert!(has(&items, "TITLE_KO", "노래"), "{items:?}");
        assert!(has(&items, "TITLE", "New"));
        assert!(has(&items, "ARTIST", "A"));
        assert_eq!(vendor, "coversync");
        assert_eq!(keys(&items, "ENCODER").count(), 0);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_collection_is_a_kind_written_in_each_formats_own_way() {
        use lofty::file::AudioFile;
        use lofty::mp4::AtomIdent;
        let dir = std::env::temp_dir().join(format!("coversync-collection-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = |name: &str| dir.join(name);
        flac_with_comments(&path("a.flac"), &["TITLE=Song", "collection=Old"]);
        assert_eq!(
            read_kinds(&path("a.flac"), false).unwrap().values[rules::COLLECTION],
            "Old"
        );
        fs::write(
            path("a.mp3"),
            include_bytes!("../tests/fixtures/silence.mp3"),
        )
        .unwrap();
        fs::write(
            path("a.m4a"),
            include_bytes!("../tests/fixtures/silence.m4a"),
        )
        .unwrap();
        let set = |file: &Path, value: &str| {
            write_with_kinds(
                file,
                &TagEdit::default(),
                &[(rules::COLLECTION, value.into())],
            )
            .unwrap()
        };
        let options = ParseOptions::new().read_properties(false);
        let open = |name: &str| std::io::BufReader::new(fs::File::open(path(name)).unwrap());
        // As other programs read it.
        let native = |name: &str| -> Option<String> {
            match name {
                "a.flac" => lofty::flac::FlacFile::read_from(&mut open(name), options)
                    .unwrap()
                    .vorbis_comments()?
                    .get("COLLECTION")
                    .map(str::to_string),
                "a.mp3" => lofty::mpeg::MpegFile::read_from(&mut open(name), options)
                    .unwrap()
                    .id3v2()?
                    .get_user_text("COLLECTION")
                    .map(str::to_string),
                _ => lofty::mp4::Mp4File::read_from(&mut open(name), options)
                    .unwrap()
                    .ilst()?
                    .get(&AtomIdent::Freeform {
                        mean: "com.apple.iTunes".into(),
                        name: "COLLECTION".into(),
                    })?
                    .data()
                    .find_map(|d| match d {
                        lofty::mp4::AtomData::UTF8(t) => Some(t.clone()),
                        _ => None,
                    }),
            }
        };
        for name in ["a.flac", "a.mp3", "a.m4a"] {
            let file = path(name);
            set(&file, "Saga");
            set(&file, "Saga 2");
            assert_eq!(native(name).as_deref(), Some("Saga 2"), "{name}");
            assert_eq!(
                read_kinds(&file, false).unwrap().values[rules::COLLECTION],
                "Saga 2",
                "{name}"
            );
            let scanned = read(&file).unwrap();
            assert!(
                scanned.tag_keys.iter().any(|k| k == rules::COLLECTION),
                "{name}"
            );
            assert_eq!(scanned.values[rules::COLLECTION], "Saga 2", "{name}");
            // The editor shows it as the kind, not again with the others.
            let tags = file_tags(&file, ";").unwrap();
            assert_eq!(tags.values[rules::COLLECTION], "Saga 2", "{name}");
            assert!(
                !tags.other.iter().any(|(k, _)| k.contains("COLLECTION")),
                "{name}: {:?}",
                tags.other
            );
            // An edit of other tags keeps it.
            write(
                &file,
                &TagEdit {
                    title: Some("New".into()),
                    ..Default::default()
                },
            )
            .unwrap();
            assert_eq!(native(name).as_deref(), Some("Saga 2"), "{name}");
            set(&file, "");
            assert_eq!(native(name), None, "{name}");
            assert!(
                !read_kinds(&file, false)
                    .unwrap()
                    .values
                    .contains_key(rules::COLLECTION),
                "{name}"
            );
        }
        // The old name in another case went with the first change.
        let (_, items) = vorbis(&path("a.flac"));
        assert!(
            !items
                .iter()
                .any(|(k, _)| k.eq_ignore_ascii_case("COLLECTION")),
            "{items:?}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[cfg(unix)]
    fn a_prepared_copy_is_private_and_named_to_its_owner_first() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("coversync-prepare-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.flac");
        flac_with_comments(&path, &["TITLE=Song"]);
        let (copy, _file) = new_beside(&path).unwrap();
        assert_eq!(
            fs::metadata(&copy).unwrap().permissions().mode() & 0o777,
            0o600
        );
        // Told before a byte is copied; a copy it refuses goes.
        let edit = TagEdit {
            title: Some("New".into()),
            ..Default::default()
        };
        let mut told = None;
        let prepared = prepare_owned(&path, &edit, &[], |c, _| {
            told = Some((c.to_path_buf(), fs::metadata(c).unwrap().len()));
            Ok(())
        })
        .unwrap();
        assert_eq!(told, Some((prepared.copy.clone(), 0)));
        drop(prepared);
        let mut refused = None;
        let err = prepare_owned(&path, &edit, &[], |c, _| {
            refused = Some(c.to_path_buf());
            Err(Error::Invalid("no".into()))
        });
        assert!(err.is_err());
        assert!(!refused.unwrap().exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[cfg(feature = "server")]
    fn flac_pictures_and_kept_tags_go_together() {
        let dir = std::env::temp_dir().join(format!("coversync-flacart-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = |name: &str| dir.join(name);
        flac_with_comments(&path("in.flac"), &["TITLE=Song", "ALBUM_JP=アルバム"]);
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(4, 4)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let art = crate::art::Art::new(png.into_inner())
            .unwrap()
            .picture()
            .unwrap();
        let number = [("track_number", "1".to_string())];
        assert!(
            copy_with_tags(
                &path("in.flac"),
                &path("art.flac"),
                &number,
                Some(&art),
                false
            )
            .unwrap()
        );
        assert_eq!(
            embedded_cover(&path("art.flac")).unwrap().unwrap(),
            art.data()
        );
        assert!(has(&vorbis(&path("art.flac")).1, "ALBUM_JP", "アルバム"));
        // A later edit keeps the picture, once.
        let title = [("title", "New".to_string())];
        copy_with_tags(&path("art.flac"), &path("again.flac"), &title, None, false).unwrap();
        let file = probe(&path("again.flac"), true).unwrap();
        let pictures: usize = file.tags().iter().map(|t| t.pictures().len()).sum();
        assert_eq!(pictures, 1);
        let (_, items) = vorbis(&path("again.flac"));
        assert!(has(&items, "ALBUM_JP", "アルバム"));
        assert!(has(&items, "TITLE", "New"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_edit_keeps_order_ratings_and_flags_as_written() {
        let dir = std::env::temp_dir().join(format!("coversync-order-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = |name: &str| dir.join(name);
        flac_with_comments(
            &path("in.flac"),
            &[
                "ARTIST=A",
                "ARTIST=B",
                "TRACKTOTAL=10",
                "RATING=80",
                "COMPILATION=YES",
                "TITLE=Song",
            ],
        );
        let genre = [("genre", "Anime".to_string())];
        copy_with_tags(&path("in.flac"), &path("out.flac"), &genre, None, false).unwrap();
        let (_, items) = vorbis(&path("out.flac"));
        // The artists in their order: the first is still the track's artist.
        assert_eq!(keys(&items, "ARTIST").collect::<Vec<_>>(), ["A", "B"]);
        assert_eq!(
            read(&path("out.flac")).unwrap().artist.as_deref(),
            Some("A")
        );
        // Values lofty would reinterpret are written as they were.
        assert!(has(&items, "RATING", "80"), "{items:?}");
        assert!(has(&items, "COMPILATION", "YES"), "{items:?}");
        assert!(has(&items, "GENRE", "Anime"));
        // An encoder set to the vendor string, by an edit, is written.
        let encoder = [("encoder", "coversync".to_string())];
        copy_with_tags(&path("in.flac"), &path("enc.flac"), &encoder, None, false).unwrap();
        let (vendor, items) = vorbis(&path("enc.flac"));
        assert_eq!(vendor, "coversync");
        assert_eq!(keys(&items, "ENCODER").collect::<Vec<_>>(), ["coversync"]);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[cfg(feature = "server")]
    fn replacing_art_leaves_a_tag_the_format_cant_write() {
        use lofty::id3::v2::{Frame, Id3v2Tag, PrivateFrame};
        let dir = std::env::temp_dir().join(format!("coversync-roid3-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = |name: &str| dir.join(name);
        let cover = |edge: u32| {
            let mut png = std::io::Cursor::new(Vec::new());
            image::DynamicImage::new_rgb8(edge, edge)
                .write_to(&mut png, image::ImageFormat::Png)
                .unwrap();
            crate::art::Art::new(png.into_inner())
                .unwrap()
                .picture()
                .unwrap()
        };
        // A FLAC behind an ID3v2 tag, which lofty reads but won't write there:
        // a front cover, a title and a private frame.
        flac_with_comments(&path("plain.flac"), &["TITLE=Song"]);
        let mut id3 = Id3v2Tag::new();
        id3.set_title("Song".into());
        id3.insert(Frame::Private(PrivateFrame::new(
            "coversync",
            vec![1, 2, 3],
        )));
        let mut generic: Tag = id3.into();
        generic.push_picture(cover(4));
        let id3: Id3v2Tag = generic.into();
        let mut bytes = Vec::new();
        id3.dump_to(&mut bytes, WriteOptions::default()).unwrap();
        bytes.extend(fs::read(path("plain.flac")).unwrap());
        fs::write(path("in.flac"), bytes).unwrap();
        let new = cover(8);
        assert!(
            copy_with_tags(&path("in.flac"), &path("out.flac"), &[], Some(&new), true).unwrap()
        );
        assert_eq!(
            embedded_cover(&path("out.flac")).unwrap().unwrap(),
            new.data()
        );
        // The ID3v2 tag is as it was, private frame and all.
        let mut f = fs::File::open(path("out.flac")).unwrap();
        let flac = lofty::flac::FlacFile::read_from(&mut f, ParseOptions::new()).unwrap();
        let kept = flac.id3v2().unwrap();
        assert!(kept.into_iter().any(|frame| matches!(
            frame,
            Frame::Private(private)
                if private.owner == "coversync" && private.private_data.as_ref() == [1, 2, 3]
        )));
        assert_eq!(kept.title().as_deref(), Some("Song"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[cfg(feature = "server")]
    fn an_mp3s_ape_tag_is_left_as_it_is() {
        use lofty::ape::{ApeItem, ApeTag};
        use lofty::id3::v2::Id3v2Tag;
        let dir = std::env::temp_dir().join(format!("coversync-mp3ape-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let (src, dest) = (dir.join("in.mp3"), dir.join("out.mp3"));
        fs::write(&src, include_bytes!("../tests/fixtures/silence.mp3")).unwrap();
        let cover = |edge: u32| {
            let mut png = std::io::Cursor::new(Vec::new());
            image::DynamicImage::new_rgb8(edge, edge)
                .write_to(&mut png, image::ImageFormat::Png)
                .unwrap();
            crate::art::Art::new(png.into_inner())
                .unwrap()
                .picture()
                .unwrap()
        };
        // ID3v2 with a front cover; APE with a front cover, a back cover and
        // an item of its own, which an import replacing the cover leaves.
        let mut generic = Tag::new(TagType::Id3v2);
        generic.set_title("Song".into());
        generic.push_picture(cover(4));
        Id3v2Tag::from(generic)
            .save_to_path(&src, WriteOptions::default())
            .unwrap();
        let item = |k: &str, v: ItemValue| ApeItem::new(k.into(), v).unwrap();
        let mut ape = ApeTag::default();
        ape.insert(item(
            "Cover Art (Front)",
            ItemValue::Binary(b"front.jpg\0old".to_vec()),
        ));
        ape.insert(item(
            "Cover Art (Back)",
            ItemValue::Binary(b"back.jpg\0back".to_vec()),
        ));
        ape.insert(item("Ripper", ItemValue::Text("kept".into())));
        ape.save_to_path(&src, WriteOptions::default()).unwrap();
        // Only the ID3v2 tag before the audio changed: the audio and the
        // APE tag after it are as they were, byte for byte.
        let after_id3v2 = |path: &Path| {
            let b = fs::read(path).unwrap();
            let size = b[6..10].iter().fold(0, |n, x| n << 7 | usize::from(*x));
            b[10 + size..].to_vec()
        };
        let before = after_id3v2(&src);
        assert!(before.windows(8).any(|b| b == b"APETAGEX"));
        let new = cover(8);
        assert!(copy_with_tags(&src, &dest, &[("title", "New".into())], Some(&new), true).unwrap());
        assert_eq!(embedded_cover(&dest).unwrap().unwrap(), new.data());
        assert_eq!(after_id3v2(&dest), before);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ratings_and_comments_lofty_cant_name_stay_as_written() {
        let dir = std::env::temp_dir().join(format!("coversync-ratings-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = |name: &str| dir.join(name);
        flac_with_comments(
            &path("in.flac"),
            &["TITLE=Song", "RATING:MusicBee=80", "RATING=60", "=legacy"],
        );
        let genre = [("genre", "Anime".to_string())];
        copy_with_tags(&path("in.flac"), &path("out.flac"), &genre, None, false).unwrap();
        let (_, items) = vorbis(&path("out.flac"));
        // A provider's rating under its own key and scale, and a bare one.
        assert!(has(&items, "RATING:MusicBee", "80"), "{items:?}");
        assert!(has(&items, "RATING", "60"), "{items:?}");
        assert_eq!(
            items
                .iter()
                .filter(|(k, _)| k.starts_with("RATING"))
                .count(),
            2
        );
        assert!(has(&items, "GENRE", "Anime"));
        // A comment with no name, as read.
        assert!(has(&items, "", "legacy"), "{items:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[cfg(feature = "server")]
    fn id3v2_urls_and_untouched_tags_are_kept() {
        use lofty::id3::v2::{Frame, FrameId, Id3v2Tag, UrlLinkFrame};
        let dir = std::env::temp_dir().join(format!("coversync-id3url-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let (src, dest) = (dir.join("in.wav"), dir.join("out.wav"));
        wav_with_info(&src);
        // A RIFF INFO item lofty has no key for, beside the ID3v2 tag.
        let mut f = fs::File::open(&src).unwrap();
        let mut wav = lofty::iff::wav::WavFile::read_from(&mut f, ParseOptions::new()).unwrap();
        drop(f);
        let mut info = wav.remove_riff_info().unwrap();
        info.insert("IXYZ".into(), "kept".into());
        info.save_to_path(&src, WriteOptions::default()).unwrap();
        let mut id3 = Id3v2Tag::new();
        id3.set_title("Song".into());
        id3.insert(Frame::Url(UrlLinkFrame::new(
            FrameId::new("WOAR").unwrap(),
            "https://example.com/artist",
        )));
        id3.save_to_path(&src, WriteOptions::default()).unwrap();
        let values = [("track_number", "1".to_string())];
        copy_with_tags(&src, &dest, &values, None, false).unwrap();
        let mut f = fs::File::open(&dest).unwrap();
        let wav = lofty::iff::wav::WavFile::read_from(&mut f, ParseOptions::new()).unwrap();
        let tag = wav.id3v2().unwrap();
        assert!(tag.into_iter().any(|frame| matches!(
            frame,
            Frame::Url(url) if url.url() == "https://example.com/artist"
        )));
        assert_eq!(tag.track(), Some(1));
        // The RIFF INFO tag wasn't touched.
        assert_eq!(wav.riff_info().unwrap().get("IXYZ"), Some("kept"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn mp4_atoms_lofty_has_no_key_for_are_kept() {
        use lofty::mp4::{Atom, AtomData, AtomIdent, Mp4File};
        let dir = std::env::temp_dir().join(format!("coversync-mp4-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let (src, dest) = (dir.join("in.m4a"), dir.join("out.m4a"));
        fs::write(&src, include_bytes!("../tests/fixtures/silence.m4a")).unwrap();
        let mut ilst = lofty::mp4::Ilst::default();
        ilst.set_title("Song".into());
        ilst.insert(Atom::new(
            AtomIdent::Freeform {
                mean: "com.apple.iTunes".into(),
                name: "CUSTOM".into(),
            },
            AtomData::UTF8("kept".into()),
        ));
        ilst.save_to_path(&src, WriteOptions::default()).unwrap();
        let values = [("track_number", "1".to_string())];
        copy_with_tags(&src, &dest, &values, None, false).unwrap();
        let mut f = fs::File::open(&dest).unwrap();
        let mp4 = Mp4File::read_from(&mut f, ParseOptions::new()).unwrap();
        let ilst = mp4.ilst().unwrap();
        let custom = AtomIdent::Freeform {
            mean: "com.apple.iTunes".into(),
            name: "CUSTOM".into(),
        };
        let kept: Vec<&AtomData> = ilst.get(&custom).unwrap().data().collect();
        assert!(
            matches!(kept[..], [AtomData::UTF8(v)] if v == "kept"),
            "{kept:?}"
        );
        assert_eq!(ilst.title().as_deref(), Some("Song"));
        assert_eq!(ilst.track(), Some(1));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ape_tags_arent_written() {
        let dir = std::env::temp_dir().join(format!("coversync-ape-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let (src, dest) = (dir.join("in.wv"), dir.join("out.wv"));
        fs::write(&src, include_bytes!("../tests/fixtures/silence.wv")).unwrap();
        let refused_whole = || {
            let before = fs::read(&src).unwrap();
            let title = [("title", "New".to_string())];
            let refused = |r: Result<()>| assert!(r.unwrap_err().to_string().contains("APE tag"));
            refused(write_with_kinds(&src, &TagEdit::default(), &title));
            refused(check_kinds(&src, &TagEdit::default(), &title));
            refused(copy_with_tags(&src, &dest, &title, None, false).map(drop));
            assert_eq!(fs::read(&src).unwrap(), before);
            assert!(!dest.exists());
        };
        // Untagged (refused for its format), then with a tag of its own.
        refused_whole();
        let mut ape = lofty::ape::ApeTag::default();
        lofty::tag::Accessor::set_title(&mut ape, "Song".into());
        ape.save_to_path(&src, WriteOptions::default()).unwrap();
        refused_whole();
        let _ = fs::remove_dir_all(&dir);
    }

    /// A FLAC file with no Vorbis comments at all, behind `id3`.
    fn flac_with_only_id3v2(path: &Path, id3: &lofty::id3::v2::Id3v2Tag) {
        let mut b = Vec::new();
        id3.dump_to(&mut b, WriteOptions::default()).unwrap();
        b.extend(b"fLaC");
        // STREAMINFO, the last block: 4096-sample blocks, 44.1 kHz, stereo, 16 bits.
        b.extend([
            0x80, 0x00, 0x00, 34, 0x10, 0x00, 0x10, 0x00, 0, 0, 0, 0, 0, 0,
        ]);
        let packed: u64 = (44100 << 44) | (1 << 41) | (15 << 36);
        b.extend(packed.to_be_bytes());
        b.extend([0u8; 16]);
        b.extend([0xFF, 0xF8, 0x69, 0x08, 0x00, 0x00, 0x00, 0x00]);
        fs::write(path, b).unwrap();
    }

    #[test]
    fn a_rating_from_another_tag_gets_its_providers_key() {
        use lofty::id3::v2::{Frame, Id3v2Tag, PopularimeterFrame};
        let dir = std::env::temp_dir().join(format!("coversync-popm-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = |name: &str| dir.join(name);
        let mut id3 = Id3v2Tag::new();
        id3.set_title("Song".into());
        // Two providers, and one whose name can't be a Vorbis field's.
        id3.insert(Frame::Popularimeter(PopularimeterFrame::new(
            "MusicBee", 196, 0,
        )));
        id3.insert(Frame::Popularimeter(PopularimeterFrame::new(
            "Windows Media Player 9 Series",
            255,
            0,
        )));
        id3.insert(Frame::Popularimeter(PopularimeterFrame::new(
            "a=b@example.org",
            128,
            0,
        )));
        id3.insert(Frame::Popularimeter(PopularimeterFrame::new(
            "a|b@example.org",
            128,
            2,
        )));
        flac_with_only_id3v2(&path("in.flac"), &id3);
        let genre = [("genre", "Anime".to_string())];
        copy_with_tags(&path("in.flac"), &path("out.flac"), &genre, None, false).unwrap();
        let (_, items) = vorbis(&path("out.flac"));
        let ratings: Vec<(&str, &str)> = items
            .iter()
            .filter(|(k, _)| k.starts_with("RATING"))
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        // MusicBee's four stars on its Vorbis scale, under its key; Windows
        // Media Player's on its own.
        assert!(ratings.contains(&("RATING:MusicBee", "80")), "{ratings:?}");
        assert!(
            ratings.contains(&("RATING:Windows Media Player 9 Series", "255")),
            "{ratings:?}"
        );
        // The third, as lofty read it (owner, stars, play count), under RATING.
        assert!(
            ratings.contains(&("RATING", "a=b@example.org|3|0")),
            "{ratings:?}"
        );
        // One with "|" in its owner, under its own key on the default scale.
        assert!(
            ratings.contains(&("RATING:a|b@example.org", "60")),
            "{ratings:?}"
        );
        assert_eq!(ratings.len(), 4, "{ratings:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[cfg(feature = "server")]
    fn two_icons_of_one_kind_leave_the_file_unchanged() {
        let dir = std::env::temp_dir().join(format!("coversync-icons-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = |name: &str| dir.join(name);
        flac_with_comments(&path("in.flac"), &["TITLE=Song"]);
        let icon = |edge: u32| {
            let mut png = std::io::Cursor::new(Vec::new());
            image::DynamicImage::new_rgb8(edge, edge)
                .write_to(&mut png, image::ImageFormat::Png)
                .unwrap();
            Picture::unchecked(png.into_inner())
                .pic_type(PictureType::Icon)
                .mime_type(lofty::picture::MimeType::Png)
                .build()
        };
        // Lofty's own writer puts both in.
        let mut file = probe(&path("in.flac"), true).unwrap();
        let tag = primary_tag_mut(&mut file);
        tag.push_picture(icon(2));
        tag.push_picture(icon(3));
        file.save_to_path(path("in.flac"), WriteOptions::default())
            .unwrap();
        let genre = [("genre", "Anime".to_string())];
        let refused = copy_with_tags(&path("in.flac"), &path("out.flac"), &genre, None, false);
        assert!(refused.unwrap_err().to_string().contains("duplicate icon"));
        assert!(!path("out.flac").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[cfg(feature = "server")]
    fn unsynchronised_id3v2_frames_are_written_back_plainly() {
        use lofty::id3::v2::Frame;
        let dir = std::env::temp_dir().join(format!("coversync-unsync-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let (src, dest) = (dir.join("in.wav"), dir.join("out.wav"));
        // Both the tag and its PRIV frame are unsynchronised: FF 00 00 and
        // FF 00 E0 on disk decode to FF 00 and FF E0.
        let tag = b"ID3\x04\x00\x80\x00\x00\x00\x1c\
                    PRIV\x00\x00\x00\x12\x00\x02coversync\x00\x01\xff\x00\x00\xff\x00\xe0\x02";
        wav_with_id3_chunk(&src, tag);
        let private = |path: &Path| {
            let mut f = fs::File::open(path).unwrap();
            let wav = lofty::iff::wav::WavFile::read_from(&mut f, ParseOptions::new()).unwrap();
            let id3 = wav.id3v2().unwrap();
            let data = id3.into_iter().find_map(|frame| match frame {
                Frame::Private(p) => Some(p.private_data.to_vec()),
                _ => None,
            });
            (data, id3.flags().unsynchronisation)
        };
        let (read, was) = private(&src);
        assert!(was, "the fixture is unsynchronised");
        let expected: &[u8] = &[1, 0xFF, 0x00, 0xFF, 0xE0, 2];
        assert_eq!(read.as_deref(), Some(expected));
        let values = [("track_number", "1".to_string())];
        copy_with_tags(&src, &dest, &values, None, false).unwrap();
        // The data as lofty read it, in a tag no longer unsynchronised.
        let (written, unsync) = private(&dest);
        assert_eq!(written, read);
        assert!(written.is_some());
        assert!(!unsync);
        assert_eq!(
            read_kinds(&dest, false).unwrap().values["track_number"],
            "1"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn ratings_keep_their_order_whatever_the_case_of_their_names() {
        let dir = std::env::temp_dir().join(format!("coversync-rorder-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = |name: &str| dir.join(name);
        flac_with_comments(
            &path("in.flac"),
            &["TITLE=Song", "RATING:MusicBee=80", "rating:MusicBee=60"],
        );
        let genre = [("genre", "Anime".to_string())];
        copy_with_tags(&path("in.flac"), &path("out.flac"), &genre, None, false).unwrap();
        let (_, items) = vorbis(&path("out.flac"));
        let ratings: Vec<(&str, &str)> = items
            .iter()
            .filter(|(k, _)| k.to_ascii_uppercase().starts_with("RATING"))
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        assert_eq!(
            ratings,
            [("RATING:MusicBee", "80"), ("rating:MusicBee", "60")]
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn taking_ratings_out_leaves_the_other_comments_in_order() {
        let dir = std::env::temp_dir().join(format!("coversync-corder-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = |name: &str| dir.join(name);
        flac_with_comments(
            &path("in.flac"),
            &[
                "TITLE=Song",
                "UPC=111",
                "UPC=222",
                "rating:MusicBee=60",
                "=legacy",
                "CDTOC=1+96",
            ],
        );
        let genre = [("genre", "Anime".to_string())];
        copy_with_tags(&path("in.flac"), &path("out.flac"), &genre, None, false).unwrap();
        let (_, items) = vorbis(&path("out.flac"));
        let kept: Vec<(&str, &str)> = items
            .iter()
            .filter(|(k, _)| ["UPC", "", "CDTOC", "rating:MusicBee"].contains(&k.as_str()))
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        assert_eq!(
            kept,
            [
                ("UPC", "111"),
                ("UPC", "222"),
                ("", "legacy"),
                ("CDTOC", "1+96"),
                ("rating:MusicBee", "60"),
            ]
        );
        // The blank that stood in for the rating isn't written.
        assert!(items.iter().all(|(_, v)| !v.is_empty()), "{items:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn a_total_held_twice_is_written_once() {
        // As the live Inbox had them (2026-11-28): a total in its own field
        // and again in the number or under the TOTALTRACKS alias. The
        // imports wrote TRACKTOTAL or DISCTOTAL twice.
        let dir = std::env::temp_dir().join(format!("coversync-total2-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        // Each file, and what it has after a genre-only edit (as a tag save
        // sends): TRACKNUMBER, TRACKTOTAL, DISCNUMBER, DISCTOTAL.
        type Numbers<'a> = [&'a [&'a str]; 4];
        let files: [(&str, &[&str], Numbers); 5] = [
            (
                "alias",
                &["TRACKTOTAL=9", "TRACKNUMBER=1", "TOTALTRACKS=9"],
                [&["1"], &["9"], &[], &[]],
            ),
            // As those imports wrote it: saved again, it has one.
            (
                "twice",
                &["TRACKTOTAL=9", "TRACKNUMBER=1", "TRACKTOTAL=9"],
                [&["1"], &["9"], &[], &[]],
            ),
            (
                "pair",
                &[
                    "DISCNUMBER=1/1",
                    "DISCTOTAL=1",
                    "TRACKTOTAL=8",
                    "TRACKNUMBER=2/8",
                ],
                [&["2"], &["8"], &["1"], &["1"]],
            ),
            // One number written two ways: the first, as it was.
            (
                "padded",
                &["TRACKTOTAL=09", "TRACKNUMBER=01", "TOTALTRACKS= 9"],
                [&["1"], &["09"], &[], &[]],
            ),
            // Two different totals: both stay, as before.
            (
                "differ",
                &["TRACKTOTAL=8", "TRACKNUMBER=1", "TOTALTRACKS=9"],
                [&["1"], &["8", "9"], &[], &[]],
            ),
        ];
        let keys_in_order = ["TRACKNUMBER", "TRACKTOTAL", "DISCNUMBER", "DISCTOTAL"];
        for (name, comments, numbers) in files {
            let src = dir.join(format!("{name}.flac"));
            flac_with_comments(&src, comments);
            // A genre only; then the numbers too, as an import sends every value.
            let edits: [(&[(&str, &str)], Numbers); 2] = [
                (&[("genre", "Anime")], numbers),
                (
                    &[
                        ("genre", "Anime"),
                        ("track_total", "9"),
                        ("disc_number", "1"),
                        ("disc_total", "1"),
                    ],
                    [numbers[0], &["9"], &["1"], &["1"]],
                ),
            ];
            for (e, (edit, expected)) in edits.iter().enumerate() {
                let out = dir.join(format!("{name}-{e}.flac"));
                let values: Vec<(&str, String)> =
                    edit.iter().map(|(k, v)| (*k, v.to_string())).collect();
                copy_with_tags(&src, &out, &values, None, false).unwrap();
                let (_, items) = vorbis(&out);
                for (key, want) in keys_in_order.iter().zip(expected) {
                    let got: Vec<&str> = keys(&items, key).collect();
                    assert_eq!(&got, want, "{name} {e} {key}: {items:?}");
                }
                assert!(
                    !items.iter().any(|(k, _)| k == "TOTALTRACKS"),
                    "{name} {e}: {items:?}"
                );
            }
        }
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn number_pairs_dont_reorder_the_other_comments() {
        let dir = std::env::temp_dir().join(format!("coversync-npair-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = |name: &str| dir.join(name);
        flac_with_comments(
            &path("in.flac"),
            // In this order lofty's alias removal would swap the barcodes.
            &[
                "UPC=111",
                "UPC=222",
                "TOTALTRACKS=10",
                "TRACKNUMBER=1/10",
                "TITLE=Song",
            ],
        );
        let genre = [("genre", "Anime".to_string())];
        copy_with_tags(&path("in.flac"), &path("out.flac"), &genre, None, false).unwrap();
        let (_, items) = vorbis(&path("out.flac"));
        let upc: Vec<&str> = items
            .iter()
            .filter(|(k, _)| k == "UPC")
            .map(|(_, v)| v.as_str())
            .collect();
        assert_eq!(upc, ["111", "222"]);
        // Identify reads the same barcode from the file before and after.
        assert_eq!(super::upc(&path("in.flac")).as_deref(), Some("111"));
        assert_eq!(super::upc(&path("out.flac")).as_deref(), Some("111"));
        // The numbers as coversync writes them, the alias under its usual name.
        assert!(has(&items, "TRACKNUMBER", "1"));
        assert!(has(&items, "TRACKTOTAL", "10"));
        assert!(!items.iter().any(|(k, _)| k == "TOTALTRACKS"), "{items:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_cleared_track_number_doesnt_come_back_from_its_old_name() {
        let dir = std::env::temp_dir().join(format!("coversync-tracknum-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = |name: &str| dir.join(name);
        flac_with_comments(
            &path("in.flac"),
            &["TITLE=Song", "TRACKNUM=2", "TRACKNUMBER=1", "UPC=111"],
        );
        // An unrelated edit: the number under its usual name only.
        let genre = [("genre", "Anime".to_string())];
        copy_with_tags(&path("in.flac"), &path("edit.flac"), &genre, None, false).unwrap();
        let (_, items) = vorbis(&path("edit.flac"));
        assert!(has(&items, "TRACKNUMBER", "1"));
        assert!(!items.iter().any(|(k, _)| k == "TRACKNUM"), "{items:?}");
        // Next to a number that isn't one, the old name stays.
        for (n, canonical) in ["TRACKNUMBER=A1", "TRACKNUMBER="].iter().enumerate() {
            flac_with_comments(
                &path(&format!("vinyl{n}.flac")),
                &["TITLE=Song", "TRACKNUM=2", *canonical],
            );
            copy_with_tags(
                &path(&format!("vinyl{n}.flac")),
                &path(&format!("vinyl{n}-out.flac")),
                &genre,
                None,
                false,
            )
            .unwrap();
            let (_, items) = vorbis(&path(&format!("vinyl{n}-out.flac")));
            assert!(has(&items, "TRACKNUM", "2"), "{canonical}: {items:?}");
        }
        // Cleared: gone under both names.
        let clear = [("track_number", String::new())];
        copy_with_tags(&path("in.flac"), &path("clear.flac"), &clear, None, false).unwrap();
        let (_, items) = vorbis(&path("clear.flac"));
        assert!(
            !items.iter().any(|(k, _)| k.starts_with("TRACKNUM")),
            "{items:?}"
        );
        assert!(has(&items, "UPC", "111"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_flac_with_only_id3v2_gets_no_empty_comment_block() {
        use lofty::id3::v2::Id3v2Tag;
        let dir = std::env::temp_dir().join(format!("coversync-noblock-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = |name: &str| dir.join(name);
        // Only a length (TLEN), which Vorbis comments have no field for.
        let mut generic = Tag::new(TagType::Id3v2);
        generic.insert_text(ItemKey::Length, "1000".into());
        let id3: Id3v2Tag = generic.into();
        flac_with_only_id3v2(&path("in.flac"), &id3);
        assert_eq!(
            read_kinds(&path("in.flac"), false).unwrap().values["length"],
            "1000"
        );
        // Clearing a genre it doesn't have.
        let clear = [("genre", String::new())];
        copy_with_tags(&path("in.flac"), &path("out.flac"), &clear, None, false).unwrap();
        let mut f = fs::File::open(path("out.flac")).unwrap();
        let flac = lofty::flac::FlacFile::read_from(&mut f, ParseOptions::new()).unwrap();
        assert!(flac.vorbis_comments().is_none());
        assert_eq!(
            read_kinds(&path("out.flac"), false).unwrap().values["length"],
            "1000"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn clearing_the_rating_clears_every_rating() {
        let dir = std::env::temp_dir().join(format!("coversync-rclear-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = |name: &str| dir.join(name);
        flac_with_comments(
            &path("in.flac"),
            &["TITLE=Song", "RATING=80", "rating:MusicBee=60", "UPC=111"],
        );
        let clear = [("rating", String::new())];
        copy_with_tags(&path("in.flac"), &path("out.flac"), &clear, None, false).unwrap();
        let (_, items) = vorbis(&path("out.flac"));
        assert!(
            items
                .iter()
                .all(|(k, _)| !k.to_ascii_uppercase().starts_with("RATING")),
            "{items:?}"
        );
        assert!(has(&items, "UPC", "111"));
        // A file whose only comment was its rating keeps its comment block,
        // vendor string and all.
        flac_with_comments(&path("only.flac"), &["RATING=80"]);
        copy_with_tags(
            &path("only.flac"),
            &path("only-out.flac"),
            &clear,
            None,
            false,
        )
        .unwrap();
        let (vendor, items) = vorbis(&path("only-out.flac"));
        assert_eq!(vendor, "coversync");
        assert!(items.is_empty(), "{items:?}");
        let _ = fs::remove_dir_all(&dir);
    }

    /// `wav_with_info`'s WAV with `id3` as its ID3 chunk.
    #[cfg(feature = "server")]
    fn wav_with_id3_chunk(path: &Path, id3: &[u8]) {
        wav_with_info(path);
        let mut wav = fs::read(path).unwrap();
        wav.extend_from_slice(b"ID3 ");
        wav.extend_from_slice(&(id3.len() as u32).to_le_bytes());
        wav.extend_from_slice(id3);
        // RIFF pads an odd-sized chunk; its size doesn't count the pad.
        if id3.len() % 2 == 1 {
            wav.push(0);
        }
        let riff_size = (wav.len() - 8) as u32;
        wav[4..8].copy_from_slice(&riff_size.to_le_bytes());
        fs::write(path, wav).unwrap();
    }

    #[test]
    #[cfg(feature = "server")]
    fn id3v2_frames_lofty_cant_write_back_leave_the_file_unchanged() {
        let dir = std::env::temp_dir().join(format!("coversync-id3refuse-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let values = [("track_number", "1".to_string())];
        // ID3v2.4: a PRIV frame with a data length indicator (flags 00 01),
        // its payload led by the four-byte length.
        let src = dir.join("dli.wav");
        wav_with_id3_chunk(
            &src,
            b"ID3\x04\x00\x00\x00\x00\x00\x1e\
              PRIV\x00\x00\x00\x14\x00\x01\x00\x00\x00\x10coversync\x00\x01\x02\x03\x04\x05\x06",
        );
        let refused = copy_with_tags(&src, &dir.join("dli-out.wav"), &values, None, false);
        assert!(refused.unwrap_err().to_string().contains("length-prefixed"));
        assert!(!dir.join("dli-out.wav").exists());
        // ID3v2.2: a title, and an XYZ frame with no ID3v2.4 name.
        let src = dir.join("v22.wav");
        wav_with_id3_chunk(
            &src,
            b"ID3\x02\x00\x00\x00\x00\x00\x14TT2\x00\x00\x05\x00SongXYZ\x00\x00\x03abc",
        );
        let refused = copy_with_tags(&src, &dir.join("v22-out.wav"), &values, None, false);
        assert!(refused.unwrap_err().to_string().contains("XYZ"));
        assert!(!dir.join("v22-out.wav").exists());
        // ID3v2.3: a chapter by times, holding an XYZ frame with no ID3v2.4
        // name.
        let src = dir.join("nested.wav");
        wav_with_id3_chunk(
            &src,
            b"ID3\x03\x00\x00\x00\x00\x00\x2b\
              CHAP\x00\x00\x00\x21\x00\x00ch0\x00\
              \x00\x00\x00\x00\x00\x00\x03\xe8\xff\xff\xff\xff\xff\xff\xff\xff\
              XYZ\x00\x00\x00\x00\x03\x00\x00abc",
        );
        let refused = copy_with_tags(&src, &dir.join("nested-out.wav"), &values, None, false);
        assert!(refused.unwrap_err().to_string().contains("XYZ"));
        assert!(!dir.join("nested-out.wav").exists());
        // ID3v2.4: a chapter by byte offsets (0 to 100).
        let src = dir.join("offsets.wav");
        wav_with_id3_chunk(
            &src,
            b"ID3\x04\x00\x00\x00\x00\x00\x1e\
              CHAP\x00\x00\x00\x14\x00\x00ch0\x00\
              \x00\x00\x00\x00\x00\x00\x03\xe8\x00\x00\x00\x00\x00\x00\x00\x64",
        );
        let refused = copy_with_tags(&src, &dir.join("offsets-out.wav"), &values, None, false);
        assert!(refused.unwrap_err().to_string().contains("byte-offset"));
        assert!(!dir.join("offsets-out.wav").exists());
        // ID3v2.4: a seek index (ASPI) with no index points.
        let src = dir.join("aspi.wav");
        wav_with_id3_chunk(
            &src,
            b"ID3\x04\x00\x00\x00\x00\x00\x15\
              ASPI\x00\x00\x00\x0b\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x00\x08",
        );
        let refused = copy_with_tags(&src, &dir.join("aspi-out.wav"), &values, None, false);
        assert!(refused.unwrap_err().to_string().contains("ASPI"));
        assert!(!dir.join("aspi-out.wav").exists());
        // ID3v2.4: two root tables of contents, each empty.
        let src = dir.join("ctoc.wav");
        wav_with_id3_chunk(
            &src,
            b"ID3\x04\x00\x00\x00\x00\x00\x22\
              CTOC\x00\x00\x00\x07\x00\x00toc1\x00\x03\x00\
              CTOC\x00\x00\x00\x07\x00\x00toc2\x00\x03\x00",
        );
        let refused = copy_with_tags(&src, &dir.join("ctoc-out.wav"), &values, None, false);
        assert!(
            refused
                .unwrap_err()
                .to_string()
                .contains("multiple root table-of-contents frames (toc2)")
        );
        assert!(!dir.join("ctoc-out.wav").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[cfg(feature = "server")]
    fn a_chapter_by_times_is_kept() {
        use lofty::id3::v2::Frame;
        let dir = std::env::temp_dir().join(format!("coversync-chap-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let (src, dest) = (dir.join("in.wav"), dir.join("out.wav"));
        // ID3v2.4: chapter ch0, 0 to 1000 ms, no byte offsets, titled Intro.
        wav_with_id3_chunk(
            &src,
            b"ID3\x04\x00\x00\x00\x00\x00\x2e\
              CHAP\x00\x00\x00\x24\x00\x00ch0\x00\
              \x00\x00\x00\x00\x00\x00\x03\xe8\xff\xff\xff\xff\xff\xff\xff\xff\
              TIT2\x00\x00\x00\x06\x00\x00\x03Intro",
        );
        let values = [("track_number", "1".to_string())];
        copy_with_tags(&src, &dest, &values, None, false).unwrap();
        let mut f = fs::File::open(&dest).unwrap();
        let wav = lofty::iff::wav::WavFile::read_from(&mut f, ParseOptions::new()).unwrap();
        let chapter = wav
            .id3v2()
            .unwrap()
            .into_iter()
            .find_map(|frame| match frame {
                Frame::Chapter(c) => Some(c.clone()),
                _ => None,
            })
            .expect("the chapter");
        assert_eq!(chapter.id, "ch0");
        assert_eq!(chapter.times, 0..1000);
        assert_eq!(chapter.offsets, u32::MAX..u32::MAX);
        let title = chapter.children.iter().find_map(|f| match f {
            Frame::Text(t) => Some(t.value.to_string()),
            _ => None,
        });
        assert_eq!(title.as_deref(), Some("Intro"));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[cfg(feature = "server")]
    fn id3v2_frames_lofty_has_no_key_for_are_kept() {
        use lofty::id3::v2::{Frame, Id3v2Tag, PrivateFrame};
        let dir = std::env::temp_dir().join(format!("coversync-id3-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let (src, dest) = (dir.join("in.wav"), dir.join("out.wav"));
        wav_with_info(&src);
        // WAV's primary tag: ID3v2, with a user text frame and a private one.
        let mut id3 = Id3v2Tag::new();
        id3.set_title("Song".into());
        id3.insert_user_text("CUSTOM".into(), "kept".into());
        id3.insert(Frame::Private(PrivateFrame::new(
            "coversync",
            vec![1, 2, 3],
        )));
        id3.save_to_path(&src, WriteOptions::default()).unwrap();
        let values = [("track_number", "1".to_string())];
        copy_with_tags(&src, &dest, &values, None, false).unwrap();
        let mut f = fs::File::open(&dest).unwrap();
        let wav = lofty::iff::wav::WavFile::read_from(&mut f, ParseOptions::new()).unwrap();
        let tag = wav.id3v2().unwrap();
        assert_eq!(tag.get_user_text("CUSTOM"), Some("kept"));
        assert!(tag.into_iter().any(|frame| matches!(
            frame,
            Frame::Private(private)
                if private.owner == "coversync" && private.private_data.as_ref() == [1, 2, 3]
        )));
        assert_eq!(tag.title().as_deref(), Some("Song"));
        assert_eq!(tag.track(), Some(1));
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_editor_sees_every_kind_and_the_tags_no_kind_names() {
        let dir = std::env::temp_dir().join(format!("coversync-filetags-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.flac");
        flac_with_comments(
            &path,
            &[
                "TITLE=Song",
                "ARTISTS=Rin",
                "ARTISTS=Riho",
                "LABEL=Lantis",
                "TRACKTOTAL=13",
                "ALBUM_JP=アルバム",
                "CDTOC=1+96",
                "rating:MusicBee=60",
            ],
        );
        let tags = file_tags(&path, "; ").unwrap();
        assert_eq!(tags.values["title"], "Song");
        // Held twice: both, joined as an import writes them.
        assert_eq!(tags.values["artists"], "Rin; Riho");
        assert_eq!(tags.values["label"], "Lantis");
        assert_eq!(tags.values["track_total"], "13");
        assert!(!tags.values.contains_key("album"));
        let other: Vec<(&str, &str)> = tags
            .other
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        assert!(other.contains(&("ALBUM_JP", "アルバム")), "{other:?}");
        assert!(other.contains(&("CDTOC", "1+96")), "{other:?}");
        // A rating lofty can't read, as written; no blanks.
        assert!(other.contains(&("rating:MusicBee", "60")), "{other:?}");
        assert!(other.iter().all(|(_, v)| !v.is_empty()), "{other:?}");
        // Nothing a kind names is "other".
        assert!(
            !other.iter().any(|(k, _)| *k == "LABEL" || *k == "TITLE"),
            "{other:?}"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_edit_sets_any_kind_and_keeps_the_rest() {
        let dir = std::env::temp_dir().join(format!("coversync-kindedit-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.flac");
        flac_with_comments(
            &path,
            &["TITLE=Song", "LABEL=Lantis", "GENRE=Idol", "TITLE_JP=歌"],
        );
        let kinds = [
            ("label", "Lantis Company, Limited".to_string()),
            ("track_total", "13".to_string()),
            ("genre", String::new()),
        ];
        let edit = TagEdit {
            title: Some("Song!".into()),
            ..Default::default()
        };
        write_with_kinds(&path, &edit, &kinds).unwrap();
        let tags = file_tags(&path, "; ").unwrap();
        assert_eq!(tags.values["title"], "Song!");
        assert_eq!(tags.values["label"], "Lantis Company, Limited");
        assert_eq!(tags.values["track_total"], "13");
        // An empty value removes the kind.
        assert!(!tags.values.contains_key("genre"));
        assert!(has(&vorbis(&path).1, "TITLE_JP", "歌"));
        // A bad value writes nothing.
        let bad = [("track_total", "thirteen".to_string())];
        assert!(write_with_kinds(&path, &TagEdit::default(), &bad).is_err());
        assert_eq!(file_tags(&path, "; ").unwrap().values["track_total"], "13");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_editor_doesnt_take_the_vendor_for_an_encoder() {
        let dir = std::env::temp_dir().join(format!("coversync-noenc-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = |name: &str| dir.join(name);
        // The fixture's vendor string is "coversync".
        flac_with_comments(&path("plain.flac"), &["TITLE=Song"]);
        let tags = file_tags(&path("plain.flac"), "; ").unwrap();
        assert!(!tags.values.contains_key("encoder"), "{:?}", tags.values);
        flac_with_comments(&path("enc.flac"), &["TITLE=Song", "ENCODER=flac 1.4"]);
        assert_eq!(
            file_tags(&path("enc.flac"), "; ").unwrap().values["encoder"],
            "flac 1.4"
        );
        // Nor do the index, imports or placement.
        let indexed = read(&path("plain.flac")).unwrap();
        assert!(!indexed.values.contains_key("encoder"));
        assert!(!indexed.tag_keys.iter().any(|k| k == "encoder"));
        assert!(
            !read_kinds(&path("plain.flac"), false)
                .unwrap()
                .values
                .contains_key("encoder")
        );
        assert_eq!(
            read(&path("enc.flac")).unwrap().values["encoder"],
            "flac 1.4"
        );
        assert_eq!(
            read_kinds(&path("enc.flac"), false).unwrap().values["encoder"],
            "flac 1.4"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    /// An MP3 with an ID3v2 tag holding a title, an artist URL (WOAR), a
    /// plain comment, an iTunes one with a description, and a TIPL role
    /// lofty has no key for; and an APE tag of its own.
    #[cfg(feature = "server")]
    fn mp3_with_comments(path: &Path) {
        use lofty::TextEncoding;
        use lofty::id3::v2::{CommentFrame, Frame, FrameId, Id3v2Tag, KeyValueFrame, UrlLinkFrame};
        fs::write(path, include_bytes!("../tests/fixtures/silence.mp3")).unwrap();
        let mut id3 = Id3v2Tag::new();
        id3.set_title("Song".into());
        id3.insert(Frame::Url(UrlLinkFrame::new(
            FrameId::new("WOAR").unwrap(),
            "https://example.org/rin",
        )));
        id3.insert(Frame::Comment(CommentFrame::new(
            TextEncoding::UTF8,
            *b"eng",
            String::new(),
            "Nice",
        )));
        id3.insert(Frame::Comment(CommentFrame::new(
            TextEncoding::UTF8,
            *b"eng",
            "iTunNORM",
            "0000ABCD",
        )));
        let roles: Vec<(std::borrow::Cow<str>, std::borrow::Cow<str>)> =
            vec![("ukulele".into(), "Rin".into())];
        id3.insert(Frame::KeyValue(KeyValueFrame::new(
            FrameId::new("TIPL").unwrap(),
            TextEncoding::UTF8,
            roles,
        )));
        id3.save_to_path(path, WriteOptions::default()).unwrap();
        let mut ape = lofty::ape::ApeTag::default();
        ape.insert(
            lofty::ape::ApeItem::new("Ripper".into(), ItemValue::Text("kept".into())).unwrap(),
        );
        ape.save_to_path(path, WriteOptions::default()).unwrap();
    }

    #[test]
    #[cfg(feature = "server")]
    fn the_editor_reads_every_block_and_what_lofty_holds_as_data() {
        use lofty::TextEncoding;
        use lofty::ape::{ApeItem, ApeTag};
        use lofty::id3::v2::{ExtendedTextFrame, Frame, Id3v2Tag};
        use lofty::mp4::{Atom, AtomData, AtomIdent};
        let dir = std::env::temp_dir().join(format!("coversync-blocks-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = |name: &str| dir.join(name);
        let other = |tags: &FileTags| -> Vec<(String, String)> { tags.other.clone() };
        let has_other = |tags: &FileTags, k: &str, v: &str| {
            tags.other.iter().any(|(key, value)| key == k && value == v)
        };

        // MP3: a URL is a value; a described comment, an unknown role and
        // the APE tag are read-only.
        mp3_with_comments(&path("a.mp3"));
        let tags = file_tags(&path("a.mp3"), "; ").unwrap();
        assert_eq!(tags.values["artist_url"], "https://example.org/rin");
        assert_eq!(tags.values["comment"], "Nice");
        assert!(
            has_other(&tags, "COMM:iTunNORM", "0000ABCD"),
            "{:?}",
            other(&tags)
        );
        assert!(
            has_other(&tags, "TIPL", "ukulele: Rin"),
            "{:?}",
            other(&tags)
        );
        assert!(
            has_other(&tags, "APE · Ripper", "kept"),
            "{:?}",
            other(&tags)
        );

        // MP3: a Lyrics3 tag, which goes before an ID3v1 one. An edit keeps it.
        let lyrics3 = b"LYRICSBEGININD0000200LYR00005HelloETT00008FullName000050LYRICS200";
        let mut bytes = include_bytes!("../tests/fixtures/silence.mp3").to_vec();
        bytes.extend(lyrics3);
        bytes.extend(b"TAGOne");
        bytes.resize(bytes.len() + 122, 0);
        fs::write(path("lyrics.mp3"), bytes).unwrap();
        for title in ["One", "Two"] {
            write_with_kinds(
                &path("lyrics.mp3"),
                &TagEdit::default(),
                &[("title", title.to_string())],
            )
            .unwrap();
            let tags = file_tags(&path("lyrics.mp3"), "; ").unwrap();
            assert_eq!(tags.values["title"], title);
            assert!(
                has_other(&tags, "Lyrics3 · Lyrics", "Hello"),
                "{:?}",
                other(&tags)
            );
        }
        let written = fs::read(path("lyrics.mp3")).unwrap();
        assert!(written.windows(lyrics3.len()).any(|w| w == lyrics3));

        // WAV: RIFF INFO beside the ID3v2 tag the editor shows.
        wav_with_info(&path("a.wav"));
        let mut f = fs::File::open(path("a.wav")).unwrap();
        let mut wav = lofty::iff::wav::WavFile::read_from(&mut f, ParseOptions::new()).unwrap();
        drop(f);
        let mut info = wav.remove_riff_info().unwrap();
        info.insert("IXYZ".into(), "custom".into());
        info.save_to_path(path("a.wav"), WriteOptions::default())
            .unwrap();
        let mut id3 = Id3v2Tag::new();
        id3.set_title("Song".into());
        id3.save_to_path(path("a.wav"), WriteOptions::default())
            .unwrap();
        let tags = file_tags(&path("a.wav"), "; ").unwrap();
        assert!(
            has_other(&tags, "RIFF INFO · IXYZ", "custom"),
            "{:?}",
            other(&tags)
        );
        assert!(
            has_other(&tags, "RIFF INFO · INAM", "Song"),
            "{:?}",
            other(&tags)
        );

        // FLAC: an ID3v2 tag in front of the Vorbis comments, read-only.
        flac_with_comments(&path("plain.flac"), &["TITLE=Song"]);
        let mut id3 = Id3v2Tag::new();
        id3.insert(Frame::UserText(ExtendedTextFrame::new(
            TextEncoding::UTF8,
            "coversync test",
            "custom",
        )));
        let mut bytes = Vec::new();
        id3.dump_to(&mut bytes, WriteOptions::default()).unwrap();
        bytes.extend(fs::read(path("plain.flac")).unwrap());
        fs::write(path("id3.flac"), bytes).unwrap();
        let tags = file_tags(&path("id3.flac"), "; ").unwrap();
        assert_eq!(tags.values["title"], "Song");
        assert!(
            has_other(&tags, "ID3v2 · TXXX:coversync test", "custom"),
            "{:?}",
            other(&tags)
        );

        // M4A: a © code read byte for byte.
        fs::write(
            path("a.m4a"),
            include_bytes!("../tests/fixtures/silence.m4a"),
        )
        .unwrap();
        let mut ilst = lofty::mp4::Ilst::default();
        ilst.set_title("Song".into());
        ilst.insert(Atom::new(
            AtomIdent::Fourcc(*b"\xa9xyz"),
            AtomData::UTF8("x".into()),
        ));
        ilst.save_to_path(path("a.m4a"), WriteOptions::default())
            .unwrap();
        let tags = file_tags(&path("a.m4a"), "; ").unwrap();
        assert!(has_other(&tags, "\u{a9}xyz", "x"), "{:?}", other(&tags));

        // WavPack: a binary compilation flag isn't a value to type over.
        fs::write(path("a.wv"), include_bytes!("../tests/fixtures/silence.wv")).unwrap();
        let mut ape = ApeTag::default();
        ape.insert(ApeItem::new("Title".into(), ItemValue::Text("Song".into())).unwrap());
        ape.insert(ApeItem::new("Compilation".into(), ItemValue::Binary(vec![1])).unwrap());
        ape.save_to_path(path("a.wv"), WriteOptions::default())
            .unwrap();
        let tags = file_tags(&path("a.wv"), "; ").unwrap();
        assert!(!tags.values.contains_key("compilation"));
        assert!(
            tags.other
                .iter()
                .any(|(k, v)| k == "Compilation" && v == "(1 bytes of data)"),
            "{:?}",
            other(&tags)
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[cfg(feature = "server")]
    fn an_edit_writes_a_kind_where_the_file_has_it() {
        let dir = std::env::temp_dir().join(format!("coversync-kindkey-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = |name: &str| dir.join(name);
        let none = TagEdit::default();

        // FLAC: lyrics edited where they are (UNSYNCEDLYRICS), not added
        // beside them.
        flac_with_comments(&path("a.flac"), &["TITLE=Song", "UNSYNCEDLYRICS=old"]);
        write_with_kinds(&path("a.flac"), &none, &[("lyrics", "new".to_string())]).unwrap();
        let (_, items) = vorbis(&path("a.flac"));
        let lyrics: Vec<&(String, String)> =
            items.iter().filter(|(k, _)| k.contains("LYRICS")).collect();
        assert_eq!(lyrics, [&("UNSYNCEDLYRICS".to_string(), "new".to_string())]);

        // MP3: the plain comment changes, the described one stays; lyrics
        // go where ID3v2 has them; a URL stays a URL.
        mp3_with_comments(&path("a.mp3"));
        let kinds = [
            ("comment", "Better".to_string()),
            ("lyrics", "La la".to_string()),
            ("artist_url", "https://example.org/riho".to_string()),
        ];
        write_with_kinds(&path("a.mp3"), &none, &kinds).unwrap();
        let tags = file_tags(&path("a.mp3"), "; ").unwrap();
        assert_eq!(tags.values["comment"], "Better");
        assert_eq!(tags.values["lyrics"], "La la");
        assert_eq!(tags.values["artist_url"], "https://example.org/riho");
        assert!(
            tags.other
                .contains(&("COMM:iTunNORM".into(), "0000ABCD".into()))
        );
        // Clearing the comment leaves the described one too.
        write_with_kinds(&path("a.mp3"), &none, &[("comment", String::new())]).unwrap();
        let tags = file_tags(&path("a.mp3"), "; ").unwrap();
        assert!(!tags.values.contains_key("comment"));
        assert!(
            tags.other
                .contains(&("COMM:iTunNORM".into(), "0000ABCD".into()))
        );

        // M4A: a compilation flag MP4 can't hold is refused, not dropped.
        fs::write(
            path("a.m4a"),
            include_bytes!("../tests/fixtures/silence.m4a"),
        )
        .unwrap();
        let yes = [("compilation", "yes".to_string())];
        let refused = write_with_kinds(&path("a.m4a"), &none, &yes).unwrap_err();
        assert!(refused.to_string().contains("Compilation"), "{refused}");
        write_with_kinds(&path("a.m4a"), &none, &[("compilation", "1".to_string())]).unwrap();
        assert!(
            file_tags(&path("a.m4a"), "; ")
                .unwrap()
                .values
                .contains_key("compilation")
        );

        // Checked before writing: a kind the format has no field for.
        let publisher = [("publisher", "Lantis".to_string())];
        assert!(check_kinds(&path("a.m4a"), &TagEdit::default(), &publisher).is_err());
        assert!(check_kinds(&path("a.flac"), &TagEdit::default(), &publisher).is_ok());
        let _ = fs::remove_dir_all(&dir);
    }

    /// Dates the server reads whole, and ones it doesn't (the form's looser
    /// check, in tag-form.test.ts, passes every one it reads whole).
    const DATES_READ_WHOLE: &[&str] = &[
        "2010",
        "2010-08",
        "2010-08-25",
        "2010.08.25",
        "2010.8.25",
        "20100825",
        "201008",
        "2010-08-25T12",
        "2010-08-25T12:30:45",
        "20100825T1230",
        "2010.08.25T12:30",
        "2010-08-25Z",
        "2010-08-25T",
        "2024-6-3T14:8:49",
        "2024- 6-03",
        "2024-6-03",
        "2024-06-03T1:02",
        "2024- 6",
        "2024-06- 3",
        "2024.6.03",
        "2024-06-03T 1:02",
        "2024-06-03T14:08:49Z",
        "2024-6-03Z",
        "202406",
        "2024-6 -03",
        "2024-06-03T1 :02",
        "2024-6 Z",
        "20240603T 1",
        "20240603T14 8",
        "2024 6 3",
        "2024 6",
        "20246 03",
        "999 -06",
        "2024-06-3 T",
    ];
    const DATES_READ_IN_PART: &[&str] = &[
        "2010-08-25 12:30",
        "2010-8-5",
        "2010/08/25",
        "2010-08-25T1230",
        "2010-08-25T12.30",
        "10-08-25",
        "summer",
        "2024-6",
        "2024-6-3",
        "2024-06-3",
        "2024-06-03T01:2",
        "2024-6-03T14:08:4",
        "2024-06 -03",
        "2010-08-25T01:30 PM",
        "2024 6 03",
        "2024 603",
        "2024-06-",
        "2024-06-03T12:",
        "2024-06-03T12:Z",
        "2024-06-T",
        "2024-06-03T12T",
        "2024-06-03T00T",
    ];

    #[test]
    fn dates_are_refused_unless_lofty_reads_every_part() {
        for date in DATES_READ_WHOLE {
            assert!(validate_kind("date", date).is_ok(), "{date}");
        }
        for date in DATES_READ_IN_PART {
            assert!(validate_kind("date", date).is_err(), "{date}");
        }
    }

    /// Damaged AAC: frames whose length is less than their own header, which
    /// lofty 0.25 read again and again (the sample is from its fix).
    // Bugs caught: 0, False positives: 0
    #[test]
    fn a_damaged_aac_file_is_read_in_finite_time() {
        let dir = std::env::temp_dir().join(format!("coversync-aac-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("damaged.aac");
        let mut bytes = b"RS\0mvhdhdlp\0Nsvpk".to_vec();
        bytes.extend([0xFF, 0xF1, 0, 0, 0, b'p', b'k', 0xFF, 0xF1, 0, 0, 0, 0]);
        bytes.extend(b"\xFF\xFF\xE6hd\0\0\0\0\xFF\xFF\xE6hdlp\0\xFFi\0\0\0\0\0diE");
        fs::write(&path, bytes).unwrap();
        // On a thread of its own, so a read that never ends fails the test.
        let (done, finished) = std::sync::mpsc::channel();
        std::thread::spawn(move || done.send(read(&path).is_err()));
        let refused = finished.recv_timeout(std::time::Duration::from_secs(20));
        assert_eq!(refused, Ok(true));
        let _ = fs::remove_dir_all(&dir);
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn a_whole_date_in_an_id3v23_year_frame_is_read_and_kept() {
        let dir = std::env::temp_dir().join(format!("coversync-tyer-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.mp3");
        // Byte by byte, as lofty doesn't write ID3v2.3's TYER.
        let mut file = b"ID3\x03\x00\x00\x00\x00\x00\x15TYER\0\0\0\x0b\0\0\x002010-08-25".to_vec();
        file.extend(include_bytes!("../tests/fixtures/silence.mp3"));
        fs::write(&path, file).unwrap();
        let tags = read(&path).unwrap();
        assert_eq!(
            (tags.year, tags.values["date"].as_str()),
            (Some(2010), "2010-08-25")
        );
        // An edit of another tag leaves it.
        let edit = TagEdit {
            title: Some("Song".into()),
            ..Default::default()
        };
        write(&path, &edit).unwrap();
        assert_eq!(read(&path).unwrap().values["date"], "2010-08-25");
        let _ = fs::remove_dir_all(&dir);
    }

    /// An MP3 with an ID3v2 tag of `version` made of `frames`, byte by byte.
    fn mp3_with_frames(path: &Path, version: u8, frames: &[(&str, &[u8])]) {
        let synchsafe = |n: usize| [21, 14, 7, 0].map(|shift| (n >> shift) as u8 & 0x7F);
        let mut tag = Vec::new();
        for (id, body) in frames {
            tag.extend(id.as_bytes());
            match version {
                2 => tag.extend(&(body.len() as u32).to_be_bytes()[1..]),
                3 => tag.extend((body.len() as u32).to_be_bytes()),
                _ => tag.extend(synchsafe(body.len())),
            }
            if version > 2 {
                tag.extend([0, 0]);
            }
            tag.extend(*body);
        }
        let mut file = vec![b'I', b'D', b'3', version, 0, 0];
        file.extend(synchsafe(tag.len()));
        file.extend(tag);
        file.extend(include_bytes!("../tests/fixtures/silence.mp3"));
        fs::write(path, file).unwrap();
    }

    /// Whether the ID3v2.4 tag of the MP3 at `path` has the frame, as is.
    fn has_frame(path: &Path, id: &str, body: &[u8]) -> bool {
        let mut frame = id.as_bytes().to_vec();
        frame.extend([21, 14, 7, 0].map(|shift| (body.len() >> shift) as u8 & 0x7F));
        frame.extend([0, 0]);
        frame.extend(body);
        let file = fs::read(path).unwrap();
        file[3] == 4 && file.windows(frame.len()).any(|w| w == frame)
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn an_mp3s_unreadable_fields_are_left_out_but_kept_by_edits() {
        let dir = std::env::temp_dir().join(format!("coversync-unread-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let (path, copy) = (dir.join("a.mp3"), dir.join("copy.mp3"));
        let long = [b"\0".as_slice(), &b"some time in 2010, ".repeat(20)].concat();
        // The tag's version, its unreadable frames, their names in the
        // ID3v2.4 tag an edit writes, and the date read from the file.
        type Case<'a> = (u8, &'a [(&'a str, &'a [u8])], &'a [&'a str], &'a str);
        let refused: &[Case] = &[
            (4, &[("TDRC", b"\x032010/08/25")], &["TDRC"], ""),
            (
                4,
                &[("TDRC", b"\x01\xFF\xFE1\x000\0/\x008\0")],
                &["TDRC"],
                "",
            ),
            (4, &[("TDRC", b"\x032010\x002011")], &["TDRC"], ""),
            (4, &[("TDRL", &long)], &["TDRL"], ""),
            (4, &[("COMM", b"\x03eng")], &["COMM"], ""),
            (4, &[("USLT", b"\x03eng")], &["USLT"], ""),
            (4, &[("TIPL", b"\x03")], &["TIPL"], ""),
            (4, &[("POPM", b"\0\x05")], &["POPM"], ""),
            // Several, two of them under one name.
            (
                4,
                &[("TXXX", b"\x03"), ("TDRC", b"\x03May"), ("TXXX", b"\0")],
                &["TXXX", "TDRC", "TXXX"],
                "",
            ),
            (3, &[("TYER", b"\x002010/08/25")], &["TDRC"], ""),
            (3, &[("TORY", &long)], &["TDOR"], ""),
            (3, &[("COMM", b"\0eng")], &["COMM"], ""),
            (2, &[("TYE", b"\x002010/08/25")], &["TDRC"], ""),
            (2, &[("COM", b"\0eng")], &["COMM"], ""),
        ];
        // Dates that lofty drops or cuts short without refusing the file.
        let cut_short: &[Case] = &[
            (4, &[("TDRC", b"\x0399")], &["TDRC"], ""),
            (
                4,
                &[("TDRC", b"\x032010-08-25 12:30")],
                &["TDRC"],
                "2010-08-25",
            ),
            (3, &[("TYER", b"\x002010/08/25 12:30")], &["TDRC"], "2010"),
            (2, &[("TYE", b"\x0099")], &["TDRC"], ""),
            // Read in part, but whole with the day and month beside it.
            (
                3,
                &[("TYER", b"\x002010-00-00"), ("TDAT", b"\x002508")],
                &[],
                "2010-08-25",
            ),
        ];
        for (n, (version, unread, names, date)) in refused.iter().chain(cut_short).enumerate() {
            // A title, and a frame lofty has no key for: in ID3v2.3, one with
            // a name an unreadable frame could go by during the edit.
            let (title, other, other_saved) = match version {
                2 => ("TT2", "MCI", "MCDI"),
                3 => ("TIT2", "Q000", "Q000"),
                _ => ("TIT2", "PRIV", "PRIV"),
            };
            let mut frames: Vec<(&str, &[u8])> = vec![(title, b"\0Song")];
            frames.extend(*unread);
            frames.push((other, b"us\0kept"));
            mp3_with_frames(&path, *version, &frames);
            let whole = read_whole_file(&path, ParseOptions::new());
            assert_eq!(whole.is_err(), n < refused.len(), "{unread:?}");
            if let Err(e) = whole {
                // The log says which field it is.
                assert!(e.to_string().contains(names[0]), "{e}");
            }

            let check = |path: &Path| {
                let tags = read(path).unwrap();
                assert_eq!(tags.title.as_deref(), Some("Song"), "{unread:?}");
                let read_date = tags.values.get("date").map_or("", String::as_str);
                assert_eq!(read_date, *date, "{unread:?}");
                assert_eq!(file_tags(path, "; ").unwrap().values["title"], "Song");
            };
            let check_saved = |path: &Path| {
                check(path);
                assert!(has_frame(path, other_saved, b"us\0kept"), "{unread:?}");
                for ((_, body), name) in unread.iter().zip(*names) {
                    assert!(has_frame(path, name, body), "{unread:?}");
                }
            };
            check(&path);
            // As an import copies it, then edited twice: the second edit
            // reads what the first wrote.
            let genre = [("genre", "Rock".to_string())];
            check_kinds(&path, &TagEdit::default(), &genre).unwrap();
            let _ = fs::remove_file(&copy);
            copy_with_tags(&path, &copy, &genre, None, false).unwrap();
            check_saved(&copy);
            for album in ["One", "Two"] {
                let edit = TagEdit {
                    album: Some(album.into()),
                    ..Default::default()
                };
                write(&path, &edit).unwrap();
                check_saved(&path);
                assert_eq!(read(&path).unwrap().album.as_deref(), Some(album));
            }
        }
        let _ = fs::remove_dir_all(&dir);
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn a_date_typed_or_cleared_replaces_one_that_cant_be_read() {
        let dir = std::env::temp_dir().join(format!("coversync-baddate-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.mp3");
        let (date, comment) = (b"\x002010/08/25", b"\0eng");
        for typed in ["2010-08-25", ""] {
            mp3_with_frames(&path, 3, &[("TYER", date), ("COMM", comment)]);
            let edit = TagEdit {
                year: Some(typed.into()),
                ..Default::default()
            };
            write_with_kinds(&path, &edit, &[("comment", "Hello".into())]).unwrap();
            assert!(!has_frame(&path, "TDRC", date), "{typed}");
            let values = read(&path).unwrap().values;
            assert_eq!(values.get("date").map_or("", String::as_str), typed);
            // A tag can have several comments, so the unreadable one stays.
            assert_eq!(values["comment"], "Hello");
            assert!(has_frame(&path, "COMM", comment), "{typed}");
        }
        // Cleared with nothing else in the tag, which goes with it.
        mp3_with_frames(&path, 4, &[("TDRC", b"\x032010/08/25")]);
        write_with_kinds(&path, &TagEdit::default(), &[("date", String::new())]).unwrap();
        assert!(!read(&path).unwrap().values.contains_key("date"));
        let _ = fs::remove_dir_all(&dir);
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn an_unreadable_field_an_edit_couldnt_keep_leaves_the_file_unchanged() {
        let dir = std::env::temp_dir().join(format!("coversync-unkept-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.mp3");
        let edit = TagEdit {
            album: Some("Album".into()),
            ..Default::default()
        };
        let title: (&str, &[u8]) = ("TIT2", b"\0Song");
        let comment: (&str, &[u8]) = ("COMM", b"\0eng");
        // Dropped without a word: the file as such can be read.
        let date: (&str, &[u8]) = ("TDRC", b"\x0399");
        // A chapter by times, which holds that comment.
        let chapter = b"ch0\0\0\0\0\0\0\0\x03\xE8\xFF\xFF\xFF\xFF\xFF\xFF\xFF\xFF\
            COMM\0\0\0\x04\0\0\0eng";
        // The tag's flags, and those of the frame after the title.
        let (tag_flags, frame_flags) = (5, 10 + 10 + title.1.len() + 9);
        for (frame, at, flags, what) in [
            (("CHAP", chapter.as_slice()), tag_flags, 0, "CHAP"),
            (comment, tag_flags, 0x80, "unsynchronized"),
            (comment, frame_flags, 0x02, "specially encoded COMM"),
            (date, frame_flags, 0x02, "specially encoded TDRC"),
        ] {
            mp3_with_frames(&path, 4, &[title, frame]);
            let mut before = fs::read(&path).unwrap();
            before[at] = flags;
            fs::write(&path, &before).unwrap();
            assert_eq!(read(&path).unwrap().title.as_deref(), Some("Song"));
            let checked = check_kinds(&path, &edit, &[]).unwrap_err().to_string();
            let refused = write(&path, &edit).unwrap_err().to_string();
            assert_eq!(checked, refused);
            assert!(refused.contains(what), "{refused}");
            assert!(refused.contains("it wasn't modified"), "{refused}");
            assert_eq!(fs::read(&path).unwrap(), before);
            assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        }
        // Of a track number and total in one frame, neither is known.
        mp3_with_frames(&path, 4, &[title, ("TRCK", b"\x095/12")]);
        let before = fs::read(&path).unwrap();
        let (number, total) = (("track_number", "5".into()), ("track_total", "12".into()));
        for half in [&number, &total] {
            let refused = write_with_kinds(&path, &TagEdit::default(), std::slice::from_ref(half));
            let refused = refused.unwrap_err().to_string();
            assert!(refused.contains("set both"), "{refused}");
            assert_eq!(fs::read(&path).unwrap(), before);
        }
        write_with_kinds(&path, &TagEdit::default(), &[number, total]).unwrap();
        assert!(has_frame(&path, "TRCK", b"\x035/12"));
        let _ = fs::remove_dir_all(&dir);
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn a_file_whose_audio_is_cut_off_isnt_imported_with_new_tags() {
        let dir = std::env::temp_dir().join(format!("coversync-noaudio-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let (path, dest) = (dir.join("a.mp3"), dir.join("copy.mp3"));
        mp3_with_frames(&path, 4, &[("TIT2", b"\0Song")]);
        // Cut off within the first frame of audio: the tag can still be read.
        let audio = include_bytes!("../tests/fixtures/silence.mp3").len();
        let mut cut = fs::read(&path).unwrap();
        cut.truncate(cut.len() - audio + 40);
        fs::write(&path, cut).unwrap();
        assert!(probe_tags(&path, false).is_ok());
        let genre = [("genre", "Rock".to_string())];
        assert!(copy_with_tags(&path, &dest, &genre, None, false).is_err());
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
        let _ = fs::remove_dir_all(&dir);
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn each_of_two_alike_unreadable_frames_has_to_be_kept() {
        let dir = std::env::temp_dir().join(format!("coversync-alike-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.mp3");
        let comment: (&str, &[u8]) = ("COMM", b"\x03eng");
        mp3_with_frames(&path, 4, &[comment, comment]);
        let (_, aside) = open_to_edit(&path, tags_only(true)).unwrap();
        assert!(unread::all_kept(&fs::read(&path).unwrap(), &aside));
        mp3_with_frames(&path, 4, &[comment]);
        assert!(!unread::all_kept(&fs::read(&path).unwrap(), &aside));
        let _ = fs::remove_dir_all(&dir);
    }

    // Bugs caught: 1, False positives: 0
    #[test]
    #[cfg(feature = "server")]
    fn mp3_comments_dates_and_numbers_as_their_formats_hold_them() {
        use lofty::TextEncoding;
        use lofty::id3::v2::{CommentFrame, Frame, Id3v2Tag, UniqueFileIdentifierFrame};
        let dir = std::env::temp_dir().join(format!("coversync-mp3fmt-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = |name: &str| dir.join(name);
        let none = TagEdit::default();
        let comment = |lang: &[u8; 3], description: &str, text: &str| {
            Frame::Comment(CommentFrame::new(
                TextEncoding::UTF8,
                *lang,
                description.to_string(),
                text.to_string(),
            ))
        };

        // Only an iTunes comment: no comment, to the index or the rules.
        fs::write(
            path("itunes.mp3"),
            include_bytes!("../tests/fixtures/silence.mp3"),
        )
        .unwrap();
        let mut id3 = Id3v2Tag::new();
        id3.set_title("Song".into());
        id3.insert(comment(b"eng", "iTunNORM", "0000ABCD"));
        // A binary file identifier, shown as hex.
        id3.insert(Frame::UniqueFileIdentifier(UniqueFileIdentifierFrame::new(
            "x".to_string(),
            vec![0xFF, 0x00],
        )));
        id3.save_to_path(path("itunes.mp3"), WriteOptions::default())
            .unwrap();
        assert!(
            !read_kinds(&path("itunes.mp3"), false)
                .unwrap()
                .values
                .contains_key("comment")
        );
        let file = probe(&path("itunes.mp3"), false).unwrap();
        assert!(!rules::present(file.primary_tag().unwrap()).contains(&"comment"));
        let tags = file_tags(&path("itunes.mp3"), "; ").unwrap();
        assert!(
            tags.other.contains(&("UFID:x".into(), "ff00".into())),
            "{:?}",
            tags.other
        );

        // Plain comments in two languages: more than one field holds.
        fs::write(
            path("two.mp3"),
            include_bytes!("../tests/fixtures/silence.mp3"),
        )
        .unwrap();
        let mut id3 = Id3v2Tag::new();
        id3.insert(comment(b"eng", "", "Nice"));
        id3.insert(comment(b"jpn", "", "いい"));
        id3.save_to_path(path("two.mp3"), WriteOptions::default())
            .unwrap();
        let refused = write_with_kinds(&path("two.mp3"), &none, &[("comment", "One".to_string())]);
        assert!(
            refused
                .unwrap_err()
                .to_string()
                .contains("multiple language variants")
        );

        // ID3v2.3: TYER and TDAT are the date, not other tags too. (Lofty
        // doesn't write them, so the tag is built byte by byte.)
        let mut v23 = b"ID3\x03\x00\x00\x00\x00\x00\x2d".to_vec();
        for (id, text) in [(b"TIT2", b"Song"), (b"TYER", b"2010"), (b"TDAT", b"2508")] {
            v23.extend(id);
            v23.extend(5u32.to_be_bytes());
            v23.extend([0, 0, 0]);
            v23.extend(text);
        }
        v23.extend(include_bytes!("../tests/fixtures/silence.mp3"));
        fs::write(path("v23.mp3"), v23).unwrap();
        let tags = file_tags(&path("v23.mp3"), "; ").unwrap();
        assert!(tags.values.contains_key("date"), "{:?}", tags.values);
        assert!(
            !tags
                .other
                .iter()
                .any(|(k, _)| k == "TYER" || k == "TDAT" || k == "TDRC"),
            "{:?}",
            tags.other
        );

        // Label and Publisher are one frame (TPUB): two values can't both be.
        let both = [
            ("label", "Lantis".to_string()),
            ("publisher", "Bandai".to_string()),
        ];
        let refused = write_with_kinds(&path("itunes.mp3"), &none, &both).unwrap_err();
        assert!(
            refused.to_string().contains("alongside the other tags"),
            "{refused}"
        );
        // The same value in both is one value.
        let same = [
            ("label", "Lantis".to_string()),
            ("publisher", "Lantis".to_string()),
        ];
        write_with_kinds(&path("itunes.mp3"), &none, &same).unwrap();
        assert_eq!(
            file_tags(&path("itunes.mp3"), "; ").unwrap().values["publisher"],
            "Lantis"
        );
        // The album and track fields check dates as the kinds do.
        let year = TagEdit {
            year: Some("2010-08-25 12:30".into()),
            ..Default::default()
        };
        assert!(validate(&year).is_err());
        assert!(write(&path("itunes.mp3"), &year).is_err());

        // MP4 holds a track number up to 65535.
        fs::write(
            path("a.m4a"),
            include_bytes!("../tests/fixtures/silence.m4a"),
        )
        .unwrap();
        let big = [("track_number", "65536".to_string())];
        assert!(write_with_kinds(&path("a.m4a"), &none, &big).is_err());
        write_with_kinds(
            &path("a.m4a"),
            &none,
            &[("track_number", "65535".to_string())],
        )
        .unwrap();
        assert_eq!(
            file_tags(&path("a.m4a"), "; ").unwrap().values["track_number"],
            "65535"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    #[cfg(feature = "server")]
    fn values_the_format_writes_its_own_way_are_kept_and_dropped_ones_refused() {
        let dir = std::env::temp_dir().join(format!("coversync-norm-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = |name: &str| dir.join(name);
        let none = TagEdit::default();
        let kinds = |pairs: &[(&'static str, &str)]| -> Vec<(&'static str, String)> {
            pairs.iter().map(|(k, v)| (*k, v.to_string())).collect()
        };

        // MP3: a dotted original date and a numeric genre, as ID3v2 has them.
        fs::write(
            path("a.mp3"),
            include_bytes!("../tests/fixtures/silence.mp3"),
        )
        .unwrap();
        write_with_kinds(
            &path("a.mp3"),
            &none,
            &kinds(&[("original_date", "2010.08.25"), ("genre", "17")]),
        )
        .unwrap();
        let tags = file_tags(&path("a.mp3"), "; ").unwrap();
        assert_eq!(tags.values["genre"], "Rock");
        assert!(
            tags.values["original_date"].starts_with("2010-08-25"),
            "{:?}",
            tags.values
        );
        // A month 13 ID3v2 can't encode: refused, nothing written.
        let refused = write_with_kinds(&path("a.mp3"), &none, &kinds(&[("date", "2024-13-01")]));
        assert!(refused.is_err());

        // M4A: an explicit advisory of 4 is MP4's 1; 3 is dropped, and a
        // track number of 3 beside it doesn't hide that.
        fs::write(
            path("a.m4a"),
            include_bytes!("../tests/fixtures/silence.m4a"),
        )
        .unwrap();
        write_with_kinds(&path("a.m4a"), &none, &kinds(&[("advisory", "4")])).unwrap();
        let refused = write_with_kinds(
            &path("a.m4a"),
            &none,
            &kinds(&[("advisory", "3"), ("track_number", "3")]),
        );
        assert!(refused.unwrap_err().to_string().contains("'3'"));

        // A field and a kind for the same tag: only the kind's value (applied
        // after) has to fit.
        let field = TagEdit {
            track_no: Some("65536".into()),
            ..Default::default()
        };
        write_with_kinds(&path("a.m4a"), &field, &kinds(&[("track_number", "1")])).unwrap();
        assert!(check_kinds(&path("a.m4a"), &field, &kinds(&[("track_number", "1")])).is_ok());
        assert_eq!(
            file_tags(&path("a.m4a"), "; ").unwrap().values["track_number"],
            "1"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    // Bugs caught: 1, False positives: 0
    #[test]
    #[cfg(feature = "server")]
    fn id3v2_dates_urls_and_pairs_as_they_are_written() {
        let dir = std::env::temp_dir().join(format!("coversync-id3pairs-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let path = |name: &str| dir.join(name);
        let none = TagEdit::default();
        let kinds = |pairs: &[(&'static str, &str)]| -> Vec<(&'static str, String)> {
            pairs.iter().map(|(k, v)| (*k, v.to_string())).collect()
        };
        fs::write(
            path("a.mp3"),
            include_bytes!("../tests/fixtures/silence.mp3"),
        )
        .unwrap();
        // An original or release date ID3v2 would read only part of.
        for kind in ["original_date", "release_date"] {
            let refused =
                write_with_kinds(&path("a.mp3"), &none, &kinds(&[(kind, "2010-08-25 12:30")]));
            assert!(refused.is_err(), "{kind}");
        }
        // A URL ID3v2 can't hold (its URL frames are Latin-1).
        let refused = write_with_kinds(
            &path("a.mp3"),
            &none,
            &kinds(&[("artist_url", "https://例え.jp")]),
        );
        assert!(refused.is_err());
        // A movement number and total, in either order: both kept (MVIN).
        for pair in [
            [("movement_number", "2"), ("movement_total", "4")],
            [("movement_total", "4"), ("movement_number", "2")],
        ] {
            write_with_kinds(&path("a.mp3"), &none, &kinds(&pair)).unwrap();
            let values = file_tags(&path("a.mp3"), "; ").unwrap().values;
            assert_eq!(values["movement_number"], "2");
            assert_eq!(values["movement_total"], "4");
        }
        // A total changed beside another field, the number left as it is.
        write_with_kinds(&path("a.mp3"), &none, &kinds(&[("movement_number", "2")])).unwrap();
        write_with_kinds(
            &path("a.mp3"),
            &none,
            &kinds(&[("movement_total", "5"), ("title", "Song")]),
        )
        .unwrap();
        let values = file_tags(&path("a.mp3"), "; ").unwrap().values;
        assert_eq!(
            (
                values["movement_number"].as_str(),
                values["movement_total"].as_str()
            ),
            ("2", "5")
        );
        // Encoder and Encoder settings are one field (TSSE), read as Encoder
        // settings: a new one of either replaces what the file has there.
        write_with_kinds(
            &path("a.mp3"),
            &none,
            &kinds(&[("encoder_settings", "-V0")]),
        )
        .unwrap();
        write_with_kinds(&path("a.mp3"), &none, &kinds(&[("encoder", "LAME")])).unwrap();
        let values = file_tags(&path("a.mp3"), "; ").unwrap().values;
        assert_eq!(values["encoder_settings"], "LAME");
        assert!(!values.contains_key("encoder"));
        // So are Label and Publisher (TPUB), read as Publisher.
        write_with_kinds(&path("a.mp3"), &none, &kinds(&[("publisher", "Bandai")])).unwrap();
        let label = kinds(&[("album", "Record"), ("label", "Lantis")]);
        check_kinds(&path("a.mp3"), &none, &label).unwrap();
        write_with_kinds(&path("a.mp3"), &none, &label).unwrap();
        let publisher = || file_tags(&path("a.mp3"), "; ").unwrap().values["publisher"].clone();
        assert_eq!(publisher(), "Lantis");
        // Both at once can't be stored, whichever comes first, and the file
        // stays as it was. Taking the Label away takes nothing else.
        for both in [
            [("label", "Sony"), ("publisher", "Bandai")],
            [("publisher", "Bandai"), ("label", "Sony")],
        ] {
            assert!(write_with_kinds(&path("a.mp3"), &none, &kinds(&both)).is_err());
        }
        write_with_kinds(&path("a.mp3"), &none, &kinds(&[("label", "")])).unwrap();
        assert_eq!(publisher(), "Lantis");
        // A FLAC has a field for each.
        flac_with_comments(&path("a.flac"), &["PUBLISHER=Bandai"]);
        write_with_kinds(&path("a.flac"), &none, &kinds(&[("label", "Lantis")])).unwrap();
        let values = file_tags(&path("a.flac"), "; ").unwrap().values;
        assert_eq!(
            [&values["label"], &values["publisher"]],
            ["Lantis", "Bandai"]
        );
        // A time with words after it isn't read whole.
        assert!(validate_kind("date", "2010-08-25T01:30 PM").is_err());
        // Parts out of range: not a date (the form leaves these to the server).
        for date in ["2024-13-01", "2024-06-32", "2024-06-03T24:00"] {
            assert!(validate_kind("date", date).is_err(), "{date}");
        }
        // A field given another way must still have been one.
        let bad = TagEdit {
            track_no: Some("invalid".into()),
            ..Default::default()
        };
        assert!(check_kinds(&path("a.mp3"), &bad, &kinds(&[("track_number", "1")])).is_err());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn numbers() {
        assert_eq!(parse_number("t", "3/12").unwrap(), Some(3));
        assert_eq!(parse_number("t", " ").unwrap(), None);
        assert!(parse_number("t", "x").is_err());
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn custom_tags_round_trip_across_flac_mp3_and_m4a() {
        let dir =
            std::env::temp_dir().join(format!("coversync-custom-tags-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let custom = vec![
            rules::CustomTag {
                id: "series".into(),
                label: "Series".into(),
                scope: rules::CustomTagScope::Album,
            },
            rules::CustomTag {
                id: "mood_note".into(),
                label: "Mood note".into(),
                scope: rules::CustomTagScope::Track,
            },
        ];
        let p_flac = dir.join("a.flac");
        flac_with_comments(&p_flac, &[]);
        let p_mp3 = dir.join("a.mp3");
        fs::write(&p_mp3, include_bytes!("../tests/fixtures/silence.mp3")).unwrap();
        let p_m4a = dir.join("a.m4a");
        fs::write(&p_m4a, include_bytes!("../tests/fixtures/silence.m4a")).unwrap();
        for (name, p) in [("a.flac", p_flac), ("a.mp3", p_mp3), ("a.m4a", p_m4a)] {
            let none = TagEdit::default();
            let set = vec![
                ("collection", "Anime".to_string()),
                ("series", "Macross".to_string()),
                ("mood_note", "Upbeat".to_string()),
            ];
            write_with_kinds_and_custom(&p, &none, &set, &custom).unwrap();

            let scanned = read_with_custom(&p, &custom).unwrap();
            assert_eq!(
                scanned.values.get("collection").map(String::as_str),
                Some("Anime"),
                "{name}"
            );
            assert_eq!(
                scanned.values.get("series").map(String::as_str),
                Some("Macross"),
                "{name}"
            );
            assert_eq!(
                scanned.values.get("mood_note").map(String::as_str),
                Some("Upbeat"),
                "{name}"
            );

            let ft = file_tags_with_custom(&p, "; ", &custom).unwrap();
            assert_eq!(
                ft.values.get("series").map(String::as_str),
                Some("Macross"),
                "{name}"
            );
            assert_eq!(
                ft.values.get("mood_note").map(String::as_str),
                Some("Upbeat"),
                "{name}"
            );
            assert!(
                !ft.other
                    .iter()
                    .any(|(k, _)| k.to_ascii_uppercase().contains("SERIES")
                        || k.to_ascii_uppercase().contains("MOOD_NOTE")),
                "{name}: custom tags leaked into other: {:?}",
                ft.other
            );

            // Replace one, clear the other; collection stays untouched.
            let update = vec![
                ("series", "Gundam".to_string()),
                ("mood_note", String::new()),
            ];
            write_with_kinds_and_custom(&p, &none, &update, &custom).unwrap();
            let after = read_with_custom(&p, &custom).unwrap();
            assert_eq!(
                after.values.get("collection").map(String::as_str),
                Some("Anime"),
                "{name}"
            );
            assert_eq!(
                after.values.get("series").map(String::as_str),
                Some("Gundam"),
                "{name}"
            );
            assert!(
                !after.values.contains_key("mood_note"),
                "{name}: cleared custom tag remained"
            );
        }

        // Values are trimmed, and blank ones skipped.
        let p_padded = dir.join("padded.flac");
        flac_with_comments(&p_padded, &["SERIES= Macross ", "MOOD_NOTE= "]);
        let padded = read_with_custom(&p_padded, &custom).unwrap().values;
        assert_eq!(padded["series"], "Macross");
        assert!(!padded.contains_key("mood_note"));

        // Case-insensitive ID3v2 TXXX:Series read, replacement, and carry_tags_with_custom.
        let p_ci = dir.join("ci.mp3");
        fs::write(&p_ci, include_bytes!("../tests/fixtures/silence.mp3")).unwrap();
        let mut id3 = lofty::id3::v2::Id3v2Tag::new();
        id3.insert(lofty::id3::v2::Frame::UserText(
            lofty::id3::v2::ExtendedTextFrame::new(
                lofty::TextEncoding::UTF8,
                "Series",
                "Evangelion",
            ),
        ));
        id3.save_to_path(&p_ci, WriteOptions::default()).unwrap();
        assert_eq!(
            read_with_custom(&p_ci, &custom)
                .unwrap()
                .values
                .get("series")
                .map(String::as_str),
            Some("Evangelion")
        );
        write_with_kinds_and_custom(
            &p_ci,
            &TagEdit::default(),
            &[("series", "Macross".to_string())],
            &custom,
        )
        .unwrap();
        assert_eq!(
            read_with_custom(&p_ci, &custom)
                .unwrap()
                .values
                .get("series")
                .map(String::as_str),
            Some("Macross")
        );
        #[cfg(feature = "server")]
        {
            let p_carried = dir.join("carried.flac");
            flac_with_comments(&p_carried, &[]);
            carry_tags_with_custom(&p_ci, &p_carried, &custom).unwrap();
            assert_eq!(
                read_with_custom(&p_carried, &custom)
                    .unwrap()
                    .values
                    .get("series")
                    .map(String::as_str),
                Some("Macross")
            );
        }

        let _ = fs::remove_dir_all(&dir);
    }
}
