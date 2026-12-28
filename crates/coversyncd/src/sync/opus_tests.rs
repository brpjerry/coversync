//! Devices that take Opus, with the sync engine against the whole app, over
//! a scratch Library of real FLACs.

use std::collections::BTreeMap;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use coversync_core::sync::{AudioFormat, DeviceSettings};
use coversync_replica::{CancellationToken, Outcome, Reason};

use super::engine_tests::{engine, folder, options, serve, sync};
use super::tests::{Daemon, tree};
use super::{NoTarget, Seen, look, opus, target, tidy_covers};
use crate::auth::store::Scope;

/// A FLAC of a tone this high, with these tags.
fn tone(path: &Path, hz: u32, tags: &[&str]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut ffmpeg = Command::new("ffmpeg");
    ffmpeg.args(["-v", "error", "-y", "-f", "lavfi", "-i"]);
    ffmpeg.arg(format!("sine=d=2:f={hz}"));
    for tag in tags {
        ffmpeg.args(["-metadata", tag]);
    }
    assert!(ffmpeg.arg(path).status().unwrap().success());
}

fn takes_opus(bitrate: u32) -> DeviceSettings {
    let mut settings = DeviceSettings::default();
    settings.audio.format = AudioFormat::Opus;
    settings.audio.bitrate = bitrate;
    settings
}

/// Wait until everything the device takes is made and tidied, as the watcher
/// has it done; gives how many files were encoded for it.
async fn made(d: &Daemon, device: i64) -> u64 {
    for _ in 0..400 {
        d.state.sync.take_made(device);
        let state = d.state.clone();
        let preparing = tokio::task::spawn_blocking(move || {
            let target = target(&state, device)?;
            if target.preparing == 0 {
                opus::keep_devices(&state, [device].into());
            }
            Ok::<_, NoTarget>(target.preparing)
        });
        let preparing = preparing.await.unwrap().unwrap();
        while preparing == 0 && d.state.sync.opus.running() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        if preparing == 0 {
            return d.state.sync.opus.encoded();
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("the Opus files weren't made");
}

/// The titles of a tree's Opus files, by path.
fn titles(tree: &BTreeMap<String, Vec<u8>>) -> Vec<(&str, String)> {
    let opus = tree.iter().filter(|(path, _)| path.ends_with(".opus"));
    opus.map(|(path, bytes)| {
        assert!(bytes.starts_with(b"OggS"));
        let text = String::from_utf8_lossy(bytes);
        let at = text.find("TITLE=").unwrap() + 6;
        (path.as_str(), text[at..at + 3].to_string())
    })
    .collect()
}

// Opus files reach a device that waits for them at the watcher's next look.
// Bugs caught: 0, False positives: 0
#[tokio::test(flavor = "multi_thread")]
async fn the_watcher_sees_opus_files_made() {
    if coversync_core::opus::unavailable().is_some() {
        eprintln!("ffmpeg can't make Opus: skipped");
        return;
    }
    let d = Daemon::new();
    tone(&d.library.join("C/1.flac"), 300, &["TITLE=One"]);
    d.rescan();
    let (id, _) = d.device(Scope::Sync);
    // Covers made meanwhile would count as a change too.
    let mut settings = takes_opus(128);
    settings.art.cover_file = false;
    d.settings(id, settings);
    let mut seen = Seen::default();
    assert!(look(&d.state, &mut seen));
    let made = async {
        loop {
            tokio::time::sleep(Duration::from_millis(25)).await;
            let changed = look(&d.state, &mut seen);
            let target = seen.targets.as_ref().unwrap()[&id].as_ref().unwrap();
            if target.at("C/1.opus").is_some() {
                return changed;
            }
        }
    };
    let made = tokio::time::timeout(Duration::from_secs(20), made).await;
    assert!(made.expect("the Opus file"));
}

// A device that changes to Opus gets every FLAC as Opus, and other files
// as they are; a tag edit reaches it with nothing encoded, unless the file
// made before is damaged; another bitrate replaces the files; and back on
// the originals it has exactly the Library's files, with nothing left in the
// server's cache.
// Bugs caught: 0, False positives: 0
#[tokio::test(flavor = "multi_thread")]
async fn a_device_takes_opus_and_goes_back() {
    if coversync_core::opus::unavailable().is_some() {
        eprintln!("ffmpeg can't make Opus: skipped");
        return;
    }
    // Its FLACs have no audio in them: they can't be Opus.
    let d = Daemon::new();
    let album = d.library.join("Artist C/Album Three");
    let tags = |title: &str| [format!("TITLE={title}"), "MY OWN=x".into()];
    let write = |name: &str, hz: u32, title: &str| {
        tone(
            &album.join(name),
            hz,
            &tags(title).each_ref().map(String::as_str),
        );
    };
    write("1.flac", 300, "One");
    write("2.flac", 400, "Two");
    d.rescan();
    let (id, token) = d.device(Scope::Sync);
    made(&d, id).await;
    let addr = serve(&d).await;
    let (root, storage) = folder(&d, "phone");
    let e = engine(addr, &token, storage, options());
    let r = sync(&e).await;
    assert_eq!(r.outcome, Some(Outcome::Complete));
    assert_eq!(tree(&root), d.files());

    d.settings(id, takes_opus(128));
    assert_eq!(made(&d, id).await, 2);
    let r = sync(&e).await;
    assert_eq!(r.outcome, Some(Outcome::Complete));
    assert_eq!((r.files, r.deleted), (2, 2), "{r:?}");
    let mut expected = d.files();
    let on_device = tree(&root);
    assert_eq!(
        titles(&on_device),
        [
            ("Artist C/Album Three/1.opus", "One".into()),
            ("Artist C/Album Three/2.opus", "Two".into())
        ]
    );
    expected.retain(|path, _| !path.contains("Artist C"));
    let others: BTreeMap<_, _> = on_device
        .into_iter()
        .filter(|(path, _)| !path.contains("Artist C"))
        .collect();
    assert_eq!(others, expected);

    write("2.flac", 400, "New");
    d.rescan();
    assert_eq!(made(&d, id).await, 2, "nothing more was encoded");
    let r = sync(&e).await;
    assert_eq!((r.files, r.deleted), (1, 0), "{r:?}");
    assert_eq!(titles(&tree(&root))[1].1, "New");
    let cache = d.dir.join("cache/sync-opus");
    assert_eq!(std::fs::read_dir(&cache).unwrap().count(), 2);

    // Its audio isn't taken from a file that was damaged since.
    let mut cached = std::fs::read_dir(&cache).unwrap().map(|f| {
        let path = f.unwrap().path();
        let bytes = std::fs::read(&path).unwrap();
        (path, bytes)
    });
    let new = |bytes: &[u8]| bytes.windows(9).any(|w| w == b"TITLE=New");
    let (path, mut bytes) = cached.find(|(_, bytes)| new(bytes)).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    std::fs::write(path, bytes).unwrap();
    write("2.flac", 400, "Red");
    d.rescan();
    assert_eq!(made(&d, id).await, 3, "it was encoded again");

    let before = tree(&root);
    d.settings(id, takes_opus(256));
    assert_eq!(made(&d, id).await, 5);
    let r = sync(&e).await;
    assert_eq!((r.files, r.deleted), (2, 0), "{r:?}");
    let after = tree(&root);
    let song = "Artist C/Album Three/1.opus";
    assert!(after[song].len() > before[song].len());

    d.settings(id, DeviceSettings::default());
    made(&d, id).await;
    let r = sync(&e).await;
    assert_eq!(r.outcome, Some(Outcome::Complete));
    assert_eq!(tree(&root), d.files());
    assert_eq!(std::fs::read_dir(&cache).unwrap().count(), 0);
}

// After a restart only the files that aren't made yet are, and one gone
// from the cache is made again.
// Bugs caught: 0, False positives: 0
#[tokio::test(flavor = "multi_thread")]
async fn a_restart_carries_on() {
    if coversync_core::opus::unavailable().is_some() {
        eprintln!("ffmpeg can't make Opus: skipped");
        return;
    }
    let mut d = Daemon::new();
    for n in 1..5 {
        let path = d.library.join(format!("Artist C/Album Three/{n}.flac"));
        tone(&path, 100 * n, &["TITLE=One"]);
    }
    d.rescan();
    let (id, _) = d.device(Scope::Sync);
    d.settings(id, takes_opus(128));
    assert_eq!(made(&d, id).await, 4);
    let cache = d.dir.join("cache/sync-opus");
    let files = || {
        let mut files: Vec<_> = std::fs::read_dir(&cache)
            .unwrap()
            .map(|f| f.unwrap().path())
            .collect();
        files.sort();
        files
    };
    let all = files();
    std::fs::remove_file(&all[0]).unwrap();
    // A crash left this one behind.
    std::fs::write(cache.join("1-1.tmp"), b"half").unwrap();
    d.state = crate::test_state(&d.dir);
    d.rescan();
    assert_eq!(made(&d, id).await, 1);
    assert_eq!(files(), all);
}

// The Library's disk goes away, with coversyncd running and over a restart: a
// device keeps its files, and the server what it made for it. Once the disk
// is back, nothing is made or sent again.
// Bugs caught: 1, False positives: 0
#[tokio::test(flavor = "multi_thread")]
async fn a_library_whose_disk_is_away_costs_a_device_nothing() {
    if coversync_core::opus::unavailable().is_some() {
        eprintln!("ffmpeg can't make Opus: skipped");
        return;
    }
    let mut d = Daemon::new();
    tone(&d.library.join("Artist C/1.flac"), 300, &["TITLE=One"]);
    d.rescan();
    let (id, token) = d.device(Scope::Sync);
    d.settings(id, takes_opus(128));
    assert_eq!(made(&d, id).await, 1);
    let (root, storage) = folder(&d, "phone");
    let e = engine(serve(&d).await, &token, storage.clone(), options());
    assert_eq!(sync(&e).await.files, 5);
    let on_device = tree(&root);
    let stored = |d: &Daemon| {
        let files = d.state.sync.store.files(id).unwrap().inventory;
        let mut held: Vec<_> = files.into_iter().map(|(path, f)| (path, f.hash)).collect();
        held.sort();
        let made = |dir| tree(&d.dir.join("cache").join(dir));
        (held, made("sync-opus"), made("sync-covers"))
    };
    let on_server = stored(&d);
    assert_eq!((on_server.1.len(), on_server.2.len()), (1, 1));

    let elsewhere = d.dir.join("elsewhere");
    std::fs::rename(&d.library, &elsewhere).unwrap();
    std::fs::create_dir(&d.library).unwrap();
    for restarted in [false, true] {
        if restarted {
            d.state = crate::test_state(&d.dir);
            d.router = crate::app(d.state.clone());
        }
        // Before the scan that finds it away, and after.
        for scanned in [false, true] {
            if scanned {
                d.rescan();
            }
            let e = engine(serve(&d).await, &token, storage.clone(), options());
            let sync = e.sync(Reason::User, Arc::new(()), CancellationToken::new());
            if let Err(e) = sync.await {
                assert_eq!(e.code(), Some("no_library"));
            }
            let state = d.state.clone();
            let tidied = tokio::task::spawn_blocking(move || {
                look(&state, &mut Seen::default());
                opus::keep_devices(&state, [id].into());
                tidy_covers(&state)
            });
            tidied.await.unwrap().unwrap();
            while d.state.sync.opus.running() {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
            assert_eq!(tree(&root), on_device);
            assert_eq!(stored(&d), on_server);
        }
    }

    std::fs::remove_dir(&d.library).unwrap();
    std::fs::rename(&elsewhere, &d.library).unwrap();
    // As the scan that finds it back begins, and after.
    d.state.lib.refresh_library().unwrap();
    for scanned in [false, true] {
        if scanned {
            d.rescan();
        }
        assert_eq!(made(&d, id).await, 0);
        let e = engine(serve(&d).await, &token, storage.clone(), options());
        let r = sync(&e).await;
        assert_eq!(r.outcome, Some(Outcome::Complete));
        assert_eq!((r.files, r.moved, r.deleted), (0, 0, 0), "{r:?}");
        assert_eq!(tree(&root), on_device);
        assert_eq!(stored(&d), on_server);
    }
}

// A sync killed while it changes a device to Opus has the next one check
// the folder. The FLACs it hadn't replaced are still the server's to remove
// then, and a file of the user's own stays.
// Bugs caught: 0, False positives: 0
#[tokio::test(flavor = "multi_thread")]
async fn a_check_amid_a_change_to_opus_leaves_no_flacs() {
    if coversync_core::opus::unavailable().is_some() {
        eprintln!("ffmpeg can't make Opus: skipped");
        return;
    }
    let d = Daemon::new();
    let album = d.library.join("Artist C/Album Three");
    tone(&album.join("1.flac"), 300, &["TITLE=One"]);
    tone(&album.join("2.flac"), 400, &["TITLE=Two"]);
    d.rescan();
    let (id, token) = d.device(Scope::Sync);
    made(&d, id).await;
    let addr = serve(&d).await;
    let (root, storage) = folder(&d, "phone");
    let e = engine(addr, &token, storage, options());
    sync(&e).await;
    std::fs::write(root.join("Artist C/Album Three/mine.flac"), b"mine").unwrap();

    d.settings(id, takes_opus(128));
    made(&d, id).await;
    // What a sync leaves that never got to its end.
    std::fs::write(root.join(".coversync-replica/dirty"), b"").unwrap();
    let r = sync(&e).await;
    let done = r.reconciled.clone().unwrap();
    assert_eq!((r.files, r.deleted, done.other.files), (2, 2, 1), "{r:?}");
    let on_device = tree(&root);
    let names = on_device.keys().filter(|path| path.contains("Artist C"));
    assert_eq!(
        names.collect::<Vec<_>>(),
        [
            "Artist C/Album Three/1.opus",
            "Artist C/Album Three/2.opus",
            "Artist C/Album Three/mine.flac"
        ]
    );
}

// A sync killed after the bitrate changed has the next one check the folder.
// In a folder the server knows, that doesn't wait for every Opus file: those
// that are ready arrive, and the old copy of the others stays. A folder it
// doesn't know waits, so nothing in it is downloaded again.
// Bugs caught: 0, False positives: 0
#[tokio::test(flavor = "multi_thread")]
async fn a_check_in_a_known_folder_doesnt_wait_for_opus_files() {
    if coversync_core::opus::unavailable().is_some() {
        eprintln!("ffmpeg can't make Opus: skipped");
        return;
    }
    let d = Daemon::new();
    let album = d.library.join("Artist C/Album Three");
    tone(&album.join("1.flac"), 300, &["TITLE=One"]);
    tone(&album.join("2.flac"), 400, &["TITLE=Two"]);
    d.rescan();
    let (id, token) = d.device(Scope::Sync);
    d.settings(id, takes_opus(128));
    made(&d, id).await;
    let addr = serve(&d).await;
    let (root, storage) = folder(&d, "phone");
    let e = engine(addr, &token, storage, options());
    sync(&e).await;
    let before = tree(&root);

    // Leave the second indexed but unavailable until a rescan.
    d.state.rescan.store(true, Ordering::SeqCst);
    std::fs::remove_file(album.join("2.flac")).unwrap();
    d.settings(id, takes_opus(256));
    tokio::task::block_in_place(|| target(&d.state, id).unwrap());
    while d.state.sync.opus.running() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    d.state.sync.take_made(id);
    let pending = tokio::task::block_in_place(|| target(&d.state, id).unwrap());
    assert_eq!(pending.preparing, 1);
    d.state.hash_pending.store(true, Ordering::SeqCst);
    std::fs::write(root.join(".coversync-replica/dirty"), b"").unwrap();
    let r = sync(&e).await;
    assert_eq!(r.reconciled.as_ref().unwrap().other.files, 0, "{r:?}");
    assert_eq!((r.files, r.deleted, r.preparing), (1, 0, 1), "{r:?}");
    let after = tree(&root);
    let songs = ["Artist C/Album Three/1.opus", "Artist C/Album Three/2.opus"];
    assert!(after[songs[0]].len() > before[songs[0]].len());
    assert_eq!(after[songs[1]], before[songs[1]]);

    std::fs::remove_file(root.join(".coversync-replica/device.json")).unwrap();
    let r = sync(&e).await;
    assert!(r.reconciled.is_none(), "{r:?}");
    assert_eq!(r.outcome, Some(Outcome::Partial), "{r:?}");
    assert!(r.again.is_some(), "{r:?}");
    assert_eq!(tree(&root), after);
}
