//! The sync engine (`coversync-replica`) against the whole app, served over
//! TCP as it is in use, over a scratch Library.

use std::io::{self, Read, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::extract::State;
use axum::http::header;
use axum::response::{IntoResponse, Response};
use coversync_core::rules::CustomTag;
use coversync_core::sync::DeviceSettings;
use coversync_protocol::{Capabilities, Client, Fact, Listed};
use coversync_replica::{
    CancellationToken, Engine, Entry, Error, FsStorage, Options, Outcome, Partial, Reason, Report,
    Server, Source, Storage,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

use super::store::Flag;
use super::tests::{
    Daemon, covers_made, edit, folders, retag, tags, tree, write_track, write_tracks,
};
use crate::Shared;
use crate::auth::store::Scope;

/// The app on a port of its own: its address.
pub(super) async fn serve(d: &Daemon) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let listener = axum::serve::ListenerExt::tap_io(listener, |tcp| {
        tcp.set_nodelay(true).unwrap();
    });
    let app = d
        .router
        .clone()
        .into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    addr
}

/// As [`serve`], once the cover files a device needs are made.
pub(super) async fn ready(d: &Daemon, token: &str) -> SocketAddr {
    covers_made(d, token).await;
    serve(d).await
}

pub(super) fn options() -> Options {
    Options {
        downloads: 3,
        ..Default::default()
    }
}

pub(super) fn engine(
    addr: SocketAddr,
    token: &str,
    storage: Arc<dyn Storage>,
    options: Options,
) -> Engine {
    let server = Server {
        url: format!("http://{addr}"),
        authorization: format!("Bearer {token}").parse().unwrap(),
    };
    Engine::new(&server, storage, options).unwrap()
}

pub(super) fn folder(d: &Daemon, name: &str) -> (PathBuf, Arc<FsStorage>) {
    let root = d.dir.join(name);
    std::fs::create_dir_all(&root).unwrap();
    let storage = Arc::new(FsStorage::open(&root).unwrap());
    (root, storage)
}

/// The folder `name` and an engine for it, with the app served.
pub(super) async fn engine_in(d: &Daemon, token: &str, name: &str) -> (PathBuf, Engine) {
    let (root, storage) = folder(d, name);
    (root, engine(serve(d).await, token, storage, options()))
}

pub(super) async fn sync(e: &Engine) -> Report {
    let report = e
        .sync(Reason::User, Arc::new(()), CancellationToken::new())
        .await
        .unwrap();
    eprintln!("{report:?}");
    report
}

/// Syncs a folder the server knows to the end: how many files were
/// downloaded, moved and deleted. The folder isn't checked for it: a check
/// would make up for a plan gone wrong.
pub(super) async fn synced(e: &Engine) -> (u64, u64, u64) {
    let r = sync(e).await;
    assert_eq!(r.outcome, Some(Outcome::Complete));
    assert!(r.reconciled.is_none());
    (r.files, r.moved, r.deleted)
}

/// Syncs a new, empty folder to the end: how many files were downloaded.
pub(super) async fn first_sync(e: &Engine) -> u64 {
    let r = sync(e).await;
    assert_eq!(r.outcome, Some(Outcome::Complete));
    let found = r.reconciled.unwrap();
    assert_eq!((found.adopted, found.moves, found.other.files), (0, 0, 0));
    assert_eq!((r.moved, r.deleted), (0, 0));
    r.files
}

/// Index and hash the Library as it is now, from anywhere.
fn rescan(state: &Shared) {
    state.lib.refresh_library().unwrap();
    crate::scan_now(state);
    coversync_core::hashes::run(&state.lib, &state.hashes).unwrap();
}

#[tokio::test]
async fn the_engine_follows_the_library() {
    let d = Daemon::new();
    let (id, token) = d.device(Scope::Sync);
    covers_made(&d, &token).await;
    let (root, e) = engine_in(&d, &token, "laptop").await;
    let old = root.join(".coversync-replica/partial/old");
    std::fs::write(old, b"of a file that's gone").unwrap();

    // A full sync: a reconcile of the empty folder, then every file.
    let r = sync(&e).await;
    assert_eq!(r.outcome, Some(Outcome::Complete));
    assert!(r.reconciled.is_some());
    assert_eq!(r.files, 4);
    assert_eq!(tree(&root), d.files());
    let marker: coversync_protocol::Marker = serde_json::from_slice(
        &std::fs::read(root.join(".coversync-replica/device.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(marker.device, id);
    // Nothing left behind in the client's folder.
    assert_eq!(
        std::fs::read_dir(root.join(".coversync-replica/partial"))
            .unwrap()
            .count(),
        0
    );

    // Nothing changed: no reconcile, nothing done.
    let r = sync(&e).await;
    assert!(r.reconciled.is_none());
    assert_eq!((r.files, r.moved, r.deleted), (0, 0, 0));

    // A tag edit: that file again, in place. Until it's hashed, the device
    // keeps the copy it has.
    retag(&d, "Two", "Rock");
    d.scan();
    assert_eq!(synced(&e).await, (0, 0, 0));
    d.rescan();
    assert_eq!(synced(&e).await, (1, 0, 0));
    assert_eq!(tree(&root), d.files());

    // A structure of its own: renames, no downloads, old folders gone.
    d.settings(
        id,
        DeviceSettings {
            structure: Some("{album}/{title}".into()),
            ..Default::default()
        },
    );
    assert_eq!(synced(&e).await, (0, 4, 0));
    assert_eq!(folders(&root), ["Album One", "Album Two"]);

    // A new title moves the track under this structure. Until the file is
    // hashed again, the copy stays where it was; then it's replaced.
    retag(&d, "Second", "Rock");
    d.scan();
    assert_eq!(synced(&e).await, (0, 0, 0));
    d.rescan();
    assert_eq!(synced(&e).await, (1, 0, 1));
    let files = tree(&root);
    assert_eq!(
        files.keys().collect::<Vec<_>>(),
        [
            "Album One/One.flac",
            "Album One/Second.flac",
            "Album One/cover.png",
            "Album Two/Three.flac"
        ]
    );
    let second = d.library.join("Artist A/Album One/02 - Two.flac");
    assert_eq!(
        files["Album One/Second.flac"],
        std::fs::read(second).unwrap()
    );

    // An album removed from the Library goes, folder and all.
    std::fs::remove_dir_all(d.library.join("Artist B")).unwrap();
    d.rescan();
    assert_eq!(synced(&e).await, (0, 0, 1));
    assert_eq!(folders(&root), ["Album One"]);

    // A Library restored from a backup: the same bytes in new files. Nothing
    // downloads again.
    let before = tree(&root);
    let backup = d.dir.join("backup");
    std::fs::rename(&d.library, &backup).unwrap();
    std::fs::create_dir_all(&d.library).unwrap();
    d.rescan();
    std::fs::remove_dir_all(&d.library).unwrap();
    copy_dir(&backup, &d.library);
    d.rescan();
    assert_eq!(synced(&e).await, (0, 0, 0));
    assert_eq!(tree(&root), before);
}

// A device's own structure stops working once it uses a custom tag the
// Library no longer has: the sync fails with the reason and the device keeps
// its files as they are.
// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn a_structure_that_stops_working_moves_nothing() {
    let d = Daemon::new();
    let custom_tags = |ids: &[&str]| {
        let mut setup = d.state.lib.library_setup().unwrap();
        setup.rules.custom_tags = ids
            .iter()
            .map(|id| CustomTag {
                id: id.to_string(),
                label: id.to_string(),
                scope: Default::default(),
            })
            .collect();
        d.state.lib.set_library_setup(setup).unwrap();
    };
    custom_tags(&["series"]);
    let (id, token) = d.device(Scope::Sync);
    let settings = DeviceSettings {
        structure: Some("{series}/{album}/{title}".into()),
        ..Default::default()
    };
    d.state.auth.store.set_device_sync(id, &settings).unwrap();
    covers_made(&d, &token).await;
    let (root, e) = engine_in(&d, &token, "laptop").await;
    assert_eq!(sync(&e).await.outcome, Some(Outcome::Complete));
    let before = tree(&root);
    assert_eq!(before.len(), 4);

    custom_tags(&[]);
    let failed = e
        .sync(Reason::User, Arc::new(()), CancellationToken::new())
        .await
        .unwrap_err();
    assert!(failed.to_string().contains("{series}"), "{failed}");
    // Trying again helps only once someone has fixed the structure.
    assert!(!failed.is_transient());
    assert_eq!(tree(&root), before);
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap().flatten() {
        let (src, dst) = (e.path(), to.join(e.file_name()));
        if src.is_dir() {
            copy_dir(&src, &dst);
        } else {
            std::fs::copy(&src, &dst).unwrap();
        }
    }
}

// Bugs caught: 0, False positives: 1
#[tokio::test]
async fn a_copied_folder_is_adopted_where_it_lies() {
    let d = Daemon::new();
    // Thirty tracks all the same size: each must be told apart from
    // the others by its sample, not taken for the first of its size.
    for n in 10..40 {
        write_track(
            &d.library.join(format!("Same/Size/{n} - Track {n}.flac")),
            &tags(&format!("Track {n}"), "Same", "Size", n),
            40_000,
        );
    }
    d.rescan();
    let (id, token) = d.device(Scope::Sync);
    covers_made(&d, &token).await;
    let (root, e) = engine_in(&d, &token, "player").await;
    // The Library copied in by hand, one album reorganised, one track's
    // tags changed but its size kept, and a file of the user's own.
    copy_dir(&d.library, &root);
    std::fs::remove_dir_all(root.join(".coversync")).unwrap();
    std::fs::create_dir_all(root.join("Elsewhere")).unwrap();
    std::fs::rename(
        root.join("Artist B/Album Two/01 - Three.flac"),
        root.join("Elsewhere/three.flac"),
    )
    .unwrap();
    let two = root.join("Artist A/Album One/02 - Two.flac");
    let mut changed = std::fs::read(&two).unwrap();
    let at = changed.windows(9).position(|w| w == b"TITLE=Two").unwrap();
    changed[at..at + 9].copy_from_slice(b"TITLE=TWO");
    std::fs::write(&two, changed).unwrap();
    std::fs::write(root.join("notes.txt"), b"mine").unwrap();

    let r = sync(&e).await;
    assert_eq!(r.outcome, Some(Outcome::Complete));
    let done = r.reconciled.clone().unwrap();
    assert_eq!(
        (done.adopted, done.moves, done.other.files),
        (32, 1, 2),
        "{done:?}"
    );
    assert_eq!((r.files, r.moved, r.deleted), (1, 1, 0), "{r:?}");
    let mut want = d.files();
    want.insert("notes.txt".into(), b"mine".to_vec());
    assert_eq!(tree(&root), want);
    // The folder the move emptied goes too.
    assert!(!root.join("Elsewhere").exists());

    // Asked to, the next sync removes the file coversync didn't put there.
    let store = &d.state.sync.store;
    store.set_flag(id, Flag::RemoveOther, true).unwrap();
    assert_eq!(synced(&e).await, (0, 0, 1));
    assert_eq!(tree(&root), d.files());
    // Asked once: files the user puts there later stay.
    assert!(!store.device(id).unwrap().remove_other);
}

/// What a relay does to a download.
#[derive(Clone, Copy, PartialEq)]
enum Harm {
    Cut,
    /// One byte arrives as another.
    Damage,
}

/// A relay to the server that harms one connection once it has carried
/// `at` bytes of replies, mid-download. Returns its address, the reply
/// bytes it has carried, and whether it has done its harm.
async fn bad_relay(
    upstream: SocketAddr,
    harm: Harm,
    at: u64,
) -> (SocketAddr, Arc<AtomicU64>, Arc<AtomicBool>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let carried = Arc::new(AtomicU64::new(0));
    let done = Arc::new(AtomicBool::new(false));
    let (total, harmed) = (carried.clone(), done.clone());
    tokio::spawn(async move {
        loop {
            let (client, _) = listener.accept().await.unwrap();
            let server = TcpStream::connect(upstream).await.unwrap();
            let (total, done) = (total.clone(), done.clone());
            tokio::spawn(async move {
                let (mut cr, mut cw) = client.into_split();
                let (mut sr, mut sw) = server.into_split();
                let up = tokio::spawn(async move {
                    let _ = tokio::io::copy(&mut cr, &mut sw).await;
                });
                let mut here = 0u64;
                let mut buf = vec![0; 16 << 10];
                loop {
                    let n = match sr.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => n,
                    };
                    if here + n as u64 > at && !done.swap(true, Ordering::SeqCst) {
                        let n = (at - here) as usize;
                        if harm == Harm::Cut {
                            let _ = cw.write_all(&buf[..n]).await;
                            total.fetch_add(n as u64, Ordering::SeqCst);
                            break;
                        }
                        buf[n] ^= 0xff;
                    }
                    if cw.write_all(&buf[..n]).await.is_err() {
                        break;
                    }
                    here += n as u64;
                    total.fetch_add(n as u64, Ordering::SeqCst);
                }
                up.abort();
            });
        }
    });
    (addr, carried, harmed)
}

#[tokio::test]
async fn a_cut_connection_resumes_where_it_stopped() {
    let d = Daemon::new();
    let big = 3_000_000;
    write_track(
        &d.library.join("Artist C/Big/01 - Big.flac"),
        &tags("Big", "C", "Big", 1),
        big,
    );
    d.rescan();
    let (_, token) = d.device(Scope::Sync);
    let addr = ready(&d, &token).await;
    let (relay, carried, cut) = bad_relay(addr, Harm::Cut, 1_000_000).await;
    let (root, storage) = folder(&d, "laptop");
    let e = engine(
        relay,
        &token,
        storage,
        Options {
            downloads: 1,
            ..options()
        },
    );
    let r = sync(&e).await;
    assert!(cut.load(Ordering::SeqCst), "the relay cut a download");
    assert_eq!(r.outcome, Some(Outcome::Complete), "{r:?}");
    assert_eq!(tree(&root), d.files());
    // Resumed, not begun again: what was carried before the cut wasn't
    // carried twice.
    let files: u64 = d.files().values().map(|v| v.len() as u64).sum();
    let carried = carried.load(Ordering::SeqCst);
    assert!(
        carried < files + 200_000,
        "{carried} bytes carried for {files} bytes of files"
    );
}

// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn a_download_damaged_on_the_way_is_thrown_away_and_fetched_again() {
    let d = Daemon::new();
    let big = 3_000_000;
    write_track(
        &d.library.join("Artist C/Big/01 - Big.flac"),
        &tags("Big", "C", "Big", 1),
        big,
    );
    d.rescan();
    let (_, token) = d.device(Scope::Sync);
    let addr = ready(&d, &token).await;
    let (relay, carried, damaged) = bad_relay(addr, Harm::Damage, 1_000_000).await;
    let (root, storage) = folder(&d, "laptop");
    let e = engine(relay, &token, storage, options());
    let r = sync(&e).await;
    assert!(damaged.load(Ordering::SeqCst), "the relay damaged a file");
    assert_eq!(r.outcome, Some(Outcome::Complete), "{r:?}");
    assert_eq!(tree(&root), d.files());
    let files: u64 = d.files().values().map(|v| v.len() as u64).sum();
    assert!(carried.load(Ordering::SeqCst) > files + big as u64);
}

/// A folder on storage with `room` bytes for downloads, which may say it
/// has more than it does.
struct Tight {
    inner: FsStorage,
    room: Arc<AtomicU64>,
    used: Arc<AtomicU64>,
    /// Every byte ever written to a download.
    written: Arc<AtomicU64>,
    /// What it says it has free, if not the truth.
    claims: Option<u64>,
    /// Something to do once, the first time a file is put in place, moved
    /// or deleted.
    hook: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl Tight {
    /// The folder `root`, made if it isn't there. Partial files in it take
    /// some of the room.
    fn new(root: &Path, room: u64) -> Self {
        std::fs::create_dir_all(root).unwrap();
        let inner = FsStorage::open(root).unwrap();
        let used = inner.partials().unwrap().iter().map(|(_, size)| size).sum();
        Tight {
            inner,
            room: Arc::new(AtomicU64::new(room)),
            used: Arc::new(AtomicU64::new(used)),
            written: Default::default(),
            claims: None,
            hook: Default::default(),
        }
    }

    /// With room enough, wherever the tests run, and a hook.
    fn hooked(root: &Path, hook: impl FnOnce() + Send + 'static) -> Arc<Self> {
        Arc::new(Tight {
            hook: Mutex::new(Some(Box::new(hook))),
            ..Tight::new(root, 1 << 40)
        })
    }

    fn run_hook(&self) {
        let hook = self.hook.lock().unwrap().take();
        if let Some(hook) = hook {
            hook();
        }
    }
}

struct TightFile {
    inner: Box<dyn Partial>,
    room: Arc<AtomicU64>,
    used: Arc<AtomicU64>,
    written: Arc<AtomicU64>,
}

impl Write for TightFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let used = self.used.fetch_add(buf.len() as u64, Ordering::SeqCst) + buf.len() as u64;
        if used > self.room.load(Ordering::SeqCst) {
            self.used.fetch_sub(buf.len() as u64, Ordering::SeqCst);
            return Err(io::ErrorKind::StorageFull.into());
        }
        self.written.fetch_add(buf.len() as u64, Ordering::SeqCst);
        self.inner.write(buf)
    }
    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

impl Partial for TightFile {
    fn sync(&mut self) -> io::Result<()> {
        self.inner.sync()
    }
}

impl Storage for Tight {
    fn lock(&self) -> io::Result<Option<Box<dyn Send>>> {
        self.inner.lock()
    }
    fn capabilities(&self) -> Capabilities {
        self.inner.capabilities()
    }
    fn free_bytes(&self) -> io::Result<Option<u64>> {
        let free = self
            .room
            .load(Ordering::SeqCst)
            .saturating_sub(self.used.load(Ordering::SeqCst));
        Ok(Some(self.claims.unwrap_or(free)))
    }
    fn list(&self, cancelled: &dyn Fn() -> bool, each: &mut dyn FnMut(Listed)) -> io::Result<()> {
        self.inner.list(cancelled, each)
    }
    fn stat(&self, path: &str) -> io::Result<Option<Entry>> {
        self.inner.stat(path)
    }
    fn remove_file(&self, path: &str) -> io::Result<()> {
        self.run_hook();
        self.inner.remove_file(path)
    }
    fn create_dirs(&self, path: &str) -> io::Result<()> {
        self.inner.create_dirs(path)
    }
    fn remove_dir(&self, path: &str) -> io::Result<()> {
        self.inner.remove_dir(path)
    }
    fn rename(&self, from: &str, to: &str) -> io::Result<()> {
        self.run_hook();
        self.inner.rename(from, to)
    }
    fn open(&self, path: &str) -> io::Result<Box<dyn Source>> {
        self.inner.open(path)
    }
    fn partial_len(&self, name: &str) -> io::Result<Option<u64>> {
        self.inner.partial_len(name)
    }
    fn write_partial(&self, name: &str, resume: bool) -> io::Result<Box<dyn Partial>> {
        if !resume && let Some(n) = self.inner.partial_len(name)? {
            self.used.fetch_sub(n, Ordering::SeqCst);
        }
        Ok(Box::new(TightFile {
            inner: self.inner.write_partial(name, resume)?,
            room: self.room.clone(),
            used: self.used.clone(),
            written: self.written.clone(),
        }))
    }
    fn read_partial(&self, name: &str) -> io::Result<Box<dyn Read + Send>> {
        self.inner.read_partial(name)
    }
    fn remove_partial(&self, name: &str) -> io::Result<()> {
        if let Some(n) = self.inner.partial_len(name)? {
            self.used.fetch_sub(n, Ordering::SeqCst);
        }
        self.inner.remove_partial(name)
    }
    fn publish(&self, name: &str, path: &str) -> io::Result<()> {
        self.run_hook();
        self.inner.publish(name, path)
    }
    fn partials(&self) -> io::Result<Vec<(String, u64)>> {
        self.inner.partials()
    }
    fn begin_changes(&self) -> io::Result<bool> {
        self.inner.begin_changes()
    }
    fn end_changes(&self) -> io::Result<()> {
        self.inner.end_changes()
    }
    fn read_marker(&self) -> io::Result<Option<Vec<u8>>> {
        self.inner.read_marker()
    }
    fn write_marker(&self, bytes: &[u8]) -> io::Result<()> {
        self.inner.write_marker(bytes)
    }
}

#[tokio::test]
async fn a_full_device_syncs_what_fits_and_says_how_much_more_it_needs() {
    let d = Daemon::new();
    let (_, token) = d.device(Scope::Sync);
    let addr = ready(&d, &token).await;
    let files: u64 = d.files().values().map(|v| v.len() as u64).sum();
    let reserve = coversync_protocol::RESERVE_BYTES;

    // The storage says how little room it has: the server plans what fits.
    let root = d.dir.join("small");
    let small = Arc::new(Tight::new(&root, reserve + 120_000));
    let e = engine(addr, &token, small.clone(), options());
    let r = sync(&e).await;
    assert_eq!(r.outcome, Some(Outcome::Partial), "{r:?}");
    assert!(r.short_bytes > 0, "{r:?}");
    assert!(r.files > 0 && r.files < 4, "{r:?}");
    assert_eq!(r.failed, []);
    // With room made, the rest follows.
    small.room.store(reserve + files * 2, Ordering::SeqCst);
    let r = sync(&e).await;
    assert_eq!(r.outcome, Some(Outcome::Complete), "{r:?}");
    assert_eq!(tree(&root), d.files());

    // Storage that claims room it hasn't got: the sync stops when it runs
    // out, nothing is held back as failed, and it carries on once there's
    // room.
    let root = d.dir.join("liar");
    let liar = Arc::new(Tight {
        claims: Some(1 << 40),
        ..Tight::new(&root, 100_000)
    });
    let (_, token2) = d.device(Scope::Sync);
    let e = engine(addr, &token2, liar.clone(), options());
    let r = sync(&e).await;
    assert_eq!(r.outcome, Some(Outcome::Partial), "{r:?}");
    assert_eq!(r.failed, [], "{r:?}");
    liar.room.store(files * 2, Ordering::SeqCst);
    let r = sync(&e).await;
    assert_eq!(r.outcome, Some(Outcome::Complete), "{r:?}");
    assert_eq!(tree(&root), d.files());
}

#[tokio::test]
async fn a_crash_costs_at_most_one_download_and_never_a_wrong_file() {
    let d = Daemon::new();
    let (id, token) = d.device(Scope::Sync);
    let addr = ready(&d, &token).await;
    let root = d.dir.join("laptop");
    let storage = Arc::new(Tight::new(&root, 1 << 40));
    let e = engine(addr, &token, storage.clone(), options());
    sync(&e).await;
    let path = "Artist A/Album One/01 - One.flac";
    let data = std::fs::read(root.join(path)).unwrap();
    let hash = blake3::hash(&data).to_hex().to_string();
    let forget = || {
        // The server never heard the put's fact.
        d.state
            .sync
            .store
            .apply_facts(
                id,
                &[Fact::Delete {
                    path: path.into(),
                    hash: Some(hash.clone()),
                }],
                &[],
                |_, _| None,
                0,
            )
            .unwrap();
    };

    // Renamed into place, its fact lost: downloaded once more, in place.
    forget();
    assert_eq!(synced(&e).await, (1, 0, 0));
    assert_eq!(tree(&root), d.files());

    // Never renamed: how much is written to finish what `partial` holds.
    let name = format!("{hash}-{}", &blake3::hash(path.as_bytes()).to_hex()[..16]);
    let finished = async |partial: &[u8]| {
        forget();
        std::fs::remove_file(root.join(path)).unwrap();
        std::fs::write(root.join(".coversync-replica/partial").join(&name), partial).unwrap();
        let before = storage.written.load(Ordering::SeqCst);
        assert_eq!(synced(&e).await, (1, 0, 0));
        assert_eq!(tree(&root), d.files());
        storage.written.load(Ordering::SeqCst) - before
    };
    // Downloaded whole: put in place without downloading.
    assert_eq!(finished(&data).await, 0);
    // A partial file whose bytes are wrong (damaged on the disk), or that is
    // too long, is never put in place: it's thrown away and downloaded afresh.
    let size = data.len() as u64;
    let mut wrong = data.clone();
    wrong[10] ^= 0xff;
    assert_eq!(finished(&wrong).await, size);
    assert_eq!(finished(&[&data[..], b"more"].concat()).await, size);
}

// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn a_file_that_grew_on_the_server_doesnt_hold_up_the_others() {
    let mut d = Daemon::new();
    // One other download can pass its space check during each attempt.
    for n in 3..=4 {
        write_track(
            &d.library
                .join(format!("Artist A/Album One/{n:02} - Track {n}.flac")),
            &tags(&format!("Track {n}"), "A", "Album One", n),
            40_000,
        );
    }
    d.rescan();
    let (_, token) = d.device(Scope::Sync);
    let path = "Artist A/Album One/01 - One.flac";
    let mut files = d.files();
    let hash = blake3::hash(&files.remove(path).unwrap()).to_hex();
    // The extra bytes exceed what any other download can still owe.
    d.router = d.router.layer(axum::middleware::map_response_with_state(
        format!("\"{hash}\""),
        async |State(etag): State<String>, res: Response| {
            if res.headers().get(header::ETAG).is_none_or(|e| *e != *etag) {
                return res;
            }
            vec![0u8; 256 << 10].into_response()
        },
    ));
    let addr = ready(&d, &token).await;
    let root = d.dir.join("laptop");
    let e = engine(
        addr,
        &token,
        Arc::new(Tight::new(&root, 1 << 40)),
        Options {
            downloads: 1,
            ..options()
        },
    );
    let r = sync(&e).await;
    let failed: Vec<_> = r.failed.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(failed, [path], "{r:?}");
    assert_eq!(tree(&root), files);
}

// Bugs caught: 1, False positives: 1
// (The scan the server starts when a download finds its file changed ran at
// the same time as the test's own, and dropped the hashes the test had just
// made.)
#[tokio::test]
async fn the_library_changing_mid_sync_is_followed_to_the_end() {
    let d = Daemon::new();
    let (_, token) = d.device(Scope::Sync);
    let addr = ready(&d, &token).await;
    let root = d.dir.join("laptop");
    // While the first download is put in place, every track is retagged and
    // hashed again: the rest of the plan is out of date. As in the app, no
    // scan runs during the edit.
    let (state, library) = (d.state.clone(), d.library.clone());
    let storage = Tight::hooked(&root, move || {
        let _edit = state.jobs.blocking_lock();
        write_tracks(&library, &["GENRE=Edited"]);
        rescan(&state);
    });
    let e = engine(
        addr,
        &token,
        storage,
        Options {
            downloads: 1,
            ..options()
        },
    );
    let r = sync(&e).await;
    assert_eq!(r.outcome, Some(Outcome::Complete), "{r:?}");
    assert_eq!(tree(&root), d.files());
    // And it said so: the next sync has nothing to do.
    assert_eq!(synced(&e).await, (0, 0, 0));
}

// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn a_client_hears_which_files_are_under_way_and_which_failed() {
    use coversync_replica::{Observer, Progress};

    #[derive(Default)]
    struct Heard(Mutex<Vec<Vec<String>>>);
    impl Observer for Heard {
        fn progress(&self, progress: &Progress) {
            self.0.lock().unwrap().push(progress.downloading.clone());
        }
    }

    let d = Daemon::new();
    let (_, token) = d.device(Scope::Sync);
    let addr = ready(&d, &token).await;
    let root = d.dir.join("laptop");
    // A folder is in one file's place, and another takes its time.
    let blocked = "Artist A/Album One/01 - One.flac";
    std::fs::create_dir_all(root.join(blocked).join("mine")).unwrap();
    let storage = Tight::hooked(&root, || std::thread::sleep(Duration::from_secs(3)));
    let e = engine(addr, &token, storage, options());
    let heard = Arc::new(Heard::default());
    let r = e
        .sync(Reason::User, heard.clone(), CancellationToken::new())
        .await
        .unwrap();
    assert_eq!(r.outcome, Some(Outcome::Partial), "{r:?}");
    let failed: Vec<_> = r.failed.iter().map(|f| f.path.as_str()).collect();
    assert_eq!(failed, [blocked], "{r:?}");
    let heard = std::mem::take(&mut *heard.0.lock().unwrap());
    let files = d.files();
    assert!(
        heard.iter().flatten().any(|path| files.contains_key(path)),
        "{heard:?}"
    );
    assert_eq!(heard.last(), Some(&vec![]), "{heard:?}");
}

// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn a_stopped_sync_reports_what_it_finished() {
    let d = Daemon::new();
    let (id, token) = d.device(Scope::Sync);
    let addr = ready(&d, &token).await;
    let root = d.dir.join("laptop");
    // Stopped as its first file is put in place, sooner than its first
    // report is due.
    let cancel = CancellationToken::new();
    let stop = cancel.clone();
    let storage = Tight::hooked(&root, move || stop.cancel());
    let one = Options {
        downloads: 1,
        ..options()
    };
    let e = engine(addr, &token, storage, one);
    let r = e.sync(Reason::User, Arc::new(()), cancel).await.unwrap();
    assert_eq!(r.outcome, Some(Outcome::Cancelled), "{r:?}");
    let there = tree(&root);
    assert!((1..d.files().len()).contains(&there.len()));
    let known = d.state.sync.store.files(id).unwrap().inventory;
    let mut known: Vec<_> = known.keys().collect();
    known.sort();
    assert!(known.into_iter().eq(there.keys()));
    // The next sync brings the rest, and only that.
    let r = sync(&e).await;
    assert_eq!(r.files as usize, d.files().len() - there.len(), "{r:?}");
    assert_eq!(tree(&root), d.files());
}

/// A relay at `at` to the server, which goes away once `cut` is cancelled,
/// with every connection it carries.
async fn relay_until(at: &str, upstream: SocketAddr, cut: CancellationToken) -> SocketAddr {
    let listener = TcpListener::bind(at).await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(cut.clone().run_until_cancelled_owned(async move {
        loop {
            let (mut client, _) = listener.accept().await.unwrap();
            tokio::spawn(cut.clone().run_until_cancelled_owned(async move {
                let mut server = TcpStream::connect(upstream).await.unwrap();
                let _ = tokio::io::copy_bidirectional(&mut client, &mut server).await;
            }));
        }
    }));
    addr
}

// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn what_a_lost_connection_left_unsaid_is_made_up_for() {
    let d = Daemon::new();
    let (id, token) = d.device(Scope::Sync);
    let addr = ready(&d, &token).await;
    let (root, storage) = folder(&d, "laptop");
    let direct = engine(addr, &token, storage, options());
    // The server goes away as the first file is put in place, moved or
    // deleted.
    let cut_sync = async || {
        let cut = CancellationToken::new();
        let relay = relay_until("127.0.0.1:0", addr, cut.clone()).await;
        let storage = Tight::hooked(&root, move || cut.cancel());
        let r = sync(&engine(relay, &token, storage, options())).await;
        assert_eq!(r.outcome, Some(Outcome::Partial), "{r:?}");
        r
    };

    // Files in place that the server never heard of: downloaded once more.
    let r = cut_sync().await;
    assert!(r.files > 0, "{r:?}");
    let r = sync(&direct).await;
    assert_eq!(r.outcome, Some(Outcome::Complete), "{r:?}");
    assert!(r.reconciled.is_none(), "{r:?}");
    assert_eq!(r.files as usize, d.files().len(), "{r:?}");
    assert_eq!(tree(&root), d.files());

    // A delete it never heard of, of an album that's back by the next sync:
    // the album comes back to the folder, too.
    let (album, away) = (d.library.join("Artist B"), d.dir.join("away"));
    std::fs::rename(&album, &away).unwrap();
    d.rescan();
    let r = cut_sync().await;
    assert!(r.deleted > 0, "{r:?}");
    std::fs::rename(&away, &album).unwrap();
    d.rescan();
    let r = sync(&direct).await;
    assert_eq!(r.outcome, Some(Outcome::Complete), "{r:?}");
    assert_eq!(tree(&root), d.files());

    // Moves it never heard of: the folder is checked, not moved again.
    d.settings(
        id,
        DeviceSettings {
            structure: Some("{album}/{title}".into()),
            ..Default::default()
        },
    );
    let r = cut_sync().await;
    assert!(r.moved > 0, "{r:?}");
    let r = sync(&direct).await;
    assert_eq!(r.outcome, Some(Outcome::Complete), "{r:?}");
    assert!(r.reconciled.is_some(), "{r:?}");
    assert_eq!((r.files, r.moved), (0, 0), "{r:?}");
    assert_eq!(folders(&root), ["Album One", "Album Two"]);
    // Settled: nothing to check any more.
    assert!(sync(&direct).await.reconciled.is_none());
}

// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn a_sync_started_while_a_cancelled_one_is_ending_waits_for_it() {
    let d = Daemon::new();
    let (_, token) = d.device(Scope::Sync);
    let addr = ready(&d, &token).await;
    let root = d.dir.join("phone");
    // Cancelled as it puts its first file in place, which then takes a while.
    let cancel = CancellationToken::new();
    let stop = cancel.clone();
    let storage = Tight::hooked(&root, move || {
        stop.cancel();
        std::thread::sleep(Duration::from_secs(1));
    });
    let e = engine(addr, &token, storage, options());
    // As on a phone: whoever waited for the first sync is gone at once.
    tokio::select! {
        _ = e.sync(Reason::User, Arc::new(()), cancel.clone()) => panic!("it ended at once"),
        _ = cancel.cancelled() => {}
    }
    let r = sync(&e).await;
    assert_eq!(r.outcome, Some(Outcome::Complete), "{r:?}");
    assert_eq!(tree(&root), d.files());
}

/// The watch's next reason to sync.
async fn due(w: &mut coversync_replica::Watch) -> Reason {
    loop {
        if let Some(reason) = w.next().await.unwrap() {
            return reason;
        }
    }
}

async fn next(w: &mut coversync_replica::Watch) -> Reason {
    tokio::time::timeout(Duration::from_secs(20), due(w))
        .await
        .expect("the watch speaks up")
}

#[tokio::test]
async fn the_watch_says_when_to_sync() {
    let d = Daemon::new();
    let (id, token) = d.device(Scope::Sync);
    d.auto_sync(id, |_| ());
    let addr = ready(&d, &token).await;
    let (root, storage) = folder(&d, "laptop");
    let e = engine(addr, &token, storage, options());
    let mut w = e.watch();
    // Waking with nothing synced yet: sync.
    assert_eq!(next(&mut w).await, Reason::Wake);
    let r = sync(&e).await;
    w.synced(r.target.as_deref());
    assert_eq!(tree(&root), d.files());
    // The stream's first event tells of what that sync reached.
    let quiet = tokio::time::timeout(Duration::from_millis(1500), due(&mut w)).await;
    assert!(quiet.is_err(), "{quiet:?}");

    // A change in the Library: once it's been quiet a second.
    edit(&d, 1);
    assert_eq!(next(&mut w).await, Reason::Event);
    let r = sync(&e).await;
    assert_eq!(r.files, 1);
    w.synced(r.target.as_deref());

    // Sync now, from Sync setup: at once.
    d.sync_now(id);
    assert_eq!(next(&mut w).await, Reason::User);
    sync(&e).await;
    assert_eq!(w.auto().map(|a| a.quiet_seconds), Some(1));

    // A change heard while a sync runs, which that sync reaches: no second
    // sync for it once the quiet period is over.
    edit(&d, 2);
    let heard = tokio::time::timeout(Duration::from_millis(300), due(&mut w)).await;
    assert!(heard.is_err(), "{heard:?}");
    let r = sync(&e).await;
    assert_eq!(r.files, 1);
    w.synced(r.target.as_deref());
    let again = tokio::time::timeout(Duration::from_millis(1500), due(&mut w)).await;
    assert!(again.is_err(), "{again:?}");

    // Auto sync off: a change waits. Turned back on, it's synced without
    // waiting for the hourly status check.
    d.auto_sync(id, |auto| auto.enabled = false);
    edit(&d, 3);
    let off = tokio::time::timeout(Duration::from_millis(1500), due(&mut w)).await;
    assert!(off.is_err(), "{off:?}");
    d.auto_sync(id, |_| ());
    assert_eq!(next(&mut w).await, Reason::Timer);
    let r = sync(&e).await;
    assert_eq!(r.files, 1);

    // The same device in a new, empty folder, while the server thinks it
    // has everything: waking still syncs, which finds the folder new.
    let (root2, storage2) = folder(&d, "laptop-2");
    let e2 = engine(addr, &token, storage2, options());
    let mut w2 = e2.watch();
    assert_eq!(next(&mut w2).await, Reason::Wake);
    let r = sync(&e2).await;
    assert!(r.reconciled.is_some());
    assert_eq!(tree(&root2), d.files());

    // Another new folder, with auto sync off at waking: no sync then, but
    // the wake's sync is still owed when auto sync is turned on, though the
    // server thinks the device has everything.
    d.auto_sync(id, |auto| auto.enabled = false);
    let (root3, storage3) = folder(&d, "laptop-3");
    let e3 = engine(addr, &token, storage3, options());
    let mut w3 = e3.watch();
    let off = tokio::time::timeout(Duration::from_secs(2), due(&mut w3)).await;
    assert!(off.is_err(), "{off:?}");
    d.auto_sync(id, |_| ());
    assert_eq!(next(&mut w3).await, Reason::Wake);
    sync(&e3).await;
    assert_eq!(tree(&root3), d.files());
}

// Bugs caught: 0, False positives: 1
// (The stopped sync had left nothing but the album the test then removed.)
#[tokio::test]
async fn a_sync_stopped_by_hand_stays_stopped_when_the_events_reconnect() {
    let d = Daemon::new();
    let (id, token) = d.device(Scope::Sync);
    d.auto_sync(id, |_| ());
    let addr = ready(&d, &token).await;
    let cut = CancellationToken::new();
    let relay = relay_until("127.0.0.1:0", addr, cut.clone()).await;
    let (root, _) = folder(&d, "phone");
    let stop = CancellationToken::new();
    let stops = stop.clone();
    let storage = Tight::hooked(&root, move || stops.cancel());
    let one = Options {
        downloads: 1,
        ..options()
    };
    let e = engine(relay, &token, storage, one);
    let mut w = e.watch();
    assert_eq!(next(&mut w).await, Reason::Wake);
    let r = e.sync(Reason::Wake, Arc::new(()), stop).await.unwrap();
    assert_eq!(r.outcome, Some(Outcome::Cancelled), "{r:?}");
    assert!(e.status().await.unwrap().pending.files > 0);
    // What the phone's app does when someone stopped it.
    w.synced(r.target.as_deref());

    let quiet = tokio::time::timeout(Duration::from_millis(1500), due(&mut w)).await;
    assert!(quiet.is_err(), "{quiet:?}");
    // The network goes and comes back. Other settings show that the watch
    // has read the status since.
    cut.cancel();
    tokio::time::sleep(Duration::from_millis(200)).await;
    d.auto_sync(id, |auto| auto.quiet_seconds = 0);
    relay_until(&relay.to_string(), addr, CancellationToken::new()).await;
    let quiet = tokio::time::timeout(Duration::from_secs(4), due(&mut w)).await;
    assert!(quiet.is_err(), "{quiet:?}");
    assert_eq!(w.auto().map(|a| a.quiet_seconds), Some(0));

    // The next change starts one.
    edit(&d, 1);
    assert_eq!(next(&mut w).await, Reason::Event);
    sync(&e).await;
    assert_eq!(tree(&root), d.files());
}

// Bugs caught: 0, False positives: 1
#[tokio::test]
async fn a_sync_that_never_finished_has_its_folder_checked() {
    let d = Daemon::new();
    let (_, token) = d.device(Scope::Sync);
    covers_made(&d, &token).await;
    let (root, e) = engine_in(&d, &token, "laptop").await;
    assert!(sync(&e).await.reconciled.is_some());
    assert!(sync(&e).await.reconciled.is_none());
    let note = root.join(".coversync-replica/dirty");
    assert!(!note.exists());

    // A crash, or the power cut, mid-sync leaves its note: the next sync
    // checks the folder, whose changes the server may not have heard of.
    std::fs::write(&note, b"").unwrap();
    let r = sync(&e).await;
    assert!(r.reconciled.is_some(), "{r:?}");
    assert!(!note.exists());

    // Cancelled, a sync still ends: nothing to check after it.
    let cancel = CancellationToken::new();
    cancel.cancel();
    let cancelled = e.sync(Reason::User, Arc::new(()), cancel).await;
    assert!(matches!(cancelled, Err(Error::Cancelled)), "{cancelled:?}");
    assert!(!note.exists());
    assert!(sync(&e).await.reconciled.is_none());

    // Of an earlier version (up to 0.2.3) that told the server everything:
    // nothing to check.
    let facts = root.join(".coversync-replica/facts");
    std::fs::write(&facts, b"").unwrap();
    assert!(sync(&e).await.reconciled.is_none());
    assert!(!facts.exists());

    // What such a version did and couldn't tell the server: checked too.
    std::fs::write(&facts, b"{}\n").unwrap();
    // Cancelled before its check could happen, the sync still owes it: the
    // note stays, and the next sync checks.
    let cancel = CancellationToken::new();
    cancel.cancel();
    assert!(e.sync(Reason::User, Arc::new(()), cancel).await.is_err());
    assert!(note.exists());
    assert!(sync(&e).await.reconciled.is_some());
    assert!(!note.exists());
    assert!(sync(&e).await.reconciled.is_none());
}

// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn the_marker_is_on_disk_when_a_client_is_told_and_before_the_plan() {
    use coversync_replica::{Observer, Phase};

    struct Heard {
        marker: std::path::PathBuf,
        phases: std::sync::Mutex<Vec<(&'static str, bool)>>,
    }
    impl Observer for Heard {
        fn phase(&self, phase: Phase) {
            let name = match phase {
                Phase::Marked => "marked",
                Phase::Planned { .. } => "planned",
                _ => return,
            };
            let there = self.marker.exists();
            self.phases.lock().unwrap().push((name, there));
        }
    }

    let d = Daemon::new();
    let (_, token) = d.device(Scope::Sync);
    covers_made(&d, &token).await;
    let (root, e) = engine_in(&d, &token, "laptop").await;
    let run = async || {
        let heard = Arc::new(Heard {
            marker: root.join(".coversync-replica/device.json"),
            phases: Default::default(),
        });
        let done = e.sync(Reason::User, heard.clone(), CancellationToken::new());
        done.await.unwrap();
        std::mem::take(&mut *heard.phases.lock().unwrap())
    };
    assert_eq!(run().await[..2], [("marked", true), ("planned", true)]);
    // The folder has it already: nothing to tell.
    assert_eq!(run().await, [("planned", true)]);
}

// A sync tells which version of the app runs it, so that Sync setup shows
// the current one after an update, not the one the device paired with.
// Bugs caught: 0, False positives: 0
#[tokio::test]
async fn a_sync_notes_the_apps_version() {
    let d = Daemon::new();
    let (id, token) = d.device(Scope::Sync);
    let addr = serve(&d).await;
    let (_, storage) = folder(&d, "laptop");
    let client = Client {
        platform: "linux".into(),
        version: "9.8.7".into(),
    };
    let e = engine(
        addr,
        &token,
        storage,
        Options {
            client,
            ..options()
        },
    );
    sync(&e).await;
    // Written in the background.
    for _ in 0..250 {
        let device = d.state.auth.store.device_info(id).unwrap().unwrap();
        if device.last_seen_at.is_some() {
            assert_eq!(device.app_version.as_deref(), Some("9.8.7"));
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("the token's use wasn't noted");
}

#[tokio::test]
async fn old_partial_files_give_their_room_back() {
    let d = Daemon::new();
    let (_, token) = d.device(Scope::Sync);
    let addr = ready(&d, &token).await;
    let files: u64 = d.files().values().map(|v| v.len() as u64).sum();
    let reserve = coversync_protocol::RESERVE_BYTES;
    let root = d.dir.join("small");
    // Left by earlier syncs: half of a file still to come, and a whole file
    // of content that has since left the Library, which fill the room the
    // rest needs.
    let path = "Artist A/Album One/01 - One.flac";
    let data = std::fs::read(d.library.join(path)).unwrap();
    let hash = blake3::hash(&data).to_hex().to_string();
    let partials = root.join(".coversync-replica/partial");
    std::fs::create_dir_all(&partials).unwrap();
    let half = &data[..data.len() / 2];
    let resumable = format!("{hash}-{}", &blake3::hash(path.as_bytes()).to_hex()[..16]);
    std::fs::write(partials.join(resumable), half).unwrap();
    // Big enough that the room it takes must be freed mid-sync.
    let old = vec![7; 40 << 20];
    let obsolete = format!("{}-0000000000000000", "0".repeat(64));
    let used = (half.len() + old.len()) as u64;
    std::fs::write(partials.join(obsolete), old).unwrap();
    let room = reserve + files + 20_000;
    let small = Tight::new(&root, room);
    assert_eq!(small.free_bytes().unwrap(), Some(room - used));
    let e = engine(addr, &token, Arc::new(small), options());
    let r = sync(&e).await;
    assert_eq!(r.outcome, Some(Outcome::Complete), "{r:?}");
    assert_eq!(tree(&root), d.files());
    assert_eq!(std::fs::read_dir(&partials).unwrap().count(), 0);
}
