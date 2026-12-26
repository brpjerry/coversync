//! coversyncd: indexes a music library and serves the coversync web UI.

// A save moves Library files with Linux's own calls (see `relocate`).
#[cfg(not(target_os = "linux"))]
compile_error!("coversyncd runs on Linux");

mod api;
mod auth;
mod events;
mod mcp;
mod ops;
mod suggest;
mod sync;
mod trash;
mod uploads;
mod web;

use axum::serve::ListenerExt;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::Duration;

use anyhow::Context;
use axum::Router;
use clap::{Parser, Subcommand};
use coversync_core::cover::CoverCache;
use coversync_core::inbox::resolved;
use coversync_core::lookups::{self, LookupCache};
use coversync_core::scan::{self, Progress};
use coversync_core::upload::Uploads;
use coversync_core::{Collection, Library, ScanProgress};
use tokio::sync::Mutex;
use tower_http::trace::TraceLayer;
use tracing_subscriber::EnvFilter;

#[derive(Parser, Debug)]
#[command(version, about)]
struct Args {
    #[command(subcommand)]
    command: Option<Command>,
    /// Default Inbox folder to use until one is configured in Inbox setup.
    #[arg(long, alias = "library")]
    inbox: Option<PathBuf>,
    /// Address to listen on.
    #[arg(long, default_value = "127.0.0.1:8770")]
    listen: SocketAddr,
    /// Directory for the Inbox database and application settings
    /// (default: $XDG_STATE_HOME/coversync). The Library stores its database
    /// inside the Library folder.
    #[arg(long, global = true)]
    state_dir: Option<PathBuf>,
    /// Directory for cover thumbnails, MusicBrainz cover art, files made for
    /// devices (such as Opus copies), and cached AcoustID/MusicBrainz lookups
    /// (default: $XDG_CACHE_HOME/coversync).
    #[arg(long)]
    cache_dir: Option<PathBuf>,
}

#[derive(Subcommand, Debug)]
enum Command {
    /// Set or reset the password for the web UI and API.
    ///
    /// Prompts on a terminal, or reads a single line from standard input.
    /// Pass the service's --state-dir if customized; safe to run while
    /// coversyncd is running. Existing browser sessions are signed out, while
    /// paired apps keep their tokens.
    SetPassword,
}

pub struct AppState {
    pub lib: Library,
    pub covers: CoverCache,
    /// MusicBrainz's cover images, downloaded for suggestions.
    pub mb_art: PathBuf,
    /// AcoustID's and MusicBrainz's answers, so lookups aren't made twice.
    pub lookups: LookupCache,
    pub progress: Progress,
    pub hashes: coversync_core::hashes::Progress,
    pub hash_jobs: Mutex<()>,
    pub hash_pending: AtomicBool,
    pub closing: AtomicBool,
    /// Serializes everything that writes tracks or changes which are
    /// shown: scans, tag writes, imports, setup saves (which can switch the
    /// Library or Inbox folder) and showing hidden Inbox files again.
    pub jobs: Mutex<()>,
    /// Held to write an album's files and index them (a tag save), and to
    /// read them for the tag editor, so the editor never reads files a save
    /// has written before their album's version says so. Not `jobs`: a scan
    /// holds that for long, and only indexes.
    pub tag_files: RwLock<()>,
    /// Held while a save moves Library files and indexes them where they
    /// went (or files are put back): a stream finds its track's file and
    /// opens it under a read, so it never opens a path another track's
    /// file has taken, or one emptied for a moment. Not `tag_files`, so
    /// playback goes on while a save writes tags.
    pub moving: tokio::sync::RwLock<()>,
    /// A scan is waiting for `jobs`; scans asked for meanwhile join it.
    pub rescan: AtomicBool,
    /// Smart suggestion lookups, by album.
    pub identify: suggest::Jobs,
    /// The password, sessions and app tokens.
    pub auth: auth::Auth,
    /// Uploads under way into the Inbox.
    pub uploads: Uploads,
    /// Change notices for clients listening on `/api/events`.
    pub events: events::Events,
    /// Each device's Library paths, as last worked out.
    pub device_paths: coversync_core::sync::PathCache,
    /// Devices' syncs: their targets, inventories and sessions.
    pub sync: sync::SyncState,
}

impl AppState {
    /// The folders to index, from the Inbox and Library settings.
    pub fn roots(&self) -> coversync_core::Result<Vec<(PathBuf, Collection)>> {
        let setup = self.lib.inbox_setup()?;
        let library = self.lib.library_setup()?.folder;
        Ok(index_roots(setup.folder, setup.uploads, library))
    }
}

/// The folders to index: the Inbox and Library folders that are there, and
/// an uploads folder outside the Inbox folder, indexed as part of the Inbox
/// (one inside it is anyway). One that's there but can't be looked at is
/// among them, for the scan to report and keep what it knows of it. All
/// have their links resolved, as the paths in the index do.
fn index_roots(
    inbox: Option<String>,
    uploads: Option<String>,
    library: Option<String>,
) -> Vec<(PathBuf, Collection)> {
    let mut roots: Vec<_> = [(inbox, Collection::Inbox), (library, Collection::Library)]
        .into_iter()
        .filter_map(|(folder, c)| {
            let path = PathBuf::from(folder?);
            match path.canonicalize() {
                Ok(p) => Some((p, c)),
                Err(e) if !scan::is_gone(&e) => Some((resolved(&path), c)),
                Err(e) => {
                    // A library folder is created on first import.
                    if c == Collection::Inbox {
                        tracing::warn!(path = %path.display(), "Inbox folder unavailable: {e}");
                    }
                    None
                }
            }
        })
        .collect();
    // Created by the first upload, so it may not exist yet; and the Inbox
    // and Library folders may not be there either.
    let uploads = uploads
        .map(PathBuf::from)
        .and_then(|u| match u.canonicalize() {
            Ok(p) => Some(p),
            Err(e) => (!scan::is_gone(&e)).then(|| resolved(&u)),
        });
    if let Some(uploads) = uploads
        && !roots.iter().any(|(r, _)| uploads.starts_with(r))
    {
        roots.push((uploads, Collection::Inbox));
    }
    roots
}

pub type Shared = Arc<AppState>;

/// The API, the login routes and the UI, behind the login guard.
fn app(state: Shared) -> Router {
    api::router()
        .merge(mcp::router(state.clone()))
        .merge(uploads::router())
        .merge(sync::router())
        .merge(auth::router())
        .merge(web::router())
        // Every /api route but the few auth::router opens needs a login.
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            auth::guard,
        ))
        // Before the guard: another site's page can't act with the cookie.
        .layer(axum::middleware::from_fn(auth::refuse_cross_site))
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

fn xdg(var: &str, fallback: &str) -> PathBuf {
    std::env::var_os(var)
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(fallback)))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("coversync")
}

/// Run a full scan on a blocking thread, once whatever holds `jobs` (a
/// scan, import, tag write, setup save or unhide) is done: the scan
/// waits its turn for the lock, so none asked for is lost. Scans asked for
/// while one waits join it; one asked for while a scan runs runs after it,
/// as the files may have changed since it read them.
pub fn spawn_scan(state: Shared) {
    if state.rescan.swap(true, Ordering::SeqCst) {
        return;
    }
    tokio::spawn(async move {
        let _guard = state.jobs.lock().await;
        // From here on, a scan asked for waits for this one.
        state.rescan.store(false, Ordering::SeqCst);
        let reporting = tokio::spawn(events::report_scan(state.clone()));
        let s = state.clone();
        let result = tokio::task::spawn_blocking(move || {
            // The Library folder may have appeared (or gone) since the last scan.
            s.lib.refresh_library()?;
            // Files a save moved and never indexed (coversyncd stopped
            // meanwhile, say) go back to where the index has them, before
            // the scan would miss them under the names they waited under.
            // Any not back would be forgotten (their ids, dates and history
            // with them), so then there's no scan until they are.
            // (Nor while the tag editor reads a file there.)
            let files = s.tag_files.write().unwrap_or_else(|e| e.into_inner());
            let moving = s.moving.blocking_write();
            let recovered = coversync_core::relocate::recover(&s.lib)?;
            drop(moving);
            drop(files);
            if recovered.stuck > 0 {
                return Err(coversync_core::Error::Invalid(format!(
                    "{} moved files couldn't be restored to their indexed paths; scanning paused until resolved",
                    recovered.stuck
                )));
            }
            scan::scan(&s.lib, &s.covers, &s.roots()?, &s.progress)
        })
        .await;
        let finished = matches!(result, Ok(Ok(())));
        match result {
            Ok(Ok(())) => tracing::info!("scan finished"),
            Ok(Err(e)) => tracing::error!("scan failed: {e}"),
            Err(e) => tracing::error!("scan panicked: {e}"),
        }
        reporting.abort();
        // Once it has stopped, no `scan` notice can follow `scan_finished`.
        let _ = reporting.await;
        let progress = {
            let mut p = state.progress.write().unwrap_or_else(|e| e.into_inner());
            p.running = false;
            // One that didn't finish (or start: see recovery above) has no
            // count of its own to give.
            if !finished {
                p.phase = "failed".into();
            }
            p.clone()
        };
        state.events.publish(events::Notice::ScanFinished(progress));
        spawn_hashes(state.clone());
        release_memory();
    });
}

/// Hashing has its own queue, independent of scans and interactive writes.
/// A request during a pass queues another pass; later requests join that one.
pub fn spawn_hashes(state: Shared) {
    queue_hashes(state, |state| async move {
        let s = state.clone();
        match tokio::task::spawn_blocking(move || {
            coversync_core::hashes::run_cancellable(&s.lib, &s.hashes, &s.closing)
        })
        .await
        {
            Ok(Ok(())) => {}
            Ok(Err(e)) => tracing::error!("hash pass failed: {e}"),
            Err(e) => tracing::error!("hash pass panicked: {e}"),
        }
    });
}

/// Keep scheduling separate from file I/O, so a pass remains serialized even
/// when its caller leaves, and requests during it queue one subsequent pass.
fn queue_hashes<F, Work>(state: Shared, pass: F)
where
    F: FnOnce(Shared) -> Work + Send + 'static,
    Work: std::future::Future<Output = ()> + Send,
{
    if state.closing.load(Ordering::Relaxed) || state.hash_pending.swap(true, Ordering::SeqCst) {
        return;
    }
    tokio::spawn(async move {
        let _guard = state.hash_jobs.lock().await;
        state.hash_pending.store(false, Ordering::SeqCst);
        pass(state.clone()).await;
        state
            .hashes
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .running = false;
    });
}

/// Keep glibc from holding on to a full scan's peak. Its adaptive mmap
/// threshold otherwise moves multi-megabyte cover decode buffers into
/// per-thread arenas, whose free space `malloc_trim` cannot release.
fn tune_allocator() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: mallopt only adjusts allocator parameters; called before any threads start.
    unsafe {
        libc::mallopt(libc::M_MMAP_THRESHOLD, 256 * 1024);
    }
}

/// Return freed heap pages to the OS after a scan or write.
pub fn release_memory() {
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    // SAFETY: malloc_trim only releases free heap pages; it has no preconditions.
    unsafe {
        libc::malloc_trim(0);
    }
}

fn main() -> anyhow::Result<()> {
    tune_allocator();
    tokio::runtime::Runtime::new()?.block_on(run())
}

async fn run() -> anyhow::Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "info,tower_http=warn,lofty=error".into()),
        )
        .init();
    let args = Args::parse();

    let state_dir = args
        .state_dir
        .unwrap_or_else(|| xdg("XDG_STATE_HOME", ".local/state"));
    if let Some(Command::SetPassword) = args.command {
        return auth::set_password(&state_dir);
    }
    let cache_dir = args
        .cache_dir
        .unwrap_or_else(|| xdg("XDG_CACHE_HOME", ".cache"));
    let lib = Library::open_in(&state_dir)?;
    // The command-line folder only seeds the setting; Inbox setup owns it after.
    if let Some(inbox) = &args.inbox {
        let mut setup = lib.inbox_setup()?;
        if setup.folder.is_none() {
            let path = inbox
                .canonicalize()
                .with_context(|| format!("inbox {}", inbox.display()))?;
            setup.folder = Some(path.display().to_string());
            lib.set_inbox_setup(setup)?;
        }
    }
    let covers = CoverCache::new(cache_dir.join("covers"))?;
    let auth = auth::Auth::open(&state_dir)?;
    let sync = sync::SyncState::open(&state_dir, &cache_dir)?;

    let state = Arc::new(AppState {
        lib,
        covers,
        mb_art: cache_dir.join("musicbrainz"),
        lookups: LookupCache::open_or_memory(&cache_dir.join(lookups::FILE)),
        progress: Arc::new(RwLock::new(ScanProgress::default())),
        hashes: Default::default(),
        hash_jobs: Mutex::new(()),
        hash_pending: AtomicBool::new(false),
        closing: AtomicBool::new(false),
        jobs: Mutex::new(()),
        tag_files: RwLock::new(()),
        moving: tokio::sync::RwLock::new(()),
        rescan: AtomicBool::new(false),
        identify: suggest::Jobs::default(),
        auth,
        uploads: Uploads::default(),
        events: events::Events::default(),
        device_paths: Default::default(),
        sync,
    });
    tracing::info!(roots = ?state.roots()?, "starting");
    uploads::follow_folder(&state);
    sync::spawn_watcher(state.clone());
    spawn_scan(state.clone());
    tokio::spawn(uploads::housekeeping(state.clone()));
    tokio::spawn(trash::housekeeping(state.clone()));

    let listener = tokio::net::TcpListener::bind(args.listen).await?;
    tracing::info!("listening on http://{}", args.listen);
    serve(state, listener, async {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("SIGTERM handler");
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {}
            _ = term.recv() => {}
        }
    })
    .await
}

/// How long responses still open get to finish once the server stops.
const STOP_WAIT: Duration = Duration::from_secs(5);

/// Serve the API and the UI until `stop`.
async fn serve(
    state: Shared,
    listener: tokio::net::TcpListener,
    stop: impl Future<Output = ()> + Send + 'static,
) -> anyhow::Result<()> {
    let app = app(state.clone()).into_make_service_with_connect_info::<SocketAddr>();
    // Without TCP_NODELAY, a reply written in parts (a streamed body after
    // its head) waits for the client's delayed ACK: 40 ms a request, which
    // capped syncs of small files at about 25 a second per download.
    let listener = listener.tap_io(|tcp| {
        if let Err(e) = tcp.set_nodelay(true) {
            tracing::debug!("couldn't set TCP_NODELAY: {e}");
        }
    });
    let mut stopping = state.events.closed();
    let closing = state.clone();
    let serving = axum::serve(listener, app).with_graceful_shutdown(async move {
        stop.await;
        closing.closing.store(true, Ordering::Relaxed);
        closing.events.close();
    });
    tokio::select! {
        served = serving.into_future() => served?,
        // A paused player keeps its track's stream open for as long as it
        // likes. Work on files isn't cut: the runtime waits for what has
        // begun before the process ends.
        _ = async {
            let _ = stopping.wait_for(|closed| *closed).await;
            tokio::time::sleep(STOP_WAIT).await;
        } => {}
    }
    // Where uploads got to, so they carry on from there.
    tokio::task::spawn_blocking(move || state.uploads.save()).await?;
    Ok(())
}

/// A daemon's state in a scratch directory, for tests of the whole app.
#[cfg(test)]
pub(crate) fn test_state(dir: &std::path::Path) -> Shared {
    let state_dir = dir.join("state");
    Arc::new(AppState {
        lib: Library::open_in(&state_dir).unwrap(),
        covers: CoverCache::new(dir.join("covers")).unwrap(),
        mb_art: dir.join("musicbrainz"),
        lookups: LookupCache::open_or_memory(&dir.join(lookups::FILE)),
        progress: Arc::new(RwLock::new(ScanProgress::default())),
        hashes: Default::default(),
        hash_jobs: Mutex::new(()),
        hash_pending: AtomicBool::new(false),
        closing: AtomicBool::new(false),
        jobs: Mutex::new(()),
        tag_files: RwLock::new(()),
        moving: tokio::sync::RwLock::new(()),
        rescan: AtomicBool::new(false),
        identify: suggest::Jobs::default(),
        auth: auth::Auth::open(&state_dir).unwrap(),
        uploads: Uploads::default(),
        events: events::Events::default(),
        device_paths: Default::default(),
        sync: sync::SyncState::open(&state_dir, &dir.join("cache")).unwrap(),
    })
}

/// Index the Inbox and the Library as they are now, for tests.
#[cfg(test)]
pub(crate) fn scan_now(state: &AppState) {
    scan::scan(
        &state.lib,
        &state.covers,
        &state.roots().unwrap(),
        &state.progress,
    )
    .unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A daemon with one track of `audio` bytes in its Inbox, indexed.
    fn with_track(name: &str, audio: usize) -> (PathBuf, Shared) {
        let dir = std::env::temp_dir().join(format!("coversyncd-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Inbox/Album")).unwrap();
        // An untagged FLAC: STREAMINFO, then zeros standing for the audio.
        let mut flac = b"fLaC\x80\0\0\x22\x10\0\x10\0\0\0\0\0\0\0".to_vec();
        let packed: u64 = (44100 << 44) | (1 << 41) | (15 << 36);
        flac.extend(packed.to_be_bytes());
        flac.resize(flac.len() + 16 + audio, 0);
        std::fs::write(dir.join("Inbox/Album/01.flac"), flac).unwrap();
        let state = test_state(&dir);
        let mut setup = state.lib.inbox_setup().unwrap();
        setup.folder = Some(dir.join("Inbox").display().to_string());
        state.lib.set_inbox_setup(setup).unwrap();
        scan_now(&state);
        (dir, state)
    }

    // Bugs caught: 0, False positives: 0
    #[tokio::test]
    async fn settings_that_cant_be_read_forget_nothing() {
        let (dir, state) = with_track("unreadable", 0);
        uploads::follow_folder(&state);
        let new = serde_json::json!({ "files": [{ "path": "02.flac", "size": 9 }] });
        state
            .uploads
            .start(serde_json::from_value(new).unwrap())
            .unwrap();
        rusqlite::Connection::open(dir.join("state").join(coversync_core::db::LOCAL_DB))
            .unwrap()
            .execute(
                "UPDATE settings SET value = x'00' WHERE key = 'inbox_setup'",
                [],
            )
            .unwrap();
        assert!(state.lib.inbox_setup().is_err());

        let mut heard = state.events.subscribe();
        spawn_scan(state.clone());
        let ended = loop {
            let notice = tokio::time::timeout(Duration::from_secs(10), heard.recv())
                .await
                .expect("the scan ends")
                .unwrap();
            if let events::Notice::ScanFinished(progress) = notice {
                break progress;
            }
        };
        assert_eq!(ended.phase, "failed");
        assert_eq!(state.lib.file_stats().unwrap().len(), 1);
        uploads::follow_folder(&state);
        assert_eq!(state.uploads.list().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // Bugs caught: 0, False positives: 0
    #[tokio::test]
    async fn a_stop_doesnt_wait_for_a_paused_player() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        // More than the connection's buffers hold.
        let (dir, state) = with_track("stop", 32 << 20);
        let (_, token) = state
            .auth
            .store()
            .add_device("Player", auth::store::Scope::Manage, 0)
            .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (stop, stopping) = tokio::sync::oneshot::channel::<()>();
        let served = tokio::spawn(serve(state, listener, async {
            stopping.await.unwrap();
        }));
        let mut player = tokio::net::TcpStream::connect(addr).await.unwrap();
        let play = format!(
            "GET /api/tracks/1/stream HTTP/1.1\r\nHost: test\r\nAuthorization: Bearer {token}\r\n\r\n"
        );
        player.write_all(play.as_bytes()).await.unwrap();
        let mut head = [0; 12];
        player.read_exact(&mut head).await.unwrap();
        assert_eq!(&head, b"HTTP/1.1 200");
        stop.send(()).unwrap();
        tokio::time::timeout(Duration::from_secs(8), served)
            .await
            .expect("the server stops")
            .unwrap()
            .unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn no_scan_progress_follows_the_end_of_a_scan() {
        let dir = std::env::temp_dir().join(format!("coversyncd-scan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("inbox")).unwrap();
        let state = test_state(&dir);
        let mut setup = state.lib.inbox_setup().unwrap();
        setup.folder = Some(dir.join("inbox").display().to_string());
        state.lib.set_inbox_setup(setup).unwrap();
        let mut heard = state.events.subscribe();
        for _ in 0..3 {
            spawn_scan(state.clone());
            loop {
                let notice = tokio::time::timeout(std::time::Duration::from_secs(10), heard.recv())
                    .await
                    .expect("the scan ends")
                    .unwrap();
                if matches!(notice, events::Notice::ScanFinished(_)) {
                    break;
                }
            }
            // Past the reporter's next tick: nothing more comes.
            tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
            assert!(heard.try_recv().is_err());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_uploads_folder_alone_is_indexed() {
        let dir = std::env::temp_dir().join(format!("coversyncd-roots-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("Uploads")).unwrap();
        let dir = dir.canonicalize().unwrap();
        let s = |p: &str| Some(dir.join(p).display().to_string());
        // The Inbox disk isn't mounted, and nothing was imported yet.
        assert_eq!(
            index_roots(s("Inbox"), s("Uploads"), s("Library")),
            [(dir.join("Uploads"), Collection::Inbox)]
        );
        assert_eq!(
            index_roots(None, s("Uploads"), None),
            [(dir.join("Uploads"), Collection::Inbox)]
        );
        std::fs::create_dir_all(dir.join("Inbox/Uploads")).unwrap();
        std::fs::create_dir_all(dir.join("Library")).unwrap();
        assert_eq!(
            index_roots(s("Inbox"), s("Uploads"), s("Library")),
            [
                (dir.join("Inbox"), Collection::Inbox),
                (dir.join("Library"), Collection::Library),
                (dir.join("Uploads"), Collection::Inbox),
            ]
        );
        // One inside the Inbox folder is indexed with it.
        assert_eq!(index_roots(s("Inbox"), s("Inbox/Uploads"), None).len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    // Bugs caught: 0, False positives: 0
    #[cfg(unix)]
    #[test]
    fn a_folder_that_cant_be_looked_at_is_still_scanned() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("coversyncd-shut-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let shut = dir.join("shut");
        for sub in ["Inbox", "Uploads"] {
            std::fs::create_dir_all(shut.join(sub)).unwrap();
        }
        let mode = |m| std::fs::set_permissions(&shut, std::fs::Permissions::from_mode(m)).unwrap();
        // Configured through a link, while the index has the real paths.
        let link = dir.join("link");
        std::os::unix::fs::symlink(&shut, &link).unwrap();
        let shut = shut.canonicalize().unwrap();
        let s = |p: &str| Some(link.join(p).display().to_string());
        mode(0o000);
        // Root looks at it all the same.
        let locked = std::fs::read_dir(&shut).is_err();
        let roots = index_roots(s("Inbox"), s("Uploads"), None);
        mode(0o755);
        // The scan reports them, and keeps what's indexed there: one left
        // out would be forgotten.
        if locked {
            assert_eq!(
                roots,
                [
                    (shut.join("Inbox"), Collection::Inbox),
                    (shut.join("Uploads"), Collection::Inbox),
                ]
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
