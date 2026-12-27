//! Smart suggestions as background jobs. Identifying an album takes a few
//! seconds (fingerprinting, rate-limited web lookups), so the import dialog
//! starts a job and polls it for progress and the result. The lookups'
//! answers are saved, so identifying the album again only fingerprints it.
//! MusicBrainz's cover art is downloaded when the dialog asks for it, and
//! cached.

use std::collections::HashMap;
use std::fs;
use std::path::{Path as FsPath, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

use axum::Json;
use axum::extract::{Path, Query, Request, State};
use axum::response::Response;
use coversync_core::art::{self, Art};
use coversync_core::identify::{self, Evidence, Identification, Stage, Step};
use coversync_core::musicbrainz::{CoverFrom, check_mbid};
use coversync_core::{musicbrainz, romanize};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tokio::sync::watch;

use crate::api::{ApiResult, blocking, serve_file};
use crate::events::Notice;
use crate::{AppState, Shared};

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
            matches!(*j.state.borrow(), Snapshot::Running(_))
        });
    }

    pub fn forget(&self, album_id: &str) {
        self.lock().remove(album_id);
    }
}

#[cfg(test)]
impl Jobs {
    /// An identification of `album_id` standing in for a real one.
    pub fn stand_in(&self, album_id: &str, state: Snapshot) {
        self.lock().insert(album_id.into(), Job::stand_in(state));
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
    /// The album's version when it started: with other files since, neither
    /// is reused.
    version: Option<String>,
    /// Kept from the first identification so other releases come quickly.
    evidence: Option<Arc<Evidence>>,
    /// How it stands, for everyone waiting on it.
    state: watch::Sender<Snapshot>,
}

#[cfg(test)]
impl Job {
    fn stand_in(state: Snapshot) -> Self {
        Job {
            release: None,
            romanize: None,
            generation: 3,
            stale: false,
            version: None,
            evidence: None,
            state: watch::channel(state).0,
        }
    }
}

#[derive(Clone, Serialize)]
#[serde(tag = "state", rename_all = "lowercase")]
pub enum Snapshot {
    Running(Step),
    Done { result: Box<Identification> },
    Failed { error: String },
}

#[derive(Deserialize, JsonSchema)]
pub struct IdentifyRequest {
    /// Inbox album ID to identify via AcoustID fingerprints and MusicBrainz.
    pub album_id: String,
    /// Optional MusicBrainz release MBID to switch to using cached identification evidence.
    pub release_id: Option<String>,
    /// Override Inbox setup's Prefer English / romanization toggle for this lookup.
    pub romanize: Option<bool>,
    /// Re-run identification even if a result is kept in memory, however old.
    #[serde(default)]
    pub refresh: bool,
    /// Query AcoustID and MusicBrainz fresh instead of using saved lookup cache (implies refresh).
    #[serde(default)]
    pub fresh: bool,
}

/// Start identifying an album, or reuse its running or finished job. The
/// receiver has the job's current snapshot, and yields every update through
/// completion.
pub async fn start_job(
    state: &Shared,
    req: IdentifyRequest,
) -> ApiResult<watch::Receiver<Snapshot>> {
    if let Some(id) = &req.release_id {
        check_mbid(id)?;
    }
    let refresh = req.refresh || req.fresh;
    let album = req.album_id.clone();
    let version = blocking(state, move |s| Ok(s.lib.album(&album)?.map(|a| a.version))).await?;
    let mut jobs = state.identify.lock();
    let previous = jobs.get(&req.album_id);
    let reusable = previous.filter(|j| !refresh && !j.stale && j.version == version);
    if let Some(job) = reusable.filter(|j| {
        j.release == req.release_id
            && j.romanize == req.romanize
            && !matches!(*j.state.borrow(), Snapshot::Failed { .. })
    }) {
        return Ok(job.state.subscribe());
    }
    let evidence = reusable.and_then(|j| j.evidence.clone());
    // Counted on from a stale job too, so it can't overwrite this one.
    let generation = previous.map_or(0, |j| j.generation + 1);
    let (tx, rx) = watch::channel(Snapshot::Running(Step {
        stage: Stage::Reading,
        done: 0,
        total: 0,
    }));
    let job = Job {
        release: req.release_id.clone(),
        romanize: req.romanize,
        generation,
        stale: false,
        version,
        evidence: evidence.clone(),
        state: tx,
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
                job.state.send_replace(Snapshot::Running(step));
            });
        };
        let outcome = (|| -> coversync_core::Result<(Arc<Evidence>, Identification)> {
            let setup = state.lib.inbox_setup()?.suggestions;
            let split = state.lib.library_setup()?.rules.splitter();
            let romanize = asked
                .unwrap_or(setup.prefer_english)
                .then_some(romanize::Options {
                    family_first: setup.family_name_first,
                });
            let lookups = &state.lookups;
            // Another release, or the same one romanized or not: the
            // evidence gathered already will do.
            let ev = match evidence {
                Some(ev) => ev,
                None => {
                    let key = state.lib.acoustid_key()?;
                    let client = musicbrainz::Client {
                        cache: lookups,
                        fresh,
                    };
                    Arc::new(identify::identify(
                        &state.lib,
                        client,
                        &album_id,
                        key.as_deref(),
                        &split,
                        &progress,
                    )?)
                }
            };
            let chosen = release.is_some();
            let result = match release.as_deref().or(ev.auto_release()) {
                Some(r) => identify::suggest(&ev, lookups, r, chosen, romanize, &split, &progress)?,
                None => ev.unmatched(),
            };
            Ok((ev, result))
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
            let end = match outcome {
                Ok((ev, result)) => {
                    job.evidence = Some(ev);
                    Snapshot::Done {
                        result: Box::new(result),
                    }
                }
                Err(e) => Snapshot::Failed {
                    error: match e {
                        coversync_core::Error::NotFound => {
                            "This album is no longer in the Inbox.".into()
                        }
                        e => e.to_string(),
                    },
                },
            };
            job.state.send_replace(end);
        });
        // A newer lookup for the album tells of its own end.
        if current {
            state.events.publish(Notice::LookupFinished {
                album_id,
                state: finished,
            });
        }
    });
    Ok(rx)
}

/// Start identifying an album, or report on the job already under way.
pub async fn start(
    State(state): State<Shared>,
    Json(req): Json<IdentifyRequest>,
) -> ApiResult<Json<Snapshot>> {
    let rx = start_job(&state, req).await?;
    let snapshot = rx.borrow().clone();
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
    let snapshot = job.state.borrow().clone();
    Ok(Json(snapshot))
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
    front: bool,
}

/// One download at a time, so a cover asked for twice is fetched once.
static FETCHING: Mutex<()> = Mutex::new(());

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

/// MusicBrainz's front cover for `release`, or its `group`'s if it has none:
/// the cached one, or downloaded now. None when the Cover Art Archive has none.
/// Without `front`, MusicBrainz says the release has none of its own.
fn fetch_art(
    state: &AppState,
    release: &str,
    group: Option<&str>,
    front: bool,
) -> coversync_core::Result<Option<(MbArt, PathBuf)>> {
    check_mbid(release)?;
    let _one = FETCHING.lock().unwrap_or_else(|e| e.into_inner());
    let dir = &state.mb_art;
    if let Some(hit) = cached(dir, release) {
        return Ok(Some(hit));
    }
    let Some((bytes, from)) =
        musicbrainz::front_cover(front.then_some(release), group, art::MAX_BYTES)?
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
    blocking(&state, move |s| {
        fetch_art(s, &release, q.group.as_deref(), q.front)
    })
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

/// The cover [`fetch_art`] gets, read; an error when there is none.
pub fn mb_cover(
    state: &AppState,
    release: &str,
    group: Option<&str>,
) -> coversync_core::Result<(MbArt, Art)> {
    let (meta, path) = fetch_art(state, release, group, true)?.ok_or_else(|| {
        coversync_core::Error::Invalid(format!(
            "Cover Art Archive has no front cover for release '{release}'."
        ))
    })?;
    Ok((meta, Art::new(fs::read(path)?)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn failed() -> Snapshot {
        Snapshot::Failed { error: "x".into() }
    }

    #[test]
    fn only_the_current_job_is_updated_and_finishes() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        let state = crate::test_state(dir);
        state
            .identify
            .lock()
            .insert("album".into(), Job::stand_in(failed()));
        // A job replaced by a newer one (generation 3) changes nothing, and
        // its end isn't published (`start` publishes only when this is true).
        assert!(!update(&state, "album", 2, |j| j.stale = true));
        assert!(!state.identify.lock()["album"].stale);
        assert!(!update(&state, "other", 3, |_| {}));
        assert!(update(&state, "album", 3, |j| j.stale = true));
        assert!(state.identify.lock()["album"].stale);
    }

    #[test]
    fn clearing_keeps_running_jobs_but_marks_them_stale() {
        let jobs = Jobs::default();
        let step = Step {
            stage: Stage::Reading,
            done: 0,
            total: 0,
        };
        jobs.stand_in("running", Snapshot::Running(step));
        jobs.stand_in("failed", failed());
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
    async fn a_finished_lookup_is_reused_until_the_albums_files_change() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        let album = dir.join("inbox/album");
        crate::samples::flac(&album.join("01.flac"), &[]);
        let state = crate::test_state(dir);
        let mut setup = state.lib.inbox_setup().unwrap();
        setup.folder = Some(dir.join("inbox").display().to_string());
        state.lib.set_inbox_setup(setup).unwrap();
        crate::scan_now(&state);
        let id = "00000000-0000-4000-8000-00000000c0de";
        state.lookups.put(
            coversync_core::lookups::Service::MusicBrainz,
            &musicbrainz::release_request(id),
            &format!(r#"{{"id": "{id}", "title": "Saved"}}"#),
        );
        let album_id = state
            .lib
            .album_ids(coversync_core::Collection::Inbox, None)
            .unwrap()
            .remove(0);
        let look_up = || async {
            let req = serde_json::json!({ "album_id": album_id, "release_id": id });
            let req = serde_json::from_value(req).unwrap();
            start(State(state.clone()), Json(req)).await.unwrap().0
        };
        let current = || status(State(state.clone()), Path(album_id.clone()));
        // How many tracks the result has, once it's there.
        let tracks = || async {
            loop {
                match current().await.unwrap().0 {
                    Snapshot::Done { result } => return result.tracks.len(),
                    Snapshot::Failed { error } => panic!("{error}"),
                    Snapshot::Running(_) => {
                        tokio::time::sleep(std::time::Duration::from_millis(5)).await
                    }
                }
            }
        };

        look_up().await;
        assert_eq!(tracks().await, 1);
        crate::scan_now(&state);
        assert!(matches!(look_up().await, Snapshot::Done { .. }));

        crate::samples::flac(&album.join("02.flac"), &[]);
        crate::scan_now(&state);
        // Still there for a dialog that is only now told of it.
        assert!(matches!(current().await.unwrap().0, Snapshot::Done { .. }));
        look_up().await;
        assert_eq!(tracks().await, 2);

        std::fs::remove_file(album.join("01.flac")).unwrap();
        crate::scan_now(&state);
        look_up().await;
        assert_eq!(tracks().await, 1);
    }

    // Bugs caught: 0, False positives: 0
    #[tokio::test]
    async fn cached_weak_evidence_stays_unmatched_on_followup_request() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        let inbox = dir.join("inbox/album");
        // Untagged, so identify() without an AcoustID key returns
        // Evidence { auto_release: None } without any network calls.
        crate::samples::flac(&inbox.join("01.flac"), &[]);

        let state = crate::test_state(dir);
        let mut setup = state.lib.inbox_setup().unwrap();
        setup.folder = Some(dir.join("inbox").display().to_string());
        state.lib.set_inbox_setup(setup).unwrap();
        crate::scan_now(&state);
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
            cache: &state.lookups,
            fresh: false,
        };
        let split = state.lib.library_setup().unwrap().rules.splitter();
        let mut ev =
            identify::identify(&state.lib, client, &album_id, None, &split, &|_| {}).unwrap();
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
        let mut cached = Job::stand_in(Snapshot::Done {
            result: Box::new(ev.unmatched()),
        });
        cached.evidence = Some(Arc::new(ev));
        cached.version = Some(state.lib.album(&album_id).unwrap().unwrap().version);
        state.identify.lock().insert(album_id.clone(), cached);

        // Follow-up non-manual request (different romanize option, release_id: None)
        // must reuse the cached Evidence and NOT auto-select candidates[0].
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
                Snapshot::Running(_) => {
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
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
    }
}
