//! Deleting albums, from the Inbox or the Library.
//!
//! An album's tracks go, and with them every folder of the album's that
//! holds nothing else's: no audio file of another album (nor one hidden
//! from the Inbox), and none of coversync's own files. Such a folder goes
//! whole, with its booklet scans, logs and cover files. A folder another
//! album's tracks share keeps everything but this album's tracks.
//!
//! With a trash folder set in Inbox setup, what goes is moved into it, one
//! folder an album (named as the album's folder was), marked as coversync's
//! with a [`MARKER`] file that says when it was deleted. [`empty`] deletes
//! those kept their number of days, and nothing else in the trash folder.
//! Without one, the files are deleted outright.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::{Collection, Error, Library, Result, scan, tags};

/// The file in each of the trash folder's albums that makes it
/// coversync's, saying when it was deleted, and where from.
pub const MARKER: &str = ".coversync-trash";

const DAY: i64 = 24 * 60 * 60;

#[derive(Debug, Serialize, Deserialize)]
struct Marker {
    /// Unix time, in seconds.
    deleted_at: i64,
    /// The album's folder, as it was.
    from: String,
}

/// What deleting an album did.
#[derive(Debug, Clone, Serialize)]
pub struct Deleted {
    pub album_id: String,
    pub collection: Collection,
    /// Its tracks that left their folders.
    pub files: usize,
    /// The folder they went to in the trash folder; None when they were
    /// deleted outright.
    pub trashed: Option<PathBuf>,
}

/// Names that are coversync's own, in any case (see `relocate::own`): a
/// folder holding one isn't the album's alone.
fn own(name: &std::ffi::OsStr) -> bool {
    name.as_encoded_bytes()
        .to_ascii_lowercase()
        .starts_with(b".coversync")
}

/// What deleting an album takes: folders whole, and the tracks left in
/// folders it shares.
#[derive(Debug, Default, PartialEq, Eq)]
struct Plan {
    folders: Vec<PathBuf>,
    files: Vec<PathBuf>,
}

/// Whether `folder` holds only the album's: it's a folder of its own (not
/// a link) under `root`, isn't and doesn't hold any of `keep`, and every
/// audio file in it, at any depth, is one of `tracks`, with nothing of
/// coversync's own beside them. One that can't be read through isn't.
fn only_album(folder: &Path, root: &Path, tracks: &HashSet<&Path>, keep: &[PathBuf]) -> bool {
    if folder == root || !folder.starts_with(root) || keep.iter().any(|k| k.starts_with(folder)) {
        return false;
    }
    if !fs::symlink_metadata(folder).is_ok_and(|m| m.is_dir()) {
        return false;
    }
    for entry in walkdir::WalkDir::new(folder)
        .min_depth(1)
        .follow_links(false)
    {
        let Ok(entry) = entry else {
            return false;
        };
        if own(entry.file_name()) {
            return false;
        }
        if !entry.file_type().is_dir()
            && tags::is_audio(entry.path())
            && !tracks.contains(entry.path())
        {
            return false;
        }
    }
    true
}

/// The folders of `album_dir`'s, under `root`, that go whole with the
/// album's `tracks`: the album's folder itself, if it holds only the
/// album's, or else for each track the highest folder between it and the
/// album's folder that does. Tracks in none of them go on their own.
fn plan(album_dir: &Path, root: &Path, tracks: &[PathBuf], keep: &[PathBuf]) -> Plan {
    let set: HashSet<&Path> = tracks.iter().map(PathBuf::as_path).collect();
    let mut known: HashMap<PathBuf, bool> = HashMap::new();
    let mut whole = |folder: &Path| {
        *known
            .entry(folder.to_path_buf())
            .or_insert_with(|| only_album(folder, root, &set, keep))
    };
    let mut plan = Plan::default();
    for track in tracks {
        // From the album's folder down to the track's own.
        let mut chain: Vec<&Path> = track
            .ancestors()
            .skip(1)
            .take_while(|d| d.starts_with(album_dir))
            .collect();
        chain.reverse();
        match chain.into_iter().find(|d| whole(d)) {
            Some(folder) => {
                if !plan.folders.iter().any(|f| f == folder) {
                    plan.folders.push(folder.to_path_buf());
                }
            }
            None => plan.files.push(track.clone()),
        }
    }
    plan
}

/// Remove a file, link or folder (with all it holds), not following links.
fn remove(path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

/// Copy a file, link or folder (with all it holds) to `to`, which isn't
/// there yet, not following links. Files keep their modification times.
fn copy(from: &Path, to: &Path) -> io::Result<()> {
    let meta = fs::symlink_metadata(from)?;
    let kind = meta.file_type();
    if kind.is_symlink() {
        std::os::unix::fs::symlink(fs::read_link(from)?, to)
    } else if kind.is_dir() {
        fs::create_dir(to)?;
        for entry in fs::read_dir(from)? {
            let entry = entry?;
            copy(&entry.path(), &to.join(entry.file_name()))?;
        }
        Ok(())
    } else if kind.is_file() {
        fs::copy(from, to)?;
        if let Ok(modified) = meta.modified() {
            fs::File::options()
                .write(true)
                .open(to)?
                .set_modified(modified)?;
        }
        Ok(())
    } else {
        Err(io::Error::new(
            ErrorKind::Unsupported,
            format!("{} isn't a file, folder or link", from.display()),
        ))
    }
}

/// Move a file, link or folder to `to`, which isn't there yet: renamed, or
/// copied and then removed when `to` is on another file system. A copy
/// that fails is taken back, and `from` stays as it was.
fn move_to(from: &Path, to: &Path) -> io::Result<()> {
    match fs::rename(from, to) {
        Err(e) if e.kind() == ErrorKind::CrossesDevices => {
            if let Err(e) = copy(from, to) {
                let _ = remove(to);
                return Err(e);
            }
            remove(from)
        }
        r => r,
    }
}

/// Remove `dir` and the folders above it, short of `root` and of any of
/// `keep`, while they're empty.
fn prune(dir: &Path, root: &Path, keep: &[PathBuf]) {
    let mut d = dir;
    while d != root && d.starts_with(root) && !keep.iter().any(|k| k == d) {
        if fs::remove_dir(d).is_err() {
            break;
        }
        let Some(parent) = d.parent() else { break };
        d = parent;
    }
}

/// A name for the trash folder's album from `name` that nothing there has
/// yet: `name`, or `name (2)`, `name (3)`…
fn free_name(trash: &Path, name: &str) -> PathBuf {
    let mut n = 1;
    loop {
        let candidate = match n {
            1 => trash.join(name),
            _ => trash.join(format!("{name} ({n})")),
        };
        if fs::symlink_metadata(&candidate).is_err() {
            return candidate;
        }
        n += 1;
    }
}

/// A folder name for an album: its folder's, or for an album loose in the
/// Inbox or Library folder itself, its title.
fn entry_name(album_dir: &Path, root: &Path, title: &str) -> String {
    let name = match album_dir.file_name() {
        Some(n) if album_dir != root => n.to_string_lossy().into_owned(),
        _ => title.replace(['/', '\0'], "_"),
    };
    // Not hidden from a file manager, nor one of coversync's own names.
    let name = name.trim_start_matches('.').trim();
    match name {
        "" => "Album".to_string(),
        n => n.chars().take(200).collect(),
    }
}

/// An error changing files where the album is.
fn album_error(e: io::Error, dir: &Path) -> Error {
    match e.kind() {
        ErrorKind::ReadOnlyFilesystem | ErrorKind::PermissionDenied => Error::ReadOnly(format!(
            "coversyncd can't change files in {} ({e}).",
            dir.display()
        )),
        _ => e.into(),
    }
}

/// An error putting files in the trash folder.
fn trash_error(e: io::Error, trash: &Path) -> Error {
    match e.kind() {
        ErrorKind::ReadOnlyFilesystem | ErrorKind::PermissionDenied => Error::ReadOnly(format!(
            "coversyncd can't write to the trash folder {} ({e}). Choose a folder it can write to in Inbox setup.",
            trash.display()
        )),
        ErrorKind::StorageFull => Error::NoSpace(format!(
            "The disk holding the trash folder {} is full.",
            trash.display()
        )),
        _ => e.into(),
    }
}

/// The trash folder is made by the first delete, but not the folders above
/// it: a missing folder or an unmounted disk isn't made up.
pub fn check_parent(trash: &Path) -> Result<()> {
    if trash.is_dir() || trash.parent().is_some_and(Path::is_dir) {
        return Ok(());
    }
    Err(Error::Invalid(format!(
        "The folder holding the trash folder {} isn't there. Check the trash folder in Inbox setup.",
        trash.display()
    )))
}

/// The trash folder, made if it's missing but the folder holding it is
/// there (see [`check_parent`]).
fn open_trash(trash: &Path) -> Result<()> {
    if trash.is_dir() {
        return Ok(());
    }
    check_parent(trash)?;
    match fs::create_dir(trash) {
        Err(e) if !(e.kind() == ErrorKind::AlreadyExists && trash.is_dir()) => {
            Err(trash_error(e, trash))
        }
        _ => Ok(()),
    }
}

/// Delete album `album_id`, as the module says: into `trash`, if given,
/// or outright. `keep` are folders never taken with an album, nor left
/// out once empty: the Inbox, uploads, Library and trash folders. The
/// index forgets each track that has left its folder, even when something
/// stops the rest, which are then left where they are, with the error.
pub fn delete_album(
    lib: &Library,
    album_id: &str,
    trash: Option<&Path>,
    keep: &[PathBuf],
    now: i64,
) -> Result<Deleted> {
    let album = lib.album(album_id)?.ok_or(Error::NotFound)?;
    let collection = album.album.collection;
    let mut tracks = Vec::new();
    let mut root = None;
    for t in &album.tracks {
        let (path, r) = lib.track_root(t.id)?.ok_or(Error::NotFound)?;
        root.get_or_insert(r);
        tracks.push(path);
    }
    let (Some(root), Some(first)) = (root, tracks.first()) else {
        return Err(Error::NotFound);
    };
    let album_dir = scan::album_dir_in(collection, &root, first);
    // Never above the folder it was found in (a `CD1` Inbox folder, say).
    let album_dir = if album_dir.starts_with(&root) {
        album_dir
    } else {
        root.clone()
    };
    let plan = plan(&album_dir, &root, &tracks, keep);

    let mut trashed = None;
    let done = (|| -> Result<()> {
        let Some(trash) = trash else {
            for path in plan.folders.iter().chain(&plan.files) {
                remove(path).map_err(|e| album_error(e, &album_dir))?;
            }
            return Ok(());
        };
        open_trash(trash)?;
        let entry = free_name(trash, &entry_name(&album_dir, &root, &album.album.title));
        // A move that fails, fails at one end or the other.
        let moved = |from: &Path, to: &Path| {
            move_to(from, to).map_err(|e| {
                if e.kind() == ErrorKind::StorageFull || !crate::import::writable(trash) {
                    trash_error(e, trash)
                } else {
                    album_error(e, &album_dir)
                }
            })
        };
        if plan.folders == [album_dir.clone()] {
            moved(&album_dir, &entry)?;
        } else {
            fs::create_dir(&entry).map_err(|e| trash_error(e, trash))?;
            for path in plan.folders.iter().chain(&plan.files) {
                let rel = path.strip_prefix(&album_dir).unwrap_or(path);
                let to = entry.join(rel);
                if let Some(parent) = to.parent() {
                    fs::create_dir_all(parent).map_err(|e| trash_error(e, trash))?;
                }
                moved(path, &to)?;
            }
        }
        trashed = Some(entry.clone());
        let marker = Marker {
            deleted_at: now,
            from: album_dir.display().to_string(),
        };
        let json = serde_json::to_vec(&marker).expect("a trash marker serializes");
        if let Err(e) = fs::write(entry.join(MARKER), json) {
            // Kept, but never emptied: better than lost.
            tracing::warn!(entry = %entry.display(), "the trash folder's album wasn't marked, so it won't be emptied: {e}");
        }
        Ok(())
    })();

    for path in plan.folders.iter().chain(&plan.files) {
        if let Some(parent) = path.parent() {
            prune(parent, &root, keep);
        }
    }
    let gone: Vec<PathBuf> = tracks
        .iter()
        .filter(|t| fs::symlink_metadata(t).is_err_and(|e| e.kind() == ErrorKind::NotFound))
        .cloned()
        .collect();
    lib.remove_paths(&gone)?;
    if let Err(e) = done {
        if gone.is_empty() {
            return Err(e);
        }
        return Err(Error::Invalid(format!(
            "Only {} of the {} files of “{}” were deleted: {e}",
            gone.len(),
            tracks.len(),
            album.album.title
        )));
    }
    Ok(Deleted {
        album_id: album_id.to_string(),
        collection,
        files: gone.len(),
        trashed,
    })
}

/// When the trash folder's album `entry` was deleted, if it's one of
/// coversync's: its marker says, or failing that, when the marker was made.
fn deleted_at(entry: &Path) -> Option<i64> {
    let marker = entry.join(MARKER);
    let meta = fs::symlink_metadata(&marker).ok()?;
    if !meta.is_file() {
        return None;
    }
    if let Some(m) = fs::read(&marker)
        .ok()
        .and_then(|b| serde_json::from_slice::<Marker>(&b).ok())
    {
        return Some(m.deleted_at);
    }
    let modified = meta.modified().ok()?;
    let secs = modified
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?
        .as_secs();
    i64::try_from(secs).ok()
}

/// Delete the albums in the trash folder `trash` deleted `days` days or
/// more before `now`, those marked as coversync's (see [`MARKER`]) and
/// nothing else. Returns how many went; one that can't is logged and left
/// for next time.
pub fn empty(trash: &Path, days: u32, now: i64) -> Result<usize> {
    let entries = match fs::read_dir(trash) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(0),
        r => r?,
    };
    let cutoff = now - i64::from(days) * DAY;
    let mut emptied = 0;
    for entry in entries {
        let path = entry?.path();
        if !fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir()) {
            continue;
        }
        match deleted_at(&path) {
            Some(at) if at <= cutoff => match fs::remove_dir_all(&path) {
                Ok(()) => emptied += 1,
                Err(e) => {
                    tracing::warn!(entry = %path.display(), "couldn't empty from the trash folder: {e}")
                }
            },
            _ => {}
        }
    }
    Ok(emptied)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scratch(PathBuf);
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    fn scratch(name: &str) -> Scratch {
        let dir =
            std::env::temp_dir().join(format!("coversync-trash-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }
    fn touch(path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, b"x").unwrap();
    }

    // An album in a folder of its own goes whole, extras and disc folders
    // and all; one sharing its folder takes only its tracks, but a disc
    // folder of its own still goes whole.
    // Bugs caught: 0, False positives: 0
    #[test]
    fn folders_go_whole_only_when_they_hold_nothing_else() {
        let s = scratch("plan");
        let root = s.0.join("Inbox");
        let alone = root.join("Alone");
        let a = [alone.join("CD1/01.flac"), alone.join("CD2/01.flac")];
        touch(&alone.join("scan.jpg"));
        let shared = root.join("Shared");
        let b = [shared.join("01.flac"), shared.join("Disc 2/01.flac")];
        touch(&shared.join("other album.mp3"));
        touch(&shared.join("Disc 2/booklet.pdf"));
        for t in a.iter().chain(&b) {
            touch(t);
        }
        assert_eq!(
            plan(&alone, &root, &a, &[]),
            Plan {
                folders: vec![alone.clone()],
                files: vec![]
            }
        );
        assert_eq!(
            plan(&shared, &root, &b, &[]),
            Plan {
                folders: vec![shared.join("Disc 2")],
                files: vec![b[0].clone()]
            }
        );
    }

    // Loose in the Inbox folder, in a folder holding a kept one (the
    // uploads folder), or beside coversync's own files, an album never
    // takes its folder.
    // Bugs caught: 0, False positives: 0
    #[test]
    fn roots_kept_folders_and_coversyncs_own_are_never_taken() {
        let s = scratch("keep");
        let root = s.0.join("Inbox");
        let loose = [root.join("01.flac")];
        touch(&loose[0]);
        assert_eq!(
            plan(&root, &root, &loose, &[]).folders,
            Vec::<PathBuf>::new()
        );

        let holder = root.join("Stuff");
        let tracks = [holder.join("01.flac")];
        touch(&tracks[0]);
        fs::create_dir_all(holder.join("Uploads")).unwrap();
        let keep = [holder.join("Uploads")];
        assert_eq!(plan(&holder, &root, &tracks, &keep).files, tracks.to_vec());
        assert!(plan(&holder, &root, &tracks, &[]).files.is_empty());

        touch(&holder.join(".coversync-tmp-01.flac"));
        assert_eq!(plan(&holder, &root, &tracks, &[]).files, tracks.to_vec());
    }

    // Moved to another file system, a folder arrives whole, links as
    // links and files with their dates, and leaves.
    // Bugs caught: 0, False positives: 0
    #[test]
    fn a_copied_move_keeps_links_and_dates() {
        let s = scratch("copy");
        let from = s.0.join("from");
        touch(&from.join("sub/01.flac"));
        std::os::unix::fs::symlink("sub/01.flac", from.join("link")).unwrap();
        let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
        fs::File::options()
            .write(true)
            .open(from.join("sub/01.flac"))
            .unwrap()
            .set_modified(old)
            .unwrap();
        let to = s.0.join("to");
        copy(&from, &to).unwrap();
        remove(&from).unwrap();
        assert!(!from.exists());
        assert_eq!(
            fs::read_link(to.join("link")).unwrap(),
            Path::new("sub/01.flac")
        );
        assert_eq!(
            fs::metadata(to.join("sub/01.flac"))
                .unwrap()
                .modified()
                .unwrap(),
            old
        );
    }

    // Emptying takes coversync's albums kept their days, and leaves newer
    // ones and anything else in the folder, however old.
    // Bugs caught: 0, False positives: 0
    #[test]
    fn emptying_takes_only_coversyncs_albums_past_their_days() {
        let s = scratch("empty");
        let trash = s.0.join("Trash");
        let now = 100 * DAY;
        let mark = |name: &str, at: i64| {
            let dir = trash.join(name);
            touch(&dir.join("01.flac"));
            let m = Marker {
                deleted_at: at,
                from: "/x".into(),
            };
            fs::write(dir.join(MARKER), serde_json::to_vec(&m).unwrap()).unwrap();
        };
        mark("Old", now - 30 * DAY);
        mark("New", now - 29 * DAY);
        touch(&trash.join("Mine/01.flac"));
        touch(&trash.join("note.txt"));
        assert_eq!(empty(&trash, 30, now).unwrap(), 1);
        assert!(!trash.join("Old").exists());
        assert!(trash.join("New/01.flac").exists());
        assert!(trash.join("Mine/01.flac").exists());
        assert!(trash.join("note.txt").exists());
        assert_eq!(empty(&s.0.join("Missing"), 30, now).unwrap(), 0);
    }

    // A taken name gets a number; an album loose in the root is named
    // by its title, never as a hidden or coversync name.
    // Bugs caught: 0, False positives: 0
    #[test]
    fn trash_names_are_free_and_visible() {
        let s = scratch("names");
        let root = Path::new("/m/Inbox");
        assert_eq!(entry_name(&root.join("A"), root, "T"), "A");
        assert_eq!(entry_name(root, root, "AC/DC"), "AC_DC");
        assert_eq!(entry_name(&root.join(".coversync"), root, "T"), "coversync");
        assert_eq!(entry_name(root, root, "..."), "Album");
        fs::create_dir(s.0.join("A")).unwrap();
        fs::create_dir(s.0.join("A (2)")).unwrap();
        assert_eq!(free_name(&s.0, "A"), s.0.join("A (3)"));
        assert_eq!(free_name(&s.0, "B"), s.0.join("B"));
    }
}
