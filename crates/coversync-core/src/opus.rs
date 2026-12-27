//! FLACs made into Opus files, for devices that take those. ffmpeg encodes
//! the audio, and lofty puts the FLAC's comments and pictures beside it.
//!
//! With the same ffmpeg, what comes out depends on the FLAC, the bitrate and
//! the art width alone.
//! A FLAC whose tags changed takes its audio from the file made before
//! ([`Flac::retag`]), and comes out as encoding it again would have.

use std::fs::{self, File};
use std::io::{self, BufReader, Cursor, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::Duration;

use lofty::config::{ParseOptions, WriteOptions};
use lofty::file::AudioFile;
use lofty::flac::FlacFile;
use lofty::ogg::tag::VorbisComments;
use lofty::ogg::{OggPictureStorage, OpusFile};
use lofty::picture::{MimeType, Picture, PictureInformation};
use lofty::tag::TagExt;
use parking_lot::Mutex;

use crate::art::Art;

/// Why there's no Opus file.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// This content can't be made into one, however often it's tried.
    #[error("{0}")]
    File(String),
    /// The FLAC can't be read, or isn't the one that was indexed any more.
    #[error("the file changed or can't be read")]
    Changed,
    /// It could be another time: ffmpeg is missing or was stopped, or the
    /// file couldn't be written.
    #[error("{0}")]
    Server(String),
}

type Result<T> = std::result::Result<T, Error>;

fn file(e: impl std::fmt::Display) -> Error {
    Error::File(e.to_string())
}

fn server(e: impl std::fmt::Display) -> Error {
    Error::Server(format!("Couldn't write Opus files: {e}."))
}

/// An Opus file, in the folder it was made in as `<hash>.opus`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Made {
    /// BLAKE3, as 64 hex characters.
    pub hash: String,
    pub size: u64,
}

/// Why this server can't make Opus files, if it can't.
pub fn unavailable() -> Option<&'static str> {
    let encoders = Command::new("ffmpeg")
        .args(["-v", "error", "-encoders"])
        .output();
    match encoders {
        Ok(o) if o.status.success() => (!String::from_utf8_lossy(&o.stdout).contains(" libopus "))
            .then_some("The server's ffmpeg was built without Opus (libopus)."),
        _ => Some("Opus needs ffmpeg, which isn't installed on the server."),
    }
}

/// A FLAC, open: what an Opus file needs of it.
pub struct Flac {
    file: File,
    /// Where the audio starts, after the tags.
    frames: u64,
    /// Zero when the FLAC doesn't say.
    length: Duration,
    /// The Opus file's comments.
    comments: VorbisComments,
    pictures: Vec<(Picture, PictureInformation)>,
    /// What wider pictures are scaled down to.
    width: Option<u32>,
}

impl Flac {
    /// The FLAC at `path`, if it's still the one of this size and time. Its
    /// pictures are scaled down to `width`, if there is one.
    pub fn open(path: &Path, size: u64, mtime_ns: i64, width: Option<u32>) -> Result<Self> {
        let file = File::open(path).map_err(|_| Error::Changed)?;
        let meta = file.metadata().map_err(|_| Error::Changed)?;
        if meta.len() != size || crate::hashes::mtime_ns(&meta).ok() != Some(mtime_ns) {
            return Err(Error::Changed);
        }
        let unread =
            |e: &dyn std::fmt::Display| Error::File(format!("couldn't read the FLAC's tags: {e}"));
        let mut from = BufReader::new(&file);
        let (start, frames) = layout(&mut from).map_err(|e| unread(&e))?;
        // Or "1/10" would become two numbers.
        let options = ParseOptions::new().implicit_conversions(false);
        let mut flac = FlacFile::read_from(&mut from, options).map_err(|e| unread(&e))?;
        let mut comments = flac.remove_vorbis_comments().unwrap_or_default();
        // An ID3v2 tag isn't copied. It only counts where there are no
        // comments, here and in players.
        if start > 0 && comments.items().len() == 0 {
            return Err(unread(&"they're only in an ID3v2 tag"));
        }
        add_gains(&mut comments);
        Ok(Flac {
            file,
            frames,
            length: flac.properties().duration(),
            comments,
            pictures: flac.pictures().to_vec(),
            width,
        })
    }

    /// The Opus file's comments and pictures.
    fn tags(&self) -> Result<VorbisComments> {
        let mut tags = self.comments.clone();
        for (picture, info) in &self.pictures {
            let (picture, info) = self
                .width
                .and_then(|w| scaled(picture, w))
                .unwrap_or_else(|| (picture.clone(), *info));
            tags.insert_picture(picture, Some(info)).map_err(file)?;
        }
        Ok(tags)
    }

    /// What the audio is, whatever the tags: its hash as it is in the file.
    /// The MD5 most FLACs carry can be an older version's.
    pub fn audio(&self) -> Result<String> {
        let mut from = &self.file;
        from.seek(SeekFrom::Start(self.frames)).map_err(file)?;
        hash_of(&mut from).map_err(file)
    }

    /// The file encoded at `kbps`, in the folder `dir`.
    ///
    /// ffmpeg works on one thread: files are made on every core at once. It
    /// reads the file opened here, not whatever has its path by then. Damaged
    /// audio stops it. That's asked of the decoder only: the demuxer would
    /// refuse a picture without a media type.
    pub fn encode(&self, kbps: u32, dir: &Path) -> Result<Made> {
        let mut ffmpeg = Command::new("ffmpeg");
        ffmpeg
            .args(["-nostdin", "-v", "error", "-xerror"])
            .args(["-err_detect:a", "explode", "-threads", "1"])
            .args(["-filter_threads", "1"])
            .args(["-i", "/dev/stdin", "-map", "0:a:0", "-map_metadata", "-1"])
            // Opus knows 48 kHz and these layouts; ffmpeg would refuse 5.1
            // with side speakers, which is the 5.1 most FLACs have.
            .arg("-af")
            .arg(
                "aformat=sample_fmts=flt:sample_rates=48000:\
                 channel_layouts=mono|stereo|3.0|quad|5.0|5.1|6.1|7.1",
            )
            .args(["-c:a", "libopus", "-b:a", &format!("{kbps}k")])
            // The same bytes each time.
            .args(["-fflags", "+bitexact", "-flags:a", "+bitexact"])
            .args(["-f", "ogg", "-"])
            .stdin(self.file.try_clone().map_err(server)?)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // Kept on the disk while ffmpeg works: one as long as an album takes
        // over 100 MB, and there can be one for each core. Without a name, it
        // goes when it's closed.
        let mut made = unnamed(dir).map_err(server)?;
        let mut running = ffmpeg.spawn().map_err(not_run)?;
        let audio = running.stdout.take().expect("piped");
        // Not written by ffmpeg itself, whose error doesn't tell a full disk
        // from a bad FLAC. If it can't be written, ffmpeg stops.
        let (written, tags, ran) = thread::scope(|s| {
            let written = s.spawn(|| {
                let mut audio = audio;
                io::copy(&mut audio, &mut made)
            });
            // Pictures are scaled meanwhile.
            let tags = self.tags();
            let ran = running.wait_with_output();
            (written.join().expect("copying doesn't panic"), tags, ran)
        });
        written.map_err(server)?;
        let ran = ran.map_err(not_run)?;
        ended(ran.status, &ran.stderr)?;
        made.rewind().map_err(server)?;
        let opus = OpusFile::read_from(&mut made, ParseOptions::new()).map_err(file)?;
        let length = opus.properties().duration();
        // lofty gives whole milliseconds, and ffmpeg's resampler is a few
        // samples off for the shortest files.
        let off = self.length.abs_diff(length) > Duration::from_millis(2);
        if length.is_zero() || (off && !self.length.is_zero()) {
            return Err(Error::File(format!(
                "{length:?} of audio came out of {:?}",
                self.length
            )));
        }
        save(made, tags?, dir)
    }

    /// The file with its audio from the Opus file `hash` in the folder `dir`,
    /// which was made of the same audio.
    pub fn retag(&self, hash: &str, dir: &Path) -> Result<Made> {
        let mut made = File::open(dir.join(format!("{hash}.opus"))).map_err(file)?;
        // lofty gives every page a new checksum, which would hide damage.
        if hash_of(&mut made).map_err(file)? != hash {
            return Err(file("the audio is damaged"));
        }
        save(made, self.tags()?, dir)
    }
}

/// Save the Opus file `made` in `dir` with these comments and pictures.
fn save(mut made: File, tags: VorbisComments, dir: &Path) -> Result<Made> {
    static LONG: Mutex<()> = Mutex::new(());
    let size = made.metadata().map_err(server)?.len();
    // This holds the file in memory twice, so long ones take turns.
    let _turn = (size > 32 << 20).then(|| LONG.lock());
    let mut opus = Vec::with_capacity(size as usize);
    made.rewind().map_err(server)?;
    made.read_to_end(&mut opus).map_err(server)?;
    let mut opus = Cursor::new(opus);
    let unpadded = WriteOptions::new().preferred_padding(0);
    tags.save_to(&mut opus, unpadded).map_err(file)?;
    let opus = opus.into_inner();
    let hash = blake3::hash(&opus).to_hex().to_string();
    let tmp = temporary(dir);
    fs::write(&tmp, &opus)
        .and_then(|()| fs::rename(&tmp, dir.join(format!("{hash}.opus"))))
        .map_err(|e| {
            let _ = fs::remove_file(&tmp);
            server(e)
        })?;
    Ok(Made {
        hash,
        size: opus.len() as u64,
    })
}

/// A name of its own for a file being written in `dir`.
fn temporary(dir: &Path) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    dir.join(format!("{}.tmp", NEXT.fetch_add(1, Ordering::Relaxed)))
}

/// A file in `dir`, which is made if need be, that nothing else can open.
fn unnamed(dir: &Path) -> io::Result<File> {
    fs::create_dir_all(dir)?;
    let path = temporary(dir);
    let mut options = File::options();
    options.read(true).write(true).create(true).truncate(true);
    let file = options.open(&path)?;
    fs::remove_file(path)?;
    Ok(file)
}

/// The hash of the rest of a file.
fn hash_of(from: &mut impl Read) -> io::Result<String> {
    let mut hasher = blake3::Hasher::new();
    hasher.update_reader(from)?;
    Ok(hasher.finalize().to_hex().to_string())
}

/// Where the FLAC itself starts, after the ID3v2 tag some have in front, and
/// where its audio does. `from` is left at the first.
fn layout(from: &mut (impl Read + Seek)) -> io::Result<(u64, u64)> {
    let mut head = [0; 10];
    from.read_exact(&mut head)?;
    let mut start = 0;
    if head.starts_with(b"ID3") {
        let size = head[6..]
            .iter()
            .fold(0, |s, b| s << 7 | u64::from(b & 0x7f));
        let footer = if head[5] & 0x10 != 0 { 10 } else { 0 };
        start = 10 + size + footer;
    }
    let mut at = start + 4;
    let mut block = [0; 4];
    // The first bit is set in the last block before the audio.
    while block[0] & 0x80 == 0 {
        from.seek(SeekFrom::Start(at))?;
        from.read_exact(&mut block)?;
        at += 4 + u64::from(u32::from_be_bytes([0, block[1], block[2], block[3]]));
    }
    from.seek(SeekFrom::Start(start))?;
    Ok((start, at))
}

fn not_run(e: io::Error) -> Error {
    Error::Server(format!("Couldn't run ffmpeg: {e}."))
}

/// Whether ffmpeg finished. One that was stopped (255 is its own code for
/// that) or couldn't start (126 and 127 are the loader's) says nothing of
/// the file.
fn ended(status: std::process::ExitStatus, said: &[u8]) -> Result<()> {
    if status.success() {
        return Ok(());
    }
    let said = String::from_utf8_lossy(said);
    let said = said.trim().lines().last().unwrap_or_default();
    Err(match status.code() {
        None | Some(126 | 127 | 255) => {
            Error::Server(format!("ffmpeg stopped unexpectedly ({status}). {said}"))
        }
        Some(_) => Error::File(format!("ffmpeg: {said}")),
    })
}

/// Add Opus's own gain tags (RFC 7845) for a file's ReplayGain: in 256ths of
/// a dB, to -23 LUFS where ReplayGain goes to -18. Players take these over
/// ReplayGain's in an Opus file (Poweramp, Rockbox), or know only these.
/// ReplayGain's stay beside them, for its peaks and for other players.
fn add_gains(tags: &mut VorbisComments) {
    for (gain, r128) in [
        ("REPLAYGAIN_TRACK_GAIN", "R128_TRACK_GAIN"),
        ("REPLAYGAIN_ALBUM_GAIN", "R128_ALBUM_GAIN"),
    ] {
        let db = tags.get(gain).unwrap_or_default().trim();
        let db = db.trim_end_matches(|c: char| c.is_ascii_alphabetic());
        if let (None, Ok(db)) = (tags.get(r128), db.trim().parse::<f64>()) {
            // `as` keeps it within what the tag may hold.
            let value = ((db - 5.0) * 256.0).round() as i16;
            tags.push(r128.into(), value.to_string());
        }
    }
}

/// The picture scaled down to `width`; None if it isn't wider, or can't be
/// read, and so stays as it is.
fn scaled(picture: &Picture, width: u32) -> Option<(Picture, PictureInformation)> {
    let art = Art::new(picture.data().to_vec()).ok()?;
    if art.width <= width {
        return None;
    }
    let mut small = Picture::unchecked(art.device_file(Some(width)).ok()?.0)
        .pic_type(picture.pic_type())
        .mime_type(MimeType::Jpeg);
    if let Some(description) = picture.description() {
        small = small.description(description.to_owned());
    }
    let small = small.build();
    let info = PictureInformation::from_picture(&small).ok()?;
    Some((small, info))
}

#[cfg(test)]
mod tests {
    use super::*;
    use lofty::picture::PictureType;

    fn ffmpeg(args: &[&str]) -> Vec<u8> {
        let mut ffmpeg = Command::new("ffmpeg");
        let out = ffmpeg.args(["-v", "error", "-y"]).args(args).output();
        let out = out.unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        out.stdout
    }

    /// A FLAC of this lavfi source with just these comments and pictures.
    fn flac(path: &Path, source: &str, comments: &[&str], pictures: &[Vec<u8>]) -> Flac {
        // Into a file: ffmpeg goes back to fill in the length.
        let to = path.with_extension("plain");
        ffmpeg(&[
            "-f",
            "lavfi",
            "-i",
            source,
            "-f",
            "flac",
            to.to_str().unwrap(),
        ]);
        let plain = fs::read(to).unwrap();
        let mut at = 4;
        while plain[at] & 0x80 == 0 {
            at += 4 + u32::from_be_bytes([0, plain[at + 1], plain[at + 2], plain[at + 3]]) as usize;
        }
        at += 4 + u32::from_be_bytes([0, plain[at + 1], plain[at + 2], plain[at + 3]]) as usize;
        let mut block = b"\x08\0\0\0a tagger".to_vec();
        block.extend((comments.len() as u32).to_le_bytes());
        for c in comments {
            block.extend((c.len() as u32).to_le_bytes());
            block.extend(c.as_bytes());
        }
        // An ID3v2 tag, as some FLACs have in front, then STREAMINFO.
        let mut out = b"ID3\x04\0\0\0\0\0\x05extra".to_vec();
        out.extend(&plain[..42]);
        let mut add = |kind: u8, block: &[u8]| {
            out.push(kind);
            out.extend(&(block.len() as u32).to_be_bytes()[1..]);
            out.extend(block);
        };
        for p in pictures {
            add(6, p);
        }
        add(0x84, &block);
        out.extend(&plain[at..]);
        fs::write(path, out).unwrap();
        open(path, None).unwrap()
    }

    fn open(path: &Path, width: Option<u32>) -> Result<Flac> {
        let meta = fs::metadata(path).unwrap();
        let mtime_ns = crate::hashes::mtime_ns(&meta).unwrap();
        Flac::open(path, meta.len(), mtime_ns, width)
    }

    fn picture(kind: u8, media_type: &str, image: &[u8]) -> Vec<u8> {
        let mut out = vec![0, 0, 0, kind];
        for text in [media_type.as_bytes(), b"front"] {
            out.extend((text.len() as u32).to_be_bytes());
            out.extend(text);
        }
        out.extend([0; 16]);
        out.extend((image.len() as u32).to_be_bytes());
        out.extend(image);
        out
    }

    fn png(width: u32, height: u32) -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        let image = image::RgbImage::new(width, height);
        image.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    /// An Opus file's comments, `NAME=value`, and its pictures.
    fn read(path: &Path) -> (Vec<String>, Vec<(PictureType, Vec<u8>)>) {
        let options = ParseOptions::new().implicit_conversions(false);
        let opus = OpusFile::read_from(&mut File::open(path).unwrap(), options).unwrap();
        let tags = opus.vorbis_comments();
        let pictures = tags.pictures().iter();
        (
            tags.items().map(|(k, v)| format!("{k}={v}")).collect(),
            pictures
                .map(|(p, _)| (p.pic_type(), p.data().to_vec()))
                .collect(),
        )
    }

    fn samples(path: &Path, channels: usize) -> usize {
        let path = path.to_str().unwrap();
        ffmpeg(&["-i", path, "-f", "s16le", "-"]).len() / 2 / channels
    }

    // Every comment with a value arrives as the FLAC has it (order, repeats
    // and custom names included), with the gains for Opus players, and so do
    // the pictures, untouched unless wider than asked for. New tags on the
    // same audio make the file encoding again would, from the old one. Both
    // play in full.
    // Bugs caught: 0, False positives: 0
    #[test]
    fn tags_and_art_are_the_flacs_and_a_new_tag_encodes_nothing() {
        if unavailable().is_some() {
            eprintln!("ffmpeg can't make Opus: skipped");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        let made = dir.join("made");
        let tags = [
            "TITLE=Ünï",
            "ALBUMARTIST=One",
            "ALBUMARTIST=Two",
            "TRACKNUMBER=1/10",
            "My Own Tag=a=b",
            "LYRICS=first\nsecond",
            "replaygain_track_gain=-6.50 dB",
            "REPLAYGAIN_TRACK_PEAK=0.98",
        ];
        let cover = png(300, 200);
        // Not an image, and more than an Ogg page holds.
        let other = vec![7; 200_000];
        let pictures = [picture(3, "image/png", &cover), picture(4, "", &other)];
        let source = "sine=d=3:r=44100";
        let first = flac(&dir.join("a.flac"), source, &tags, &pictures);
        let a = first.encode(128, &made).unwrap();
        let path = |m: &Made| made.join(format!("{}.opus", m.hash));
        let bytes = fs::read(path(&a)).unwrap();
        assert_eq!(a.size, bytes.len() as u64);
        assert_eq!(a.hash, blake3::hash(&bytes).to_hex().to_string());
        let (got, art) = read(&path(&a));
        let mut expected: Vec<String> = tags.map(String::from).to_vec();
        expected.push("R128_TRACK_GAIN=-2944".into());
        assert_eq!(got, expected);
        let front = PictureType::CoverFront;
        assert!(art == [(front, cover), (PictureType::CoverBack, other)]);

        let new = dir.join("b.flac");
        flac(&new, source, &["TITLE=New"], &pictures[..1]);
        let second = open(&new, Some(150)).unwrap();
        assert_eq!(first.audio().unwrap(), second.audio().unwrap());
        let b = second.retag(&a.hash, &made).unwrap();
        assert_eq!(b, second.encode(128, &made).unwrap());
        let (got, art) = read(&path(&b));
        assert_eq!(got, ["TITLE=New"]);
        let small = Art::new(art[0].1.clone()).unwrap();
        assert_eq!((art[0].0, small.width, small.height), (front, 150, 100));
        for made in [&a, &b] {
            assert!(samples(&path(made), 1).abs_diff(144_000) <= 1);
        }
        // Only what was made is there.
        assert_eq!(fs::read_dir(&made).unwrap().count(), 2);

        // Other audio isn't taken for the same.
        let other = flac(&dir.join("c.flac"), "sine=d=3:r=48000", &tags, &[]);
        assert_ne!(first.audio().unwrap(), other.audio().unwrap());
    }

    // The file plays exactly as long as the FLAC, whatever the sample rate,
    // so gapless albums stay so, and keeps the channels it has.
    // Bugs caught: 0, False positives: 0
    #[test]
    fn lengths_and_channels_are_kept() {
        if unavailable().is_some() {
            eprintln!("ffmpeg can't make Opus: skipped");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        let side = "aevalsrc=sin(t)|sin(t)|0|0|sin(t)|0:c=5.1(side):s=48000:d=1.5";
        for (source, channels, expected) in [
            ("sine=d=2.345:r=44100", 1, 112_560),
            ("sine=d=1.001:r=96000", 1, 48_048),
            ("aevalsrc=sin(t)|cos(t):s=192000:d=1", 2, 48_000),
            (side, 6, 72_000),
        ] {
            let flac = flac(&dir.join("a.flac"), source, &["TITLE=x"], &[]);
            let made = flac.encode(192, dir).unwrap();
            let path = dir.join(format!("{}.opus", made.hash));
            let got = samples(&path, channels);
            assert!(got.abs_diff(expected) <= 1, "{source}: {got}");
        }
    }

    // Nothing is made of a FLAC that's damaged, or that isn't the one asked
    // for, and nothing is left behind.
    // Bugs caught: 0, False positives: 0
    #[test]
    fn damaged_or_changed_files_make_nothing() {
        if unavailable().is_some() {
            eprintln!("ffmpeg can't make Opus: skipped");
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        let path = dir.join("a.flac");
        let to = dir.join("made");
        flac(&path, "sine=d=3", &["TITLE=x"], &[]);
        let whole = fs::read(&path).unwrap();
        let mut zeroed = whole.clone();
        let middle = whole.len() / 2;
        zeroed[middle..middle + 2000].fill(0);
        // One that says it's longer than what's in it.
        let mut long = whole.clone();
        let samples = whole.windows(4).position(|w| w == b"fLaC").unwrap() + 23;
        long[samples] ^= 1;
        for bad in [&whole[..middle], &zeroed, &long] {
            fs::write(&path, bad).unwrap();
            let made = open(&path, None).unwrap().encode(128, &to);
            assert!(matches!(made, Err(Error::File(_))), "{made:?}");
        }
        let changed = Flac::open(&path, whole.len() as u64, 0, None);
        assert!(matches!(changed, Err(Error::Changed)));
        assert_eq!(fs::read_dir(&to).unwrap().count(), 0);
    }

    // A FLAC without tags is fine, but not one that only has them where they
    // aren't copied from.
    // Bugs caught: 0, False positives: 0
    #[test]
    fn tags_only_in_an_id3_tag_arent_lost() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        let path = dir.join("a.flac");
        let mut bare = b"fLaC\x80\0\0\x22".to_vec();
        bare.extend([1; 34]);
        fs::write(&path, &bare).unwrap();
        assert!(open(&path, None).is_ok());
        fs::write(&path, [b"ID3\x04\0\0\0\0\0\x05extra", &bare[..]].concat()).unwrap();
        assert!(matches!(open(&path, None), Err(Error::File(_))));
    }

    // ReplayGain (to -18 LUFS) becomes Opus's gain (to -23, in 256ths of a
    // dB), within what the tag may hold, unless the file has its own.
    // Bugs caught: 0, False positives: 0
    #[test]
    fn replaygain_becomes_opus_gain() {
        let gains = |given: &[&str]| {
            let mut tags = VorbisComments::new();
            for (name, value) in given.iter().filter_map(|t| t.split_once('=')) {
                tags.push(name.into(), value.into());
            }
            add_gains(&mut tags);
            let added = tags.items().skip(given.len());
            added.map(|(k, v)| format!("{k}={v}")).collect::<Vec<_>>()
        };
        assert_eq!(
            gains(&["REPLAYGAIN_TRACK_GAIN=+2.5 dB", "ReplayGain_Album_Gain=-9"]),
            ["R128_TRACK_GAIN=-640", "R128_ALBUM_GAIN=-3584"]
        );
        assert_eq!(
            gains(&["REPLAYGAIN_TRACK_GAIN=-300 dB"]),
            ["R128_TRACK_GAIN=-32768"]
        );
        let own = ["REPLAYGAIN_TRACK_GAIN=1 dB", "r128_track_gain=5"];
        assert!(gains(&own).is_empty());
        assert!(gains(&["REPLAYGAIN_TRACK_GAIN=loud"]).is_empty());
    }
}
