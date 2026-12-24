//! The ID3v2 frames of an MP3 that lofty can't read. One that is too short
//! for what it is, or a date it can't parse, and it refuses the whole file;
//! other dates it drops or cuts short without a word. Its lenient mode reads
//! the rest of a refused file, which is enough to list it, but saving that
//! would erase the frame. So an edit reads a copy of the file (in memory) in
//! which each such frame goes by a name lofty doesn't know: it keeps those as
//! they are, and they get their own name back as the tag is written.

use std::io::{self, Cursor, Read};
use std::ops::Range;

use lofty::config::ParseOptions;
use lofty::file::AudioFile;
use lofty::id3::v2::{BinaryFrame, Frame, FrameId, Id3v2Tag, upgrade_v2, upgrade_v3};
use lofty::mpeg::MpegFile;

/// A frame lofty can't read.
#[derive(Debug)]
pub(crate) struct Unread {
    /// Its name in ID3v2.4, which lofty writes.
    pub id: String,
    /// The name it goes by during the edit.
    pub alias: String,
    /// Its content as in the file, without its header.
    pub body: Vec<u8>,
    /// Whether the edit sets or clears the very tag it holds, so it goes.
    pub replaced: bool,
}

impl Unread {
    /// `frame`, read under the alias, as it is to be written.
    pub fn restored(&self, frame: &Frame<'_>) -> Frame<'static> {
        let id = FrameId::Valid(self.id.clone().into());
        let mut own = BinaryFrame::new(id, self.body.clone());
        own.set_flags(frame.flags());
        Frame::Binary(own)
    }
}

/// One frame of a tag, by where it is in the file.
pub(crate) struct RawFrame {
    id: String,
    header: usize,
    body: Range<usize>,
}

/// A number of 7 bits a byte.
fn synchsafe(bytes: &[u8]) -> usize {
    bytes
        .iter()
        .fold(0, |n, b| (n << 7) | usize::from(b & 0x7F))
}

/// Read the ID3v2 tag `file` starts with, and leave the audio after it.
pub(crate) fn read_tag(file: &mut impl Read) -> io::Result<Vec<u8>> {
    let mut tag = Vec::new();
    file.take(10).read_to_end(&mut tag)?;
    if tag.len() == 10 && tag.starts_with(b"ID3") {
        file.take(synchsafe(&tag[6..]) as u64)
            .read_to_end(&mut tag)?;
    }
    Ok(tag)
}

/// The frames of the ID3v2 tag `file` starts with, found as lofty finds them,
/// or why they can't be. A tag unsynchronized as a whole, or with an extended
/// header, isn't taken apart.
pub(crate) fn frames(file: &[u8]) -> Result<Vec<RawFrame>, String> {
    let big_endian = |bytes: &[u8]| bytes.iter().fold(0, |n, b| (n << 8) | usize::from(*b));
    if file.len() < 10 || !file.starts_with(b"ID3") {
        return Err("unreadable tags other than an ID3v2 tag at its start".into());
    }
    if file[5] & 0xC0 != 0 {
        return Err("an unreadable frame in an unsynchronized or extended ID3v2 tag".into());
    }
    let version = file[3];
    let header_len = if version == 2 { 6 } else { 10 };
    let end = file.len().min(10 + synchsafe(&file[6..10]));
    let mut found = Vec::new();
    let mut at = 10;
    // Padding, all zeros, ends the frames.
    while at + header_len <= end && file[at] != 0 {
        let header = &file[at..at + header_len];
        let (id, size) = match version {
            2 => (&header[..3], big_endian(&header[3..6])),
            // Some ID3v2.3 tags have ID3v2.2's names.
            3 if header[3] == 0 => (&header[..3], big_endian(&header[4..8])),
            3 => (&header[..4], big_endian(&header[4..8])),
            _ => (&header[..4], synchsafe(&header[4..8])),
        };
        if !id
            .iter()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        {
            return Err("a frame whose name can't be read".into());
        }
        let start = at + header_len;
        let body = start..end.min(start.saturating_add(size));
        found.push(RawFrame {
            id: String::from_utf8_lossy(id).into_owned(),
            header: at,
            body: body.clone(),
        });
        at = body.end;
    }
    Ok(found)
}

/// What lofty makes of a tag that has nothing but `frame` of `file`, by the
/// name `id`; None if it refuses it.
fn alone(file: &[u8], frame: &RawFrame, id: &str, mut options: ParseOptions) -> Option<Id3v2Tag> {
    let raw = &file[frame.header..frame.body.end];
    // The tag's own version and flags, its size (7 bits a byte), the frame,
    // and room for the tags lofty looks for at the end of an MP3.
    let mut mp3 = Vec::with_capacity(10 + raw.len() + 256);
    mp3.extend(&file[..6]);
    mp3.extend([21, 14, 7, 0].map(|shift| (raw.len() >> shift) as u8 & 0x7F));
    mp3.extend(id.as_bytes());
    mp3.extend(&raw[id.len()..]);
    mp3.extend([0; 256]);
    MpegFile::read_from(&mut Cursor::new(mp3), options.read_properties(false))
        .ok()
        .map(|mut mp3| mp3.remove_id3v2().unwrap_or_default())
}

/// Whether lofty can't read `frame`, one of `all` those of `file`, or not all
/// of it: a date it takes for none (99), or whose end it leaves out
/// (2010-08-25 12:30).
fn unread(file: &[u8], all: &[RawFrame], frame: &RawFrame, options: ParseOptions) -> bool {
    let Some(tag) = alone(file, frame, &frame.id, options) else {
        return true;
    };
    let date = match tag.first() {
        // ID3v2.3 has the day and month in a frame of their own, which lofty
        // joins to the year it read: the date is whole with it.
        Some(Frame::Timestamp(_)) if frame.id == "TYER" && all.iter().any(|f| f.id == "TDAT") => {
            return false;
        }
        Some(Frame::Timestamp(date)) => Some(date.timestamp),
        None if frame.id.starts_with('T') => None,
        _ => return false,
    };
    // The same bytes as a title, for their text.
    let title = if frame.id.len() == 3 { "TT2" } else { "TIT2" };
    let tag = alone(file, frame, title, options).unwrap_or_default();
    let text = tag.get_text(&FrameId::Valid("TIT2".into()));
    let text = text
        .unwrap_or_default()
        .trim_matches(|c: char| c == '\0' || c.is_whitespace());
    !text.is_empty() && date.is_none_or(|date| !crate::tags::read_whole(text, &date))
}

/// Rename each of `all`, the frames of the tag `file` starts with, that lofty
/// can't read with `options`, and return those. An error names one that an
/// edit couldn't keep.
pub(crate) fn set_aside(
    file: &mut [u8],
    all: &[RawFrame],
    options: ParseOptions,
) -> Result<Vec<Unread>, String> {
    let version = file[3];
    // As long as the file's own names. ID3v2 has none that starts with a Q.
    let digits = if version == 2 { 2 } else { 3 };
    let mut aliases = (0..10_usize.pow(digits as u32))
        .map(|n| format!("Q{n:0digits$}"))
        .filter(|alias| all.iter().all(|f| f.id != *alias));
    let mut aside = Vec::new();
    for frame in all.iter().filter(|f| unread(file, all, f, options)) {
        let id = match (frame.id.len(), version) {
            (3, _) => upgrade_v2(&frame.id),
            (_, 3) => upgrade_v3(&frame.id).or(Some(&frame.id)),
            _ => Some(frame.id.as_str()),
        };
        // An ID3v2.2 picture is laid out differently in ID3v2.4, and a
        // resized tag moves the audio a chapter can point into.
        let id = id
            .filter(|_| !matches!(frame.id.as_str(), "PIC" | "CHAP" | "CTOC"))
            .ok_or_else(|| format!("an unreadable {} frame", frame.id))?;
        // Compressed, encrypted, unsynchronized or in a group: its content
        // isn't simply the bytes after its header.
        if version != 2 && file[frame.header + 9] != 0 {
            return Err(format!(
                "an unreadable, specially encoded {} frame",
                frame.id
            ));
        }
        let kept = Unread {
            id: id.to_string(),
            alias: aliases.next().ok_or("too many unreadable frames")?,
            body: file[frame.body.clone()].to_vec(),
            replaced: false,
        };
        aside.push((frame.header, kept));
    }
    for (at, frame) in &aside {
        file[*at..at + frame.alias.len()].copy_from_slice(frame.alias.as_bytes());
    }
    Ok(aside.into_iter().map(|(_, frame)| frame).collect())
}

/// Whether the tag that `file`, an MP3 as saved, starts with has each of
/// `aside` that the edit didn't replace, byte for byte.
pub(crate) fn all_kept(file: &[u8], aside: &[Unread]) -> bool {
    let mut kept = aside.iter().filter(|a| !a.replaced).peekable();
    if kept.peek().is_none() {
        // The tag may be gone, with nothing left in it.
        return true;
    }
    let Ok(mut now) = frames(file) else {
        return false;
    };
    kept.all(|a| {
        let same = |f: &RawFrame| f.id == a.id && file[f.body.clone()] == a.body[..];
        // Two alike need two.
        now.iter()
            .position(same)
            .map(|at| now.swap_remove(at))
            .is_some()
    })
}
