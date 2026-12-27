//! [`FsStorage`]: a sync folder on a plain file system (desktops, a mounted
//! card, Android's shared storage).
//!
//! Every path is opened one name at a time from the sync folder, relative to
//! the folder above (`openat`) and never following a link (`O_NOFOLLOW`), for
//! puts, moves, deletes, the marker and partial files alike. A link inside the
//! folder can't send a write anywhere else, even one made while a sync runs.

use std::ffi::CStr;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::Path;
use std::sync::Mutex;

use coversync_protocol::{CLIENT_DIR, Capabilities, Listed, valid_path};
use rustix::fs::{
    AtFlags, Dir, FileType, Mode, OFlags, fstatvfs, mkdirat, openat, renameat, statat, unlinkat,
};
use rustix::io::Errno;

use crate::storage::{Entry, Partial, Source, Storage};

/// The marker's name in the client's folder.
const MARKER: &str = "device.json";
/// The facts journal's.
const JOURNAL: &str = "facts";
/// Partial downloads' folder in the client's folder.
const PARTIAL: &str = "partial";
/// There while a sync changes the folder.
const DIRTY: &str = "dirty";

fn not_a_path(path: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        format!("{path:?} is outside the sync folder"),
    )
}

fn checked(path: &str) -> io::Result<&str> {
    if valid_path(path) {
        Ok(path)
    } else {
        Err(not_a_path(path))
    }
}

/// `path`'s folders and its last name.
fn split(path: &str) -> (Option<&str>, &str) {
    match path.rsplit_once('/') {
        Some((dirs, name)) => (Some(dirs), name),
        None => (None, path),
    }
}

const DIR: OFlags = OFlags::RDONLY
    .union(OFlags::DIRECTORY)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);
const READ: OFlags = OFlags::RDONLY
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);
const WRITE: OFlags = OFlags::WRONLY
    .union(OFlags::CREATE)
    .union(OFlags::NOFOLLOW)
    .union(OFlags::CLOEXEC);

fn file_mode() -> Mode {
    Mode::from_raw_mode(0o666)
}

fn dir_mode() -> Mode {
    Mode::from_raw_mode(0o777)
}

pub struct FsStorage {
    root: OwnedFd,
    /// `<root>/.coversync-replica`
    own: OwnedFd,
    /// `<root>/.coversync-replica/partial`
    partial: OwnedFd,
    capabilities: Capabilities,
    /// The journal, kept open for appending.
    journal: Mutex<Option<File>>,
}

/// The folder `name` in `at`, opened without following a link.
fn open_dir(at: BorrowedFd<'_>, name: &str) -> io::Result<OwnedFd> {
    Ok(openat(at, name, DIR, Mode::empty())?)
}

/// [`open_dir`], with the folder made if it's missing.
fn make_dir(at: BorrowedFd<'_>, name: &str) -> io::Result<OwnedFd> {
    match mkdirat(at, name, dir_mode()) {
        Ok(()) | Err(Errno::EXIST) => {}
        Err(e) => return Err(e.into()),
    }
    open_dir(at, name)
}

fn entry(st: &rustix::fs::Stat) -> Entry {
    match FileType::from_raw_mode(st.st_mode as _) {
        FileType::RegularFile => Entry::File {
            size: st.st_size as u64,
        },
        FileType::Directory => Entry::Dir,
        _ => Entry::Other,
    }
}

impl Partial for File {
    fn sync(&mut self) -> io::Result<()> {
        self.sync_data()
    }
}

impl FsStorage {
    /// The sync folder at `root`, which must exist. The folder itself
    /// may be reached through a link; nothing in it is.
    pub fn open(root: &Path) -> io::Result<Self> {
        let root = rustix::fs::open(
            root,
            OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
            Mode::empty(),
        )?;
        let own = make_dir(root.as_fd(), CLIENT_DIR)?;
        let partial = make_dir(own.as_fd(), PARTIAL)?;
        let case_insensitive = probe_case(own.as_fd())?;
        let max_name_bytes = fstatvfs(&root)
            .ok()
            .and_then(|v| u32::try_from(v.f_namemax).ok())
            .filter(|&n| n > 0);
        Ok(Self {
            capabilities: Capabilities {
                max_name_bytes,
                case_insensitive,
                ..Default::default()
            },
            root,
            own,
            partial,
            journal: Mutex::new(None),
        })
    }

    /// The folder holding `path`'s last name, opened name by name, and
    /// that name. None stands for the sync folder itself.
    fn parent<'p>(&self, path: &'p str) -> io::Result<(Option<OwnedFd>, &'p str)> {
        let (dirs, name) = split(checked(path)?);
        Ok((dirs.map(|d| self.walk(d, open_dir)).transpose()?, name))
    }

    /// The folder `dirs`, each name on the way opened with `open`.
    fn walk(
        &self,
        dirs: &str,
        open: fn(BorrowedFd<'_>, &str) -> io::Result<OwnedFd>,
    ) -> io::Result<OwnedFd> {
        let mut at = None;
        for name in dirs.split('/') {
            at = Some(open(self.fd(&at), name)?);
        }
        Ok(at.expect("a path has a name"))
    }

    fn fd<'a>(&'a self, at: &'a Option<OwnedFd>) -> BorrowedFd<'a> {
        at.as_ref().map_or(self.root.as_fd(), |f| f.as_fd())
    }

    fn with_journal<T>(&self, f: impl FnOnce(&mut File) -> io::Result<T>) -> io::Result<T> {
        let mut journal = self.journal.lock().unwrap_or_else(|e| e.into_inner());
        if journal.is_none() {
            let fd = openat(&self.own, JOURNAL, WRITE | OFlags::APPEND, file_mode())?;
            *journal = Some(File::from(fd));
        }
        f(journal.as_mut().expect("opened above"))
    }

    /// One of the client's own small files, if it's there.
    fn read_own(&self, name: &str) -> io::Result<Option<Vec<u8>>> {
        let mut file = match openat(&self.own, name, READ, Mode::empty()) {
            Ok(fd) => File::from(fd),
            Err(Errno::NOENT) => return Ok(None),
            Err(e) => return Err(e.into()),
        };
        let mut out = Vec::new();
        file.read_to_end(&mut out)?;
        Ok(Some(out))
    }
}

/// Whether names that differ only by case are one file here.
fn probe_case(own: BorrowedFd<'_>) -> io::Result<bool> {
    let lower = "case-probe";
    let upper = "CASE-PROBE";
    drop(openat(own, lower, WRITE, file_mode())?);
    let insensitive = statat(own, upper, AtFlags::SYMLINK_NOFOLLOW).is_ok();
    let _ = unlinkat(own, lower, AtFlags::empty());
    Ok(insensitive)
}

fn not_found(e: &Errno) -> bool {
    *e == Errno::NOENT || *e == Errno::NOTDIR
}

impl Storage for FsStorage {
    fn lock(&self) -> io::Result<Option<Box<dyn Send>>> {
        let fd = openat(&self.own, "lock", WRITE, file_mode())?;
        let file = File::from(fd);
        match rustix::fs::flock(&file, rustix::fs::FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => Ok(Some(Box::new(file))),
            Err(Errno::WOULDBLOCK) => Err(io::Error::new(
                io::ErrorKind::WouldBlock,
                "another sync is running in this folder",
            )),
            // Android's shared storage has no `flock`, and the app that
            // syncs there is one process: the engine's own lock will do.
            Err(Errno::NOSYS) if cfg!(target_os = "android") => Ok(Some(Box::new(file))),
            Err(e) => Err(e.into()),
        }
    }

    fn capabilities(&self) -> Capabilities {
        self.capabilities.clone()
    }

    fn free_bytes(&self) -> io::Result<Option<u64>> {
        let v = fstatvfs(&self.root)?;
        Ok(Some(v.f_bavail.saturating_mul(v.f_frsize)))
    }

    fn list(&self, cancelled: &dyn Fn() -> bool, each: &mut dyn FnMut(Listed)) -> io::Result<()> {
        fn walk(
            dir: OwnedFd,
            prefix: &str,
            cancelled: &dyn Fn() -> bool,
            each: &mut dyn FnMut(Listed),
        ) -> io::Result<()> {
            let mut entries = Dir::read_from(&dir)?;
            while let Some(e) = entries.read() {
                if cancelled() {
                    break;
                }
                let e = e?;
                let raw: &CStr = e.file_name();
                let bytes = raw.to_bytes();
                if bytes == b"." || bytes == b".." {
                    continue;
                }
                // Paths are UTF-8 in the API: a name that isn't can't be
                // the server's, and is left alone.
                let Ok(name) = raw.to_str() else {
                    tracing::debug!(?raw, "skipping a name that isn't UTF-8");
                    continue;
                };
                if prefix.is_empty() && name.eq_ignore_ascii_case(CLIENT_DIR) {
                    continue;
                }
                let path = if prefix.is_empty() {
                    name.to_string()
                } else {
                    format!("{prefix}/{name}")
                };
                let kind = match e.file_type() {
                    FileType::Directory => Entry::Dir,
                    FileType::Unknown | FileType::RegularFile => {
                        match statat(&dir, raw, AtFlags::SYMLINK_NOFOLLOW) {
                            Ok(st) => entry(&st),
                            Err(e) if not_found(&e) => continue,
                            Err(e) => return Err(e.into()),
                        }
                    }
                    _ => Entry::Other,
                };
                match kind {
                    Entry::File { size } => each(Listed { path, size }),
                    Entry::Dir => match openat(&dir, raw, DIR, Mode::empty()) {
                        Ok(sub) => walk(sub, &path, cancelled, each)?,
                        // Gone meanwhile, or swapped for a link.
                        Err(e) if not_found(&e) => {}
                        Err(e) => return Err(e.into()),
                    },
                    Entry::Other => {}
                }
            }
            Ok(())
        }
        let root = openat(&self.root, ".", DIR, Mode::empty())?;
        walk(root, "", cancelled, each)
    }

    fn stat(&self, path: &str) -> io::Result<Option<Entry>> {
        let (at, name) = match self.parent(path) {
            Ok(p) => p,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) if e.raw_os_error() == Some(Errno::NOTDIR.raw_os_error()) => {
                return Ok(None);
            }
            Err(e) => return Err(e),
        };
        match statat(self.fd(&at), name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(st) => Ok(Some(entry(&st))),
            Err(e) if not_found(&e) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    fn remove_file(&self, path: &str) -> io::Result<()> {
        let (at, name) = self.parent(path)?;
        Ok(unlinkat(self.fd(&at), name, AtFlags::empty())?)
    }

    fn create_dirs(&self, path: &str) -> io::Result<()> {
        self.walk(checked(path)?, make_dir).map(drop)
    }

    fn remove_dir(&self, path: &str) -> io::Result<()> {
        let (at, name) = match self.parent(path) {
            Ok(p) => p,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(e),
        };
        match unlinkat(self.fd(&at), name, AtFlags::REMOVEDIR) {
            Ok(()) => Ok(()),
            Err(e) if e == Errno::NOENT || e == Errno::NOTEMPTY || e == Errno::EXIST => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    fn rename(&self, from: &str, to: &str) -> io::Result<()> {
        let (a, a_name) = self.parent(from)?;
        let (b, b_name) = self.parent(to)?;
        Ok(renameat(self.fd(&a), a_name, self.fd(&b), b_name)?)
    }

    fn open(&self, path: &str) -> io::Result<Box<dyn Source>> {
        let (at, name) = self.parent(path)?;
        let fd = openat(self.fd(&at), name, READ, Mode::empty())?;
        Ok(Box::new(File::from(fd)))
    }

    fn partial_len(&self, name: &str) -> io::Result<Option<u64>> {
        match statat(&self.partial, name, AtFlags::SYMLINK_NOFOLLOW) {
            Ok(st) => Ok(match entry(&st) {
                Entry::File { size } => Some(size),
                _ => None,
            }),
            Err(Errno::NOENT) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    fn write_partial(&self, name: &str, resume: bool) -> io::Result<Box<dyn Partial>> {
        let how = if resume {
            WRITE | OFlags::APPEND
        } else {
            WRITE | OFlags::TRUNC
        };
        let fd = openat(&self.partial, name, how, file_mode())?;
        Ok(Box::new(File::from(fd)))
    }

    fn read_partial(&self, name: &str) -> io::Result<Box<dyn Read + Send>> {
        let fd = openat(&self.partial, name, READ, Mode::empty())?;
        Ok(Box::new(File::from(fd)))
    }

    fn remove_partial(&self, name: &str) -> io::Result<()> {
        match unlinkat(&self.partial, name, AtFlags::empty()) {
            Ok(()) | Err(Errno::NOENT) => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    fn publish(&self, name: &str, path: &str) -> io::Result<()> {
        let (at, to) = match self.parent(path) {
            Ok(p) => p,
            // Its folder went (removed by hand mid-sync): made again.
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                let (dirs, _) = split(path);
                if let Some(dirs) = dirs {
                    self.create_dirs(dirs)?;
                }
                self.parent(path)?
            }
            Err(e) => return Err(e),
        };
        Ok(renameat(&self.partial, name, self.fd(&at), to)?)
    }

    fn partials(&self) -> io::Result<Vec<(String, u64)>> {
        let mut out = Vec::new();
        let mut entries = Dir::read_from(&self.partial)?;
        while let Some(e) = entries.read() {
            let e = e?;
            let Ok(name) = e.file_name().to_str() else {
                continue;
            };
            if name == "." || name == ".." {
                continue;
            }
            if let Ok(st) = statat(&self.partial, name, AtFlags::SYMLINK_NOFOLLOW)
                && let Entry::File { size } = entry(&st)
            {
                out.push((name.to_string(), size));
            }
        }
        Ok(out)
    }

    fn begin_changes(&self) -> io::Result<bool> {
        let was = statat(&self.own, DIRTY, AtFlags::SYMLINK_NOFOLLOW).is_ok();
        let f = File::from(openat(&self.own, DIRTY, WRITE, file_mode())?);
        f.sync_all()?;
        rustix::fs::fsync(&self.own)?;
        Ok(was)
    }

    fn end_changes(&self) -> io::Result<()> {
        // One flush of the whole file system, rather than one per
        // rename: everything the sync did is on the disk before the
        // note goes.
        #[cfg(target_os = "linux")]
        rustix::fs::syncfs(&self.root)?;
        // Android's shared storage passes only `fsync` on to the disk.
        // On F2FS the folder's takes every rename and removal before it
        // along. ext4 may leave some of them for later, but the note's
        // own removal then waits behind them: both keep to the order.
        #[cfg(target_os = "android")]
        {
            let journal = self.journal.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(journal) = &*journal {
                journal.sync_data()?;
            }
            rustix::fs::fsync(&self.root)?;
        }
        match unlinkat(&self.own, DIRTY, AtFlags::empty()) {
            Ok(()) | Err(Errno::NOENT) => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    fn read_marker(&self) -> io::Result<Option<Vec<u8>>> {
        self.read_own(MARKER)
    }

    fn write_marker(&self, bytes: &[u8]) -> io::Result<()> {
        let tmp = "device.json.new";
        let mut f = File::from(openat(&self.own, tmp, WRITE | OFlags::TRUNC, file_mode())?);
        f.write_all(bytes)?;
        f.sync_data()?;
        Ok(renameat(&self.own, tmp, &self.own, MARKER)?)
    }

    fn read_journal(&self) -> io::Result<Vec<u8>> {
        Ok(self.read_own(JOURNAL)?.unwrap_or_default())
    }

    fn append_journal(&self, bytes: &[u8]) -> io::Result<()> {
        self.with_journal(|f| f.write_all(bytes))
    }

    fn replace_journal(&self, bytes: &[u8]) -> io::Result<()> {
        self.with_journal(|f| {
            // Appending, so the write lands at the new end: the start.
            f.set_len(0)?;
            f.write_all(bytes)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Bugs caught: 1, False positives: 0
    #[test]
    fn files_go_where_the_plan_says_and_nowhere_else() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        let s = FsStorage::open(dir).unwrap();
        s.create_dirs("A/B").unwrap();
        let mut p = s.write_partial("x", false).unwrap();
        p.write_all(b"hello").unwrap();
        p.sync().unwrap();
        drop(p);
        assert_eq!(s.partial_len("x").unwrap(), Some(5));
        s.publish("x", "A/B/one.flac").unwrap();
        assert_eq!(
            s.stat("A/B/one.flac").unwrap(),
            Some(Entry::File { size: 5 })
        );
        assert_eq!(s.stat("A/B").unwrap(), Some(Entry::Dir));
        assert_eq!(s.stat("A/C/none").unwrap(), None);
        // Its folder gone by hand mid-sync: made again.
        let mut p = s.write_partial("y", false).unwrap();
        p.write_all(b"hi").unwrap();
        drop(p);
        s.publish("y", "New/Album/two.flac").unwrap();
        assert_eq!(
            std::fs::read(dir.join("New/Album/two.flac")).unwrap(),
            b"hi"
        );
        s.rename("A/B/one.flac", "A/one.flac").unwrap();
        let mut text = String::new();
        s.open("A/one.flac")
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        assert_eq!(text, "hello");
        s.remove_dir("A").unwrap(); // not empty: no error, still there
        assert_eq!(s.stat("A").unwrap(), Some(Entry::Dir));
        s.remove_dir("A/B").unwrap();
        assert_eq!(s.stat("A/B").unwrap(), None);

        let mut listed = Vec::new();
        s.list(&|| false, &mut |l| listed.push((l.path, l.size)))
            .unwrap();
        listed.sort();
        assert_eq!(
            listed,
            vec![
                ("A/one.flac".to_string(), 5),
                ("New/Album/two.flac".to_string(), 2)
            ]
        );
        // Nothing leads out of the folder, or into the client's own.
        let outside = tempfile::tempdir().unwrap();
        let outside = outside.path();
        let up = format!("../{}/x", outside.file_name().unwrap().display());
        for bad in [
            up.as_str(),
            "/etc/passwd",
            ".coversync-replica/device.json",
            "a//b",
        ] {
            let invalid = |e: io::Error| e.kind() == io::ErrorKind::InvalidInput;
            assert!(s.stat(bad).is_err_and(invalid), "{bad}");
            assert!(s.open(bad).is_err_and(invalid), "{bad}");
            assert!(s.remove_file(bad).is_err_and(invalid), "{bad}");
            assert!(s.remove_dir(bad).is_err_and(invalid), "{bad}");
            assert!(s.create_dirs(bad).is_err_and(invalid), "{bad}");
            assert!(s.rename("A/one.flac", bad).is_err_and(invalid), "{bad}");
            assert!(s.rename(bad, "A/new.flac").is_err_and(invalid), "{bad}");
            drop(s.write_partial("z", false).unwrap());
            assert!(s.publish("z", bad).is_err_and(invalid), "{bad}");
            assert_eq!(std::fs::read_dir(outside).unwrap().count(), 0, "{bad}");
        }

        s.write_marker(br#"{"device":1,"epoch":"e"}"#).unwrap();
        assert_eq!(
            s.read_marker().unwrap().unwrap(),
            br#"{"device":1,"epoch":"e"}"#
        );
        s.append_journal(b"one\n").unwrap();
        s.append_journal(b"two\n").unwrap();
        assert_eq!(s.read_journal().unwrap(), b"one\ntwo\n");
        s.replace_journal(b"two\n").unwrap();
        s.append_journal(b"three\n").unwrap();
        assert_eq!(s.read_journal().unwrap(), b"two\nthree\n");
        // One program at a time, where the storage has locks.
        let held = s.lock().unwrap();
        assert!(held.is_some());
        let other = FsStorage::open(dir).unwrap();
        #[cfg(not(target_os = "android"))]
        assert!(other.lock().is_err());
        drop(held);
        assert!(other.lock().unwrap().is_some());

        // A sync that never got to its end is told so by the next.
        assert!(!s.begin_changes().unwrap());
        assert!(s.begin_changes().unwrap());
        s.end_changes().unwrap();
        assert!(!s.begin_changes().unwrap());
        s.end_changes().unwrap();
    }

    // Android's shared storage holds no links.
    // Bugs caught: 0, False positives: 1
    #[cfg(not(target_os = "android"))]
    #[test]
    fn links_in_the_folder_are_never_followed() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        let outside = tempfile::tempdir().unwrap();
        let outside = outside.path();
        std::fs::write(outside.join("victim"), b"keep me").unwrap();
        let s = FsStorage::open(dir).unwrap();
        std::os::unix::fs::symlink(outside, dir.join("Linked")).unwrap();
        std::os::unix::fs::symlink(outside.join("victim"), dir.join("file-link")).unwrap();

        // Through a linked folder: refused, whatever the operation.
        assert!(s.remove_file("Linked/victim").is_err());
        // Seen through a link, nothing is there to act on.
        assert!(!matches!(s.stat("Linked/victim"), Ok(Some(_))));
        assert!(s.create_dirs("Linked/sub").is_err());
        let mut p = s.write_partial("z", false).unwrap();
        p.write_all(b"new").unwrap();
        drop(p);
        assert!(s.publish("z", "Linked/victim").is_err());
        assert!(s.open("file-link").is_err());
        // A link itself is something else, not a file.
        assert_eq!(s.stat("file-link").unwrap(), Some(Entry::Other));
        assert_eq!(std::fs::read(outside.join("victim")).unwrap(), b"keep me");

        // Not listed either.
        let mut listed = Vec::new();
        s.list(&|| false, &mut |l| listed.push(l.path)).unwrap();
        assert!(listed.is_empty(), "{listed:?}");
    }
}
