//! What a tag save takes from a file, kept so the save can be undone.
//!
//! A save changes a file's tags and leaves its audio as it was, only moved
//! up or down in the file. So the file before the save is a run of the file
//! after it, with another beginning and perhaps another end: those are kept
//! (a few kilobytes, unless a cover is among them), not the audio. A file
//! whose audio did change (Ogg's pages can) is kept whole.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::time::{Duration, UNIX_EPOCH};

use crate::tags::Prepared;
use crate::{Result, hashes};

/// How much of the files is compared at a time.
const CHUNK: usize = 256 * 1024;

/// A file as it was before a save, given the file the save made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Kept {
    /// When it was modified, in nanoseconds since the Unix epoch.
    pub mtime_ns: i64,
    /// Its beginning.
    pub head: Vec<u8>,
    /// Then the saved file's bytes from here,
    pub from: u64,
    /// this many.
    pub len: u64,
    /// And its end.
    pub tail: Vec<u8>,
}

/// How many bytes `a` and `b` have in common from offsets `x` and `y` on,
/// forward, or before them, backward.
fn alike(a: &File, b: &File, x: u64, y: u64, forward: bool) -> io::Result<u64> {
    let most = match forward {
        true => (a.metadata()?.len() - x).min(b.metadata()?.len() - y),
        false => x.min(y),
    };
    let (mut one, mut other) = (vec![0; CHUNK], vec![0; CHUNK]);
    let mut same = 0;
    while same < most {
        let n = (most - same).min(CHUNK as u64);
        let (at_a, at_b) = match forward {
            true => (x + same, y + same),
            false => (x - same - n, y - same - n),
        };
        let (one, other) = (&mut one[..n as usize], &mut other[..n as usize]);
        a.read_exact_at(one, at_a)?;
        b.read_exact_at(other, at_b)?;
        if one == other {
            same += n;
            continue;
        }
        let differs = |(p, q): (&u8, &u8)| p != q;
        let pairs = one.iter().zip(other.iter());
        return Ok(same
            + match forward {
                true => pairs.into_iter().position(differs),
                false => pairs.rev().position(differs),
            }
            .unwrap_or(0) as u64);
    }
    Ok(same)
}

/// What to keep of `old` to get it back from `new`, its edited copy.
pub fn keep(old: &Path, new: &Path) -> io::Result<Kept> {
    let (old, new) = (File::open(old)?, File::open(new)?);
    let (meta, new_len) = (old.metadata()?, new.metadata()?.len());
    let len = meta.len();
    // The middle of the file is audio: where the save put it is known from
    // either end of the file, whichever the save left alone.
    let middle = len / 2;
    let mut best = (0, 0, 0);
    let from_end = (middle + new_len).checked_sub(len);
    let places = from_end.filter(|at| *at != middle).into_iter();
    for at in places.chain([middle]).filter(|at| *at <= new_len) {
        let after = alike(&old, &new, middle, at, true)?;
        if after == 0 {
            continue;
        }
        let before = alike(&old, &new, middle, at, false)?;
        if before + after > best.2 {
            best = (middle - before, at - before, before + after);
        }
    }
    let (start, from, run) = best;
    let part = |at: u64, n: u64| -> io::Result<Vec<u8>> {
        let mut bytes = vec![0; usize::try_from(n).map_err(io::Error::other)?];
        old.read_exact_at(&mut bytes, at)?;
        Ok(bytes)
    };
    Ok(Kept {
        mtime_ns: hashes::mtime_ns(&meta)?,
        head: part(0, start)?,
        from,
        len: run,
        tail: part(start + run, len - start - run)?,
    })
}

/// The file `path` was before the save that `kept` is of, written to a copy
/// beside it, as [`crate::tags::prepare_owned`] writes an edit, dates and
/// all. `path` has to be as that save left it.
pub fn restore(
    path: &Path,
    kept: &Kept,
    owner: impl FnOnce(&Path, &File) -> Result<()>,
) -> Result<Prepared> {
    let mut saved = File::open(path)?;
    let (prepared, mut file) = Prepared::begin(path, owner)?;
    file.write_all(&kept.head)?;
    saved.seek(SeekFrom::Start(kept.from))?;
    let copied = io::copy(&mut (&mut saved).take(kept.len), &mut file)?;
    if copied != kept.len {
        return Err(io::Error::from(io::ErrorKind::UnexpectedEof).into());
    }
    file.write_all(&kept.tail)?;
    file.set_permissions(saved.metadata()?.permissions())?;
    let modified = Duration::from_nanos(kept.mtime_ns.unsigned_abs());
    file.set_modified(UNIX_EPOCH + modified)?;
    file.sync_all()?;
    Ok(prepared)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn dir(name: &str) -> std::path::PathBuf {
        let dir =
            std::env::temp_dir().join(format!("coversync-kept-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    // Whatever a save changes around the audio, the file before it comes
    // back byte for byte with its date, and only what changed is kept.
    // Bugs caught: 0, False positives: 0
    #[test]
    fn a_file_comes_back_from_the_one_a_save_made() {
        let dir = dir("back");
        let (old, new) = (dir.join("old"), dir.join("new"));
        // Longer than a chunk to either side of the middle, never repeating.
        let audio: Vec<u8> = (0..200_000u32).flat_map(u32::to_le_bytes).collect();
        let file = |head: &str, tail: &str| [head.as_bytes(), &audio, tail.as_bytes()].concat();
        let was = file("a short head", "the end");
        for (now, most) in [
            // At the front, at the end, both by as much, and neither.
            (file("a head longer than that was", "the end"), 12),
            (file("a short head", "another ending"), 7),
            (file("some new one", "the END"), 19),
            (was.clone(), 0),
            // Both, by other lengths: nothing tells where the audio went.
            (file("a head longer than that was", "end"), was.len()),
            // The audio is another's.
            (b"nothing like it".to_vec(), was.len()),
        ] {
            fs::write(&old, &was).unwrap();
            let date = UNIX_EPOCH + Duration::from_nanos(1_500_000_000_123_456_789);
            File::options()
                .write(true)
                .open(&old)
                .unwrap()
                .set_modified(date)
                .unwrap();
            fs::write(&new, &now).unwrap();
            let kept = keep(&old, &new).unwrap();
            let size = kept.head.len() + kept.tail.len();
            assert!(size <= most, "{size} kept, of at most {most}");
            restore(&new, &kept, |_, _| Ok(()))
                .unwrap()
                .commit()
                .unwrap();
            assert!(fs::read(&new).unwrap() == was);
            assert_eq!(fs::metadata(&new).unwrap().modified().unwrap(), date);
        }
        fs::remove_dir_all(&dir).unwrap();
    }
}
