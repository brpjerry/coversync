//! What the Android app (`apps/android`) uses of the Rust code: pairing, the
//! sync engine on a folder of shared storage, and the proxy its WebView loads
//! the server's web UI from. UniFFI writes the Kotlin side. A panic in here reaches Kotlin as an exception.
//!
//! The app calls [`android::init`] first, once: checking certificates goes
//! through Android, so whatever the app trusts, a server's private CA the
//! user installed included, is trusted here.
//!
//! File data never crosses into Kotlin: the engine writes to the folder by
//! its path ([`FsStorage`]), which takes Android's "All files access".

#[cfg(target_os = "android")]
mod android;

use std::path::Path;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use coversync_proxy::{AboutApp, Proxy, Upstream};
use coversync_replica::{
    Again, CancellationToken, Client, Engine, FsStorage, Options, Server, StatusCheck, Tls, Token,
    WatchOptions,
};
use tokio::runtime::Runtime;
use tokio::sync::Mutex;
use tokio::task::JoinSet;

uniffi::setup_scaffolding!();

/// How long the server gets to answer a pairing.
const PAIR_TIMEOUT: Duration = Duration::from_secs(20);

/// The engine's threads. UniFFI's own runtime has a single one, which
/// downloads that overlap would share.
fn runtime() -> &'static Runtime {
    static RUNTIME: OnceLock<Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .thread_name("coversync")
            .enable_all()
            .build()
            .expect("threads for the sync engine")
    })
}

/// Runs `work` on the engine's threads, and passes a panic on. The work ends
/// when this is dropped, as it is once Kotlin cancels its coroutine.
async fn on_runtime<T: Send + 'static>(work: impl Future<Output = T> + Send + 'static) -> T {
    let mut task = JoinSet::new();
    task.spawn_on(work, runtime().handle());
    match task.join_next().await.expect("a task was just spawned") {
        Ok(done) => done,
        Err(e) => std::panic::resume_unwind(e.into_panic()),
    }
}

/// A pairing that worked.
#[derive(uniffi::Record)]
pub struct Paired {
    /// The server's address, in the form to keep.
    pub server: String,
    /// The name this device was given in Add device.
    pub name: String,
    /// Whether the token opens the whole API rather than syncing only.
    pub manages: bool,
    /// A secret: kept encrypted, never logged.
    pub token: String,
}

/// Why a pairing didn't work, in words for people.
#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum PairError {
    #[error("{reason}")]
    Failed {
        reason: String,
        /// The error underneath, when it adds something.
        detail: Option<String>,
    },
}

/// What the QR code in Add device says. It can come from anywhere, so the app
/// names the server and asks before it pairs.
#[derive(uniffi::Record)]
pub struct PairLink {
    /// The server's address, as the link gives it: not checked yet.
    pub server: String,
    pub code: String,
}

/// `None` for anything but a pairing link.
#[uniffi::export]
pub fn read_pair_link(link: String) -> Option<PairLink> {
    let coversync_proxy::PairLink { server, code } = coversync_proxy::PairLink::parse(&link)?;
    Some(PairLink { server, code })
}

/// Trades a code from the server's Add device for this device's own token.
#[uniffi::export]
pub async fn pair(
    server: String,
    code: String,
    device: String,
    app_version: String,
) -> Result<Paired, PairError> {
    let upstream = Upstream::parse(&server).map_err(|e| PairError::Failed {
        reason: e.to_string(),
        detail: None,
    })?;
    let about = AboutApp {
        platform: "android".into(),
        app_version,
        hostname: device,
    };
    on_runtime(async move {
        let paired = coversync_proxy::pair(&upstream, &code, &about, PAIR_TIMEOUT)
            .await
            .map_err(|e| PairError::Failed {
                reason: e.message,
                detail: e.detail,
            })?;
        Ok(Paired {
            server: upstream.url(),
            name: paired.name,
            manages: paired.manages,
            token: paired.token.expose().to_owned(),
        })
    })
    .await
}

/// Why a sync, or a look at the status, didn't work.
#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum SyncError {
    /// The token was revoked or the device removed: pair again.
    #[error("The server no longer accepts this device.")]
    Unauthorized,
    #[error("Stopped.")]
    Stopped,
    /// Worth trying again later: the network, or the server away or busy.
    #[error("{reason}")]
    Away { reason: String },
    /// The folder, or something else that trying again won't mend.
    #[error("{reason}")]
    Failed { reason: String },
}

impl From<coversync_replica::Error> for SyncError {
    fn from(e: coversync_replica::Error) -> Self {
        use coversync_replica::Error;
        match e {
            Error::Unauthorized => Self::Unauthorized,
            Error::Cancelled => Self::Stopped,
            e if e.is_transient() => Self::Away {
                reason: e.to_string(),
            },
            e => Self::Failed {
                reason: e.to_string(),
            },
        }
    }
}

/// What starts a sync. The server shows it in Sync setup.
#[derive(Clone, Copy, uniffi::Enum)]
pub enum Reason {
    User,
    /// The server told of a change.
    Event,
    /// A periodic check found something to sync.
    Timer,
    /// The app was opened.
    Wake,
}

impl From<coversync_replica::Reason> for Reason {
    fn from(reason: coversync_replica::Reason) -> Self {
        use coversync_replica::Reason;
        match reason {
            Reason::User => Self::User,
            Reason::Event => Self::Event,
            Reason::Wake => Self::Wake,
            Reason::Timer | Reason::Other => Self::Timer,
        }
    }
}

impl From<Reason> for coversync_replica::Reason {
    fn from(reason: Reason) -> Self {
        match reason {
            Reason::User => Self::User,
            Reason::Event => Self::Event,
            Reason::Timer => Self::Timer,
            Reason::Wake => Self::Wake,
        }
    }
}

/// How a sync ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, uniffi::Enum)]
pub enum Outcome {
    Complete,
    /// Work is left: no room, or the network went.
    Partial,
    Stopped,
    Failed,
}

impl From<coversync_replica::Outcome> for Outcome {
    fn from(outcome: coversync_replica::Outcome) -> Self {
        use coversync_replica::Outcome;
        match outcome {
            Outcome::Complete => Self::Complete,
            Outcome::Partial => Self::Partial,
            Outcome::Cancelled => Self::Stopped,
            Outcome::Failed => Self::Failed,
        }
    }
}

/// Whether there's anything to sync, and when this device may do it by
/// itself (its settings in Sync setup on the server).
#[derive(uniffi::Record)]
pub struct Status {
    pub pending_files: u64,
    pub pending_bytes: u64,
    /// Files the server is still making or hashing.
    pub preparing: u64,
    /// Someone chose Sync now in Sync setup.
    pub requested: bool,
    /// When the Library last changed, in seconds since 1970.
    pub changed_at: Option<i64>,
    pub auto_enabled: bool,
    pub quiet_seconds: u32,
    pub unmetered_only: bool,
    pub charging_only: bool,
    /// When the last sync ended, in seconds since 1970, and how.
    pub last_at: Option<i64>,
    pub last_outcome: Option<Outcome>,
}

/// Where a sync has got to.
#[derive(uniffi::Enum)]
pub enum Phase {
    Starting,
    /// Looking through a folder the server doesn't know yet.
    Checking,
    /// The server's plan is in.
    Planned {
        files: u64,
        bytes: u64,
        moves: u64,
        deletes: u64,
    },
    Downloading,
    Ending,
}

#[derive(uniffi::Record)]
pub struct Progress {
    pub files: u64,
    pub files_total: u64,
    pub bytes: u64,
    pub bytes_total: u64,
    /// Bytes a second, lately.
    pub rate: u64,
    /// The paths of the files being downloaded, in the order they started.
    pub downloading: Vec<String>,
}

/// Hears about a sync, on the engine's threads and a few times a second at
/// most: keep it quick.
#[uniffi::export(with_foreign)]
pub trait SyncListener: Send + Sync {
    fn phase(&self, phase: Phase);
    fn progress(&self, progress: Progress);
}

struct Listening(Arc<dyn SyncListener>);

impl coversync_replica::Observer for Listening {
    fn phase(&self, phase: coversync_replica::Phase) {
        use coversync_replica::Phase as P;
        self.0.phase(match phase {
            P::Starting => Phase::Starting,
            P::Listing | P::Sampling { .. } => Phase::Checking,
            // Part of the check that has just ended.
            P::Marked => return,
            P::Planned { totals } => Phase::Planned {
                files: totals.put,
                bytes: totals.put_bytes,
                moves: totals.moves,
                deletes: totals.delete,
            },
            P::Putting => Phase::Downloading,
            P::Ending => Phase::Ending,
        });
    }

    fn progress(&self, p: &coversync_replica::Progress) {
        self.0.progress(Progress {
            files: p.files,
            files_total: p.files_total,
            bytes: p.bytes,
            bytes_total: p.bytes_total,
            rate: p.rate,
            downloading: p.downloading.clone(),
        });
    }
}

/// A file that couldn't be put in the folder. The next syncs leave it out
/// until it changes or someone chooses Retry in Sync setup.
#[derive(uniffi::Record)]
pub struct FailedFile {
    pub path: String,
    /// The server's word for it: `no_space`, `path_too_long`, `protected`, …
    pub error: String,
    pub detail: Option<String>,
}

/// What a sync did.
#[derive(uniffi::Record)]
pub struct Report {
    pub outcome: Outcome,
    /// What to tell people about it, if anything.
    pub message: Option<String>,
    pub files: u64,
    pub bytes: u64,
    pub moved: u64,
    pub deleted: u64,
    pub failed: Vec<FailedFile>,
    pub preparing: u64,
    /// Room the phone would still need.
    pub short_bytes: u64,
    /// Worth syncing again after this long.
    pub again_seconds: Option<u64>,
    /// What the folder was brought to, for [`Watch::synced`].
    pub target: Option<String>,
}

impl From<coversync_replica::Report> for Report {
    fn from(r: coversync_replica::Report) -> Self {
        Self {
            outcome: r.outcome.map_or(Outcome::Failed, Into::into),
            message: r.message,
            files: r.files,
            bytes: r.bytes,
            moved: r.moved,
            deleted: r.deleted,
            failed: r
                .failed
                .into_iter()
                .map(|f| FailedFile {
                    path: f.path,
                    error: f.error,
                    detail: f.detail,
                })
                .collect(),
            preparing: r.preparing,
            short_bytes: r.short_bytes,
            again_seconds: match r.again {
                Again::After(wait) => Some(wait.as_secs()),
                Again::No | Again::WhenChanged => None,
            },
            target: r.target,
        }
    }
}

/// Stops a sync, one for each. The sync then ends in good order, and says so
/// by returning: what's downloaded so far is kept for the next one.
#[derive(Default, uniffi::Object)]
pub struct Stop(CancellationToken);

#[uniffi::export]
impl Stop {
    #[uniffi::constructor]
    pub fn new() -> Arc<Self> {
        Arc::default()
    }

    pub fn stop(&self) {
        self.0.cancel();
    }
}

/// This phone's copy of the server's Library.
#[derive(uniffi::Object)]
pub struct Replica {
    engine: Arc<Engine>,
}

#[uniffi::export]
impl Replica {
    /// The copy in `folder`, a path on shared storage, which is made if it's
    /// missing. Reads and writes there, so not for the main thread.
    #[uniffi::constructor]
    pub fn open(
        server: String,
        token: String,
        folder: String,
        app_version: String,
    ) -> Result<Arc<Self>, SyncError> {
        let failed = |reason: String| SyncError::Failed { reason };
        let folder = Path::new(&folder);
        std::fs::create_dir_all(folder)
            .and_then(|()| FsStorage::open(folder))
            .map_err(|e| failed(format!("Can't use {}: {e}.", folder.display())))
            .and_then(|storage| {
                let server = Server {
                    url: server,
                    token: Token::new(token).ok_or(SyncError::Unauthorized)?,
                    tls: Tls::System,
                };
                let options = Options {
                    client: Client {
                        platform: "android".into(),
                        version: app_version,
                    },
                    ..Options::default()
                };
                let _threads = runtime().enter();
                Ok(Arc::new(Self {
                    engine: Arc::new(Engine::new(&server, Arc::new(storage), options)?),
                }))
            })
    }

    pub async fn status(&self) -> Result<Status, SyncError> {
        let engine = self.engine.clone();
        let check = on_runtime(async move { engine.status(None).await }).await?;
        let StatusCheck::Changed { status, .. } = check else {
            // Only an answer to an ETag, and none was sent.
            return Err(SyncError::Failed {
                reason: "The server sent no status.".into(),
            });
        };
        Ok(Status {
            pending_files: status.pending.files,
            pending_bytes: status.pending.bytes,
            preparing: status.preparing,
            requested: status.requested,
            changed_at: status.changed_at,
            auto_enabled: status.auto.enabled,
            quiet_seconds: status.auto.quiet_seconds,
            unmetered_only: status.auto.wifi_only,
            charging_only: status.auto.charging_only,
            last_at: status.last.as_ref().map(|last| last.at),
            last_outcome: status.last.map(|last| last.result.into()),
        })
    }

    /// Makes the folder what the server's Library is now. Cancelling the
    /// coroutine stops it too, unheard.
    pub async fn sync(
        &self,
        reason: Reason,
        listener: Arc<dyn SyncListener>,
        stop: Arc<Stop>,
    ) -> Result<Report, SyncError> {
        let engine = self.engine.clone();
        let report = on_runtime(async move {
            engine
                .sync(reason.into(), Arc::new(Listening(listener)), stop.0.clone())
                .await
        })
        .await?;
        Ok(report.into())
    }

    /// Listens for the server's word that there's something to sync.
    pub fn watch(&self) -> Arc<Watch> {
        let watch = self.engine.watch(WatchOptions::default());
        Arc::new(Watch(Arc::new(Mutex::new(watch))))
    }
}

/// Time to sync, and this device's conditions for a sync nobody asked for.
#[derive(uniffi::Record)]
pub struct Due {
    pub reason: Reason,
    pub unmetered_only: bool,
    pub charging_only: bool,
}

/// Knows when to sync while the app is open: after the quiet period that
/// follows a change, at once for Sync now, and as the app opens.
#[derive(uniffi::Object)]
pub struct Watch(Arc<Mutex<coversync_replica::Watch>>);

#[uniffi::export]
impl Watch {
    /// Waits until it's time to sync. It fails only when the token is
    /// refused; a network that's away is waited out.
    pub async fn next(&self) -> Result<Due, SyncError> {
        let watch = self.0.clone();
        on_runtime(async move {
            let mut watch = watch.lock().await;
            loop {
                let reason = watch.next().await?.reason;
                let auto = match watch.auto() {
                    Some(auto) => auto,
                    None if reason == coversync_replica::Reason::User => Default::default(),
                    // The status check that brings the settings is tried again.
                    None => continue,
                };
                return Ok(Due {
                    reason: reason.into(),
                    unmetered_only: auto.wifi_only,
                    charging_only: auto.charging_only,
                });
            }
        })
        .await
    }

    /// A sync got to its report's `target`.
    pub async fn synced(&self, target: Option<String>) {
        self.0.lock().await.synced(target.as_deref());
    }

    /// Asks the server again: a sync that was due didn't happen.
    pub async fn check_soon(&self) {
        self.0.lock().await.check_soon();
    }
}

/// Told when the server refuses this phone's token, on any thread.
#[uniffi::export(with_foreign)]
pub trait RefusedListener: Send + Sync {
    fn refused(&self);
}

/// The server's web UI for this app's WebView. It comes through a proxy on
/// this phone, as in the desktop app: a WebView can't send the token with
/// every request itself.
#[derive(uniffi::Object)]
pub struct WebUi(Proxy);

#[uniffi::export]
impl WebUi {
    /// Listens on `port` if it's free, for as long as the app runs. What the
    /// page remembers belongs to its address, the port included.
    #[uniffi::constructor]
    pub async fn start(
        server: String,
        token: String,
        port: Option<u16>,
        listener: Arc<dyn RefusedListener>,
    ) -> Result<Arc<Self>, SyncError> {
        let upstream = Upstream::parse(&server).map_err(|e| SyncError::Failed {
            reason: e.to_string(),
        })?;
        let token = coversync_proxy::Token::new(token).ok_or(SyncError::Unauthorized)?;
        let start = Proxy::builder()
            .upstream(Some(
                upstream.with_authorization(Some(token.authorization())),
            ))
            .preferred_port(port)
            .on_rejected(move |_| listener.refused())
            .start();
        let proxy = on_runtime(start).await.map_err(|e| SyncError::Failed {
            reason: format!("Can't show the server's pages: {e}."),
        })?;
        Ok(Arc::new(Self(proxy)))
    }

    pub fn port(&self) -> u16 {
        self.0.addr().port()
    }

    /// The address to open. It holds a secret of this launch: other apps can
    /// reach the port, but not the pages.
    pub fn address(&self) -> String {
        self.0.entry_url()
    }
}
