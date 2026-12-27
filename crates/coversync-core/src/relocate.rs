//! Keeping a Library album where the folder structure says: after its tags
//! are saved, each file goes to the path its tags now give, and the album's
//! other files (its cover file, say) follow it out of a folder it leaves.
//!
//! Every path is opened one name at a time from the Library folder, never
//! following a link (`O_NOFOLLOW`), and no move replaces anything
//! (`RENAME_NOREPLACE`): a link in the Library can't send a file outside it,
//! or take one from there. A save records its moves in the Library's
//! database before it makes any, and the index takes the new paths and
//! forgets the record in one transaction (see [`Library::upsert_moving`]);
//! moves left unindexed, by a failure or by coversyncd stopping, are put
//! back by [`recover`].

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ffi::{OsStr, OsString};
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

use rustix::fs::{
    AtFlags, CWD, Dir, FileType, Mode, OFlags, RenameFlags, Stat, mkdirat, openat, renameat_with,
    statat, unlinkat,
};
use rustix::io::Errno;

use crate::db::{Library, MoveRecord};
use crate::inbox::own;
use crate::template::{self, Template};
use crate::{Error, Result, cover, random_id, rules, scan, tags};

/// A file to move, or moved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Move {
    pub from: PathBuf,
    pub to: PathBuf,
}

/// What a save moves (see [`plan`]).
#[derive(Debug, Clone, Default)]
pub struct Plan {
    root: PathBuf,
    /// The album's tracks that move.
    pub tracks: Vec<Move>,
    /// Its covers that follow them.
    pub companions: Vec<Move>,
}

impl Plan {
    pub fn is_empty(&self) -> bool {
        self.tracks.is_empty() && self.companions.is_empty()
    }
}

/// What [`apply`] moved.
#[derive(Debug, Clone, Default)]
pub struct Applied {
    /// The record of these moves, which the index forgets as it takes them
    /// (see [`Library::upsert_moving`]); empty when nothing moved.
    pub batch: String,
    pub tracks: Vec<Move>,
    pub companions: Vec<Move>,
    /// The files moved: tracks and covers.
    pub files: usize,
}

const DIR: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

/// The name a moving track waits under, beside where it was.
fn staged_name(batch: &str, seq: i64) -> String {
    format!(".coversync-move-{batch}-{seq}")
}

fn not_in_library(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        format!("{} isn't a path in the Library folder", path.display()),
    )
}

/// `rel`'s names, refusing anything but plain names (`..`, say).
fn names(rel: &Path) -> io::Result<Vec<&OsStr>> {
    rel.components()
        .map(|c| match c {
            Component::Normal(n) => Ok(n),
            _ => Err(not_in_library(rel)),
        })
        .collect()
}

/// `rel`'s folder and its last name.
fn split(rel: &Path) -> io::Result<(&Path, &OsStr)> {
    let name = rel.file_name().ok_or_else(|| not_in_library(rel))?;
    Ok((rel.parent().unwrap_or(Path::new("")), name))
}

/// The Library folder (which may itself be a link).
fn open_root(root: &Path) -> io::Result<OwnedFd> {
    Ok(openat(
        CWD,
        root,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )?)
}

/// The folder `rel` under the Library folder, opened a name at a time
/// without following a link.
fn open_dir(root: BorrowedFd<'_>, rel: &Path) -> io::Result<OwnedFd> {
    let mut fd = openat(root, ".", DIR, Mode::empty())?;
    for name in names(rel)? {
        fd = openat(&fd, name, DIR, Mode::empty())?;
    }
    Ok(fd)
}

/// [`open_dir`], making the folders missing on the way.
fn make_dirs(root: BorrowedFd<'_>, rel: &Path) -> io::Result<OwnedFd> {
    let mut fd = openat(root, ".", DIR, Mode::empty())?;
    for name in names(rel)? {
        match mkdirat(&fd, name, Mode::from_raw_mode(0o777)) {
            Ok(()) | Err(Errno::EXIST) => {}
            Err(e) => return Err(e.into()),
        }
        fd = openat(&fd, name, DIR, Mode::empty())?;
    }
    Ok(fd)
}

/// Write each of `dirs` (relative to the Library folder) and the folders
/// above it to disk: the names moves gave and took are there, should the
/// power go, before the index says so. A folder gone is left out; one that
/// fails is only logged, as its files are where they should be all the same.
fn sync_dirs(root: BorrowedFd<'_>, dirs: impl IntoIterator<Item = PathBuf>) {
    let mut all: BTreeSet<PathBuf> = BTreeSet::new();
    for dir in dirs {
        all.extend(dir.ancestors().map(Path::to_path_buf));
    }
    for dir in all {
        let Ok(fd) = open_dir(root, &dir) else {
            continue;
        };
        if let Err(e) = rustix::fs::fsync(&fd) {
            tracing::warn!(dir = %dir.display(), "couldn't write the folder to disk: {e}");
        }
    }
}

/// What `name` in `dir` is, not following a link; None when there's nothing.
fn entry(dir: BorrowedFd<'_>, name: &OsStr) -> io::Result<Option<Stat>> {
    match statat(dir, name, AtFlags::SYMLINK_NOFOLLOW) {
        Ok(st) => Ok(Some(st)),
        Err(Errno::NOENT) => Ok(None),
        Err(e) => Err(e.into()),
    }
}

fn io<T>(r: rustix::io::Result<T>) -> io::Result<T> {
    Ok(r?)
}

fn kind(st: &Stat) -> FileType {
    FileType::from_raw_mode(st.st_mode)
}

/// Rename, never replacing anything: `AlreadyExists` when `to` is taken.
/// A file system that can't refuse to replace (a network share) isn't one
/// the Library is supported on.
fn rename_new(
    from_dir: BorrowedFd<'_>,
    from: &OsStr,
    to_dir: BorrowedFd<'_>,
    to: &OsStr,
) -> io::Result<()> {
    match renameat_with(from_dir, from, to_dir, to, RenameFlags::NOREPLACE) {
        Err(Errno::INVAL | Errno::NOSYS | Errno::OPNOTSUPP) => Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "filesystem doesn't support atomic non-overwriting renames (such as a network share), which isn't supported for the Library",
        )),
        r => Ok(r?),
    }
}

/// A folder's entries and what each is, links not followed.
fn list(dir: BorrowedFd<'_>) -> io::Result<Vec<(OsString, FileType)>> {
    let mut out = Vec::new();
    let mut entries = Dir::read_from(dir)?;
    while let Some(e) = entries.read() {
        let e = e?;
        let name = e.file_name().to_bytes();
        if name == b"." || name == b".." {
            continue;
        }
        out.push((OsStr::from_bytes(name).to_owned(), e.file_type()));
    }
    Ok(out)
}

/// Where the folder structure puts each of `files` (all of an album's, under
/// the Library folder `root`, with their tag values as they'll be on disk),
/// and the album's covers that follow them out of a folder they all leave.
/// Refused, with what's wrong, when the structure needs a value a file
/// doesn't have, two files would be one, a file or a link is where a folder
/// has to be, a file that stays has the name already, a file to move is a
/// link, or a folder the album leaves holds more than tracks and covers.
///
/// With `keep_album_together`, a move that would split an album currently in
/// one album directory across several is refused too: it would make separate
/// albums of it and leave its cover art behind. Move all asks for that, as no
/// tags are being edited to split an album.
pub fn plan(
    template: &Template,
    root: &Path,
    files: &[(PathBuf, HashMap<String, String>)],
    custom: &[rules::CustomTag],
    keep_album_together: bool,
) -> Result<Plan> {
    let mut placed: Vec<(PathBuf, PathBuf)> = Vec::new();
    let mut lacking: Vec<String> = Vec::new();
    for (path, values) in files {
        let from = path.strip_prefix(root).map_err(|_| not_in_library(path))?;
        let file = path.file_name().unwrap_or_default().to_string_lossy();
        match template.render(values, template::extension(path)) {
            Ok(to) => placed.push((from.to_path_buf(), to)),
            Err(missing) => {
                let names: Vec<String> = missing
                    .iter()
                    .map(|v| {
                        rules::kind(v)
                            .map(|k| k.label.to_string())
                            .or_else(|| rules::custom_tag(v, custom).map(|c| c.label.clone()))
                            .unwrap_or_else(|| v.clone())
                    })
                    .collect();
                lacking.push(format!("{file} is missing {}", names.join(", ")));
            }
        }
    }
    if !lacking.is_empty() {
        return Err(Error::Invalid(format!(
            "The folder structure requires missing tag values: {}.",
            lacking.join("; ")
        )));
    }
    if keep_album_together {
        let from_dirs: BTreeSet<PathBuf> = placed.iter().map(|(f, _)| scan::album_dir(f)).collect();
        let to_dirs: BTreeSet<PathBuf> = placed.iter().map(|(_, t)| scan::album_dir(t)).collect();
        if from_dirs.len() == 1 && to_dirs.len() > 1 {
            return Err(Error::Invalid(format!(
                "The folder structure would split this album across {} folders (leaving cover art behind). All tracks in an album must share one folder.",
                to_dirs.len()
            )));
        }
    }
    plan_moves(root, placed)
}

/// The moves that take `files` (tracks under the Library folder `root`, each
/// where it is and where it was) back to where they were before a save moved
/// them, and the album's covers with them. Refused as [`plan`]'s are, but
/// for what the folder structure says.
pub fn plan_back(root: &Path, files: &[(PathBuf, PathBuf)]) -> Result<Plan> {
    let rel = |p: &Path| {
        p.strip_prefix(root)
            .map(Path::to_path_buf)
            .map_err(|_| not_in_library(p))
    };
    let placed = files
        .iter()
        .map(|(now, before)| Ok((rel(now)?, rel(before)?)))
        .collect::<io::Result<_>>()?;
    plan_moves(root, placed)
}

/// The moves of `placed`, the paths an album's tracks have and will have
/// under the Library folder `root`, checked against what's there.
fn plan_moves(root: &Path, placed: Vec<(PathBuf, PathBuf)>) -> Result<Plan> {
    let mut plan = Plan {
        root: root.to_path_buf(),
        ..Plan::default()
    };
    let moving: Vec<&(PathBuf, PathBuf)> = placed.iter().filter(|(f, t)| f != t).collect();
    if moving.is_empty() {
        return Ok(plan);
    }
    let root_fd = open_root(root)?;
    let root_fd = root_fd.as_fd();
    let mut finals = HashSet::new();
    if let Some((_, to)) = placed.iter().find(|(_, to)| !finals.insert(to)) {
        return Err(Error::Invalid(format!(
            "Multiple files map to the same path: {}.",
            to.display()
        )));
    }

    let departing: HashSet<&Path> = moving.iter().map(|(f, _)| f.as_path()).collect();
    let blocked =
        |e: &io::Error| matches!(Errno::from_io_error(e), Some(Errno::LOOP | Errno::NOTDIR));
    for (from, to) in &moving {
        let (dir, name) = split(from)?;
        let fd = open_dir(root_fd, dir).map_err(|e| match blocked(&e) {
            true => Error::Invalid(format!(
                "{} is inside a symlinked folder; saving won't move files out of symlinked folders.",
                from.display()
            )),
            false => e.into(),
        })?;
        match entry(fd.as_fd(), name)?.map(|st| kind(&st)) {
            Some(FileType::RegularFile) => {}
            Some(_) => {
                return Err(Error::Invalid(format!(
                    "{} is a symlink, which saving won't move.",
                    from.display()
                )));
            }
            None => {
                return Err(Error::Invalid(format!(
                    "{} is no longer in the Library folder.",
                    from.display()
                )));
            }
        }
        let (dir, name) = split(to)?;
        match open_dir(root_fd, dir) {
            // A file that leaves makes room.
            Ok(fd) if entry(fd.as_fd(), name)?.is_none() || departing.contains(to.as_path()) => {}
            Ok(_) => return Err(Error::Invalid(format!("{} already exists.", to.display()))),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) if blocked(&e) => {
                return Err(Error::Invalid(format!(
                    "{} can't be a folder: a file or a symlink is in the way.",
                    dir.display()
                )));
            }
            Err(e) => return Err(e.into()),
        }
    }

    let absolute = |from: &Path, to: &Path| Move {
        from: root.join(from),
        to: root.join(to),
    };
    for (from, to) in companions(root_fd, &placed, &departing)? {
        plan.companions.push(absolute(&from, &to));
    }
    plan.tracks = moving.iter().map(|(f, t)| absolute(f, t)).collect();
    Ok(plan)
}

/// The album's covers that follow its tracks: the images in a folder the
/// tracks all leave for one other folder (an album folder, above disc
/// folders, goes where the album goes), each to the same name there. One
/// that's taken is found as they move (see [`apply`]). A folder where other
/// audio stays keeps them. Refused when a folder the tracks leave holds
/// anything but audio, images, folders and coversync's own files: an album's
/// folder in the Library holds what its import put there, its tracks and its
/// cover.
fn companions(
    root: BorrowedFd<'_>,
    placed: &[(PathBuf, PathBuf)],
    departing: &HashSet<&Path>,
) -> Result<Vec<(PathBuf, PathBuf)>> {
    let parent = |p: &Path| p.parent().unwrap_or(Path::new("")).to_path_buf();
    let mut by_folder: BTreeMap<PathBuf, BTreeSet<PathBuf>> = BTreeMap::new();
    let mut by_album: BTreeMap<PathBuf, BTreeSet<PathBuf>> = BTreeMap::new();
    for (from, to) in placed {
        by_folder
            .entry(parent(from))
            .or_default()
            .insert(parent(to));
        by_album
            .entry(scan::album_dir(from))
            .or_default()
            .insert(scan::album_dir(to));
    }
    let only = |to: BTreeSet<PathBuf>| {
        let mut to = to.into_iter();
        match (to.next(), to.next()) {
            (Some(to), None) => Some(to),
            _ => None,
        }
    };
    // An album folder goes with its album, whatever its own tracks do (a
    // flat album into disc folders, say).
    let mut goes = by_folder;
    goes.extend(by_album);
    let mut out = Vec::new();
    for (from, to) in goes {
        // Not a folder some of the album stays in, nor the Library folder or
        // coversync's own.
        if to.contains(&from) || from.as_os_str().is_empty() || from.iter().any(own) {
            continue;
        }
        let fd = open_dir(root, &from)?;
        let (mut covers, mut stays) = (Vec::new(), false);
        for (name, kind) in list(fd.as_fd())? {
            let path = from.join(&name);
            match kind {
                _ if own(&name) || departing.contains(path.as_path()) => {}
                // A disc's folder is the album's, too: audio may stay there.
                FileType::Directory
                    if scan::disc_folder_number(&name.to_string_lossy()).is_some() =>
                {
                    let disc = open_dir(root, &path)?;
                    stays |= list(disc.as_fd())?.iter().any(|(name, _)| {
                        let path = path.join(name);
                        !own(name) && !departing.contains(path.as_path()) && tags::is_audio(&path)
                    });
                }
                FileType::Directory => {}
                // Audio that stays (a link to some a scan follows, too).
                _ if tags::is_audio(&path) => stays = true,
                FileType::RegularFile if cover::is_image(&path) => covers.push(name),
                _ => {
                    return Err(Error::Invalid(format!(
                        "{} contains {}, which saving won't move. Library album folders should only contain tracks and cover art.",
                        from.display(),
                        name.to_string_lossy()
                    )));
                }
            }
        }
        let Some(to) = only(to).filter(|to| !stays && !to.as_os_str().is_empty()) else {
            continue;
        };
        out.extend(covers.iter().map(|name| (from.join(name), to.join(name))));
    }
    Ok(out)
}

/// Remove each of `dirs` (relative to the Library folder) and the folders
/// above it, short of the Library folder, while they're empty or gone.
fn prune(root: BorrowedFd<'_>, dirs: &[PathBuf]) {
    for dir in dirs {
        let mut d = dir.as_path();
        while let Ok((parent, name)) = split(d) {
            let removed =
                open_dir(root, parent).and_then(|fd| io(unlinkat(&fd, name, AtFlags::REMOVEDIR)));
            if removed.is_err_and(|e| e.kind() != io::ErrorKind::NotFound) {
                break;
            }
            d = parent;
        }
    }
}

/// Delete `files`, tracks in the Library folder `root` (absolute paths),
/// each reached as moves reach theirs, a name at a time without following
/// a link; one already gone counts as deleted. Then an album folder they
/// leave holding nothing but cover files (`is_cover` says which names are)
/// loses those, and folders left empty go, short of the Library folder.
/// Any other file (a booklet scan, say) keeps its folder. Returns how many
/// of `files`, from the first, were deleted, and why the next one wasn't,
/// if one wasn't: it and those after it are left as they are.
pub fn remove(
    root: &Path,
    files: &[PathBuf],
    is_cover: impl Fn(&str) -> bool,
) -> (usize, Option<Error>) {
    let root_fd = match open_root(root) {
        Ok(fd) => fd,
        Err(e) => return (0, Some(e.into())),
    };
    let root_fd = root_fd.as_fd();
    let delete = |file: &Path| -> Result<PathBuf> {
        let rel = file.strip_prefix(root).map_err(|_| not_in_library(file))?;
        let (dir, name) = split(rel)?;
        let fd = match open_dir(root_fd, dir) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(rel.to_path_buf()),
            fd => fd?,
        };
        match entry(fd.as_fd(), name)? {
            None => {}
            Some(st) if kind(&st) == FileType::RegularFile => {
                io(unlinkat(&fd, name, AtFlags::empty()))?;
            }
            Some(_) => {
                return Err(Error::Invalid(format!(
                    "{} is no longer a regular file.",
                    rel.display()
                )));
            }
        }
        Ok(rel.to_path_buf())
    };
    let mut deleted = Vec::new();
    let mut failed = None;
    for file in files {
        match delete(file) {
            Ok(rel) => deleted.push(rel),
            Err(e) => {
                failed = Some(e);
                break;
            }
        }
    }
    // Each track's folder, and its album's above disc folders, the deepest
    // first: a disc folder gone, the album's may hold only its cover file.
    let mut dirs: Vec<PathBuf> = deleted
        .iter()
        .flat_map(|rel| {
            let dir = rel.parent().unwrap_or(Path::new("")).to_path_buf();
            [dir, scan::album_dir(rel)]
        })
        .filter(|d| !d.as_os_str().is_empty() && !d.iter().any(own))
        .collect();
    dirs.sort();
    dirs.dedup();
    dirs.sort_by_key(|d| std::cmp::Reverse(d.components().count()));
    for dir in &dirs {
        if let Ok(fd) = open_dir(root_fd, dir)
            && let Ok(entries) = list(fd.as_fd())
            && entries.iter().all(|(name, what)| {
                *what == FileType::RegularFile && !own(name) && is_cover(&name.to_string_lossy())
            })
        {
            for (name, _) in &entries {
                let _ = unlinkat(&fd, name.as_os_str(), AtFlags::empty());
            }
        }
        prune(root_fd, std::slice::from_ref(dir));
    }
    (deleted.len(), failed)
}

/// The folders of the records' paths on one `side`.
fn parents(records: &[MoveRecord], side: impl Fn(&MoveRecord) -> &str) -> Vec<PathBuf> {
    records
        .iter()
        .filter_map(|r| Path::new(side(r)).parent().map(Path::to_path_buf))
        .collect()
}

/// One step of a recorded move: aside (a track, beside where it was), or to
/// its place (from aside, or for one of the album's other files, straight).
fn step(
    root: BorrowedFd<'_>,
    r: &MoveRecord,
    aside: bool,
) -> std::result::Result<(), (io::Error, String)> {
    let what = |e: io::Error| (e, format!("{} to {}", r.from, r.to));
    let (dir, name) = split(Path::new(&r.from)).map_err(what)?;
    let fd = open_dir(root, dir).map_err(what)?;
    match (r.staged.as_deref().map(OsStr::new), aside) {
        (Some(staged), true) => rename_new(fd.as_fd(), name, fd.as_fd(), staged),
        (staged, _) => {
            let (to_dir, to_name) = split(Path::new(&r.to)).map_err(what)?;
            let to_fd = make_dirs(root, to_dir).map_err(what)?;
            rename_new(fd.as_fd(), staged.unwrap_or(name), to_fd.as_fd(), to_name)
        }
    }
    .map_err(what)
}

/// Delete the cover `r` was to move if the file at its new place has the
/// same bytes. Gives whether it had.
fn remove_copy(root: BorrowedFd<'_>, r: &MoveRecord) -> io::Result<bool> {
    let open = |path: &str| -> io::Result<(OwnedFd, File)> {
        let (dir, name) = split(Path::new(path))?;
        let dir = open_dir(root, dir)?;
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
        let file = openat(&dir, name, flags, Mode::empty())?;
        Ok((dir, file.into()))
    };
    let ((dir, mut ours), (_, mut there)) = (open(&r.from)?, open(&r.to)?);
    let (mut one, mut other) = (Vec::new(), Vec::new());
    ours.read_to_end(&mut one)?;
    there.read_to_end(&mut other)?;
    if one == other {
        let (_, name) = split(Path::new(&r.from))?;
        io(unlinkat(&dir, name, AtFlags::empty()))?;
    }
    Ok(one == other)
}

/// Make the moves [`plan`] gave, after putting back any left unindexed and
/// recording these (see the module's documentation). Tracks go aside first,
/// under names no file has, so one can take another's place; one that can't
/// reach its own puts them all back. Then the album's other files follow, each
/// on its own: one gone or that can't stays where it was, but for a second copy
/// of a cover (an import puts one in every disc folder), which goes. Folders
/// the album left empty go.
pub fn apply(lib: &Library, plan: &Plan) -> Result<Applied> {
    if plan.is_empty() {
        return Ok(Applied::default());
    }
    // A record left behind can fit the moves made now, which the next scan
    // would then take back.
    if recover(lib)? > 0 {
        return Err(Error::Invalid(
            "files from an earlier move couldn't all be put back (check coversyncd logs)".into(),
        ));
    }
    let root = &plan.root;
    let root_fd = open_root(root)?;
    let root_fd = root_fd.as_fd();
    let batch = random_id()[..16].to_owned();
    let rel = |p: &Path| -> io::Result<PathBuf> {
        p.strip_prefix(root)
            .map(Path::to_path_buf)
            .map_err(|_| not_in_library(p))
    };
    let found = |from: &Path| -> io::Result<Option<Stat>> {
        let (dir, name) = split(from)?;
        entry(open_dir(root_fd, dir)?.as_fd(), name)
    };
    let record = |seq: usize, from: &Path, to: &Path, st: &Stat, staged: bool| MoveRecord {
        seq: seq as i64,
        from: from.to_string_lossy().into_owned(),
        staged: staged.then(|| staged_name(&batch, seq as i64)),
        to: to.to_string_lossy().into_owned(),
        dev: st.st_dev,
        ino: st.st_ino,
    };
    let mut records = Vec::new();
    for m in &plan.tracks {
        let (from, to) = (rel(&m.from)?, rel(&m.to)?);
        let st = found(&from)?.ok_or_else(|| {
            Error::Invalid(format!(
                "{} is no longer in the Library folder.",
                from.display()
            ))
        })?;
        records.push(record(records.len(), &from, &to, &st, true));
    }
    // The album's covers still there (one taken out meanwhile stays out).
    let mut following = Vec::new();
    for m in &plan.companions {
        let (Ok(from), Ok(to)) = (rel(&m.from), rel(&m.to)) else {
            continue;
        };
        let Ok(Some(st)) = found(&from) else { continue };
        records.push(record(records.len(), &from, &to, &st, false));
        following.push(m);
    }
    lib.record_moves(&batch, &records)?;
    let (tracks, companions) = records.split_at(plan.tracks.len());
    let placed = tracks
        .iter()
        .try_for_each(|r| step(root_fd, r, true))
        .and_then(|()| tracks.iter().try_for_each(|r| step(root_fd, r, false)));
    if let Err((e, what)) = placed {
        lib.forget_moves(&batch, &put_back(root_fd, &records))?;
        let why = match e.kind() {
            io::ErrorKind::AlreadyExists => "destination path already exists".to_string(),
            _ => e.to_string(),
        };
        return Err(Error::Invalid(format!("couldn't move {what}: {why}")));
    }
    let mut followed: Vec<Move> = Vec::new();
    let mut files = plan.tracks.len();
    for (r, m) in companions.iter().zip(following) {
        // Only when this save moved the other copy there: one that was there
        // before is another album's, and stays there if the save is undone.
        if followed.iter().any(|other| other.to == m.to) && remove_copy(root_fd, r).unwrap_or(false)
        {
            continue;
        }
        match step(root_fd, r, false) {
            Ok(()) => {
                followed.push(m.clone());
                files += 1;
            }
            Err((e, what)) => tracing::warn!("{what} stays: {e}"),
        }
    }
    prune(root_fd, &parents(&records, |r| &r.from));
    let mut touched = parents(&records, |r| &r.from);
    touched.extend(parents(&records, |r| &r.to));
    sync_dirs(root_fd, touched);
    Ok(Applied {
        batch,
        tracks: plan.tracks.clone(),
        companions: followed,
        files,
    })
}

/// Put back the files of recorded moves, each where it was (so files that
/// traded places trade back), and remove the folders that leaves empty. Gives
/// the moves settled: their files are at neither their new places nor aside.
fn put_back(root: BorrowedFd<'_>, records: &[MoveRecord]) -> Vec<i64> {
    // Whether the file is at `path`, by its inode alone: the disk can have
    // another number after a restart. An error when that can't be told.
    let at = |r: &MoveRecord, path: &Path| -> io::Result<bool> {
        let (dir, name) = split(path)?;
        let fd = match open_dir(root, dir) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
            fd => fd?,
        };
        Ok(entry(fd.as_fd(), name)?.is_some_and(|st| st.st_ino == r.ino))
    };
    let back = |r: &MoveRecord, from: &Path, to: &Path| {
        if !matches!(at(r, from), Ok(true)) {
            return;
        }
        let moved = split(from).and_then(|(from_dir, from_name)| {
            let (to_dir, to_name) = split(to)?;
            let (from_fd, to_fd) = (open_dir(root, from_dir)?, make_dirs(root, to_dir)?);
            rename_new(from_fd.as_fd(), from_name, to_fd.as_fd(), to_name)
        });
        if let Err(e) = moved {
            tracing::error!(from = %from.display(), to = %to.display(), "couldn't restore file: {e}");
        }
    };
    let aside = |r: &MoveRecord| {
        let name = r.staged.as_ref()?;
        Some(Path::new(&r.from).with_file_name(name))
    };
    // From their new places aside (or, for covers, which didn't wait aside,
    // straight back, the last first: it can be where an earlier one was),
    // then from aside back.
    for r in records.iter().rev() {
        let from = aside(r).unwrap_or_else(|| PathBuf::from(&r.from));
        back(r, Path::new(&r.to), &from);
    }
    for r in records {
        if let Some(aside) = aside(r) {
            back(r, &aside, Path::new(&r.from));
        }
    }
    let gone = |r: &MoveRecord, path: &Path| matches!(at(r, path), Ok(false));
    let settled = records
        .iter()
        .filter(|r| gone(r, Path::new(&r.to)) && aside(r).is_none_or(|aside| gone(r, &aside)))
        .map(|r| r.seq)
        .collect();
    let mut touched = parents(records, |r| &r.to);
    prune(root, &touched);
    touched.extend(parents(records, |r| &r.from));
    sync_dirs(root, touched);
    settled
}

/// Put back the files of moves recorded and never indexed (see the module's
/// documentation): a save that failed after moving files, or coversyncd
/// stopping while one did. Gives how many moves are still recorded: their
/// files aren't all back where the index has them, so nothing should forget
/// those tracks yet.
pub fn recover(lib: &Library) -> Result<usize> {
    let batches = lib.recorded_moves()?;
    if batches.is_empty() {
        return Ok(0);
    }
    let root_fd = open_root(&lib.library_folder()?.ok_or(Error::NotFound)?)?;
    let mut all_stuck = 0;
    for (batch, records) in batches {
        let settled = put_back(root_fd.as_fd(), &records);
        lib.forget_moves(&batch, &settled)?;
        let (put_back, stuck) = (settled.len(), records.len() - settled.len());
        tracing::info!(batch, put_back, stuck, "restored unindexed moves");
        all_stuck += stuck;
    }
    Ok(all_stuck)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rules::LibrarySetup;
    use std::fs;

    fn values(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect()
    }

    /// A tag set for `{album_artist}/{album}/{track_number} - {title}`.
    fn track(artist: &str, album: &str, n: &str, title: &str) -> HashMap<String, String> {
        values(&[
            ("album_artist", artist),
            ("album", album),
            ("track_number", n),
            ("title", title),
        ])
    }

    /// Track 1 of disc `n` of an album.
    fn disc(artist: &str, album: &str, n: &str, title: &str) -> HashMap<String, String> {
        let mut tags = track(artist, album, "1", title);
        tags.insert("disc_number".into(), n.into());
        tags
    }

    fn structure() -> Template {
        Template::parse("{album_artist}/{album}/{track_number} - {title}", &[]).unwrap()
    }

    /// A scratch folder holding a state database and a Library folder with
    /// its own database, as an import leaves it; gone when dropped.
    struct Scratch {
        dir: tempfile::TempDir,
        root: PathBuf,
        lib: Library,
    }

    fn scratch() -> Scratch {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("Lib");
        let lib = Library::open(&dir.path().join("state.sqlite3")).unwrap();
        lib.set_library_setup(LibrarySetup {
            folder: Some(root.display().to_string()),
            ..Default::default()
        })
        .unwrap();
        let root = root.canonicalize().unwrap();
        Scratch { dir, root, lib }
    }

    /// [`apply`], and the index taking the moves, which forgets their record.
    fn apply_indexed(lib: &Library, plan: &Plan) -> Applied {
        let done = apply(lib, plan).unwrap();
        let pairs: Vec<_> = done
            .tracks
            .iter()
            .map(|m| (m.from.clone(), m.to.clone()))
            .collect();
        lib.upsert_moving(&[], &pairs, Some(&done.batch)).unwrap();
        done
    }

    fn touch(p: &Path, text: &str) {
        fs::create_dir_all(p.parent().unwrap()).unwrap();
        fs::write(p, text).unwrap();
    }

    fn read(p: &Path) -> String {
        fs::read_to_string(p).unwrap()
    }

    fn refused(
        template: &Template,
        root: &Path,
        files: &[(PathBuf, HashMap<String, String>)],
    ) -> String {
        plan(template, root, files, &[], false)
            .unwrap_err()
            .to_string()
    }

    #[test]
    fn a_new_album_title_moves_its_tracks_and_other_files_trading_places() {
        let s = scratch();
        let old = s.root.join("Artist/Record");
        touch(&old.join("01 - One.flac"), "one");
        touch(&old.join("02 - Two.flac"), "two");
        touch(&old.join("cover.jpg"), "art");
        // Renumbered too: each takes the other's name.
        let files = vec![
            (
                old.join("01 - One.flac"),
                track("Artist", "Record!", "2", "Two"),
            ),
            (
                old.join("02 - Two.flac"),
                track("Artist", "Record!", "1", "One"),
            ),
        ];
        let p = plan(&structure(), &s.root, &files, &[], false).unwrap();
        assert_eq!(p.tracks.len(), 2);
        assert_eq!(p.companions.len(), 1, "{p:?}");
        let done = apply(&s.lib, &p).unwrap();
        let new = s.root.join("Artist/Record!");
        assert_eq!(read(&new.join("02 - Two.flac")), "one");
        assert_eq!(read(&new.join("01 - One.flac")), "two");
        assert_eq!(read(&new.join("cover.jpg")), "art");
        assert!(!old.exists(), "the folder left empty goes");
        assert!(s.root.join("Artist").exists());
        assert_eq!(done.companions.len(), 1);
        assert_eq!(done.files, 3);
        // Recorded until the index takes them.
        assert_eq!(s.lib.recorded_moves().unwrap().len(), 1);
    }

    #[test]
    fn a_title_change_renames_one_file_and_leaves_the_rest() {
        let s = scratch();
        let dir = s.root.join("Artist/Record");
        touch(&dir.join("01 - One.flac"), "one");
        touch(&dir.join("02 - Two.flac"), "two");
        touch(&dir.join("cover.jpg"), "art");
        let files = vec![
            (
                dir.join("01 - One.flac"),
                track("Artist", "Record", "1", "Uno"),
            ),
            (
                dir.join("02 - Two.flac"),
                track("Artist", "Record", "2", "Two"),
            ),
        ];
        let p = plan(&structure(), &s.root, &files, &[], false).unwrap();
        assert_eq!(
            p.tracks,
            [Move {
                from: dir.join("01 - One.flac"),
                to: dir.join("01 - Uno.flac")
            }]
        );
        assert!(p.companions.is_empty());
        apply(&s.lib, &p).unwrap();
        assert_eq!(read(&dir.join("01 - Uno.flac")), "one");
        assert_eq!(read(&dir.join("cover.jpg")), "art");
    }

    #[test]
    fn a_failed_move_puts_every_file_back_and_recovery_undoes_unindexed_ones() {
        let s = scratch();
        let old = s.root.join("A/Old");
        touch(&old.join("01 - One.flac"), "one");
        touch(&old.join("02 - Two.flac"), "two");
        touch(&old.join("cover.jpg"), "art");
        let files = vec![
            (old.join("01 - One.flac"), track("A", "New", "1", "One")),
            (old.join("02 - Two.flac"), track("A", "New", "2", "Two")),
        ];
        let p = plan(&structure(), &s.root, &files, &[], false).unwrap();
        // Taken after planning: the second can't land, so the first comes back.
        let new = s.root.join("A/New");
        touch(&new.join("02 - Two.flac"), "someone else's");
        let err = apply(&s.lib, &p).unwrap_err().to_string();
        assert!(err.contains("destination path already exists"), "{err}");
        assert_eq!(read(&old.join("01 - One.flac")), "one");
        assert_eq!(read(&old.join("02 - Two.flac")), "two");
        assert_eq!(read(&old.join("cover.jpg")), "art");
        assert_eq!(read(&new.join("02 - Two.flac")), "someone else's");
        assert!(!new.join("01 - One.flac").exists());
        assert!(s.lib.recorded_moves().unwrap().is_empty());

        // Moved and never indexed (coversyncd stopped, say): put back, the
        // album's other files too, and the folder made for them goes.
        fs::remove_dir_all(&new).unwrap();
        let p = plan(&structure(), &s.root, &files, &[], false).unwrap();
        apply(&s.lib, &p).unwrap();
        assert!(!old.exists());
        assert_eq!(recover(&s.lib).unwrap(), 0);
        assert_eq!(read(&old.join("01 - One.flac")), "one");
        assert_eq!(read(&old.join("02 - Two.flac")), "two");
        assert_eq!(read(&old.join("cover.jpg")), "art");
        assert!(!new.exists());
        assert!(s.lib.recorded_moves().unwrap().is_empty());
    }

    #[test]
    fn removed_tracks_take_their_albums_cover_and_folders_and_nothing_else() {
        let s = scratch();
        let r = &s.root;
        for f in [
            "A/Rec/Disc 1/1.flac",
            "A/Rec/Disc 2/2.flac",
            "Shared/1.flac",
            "Shared/2.flac",
            "Other/x.flac",
        ] {
            touch(&r.join(f), "audio");
        }
        for f in [
            "A/Rec/cover.jpg",
            "A/Rec/Disc 1/cover.png",
            "Shared/cover.jpg",
            "Booklet/1.flac",
            "Booklet/cover.jpg",
            "Booklet/booklet.png",
        ] {
            touch(&r.join(f), "art");
        }
        let cover = |name: &str| name.starts_with("cover.");
        let files: Vec<PathBuf> = [
            "A/Rec/Disc 1/1.flac",
            "A/Rec/Disc 2/2.flac",
            "Shared/1.flac",
            "Gone/3.flac",
            "Booklet/1.flac",
        ]
        .iter()
        .map(|f| r.join(f))
        .collect();
        let (deleted, failed) = remove(r, &files, cover);
        assert!(failed.is_none(), "{failed:?}");
        // One already gone counts.
        assert_eq!(deleted, 5);
        // The album's folders, their cover files with them, up to the Library folder.
        assert!(!r.join("A").exists());
        // A folder other tracks stay in keeps its cover.
        assert!(!r.join("Shared/1.flac").exists());
        assert!(r.join("Shared/2.flac").exists());
        assert!(r.join("Shared/cover.jpg").exists());
        // As does one with another file: a booklet scan isn't the cover.
        assert!(!r.join("Booklet/1.flac").exists());
        assert!(r.join("Booklet/cover.jpg").exists());
        assert!(r.join("Booklet/booklet.png").exists());

        // A link on the way stops it there, and nothing outside is touched.
        let outside = s.dir.path().join("outside");
        touch(&outside.join("x.flac"), "outside");
        std::os::unix::fs::symlink(&outside, r.join("Linked")).unwrap();
        std::os::unix::fs::symlink(outside.join("x.flac"), r.join("Shared/l.flac")).unwrap();
        for link in ["Linked/x.flac", "Shared/l.flac"] {
            let files = [
                r.join("Other/x.flac"),
                r.join(link),
                r.join("Shared/2.flac"),
            ];
            let (deleted, failed) = remove(r, &files, cover);
            assert!(failed.is_some(), "{link}");
            assert_eq!(deleted, 1, "{link}");
            assert_eq!(read(&outside.join("x.flac")), "outside");
            assert!(
                r.join("Shared/2.flac").exists(),
                "{link}: those after it stay"
            );
        }
        assert!(!r.join("Other").exists());
    }

    #[test]
    fn links_on_the_way_are_refused_and_nothing_outside_is_touched() {
        let s = scratch();
        let outside = s.dir.path().join("outside");
        touch(&outside.join("x.flac"), "outside");
        // A linked album folder, which a scan follows.
        std::os::unix::fs::symlink(&outside, s.root.join("Linked")).unwrap();
        let files = vec![(s.root.join("Linked/x.flac"), track("A", "New", "1", "X"))];
        let err = refused(&structure(), &s.root, &files);
        assert!(err.contains("symlinked folder"), "{err}");
        // A linked destination folder.
        touch(&s.root.join("B/Old/01 - X.flac"), "x");
        fs::create_dir_all(s.root.join("A")).unwrap();
        std::os::unix::fs::symlink(&outside, s.root.join("A/New")).unwrap();
        let files = vec![(
            s.root.join("B/Old/01 - X.flac"),
            track("A", "New", "1", "X"),
        )];
        let err = refused(&structure(), &s.root, &files);
        assert!(err.contains("a file or a symlink is in the way"), "{err}");
        assert_eq!(read(&outside.join("x.flac")), "outside");
        // A link beside the album's files isn't something an import puts there.
        fs::remove_file(s.root.join("A/New")).unwrap();
        touch(&s.root.join("B/Old/cover.jpg"), "art");
        std::os::unix::fs::symlink(&outside, s.root.join("B/Old/Extras")).unwrap();
        let err = refused(&structure(), &s.root, &files);
        assert!(err.contains("contains Extras"), "{err}");
    }

    #[test]
    fn a_folder_the_album_leaves_holds_only_its_tracks_and_covers() {
        let s = scratch();
        let old = s.root.join("A/Old");
        touch(&old.join("01 - X.flac"), "x");
        touch(&old.join("cover.jpg"), "art");
        touch(&old.join("notes.txt"), "a user's");
        let leave = [(old.join("01 - X.flac"), track("A", "New", "1", "X"))];
        let err = refused(&structure(), &s.root, &leave);
        assert!(err.contains("contains notes.txt"), "{err}");
        assert_eq!(read(&old.join("01 - X.flac")), "x");
        // A rename in the folder doesn't leave it, nor a split that keeps a
        // track there.
        let stay = [(old.join("01 - X.flac"), track("A", "Old", "2", "X"))];
        assert_eq!(
            plan(&structure(), &s.root, &stay, &[], false)
                .unwrap()
                .tracks
                .len(),
            1
        );
        touch(&old.join("02 - Y.flac"), "y");
        let split = [
            (old.join("01 - X.flac"), track("A", "New", "1", "X")),
            (old.join("02 - Y.flac"), track("A", "Old", "2", "Y")),
        ];
        let p = plan(&structure(), &s.root, &split, &[], false).unwrap();
        assert_eq!((p.tracks.len(), p.companions.len()), (1, 0));
        fs::remove_file(old.join("02 - Y.flac")).unwrap();
        // A cover taken out after planning stays out; the tracks still go.
        fs::remove_file(old.join("notes.txt")).unwrap();
        let p = plan(&structure(), &s.root, &leave, &[], false).unwrap();
        assert_eq!(p.companions.len(), 1);
        fs::remove_file(old.join("cover.jpg")).unwrap();
        let done = apply(&s.lib, &p).unwrap();
        assert!(done.companions.is_empty());
        assert_eq!(read(&s.root.join("A/New/01 - X.flac")), "x");
    }

    /// A record of `from` (relative) moving to `to`, as the file `from` is.
    fn record_of(
        s: &Scratch,
        seq: i64,
        from: &str,
        staged: Option<String>,
        to: &str,
    ) -> MoveRecord {
        use std::os::unix::fs::MetadataExt;
        let st = fs::symlink_metadata(s.root.join(from)).unwrap();
        MoveRecord {
            seq,
            from: from.into(),
            staged,
            to: to.into(),
            dev: st.dev(),
            ino: st.ino(),
        }
    }

    // Bugs caught: 1, False positives: 0
    #[test]
    fn a_stop_at_any_step_is_put_back() {
        // Two tracks trade places, and a cover takes the one another leaves.
        let moves = [
            ("A/Disc 2/1.flac", "A/Disc 2/2.flac"),
            ("A/Disc 2/2.flac", "A/Disc 2/1.flac"),
            ("A/Disc 2/cover.jpg", "B/Disc 1/cover.jpg"),
            ("A/Disc 3/cover.jpg", "A/Disc 2/cover.jpg"),
        ];
        for steps in 0..=6 {
            let s = scratch();
            for (from, _) in moves {
                touch(&s.root.join(from), from);
            }
            let mut records = Vec::new();
            for (seq, (from, to)) in (0..).zip(moves) {
                let staged = (seq < 2).then(|| staged_name("00000000000000aa", seq));
                let mut r = record_of(&s, seq, from, staged, to);
                // Another number for the disk, as a restart can give it.
                r.dev += 1;
                records.push(r);
            }
            s.lib.record_moves("00000000000000aa", &records).unwrap();
            let root = open_root(&s.root).unwrap();
            let aside = records[..2].iter().map(|r| (r, true));
            for (r, aside) in aside.chain(records.iter().map(|r| (r, false))).take(steps) {
                step(root.as_fd(), r, aside).unwrap();
            }
            assert_eq!(recover(&s.lib).unwrap(), 0, "{steps}");
            for (from, _) in moves {
                assert_eq!(read(&s.root.join(from)), from, "{steps}");
            }
            assert_eq!(fs::read_dir(s.root.join("A/Disc 2")).unwrap().count(), 3);
            assert!(!s.root.join("B").exists(), "{steps}");
            assert!(s.lib.recorded_moves().unwrap().is_empty(), "{steps}");
        }
    }

    #[test]
    fn a_place_that_cant_be_looked_in_keeps_its_record() {
        use std::os::unix::fs::PermissionsExt;
        let s = scratch();
        let locked = s.root.join("A/Locked");
        touch(&locked.join("1.flac"), "x");
        let aside = staged_name("00000000000000ee", 0);
        let r = record_of(&s, 0, "A/Locked/1.flac", Some(aside.clone()), "B/1.flac");
        fs::rename(locked.join("1.flac"), locked.join(aside)).unwrap();
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();
        // Someone who can look in anyway (root) can't test this.
        if fs::read_dir(&locked).is_ok() {
            fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
            return;
        }
        s.lib.record_moves("00000000000000ee", &[r]).unwrap();
        let stuck = recover(&s.lib);
        fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(stuck.unwrap(), 1);
        assert_eq!(s.lib.recorded_moves().unwrap().len(), 1);
        assert_eq!(recover(&s.lib).unwrap(), 0);
        assert_eq!(read(&locked.join("1.flac")), "x");
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn a_failed_move_leaves_no_empty_folders() {
        let s = scratch();
        let (one, two) = (s.root.join("A/Old/1.flac"), s.root.join("A/Old/2.flac"));
        touch(&one, "x");
        touch(&two, "y");
        let files = [
            (one.clone(), track("A", "New", "1", "X")),
            (two, track("B", "Newer", "2", "Y")),
        ];
        let p = plan(&structure(), &s.root, &files, &[], false).unwrap();
        fs::create_dir_all(s.root.join("A/New")).unwrap();
        touch(&s.root.join("B/Newer/02 - Y.flac"), "taken");
        assert!(apply(&s.lib, &p).is_err());
        assert_eq!(read(&one), "x");
        assert!(!s.root.join("A/New").exists());
        assert!(s.root.join("B/Newer").exists());
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn a_plan_writes_nothing() {
        let s = scratch();
        let from = s.root.join("A/Old/01 - X.flac");
        touch(&from, "x");
        let folder = fs::File::open(s.root.join("A/Old")).unwrap();
        let long_ago = std::time::UNIX_EPOCH;
        folder.set_modified(long_ago).unwrap();
        let files = [(from, track("A", "New", "1", "X"))];
        let p = plan(&structure(), &s.root, &files, &[], false).unwrap();
        assert_eq!(p.tracks.len(), 1);
        assert_eq!(folder.metadata().unwrap().modified().unwrap(), long_ago);
        assert!(!s.root.join("A/New").exists());
    }

    #[test]
    fn what_the_structure_cant_place_is_refused() {
        let s = scratch();
        let from = s.root.join("A/Old/01 - X.flac");
        touch(&from, "x");
        let one = |values| [(from.clone(), values)];
        // A value missing.
        let err = refused(
            &structure(),
            &s.root,
            &one(values(&[("album_artist", "A"), ("title", "X")])),
        );
        assert!(err.contains("is missing Album"), "{err}");
        // A file where a folder has to be.
        touch(&s.root.join("A/New"), "a file");
        let err = refused(&structure(), &s.root, &one(track("A", "New", "1", "X")));
        assert!(err.contains("a file or a symlink is in the way"), "{err}");
        // Two files on one path.
        touch(&s.root.join("A/Old/02 - Y.flac"), "y");
        let err = refused(
            &structure(),
            &s.root,
            &[
                (from.clone(), track("A", "Same", "1", "X")),
                (
                    s.root.join("A/Old/02 - Y.flac"),
                    track("A", "Same", "1", "X"),
                ),
            ],
        );
        assert!(err.contains("same path"), "{err}");
        // A file that stays.
        touch(&s.root.join("A/Other/01 - X.flac"), "stays");
        let err = refused(&structure(), &s.root, &one(track("A", "Other", "1", "X")));
        assert!(err.contains("already exists"), "{err}");
        // A track that is a link.
        let link = s.root.join("A/Old/03 - Z.flac");
        std::os::unix::fs::symlink(&from, &link).unwrap();
        let files = [(link, track("A", "Free", "3", "Z"))];
        let err = refused(&structure(), &s.root, &files);
        assert!(err.contains("is a symlink"), "{err}");
        assert_eq!(read(&from), "x");
    }

    // Bugs caught: 0, False positives: 1
    #[test]
    fn covers_go_where_an_album_goes_and_stay_when_it_splits() {
        let s = scratch();
        // Into a folder of its own inside the old one.
        let rec = s.root.join("A/Record");
        touch(&rec.join("01 - X.flac"), "x");
        touch(&rec.join("cover.jpg"), "art");
        let t = Template::parse(
            "{album_artist}/Record/{album}/{track_number} - {title}",
            &[],
        )
        .unwrap();
        let p = plan(
            &t,
            &s.root,
            &[(rec.join("01 - X.flac"), track("A", "Deluxe", "1", "X"))],
            &[],
            false,
        )
        .unwrap();
        apply(&s.lib, &p).unwrap();
        assert_eq!(read(&rec.join("Deluxe/01 - X.flac")), "x");
        assert_eq!(read(&rec.join("Deluxe/cover.jpg")), "art");

        // Split between two albums: the cover belongs to neither.
        let old = s.root.join("B/Old");
        touch(&old.join("01 - X.flac"), "x");
        touch(&old.join("02 - Y.flac"), "y");
        touch(&old.join("cover.jpg"), "art");
        let files = vec![
            (old.join("01 - X.flac"), track("B", "One", "1", "X")),
            (old.join("02 - Y.flac"), track("B", "Two", "2", "Y")),
        ];
        let p = plan(&structure(), &s.root, &files, &[], false).unwrap();
        assert!(p.companions.is_empty(), "{p:?}");

        // Disc folders, each with its own picture, and the album's.
        let old = s.root.join("C/Old");
        touch(&old.join("Disc 1/01 - X.flac"), "x");
        touch(&old.join("Disc 1/disc.jpg"), "d1");
        touch(&old.join("Disc 2/01 - Y.flac"), "y");
        touch(&old.join("cover.jpg"), "art");
        let t = Template::parse(
            "{album_artist}/{album}/Disc {disc_number}/{track_number} - {title}",
            &[],
        )
        .unwrap();
        let files = vec![
            (old.join("Disc 1/01 - X.flac"), disc("C", "New", "1", "X")),
            (old.join("Disc 2/01 - Y.flac"), disc("C", "New", "2", "Y")),
        ];
        let p = plan(&t, &s.root, &files, &[], false).unwrap();
        apply_indexed(&s.lib, &p);
        let new = s.root.join("C/New");
        assert_eq!(read(&new.join("cover.jpg")), "art");
        assert_eq!(read(&new.join("Disc 1/disc.jpg")), "d1");
        assert_eq!(read(&new.join("Disc 2/01 - Y.flac")), "y");
        assert!(!old.exists());

        // Flattened: the disc folders' pictures come up, one per name.
        let flat = Template::parse(
            "{album_artist}/{album}/{disc_number}-{track_number} - {title}",
            &[],
        )
        .unwrap();
        let files = vec![
            (new.join("Disc 1/01 - X.flac"), disc("C", "New", "1", "X")),
            (new.join("Disc 2/01 - Y.flac"), disc("C", "New", "2", "Y")),
        ];
        touch(&new.join("Disc 2/disc.jpg"), "d2");
        let p = plan(&flat, &s.root, &files, &[], false).unwrap();
        apply(&s.lib, &p).unwrap();
        assert_eq!(read(&new.join("cover.jpg")), "art", "the album's own stays");
        assert_eq!(read(&new.join("disc.jpg")), "d1");
        assert_eq!(
            read(&new.join("Disc 2/disc.jpg")),
            "d2",
            "its name was taken"
        );
        assert!(!new.join("Disc 1").exists());

        // Audio that isn't the album's keeps the folder's other files there.
        let old = s.root.join("D/Old");
        touch(&old.join("01 - X.flac"), "x");
        touch(&old.join("stray.mp3"), "not the album's");
        touch(&old.join("cover.jpg"), "art");
        let p = plan(
            &structure(),
            &s.root,
            &[(old.join("01 - X.flac"), track("D", "New", "1", "X"))],
            &[],
            false,
        )
        .unwrap();
        assert!(p.companions.is_empty(), "{p:?}");
    }

    // Bugs caught: 0, False positives: 1
    #[test]
    fn merged_disc_folders_leave_one_copy_of_their_cover() {
        let s = scratch();
        let (old, new) = (s.root.join("A/Old"), s.root.join("A/New"));
        for disc in ["Disc 1", "Disc 2"] {
            touch(&old.join(disc).join("01 - X.flac"), disc);
            touch(&old.join(disc).join("cover.jpg"), "art");
        }
        let flat = "{album_artist}/{album}/{disc_number}-{track_number} - {title}";
        let flat = Template::parse(flat, &[]).unwrap();
        let files = vec![
            (old.join("Disc 1/01 - X.flac"), disc("A", "New", "1", "X")),
            (old.join("Disc 2/01 - X.flac"), disc("A", "New", "2", "X")),
        ];
        let p = plan(&flat, &s.root, &files, &[], true).unwrap();
        apply(&s.lib, &p).unwrap();
        assert_eq!(read(&new.join("cover.jpg")), "art");
        assert!(!old.exists(), "no folder left with only a cover");

        // Never indexed (coversyncd stopped, say): all but the second cover go back.
        assert_eq!(recover(&s.lib).unwrap(), 0);
        for disc in ["Disc 1", "Disc 2"] {
            assert_eq!(read(&old.join(disc).join("01 - X.flac")), disc);
        }
        assert_eq!(read(&old.join("Disc 1/cover.jpg")), "art");

        // Merged again and undone, the tracks are back, too.
        let p = plan(&flat, &s.root, &files, &[], true).unwrap();
        let done = apply_indexed(&s.lib, &p);
        let back: Vec<_> = done
            .tracks
            .iter()
            .map(|m| (m.to.clone(), m.from.clone()))
            .collect();
        apply(&s.lib, &plan_back(&s.root, &back).unwrap()).unwrap();
        for disc in ["Disc 1", "Disc 2"] {
            assert_eq!(read(&old.join(disc).join("01 - X.flac")), disc);
        }
        assert_eq!(read(&old.join("cover.jpg")), "art");
        assert!(!new.exists());
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn an_album_that_joins_another_leaves_its_cover_for_the_undo() {
        let s = scratch();
        let (one, two) = (s.root.join("A/One"), s.root.join("A/Two"));
        touch(&one.join("01 - X.flac"), "x");
        touch(&two.join("02 - Y.flac"), "y");
        touch(&one.join("cover.jpg"), "art");
        touch(&two.join("cover.jpg"), "art");
        let files = [(two.join("02 - Y.flac"), track("A", "One", "2", "Y"))];
        let p = plan(&structure(), &s.root, &files, &[], false).unwrap();
        apply(&s.lib, &p).unwrap();
        assert_eq!(read(&one.join("02 - Y.flac")), "y");
        for album in [one, two] {
            assert_eq!(read(&album.join("cover.jpg")), "art");
        }
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn discs_that_trade_places_keep_their_covers() {
        let s = scratch();
        let album = s.root.join("A/Album");
        for disc in ["Disc 1", "Disc 2"] {
            touch(&album.join(disc).join("01 - X.flac"), disc);
            touch(&album.join(disc).join("cover.jpg"), "art");
        }
        let discs = "{album_artist}/{album}/Disc {disc_number}/{track_number} - {title}";
        let discs = Template::parse(discs, &[]).unwrap();
        let files = vec![
            (
                album.join("Disc 1/01 - X.flac"),
                disc("A", "Album", "2", "X"),
            ),
            (
                album.join("Disc 2/01 - X.flac"),
                disc("A", "Album", "1", "X"),
            ),
        ];
        let p = plan(&discs, &s.root, &files, &[], true).unwrap();
        apply(&s.lib, &p).unwrap();
        assert_eq!(read(&album.join("Disc 1/01 - X.flac")), "Disc 2");
        for disc in ["Disc 1", "Disc 2"] {
            assert_eq!(read(&album.join(disc).join("cover.jpg")), "art");
        }
    }

    #[test]
    fn a_flat_album_into_disc_folders_takes_its_cover() {
        let s = scratch();
        let old = s.root.join("A/Old");
        touch(&old.join("01 - X.flac"), "x");
        touch(&old.join("02 - Y.flac"), "y");
        touch(&old.join("cover.jpg"), "art");
        let t = Template::parse(
            "{album_artist}/{album}/Disc {disc_number}/{track_number} - {title}",
            &[],
        )
        .unwrap();
        let files = vec![
            (old.join("01 - X.flac"), disc("A", "New", "1", "X")),
            (old.join("02 - Y.flac"), disc("A", "New", "2", "Y")),
        ];
        let p = plan(&t, &s.root, &files, &[], true).unwrap();
        let done = apply(&s.lib, &p).unwrap();
        let new = s.root.join("A/New");
        assert_eq!(read(&new.join("cover.jpg")), "art");
        assert_eq!(done.files, 3, "two tracks and the cover");
        assert!(!old.exists());
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn a_disc_taken_back_out_of_an_album_leaves_it_its_cover() {
        let s = scratch();
        for file in ["A/cover.jpg", "A/Disc 1/1.flac", "A/Disc 2/1.flac"] {
            touch(&s.root.join(file), file);
        }
        let back = |discs: &[&str]| {
            let files: Vec<_> = discs
                .iter()
                .map(|disc| {
                    let file = Path::new(disc).join("1.flac");
                    (s.root.join("A").join(&file), s.root.join("B").join(&file))
                })
                .collect();
            plan_back(&s.root, &files).unwrap().companions.len()
        };
        assert_eq!(back(&["Disc 2"]), 0);
        assert_eq!(back(&["Disc 1", "Disc 2"]), 1);
    }

    #[test]
    fn audio_kept_in_coversyncs_own_folder_leaves_its_files_there() {
        let s = scratch();
        let own = s.root.join(".coversync");
        touch(&own.join("01 - X.flac"), "x");
        let p = plan(
            &structure(),
            &s.root,
            &[(own.join("01 - X.flac"), track("A", "New", "1", "X"))],
            &[],
            false,
        )
        .unwrap();
        assert!(p.companions.is_empty(), "{p:?}");
        apply(&s.lib, &p).unwrap();
        assert!(own.join("library.sqlite3").is_file());
    }
}
