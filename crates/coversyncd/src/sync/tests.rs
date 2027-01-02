//! Sync as the server does it: its API, and what a device that syncs gets as
//! the Library, its index or its covers change, over a scratch Library.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use axum::Router;
use axum::body::{Body, BodyDataStream};
use axum::http::{Request, StatusCode, header};
use axum::response::Response;
use coversync_core::LibrarySetup;
use coversync_core::sync::DeviceSettings;
use coversync_protocol::{AutoSync, CLIENT_DIR, ReconcileDone, SessionStart, SessionStarted};
use futures_util::StreamExt;
use tower::ServiceExt;

use super::engine_tests::{engine_in, first_sync, sync, synced};
use super::store::Flag;
use crate::Shared;
use crate::auth::store::Scope;
use crate::samples::{self, PNG};

/// A 20×2 PNG, wider than the narrowest art a device can ask for.
const WIDE_PNG: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 20, 0, 0, 0, 2, 8, 2, 0,
    0, 0, 215, 100, 107, 220, 0, 0, 0, 17, 73, 68, 65, 84, 120, 218, 99, 56, 33, 103, 67, 54, 98,
    160, 68, 51, 0, 227, 0, 45, 81, 82, 80, 144, 96, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
];

pub(super) fn tags(title: &str, artist: &str, album: &str, n: u32) -> Vec<String> {
    vec![
        format!("TITLE={title}"),
        format!("ARTIST={artist}"),
        format!("ALBUMARTIST={artist}"),
        format!("ALBUM={album}"),
        format!("TRACKNUMBER={n}"),
    ]
}

pub(super) fn write_track(path: &Path, tags: &[String], audio: usize) {
    let tags: Vec<&str> = tags.iter().map(String::as_str).collect();
    samples::flac_with(path, &tags, 0, audio);
}

/// Write the Library's tracks, with `more` tags than its paths tell.
pub(super) fn write_tracks(library: &Path, more: &[&str]) {
    for (title, artist, album, n, audio) in [
        ("One", "A", "Album One", 1, 50_000),
        ("Two", "A", "Album One", 2, 60_000),
        ("Three", "B", "Album Two", 1, 70_000),
    ] {
        let mut tags = tags(title, artist, album, n);
        tags.extend(more.iter().map(|tag| tag.to_string()));
        let path = format!("Artist {artist}/{album}/{n:02} - {title}.flac");
        write_track(&library.join(path), &tags, audio);
    }
}

/// Give the Library's track Two another title and genre.
pub(super) fn retag(d: &Daemon, title: &str, genre: &str) {
    let mut tags = tags(title, "A", "Album One", 2);
    tags.push(format!("GENRE={genre}"));
    let path = d.library.join("Artist A/Album One/02 - Two.flac");
    write_track(&path, &tags, 60_000);
}

/// Changes a track in the Library, as an edit or an import does, and has
/// the server notice, as its watcher does within two seconds when it runs
/// (`spawn_watcher`, which these daemons don't start). Each `n` makes
/// another file.
pub(super) fn edit(d: &Daemon, n: u32) {
    retag(d, "Two", &format!("Edit {n}"));
    d.rescan();
    d.state.sync.changed();
}

pub(super) struct Daemon {
    _temp: tempfile::TempDir,
    pub(super) dir: PathBuf,
    pub(super) library: PathBuf,
    pub(super) state: Shared,
    pub(super) router: Router,
}

impl Daemon {
    /// A daemon over a Library of two albums, the first with a cover image.
    pub(super) fn new() -> Daemon {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().to_path_buf();
        let library = dir.join("library");
        write_tracks(&library, &[]);
        std::fs::write(library.join("Artist A/Album One/cover.png"), PNG).unwrap();
        let state = crate::test_state(&dir);
        state
            .lib
            .set_library_setup(LibrarySetup {
                folder: Some(library.display().to_string()),
                ..Default::default()
            })
            .unwrap();
        let d = Daemon {
            _temp: temp,
            router: crate::app(state.clone()),
            dir,
            library,
            state,
        };
        d.rescan();
        d
    }

    /// Start the daemon over, with a new index: the Library's database was
    /// deleted, and the folder chosen again.
    fn restart(&mut self) {
        std::fs::remove_dir_all(self.library.join(".coversync")).unwrap();
        self.state = crate::test_state(&self.dir);
        self.router = crate::app(self.state.clone());
        let lib = &self.state.lib;
        let setup = lib.library_setup().unwrap();
        let cleared = LibrarySetup {
            folder: None,
            ..setup.clone()
        };
        lib.set_library_setup(cleared).unwrap();
        lib.set_library_setup(setup).unwrap();
    }

    /// Index and hash the Library as it is now.
    pub(super) fn rescan(&self) {
        self.scan();
        coversync_core::hashes::run(&self.state.lib, &self.state.hashes).unwrap();
    }

    /// Index the Library as it is now, leaving changed files unhashed.
    pub(super) fn scan(&self) {
        let s = &self.state;
        s.lib.refresh_library().unwrap();
        crate::scan_now(s);
    }

    pub(super) fn device(&self, scope: Scope) -> (i64, String) {
        self.state
            .auth
            .store
            .add_device("Test device", scope, coversync_core::now())
            .unwrap()
    }

    /// Have a device sync by itself a second after the last change, but for
    /// what `change` says.
    pub(super) fn auto_sync(&self, device: i64, change: impl FnOnce(&mut AutoSync)) {
        let mut settings = DeviceSettings::default();
        settings.auto.quiet_seconds = 1;
        change(&mut settings.auto);
        self.settings(device, settings);
    }

    pub(super) fn settings(&self, device: i64, settings: DeviceSettings) {
        self.state
            .auth
            .store
            .set_device_sync(device, &settings.normalize(&[]).unwrap())
            .unwrap();
        self.state.sync.changed();
    }

    /// Sync now, as in Sync setup.
    pub(super) fn sync_now(&self, device: i64) {
        let sync = &self.state.sync;
        sync.store.set_flag(device, Flag::Sync, true).unwrap();
        let _ = sync.requests.send(device);
    }

    /// The Library's files, by path, as a device following its structure
    /// holds them.
    pub(super) fn files(&self) -> BTreeMap<String, Vec<u8>> {
        tree(&self.library)
            .into_iter()
            .filter(|(p, _)| !p.starts_with(".coversync"))
            .collect()
    }

    pub(super) async fn call(
        &self,
        method: &str,
        path: &str,
        token: &str,
        body: Option<Vec<u8>>,
        headers: &[(header::HeaderName, &str)],
    ) -> Response {
        let mut req = Request::builder()
            .method(method)
            .uri(path)
            .header(header::AUTHORIZATION, format!("Bearer {token}"));
        if body.is_some() {
            req = req.header(header::CONTENT_TYPE, "application/json");
        }
        for (name, value) in headers {
            req = req.header(name, *value);
        }
        let req = req
            .body(body.map(Body::from).unwrap_or_else(Body::empty))
            .unwrap();
        self.router.clone().oneshot(req).await.unwrap()
    }
}

async fn bytes(res: Response) -> Vec<u8> {
    axum::body::to_bytes(res.into_body(), usize::MAX)
        .await
        .unwrap()
        .to_vec()
}

pub(super) async fn json<T: serde::de::DeserializeOwned>(res: Response) -> T {
    let status = res.status();
    let body = bytes(res).await;
    assert!(
        status.is_success(),
        "{status}: {}",
        String::from_utf8_lossy(&body)
    );
    serde_json::from_slice(&body).unwrap()
}

/// Every file under `root`, by relative path, but the client's own.
pub(super) fn tree(root: &Path) -> BTreeMap<String, Vec<u8>> {
    fn walk(root: &Path, dir: &Path, out: &mut BTreeMap<String, Vec<u8>>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for e in entries.flatten() {
            let path = e.path();
            let rel = path
                .strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .into_owned();
            if rel == CLIENT_DIR {
                continue;
            }
            if path.is_dir() {
                walk(root, &path, out);
            } else {
                out.insert(rel, std::fs::read(&path).unwrap());
            }
        }
    }
    let mut out = BTreeMap::new();
    walk(root, root, &mut out);
    out
}

pub(super) fn folders(root: &Path) -> Vec<String> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<String>) {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let path = e.path();
            if path.is_dir() && e.file_name() != CLIENT_DIR {
                out.push(
                    path.strip_prefix(root)
                        .unwrap()
                        .to_string_lossy()
                        .into_owned(),
                );
                walk(root, &path, out);
            }
        }
    }
    let mut out = Vec::new();
    walk(root, root, &mut out);
    out.sort();
    out
}

/// Wait for the cover files a device needs: they're made in the
/// background, and count as preparing until then.
pub(super) async fn covers_made(d: &Daemon, token: &str) {
    for _ in 0..100 {
        let res = d.call("GET", "/api/sync/v1/status", token, None, &[]).await;
        let status: coversync_protocol::Status = json(res).await;
        if status.preparing == 0 {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("cover files weren't made");
}

// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn a_library_folder_a_scan_cant_read_deletes_nothing_from_a_device() {
    use std::os::unix::fs::PermissionsExt;
    let d = Daemon::new();
    let (_, token) = d.device(Scope::Sync);
    covers_made(&d, &token).await;
    let (root, e) = engine_in(&d, &token, "phone").await;
    assert_eq!(first_sync(&e).await, 4);

    let folder = d.library.join("Artist A");
    let mode = |m| std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(m)).unwrap();
    mode(0o000);
    // Root reads it all the same.
    let locked = std::fs::read_dir(&folder).is_err();
    d.scan();
    let ran = synced(&e).await;
    // What was deleted from a folder that can be read still goes.
    std::fs::remove_dir_all(d.library.join("Artist B")).unwrap();
    d.scan();
    let after = synced(&e).await;
    mode(0o755);
    if locked {
        assert_eq!(d.state.progress.read().errors, 1);
    }
    assert_eq!((ran, after), ((0, 0, 0), (0, 0, 1)));
    assert_eq!(tree(&root), d.files());
    assert_eq!(folders(&root), ["Artist A", "Artist A/Album One"]);
}

// A new index gives every track a new id, and its files are hashed again. A
// device keeps its copies meanwhile, but for what left the Library.
// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn an_index_made_anew_costs_a_device_nothing() {
    let mut d = Daemon::new();
    let (_, token) = d.device(Scope::Sync);
    covers_made(&d, &token).await;
    let (_, e) = engine_in(&d, &token, "phone").await;
    assert_eq!(first_sync(&e).await, 4);

    d.restart();
    std::fs::remove_dir_all(d.library.join("Artist B")).unwrap();
    d.scan();
    let (root, e) = engine_in(&d, &token, "phone").await;
    assert_eq!(synced(&e).await, (0, 0, 1));
    assert_eq!(folders(&root), ["Artist A", "Artist A/Album One"]);
    d.rescan();
    assert_eq!(synced(&e).await, (0, 0, 0));
    assert_eq!(tree(&root), d.files());
}

/// The files in the cache of covers made for devices.
fn cover_files(d: &Daemon) -> Vec<String> {
    tree(&d.dir.join("cache/sync-covers")).into_keys().collect()
}

// A cover that couldn't be made, here as its image was away for a moment, is
// made after an hour and not tried again before.
// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn a_cover_that_failed_is_made_after_an_hour() {
    let d = Daemon::new();
    let (_, token) = d.device(Scope::Sync);
    let image = d.library.join("Artist A/Album One/cover.png");
    std::fs::remove_file(&image).unwrap();
    covers_made(&d, &token).await;
    std::fs::write(&image, PNG).unwrap();
    let (root, e) = engine_in(&d, &token, "phone").await;
    assert_eq!(first_sync(&e).await, 3);

    super::retry_covers(&d.state);
    covers_made(&d, &token).await;
    assert!(cover_files(&d).is_empty());

    for at in d.state.sync.failed_covers.lock().values_mut() {
        *at -= super::COVER_RETRY;
    }
    super::retry_covers(&d.state);
    covers_made(&d, &token).await;
    assert_eq!(synced(&e).await, (1, 0, 0));
    assert_eq!(tree(&root), d.files());
}

// Cover files made for devices go once the art or the width they were made
// for isn't used any more, but not because the Library folder is away.
// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn cover_files_no_device_takes_are_removed() {
    let d = Daemon::new();
    let (id, token) = d.device(Scope::Sync);
    let tidied = async || {
        covers_made(&d, &token).await;
        super::tidy_covers(&d.state).unwrap();
        cover_files(&d)
    };
    let whole = tidied().await;
    assert_eq!(whole.len(), 1);

    let image = d.library.join("Artist A/Album One/cover.png");
    std::fs::write(&image, WIDE_PNG).unwrap();
    d.rescan();
    super::tidy_covers(&d.state).unwrap();
    assert!(cover_files(&d).is_empty());

    let mut settings = DeviceSettings::default();
    settings.art.max_width = Some(16);
    d.settings(id, settings.clone());
    let narrow = tidied().await;
    assert_eq!(narrow.len(), 1);
    assert_ne!(narrow, whole);

    settings.art.max_width = None;
    d.settings(id, settings);
    let away = d.dir.join("away");
    std::fs::rename(&d.library, &away).unwrap();
    super::tidy_covers(&d.state).unwrap();
    assert_eq!(cover_files(&d), narrow);
    std::fs::rename(&away, &d.library).unwrap();
    let whole = tidied().await;
    assert_eq!(whole.len(), 1);
    assert_ne!(whole, narrow);
}

// The first scan of a new index stores the tracks a batch at a time: those
// it hasn't got to yet haven't left the Library.
// Bugs caught: 0, False positives: 1
#[test]
fn a_sync_amid_the_first_scan_deletes_nothing() {
    let rt = tokio::runtime::Runtime::new().unwrap();
    let mut d = Daemon::new();
    for n in 1..=1000 {
        write_track(
            &d.library.join(format!("Many/Tracks/{n}.flac")),
            &tags(&format!("Track {n}"), "Many", "Tracks", n),
            100,
        );
    }
    d.rescan();
    let (_, token) = d.device(Scope::Sync);
    rt.block_on(covers_made(&d, &token));
    let (_, e) = rt.block_on(engine_in(&d, &token, "phone"));
    assert_eq!(rt.block_on(first_sync(&e)), 1004);

    d.restart();
    let progress = coversync_core::scan::Progress::default();
    let scan = std::thread::spawn({
        let (s, progress) = (d.state.clone(), progress.clone());
        move || {
            coversync_core::scan::scan(&s.lib, &s.covers, &s.roots().unwrap(), &progress).unwrap()
        }
    });
    // A scan that can't report its progress waits: held here, it stays
    // where it is.
    let held = loop {
        let p = progress.read();
        if p.files_read > 0 {
            break p;
        }
        drop(p);
        std::thread::sleep(Duration::from_micros(100));
    };
    assert!(held.files_read < 1003, "the scan was over");
    let (_, e) = rt.block_on(engine_in(&d, &token, "phone"));
    let ran = rt.block_on(synced(&e));
    drop(held);
    scan.join().unwrap();
    assert_eq!(ran, (0, 0, 0));

    d.rescan();
    assert_eq!(rt.block_on(synced(&e)), (0, 0, 0));
}

// A folder the first scan of a new index can't read has unknown tracks, not
// none.
// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn a_folder_the_first_scan_cant_read_deletes_nothing() {
    use std::os::unix::fs::PermissionsExt;
    let mut d = Daemon::new();
    let (_, token) = d.device(Scope::Sync);
    covers_made(&d, &token).await;
    let (_, e) = engine_in(&d, &token, "phone").await;
    assert_eq!(first_sync(&e).await, 4);

    d.restart();
    let folder = d.library.join("Artist B");
    let mode = |m| std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(m)).unwrap();
    mode(0o000);
    d.rescan();
    let (root, e) = engine_in(&d, &token, "phone").await;
    let ran = synced(&e).await;
    mode(0o755);
    assert_eq!(ran, (0, 0, 0));

    // Read at last, it holds nothing back any more.
    std::fs::remove_dir_all(&folder).unwrap();
    d.rescan();
    assert_eq!(synced(&e).await, (0, 0, 1));
    assert_eq!(tree(&root), d.files());
}

/// Start a session: where its routes are.
async fn session(d: &Daemon, token: &str, start: &SessionStart) -> String {
    let start = Some(serde_json::to_vec(start).unwrap());
    let res = d.call("POST", "/api/sync/v1/sessions", token, start, &[]);
    let started: SessionStarted = json(res.await).await;
    format!("/api/sync/v1/sessions/{}", started.session)
}

// The listing and what's asked for of it may come in several parts, with a
// file's whole hash instead of its sample.
// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn a_folder_check_takes_parts_and_whole_hashes() {
    let d = Daemon::new();
    let (_, token) = d.device(Scope::Sync);
    let check = session(&d, &token, &SessionStart::default()).await + "/reconcile";
    let songs = ["01 - One", "02 - Two"].map(|name| {
        let path = format!("Artist A/Album One/{name}.flac");
        let data = std::fs::read(d.library.join(&path)).unwrap();
        (path, data)
    });
    let last = ["", "?last=1"];
    for ((path, data), last) in songs.iter().zip(last) {
        let listed = serde_json::json!({ "path": path, "size": data.len() }).to_string();
        let url = format!("{check}{last}");
        let res = d.call("POST", &url, &token, Some(listed.into()), &[]).await;
        assert_eq!(res.status(), StatusCode::OK);
    }
    let mut reply = Vec::new();
    for ((path, data), last) in songs.iter().zip(last) {
        let hash = blake3::hash(data).to_hex().to_string();
        let hashed = serde_json::json!({ "path": path, "hash": hash }).to_string();
        let url = format!("{check}/samples{last}");
        reply = bytes(d.call("POST", &url, &token, Some(hashed.into()), &[]).await).await;
    }
    let done: ReconcileDone = serde_json::from_slice(&reply).unwrap();
    assert_eq!((done.adopted, done.moves, done.other.files), (2, 0, 0));
}

#[tokio::test]
async fn downloads_resume_and_unknown_files_are_gone() {
    let d = Daemon::new();
    let (_, token) = d.device(Scope::Sync);
    let path = d.library.join("Artist A/Album One/01 - One.flac");
    let data = std::fs::read(&path).unwrap();
    let hash = blake3::hash(&data).to_hex().to_string();
    let url = format!("/api/sync/v1/content/{hash}");

    // As devices ask for the rest.
    let etag = format!("\"{hash}\"");
    let rest = [(header::RANGE, "bytes=100-"), (header::IF_RANGE, &etag)];
    let res = d.call("GET", &url, &token, None, &rest).await;
    assert_eq!(res.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(res.headers()[header::ETAG], etag.as_str());
    let range = format!("bytes 100-{}/{}", data.len() - 1, data.len());
    assert_eq!(res.headers()[header::CONTENT_RANGE], range.as_str());
    assert_eq!(bytes(res).await, &data[100..]);

    let res = d
        .call("GET", "/api/sync/v1/content/0000", &token, None, &[])
        .await;
    assert_eq!(res.status(), StatusCode::GONE);
}

// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn a_scan_is_queued_for_a_changed_file_but_not_an_unreadable_one() {
    use std::os::unix::fs::PermissionsExt;
    let d = Daemon::new();
    let (_, token) = d.device(Scope::Sync);
    let folder = d.library.join("Artist A/Album One");
    let path = folder.join("01 - One.flac");
    let data = std::fs::read(&path).unwrap();
    let url = format!("/api/sync/v1/content/{}", blake3::hash(&data).to_hex());
    let mode = |m| std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(m)).unwrap();
    // Held, so that a scan asked for stays asked for.
    let _jobs = d.state.jobs.lock().await;
    let queued = || d.state.rescan.load(std::sync::atomic::Ordering::SeqCst);

    mode(0o000);
    // Root reads it all the same.
    let locked = std::fs::File::open(&path).is_err();
    let res = d.call("GET", &url, &token, None, &[]).await;
    mode(0o755);
    if locked {
        assert_eq!(res.status(), StatusCode::GONE);
        assert!(!queued(), "a scan would keep it as it is");
    }
    // It is there to download again once it can be read, without a scan.
    let res = d.call("GET", &url, &token, None, &[]).await;
    assert_eq!(bytes(res).await, data);

    // Changed on disk since it was hashed, the file isn't served as it.
    std::fs::write(&path, [&data[..], b"more"].concat()).unwrap();
    let res = d.call("GET", &url, &token, None, &[]).await;
    assert_eq!(res.status(), StatusCode::GONE);
    assert!(queued());
}

// A device has one session: a new one replaces the last, and what still comes
// in for that one leaves the new one alone.
// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn a_new_session_replaces_the_last() {
    let d = Daemon::new();
    let (_, token) = d.device(Scope::Sync);
    let (root, e) = engine_in(&d, &token, "phone").await;
    first_sync(&e).await;
    let marker = std::fs::read(root.join(CLIENT_DIR).join("device.json")).unwrap();
    let start = SessionStart {
        marker: serde_json::from_slice(&marker).unwrap(),
        ..Default::default()
    };
    let last = session(&d, &token, &start).await;
    let new = session(&d, &token, &start).await;
    let end = serde_json::json!({ "result": "cancelled", "files": 0, "bytes": 0, "seconds": 0 });
    let end = Some(end.to_string().into());
    let res = d
        .call("POST", &(last + "/end"), &token, end.clone(), &[])
        .await;
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    let plan = format!("{new}/plan");
    let res = d.call("GET", &plan, &token, None, &[]).await;
    assert_eq!(res.status(), StatusCode::OK);
    let res = d.call("POST", &(new + "/end"), &token, end, &[]).await;
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
}

async fn next_event(stream: &mut BodyDataStream) -> String {
    loop {
        let chunk = tokio::time::timeout(Duration::from_secs(10), stream.next())
            .await
            .expect("an event")
            .unwrap()
            .unwrap();
        let text = String::from_utf8(chunk.to_vec()).unwrap();
        if text.starts_with("event:") {
            return text;
        }
    }
}

#[tokio::test]
async fn devices_hear_of_changes_and_check_cheaply() {
    let d = Daemon::new();
    let (id, token) = d.device(Scope::Sync);
    covers_made(&d, &token).await;

    let res = d
        .call("GET", "/api/sync/v1/status", &token, None, &[])
        .await;
    let etag = res.headers()[header::ETAG].to_str().unwrap().to_string();
    let status: coversync_protocol::Status = json(res).await;
    assert_eq!(status.pending.files, 4);
    let res = d
        .call(
            "GET",
            "/api/sync/v1/status",
            &token,
            None,
            &[(header::IF_NONE_MATCH, &etag)],
        )
        .await;
    assert_eq!(res.status(), StatusCode::NOT_MODIFIED);

    let res = d
        .call("GET", "/api/sync/v1/events?heartbeat=15", &token, None, &[])
        .await;
    assert_eq!(res.status(), StatusCode::OK);
    let mut stream = res.into_body().into_data_stream();
    let first = next_event(&mut stream).await;
    assert!(first.contains(&status.target), "{first}");
    // A new structure moves the target on.
    d.settings(
        id,
        DeviceSettings {
            structure: Some("{title}".into()),
            ..Default::default()
        },
    );
    let moved = next_event(&mut stream).await;
    assert!(
        moved.starts_with("event: target") && !moved.contains(&status.target),
        "{moved}"
    );
    // Sync now, from Sync setup.
    d.sync_now(id);
    assert!(next_event(&mut stream).await.starts_with("event: sync"));
    // When it syncs by itself can change while its files don't.
    d.settings(
        id,
        DeviceSettings {
            structure: Some("{title}".into()),
            auto: AutoSync {
                quiet_seconds: 5,
                ..Default::default()
            },
            ..Default::default()
        },
    );
    let settings = next_event(&mut stream).await;
    assert!(
        settings.starts_with("event: settings") && settings.contains(r#""quiet_seconds":5"#),
        "{settings}"
    );
    // The stream goes on past a few looks at its token.
    tokio::time::pause();
    let minute = Duration::from_secs(60);
    let end = async { while stream.next().await.is_some() {} };
    tokio::pin!(end);
    assert!(tokio::time::timeout(minute, &mut end).await.is_err());
    // A removed device's stream ends at the next check of its token.
    d.state.auth.store.remove_device(id).unwrap();
    let ended = tokio::time::timeout(minute, end).await;
    ended.expect("the stream ends");
}

// Whatever moves a device's target on is seen at the watcher's next look,
// once.
// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn the_watcher_sees_what_moves_a_target() {
    let d = Daemon::new();
    let mut three = tags("Three", "B+C", "Album Two", 1);
    three.push("SERIES=Show".into());
    let file = d.library.join("Artist B/Album Two/01 - Three.flac");
    write_track(&file, &three, 70_000);
    d.rescan();
    let (id, token) = d.device(Scope::Sync);
    let mut seen = super::Seen::default();
    let mut look = || super::look(&d.state, &mut seen);
    let paths = || {
        let target = super::target(&d.state, id).unwrap();
        let mut paths: Vec<_> = target.entries.iter().map(|e| e.path.clone()).collect();
        paths.sort();
        paths
    };
    let own = |structure: &str| {
        let settings = DeviceSettings {
            structure: Some(structure.into()),
            ..Default::default()
        };
        d.state.auth.store.set_device_sync(id, &settings).unwrap();
    };
    let rules = |change: &dyn Fn(&mut coversync_core::rules::Rules)| {
        let mut setup = d.state.lib.library_setup().unwrap();
        change(&mut setup.rules);
        d.state.lib.set_library_setup(setup).unwrap();
    };
    assert!(look());
    covers_made(&d, &token).await;
    look();
    assert!(!look());

    own("{album_artist}/{title}");
    assert!(look());
    covers_made(&d, &token).await;
    look();
    assert!(!look());
    assert_eq!(
        paths(),
        ["A/One.flac", "A/Two.flac", "A/cover.png", "B+C/Three.flac"]
    );

    rules(&|r| r.separator = "+".into());
    assert!(look());
    assert!(!look());
    assert_eq!(paths()[3], "B/Three.flac");

    rules(&|r| {
        r.hide_tracks.enabled = true;
        r.hide_tracks.patterns = vec!["Two".into()];
    });
    assert!(look());
    assert!(!look());
    assert_eq!(paths(), ["A/One.flac", "A/cover.png", "B/Three.flac"]);

    // Art changes no track.
    std::fs::write(d.library.join("Artist A/Album One/cover.png"), WIDE_PNG).unwrap();
    d.scan();
    assert!(look());
    covers_made(&d, &token).await;
    look();
    assert!(!look());

    let series = coversync_core::rules::CustomTag {
        id: "series".into(),
        label: "Series".into(),
        scope: Default::default(),
    };
    rules(&|r| r.custom_tags = vec![series.clone()]);
    d.rescan();
    own("{series}/{title}");
    assert!(look());
    assert!(!look());
    assert_eq!(paths(), ["Show/Three.flac", "_/One.flac", "_/cover.png"]);
    rules(&|r| r.custom_tags.clear());
    assert!(look());
    assert!(!look());
}

#[tokio::test]
async fn files_a_check_cant_tell_yet_are_left_alone() {
    let d = Daemon::new();
    let (_, token) = d.device(Scope::Sync);
    covers_made(&d, &token).await;
    let (root, e) = engine_in(&d, &token, "tablet").await;
    first_sync(&e).await;
    // A same-length title edit keeps the file's size; until it's hashed,
    // the device's copy can't be matched. A file of the user's own happens
    // to have the same size.
    let three = d.library.join("Artist B/Album Two/01 - Three.flac");
    let size = std::fs::metadata(&three).unwrap().len() as usize;
    write_track(&three, &tags("THREE", "B", "Album Two", 1), 70_000);
    d.scan();
    std::fs::write(root.join("mine.bin"), vec![9u8; size]).unwrap();
    std::fs::remove_file(root.join(CLIENT_DIR).join("device.json")).unwrap();
    let r = sync(&e).await;
    assert_eq!(r.outcome, Some(coversync_replica::Outcome::Complete));
    let done = r.reconciled.unwrap();
    // Both count as files of the user's own, which nothing deletes unasked.
    assert_eq!((done.adopted, done.other.files), (3, 2), "{done:?}");
    assert_eq!((r.files, r.moved, r.deleted), (0, 0, 0));
    // Once it's hashed, the copy is replaced like any file in the way.
    d.rescan();
    assert_eq!(synced(&e).await, (1, 0, 0));
    let mut want = d.files();
    want.insert("mine.bin".into(), vec![9u8; size]);
    assert_eq!(tree(&root), want);
}

// A file on the device stays that track's, and that album's cover, while the
// server is still reading its new content: the phone plays it offline.
// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn a_file_waiting_for_new_content_is_listed_with_its_track() {
    let d = Daemon::new();
    let (_, token) = d.device(Scope::Sync);
    covers_made(&d, &token).await;
    first_sync(&engine_in(&d, &token, "phone").await.1).await;
    let held = async || {
        let res = d
            .call("GET", "/api/sync/v1/inventory", &token, None, &[])
            .await;
        let lines = String::from_utf8(bytes(res).await).unwrap();
        lines
            .lines()
            .filter_map(|l| serde_json::from_str::<coversync_protocol::Held>(l).ok())
            .collect::<Vec<_>>()
    };
    let before = held().await;
    assert_eq!(before.len(), 4);
    assert_eq!(before.iter().filter(|h| h.track.is_some()).count(), 3);
    assert!(before.iter().all(|h| h.album.is_some()));
    let three = d.library.join("Artist B/Album Two/01 - Three.flac");
    write_track(&three, &tags("Drei", "B", "Album Two", 1), 70_000);
    d.scan();
    assert_eq!(held().await, before);
}

/// A file in a device's inventory: its path, hash and size.
type HeldLine = (String, String, u64);

/// Page through the device's inventory from `after`: its files, and how
/// many pages it took.
async fn read_inventory(d: &Daemon, token: &str, after: Option<&str>) -> (Vec<HeldLine>, usize) {
    let mut after = after.map(str::to_string);
    let mut seen = Vec::new();
    let mut pages = 0;
    loop {
        let url = match &after {
            None => "/api/sync/v1/inventory".to_string(),
            Some(a) => {
                let a: String = a.bytes().map(|b| format!("%{b:02X}")).collect();
                format!("/api/sync/v1/inventory?after={a}")
            }
        };
        let res = d.call("GET", &url, token, None, &[]).await;
        assert_eq!(res.status(), StatusCode::OK);
        let body = String::from_utf8(bytes(res).await).unwrap();
        let mut lines: Vec<serde_json::Value> = body
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        let end = lines.pop().unwrap();
        pages += 1;
        seen.extend(lines.iter().map(|l| {
            (
                l["path"].as_str().unwrap().to_string(),
                l["hash"].as_str().unwrap().to_string(),
                l["size"].as_u64().unwrap(),
            )
        }));
        match end["next"].as_str() {
            Some(next) => after = Some(next.to_string()),
            None => return (seen, pages),
        }
    }
}

#[tokio::test]
async fn the_inventory_pages_in_path_order() {
    use coversync_protocol::PAGE_OPS;
    let d = Daemon::new();
    let (id, token) = d.device(Scope::Sync);
    let store = |n: usize| {
        // Paths whose byte order isn't their order by case or by character.
        let held: std::collections::HashMap<String, super::plan::Held> = (0..n)
            .map(|i| {
                let path = match i % 4 {
                    0 => format!("a/{i:05}.flac"),
                    1 => format!("B/{i:05}.flac"),
                    2 => format!("é/{i:05}.flac"),
                    _ => format!("z/{i:05}.flac"),
                };
                let file = super::plan::Held {
                    hash: format!("{i:064x}"),
                    size: i as u64,
                    track: None,
                    album: None,
                };
                (path, file)
            })
            .collect();
        d.state
            .sync
            .store
            .reconciled(id, &held, &Default::default(), "epoch")
            .unwrap();
        let mut files: Vec<HeldLine> = held
            .into_iter()
            .map(|(path, file)| (path, file.hash, file.size))
            .collect();
        files.sort();
        files
    };

    // Nothing held: one page, empty.
    store(0);
    assert_eq!(read_inventory(&d, &token, None).await, (vec![], 1));

    // Exactly two pages: no empty page after the last full one.
    let want = store(2 * PAGE_OPS);
    assert_eq!(read_inventory(&d, &token, None).await, (want.clone(), 2));
    // From a cursor between two paths, and from the last.
    let (rest, _) = read_inventory(&d, &token, Some("a0")).await;
    assert_eq!(
        rest,
        want[want.partition_point(|(p, ..)| p.as_str() <= "a0")..]
    );
    let (last, ..) = want.last().unwrap();
    assert_eq!(read_inventory(&d, &token, Some(last)).await, (vec![], 1));

    // A short last page.
    let want = store(PAGE_OPS + 1);
    let (seen, pages) = read_inventory(&d, &token, None).await;
    assert_eq!((seen, pages), (want, 2));
}
