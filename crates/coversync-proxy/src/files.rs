//! How the desktop app and the sync agent save their settings.

use std::fs::{self, File};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::process;
use std::sync::atomic::{AtomicU64, Ordering};

/// Puts `bytes` at `file`, whole or not at all, readable only by its owner.
/// They are written to a file beside it and flushed, that is renamed over it,
/// and the folder is flushed too, so a power cut leaves the old contents or
/// the new.
pub fn write_whole(file: &Path, bytes: &[u8]) -> io::Result<()> {
    static SAVES: AtomicU64 = AtomicU64::new(0);
    let dir = file
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(dir)?;
    // Two saves at once, of this file or another, each have a name of their own.
    let n = SAVES.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!(".coversync-{}-{n}.tmp", process::id()));
    // Left by a run that was cut short, when its process number comes up again.
    let _ = fs::remove_file(&tmp);
    let mut options = File::options();
    options.write(true).create_new(true).mode(0o600);
    let written = options.open(&tmp).and_then(|mut out| {
        out.write_all(bytes)?;
        out.sync_all()?;
        fs::rename(&tmp, file)
    });
    if written.is_err() {
        let _ = fs::remove_file(&tmp);
        return written;
    }
    // Where the file system allows it.
    if let Ok(folder) = File::open(dir) {
        let _ = folder.sync_all();
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    // Bugs caught: 0, False positives: 0
    #[test]
    fn saves_at_the_same_moment_dont_disturb_each_other() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        std::thread::scope(|scope| {
            for writer in 0..8u8 {
                let file = dir.join(["config.json", "cookies.json"][usize::from(writer % 2)]);
                scope.spawn(move || {
                    for _ in 0..20 {
                        write_whole(&file, &[writer; 50_000]).unwrap();
                    }
                });
            }
        });
        for (file, parity) in [("config.json", 0), ("cookies.json", 1)] {
            let saved = fs::read(dir.join(file)).unwrap();
            assert_eq!(saved.len(), 50_000);
            assert!(saved.iter().all(|&byte| byte == saved[0]));
            assert_eq!(saved[0] % 2, parity);
            let mode = dir.join(file).metadata().unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        assert_eq!(
            fs::read_dir(dir).unwrap().count(),
            2,
            "nothing else is left"
        );
    }

    // Bugs caught: 0, False positives: 0
    #[test]
    fn a_save_that_fails_leaves_nothing_behind() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("folder");
        fs::create_dir(&folder).unwrap();
        assert!(write_whole(&folder, b"x").is_err());
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }
}
