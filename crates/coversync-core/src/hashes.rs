//! Whole-file BLAKE3 digests. Reading bytes never holds the database lock.

use std::fs::{File, Metadata};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::UNIX_EPOCH;

use rayon::prelude::*;
use serde::Serialize;

use crate::{Library, Result};

const BUFFER: usize = 1024 * 1024;
const BATCH: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FileHash {
    /// Algorithm is explicit so stored hashes cannot be mistaken for SHA-256.
    pub hash: String,
    pub size: u64,
    pub mtime_ns: i64,
}

#[derive(Debug, Clone)]
pub struct HashJob {
    pub library_id: String,
    pub root: PathBuf,
    pub id: i64,
    pub path: PathBuf,
    pub generation: i64,
    pub size: u64,
    pub mtime_ns: i64,
}

#[derive(Debug, Clone, Default, Serialize)]
pub struct HashProgress {
    pub running: bool,
}

pub type Progress = Arc<RwLock<HashProgress>>;

pub fn mtime_ns(meta: &Metadata) -> io::Result<i64> {
    let time = meta
        .modified()?
        .duration_since(UNIX_EPOCH)
        .map_err(io::Error::other)?;
    i64::try_from(time.as_nanos()).map_err(io::Error::other)
}

/// Hash a file, with its size and time once it's read. A file that changed
/// meanwhile has another time by then than its row in the index.
pub fn file(path: &Path) -> io::Result<FileHash> {
    file_cancellable(path, &AtomicBool::new(false))
}

fn file_cancellable(path: &Path, stopped: &AtomicBool) -> io::Result<FileHash> {
    let hash = stream_cancellable(&mut File::open(path)?, stopped)?;
    let meta = path.metadata()?;
    Ok(FileHash {
        hash,
        size: meta.len(),
        mtime_ns: mtime_ns(&meta)?,
    })
}

fn stream_cancellable(input: &mut impl Read, stopped: &AtomicBool) -> io::Result<String> {
    let mut hasher = blake3::Hasher::new();
    let mut buffer = vec![0; BUFFER];
    loop {
        if stopped.load(Ordering::Relaxed) {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "hashing stopped",
            ));
        }
        let n = match input.read(&mut buffer) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            other => other?,
        };
        if n == 0 {
            break;
        }
        hasher.update(&buffer[..n]);
    }
    Ok(format!("blake3:{}", hasher.finalize().to_hex()))
}

/// Put this thread, and what it starts, behind whoever is waiting for the
/// server. Only for dedicated workers, never the shared Rayon pool's.
pub fn low_priority() {
    #[cfg(target_os = "linux")]
    unsafe {
        // Linux applies these calls to the calling thread (who = 0).
        if libc::setpriority(libc::PRIO_PROCESS, 0, 10) != 0 {
            tracing::warn!("worker priority: {}", io::Error::last_os_error());
        }
        // IOPRIO_CLASS_BE, lowest priority within that class.
        if libc::syscall(libc::SYS_ioprio_set, 1, 0, (2 << 13) | 7) != 0 {
            tracing::warn!("worker I/O priority: {}", io::Error::last_os_error());
        }
    }
}

/// A pass over pending Library files. Commits use row generations and Library
/// identity as a lease, so scans, edits and Library switches can run alongside it.
pub fn run(lib: &Library, progress: &Progress) -> Result<()> {
    run_cancellable(lib, progress, &AtomicBool::new(false))
}

/// Stop between buffer reads during daemon shutdown; already committed batches stay valid.
pub fn run_cancellable(lib: &Library, progress: &Progress, stopped: &AtomicBool) -> Result<()> {
    let jobs = lib.hash_jobs()?;
    run_jobs(lib, progress, stopped, &jobs, |job| {
        file_cancellable(&job.path, stopped)
    })
}

fn run_jobs(
    lib: &Library,
    progress: &Progress,
    stopped: &AtomicBool,
    jobs: &[HashJob],
    hash_file: impl Fn(&HashJob) -> io::Result<FileHash> + Sync,
) -> Result<()> {
    let set_running = |running| {
        progress.write().unwrap_or_else(|e| e.into_inner()).running = running;
    };
    set_running(true);
    let result = (|| {
        if jobs.is_empty() || stopped.load(Ordering::Relaxed) {
            return Ok(());
        }
        let pool = rayon::ThreadPoolBuilder::new()
            .start_handler(|_| low_priority())
            .build()
            .map_err(io::Error::other)?;
        for batch in jobs.chunks(BATCH) {
            let hashes: Vec<_> = pool.install(|| {
                batch
                    .par_iter()
                    .filter_map(|job| {
                        if stopped.load(Ordering::Relaxed) {
                            return None;
                        }
                        match hash_file(job) {
                            Ok(hash) => Some((job, hash)),
                            Err(_) if stopped.load(Ordering::Relaxed) => None,
                            Err(e) => {
                                tracing::warn!(path = %job.path.display(), "hash: {e}");
                                None
                            }
                        }
                    })
                    .collect()
            });
            if !lib.store_hashes(&hashes)? || stopped.load(Ordering::Relaxed) {
                break;
            }
        }
        Ok(())
    })();
    set_running(false);
    result
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use super::*;

    fn scratch(name: &str) -> PathBuf {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let path = std::env::temp_dir().join(format!(
            "coversync-hashes-{name}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&path).unwrap();
        path
    }

    fn pending_files(count: usize) -> (Library, PathBuf) {
        use crate::{Collection, LibrarySetup, db::FileStat, tags::TrackTags};
        let dir = scratch("jobs");
        let root = dir.join("Library");
        std::fs::create_dir_all(&root).unwrap();
        let lib = Library::open_in(&dir.join("state")).unwrap();
        lib.set_library_setup(LibrarySetup {
            folder: Some(root.display().to_string()),
            ..Default::default()
        })
        .unwrap();
        let rows: Vec<_> = (0..count)
            .map(|n| {
                let path = root.join(format!("{n:04}.wav"));
                std::fs::write(&path, b"bytes").unwrap();
                let meta = path.metadata().unwrap();
                (
                    FileStat {
                        path,
                        root: root.clone(),
                        mtime: 0,
                        mtime_ns: mtime_ns(&meta).unwrap(),
                        size: meta.len(),
                        collection: Collection::Library,
                        added: None,
                        hash: None,
                    },
                    "album".into(),
                    root.clone(),
                    TrackTags::default(),
                )
            })
            .collect();
        lib.upsert(&rows).unwrap();
        (lib, root)
    }

    #[test]
    fn switching_libraries_stops_the_old_pass_before_the_next_batch() {
        let (lib, root) = pending_files(BATCH + 1);
        let jobs = lib.hash_jobs().unwrap();
        let progress = Progress::default();
        let read = AtomicUsize::new(0);
        let other = root.with_file_name("Other");
        std::fs::create_dir_all(&other).unwrap();
        run_jobs(&lib, &progress, &AtomicBool::new(false), &jobs, |job| {
            if read.fetch_add(1, Ordering::SeqCst) == 0 {
                let mut setup = lib.library_setup().unwrap();
                setup.folder = Some(other.display().to_string());
                lib.set_library_setup(setup).unwrap();
            }
            file(&job.path)
        })
        .unwrap();
        assert_eq!(read.into_inner(), BATCH);
        assert!(!progress.read().unwrap().running);
        assert!(lib.library_hashes().unwrap().is_empty());
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn files_that_cant_be_read_or_changed_get_no_hash() {
        let (lib, root) = pending_files(3);
        std::fs::remove_file(root.join("0000.wav")).unwrap();
        std::fs::write(root.join("0001.wav"), b"other bytes").unwrap();
        run(&lib, &Progress::default()).unwrap();
        let hashes = lib.library_hashes().unwrap();
        assert_eq!(hashes.len(), 1);
        assert_eq!(
            hashes[Path::new("0002.wav")],
            file(&root.join("0002.wav")).unwrap()
        );
    }

    #[test]
    fn hashing_covers_every_byte_across_buffer_boundaries() {
        let go = AtomicBool::new(false);
        let bytes: Vec<_> = (0..BUFFER * 2 + 17).map(|n| (n % 251) as u8).collect();
        assert_eq!(
            stream_cancellable(&mut bytes.as_slice(), &go).unwrap(),
            format!("blake3:{}", blake3::hash(&bytes).to_hex())
        );
        assert_eq!(
            stream_cancellable(&mut b"abc".as_slice(), &go).unwrap(),
            "blake3:6437b3ac38465133ffb63b75273a8db548c558465d79db03fd359c6cd5bd9d85"
        );
    }

    #[test]
    fn shutdown_interrupts_a_file_between_buffer_reads() {
        struct StopAfterRead<'a>(&'a AtomicBool);
        impl Read for StopAfterRead<'_> {
            fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
                buffer[..32].fill(7);
                self.0.store(true, Ordering::Relaxed);
                Ok(32)
            }
        }
        let stopped = AtomicBool::new(false);
        let result = stream_cancellable(&mut StopAfterRead(&stopped), &stopped);
        assert_eq!(result.unwrap_err().kind(), io::ErrorKind::Interrupted);
    }
}
