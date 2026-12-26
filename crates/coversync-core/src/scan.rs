//! Library scanning: find audio files, read changed ones, then refresh covers.

#[cfg(feature = "server")]
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
#[cfg(feature = "server")]
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use rayon::prelude::*;
use sha2::{Digest, Sha256};
#[cfg(feature = "server")]
use walkdir::WalkDir;

#[cfg(feature = "server")]
use crate::cover::CoverCache;
use crate::db::FileStat;
use crate::model::{Collection, ScanProgress};
#[cfg(feature = "server")]
use crate::upload;
use crate::{Library, Result, tags};

const BATCH: usize = 256;

pub type Progress = Arc<RwLock<ScanProgress>>;

fn update(progress: &Progress, f: impl FnOnce(&mut ScanProgress)) {
    f(&mut progress.write().unwrap_or_else(|e| e.into_inner()));
}

#[cfg(feature = "server")]
fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

/// Multi-disc releases keep each disc in a `CD1`/`Disc 2` folder; treat the
/// parent as the album directory so the discs group together.
pub fn album_dir(file: &Path) -> PathBuf {
    let parent = file.parent().unwrap_or(Path::new("/"));
    let name = parent
        .file_name()
        .map(|n| n.to_string_lossy())
        .unwrap_or_default();
    match disc_folder_number(&name) {
        Some(_) => parent.parent().unwrap_or(parent).to_path_buf(),
        None => parent.to_path_buf(),
    }
}

/// [`album_dir`] for a file of `collection` found under `root`, never above
/// the Library folder (which may itself be called `CD1`).
pub fn album_dir_in(collection: Collection, root: &Path, file: &Path) -> PathBuf {
    let dir = album_dir(file);
    if collection == Collection::Library && !dir.starts_with(root) {
        root.to_path_buf()
    } else {
        dir
    }
}

/// The disc number of a `CD1` / `Disc 2` / `disk_3` style folder name.
pub fn disc_folder_number(name: &str) -> Option<u32> {
    static DISC: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"^(?:cd|disc|disk)[ ._-]*([0-9]+)").unwrap()
    });
    // Lowercased, not the regex's case folding, which takes "ſ" for "s".
    DISC.captures(&name.to_lowercase())?[1].parse().ok()
}

/// The id of an album of `collection` found under `root`. A Library album's
/// is taken from its folder relative to the Library folder, so it stays the
/// same when the Library moves.
pub fn album_id_in(collection: Collection, root: &Path, dir: &Path, album: Option<&str>) -> String {
    match collection {
        Collection::Library => album_id(dir.strip_prefix(root).unwrap_or(dir), album),
        Collection::Inbox => album_id(dir, album),
    }
}

/// Stable album id from its directory and album title.
pub fn album_id(dir: &Path, album: Option<&str>) -> String {
    let mut h = Sha256::new();
    h.update(dir.as_os_str().as_encoded_bytes());
    h.update([0]);
    h.update(album.unwrap_or_default().to_lowercase().as_bytes());
    h.finalize()
        .iter()
        .take(8)
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub fn stat(path: PathBuf, root: &Path, collection: Collection) -> Option<FileStat> {
    try_stat(path, root, collection).ok().flatten()
}

/// [`stat`], telling a file that can't be looked at (an error) from one
/// with a time that isn't indexed, before 1970 (None).
fn try_stat(
    path: PathBuf,
    root: &Path,
    collection: Collection,
) -> std::io::Result<Option<FileStat>> {
    let meta = path.metadata()?;
    let Ok(since) = meta.modified()?.duration_since(UNIX_EPOCH) else {
        return Ok(None);
    };
    let mtime = since.as_secs() as i64;
    Ok(Some(FileStat {
        mtime_ns: crate::hashes::mtime_ns(&meta).unwrap_or(-1),
        hash: None,
        path,
        root: root.to_path_buf(),
        mtime,
        size: meta.len(),
        collection,
        added: None,
    }))
}

/// Whether an error on a path means nothing is there, rather than something
/// that can't be read just now.
pub fn is_gone(error: &std::io::Error) -> bool {
    use std::io::ErrorKind::{NotADirectory, NotFound};
    matches!(error.kind(), NotFound | NotADirectory)
}

/// What a walk of the roots found.
#[cfg(feature = "server")]
#[derive(Default)]
struct Walked {
    files: Vec<FileStat>,
    /// Folders and files that are there but couldn't be read (no permission,
    /// a failing disk, a link to a disk not mounted): what was indexed at or
    /// under them is unknown, not gone.
    unreadable: HashSet<PathBuf>,
    /// Each folder's image files: a sum of digests of their names, times
    /// and sizes, whatever order they're found in.
    images: HashMap<PathBuf, u64>,
}

#[cfg(feature = "server")]
impl Walked {
    /// Note that `path` couldn't be read, unless it's no longer there.
    fn missed(&mut self, path: &Path, error: &dyn std::fmt::Display, progress: &Progress) {
        // The path itself, not what a link there leads to.
        let gone = path.symlink_metadata().is_err_and(|e| is_gone(&e));
        if gone || !self.unreadable.insert(path.to_path_buf()) {
            return;
        }
        tracing::warn!(path = %path.display(), "can't be scanned, keeping what was indexed there: {error}");
        update(progress, |p| p.errors += 1);
    }

    /// Whether a file indexed at `path` may still be there, unseen.
    fn may_hold(&self, path: &Path) -> bool {
        !self.unreadable.is_empty() && path.ancestors().any(|p| self.unreadable.contains(p))
    }
}

/// A link in `folder` to a folder that can't be opened, for the same reason
/// as `error`, other than those in `known`. With none, `error` may be about
/// the folder's own listing, cut short.
#[cfg(feature = "server")]
fn shut_link(folder: &Path, error: &walkdir::Error, known: &HashSet<PathBuf>) -> Option<PathBuf> {
    let reason = error.io_error()?.raw_os_error()?;
    let entries: std::io::Result<Vec<_>> = std::fs::read_dir(folder).ok()?.collect();
    entries.ok()?.iter().map(|e| e.path()).find(|p| {
        !known.contains(p)
            && p.is_symlink()
            && p.is_dir()
            && std::fs::File::open(p).is_err_and(|e| e.raw_os_error() == Some(reason))
    })
}

#[cfg(feature = "server")]
fn walk(roots: &[(PathBuf, Collection)], progress: &Progress) -> Walked {
    let mut found = Walked::default();
    for (root, collection) in roots {
        // The folders the walk is in, outermost first: an error that names
        // no path is about the innermost.
        let mut inside: Vec<PathBuf> = Vec::new();
        for entry in WalkDir::new(root)
            .follow_links(true)
            .into_iter()
            // Uploads being staged stay out of the Inbox until they're finished.
            .filter_entry(|e| !(e.file_type().is_dir() && e.file_name() == upload::STAGING))
        {
            let entry = match entry {
                Ok(entry) => entry,
                // A link to a folder it's in: all there is walked already.
                Err(e) if e.loop_ancestor().is_some() => continue,
                Err(e) => {
                    let folder = inside.get(e.depth().saturating_sub(1)).unwrap_or(root);
                    // The walk doesn't name a link to a folder it can't open.
                    // The rest of the folder it's in was read all the same.
                    let link = match e.path() {
                        Some(_) => None,
                        None => shut_link(folder, &e, &found.unreadable),
                    };
                    let path = e.path().or(link.as_deref()).unwrap_or(folder);
                    found.missed(path, &e, progress);
                    continue;
                }
            };
            if entry.file_type().is_dir() {
                inside.truncate(entry.depth());
                inside.push(entry.into_path());
                continue;
            }
            if !entry.file_type().is_file() {
                continue;
            }
            let name = entry.file_name().to_string_lossy();
            if crate::cover::is_image(entry.path())
                && let (Some(folder), Ok(meta)) = (entry.path().parent(), entry.metadata())
            {
                let time = crate::hashes::mtime_ns(&meta).unwrap_or(-1);
                let digest = Sha256::digest(format!("{name}\n{time}\n{}", meta.len()));
                let sum = found.images.entry(folder.to_path_buf()).or_default();
                *sum = sum.wrapping_add(digest[..8].iter().fold(0, |n, b| n << 8 | u64::from(*b)));
            }
            if name.starts_with('.') || !tags::is_audio(entry.path()) {
                continue;
            }
            match try_stat(entry.path().to_path_buf(), root, *collection) {
                Ok(Some(s)) => {
                    found.files.push(s);
                    if found.files.len() % 500 == 0 {
                        let n = found.files.len() as u64;
                        update(progress, |p| p.files_seen = n);
                    }
                }
                Ok(None) => {}
                Err(e) => found.missed(entry.path(), &e, progress),
            }
        }
    }
    found
}

/// The configured custom tag ids, sorted: what [`Library::custom_tag_reader`] keeps.
#[cfg(feature = "server")]
fn custom_tag_signature(custom: &[crate::rules::CustomTag]) -> String {
    let mut ids: Vec<&str> = custom.iter().map(|c| c.id.as_str()).collect();
    ids.sort_unstable();
    ids.join(",")
}

/// Index what a tag save wrote and moved, all in one transaction with the
/// moves (see [`Library::upsert_moving`]), after reading every file: one
/// that can't be read leaves the index as it was. `moved` pairs Library
/// tracks' old paths with their new, and `batch` names the record of those
/// moves, which goes with them.
pub fn index_moved(
    lib: &Library,
    files: Vec<FileStat>,
    moved: &[(PathBuf, PathBuf)],
    batch: Option<&str>,
    progress: &Progress,
) -> Result<()> {
    let custom = lib.library_setup()?.rules.custom_tags;
    let read = files
        .par_iter()
        .map(|stat| {
            let t = tags::read_with_custom(&stat.path, &custom)?;
            let dir = album_dir_in(stat.collection, &stat.root, &stat.path);
            let id = album_id_in(stat.collection, &stat.root, &dir, t.album.as_deref());
            Ok((stat.clone(), id, dir, t))
        })
        .collect::<Result<Vec<_>>>()?;
    lib.upsert_moving(&read, moved, batch)?;
    update(progress, |p| p.files_read += read.len() as u64);
    Ok(())
}

/// Read tags for the given files and store them, in batches.
pub fn index_files(lib: &Library, files: Vec<FileStat>, progress: &Progress) -> Result<()> {
    let custom = lib.library_setup()?.rules.custom_tags;
    for chunk in files.chunks(BATCH) {
        let read: Vec<_> = chunk
            .par_iter()
            .filter_map(|stat| match tags::read_with_custom(&stat.path, &custom) {
                Ok(t) => {
                    let dir = album_dir_in(stat.collection, &stat.root, &stat.path);
                    let id = album_id_in(stat.collection, &stat.root, &dir, t.album.as_deref());
                    Some((stat.clone(), id, dir, t))
                }
                Err(e) => {
                    tracing::warn!(path = %stat.path.display(), "unreadable: {e}");
                    update(progress, |p| p.errors += 1);
                    None
                }
            })
            .collect();
        lib.upsert(&read)?;
        let n = chunk.len() as u64;
        update(progress, |p| p.files_read += n);
    }
    Ok(())
}

/// Files just written by an import get their final digest before the same
/// index transaction publishes them. Scans and tag edits leave this to the
/// worker (tag edits invalidate the old digest before answering).
pub fn index_written_files(
    lib: &Library,
    mut files: Vec<FileStat>,
    progress: &Progress,
) -> Result<()> {
    files.par_iter_mut().for_each(|stat| {
        if stat.collection != Collection::Library {
            return;
        }
        if stat.hash.as_ref().is_some_and(|h| h.size != stat.size || h.mtime_ns != stat.mtime_ns) {
            stat.hash = None;
        }
        if stat.hash.is_none() {
            match crate::hashes::file(&stat.path) {
                Ok(hash) if hash.size == stat.size && hash.mtime_ns == stat.mtime_ns => stat.hash = Some(hash),
                Ok(_) => tracing::warn!(path = %stat.path.display(), "file changed while indexing its hash"),
                Err(e) => tracing::warn!(path = %stat.path.display(), "hash after write: {e}"),
            }
        }
        // A hash failure must not hide a completed write from the index or
        // retain its previous digest. The background pass can retry it.
    });
    index_files(lib, files, progress)
}

/// Full incremental scan of the Inbox and Library folders, then the cover
/// pass. The index ends up holding exactly the files under `roots`, and
/// those it held at or under a path that couldn't be read this time.
#[cfg(feature = "server")]
pub fn scan(
    lib: &Library,
    covers: &CoverCache,
    roots: &[(PathBuf, Collection)],
    progress: &Progress,
) -> Result<()> {
    update(progress, |p| {
        *p = ScanProgress {
            running: true,
            phase: "walking".into(),
            ..Default::default()
        }
    });
    let walked = walk(roots, progress);
    let known = lib.file_stats()?;
    let times = lib.file_mtimes_ns()?;
    if !known.values().any(|(_, _, c)| *c == Collection::Library) {
        lib.set_partly_indexed(true)?;
    }
    let on_disk: HashSet<&Path> = walked.files.iter().map(|f| f.path.as_path()).collect();
    let (unseen, removed): (Vec<PathBuf>, Vec<PathBuf>) = known
        .keys()
        .filter(|p| !on_disk.contains(p.as_path()))
        .cloned()
        .partition(|p| walked.may_hold(p));
    let files = walked.files;
    let total = files.len() as u64;
    // Files the tag reader now reads differently (since each collection's
    // index was filled, or when configured custom tags changed) are read again,
    // once, keeping their audio digests: the files themselves haven't changed.
    let custom_sig = custom_tag_signature(&lib.library_setup()?.rules.custom_tags);
    let readers = [
        (
            Collection::Inbox,
            lib.tag_reader(Collection::Inbox)?,
            lib.custom_tag_reader(Collection::Inbox)?,
        ),
        (
            Collection::Library,
            lib.tag_reader(Collection::Library)?,
            lib.custom_tag_reader(Collection::Library)?,
        ),
    ];
    let needs_reread = |c: Collection| {
        readers
            .iter()
            .find(|(x, _, _)| *x == c)
            .is_some_and(|(_, r, cs)| *r < crate::tags::READER || *cs != custom_sig)
    };
    let digests = if needs_reread(Collection::Library) {
        lib.library_hashes()?
    } else {
        HashMap::new()
    };
    let mut reread = Vec::new();
    let changed: Vec<FileStat> = files
        .into_iter()
        .filter_map(|mut f| {
            let unchanged = known.get(&f.path) == Some(&(f.mtime, f.size, f.collection))
                && times.get(&f.path) == Some(&f.mtime_ns);
            if !unchanged {
                return Some(f);
            }
            if needs_reread(f.collection) {
                // Kept by path in the Library folder.
                let rel = f.path.strip_prefix(&f.root).unwrap_or(&f.path);
                f.hash = digests.get(rel).cloned();
                reread.push(f);
            }
            None
        })
        .collect();
    tracing::info!(
        total,
        changed = changed.len() + reread.len(),
        for_reader = reread.len(),
        removed = removed.len(),
        unseen = unseen.len(),
        "scan"
    );
    update(progress, |p| {
        p.files_seen = total;
        p.files_read = total - changed.len() as u64 - reread.len() as u64;
        p.phase = "reading".into();
    });
    index_files(lib, changed, progress)?;
    // A collection's marker moves on once every file read again for it
    // was read (an unreadable one is tried again next time, as is one in a
    // folder that couldn't be read; a new file that can't be read is tried
    // again anyway, and doesn't hold it back), and after rows of files gone
    // are removed (one coming back unchanged would otherwise keep its old row).
    let mut done = Vec::new();
    for (collection, read_by, custom_read) in readers {
        if read_by >= crate::tags::READER && custom_read == custom_sig {
            continue;
        }
        let errors = progress.read().map_or(0, |p| p.errors);
        let (again, rest): (Vec<FileStat>, Vec<FileStat>) =
            reread.into_iter().partition(|f| f.collection == collection);
        reread = rest;
        index_files(lib, again, progress)?;
        let read_all = progress.read().map_or(0, |p| p.errors) == errors;
        if read_all && !unseen.iter().any(|p| known[p].2 == collection) {
            done.push(collection);
        }
    }
    lib.remove_paths(&removed)?;
    for collection in done {
        lib.set_tag_reader(collection, crate::tags::READER)?;
        lib.set_custom_tag_reader(collection, &custom_sig)?;
    }
    update(progress, |p| p.phase = "covers".into());
    look_at_covers(lib, covers, lib.cover_jobs(Some(&walked.images))?, progress)?;
    if lib.partly_indexed()? {
        let mut library = roots.iter().filter(|(_, c)| *c == Collection::Library);
        let unread = library.any(|(root, _)| walked.unreadable.iter().any(|p| p.starts_with(root)));
        if unread {
            tracing::warn!(
                "part of the Library can't be read: devices keep every file until it can"
            );
        }
        lib.set_partly_indexed(unread)?;
    }
    let albums = lib
        .albums(
            Collection::Inbox,
            &[],
            &[],
            &crate::split::Splitter::default(),
            &[],
            None,
        )?
        .len() as u64;
    update(progress, |p| {
        p.running = false;
        p.phase = "idle".into();
        p.albums = albums;
        p.finished_at = Some(now());
    });
    Ok(())
}

/// Look at the covers of the albums whose tracks changed.
#[cfg(feature = "server")]
pub fn refresh_covers(lib: &Library, covers: &CoverCache, progress: &Progress) -> Result<()> {
    look_at_covers(lib, covers, lib.cover_jobs(None)?, progress)
}

#[cfg(feature = "server")]
fn look_at_covers(
    lib: &Library,
    covers: &CoverCache,
    jobs: Vec<crate::db::CoverJob>,
    progress: &Progress,
) -> Result<()> {
    let total = jobs.len() as u64;
    update(progress, |p| {
        p.covers_total = total;
        p.covers_done = 0;
    });
    // Decoding large covers is memory-hungry; use fewer threads than the
    // tag reader so peak memory stays modest on big libraries.
    let threads = std::thread::available_parallelism().map_or(4, |n| (n.get() / 2).clamp(2, 8));
    let pool = rayon::ThreadPoolBuilder::new().num_threads(threads).build();
    let run = || {
        jobs.par_iter().for_each(|job| {
            // An album whose files can't be looked at just now keeps the cover
            // it has, and stays due for another look.
            if job.first_track.metadata().is_ok() {
                let cover = covers.analyze(job);
                if let Err(e) = lib.set_cover(&job.album_id, cover.as_ref(), &job.signature) {
                    tracing::warn!(album = job.album_id, "cover: {e}");
                }
            }
            update(progress, |p| p.covers_done += 1);
        });
    };
    match pool {
        Ok(pool) => pool.install(run),
        Err(_) => run(),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disc_folders_group_under_album() {
        assert_eq!(disc_folder_number("diſc 1"), None);
        assert_eq!(disc_folder_number("disK_2"), Some(2));
        assert_eq!(
            album_dir(Path::new("/m/A/Album/CD1/01.flac")),
            Path::new("/m/A/Album")
        );
        assert_eq!(
            album_dir(Path::new("/m/A/Album/Disc 2/01.flac")),
            Path::new("/m/A/Album")
        );
        assert_eq!(
            album_dir(Path::new("/m/A/Album/disc_3/01.flac")),
            Path::new("/m/A/Album")
        );
        assert_eq!(
            album_dir(Path::new("/m/A/Discovery/01.flac")),
            Path::new("/m/A/Discovery")
        );
        assert_eq!(
            album_dir(Path::new("/m/A/CDs/01.flac")),
            Path::new("/m/A/CDs")
        );
    }

    #[test]
    fn library_albums_stay_inside_the_library_folder() {
        let root = Path::new("/m/CD1");
        let file = Path::new("/m/CD1/a.flac");
        assert_eq!(album_dir_in(Collection::Library, root, file), root);
        assert_eq!(album_dir_in(Collection::Inbox, root, file), Path::new("/m"));
        let disc = Path::new("/m/CD1/Album/CD2/a.flac");
        assert_eq!(
            album_dir_in(Collection::Library, root, disc),
            Path::new("/m/CD1/Album")
        );
    }

    #[test]
    fn album_ids_are_stable_and_case_insensitive() {
        let d = Path::new("/m/A/Album");
        assert_eq!(album_id(d, Some("Album")), album_id(d, Some("ALBUM")));
        assert_ne!(album_id(d, Some("Album")), album_id(d, Some("Other")));
        assert_eq!(album_id(d, None).len(), 16);
    }
}
