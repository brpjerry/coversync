//! Opus files for the devices that take those instead of FLACs, made ahead
//! of their syncs on every core, behind whoever is waiting for the server.
//!
//! [`target`] says which files a device still lacks; workers make them and
//! leave when there are none. A file is kept by its FLAC's hash, bitrate and
//! art width, so a restart carries on with what's left. A FLAC with other
//! tags than before takes its audio from the file made then
//! (`coversync_core::opus`), and nothing is encoded. The last worker to leave
//! removes the files no device takes any more.
//!
//! Each file made changes the targets that lack it, and a device told of
//! every one would plan its sync over and over. So listeners and syncs under
//! way hear of them every [`SHOW`] and at the end, while a sync that starts
//! takes in all there are ([`SyncState::take_made`]).
//!
//! [`SyncState::take_made`]: super::SyncState::take_made

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use coversync_core::hashes;
use coversync_core::opus::{Error, Flac, Made, unavailable};
use coversync_core::scan::is_gone;
use coversync_core::sync::{AudioFormat, DeviceSettings};

use super::store::Store;
use super::{NoTarget, target};
use crate::Shared;
use crate::events::Notice;

/// How often files made so far are shown to every device. Longer than the
/// quiet period devices wait after a change, unless set otherwise, so one
/// that syncs by itself gets to during a long run.
const SHOW: Duration = Duration::from_secs(90);
/// How long after a problem it's tried again.
const RETRY: Duration = Duration::from_secs(60);
/// Browsers hear of a run's progress at most this often.
const NOTICE: Duration = Duration::from_secs(1);

/// An Opus file to make.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Job {
    /// The FLAC's hash.
    pub source: String,
    pub path: PathBuf,
    pub size: u64,
    pub mtime_ns: i64,
    pub kbps: u32,
    /// The art's greatest width. 0: as it is.
    pub width: u32,
}

impl Job {
    /// Whether both make one file: devices share them, and so do copies of
    /// a FLAC.
    fn same(&self, other: &Job) -> bool {
        (self.kbps, self.width) == (other.kbps, other.width) && self.source == other.source
    }
}

pub struct Opus {
    dir: PathBuf,
    jobs: Mutex<Jobs>,
    /// Goes up with each file made, or found to be impossible to make.
    made: AtomicU64,
    /// Up to where every device's target has to have taken those in.
    shown: AtomicU64,
    /// How many files had to be encoded, for the log and tests.
    encoded: AtomicU64,
}

#[derive(Default)]
struct Jobs {
    /// What each device still lacks, first to last.
    wanted: BTreeMap<i64, Vec<Job>>,
    making: Vec<Job>,
    /// FLACs that can't be made into Opus, by hash.
    failed: HashSet<String>,
    /// FLACs that changed or couldn't be read, left alone until `retry`.
    unread: HashSet<Job>,
    /// Why no file can be made, if none can: nothing is until `retry`.
    problem: Option<String>,
    retry: Option<Instant>,
    workers: usize,
    /// The last worker is removing files: none are made meanwhile.
    tidying: bool,
    /// It was asked to while it was at it.
    tidy_again: bool,
    showed: Option<Instant>,
    noticed: Option<Instant>,
    /// `made` and `encoded` when this run started.
    before: (u64, u64),
}

impl Jobs {
    /// What a worker could make now.
    fn ready(&self) -> impl Iterator<Item = &Job> {
        self.wanted
            .values()
            .flatten()
            .filter(|_| self.problem.is_none())
            .filter(|j| !self.making.iter().any(|m| m.same(j)) && !self.unread.contains(*j))
    }

    /// Whether it's been `every` since `last`, which is then now.
    fn due(last: &mut Option<Instant>, every: Duration) -> bool {
        let due = last.is_none_or(|t| t.elapsed() >= every);
        if due {
            *last = Some(Instant::now());
        }
        due
    }
}

/// How far a device's Opus files are.
#[derive(Debug, Default, serde::Serialize)]
pub struct Progress {
    /// The FLACs the device takes.
    pub total: u64,
    /// Those whose Opus file is made.
    pub ready: u64,
    /// Those that can't be Opus and go as they are.
    pub as_is: u64,
    /// Why no more can be made right now.
    pub problem: Option<String>,
}

impl Opus {
    pub fn new(dir: PathBuf) -> Self {
        Opus {
            dir,
            jobs: Mutex::default(),
            made: AtomicU64::new(0),
            shown: AtomicU64::new(0),
            encoded: AtomicU64::new(0),
        }
    }

    fn jobs(&self) -> std::sync::MutexGuard<'_, Jobs> {
        self.jobs.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn made(&self) -> u64 {
        self.made.load(Ordering::SeqCst)
    }

    pub fn shown(&self) -> u64 {
        self.shown.load(Ordering::SeqCst)
    }

    pub fn encoded(&self) -> u64 {
        self.encoded.load(Ordering::SeqCst)
    }

    pub fn running(&self) -> bool {
        self.jobs().workers > 0
    }

    /// The files a device with these settings can have, by their FLAC's
    /// hash, and the FLACs that can't be made into any. The cache folder can
    /// be cleared: a file that isn't there any more is made again.
    pub fn files(
        &self,
        store: &Store,
        settings: &DeviceSettings,
    ) -> rusqlite::Result<(HashMap<String, Made>, HashSet<String>)> {
        let (kbps, width) = kind(settings);
        let mut files = store.opus(kbps, width)?;
        files.retain(|_, m| {
            std::fs::metadata(self.file(&m.hash)).is_ok_and(|f| f.is_file() && f.len() == m.size)
        });
        Ok((files, self.jobs().failed.clone()))
    }

    fn file(&self, hash: &str) -> PathBuf {
        self.dir.join(format!("{hash}.opus"))
    }

    /// How far a device's files are now, which its target may be behind.
    pub fn progress(&self, device: i64, target: &target::Opus) -> Progress {
        let jobs = self.jobs();
        let wanted = jobs.wanted.get(&device).map_or(0, Vec::len) as u64;
        Progress {
            total: target.total,
            ready: target
                .total
                .saturating_sub(target.unhashed + target.as_is + wanted),
            as_is: target.as_is,
            problem: jobs.problem.clone().filter(|_| wanted > 0),
        }
    }
}

/// What a device's files are made at: the bitrate and the art's width.
fn kind(settings: &DeviceSettings) -> (u32, u32) {
    (settings.audio.bitrate, settings.art.max_width.unwrap_or(0))
}

/// Set what a device lacks, and have it made.
pub fn want(state: &Shared, device: i64, files: Vec<Job>) {
    let mut jobs = state.sync.opus.jobs();
    if files.is_empty() {
        jobs.wanted.remove(&device);
        return;
    }
    jobs.wanted.insert(device, files);
    start(state, jobs, 0);
}

/// Forget what devices that are gone lacked, and see to the files no device
/// takes any more.
pub fn keep_devices(state: &Shared, devices: HashSet<i64>) {
    let mut jobs = state.sync.opus.jobs();
    jobs.wanted.retain(|device, _| devices.contains(device));
    start(state, jobs, 1);
}

/// Try again what couldn't be done, once it's time.
pub fn retry(state: &Shared) {
    let mut jobs = state.sync.opus.jobs();
    if jobs.retry.is_some_and(|at| at <= Instant::now()) {
        jobs.retry = None;
        jobs.problem = None;
        jobs.unread.clear();
        start(state, jobs, 0);
    }
}

/// Have as many workers as there are files to make, up to one a core, and
/// `least` at least.
fn start(state: &Shared, mut jobs: std::sync::MutexGuard<Jobs>, least: usize) {
    // Whoever is tidying sees to it after.
    if jobs.tidying {
        jobs.tidy_again |= least > 0;
        return;
    }
    let cores = std::thread::available_parallelism().map_or(1, usize::from);
    let busy = jobs.making.len();
    let workers = (busy + jobs.ready().take(cores).count()).clamp(least, cores);
    if jobs.workers == 0 {
        jobs.showed = Some(Instant::now());
        jobs.before = (state.sync.opus.made(), state.sync.opus.encoded());
    }
    for _ in jobs.workers..workers {
        jobs.workers += 1;
        let state = state.clone();
        let runtime = tokio::runtime::Handle::current();
        // Not one of the runtime's threads: those serve requests after, and
        // a thread can't have its priority back.
        std::thread::spawn(move || {
            let _runtime = runtime.enter();
            hashes::low_priority();
            work(&state);
        });
    }
}

fn work(state: &Shared) {
    let opus = &state.sync.opus;
    loop {
        let mut jobs = opus.jobs();
        if state.closing.load(Ordering::Relaxed) {
            jobs.workers -= 1;
            return;
        }
        let next = jobs.ready().next().cloned();
        if let Some(job) = next {
            jobs.making.push(job.clone());
            drop(jobs);
            let made = make(state, &job);
            finish(state, &job, made);
            continue;
        }
        if jobs.workers > 1 {
            jobs.workers -= 1;
            return;
        }
        jobs.tidying = true;
        drop(jobs);
        show(state);
        if let Err(e) = tidy(state) {
            tracing::warn!("removing Opus files no device takes: {e}");
        }
        let mut jobs = opus.jobs();
        jobs.tidying = false;
        let again = std::mem::take(&mut jobs.tidy_again);
        if !again && jobs.ready().next().is_none() {
            jobs.workers = 0;
            let files = opus.made() - jobs.before.0;
            let encoded = opus.encoded() - jobs.before.1;
            if files > 0 {
                tracing::info!(files, encoded, "made Opus files for devices");
            }
            return;
        }
        start(state, jobs, 1);
    }
}

fn make(state: &Shared, job: &Job) -> Result<(), Error> {
    let opus = &state.sync.opus;
    let store = &state.sync.store;
    let made = (|| {
        let flac = Flac::open(&job.path, job.size, job.mtime_ns)?;
        let audio = flac.audio()?;
        let width = (job.width > 0).then_some(job.width);
        let failed = |e: rusqlite::Error| Error::Server(e.to_string());
        let before = store.opus_of(&audio, job.kbps).map_err(failed)?;
        let made = match before
            .iter()
            .find_map(|hash| flac.retag(&opus.file(hash), width, &opus.dir).ok())
        {
            Some(made) => made,
            None => {
                let made = flac.encode(job.kbps, width, &opus.dir)?;
                opus.encoded.fetch_add(1, Ordering::SeqCst);
                made
            }
        };
        store
            .add_opus(&job.source, job.kbps, job.width, &audio, &made)
            .map_err(failed)
    })();
    let Err(e) = made else { return Ok(()) };
    if matches!(e, Error::Changed) {
        return Err(e);
    }
    if let Some(why) = unavailable() {
        return Err(Error::Server(why.into()));
    }
    // Devices get the original of one that can't be Opus, so it has to be
    // the FLAC and not, say, a disk that went away.
    let hash = format!("blake3:{}", job.source);
    if matches!(e, Error::File(_)) && !hashes::file(&job.path).is_ok_and(|f| f.hash == hash) {
        return Err(Error::Changed);
    }
    Err(e)
}

fn finish(state: &Shared, job: &Job, made: Result<(), Error>) {
    let opus = &state.sync.opus;
    let mut jobs = opus.jobs();
    jobs.making.retain(|m| !m.same(job));
    let devices: Vec<i64> = jobs.wanted.keys().copied().collect();
    let tell = || {
        for &device in &devices {
            state.events.publish(Notice::DeviceSync { device });
        }
    };
    match made {
        Ok(()) => {}
        Err(Error::File(e)) => {
            tracing::warn!(path = %job.path.display(), "devices get this FLAC as it is, not as Opus: {e}");
            jobs.failed.insert(job.source.clone());
        }
        Err(Error::Changed) => {
            tracing::info!(path = %job.path.display(), "changed or unreadable: no Opus file of it yet");
            jobs.unread.insert(job.clone());
            jobs.retry = Some(Instant::now() + RETRY);
            drop(jobs);
            // A scan reads it again. One that can't be read would only be
            // kept as it is.
            if File::open(&job.path).map_or_else(|e| is_gone(&e), |_| true) {
                crate::spawn_scan(state.clone());
            }
            return;
        }
        // Stopping coversyncd stops ffmpeg too.
        Err(Error::Server(_)) if state.closing.load(Ordering::Relaxed) => return,
        Err(Error::Server(e)) => {
            tracing::error!("making Opus files for devices: {e}");
            jobs.problem = Some(e);
            jobs.retry = Some(Instant::now() + RETRY);
            drop(jobs);
            return tell();
        }
    }
    let lacking = jobs.wanted.len();
    jobs.wanted.retain(|_, files| {
        files.retain(|j| !j.same(job));
        !files.is_empty()
    });
    // A device that has all it takes doesn't wait for the others'.
    let complete = jobs.wanted.len() < lacking;
    opus.made.fetch_add(1, Ordering::SeqCst);
    let notice = Jobs::due(&mut jobs.noticed, NOTICE);
    let due = Jobs::due(&mut jobs.showed, SHOW);
    drop(jobs);
    if notice {
        tell();
    }
    if due || complete {
        show(state);
    }
}

/// Have every device's target take in the files made so far, and tell those
/// listening.
fn show(state: &Shared) {
    let opus = &state.sync.opus;
    let made = opus.made();
    if opus.shown.fetch_max(made, Ordering::SeqCst) < made {
        state.sync.changed();
        super::tell_browsers(state);
    }
}

/// Remove the files no device takes: those at a bitrate or art width none
/// has, and those of FLACs that aren't in the Library any more. While a
/// device lacks files, which may be made from them, only those at another
/// bitrate go, unless there's a problem: the disk may be full of them.
fn tidy(state: &Shared) -> anyhow::Result<()> {
    // Read before the targets: a FLAC that changes after is in here still.
    let library = state.lib.content_hashes()?.filter(|h| !h.is_empty());
    let mut kinds = HashSet::new();
    for (device, sync) in state.auth.store.device_syncs()? {
        if sync.settings.audio.format == AudioFormat::Opus {
            kinds.insert(kind(&sync.settings));
            match target(state, device) {
                Ok(_) | Err(NoTarget::BadStructure(_)) => {}
                Err(_) => return Ok(()),
            }
        }
    }
    let opus = &state.sync.opus;
    let lacking = {
        let jobs = opus.jobs();
        jobs.problem.is_none() && !jobs.wanted.is_empty()
    };
    let kept = state.sync.store.tidy_opus(|source, kbps, width| {
        if lacking {
            return kinds.iter().any(|k| k.0 == kbps);
        }
        kinds.contains(&(kbps, width)) && library.as_ref().is_none_or(|l| l.contains(source))
    })?;
    let Ok(files) = std::fs::read_dir(&opus.dir) else {
        return Ok(());
    };
    for file in files {
        let path = file?.path();
        let named = path.file_stem().and_then(|s| s.to_str());
        let made = path.extension().is_some_and(|e| e == "opus");
        if !made || named.is_none_or(|hash| !kept.contains(hash)) {
            std::fs::remove_file(&path)?;
        }
    }
    Ok(())
}
