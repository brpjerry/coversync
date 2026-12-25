//! FLACs made into Opus files, for devices that take those. ffmpeg encodes
//! the audio. Its comments and pictures are the FLAC's own, copied as they
//! are rather than read and written again, so none is lost or renamed.
//!
//! What comes out depends on the FLAC, the bitrate and the art width alone.
//! A FLAC whose tags changed takes its audio from the file made before
//! ([`Flac::retag`]), and comes out as encoding it again would have.

use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};

use data_encoding::BASE64;
use ogg_pager::{crc32, paginate};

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
    size: u64,
    mtime_ns: i64,
    rate: u32,
    channels: u8,
    bits: u8,
    /// Per channel; 0 when the FLAC doesn't say.
    samples: u64,
    /// Of the decoded audio; 0 when the FLAC doesn't say.
    md5: u128,
    comments: Vec<Vec<u8>>,
    /// Each picture block's content.
    pictures: Vec<Vec<u8>>,
}

impl Flac {
    /// The FLAC at `path`, if it's still the one of this size and time.
    pub fn open(path: &Path, size: u64, mtime_ns: i64) -> Result<Self> {
        let mut flac = Flac {
            file: File::open(path).map_err(|_| Error::Changed)?,
            size,
            mtime_ns,
            rate: 0,
            channels: 0,
            bits: 0,
            samples: 0,
            md5: 0,
            comments: Vec::new(),
            pictures: Vec::new(),
        };
        flac.unchanged()?;
        let mut from = BufReader::new(flac.file.try_clone().map_err(server)?);
        flac.read(&mut from)
            .map_err(|e| Error::File(format!("couldn't read the FLAC's tags: {e}")))?;
        if flac.rate == 0 {
            return Err(Error::File("the FLAC doesn't give a sample rate".into()));
        }
        Ok(flac)
    }

    fn unchanged(&self) -> Result<()> {
        let meta = self.file.metadata().map_err(|_| Error::Changed)?;
        let same =
            meta.len() == self.size && crate::hashes::mtime_ns(&meta).ok() == Some(self.mtime_ns);
        same.then_some(()).ok_or(Error::Changed)
    }

    fn read(&mut self, from: &mut (impl Read + Seek)) -> io::Result<()> {
        let mut start = [0; 10];
        from.read_exact(&mut start)?;
        let mut at = 0;
        if &start[..3] == b"ID3" {
            let size = start[6..]
                .iter()
                .fold(0, |s, b| s << 7 | u64::from(b & 0x7f));
            let footer = if start[5] & 0x10 != 0 { 10 } else { 0 };
            at = 10 + size + footer;
        }
        from.seek(SeekFrom::Start(at))?;
        let mut magic = [0; 4];
        from.read_exact(&mut magic)?;
        if &magic != b"fLaC" {
            return Err(io::Error::other("no FLAC marker"));
        }
        loop {
            let mut head = [0; 4];
            from.read_exact(&mut head)?;
            let len = u32::from_be_bytes([0, head[1], head[2], head[3]]);
            match head[0] & 0x7f {
                0 | 4 | 6 => {
                    let mut block = vec![0; len as usize];
                    from.read_exact(&mut block)?;
                    match head[0] & 0x7f {
                        0 => self.stream_info(&block)?,
                        4 => self.comments = comments(&block)?,
                        _ => self.pictures.push(block),
                    }
                }
                _ => from.seek_relative(len.into())?,
            }
            if head[0] & 0x80 != 0 {
                break;
            }
        }
        // An ID3v2 tag isn't copied, which only matters if it's all there is.
        if at > 0 && self.comments.is_empty() {
            return Err(io::Error::other("they're only in an ID3v2 tag"));
        }
        Ok(())
    }

    fn stream_info(&mut self, block: &[u8]) -> io::Result<()> {
        let packed = block.get(10..18).ok_or(io::ErrorKind::UnexpectedEof)?;
        let packed = u64::from_be_bytes(packed.try_into().expect("8 bytes"));
        let md5 = block.get(18..34).ok_or(io::ErrorKind::UnexpectedEof)?;
        self.rate = (packed >> 44) as u32;
        self.channels = (packed >> 41 & 7) as u8 + 1;
        self.bits = (packed >> 36 & 31) as u8 + 1;
        self.samples = packed & ((1 << 36) - 1);
        self.md5 = u128::from_be_bytes(md5.try_into().expect("16 bytes"));
        Ok(())
    }

    /// What the audio is, whatever the tags: its MD5, which most FLACs
    /// carry and the others are decoded for, and its format.
    pub fn audio(&self) -> Result<String> {
        let md5 = if self.md5 != 0 {
            format!("{:032x}", self.md5)
        } else {
            let mut ffmpeg = self.ffmpeg()?;
            ffmpeg.args(["-c:a", "pcm_s32le", "-f", "md5", "-"]);
            let out = ffmpeg.output().map_err(not_run)?;
            ended(out.status, &out.stderr)?;
            String::from_utf8_lossy(&out.stdout)
                .trim()
                .trim_start_matches("MD5=")
                .to_string()
        };
        Ok(format!(
            "{md5}-{}-{}-{}-{}",
            self.rate, self.bits, self.channels, self.samples
        ))
    }

    /// The file encoded at `kbps`, in the folder `dir`.
    pub fn encode(&self, kbps: u32, width: Option<u32>, dir: &Path) -> Result<Made> {
        let mut ffmpeg = self.ffmpeg()?;
        // Opus knows 48 kHz and these layouts; ffmpeg would refuse 5.1 with
        // side speakers, which is the 5.1 most FLACs have.
        ffmpeg.args([
            "-map_metadata",
            "-1",
            "-af",
            "aformat=sample_fmts=flt:sample_rates=48000:\
             channel_layouts=mono|stereo|3.0|quad|5.0|5.1|6.1|7.1",
            "-c:a",
            "libopus",
            "-b:a",
            &format!("{kbps}k"),
            // The same bytes each time.
            "-fflags",
            "+bitexact",
            "-flags:a",
            "+bitexact",
            "-f",
            "ogg",
            "-",
        ]);
        let mut running = ffmpeg
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(not_run)?;
        let mut stdout = BufReader::new(running.stdout.take().expect("piped"));
        let mut stderr = running.stderr.take().expect("piped");
        // Read as it comes: ffmpeg would wait on a full pipe.
        let said = std::thread::spawn(move || {
            let mut said = Vec::new();
            let _ = stderr.read_to_end(&mut said);
            said
        });
        let written = self.write(&mut stdout, width, dir);
        // One that couldn't be written stops ffmpeg too.
        drop(stdout);
        let status = running.wait().map_err(not_run)?;
        let said = said.join().unwrap_or_default();
        if !matches!(written, Err(Error::Server(_))) {
            // Why ffmpeg stopped says more than that its output did.
            ended(status, &said)?;
        }
        written?.place(dir)
    }

    /// The file with its audio from `encoded`, an Opus file made of the same
    /// audio, in the folder `dir`.
    pub fn retag(&self, encoded: &Path, width: Option<u32>, dir: &Path) -> Result<Made> {
        let mut from = BufReader::new(File::open(encoded).map_err(file)?);
        self.write(&mut from, width, dir)?.place(dir)
    }

    /// ffmpeg reading this file's audio, on one thread: files are made on
    /// every core at once. It reads the file opened here, not whatever has
    /// its path by then. Damaged audio stops it. That's asked of the decoder
    /// only: the demuxer would refuse a picture without a media type.
    fn ffmpeg(&self) -> Result<Command> {
        let mut ffmpeg = Command::new("ffmpeg");
        ffmpeg
            .args(["-nostdin", "-v", "error", "-xerror"])
            .args(["-err_detect:a", "explode", "-threads", "1"])
            .args(["-i", "/dev/stdin", "-map", "0:a:0"])
            .stdin(self.file.try_clone().map_err(server)?);
        Ok(ffmpeg)
    }

    /// Write the Opus stream `from` into a temporary file in `dir`, with this
    /// file's comments and pictures; it's whole and on disk then.
    fn write(&self, from: &mut impl BufRead, width: Option<u32>, dir: &Path) -> Result<Written> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        fs::create_dir_all(dir).map_err(server)?;
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let tmp = dir.join(format!("{}-{n}.tmp", std::process::id()));
        let file = File::create(&tmp).map_err(server)?;
        let mut written = Written {
            tmp,
            hash: String::new(),
            size: 0,
        };
        let mut to = Hashing {
            to: BufWriter::with_capacity(1 << 20, file),
            hasher: blake3::Hasher::new(),
            size: 0,
        };
        let samples = self.remux(from, width, &mut to)?;
        // Opus counts at 48 kHz. ffmpeg's resampler is a few samples off for
        // the shortest files.
        let expected = self.samples as f64 * 48_000.0 / f64::from(self.rate);
        if self.samples != 0 && (samples as f64 - expected).abs() > 48.0 {
            return Err(Error::File(format!(
                "{samples} samples came out instead of {expected:.0}"
            )));
        }
        self.unchanged()?;
        let file = to.to.into_inner().map_err(server)?;
        file.sync_all().map_err(server)?;
        written.hash = to.hasher.finalize().to_hex().to_string();
        written.size = to.size;
        Ok(written)
    }

    /// Copy an Ogg Opus stream, with its comments replaced by this file's;
    /// gives how many samples it plays.
    fn remux(
        &self,
        from: &mut impl BufRead,
        width: Option<u32>,
        to: &mut impl Write,
    ) -> Result<u64> {
        let head = Page::read(from)?.ok_or_else(|| file("there's no audio"))?;
        let skipped = match head.body() {
            b if b.starts_with(b"OpusHead") && b.len() >= 19 => u16::from_le_bytes([b[10], b[11]]),
            _ => return Err(file("not an Opus stream")),
        };
        to.write_all(&head.0).map_err(server)?;
        // The second packet is the comments, on pages of their own.
        let mut old = Vec::new();
        loop {
            let page = Page::read(from)?.ok_or_else(|| file("the audio is cut short"))?;
            old.extend_from_slice(page.body());
            if page.ends_packet() {
                break;
            }
        }
        let vendor = old
            .strip_prefix(b"OpusTags")
            .and_then(|b| text(&mut &*b))
            .ok_or_else(|| file("the Opus comments can't be read"))?;
        let packet = self.packet(vendor, width);
        let pages = paginate([packet.as_slice()], head.serial(), 0, 0).map_err(file)?;
        let mut sequence = 1;
        for mut page in pages {
            page.header_mut().sequence_number = sequence;
            page.gen_crc();
            to.write_all(&page.as_bytes()).map_err(server)?;
            sequence += 1;
        }
        let (mut end, mut whole) = (0, false);
        while let Some(mut page) = Page::read(from)? {
            // -1: no packet ends on this page.
            if page.position() != u64::MAX {
                end = page.position();
            }
            whole = page.is_last();
            page.number(sequence);
            to.write_all(&page.0).map_err(server)?;
            sequence += 1;
        }
        if !whole {
            return Err(file("the audio is cut short"));
        }
        Ok(end.saturating_sub(skipped.into()))
    }

    /// The comments packet: this file's comments as they are, the gains
    /// Opus players look for, and its pictures.
    fn packet(&self, vendor: &[u8], width: Option<u32>) -> Vec<u8> {
        let mut comments = self.comments.clone();
        comments.extend(gains(&self.comments));
        for picture in &self.pictures {
            let scaled = width.and_then(|w| scaled(picture, w));
            let picture = scaled.as_deref().unwrap_or(picture);
            let mut comment = b"METADATA_BLOCK_PICTURE=".to_vec();
            comment.extend(BASE64.encode(picture).into_bytes());
            comments.push(comment);
        }
        let mut packet = b"OpusTags".to_vec();
        push(&mut packet, vendor);
        packet.extend((comments.len() as u32).to_le_bytes());
        for comment in &comments {
            push(&mut packet, comment);
        }
        packet
    }
}

/// A file written but not in its place yet; it goes if it never gets there.
struct Written {
    tmp: PathBuf,
    hash: String,
    size: u64,
}

impl Written {
    fn place(&self, dir: &Path) -> Result<Made> {
        let path = dir.join(format!("{}.opus", self.hash));
        fs::rename(&self.tmp, path).map_err(server)?;
        Ok(Made {
            hash: self.hash.clone(),
            size: self.size,
        })
    }
}

impl Drop for Written {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.tmp);
    }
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

/// Length-prefixed text, as Vorbis comments have it.
fn text<'a>(from: &mut &'a [u8]) -> Option<&'a [u8]> {
    let (len, rest) = from.split_first_chunk::<4>()?;
    let (text, rest) = rest.split_at_checked(u32::from_le_bytes(*len) as usize)?;
    *from = rest;
    Some(text)
}

fn push(to: &mut Vec<u8>, text: &[u8]) {
    to.extend((text.len() as u32).to_le_bytes());
    to.extend(text);
}

/// The comments of a FLAC's comment block, each `NAME=value`.
fn comments(mut block: &[u8]) -> io::Result<Vec<Vec<u8>>> {
    let short = || io::Error::from(io::ErrorKind::UnexpectedEof);
    text(&mut block).ok_or_else(short)?;
    let (count, mut block) = block.split_first_chunk::<4>().ok_or_else(short)?;
    (0..u32::from_le_bytes(*count))
        .map(|_| text(&mut block).map(<[u8]>::to_vec).ok_or_else(short))
        .collect()
}

/// Opus's own gain tags (RFC 7845) for a file's ReplayGain: in 256ths of a
/// dB, to -23 LUFS where ReplayGain goes to -18. Players take these over
/// ReplayGain's in an Opus file (Poweramp, Rockbox), or know only these.
/// ReplayGain's stay beside them, for its peaks and for other players.
fn gains(comments: &[Vec<u8>]) -> Vec<Vec<u8>> {
    let value = |name: &str| {
        comments.iter().find_map(|c| {
            let (key, value) = std::str::from_utf8(c).ok()?.split_once('=')?;
            key.eq_ignore_ascii_case(name).then_some(value)
        })
    };
    [
        ("REPLAYGAIN_TRACK_GAIN", "R128_TRACK_GAIN"),
        ("REPLAYGAIN_ALBUM_GAIN", "R128_ALBUM_GAIN"),
    ]
    .into_iter()
    .filter(|(_, r128)| value(r128).is_none())
    .filter_map(|(gain, r128)| {
        let db = value(gain)?.trim();
        let db = db
            .trim_end_matches(|c: char| c.is_ascii_alphabetic())
            .trim();
        let db: f64 = db.parse().ok()?;
        // `as` keeps it within what the tag may hold.
        Some(format!("{r128}={}", ((db - 5.0) * 256.0).round() as i16).into_bytes())
    })
    .collect()
}

/// A FLAC picture block with its image scaled down to `width`; None if it
/// isn't wider, or can't be read, and so stays as it is.
fn scaled(picture: &[u8], width: u32) -> Option<Vec<u8>> {
    fn text<'a>(from: &mut &'a [u8]) -> Option<&'a [u8]> {
        let (len, rest) = from.split_first_chunk::<4>()?;
        let (text, rest) = rest.split_at_checked(u32::from_be_bytes(*len) as usize)?;
        *from = rest;
        Some(text)
    }
    let (kind, mut rest) = picture.split_first_chunk::<4>()?;
    let _media_type = text(&mut rest)?;
    let description = text(&mut rest)?;
    // Width, height, depth, colors.
    let (_, mut rest) = rest.split_first_chunk::<16>()?;
    let art = Art::new(text(&mut rest)?.to_vec()).ok()?;
    if art.width <= width {
        return None;
    }
    let art = Art::new(art.device_file(Some(width)).ok()?.0).ok()?;
    let image = art.file_bytes().ok()?;
    let mut out = kind.to_vec();
    for text in [b"image/jpeg".as_slice(), description] {
        out.extend((text.len() as u32).to_be_bytes());
        out.extend(text);
    }
    for n in [art.width, art.height, 24, 0, image.len() as u32] {
        out.extend(n.to_be_bytes());
    }
    out.extend(image);
    Some(out)
}

/// An Ogg page, whole.
struct Page(Vec<u8>);

impl Page {
    /// The next page, its checksum checked; None at the end.
    fn read(from: &mut impl BufRead) -> Result<Option<Self>> {
        if from.fill_buf().map_err(file)?.is_empty() {
            return Ok(None);
        }
        let mut page = Page(vec![0; 27]);
        let mut more = |page: &mut Vec<u8>, at: usize| {
            from.read_exact(&mut page[at..])
                .map_err(|_| file("the audio is cut short"))
        };
        more(&mut page.0, 0)?;
        let segments = 27 + usize::from(page.0[26]);
        page.0.resize(segments, 0);
        more(&mut page.0, 27)?;
        let body: usize = page.0[27..].iter().map(|&n| usize::from(n)).sum();
        page.0.resize(segments + body, 0);
        more(&mut page.0, segments)?;
        if !page.0.starts_with(b"OggS") || page.checksum() != page.checked() {
            return Err(file("the audio is damaged"));
        }
        Ok(Some(page))
    }

    fn number(&mut self, sequence: u32) {
        self.0[18..22].copy_from_slice(&sequence.to_le_bytes());
        self.checked();
    }

    fn checksum(&self) -> u32 {
        u32::from_le_bytes(self.0[22..26].try_into().expect("4 bytes"))
    }

    /// Work out the checksum, and set it.
    fn checked(&mut self) -> u32 {
        self.0[22..26].fill(0);
        let crc = crc32(&self.0);
        self.0[22..26].copy_from_slice(&crc.to_le_bytes());
        crc
    }

    fn body(&self) -> &[u8] {
        &self.0[27 + usize::from(self.0[26])..]
    }

    /// The granule position: the samples played by the end of the page.
    fn position(&self) -> u64 {
        u64::from_le_bytes(self.0[6..14].try_into().expect("8 bytes"))
    }

    fn serial(&self) -> u32 {
        u32::from_le_bytes(self.0[14..18].try_into().expect("4 bytes"))
    }

    fn is_last(&self) -> bool {
        self.0[5] & 4 != 0
    }

    fn ends_packet(&self) -> bool {
        self.0[26 + usize::from(self.0[26])] != 255
    }
}

/// Hashes and counts what's written through it.
struct Hashing<W> {
    to: W,
    hasher: blake3::Hasher,
    size: u64,
}

impl<W: Write> Write for Hashing<W> {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let n = self.to.write(bytes)?;
        self.hasher.update(&bytes[..n]);
        self.size += n as u64;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.to.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("coversync-opus-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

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
        // Into a file: ffmpeg goes back to fill in the length and MD5.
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
        let mut block = Vec::new();
        push(&mut block, b"a tagger");
        block.extend((comments.len() as u32).to_le_bytes());
        for c in comments {
            push(&mut block, c.as_bytes());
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
        open(path).unwrap()
    }

    fn open(path: &Path) -> Result<Flac> {
        let meta = fs::metadata(path).unwrap();
        Flac::open(path, meta.len(), crate::hashes::mtime_ns(&meta).unwrap())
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

    fn png(size: &str) -> Vec<u8> {
        let source = format!("testsrc=s={size}");
        ffmpeg(&[
            "-f",
            "lavfi",
            "-i",
            &source,
            "-frames:v",
            "1",
            "-f",
            "image2",
            "-c:v",
            "png",
            "-",
        ])
    }

    /// An Opus file's comments and the content of its audio pages, but for
    /// their numbers and checksums.
    fn read(path: &Path) -> (Vec<String>, Vec<u8>) {
        let mut from = BufReader::new(File::open(path).unwrap());
        let (mut tags, mut audio) = (Vec::new(), Vec::new());
        Page::read(&mut from).unwrap().unwrap();
        loop {
            let page = Page::read(&mut from).unwrap().unwrap();
            tags.extend_from_slice(page.body());
            if page.ends_packet() {
                break;
            }
        }
        while let Some(page) = Page::read(&mut from).unwrap() {
            audio.extend_from_slice(&page.0[..18]);
            audio.extend_from_slice(&page.0[26..]);
        }
        let tags = comments(tags.strip_prefix(b"OpusTags").unwrap()).unwrap();
        let tags = tags.into_iter().map(|t| String::from_utf8(t).unwrap());
        (tags.collect(), audio)
    }

    fn samples(path: &Path, channels: usize) -> usize {
        let path = path.to_str().unwrap();
        ffmpeg(&["-i", path, "-f", "s16le", "-"]).len() / 2 / channels
    }

    // Every comment arrives as the FLAC has it (order, repeats, custom names
    // and empty values included), with the gains for Opus players, and so do
    // the pictures, untouched unless wider than asked for. New tags on the
    // same audio make the file encoding again would, from the old one.
    // Bugs caught: 0, False positives: 0
    #[test]
    fn tags_and_art_are_the_flacs_and_a_new_tag_encodes_nothing() {
        if unavailable().is_some() {
            eprintln!("ffmpeg can't make Opus: skipped");
            return;
        }
        let dir = scratch("tags");
        let made = dir.join("made");
        let tags = [
            "TITLE=Ünï",
            "ALBUMARTIST=One",
            "ALBUMARTIST=Two",
            "My Own Tag=a=b",
            "empty=",
            "LYRICS=first\nsecond",
            "replaygain_track_gain=-6.50 dB",
            "REPLAYGAIN_TRACK_PEAK=0.98",
        ];
        let pictures = [
            picture(3, "image/png", &png("300x200")),
            picture(4, "", b"not an image"),
        ];
        let source = "sine=d=3:r=44100";
        let first = flac(&dir.join("a.flac"), source, &tags, &pictures);
        let a = first.encode(128, None, &made).unwrap();
        let path = |m: &Made| made.join(format!("{}.opus", m.hash));
        let bytes = fs::read(path(&a)).unwrap();
        assert_eq!(a.size, bytes.len() as u64);
        assert_eq!(a.hash, blake3::hash(&bytes).to_hex().to_string());
        let (got, audio) = read(&path(&a));
        let blocks: Vec<String> = pictures
            .iter()
            .map(|p| format!("METADATA_BLOCK_PICTURE={}", BASE64.encode(p)))
            .collect();
        let mut expected: Vec<String> = tags.map(String::from).to_vec();
        expected.push("R128_TRACK_GAIN=-2944".into());
        expected.extend(blocks.clone());
        assert_eq!(got, expected);
        // Other readers find them too.
        let tagged = lofty::read_from_path(path(&a)).unwrap();
        let tag = lofty::file::TaggedFileExt::primary_tag(&tagged).unwrap();
        assert!(pictures[0].ends_with(tag.pictures()[0].data()));

        let second = flac(
            &dir.join("b.flac"),
            source,
            &["TITLE=New"],
            std::slice::from_ref(&pictures[0]),
        );
        assert_eq!(first.audio().unwrap(), second.audio().unwrap());
        // Without its MD5, a FLAC is known by its decoded audio.
        let nameless = |from: &str| {
            let mut bytes = fs::read(dir.join(from)).unwrap();
            let at = bytes.windows(4).position(|w| w == b"fLaC").unwrap() + 26;
            bytes[at..at + 16].fill(0);
            let path = dir.join("nameless.flac");
            fs::write(&path, bytes).unwrap();
            open(&path).unwrap().audio().unwrap()
        };
        assert_eq!(nameless("a.flac"), nameless("b.flac"));
        let b = second.retag(&path(&a), Some(150), &made).unwrap();
        assert_eq!(b, second.encode(128, Some(150), &made).unwrap());
        let (got, same) = read(&path(&b));
        assert_eq!(same, audio);
        assert_eq!(got[0], "TITLE=New");
        let block = got[1].strip_prefix("METADATA_BLOCK_PICTURE=").unwrap();
        let block = BASE64.decode(block.as_bytes()).unwrap();
        // Past its type, the 10 letters of image/jpeg, "front", its size and
        // its length.
        let art = Art::new(block[4 + 14 + 9 + 16 + 4..].to_vec()).unwrap();
        assert_eq!((art.width, art.height), (150, 100));
        // Only what was made is there.
        assert_eq!(fs::read_dir(&made).unwrap().count(), 2);
        fs::remove_dir_all(&dir).unwrap();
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
        let dir = scratch("lengths");
        let side = "aevalsrc=sin(t)|sin(t)|0|0|sin(t)|0:c=5.1(side):s=48000:d=1.5";
        for (source, channels, expected) in [
            ("sine=d=2.345:r=44100", 1, 112_560),
            ("sine=d=1.001:r=96000", 1, 48_048),
            ("aevalsrc=sin(t)|cos(t):s=192000:d=1", 2, 48_000),
            (side, 6, 72_000),
        ] {
            let flac = flac(&dir.join("a.flac"), source, &["TITLE=x"], &[]);
            let made = flac.encode(192, None, &dir).unwrap();
            let path = dir.join(format!("{}.opus", made.hash));
            let got = samples(&path, channels);
            assert!(got.abs_diff(expected) <= 1, "{source}: {got}");
        }
        fs::remove_dir_all(&dir).unwrap();
    }

    // Nothing is made of a FLAC that's damaged, or that isn't the one asked
    // for any more, nor of a damaged Opus file, and nothing is left behind.
    // Bugs caught: 0, False positives: 0
    #[test]
    fn damaged_or_changed_files_make_nothing() {
        if unavailable().is_some() {
            eprintln!("ffmpeg can't make Opus: skipped");
            return;
        }
        let dir = scratch("damaged");
        let path = dir.join("a.flac");
        let good = flac(&path, "sine=d=3", &["TITLE=x"], &[]);
        let made = good.encode(128, None, &dir.join("good")).unwrap();
        let whole = fs::read(dir.join(format!("good/{}.opus", made.hash))).unwrap();
        let to = dir.join("made");
        for bad in [&whole[..whole.len() / 2], &whole[..whole.len() - 1]] {
            fs::write(dir.join("bad.opus"), bad).unwrap();
            let made = good.retag(&dir.join("bad.opus"), None, &to);
            assert!(matches!(made, Err(Error::File(_))), "{made:?}");
        }
        let mut flipped = whole.clone();
        flipped[whole.len() / 2] ^= 1;
        fs::write(dir.join("bad.opus"), flipped).unwrap();
        assert!(good.retag(&dir.join("bad.opus"), None, &to).is_err());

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
            let made = open(&path).unwrap().encode(128, None, &to);
            assert!(matches!(made, Err(Error::File(_))), "{made:?}");
        }
        // The same content again, but saved since `good` was opened.
        fs::write(&path, &whole).unwrap();
        let made = good.encode(128, None, &to);
        assert!(matches!(made, Err(Error::Changed)), "{made:?}");
        assert_eq!(fs::read_dir(&to).unwrap().count(), 0);
        fs::remove_dir_all(&dir).unwrap();
    }

    // A FLAC without tags is fine, but not one that only has them where they
    // aren't copied from.
    // Bugs caught: 0, False positives: 0
    #[test]
    fn tags_only_in_an_id3_tag_arent_lost() {
        let dir = scratch("id3");
        let path = dir.join("a.flac");
        let mut bare = b"fLaC\x80\0\0\x22".to_vec();
        bare.extend([1; 34]);
        fs::write(&path, &bare).unwrap();
        assert!(open(&path).is_ok());
        fs::write(&path, [b"ID3\x04\0\0\0\0\0\x05extra", &bare[..]].concat()).unwrap();
        assert!(matches!(open(&path), Err(Error::File(_))));
        fs::remove_dir_all(&dir).unwrap();
    }

    // ReplayGain (to -18 LUFS) becomes Opus's gain (to -23, in 256ths of a
    // dB), within what the tag may hold, unless the file has its own.
    // Bugs caught: 0, False positives: 0
    #[test]
    fn replaygain_becomes_opus_gain() {
        let gains = |tags: &[&str]| {
            let tags: Vec<Vec<u8>> = tags.iter().map(|t| t.as_bytes().to_vec()).collect();
            let text = |g: Vec<u8>| String::from_utf8(g).unwrap();
            gains(&tags).into_iter().map(text).collect::<Vec<_>>()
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
