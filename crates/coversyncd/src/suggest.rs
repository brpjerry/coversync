//! Smart suggestions as background jobs. Identifying an album takes a few
//! seconds (fingerprinting, rate-limited web lookups), so the import dialog
//! starts a job and polls it for progress and the result. The lookups'
//! answers are saved (unless Inbox setup's Save lookups is off), so
//! identifying the album again only fingerprints it.
//! MusicBrainz's cover art is downloaded when the dialog asks for it, and
//! cached.

use std::collections::HashMap;
use std::fs;
use std::path::{Path as FsPath, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use axum::Json;
use axum::extract::{Path, Query, Request, State};
use axum::response::Response;
use coversync_core::art::{self, Art};
use coversync_core::identify::{self, Evidence, Identification, Stage, Step};
use coversync_core::musicbrainz::CoverFrom;
use coversync_core::{musicbrainz, romanize};
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::api::{ApiResult, blocking, serve_file};
use crate::events::Notice;
use crate::{AppState, Shared};

/// Finished identifications are reused for this long.
const KEEP: Duration = Duration::from_secs(30 * 60);

/// Identification jobs by album id.
#[derive(Default)]
pub struct Jobs(Mutex<HashMap<String, Job>>);

impl Jobs {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, Job>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Forget every result, e.g. when the AcoustID key changes. A job still
    /// running finishes for the dialog waiting on it, but isn't reused.
    pub fn clear(&self) {
        self.lock().retain(|_, j| {
            j.stale = true;
            matches!(j.state, JobState::Running(_))
        });
    }

    pub fn forget(&self, album_id: &str) {
        self.lock().remove(album_id);
    }
}

#[cfg(test)]
impl Jobs {
    /// A finished identification of `album_id`, standing in for a real one.
    pub fn finished(&self, album_id: &str) {
        let state = JobState::Failed("stand-in".into());
        let (tx, _) = watch::channel(Snapshot::from_state(&state));
        let job = Job {
            release: None,
            romanize: None,
            generation: 0,
            stale: false,
            finished: Some(Instant::now()),
            state,
            evidence: None,
            watch: tx,
        };
        self.lock().insert(album_id.into(), job);
    }

    /// A running identification of `album_id`, standing in for an in-flight one.
    pub fn running(&self, album_id: &str) {
        let state = JobState::Running(Step {
            stage: Stage::Reading,
            done: 0,
            total: 1,
        });
        let (tx, _) = watch::channel(Snapshot::from_state(&state));
        let job = Job {
            release: None,
            romanize: None,
            generation: 0,
            stale: false,
            finished: None,
            state,
            evidence: None,
            watch: tx,
        };
        self.lock().insert(album_id.into(), job);
    }

    pub fn count(&self) -> usize {
        self.lock().len()
    }
}

struct Job {
    /// The release asked for; None for the best match.
    release: Option<String>,
    /// Romanized tags asked for (or not); None for Inbox setup's choice.
    romanize: Option<bool>,
    /// Tells a superseded job's thread not to overwrite its successor.
    generation: u64,
    /// Started under settings since changed: neither its result nor its
    /// evidence is reused.
    stale: bool,
    finished: Option<Instant>,
    state: JobState,
    /// Kept from the first identification so other releases come quickly.
    evidence: Option<Arc<Evidence>>,
    /// Broadcasts progress and final outcome to async waiters (e.g. MCP).
    watch: watch::Sender<Snapshot>,
}

enum JobState {
    Running(Step),
    Done(Box<Identification>),
    Failed(String),
}

#[derive(Clone, Serialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum Snapshot {
    Running { stage: Stage, done: u32, total: u32 },
    Done { result: Box<Identification> },
    Failed { error: String },
}

impl Snapshot {
    fn from_state(state: &JobState) -> Self {
        match state {
            JobState::Running(s) => Snapshot::Running {
                stage: s.stage,
                done: s.done,
                total: s.total,
            },
            JobState::Done(r) => Snapshot::Done { result: r.clone() },
            JobState::Failed(e) => Snapshot::Failed { error: e.clone() },
        }
    }
}

impl From<&Job> for Snapshot {
    fn from(job: &Job) -> Self {
        Self::from_state(&job.state)
    }
}

#[derive(Deserialize)]
pub struct IdentifyRequest {
    pub album_id: String,
    /// Suggest from this release instead of the best match.
    #[serde(default)]
    pub release_id: Option<String>,
    /// Romanize titles and names that don't sort A–Z; None: as Inbox setup says.
    #[serde(default)]
    pub romanize: Option<bool>,
    /// Start over even if a recent result exists.
    #[serde(default)]
    pub refresh: bool,
    /// Ask AcoustID and MusicBrainz again rather than use their saved
    /// answers, and save the new ones; implies `refresh`.
    #[serde(default)]
    pub fresh: bool,
}

/// Start identifying an album, or reuse an in-flight / recent job.
/// Returns the current snapshot and, if the job is still running, a watch
/// receiver that yields every progress update through completion.
pub fn start_job(
    state: &Shared,
    req: IdentifyRequest,
) -> ApiResult<(Snapshot, Option<watch::Receiver<Snapshot>>)> {
    if let Some(r) = req
        .release_id
        .as_deref()
        .filter(|r| !musicbrainz::is_mbid(r))
    {
        return Err(
            coversync_core::Error::Invalid(format!("'{r}' isn't a valid MusicBrainz ID.")).into(),
        );
    }
    let refresh = req.refresh || req.fresh;
    let mut jobs = state.identify.lock();
    let previous = jobs.get(&req.album_id);
    let reusable = previous.filter(|j| !refresh && !j.stale);
    if let Some(job) =
        reusable.filter(|j| j.release == req.release_id && j.romanize == req.romanize)
    {
        let fresh = match job.state {
            JobState::Running(_) => true,
            JobState::Done(_) => job.finished.is_some_and(|t| t.elapsed() < KEEP),
            JobState::Failed(_) => false,
        };
        if fresh {
            let rx = matches!(job.state, JobState::Running(_)).then(|| job.watch.subscribe());
            return Ok((job.into(), rx));
        }
    }
    let evidence = reusable.and_then(|j| j.evidence.clone());
    // Counted on from a stale job too, so it can't overwrite this one.
    let generation = previous.map_or(0, |j| j.generation + 1);
    let initial_state = JobState::Running(Step {
        stage: Stage::Reading,
        done: 0,
        total: 0,
    });
    let snapshot = Snapshot::from_state(&initial_state);
    let (tx, rx) = watch::channel(snapshot.clone());
    let job = Job {
        release: req.release_id.clone(),
        romanize: req.romanize,
        generation,
        stale: false,
        finished: None,
        state: initial_state,
        evidence: evidence.clone(),
        watch: tx,
    };
    jobs.insert(req.album_id.clone(), job);
    drop(jobs);

    let state = state.clone();
    let album_id = req.album_id;
    let release = req.release_id;
    let asked = req.romanize;
    let fresh = req.fresh;
    tokio::task::spawn_blocking(move || {
        let started = Instant::now();
        let progress = |step: Step| {
            update(&state, &album_id, generation, |job| {
                job.state = JobState::Running(step);
                job.watch.send_replace(Snapshot::from_state(&job.state));
            });
        };
        let outcome = (|| -> coversync_core::Result<(Option<Evidence>, Identification)> {
            let setup = state.lib.inbox_setup()?.suggestions;
            let split = state.lib.library_setup()?.rules.splitter();
            let romanize = asked
                .unwrap_or(setup.prefer_english)
                .then_some(romanize::Options {
                    family_first: setup.family_name_first,
                });
            // Another release, or the same one romanized or not: the
            // evidence gathered already will do.
            let best = evidence
                .as_ref()
                .and_then(|ev| ev.auto_release().map(str::to_string));
            // Saved lookups are used and kept only while Inbox setup says so.
            let lookups = setup.save_lookups.then_some(&state.lookups);
            match (release.as_deref().or(best.as_deref()), evidence) {
                (Some(r), Some(ev)) => Ok((
                    None,
                    identify::suggest(
                        &ev,
                        lookups,
                        r,
                        release.is_some(),
                        romanize,
                        &split,
                        &progress,
                    )?,
                )),
                (None, Some(ev)) => Ok((None, ev.unmatched())),
                (_, None) => {
                    let key = state.lib.acoustid_key()?;
                    let client = musicbrainz::Client {
                        cache: lookups,
                        fresh,
                    };
                    let (ev, best) = identify::identify(
                        &state.lib,
                        client,
                        &album_id,
                        key.as_deref(),
                        romanize,
                        &split,
                        &progress,
                    )?;
                    let result = match release.as_deref() {
                        Some(r) => {
                            identify::suggest(&ev, lookups, r, true, romanize, &split, &progress)?
                        }
                        None => best,
                    };
                    Ok((Some(ev), result))
                }
            }
        })();
        match &outcome {
            Ok((_, r)) => tracing::info!(
                album = album_id,
                release = r.release.as_ref().map(|r| r.id.as_str()),
                method = ?r.method,
                saved = r.saved.is_some(),
                elapsed_ms = started.elapsed().as_millis() as u64,
                "identified"
            ),
            Err(e) => tracing::warn!(album = album_id, "identify: {e}"),
        }
        let finished = if outcome.is_ok() { "done" } else { "failed" };
        let current = update(&state, &album_id, generation, |job| {
            job.finished = Some(Instant::now());
            match outcome {
                Ok((ev, result)) => {
                    if let Some(ev) = ev {
                        job.evidence = Some(Arc::new(ev));
                    }
                    job.state = JobState::Done(Box::new(result));
                }
                Err(coversync_core::Error::NotFound) => {
                    job.state = JobState::Failed("This album is no longer in the Inbox.".into())
                }
                Err(e) => job.state = JobState::Failed(e.to_string()),
            }
            job.watch.send_replace(Snapshot::from_state(&job.state));
        });
        // A newer lookup for the album tells of its own end.
        if current {
            state.events.publish(Notice::LookupFinished {
                album_id,
                state: finished,
            });
        }
    });
    Ok((snapshot, Some(rx)))
}

/// Start identifying an album, or report on the job already under way.
pub async fn start(
    State(state): State<Shared>,
    Json(req): Json<IdentifyRequest>,
) -> ApiResult<Json<Snapshot>> {
    let (snapshot, _) = start_job(&state, req)?;
    Ok(Json(snapshot))
}

/// Change the album's job, unless a newer one replaced it. Returns whether
/// the job was still the album's.
fn update(state: &Shared, album_id: &str, generation: u64, f: impl FnOnce(&mut Job)) -> bool {
    state
        .identify
        .lock()
        .get_mut(album_id)
        .filter(|j| j.generation == generation)
        .map(f)
        .is_some()
}

/// The album's identification job, as it stands.
pub async fn status(
    State(state): State<Shared>,
    Path(album_id): Path<String>,
) -> ApiResult<Json<Snapshot>> {
    let jobs = state.identify.lock();
    let job = jobs.get(&album_id).ok_or(coversync_core::Error::NotFound)?;
    Ok(Json(job.into()))
}

/// MusicBrainz's front cover for a release, as downloaded into the cache.
#[derive(Serialize, Deserialize)]
pub struct MbArt {
    pub width: u32,
    pub height: u32,
    /// The image file's extension: "jpg", "png" or "webp".
    pub extension: String,
    pub from: CoverFrom,
}

#[derive(Deserialize)]
pub struct ArtQuery {
    /// The release's group, whose cover stands in when the release has none.
    group: Option<String>,
    /// MusicBrainz says the release has a front cover of its own.
    #[serde(default = "yes")]
    front: bool,
}

fn yes() -> bool {
    true
}

/// One download at a time, so a cover asked for twice is fetched once.
static FETCHING: Mutex<()> = Mutex::new(());

fn check_mbid(id: &str) -> coversync_core::Result<()> {
    if musicbrainz::is_mbid(id) {
        Ok(())
    } else {
        Err(coversync_core::Error::Invalid(format!(
            "'{id}' isn't a valid MusicBrainz ID."
        )))
    }
}

/// The cover cached for `release` and its image file. The description is
/// written after the image, so one always has the other.
fn cached(dir: &FsPath, release: &str) -> Option<(MbArt, PathBuf)> {
    let meta: MbArt =
        serde_json::from_slice(&fs::read(dir.join(format!("{release}.json"))).ok()?).ok()?;
    let image = dir.join(format!("{release}.{}", meta.extension));
    image.is_file().then_some((meta, image))
}

fn write_replacing(path: &FsPath, bytes: &[u8]) -> std::io::Result<()> {
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, bytes)
        .and_then(|_| fs::rename(&tmp, path))
        .inspect_err(|_| {
            let _ = fs::remove_file(&tmp);
        })
}

/// MusicBrainz's cover for `release`, downloaded unless it's cached; None
/// when the Cover Art Archive has none.
fn fetch_art(
    dir: &FsPath,
    release: &str,
    q: &ArtQuery,
) -> coversync_core::Result<Option<(MbArt, PathBuf)>> {
    let _one = FETCHING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(hit) = cached(dir, release) {
        return Ok(Some(hit));
    }
    let Some((bytes, from)) = musicbrainz::front_cover(
        q.front.then_some(release),
        q.group.as_deref(),
        art::MAX_BYTES,
    )?
    else {
        return Ok(None);
    };
    let art = Art::new(bytes).map_err(|_| {
        coversync_core::Error::Remote(
            "Cover Art Archive image isn't a valid JPEG, PNG, or WebP file.".into(),
        )
    })?;
    let meta = MbArt {
        width: art.width,
        height: art.height,
        extension: art.file_extension().to_string(),
        from,
    };
    fs::create_dir_all(dir)?;
    let image = dir.join(format!("{release}.{}", meta.extension));
    write_replacing(&image, &art.file_bytes()?)?;
    let json = serde_json::to_vec(&meta).expect("MbArt serializes");
    write_replacing(&dir.join(format!("{release}.json")), &json)?;
    Ok(Some((meta, image)))
}

/// Download MusicBrainz's front cover for a release (once) and describe it;
/// null when the Cover Art Archive has none.
pub async fn art(
    State(state): State<Shared>,
    Path(release): Path<String>,
    Query(q): Query<ArtQuery>,
) -> ApiResult<Json<Option<MbArt>>> {
    check_mbid(&release)?;
    if let Some(g) = &q.group {
        check_mbid(g)?;
    }
    blocking(&state, move |s| fetch_art(&s.mb_art, &release, &q))
        .await
        .map(|found| Json(found.map(|(meta, _)| meta)))
}

/// The cover image `art` downloaded.
pub async fn art_image(
    State(state): State<Shared>,
    Path(release): Path<String>,
    req: Request,
) -> ApiResult<Response> {
    check_mbid(&release)?;
    let (_, path) = cached(&state.mb_art, &release).ok_or(coversync_core::Error::NotFound)?;
    Ok(serve_file(path, req, "private, max-age=86400").await)
}

/// MusicBrainz's cover for `release`, as `art` downloaded it, for an import.
pub fn chosen_art(state: &AppState, release: &str) -> coversync_core::Result<Art> {
    check_mbid(release)?;
    let (_, path) = cached(&state.mb_art, release).ok_or_else(|| {
        coversync_core::Error::Invalid(
            "MusicBrainz cover is no longer cached. Reopen the import dialog and try again.".into(),
        )
    })?;
    Art::new(fs::read(path)?)
}

/// Download (if not already cached) MusicBrainz's front cover for `release`.
#[allow(dead_code)] // Used by MCP-02/03.
pub fn fetch_or_cached_art(
    state: &AppState,
    release: &str,
    group: Option<&str>,
    front: bool,
) -> coversync_core::Result<Option<(MbArt, PathBuf)>> {
    check_mbid(release)?;
    if let Some(g) = group {
        check_mbid(g)?;
    }
    let q = ArtQuery {
        group: group.map(str::to_owned),
        front,
    };
    fetch_art(&state.mb_art, release, &q)
}

/// MusicBrainz's cover for `release`, downloading from Cover Art Archive if
/// not already cached (falling back to `group` when provided).
#[allow(dead_code)] // Used by MCP-03.
pub fn chosen_or_fetched_art(
    state: &AppState,
    release: &str,
    group: Option<&str>,
) -> coversync_core::Result<Art> {
    check_mbid(release)?;
    if let Some(g) = group {
        check_mbid(g)?;
    }
    if let Some((_, path)) = cached(&state.mb_art, release) {
        return Art::new(fs::read(path)?);
    }
    let q = ArtQuery {
        group: group.map(str::to_owned),
        front: true,
    };
    let (_, path) = fetch_art(&state.mb_art, release, &q)?.ok_or_else(|| {
        coversync_core::Error::Invalid(format!(
            "Cover Art Archive has no front cover for release '{release}'."
        ))
    })?;
    Art::new(fs::read(path)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job(state: JobState) -> Job {
        let (tx, _) = watch::channel(Snapshot::from_state(&state));
        Job {
            release: None,
            romanize: None,
            generation: 3,
            stale: false,
            finished: None,
            state,
            evidence: None,
            watch: tx,
        }
    }

    #[test]
    fn only_the_current_job_is_updated_and_finishes() {
        let dir = std::env::temp_dir().join(format!("coversyncd-jobs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let state = crate::test_state(&dir);
        state
            .identify
            .lock()
            .insert("album".into(), job(JobState::Failed("x".into())));
        // A job replaced by a newer one (generation 3) changes nothing, and
        // its end isn't published (`start` publishes only when this is true).
        assert!(!update(&state, "album", 2, |j| j.stale = true));
        assert!(!state.identify.lock()["album"].stale);
        assert!(!update(&state, "other", 3, |_| {}));
        assert!(update(&state, "album", 3, |j| j.stale = true));
        assert!(state.identify.lock()["album"].stale);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clearing_keeps_running_jobs_but_marks_them_stale() {
        let jobs = Jobs::default();
        let running = JobState::Running(Step {
            stage: Stage::Reading,
            done: 0,
            total: 0,
        });
        jobs.lock().insert("running".into(), job(running));
        jobs.lock()
            .insert("failed".into(), job(JobState::Failed("x".into())));
        jobs.clear();
        let kept = jobs.lock();
        assert!(!kept.contains_key("failed"));
        // Still there for the dialog polling it, and for its generation.
        let running = &kept["running"];
        assert!(running.stale);
        assert_eq!(running.generation, 3);
    }

    // Bugs caught: 0, False positives: 0
    #[tokio::test]
    async fn cached_weak_evidence_stays_unmatched_on_followup_request() {
        let dir = std::env::temp_dir().join(format!("coversyncd-weak-ev-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let inbox = dir.join("inbox/album");
        std::fs::create_dir_all(&inbox).unwrap();
        // Minimal valid untagged FLAC so identify() without an AcoustID key
        // returns Evidence { auto_release: None } without any network calls.
        let mut flac = b"fLaC".to_vec();
        flac.extend([0x80, 0, 0, 34, 0x10, 0x00, 0x10, 0x00, 0, 0, 0, 0, 0, 0]);
        let packed: u64 = (44100 << 44) | (1 << 41) | (15 << 36);
        flac.extend(packed.to_be_bytes());
        flac.extend([0u8; 16]);
        flac.extend([0xFF, 0xF8, 0x69, 0x08, 0x00, 0x00, 0x00, 0x00]);
        std::fs::write(inbox.join("01.flac"), &flac).unwrap();

        let state = crate::test_state(&dir);
        let mut setup = state.lib.inbox_setup().unwrap();
        setup.folder = Some(dir.join("inbox").display().to_string());
        state.lib.set_inbox_setup(setup).unwrap();
        coversync_core::scan::scan(&state.lib, &state.covers, &state.roots(), &state.progress)
            .unwrap();
        let albums = state
            .lib
            .albums(
                coversync_core::Collection::Inbox,
                &[],
                &[],
                &coversync_core::split::Splitter::default(),
                &[],
                None,
            )
            .unwrap();
        let album_id = albums[0].id.clone();

        let client = musicbrainz::Client {
            cache: None,
            fresh: false,
        };
        let split = state.lib.library_setup().unwrap().rules.splitter();
        let (mut ev, _) =
            identify::identify(&state.lib, client, &album_id, None, None, &split, &|_| {}).unwrap();
        assert_eq!(ev.auto_release(), None);
        ev.candidates.push(identify::Candidate {
            id: "38e566a4-00d3-401e-b9c5-f07424e1097e".into(),
            title: "Future Cαke".into(),
            artist: Some("YUC'e".into()),
            date: Some("2017-10-18".into()),
            country: Some("JP".into()),
            format: Some("CD".into()),
            track_count: Some(11),
            matched: 1,
        });
        let done_state = JobState::Done(Box::new(ev.unmatched()));
        let (tx, _) = watch::channel(Snapshot::from_state(&done_state));
        let cached = Job {
            release: None,
            romanize: None,
            generation: 0,
            stale: false,
            finished: Some(Instant::now()),
            state: done_state,
            evidence: Some(Arc::new(ev)),
            watch: tx,
        };
        state.identify.lock().insert(album_id.clone(), cached);

        // Follow-up non-manual request (different romanize option, release_id: None)
        // must reuse cached Evidence via `(None, Some(ev)) => ev.unmatched()` and
        // NOT auto-select candidates[0].
        let _ = start(
            State(state.clone()),
            Json(IdentifyRequest {
                album_id: album_id.clone(),
                release_id: None,
                romanize: Some(false),
                refresh: false,
                fresh: false,
            }),
        )
        .await
        .unwrap();

        let done = loop {
            let Json(snap) = status(State(state.clone()), Path(album_id.clone()))
                .await
                .unwrap();
            match snap {
                Snapshot::Running { .. } => {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                Snapshot::Done { result } => break result,
                Snapshot::Failed { error } => panic!("unexpected failure: {error}"),
            }
        };
        assert!(done.release.is_none());
        assert_eq!(done.candidates.len(), 1);
        assert_eq!(
            done.candidates[0].id,
            "38e566a4-00d3-401e-b9c5-f07424e1097e"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
