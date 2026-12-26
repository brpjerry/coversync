//! Syncing devices: the sync API (`/api/sync/v1/`, described with its types
//! in [`coversync_protocol`]).
//!
//! The server plans every sync. For each device it works out a target
//! ([`target`]): every file the device should hold, at its path, with its
//! content's hash. It keeps what the device holds, its inventory
//! ([`store`]), current from the device's reports. A plan ([`plan`]) is the
//! difference, in the order the device carries it out. Devices make
//! outgoing requests only; nothing here reaches out to them.

#[cfg(test)]
mod agent_tests;
mod api;
mod catalog;
#[cfg(test)]
mod engine_tests;
#[cfg(test)]
mod local_tests;
mod opus;
#[cfg(test)]
mod opus_tests;
mod plan;
mod ranges;
mod setup;
mod store;
mod target;
#[cfg(test)]
mod tests;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use axum::Router;
use coversync_core::art::Art;
use coversync_core::db::CoverSource;
use coversync_core::model::LibraryVersion;
use coversync_core::rules::Rules;
use coversync_core::sync::{AudioFormat, device_paths};
use coversync_protocol::Capabilities;
use tokio::sync::{broadcast, watch};

use crate::Shared;
pub use api::Sessions;
use store::{CoverFile, Store};
use target::{CoverWanted, Target};

/// Where the device routes start; a `sync` token may use all of them.
pub const DEVICE_ROUTES: &str = "/api/sync/v1/";

/// How often the server looks for changes that move devices' targets.
const WATCH: Duration = Duration::from_secs(2);
/// How long after a cover file couldn't be made it's tried again.
const COVER_RETRY: Duration = Duration::from_secs(60 * 60);

pub fn router() -> Router<Shared> {
    api::router()
        .merge(catalog::router())
        .merge(setup::router())
}

/// Unix seconds now.
fn now() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

pub struct SyncState {
    pub store: Store,
    /// Cover files made for devices, named by their hash.
    cover_dir: PathBuf,
    /// Each device's target, as last worked out.
    targets: Mutex<HashMap<i64, Cached>>,
    /// Goes up as cover files are made, or are to be tried again, and when
    /// the watcher sees albums' art change (a cover image replaced beside
    /// the tracks changes no track): targets are worked out again.
    covers: AtomicU64,
    /// Cover files being made, and when others couldn't be.
    making: Mutex<HashSet<(String, u32)>>,
    failed_covers: Mutex<HashMap<(String, u32), Instant>>,
    /// The making of Opus files.
    opus: opus::Opus,
    /// Sessions under way.
    pub sessions: Sessions,
    /// Goes up whenever devices' targets may have moved on: event streams
    /// watch it.
    pub changes: watch::Sender<u64>,
    /// Devices someone asked to sync from Sync setup.
    pub requests: broadcast::Sender<i64>,
}

/// A target, with what it was worked out from.
struct Cached {
    library: LibraryVersion,
    /// The Library folder: a Library moved elsewhere keeps its version.
    root: PathBuf,
    rules: Rules,
    settings_version: i64,
    capabilities: Capabilities,
    covers: u64,
    /// The Opus files made by then (see [`opus::Opus`]).
    opus_made: u64,
    target: Arc<Target>,
}

/// Why there's no target to sync to.
#[derive(Debug)]
pub enum NoTarget {
    /// The device was removed.
    NoDevice,
    /// There's no Library folder, or it's unavailable. Devices keep what
    /// they have rather than being emptied.
    NoLibrary,
    /// The device's own structure can't be read, and why. Nothing changes on
    /// the device until it's fixed.
    BadStructure(String),
    Failed(String),
}

impl<E: std::fmt::Display> From<E> for NoTarget {
    fn from(e: E) -> Self {
        NoTarget::Failed(e.to_string())
    }
}

impl SyncState {
    pub fn open(state_dir: &Path, cache_dir: &Path) -> anyhow::Result<Self> {
        let cover_dir = cache_dir.join("sync-covers");
        std::fs::create_dir_all(&cover_dir)?;
        Ok(SyncState {
            store: Store::open(&state_dir.join(coversync_core::db::LOCAL_DB))?,
            cover_dir,
            targets: Mutex::new(HashMap::new()),
            covers: AtomicU64::new(0),
            making: Mutex::new(HashSet::new()),
            failed_covers: Mutex::new(HashMap::new()),
            opus: opus::Opus::new(cache_dir.join("sync-opus")),
            sessions: Sessions::default(),
            changes: watch::Sender::new(0),
            requests: broadcast::channel(64).0,
        })
    }

    /// Something devices' targets depend on changed.
    pub fn changed(&self) {
        self.changes.send_modify(|n| *n += 1);
    }

    /// Have the device's next target take in every Opus file made so far,
    /// also those other devices and listeners aren't told of yet.
    fn take_made(&self, device: i64) {
        let mut targets = self.targets.lock().unwrap_or_else(|e| e.into_inner());
        if targets
            .get(&device)
            .is_some_and(|c| c.opus_made < self.opus.made())
        {
            targets.remove(&device);
        }
    }

    /// Let a removed device's state go.
    pub fn forget(&self, device: i64) {
        self.targets
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&device);
    }
}

/// Whether files are being got ready right now: a scan, a hash pass (or
/// one queued), or cover or Opus files being made. Blocking.
pub fn preparing_now(state: &Shared) -> bool {
    state
        .progress
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .running
        || state
            .hashes
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .running
        || state.hash_pending.load(Ordering::SeqCst)
        || !state
            .sync
            .making
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_empty()
        || state.sync.opus.running()
}

/// A device's target as things are now, worked out again only when the
/// Library (or where it is) or its rules, the device's settings or
/// capabilities, albums' art or the cover or Opus files made have changed.
/// The watcher relies on that: it takes another target for a change. Files
/// it lacks start being made. Blocking.
pub fn target(state: &Shared, device: i64) -> Result<Arc<Target>, NoTarget> {
    let sync = state.auth.device_sync(device)?.ok_or(NoTarget::NoDevice)?;
    let capabilities = state.sync.store.device(device)?.capabilities;
    // Read before what they stand for, so a change meanwhile is seen next time.
    let covers_seen = state.sync.covers.load(Ordering::SeqCst);
    let opus_made = state.sync.opus.made();
    let rules = state.lib.library_setup()?.rules;
    let no_library = || {
        // Once it's back, what's lacking is worked out with the target.
        state.sync.forget(device);
        opus::want(state, device, Vec::new());
        NoTarget::NoLibrary
    };
    let (library, root) = state.lib.sync_location()?.ok_or_else(no_library)?;
    {
        let cached = state.sync.targets.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(c) = cached.get(&device)
            && c.library == library
            && c.root == root
            && c.rules == rules
            && c.settings_version == sync.version
            && c.capabilities == capabilities
            && c.covers == covers_seen
            && c.opus_made >= state.sync.opus.shown()
        {
            return Ok(c.target.clone());
        }
    }
    let template = sync.settings.template(&rules);
    let template = template.map_err(|e| NoTarget::BadStructure(e.to_string()))?;
    let catalog = state
        .lib
        .sync_catalog(template.is_some())?
        .ok_or_else(no_library)?;
    let paths = device_paths(catalog, &sync, template);
    let art = state.lib.cover_versions()?;
    // The cache folder can be cleared, or moved: a cover file that isn't
    // there any more is made again.
    let mut covers = state.sync.store.covers()?;
    covers.retain(|_, c| {
        std::fs::metadata(state.sync.cover_dir.join(format!("{}.{}", c.hash, c.ext)))
            .is_ok_and(|m| m.is_file() && m.len() == c.size)
    });
    let failed = state
        .sync
        .failed_covers
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .keys()
        .cloned()
        .collect();
    let (opus, not_opus) = match sync.settings.audio.format {
        AudioFormat::Original => Default::default(),
        AudioFormat::Opus => state.sync.opus.files(&state.sync.store, &sync.settings)?,
    };
    let (target, wanted) = target::build(target::Inputs {
        paths: &paths,
        settings: &sync.settings,
        capabilities: &capabilities,
        art: &art,
        covers: &covers,
        cover_dir: &state.sync.cover_dir,
        failed: &failed,
        opus: &opus,
        opus_dir: state.sync.opus.dir(),
        not_opus: &not_opus,
    });
    let target = Arc::new(target);
    state
        .sync
        .store
        .saw_target(device, &target.version, now())?;
    {
        let mut targets = state.sync.targets.lock().unwrap_or_else(|e| e.into_inner());
        targets.insert(
            device,
            Cached {
                library,
                root,
                rules,
                settings_version: sync.version,
                capabilities,
                covers: covers_seen,
                opus_made,
                target: target.clone(),
            },
        );
        // With the target, so what's made is always for the one kept.
        opus::want(state, device, target.opus.wanted.clone());
    }
    if !wanted.is_empty() {
        make_covers(state.clone(), wanted);
    }
    Ok(target)
}

/// Make cover files for devices, on every core, off the async runtime.
/// Each is made once per art version and width, however many devices or
/// requests want it.
fn make_covers(state: Shared, wanted: Vec<CoverWanted>) {
    let wanted: Vec<CoverWanted> = {
        let mut making = state.sync.making.lock().unwrap_or_else(|e| e.into_inner());
        let failed = state
            .sync
            .failed_covers
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        wanted
            .into_iter()
            .filter(|w| {
                let key = (w.version.clone(), w.width);
                !failed.contains_key(&key) && making.insert(key)
            })
            .collect()
    };
    if wanted.is_empty() {
        return;
    }
    tokio::task::spawn_blocking(move || {
        use rayon::prelude::*;
        let made: Vec<_> = wanted
            .par_iter()
            .map(|w| (w, make_cover(&state.sync.cover_dir, w)))
            .collect();
        for (w, result) in made {
            let key = (w.version.clone(), w.width);
            match result
                .and_then(|file| Ok(state.sync.store.add_cover(&w.version, w.width, &file)?))
            {
                Ok(()) => {}
                Err(e) => {
                    tracing::warn!(version = w.version, "cover file for devices: {e}");
                    state
                        .sync
                        .failed_covers
                        .lock()
                        .unwrap_or_else(|e| e.into_inner())
                        .insert(key.clone(), Instant::now());
                }
            }
            state
                .sync
                .making
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&key);
        }
        state.sync.covers.fetch_add(1, Ordering::SeqCst);
        state.sync.changed();
        tell_browsers(&state);
        if let Err(e) = tidy_covers(&state) {
            tracing::warn!("removing cover files no device takes: {e}");
        }
    });
}

/// Let covers that couldn't be made a while ago be tried again.
fn retry_covers(state: &Shared) {
    let mut failed = state
        .sync
        .failed_covers
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let before = failed.len();
    failed.retain(|_, at| at.elapsed() < COVER_RETRY);
    if failed.len() < before {
        state.sync.covers.fetch_add(1, Ordering::SeqCst);
    }
}

/// Remove the cover files no device takes: those of art no album has any
/// more, and those at a width no device asks for.
fn tidy_covers(state: &Shared) -> anyhow::Result<()> {
    // Files being made aren't in the index yet: whoever makes them tidies
    // after. None are started meanwhile.
    let making = state.sync.making.lock().unwrap_or_else(|e| e.into_inner());
    if !making.is_empty() || state.lib.sync_location()?.is_none() {
        return Ok(());
    }
    let art: HashSet<String> = state
        .lib
        .cover_versions()?
        .into_values()
        .map(|(_, version)| version)
        .collect();
    let widths: HashSet<u32> = state
        .auth
        .device_syncs()?
        .into_values()
        .map(|sync| sync.settings.art)
        .filter(|art| art.cover_file)
        .map(|art| art.max_width.unwrap_or(0))
        .collect();
    let kept = state
        .sync
        .store
        .tidy_covers(|version, width| art.contains(version) && widths.contains(&width))?;
    let Ok(files) = std::fs::read_dir(&state.sync.cover_dir) else {
        return Ok(());
    };
    for file in files {
        let path = file?.path();
        let named = path.file_stem().and_then(|s| s.to_str());
        if named.is_none_or(|hash| !kept.contains(hash)) {
            std::fs::remove_file(&path)?;
        }
    }
    Ok(())
}

/// Every device's sync may look different now: Sync setup reads them again.
fn tell_browsers(state: &Shared) {
    if let Ok(devices) = state.auth.device_syncs() {
        for device in devices.into_keys() {
            state
                .events
                .publish(crate::events::Notice::DeviceSync { device });
        }
    }
}

/// One cover file: the album's art at the width asked for, written into
/// the cache under its hash.
fn make_cover(dir: &Path, w: &CoverWanted) -> anyhow::Result<CoverFile> {
    let art = Art::new(coversync_core::cover::read_art(&w.source)?)?;
    let (bytes, ext) = art.device_file((w.width > 0).then_some(w.width))?;
    let hash = blake3::hash(&bytes).to_hex().to_string();
    let path = dir.join(format!("{hash}.{ext}"));
    // The cache folder may have been cleared meanwhile, or the file cut
    // short: then it's written again.
    if std::fs::metadata(&path).map(|m| m.len()).ok() != Some(bytes.len() as u64) {
        std::fs::create_dir_all(dir)?;
        // Each writer its own temporary file: two widths of art narrower than
        // both come out the same.
        static WRITE: AtomicU64 = AtomicU64::new(0);
        let tmp = dir.join(format!(
            "{hash}.{ext}.{}.tmp",
            WRITE.fetch_add(1, Ordering::Relaxed)
        ));
        let written = std::fs::write(&tmp, &bytes).and_then(|()| std::fs::rename(&tmp, &path));
        if written.is_err() {
            let _ = std::fs::remove_file(&tmp);
        }
        written?;
    }
    Ok(CoverFile {
        hash,
        size: bytes.len() as u64,
        ext: ext.to_string(),
    })
}

/// What the watcher saw at its last look.
#[derive(Default)]
struct Seen {
    art: Option<HashMap<String, (CoverSource, String)>>,
    /// Each device's target, if it has one.
    targets: Option<BTreeMap<i64, Option<Arc<Target>>>>,
    errors: String,
}

/// Look at every device's target, which works out those that something moved
/// on. Says whether any did since the last look. Blocking.
fn look(state: &Shared, seen: &mut Seen) -> bool {
    let mut errors = Vec::new();
    let looked = (|| -> anyhow::Result<_> {
        let art = state.lib.cover_versions()?;
        if seen.art.as_ref() != Some(&art) {
            state.sync.covers.fetch_add(1, Ordering::SeqCst);
            seen.art = Some(art);
        }
        let mut targets = BTreeMap::new();
        for device in state.auth.device_syncs()?.into_keys() {
            let target = target(state, device);
            if let Err(NoTarget::Failed(e) | NoTarget::BadStructure(e)) = &target {
                errors.push(format!("device {device}: {e}"));
            }
            targets.insert(device, target.ok());
        }
        Ok(targets)
    })();
    let changed = match looked {
        Ok(targets) => {
            let one = |(device, target): (&i64, &Option<Arc<Target>>)| {
                (*device, target.as_ref().map(Arc::as_ptr))
            };
            let last = seen.targets.as_ref();
            let same = last.is_some_and(|last| last.iter().map(one).eq(targets.iter().map(one)));
            seen.targets = Some(targets);
            !same
        }
        Err(e) => {
            errors.push(e.to_string());
            false
        }
    };
    errors.sort_unstable();
    let errors = errors.join("; ");
    if errors != seen.errors && !errors.is_empty() {
        tracing::error!("can't work out what devices should hold: {errors}");
    }
    seen.errors = errors;
    changed
}

/// Watch for changes that move devices' targets. Each is worked out again
/// then, so its `changed_at` is when the change happened rather than when the
/// device next asked, and event streams hear of it. The first look counts as
/// a change: what happened while coversyncd was stopped is seen, and files
/// still to be made are carried on with.
pub fn spawn_watcher(state: Shared) {
    tokio::spawn(async move {
        let mut seen = Seen::default();
        let mut closed = state.events.closed();
        loop {
            tokio::select! {
                _ = tokio::time::sleep(WATCH) => {}
                _ = closed.wait_for(|c| *c) => return,
            }
            opus::retry(&state);
            retry_covers(&state);
            let s = state.clone();
            let mut last = std::mem::take(&mut seen);
            let looked = tokio::task::spawn_blocking(move || {
                let changed = look(&s, &mut last);
                if changed {
                    // Files no device takes any more go.
                    let devices = last.targets.iter().flatten().map(|(id, _)| *id);
                    opus::keep_devices(&s, devices.collect());
                    if let Err(e) = tidy_covers(&s) {
                        tracing::warn!("removing cover files no device takes: {e}");
                    }
                }
                (last, changed)
            });
            let Ok((last, changed)) = looked.await else {
                continue;
            };
            seen = last;
            if changed {
                state.sync.changed();
                tell_browsers(&state);
            }
        }
    });
}
